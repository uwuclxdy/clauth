//! What passes between the adapters, the core and the database about usage.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use super::Reading;
use crate::types::{
    common::{Date, Id, Number, Time},
    profile::{LimitReset, ProfileAccountPlanState, ProfileId},
    usage::Usage,
};

/// Where figures come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    /// It stands in the database, so it never changes.
    pub name: &'static str,
    /// The provider whose figures these are, by its id.
    pub vendor: &'static str,
    pub says: Says,
}

/// How much a source says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    /// An answer to clauth's own question, with every figure that the vendor has.
    Everything,
    /// An answer too, with the figures that count for this one question.
    ItsPart,
    /// What came along with a session's reply. It only adds to an answer.
    Along,
}

/// What the reply to one question means.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    /// Each id once, in an order of their own.
    pub figures: Vec<Usage>,
    /// The ids of the figures that the reply names and nobody can read: they are not in `figures`.
    pub unread: Vec<String>,
    pub account: AccountFacts,
    /// The banked resets. `None`: the reply does not speak of them.
    pub resets: Option<Vec<LimitReset>>,
    /// `None` for a good answer. A refusal can carry figures too.
    pub verdict: Option<Verdict>,
}

/// What a vendor says about the account behind a login. `None`: this reply does not say it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountFacts {
    pub id: Option<String>,
    /// Its email, or the name that the vendor gives it.
    pub name: Option<String>,
    pub plan: Option<String>,
    /// The vendor's own word for how much the plan gives.
    pub tier: Option<String>,
    pub state: Option<ProfileAccountPlanState>,
    /// Whether the plan has a window of 5 hours at all.
    pub has_short_window: Option<bool>,
}

impl AccountFacts {
    /// These, and what they do not say as `other` has it.
    pub fn or(self, other: Self) -> Self {
        Self {
            id: self.id.or(other.id),
            name: self.name.or(other.name),
            plan: self.plan.or(other.plan),
            tier: self.tier.or(other.tier),
            state: self.state.or(other.state),
            has_short_window: self.has_short_window.or(other.has_short_window),
        }
    }
}

/// Why a reply is no good answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The vendor itself refuses the login or the key.
    Rejected,
    /// The organisation has no plan that serves, with the state that this means.
    NoPlan(ProfileAccountPlanState),
    /// The session at the vendor's console is over. The key is good.
    ConsoleEnded,
    Limited {
        /// As the vendor said it.
        until: Option<Time>,
    },
    /// Everything else. It says nothing about the login.
    Failed,
}

/// Something that was read, for the core.
#[derive(Debug, Clone)]
pub struct Landed {
    /// `None`: whoever a plain `claude` uses.
    pub on: Option<ProfileId>,
    pub source: Source,
    /// When it was true: the time of the question, or of the reply that it came along with.
    pub at: Time,
    pub read: Read,
    /// The status line's reading that this was, whose file may go now.
    pub file: Option<Reading>,
}

/// The account that a profile spends at one vendor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spends {
    pub vendor: String,
    /// The key of the [`KeptAccount`].
    pub account: String,
    /// Since when, by the login. What was true before belongs to another login.
    pub since: Time,
    /// The vendor refused this profile's login.
    #[serde(default)]
    pub is_refused: bool,
}

/// An account at a vendor, with everything that was read of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptAccount {
    pub facts: AccountFacts,
    pub figures: Vec<KeptFigure>,
    pub resets: Option<Vec<LimitReset>>,
    /// What became of the last question of each source.
    pub tries: BTreeMap<String, Try>,
    /// When the last answer with every figure was true. What came along before it, of a figure that
    /// it does not name, counts no more.
    pub answered_at: Option<Time>,
    /// No source has answered for longer than one may take, worked out from the rest.
    #[serde(skip)]
    pub is_silent: bool,
}

/// The last question to a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Try {
    pub at: Time,
    /// One that a later 1.x has and this one does not know counts as `Failed`: the row of the
    /// account holds the number of each series, so it has to be readable.
    #[serde(default, deserialize_with = "known_verdict")]
    pub verdict: Option<Verdict>,
    /// The last one that had a good answer.
    pub answered_at: Option<Time>,
}

fn known_verdict<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Verdict>, D::Error> {
    let verdict = Option::<serde_json::Value>::deserialize(from)?;
    Ok(verdict.map(|it| serde_json::from_value(it).unwrap_or(Verdict::Failed)))
}

/// One figure of an account: what each side said of it, from which the one that is shown follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFigure {
    pub id: Id,
    /// The last answer that named it.
    pub answer: Option<Seen>,
    /// When a whole answer named it last, be it with a window that was over.
    #[serde(default)]
    pub named_at: Option<Time>,
    /// What came along with sessions' replies after that answer.
    #[serde(default)]
    pub along: Vec<Seen>,
    #[serde(default)]
    pub series: Option<Series>,
    #[serde(default)]
    pub alerts: Vec<Alert>,
    /// The end of the window that was announced as near.
    #[serde(default)]
    pub announced: Option<Time>,
    /// The end of the window that was told as past.
    #[serde(default)]
    pub ended: Option<Time>,
    /// What clients see, worked out from the rest.
    #[serde(skip)]
    pub shown: Option<Usage>,
}

/// A figure as one source had it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub source: String,
    pub at: Time,
    pub usage: Usage,
}

/// An alert that rang, and stands until its cause is over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    /// The percent that was reached.
    pub line: Number,
    /// The end of the window in which it was.
    pub window: Option<Time>,
    pub notification: String,
}

/// The end of a figure's series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Series {
    /// Its number in the tables.
    pub number: u32,
    /// Its values are what is left, not what is used.
    pub counts_left: bool,
    pub unit: Option<String>,
    /// What stands, and when that was read last.
    pub last: Point,
    /// From then on the sums are still worked out anew: the hour of the newest reading, and the one
    /// before it.
    pub open: Time,
    /// What stood then.
    pub before: Option<Point>,
    /// The last day in which something changed.
    pub day: Option<Day>,
}

/// A day of a series: its date and the sum of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    pub date: Date,
    pub sum: Sum,
}

/// One reading of a figure, and a row of its series where it changed what stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub at: Time,
    pub value: Number,
    pub resets_at: Option<Time>,
    pub source: String,
    /// It came along with a session's reply, and raises what stands or changes nothing.
    pub along: bool,
}

/// An hour or a day of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sum {
    /// When the last value was read.
    pub at: Time,
    pub first: Number,
    pub last: Number,
    pub highest: Number,
    /// What was used up in it.
    pub spent: Number,
}

/// A row about usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageRow {
    /// `None`: it became another one.
    Account(String, Option<Box<KeptAccount>>),
    Spends(ProfileId, Vec<Spends>),
    Point(u32, Point),
    /// The hour begins then.
    Hour(u32, Time, Sum),
    /// The day in this time zone.
    Day(u32, Date, String, Sum),
}

/// What the database holds about usage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptUsage {
    pub accounts: BTreeMap<String, KeptAccount>,
    pub spends: BTreeMap<ProfileId, Vec<Spends>>,
    /// The newest readings of each series, by its number: what the rate and the open hours are
    /// worked out from.
    pub recent: BTreeMap<u32, Vec<Point>>,
    /// The first number that no series has.
    pub next_series: u32,
}
