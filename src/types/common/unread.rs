//! What nobody could read: a field that is null and named in `unknown`.

use std::{borrow::Cow, fmt};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

/// The names of the fields whose value nobody could read. Only a [`Builder`] adds one, and
/// only [`Builder::new`] and reading JSON make one, so an object with this field cannot leave a
/// field null for that reason without naming it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Unknown(Vec<String>);

impl Unknown {
    fn none() -> Self {
        Self(Vec::new())
    }

    /// The names, in the order in which they were added.
    pub fn names(&self) -> &[String] {
        &self.0
    }
}

impl JsonSchema for Unknown {
    fn schema_name() -> Cow<'static, str> {
        "Unknown".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Names of fields whose value nobody could read.",
            "x-domain": module_path!(),
        })
    }
}

/// An object that says in `unknown` what nobody could read.
pub trait SaysUnknown {
    /// Its field `unknown`.
    fn unknown_mut(&mut self) -> &mut Unknown;
}

/// A value that has a form for "nobody could read it": null, or empty where the contract has no
/// null.
pub trait MayBeUnread {
    /// That form.
    fn unread() -> Self;
}

impl<T> MayBeUnread for Option<T> {
    fn unread() -> Self {
        None
    }
}

impl<T> MayBeUnread for Vec<T> {
    fn unread() -> Self {
        Self::new()
    }
}

/// A field of `T` that nobody may have been able to read, made with `field!`.
pub struct Field<T> {
    name: &'static str,
    clear: fn(&mut T),
}

impl<T> Field<T> {
    /// For `field!` alone, which keeps the name and the field together.
    pub(crate) fn new(name: &'static str, clear: fn(&mut T)) -> Self {
        Self {
            name: name.strip_prefix("r#").unwrap_or(name),
            clear,
        }
    }
}

impl<T> fmt::Debug for Field<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Field").field(&self.name).finish()
    }
}

/// Names a field of an object for [`Builder::unread`]: `field!(Profile, account)`. A field that
/// does not exist, or that is no [`MayBeUnread`], does not compile. A field without an empty form
/// is named with `kept`, for [`Builder::partly_unread`]: it always keeps what stands there.
macro_rules! field {
    ($object:ty, $field:ident, kept) => {
        $crate::types::common::Field::<$object>::new(stringify!($field), |object| {
            let _kept = &object.$field;
        })
    };
    ($object:ty, $field:ident) => {
        $crate::types::common::Field::<$object>::new(stringify!($field), |object| {
            object.$field = $crate::types::common::MayBeUnread::unread();
        })
    };
}

/// Builds an object that has `unknown`:
/// `Builder::new(|unknown| Profile { account, unknown, .. }).unread(field!(Profile, buys)).build()`.
#[derive(Debug)]
pub struct Builder<T>(T);

impl<T: SaysUnknown> Builder<T> {
    /// Starts from the whole object. A null in it means that the thing has none.
    pub fn new(object: impl FnOnce(Unknown) -> T) -> Self {
        Self(object(Unknown::none()))
    }

    /// Leaves the field null, or empty, because nobody could read it, and says so.
    #[must_use]
    pub fn unread(mut self, field: Field<T>) -> Self {
        (field.clear)(&mut self.0);
        self.partly_unread(field)
    }

    /// Keeps what stands in the field and says that nobody could read the rest of it: a balance
    /// that is known to be there, without its amount.
    #[must_use]
    pub fn partly_unread(mut self, Field { name, .. }: Field<T>) -> Self {
        let names = &mut self.0.unknown_mut().0;
        if !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
        self
    }

    /// The finished object.
    pub fn build(self) -> T {
        self.0
    }
}

pub(crate) use field;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::types::profile::Profile;

    /// Protects a person from a value that nobody could read and that shows as "has none".
    #[test]
    fn an_unread_field_is_empty_and_named() {
        let json = json!({
            "id": "p_1", "rev": 1, "name": "work", "harness": "claude",
            "provider": { "id": "anthropic", "name": "Anthropic" }, "type": "login",
            "login": { "state": "good" }, "in_slots": ["slot_1"], "usage": [],
            "headline": { "short": null, "long": null, "stock": null },
            "account": { "id": "a_1", "name": "a@example.net" },
            "available": { "is": "yes" }, "disabled": false, "can": {}, "unknown": ["note"],
        });
        let read: Profile = serde_json::from_value(json).unwrap();
        let built = Builder::new(|unknown| Profile { unknown, ..read })
            .unread(field!(Profile, account))
            .unread(field!(Profile, in_slots))
            .partly_unread(field!(Profile, harness))
            .unread(field!(Profile, account))
            .build();
        assert_eq!(built.account, None);
        assert_eq!(built.in_slots, []);
        assert_eq!(built.harness, Some(crate::types::common::Harness::Claude));
        assert_eq!(built.unknown.names(), ["account", "in_slots", "harness"]);
    }
}
