//! The contract: the examples against the types, the tracked files against the declarations.
#![allow(
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the contract tests read the public files"
)]

mod base;
mod check;
mod compare;
mod door;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use check::{Example, examples, findings, pointers_to_nothing};
use clauth::types::common::{Date, Document, Time, document, pretty};
use compare::{differences, same_value};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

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

fn read(path: &Path) -> Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn comes_back(at: &str, shape: &str, body: &Value) -> Result<(), String> {
    let back = type_of(shape)(body.clone()).map_err(|error| format!("{at}: {error}"))?;
    same_value(body, &back).map_err(|place| format!("{at}{place}"))
}

/// Protects every client that tests against the examples, and everything that is stored: a type
/// that drops or changes a field loses it.
#[test]
fn every_example_comes_back_equal() {
    let mut wrong = Vec::new();
    for Example { at, shape, body } in examples(&folder("examples")) {
        wrong.extend(comes_back(&at, &shape, &body).err());
    }
    for file in fs::read_dir(folder("examples/unknown")).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let shape = name.split('.').next().unwrap();
        wrong.extend(comes_back(&format!("unknown/{name}"), shape, &read(&path)).err());
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Protects what a newer clauth stored from an older one of 1.x: a field and a word that this
/// build does not know survive in every place of every example, so in every type an example has.
#[test]
fn a_new_field_or_word_survives_anywhere() {
    /// A map whose values have one type cannot hold a field of another.
    const TYPED_MAPS: [&str; 4] = ["last", "upsert", "remove", "order"];

    fn with_new_fields(name: &str, value: &Value) -> Value {
        match value {
            Value::Object(fields) => {
                let mut fields: Map<_, _> = fields
                    .iter()
                    .map(|(name, value)| (name.clone(), with_new_fields(name, value)))
                    .collect();
                if !TYPED_MAPS.contains(&name) {
                    fields.insert("new_field".to_owned(), json!("of a newer build"));
                }
                fields.into()
            }
            Value::Array(values) => values
                .iter()
                .map(|value| with_new_fields(name, value))
                .collect(),
            other => other.clone(),
        }
    }

    fn words(value: &Value, at: &str, found: &mut Vec<String>) {
        match value {
            Value::Object(fields) => fields.iter().for_each(|(name, value)| {
                let name = name.replace('~', "~0").replace('/', "~1");
                words(value, &format!("{at}/{name}"), found);
            }),
            Value::Array(values) => values
                .iter()
                .enumerate()
                .for_each(|(i, value)| words(value, &format!("{at}/{i}"), found)),
            Value::String(text)
                if text.parse::<Time>().is_err()
                    && text.parse::<Date>().is_err()
                    && text.parse::<clauth::types::common::ClockTime>().is_err() =>
            {
                found.push(at.to_owned());
            }
            _ => {}
        }
    }

    let mut wrong = Vec::new();
    for Example { at, shape, body } in examples(&folder("examples")) {
        wrong.extend(comes_back(&at, &shape, &with_new_fields("", &body)).err());
        // The made-up computer has thousands of words in the same shapes.
        if at.starts_with("world/") {
            continue;
        }
        let mut places = Vec::new();
        words(&body, "", &mut places);
        for place in places {
            let mut body = body.clone();
            *body.pointer_mut(&place).unwrap() = json!("of_a_newer_build");
            wrong.extend(comes_back(&format!("{at}{place}"), &shape, &body).err());
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Protects the clients: an example that breaks the contract teaches them something wrong.
#[test]
fn the_examples_fit_the_declarations() {
    let examples = examples(&folder("examples"));
    let mut found = findings(&document().whole(), &examples);
    found.extend(pointers_to_nothing(&examples));
    assert_eq!(found, Vec::<String>::new());
}

/// Each slip of an example, and each table that no longer has what an example names, is found.
#[test]
fn a_planted_fault_is_found() {
    fn example<'a>(examples: &'a mut [Example], at: &str) -> &'a mut Value {
        let found = examples.iter_mut().find(|example| example.at == at);
        &mut found.unwrap_or_else(|| panic!("no example {at}")).body
    }
    fn put<'a>(examples: &'a mut [Example], kind: &str) -> &'a mut Value {
        let found = examples
            .iter_mut()
            .find(|example| example.body["op"] == "put" && example.body["kind"] == kind);
        &mut found.unwrap_or_else(|| panic!("no {kind}")).body["is"]
    }
    fn expect(document: &mut Value, id: &str, path: &str) {
        let mut rows = document["actions"].as_array_mut().unwrap().iter_mut();
        rows.find(|row| row["action"] == id).unwrap()["expect"] = json!([path]);
    }
    fn drop_row(document: &mut Value, table: &str, column: &str, id: &str) {
        let rows = document[table].as_array_mut().unwrap();
        rows.retain(|row| row[column] != id);
    }
    type Fault = (&'static str, fn(&mut Value, &mut [Example]));

    let faults: &[Fault] = &[
        ("is a required property", |_, all| {
            put(all, "session").as_object_mut().unwrap().remove("title");
        }),
        ("/tittle: not in the shape", |_, all| {
            put(all, "session")["tittle"] = json!("x")
        }),
        ("/state/sinc: not in the shape", |_, all| {
            put(all, "session")["state"]["sinc"] = json!("x")
        }),
        ("\"busy\" is not one of", |_, all| {
            put(all, "session")["state"]["is"] = json!("busy")
        }),
        ("names profile acc_nobody", |_, all| {
            put(all, "slot")["profiles"] = json!(["acc_nobody"])
        }),
        ("/wen: not in the shape", |_, all| {
            put(all, "rule")["wen"] = json!({})
        }),
        ("\"name\" is a required property", |_, all| {
            let with = &mut example(all, "NewAction.job.add.json")["with"];
            with.as_object_mut().unwrap().remove("name");
        }),
        ("job.add takes no nam", |_, all| {
            example(all, "NewAction.job.add.json")["with"]["nam"] = json!("x");
        }),
        ("BadInput { field: Some(\"/wake\")", |_, all| {
            example(all, "NewAction.session.delegate.json")["with"]["wake"] = json!("never");
        }),
        ("no action work.add", |_, all| {
            example(all, "NewAction.job.add.json")["action"] = json!("work.add");
        }),
        ("can names session.mark", |_, all| {
            put(all, "session")["can"]["session.mark"] = json!(true);
        }),
        ("claim.taken has no field kind", |_, all| {
            example(all, "Rule.claim.taken.json")["when"]["filter"]["kind"] = json!("deploy");
        }),
        ("without limits.spend", |_, all| {
            example(all, "Rule.job.waiting.json")["limits"] = Value::Null;
        }),
        ("no setting look.theme", |document, _| {
            drop_row(document, "settings", "key", "look.theme")
        }),
        (
            "agent.batch_wait: default is not as declared",
            |document, _| {
                let rows = document["settings"].as_array_mut().unwrap();
                let row = rows
                    .iter_mut()
                    .find(|row| row["key"] == "agent.batch_wait")
                    .unwrap();
                row["default"] = json!(60);
            },
        ),
        ("events lists figure.reset", |_, all| {
            example(all, "SchemaPage.build.json")["events"][0]["event"] = json!("figure.reset");
        }),
        ("routes lists GET /nothing", |_, all| {
            example(all, "SchemaPage.build.json")["routes"][0]["route"] = json!("GET /nothing");
        }),
        ("Session has no titel", |document, _| {
            expect(document, "session.rename", "titel")
        }),
        ("Session has no title[].id", |document, _| {
            expect(document, "session.rename", "title[].id")
        }),
        ("Chain has no members[$who].stop_here", |document, _| {
            expect(document, "chain.edit_member", "members[$who].stop_here")
        }),
        ("Session has no model.life", |_, all| {
            example(all, "NewAction.session.set_model.json")["expect"] = json!({"model.life": 1});
        }),
        ("session.interrupt means now", |_, all| {
            let call = example(all, "NewAction.with_until.json");
            call["until"] = Value::Null;
            call["with"] = json!({});
        }),
        ("result of session.send: /session: not in", |_, all| {
            example(all, "Action.with_cause.json")["result"]["session"] = json!("s_1");
        }),
        ("session.send: : \"message\" is a required", |_, all| {
            example(all, "Action.with_cause.json")["result"] = Value::Null;
        }),
        ("session.send: /message: 7 is not of", |_, all| {
            example(all, "Action.with_cause.json")["result"]["message"] = json!(7);
        }),
    ];
    let (document, examples) = (document().whole(), examples(&folder("examples")));
    for (says, plant) in faults {
        let (mut document, mut planted) = (document.clone(), examples.clone());
        plant(&mut document, &mut planted);
        // The rest has been checked by the test above; a fault in a table shows in the settings.
        let touched = planted
            .iter()
            .zip(&examples)
            .filter(|(now, before)| now.body != before.body || now.body["kind"] == "setting");
        let mut found = findings(&document, touched.map(|(now, _)| now));
        found.extend(pointers_to_nothing(&planted));
        assert!(
            found.iter().any(|line| line.contains(says)),
            "{says}: {found:#?}"
        );
    }
}

/// Protects the clients that are generated from the files: a declaration that changes without
/// them, and a file that no domain writes any more.
#[test]
fn the_public_files_are_what_the_build_declares() {
    let document = document();
    let files = document.files();
    let tracked: BTreeSet<_> = fs::read_dir(folder(""))
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let written: BTreeSet<_> = files.keys().cloned().collect();
    assert_eq!(tracked, written, "run `cargo run -- api --write-schema`");

    let changed: Vec<_> = files
        .iter()
        .filter(|(name, text)| fs::read_to_string(folder(name)).unwrap() != **text)
        .map(|(name, _)| name)
        .collect();
    if !changed.is_empty() {
        let found = differences(&put_together(&tracked), &document.whole());
        panic!(
            "{changed:?} differ from the declarations: {found:#?}\nrun `cargo run -- api --write-schema`"
        );
    }
}

/// The tracked files as one document.
fn put_together(names: &BTreeSet<String>) -> Value {
    let mut whole = json!({ "$defs": {} });
    for name in names {
        let text = fs::read_to_string(folder(name)).unwrap();
        // References into other files point into the one document instead.
        let text = names.iter().fold(text, |text, name| {
            text.replace(&format!("\"{name}#/"), "\"#/")
        });
        let part: Value = serde_json::from_str(&text).unwrap();
        for (key, value) in part.as_object().unwrap() {
            match value {
                Value::Object(shapes) => {
                    whole["$defs"]
                        .as_object_mut()
                        .unwrap()
                        .extend(shapes.clone());
                }
                Value::Array(rows) => {
                    let table = whole
                        .as_object_mut()
                        .unwrap()
                        .entry(key)
                        .or_insert(json!([]));
                    table.as_array_mut().unwrap().extend(rows.clone());
                }
                _ => {}
            }
        }
    }
    whole
}

#[test]
fn the_document_is_the_same_bytes_twice() {
    let print = |document: &Document| (pretty(&document.whole()), document.files());
    assert!(
        print(&document()) == print(&document()),
        "two documents of one build differ"
    );
}

/// The comparison that every change of the contract goes through finds one changed thing of each
/// sort, and takes the forms that mean the same as one.
#[test]
fn the_comparison_finds_each_sort_of_change() {
    fn row<'a>(document: &'a mut Value, table: &str, column: &str, id: &str) -> &'a mut Value {
        let mut rows = document[table].as_array_mut().unwrap().iter_mut();
        rows.find(|row| row[column] == id).unwrap()
    }
    fn shape<'a>(document: &'a mut Value, name: &str) -> &'a mut Value {
        &mut document["$defs"][name]
    }
    type Change = (&'static str, fn(&mut Value));

    // The hand-written side spells a nullable shape once and refers to it plainly.
    fn plain_mood(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                if fields.get("oneOf")
                    == Some(&json!([{ "$ref": "#/$defs/Mood" }, { "type": "null" }]))
                {
                    fields.remove("oneOf");
                    fields.insert("$ref".to_owned(), json!("#/$defs/Mood"));
                } else {
                    fields.values_mut().for_each(plain_mood);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(plain_mood),
            _ => {}
        }
    }

    // `ItemNote` as a base and its own fields, and `Slot.off` and `Slot.next` in other forms.
    let mut left = document().whole();
    let base = json!({
        "type": "object",
        "required": ["id", "rev"],
        "properties": {
            "id": left["$defs"]["ItemNote"]["properties"]["id"],
            "rev": left["$defs"]["ItemNote"]["properties"]["rev"],
        },
    });
    for field in ["id", "rev"] {
        let note = shape(&mut left, "ItemNote");
        note["properties"].as_object_mut().unwrap().remove(field);
        note["required"]
            .as_array_mut()
            .unwrap()
            .retain(|name| name != field);
    }
    shape(&mut left, "ItemNote")["allOf"] = json!([{ "$ref": "#/$defs/Base" }]);
    left["$defs"]["Base"] = base;
    let off = left["$defs"]["SlotOff"].clone();
    let slot = &mut shape(&mut left, "Slot")["properties"];
    let says = slot["off"]["description"].clone();
    slot["off"] = off;
    slot["off"]["type"] = json!(["object", "null"]);
    slot["off"]["description"] = says;
    slot["next"] = json!({ "$ref": "#/$defs/Next" });
    shape(&mut left, "Next")["type"] = json!(["object", "null"]);
    shape(&mut left, "Mood")["type"] = json!(["string", "null"]);
    shape(&mut left, "Mood")["enum"]
        .as_array_mut()
        .unwrap()
        .push(Value::Null);
    plain_mood(&mut left);
    // A discriminator's mapping is not part of the schema.
    shape(&mut left, "Item")["discriminator"]["mapping"] =
        json!({ "message": "#/$defs/ItemMessage" });
    let mut right = document().whole();
    right["$defs"]["Base"] = left["$defs"]["Base"].clone();
    shape(&mut right, "Item")["discriminator"]["mapping"] =
        json!({ "answer": "#/$defs/ItemAnswer" });
    assert_eq!(differences(&left, &right), Vec::<String>::new());

    let changes: &[Change] = &[
        ("shape Money.currency: only on the left", |right| {
            shape(right, "Money")["properties"]
                .as_object_mut()
                .unwrap()
                .remove("currency");
        }),
        ("setting usage.refresh_every: bounds.max", |right| {
            row(right, "settings", "key", "usage.refresh_every")["bounds"]["max"] = json!(3601);
        }),
        ("action chain.edit_member.early_margin: minimum", |right| {
            let action = row(right, "actions", "action", "chain.edit_member");
            action["with"]["early_margin"]["minimum"] = json!(1);
        }),
        ("shape Ref.media: description", |right| {
            shape(right, "Ref")["properties"]["media"]["description"] = json!("Its media type.");
        }),
        ("action run.end: agents", |right| {
            row(right, "actions", "action", "run.end")["agents"] = json!(false);
        }),
        ("action session.send gives.message: kind", |right| {
            let action = row(right, "actions", "action", "session.send");
            action["gives"]["message"]["kind"] = json!("run");
        }),
        ("action session.rename: expect", |right| {
            row(right, "actions", "action", "session.rename")["expect"] = json!(["name"]);
        }),
        ("shape Slot.off: null", |right| {
            let off = shape(right, "Slot")["properties"]["off"]
                .as_object_mut()
                .unwrap();
            off.remove("oneOf");
            off.insert("$ref".to_owned(), json!("#/$defs/SlotOff"));
        }),
        ("shape Slot.next: null", |right| {
            shape(right, "Slot")["properties"]["next"] = json!({ "$ref": "#/$defs/Next" });
        }),
        ("shape ItemNote.rev: only on the left", |right| {
            shape(right, "ItemNote")["properties"]
                .as_object_mut()
                .unwrap()
                .remove("rev");
        }),
        ("shape ItemNote: required", |right| {
            shape(right, "ItemNote")["required"]
                .as_array_mut()
                .unwrap()
                .retain(|name| name != "id");
        }),
        ("route GET /sessions: gives", |right| {
            row(right, "routes", "route", "GET /sessions")["gives"] = json!("ProjectPage");
        }),
        ("route POST /actions: takes", |right| {
            row(right, "routes", "route", "POST /actions")["takes"] = json!("Command");
        }),
        ("route GET /stream: gives", |right| {
            row(right, "routes", "route", "GET /stream")["gives"] = json!("the frames, in order");
        }),
        ("route POST /pair: takes.code", |right| {
            row(right, "routes", "route", "POST /pair")["takes"]["code"] = json!("integer");
        }),
        ("route POST /pair gives.token", |right| {
            row(right, "routes", "route", "POST /pair")["gives"]["token"] = json!("integer");
        }),
        ("shape ItemNote.say: maxLength: nothing != 4", |right| {
            shape(right, "ItemNote")["properties"]["say"]["maxLength"] = json!(7);
            shape(right, "ItemNote")["allOf"] = json!([
                { "$ref": "#/$defs/Base", "properties": { "say": { "maxLength": 4 } } }
            ]);
        }),
        ("shape View.state: null", |right| {
            shape(right, "Mood")["type"] = json!(["string", "null"]);
            shape(right, "View")["properties"]["state"] = json!({ "$ref": "#/$defs/Mood" });
        }),
        ("shape View.state: null", |right| {
            shape(right, "Mood")["enum"]
                .as_array_mut()
                .unwrap()
                .push(Value::Null);
            shape(right, "View")["properties"]["state"] = json!({ "$ref": "#/$defs/Mood" });
        }),
        ("shape Frame: discriminator.propertyName", |right| {
            shape(right, "Frame")["discriminator"]["propertyName"] = json!("kind");
        }),
    ];
    for (says, change) in changes {
        let mut right = right.clone();
        change(&mut right);
        let found = differences(&left, &right);
        assert!(
            found.iter().all(|line| line.contains(says)),
            "{says}: {found:#?}"
        );
        assert!(!found.is_empty(), "{says}: not found");
    }
}

/// A hand-written contract that writes `minimum: 0` on a signed integer differs from the
/// declaration; on an unsigned one it agrees whether the hand side writes it or not.
#[test]
fn an_unsigned_integer_may_leave_out_its_zero_minimum() {
    let generated = document().whole();
    let mut hand = generated.clone();
    hand["$defs"]["Command"]["properties"]["exit_code"]["minimum"] = json!(0);
    let found = differences(&hand, &generated);
    assert!(
        found
            .iter()
            .any(|line| line.contains("shape Command.exit_code: minimum: 0 != nothing")),
        "{found:#?}"
    );

    let mut hand = generated.clone();
    hand["$defs"]["Ref"]["properties"]["bytes"]
        .as_object_mut()
        .unwrap()
        .remove("minimum");
    assert_eq!(differences(&hand, &generated), Vec::<String>::new());

    let mut hand = generated.clone();
    hand["$defs"]["Ref"]["properties"]["bytes"]["minimum"] = json!(0);
    assert_eq!(differences(&hand, &generated), Vec::<String>::new());
}

/// Protects the comparison: a table where two rows share an id names the id instead of folding
/// one away.
#[test]
fn a_duplicate_row_is_named_not_lost() {
    let mut left = document().whole();
    let mut right = left.clone();
    let row = right["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["action"] == "model.refresh")
        .unwrap()
        .clone();
    right["actions"].as_array_mut().unwrap().push(row);
    let found = differences(&left, &right);
    assert!(
        found
            .iter()
            .any(|line| line.contains("action model.refresh: stands 2 times on the right")),
        "{found:#?}"
    );
    let first = left["settings"][0].clone();
    left["settings"].as_array_mut().unwrap().push(first);
    let found = differences(&left, &right);
    assert!(
        found
            .iter()
            .any(|line| line.contains("stands 2 times on the left")),
        "{found:#?}"
    );
}

/// Protects the builders of neighboring domains: one id, or one shape name, stands in one place.
#[test]
fn no_id_stands_twice_and_no_shape_in_two_domains() {
    let document = document();
    let whole = document.whole();
    let mut duplicated = Vec::new();
    for (table, column) in [
        ("actions", "action"),
        ("settings", "key"),
        ("events", "event"),
        ("routes", "route"),
    ] {
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for row in whole[table].as_array().unwrap() {
            let id = row[column].as_str().unwrap();
            *seen.entry(id).or_default() += 1;
        }
        for (id, times) in seen {
            if times > 1 {
                duplicated.push(format!("{table} {id}: stands {times} times"));
            }
        }
    }
    let mut homes: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, domain) in document.declared_shapes() {
        homes.entry(name).or_default().push(domain);
    }
    for (name, mut domains) in homes {
        if domains.len() > 1 {
            domains.sort_unstable();
            duplicated.push(format!("shape {name}: declared in {}", domains.join(", ")));
        }
    }
    assert_eq!(duplicated, Vec::<String>::new());
}

/// Compares the declarations with another document, named by `CLAUTH_OTHER_CONTRACT`: the output
/// of another build's `clauth api --schema`, or the hand-written contract in that form.
#[test]
#[ignore = "needs CLAUTH_OTHER_CONTRACT, the path of the document to compare with"]
fn the_declarations_equal_another_document() {
    let path = std::env::var_os("CLAUTH_OTHER_CONTRACT").expect("CLAUTH_OTHER_CONTRACT is set");
    let found = differences(&read(Path::new(&path)), &document().whole());
    assert!(
        found.is_empty(),
        "{} differences:\n{}",
        found.len(),
        found.join("\n")
    );
}
