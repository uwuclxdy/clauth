//! `app`: picks what this process is and puts it together. It may use every layer.

use std::process::ExitCode;

/// Runs the command that the process was started with.
pub fn main() -> ExitCode {
    crate::cli::main()
}
