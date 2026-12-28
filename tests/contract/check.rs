//! Checks the examples against the document: every body fits its shape and has no field the shape
//! lacks, every action, event, route and setting that a body names exists and is used as declared,
//! and inside the made-up computer every id that something points at is there. Of the document
//! itself: every path in `expect` leads to a field.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use clauth::types::{self, common::Kind, common::OpenEnum};
use jsonschema::Validator;
use serde_json::{Map, Value, json};

/// Settings that only the examples have: they show the types `time` and `days`.
const SHOWN_ONLY: [&str; 2] = ["notification.quiet_from", "rule.work_days"];

/// What starts or writes to a session: a rule that does it needs `limits.spend`.
const NEEDS_CAP: [&str; 7] = [
    "session.start",
    "session.send",
    "session.slash_command",
    "session.resume",
    "session.fork",
    "session.delegate",
    "job.start",
];

/// Where the objects of the made-up computer point: kind, path, the kind it points at.
const POINTERS: &[(&str, &str, &str)] = &[
    ("job", "project", "project"),
    ("job", "holder.session", "session"),
    ("job", "state.question", "question"),
    ("job", "sessions.*.session", "session"),
    ("job", "sessions.*.profile", "profile"),
    ("job_kind", "picks.*.profile", "profile"),
    ("job_kind", "picks.*.chain", "chain"),
    ("job_kind", "now.profile", "profile"),
    ("claim", "project", "project"),
    ("claim", "by.id", "session"),
    ("claim", "waiting.*.id", "session"),
    ("away", "asked.*.session", "session"),
    ("away", "digest.finished.*.id", "session"),
    ("session", "job", "job"),
    ("session", "profile.id", "profile"),
    ("session", "project", "project"),
    ("session", "parent", "session"),
    ("session", "state.questions.*", "question"),
    ("session", "runs.*", "run"),
    ("run", "session", "session"),
    ("run", "profile", "profile"),
    ("run", "follows", "chain"),
    ("question", "session", "session"),
    ("question", "action", "action"),
    ("item", "session", "session"),
    ("item", "question", "question"),
    ("slot", "profiles.*", "profile"),
    ("slot", "resting.*", "profile"),
    ("slot", "chain", "chain"),
    ("slot", "next.profile", "profile"),
    ("chain", "members.*.id", "profile"),
    ("chain", "next.profile", "profile"),
    ("profile", "in_slots.*", "slot"),
    ("profile", "in_chains.*", "chain"),
    ("profile", "service", "service"),
    ("project", "parent", "project"),
    ("message", "to.*.session", "session"),
    ("command", "session", "session"),
    ("view", "of", "service"),
    ("terminal", "project", "project"),
    ("terminal", "session", "session"),
    ("notification", "session", "session"),
    ("notification", "profile", "profile"),
    ("notification", "project", "project"),
    ("notification", "service", "service"),
];

/// One body of `api/v1/examples/` with the shape it has.
#[derive(Debug, Clone)]
pub(crate) struct Example {
    /// Its file, with the place in it for one of a list of frames.
    pub(crate) at: String,
    pub(crate) shape: String,
    pub(crate) body: Value,
}

/// Every example but those under `unknown/`, which break the contract on purpose.
/// `<Shape>.<what>.json` holds one body, `frames.*.json` and `world/*.json` hold a list of frames.
pub(crate) fn examples(folder: &Path) -> Vec<Example> {
    let mut found = Vec::new();
    for folder in [folder.to_owned(), folder.join("world")] {
        let in_world = folder.ends_with("world");
        for file in fs::read_dir(&folder).expect("the examples are there") {
            let path = file.expect("a readable folder").path();
            if path.extension().is_none_or(|end| end != "json") {
                continue;
            }
            let name = path.file_name().and_then(|name| name.to_str());
            let name = name.expect("a plain file name").to_owned();
            let text = fs::read_to_string(&path).expect("a readable file");
            let body: Value = serde_json::from_str(&text).expect("JSON");
            let at = if in_world {
                format!("world/{name}")
            } else {
                name.clone()
            };
            if in_world || name.starts_with("frames") {
                let frames = body.as_array().expect("a list of frames").iter();
                found.extend(frames.enumerate().map(|(i, frame)| Example {
                    at: format!("{at}[{i}]"),
                    shape: "Frame".to_owned(),
                    body: frame.clone(),
                }));
            } else {
                let shape = name.split('.').next().unwrap_or_default().to_owned();
                found.push(Example { at, shape, body });
            }
        }
    }
    found.sort_by(|a, b| a.at.cmp(&b.at));
    found
}

/// Everything wrong with these examples by themselves or with the tables they name, and every path
/// in `expect` of the document that leads nowhere.
pub(crate) fn findings<'a>(
    document: &Value,
    examples: impl IntoIterator<Item = &'a Example>,
) -> Vec<String> {
    let mut contract = Contract::new(document);
    let mut found = contract.paths_to_nothing();
    for example in examples {
        contract.example(example, &mut found);
    }
    found
}

struct Contract<'a> {
    document: &'a Value,
    actions: BTreeMap<&'a str, &'a Value>,
    settings: BTreeMap<&'a str, &'a Value>,
    events: BTreeMap<&'a str, &'a Value>,
    routes: BTreeMap<&'a str, &'a Value>,
    checks: BTreeMap<String, types::common::ActionRow>,
    validators: BTreeMap<String, Validator>,
}

impl<'a> Contract<'a> {
    fn new(document: &'a Value) -> Self {
        let rows = |table: &str, id: &str| {
            let rows = document[table].as_array().into_iter().flatten();
            rows.map(|row| (row[id].as_str().expect("a row has its id"), row))
                .collect::<BTreeMap<_, _>>()
        };
        let actions = types::tables()
            .into_iter()
            .flat_map(|(_, tables)| tables.actions);
        Self {
            document,
            actions: rows("actions", "action"),
            settings: rows("settings", "key"),
            events: rows("events", "event"),
            routes: rows("routes", "route"),
            checks: actions.map(|row| (row.id.to_owned(), row)).collect(),
            validators: BTreeMap::new(),
        }
    }

    /// The paths in `expect` of an action's row that lead nowhere.
    fn paths_to_nothing(&self) -> Vec<String> {
        let mut found = Vec::new();
        for (id, row) in &self.actions {
            let paths = list(&row["expect"]).iter().filter_map(Value::as_str);
            self.expects(id, row, paths, &mut found);
        }
        found
    }

    /// Whether each path leads to a field of the object that the action acts on: the one `on`
    /// names, or for an action on none the one its id starts with.
    fn expects<'p>(
        &self,
        id: &str,
        row: &Value,
        paths: impl Iterator<Item = &'p str>,
        found: &mut Vec<String>,
    ) {
        let kind = match row["on"].as_str() {
            Some("-") | None => id.split('.').next().unwrap_or_default(),
            Some(kind) => kind,
        };
        let object = Kind::read(kind).shape().unwrap_or_default();
        for path in paths {
            if !self.reaches(&self.document["$defs"][&object], path, &row["with"]) {
                found.push(format!("{id}: expect: {object} has no {path}"));
            }
        }
    }

    /// Whether a path leads to a field of this shape: `a.b`, `a[].b`, `a[<id>].b`, or `a[$c].b`
    /// where `c` is one of the action's inputs.
    fn reaches(&self, node: &Value, path: &str, takes: &Value) -> bool {
        if let Some(name) = node["$ref"].as_str() {
            let name = name.trim_start_matches("#/$defs/");
            return self.reaches(&self.document["$defs"][name], path, takes);
        }
        if node["properties"].is_null() {
            let mut choices = list(&node["oneOf"]).iter();
            return choices.any(|choice| self.reaches(choice, path, takes));
        }
        // An id in brackets may hold a dot.
        let (field, mut rest) = path.split_at(path.find(['.', '[']).unwrap_or(path.len()));
        let mut node = &node["properties"][field];
        if let Some(entry) = rest.strip_prefix('[') {
            let Some((key, after)) = entry.split_once(']') else {
                return false;
            };
            if key
                .strip_prefix('$')
                .is_some_and(|input| takes[input].is_null())
            {
                return false;
            }
            (node, rest) = (&node["items"], after);
        }
        match rest.strip_prefix('.') {
            Some(rest) => self.reaches(node, rest, takes),
            None => rest.is_empty() && !node.is_null(),
        }
    }

    /// What is wrong with `body` as a node of this schema; `name` is where the schema stands.
    fn errors(&mut self, name: &str, schema: &Value, body: &Value) -> Vec<String> {
        let validator = self.validators.entry(name.to_owned()).or_insert_with(|| {
            let mut whole = schema.clone();
            whole["$defs"] = self.document["$defs"].clone();
            jsonschema::validator_for(&whole).expect("a schema of the document")
        });
        let errors = validator.iter_errors(body);
        errors
            .map(|error| format!("{}: {error}", error.instance_path()))
            .collect()
    }

    fn body(&mut self, at: &str, shape: &str, body: &Value, found: &mut Vec<String>) {
        if self.document["$defs"].get(shape).is_none() {
            found.push(format!("{at}: no shape {shape}"));
            return;
        }
        let schema = json!({ "$ref": format!("#/$defs/{shape}") });
        let mut wrong = self.errors(shape, &schema, body);
        if wrong.is_empty() {
            self.fields_without_a_place(&schema, body, "", &mut wrong);
        }
        found.extend(wrong.into_iter().map(|error| format!("{at}: {error}")));
    }

    fn example(&mut self, example: &Example, found: &mut Vec<String>) {
        let Example { at, shape, body } = example;
        self.body(at, shape, body, found);
        let (shape, body) = if shape == "Frame" && body["op"] == "put" {
            let kind = body["kind"].as_str().unwrap_or_default();
            let Some(shape) = Kind::read(kind).shape() else {
                found.push(format!("{at}: no kind {kind}"));
                return;
            };
            if body["is"]["id"] != body["id"] {
                found.push(format!("{at}: the frame's id is not the object's"));
            }
            self.body(at, &shape, &body["is"], found);
            (shape, &body["is"])
        } else {
            (shape.clone(), body)
        };
        self.names(at, &shape, body, found);
    }

    /// Every action, event and setting that a body names.
    fn names(&mut self, at: &str, shape: &str, body: &Value, found: &mut Vec<String>) {
        for id in opened(body) {
            if !self.actions.contains_key(id.as_str()) {
                found.push(format!("{at}: can names {id}, which is no action"));
            }
        }
        let mut calls = pressed(body);
        match shape {
            "NewAction" => calls.push(body.clone()),
            "ClientFrame" => calls.extend(list(&body["actions"]).iter().cloned()),
            "Rule" => {
                calls.extend(list(&body["do"]).iter().cloned());
                self.rule(at, body, found);
            }
            "Setting" => self.setting(at, body, found),
            "Action" => self.done(at, body, found),
            "ActionAnswers" | "Frame" => {
                for action in list(&body["actions"]) {
                    self.done(at, action, found);
                }
            }
            "SchemaPage" => {
                for (table, id, rows) in [
                    ("actions", "action", &self.actions),
                    ("routes", "route", &self.routes),
                    ("events", "event", &self.events),
                    ("settings", "key", &self.settings),
                ] {
                    for row in list(&body[table]) {
                        let id = row[id].as_str().unwrap_or_default();
                        if !rows.contains_key(id) {
                            found.push(format!("{at}: {table} lists {id}, which is none"));
                        }
                    }
                }
            }
            _ => {}
        }
        for call in &calls {
            self.call(at, call, found);
        }
    }

    /// What became of an action: its result against `gives` of its row. A finished one has every
    /// field.
    fn done(&mut self, at: &str, action: &Value, found: &mut Vec<String>) {
        let id = action["action"].as_str().unwrap_or_default();
        let Some(row) = self.actions.get(id).copied() else {
            found.push(format!("{at}: no action {id}"));
            return;
        };
        let nothing = Map::new();
        let gives = row["gives"].as_object().unwrap_or(&nothing);
        let is_done = action["outcome"] == "done";
        let result = match &action["result"] {
            Value::Null => json!({}),
            result => result.clone(),
        };
        let required: Vec<_> = gives.keys().filter(|_| is_done).collect();
        let schema = json!({ "type": "object", "properties": gives, "required": required });
        let name = format!("result of {id}, done: {is_done}");
        let mut wrong = self.errors(&name, &schema, &result);
        if wrong.is_empty() {
            self.fields_without_a_place(&schema, &result, "", &mut wrong);
        }
        let wrong = wrong.into_iter();
        found.extend(wrong.map(|error| format!("{at}: result of {id}: {error}")));
    }

    /// One call of an action against its row.
    fn call(&mut self, at: &str, call: &Value, found: &mut Vec<String>) {
        let id = call["action"].as_str().unwrap_or_default();
        let Some(row) = self.actions.get(id).copied() else {
            found.push(format!("{at}: no action {id}"));
            return;
        };
        let nothing = Map::new();
        let takes = row["with"].as_object().unwrap_or(&nothing);
        let with = match &call["with"] {
            Value::Null => json!({}),
            with => with.clone(),
        };
        for field in with.as_object().into_iter().flatten().map(|(name, _)| name) {
            if !takes.contains_key(field) {
                found.push(format!("{at}: {id} takes no {field}"));
            }
        }
        if row["on"] != "-" && call["on"].is_null() {
            found.push(format!("{at}: {id} has no `on`"));
        }
        // A rule's call and one behind a label get their id and their end when they are made.
        let is_sent = call.get("id").is_some();
        if row["now"] == true && is_sent && call["until"].is_null() && with["turn"].is_null() {
            found.push(format!(
                "{at}: {id} means now and has neither `until` nor a turn"
            ));
        }
        let expect = call["expect"].as_object().into_iter().flatten();
        let mut lost = Vec::new();
        self.expects(id, row, expect.map(|(path, _)| path.as_str()), &mut lost);
        found.extend(lost.into_iter().map(|path| format!("{at}: {path}")));
        let schema =
            json!({ "type": "object", "properties": takes, "required": list(&row["needs"]) });
        let mut wrong = self.errors(&format!("with of {id}"), &schema, &with);
        if let Err(refused) = (self.checks[id].check)(with) {
            wrong.push(format!("{refused:?}"));
        }
        found.extend(
            wrong
                .into_iter()
                .map(|error| format!("{at}: {id}: {error}")),
        );
    }

    fn rule(&self, at: &str, rule: &Value, found: &mut Vec<String>) {
        if rule["when"]["is"] == "event" {
            let id = rule["when"]["event"].as_str().unwrap_or_default();
            match self.events.get(id) {
                None => found.push(format!("{at}: no event {id}")),
                Some(event) => {
                    let filter = rule["when"]["filter"].as_object().into_iter().flatten();
                    for (field, _) in filter {
                        if event["fields"].get(field).is_none() {
                            found.push(format!("{at}: {id} has no field {field}"));
                        }
                    }
                }
            }
        }
        let calls = list(&rule["do"]).iter();
        let spends = calls
            .filter_map(|call| call["action"].as_str())
            .any(|id| NEEDS_CAP.contains(&id));
        if spends && rule["limits"]["spend"].is_null() {
            found.push(format!(
                "{at}: starts or writes to a session without limits.spend"
            ));
        }
    }

    fn setting(&self, at: &str, setting: &Value, found: &mut Vec<String>) {
        let key = setting["key"].as_str().unwrap_or_default();
        if SHOWN_ONLY.contains(&key) {
            return;
        }
        let Some(row) = self.settings.get(key) else {
            found.push(format!("{at}: no setting {key}"));
            return;
        };
        for (column, declared) in row.as_object().into_iter().flatten() {
            let differs = match column.as_str() {
                "was" => false,
                "of" => setting["of"]["kind"] != *declared,
                column => setting[column] != *declared,
            };
            if differs {
                found.push(format!("{at}: {key}: {column} is not as declared"));
            }
        }
    }

    /// Fields that a body has and its schema lacks. They are allowed on the wire, but in an
    /// example they are a slip.
    fn fields_without_a_place(
        &mut self,
        node: &Value,
        body: &Value,
        at: &str,
        found: &mut Vec<String>,
    ) {
        let Some(node) = self.meant(node, body) else {
            return;
        };
        match body {
            Value::Object(fields) => {
                let Some(known) = node["properties"].as_object() else {
                    return;
                };
                for (name, value) in fields {
                    let at = format!("{at}/{name}");
                    match known.get(name) {
                        Some(node) => self.fields_without_a_place(node, value, &at, found),
                        None if node["additionalProperties"].is_null() => {
                            found.push(format!("{at}: not in the shape"));
                        }
                        None => {}
                    }
                }
            }
            Value::Array(values) if node["items"].is_object() => {
                for (i, value) in values.iter().enumerate() {
                    self.fields_without_a_place(&node["items"], value, &format!("{at}/{i}"), found);
                }
            }
            _ => {}
        }
    }

    /// The schema itself behind references and choices.
    fn meant(&mut self, node: &Value, body: &Value) -> Option<Value> {
        let mut node = node.clone();
        loop {
            if let Some(name) = node["$ref"].as_str() {
                let name = name.trim_start_matches("#/$defs/");
                node = self.document["$defs"][name].clone();
            } else if let Some(choices) = node["oneOf"].as_array()
                && node["properties"].is_null()
            {
                let mut choices = choices.clone().into_iter();
                node = choices
                    .find(|choice| self.errors(&choice.to_string(), choice, body).is_empty())?;
            } else {
                return Some(node);
            }
        }
    }
}

/// Ids that something in the made-up computer points at and that are not in it.
pub(crate) fn pointers_to_nothing(examples: &[Example]) -> Vec<String> {
    let mut held = BTreeMap::<&str, BTreeSet<&str>>::new();
    let puts: Vec<_> = examples
        .iter()
        .filter(|example| example.at.starts_with("world/") && example.body["op"] == "put")
        .collect();
    for put in &puts {
        if let (Some(kind), Some(id)) = (put.body["kind"].as_str(), put.body["id"].as_str()) {
            held.entry(kind).or_default().insert(id);
        }
    }
    let mut found = Vec::new();
    for put in puts {
        let from = put.body["kind"].as_str().unwrap_or_default();
        for (_, path, kind) in POINTERS.iter().filter(|(kind, ..)| *kind == from) {
            // Runs stand on a chat's topic alone.
            if *kind == "run" && !put.at.contains("/chat") {
                continue;
            }
            for target in at_path(&put.body["is"], path) {
                if !held.get(kind).is_some_and(|ids| ids.contains(target)) {
                    found.push(format!(
                        "{}: {path} names {kind} {target}, which is not there",
                        put.at
                    ));
                }
            }
        }
    }
    found
}

fn at_path<'a>(value: &'a Value, path: &str) -> Vec<&'a str> {
    let (first, rest) = path.split_once('.').unwrap_or((path, ""));
    let next: Vec<&Value> = if first == "*" {
        list(value).iter().collect()
    } else {
        value.get(first).into_iter().collect()
    };
    if rest.is_empty() {
        next.into_iter().filter_map(Value::as_str).collect()
    } else {
        next.into_iter()
            .flat_map(|value| at_path(value, rest))
            .collect()
    }
}

/// The ids of the actions that stand in any `can` of it.
fn opened(value: &Value) -> Vec<String> {
    match value {
        Value::Array(values) => values.iter().flat_map(opened).collect(),
        Value::Object(fields) => {
            let own = fields
                .get("can")
                .and_then(Value::as_object)
                .into_iter()
                .flatten();
            let deeper = fields.iter().filter(|(name, _)| *name != "can");
            own.map(|(id, _)| id.clone())
                .chain(deeper.flat_map(|(_, value)| opened(value)))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The calls behind everything that can be pressed in it: a label with an action.
fn pressed(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(values) => values.iter().flat_map(pressed).collect(),
        Value::Object(fields) => {
            let own = fields
                .get("action")
                .filter(|call| call.is_object() && fields.contains_key("label"));
            own.into_iter()
                .cloned()
                .chain(fields.values().flat_map(pressed))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
