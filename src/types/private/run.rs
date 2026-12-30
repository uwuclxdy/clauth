//! The files of a run, and what its runner and the engine tell each other. Nothing in `runs/` is a
//! secret: a value that is one stands in [`RunSecrets`] alone, below `logins/`.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::{
    common::{Extra, Harness, LaunchRole, Secret, Time},
    profile::ProfileId,
    run::{RunId, RunOutcome},
    session::SessionId,
};

/// The form of these files that this build writes. A later build raises it where an older one, whose
/// runner may live for weeks beside it, would do wrong with the file, and that one refuses it; a
/// field that an older one may pass over is only added, and is no date of TOML.
pub const RUN_FILES: u32 = 1;

/// Names one process for good: its id alone may belong to another one by now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRef {
    /// The computer, over every boot. `None` where it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    /// This start of the computer. No two computers have the same.
    pub boot: String,
    /// The space in which the id counts, where the system has several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<u64>,
    pub pid: u32,
    /// When it began, in the system's own count.
    pub started: u64,
}

/// `runs/<id>/launch.toml`: what the run was asked to be. Written before anything starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchNote {
    pub v: u32,
    pub run: RunId,
    pub session: SessionId,
    pub harness: Harness,
    pub profile: ProfileId,
    pub folder: PathBuf,
    pub role: LaunchRole,
    pub at: Time,
    /// The engine starts the runner, for a caller without a terminal.
    pub by_engine: bool,
    /// The run in which the caller stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The person's own words for every start, out of the settings.
    pub always: Vec<String>,
    /// The caller's own words.
    pub args: Vec<String>,
    /// The names of what [`RunSecrets`] holds.
    pub env: Vec<String>,
    /// The script that the made-up child runs in the place of the harness.
    #[cfg(feature = "seams")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<PathBuf>,
}

/// `logins/<profile id>/launch-<run>.toml`: the variables of the run with their values. It goes
/// with the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSecrets {
    pub v: u32,
    /// Out of the profile's settings.
    #[serde(default)]
    pub profile: BTreeMap<String, Secret>,
    /// Out of the launch.
    #[serde(default)]
    pub launch: BTreeMap<String, Secret>,
}

/// `runs/<id>/runner.toml`: who carries the run. It is placed once, by whoever comes first: a
/// second runner finds it and does nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerNote {
    pub v: u32,
    pub process: ProcessRef,
    /// Where the runner listens. `None` for an engine that settles a run that nobody ever carried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
}

/// `runs/<id>/child.toml`: the child. It runs only once this file is on the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildNote {
    pub v: u32,
    pub process: ProcessRef,
    pub at: Time,
}

/// `runs/<id>/home.toml`: which login the home of the run was linked to last, by its fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeNote {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// The login that is on its way into the store: a store that holds this one was changed by the
    /// run itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bringing: Option<String>,
    /// The home has a copy of its login, because no link could be put in the place of the file that
    /// its harness wrote. Nobody tries that again.
    #[serde(default)]
    pub is_copy: bool,
    /// The folder that the person chose for the harness, whose files the home shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PathBuf>,
    /// The file is written back again and again, also by an older runner.
    #[serde(flatten)]
    pub extra: Extra,
}

/// `runs/<id>/end.toml`: the last word about a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndNote {
    pub v: u32,
    pub outcome: RunOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<Time>,
    pub ended: Time,
    /// Its login could not go into the store, and lies beside it.
    pub unplaced: bool,
}

impl EndNote {
    /// The end of a run of which nothing better is known.
    pub fn crashed(started: Option<Time>, ended: Time) -> Self {
        Self {
            v: RUN_FILES,
            outcome: RunOutcome::Crashed,
            code: None,
            signal: None,
            started,
            ended,
            unplaced: false,
        }
    }
}

/// One line from the engine to a runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToRunner {
    Interrupt { ask: u64 },
    End { ask: u64 },
}

/// One line from a runner to the engine. What it means in full stands in the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FromRunner {
    /// The child runs.
    Started,
    /// The login of the profile is another one, or one was parked beside it.
    LoginTaken,
    /// What was asked for under this number was done.
    Did { ask: u64 },
    /// Everything is written, and the runner ends.
    Ended,
}
