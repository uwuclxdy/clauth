//! Points at which a test ends this process as `kill -9` does, the times at which it held the lock,
//! and callers that are all the person at the computer. Without the feature `seams` none of it does anything, and nothing can ask for it.

/// The row of an action is committed, its effect has not begun.
pub(crate) const ROW_COMMITTED: &str = "row-committed";
/// The new file lies beside the old one.
pub(crate) const FILE_STAGED: &str = "file-staged";
/// The new file stands in the place of the old one, nobody wrote that down yet.
pub(crate) const FILE_RENAMED: &str = "file-renamed";
/// The outcome is committed, nobody was told.
pub(crate) const OUTCOME_COMMITTED: &str = "outcome-committed";
/// Some of a commit's changes are out.
pub(crate) const PUBLISHING: &str = "publishing";
/// New actions are refused, nothing else happened yet.
pub(crate) const REFUSING: &str = "refusing";
/// Every effect ended and is committed.
pub(crate) const DRAINED: &str = "drained";
/// The streams heard the end.
pub(crate) const SAID_BYE: &str = "said-bye";
/// The database is closed.
pub(crate) const DATABASE_CLOSED: &str = "database-closed";
/// The socket is closed, the lock is held.
pub(crate) const SOCKET_CLOSED: &str = "socket-closed";
/// A reading out of a file is on its way in.
pub(crate) const TAKING_READING: &str = "taking-reading";
/// A reading out of a file is committed, its file lies there.
pub(crate) const READING_COMMITTED: &str = "reading-committed";
/// The new pages of chats are in the transaction, which is not committed.
pub(crate) const CHATS_WRITING: &str = "chats-writing";
/// They are committed.
pub(crate) const CHATS_WRITTEN: &str = "chats-written";

/// A login that a harness wrote was read, nothing is written yet.
pub(crate) const LOGIN_READ: &str = "login-read";
/// It is written down which login goes into the store.
pub(crate) const LOGIN_NOTED: &str = "login-noted";
/// The login stands in the store, the harness's file in its home.
pub(crate) const LOGIN_PLACED: &str = "login-placed";
/// The new link lies beside the harness's file.
pub(crate) const LOGIN_LINKED: &str = "login-linked";
/// The link and the harness's file changed places, and were not compared yet.
pub(crate) const LOGIN_EXCHANGED: &str = "login-exchanged";
/// The login is back, the home still stands.
pub(crate) const HOME_ENDS: &str = "home-ends";
/// A deleted profile has its mark, its login lies where it was.
pub(crate) const DELETE_MARKED: &str = "delete-marked";
/// One file of a deleted profile was moved.
pub(crate) const DELETE_MOVED: &str = "delete-moved";
/// A deleted profile is out of `profiles.toml`, its login still lies aside.
pub(crate) const DELETE_NAMELESS: &str = "delete-nameless";
/// Nothing is left of a deleted profile but the action that says so.
pub(crate) const DELETE_DONE: &str = "delete-done";
/// The runner of a run stands in its folder.
pub(crate) const RUN_CLAIMED: &str = "run-claimed";
/// The child waits, nobody could know of it.
pub(crate) const CHILD_HELD: &str = "child-held";
/// The child stands in the folder of its run and does not run yet.
pub(crate) const CHILD_WRITTEN: &str = "child-written";
/// The home of the run is gone, its end is not written.
pub(crate) const RUN_HOMELESS: &str = "run-homeless";

#[cfg(feature = "seams")]
pub use with_seams::{End, call_everybody_the_desk, end_at, write_times_to};
#[cfg(feature = "seams")]
pub(crate) use with_seams::{Held, end_by, groups, is_everybody_the_desk, reach, stands_behind};
#[cfg(not(feature = "seams"))]
pub(crate) use without::{Held, is_everybody_the_desk, reach};

#[cfg(not(feature = "seams"))]
mod without {
    pub(crate) fn reach(_: &str) {}

    pub(crate) fn is_everybody_the_desk() -> bool {
        false
    }

    #[derive(Debug)]
    pub(crate) struct Held;

    impl Held {
        pub(crate) fn since_now() -> Self {
            Self
        }
    }
}

#[cfg(feature = "seams")]
mod with_seams {
    use std::{
        path::{Path, PathBuf},
        str::FromStr,
        sync::{
            OnceLock,
            atomic::{AtomicBool, AtomicU32, Ordering},
        },
    };

    use crate::platform::{Clock, append_line};

    static END: OnceLock<End> = OnceLock::new();
    static TIMES: OnceLock<PathBuf> = OnceLock::new();
    static DESK: AtomicBool = AtomicBool::new(false);

    /// A point and the how-manieth time it is reached: `file-staged`, `file-staged:3`.
    #[derive(Debug, Clone)]
    pub struct End {
        point: String,
        after: u32,
        reached: std::sync::Arc<AtomicU32>,
    }

    impl FromStr for End {
        type Err = std::num::ParseIntError;

        fn from_str(text: &str) -> Result<Self, Self::Err> {
            let (point, after) = match text.split_once(':') {
                Some((point, after)) => (point, after.parse()?),
                None => (text, 1),
            };
            Ok(Self {
                point: point.to_owned(),
                after,
                reached: std::sync::Arc::default(),
            })
        }
    }

    /// Ends this process at that point.
    pub fn end_at(end: End) {
        drop(END.set(end));
    }

    /// Adds one line to the file for each time this process held the lock: from when until when, in
    /// nanoseconds of the boot time.
    pub fn write_times_to(file: &Path) {
        drop(TIMES.set(file.to_path_buf()));
    }

    /// Takes every caller for the person at the computer: a test may run where nobody sits.
    pub fn call_everybody_the_desk() {
        DESK.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_everybody_the_desk() -> bool {
        DESK.load(Ordering::Relaxed)
    }

    pub(crate) fn reach(point: &str) {
        let Some(end) = END.get().filter(|end| end.point == point) else {
            return;
        };
        if end.reached.fetch_add(1, Ordering::SeqCst) + 1 == end.after {
            kill_self();
        }
    }

    #[cfg(unix)]
    fn kill_self() {
        use rustix::process::{Signal, getpid, kill_process};
        kill_process(getpid(), Signal::KILL).expect("a process may end itself");
        loop {
            std::thread::park();
        }
    }

    /// Ends this process as this signal would, if nobody had listened for it.
    #[cfg(unix)]
    pub(crate) fn end_by(signal: &str) {
        use rustix::process::{Signal, getpid, kill_process};
        unsafe extern "C" {
            #[link_name = "signal"]
            fn set_signal(signal: i32, handler: usize) -> usize;
        }
        let signal = match signal {
            "SIGINT" => Signal::INT,
            "SIGHUP" => Signal::HUP,
            _ => Signal::TERM,
        };
        // SAFETY: 0 is `SIG_DFL`, and the process is about to end by it.
        unsafe { set_signal(signal.as_raw(), 0) };
        kill_process(getpid(), signal).expect("a process may end itself");
    }

    #[cfg(windows)]
    pub(crate) fn end_by(_: &str) {
        /// `STATUS_CONTROL_C_EXIT`, with which a console program ends that does not listen.
        const BY_THE_CONSOLE: u32 = 0xC000_013A;
        #[expect(
            clippy::exit,
            reason = "it stands for the end by an event of the console"
        )]
        std::process::exit(BY_THE_CONSOLE.cast_signed());
    }

    /// The process group of this process, and the one in front of its terminal.
    pub(crate) fn groups() -> (Option<i32>, Option<i32>) {
        #[cfg(unix)]
        {
            use rustix::{process::getpgrp, termios::tcgetpgrp};
            let front = tcgetpgrp(std::io::stdin()).ok();
            let number = |group: rustix::process::Pid| group.as_raw_nonzero().get();
            (Some(number(getpgrp())), front.map(number))
        }
        #[cfg(windows)]
        (None, None)
    }

    /// The path of what this stream reads or writes, `None` where the system does not say.
    #[cfg(unix)]
    pub(crate) fn stands_behind(stream: impl std::os::fd::AsFd) -> Option<PathBuf> {
        #[cfg(target_vendor = "apple")]
        {
            use std::os::unix::ffi::OsStringExt;
            let path = rustix::fs::getpath(stream).ok()?.into_bytes();
            Some(std::ffi::OsString::from_vec(path).into())
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            use std::os::fd::AsRawFd;
            let number = stream.as_fd().as_raw_fd();
            std::fs::read_link(format!("/proc/self/fd/{number}")).ok()
        }
    }

    #[cfg(windows)]
    pub(crate) fn stands_behind(_: impl std::io::IsTerminal) -> Option<PathBuf> {
        None
    }

    #[cfg(windows)]
    fn kill_self() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: the handle of the current process is always valid and needs no closing.
        let this = unsafe { GetCurrentProcess() };
        // SAFETY: `this` is a valid handle that may end its process.
        unsafe { TerminateProcess(this, 1) };
        loop {
            std::thread::park();
        }
    }

    #[derive(Debug)]
    pub(crate) struct Held(u128);

    impl Held {
        pub(crate) fn since_now() -> Self {
            Self(Clock::real().boot().as_nanos())
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            if let Some(file) = TIMES.get() {
                let now = Clock::real().boot().as_nanos();
                append_line(file, &format!("{} {now}", self.0)).expect("the test's file takes it");
            }
        }
    }
}
