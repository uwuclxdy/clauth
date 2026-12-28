//! Compares two documents of the contract, each in the form that `clauth api --schema` prints.
//!
//! What may differ without a word: titles, number formats, `minimum: 0` of an unsigned integer
//! that the left side leaves out, a discriminator's mapping, where an inline shape is named, how
//! a null is spelled, `allOf` spread out, and the order inside `enum` and `required` ([`normal`]).
//! Everything else is listed.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

const DEFS: &str = "#/$defs/";

/// The tables of a document with the column that holds a row's id.
const TABLES: [(&str, &str); 5] = [
    ("actions", "action"),
    ("settings", "key"),
    ("events", "event"),
    ("routes", "route"),
    ("rights", "right"),
];

/// Every difference, one line each: where it is, then the left and the right side.
pub(crate) fn differences(left: &Value, right: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let both = Both {
        left: Side::new(left),
        right: Side::new(right),
    };
    for name in keys(&left["$defs"], &right["$defs"]) {
        let at = format!("shape {name}");
        match (&left["$defs"][&name], &right["$defs"][&name]) {
            (_, Value::Null) => found.push(format!("{at}: only on the left")),
            // The right side may name what stands inline on the left; it is compared where it is used.
            (Value::Null, _) => {}
            (a, b) => {
                let (mut a, mut b) = (normal(a, both.left.defs), normal(b, both.right.defs));
                // A shape that may be null says so at each use of it.
                a.remove(NULL);
                b.remove(NULL);
                both.shapes(&at, &a, &b, &mut found);
            }
        }
    }
    for (table, id) in TABLES {
        let (a, b) = (rows(&left[table], id), rows(&right[table], id));
        let ids: BTreeSet<&str> = a.keys().chain(b.keys()).copied().collect();
        for row in ids {
            let at = format!("{} {row}", table.trim_end_matches('s'));
            match (a.get(row), b.get(row)) {
                (Some(a), Some(b)) => {
                    if a.len() > 1 {
                        found.push(format!("{at}: stands {} times on the left", a.len()));
                    }
                    if b.len() > 1 {
                        found.push(format!("{at}: stands {} times on the right", b.len()));
                    }
                    if a.len() == 1 && b.len() == 1 {
                        both.rows(&at, a[0], b[0], &mut found);
                    }
                }
                (Some(_), None) => found.push(format!("{at}: only on the left")),
                (None, _) => found.push(format!("{at}: only on the right")),
            }
        }
    }
    found
}

/// Whether two values say the same, where a field left out and a null are one and numbers are
/// compared by value. The answer names the first place where they do not.
pub(crate) fn same_value(left: &Value, right: &Value) -> Result<(), String> {
    fn walk(at: &str, a: &Value, b: &Value) -> Result<(), String> {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => keys(a, b).iter().try_for_each(|key| {
                let of = |fields: &Map<_, _>| fields.get(key).cloned().unwrap_or_default();
                walk(&format!("{at}/{key}"), &of(x), &of(y))
            }),
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
                .iter()
                .zip(y)
                .enumerate()
                .try_for_each(|(i, (x, y))| walk(&format!("{at}/{i}"), x, y)),
            (Value::Number(x), Value::Number(y)) if x.as_f64() == y.as_f64() => Ok(()),
            _ if a == b => Ok(()),
            _ => Err(format!("{at}: {a} != {b}")),
        }
    }
    walk("", left, right)
}

struct Side<'a> {
    defs: &'a Map<String, Value>,
}

impl<'a> Side<'a> {
    fn new(document: &'a Value) -> Self {
        let defs = document["$defs"].as_object();
        Self {
            defs: defs.expect("a document has $defs"),
        }
    }

    /// The shape behind a reference, joined with what stands beside the reference.
    fn resolved(&self, node: &Map<String, Value>) -> Map<String, Value> {
        let Some(target) = reference(node) else {
            return node.clone();
        };
        let shape = self.defs.get(target);
        let mut base = normal(
            shape.unwrap_or_else(|| panic!("no shape {target}")),
            self.defs,
        );
        base.remove(NULL);
        let nullable = node.contains_key(NULL);
        let mut siblings = node.clone();
        siblings.remove("$ref");
        siblings.remove(NULL);
        let mut whole = join_constraints(siblings, base, self.defs);
        if nullable {
            whole.insert(NULL.to_owned(), json!(true));
        }
        if reference(&whole).is_some() {
            self.resolved(&whole)
        } else {
            whole
        }
    }
}

struct Both<'a> {
    left: Side<'a>,
    right: Side<'a>,
}

impl Both<'_> {
    fn shapes(
        &self,
        at: &str,
        a: &Map<String, Value>,
        b: &Map<String, Value>,
        found: &mut Vec<String>,
    ) {
        let (a, b) = if reference(a) == reference(b) {
            (a.clone(), b.clone())
        } else {
            (self.left.resolved(a), self.right.resolved(b))
        };
        let columns: BTreeSet<_> = a.keys().chain(b.keys()).collect();
        for key in columns {
            match (key.as_str(), a.get(key), b.get(key)) {
                ("properties", Some(x), Some(y)) => {
                    for field in keys(x, y) {
                        let at = format!("{at}.{field}");
                        match (x.get(&field), y.get(&field)) {
                            (Some(x), Some(y)) => self.nodes(&at, x, y, found),
                            (Some(_), None) => found.push(format!("{at}: only on the left")),
                            (None, _) => found.push(format!("{at}: only on the right")),
                        }
                    }
                }
                ("items" | "additionalProperties", Some(x), Some(y)) => {
                    self.nodes(&format!("{at}[]"), x, y, found);
                }
                ("oneOf", Some(Value::Array(x)), Some(Value::Array(y))) if x.len() == y.len() => {
                    for (i, (x, y)) in x.iter().zip(y).enumerate() {
                        self.nodes(&format!("{at}|{i}"), x, y, found);
                    }
                }
                ("minimum", None, Some(value))
                    if value.as_f64() == Some(0.0) && is_integer_node(&b) => {}
                (key, x, y) => values(&format!("{at}: {key}"), x, y, found),
            }
        }
    }

    fn nodes(&self, at: &str, a: &Value, b: &Value, found: &mut Vec<String>) {
        // A route's field may be a word for its type (`"string"`, `"Id"`) and not a schema.
        if !a.is_object() || !b.is_object() {
            values(at, Some(a), Some(b), found);
            return;
        }
        let (a, b) = (normal(a, self.left.defs), normal(b, self.right.defs));
        self.shapes(at, &a, &b, found);
    }

    fn rows(&self, at: &str, a: &Value, b: &Value, found: &mut Vec<String>) {
        let shape = |fields: &Value| Map::from_iter([("properties".to_owned(), fields.clone())]);
        for column in keys(a, b) {
            match (column.as_str(), a.get(&column), b.get(&column)) {
                ("with", Some(x @ Value::Object(_)), Some(y @ Value::Object(_))) => {
                    self.shapes(at, &shape(x), &shape(y), found);
                }
                ("gives", Some(x @ Value::Object(_)), Some(y @ Value::Object(_))) => {
                    self.shapes(&format!("{at} gives"), &shape(x), &shape(y), found);
                }
                ("takes", Some(x @ Value::Object(_)), Some(y @ Value::Object(_))) => {
                    self.shapes(&format!("{at}: takes"), &shape(x), &shape(y), found);
                }
                (column, x, y) => values(&format!("{at}: {column}"), x, y, found),
            }
        }
    }
}

/// The key under which [`normal`] says that a node may be null.
const NULL: &str = "null";

/// One form for each meaning. A null among the types, in the `enum`, in a `const` or as a choice
/// beside another schema says whether the node admits null; it is a value only when all of them
/// let it through. A base under `allOf` is spread into its heir and joined as a constraint; what
/// stands beside a `$ref` counts; the lists `enum` and `required`, which have no order, are
/// sorted; a discriminator keeps only its `propertyName`; titles, number formats and the zero
/// minimum of an unsigned integer are left out.
fn normal(schema: &Value, defs: &Map<String, Value>) -> Map<String, Value> {
    let mut node = schema.as_object().cloned().unwrap_or_default();
    let prior_null = node.remove(NULL).is_some();
    let bases = match node.remove("allOf") {
        Some(Value::Array(bases)) => bases,
        _ => Vec::new(),
    };
    let type_ok = type_allows_null(node.get("type"));
    let enum_ok = enum_allows_null(node.get("enum"));
    let const_ok = node.get("const").is_none_or(Value::is_null);
    let mut explicit = false;
    for key in ["anyOf", "oneOf"] {
        let is_null = |choice: &Value| *choice == json!({ "type": "null" });
        let Some(Value::Array(choices)) = node.get_mut(key) else {
            continue;
        };
        if choices.iter().any(is_null) {
            explicit = true;
            choices.retain(|choice| !is_null(choice));
            if choices.is_empty() {
                node.remove(key);
            }
        }
    }
    let choices_present = node.contains_key("anyOf") || node.contains_key("oneOf");
    let ref_ok = reference(&node).is_none_or(|name| {
        defs.get(name)
            .is_some_and(|shape| normal(shape, defs).contains_key(NULL))
    });
    let mut nullable = if explicit {
        type_ok && enum_ok && const_ok
    } else if choices_present {
        false
    } else {
        type_ok && enum_ok && const_ok && ref_ok
    };
    if explicit {
        for key in ["anyOf", "oneOf"] {
            let single = match node.get(key) {
                Some(Value::Array(choices)) if choices.len() == 1 => choices[0].clone(),
                _ => continue,
            };
            node.remove(key);
            let branch = normal(&single, defs);
            let outer = std::mem::take(&mut node);
            node = join_constraints(outer, without_null(branch), defs);
        }
    }
    if let Some(Value::Array(types)) = node.get_mut("type") {
        types.retain(|name| name != "null");
        if types.len() == 1 {
            let only = types.remove(0);
            node.insert("type".to_owned(), only);
        } else if types.is_empty() {
            node.remove("type");
        }
    }
    if let Some(Value::Array(words)) = node.get_mut("enum") {
        words.retain(|word| !word.is_null());
        words.sort_by_key(Value::to_string);
    }
    if let Some(Value::Array(fields)) = node.get_mut("required") {
        fields.sort_by_key(Value::to_string);
    }
    for base in bases {
        let entry = match base
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|to| to.strip_prefix(DEFS))
        {
            Some(name) => {
                let shape = defs.get(name).unwrap_or_else(|| panic!("no shape {name}"));
                let base_map = normal(shape, defs);
                let siblings: Map<String, Value> = base
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(key, _)| key != "$ref")
                    .collect();
                if siblings.is_empty() {
                    base_map
                } else {
                    let siblings = normal(&Value::Object(siblings), defs);
                    conjunction(base_map, siblings, defs)
                }
            }
            None => normal(&base, defs),
        };
        nullable = nullable && entry.contains_key(NULL);
        node = join_constraints(std::mem::take(&mut node), without_null(entry), defs);
    }
    let drop_discriminator =
        if let Some(Value::Object(discriminator)) = node.get_mut("discriminator") {
            discriminator.remove("mapping");
            discriminator.is_empty()
        } else {
            false
        };
    if drop_discriminator {
        node.remove("discriminator");
    }
    let is_number = matches!(
        node.get("type").and_then(Value::as_str),
        Some("integer" | "number")
    );
    node.retain(|key, _| match key.as_str() {
        "title" => false,
        "format" => !is_number,
        _ => true,
    });
    if nullable || prior_null {
        node.insert(NULL.to_owned(), json!(true));
    }
    node
}

/// Two schemas that both hold: constraints are joined, not overwritten, and a value is null
/// only when both admit it.
fn conjunction(
    a: Map<String, Value>,
    b: Map<String, Value>,
    defs: &Map<String, Value>,
) -> Map<String, Value> {
    let nullable = a.contains_key(NULL) && b.contains_key(NULL);
    let mut joined = join_constraints(without_null(a), without_null(b), defs);
    if nullable {
        joined.insert(NULL.to_owned(), json!(true));
    }
    joined
}

fn join_value(a: &Value, b: &Value, defs: &Map<String, Value>) -> Value {
    let (a, b) = (normal(a, defs), normal(b, defs));
    Value::Object(conjunction(a, b, defs))
}

/// `a`'s metadata wins; every constraint is joined with `b`'s.
fn join_constraints(
    mut a: Map<String, Value>,
    b: Map<String, Value>,
    defs: &Map<String, Value>,
) -> Map<String, Value> {
    for (key, value) in b {
        match key.as_str() {
            "properties" => {
                let Value::Object(fields) = value else {
                    continue;
                };
                let slot = a
                    .entry("properties".to_owned())
                    .or_insert_with(|| json!({}));
                if let Value::Object(own) = slot {
                    for (name, schema) in fields {
                        match own.get(&name).cloned() {
                            Some(existing) => {
                                own.insert(name, join_value(&existing, &schema, defs));
                            }
                            None => {
                                own.insert(name, schema);
                            }
                        }
                    }
                }
            }
            "required" => {
                let Value::Array(more) = value else { continue };
                let slot = a.entry("required".to_owned()).or_insert_with(|| json!([]));
                if let Value::Array(own) = slot {
                    for field in more {
                        if !own.contains(&field) {
                            own.push(field);
                        }
                    }
                }
            }
            "minimum" | "minLength" | "minItems" => {
                let tighter = match a.get(&key).and_then(Value::as_f64) {
                    Some(existing) => value.as_f64().is_some_and(|v| v > existing),
                    None => true,
                };
                if tighter {
                    a.insert(key, value);
                }
            }
            "maximum" | "maxLength" | "maxItems" => {
                let tighter = match a.get(&key).and_then(Value::as_f64) {
                    Some(existing) => value.as_f64().is_some_and(|v| v < existing),
                    None => true,
                };
                if tighter {
                    a.insert(key, value);
                }
            }
            "type" => {
                let joined = match a.get("type").cloned() {
                    Some(existing) => merge_type(&existing, &value),
                    None => value,
                };
                a.insert("type".to_owned(), joined);
            }
            "enum" => {
                let joined = match a.get("enum").cloned() {
                    Some(existing) => merge_enum(&existing, &value),
                    None => value,
                };
                a.insert("enum".to_owned(), joined);
            }
            "const" => {
                if let Some(existing) = a.get("const").cloned() {
                    if existing != value {
                        a.insert("const".to_owned(), json!([existing, value]));
                    }
                } else {
                    a.insert("const".to_owned(), value);
                }
            }
            "items" | "additionalProperties" => {
                let joined = match (a.get(&key).cloned(), &value) {
                    (Some(existing @ Value::Object(_)), Value::Object(_)) => {
                        join_value(&existing, &value, defs)
                    }
                    (Some(existing), _) => existing,
                    (None, _) => value,
                };
                a.insert(key, joined);
            }
            _ => {
                if !a.contains_key(&key) {
                    a.insert(key, value);
                }
            }
        }
    }
    if let Some(Value::Array(fields)) = a.get_mut("required") {
        fields.sort_by_key(Value::to_string);
    }
    // A type that a const already forces says nothing more.
    if let Some(constant) = a.get("const").cloned()
        && let Some(name) = a.get("type").and_then(Value::as_str).map(str::to_owned)
    {
        let kind = const_kind(&constant);
        if kind == name || (kind == "integer" && name == "number") {
            a.remove("type");
        }
    }
    a
}

fn const_kind(constant: &Value) -> &'static str {
    match constant {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn merge_type(a: &Value, b: &Value) -> Value {
    let names = |value: &Value| -> Vec<String> {
        match value {
            Value::String(name) => vec![name.clone()],
            Value::Array(names) => names
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    };
    let (x, y) = (names(a), names(b));
    let mut both: Vec<String> = x
        .iter()
        .filter(|name| {
            y.contains(name)
                || (name.as_str() == "number" && y.iter().any(|other| other == "integer"))
                || (name.as_str() == "integer" && y.iter().any(|other| other == "number"))
        })
        .cloned()
        .collect();
    if both.len() == 2
        && both.contains(&"number".to_owned())
        && both.contains(&"integer".to_owned())
    {
        both.retain(|name| name == "integer");
    }
    let values: Vec<Value> = if both.is_empty() {
        x.into_iter().chain(y).map(Value::String).collect()
    } else {
        both.into_iter().map(Value::String).collect()
    };
    match values.as_slice() {
        [only] => only.clone(),
        _ => Value::Array(values),
    }
}

fn merge_enum(a: &Value, b: &Value) -> Value {
    let (Value::Array(x), Value::Array(y)) = (a, b) else {
        return a.clone();
    };
    Value::Array(x.iter().filter(|word| y.contains(word)).cloned().collect())
}

fn without_null(mut node: Map<String, Value>) -> Map<String, Value> {
    node.remove(NULL);
    node
}

fn type_allows_null(kind: Option<&Value>) -> bool {
    match kind {
        Some(Value::String(name)) => name == "null",
        Some(Value::Array(names)) => names.iter().any(|name| name == "null"),
        None | Some(_) => true,
    }
}

fn enum_allows_null(words: Option<&Value>) -> bool {
    match words {
        Some(Value::Array(words)) => words.iter().any(Value::is_null),
        None | Some(_) => true,
    }
}

/// Whether the node is an integer. `minimum: 0` says nothing new of one that has no sign, which
/// is the only integer with a `minimum: 0` of its own: a signed one is written without it.
fn is_integer_node(node: &Map<String, Value>) -> bool {
    match node.get("type") {
        Some(Value::String(name)) => name == "integer",
        Some(Value::Array(names)) => names.iter().any(|name| name == "integer"),
        _ => false,
    }
}

fn reference(node: &Map<String, Value>) -> Option<&str> {
    node.get("$ref")?.as_str()?.strip_prefix(DEFS)
}

fn values(at: &str, a: Option<&Value>, b: Option<&Value>, found: &mut Vec<String>) {
    match (a, b) {
        (Some(a @ Value::Object(_)), Some(b @ Value::Object(_))) => {
            for key in keys(a, b) {
                values(&format!("{at}.{key}"), a.get(&key), b.get(&key), found);
            }
        }
        (Some(Value::Number(x)), Some(Value::Number(y))) if x.as_f64() == y.as_f64() => {}
        _ if a == b => {}
        _ => {
            let show =
                |side: Option<&Value>| side.map_or_else(|| "nothing".to_owned(), Value::to_string);
            found.push(format!("{at}: {} != {}", show(a), show(b)));
        }
    }
}

fn keys(a: &Value, b: &Value) -> BTreeSet<String> {
    let of = |value: &Value| value.as_object().cloned().unwrap_or_default().into_iter();
    of(a).chain(of(b)).map(|(key, _)| key).collect()
}

fn rows<'a>(table: &'a Value, id: &str) -> BTreeMap<&'a str, Vec<&'a Value>> {
    let mut map: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for row in table.as_array().into_iter().flatten() {
        let key = row[id].as_str().expect("a row has its id");
        map.entry(key).or_default().push(row);
    }
    map
}
