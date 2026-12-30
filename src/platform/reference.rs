//! Which process a stored reference names, and whether that one still runs.

use std::io;

use super::process;
use crate::types::private::ProcessRef;

/// Whether a process still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Life {
    Lives,
    Dead,
    /// It ran on another computer, or where this process cannot look. Nobody may clean up after it.
    Unknown,
}

/// Where this process runs: what a [`ProcessRef`] says beside the process itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Here {
    pub(super) computer: Option<String>,
    pub(super) boot: String,
    pub(super) space: Option<u64>,
}

/// The reference of a process that runs now.
pub(crate) fn reference(pid: u32) -> io::Result<ProcessRef> {
    let Here {
        computer,
        boot,
        space,
    } = system::here()?;
    let started = process::start_of(pid).ok_or(io::ErrorKind::NotFound)?;
    Ok(ProcessRef {
        computer,
        boot,
        space,
        pid,
        started,
    })
}

/// Whether that process still runs.
pub(crate) fn life_of(process: &ProcessRef) -> Life {
    system::here().map_or(Life::Unknown, |here| {
        judge(process, &here, process::start_of(process.pid))
    })
}

/// The same, over what was found: `started` is when the process with this id began, `None` when
/// there is none.
fn judge(process: &ProcessRef, here: &Here, started: Option<u64>) -> Life {
    if process.boot == here.boot {
        if process.space != here.space {
            Life::Unknown
        } else if started == Some(process.started) {
            Life::Lives
        } else {
            Life::Dead
        }
    } else if process.computer.is_some() && process.computer == here.computer {
        // The computer was started again since, and nothing outlives that.
        Life::Dead
    } else {
        Life::Unknown
    }
}

/// Waits until that process is gone. It returns at once for one of which nobody knows.
pub(crate) async fn end_of(process: &ProcessRef) -> io::Result<()> {
    while life_of(process) == Life::Lives {
        system::wait_for(process).await?;
    }
    Ok(())
}

/// Waits until the system has something to say about this handle.
#[cfg(unix)]
async fn readable(handle: std::os::fd::OwnedFd) -> io::Result<()> {
    use tokio::io::{Interest, unix::AsyncFd};
    // SAFETY: the handle owns its descriptor, which stays open and the same one until the
    // `AsyncFd` that holds it is dropped.
    let handle = unsafe { AsyncFd::register_with_interest(handle, Interest::READABLE) };
    drop(handle.map_err(io::Error::from)?.readable().await?);
    Ok(())
}

#[cfg(target_os = "linux")]
mod system {
    use std::{fs, io, os::unix::fs::MetadataExt};

    use rustix::process::{Pid, PidfdFlags, pidfd_open};

    use super::{Here, Life, ProcessRef, life_of};

    pub(super) fn here() -> io::Result<Here> {
        let id = |file| {
            let text = fs::read_to_string(file)?;
            Ok::<_, io::Error>(text.trim().to_owned())
        };
        Ok(Here {
            computer: id("/etc/machine-id").ok().filter(|id| !id.is_empty()),
            boot: id("/proc/sys/kernel/random/boot_id")?,
            space: Some(fs::metadata("/proc/self/ns/pid")?.ino()),
        })
    }

    pub(super) async fn wait_for(process: &ProcessRef) -> io::Result<()> {
        let pid = i32::try_from(process.pid).ok().and_then(Pid::from_raw);
        let pid = pid.ok_or(io::ErrorKind::InvalidInput)?;
        let handle = match pidfd_open(pid, PidfdFlags::NONBLOCK) {
            Ok(handle) => handle,
            Err(rustix::io::Errno::SRCH) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        // The id may have changed hands before it was opened.
        if life_of(process) == Life::Lives {
            super::readable(handle).await?;
        }
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod system {
    use std::{ffi::c_void, io, os::fd::OwnedFd};

    use rustix::{
        event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue},
        process::Pid,
    };

    use super::{Here, Life, ProcessRef, life_of};

    pub(super) fn here() -> io::Result<Here> {
        Ok(Here {
            computer: computer(),
            boot: boot()?,
            space: None,
        })
    }

    fn computer() -> Option<String> {
        #[repr(C)]
        struct Span {
            seconds: i64,
            nanos: i64,
        }
        unsafe extern "C" {
            fn gethostuuid(id: *mut u8, longest: *const Span) -> i32;
        }
        let mut id = [0_u8; 16];
        let longest = Span {
            seconds: 2,
            nanos: 0,
        };
        // SAFETY: the call writes 16 bytes, which `id` has, and `longest` is a whole `timespec`
        // that bounds its wait.
        let failed = unsafe { gethostuuid(id.as_mut_ptr(), &raw const longest) } != 0;
        (!failed).then(|| hex::encode(id))
    }

    /// `kern.bootsessionuuid`, a new one at each start of the system.
    fn boot() -> io::Result<String> {
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const i8,
                old: *mut c_void,
                old_size: *mut usize,
                new: *mut c_void,
                new_size: usize,
            ) -> i32;
        }
        let mut text = [0_u8; 64];
        let mut size = text.len();
        // SAFETY: the name ends in a zero, `text` is `size` bytes long and writable, and nothing
        // is set.
        let failed = unsafe {
            sysctlbyname(
                c"kern.bootsessionuuid".as_ptr().cast(),
                text.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        if failed {
            return Err(io::Error::last_os_error());
        }
        let text = text.get(..size).unwrap_or_default();
        let text = String::from_utf8_lossy(text);
        Ok(text.trim_end_matches('\0').to_owned())
    }

    pub(super) async fn wait_for(process: &ProcessRef) -> io::Result<()> {
        match queue_for(process) {
            // The id may have changed hands before it was asked for.
            Ok(queue) if life_of(process) == Life::Lives => super::readable(queue).await,
            Ok(_) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// A queue that has something to say once the process has ended.
    fn queue_for(process: &ProcessRef) -> Result<OwnedFd, rustix::io::Errno> {
        let pid = i32::try_from(process.pid).ok().and_then(Pid::from_raw);
        let pid = pid.ok_or(rustix::io::Errno::INVAL)?;
        let queue = kqueue()?;
        let filter = EventFilter::Proc {
            pid,
            flags: ProcessEvents::EXIT,
        };
        let wanted = [Event::new(
            filter,
            EventFlags::ADD | EventFlags::ONESHOT,
            std::ptr::null_mut(),
        )];
        let none: &mut [Event] = &mut [];
        // SAFETY: the event names no file descriptor that could be closed meanwhile. With no room
        // for an answer the call returns at once.
        unsafe { kevent(&queue, &wanted, none, None) }?;
        Ok(queue)
    }
}

#[cfg(windows)]
mod system {
    use std::{ffi::c_void, io};

    use windows_sys::{
        Win32::System::{
            Registry::{
                HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RRF_SUBKEY_WOW6464KEY, RegGetValueW,
            },
            Threading::{INFINITE, WaitForSingleObject},
        },
        core::PCWSTR,
        w,
    };

    use super::{Here, Life, ProcessRef, life_of};
    use crate::platform::process;

    pub(super) fn here() -> io::Result<Here> {
        let mut id = [0_u16; 64];
        let bytes = value(
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            (id.as_mut_ptr().cast(), size_of_val(&id)),
        );
        // The size counts the zero at the end.
        let text = id.get(..(bytes? / 2).saturating_sub(1)).unwrap_or_default();
        let computer = String::from_utf16_lossy(text);
        // The loader counts the starts of the system here.
        let mut starts = 0_u32;
        value(
            w!(
                "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters"
            ),
            w!("BootId"),
            RRF_RT_REG_DWORD,
            ((&raw mut starts).cast(), size_of_val(&starts)),
        )?;
        Ok(Here {
            boot: format!("{computer}:{starts}"),
            computer: Some(computer),
            space: None,
        })
    }

    /// Reads a value of the registry into the place, and says how many bytes it has.
    fn value(
        key: PCWSTR,
        name: PCWSTR,
        flags: REG_ROUTINE_FLAGS,
        (place, room): (*mut c_void, usize),
    ) -> io::Result<usize> {
        let mut size = u32::try_from(room).map_err(io::Error::other)?;
        // SAFETY: both names end in a zero, `place` is `size` bytes long and writable, and the
        // type of the value is not wanted.
        let failed = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                name,
                flags,
                std::ptr::null_mut(),
                place,
                &raw mut size,
            )
        };
        if failed != 0 {
            return Err(io::Error::from_raw_os_error(failed.cast_signed()));
        }
        usize::try_from(size).map_err(io::Error::other)
    }

    pub(super) async fn wait_for(process: &ProcessRef) -> io::Result<()> {
        let Some(handle) = process::open_to_wait(process.pid) else {
            return Ok(());
        };
        if life_of(process) != Life::Lives {
            return Ok(());
        }
        let waited = tokio::task::spawn_blocking(move || {
            // SAFETY: the handle is open for the length of the call and may be waited for.
            unsafe { WaitForSingleObject(process::raw(&handle), INFINITE) }
        });
        waited.await.map(drop).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Protects a live session from being cleaned away, and a person from one that is shown for
    /// ever: only what is certain counts as dead.
    #[test]
    fn a_process_is_dead_only_where_somebody_can_know() {
        let here = Here {
            computer: Some("pc".to_owned()),
            boot: "b2".to_owned(),
            space: Some(7),
        };
        // The computer, the boot, the space, and when the process with this id began.
        for (computer, boot, space, started, life) in [
            (Some("pc"), "b2", 7, Some(100), Life::Lives),
            (Some("pc"), "b2", 7, None, Life::Dead),
            // The id was given to another process.
            (Some("pc"), "b2", 7, Some(101), Life::Dead),
            // Another boot, with an id and a time that fit by chance.
            (Some("pc"), "b1", 7, Some(100), Life::Dead),
            (Some("laptop"), "b1", 7, Some(100), Life::Unknown),
            (Some("laptop"), "b1", 7, None, Life::Unknown),
            // A container on the same computer: its ids are others.
            (Some("pc"), "b2", 8, None, Life::Unknown),
            (None, "b1", 7, None, Life::Unknown),
            (None, "b2", 7, None, Life::Dead),
        ] {
            let process = ProcessRef {
                computer: computer.map(ToOwned::to_owned),
                boot: boot.to_owned(),
                space: Some(space),
                pid: 42,
                started: 100,
            };
            assert_eq!(judge(&process, &here, started), life, "{process:?}");
        }
        assert_eq!(
            life_of(&reference(super::super::my_pid()).unwrap()),
            Life::Lives
        );
    }
}
