//! What clauth's own programs tell each other and what the engine keeps: no part of the contract,
//! left out of the public files.
//!
//! What stands in a file or in the database here is opened by every later 1.x: a field may be
//! added, none may change its meaning.

pub mod chat;
mod config;
mod run;
mod usage;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use config::{Config, ConfigKey, ConfigWrite, Expected, KeyWrite, ProfileEntry, Written};
pub use run::{
    ChildNote, EndNote, FromRunner, HomeNote, LaunchNote, ProcessRef, RUN_FILES, RunSecrets,
    RunnerNote, ToRunner,
};
pub use usage::{
    AccountFacts, Alert, Day, KeptAccount, KeptFigure, KeptUsage, Landed, Point, Read, Says, Seen,
    Series, Source, Spends, Sum, Try, UsageRow, Verdict,
};

use super::{
    action::{Action, ActionId},
    common::{Harness, Json, Time},
    question::QuestionId,
    run::RunId,
    setting::SettingId,
};

/// The header in which a private message says which clauth sent it.
pub const VERSION_HEADER: &str = "clauth-version";

/// The version of this clauth.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether that clauth understands this one's private messages: major and minor are the same.
pub fn speaks_with(other: &str) -> bool {
    let minor = |version: &str| {
        let mut parts = version.split('.').map(ToOwned::to_owned);
        Some((parts.next()?, parts.next()?))
    };
    minor(other).is_some_and(|other| Some(other) == minor(VERSION))
}

/// What an engine lives in. A later one takes over from an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    /// One command, for its call.
    Command,
    /// A window, while it is open.
    Window,
    Daemon,
}

impl HostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Window => "window",
            Self::Daemon => "daemon",
        }
    }
}

/// `state/engine.json`: who took the lock last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineNote {
    pub pid: u32,
    /// When that process began, in the system's own count.
    pub started: Option<u64>,
    pub host: HostKind,
    pub instance: String,
    pub since: Time,
    /// Its clauth. `None` for one that did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// The body of `POST /private/claim`. It keeps its form for all of 1.x.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub host: HostKind,
}

/// The lines with which a claim is answered: the first at once, the second when the holder let
/// go. The connection breaks without it when the holder died.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimLine {
    /// Who holds the lock, and whether it lets go for the claimant.
    Holder { note: EngineNote, yields: bool },
    /// The lock is free, or will be in a moment.
    LetGo,
}

/// One usage window as a status line shows it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SeenWindow {
    /// Percent.
    pub used: f64,
    /// Seconds since 1970.
    pub resets_at: i64,
}

impl SeenWindow {
    /// `None` for figures that say nothing.
    pub fn new(used: f64, resets_at: f64) -> Option<Self> {
        let valid = used.is_finite() && used >= 0.0 && resets_at.is_finite() && resets_at > 0.0;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a number too large for it becomes the largest one"
        )]
        valid.then_some(Self {
            used,
            resets_at: resets_at.floor() as i64,
        })
    }
}

/// The body of `POST /private/readings`, and what a file in `state/readings` holds: the figures of a
/// session's last reply. The session's id is the name of the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub v: u32,
    pub session: String,
    /// The file of the chat.
    pub chat: String,
    #[serde(rename = "5h", default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<SeenWindow>,
    #[serde(rename = "7d", default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<SeenWindow>,
}

/// A reading in a form that only a later clauth knows. It stays for that one.
#[derive(Debug, Clone, Copy)]
pub struct OfLater;

impl Reading {
    /// The form of a reading that this build writes.
    pub const V: u32 = 1;

    /// The reading in the file of this session, `None` when that holds none.
    pub fn in_file(bytes: &[u8], session: &str) -> Result<Option<Self>, OfLater> {
        let body: serde_json::Value = serde_json::from_slice(bytes).unwrap_or_default();
        if body["v"].as_u64() > Some(Self::V.into()) {
            return Err(OfLater);
        }
        let reading = serde_json::from_value(body).ok();
        Ok(reading.filter(|reading: &Self| reading.v == Self::V && reading.session == session))
    }

    /// Two resets this many seconds apart are the same window: a status line has whole seconds,
    /// other sources have parts of them, and one source does not always give the same second.
    pub const SAME_WINDOW_S: i64 = 600;

    /// Whether this one says nothing that `taken` did not say: no later window, and no higher
    /// share in the same one.
    pub fn adds_nothing_to(&self, taken: &Self) -> bool {
        let is_said = |mine: Option<SeenWindow>, theirs: Option<SeenWindow>| {
            mine.is_none_or(|mine| {
                theirs.is_some_and(|theirs| {
                    let later = mine.resets_at.saturating_sub(theirs.resets_at);
                    later < -Self::SAME_WINDOW_S
                        || (later <= Self::SAME_WINDOW_S && mine.used <= theirs.used)
                })
            })
        };
        self.chat == taken.chat
            && is_said(self.five_hour, taken.five_hour)
            && is_said(self.seven_day, taken.seven_day)
    }
}

/// The answer of `GET /private/which`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Which {
    /// The name of the profile.
    pub profile: Option<String>,
    pub source: Option<String>,
    pub harness: Option<Harness>,
}

/// What stands at the login of a profile, without a word of the login itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoginSeen {
    /// When the login was written last. `None`: there is none.
    pub changed_at: Option<Time>,
    /// The runs whose login could not go into the store and lies beside it.
    pub unplaced: Vec<RunId>,
    /// The names of the secret entries of `profile.env`.
    pub secret_env: Vec<String>,
}

/// An action as the engine keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptAction {
    /// Counts the actions of this home, in the order in which they were written down.
    pub seq: u64,
    pub action: Action,
    /// A digest of what was asked for: the same id with another one is another action.
    pub digest: String,
    /// What it still has to do outside the engine. Gone once it is settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<KeptEffect>,
    /// Set while it waits for a person. Its effect begins with the yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<KeptWait>,
}

/// An action that waits for the answer to its question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptWait {
    pub question: QuestionId,
    /// Then it is called off.
    pub until: Time,
}

/// An effect that was written down before it began.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptEffect {
    pub name: String,
    pub may_repeat: MayRepeat,
    /// What it needs to begin again. Never a secret.
    pub with: Json,
}

/// What an engine does with an effect that the one before it had begun, or was about to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MayRepeat {
    /// Runs it again: done twice is the same as done once.
    Yes,
    /// Calls the outcome unknown: it may have happened, and a second time would be another one.
    No,
}

/// A row that the engine writes beside the objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Action(Box<KeptAction>),
    /// The action leaves nothing behind, and its id is free.
    ForgetAction {
        id: ActionId,
        seq: u64,
    },
    /// Every settled action that was asked for before.
    ForgetActionsBefore(Time),
    Usage(UsageRow),
    /// The value that an action gave a setting last, as clients see it. `None`: it was reset.
    SettingSet {
        setting: SettingId,
        value: Option<Value>,
    },
}

/// What the database held when it was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub hosts: Vec<super::host::Host>,
    pub slots: Vec<super::slot::Slot>,
    pub runs: Vec<super::run::Run>,
    pub questions: Vec<super::question::Question>,
    pub notifications: Vec<super::notification::Notification>,
    pub usage: KeptUsage,
    /// What an action gave each setting last.
    pub settings: BTreeMap<SettingId, Value>,
    /// Those that are open, and the newest others, in their order.
    pub actions: Vec<KeptAction>,
    /// The first number that no action has.
    pub next_seq: u64,
}
