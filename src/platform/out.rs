//! Stdout that survives the reader leaving.
//!
//! Rust ignores `SIGPIPE`, so a write into a pipe whose reader is gone comes back `EPIPE` and
//! `println!` panics on it. The handling lives at the emitter instead: [`outln!`] and [`out!`]
//! end the run at exit 0 on stdout, [`errln!`] drops the line on stderr, and neither panics.
//! A bare `println!` or `eprintln!` under `src/` is the bug this module exists to stop, and a
//! guard test fails on one.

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
    use super::{Wrote, write_chunk};
    use std::io::{Error, ErrorKind, Write};

    /// A writer that fails every write with `kind`, the way a pipe whose reader has exited fails.
    struct Failing(ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(Error::from(self.0))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(Error::from(self.0))
        }
    }

    /// A writer that takes the bytes but fails the flush, where a prompt's `EPIPE` surfaces.
    struct FlushFails(ErrorKind);

    impl Write for FlushFails {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(Error::from(self.0))
        }
    }

    /// The regression: a reader leaving comes back as an outcome, not a panic.
    #[test]
    fn a_closed_reader_is_an_outcome_not_a_panic() {
        let mut failing = Failing(ErrorKind::BrokenPipe);
        assert_eq!(
            write_chunk(&mut failing, format_args!("a line"), true, "stdout"),
            Wrote::ReaderGone
        );
        assert_eq!(
            write_chunk(&mut failing, format_args!("prompt: "), false, "stdout"),
            Wrote::ReaderGone,
            "the prompt form reports it too"
        );
        assert_eq!(
            write_chunk(
                &mut FlushFails(ErrorKind::BrokenPipe),
                format_args!("p: "),
                false,
                "stdout"
            ),
            Wrote::ReaderGone,
            "including when only the flush hits the closed pipe"
        );
        assert_eq!(
            write_chunk(&mut failing, format_args!("a line"), true, "stderr"),
            Wrote::ReaderGone,
            "the stderr half classifies it the same"
        );
    }

    /// Only `EPIPE` is the reader leaving; a full disk behind a redirect is this run failing.
    #[test]
    #[should_panic(expected = "failed printing to stdout")]
    fn any_other_write_failure_still_panics() {
        write_chunk(
            &mut Failing(ErrorKind::StorageFull),
            format_args!("a line"),
            true,
            "stdout",
        );
    }

    #[test]
    #[should_panic(expected = "failed printing to stderr")]
    fn a_full_disk_behind_a_stderr_redirect_still_panics() {
        write_chunk(
            &mut Failing(ErrorKind::StorageFull),
            format_args!("a line"),
            true,
            "stderr",
        );
    }

    #[test]
    fn a_reachable_reader_gets_the_bytes() {
        let mut buf: Vec<u8> = Vec::new();
        assert_eq!(
            write_chunk(&mut buf, format_args!("hi {}", 1), true, "stdout"),
            Wrote::Yes
        );
        assert_eq!(
            write_chunk(&mut buf, format_args!("p: "), false, "stdout"),
            Wrote::Yes
        );
        assert_eq!(String::from_utf8(buf).unwrap(), "hi 1\np: ");
    }
}
