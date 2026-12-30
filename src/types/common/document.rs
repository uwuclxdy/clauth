//! The public files: everything the domains declare, as JSON.

use std::{collections::BTreeMap, sync::LazyLock};

use schemars::{JsonSchema, Schema, SchemaGenerator, generate::SchemaSettings};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{
    ActionDef, ActionRow, Body, CommonRefusal, EventRow, Kind, Object, OpenEnum, Right, Word, Words,
};
use crate::types;
use crate::types::setting::SettingRow;

const DEFS: &str = "#/$defs/";

/// How long a field's value lives. A field says it with
/// `#[schemars(extend("x-lives" = "sampled"))]`, a shape for all its fields; a field that holds a
/// [`Secret`](super::Secret), in a list, a map or deeper, lives as [`Self::Secret`] by its type,
/// whatever its shape says, and cannot be marked otherwise. The public files leave it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lives {
    /// Written before anybody is told, and kept in the backup. A field that says nothing is
    /// recorded, because writing too much loses nothing.
    Recorded,
    /// Written in groups, once a second at most.
    Sampled,
    /// Made again from the chat files.
    Rebuilt,
    /// Never written.
    Live,
    /// A key, a token or a code: goes into no database, backup, log or error; whoever needs it
    /// later keeps it with the logins. Follows from the type `Secret`.
    Secret,
}

impl Lives {
    fn read(word: &Value) -> Self {
        match word.as_str() {
            Some("recorded") => Self::Recorded,
            Some("sampled") => Self::Sampled,
            Some("rebuilt") => Self::Rebuilt,
            Some("live") => Self::Live,
            Some("secret") => Self::Secret,
            _ => panic!("x-lives = {word} is none of recorded, sampled, rebuilt, live and secret"),
        }
    }
}

/// What one domain adds to the public files.
#[derive(Debug, Default, Serialize)]
struct Part {
    #[serde(rename = "$schema")]
    dialect: &'static str,
    #[serde(rename = "$defs", skip_serializing_if = "BTreeMap::is_empty")]
    shapes: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    actions: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    settings: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    events: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    routes: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rights: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    refusals: Vec<Value>,
}

impl Part {
    fn new() -> Self {
        Self {
            dialect: "https://json-schema.org/draft/2020-12/schema",
            ..Self::default()
        }
    }

    fn sort(&mut self) {
        for (rows, id) in [
            (&mut self.actions, "action"),
            (&mut self.settings, "key"),
            (&mut self.events, "event"),
            (&mut self.routes, "route"),
        ] {
            rows.sort_by(|a, b| a[id].as_str().cmp(&b[id].as_str()));
        }
    }
}

/// The whole contract as this build declares it. Its bytes depend on nothing but the declarations.
#[derive(Debug)]
pub struct Document {
    parts: BTreeMap<&'static str, Part>,
    lives: BTreeMap<(String, String), Lives>,
    open: Vec<String>,
}

/// Collects what every domain declares.
pub fn document() -> Document {
    let mut generator = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let mut parts = BTreeMap::new();
    let mut open = Vec::new();
    let mut lives = BTreeMap::new();
    Object::define(&mut generator);
    for (domain, tables) in types::tables() {
        let mut part = Part::new();
        for row in &tables.actions {
            open.extend(open_in_action(domain, row));
            let (action, input_name, gives_name) = action_json(row, &mut generator);
            for (column, name) in [("with", input_name), ("gives", gives_name)] {
                if action.get(column).is_some() {
                    let fields = json!({ "properties": action[column] });
                    if let Some(name) = name {
                        lives.extend(lives_of(&name, &fields));
                    }
                    lives.extend(lives_of(row.id, &fields));
                }
            }
            part.actions.push(action);
        }
        for row in &tables.settings {
            open.extend(open_in_setting(domain, row));
            let mut row = json!(row);
            // Only Rust knows what the entries are: the contract has no column for it.
            row.as_object_mut().and_then(|row| row.remove("entries"));
            part.settings.push(row);
        }
        for row in &tables.events {
            open.extend(no_sentence(domain, "event", row.id, row.says));
            part.events.push(event_json(row));
        }
        for row in &tables.reads {
            open.extend(no_sentence(domain, "route", row.route, row.says));
            for body in [&row.takes, &row.gives]
                .into_iter()
                .flatten()
                .chain(&row.also)
            {
                if let Body::Shape { define, .. } = body {
                    define(&mut generator);
                }
            }
            part.routes.push(row.json());
        }
        if domain == "common" {
            part.rights = rights(&mut open);
            part.refusals = refusals();
            open.extend(words_without_sentence(
                domain,
                "refusal",
                "",
                CommonRefusal::LIST,
            ));
            open.extend(words_without_sentence(
                domain,
                "error",
                "",
                super::ReadError::LIST,
            ));
        }
        part.sort();
        parts.insert(domain, part);
    }

    for (name, mut shape) in generator.take_definitions(false) {
        lives.extend(lives_of(&name, &shape));
        let domain = domain_of(&name, &shape);
        tidy(&mut shape);
        let part = parts
            .get_mut(domain.as_str())
            .unwrap_or_else(|| panic!("{name}: {domain} is no domain"));
        part.shapes.insert(name, shape);
    }
    for part in parts.values_mut() {
        for action in &mut part.actions {
            for column in ["with", "gives"] {
                if let Some(Value::Object(fields)) = action.get_mut(column) {
                    fields.values_mut().for_each(tidy);
                }
            }
        }
    }
    open.sort_unstable();
    Document { parts, lives, open }
}

impl Document {
    /// One JSON document with everything, whose references stay inside it.
    pub fn whole(&self) -> Value {
        let mut whole = Part::new();
        for part in self.parts.values() {
            whole.shapes.extend(part.shapes.clone());
            whole.actions.extend_from_slice(&part.actions);
            whole.settings.extend_from_slice(&part.settings);
            whole.events.extend_from_slice(&part.events);
            whole.routes.extend_from_slice(&part.routes);
            whole.rights.extend_from_slice(&part.rights);
            whole.refusals.extend_from_slice(&part.refusals);
        }
        whole.sort();
        json!(whole)
    }

    /// The same by domain: each file's name with its text. A reference to a shape of another
    /// domain names that domain's file.
    pub fn files(&self) -> BTreeMap<String, String> {
        let home: BTreeMap<&str, &str> = self
            .parts
            .iter()
            .flat_map(|(domain, part)| part.shapes.keys().map(|name| (name.as_str(), *domain)))
            .collect();
        self.parts
            .iter()
            .map(|(domain, part)| {
                let mut file = json!(part);
                point_into_files(&mut file, domain, &home);
                (format!("{domain}.json"), pretty(&file))
            })
            .collect()
    }

    /// How a field lives: of a shape by its name, of an action's input or result by the action's
    /// id or the name of the shape it is. A field nobody marked is [`Lives::Recorded`].
    pub fn lives(&self, shape: &str, field: &str) -> Lives {
        self.lives
            .get(&(shape.to_owned(), field.to_owned()))
            .copied()
            .unwrap_or(Lives::Recorded)
    }

    /// What the declarations leave open, one line each: `<domain> <what> <id> <column>`.
    pub fn open(&self) -> &[String] {
        &self.open
    }
}

/// JSON with two spaces and a line end.
pub fn pretty(value: &Value) -> String {
    format!("{value:#}\n")
}

/// The published schema of an action's input, with the definitions it refers to.
pub(crate) fn input_schema_for<A: ActionDef>() -> Value {
    let mut generator = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let mut root = <A::Input as JsonSchema>::json_schema(&mut generator);
    let mut properties = root.remove("properties").unwrap_or_else(|| json!({}));
    if let Some(fields) = properties.as_object_mut() {
        fields.values_mut().for_each(tidy);
    }
    let mut defs = Map::new();
    for (name, mut shape) in generator.take_definitions(false) {
        tidy(&mut shape);
        defs.insert(name, shape);
    }
    let mut schema = Map::new();
    if !defs.is_empty() {
        schema.insert("$defs".to_owned(), Value::Object(defs));
    }
    schema.insert("type".to_owned(), json!("object"));
    schema.insert("properties".to_owned(), properties);
    schema.insert(
        "required".to_owned(),
        root.remove("required").unwrap_or_else(|| json!([])),
    );
    Value::Object(schema)
}

fn action_json(
    row: &ActionRow,
    generator: &mut SchemaGenerator,
) -> (Value, Option<String>, Option<String>) {
    let words = |list: &[Word]| list.iter().map(|word| word.word).collect::<Vec<_>>();
    let mut input = (row.input)(generator);
    let input_name = shape_name(&input);
    let mut json = json!({
        "action": row.id,
        "on": row.on.map_or("-", OpenEnum::as_str),
        "right": row.right,
    });
    if let Some(fields) = input.remove("properties") {
        json["with"] = fields;
        json["needs"] = input.remove("required").unwrap_or_else(|| json!([]));
    }
    let mut gives = (row.gives)(generator);
    let gives_name = shape_name(&gives);
    if let Some(mut fields) = gives.remove("properties") {
        name_kinds(&mut fields);
        json["gives"] = fields;
    }
    if !row.kept {
        json["kept"] = json!(false);
    }
    for (flag, set) in [
        ("now", row.now),
        ("agents", row.agents),
        ("own", row.own),
        ("desk", row.desk),
    ] {
        if set {
            json[flag] = json!(true);
        }
    }
    if let Some(says) = row.says {
        json["says"] = json!(says);
    }
    for (column, list) in [
        ("asks", words(row.asks)),
        ("refuses", words(row.refuses)),
        ("expect", row.expect.to_vec()),
    ] {
        if !list.is_empty() {
            json[column] = json!(list);
        }
    }
    (json, input_name, gives_name)
}

/// The shape's declared name, when it is a shape of `shapes!`.
fn shape_name(schema: &Schema) -> Option<String> {
    schema
        .get("x-name")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Writes the id of a kind as the contract does in `gives`: a string that says of what `kind` it is.
fn name_kinds(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            if let Some(id) = fields.remove("x-id-of") {
                fields.remove("$ref");
                fields.insert("type".to_owned(), json!("string"));
                fields.insert("kind".to_owned(), json!(kind_of(&id)));
            }
            fields.values_mut().for_each(name_kinds);
            if let Some(choice) = fields.get("anyOf")
                && let Some(kind) = choice[0].get("kind").cloned()
            {
                fields.remove("anyOf");
                fields.insert("type".to_owned(), json!(["string", "null"]));
                fields.insert("kind".to_owned(), kind);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(name_kinds),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// The kind whose id a type holds: `ChainId` is the id of a `Chain`.
fn kind_of(id: &Value) -> &'static str {
    let shape = id.as_str().and_then(|name| name.strip_suffix("Id"));
    let mut kinds = Kind::WORDS.iter().copied();
    kinds
        .find(|word| Kind::read(word).shape().as_deref() == shape)
        .unwrap_or_else(|| panic!("{id} is the id of no kind"))
}

fn event_json(row: &EventRow) -> Value {
    let mut json = json!({
        "event": row.id,
        "about": row.about.as_ref().map_or("-", OpenEnum::as_str),
        "fields": row
            .fields
            .iter()
            .map(|(name, field)| ((*name).to_owned(), json!(field.as_str())))
            .collect::<super::Json>(),
    });
    if let Some(says) = row.says {
        json["says"] = json!(says);
    }
    json
}

/// The rights with the contract's sentence and risk for each.
fn rights(open: &mut Vec<String>) -> Vec<Value> {
    Right::WORDS
        .iter()
        .map(|word| {
            let (says, risk) = match Right::read(word) {
                Right::Read => ("Read everything this device may see.", None),
                Right::Control => ("Act on what runs.", None),
                Right::Sessions => (
                    "Start, resume, fork and delete sessions; write rules.",
                    Some("A session can run anything on the computer."),
                ),
                Right::Terminal => (
                    "Terminals and raw keys.",
                    Some("A terminal can run anything on the computer."),
                ),
                Right::Profiles => (
                    "Log in, add, spend resets, delete.",
                    Some("The device can add or remove logins."),
                ),
                Right::Files
                | Right::Git
                | Right::Settings
                | Right::Services
                | Right::Devices
                | Right::Programs
                | Right::Unlisted(_) => {
                    open.push(format!("common right {word} says"));
                    ("", None)
                }
            };
            json!({ "right": word, "says": says, "risk": risk })
        })
        .collect()
}

/// The common refusals with their sentences, where the code has one.
fn refusals() -> Vec<Value> {
    CommonRefusal::LIST
        .iter()
        .map(|word| {
            let mut row = json!({ "word": word.word });
            if let Some(says) = word.says {
                row["says"] = json!(says);
            }
            row
        })
        .collect()
}

fn open_in_action(domain: &str, row: &ActionRow) -> Vec<String> {
    let unset = [
        (row.form.is_none(), "form"),
        (row.stays.is_none(), "stays"),
        (row.says.is_none(), "says"),
    ];
    unset
        .into_iter()
        .filter(|(is_open, _)| *is_open)
        .map(|(_, column)| format!("{domain} action {} {column}", row.id))
        .chain(words_without_sentence(
            domain,
            "refusal",
            row.id,
            row.refuses,
        ))
        .chain(words_without_sentence(domain, "ask", row.id, row.asks))
        .collect()
}

fn words_without_sentence(domain: &str, what: &str, id: &str, words: &[Word]) -> Vec<String> {
    let of = if id.is_empty() {
        String::new()
    } else {
        format!("{id}/")
    };
    words
        .iter()
        .filter(|word| word.says.is_none())
        .map(|word| format!("{domain} {what} {of}{} says", word.word))
        .collect()
}

fn no_sentence(domain: &str, what: &str, id: &str, says: Option<&str>) -> Option<String> {
    says.is_none().then(|| format!("{domain} {what} {id} says"))
}

fn open_in_setting(domain: &str, row: &SettingRow) -> Option<String> {
    row.says
        .is_empty()
        .then(|| format!("{domain} setting {} says", row.key))
}

/// The domain of a shape: the module below `types` that declares it.
fn domain_of(name: &str, shape: &Value) -> String {
    shape["x-domain"]
        .as_str()
        .and_then(|module| module.split("::").nth(2))
        .unwrap_or_else(|| panic!("{name} does not say where it is declared: use `shapes!`"))
        .to_owned()
}

fn lives_of(name: &str, shape: &Value) -> Vec<((String, String), Lives)> {
    let whole = shape.get("x-lives");
    let fields = shape["properties"].as_object().into_iter().flatten();
    fields
        .filter_map(|(field, schema)| {
            let lives = field_lives(name, field, schema, whole)?;
            Some(((name.to_owned(), field.clone()), lives))
        })
        .collect()
}

/// Whether a [`Secret`](super::Secret) stands anywhere in the schema. What a reference leads to
/// is not looked into: that shape says itself how its fields live.
fn is_secret(schema: &Value) -> bool {
    match schema {
        Value::Object(fields) => {
            fields.get("x-secret") == Some(&json!(true)) || fields.values().any(is_secret)
        }
        Value::Array(values) => values.iter().any(is_secret),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

/// Gives `take` every value of an action's input that its declaration calls a
/// [`Secret`](super::Secret), with its place: each name that leads to it behind a `/`. `false` for
/// an action that nobody declared: whatever is a secret in it, nobody can say.
pub fn each_secret_of(
    action: &str,
    with: &mut Value,
    take: &mut dyn FnMut(&str, &mut Value),
) -> bool {
    type Inputs = (BTreeMap<&'static str, Value>, Map<String, Value>);
    static INPUTS: LazyLock<Inputs> = LazyLock::new(|| {
        let mut generator = SchemaSettings::draft2020_12()
            .for_serialize()
            .into_generator();
        let every = types::tables()
            .into_iter()
            .flat_map(|(_, tables)| tables.actions);
        let inputs = every.map(|row| (row.id, Value::from((row.input)(&mut generator))));
        (inputs.collect(), generator.take_definitions(false))
    });
    let (inputs, shapes) = &*INPUTS;
    let input = inputs.get(action);
    if let Some(input) = input {
        secrets_in(input, shapes, "", with, take);
    }
    input.is_some()
}

fn secrets_in(
    schema: &Value,
    shapes: &Map<String, Value>,
    place: &str,
    value: &mut Value,
    take: &mut dyn FnMut(&str, &mut Value),
) {
    if schema["x-secret"] == true {
        return take(place, value);
    }
    let shape = schema["$ref"].as_str().and_then(|to| to.rsplit('/').next());
    let shape = shape.and_then(|name| shapes.get(name)).into_iter();
    let choices = ["anyOf", "oneOf", "allOf"].map(|word| schema[word].as_array());
    for one in choices.into_iter().flatten().flatten().chain(shape) {
        secrets_in(one, shapes, place, value, take);
    }
    match value {
        Value::Array(entries) => {
            for (number, entry) in entries.iter_mut().enumerate() {
                let place = format!("{place}/{number}");
                secrets_in(&schema["items"], shapes, &place, entry, take);
            }
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                let own = schema["properties"].get(name);
                let schema = own.unwrap_or_else(|| &schema["additionalProperties"]);
                secrets_in(schema, shapes, &format!("{place}/{name}"), field, take);
            }
        }
        _ => {}
    }
}

/// How a field lives, `None` where neither its type, its own mark nor `whole`, the mark on its
/// shape, says it. `secret` follows from the type [`Secret`](super::Secret), and no other mark on
/// the field may stand against it.
fn field_lives(name: &str, field: &str, schema: &Value, whole: Option<&Value>) -> Option<Lives> {
    let own = schema.get("x-lives").map(Lives::read);
    if is_secret(schema) {
        assert!(
            matches!(own, None | Some(Lives::Secret)),
            "shape {name}.{field} is a Secret and lives as secret, not {own:?}"
        );
        return Some(Lives::Secret);
    }
    let lives = own.or_else(|| whole.map(Lives::read));
    assert!(
        lives != Some(Lives::Secret),
        "shape {name}.{field} is no Secret and cannot live as secret"
    );
    lives
}

/// Brings a schema into the form of the contract: no marks for Rust alone, no width of a number,
/// `oneOf` for a choice, and a nullable id or time written out.
fn tidy(schema: &mut Value) {
    let Value::Object(fields) = schema else {
        if *schema == json!(true) {
            *schema = json!({});
        }
        return;
    };
    fields.retain(|key, value| {
        let is_width = key == "format" && value.as_str().is_some_and(is_width);
        let says_nothing =
            matches!(key.as_str(), "additionalProperties" | "items") && *value == true;
        !key.starts_with("x-") && !is_width && !says_nothing
    });
    if let Some(choice) = fields.remove("anyOf") {
        if let Some(plain) = plain_or_null(&choice) {
            fields.extend(plain);
        } else {
            fields.insert("oneOf".to_owned(), choice);
        }
    }
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("properties", Value::Object(shapes)) => shapes.values_mut().for_each(tidy),
            ("oneOf", Value::Array(choices)) => choices.iter_mut().for_each(tidy),
            ("items" | "additionalProperties", value) => tidy(value),
            _ => {}
        }
    }
}

fn is_width(format: &str) -> bool {
    ["int", "uint", "float", "double"]
        .iter()
        .any(|width| format.starts_with(width))
}

/// `[<Id or Time>, null]` as the contract writes it.
fn plain_or_null(choice: &Value) -> Option<Map<String, Value>> {
    if choice[1] != json!({ "type": "null" }) {
        return None;
    }
    let plain = match choice[0]["$ref"].as_str()?.strip_prefix(DEFS)? {
        "Id" => json!({ "type": ["string", "null"] }),
        "Time" => json!({ "type": ["string", "null"], "format": "date-time" }),
        _ => return None,
    };
    plain.as_object().cloned()
}

fn point_into_files(value: &mut Value, domain: &str, home: &BTreeMap<&str, &str>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "$ref"
                    && let Value::String(target) = value
                    && let Some(name) = target.strip_prefix(DEFS)
                    && let Some(other) = home.get(name).filter(|other| **other != domain)
                {
                    *target = format!("{other}.json{DEFS}{name}");
                } else {
                    point_into_files(value, domain, home);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                point_into_files(value, domain, home);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}
