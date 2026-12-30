//! Processes on Linux: `/proc`.

use std::{fs, path::PathBuf};

use super::{Chain, LONGEST_CHAIN, Link, Process};

/// The numbers of a terminal's far side start here, 256 to each of eight.
const FAR_SIDES: std::ops::RangeInclusive<u32> = 136..=143;
/// The text consoles and the serial lines.
const CONSOLES: u32 = 4;

/// What one line of `/proc/<pid>/stat` says.
struct Stat {
    has_ended: bool,
    parent: u32,
    tty: Tty,
    start: u64,
}

#[derive(Clone, Copy)]
enum Tty {
    None,
    /// The far side of the terminal with this index.
    Far(u32),
    Console,
}

fn place(pid: u32, what: &str) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/{what}"))
}

fn stat(pid: u32) -> Option<Stat> {
    let line = fs::read(place(pid, "stat")).ok()?;
    let line = String::from_utf8_lossy(&line);
    // The name stands in parentheses and may hold any sign, so the fields are counted from the
    // last one: the third field is the first behind it.
    let (_, fields) = line.rsplit_once(") ")?;
    let fields: Vec<&str> = fields.split_ascii_whitespace().collect();
    let field = |nth: usize| fields.get(nth - 3);
    let tty: i32 = field(7)?.parse().ok()?;
    Some(Stat {
        has_ended: matches!(*field(3)?, "Z" | "X" | "x"),
        parent: field(4)?.parse().ok()?,
        tty: tty_of(tty.cast_unsigned()),
        start: field(22)?.parse().ok()?,
    })
}

fn tty_of(device: u32) -> Tty {
    let major = (device >> 8) & 0xfff;
    let minor = (device & 0xff) | ((device >> 12) & 0xfff00);
    if FAR_SIDES.contains(&major) {
        Tty::Far((major - FAR_SIDES.start()) * 256 + minor)
    } else if major == CONSOLES {
        Tty::Console
    } else {
        Tty::None
    }
}

pub(super) fn start_of(pid: u32) -> Option<u64> {
    // One that ended and that nobody has waited for yet still stands there.
    stat(pid)
        .filter(|stat| !stat.has_ended)
        .map(|stat| stat.start)
}

/// The name that the system keeps for it, at most 15 signs.
fn program(pid: u32) -> Option<String> {
    let name = fs::read(place(pid, "comm")).ok()?;
    Some(String::from_utf8_lossy(&name).trim_end().to_owned())
}

pub(super) fn process(pid: u32) -> Option<Process> {
    // A thread has a folder there too, though no listing shows it.
    let status = fs::read_to_string(place(pid, "status")).ok()?;
    let group = status
        .lines()
        .find_map(|line| line.strip_prefix("Tgid:"))?
        .trim();
    if group.parse() != Ok(pid) {
        return None;
    }
    let line = fs::read(place(pid, "cmdline")).unwrap_or_default();
    let line = line.strip_suffix(b"\0").unwrap_or(&line);
    let argv = if line.is_empty() {
        Vec::new()
    } else {
        line.split(|sign| *sign == 0)
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect()
    };
    Some(Process {
        program: program(pid)?,
        argv,
    })
}

/// The user a process acts as. The owner of its folder would not say it: that is root for one that
/// changed its user.
fn user(pid: u32) -> Option<u32> {
    let status = fs::read_to_string(place(pid, "status")).ok()?;
    let line = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    line.split_ascii_whitespace().nth(1)?.parse().ok()
}

pub(super) fn chain(pid: u32) -> Chain {
    let mut chain = Chain {
        links: Vec::new(),
        elsewhere: !["user", "pid"].iter().all(|kind| shares(pid, kind)),
    };
    let Some(mut stat) = stat(pid) else {
        return chain;
    };
    let tty = stat.tty;
    let mut pid = pid;
    while chain.links.len() < LONGEST_CHAIN {
        let Some(process) = process(pid) else {
            break;
        };
        let above = stat.parent;
        let first = chain.links.is_empty();
        chain.links.push(Link {
            pid,
            terminal: !first && is_terminal(pid, &process.program, above, tty),
            process,
        });
        if above == 0 {
            break;
        }
        let Some(next) = self::stat(above) else {
            break;
        };
        (pid, stat) = (above, next);
    }
    chain
}

/// Whether both live in the same namespace of this kind.
fn shares(pid: u32, kind: &str) -> bool {
    let of = |pid: &str| fs::read_link(format!("/proc/{pid}/ns/{kind}")).ok();
    let own = of("self");
    own.is_some() && of(&pid.to_string()) == own
}

fn is_terminal(pid: u32, program: &str, above: u32, tty: Tty) -> bool {
    match tty {
        Tty::None => false,
        // Only root's own login counts: anybody can name a program `login`.
        Tty::Console => program == "login" && user(pid) == Some(0),
        Tty::Far(index) => holds_near_side(pid, index) || is_ssh_session(program, above),
    }
}

/// Whether the process has the side of the terminal open from which a person types into it.
fn holds_near_side(pid: u32, index: u32) -> bool {
    let Ok(open) = fs::read_dir(place(pid, "fd")) else {
        return false;
    };
    open.flatten().any(|entry| {
        let is_near_side = fs::read_link(entry.path())
            .is_ok_and(|to| to.ends_with("ptmx") && to.starts_with("/dev"));
        is_near_side && {
            let about = place(pid, "fdinfo").join(entry.file_name());
            fs::read_to_string(about).is_ok_and(|about| {
                about
                    .lines()
                    .find_map(|line| line.strip_prefix("tty-index:"))
                    .is_some_and(|said| said.trim().parse() == Ok(index))
            })
        }
    })
}

/// The server of a login from outside keeps what it has open to itself. It is known by its name
/// below root's own: a program of this user cannot get such a parent.
fn is_ssh_session(program: &str, above: u32) -> bool {
    program.starts_with("sshd")
        && self::program(above).is_some_and(|above| above.starts_with("sshd"))
        && user(above) == Some(0)
}
