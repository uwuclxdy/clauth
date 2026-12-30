//! What the object showed when the person decided, held against what it shows now.

use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

use super::Refusal;
use crate::types::{
    action::NewAction,
    common::{BadInput, CommonRefusal, Json, Kind, document},
};

/// One part of a path: `members[c_1]` is a field and an entry of the list in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part<'a> {
    Field(&'a str),
    /// The rest of the path in every entry, in order.
    Every,
    /// The entry with this id.
    Entry(&'a str),
}

/// What stops the reading of a path.
enum Stop {
    /// The entry is not there any more.
    Gone,
    /// The shape has no such path.
    NoPath,
}

/// The one look at `expect` that every action takes: what it named has to stand in `object` still.
pub(in crate::core) fn check_of(
    object: &impl Serialize,
    kind: &Kind,
    new: &NewAction,
    with: &Value,
) -> Result<(), Refusal> {
    check(object, kind, new.expect.as_ref(), with)
}

/// Refuses with `moved` when a path of `expect` leads to another value in `object`, and with
/// `invalid` when the shape of its kind has no such path. `with` is the action's input, which a
/// path may name: `servers[$name].on`.
pub(super) fn check(
    object: &impl Serialize,
    kind: &Kind,
    expect: Option<&Json>,
    with: &Value,
) -> Result<(), Refusal> {
    let Some(expect) = expect.filter(|expect| !expect.is_empty()) else {
        return Ok(());
    };
    let object = serde_json::to_value(object).unwrap_or_default();
    let shape = kind.shape().unwrap_or_default();
    for (path, expected) in expect.iter() {
        let no_path = || {
            Refusal::invalid(&BadInput {
                field: None,
                why: String::new(),
            })
            .at(format!(
                "/expect/{}",
                path.replace('~', "~0").replace('/', "~1")
            ))
        };
        let parts = parts(path, with).ok_or_else(no_path)?;
        match read(&object, &parts, &shape) {
            Ok(value) if same(&value, expected) => {}
            Ok(_) | Err(Stop::Gone) => return Err(Refusal::common(CommonRefusal::Moved)),
            Err(Stop::NoPath) => return Err(no_path()),
        }
    }
    Ok(())
}

/// Takes a path apart, `None` when it is none.
fn parts<'a>(path: &'a str, with: &'a Value) -> Option<Vec<Part<'a>>> {
    let mut parts = Vec::new();
    let mut rest = path;
    loop {
        // An id between brackets may hold a point.
        let end = rest.find(['.', '[']).unwrap_or(rest.len());
        let (name, behind) = rest.split_at(end);
        if name.is_empty() {
            return None;
        }
        parts.push(Part::Field(name));
        rest = behind;
        if let Some(open) = rest.strip_prefix('[') {
            let (id, behind) = open.split_once(']')?;
            parts.push(match id.strip_prefix('$') {
                Some(input) => Part::Entry(with.get(input)?.as_str()?),
                None if id.is_empty() => Part::Every,
                None => Part::Entry(id),
            });
            rest = behind;
        }
        if rest.is_empty() {
            return Some(parts);
        }
        rest = rest.strip_prefix('.')?;
    }
}

fn read(value: &Value, parts: &[Part<'_>], shape: &str) -> Result<Value, Stop> {
    let mut value = value;
    let mut walked = 0;
    for (index, part) in parts.iter().enumerate() {
        walked = index + 1;
        value = match part {
            // Past a null everything reads as null, where the shape goes on.
            _ if value.is_null() => &Value::Null,
            Part::Field(name) => value.get(name).unwrap_or(&Value::Null),
            Part::Entry(id) => value
                .as_array()
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
                })
                .ok_or(Stop::Gone)?,
            Part::Every => {
                let entries = value.as_array().ok_or(Stop::NoPath)?;
                let rest = &parts[index + 1..];
                return entries
                    .iter()
                    .map(|entry| read_rest(entry, rest))
                    .collect::<Option<Vec<_>>>()
                    .map(Value::Array)
                    .filter(|_| shape_has(shape, parts))
                    .ok_or(Stop::NoPath);
            }
        };
    }
    // A value that is there proves its path; only for a null the shape has to be asked.
    if value.is_null() && !shape_has(shape, &parts[..walked]) {
        return Err(Stop::NoPath);
    }
    Ok(value.clone())
}

/// The rest of a path behind `[]`, which holds fields alone.
fn read_rest(entry: &Value, parts: &[Part<'_>]) -> Option<Value> {
    let mut value = entry;
    for part in parts {
        let Part::Field(name) = part else {
            return None;
        };
        value = value.get(name).unwrap_or(&Value::Null);
    }
    Some(value.clone())
}

/// Whether the published shape has a field at this path.
fn shape_has(shape: &str, parts: &[Part<'_>]) -> bool {
    static SHAPES: OnceLock<Value> = OnceLock::new();
    let shapes = SHAPES.get_or_init(|| document().whole()["$defs"].take());
    let mut schema = shapes.get(shape);
    for part in parts {
        schema = schema
            .and_then(|schema| resolved(schema, shapes))
            .and_then(|schema| match part {
                Part::Field(name) => schema
                    .pointer(&format!("/properties/{name}"))
                    .or_else(|| schema.get("additionalProperties")),
                Part::Every | Part::Entry(_) => schema.get("items"),
            });
    }
    schema.is_some()
}

/// The schema behind references and the choice of nothing.
fn resolved<'a>(schema: &'a Value, shapes: &'a Value) -> Option<&'a Value> {
    let mut schema = schema;
    for _ in 0..16 {
        if schema.get("properties").is_some() {
            // A choice beside the fields says only which of them go together.
            return Some(schema);
        } else if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
            schema = shapes.get(target.rsplit('/').next()?)?;
        } else if let Some(choices) = schema.get("oneOf").and_then(Value::as_array) {
            schema = choices
                .iter()
                .find(|choice| choice.get("type").and_then(Value::as_str) != Some("null"))?;
        } else {
            return Some(schema);
        }
    }
    None
}

/// Whether both are the same value. `7` and `7.0` are.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            a == b
                || a.as_f64()
                    .zip(b.as_f64())
                    .is_some_and(|(a, b)| a.total_cmp(&b).is_eq())
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            let keys = |object: &serde_json::Map<String, Value>| object.len();
            keys(a) == keys(b)
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same(value, other)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests;
