//! The contract: the examples against the types, the tracked files against the declarations.
#![allow(
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the contract tests read the public files"
)]

mod base;
mod door;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use clauth::types::{
    self,
    common::{ClockTime, Date, Kind, OpenEnum, Time, document},
};
use jsonschema::Validator;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Reads a body into the type of its shape and writes it again.
type RoundTrip = fn(Value) -> Result<Value, serde_json::Error>;

fn round_trip<T: Serialize + DeserializeOwned>(body: Value) -> Result<Value, serde_json::Error> {
    serde_json::from_value::<T>(body).and_then(serde_json::to_value)
}

/// The type of every shape that has an example.
fn type_of(shape: &str) -> RoundTrip {
    macro_rules! types {
        ($($domain:ident::{$($shape:ident),+ $(,)?})+) => {
            match shape {
                $($(stringify!($shape) => round_trip::<clauth::types::$domain::$shape>,)+)+
                _ => panic!("add {shape} to the types that have an example"),
            }
        };
    }
    types! {
        action::{Action, ActionAnswers, NewAction}
        away::{Away}
        capacity::{Capacity}
        chain::{Chain}
        claim::{Claim}
        command::{Command}
        common::{Error, FileChange, Launch, Taken}
        device::{Subscription}
        host::{Hello, Host, SchemaPage}
        item::{
            Item, ItemAnswer, ItemChange, ItemMark, ItemMessage, ItemNote, ItemPage, ItemQuestion,
            ItemStep, ItemTurnEnd,
        }
        job::{Job, JobVersions}
        job_kind::{JobKind}
        message::{Message}
        model::{Model, OfferPage}
        notification::{Notification, Push}
        profile::{PlanValue, Profile}
        project::{ChangesPage, FolderPage, ProjectPage}
        question::{Question}
        rule::{Rule}
        run::{Run}
        service::{LogPage, Service}
        session::{ContextPage, SearchPage, Session, SessionPage, SlashCommandPage, Summary}
        slot::{Slot}
        speed::{Speed}
        stream::{ClientFrame, Frame}
        terminal::{Terminal}
        token::{HistoryPage}
        uploads::{Stored}
        view::{View}
    }
}

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("api/v1")
        .join(name)
}

/// One body of `api/v1/examples/`: its place, the name of its shape, the body.
type Example = (String, String, Value);

/// `<Shape>.<what>.json` holds one body; a file that holds a list is a list of frames.
fn examples(below: &str) -> Vec<Example> {
    let mut found = Vec::new();
    for file in fs::read_dir(folder("examples").join(below)).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        let shape = name.split('.').next().unwrap().to_owned();
        let at = format!("{below}/{name}");
        match serde_json::from_str(&fs::read_to_string(&path).unwrap()) {
            Ok(Value::Array(frames)) => found.extend(
                (frames.into_iter().enumerate())
                    .map(|(i, frame)| (format!("{at}[{i}]"), "Frame".to_owned(), frame)),
            ),
            Ok(body) => found.push((at, shape, body)),
            Err(error) => panic!("{at}: {error}"),
        }
    }
    found
}

/// The first place where two values do not say the same. A field left out and a null are one, and
/// numbers are compared by value.
fn difference(at: &str, left: &Value, right: &Value) -> Option<String> {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => a
            .keys()
            .chain(b.keys())
            .find_map(|key| difference(&format!("{at}/{key}"), &left[key], &right[key])),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => (a.iter().zip(b).enumerate())
            .find_map(|(i, (a, b))| difference(&format!("{at}/{i}"), a, b)),
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => None,
        _ => (left != right).then(|| format!("{at}: {left} != {right}")),
    }
}

/// Protects a person whose stored objects are read and written again, the app, which tests against
/// the examples, and what a newer clauth stored: every example comes back as it is, with a new
/// field in each of its objects, and with each of its words replaced by one of a newer build.
/// It takes over a second because each word is a body of its own to read and write.
#[test]
fn every_example_comes_back_equal() {
    /// A map whose values have one type cannot hold a field of another.
    const TYPED_MAPS: [&str; 4] = ["/last", "/upsert", "/remove", "/order"];

    /// Where the objects and the words of a value stand.
    fn places(at: &str, value: &Value, objects: &mut Vec<String>, words: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                objects.push(at.to_owned());
                for (name, value) in fields {
                    let name = name.replace('~', "~0").replace('/', "~1");
                    places(&format!("{at}/{name}"), value, objects, words);
                }
            }
            Value::Array(values) => {
                for (i, value) in values.iter().enumerate() {
                    places(&format!("{at}/{i}"), value, objects, words);
                }
            }
            Value::String(text) => {
                let is_time = text.parse::<Time>().is_ok() || text.parse::<Date>().is_ok();
                if !is_time && text.parse::<ClockTime>().is_err() {
                    words.push(at.to_owned());
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    let mut wrong = Vec::new();
    for below in ["", "world", "unknown"] {
        for (at, shape, body) in examples(below) {
            let mut comes_back = |at: &str, body: &Value| match type_of(&shape)(body.clone()) {
                Ok(back) => wrong.extend(difference(at, body, &back)),
                Err(error) => wrong.push(format!("{at}: {error}")),
            };
            comes_back(&at, &body);
            let (mut objects, mut words) = (Vec::new(), Vec::new());
            places("", &body, &mut objects, &mut words);
            let mut grown = body.clone();
            objects.retain(|place| !TYPED_MAPS.iter().any(|map| place.ends_with(map)));
            for place in objects {
                grown.pointer_mut(&place).unwrap()["new_field"] = json!("of a newer build");
            }
            comes_back(&format!("{at} with new fields"), &grown);
            // The made-up computer has thousands of words in the same shapes.
            words.retain(|_| below != "world");
            for place in words {
                let mut body = body.clone();
                *body.pointer_mut(&place).unwrap() = json!("of_a_newer_build");
                comes_back(&format!("{at} with a new word"), &body);
            }
        }
    }
    wrong.truncate(20);
    assert_eq!(wrong, Vec::<String>::new());
}

/// Protects the app, whose tests run on the examples: one that is no longer what the build
/// declares, or that has a field the build lacks, keeps them green on a contract that is gone.
#[test]
fn the_examples_fit_the_declarations() {
    // The wire allows a field that its shape does not name. In an example it is a slip.
    let closed = document().whole().to_string().replace(
        r#""properties":{"#,
        r#""unevaluatedProperties":false,"properties":{"#,
    );
    let document: Value = serde_json::from_str(&closed).unwrap();
    let rows: BTreeMap<_, _> = (document["actions"].as_array().unwrap().iter())
        .map(|row| (row["action"].as_str().unwrap(), row))
        .collect();
    let checks: BTreeMap<_, _> = (types::tables().into_iter())
        .flat_map(|(_, tables)| tables.actions)
        .map(|row| (row.id, row.check))
        .collect();
    let mut shapes = document["$defs"].clone();
    shapes["Can"]["propertyNames"] = json!({ "enum": rows.keys().collect::<Vec<_>>() });

    let mut validators = BTreeMap::<String, Validator>::new();
    let mut wrong = Vec::new();
    let mut judge = |at: &str, mut schema: Value, body: &Value| {
        let validator = validators.entry(schema.to_string()).or_insert_with(|| {
            schema["$defs"] = shapes.clone();
            jsonschema::validator_for(&schema).unwrap()
        });
        let errors = validator.iter_errors(body);
        wrong.extend(errors.map(|error| format!("{at}{}: {error}", error.instance_path())));
    };
    let named = |shape: &str| json!({ "$ref": format!("#/$defs/{shape}") });
    for (at, shape, body) in examples("").into_iter().chain(examples("world")) {
        judge(&at, named(&shape), &body);
        let mut body = &body;
        if body["op"] == "put" {
            let kind = body["kind"].as_str().unwrap();
            body = &body["is"];
            judge(&at, named(&Kind::read(kind).shape().unwrap()), body);
        }
        // `with` and `result` are free JSON to their shape: the action's row says what they hold.
        let is_call = ["NewAction", "ClientFrame"].contains(&shape.as_str());
        let (column, key) = if is_call {
            ("with", "with")
        } else {
            ("gives", "result")
        };
        let listed = body["actions"].as_array().into_iter().flatten();
        for action in std::iter::once(body).chain(listed) {
            if action["action"].is_null() || !(is_call || action["outcome"].is_string()) {
                continue;
            }
            let id = action["action"].as_str().unwrap();
            let at = format!("{at}: {id}");
            let fields = rows[id][column].as_object().cloned().unwrap_or_default();
            let held = json!(action[key].as_object().cloned().unwrap_or_default());
            let is_done = action["outcome"] == "done";
            let needed: Vec<_> = fields.keys().filter(|_| is_done).collect();
            let schema = json!({
                "properties": fields, "required": needed, "unevaluatedProperties": false,
            });
            judge(&at, schema, &held);
            if is_call {
                checks[id](held).unwrap_or_else(|refused| panic!("{at}: {refused:?}"));
            }
        }
    }
    wrong.truncate(20);
    assert_eq!(wrong, Vec::<String>::new());
}

/// Protects the app's side, whose client is generated from these files: a declaration that changes
/// without them ships an engine that differs from the published contract.
#[test]
fn the_public_files_are_what_the_build_declares() {
    let tracked: BTreeMap<_, _> = fs::read_dir(folder(""))
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, fs::read_to_string(&path).unwrap())
        })
        .collect();
    let declared = document().files();
    let names: BTreeSet<_> = tracked.keys().chain(declared.keys()).collect();
    let changed: Vec<_> = (names.into_iter())
        .filter(|name| tracked.get(*name) != declared.get(*name))
        .collect();
    assert!(
        changed.is_empty(),
        "{changed:?} differ from the declarations: run `cargo run -- api --write-schema` and read `git diff api/v1`"
    );
}
