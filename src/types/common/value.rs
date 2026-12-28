//! The small values: ids, times, numbers, and what stands beside the known fields.

use std::{borrow::Cow, cmp::Ordering, error::Error, fmt, hash, str::FromStr};

use jiff::{Timestamp, civil};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};

/// A JSON object nobody here looks into. Its `Debug` shows its keys and never a value.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Json(Map<String, Value>);

impl Json {
    /// An empty object.
    pub fn new() -> Self {
        Self(Map::new())
    }

    /// The fields it holds, by name.
    pub fn fields(&self) -> &Map<String, Value> {
        &self.0
    }

    /// The fields it holds, by name.
    pub fn fields_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.0
    }

    /// The fields it holds, by name.
    pub fn into_fields(self) -> Map<String, Value> {
        self.0
    }
}

impl std::ops::Deref for Json {
    type Target = Map<String, Value>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Json {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<Map<String, Value>> for Json {
    fn from(fields: Map<String, Value>) -> Self {
        Self(fields)
    }
}

impl From<Json> for Map<String, Value> {
    fn from(json: Json) -> Self {
        json.0
    }
}

impl FromIterator<(String, Value)> for Json {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Self {
        Self(Map::from_iter(iter))
    }
}

impl fmt::Debug for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<_> = self.0.keys().collect();
        write!(f, "Json(keys {keys:?})")
    }
}

impl JsonSchema for Json {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Json".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "object", "additionalProperties": true })
    }
}

/// A JSON value nobody here looks into. Its `Debug` shows its keys or its size and never a
/// value.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Raw(Value);

impl Raw {
    /// Takes the value as it came.
    pub fn new(value: Value) -> Self {
        Self(value)
    }

    /// The value.
    pub fn value(&self) -> &Value {
        &self.0
    }

    /// The value.
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl From<Value> for Raw {
    fn from(value: Value) -> Self {
        Self(value)
    }
}

impl std::ops::Deref for Raw {
    type Target = Value;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Raw {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// A free JSON value as `Debug` shows it: its keys or its size, and no value.
pub(crate) struct Seen<'a>(pub(crate) &'a Value);

impl fmt::Debug for Seen<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Object(fields) => {
                let keys: Vec<_> = fields.keys().collect();
                write!(f, "keys {keys:?}")
            }
            Value::Array(items) => write!(f, "array of {}", items.len()),
            Value::String(text) => write!(f, "text of {} chars", text.chars().count()),
            Value::Number(_) => f.write_str("number"),
            Value::Bool(_) => f.write_str("bool"),
            Value::Null => f.write_str("null"),
        }
    }
}

impl fmt::Debug for Raw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Raw({:?})", Seen(&self.0))
    }
}

impl JsonSchema for Raw {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Raw".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        true.into()
    }
}

/// A text that is none of the kind it was read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotA(&'static str);

/// A credential, key or code. On the wire it is the text it is, and its `Debug` shows that
/// something is there and never what.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Takes the text as it came.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text, for the code that spends it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Secret").field(&"<hidden>").finish()
    }
}

impl JsonSchema for Secret {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Secret".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "x-secret": true })
    }
}

impl fmt::Display for NotA {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not {}", self.0) // PLACEHOLDER(copy)
    }
}

impl Error for NotA {}

/// An id of any kind, for the places that carry more than one kind. A kind has a type of its own,
/// made with `id!`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Id(String);

impl Id {
    /// Takes 1 to 128 characters without `,`, which stands between the ids of a list, and without
    /// `[` and `]`, between which an id stands in a path of `expect`. A setting's id holds an `@`,
    /// so an id of any kind may.
    pub fn new(text: impl Into<String>) -> Result<Self, NotA> {
        let text = text.into();
        if (1..=128).contains(&text.chars().count()) && !text.contains([',', '[', ']']) {
            Ok(Self(text))
        } else {
            Err(NotA("an id"))
        }
    }

    /// Takes what [`Self::new`] takes without `@`, at which the name of a topic ends.
    pub(in crate::types) fn without_at(text: impl Into<String>) -> Result<Self, NotA> {
        let text = text.into();
        if text.contains('@') {
            Err(NotA("an id"))
        } else {
            Self::new(text)
        }
    }

    /// The id as it stands on the wire.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = NotA;

    fn try_from(text: String) -> Result<Self, NotA> {
        Self::new(text)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl JsonSchema for Id {
    fn schema_name() -> Cow<'static, str> {
        "Id".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "minLength": 1,
            "maxLength": 128,
            "pattern": "^[^,\\[\\]]+$",
            "description": "Permanent. A name is a field beside it, never the id. An `@` stands only in the id of a setting.",
            "x-domain": module_path!(),
        })
    }
}

/// Declares the id of one kind: `id!(ChainId)`, named after the kind's shape. On the wire and in
/// the schema it is an [`Id`], with the mark `x-id-of` for what an action gives. The second
/// argument reads one that may hold other signs.
macro_rules! id {
    ($name:ident) => {
        $crate::types::common::id!($name, $crate::types::common::Id::without_at);
    };
    ($name:ident, $read:path) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name($crate::types::common::Id);

        impl $name {
            /// Reads the id. What it may hold is said at `Id`.
            pub fn new(text: impl Into<String>) -> Result<Self, $crate::types::common::NotA> {
                $read(text).map(Self)
            }

            /// The id as it stands on the wire.
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl TryFrom<String> for $name {
            type Error = $crate::types::common::NotA;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::new(text)
            }
        }

        impl From<$name> for $crate::types::common::Id {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl schemars::JsonSchema for $name {
            fn inline_schema() -> bool {
                true
            }

            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                let mut schema = generator.subschema_for::<$crate::types::common::Id>();
                schema.insert(String::from("x-id-of"), stringify!($name).into());
                schema
            }
        }
    };
}

pub(crate) use id;

/// Gives a type that is written as text its serde.
macro_rules! as_text {
    ($name:ident) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = Cow::<str>::deserialize(deserializer)?;
                text.parse().map_err(de::Error::custom)
            }
        }
    };
}

/// A moment, to the millisecond. It reads any offset and always writes `Z` and three digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(Timestamp);

impl Time {
    /// The moment this many milliseconds after 1970, or `None` outside the years jiff can hold.
    pub fn from_millis(millis: i64) -> Option<Self> {
        Timestamp::from_millisecond(millis).ok().map(Self)
    }

    /// Milliseconds since 1970.
    pub fn as_millis(self) -> i64 {
        self.0.as_millisecond()
    }
}

impl From<Timestamp> for Time {
    fn from(moment: Timestamp) -> Self {
        Self::from_millis(moment.as_millisecond()).expect("a moment jiff holds stays in its range")
    }
}

impl From<Time> for Timestamp {
    fn from(time: Time) -> Self {
        time.0
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.3}", self.0)
    }
}

impl FromStr for Time {
    type Err = NotA;

    fn from_str(text: &str) -> Result<Self, NotA> {
        text.parse::<Timestamp>()
            .map(Self::from)
            .map_err(|_| NotA("a time"))
    }
}

as_text!(Time);

impl JsonSchema for Time {
    fn schema_name() -> Cow<'static, str> {
        "Time".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "date-time",
            "description": "UTC with milliseconds, ending in Z.",
            "x-domain": module_path!(),
        })
    }
}

/// A day, `2026-12-27`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(pub civil::Date);

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Date {
    type Err = NotA;

    fn from_str(text: &str) -> Result<Self, NotA> {
        text.parse().map(Self).map_err(|_| NotA("a day"))
    }
}

as_text!(Date);

impl JsonSchema for Date {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Date".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "format": "date" })
    }
}

/// A time of day, `07:30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockTime {
    hour: u8,
    minute: u8,
}

impl ClockTime {
    /// `None` past `23:59`.
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        (hour < 24 && minute < 60).then_some(Self { hour, minute })
    }

    /// 0 to 23.
    pub fn hour(self) -> u8 {
        self.hour
    }

    /// 0 to 59.
    pub fn minute(self) -> u8 {
        self.minute
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl FromStr for ClockTime {
    type Err = NotA;

    fn from_str(text: &str) -> Result<Self, NotA> {
        let two_digits = |part: &str| {
            (part.len() == 2 && part.bytes().all(|sign| sign.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        };
        text.split_once(':')
            .and_then(|(hour, minute)| Self::new(two_digits(hour)?, two_digits(minute)?))
            .ok_or(NotA("a time of day"))
    }
}

as_text!(ClockTime);

impl JsonSchema for ClockTime {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "ClockTime".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$" })
    }
}

/// What the contract calls a number. It is compared by value, and a whole one is written without a
/// fraction, so `7` and `7.0` are one.
#[derive(Debug, Clone, Copy)]
pub struct Number(f64);

impl Number {
    /// `None` for what JSON cannot write: an infinity and what is no number.
    pub fn new(value: f64) -> Option<Self> {
        // Adding zero turns the negative zero into the other one: they are the same number.
        value.is_finite().then_some(Self(value + 0.0))
    }

    /// The value.
    pub fn get(self) -> f64 {
        self.0
    }
}

impl From<u32> for Number {
    fn from(value: u32) -> Self {
        Self(value.into())
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Number {}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl hash::Hash for Number {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// Above it not every whole number has a double of its own.
        const WHOLE: f64 = 9_007_199_254_740_992.0;
        if self.0.fract().abs() > 0.0 || self.0.abs() > WHOLE {
            serializer.serialize_f64(self.0)
        } else {
            #[expect(clippy::cast_possible_truncation, reason = "whole and below 2^53")]
            serializer.serialize_i64(self.0 as i64)
        }
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(f64::deserialize(deserializer)?)
            .ok_or_else(|| de::Error::custom(NotA("a number")))
    }
}

impl JsonSchema for Number {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Number".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "number" })
    }
}

/// The fields of an object that this build does not know. They are written back as they came.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Extra(Json);

impl Extra {
    /// What came along, by name.
    pub fn fields(&self) -> &Json {
        &self.0
    }
}

impl fmt::Debug for Extra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<_> = self.0.keys().collect();
        write!(f, "Extra(keys {keys:?})")
    }
}

impl JsonSchema for Extra {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Extra".into()
    }

    /// Says nothing: every shape of the contract may get more fields.
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({})
    }
}

/// A field of an action's input that may be left out, where a null means something of its own:
/// `subscription: null` ends the pushes, no `subscription` leaves them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Given<T> {
    /// The caller did not name the field.
    #[default]
    LeftOut,
    /// The caller gave null.
    Null,
    /// The caller gave a value.
    Value(T),
}

impl<T> Given<T> {
    /// Whether the caller did not name the field.
    pub fn is_left_out(&self) -> bool {
        matches!(self, Self::LeftOut)
    }

    /// The value, for an action that takes a null and a missing field alike.
    pub fn value(self) -> Option<T> {
        match self {
            Self::LeftOut | Self::Null => None,
            Self::Value(value) => Some(value),
        }
    }
}

impl<T: Serialize> Serialize for Given<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::LeftOut | Self::Null => serializer.serialize_none(),
            Self::Value(value) => value.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Given<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::deserialize(deserializer)?.map_or(Self::Null, Self::Value))
    }
}

impl<T: JsonSchema> JsonSchema for Given<T> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Option::<T>::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        Option::<T>::json_schema(generator)
    }
}
