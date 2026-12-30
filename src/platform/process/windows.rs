//! Processes on Windows: a snapshot of the system's list.

use std::{ffi::c_void, os::windows::io::FromRawHandle, os::windows::io::OwnedHandle};

use windows_sys::{
    Wdk::System::Threading::NtQueryInformationProcess,
    Win32::{
        Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                GetExitCodeProcess, GetProcessTimes, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            },
        },
    },
};

use super::{Chain, LONGEST_CHAIN, Link, Process};

/// `ProcessConsoleHostProcess`: the id of the console host of a process, with two flags in it.
const CONSOLE_HOST: i32 = 49;

/// `ProcessCommandLineInformation`: a `UNICODE_STRING` whose signs stand right behind it.
const COMMAND_LINE: i32 = 60;

/// What stands above every service. A chain that ends there belongs to no person.
const SERVICES: [&str; 2] = ["services.exe", "wininit.exe"];

struct Entry {
    pid: u32,
    parent: u32,
    program: String,
}

/// A handle that is closed when it is dropped, `None` for one that the system did not give.
pub(crate) fn owned(handle: HANDLE) -> Option<OwnedHandle> {
    (!handle.is_null() && handle != INVALID_HANDLE_VALUE)
        // SAFETY: the system just gave this handle to this caller, and nobody else closes it.
        .then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(crate) fn raw(handle: &OwnedHandle) -> HANDLE {
    use std::os::windows::io::AsRawHandle;
    handle.as_raw_handle()
}

fn open(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: the call takes numbers alone and gives a handle or null.
    owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
}

fn every_process() -> Vec<Entry> {
    // SAFETY: the call takes numbers alone and gives a handle or an invalid one.
    let Some(list) = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or_default(),
        ..Default::default()
    };
    let mut entries = Vec::new();
    // SAFETY: `list` is a snapshot, and `entry` says its own size as the call wants it.
    let mut more = unsafe { Process32FirstW(raw(&list), &raw mut entry) };
    while more != 0 {
        let name = &entry.szExeFile;
        let end = name.iter().position(|sign| *sign == 0);
        entries.push(Entry {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            program: String::from_utf16_lossy(&name[..end.unwrap_or(name.len())]),
        });
        // SAFETY: as for the first one.
        more = unsafe { Process32NextW(raw(&list), &raw mut entry) };
    }
    entries
}

pub(super) fn start_of(pid: u32) -> Option<u64> {
    let handle = open(pid)?;
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle may ask for this, and the four places are writable and apart.
    let told = unsafe {
        GetProcessTimes(
            raw(&handle),
            &raw mut *created,
            &raw mut *exited,
            &raw mut *kernel,
            &raw mut *user,
        )
    };
    let mut code = 0;
    // SAFETY: the handle may ask for this, and `code` is writable.
    let is_there = unsafe { GetExitCodeProcess(raw(&handle), &raw mut code) } != 0
        // One that ended stays there for as long as somebody has it open.
        && code == STILL_ACTIVE.cast_unsigned();
    (told != 0 && is_there)
        .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Opens the process to wait for its end, `None` when there is none.
pub(crate) fn open_to_wait(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: the call takes numbers alone and gives a handle or null.
    owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) })
}

fn known(entry: &Entry) -> Process {
    Process {
        program: entry
            .program
            .to_ascii_lowercase()
            .trim_end_matches(".exe")
            .to_owned(),
        argv: command_line(entry.pid).map_or_else(Vec::new, |line| words(&line)),
    }
}

fn command_line(pid: u32) -> Option<String> {
    /// The length in bytes, the room in bytes, and the address of the signs.
    const HEAD: usize = 2 * size_of::<usize>();
    let handle = open(pid)?;
    // As many as a command line may have, in words so that the address in it is aligned.
    let mut buffer = vec![0_usize; (HEAD + 65_536) / size_of::<usize>()];
    let size = u32::try_from(size_of_val(buffer.as_slice())).ok()?;
    let mut written = 0;
    // SAFETY: the handle may ask for this, and the buffer is `size` bytes long and writable.
    let status = unsafe {
        NtQueryInformationProcess(
            raw(&handle),
            COMMAND_LINE,
            buffer.as_mut_ptr().cast::<c_void>(),
            size,
            &raw mut written,
        )
    };
    if status < 0 {
        return None;
    }
    let bytes: Vec<u8> = buffer.iter().flat_map(|word| word.to_ne_bytes()).collect();
    let length = usize::from(u16::from_ne_bytes([*bytes.first()?, *bytes.get(1)?]));
    let signs: Vec<u16> = bytes
        .get(HEAD..HEAD.checked_add(length)?)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect();
    Some(String::from_utf16_lossy(&signs))
}

/// The words of a command line, a quoted one whole. Good enough to find a program and its script.
fn words(line: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quoted = false;
    for sign in line.chars() {
        match sign {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => words.push(String::new()),
            _ => {
                if let Some(word) = words.last_mut() {
                    word.push(sign);
                }
            }
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

pub(super) fn process(pid: u32) -> Option<Process> {
    every_process()
        .iter()
        .find(|entry| entry.pid == pid)
        .map(known)
}

pub(super) fn chain(pid: u32) -> Chain {
    // Windows has no namespaces of users or processes.
    let mut chain = Chain::default();
    let entries = every_process();
    let first = pid;
    let mut pid = pid;
    let mut of_a_service = false;
    while chain.links.len() < LONGEST_CHAIN {
        let Some(entry) = entries.iter().find(|entry| entry.pid == pid) else {
            break;
        };
        if SERVICES
            .iter()
            .any(|name| entry.program.eq_ignore_ascii_case(name))
        {
            of_a_service = true;
            break;
        }
        chain.links.push(Link {
            pid,
            process: known(entry),
            terminal: false,
        });
        // The id of a parent that is gone may belong to a younger process by now.
        let (Some(above), Some(own)) = (start_of(entry.parent), start_of(pid)) else {
            break;
        };
        if above > own {
            break;
        }
        pid = entry.parent;
    }
    // The other side of a console is held by its host, which stands beside the chain, not in it.
    if let Some(host) = console_host(first).filter(|_| !of_a_service) {
        let process = entries.iter().find(|entry| entry.pid == host).map(known);
        chain.links.extend(process.map(|process| Link {
            pid: host,
            process,
            terminal: true,
        }));
    }
    chain
}

fn console_host(pid: u32) -> Option<u32> {
    let handle = open(pid)?;
    let mut host = 0_usize;
    let size = u32::try_from(size_of::<usize>()).ok()?;
    // SAFETY: the handle may ask for this, the place is `size` bytes long, and the length that
    // was written is not wanted.
    let status = unsafe {
        NtQueryInformationProcess(
            raw(&handle),
            CONSOLE_HOST,
            (&raw mut host).cast::<c_void>(),
            size,
            std::ptr::null_mut(),
        )
    };
    (status >= 0)
        .then(|| u32::try_from(host & !3).ok())
        .flatten()
        .filter(|host| *host != 0)
}
