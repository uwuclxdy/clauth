//! The closed door: an action's input is judged against the schema published for it, before serde
//! reads it, and a parser that refuses a value after that names its place.

use std::fmt;

use serde::{
    Deserializer,
    de::{self, DeserializeOwned, DeserializeSeed, MapAccess, SeqAccess, Visitor},
    forward_to_deserialize_any,
};
use serde_json::{Map, Number, Value};

/// Where and why an input was refused. `field` is a JSON pointer into `with`, empty for the
/// whole input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refusal {
    pub(super) field: String,
    pub(super) why: String,
}

impl Refusal {
    fn at(path: &[String], why: impl Into<String>) -> Self {
        Self {
            field: pointer(path),
            why: why.into(),
        }
    }
}

fn pointer(path: &[String]) -> String {
    path.iter().fold(String::new(), |mut whole, part| {
        whole.push('/');
        whole.push_str(&part.replace('~', "~0").replace('/', "~1"));
        whole
    })
}

/// Judges `value` against `schema`, the published input schema of the action with its
/// definitions. Returns the value with each whole float in an `integer` place turned into an
/// integer, because JSON Schema counts `7.0` and `1e3` as integers.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the door takes the input value its caller holds and returns the checked one"
)]
pub(super) fn check(schema: &Value, value: Value) -> Result<Value, Refusal> {
    let defs = schema.get("$defs").and_then(Value::as_object);
    check_at(schema, &value, defs, &[])
}

fn resolve<'a>(schema: &'a Value, defs: Option<&'a Map<String, Value>>) -> Option<&'a Value> {
    let mut schema = schema;
    for _ in 0..16 {
        let Some(name) = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix("#/$defs/"))
        else {
            return Some(schema);
        };
        schema = defs?.get(name)?;
    }
    Some(schema)
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => left == right,
    }
}

fn kind_matches(kind: &Value, value: &Value) -> bool {
    let one = |name: &str| match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        _ => false,
    };
    match kind {
        Value::String(name) => one(name),
        Value::Array(names) => names.iter().filter_map(Value::as_str).any(one),
        _ => false,
    }
}

fn show_kind(kind: &Value) -> String {
    match kind {
        Value::String(name) => name.clone(),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        other => other.to_string(),
    }
}

fn type_has(schema: &Value, wanted: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(name)) => name == wanted,
        Some(Value::Array(names)) => names.iter().any(|name| name == wanted),
        _ => false,
    }
}

fn check_at(
    schema: &Value,
    value: &Value,
    defs: Option<&Map<String, Value>>,
    path: &[String],
) -> Result<Value, Refusal> {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        if let Some(name) = reference.strip_prefix("#/$defs/")
            && let Some(target) = defs.and_then(|defs| defs.get(name))
        {
            return check_at(target, value, defs, path);
        }
        return Err(Refusal::at(path, format!("unknown reference {reference}")));
    }
    if let Some(choices) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
    {
        return check_choice(schema, choices, value, defs, path);
    }
    if let Some(kind) = schema.get("type")
        && !kind_matches(kind, value)
    {
        return Err(Refusal::at(path, format!("expected {}", show_kind(kind))));
    }
    if let Some(constant) = schema.get("const")
        && !same(value, constant)
    {
        return Err(Refusal::at(path, format!("expected {constant}")));
    }
    if let Some(words) = schema.get("enum").and_then(Value::as_array)
        && !words.iter().any(|word| same(value, word))
    {
        return Err(Refusal::at(path, "not one of the listed values".to_owned()));
    }
    match value {
        Value::Null | Value::Bool(_) => Ok(value.clone()),
        Value::String(text) => {
            let length = text.chars().count() as f64;
            if let Some(minimum) = schema.get("minLength").and_then(Value::as_f64)
                && length < minimum
            {
                return Err(Refusal::at(path, format!("shorter than {minimum} signs")));
            }
            if let Some(maximum) = schema.get("maxLength").and_then(Value::as_f64)
                && length > maximum
            {
                return Err(Refusal::at(path, format!("longer than {maximum} signs")));
            }
            Ok(value.clone())
        }
        Value::Number(number) => check_number(schema, number, path),
        Value::Array(items) => check_array(schema, items, defs, path),
        Value::Object(fields) => check_object(schema, fields, defs, path),
    }
}

fn check_choice(
    schema: &Value,
    choices: &[Value],
    value: &Value,
    defs: Option<&Map<String, Value>>,
    path: &[String],
) -> Result<Value, Refusal> {
    if let Some(tag) = schema
        .get("discriminator")
        .and_then(|discriminator| discriminator.get("propertyName"))
        .and_then(Value::as_str)
    {
        let Some(fields) = value.as_object() else {
            return Err(Refusal::at(path, "expected an object".to_owned()));
        };
        let word = fields.get(tag).and_then(Value::as_str);
        for choice in choices {
            let expected = resolve(choice, defs)
                .and_then(|resolved| resolved.get("properties"))
                .and_then(|properties| properties.get(tag))
                .and_then(|tag_schema| tag_schema.get("const"))
                .and_then(Value::as_str);
            if word.is_some() && expected == word {
                return check_at(choice, value, defs, path);
            }
        }
        let mut at = path.to_vec();
        at.push(tag.to_owned());
        let why = if fields.contains_key(tag) {
            "not a known variant"
        } else {
            "missing its variant"
        };
        return Err(Refusal::at(&at, why.to_owned()));
    }
    if value.is_null() {
        for choice in choices {
            if check_at(choice, value, defs, path).is_ok() {
                return Ok(Value::Null);
            }
        }
    }
    let mut best: Option<Refusal> = None;
    for choice in choices {
        match check_at(choice, value, defs, path) {
            Ok(checked) => return Ok(checked),
            Err(refusal) => {
                let deeper = best
                    .as_ref()
                    .is_none_or(|best| refusal.field.len() > best.field.len());
                if deeper {
                    best = Some(refusal);
                }
            }
        }
    }
    Err(best.unwrap_or_else(|| Refusal::at(path, "matches no choice".to_owned())))
}

fn check_number(schema: &Value, number: &Number, path: &[String]) -> Result<Value, Refusal> {
    let value = number.as_f64().unwrap_or(f64::NAN);
    if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
        && value < minimum
    {
        return Err(Refusal::at(path, format!("below the minimum {minimum}")));
    }
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
        && value > maximum
    {
        return Err(Refusal::at(path, format!("above the maximum {maximum}")));
    }
    if type_has(schema, "integer")
        && number.is_f64()
        && let Some(whole) = whole_number(number)
    {
        return Ok(Value::Number(whole));
    }
    Ok(Value::Number(number.clone()))
}

fn whole_number(number: &Number) -> Option<Number> {
    /// Above it not every whole number has a double of its own.
    const WHOLE: f64 = 9_007_199_254_740_992.0;
    let value = number.as_f64()?;
    if value.fract() != 0.0 || !value.is_finite() {
        return None;
    }
    if value.abs() > WHOLE {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is whole, finite and inside both integer ranges"
    )]
    let converted = if value >= 0.0 {
        Number::from(value as u64)
    } else {
        Number::from(value as i64)
    };
    Some(converted)
}

fn check_array(
    schema: &Value,
    items: &[Value],
    defs: Option<&Map<String, Value>>,
    path: &[String],
) -> Result<Value, Refusal> {
    let length = items.len() as f64;
    if let Some(minimum) = schema.get("minItems").and_then(Value::as_f64)
        && length < minimum
    {
        return Err(Refusal::at(path, format!("fewer than {minimum} items")));
    }
    if let Some(maximum) = schema.get("maxItems").and_then(Value::as_f64)
        && length > maximum
    {
        return Err(Refusal::at(path, format!("more than {maximum} items")));
    }
    let item_schema = schema.get("items").filter(|items| items.is_object());
    let mut checked = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        checked.push(match item_schema {
            Some(item_schema) => {
                let mut child = path.to_vec();
                child.push(index.to_string());
                check_at(item_schema, item, defs, &child)?
            }
            None => item.clone(),
        });
    }
    Ok(Value::Array(checked))
}

fn check_object(
    schema: &Value,
    fields: &Map<String, Value>,
    defs: Option<&Map<String, Value>>,
    path: &[String],
) -> Result<Value, Refusal> {
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                let mut at = path.to_vec();
                at.push(name.to_owned());
                return Err(Refusal::at(&at, format!("missing field `{name}`")));
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    let additional = schema
        .get("additionalProperties")
        .filter(|value| value.is_object());
    let mut checked = Map::new();
    for (name, field) in fields {
        let child_schema = properties
            .and_then(|properties| properties.get(name))
            .or_else(|| {
                if properties.is_none_or(|properties| !properties.contains_key(name)) {
                    additional
                } else {
                    None
                }
            });
        let value = match child_schema {
            Some(child_schema) => {
                let mut child = path.to_vec();
                child.push(name.clone());
                check_at(child_schema, field, defs, &child)?
            }
            None => field.clone(),
        };
        checked.insert(name.clone(), value);
    }
    Ok(Value::Object(checked))
}

/// Reads `T` from an already checked value, naming the JSON pointer of the first place a parser
/// refuses.
pub(super) fn from_value<T: DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    let mut path: Vec<String> = Vec::new();
    match T::deserialize(Tracked {
        value,
        path: &mut path,
    }) {
        Ok(parsed) => Ok(parsed),
        Err(error) => Err(Refusal {
            field: pointer(&path),
            why: error.to_string(),
        }),
    }
}

struct Tracked<'a> {
    value: Value,
    path: &'a mut Vec<String>,
}

impl<'de> Deserializer<'de> for Tracked<'_> {
    type Error = serde_json::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let Tracked { value, path } = self;
        match value {
            Value::Object(fields) => visitor.visit_map(TrackedMap {
                iter: fields.into_iter().collect::<Vec<_>>().into_iter(),
                path,
                pending: None,
            }),
            Value::Array(items) => visitor.visit_seq(TrackedSeq {
                iter: items.into_iter(),
                path,
                index: 0,
            }),
            other => other.deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.value.is_null() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.value.deserialize_enum(name, variants, visitor)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

struct TrackedMap<'a> {
    iter: std::vec::IntoIter<(String, Value)>,
    path: &'a mut Vec<String>,
    pending: Option<(String, Value)>,
}

impl<'de> MapAccess<'de> for TrackedMap<'_> {
    type Error = serde_json::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        let Some((key, value)) = self.iter.next() else {
            return Ok(None);
        };
        let parsed = seed.deserialize(Tracked {
            value: Value::String(key.clone()),
            path: &mut *self.path,
        })?;
        self.pending = Some((key, value));
        Ok(Some(parsed))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let Some((key, value)) = self.pending.take() else {
            return Err(de::Error::custom("a value came with no key"));
        };
        self.path.push(key);
        match seed.deserialize(Tracked {
            value,
            path: &mut *self.path,
        }) {
            Ok(parsed) => {
                self.path.pop();
                Ok(parsed)
            }
            Err(error) => Err(error),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct TrackedSeq<'a> {
    iter: std::vec::IntoIter<Value>,
    path: &'a mut Vec<String>,
    index: usize,
}

impl<'de> SeqAccess<'de> for TrackedSeq<'_> {
    type Error = serde_json::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        let Some(value) = self.iter.next() else {
            return Ok(None);
        };
        let index = self.index;
        self.index += 1;
        self.path.push(index.to_string());
        match seed.deserialize(Tracked {
            value,
            path: &mut *self.path,
        }) {
            Ok(parsed) => {
                self.path.pop();
                Ok(Some(parsed))
            }
            Err(error) => Err(error),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.why)
    }
}

#[cfg(test)]
mod tests {
    use super::check;

    /// Protects this computer: each rule of the door takes the input at its edge and refuses the
    /// nearest past it.
    #[test]
    fn every_rule_takes_its_own_edge() {
        for (schema, takes, refuses) in [
            (r#"{"type":"integer"}"#, "7.0", "7.5"),
            (r#"{"type":"string"}"#, r#""""#, "null"),
            (r#"{"const":true}"#, "true", "false"),
            (r#"{"enum":["a","b"]}"#, r#""b""#, r#""c""#),
            (r#"{"minLength":2}"#, r#""ab""#, r#""a""#),
            (r#"{"maxLength":3}"#, r#""abc""#, r#""abcd""#),
            (r#"{"minimum":5}"#, "5", "4"),
            (r#"{"maximum":5}"#, "5", "6"),
            (r#"{"minItems":2}"#, "[1,2]", "[1]"),
            (r#"{"maxItems":2}"#, "[1,2]", "[1,2,3]"),
            (r#"{"items":{"type":"null"}}"#, "[null]", "[1]"),
            (r#"{"required":["a"]}"#, r#"{"a":null}"#, r#"{"b":1}"#),
            (
                r#"{"properties":{"a":{"const":1}}}"#,
                r#"{"a":1}"#,
                r#"{"a":2}"#,
            ),
            (
                r#"{"additionalProperties":{"const":1}}"#,
                r#"{"k":1}"#,
                r#"{"k":2}"#,
            ),
            (r#"{"oneOf":[{"const":1},{"type":"null"}]}"#, "null", "2"),
            (
                r#"{"discriminator":{"propertyName":"is"},
                    "oneOf":[{"properties":{"is":{"const":"at"}}}]}"#,
                r#"{"is":"at"}"#,
                r#"{"is":"on"}"#,
            ),
        ] {
            let read = |text| serde_json::from_str(text).unwrap();
            check(&read(schema), read(takes)).unwrap();
            check(&read(schema), read(refuses)).expect_err(schema);
        }
    }
}
