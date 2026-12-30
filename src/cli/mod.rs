//! `cli`: the commands. It may use `client`, `platform`, `types` and `login::door`.

mod api;
#[cfg(feature = "seams")]
mod child;
#[cfg(feature = "seams")]
mod seam;
#[cfg(feature = "seams")]
mod start;
mod statusline;
mod which;

#[cfg(feature = "seams")]
use std::path::PathBuf;
use std::{ffi::OsString, process::ExitCode};

use clap::{Parser, Subcommand};

use crate::{
    client::Hosting,
    platform::{Home, errln},
    types::{private::HostKind, run::RunId},
};

#[derive(Debug, Parser)]
#[command(name = "clauth", version, arg_required_else_help = true)]
struct Cli {
    #[cfg(feature = "seams")]
    #[command(flatten)]
    seams: seam::Flags,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(hide = true)]
    Api(api::Args),

    /// Run clauth in the background, with no window
    // PLACEHOLDER(copy): the sentence above
    Daemon,

    /// Print the profile a plain `claude` uses
    // PLACEHOLDER(copy): the sentence above
    Which {
        /// Emit JSON instead of the plain name.
        #[arg(long)]
        json: bool,
        /// Resolve the account a running process spends instead, by pid
        #[arg(long, value_name = "PID")]
        pid: Option<u32>,
    },

    /// The status line tap: take the 5h/7d usage Claude Code hands its status line, then run the
    /// command after `--` on the same input and pass its output through. Prints nothing without one.
    #[command(hide = true)]
    Statusline {
        /// The status line command to run on the same input.
        #[arg(last = true)]
        command: Vec<OsString>,
    },

    /// Hosts while its terminal is open and no daemon runs: what a window does, without one.
    #[command(name = "__host-window", hide = true)]
    HostWindow,

    /// The process beside a child. An engine starts one, or a start becomes one.
    #[command(name = "__runner", hide = true)]
    Runner { run: String },

    #[cfg(feature = "seams")]
    #[command(name = "__start", hide = true)]
    Start(start::Args),

    #[cfg(feature = "seams")]
    #[command(name = "__child", hide = true)]
    Child {
        script: PathBuf,
        /// What a harness would get.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    #[cfg(feature = "seams")]
    #[command(name = "__seam", hide = true)]
    Seam {
        #[command(subcommand)]
        ask: seam::Ask,
    },
}

/// What a command came to, when it is not an error with a sentence.
type Outcome = Result<ExitCode, String>;

/// Reads the arguments of the process and runs their command. `hosting` puts an engine into this
/// process when one is needed and there is none.
pub fn main(hosting: &dyn Hosting) -> ExitCode {
    let cli = Cli::parse();
    #[cfg(feature = "seams")]
    cli.seams.set();
    match run(cli.command, hosting) {
        Ok(code) => code,
        Err(sentence) => {
            errln!("{sentence}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command, hosting: &dyn Hosting) -> Outcome {
    match command {
        Command::Api(args) => api::run(&args)
            .map(|()| ExitCode::SUCCESS)
            .map_err(|error| error.to_string()),
        Command::Daemon => hosting.stay(HostKind::Daemon).map(|()| ExitCode::SUCCESS),
        Command::HostWindow => hosting.stay(HostKind::Window).map(|()| ExitCode::SUCCESS),
        Command::Which { json, pid } => which::run(json, pid, hosting),
        Command::Statusline { command } => Ok(statusline::run(&command, hosting)),
        Command::Runner { run } => {
            hosting.carry(&RunId::new(run).map_err(|error| error.to_string())?)
        }
        #[cfg(feature = "seams")]
        Command::Start(args) => start::run(args, hosting),
        #[cfg(feature = "seams")]
        Command::Child { script, args } => child::run(&script, &args),
        #[cfg(feature = "seams")]
        Command::Seam { ask } => seam::run(ask),
    }
}

/// The home of the person who runs this command.
fn home() -> Result<Home, String> {
    Home::of_user().map_err(|error| error.to_string())
}
