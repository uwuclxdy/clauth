//! The door: an action's input is judged against the declaration published for it.

use std::collections::BTreeSet;

use clauth::types::{
    away::AwayStart,
    chain::ChainEdit,
    common::{ActionDef, ClockTime, Date, Given, Id, Time, document, read_input},
    question::QuestionAdd,
    session::SessionStart,
};
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Value, json};

/// Protects this computer, and a person whose client is newer: an input past its declaration, or
/// with a word that this build does not know, never reaches the code that would act on it.
#[test]
fn an_input_is_refused_at_the_field_that_breaks_its_declaration() {
    fn refused_at<A: ActionDef>(with: Value) -> Option<String> {
        read_input::<A>(with).err()?.field
    }
    let ask = |count: usize| {
        let options = json!([{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }]);
        let question = json!({ "id": "q_1", "text": "Which?", "options": options });
        refused_at::<QuestionAdd>(json!({ "questions": vec![question; count] }))
    };
    let start = |field: &str, word: &str| {
        let mut spec = json!({ "folder": "/srv" });
        spec[field] = json!(word);
        refused_at::<SessionStart>(json!({ "spec": spec }))
    };
    let nowhere = refused_at::<SessionStart>(json!({ "spec": {} }));
    let back = |at: &str| {
        let next = json!({ "days": ["mon"], "at": at, "zone": "UTC" });
        refused_at::<AwayStart>(json!({ "level": "desk", "until_next": next }))
    };
    for (passes, refused, field) in [
        (ask(4), ask(5), "/questions"),
        (start("folder", "/srv"), nowhere, "/spec/folder"),
        (
            start("where", "terminal"),
            start("where", "orbit"),
            "/spec/where",
        ),
        // The harnesses are published as an open list: only the types know them.
        (
            start("harness", "codex"),
            start("harness", "orbit"),
            "/spec/harness",
        ),
        (back("23:59"), back("24:00"), "/until_next/at"),
    ] {
        assert_eq!((passes, refused.as_deref()), (None, Some(field)));
    }
    let edit = read_input::<ChainEdit>(json!({ "rest_s": 7.0 })).unwrap();
    assert_eq!(edit.rest_s, Given::Value(7));
}

/// Protects this computer from a rule that the public files state and the door never judges: a
/// device could send what the contract refuses.
#[test]
fn the_door_judges_every_rule_published_for_an_input() {
    const JUDGED: &str =
        "type const enum required minimum maximum minLength maxLength minItems maxItems";
    /// What refuses nothing.
    const WORDS: &str = "description default examples discriminator";

    fn fields<'a>(at: &str, fields: &'a Value) -> impl Iterator<Item = (String, &'a Value)> {
        let fields = fields.as_object().into_iter().flatten();
        fields.map(move |(name, field)| (format!("{at}.{name}"), field))
    }

    let is_in = |list: &str, rule: &str| list.split(' ').any(|listed| listed == rule);

    let document = document().whole();
    // Their parsers refuse what their `pattern` or `format` does.
    let mut generator = SchemaGenerator::default();
    let parsed = [
        Id::json_schema,
        ClockTime::json_schema,
        Time::json_schema,
        Date::json_schema,
    ]
    .map(|schema| schema(&mut generator));
    let mut open: Vec<_> = (document["actions"].as_array().unwrap().iter())
        .flat_map(|row| fields(row["action"].as_str().unwrap(), &row["with"]))
        .collect();
    let mut seen = BTreeSet::new();
    let mut skipped = Vec::new();
    while let Some((at, schema)) = open.pop() {
        let Some(rules) = schema.as_object() else {
            skipped.push(format!("{at}: {schema}"));
            continue;
        };
        // The door goes on behind one of these two and reads no rule that stands beside it.
        let follows = ["$ref", "oneOf"]
            .into_iter()
            .find(|rule| rules.contains_key(*rule));
        for (rule, value) in rules {
            match rule.as_str() {
                word if is_in(WORDS, word) => {}
                rule if follows.is_some_and(|follows| follows != rule) => {
                    skipped.push(format!("{at}: {rule} beside {follows:?}"));
                }
                "$ref" => {
                    let name = value.as_str().unwrap().trim_start_matches("#/$defs/");
                    if seen.insert(name) {
                        open.push((name.to_owned(), &document["$defs"][name]));
                    }
                }
                "oneOf" => {
                    let choices = value.as_array().unwrap().iter();
                    open.extend(choices.map(|choice| (at.clone(), choice)));
                }
                "properties" => open.extend(fields(&at, value)),
                "items" | "additionalProperties" => open.push((format!("{at}[]"), value)),
                rule if is_in(JUDGED, rule) => {}
                rule if parsed.iter().any(|own| own.get(rule) == Some(value)) => {}
                rule => skipped.push(format!("{at}: {rule}")),
            }
        }
    }
    assert_eq!(skipped, Vec::<String>::new());
}
