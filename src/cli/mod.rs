//! `cli`: the commands. It may use `client`, `platform`, `types` and `login::door`.

mod api;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::platform::errln;

#[derive(Debug, Parser)]
#[command(name = "clauth", version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(hide = true)]
    Api(api::Args),
}

/// Reads the arguments of the process and runs their command.
pub fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Api(args) => api::run(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            errln!("{error}");
            ExitCode::FAILURE
        }
    }
}
