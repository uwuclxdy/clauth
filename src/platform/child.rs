//! A child and the process beside it: starting it held, handing it the terminal and the signals,
//! ending it with everything it started, and a start apart from this process.

use std::{
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use crate::types::common::Secret;

#[cfg(unix)]
#[path = "child/unix.rs"]
mod system;
#[cfg(windows)]
#[path = "child/windows.rs"]
mod system;

pub(crate) use system::{Held, start_apart};

/// A program with everything it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Variables of its own, over the ones of this process.
    pub set: Vec<(String, Secret)>,
    /// Variables of this process that it does not get.
    pub remove: Vec<String>,
    pub folder: PathBuf,
    pub stdio: Stdio,
}

/// Where a child reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stdio {
    /// In the terminal of this process, which is the child's until it ends.
    Terminal,
    /// It reads nothing, and writes into these files.
    Files { out: PathBuf, err: PathBuf },
}

/// How a child came to its end: one of both, or neither where the system does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ended {
    pub(crate) code: Option<i32>,
    pub(crate) signal: Option<i32>,
}

/// What the child and everything it started are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tell {
    Interrupt,
    /// To end in order.
    End,
    /// It cannot refuse this one.
    Kill,
}

/// How long a child has to end in order before it is ended.
pub(crate) const END_WITHIN: Duration = Duration::from_secs(15);

/// The first argument of a process that waits until its runner lets it become the child.
const HOLD: &str = "__hold";

/// Is the child that waits, when this process was started as one. It returns only where nothing
/// became of it.
pub(crate) fn be_held() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    (args.next()? == HOLD).then(|| system::wait_and_become(args))
}

/// Ends this process as the child ended: with its code, or 128 and the number of its signal.
/// Nothing may be left to do, because on Windows it may not return.
pub(crate) fn end_as(ended: Ended) -> ExitCode {
    system::end_with(
        ended
            .code
            .unwrap_or_else(|| 128 + ended.signal.unwrap_or_default()),
    )
}

/// Becomes this program with other arguments, where the system can. It returns only when that did
/// not work, and then this process goes on.
#[cfg(feature = "seams")]
pub(crate) fn become_own(args: &[OsString]) {
    #[cfg(unix)]
    if let Ok(own) = own_program() {
        use std::os::unix::process::CommandExt;
        drop(std::process::Command::new(own).args(args).exec());
    }
    #[cfg(windows)]
    let _ = args;
}

/// This very program, to start once more.
pub(crate) fn own_program() -> std::io::Result<PathBuf> {
    env::current_exe()
}

/// The folder in which this process stands.
#[cfg(feature = "seams")]
pub(crate) fn current_folder() -> std::io::Result<PathBuf> {
    env::current_dir()
}

/// Whether a person types into this process.
pub(crate) fn has_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

/// The value of a variable of this process.
pub(crate) fn variable(name: &str) -> Option<OsString> {
    env::var_os(name)
}

/// The program with this name in the folders of `PATH`.
pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    find_in(&env::var_os("PATH")?, name, system::is_program)
}

/// The first of these names in each folder; on Windows a native program in any folder comes before
/// a script in any, because a script is run by a shell that reads its arguments once more.
fn find_in(path: &OsStr, name: &str, is_program: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    system::ENDINGS.iter().find_map(|endings| {
        env::split_paths(path)
            .filter(|folder| folder.is_absolute())
            .flat_map(|folder| {
                let named = |ending| folder.join(format!("{name}{ending}"));
                endings.iter().map(named).collect::<Vec<_>>()
            })
            .find(|file| is_program(file))
    })
}
