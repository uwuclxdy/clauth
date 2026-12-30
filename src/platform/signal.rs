//! What asks this process to end.

use std::io;

#[cfg(unix)]
pub(crate) use on_unix::{Stops, unless_ignored};
#[cfg(windows)]
pub(crate) use on_windows::Stops;

#[cfg(unix)]
mod on_unix {
    use tokio::signal::unix::{Signal, SignalKind, signal};

    use super::io;

    /// The signals that ask a host to let go.
    #[derive(Debug)]
    pub(crate) struct Stops {
        terminate: Option<Signal>,
        interrupt: Option<Signal>,
        hang_up: Option<Signal>,
    }

    impl Stops {
        /// Listens from now on. One that this process was started to ignore stays ignored, as under
        /// `nohup`.
        pub(crate) fn listen() -> io::Result<Self> {
            Ok(Self {
                terminate: unless_ignored(SignalKind::terminate())?,
                interrupt: unless_ignored(SignalKind::interrupt())?,
                hang_up: unless_ignored(SignalKind::hangup())?,
            })
        }

        /// Waits for the next one and gives its name.
        pub(crate) async fn next(&mut self) -> &'static str {
            tokio::select! {
                () = heard(&mut self.terminate) => "SIGTERM",
                () = heard(&mut self.interrupt) => "SIGINT",
                () = heard(&mut self.hang_up) => "SIGHUP",
            }
        }
    }

    /// Listens for this signal from now on, unless the process was started to ignore it.
    pub(crate) fn unless_ignored(kind: SignalKind) -> io::Result<Option<Signal>> {
        if is_ignored(kind.as_raw_value()) {
            Ok(None)
        } else {
            signal(kind).map(Some)
        }
    }

    async fn heard(signal: &mut Option<Signal>) {
        let came = match signal {
            Some(signal) => signal.recv().await,
            None => None,
        };
        if came.is_none() {
            std::future::pending::<()>().await;
        }
    }

    #[cfg(target_os = "linux")]
    fn is_ignored(signal: i32) -> bool {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let mask = status
            .lines()
            .find_map(|line| line.strip_prefix("SigIgn:"))
            .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
        mask.is_some_and(|mask| (mask >> (signal - 1)) & 1 == 1)
    }

    #[cfg(not(target_os = "linux"))]
    fn is_ignored(signal: i32) -> bool {
        /// `struct sigaction` of macOS.
        #[repr(C)]
        struct Action {
            handler: usize,
            mask: u32,
            flags: i32,
        }
        const IGNORE: usize = 1;
        unsafe extern "C" {
            fn sigaction(signal: i32, new: *const Action, old: *mut Action) -> i32;
        }
        let mut old = Action {
            handler: 0,
            mask: 0,
            flags: 0,
        };
        // SAFETY: nothing new is set, and `old` is a whole, writable structure.
        let failed = unsafe { sigaction(signal, std::ptr::null(), &raw mut old) } != 0;
        !failed && old.handler == IGNORE
    }
}

#[cfg(windows)]
mod on_windows {
    use tokio::signal::windows::{CtrlBreak, CtrlC, CtrlClose, ctrl_break, ctrl_c, ctrl_close};

    use super::io;

    /// The events of the console that ask a host to let go.
    #[derive(Debug)]
    pub(crate) struct Stops {
        interrupt: CtrlC,
        stop: CtrlBreak,
        close: CtrlClose,
    }

    impl Stops {
        /// Listens from now on.
        pub(crate) fn listen() -> io::Result<Self> {
            Ok(Self {
                interrupt: ctrl_c()?,
                stop: ctrl_break()?,
                close: ctrl_close()?,
            })
        }

        /// Waits for the next one and gives its name.
        pub(crate) async fn next(&mut self) -> &'static str {
            tokio::select! {
                Some(()) = self.interrupt.recv() => "Ctrl+C",
                Some(()) = self.stop.recv() => "Ctrl+Break",
                Some(()) = self.close.recv() => "the end of the console",
                else => std::future::pending().await,
            }
        }
    }
}
