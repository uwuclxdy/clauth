//! Work beside the loop: a thread that does one thing after the other, a call that may panic, and
//! the program that a person put behind a command of clauth.

use std::{
    cell::Cell,
    ffi::OsString,
    io::{self, Read, Write},
    panic::{self, AssertUnwindSafe},
    process::{Child, Command, Stdio},
    sync::{
        Once,
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
};

use tokio::sync::oneshot;

type Job = Box<dyn FnOnce() + Send>;

/// A thread that does one job after the other, in the order in which they came.
#[derive(Debug)]
pub(crate) struct Worker {
    jobs: Sender<Job>,
    thread: JoinHandle<()>,
}

impl Worker {
    /// Starts one under this name.
    pub(crate) fn start(name: &str) -> io::Result<Self> {
        let (jobs, todo): (Sender<Job>, Receiver<Job>) = channel();
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                for job in todo {
                    job();
                }
            })?;
        Ok(Self { jobs, thread })
    }

    /// Puts a job at the end of the line. What it gives comes back through the receiver, which
    /// hears nothing when the job panicked.
    pub(crate) fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (tell, told) = oneshot::channel();
        let job: Job = Box::new(move || {
            // One job that panics, and says so on stderr, does not take the ones behind it along.
            if let Ok(done) = panic::catch_unwind(AssertUnwindSafe(job)) {
                // Nobody may be waiting any more; the job was done all the same.
                drop(tell.send(done));
            }
        });
        // The thread ends only after `finish`, which takes the worker away from everybody.
        drop(self.jobs.send(job));
        told
    }

    /// Waits until every job is done. It blocks.
    pub(crate) fn finish(self) {
        drop(self.jobs);
        drop(self.thread.join());
    }
}

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Runs `call` and turns a panic in it into its message, which nobody sees on the screen.
pub(crate) fn caught<T>(call: impl FnOnce() -> T) -> Result<T, String> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let shown = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !QUIET.get() {
                shown(info);
            }
        }));
    });
    let before = QUIET.replace(true);
    let result = panic::catch_unwind(AssertUnwindSafe(call));
    QUIET.set(before);
    result.map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
            .unwrap_or_else(|| "a panic".to_owned())
    })
}

/// Starts the program and gives it `head`, then what is left of `rest`. Its output goes where this
/// process's own would. One that ends without reading all of it is fine.
pub(crate) fn relay(
    program: &OsString,
    args: &[OsString],
    head: &[u8],
    rest: &mut impl Read,
) -> io::Result<Child> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()?;
    if let Some(mut pipe) = child.stdin.take() {
        drop(
            pipe.write_all(head)
                .and_then(|()| io::copy(rest, &mut pipe)),
        );
    }
    Ok(child)
}

/// Starts a program of the person's and does not wait for it: it says nothing, and one that hangs
/// is in nobody's way.
pub(crate) fn run_beside(program: &str, args: &[String]) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        // A host without a console would give the program a window of its own.
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    // Somebody has to ask how it ended, or it stays in the list of processes.
    std::thread::Builder::new()
        .name("clauth-alert".to_owned())
        .spawn(move || drop(child.wait()))?;
    Ok(())
}
