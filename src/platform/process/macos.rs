//! Processes on macOS: `libproc` and `sysctl`. The numbers and layouts are those of `sys/proc_info.h`
//! and `sys/sysctl.h`.

use std::{ffi::c_void, mem::MaybeUninit};

use super::{Chain, LONGEST_CHAIN, Link, Process};

const PROC_PIDLISTFDS: i32 = 1;
const PROC_PIDTBSDINFO: i32 = 3;
const PROC_PIDT_SHORTBSDINFO: i32 = 13;
const PROC_PIDFDVNODEINFO: i32 = 1;
const PROX_FDTYPE_VNODE: u32 = 1;

const CTL_KERN: i32 = 1;
const KERN_ARGMAX: i32 = 8;
const KERN_PROCARGS2: i32 = 49;

/// The device numbers of a terminal's two sides.
const NEAR_SIDE: u32 = 15;
const FAR_SIDE: u32 = 16;

unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
    fn proc_pidfdinfo(pid: i32, fd: i32, flavor: i32, buffer: *mut c_void, size: i32) -> i32;
    fn sysctl(
        name: *mut i32,
        parts: u32,
        old: *mut c_void,
        old_size: *mut usize,
        new: *mut c_void,
        new_size: usize,
    ) -> i32;
}

/// `struct proc_bsdinfo`. The system fills it for a process of the same user alone.
#[repr(C)]
#[derive(Clone, Copy)]
struct BsdInfo {
    flags: u32,
    status: u32,
    exit_status: u32,
    pid: u32,
    parent: u32,
    ids: [u32; 6],
    reserved: u32,
    short_name: [u8; 16],
    name: [u8; 32],
    files: u32,
    group: u32,
    job_count: u32,
    tty_device: u32,
    tty_group: u32,
    nice: i32,
    start_seconds: u64,
    start_micros: u64,
}

/// `struct proc_bsdshortinfo`, which the system fills for every process.
#[repr(C)]
#[derive(Clone, Copy)]
struct ShortInfo {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    name: [u8; 16],
    flags: u32,
    ids: [u32; 6],
    reserved: u32,
}

/// `struct proc_fdinfo`.
#[repr(C)]
#[derive(Clone, Copy)]
struct FdInfo {
    fd: i32,
    kind: u32,
}

/// `struct vnode_fdinfo`, of which the device number is wanted.
#[repr(C)]
#[derive(Clone, Copy)]
struct VnodeInfo {
    /// `struct proc_fileinfo`.
    file: [u32; 6],
    /// `struct vinfo_stat` up to `vst_rdev`.
    device: u32,
    mode_and_links: u32,
    inode: u64,
    owner: [u32; 2],
    times: [i64; 8],
    size: i64,
    blocks: i64,
    block_size: i32,
    flags: u32,
    generation: u32,
    device_of_file: u32,
    spare: [i64; 2],
    kind: i32,
    padding: i32,
    file_system: [i32; 2],
}

const _: () = {
    assert!(size_of::<BsdInfo>() == 136);
    assert!(size_of::<ShortInfo>() == 64);
    assert!(size_of::<FdInfo>() == 8);
    assert!(size_of::<VnodeInfo>() == 176);
};

/// Types of plain numbers, every pattern of whose bytes is a value.
///
/// # Safety
///
/// Whoever implements it has checked that this is so and that the type has the size of the
/// system's own.
unsafe trait Numbers: Copy {}
// SAFETY: only integers and arrays of them, the size asserted above.
unsafe impl Numbers for BsdInfo {}
// SAFETY: as above.
unsafe impl Numbers for ShortInfo {}
// SAFETY: as above.
unsafe impl Numbers for VnodeInfo {}

fn id(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|pid| *pid > 0)
}

fn about<T: Numbers>(pid: u32, flavor: i32) -> Option<T> {
    let size = i32::try_from(size_of::<T>()).ok()?;
    let mut info = MaybeUninit::<T>::zeroed();
    // SAFETY: the buffer is `size` bytes long and writable for the length of the call.
    let filled = unsafe { proc_pidinfo(id(pid)?, flavor, 0, info.as_mut_ptr().cast(), size) };
    // SAFETY: zeroed before the call, and `Numbers` takes every pattern of bytes.
    (filled == size).then(|| unsafe { info.assume_init() })
}

pub(super) fn start_of(pid: u32) -> Option<u64> {
    /// `SZOMB`: it ended, and nobody has waited for it yet.
    const ENDED: u32 = 5;
    let info: BsdInfo = about(pid, PROC_PIDTBSDINFO)?;
    if info.status == ENDED {
        return None;
    }
    info.start_seconds
        .checked_mul(1_000_000)?
        .checked_add(info.start_micros)
}

fn text(signs: &[u8]) -> String {
    let end = signs.iter().position(|sign| *sign == 0);
    String::from_utf8_lossy(&signs[..end.unwrap_or(signs.len())]).into_owned()
}

pub(super) fn process(pid: u32) -> Option<Process> {
    let info: ShortInfo = about(pid, PROC_PIDT_SHORTBSDINFO)?;
    Some(Process {
        program: text(&info.name),
        argv: argv(pid).unwrap_or_default(),
    })
}

/// The arguments: their number, the path of the program, zeros, then the arguments, each with a
/// zero behind it.
fn argv(pid: u32) -> Option<Vec<String>> {
    let mut longest = 0_i32;
    let mut size = size_of::<i32>();
    let mut name = [CTL_KERN, KERN_ARGMAX];
    // SAFETY: `name` holds two parts, `longest` is `size` bytes long, and nothing is set.
    let asked = unsafe {
        sysctl(
            name.as_mut_ptr(),
            2,
            (&raw mut longest).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 {
        return None;
    }
    let mut bytes = vec![0_u8; usize::try_from(longest).ok()?];
    let mut size = bytes.len();
    let mut name = [CTL_KERN, KERN_PROCARGS2, id(pid)?];
    // SAFETY: `name` holds three parts, `bytes` is `size` bytes long, and nothing is set.
    let asked = unsafe {
        sysctl(
            name.as_mut_ptr(),
            3,
            bytes.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 {
        return None;
    }
    let (count, rest) = bytes.get(..size)?.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path = rest.iter().position(|sign| *sign == 0)?;
    let rest = &rest[path..];
    let first = rest.iter().position(|sign| *sign != 0)?;
    Some(
        rest[first..]
            .split(|sign| *sign == 0)
            .take(count)
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect(),
    )
}

pub(super) fn chain(pid: u32) -> Chain {
    // macOS has no namespaces of users or processes.
    let mut chain = Chain::default();
    let tty = about::<BsdInfo>(pid, PROC_PIDTBSDINFO)
        .map(|info| info.tty_device)
        .filter(|device| device >> 24 == FAR_SIDE)
        .map(|device| device & 0x00ff_ffff);
    let mut pid = pid;
    while chain.links.len() < LONGEST_CHAIN {
        let (Some(process), Some(info)) = (
            process(pid),
            about::<ShortInfo>(pid, PROC_PIDT_SHORTBSDINFO),
        ) else {
            break;
        };
        let first = chain.links.is_empty();
        chain.links.push(Link {
            pid,
            terminal: !first && tty.is_some_and(|index| holds_near_side(pid, index)),
            process,
        });
        if info.parent == 0 {
            break;
        }
        pid = info.parent;
    }
    chain
}

/// Whether the process has the side of the terminal open from which a person types into it.
fn holds_near_side(pid: u32, index: u32) -> bool {
    open_files(pid).into_iter().flatten().any(|file| {
        file.kind == PROX_FDTYPE_VNODE
            && device_of(pid, file.fd)
                .is_some_and(|device| device >> 24 == NEAR_SIDE && device & 0x00ff_ffff == index)
    })
}

fn open_files(pid: u32) -> Option<Vec<FdInfo>> {
    let pid = id(pid)?;
    // SAFETY: without a buffer the call writes nothing and says how many bytes it needs.
    let needed = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    // Room for a few that are opened between the two calls.
    let room = usize::try_from(needed).ok()? / size_of::<FdInfo>() + 16;
    let mut files = vec![FdInfo { fd: -1, kind: 0 }; room];
    let size = i32::try_from(room.checked_mul(size_of::<FdInfo>())?).ok()?;
    // SAFETY: the buffer is `size` bytes long and writable for the length of the call.
    let filled = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast(), size) };
    files.truncate(usize::try_from(filled).ok()? / size_of::<FdInfo>());
    Some(files)
}

fn device_of(pid: u32, fd: i32) -> Option<u32> {
    let size = i32::try_from(size_of::<VnodeInfo>()).ok()?;
    let mut info = MaybeUninit::<VnodeInfo>::zeroed();
    // SAFETY: the buffer is `size` bytes long and writable for the length of the call.
    let filled = unsafe {
        proc_pidfdinfo(
            id(pid)?,
            fd,
            PROC_PIDFDVNODEINFO,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // SAFETY: zeroed before the call, and `Numbers` takes every pattern of bytes.
    (filled == size).then(|| unsafe { info.assume_init() }.device_of_file)
}
