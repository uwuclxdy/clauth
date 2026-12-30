#![expect(
    clippy::disallowed_methods,
    reason = "the examples are files of the checkout"
)]

use std::{collections::BTreeMap, fs, path::Path};

use serde_json::json;

use super::*;
use crate::types::{
    common::{ActionRow, OpenEnum},
    tables,
};

/// Every object that the examples show, by its kind.
fn examples() -> BTreeMap<String, Vec<Value>> {
    fn collect(value: &Value, into: &mut BTreeMap<String, Vec<Value>>) {
        if let (Some(kind), Value::Object(_)) = (value["kind"].as_str(), &value["is"]) {
            let all = into.entry(kind.to_owned()).or_default();
            all.push(value["is"].clone());
        }
        match value {
            Value::Array(entries) => entries.iter().for_each(|entry| collect(entry, into)),
            Value::Object(fields) => fields.values().for_each(|field| collect(field, into)),
            _ => {}
        }
    }
    let world = Path::new(env!("CARGO_MANIFEST_DIR")).join("api/v1/examples/world");
    let mut examples = BTreeMap::new();
    for file in fs::read_dir(world).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        collect(&serde_json::from_str(&text).unwrap(), &mut examples);
    }
    // The one kind without an example.
    let preset = json!({ "id": "pre_1", "rev": 1, "name": "Local", "built_in": false });
    examples.insert("preset".to_owned(), vec![preset]);
    examples
}

/// Protects a person's change from one that somebody else made meanwhile: a path that the engine
/// cannot follow would refuse every honest client, and one that it reads as null would let the
/// older change through.
#[test]
fn every_path_of_the_contract_leads_to_its_field() {
    let examples = examples();
    let rows = tables().into_iter().flat_map(|(_, tables)| tables.actions);
    let mut followed = 0;
    for row in rows.filter(|row: &ActionRow| !row.expect.is_empty()) {
        let (domain, _) = row.id.split_once('.').unwrap();
        let kind = row.on.cloned().unwrap_or_else(|| Kind::read(domain));
        let objects = examples.get(kind.as_str());
        for path in row.expect {
            for object in objects.unwrap_or_else(|| panic!("no example of a {}", kind.as_str())) {
                // `servers[$name].on` names an entry by the input.
                let entry = path.split_once("[$").map(|(list, rest)| {
                    let input = rest.split_once(']').unwrap().0;
                    (input, object[list][0]["id"].clone())
                });
                if entry.as_ref().is_some_and(|(_, id)| id.is_null()) {
                    continue;
                }
                let with = Value::Object(
                    entry
                        .map(|(name, id)| (name.to_owned(), id))
                        .into_iter()
                        .collect(),
                );
                let word = |path: &str, value: Value| {
                    let expect = Json::from_iter([(path.to_owned(), value)]);
                    let checked = check(object, &kind, Some(&expect), &with);
                    checked.err().map(|refusal| refusal.error().error)
                };
                let case = format!("{} {path} on {}", row.id, object["id"]);
                assert_eq!(
                    word(path, json!("not this")).as_deref(),
                    Some("moved"),
                    "{case}"
                );
                let other = format!("{path}_x");
                assert_eq!(
                    word(&other, Value::Null).as_deref(),
                    Some("invalid"),
                    "{case}"
                );
                // What the object shows, read here by hand where the path is a plain one.
                if !path.contains('[') {
                    let shown = object.pointer(&format!("/{}", path.replace('.', "/")));
                    assert_eq!(
                        word(path, shown.cloned().unwrap_or_default()),
                        None,
                        "{case}"
                    );
                }
                followed += 1;
            }
        }
    }
    assert!(followed > 100, "it followed {followed}");
    let chain = json!({ "members": [{ "id": "b", "on": true }, { "id": "a", "on": null }] });
    let word = |path: &str, value| {
        let expect = Json::from_iter([(path.to_owned(), value)]);
        let checked = check(&chain, &Kind::Chain, Some(&expect), &json!({}));
        checked.err().map(|refusal| refusal.error().error)
    };
    assert_eq!(word("members[].id", json!(["b", "a"])), None);
    assert_eq!(
        word("members[].id", json!(["a", "b"])).as_deref(),
        Some("moved")
    );
    assert_eq!(
        word("members[gone].id", Value::Null).as_deref(),
        Some("moved")
    );
}
