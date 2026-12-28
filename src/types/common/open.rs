//! Enums and unions that keep what this build does not know.

use std::{fmt, marker::PhantomData};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value, json};

/// The name under which an unlisted word reaches a [`Serializer`]. JSON writes the word alone;
/// [`first_unlisted`](super::first_unlisted) stops at it.
pub(super) const UNLISTED: &str = "$unlisted";

/// An enum of words whose list may grow.
pub trait OpenEnum: Sized {
    /// Every word this build knows.
    const WORDS: &'static [&'static str];

    /// Reads any word. One that is not in [`Self::WORDS`] is kept.
    fn read(word: &str) -> Self;

    /// The word as it stands on the wire.
    fn as_str(&self) -> &str;

    /// Whether this build knows the word.
    fn is_listed(&self) -> bool;
}

/// A word that is in no list of this build. Only reading one makes it, so a listed word never
/// hides in here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnlistedWord(String);

impl UnlistedWord {
    pub(in crate::types) fn new(word: &str) -> Self {
        Self(word.to_owned())
    }

    /// The word itself.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for UnlistedWord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_newtype_struct(UNLISTED, &self.0)
    }
}

/// A variant of a union that this build does not know, as it came.
#[derive(Clone, PartialEq, Eq)]
pub struct UnlistedVariant {
    word: UnlistedWord,
    body: Value,
}

impl fmt::Debug for UnlistedVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnlistedVariant")
            .field("word", &self.word)
            .field("body", &super::value::Seen(&self.body))
            .finish()
    }
}

impl UnlistedVariant {
    pub(in crate::types) fn new(word: &str, body: Value) -> Self {
        Self {
            word: UnlistedWord::new(word),
            body,
        }
    }

    /// What the variant calls itself.
    pub fn word(&self) -> &str {
        self.word.as_str()
    }

    /// The JSON beside that word.
    pub fn body(&self) -> &Value {
        &self.body
    }

    /// Writes `{<tag>: word, ..body}`.
    pub(in crate::types) fn write_inside<S: Serializer>(
        &self,
        tag: &'static str,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let fields = self.body.as_object().into_iter().flatten();
        serializer.collect_map(
            std::iter::once((tag, Part::Word(&self.word)))
                .chain(fields.map(|(name, value)| (name.as_str(), Part::Json(value)))),
        )
    }

    /// Writes `{<tag>: word, <content>: body}`.
    pub(in crate::types) fn write_beside<S: Serializer>(
        &self,
        tag: &'static str,
        content: &'static str,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map([
            (tag, Part::Word(&self.word)),
            (content, Part::Json(&self.body)),
        ])
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Part<'a> {
    Word(&'a UnlistedWord),
    Json(&'a Value),
}

/// Reads a word of an [`OpenEnum`].
pub(in crate::types) fn read_word<'de, D: Deserializer<'de>, T: OpenEnum>(
    deserializer: D,
) -> Result<T, D::Error> {
    struct Word<T>(PhantomData<T>);

    impl<T: OpenEnum> de::Visitor<'_> for Word<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a string")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<T, E> {
            Ok(T::read(v))
        }
    }

    deserializer.deserialize_str(Word(PhantomData))
}

/// The schema of an [`OpenEnum`]: the list this build knows. `list` is `enum`, or `examples` where
/// the contract itself has no list.
pub(in crate::types) fn words_schema<T: OpenEnum>(
    name: &str,
    list: &str,
    domain: &str,
    says: Option<&str>,
) -> Schema {
    let mut schema = json_schema!({"type": "string", "x-domain": domain, "x-name": name});
    schema.insert(list.to_owned(), json!(T::WORDS));
    if let Some(says) = says {
        schema.insert("description".to_owned(), says.trim().into());
    }
    schema
}

/// The schema of one variant whose tag stands among its fields. The tag goes into the variant's own
/// definition, so that the shape says by itself what it is.
pub(in crate::types) fn variant_schema<T: JsonSchema>(
    generator: &mut SchemaGenerator,
    tag: &str,
    word: &str,
) -> Schema {
    let reference = generator.subschema_for::<T>();
    let name = T::schema_name();
    let shape = generator
        .definitions_mut()
        .get_mut(name.as_ref())
        .and_then(Value::as_object_mut)
        .expect("subschema_for has just defined it");
    if let Value::Object(fields) = shape
        .entry("properties")
        .or_insert_with(|| Value::Object(Map::new()))
    {
        fields.insert(tag.to_owned(), json!({ "const": word }));
    }
    if let Value::Array(required) = shape.entry("required").or_insert_with(|| json!([]))
        && !required.iter().any(|field| field == tag)
    {
        required.push(tag.into());
    }
    reference
}

/// Declares an enum of words. A word that is not in the list is read into `Unlisted`, says so with
/// [`is_listed`](OpenEnum::is_listed), and is written back unchanged.
///
/// The schema is the list. `open Name { .. }` publishes the words as examples instead, for a list
/// that the contract itself leaves open.
macro_rules! open_enum {
    (@says) => { None };
    (@says $says:literal) => { Some($says) };
    ($(#[doc = $says:literal])? open $name:ident { $($variant:ident = $word:literal),+ $(,)? }) => {
        $crate::types::common::open_enum! { @enum "examples" $(#[doc = $says])? $name { $($variant = $word),+ } }
    };
    ($(#[doc = $says:literal])? $name:ident { $($variant:ident = $word:literal),+ $(,)? }) => {
        $crate::types::common::open_enum! { @enum "enum" $(#[doc = $says])? $name { $($variant = $word),+ } }
    };
    (@enum $list:literal $(#[doc = $says:literal])? $name:ident { $($variant:ident = $word:literal),+ }) => {
        $(#[doc = $says])?
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant,)+
            /// A word this build does not know.
            Unlisted($crate::types::common::UnlistedWord),
        }

        impl $crate::types::common::OpenEnum for $name {
            const WORDS: &'static [&'static str] = &[$($word),+];

            fn read(word: &str) -> Self {
                match word {
                    $($word => Self::$variant,)+
                    _ => Self::Unlisted($crate::types::common::UnlistedWord::new(word)),
                }
            }

            fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $word,)+
                    Self::Unlisted(word) => word.as_str(),
                }
            }

            fn is_listed(&self) -> bool {
                !matches!(self, Self::Unlisted(_))
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                match self {
                    $(Self::$variant => serializer.serialize_str($word),)+
                    Self::Unlisted(word) => serde::Serialize::serialize(word, serializer),
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                $crate::types::common::read_word(deserializer)
            }
        }

        impl schemars::JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn schema_id() -> std::borrow::Cow<'static, str> {
                concat!(module_path!(), "::", stringify!($name)).into()
            }

            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                $crate::types::common::words_schema::<Self>(
                    stringify!($name),
                    $list,
                    module_path!(),
                    $crate::types::common::open_enum!(@says $($says)?),
                )
            }
        }
    };
}

/// Declares a union whose variants are told apart by a word. A variant this build does not know is
/// kept as its JSON in `Unlisted`; one it knows and cannot read is an error, never `Unlisted`.
///
/// `Name by "type" { .. }` finds the word among the variant's own fields. `Name by "kind" in "is"`
/// finds the variant under a field of its own beside the word, and has no schema: the shape that
/// flattens it says how it looks.
macro_rules! open_union {
    (@common $(#[$meta:meta])* $name:ident { $($variant:ident($type:ty)),+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name {
            $($variant(Box<$type>),)+
            /// A variant this build does not know.
            Unlisted($crate::types::common::UnlistedVariant),
        }

        $(impl From<$type> for $name {
            fn from(variant: $type) -> Self {
                Self::$variant(Box::new(variant))
            }
        })+
    };
    ($(#[$meta:meta])* $name:ident by $tag:literal in $content:literal {
        $($variant:ident($type:ty) = $word:literal),+ $(,)?
    }) => {
        $crate::types::common::open_union! { @common $(#[$meta])* $name { $($variant($type)),+ } }

        impl $name {
            /// The word that names the variant.
            pub fn word(&self) -> &str {
                match self {
                    $(Self::$variant(_) => $word,)+
                    Self::Unlisted(variant) => variant.word(),
                }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[derive(serde::Serialize)]
                #[serde(tag = $tag, content = $content)]
                enum Known<'a> {
                    $(#[serde(rename = $word)] $variant(&'a $type),)+
                }
                match self {
                    $(Self::$variant(variant) => Known::$variant(variant).serialize(serializer),)+
                    Self::Unlisted(variant) => variant.write_beside($tag, $content, serializer),
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(serde::Deserialize)]
                struct Pair {
                    #[serde(rename = $tag)]
                    word: String,
                    #[serde(rename = $content, default)]
                    content: serde_json::Value,
                }
                let Pair { word, content } = Pair::deserialize(deserializer)?;
                match word.as_str() {
                    $($word => serde_json::from_value(content).map(Self::$variant),)+
                    _ => Ok(Self::Unlisted($crate::types::common::UnlistedVariant::new(&word, content))),
                }
                .map_err(serde::de::Error::custom)
            }
        }
    };
    ($(#[doc = $says:literal])? $name:ident by $tag:literal {
        $($variant:ident($type:ty) = $word:literal),+ $(,)?
    }) => {
        $crate::types::common::open_union! { @common $(#[doc = $says])? $name { $($variant($type)),+ } }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[derive(serde::Serialize)]
                #[serde(tag = $tag)]
                enum Known<'a> {
                    $(#[serde(rename = $word)] $variant(&'a $type),)+
                }
                match self {
                    $(Self::$variant(variant) => Known::$variant(variant).serialize(serializer),)+
                    Self::Unlisted(variant) => variant.write_inside($tag, serializer),
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let mut fields = serde_json::Map::deserialize(deserializer)?;
                let Some(serde_json::Value::String(word)) = fields.remove($tag) else {
                    return Err(serde::de::Error::missing_field($tag));
                };
                let body = serde_json::Value::Object(fields);
                match word.as_str() {
                    $($word => serde_json::from_value(body).map(Self::$variant),)+
                    _ => Ok(Self::Unlisted($crate::types::common::UnlistedVariant::new(&word, body))),
                }
                .map_err(serde::de::Error::custom)
            }
        }

        impl schemars::JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn schema_id() -> std::borrow::Cow<'static, str> {
                concat!(module_path!(), "::", stringify!($name)).into()
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                $crate::types::common::union_schema(
                    &[$($crate::types::common::variant_schema::<$type>(generator, $tag, $word)),+],
                    stringify!($name),
                    $tag,
                    module_path!(),
                    $crate::types::common::open_enum!(@says $($says)?),
                )
            }
        }
    };
}

/// The schema of a union whose variants say by `tag` what they are.
pub(in crate::types) fn union_schema(
    variants: &[Schema],
    name: &str,
    tag: &str,
    domain: &str,
    says: Option<&str>,
) -> Schema {
    let mut schema = json_schema!({
        "oneOf": variants,
        "discriminator": { "propertyName": tag },
        "x-domain": domain,
        "x-name": name,
    });
    if let Some(says) = says {
        schema.insert("description".to_owned(), says.trim().into());
    }
    schema
}

pub(crate) use {open_enum, open_union};
