//! `shapes!`: the structs, enums and unions of a domain.

use schemars::Schema;
use serde_json::{Value, json};

/// Declares the shapes of a domain, in the notation of the contract:
///
/// ```text
/// shapes! {
///     /// Who takes over now.
///     Next {
///         profile: ProfileId,
///         why?: NextWhy,
///     }
///
///     enum NextWhy { Order = "order", LastOne = "last_one" }
///
///     union When by "is" { Now(WhenNow) = "now", At(WhenAt) = "at" }
/// }
/// ```
///
/// Each field of a struct says what the contract says of it:
///
/// | written | on the wire | in Rust |
/// |---|---|---|
/// | `name: T,` | always there | `T` |
/// | `name: Option<T>,` | always there, may be null | `Option<T>` |
/// | `name?: T,` | may be left out, never null | `Option<T>` |
/// | `name?: Option<T>,` | may be left out or null | `Option<T>` |
///
/// In an action's input (`input Name { .. }`) the last one is [`Given<T>`](super::Given), because
/// there a null is an order and a field left out is none.
///
/// A doc comment on a shape or a field is its description in the public files. Every shape gets a
/// field `extra`, which holds the fields this build does not know and writes them back. `enum` and
/// `union` are [`open_enum!`](super::open_enum) and [`open_union!`](super::open_union).
macro_rules! shapes {
    (@item [$($meta:tt)*] (enum $name:ident) $body:tt) => {
        $crate::types::common::open_enum! { $($meta)* $name $body }
    };
    (@item [$($meta:tt)*] (open enum $name:ident) $body:tt) => {
        $crate::types::common::open_enum! { $($meta)* open $name $body }
    };
    (@item [$($meta:tt)*] (union $name:ident by $tag:literal) $body:tt) => {
        $crate::types::common::open_union! { $($meta)* $name by $tag $body }
    };
    (@item [$($meta:tt)*] ($name:ident) $body:tt) => {
        $crate::types::common::shape! { $($meta)* $name $body }
    };
    ($($(# $meta:tt)* $($word:ident)+ $($tag:literal)? { $($body:tt)* })+) => {
        $($crate::types::common::shapes! {
            @item [$(# $meta)*] ($($word)+ $($tag)?) { $($body)* }
        })+
    };
}

/// Takes the null out of the schema of a field that is left out instead: `name?: T`.
pub(in crate::types) fn never_null(schema: &mut Schema) {
    let is_null = |schema: &Value| *schema == json!({ "type": "null" });
    if let Some(Value::Array(mut choices)) = schema.remove("anyOf") {
        choices.retain(|choice| !is_null(choice));
        for (key, value) in choices.remove(0).as_object().cloned().unwrap_or_default() {
            schema.insert(key, value);
        }
    }
    if let Some(Value::Array(types)) = schema.get_mut("type") {
        types.retain(|name| name != "null");
        let only = types.remove(0);
        schema.insert("type".to_owned(), only);
    }
    if let Some(Value::Array(words)) = schema.get_mut("enum") {
        words.retain(|word| !word.is_null());
    }
}

/// One struct of [`shapes!`], or with `input` in front the input of an action.
macro_rules! shape {
    (@next [$($head:tt)*] $name:ident $mode:ident { $($done:tt)* }) => {
        #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        $($head)*
        #[schemars(extend("x-domain" = module_path!()))]
        #[schemars(extend("x-name" = stringify!($name)))]
        pub struct $name {
            $($done)*
            #[serde(flatten)]
            pub extra: $crate::types::common::Extra,
        }
    };
    (@next $head:tt $name:ident input { $($done:tt)* }
        $(#[$meta:meta])* $field:ident ? : Option<$type:ty>, $($rest:tt)*) => {
        $crate::types::common::shape! { @next $head $name input {
            $($done)*
            $(#[$meta])*
            #[serde(default, skip_serializing_if = "crate::types::common::Given::is_left_out")]
            pub $field: $crate::types::common::Given<$type>,
        } $($rest)* }
    };
    (@next $head:tt $name:ident $mode:ident { $($done:tt)* }
        $(#[$meta:meta])* $field:ident ? : Option<$type:ty>, $($rest:tt)*) => {
        $crate::types::common::shape! { @next $head $name $mode {
            $($done)*
            $(#[$meta])*
            #[serde(skip_serializing_if = "Option::is_none")]
            pub $field: Option<$type>,
        } $($rest)* }
    };
    (@next $head:tt $name:ident $mode:ident { $($done:tt)* }
        $(#[$meta:meta])* $field:ident ? : $type:ty, $($rest:tt)*) => {
        $crate::types::common::shape! { @next $head $name $mode {
            $($done)*
            $(#[$meta])*
            #[serde(skip_serializing_if = "Option::is_none")]
            #[schemars(transform = crate::types::common::never_null)]
            pub $field: Option<$type>,
        } $($rest)* }
    };
    (@next $head:tt $name:ident $mode:ident { $($done:tt)* }
        $(#[$meta:meta])* $field:ident : $type:ty, $($rest:tt)*) => {
        $crate::types::common::shape! { @next $head $name $mode {
            $($done)*
            $(#[$meta])*
            pub $field: $type,
        } $($rest)* }
    };
    ($(#[$meta:meta])* input $name:ident { $($body:tt)* }) => {
        $crate::types::common::shape! { @next [$(#[$meta])*] $name input {} $($body)* }
    };
    ($(#[$meta:meta])* $name:ident { $($body:tt)* }) => {
        $crate::types::common::shape! { @next [$(#[$meta])*] $name object {} $($body)* }
    };
}

pub(crate) use {shape, shapes};
