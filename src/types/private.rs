//! What clauth's own programs tell each other and what the engine keeps: no part of the contract,
//! left out of the public files.
//!
//! What stands in a file or in the database here is opened by every later 1.x: a field may be
//! added, none may change its meaning.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    action::{Action, ActionId},
    common::{Harness, Json, Time},
    profile::ProfileId,
    usage::Usage,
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

impl Reading {
    /// The form of a reading that this build writes.
    pub const V: u32 = 1;

    /// Whether this one says nothing that `taken` did not say: no later window, and no higher
    /// share in the same one.
    pub fn adds_nothing_to(&self, taken: &Self) -> bool {
        let is_said = |mine: Option<SeenWindow>, theirs: Option<SeenWindow>| {
            mine.is_none_or(|mine| {
                theirs.is_some_and(|theirs| {
                    (mine.resets_at, mine.used) <= (theirs.resets_at, theirs.used)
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

/// A profile as `config/profiles.toml` has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub id: ProfileId,
    pub name: String,
    pub harness: Option<Harness>,
    pub note: Option<String>,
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

/// What became of a note that was to be written into `profiles.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteWrite {
    /// It stands there.
    Written,
    /// The file has no such profile any more.
    NoProfile,
    /// The file has another note than the one that was expected.
    Moved,
    /// The file is not what it should be, and was left alone.
    Unreadable,
    /// The disk took nothing. The file is as it was.
    NotSaved,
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
    /// The usage of a profile that was read, whole.
    Usage {
        profile: ProfileId,
        usage: Vec<Usage>,
    },
}

/// What the database held when it was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub hosts: Vec<super::host::Host>,
    pub slots: Vec<super::slot::Slot>,
    pub usage: BTreeMap<ProfileId, Vec<Usage>>,
    /// Those that are open, and the newest others, in their order.
    pub actions: Vec<KeptAction>,
    /// The first number that no action has.
    pub next_seq: u64,
}
