//! `harness::child`: the one place where the arguments and the variables of a child are put
//! together. Each harness gives its row, one function composes. `runner` may use this part of
//! `harness` and no other.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::{
    login::LoginKind,
    platform::{Child, Stdio, find_program},
    types::{
        common::{Harness, LaunchRole, Secret},
        private::{LaunchNote, RunSecrets},
    },
};

/// What one harness gives.
struct Row {
    harness: Harness,
    program: &'static str,
    /// The variable that leads it to its home.
    home: &'static str,
    /// Every variable that would change where it signs in or what it signs in with. Nobody but the
    /// row itself sets one.
    managed: &'static [&'static str],
    login: LoginKind,
    args: fn(&LaunchNote) -> Vec<String>,
}

static ROWS: [Row; 2] = [
    Row {
        harness: Harness::Claude,
        program: "claude",
        home: "CLAUDE_CONFIG_DIR",
        managed: &[
            "CLAUDE_CONFIG_DIR",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_CUSTOM_HEADERS",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
            "CLAUDE_CODE_EFFORT_LEVEL",
        ],
        login: LoginKind {
            file: ".credentials.json",
            is_login: is_json,
        },
        args: |launch| {
            launch
                .model
                .iter()
                .flat_map(|model| ["--model".to_owned(), model.clone()])
                .collect()
        },
    },
    Row {
        harness: Harness::Codex,
        program: "codex",
        home: "CODEX_HOME",
        managed: &[
            "CODEX_HOME",
            "CODEX_SQLITE_HOME",
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "CODEX_REFRESH_TOKEN_URL_OVERRIDE",
            "CODEX_REVOKE_TOKEN_URL_OVERRIDE",
            "CODEX_APP_SERVER_LOGIN_CLIENT_ID",
        ],
        login: LoginKind {
            file: "auth.json",
            is_login: is_json,
        },
        args: |launch| {
            launch
                .model
                .iter()
                .flat_map(|model| ["--model".to_owned(), model.clone()])
                .collect()
        },
    },
];

/// The variables of a terminal's pane and of a session. A child that is not in that pane, or not
/// what that session runs, does not get them.
const OF_THE_PARENT: [&str; 7] = [
    "HERDR_ENV",
    "HERDR_SOCKET_PATH",
    "HERDR_PANE_ID",
    "HERDR_TAB_ID",
    "HERDR_WORKSPACE_ID",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
];

/// What clauth 0.20 set in its children. Nobody reads one any more.
const OF_CLAUTH_0: [&str; 7] = [
    "CLAUTH_MCP_DEPTH",
    "CLAUTH_DELEGATE_SESSION_ID",
    "CLAUTH_DELEGATE_JOB_ID",
    "CLAUTH_HERDR_RESTORE",
    "CLAUTH_DEGRADE_NOTICE",
    "CLAUTH_DEGRADE_MARKER",
    "CLAUTH_OPERATOR_CODEX_HOME",
];

/// Why no child can be put together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoChild {
    /// This build starts no such harness.
    Unsupported,
    /// Its program is in no folder of `PATH`.
    Missing(&'static str),
}

impl std::fmt::Display for NoChild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("This version of clauth does not have this yet."),
            Self::Missing(program) => write!(f, "{program} is not in PATH."), // PLACEHOLDER(copy)
        }
    }
}

impl std::error::Error for NoChild {}

fn is_json(login: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(login).is_ok()
}

fn row(harness: &Harness) -> Option<&'static Row> {
    ROWS.iter().find(|row| row.harness == *harness)
}

/// How the login of this harness is kept, `None` for one that this build does not start.
pub fn login_of(harness: &Harness) -> Option<LoginKind> {
    row(harness).map(|row| row.login)
}

/// The variables that nobody may set for a child, of every harness.
pub fn managed_names() -> impl Iterator<Item = &'static str> {
    ROWS.iter().flat_map(|row| row.managed).copied()
}

/// The folder that the person chose for this harness, out of the variable that leads there. One in
/// `clauths_own` is the home of another run.
pub fn chosen_folder(
    harness: &Harness,
    variable: impl Fn(&str) -> Option<OsString>,
    clauths_own: &Path,
) -> Option<PathBuf> {
    let folder = PathBuf::from(variable(row(harness)?.home)?);
    (folder.is_absolute() && !folder.starts_with(clauths_own)).then_some(folder)
}

/// Puts a child together. `outer` are the variables that the run in which the caller stands got
/// from its own profile, launch and harness. What the child inherits beside these is the
/// environment of the runner.
pub fn put_together(
    launch: &LaunchNote,
    secrets: &RunSecrets,
    outer: &[String],
    home: &Path,
    stdio: Stdio,
) -> Result<Child, NoChild> {
    let row = row(&launch.harness).ok_or(NoChild::Unsupported)?;
    let (program, first) = program(row, launch)?;
    let is_apart = launch.by_engine || launch.role == LaunchRole::Delegate;
    let remove = managed_names()
        .chain(OF_CLAUTH_0)
        .chain(OF_THE_PARENT.into_iter().filter(|_| is_apart))
        .map(ToOwned::to_owned)
        .chain(outer.iter().cloned())
        .collect();
    // The later one wins, and the harness's own comes last: nothing leads it out of its home.
    let mut set = BTreeMap::new();
    set.extend(secrets.profile.clone());
    set.extend(secrets.launch.clone());
    set.insert(row.home.to_owned(), Secret::new(home.to_string_lossy()));
    let args = first
        .into_iter()
        .chain((row.args)(launch))
        .chain(launch.always.iter().cloned())
        .chain(launch.args.iter().cloned())
        .collect();
    Ok(Child {
        program,
        args,
        set: set.into_iter().collect(),
        remove,
        folder: launch.folder.clone(),
        stdio,
    })
}

/// The program, and what has to stand before every argument.
#[cfg_attr(
    not(feature = "seams"),
    expect(unused_variables, reason = "a test's script stands in the launch")
)]
fn program(row: &Row, launch: &LaunchNote) -> Result<(PathBuf, Vec<String>), NoChild> {
    #[cfg(feature = "seams")]
    if let Some(script) = &launch.script {
        let own = crate::platform::own_program().map_err(|_| NoChild::Missing(row.program))?;
        let first = vec!["__child".to_owned(), script.to_string_lossy().into_owned()];
        return Ok((own, first));
    }
    let program = find_program(row.program).ok_or(NoChild::Missing(row.program))?;
    Ok((program, Vec::new()))
}

// The made-up child stands in for a program that is not on every computer.
#[cfg(all(test, feature = "seams"))]
mod tests;
