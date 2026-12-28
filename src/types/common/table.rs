//! The four tables: actions, settings, events and reads. A domain fills [`Tables`] in its own file.

use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Kind, OpenEnum, Right, closed::first_unlisted, shape};
use crate::types::setting::SettingRow;

/// Everything one domain declares.
#[derive(Debug, Default)]
pub struct Tables {
    pub actions: Vec<ActionRow>,
    pub settings: Vec<SettingRow>,
    pub events: Vec<EventRow>,
    pub reads: Vec<ReadRow>,
}

/// How an action comes to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Changes nothing.
    Read,
    /// Ends in one step.
    Apply,
    /// Waits for something: a page, a question, a turn's end.
    Flow,
}

/// One of a closed list of words, with the sentence the contract has for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub word: &'static str,
    /// `None` where the contract has no sentence yet; `clauth api --open` lists those.
    pub says: Option<&'static str>,
}

/// A closed enum of words that only this build writes: refusals and reasons for a question.
pub trait Words: Copy + 'static {
    /// Every word of the enum, in its order.
    const LIST: &'static [Word];

    /// This word with its sentence.
    fn word(self) -> Word;
}

/// Declares an enum of [`Words`]. A doc comment on a variant is its sentence.
macro_rules! words {
    (@says) => { None };
    (@says $says:literal) => { Some($says.trim_ascii()) };
    ($(#[$meta:meta])* $name:ident { $($(#[doc = $says:literal])? $variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[doc = $says])? $variant,)+
        }

        impl $crate::types::common::Words for $name {
            const LIST: &'static [$crate::types::common::Word] = &[$($crate::types::common::Word {
                word: $word,
                says: $crate::types::common::words!(@says $($says)?),
            }),+];

            fn word(self) -> $crate::types::common::Word {
                match self {
                    $(Self::$variant => $crate::types::common::Word {
                        word: $word,
                        says: $crate::types::common::words!(@says $($says)?),
                    },)+
                }
            }
        }
    };
}

/// The words of an action that has none of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoWords {}

impl Words for NoWords {
    const LIST: &'static [Word] = &[];

    fn word(self) -> Word {
        match self {}
    }
}

words! {
    /// What every action may refuse with.
    CommonRefusal {
        NoObject = "no_object",
        NoRight = "no_right",
        SwitchedOff = "switched_off",
        WrongState = "wrong_state",
        NotSupported = "not_supported",
        ServiceDown = "service_down",
        NotSaved = "not_saved",
        Moved = "moved",
        TooLate = "too_late",
        IdReused = "id_reused",
        NotRun = "not_run",
        Invalid = "invalid",
    }
}

words! {
    /// What a read may answer instead of its shape.
    ReadError {
        BadRequest = "bad_request",
        NoDevice = "no_device",
        NeedsRight = "needs_right",
        NotFound = "not_found",
        TooLarge = "too_large",
        TooManyRequests = "too_many_requests",
        Unavailable = "unavailable",
    }
}

shape! {
    /// The input of an action that takes nothing.
    input NoInput {}
}

/// What an action gives that gives nothing: its `Action.result` stays null.
pub type NoResult = ();

/// An action as its domain declares it with `actions!`.
pub trait ActionDef: fmt::Debug + 'static {
    /// The whole id, `chain.save`.
    const ID: &'static str;
    /// What stands in `with`.
    type Input: Serialize + DeserializeOwned + JsonSchema;
    /// What stands in `Action.result` once it is done.
    type Gives: Serialize + DeserializeOwned + JsonSchema;
    /// The refusals of this action alone.
    type Refusal: Words + fmt::Debug;
    /// The reasons why it may ask a person first.
    type Ask: Words + fmt::Debug;

    /// The published schema of its input, with the definitions it refers to, built once.
    fn input_schema() -> &'static Value;

    /// Its row in the table.
    fn row() -> ActionRow;
}

/// What action `A` gives when it is done. Its handler returns `Result<Done<A>, Refused<A>>`.
///
/// ```
/// use clauth::types::{chain::{ChainId, ChainSave, ChainSaveResult}, common::{Done, Extra, Refused}};
///
/// fn own_result(chain: ChainId) -> Result<Done<ChainSave>, Refused<ChainSave>> {
///     Ok(ChainSaveResult { chain, extra: Extra::default() })
/// }
///
/// let given = own_result(ChainId::new("c_1").unwrap()).unwrap();
/// assert_eq!(serde_json::to_string(&given).unwrap(), r#"{"chain":"c_1"}"#);
/// ```
///
/// The result of another action is none of this one, even with the same fields:
///
/// ```compile_fail,E0308
/// use clauth::types::{chain::ChainSave, common::{Done, Extra, Refused}, preset::{PresetId, PresetSaveResult}};
///
/// fn foreign_result(preset: PresetId) -> Result<Done<ChainSave>, Refused<ChainSave>> {
///     Ok(PresetSaveResult { preset, extra: Extra::default() })
/// }
/// ```
///
/// Neither is the id of another kind:
///
/// ```compile_fail,E0308
/// use clauth::types::{chain::{ChainSave, ChainSaveResult}, common::{Done, Extra, Refused}, preset::PresetId};
///
/// fn foreign_id(chain: PresetId) -> Result<Done<ChainSave>, Refused<ChainSave>> {
///     Ok(ChainSaveResult { chain, extra: Extra::default() })
/// }
/// ```
pub type Done<A> = <A as ActionDef>::Gives;

/// Why action `A` did not happen: a word that every action has, or one of its own.
///
/// ```
/// use clauth::types::{chain, common::{CommonRefusal, Refused}};
///
/// fn own_word() -> Result<(), Refused<chain::ChainEditMember>> {
///     Err(chain::ChainEditMemberRefusal::NotAMember.into())
/// }
///
/// fn common_word() -> Result<(), Refused<chain::ChainEditMember>> {
///     Err(CommonRefusal::NoObject.into())
/// }
///
/// assert_eq!(own_word().unwrap_err().word().word, "not_a_member");
/// assert_eq!(common_word().unwrap_err().word().word, "no_object");
/// ```
///
/// A word that another action declares is no word of this one:
///
/// ```compile_fail,E0277
/// use clauth::types::{chain, common::Refused};
///
/// fn foreign_word() -> Result<(), Refused<chain::ChainEditMember>> {
///     Err(chain::ChainSetMembersRefusal::WrongHarness.into())
/// }
/// ```
///
/// ```compile_fail,E0599
/// use clauth::types::{chain, common::Refused};
///
/// fn no_word_at_all() -> Result<(), Refused<chain::ChainEditMember>> {
///     Err(chain::ChainEditMemberRefusal::WrongHarness.into())
/// }
/// ```
#[derive(Debug)]
pub enum Refused<A: ActionDef> {
    Common(CommonRefusal),
    Own(A::Refusal),
}

impl<A: ActionDef> Refused<A> {
    /// The word that goes into `Error.error`, with its sentence.
    pub fn word(&self) -> Word {
        match self {
            Self::Common(refusal) => refusal.word(),
            Self::Own(refusal) => refusal.word(),
        }
    }

    /// Whether nothing of the action is kept, because nothing began: `Error.ran` is `no`, and the
    /// same id is free and runs when it is sent again. Any other refusal is kept with its id. An
    /// action may list one of these words as its own, so the word decides, not where it stands.
    pub fn leaves_nothing(&self) -> bool {
        let word = self.word().word;
        [
            CommonRefusal::ServiceDown,
            CommonRefusal::NotSaved,
            CommonRefusal::NotRun,
        ]
        .into_iter()
        .any(|refusal| refusal.word().word == word)
    }
}

impl<A: ActionDef> From<CommonRefusal> for Refused<A> {
    fn from(refusal: CommonRefusal) -> Self {
        Self::Common(refusal)
    }
}

/// An input that its action cannot take: refused with [`CommonRefusal::Invalid`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadInput {
    /// JSON pointer into `with` to the first place that refused it; empty for the whole input.
    pub field: Option<String>,
    /// For the log, not for a person.
    pub why: String,
}

/// Reads what stands in `with`. This is the one closed door of the contract: the input is judged
/// against its published schema first, then read; a word that no list of this build holds is
/// refused here, while every object keeps unknown fields.
pub fn read_input<A: ActionDef>(with: Value) -> Result<A::Input, BadInput> {
    let refused = |refusal: super::door::Refusal| BadInput {
        field: Some(refusal.field),
        why: refusal.why,
    };
    let checked = super::door::check(A::input_schema(), with).map_err(refused)?;
    let input = super::door::from_value::<A::Input>(checked).map_err(refused)?;
    match first_unlisted(&input) {
        None => Ok(input),
        field => Err(BadInput {
            field,
            why: String::from("not in the list of this build"), // PLACEHOLDER(copy)
        }),
    }
}

/// One action, with the columns of the contract and two that are not on the wire.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a column of the contract"
)]
pub struct ActionRow {
    pub id: &'static str,
    /// The kind whose id goes into `on`; `None` when it acts on no object.
    pub on: Option<&'static Kind>,
    /// What the caller needs, on top of `control` unless it is `read`.
    pub right: &'static Right,
    /// False for one that nobody needs a record of.
    pub kept: bool,
    /// Worth nothing later: it carries `until`, or a `turn` in `with`.
    pub now: bool,
    /// Open to a model in a session, for its own children and messages.
    pub agents: bool,
    /// Takes only what belongs to the calling session.
    pub own: bool,
    /// Only for a person at the computer.
    pub desk: bool,
    /// Not on the wire. Unset until the action is built.
    pub form: Option<Form>,
    /// Not on the wire: whether it needs an engine that stays. Unset until the action is built.
    pub stays: Option<bool>,
    pub says: Option<&'static str>,
    pub asks: &'static [Word],
    pub refuses: &'static [Word],
    /// The paths that a client sends in `expect`, those of what the action changes. They lead into
    /// the object that `on` names; for an action on none, into the one with the given `id`, for
    /// `host.*` into the host.
    pub expect: &'static [&'static str],
    /// The schema of its input.
    pub input: fn(&mut SchemaGenerator) -> Schema,
    /// The schema of `Action.result`.
    pub gives: fn(&mut SchemaGenerator) -> Schema,
    /// Whether it can take this input.
    pub check: fn(Value) -> Result<(), BadInput>,
}

impl ActionRow {
    /// A row with the usual flags: kept, and open to a device that has the right.
    pub fn of<A: ActionDef>(on: Option<&'static Kind>, right: &'static Right) -> Self {
        Self {
            id: A::ID,
            on,
            right,
            kept: true,
            now: false,
            agents: false,
            own: false,
            desk: false,
            form: None,
            stays: None,
            says: None,
            asks: A::Ask::LIST,
            refuses: A::Refusal::LIST,
            expect: &[],
            input: A::Input::json_schema,
            gives: A::Gives::json_schema,
            check: |with| read_input::<A>(with).map(drop),
        }
    }
}

/// Declares the actions of a domain and `fn actions()`, which gives their rows.
///
/// ```text
/// actions! {
///     /// The whole order at once.
///     action ChainSetMembers = "chain.set_members" (on Chain, right Control) {
///         agents: true,                          // flags that differ from ActionRow::of
///     }
///     with ChainSetMembersInput { members: Vec<ProfileId>, }
///     gives ChainSetMembersResult { chain: ChainId, next: Option<ProfileId> }
///     asks ChainSetMembersAsk { StillUsed = "still_used" }
///     refuses ChainSetMembersRefusal { ProfileMissing = "profile_missing" }
///     expect ["members[].id"]
/// }
/// ```
///
/// All parts after the braces may be left out, but stand in this order. `on -` is for an action
/// that acts on no object. The doc comment is the contract's sentence for it. Every field of
/// `gives` is there once the action is done, so none can be written `name?: T`.
macro_rules! actions {
    (@on -) => { None };
    (@on $kind:ident) => { Some(&$crate::types::common::Kind::$kind) };
    (@or $given:ident $default:ident) => { $given };
    (@or $default:ident) => { $crate::types::common::$default };
    ($(
        $(#[doc = $says:literal])?
        action $name:ident = $id:literal (on $on:tt, right $right:ident) { $($flag:ident: $value:expr),* $(,)? }
        $(with $input:ident { $($fields:tt)* })?
        $(gives $result:ident { $($(#[$meta:meta])* $gives:ident: $type:ty),+ $(,)? })?
        $(asks $ask:ident { $($asks:tt)* })?
        $(refuses $refusal:ident { $($refuses:tt)* })?
        $(expect [$($expect:literal),+ $(,)?])?
    )+) => {
        $(
            $(#[doc = $says])?
            #[derive(Debug, Clone, Copy)]
            pub enum $name {}

            $($crate::types::common::shape! { input $input { $($fields)* } })?
            $($crate::types::common::shape! { $result { $($(#[$meta])* $gives: $type,)+ } })?
            $($crate::types::common::words! { $ask { $($asks)* } })?
            $(
                $crate::types::common::words! { $refusal { $($refuses)* } }

                impl From<$refusal> for $crate::types::common::Refused<$name> {
                    fn from(refusal: $refusal) -> Self {
                        Self::Own(refusal)
                    }
                }
            )?

            impl $crate::types::common::ActionDef for $name {
                const ID: &'static str = $id;
                type Input = $crate::types::common::actions!(@or $($input)? NoInput);
                type Gives = $crate::types::common::actions!(@or $($result)? NoResult);
                type Refusal = $crate::types::common::actions!(@or $($refusal)? NoWords);
                type Ask = $crate::types::common::actions!(@or $($ask)? NoWords);

                fn row() -> $crate::types::common::ActionRow {
                    $crate::types::common::ActionRow {
                        $($flag: $value,)*
                        $(says: Some($says.trim_ascii()),)?
                        $(expect: &[$($expect),+],)?
                        ..$crate::types::common::ActionRow::of::<Self>(
                            $crate::types::common::actions!(@on $on),
                            &$crate::types::common::Right::$right,
                        )
                    }
                }

                fn input_schema() -> &'static serde_json::Value {
                    static SCHEMA: $crate::types::common::OnceLock<serde_json::Value> =
                        $crate::types::common::OnceLock::new();
                    SCHEMA.get_or_init(|| $crate::types::common::input_schema_for::<Self>())
                }
            }
        )+

        fn actions() -> Vec<$crate::types::common::ActionRow> {
            vec![$(<$name as $crate::types::common::ActionDef>::row()),+]
        }
    };
}

/// What a field of an event holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    Text,
    Number,
    Money,
    Time,
    Switch,
    /// The id of an object of this kind.
    IdOf(Kind),
}

impl FieldType {
    /// The word of the contract.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Money => "money",
            Self::Time => "time",
            Self::Switch => "switch",
            Self::IdOf(kind) => kind.as_str(),
        }
    }
}

/// One event that a rule can name. It fires once per change of the fact it names.
#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: &'static str,
    /// The kind whose id `$event.id` holds.
    pub about: Option<Kind>,
    /// What it carries beside that id.
    pub fields: Vec<(&'static str, FieldType)>,
    pub says: Option<&'static str>,
}

/// Declares the events of a domain and `fn events()`, which gives their rows:
///
/// ```text
/// events! {
///     /// outcome: finished, stopped, crashed.
///     "session.ended" (Session) { outcome: Text, parent: id Session }
///     "price.peak_ended" (-) { provider: Text }
/// }
/// ```
///
/// The parentheses hold the kind whose id `$event.id` holds, the doc comment the contract's
/// sentence. A field is a [`FieldType`], or the id of an object of a kind.
macro_rules! events {
    (@about -) => { None };
    (@about $kind:ident) => { Some($crate::types::common::Kind::$kind) };
    (@field id $kind:ident) => {
        $crate::types::common::FieldType::IdOf($crate::types::common::Kind::$kind)
    };
    (@field $field:ident) => { $crate::types::common::FieldType::$field };
    ($(
        $(#[doc = $says:literal])?
        $id:literal ($about:tt) { $($name:ident: $($field:ident)+),* $(,)? }
    )+) => {
        fn events() -> Vec<$crate::types::common::EventRow> {
            vec![$($crate::types::common::EventRow {
                id: $id,
                about: $crate::types::common::events!(@about $about),
                fields: vec![$((
                    stringify!($name),
                    $crate::types::common::events!(@field $($field)+),
                )),*],
                says: $crate::types::common::words!(@says $($says)?),
            }),+]
        }
    };
}

/// What a device needs for a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadRight {
    /// Open before pairing.
    None,
    /// Each action in the body names its own.
    ByAction,
    Needs(Right),
}

impl ReadRight {
    /// The words of the contract.
    pub fn as_str(&self) -> &str {
        match self {
            Self::None => "none",
            Self::ByAction => "by action",
            Self::Needs(right) => right.as_str(),
        }
    }
}

/// What a read takes in its body or gives as its answer.
#[derive(Debug, Clone)]
pub enum Body {
    Shape {
        name: String,
        define: fn(&mut SchemaGenerator) -> Schema,
    },
    /// An object of a few fields, each with its shape or what it is in words.
    Fields(Vec<(&'static str, Value)>),
    /// Something that is no JSON object, in words.
    Text(&'static str),
}

impl Body {
    /// A shape of the contract.
    pub fn of<T: JsonSchema>() -> Self {
        Self::Shape {
            name: T::schema_name().into_owned(),
            define: |generator| generator.subschema_for::<T>(),
        }
    }

    fn json(&self) -> Value {
        match self {
            Self::Shape { name, .. } => json!(name),
            Self::Fields(fields) => fields
                .iter()
                .map(|(name, what)| ((*name).to_owned(), what.clone()))
                .collect(),
            Self::Text(text) => json!(text),
        }
    }
}

/// One route. The engine may change something for it, but nothing is written down as an action.
#[derive(Debug, Clone)]
pub struct ReadRow {
    /// Method and path, `GET /sessions/{id}`.
    pub route: &'static str,
    pub right: ReadRight,
    /// Each field of the query with what it is, in the contract's words.
    pub query: Vec<(&'static str, &'static str)>,
    pub takes: Option<Body>,
    pub gives: Option<Body>,
    pub says: Option<&'static str>,
    /// Shapes that belong to it and stand in no answer of the API.
    pub also: Vec<Body>,
}

impl ReadRow {
    /// What it may answer instead of its shape, out of the contract's table of statuses: 401 needs
    /// a pairing, 403 a right beyond it, 404 an object in the path, 413 a body.
    pub fn errors(&self) -> Vec<ReadError> {
        let needs_right = !matches!(self.right, ReadRight::None | ReadRight::Needs(Right::Read));
        [
            (ReadError::BadRequest, true),
            (ReadError::NoDevice, self.right != ReadRight::None),
            (ReadError::NeedsRight, needs_right),
            (ReadError::NotFound, self.route.contains('{')),
            (ReadError::TooLarge, self.takes.is_some()),
            (ReadError::TooManyRequests, true),
            (ReadError::Unavailable, true),
        ]
        .into_iter()
        .filter_map(|(error, may)| may.then_some(error))
        .collect()
    }

    /// Its row in the public files.
    pub(super) fn json(&self) -> Value {
        let mut row = json!({ "route": self.route, "right": self.right.as_str() });
        if !self.query.is_empty() {
            row["query"] = self
                .query
                .iter()
                .map(|(name, what)| ((*name).to_owned(), json!(what)))
                .collect();
        }
        if let Some(body) = &self.takes {
            row["takes"] = body.json();
        }
        if let Some(body) = &self.gives {
            row["gives"] = body.json();
        }
        if let Some(says) = self.says {
            row["says"] = json!(says);
        }
        row
    }
}

/// Declares the routes of a domain and `fn reads()`, which gives their rows:
///
/// ```text
/// reads! {
///     /// Costs a model call.
///     "GET /sessions/{id}/summary" (Control) query { since: "Time" } gives Summary
///     "POST /pair" (open) takes { code: "string" } gives { token: "string" }
/// }
/// ```
///
/// The parentheses hold the right a device needs; `open` needs no pairing, and with `by_action`
/// each action in the body names its own. `query`, `takes`, `gives` and `also` may be left out,
/// but stand in this order. A body is a shape, some fields, or words for what is no JSON object.
macro_rules! reads {
    (@right open) => { $crate::types::common::ReadRight::None };
    (@right by_action) => { $crate::types::common::ReadRight::ByAction };
    (@right $right:ident) => {
        $crate::types::common::ReadRight::Needs($crate::types::common::Right::$right)
    };
    (@body) => { None };
    (@body { $($name:ident: $what:tt),+ $(,)? }) => {
        Some($crate::types::common::Body::Fields(vec![
            $((stringify!($name), serde_json::json!($what))),+
        ]))
    };
    (@body $text:literal) => { Some($crate::types::common::Body::Text($text)) };
    (@body $shape:ident) => { Some($crate::types::common::Body::of::<$shape>()) };
    ($(
        $(#[doc = $says:literal])?
        $route:literal ($right:ident)
        $(query { $($name:ident: $what:literal),+ $(,)? })?
        $(takes $takes:tt)?
        $(gives $gives:tt)?
        $(also [$($also:ident),+])?
    )+) => {
        fn reads() -> Vec<$crate::types::common::ReadRow> {
            vec![$($crate::types::common::ReadRow {
                route: $route,
                right: $crate::types::common::reads!(@right $right),
                query: vec![$($((stringify!($name), $what)),+)?],
                takes: $crate::types::common::reads!(@body $($takes)?),
                gives: $crate::types::common::reads!(@body $($gives)?),
                says: $crate::types::common::words!(@says $($says)?),
                also: vec![$($($crate::types::common::Body::of::<$also>()),+)?],
            }),+]
        }
    };
}

/// Hands the tables of a domain to `types`: `tables!(actions, events);`.
macro_rules! tables {
    ($($table:ident),*) => {
        #[allow(clippy::needless_update, clippy::allow_attributes, reason = "a domain may have all four")]
        pub(super) fn tables() -> $crate::types::common::Tables {
            $crate::types::common::Tables {
                $($table: $table(),)*
                ..Default::default()
            }
        }
    };
}

pub(crate) use {actions, events, reads, tables, words};
