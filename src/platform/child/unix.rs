//! A child on Unix: a process group of its own, held on a pipe until it may run.

use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, PipeWriter, Read, Write},
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd},
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio as Pipe},
};

use rustix::{
    io::{FdFlags, fcntl_setfd},
    process::{
        Pid, Signal, WaitId, WaitIdOptions, WaitOptions, getpgrp, getpid, getsid,
        kill_current_process_group, kill_process_group, setsid, waitid, waitpid,
    },
    termios::{tcgetpgrp, tcsetpgrp},
};
use tokio::signal::unix::{Signal as Signals, SignalKind, signal};

use super::{Child, Ended, HOLD, Stdio, Tell, own_program};
use crate::platform::{errln, signal::unless_ignored};

pub(super) const ENDINGS: [&[&str]; 1] = [&[""]];

pub(super) fn is_program(file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
}

pub(super) fn end_with(code: i32) -> ExitCode {
    // A process ends with one byte.
    u8::try_from(code & 0xff).map_or(ExitCode::FAILURE, ExitCode::from)
}

/// A child of this process. Until [`Self::release`] it does nothing, and ends when this process
/// does.
#[derive(Debug)]
pub(crate) struct Held {
    pid: Pid,
    /// One byte opens the gate, its end without one ends the child.
    gate: Option<PipeWriter>,
    changed: Signals,
    relayed: Relayed,
    /// The child works in the terminal of this process.
    is_in_terminal: bool,
}

impl Held {
    /// Starts the child, held, as the head of a process group of its own.
    pub(crate) fn start(child: &Child) -> io::Result<Self> {
        let changed = signal(SignalKind::child())?;
        let relayed = Relayed::listen()?;
        let (waits, gate) = io::pipe()?;
        let number = waits.as_raw_fd();
        // On Linux a clauth that was replaced on the disk meanwhile still starts itself.
        let own = if cfg!(target_os = "linux") {
            PathBuf::from("/proc/self/exe")
        } else {
            own_program()?
        };
        let mut command = Command::new(own);
        command
            .arg(HOLD)
            .arg(number.to_string())
            .arg(&child.program)
            .args(&child.args)
            .current_dir(&child.folder)
            .process_group(0);
        for name in &child.remove {
            command.env_remove(name);
        }
        for (name, value) in &child.set {
            command.env(name, value.as_str());
        }
        let is_in_terminal = match &child.stdio {
            Stdio::Terminal => true,
            Stdio::Files { out, err } => {
                command
                    .stdin(Pipe::null())
                    .stdout(output(out)?)
                    .stderr(output(err)?);
                false
            }
        };
        let keep_open = move || {
            // SAFETY: the number names the reading end, which stays open until the child was
            // started.
            let waits = unsafe { BorrowedFd::borrow_raw(number) };
            fcntl_setfd(waits, FdFlags::empty()).map_err(io::Error::from)
        };
        // SAFETY: between fork and exec it makes one system call, which may be made there.
        unsafe { command.pre_exec(keep_open) };
        let pid = Pid::from_child(&command.spawn()?);
        // One that was started in the background of its shell takes the terminal once that lets it.
        if is_in_terminal && is_in_front(getpgrp()) {
            put_in_front(pid);
        }
        Ok(Self {
            pid,
            gate: Some(gate),
            changed,
            relayed,
            is_in_terminal,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid.as_raw_nonzero().get().cast_unsigned()
    }

    /// Lets the child run.
    pub(crate) fn release(&mut self) -> io::Result<()> {
        self.gate
            .take()
            .map_or(Ok(()), |mut gate| gate.write_all(b"."))
    }

    /// Hands on every signal until the child has ended. It stays there until [`Self::bury`].
    pub(crate) async fn ended(&mut self) -> io::Result<Ended> {
        loop {
            // `NOWAIT` leaves it there, so its id and its group's stay its own. One look asks for
            // both: macOS hands out a stop to a look that asks for the end alone, and only once.
            let look = WaitIdOptions::EXITED
                | WaitIdOptions::STOPPED
                | WaitIdOptions::NOHANG
                | WaitIdOptions::NOWAIT;
            match waitid(WaitId::Pid(self.pid), look)? {
                Some(status) if status.stopped() => self.stop_along(),
                Some(status) => {
                    return Ok(Ended {
                        code: status.exit_status(),
                        signal: status.terminating_signal(),
                    });
                }
                None => {}
            }
            tokio::select! {
                _ = self.changed.recv() => {}
                signal = self.relayed.next() => self.signal(signal),
            }
        }
    }

    pub(crate) fn tell(&self, what: Tell) {
        self.signal(match what {
            Tell::Interrupt => Signal::INT,
            Tell::End => Signal::TERM,
            Tell::Kill => Signal::KILL,
        });
    }

    fn signal(&self, signal: Signal) {
        // A group that is gone already heard the last word.
        let _gone = kill_process_group(self.pid, signal);
    }

    /// The person stopped the child in the terminal, or the system did, because it wanted the
    /// terminal from behind. This process stops with it, so that the shell takes over, and wakes it
    /// when the shell goes on. Where the shell has put this process in front already, the child
    /// only lacks the terminal.
    fn stop_along(&self) {
        if !self.is_in_terminal {
            return;
        }
        let own = getpgrp();
        if !is_in_front(own) {
            if is_in_front(self.pid) {
                put_in_front(own);
            }
            // Without a shell above nobody would wake it again.
            if getsid(None).is_ok_and(|session| session != getpid()) {
                let _stopped = kill_current_process_group(Signal::STOP);
            }
        }
        if is_in_front(own) {
            put_in_front(self.pid);
        }
        self.signal(Signal::CONT);
    }

    /// Lets go of a child that has ended, `with_all` of what it started and left behind, and takes
    /// the terminal back.
    pub(crate) fn bury(self, with_all: bool) {
        if with_all {
            self.signal(Signal::KILL);
        }
        // It has ended, so this waits for nothing.
        let _known = waitpid(Some(self.pid), WaitOptions::empty());
        if self.is_in_terminal && is_in_front(self.pid) {
            put_in_front(getpgrp());
        }
    }
}

/// The signals that a person or the system sends to this process and means for the child.
#[derive(Debug)]
struct Relayed([(Signal, Option<Signals>); 4]);

impl Relayed {
    fn listen() -> io::Result<Self> {
        Ok(Self([
            (Signal::INT, unless_ignored(SignalKind::interrupt())?),
            (Signal::TERM, unless_ignored(SignalKind::terminate())?),
            (Signal::HUP, unless_ignored(SignalKind::hangup())?),
            (Signal::QUIT, unless_ignored(SignalKind::quit())?),
        ]))
    }

    async fn next(&mut self) -> Signal {
        std::future::poll_fn(|cx| {
            for (signal, heard) in &mut self.0 {
                if let Some(heard) = heard
                    && heard.poll_recv(cx).is_ready()
                {
                    return std::task::Poll::Ready(*signal);
                }
            }
            std::task::Poll::Pending
        })
        .await
    }
}

fn is_in_front(group: Pid) -> bool {
    tcgetpgrp(io::stdin()).is_ok_and(|front| front == group)
}

/// Gives the terminal to this group. Whoever does it from behind is stopped for that, unless it
/// ignores the signal; nothing is started meanwhile that could inherit this.
fn put_in_front(group: Pid) {
    const IGNORE: usize = 1;
    unsafe extern "C" {
        #[link_name = "signal"]
        fn set_signal(signal: i32, handler: usize) -> usize;
    }
    let ttou = Signal::TTOU.as_raw();
    // SAFETY: 1 is `SIG_IGN`, and nobody else in this program handles this signal.
    let before = unsafe { set_signal(ttou, IGNORE) };
    // A terminal that is gone needs nobody in front.
    let _gone = tcsetpgrp(io::stdin(), group);
    // SAFETY: `before` is what the same call gave for this signal.
    unsafe { set_signal(ttou, before) };
}

fn output(file: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true).create(true).mode(0o600).open(file)
}

/// Waits at the gate, then becomes the program.
pub(super) fn wait_and_become(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let number = args.next().and_then(|number| number.to_str()?.parse().ok());
    let (Some(number), Some(program)) = (number, args.next()) else {
        return ExitCode::FAILURE;
    };
    // SAFETY: the runner left this descriptor open for this process, and nothing else here knows
    // of it. Another number is no gate, and reading it fails.
    let mut gate = unsafe { File::from_raw_fd(number) };
    if !matches!(gate.read(&mut [0]), Ok(1)) {
        return ExitCode::FAILURE;
    }
    drop(gate);
    let error = Command::new(&program).args(args).exec();
    errln!("{}: {error}", Path::new(&program).display());
    ExitCode::from(127)
}

/// Starts this program once more with a life of its own: neither the terminal nor the end of this
/// process reaches it. Nobody waits for it, and what becomes of it stands in its files.
pub(crate) fn start_apart(args: &[&str], name: &str) -> io::Result<()> {
    unsafe extern "C" {
        fn fork() -> i32;
        fn _exit(code: i32) -> !;
    }
    let own = own_program()?;
    let mut command = scope(name).map_or_else(
        || Command::new(&own),
        |mut scope| {
            scope.arg(&own);
            scope
        },
    );
    command
        .args(args)
        .stdin(Pipe::null())
        .stdout(Pipe::null())
        .stderr(Pipe::null());
    let leave = || {
        setsid()?;
        // SAFETY: the process has one thread here, a copy of the one that forked it.
        match unsafe { fork() } {
            -1 => Err(io::Error::last_os_error()),
            0 => Ok(()),
            // SAFETY: the process in the middle has nothing to tidy up. It ends on the spot, so the
            // one that goes on is nobody's child here.
            _ => unsafe { _exit(0) },
        }
    };
    // SAFETY: each of the three calls may be made between fork and exec.
    unsafe { command.pre_exec(leave) };
    command.spawn()?.wait().map(drop)
}

/// `systemd-run` with a scope of this name, where the user has a systemd of its own: without one
/// the end of the service that this process belongs to would take the other along.
fn scope(name: &str) -> Option<Command> {
    let there = env::var_os("XDG_RUNTIME_DIR").filter(|_| cfg!(target_os = "linux"))?;
    std::os::unix::net::UnixStream::connect(Path::new(&there).join("systemd/private")).ok()?;
    let mut command = Command::new(super::find_program("systemd-run")?);
    command
        .args(["--user", "--scope", "--collect", "--quiet", "--unit"])
        .args([name, "--"]);
    Some(command)
}
