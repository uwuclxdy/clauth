//! What every part relies on of the values and the declarations.

use std::fmt::Debug;

use clauth::types::{
    action::NewAction,
    chain::{ChainEdit, ChainEditMember, ChainEditMemberRefusal},
    common::{
        Allowed, CommonRefusal, Extra, Given, Json, Launch, Lives, Number, OpenEnum, Raw, Refused,
        Retry, Right, Time, document, grants, read_input,
    },
    item::Item,
    project::{ProjectOpen, ProjectOpenRefusal},
    session::{FirstMessage, SessionId},
    setting::SettingId,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Protects the stored times and the clients that sort them as text.
#[test]
fn a_time_is_written_in_utc_with_three_digits() {
    for (read, written) in [
        ("2026-12-27T10:00:00Z", "2026-12-27T10:00:00.000Z"),
        ("2026-12-27T10:00:00.5+01:00", "2026-12-27T09:00:00.500Z"),
        ("2026-12-27T10:00:00.123456Z", "2026-12-27T10:00:00.123Z"),
    ] {
        let time: Time = serde_json::from_value(json!(read)).unwrap();
        assert_eq!(serde_json::to_value(time).unwrap(), json!(written));
    }
}

/// Protects a person whose action says what it expects: 7 against a stored 7.0 is no change.
#[test]
fn a_number_is_compared_and_written_by_value() {
    let read = |text: &str| serde_json::from_str::<Number>(text).unwrap();
    assert_eq!(read("7"), read("7.0"));
    assert_ne!(read("7"), read("7.5"));
    assert_eq!(serde_json::to_string(&read("7.0")).unwrap(), "7");
}

/// Protects lists of ids, names of topics and paths of `expect`, which a stray sign would split
/// elsewhere, and with them the object that a request names.
#[test]
fn an_id_holds_no_sign_that_ends_it() {
    let longest = "a".repeat(128);
    assert_eq!(SessionId::new(&longest).unwrap().as_str(), longest);
    for refused in ["", "a,b", "a@b", "a[b", "a]b", &"a".repeat(129)] {
        SessionId::new(refused).unwrap_err();
    }
    // The id of a setting alone holds an `@`.
    SettingId::new("look.theme@host").unwrap();
    SettingId::new("a@host,b@host").unwrap_err();
    // An input that becomes an object holds that object's kind of id.
    let action = |id| serde_json::from_value::<NewAction>(json!({ "id": id, "action": "a.b" }));
    let message = |id| serde_json::from_value::<FirstMessage>(json!({ "id": id, "text": "hello" }));
    action("act_1").unwrap();
    action("a@b").unwrap_err();
    message("msg_1").unwrap();
    message("a@b").unwrap_err();
}

/// Protects the computer from a device with a right that only a newer clauth can judge.
#[test]
fn an_unknown_right_grants_nothing() {
    let held = [Right::Read, Right::read("root")];
    assert!(grants(&held, &Right::Read));
    assert!(!grants(&held, &Right::Control));
    assert!(!grants(&held, &Right::read("root")));
}

/// Protects a person whose action met a full disk: sent again with the same id it has to run. One
/// that was refused for a reason of its own, or that a person called off, keeps its answer.
#[test]
fn a_refusal_that_began_nothing_leaves_its_id_free() {
    let project_open = |refusal: Refused<ProjectOpen>| refusal.leaves_nothing();
    assert!(project_open(CommonRefusal::NotSaved.into()));
    assert!(project_open(ProjectOpenRefusal::ServiceDown.into()));
    assert!(!project_open(CommonRefusal::CalledOff.into()));
    let own: Refused<ChainEditMember> = ChainEditMemberRefusal::NotAMember.into();
    assert!(!own.leaves_nothing());
}

/// Protects a change that only names some fields: a null orders something, silence nothing.
#[test]
fn an_input_tells_a_null_from_a_field_left_out() {
    let read = |json| read_input::<ChainEdit>(json).unwrap().rest_s;
    assert_eq!(read(json!({})), Given::LeftOut);
    assert_eq!(read(json!({ "rest_s": null })), Given::Null);
    assert_eq!(read(json!({ "rest_s": 60 })), Given::Value(60));
}

/// Protects the disk and the backup: what is written, and when, is read off these marks.
#[test]
fn a_field_says_how_it_lives() {
    let document = document();
    assert_eq!(document.lives("Speed", "tokens_per_s"), Lives::Live);
    assert_eq!(document.lives("Usage", "pace"), Lives::Sampled);
    assert_eq!(document.lives("ItemMark", "say"), Lives::Rebuilt);
}

/// Protects a person's logins and keys from the database, a backup and the log: these fields hold
/// one, and so does any text field with one of these names.
#[test]
fn every_secret_field_lives_as_secret() {
    const HELD: [(&str, &str); 9] = [
        ("AnswerBody", "code"),
        ("DeviceInviteResult", "code"),
        ("DeviceInviteResult", "link"),
        ("DeviceInviteResult", "token"),
        ("Launch", "env"),
        ("ProfileAddInput", "secret"),
        ("ProfileLoginInput", "secret"),
        ("Subscription", "auth"),
        ("WantsSignIn", "show_code"),
    ];
    const NAMES: [&str; 6] = ["secret", "token", "auth", "password", "show_code", "code"];

    fn holds_text(schema: &Value) -> bool {
        match schema {
            Value::String(name) => name == "string",
            Value::Array(schemas) => schemas.iter().any(holds_text),
            schema => ["type", "oneOf", "items", "additionalProperties"]
                .iter()
                .any(|rule| schema.get(rule).is_some_and(holds_text)),
        }
    }

    let document = document();
    for (shape, field) in HELD {
        let lives = document.lives(shape, field);
        assert_eq!(lives, Lives::Secret, "{shape}.{field}");
    }
    let whole = document.whole();
    let shapes = whole["$defs"].as_object().unwrap().iter();
    let shapes = shapes.map(|(name, shape)| (name.as_str(), &shape["properties"]));
    let actions = whole["actions"].as_array().unwrap().iter().flat_map(|row| {
        let id = row["action"].as_str().unwrap();
        [(id, &row["with"]), (id, &row["gives"])]
    });
    let mut open = Vec::new();
    for (name, fields) in shapes.chain(actions) {
        for (field, schema) in fields.as_object().into_iter().flatten() {
            let is_named = NAMES.contains(&field.as_str()) && holds_text(schema);
            if is_named && document.lives(name, field) != Lives::Secret {
                open.push(format!("{name}.{field}"));
            }
        }
    }
    assert_eq!(open, Vec::<String>::new());
}

/// Protects a person whose key stands in something that is logged: each type that prints itself
/// says that something is there and never what. The others print through these.
#[test]
fn a_debug_print_never_shows_a_secret() {
    const KEY: &str = "sk_sentinel";
    fn print<T: Serialize + DeserializeOwned + Debug>(json: &Value) -> String {
        let read: T = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), *json);
        format!("{read:?}")
    }
    for (printed, says) in [
        (
            print::<Launch>(&json!({ "folder": "/srv", "env": { "TOKEN": KEY } })),
            r#"{"TOKEN": Some(Secret("<hidden>"))}"#,
        ),
        (print::<Json>(&json!({ "token": KEY })), r#"keys ["token"]"#),
        (print::<Raw>(&json!(KEY)), "text of 11 chars"),
        (
            print::<Extra>(&json!({ "token": KEY })),
            r#"keys ["token"]"#,
        ),
        (
            print::<Item>(&json!({ "type": "drawing", "token": KEY })),
            "drawing",
        ),
        (print::<Allowed>(&json!({ "ask": KEY })), r#"keys ["ask"]"#),
        (print::<Retry>(&json!({ "when": KEY })), r#"keys ["when"]"#),
    ] {
        assert!(
            !printed.contains(KEY) && printed.contains(says),
            "{printed}"
        );
    }
}
