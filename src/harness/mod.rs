//! `harness`: the drivers of the harnesses and the readers of their chats. It may use `wire`, `login`, `platform` and `types`.

pub(crate) mod chat;
pub mod child;
pub(crate) mod claude;

use std::path::Path;

use crate::{platform::Process, types::common::Harness};

/// What each harness is started as: the names of its program, a part of the path where it installs
/// itself, and the package whose script an interpreter runs.
struct Driver {
    harness: Harness,
    program: &'static str,
    installed_in: Option<&'static str>,
    package: Option<&'static str>,
}

const DRIVERS: [Driver; 3] = [
    Driver {
        harness: Harness::Claude,
        program: "claude",
        installed_in: Some("/claude/versions/"),
        package: Some("/@anthropic-ai/claude-code/"),
    },
    Driver {
        harness: Harness::Codex,
        program: "codex",
        installed_in: None,
        package: Some("/@openai/codex/"),
    },
    Driver {
        harness: Harness::Agy,
        program: "agy",
        installed_in: None,
        package: None,
    },
];

/// The programs that run the script of a package.
const INTERPRETERS: [&str; 3] = ["node", "bun", "deno"];

/// Which harness these arguments start, by the program alone: an editor whose argument names
/// `claude` is none.
pub(crate) fn started_by(argv: &[String]) -> Option<Harness> {
    let program = with_slashes(argv.first()?);
    let name = name_of(&program)?;
    let script = argv
        .get(1)
        .filter(|_| INTERPRETERS.contains(&name))
        .map(|script| with_slashes(script));
    DRIVERS
        .iter()
        .find(|driver| {
            driver.program == name
                || driver
                    .installed_in
                    .is_some_and(|part| program.contains(part))
                || script
                    .as_ref()
                    .zip(driver.package)
                    .is_some_and(|(script, package)| script.contains(package))
        })
        .map(|driver| driver.harness.clone())
}

/// Which harness this process is, its own name counted too: a script has the name of its
/// interpreter in the arguments.
pub(crate) fn of(process: &Process) -> Option<Harness> {
    started_by(&process.argv).or_else(|| {
        DRIVERS
            .iter()
            .find(|driver| driver.program == process.program)
            .map(|driver| driver.harness.clone())
    })
}

/// The path as every system but Windows writes it.
fn with_slashes(path: &str) -> String {
    path.replace('\\', "/")
}

fn name_of(program: &str) -> Option<&str> {
    let name = Path::new(program).file_name()?.to_str()?;
    Some(name.strip_suffix(".exe").unwrap_or(name))
}
