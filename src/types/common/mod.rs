//! What several domains share: their shapes, and the machinery that every domain file uses.

mod closed;
mod document;
mod door;
mod kind;
mod open;
mod shape;
mod table;
mod unread;
mod value;

use std::collections::BTreeMap;
use std::fmt;

use self::value::Seen;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

pub use closed::first_unlisted;
pub use document::{Document, Lives, document, each_secret_of, pretty};
pub use kind::{Kind, KindAndObject, Object};
pub use open::{OpenEnum, UnlistedVariant, UnlistedWord};
pub use table::{
    ActionDef, ActionRow, BadInput, Body, CommonRefusal, Done, EventRow, FieldType, Form, NoInput,
    NoResult, NoWords, ReadError, ReadRight, ReadRow, Refused, Tables, Word, Words, read_input,
};
pub use unread::{Builder, Field, MayBeUnread, SaysUnknown, Unknown};
pub use value::{ClockTime, Date, Extra, Given, Id, Json, NotA, Number, Raw, Secret, Time};

pub(crate) use {document::input_schema_for, std::sync::OnceLock, unread::field};
pub(crate) use {
    open::{open_enum, open_union},
    shape::{shape, shapes},
    table::{actions, events, reads, tables, words},
    value::id,
};
pub(in crate::types) use {
    open::{read_word, union_schema, variant_schema, words_schema},
    shape::never_null,
};

use super::{
    chain::ChainId, job::JobId, job_kind::JobKindId, profile::ProfileId, project::ProjectId,
    terminal::TerminalId,
};

/// Which actions this object takes now, by whole action id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Can(pub BTreeMap<String, Allowed>);

impl JsonSchema for Can {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Can".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "Which actions this object takes now, keyed by the whole action id (`session.send`). An action on an object with `can` that is not named there is closed. An action is open when `can` and the device's rights both allow it. `Question`, `Setting` and `Action` have no `can`: `answerable`, `right` and `outcome` say it.",
            "additionalProperties": {
                "oneOf": [{ "const": true }, generator.subschema_for::<Closed>()]
            },
            "x-domain": module_path!(),
        })
    }
}

/// Whether an object takes an action. Only [`Allowed::Yes`] opens it: what this build does not
/// know is kept and stays closed.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "Value")]
pub enum Allowed {
    Yes,
    No(Box<Closed>),
    Unlisted(Value),
}

impl fmt::Debug for Allowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Yes => f.write_str("Yes"),
            Self::No(closed) => f.debug_tuple("No").field(closed).finish(),
            Self::Unlisted(value) => f.debug_tuple("Unlisted").field(&Seen(value)).finish(),
        }
    }
}

impl From<Value> for Allowed {
    fn from(value: Value) -> Self {
        if value == Value::Bool(true) {
            return Self::Yes;
        }
        match Closed::deserialize(&value) {
            Ok(closed) => Self::No(Box::new(closed)),
            Err(_) => Self::Unlisted(value),
        }
    }
}

impl Serialize for Allowed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Yes => serializer.serialize_bool(true),
            Self::No(closed) => closed.serialize(serializer),
            Self::Unlisted(value) => value.serialize(serializer),
        }
    }
}

// When a refused request may be sent again. A doc comment would go into the public files.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
pub enum Retry {
    Word(RetryWord),
    After(RetryAfter),
    #[schemars(skip)]
    Unlisted(Value),
}

impl fmt::Debug for Retry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Word(word) => f.debug_tuple("Word").field(word).finish(),
            Self::After(after) => f.debug_tuple("After").field(after).finish(),
            Self::Unlisted(value) => f.debug_tuple("Unlisted").field(&Seen(value)).finish(),
        }
    }
}

/// Whether a caller with these rights has the one it needs. A right that this build does not know
/// is kept where it stands and opens nothing.
pub fn grants(held: &[Right], needed: &Right) -> bool {
    needed.is_listed() && held.contains(needed)
}

impl Harness {
    /// Which harness a profile or a launch means that names this one, or none: Claude Code.
    pub fn meant(named: Option<&Self>) -> &Self {
        named.unwrap_or(&Self::Claude)
    }

    /// Whether the setting `claude_args` is for it.
    pub fn takes_claude_args(&self) -> bool {
        *self == Self::Claude
    }
}

/// Whether a sign must not reach a terminal as itself: a control or display-reordering one.
pub(crate) fn is_hidden(sign: char) -> bool {
    (sign.is_control() && sign != '\t')
        || matches!(
            sign,
            '\u{ad}'
                | '\u{61c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

/// The text with its hidden signs written out as `<U+XXXX>`, and a literal `<U+` as `<U+003C>U+`.
pub(crate) fn spelled(text: &str) -> String {
    let mut spelled = String::with_capacity(text.len());
    for sign in text.replace("<U+", "<U+003C>U+").chars() {
        if is_hidden(sign) {
            spelled.extend(["<U+", &format!("{:04X}", u32::from(sign)), ">"]);
        } else {
            spelled.push(sign);
        }
    }
    spelled
}

/// The ref of a part of an item that stands behind it.
pub(crate) fn chat_ref(session: &str, place: u64, part: &str) -> String {
    format!("chat:{session}:{place}:{part}")
}

/// The session, place and part of such a ref; `None` when it is none.
pub(crate) fn parse_chat_ref(reference: &str) -> Option<(&str, u64, &str)> {
    let rest = reference.strip_prefix("chat:")?;
    let (rest, part) = rest.rsplit_once(':')?;
    let (session, place) = rest.rsplit_once(':')?;
    Some((session, place.parse().ok()?, part))
}

shapes! {
    enum Right {
        Read = "read", Control = "control", Sessions = "sessions", Files = "files", Git = "git",
        Terminal = "terminal", Profiles = "profiles", Settings = "settings", Services = "services",
        Devices = "devices", Programs = "programs",
    }

    /// Open list. An unknown one is shown by `name` of its slot.
    open enum Harness { Claude = "claude", Codex = "codex", Agy = "agy" }

    Money {
        amount: Number,
        /// ISO 4217 code.
        currency: String,
        /// True for an amount worked out from prices, false for one the provider gave.
        estimate: bool,
    }

    /// Something too large for the stream. GET /blobs/{ref}.
    Ref {
        r#ref: Id,
        bytes: u64,
        /// Media type where known.
        media?: Option<String>,
        /// First lines, at most 400 characters.
        preview?: Option<String>,
    }

    Named {
        id: Id,
        name: String,
    }

    FileRef {
        id: Id,
        name: String,
        bytes: u64,
        media: String,
        picture?: Option<FileRefPicture>,
        state?: FileRefState,
    }

    FileRefPicture {
        width: u64,
        height: u64,
        /// Ref of a small version.
        thumb?: Option<Id>,
    }

    enum FileRefState { Here = "here", Expired = "expired" }

    enum UpdateState { Ready = "ready", Installing = "installing", Failed = "failed" }

    Reach {
        by: Vec<WayIn>,
        /// Id of its terminal, where one can be watched.
        terminal?: Option<TerminalId>,
    }

    enum WayIn {
        Mod = "mod", AppServer = "app_server", Acp = "acp", Herdr = "herdr", File = "file",
    }

    /// Who takes over now, for the models at work here. Null when nothing is claimed.
    Next {
        profile: ProfileId,
        why: NextWhy,
    }

    enum NextWhy {
        Order = "order", PreferredDay = "preferred_day", Preferred = "preferred",
        SoonestReset = "soonest_reset", MostLeft = "most_left", LastOne = "last_one",
    }

    PlanItem {
        id: Id,
        text: String,
        is: PlanItemIs,
        /// The words while it runs.
        saying?: Option<String>,
        waits_for?: Vec<Id>,
    }

    enum PlanItemIs { Open = "open", Doing = "doing", Done = "done", Dropped = "dropped" }

    GoalLimit {
        tokens?: Option<u64>,
        cost?: Option<Money>,
        seconds?: Option<u64>,
    }

    enum Verb {
        Think = "think", Write = "write", Read = "read", Edit = "edit", Create = "create",
        Run = "run", Search = "search", Find = "find", Fetch = "fetch", Ask = "ask",
        Delegate = "delegate", Wait = "wait", Compact = "compact", Use = "use", Other = "other",
    }

    FileChange {
        /// Relative to the session's folder where it lies in it, else absolute.
        path: String,
        /// The old path of a moved file.
        was?: Option<String>,
        how: FileChangeHow,
        added: Option<u64>,
        removed: Option<u64>,
        binary?: bool,
        /// Up to 400 lines or 16 KB together; more stand behind `full`.
        hunks?: Vec<Hunk>,
        /// A `FileChange` with every hunk, as JSON.
        full?: Option<Ref>,
        /// True when `hunks`, or `full` where it is set, show every difference, line ends and hidden signs included.
        exact?: bool,
    }

    enum FileChangeHow {
        Created = "created", Changed = "changed", Deleted = "deleted", Moved = "moved",
    }

    Hunk {
        /// First line number before, null when unknown.
        old: Option<u64>,
        new: Option<u64>,
        lines: Vec<HunkLine>,
    }

    HunkLine {
        is: HunkLineIs,
        /// Hidden and bidirectional signs written as <U+XXXX>, a literal `<U+` as <U+003C>U+.
        text: String,
        /// The file ends here without a line end.
        no_end?: bool,
    }

    enum HunkLineIs { Same = "same", Added = "added", Removed = "removed" }

    /// Who did it. A model that calls an action is its session, never the desk.
    Sender {
        r#type: SenderType,
        id?: Option<Id>,
        name?: Option<String>,
        /// True for the device that reads this.
        this?: bool,
    }

    enum SenderType {
        Desk = "desk", Device = "device", Session = "session", Automation = "automation",
        Extension = "extension",
    }

    /// What made it happen, when a person did not ask for it directly.
    Cause {
        r#type: CauseType,
        id: String,
        name?: Option<String>,
    }

    enum CauseType { Action = "action", Event = "event", Rule = "rule", Chain = "chain" }

    /// Everything a session is started with. One of `profile`, `chain`, `auto` and `job_kind`; none of them: the project's default, else the slot of the harness.
    Launch {
        /// Absolute.
        folder: String,
        project?: Option<ProjectId>,
        /// Make one for this session.
        worktree?: Option<LaunchWorktree>,
        harness?: Option<Harness>,
        /// Stays on this one.
        profile?: Option<ProfileId>,
        /// Follows this chain.
        chain?: Option<ChainId>,
        /// Takes the first of the chain that can still serve its models, then stays there unless `chain` is set.
        auto?: bool,
        model?: Option<String>,
        effort?: Option<String>,
        mode?: Option<String>,
        /// Passed to the harness as they are. One that names a program or a settings file needs the right `programs`.
        #[schemars(length(max = 64))]
        args?: Vec<String>,
        /// Variables for this session. A value goes in and never comes out: in every object it reads null, under its name.
        env?: Option<BTreeMap<String, Option<Secret>>>,
        isolated?: bool,
        r#where?: LaunchWhere,
        title?: Option<String>,
        /// Id of a kind of work, which picks the profile and the model. A `model` beside it is refused.
        job_kind?: Option<JobKindId>,
        /// The line of work it carries or helps with. A delegate gets its goal, its decisions and the path of its brief.
        job?: Option<JobId>,
        /// delegate: runs in the background until it is done, and its result stays on the session.
        #[schemars(extend("default" = "main"))]
        role?: LaunchRole,
        /// Goes with the run.
        limits?: Option<GoalLimit>,
        /// What only this harness knows, by its own names; for a codex thread `approval_policy`, `sandbox_mode`, `collaboration_mode`. Null: the harness's own config. A name it does not know is refused.
        harness_options?: Option<BTreeMap<String, Option<String>>>,
    }

    LaunchWorktree {
        branch: String,
        from?: Option<String>,
    }

    enum LaunchWhere { Background = "background", Terminal = "terminal" }

    enum LaunchRole { Main = "main", Delegate = "delegate" }

    enum YesNoUnknown { Yes = "yes", No = "no", Unknown = "unknown" }

    enum Day {
        Mon = "mon", Tue = "tue", Wed = "wed", Thu = "thu", Fri = "fri", Sat = "sat", Sun = "sun",
    }

    /// Bounds for what starts without a person. Null: none.
    Caps {
        /// Starts a day.
        per_day?: Option<u64>,
        /// Money a day.
        spend?: Option<Money>,
        /// Percent of a window that must stay left on the profile.
        least_left?: Option<Number>,
    }

    /// Which profile a start took, or would take (`session.try`, `job_kind.try`), and why. Marked `preview`.
    Taken {
        profile: ProfileId,
        model: Option<String>,
        why?: TakenWhy,
        say: String,
        left_out?: Vec<LeftOut>,
        capacity?: TakenCapacity,
    }

    enum TakenWhy {
        Order = "order", FreeUntil = "free_until", OnlyOne = "only_one", Chosen = "chosen",
        Project = "project", Slot = "slot", PreferredDay = "preferred_day", Preferred = "preferred",
        SoonestReset = "soonest_reset", MostLeft = "most_left", LastOne = "last_one",
    }

    LeftOut {
        profile: ProfileId,
        why: LeftOutWhy,
    }

    enum LeftOutWhy {
        Spent = "spent", Full = "full", CoolingDown = "cooling_down", NoPictures = "no_pictures",
        WindowTooSmall = "window_too_small", NotOffered = "not_offered", Disabled = "disabled",
        SignedOut = "signed_out",
    }

    enum TakenCapacity { Known = "known", Unknown = "unknown" }

    enum Outcome {
        Accepted = "accepted", Running = "running", Done = "done", Refused = "refused",
        Unknown = "unknown",
    }

    /// Of an action and of a message. batch: a delegate's result, held until `due` so that several wake the session once.
    enum WaitingFor {
        Question = "question", Action = "action", TurnEnd = "turn_end", Time = "time",
        Reset = "reset", Start = "start", Files = "files", Session = "session", Service = "service",
        Network = "network", Capacity = "capacity", Claim = "claim", Batch = "batch",
    }

    Error {
        error: String,
        say: String,
        retry: Retry,
        ran: YesNoUnknown,
        /// An action, or `setting:<key>`.
        fix?: Option<String>,
        /// JSON pointer to the place: into the action as it was sent (`/with/name`), for a 400 into the body of the request.
        field?: Option<String>,
    }

    enum RetryWord { No = "no", Now = "now", WhenChanged = "when_changed" }

    RetryAfter {
        after_s: u64,
    }

    Closed {
        /// Reason id: not_supported, wrong_state, service_down, switched_off, needs_right, not_yet.
        why: String,
        /// An action or a setting key that would open it.
        fix?: Option<String>,
    }
}
