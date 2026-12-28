//! The door: every action's input judged against the declaration published for it.

use std::collections::{BTreeMap, BTreeSet};

use clauth::types::common::{BadInput, Given, document, read_input};
use serde_json::{Map, Value, json};

const GOOD_TIME: &str = "2026-01-01T00:00:00.000Z";
const CLOCK_PATTERN: &str = "^([01][0-9]|2[0-3]):[0-5][0-9]$";

type Check = fn(Value) -> Result<(), BadInput>;

fn checks() -> BTreeMap<String, Check> {
    clauth::types::tables()
        .into_iter()
        .flat_map(|(_, tables)| tables.actions)
        .map(|row| (row.id.to_owned(), row.check))
        .collect()
}

fn pointer(path: &[String]) -> String {
    path.iter().fold(String::new(), |mut out, part| {
        out.push('/');
        out.push_str(&part.replace('~', "~0").replace('/', "~1"));
        out
    })
}

fn deref<'a>(schema: &'a Value, defs: &'a Map<String, Value>) -> &'a Value {
    let mut schema = schema;
    for _ in 0..16 {
        let Some(name) = schema["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix("#/$defs/"))
        else {
            return schema;
        };
        schema = defs.get(name).unwrap_or_else(|| panic!("no def {name}"));
    }
    schema
}

fn one_of(schema: &Value) -> Option<&Vec<Value>> {
    schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_names(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn allowed_kinds(schema: &Value, defs: &Map<String, Value>, out: &mut BTreeSet<&'static str>) {
    let schema = deref(schema, defs);
    if let Some(constant) = schema.get("const") {
        out.insert(json_kind(constant));
        return;
    }
    if let Some(words) = schema.get("enum").and_then(Value::as_array) {
        for word in words {
            out.insert(json_kind(word));
        }
        return;
    }
    if schema.get("type").is_some() {
        for name in type_names(schema) {
            out.insert(match name {
                "integer" | "number" => "number",
                "null" => "null",
                "boolean" => "boolean",
                "string" => "string",
                "array" => "array",
                "object" => "object",
                _ => continue,
            });
        }
        return;
    }
    if let Some(choices) = one_of(schema) {
        for choice in choices {
            allowed_kinds(choice, defs, out);
        }
        return;
    }
    if schema.get("properties").is_some() || schema.get("required").is_some() {
        out.insert("object");
        return;
    }
    out.extend(["null", "boolean", "number", "string", "array", "object"]);
}

fn admits_null(schema: &Value, defs: &Map<String, Value>) -> bool {
    let mut kinds = BTreeSet::new();
    allowed_kinds(schema, defs, &mut kinds);
    kinds.contains("null")
}

fn wrong_value(schema: &Value, defs: &Map<String, Value>) -> Option<Value> {
    let mut kinds = BTreeSet::new();
    allowed_kinds(schema, defs, &mut kinds);
    [
        json!("not a value"),
        json!(7),
        json!(true),
        json!([1]),
        json!({"a": 1}),
        Value::Null,
    ]
    .into_iter()
    .find(|candidate| !kinds.contains(json_kind(candidate)))
}

fn branch_for(
    choices: &[Value],
    defs: &Map<String, Value>,
    at: &[String],
    selected: &BTreeMap<String, usize>,
) -> usize {
    if let Some(&index) = selected.get(&pointer(at)) {
        return index;
    }
    choices
        .iter()
        .position(|choice| {
            let resolved = deref(choice, defs);
            resolved.get("type") != Some(&json!("null"))
        })
        .unwrap_or(0)
}

fn property_schema<'a>(schema: &'a Value, name: &str) -> Option<&'a Value> {
    schema
        .get("properties")
        .and_then(|p| p.get(name))
        .or_else(|| {
            schema.get("additionalProperties").filter(|a| {
                a.is_object()
                    && !schema
                        .get("properties")
                        .is_some_and(|p| p.get(name).is_some())
            })
        })
}

fn synth_object(
    schema: &Value,
    defs: &Map<String, Value>,
    at: &[String],
    choices: &BTreeMap<String, usize>,
) -> Value {
    let mut map = Map::new();
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            let child = property_schema(schema, name).unwrap_or(&Value::Null);
            let mut child_at = at.to_vec();
            child_at.push(name.to_owned());
            map.insert(
                name.to_owned(),
                synth_valid(child, defs, &child_at, choices),
            );
        }
    }
    Value::Object(map)
}

fn synth_array(
    schema: &Value,
    defs: &Map<String, Value>,
    at: &[String],
    choices: &BTreeMap<String, usize>,
) -> Value {
    let items = schema.get("items").filter(|i| i.is_object());
    let min = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut len = if items.is_some() { min.max(1) } else { min };
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        len = len.min(max as usize);
    }
    let mut values = Vec::with_capacity(len);
    for i in 0..len {
        let mut child_at = at.to_vec();
        child_at.push(i.to_string());
        values.push(match items {
            Some(items) => synth_valid(items, defs, &child_at, choices),
            None => Value::Null,
        });
    }
    Value::Array(values)
}

fn synth_string(schema: &Value) -> Value {
    if schema.get("pattern").and_then(Value::as_str) == Some(CLOCK_PATTERN) {
        return json!("00:00");
    }
    let min = schema.get("minLength").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut text = GOOD_TIME.to_owned();
    while text.chars().count() < min {
        text.push('z');
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
        let max = max as usize;
        if text.chars().count() > max {
            text = "x".repeat(max);
        }
    }
    Value::String(text)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the bounds of the contract are whole"
)]
fn whole_to_i64(value: f64) -> i64 {
    value.trunc() as i64
}

fn synth_number(schema: &Value) -> Value {
    let mut value = schema.get("minimum").and_then(Value::as_f64).unwrap_or(0.0);
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
        value = value.min(max);
    }
    json!(whole_to_i64(value))
}

fn synth_valid(
    schema: &Value,
    defs: &Map<String, Value>,
    at: &[String],
    choices: &BTreeMap<String, usize>,
) -> Value {
    let schema = deref(schema, defs);
    if let Some(choices_arr) = one_of(schema) {
        let index = branch_for(choices_arr, defs, at, choices);
        return synth_valid(&choices_arr[index], defs, at, choices);
    }
    if let Some(constant) = schema.get("const") {
        return constant.clone();
    }
    if let Some(word) = schema
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|e| e.first())
    {
        return word.clone();
    }
    let types = type_names(schema);
    let chosen = types
        .iter()
        .find(|name| **name != "null")
        .copied()
        .or_else(|| types.first().copied());
    match chosen {
        Some("object") => synth_object(schema, defs, at, choices),
        Some("array") => synth_array(schema, defs, at, choices),
        Some("string") => synth_string(schema),
        Some("integer" | "number") => synth_number(schema),
        Some("boolean") => json!(false),
        Some("null") => Value::Null,
        _ if schema.get("properties").is_some() || schema.get("required").is_some() => {
            synth_object(schema, defs, at, choices)
        }
        _ => Value::Null,
    }
}

/// A value valid for `schema` that also holds the value at `target`.
fn synth_at(
    schema: &Value,
    defs: &Map<String, Value>,
    at: &[String],
    target: &[String],
    choices: &BTreeMap<String, usize>,
) -> Value {
    let schema = deref(schema, defs);
    if let Some(choices_arr) = one_of(schema) {
        let index = branch_for(choices_arr, defs, at, choices);
        return synth_at(&choices_arr[index], defs, at, target, choices);
    }
    if target == at {
        return synth_valid(schema, defs, at, choices);
    }
    let types = type_names(schema);
    let is_object = types.contains(&"object") || schema.get("properties").is_some();
    if is_object && target.len() > at.len() {
        let next = &target[at.len()];
        if let Some(child) = property_schema(schema, next) {
            let mut map = Map::new();
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for name in required.iter().filter_map(Value::as_str) {
                    let child_schema = property_schema(schema, name).unwrap_or(&Value::Null);
                    let mut child_at = at.to_vec();
                    child_at.push(name.to_owned());
                    let value = if name == next {
                        synth_at(child_schema, defs, &child_at, target, choices)
                    } else {
                        synth_valid(child_schema, defs, &child_at, choices)
                    };
                    map.insert(name.to_owned(), value);
                }
            }
            if !map.contains_key(next) {
                let mut child_at = at.to_vec();
                child_at.push(next.clone());
                map.insert(
                    next.clone(),
                    synth_at(child, defs, &child_at, target, choices),
                );
            }
            return Value::Object(map);
        }
    }
    let is_array = types.contains(&"array") || schema.get("items").is_some();
    if is_array && target.len() > at.len() {
        let next = &target[at.len()];
        if let Some(items) = schema.get("items").filter(|i| i.is_object())
            && let Ok(index) = next.parse::<usize>()
        {
            let min = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
            let max = schema
                .get("maxItems")
                .and_then(Value::as_u64)
                .map(|m| m as usize);
            let mut len = min.max(index + 1);
            if let Some(max) = max {
                len = len.min(max);
            }
            let mut values = Vec::with_capacity(len);
            for i in 0..len {
                let mut child_at = at.to_vec();
                child_at.push(i.to_string());
                let value = if i == index {
                    synth_at(items, defs, &child_at, target, choices)
                } else {
                    synth_valid(items, defs, &child_at, choices)
                };
                values.push(value);
            }
            return Value::Array(values);
        }
    }
    synth_valid(schema, defs, at, choices)
}

fn get_mut<'a>(value: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    let mut at = value;
    for part in path {
        at = match at {
            Value::Object(map) => map.get_mut(part)?,
            Value::Array(list) => list.get_mut(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(at)
}

fn bound_values(schema: &Value, base: &Value) -> Vec<(&'static str, Value)> {
    let mut cases = Vec::new();
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
        cases.push(("minimum", json!((min - 1.0) as i64)));
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
        cases.push(("maximum", json!((max + 1.0) as i64)));
    }
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
        cases.push((
            "minLength",
            Value::String("x".repeat((min as usize).saturating_sub(1))),
        ));
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
        cases.push(("maxLength", Value::String("x".repeat(max as usize + 1))));
    }
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
        let mut items = base.as_array().cloned().unwrap_or_default();
        items.truncate((min as usize).saturating_sub(1));
        cases.push(("minItems", Value::Array(items)));
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        let mut items = base.as_array().cloned().unwrap_or_default();
        let item = items.first().cloned().unwrap_or(Value::Null);
        while items.len() < max as usize + 1 {
            items.push(item.clone());
        }
        cases.push(("maxItems", Value::Array(items)));
    }
    cases
}

fn whole_number(value: f64) -> Value {
    if value.fract() == 0.0 {
        json!(whole_to_i64(value))
    } else {
        json!(value)
    }
}

/// An array of exactly `len` valid items of the array schema.
fn array_of_len(
    schema: &Value,
    base: &Value,
    at: &[String],
    len: usize,
    defs: &Map<String, Value>,
    choices: &BTreeMap<String, usize>,
) -> Value {
    let items = schema.get("items").filter(|items| items.is_object());
    let existing = base.as_array().and_then(|items| items.first()).cloned();
    let mut values = Vec::with_capacity(len);
    for i in 0..len {
        let mut child_at = at.to_vec();
        child_at.push(i.to_string());
        let value = match (items, &existing) {
            (Some(items), _) => synth_valid(items, defs, &child_at, choices),
            (None, Some(first)) => first.clone(),
            (None, None) => Value::Null,
        };
        values.push(value);
    }
    Value::Array(values)
}

/// One value for each bound, exactly at it.
fn bound_at(
    schema: &Value,
    base: &Value,
    at: &[String],
    defs: &Map<String, Value>,
    choices: &BTreeMap<String, usize>,
) -> Vec<(&'static str, Value)> {
    let mut cases = Vec::new();
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
        cases.push(("minimum", whole_number(min)));
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
        cases.push(("maximum", whole_number(max)));
    }
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
        cases.push(("minLength", Value::String("x".repeat(min as usize))));
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
        cases.push(("maxLength", Value::String("x".repeat(max as usize))));
    }
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
        cases.push((
            "minItems",
            array_of_len(schema, base, at, min as usize, defs, choices),
        ));
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        cases.push((
            "maxItems",
            array_of_len(schema, base, at, max as usize, defs, choices),
        ));
    }
    cases
}

struct BoundCase {
    path: Vec<String>,
    schema: Value,
    choices: BTreeMap<String, usize>,
}

struct FieldCase {
    path: Vec<String>,
    schema: Value,
    choices: BTreeMap<String, usize>,
}

struct NeededCase {
    parent: Vec<String>,
    field: String,
    choices: BTreeMap<String, usize>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the walk carries the schema and the three lists it fills"
)]
fn walk(
    schema: &Value,
    defs: &Map<String, Value>,
    at: &[String],
    choices: &BTreeMap<String, usize>,
    bounds: &mut Vec<BoundCase>,
    fields: &mut Vec<FieldCase>,
    needed: &mut Vec<NeededCase>,
    depth: usize,
) {
    if depth > 20 {
        return;
    }
    let resolved = deref(schema, defs);
    if let Some(choices_arr) = one_of(resolved) {
        let is_union = resolved.get("discriminator").is_some();
        let non_null = choices_arr
            .iter()
            .filter(|choice| choice.get("type") != Some(&json!("null")))
            .count();
        for (index, choice) in choices_arr.iter().enumerate() {
            if !is_union && non_null > 0 && choice.get("type") == Some(&json!("null")) {
                continue;
            }
            let mut next = choices.clone();
            next.insert(pointer(at), index);
            walk(choice, defs, at, &next, bounds, fields, needed, depth + 1);
            if !is_union {
                break;
            }
        }
        return;
    }
    if [
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
    ]
    .iter()
    .any(|key| resolved.get(key).is_some())
    {
        bounds.push(BoundCase {
            path: at.to_vec(),
            schema: resolved.clone(),
            choices: choices.clone(),
        });
    }
    let types = type_names(resolved);
    if types.contains(&"object") || resolved.get("properties").is_some() {
        if let Some(required) = resolved.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                needed.push(NeededCase {
                    parent: at.to_vec(),
                    field: name.to_owned(),
                    choices: choices.clone(),
                });
            }
        }
        if let Some(properties) = resolved.get("properties").and_then(Value::as_object) {
            for (name, prop) in properties {
                let mut path = at.to_vec();
                path.push(name.clone());
                fields.push(FieldCase {
                    path: path.clone(),
                    schema: prop.clone(),
                    choices: choices.clone(),
                });
                walk(
                    prop,
                    defs,
                    &path,
                    choices,
                    bounds,
                    fields,
                    needed,
                    depth + 1,
                );
            }
        }
    }
    if let Some(items) = resolved.get("items").filter(|i| i.is_object()) {
        let mut path = at.to_vec();
        path.push("0".to_owned());
        fields.push(FieldCase {
            path: path.clone(),
            schema: items.clone(),
            choices: choices.clone(),
        });
        walk(
            items,
            defs,
            &path,
            choices,
            bounds,
            fields,
            needed,
            depth + 1,
        );
    }
    if let Some(additional) = resolved
        .get("additionalProperties")
        .filter(|a| a.is_object())
    {
        let mut path = at.to_vec();
        path.push("k".to_owned());
        fields.push(FieldCase {
            path: path.clone(),
            schema: additional.clone(),
            choices: choices.clone(),
        });
        walk(
            additional,
            defs,
            &path,
            choices,
            bounds,
            fields,
            needed,
            depth + 1,
        );
    }
}

fn expect_refused(
    id: &str,
    check: Check,
    input: Value,
    expected: &str,
    what: &str,
    wrong: &mut Vec<String>,
) {
    match check(input) {
        Ok(()) => wrong.push(format!(
            "{id}: {what}: accepted, wanted a refusal at {expected}"
        )),
        Err(refusal) => {
            if refusal.field.as_deref() != Some(expected) {
                wrong.push(format!(
                    "{id}: {what}: refused at {:?}, wanted {expected} ({})",
                    refusal.field, refusal.why
                ));
            }
        }
    }
}

/// Protects every client of the contract: the door refuses what the published declaration
/// refuses, at the field that breaks it.
#[test]
fn every_action_refuses_what_its_declaration_refuses() {
    let doc = document().whole();
    let defs = doc["$defs"].as_object().unwrap();
    let checks = checks();
    let mut wrong = Vec::new();
    let mut total = 0;
    for row in doc["actions"].as_array().unwrap() {
        let id = row["action"].as_str().unwrap();
        let check = *checks
            .get(id)
            .unwrap_or_else(|| panic!("no check for {id}"));
        let empty = Map::new();
        let with_schema = row["with"].as_object().unwrap_or(&empty);
        let needs = row.get("needs").cloned().unwrap_or_else(|| json!([]));
        let root = json!({
            "type": "object",
            "properties": Value::Object(with_schema.clone()),
            "required": needs,
        });
        let none = BTreeMap::new();
        let base = synth_at(&root, defs, &[], &[], &none);
        if let Err(refusal) = check(base) {
            wrong.push(format!(
                "{id}: the valid input was refused: {:?} {}",
                refusal.field, refusal.why
            ));
            continue;
        }
        let mut bounds = Vec::new();
        let mut fields = Vec::new();
        let mut needed = Vec::new();
        walk(
            &root,
            defs,
            &[],
            &none,
            &mut bounds,
            &mut fields,
            &mut needed,
            0,
        );
        for need in &needed {
            total += 1;
            let mut input = synth_at(&root, defs, &[], &need.parent, &need.choices);
            let Some(parent) = get_mut(&mut input, &need.parent) else {
                wrong.push(format!(
                    "{id}: base lacks the object at {}",
                    pointer(&need.parent)
                ));
                continue;
            };
            if let Some(map) = parent.as_object_mut() {
                map.remove(&need.field);
            }
            let mut expected = need.parent.clone();
            expected.push(need.field.clone());
            let expected = pointer(&expected);
            expect_refused(
                id,
                check,
                input,
                &expected,
                &format!("left out {expected}"),
                &mut wrong,
            );
        }
        for field in &fields {
            let schema = deref(&field.schema, defs);
            let expected = pointer(&field.path);
            let base = synth_at(&root, defs, &[], &field.path, &field.choices);
            if get_mut(&mut base.clone(), &field.path).is_none() {
                wrong.push(format!("{id}: base lacks {expected}"));
                continue;
            }
            total += 1;
            let mutated = |value: Value| {
                let mut input = base.clone();
                *get_mut(&mut input, &field.path).unwrap() = value;
                input
            };
            if let Some(wrong_value) = wrong_value(schema, defs) {
                expect_refused(
                    id,
                    check,
                    mutated(wrong_value),
                    &expected,
                    &format!("wrong type at {expected}"),
                    &mut wrong,
                );
            }
            if !admits_null(schema, defs) {
                total += 1;
                expect_refused(
                    id,
                    check,
                    mutated(Value::Null),
                    &expected,
                    &format!("null at {expected}"),
                    &mut wrong,
                );
            }
        }
        for bound in &bounds {
            let expected = pointer(&bound.path);
            let base = synth_at(&root, defs, &[], &bound.path, &bound.choices);
            for (which, value) in bound_at(&bound.schema, &base, &bound.path, defs, &bound.choices)
            {
                total += 1;
                let mut input = base.clone();
                *get_mut(&mut input, &bound.path).unwrap() = value;
                if let Err(refusal) = check(input) {
                    wrong.push(format!(
                        "{id}: {which} at its bound at {expected}: refused at {:?} ({})",
                        refusal.field, refusal.why
                    ));
                }
            }
            for (which, value) in bound_values(&bound.schema, &base) {
                total += 1;
                let mut input = base.clone();
                *get_mut(&mut input, &bound.path).unwrap() = value;
                expect_refused(
                    id,
                    check,
                    input,
                    &expected,
                    &format!("{which} past its bound at {expected}"),
                    &mut wrong,
                );
            }
        }
    }
    assert!(total > 100, "only {total} cases were generated");
    assert_eq!(wrong, Vec::<String>::new());
}

/// Protects every client that copies an example: the declared input of each example passes the door.
#[test]
fn the_examples_of_new_action_pass_the_door() {
    let checks = checks();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/api/v1/examples");
    let mut wrong = Vec::new();
    let mut count = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if !name.starts_with("NewAction.") {
            continue;
        }
        count += 1;
        let body: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let id = body["action"].as_str().unwrap();
        let with = if body["with"].is_null() {
            json!({})
        } else {
            body["with"].clone()
        };
        let check = *checks
            .get(id)
            .unwrap_or_else(|| panic!("no check for {id}"));
        if let Err(refusal) = check(with) {
            wrong.push(format!("{name}: {id}: {:?} {}", refusal.field, refusal.why));
        }
    }
    assert!(count > 0, "no NewAction examples were read");
    assert_eq!(wrong, Vec::<String>::new());
}

fn valid_question() -> Value {
    json!({
        "questions": [{
            "id": "q_1",
            "text": "Which?",
            "options": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}],
        }]
    })
}

/// Protects a person from an action that acts on what the input did not say.
#[test]
fn the_named_cases_are_refused_at_their_field() {
    let field = |result: Result<(), BadInput>| result.unwrap_err().field;
    assert_eq!(
        field(read_input::<clauth::types::slot::SlotSet>(json!({})).map(drop)),
        Some("/profile".to_owned())
    );
    assert_eq!(
        field(read_input::<clauth::types::profile::ProfileSetAccount>(json!({})).map(drop)),
        Some("/same_as".to_owned())
    );
    assert_eq!(
        field(
            read_input::<clauth::types::profile::ProfileLoginAll>(json!({"how": null})).map(drop)
        ),
        Some("/how".to_owned())
    );
    let mut long = valid_question();
    long["title"] = json!("x".repeat(10_000));
    assert_eq!(
        field(read_input::<clauth::types::question::QuestionAdd>(long).map(drop)),
        Some("/title".to_owned())
    );
    let mut empty = valid_question();
    empty["questions"] = json!([]);
    assert_eq!(
        field(read_input::<clauth::types::question::QuestionAdd>(empty).map(drop)),
        Some("/questions".to_owned())
    );
    let mut five = valid_question();
    let one = five["questions"][0].clone();
    five["questions"] = Value::Array(vec![one; 5]);
    assert_eq!(
        field(read_input::<clauth::types::question::QuestionAdd>(five).map(drop)),
        Some("/questions".to_owned())
    );
    assert_eq!(
        field(
            read_input::<clauth::types::session::SessionRename>(
                json!({"title": "x".repeat(10_000)})
            )
            .map(drop)
        ),
        Some("/title".to_owned())
    );
    assert_eq!(
        field(read_input::<clauth::types::run::RunSendKeys>(json!({"keys": []})).map(drop)),
        Some("/keys".to_owned())
    );
    let keys: Vec<String> = (0..40).map(|i| format!("k{i}")).collect();
    assert_eq!(
        field(read_input::<clauth::types::run::RunSendKeys>(json!({"keys": keys})).map(drop)),
        Some("/keys".to_owned())
    );
    assert_eq!(
        field(
            read_input::<clauth::types::chain::ChainEditMember>(
                json!({"profile": "p_1", "early_margin": -5})
            )
            .map(drop)
        ),
        Some("/early_margin".to_owned())
    );
    let args: Vec<String> = (0..80).map(|i| format!("a{i}")).collect();
    assert_eq!(
        field(
            read_input::<clauth::types::session::SessionStart>(
                json!({"spec": {"folder": "/srv", "args": args}})
            )
            .map(drop)
        ),
        Some("/spec/args".to_owned())
    );
}

/// A whole number written as a float is an integer to JSON Schema.
#[test]
fn a_whole_float_is_an_integer_where_the_schema_says_integer() {
    let read = |text: &str| {
        read_input::<clauth::types::chain::ChainEdit>(serde_json::from_str(text).unwrap())
    };
    assert_eq!(read(r#"{"rest_s": 7.0}"#).unwrap().rest_s, Given::Value(7));
    assert_eq!(
        read(r#"{"rest_s": 1e3}"#).unwrap().rest_s,
        Given::Value(1000)
    );
    let refused = read(r#"{"rest_s": 7.5}"#).unwrap_err();
    assert_eq!(refused.field.as_deref(), Some("/rest_s"));
}

/// Protects a client from a parser refusal that names no field.
#[test]
fn a_parser_refusal_names_its_field() {
    let refusal = |result: Result<(), BadInput>| result.unwrap_err();
    assert_eq!(
        refusal(
            read_input::<clauth::types::away::AwayStart>(
                json!({"level": "desk", "until": "yesterday"})
            )
            .map(drop)
        )
        .field
        .as_deref(),
        Some("/until")
    );
    assert_eq!(
        refusal(
            read_input::<clauth::types::chain::ChainEditMember>(json!({"profile": "a@b"}))
                .map(drop)
        )
        .field
        .as_deref(),
        Some("/profile")
    );
    assert_eq!(
        refusal(
            read_input::<clauth::types::away::AwayStart>(json!({
                "level": "desk",
                "until_next": {"days": ["mon"], "at": "24:00", "zone": "UTC"},
            }))
            .map(drop)
        )
        .field
        .as_deref(),
        Some("/until_next/at")
    );
    assert_eq!(
        refusal(
            read_input::<clauth::types::chain::ChainEditMember>(
                json!({"profile": "p_1", "may_spend": 7})
            )
            .map(drop)
        )
        .field
        .as_deref(),
        Some("/may_spend")
    );
}
