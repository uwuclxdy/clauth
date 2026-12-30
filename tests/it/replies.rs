//! What vendors have replied, and what each reply means.
//!
//! `tests/replies/<adapter>/<name>.reply` is a reply as it came: its status, its headers, an empty
//! line, its body. `<name>.want.json` beside it was written by hand: which source reads it, when it
//! was asked for, and everything that has to come out. A null, `state: live` and a `read_at` that is
//! the time of the question are left out there.

#![expect(
    clippy::disallowed_methods,
    reason = "a test reads the replies that lie beside it"
)]

use std::{fs, path::Path};

use clauth::{
    types::{
        common::Time,
        private::{Read, Verdict},
        usage::{Usage, UsageState},
    },
    wire::{Reply, Row, SOURCES},
};
use serde_json::{Value, json};

/// One reply with what it means.
struct Recorded {
    name: String,
    reply: Reply,
    at: Time,
    row: &'static Row,
    want: Value,
}

impl Recorded {
    fn read(&self, reply: &Reply) -> Read {
        (self.row.read)(std::slice::from_ref(reply), self.at)
    }

    /// The same reply with another body.
    fn with_body(&self, body: impl Into<Vec<u8>>) -> Read {
        self.read(&Reply {
            body: body.into(),
            ..self.reply.clone()
        })
    }

    fn body(&self) -> Option<Value> {
        let is_json = |body: &Value| body.is_object();
        serde_json::from_slice(&self.reply.body)
            .ok()
            .filter(is_json)
    }
}

fn recorded() -> Vec<Recorded> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/replies");
    let mut all = Vec::new();
    for adapter in fs::read_dir(folder).unwrap() {
        for file in fs::read_dir(adapter.unwrap().path()).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_none_or(|kind| kind != "reply") {
                continue;
            }
            let bytes = fs::read(&file).unwrap();
            let end = bytes.windows(2).position(|two| two == b"\n\n").unwrap();
            let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let mut lines = head.lines();
            let status = lines.next().unwrap().parse().unwrap();
            let header = |line: &str| {
                let (name, value) = line.split_once(": ").unwrap();
                (name.to_owned(), value.to_owned())
            };
            let want: Value =
                serde_json::from_slice(&fs::read(file.with_extension("want.json")).unwrap())
                    .unwrap();
            let row = SOURCES.iter().find(|row| row.source.name == want["read"]);
            all.push(Recorded {
                name: file.file_stem().unwrap().to_string_lossy().into_owned(),
                reply: Reply {
                    status,
                    headers: lines.map(header).collect(),
                    body: bytes[end + 2..].to_vec(),
                },
                at: want["at"].as_str().unwrap().parse().unwrap(),
                row: row.unwrap(),
                want,
            });
        }
    }
    assert!(all.len() > 50, "the folder was read");
    all
}

/// Without what says nothing.
fn plain(value: impl serde::Serialize) -> Value {
    let mut value = serde_json::to_value(value).unwrap();
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    value
}

/// A reading in the form of a `want.json`.
fn told(recorded: &Recorded, read: &Read) -> Value {
    let figure = |figure: &Usage| {
        assert_eq!(figure.state, UsageState::Live, "{}", recorded.name);
        assert_eq!(figure.read_at, Some(recorded.at), "{}", recorded.name);
        let mut figure = plain(figure);
        let fields = figure.as_object_mut().unwrap();
        fields.retain(|name, _| name != "state" && name != "read_at");
        figure
    };
    let figures: Vec<Value> = read.figures.iter().map(figure).collect();
    let resets = read.resets.as_ref();
    let resets: Option<Vec<Value>> = resets.map(|resets| resets.iter().map(plain).collect());
    let mut told = json!({
        "read": recorded.row.source.name, "at": recorded.at, "figures": figures,
        "account": plain(&read.account), "resets": resets, "verdict": read.verdict,
    });
    let fields = told.as_object_mut().unwrap();
    fields.retain(|_, value| !value.is_null() && *value != json!({}));
    told
}

/// Protects a person who decides by these figures: a unit, a share, an id or a time that is read
/// wrongly out of a reply looks as good as a right one. A field that nobody here knows changes
/// nothing.
#[test]
fn every_reply_means_what_is_written_beside_it() {
    for recorded in recorded() {
        let read = recorded.read(&recorded.reply);
        let (name, want) = (&recorded.name, &recorded.want);
        assert_eq!(told(&recorded, &read), *want, "{name}");
        if let Some(mut body) = recorded.body() {
            add_fields(&mut body);
            let more = recorded.with_body(body.to_string());
            assert_eq!(told(&recorded, &more), *want, "{name}, with new fields");
        }
    }
}

fn add_fields(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.values_mut().for_each(add_fields);
            fields.insert("new_word".to_owned(), json!("new"));
            fields.insert("new_object".to_owned(), json!({ "a": [1, null] }));
        }
        Value::Array(items) => items.iter_mut().for_each(add_fields),
        _ => {}
    }
}

/// Protects the same person, and the login: a reply that is cut off, or lacks a field, never reads
/// as "nothing used", and never blames the login.
#[test]
fn a_broken_reply_never_reads_as_nothing_used() {
    for recorded in recorded() {
        let name = &recorded.name;
        let Some(body) = recorded.body() else {
            continue;
        };
        let whole = recorded.read(&recorded.reply);
        let has_nothing = |figure: &Usage| figure.used.is_some_and(|used| used.get() <= 0.0);
        let had_nothing = whole.figures.iter().any(has_nothing);
        let length = recorded.reply.body.len();
        for part in 1..8 {
            let cut = recorded.with_body(&recorded.reply.body[..length * part / 8]);
            if !recorded
                .reply
                .headers
                .iter()
                .any(|(name, _)| name.contains("unified"))
            {
                let is_refusal = matches!(cut.verdict, Some(Verdict::Limited { .. }));
                assert!(
                    is_refusal || cut.verdict == Some(Verdict::Failed),
                    "{name}: {cut:?}"
                );
                assert_eq!(cut.figures, [], "{name}, cut");
            }
        }
        for less in each_without_one_field(&body) {
            let read = recorded.with_body(less.to_string());
            for figure in &read.figures {
                let is_new = has_nothing(figure) && !had_nothing;
                assert!(!is_new, "{name}: {figure:?} of {less}");
            }
            let is_blamed = read.verdict == Some(Verdict::Rejected);
            assert!(
                !is_blamed || whole.verdict == read.verdict,
                "{name}: {less}"
            );
        }
    }
}

/// Every body that lacks one field, at any depth.
fn each_without_one_field(value: &Value) -> Vec<Value> {
    let mut all = Vec::new();
    let mut inner = |whole: &Value, part: &Value, put: &dyn Fn(&mut Value, Value)| {
        for less in each_without_one_field(part) {
            let mut whole = whole.clone();
            put(&mut whole, less);
            all.push(whole);
        }
    };
    if let Some(items) = value.as_array() {
        for (at, item) in items.iter().enumerate() {
            inner(value, item, &|whole, less| whole[at] = less);
        }
    }
    let Some(fields) = value.as_object() else {
        return all;
    };
    for (key, field) in fields {
        inner(value, field, &|whole, less| whole[key] = less);
    }
    all.extend(fields.keys().map(|key| {
        let mut less = fields.clone();
        less.remove(key);
        Value::Object(less)
    }));
    all
}
