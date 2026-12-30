//! A child on Windows: started suspended in a job, which holds everything it starts.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{io::AsRawHandle, io::OwnedHandle, process::CommandExt},
    path::Path,
    process::{Command, ExitCode, Stdio as Pipe},
};

use tokio::{sync::oneshot, task::JoinHandle};
use windows_sys::Win32::{
    Foundation::HANDLE,
    System::{
        Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
            CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
        },
    },
};

use super::{Child, Ended, Stdio, Tell, own_program};
use crate::platform::{
    Stops,
    process::{owned, raw},
};

/// What the system starts by itself first, then what a shell has to read.
pub(super) const ENDINGS: [&[&str]; 2] = [&[".exe", ".com"], &[".cmd", ".bat"]];

pub(super) fn is_program(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|found| found.is_file())
}

#[expect(
    clippy::exit,
    reason = "a code of Windows has four bytes, and an `ExitCode` takes one of them"
)]
pub(super) fn end_with(code: i32) -> ExitCode {
    u8::try_from(code).map_or_else(|_| std::process::exit(code), ExitCode::from)
}

/// A child of this process. Until [`Self::release`] it does nothing, and ends when this process
/// does.
#[derive(Debug)]
pub(crate) struct Held {
    pid: u32,
    job: OwnedHandle,
    waiting: JoinHandle<()>,
    end: oneshot::Receiver<io::Result<std::process::ExitStatus>>,
    stops: Stops,
}

impl Held {
    /// Starts the child suspended, in a job of its own.
    pub(crate) fn start(child: &Child) -> io::Result<Self> {
        let stops = Stops::listen()?;
        // SAFETY: no attributes and no name are wanted, and the call gives a handle or null.
        let job = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })
            .ok_or_else(io::Error::last_os_error)?;
        limit(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        let mut command = Command::new(&child.program);
        command
            .args(&child.args)
            .current_dir(&child.folder)
            .creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
        for name in &child.remove {
            command.env_remove(name);
        }
        for (name, value) in &child.set {
            command.env(name, value.as_str());
        }
        if let Stdio::Files { out, err } = &child.stdio {
            command
                .stdin(Pipe::null())
                .stdout(output(out)?)
                .stderr(output(err)?);
        }
        let mut started = command.spawn()?;
        // SAFETY: both handles are open, and the process was started by this one.
        let assigned =
            unsafe { AssignProcessToJobObject(raw(&job), started.as_raw_handle() as HANDLE) };
        if assigned == 0 {
            let error = io::Error::last_os_error();
            started.kill()?;
            return Err(error);
        }
        let pid = started.id();
        let (tell, end) = oneshot::channel();
        let waiting = tokio::task::spawn_blocking(move || {
            // Whoever waited is gone only when this process ends.
            drop(tell.send(started.wait()));
        });
        Ok(Self {
            pid,
            job,
            waiting,
            end,
            stops,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Lets the child run, and outlive this process from here on.
    pub(crate) fn release(&mut self) -> io::Result<()> {
        limit(&self.job, 0)?;
        resume(self.pid)
    }

    /// Hands on what the console tells this process until the child has ended.
    pub(crate) async fn ended(&mut self) -> io::Result<Ended> {
        loop {
            tokio::select! {
                end = &mut self.end => {
                    let status = end.map_err(io::Error::other)??;
                    return Ok(Ended { code: status.code(), signal: None });
                }
                _event = self.stops.next() => self.tell(Tell::End),
            }
        }
    }

    pub(crate) fn tell(&self, what: Tell) {
        match what {
            Tell::Interrupt | Tell::End => {
                // SAFETY: the call takes numbers alone. The child is the head of the group with
                // its id. One without a console hears nothing and is ended by the job.
                unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.pid) };
            }
            Tell::Kill => {
                // SAFETY: the handle is one of a job that this process made.
                unsafe { TerminateJobObject(raw(&self.job), 1) };
            }
        }
    }

    /// Lets go of a child that has ended, `with_all` of what it started and left behind.
    pub(crate) fn bury(self, with_all: bool) {
        if with_all {
            self.tell(Tell::Kill);
        }
        self.waiting.abort();
    }
}

fn limit(job: &OwnedHandle, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: the handle is one of a job, and the structure is the one that this class names, with
    // its size.
    let set = unsafe {
        SetInformationJobObject(
            raw(job),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(size_of_val(&limits)).unwrap_or_default(),
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Wakes the threads of the process. A suspended one has a single one.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: the call takes numbers alone and gives a handle or an invalid one.
    let list = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })
        .ok_or_else(io::Error::last_os_error)?;
    let mut entry = THREADENTRY32 {
        dwSize: u32::try_from(size_of::<THREADENTRY32>()).unwrap_or_default(),
        ..Default::default()
    };
    // SAFETY: `list` is a snapshot, and `entry` says its own size as the call wants it.
    let mut more = unsafe { Thread32First(raw(&list), &raw mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: the call takes numbers alone and gives a handle or null.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            let thread = owned(thread).ok_or_else(io::Error::last_os_error)?;
            // SAFETY: the handle may wake its thread.
            if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        // SAFETY: as for the first one.
        more = unsafe { Thread32Next(raw(&list), &raw mut entry) };
    }
    Err(io::ErrorKind::NotFound.into())
}

fn output(file: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).create(true).open(file)
}

/// On Windows the child itself is started suspended, so nothing is ever started to wait.
pub(super) fn wait_and_become(_: impl Iterator<Item = OsString>) -> ExitCode {
    ExitCode::FAILURE
}

/// Starts this program once more with a life of its own, in a console that nobody sees. It leaves
/// the job of this process where the job allows it.
pub(crate) fn start_apart(args: &[&str], _: &str) -> io::Result<()> {
    let start = |flags| {
        Command::new(own_program()?)
            .args(args)
            .stdin(Pipe::null())
            .stdout(Pipe::null())
            .stderr(Pipe::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | flags)
            .spawn()
    };
    start(CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| start(0))
        .map(drop)
}
