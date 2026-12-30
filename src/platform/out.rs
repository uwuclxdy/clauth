//! Stdout that survives the reader leaving.
//!
//! Rust ignores `SIGPIPE`, so a write into a pipe whose reader is gone comes back `EPIPE` and
//! `println!` panics on it. The handling lives at the emitter instead: [`outln!`] and [`out!`]
//! end the run at exit 0 on stdout, [`errln!`] drops the line on stderr, and neither panics.
//! A bare `println!` or `eprintln!` is the bug this module exists to stop: clippy denies both.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};

/// Whether a chunk reached its reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrote {
    /// The bytes landed.
    Yes,
    /// The reader closed the pipe. Nothing written after this can land either.
    ReaderGone,
}

/// Writes one chunk, flushing when it carries no newline of its own, and hands every outcome
/// back to the caller: [`Wrote::Yes`], [`Wrote::ReaderGone`] for an `EPIPE`, or the write error
/// itself.
pub(crate) fn write_chunk_result<W: Write>(
    writer: &mut W,
    args: Arguments<'_>,
    newline: bool,
) -> Result<Wrote, std::io::Error> {
    let written = if newline {
        writeln!(writer, "{args}")
    } else {
        write!(writer, "{args}").and_then(|()| writer.flush())
    };
    match written {
        Ok(()) => Ok(Wrote::Yes),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(Wrote::ReaderGone),
        Err(error) => Err(error),
    }
}

/// [`write_chunk_result`] with the panic contract the emitters want: a write error that is not
/// `EPIPE` — a full disk behind a redirect — panics exactly as `println!` did; `sink` names the
/// stream it was printing to.
pub(crate) fn write_chunk<W: Write>(
    writer: &mut W,
    args: Arguments<'_>,
    newline: bool,
    sink: &str,
) -> Wrote {
    match write_chunk_result(writer, args, newline) {
        Ok(wrote) => wrote,
        Err(error) => panic!("failed printing to {sink}: {error}"),
    }
}

/// One line on stdout for a process that has something to let go of first: a reader that left is
/// fine, and any other failure is handed back, where [`outln!`] would end the process on the spot.
pub(crate) fn say(args: Arguments<'_>) -> Result<(), std::io::Error> {
    say_to(&mut std::io::stdout().lock(), args)
}

fn say_to<W: Write>(writer: &mut W, args: Arguments<'_>) -> Result<(), std::io::Error> {
    write_chunk_result(writer, args, true).map(|_landed_or_left| ())
}

/// [`outln!`] / [`out!`] backend: a reader that left ends the run at exit 0.
#[expect(
    clippy::exit,
    reason = "a reader that left stdout ends the run at exit 0, not by failing"
)]
pub(crate) fn emit(args: Arguments<'_>, newline: bool) {
    if write_chunk(&mut std::io::stdout().lock(), args, newline, "stdout") == Wrote::ReaderGone {
        std::process::exit(0);
    }
}

/// [`errln!`] backend: a reader that left drops the line and returns, keeping the run's own exit
/// code.
pub(crate) fn emit_err(args: Arguments<'_>) {
    let _ = write_chunk(&mut std::io::stderr().lock(), args, true, "stderr");
}

/// One line on stdout: `println!` with a reader that is allowed to leave.
macro_rules! outln {
    ($($arg:tt)*) => {
        $crate::platform::emit(::std::format_args!($($arg)*), true)
    };
}
pub(crate) use outln;

/// Stdout with no trailing newline, flushed: the prompt form of [`outln!`].
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::platform::emit(::std::format_args!($($arg)*), false)
    };
}
pub(crate) use out;

/// One line on stderr: `eprintln!` with a reader that is allowed to leave.
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::platform::emit_err(::std::format_args!($($arg)*))
    };
}
pub(crate) use errln;

#[cfg(test)]
mod tests {
    use super::{Wrote, say_to, write_chunk, write_chunk_result};
    use std::io::{ErrorKind, Result, Write};

    /// A writer whose write and whose flush fail as given.
    struct Fails(Option<ErrorKind>, Option<ErrorKind>);

    impl Write for Fails {
        fn write(&mut self, buf: &[u8]) -> Result<usize> {
            self.0.map_or(Ok(buf.len()), |kind| Err(kind.into()))
        }

        fn flush(&mut self) -> Result<()> {
            self.1.map_or(Ok(()), |kind| Err(kind.into()))
        }
    }

    /// Protects a script that pipes clauth into `head`, which a panic would fail, and a person
    /// whose disk is full: taken for a reader that left, their file is cut short at exit 0.
    #[test]
    fn a_reader_that_left_is_told_from_a_full_disk() {
        let ends = |mut writer: Fails, newline| {
            write_chunk_result(&mut writer, format_args!("a"), newline).map_err(|e| e.kind())
        };
        let gone = Some(ErrorKind::BrokenPipe);
        let full = ErrorKind::StorageFull;
        assert_eq!(ends(Fails(gone, None), true), Ok(Wrote::ReaderGone));
        assert_eq!(ends(Fails(None, gone), false), Ok(Wrote::ReaderGone));
        assert_eq!(ends(Fails(Some(full), None), true), Err(full));
    }

    /// The same person, at the emitters themselves: they fail there.
    #[test]
    #[should_panic(expected = "failed printing to stdout")]
    fn a_full_disk_fails_the_run() {
        let mut full = Fails(Some(ErrorKind::StorageFull), None);
        write_chunk(&mut full, format_args!("a"), true, "stdout");
    }

    /// The same person, where the process lets go of the engine first.
    #[test]
    fn a_full_disk_is_no_reader_that_left_for_a_host_either() {
        let say = |kind| {
            let mut fails = Fails(Some(kind), None);
            say_to(&mut fails, format_args!("work")).map_err(|e| e.kind())
        };
        assert_eq!(say(ErrorKind::StorageFull), Err(ErrorKind::StorageFull));
        assert_eq!(say(ErrorKind::BrokenPipe), Ok(()));
    }
}
