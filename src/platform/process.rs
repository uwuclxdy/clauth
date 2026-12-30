//! What the system knows about a process and those above it.

#[cfg(target_os = "linux")]
#[path = "process/linux.rs"]
mod system;
#[cfg(all(unix, not(target_os = "linux")))]
#[path = "process/macos.rs"]
mod system;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod system;

#[cfg(windows)]
pub(super) use system::{open_to_wait, owned, raw};

/// More processes than ever stand above one. Of a chain that is longer nobody knows the rest.
const LONGEST_CHAIN: usize = 64;

/// One process, as far as this user may look at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Process {
    /// The name of its program, without the folder.
    pub(crate) program: String,
    /// Its arguments, the program first. Empty where the system does not tell.
    pub(crate) argv: Vec<String>,
}

/// One process of a chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) pid: u32,
    pub(crate) process: Process,
    /// Whether it is the terminal of the chain's first process: it holds the other side of that
    /// one's tty, or it is the login of a text console.
    pub(crate) terminal: bool,
}

/// A process and those above it, nearest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Chain {
    /// The first is the process itself. Empty when nothing could be read about it.
    pub(crate) links: Vec<Link>,
    /// It lives in another user or pid namespace than this process, or nobody can say: also where
    /// the chain is longer than it is followed.
    pub(crate) elsewhere: bool,
}

/// The process with this id, `None` when there is none, or none that this user may look at.
pub(crate) fn process(pid: u32) -> Option<Process> {
    system::process(pid)
}

/// When the process began, in the system's own count: together with the id it names one process.
/// `None` when it is gone.
pub(crate) fn start_of(pid: u32) -> Option<u64> {
    system::start_of(pid)
}

/// The id of this process.
pub(crate) fn my_pid() -> u32 {
    std::process::id()
}

/// The process and those above it.
pub(crate) fn chain(pid: u32) -> Chain {
    let started = start_of(pid);
    let mut chain = system::chain(pid);
    chain.elsewhere |= chain.links.len() >= LONGEST_CHAIN;
    // The id may belong to another process by now, which would be asked for in its place.
    if started.is_none() || start_of(pid) != started {
        return Chain {
            links: Vec::new(),
            elsewhere: true,
        };
    }
    chain
}
