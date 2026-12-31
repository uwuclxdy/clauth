//! Reading JSON that others write: a field of another type than expected is empty, and costs neither
//! its neighbours nor its line. Text is borrowed wherever it holds no escapes.

use std::{borrow::Cow, fmt, marker::PhantomData};

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

/// A single value of any kind.
#[derive(Debug, Clone, Default)]
pub(super) enum Loose<'a> {
    #[default]
    Nothing,
    Is(bool),
    Number(f64),
    Text(Cow<'a, str>),
    /// A list or an object where a single value was expected.
    Other,
}

impl<'a> Loose<'a> {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            _ => "",
        }
    }

    pub(super) fn into_text(self) -> Cow<'a, str> {
        match self {
            Self::Text(text) => text,
            _ => Cow::Borrowed(""),
        }
    }

    /// Whether a value of another kind than text stood here.
    pub(super) fn is_other(&self) -> bool {
        matches!(self, Self::Is(_) | Self::Number(_) | Self::Other)
    }

    /// A count, also one that was written as text.
    pub(super) fn count(&self) -> u64 {
        let number = match self {
            Self::Number(number) => *number,
            Self::Text(text) => text.trim().parse().unwrap_or_default(),
            _ => 0.0,
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "counts are exact up to 2^53, a negative one becomes 0"
        )]
        let count = number as u64;
        count
    }

    pub(super) fn is(&self) -> bool {
        matches!(self, Self::Is(true))
    }
}

/// What can be made of a value of any type: it is empty where nothing else is said.
pub(super) trait Lenient<'de>: Default {
    /// Of a single value, or of a list or an object that is not wanted here.
    fn one(_: Loose<'de>) -> Self {
        Self::default()
    }

    fn list<A: SeqAccess<'de>>(mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Self::one(Loose::Other))
    }

    fn object<A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Self::one(Loose::Other))
    }
}

/// Reads whatever stands there.
pub(super) fn any<'de, T: Lenient<'de>, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    from.deserialize_any(Any(PhantomData))
}

struct Any<T>(PhantomData<T>);

impl<'de, T: Lenient<'de>> Visitor<'de> for Any<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any value")
    }

    fn visit_unit<E>(self) -> Result<T, E> {
        Ok(T::one(Loose::Nothing))
    }

    fn visit_bool<E>(self, v: bool) -> Result<T, E> {
        Ok(T::one(Loose::Is(v)))
    }

    #[expect(clippy::cast_precision_loss, reason = "a count is far below 2^53")]
    fn visit_i64<E>(self, v: i64) -> Result<T, E> {
        Ok(T::one(Loose::Number(v as f64)))
    }

    #[expect(clippy::cast_precision_loss, reason = "a count is far below 2^53")]
    fn visit_u64<E>(self, v: u64) -> Result<T, E> {
        Ok(T::one(Loose::Number(v as f64)))
    }

    fn visit_f64<E>(self, v: f64) -> Result<T, E> {
        Ok(T::one(Loose::Number(v)))
    }

    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<T, E> {
        Ok(T::one(Loose::Text(Cow::Borrowed(v))))
    }

    fn visit_str<E>(self, v: &str) -> Result<T, E> {
        Ok(T::one(Loose::Text(Cow::Owned(v.to_owned()))))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<T, A::Error> {
        T::list(seq)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::object(map)
    }
}

impl<'de: 'a, 'a> Lenient<'de> for Loose<'a> {
    fn one(value: Loose<'de>) -> Self {
        value
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Loose<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        any(deserializer)
    }
}

/// Declares objects by the names of their fields: `Origin { kind = "kind": Loose<'a>, }`. `F` is
/// what becomes of the parts that only a reader who shows them needs.
macro_rules! loose {
    ($($name:ident { $($field:ident = $key:literal: $type:ty,)* })+) => {$(
        #[derive(Debug, Default)]
        struct $name<'a, F> {
            $($field: $type,)*
            of: std::marker::PhantomData<(&'a (), F)>,
        }

        impl<'de: 'a, 'a, F: Deserialize<'de> + Default> Lenient<'de> for $name<'a, F> {
            fn object<A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
                let mut is = Self::default();
                while let Some(key) = map.next_key::<Loose<'de>>()? {
                    match key.text() {
                        $($key => is.$field = map.next_value()?,)*
                        _ => { map.next_value::<IgnoredAny>()?; }
                    }
                }
                Ok(is)
            }
        }

        impl<'de: 'a, 'a, F: Deserialize<'de> + Default> Deserialize<'de> for $name<'a, F> {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                any(deserializer)
            }
        }
    )+};
}

pub(super) use loose;
