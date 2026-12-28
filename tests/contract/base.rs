//! What every part relies on of the values, the closed door and the frame of the core.

use std::collections::BTreeSet;

use clauth::{
    core::{Domain, ORDER},
    types::{
        self, away, chain,
        common::{
            Allowed, Can, ClockTime, CommonRefusal, Id, Lives, Number, OpenEnum, Refused, Right,
            Time, document, grants, read_input,
        },
        item::Item,
        message::MessageEdit,
        project::{ProjectOpen, ProjectOpenRefusal},
        session::{SessionId, SessionStart},
        setting::SettingId,
        stream::Topic,
    },
};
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
        assert_eq!(
            serde_json::to_value(time).unwrap(),
            json!(written),
            "{read}"
        );
    }
}

#[test]
fn a_number_is_compared_and_written_by_value() {
    let read = |text: &str| serde_json::from_str::<Number>(text).unwrap();
    assert_eq!(read("7"), read("7.0"));
    assert_eq!(read("0"), read("-0.0"));
    assert_ne!(read("7"), read("7.5"));
    assert_eq!(serde_json::to_string(&read("7.0")).unwrap(), "7");
    assert_eq!(serde_json::to_string(&read("7.5")).unwrap(), "7.5");
    assert_eq!(Number::new(f64::INFINITY), None);
}

/// Protects lists of ids, names of topics and paths of `expect`, which a stray sign would split
/// elsewhere.
#[test]
fn an_id_holds_no_sign_that_ends_it() {
    assert_eq!(SessionId::new("s_1").unwrap().as_str(), "s_1");
    assert_eq!(
        SettingId::new("look.theme@host").unwrap().as_str(),
        "look.theme@host"
    );
    Id::new("look.theme@host").unwrap();
    assert_eq!(SessionId::new("a".repeat(128)).unwrap().as_str().len(), 128);
    assert_eq!(Id::new("a".repeat(128)).unwrap().as_str().len(), 128);
    for refused in ["", "a,b", "a@b", "a[b", "a]b", &"a".repeat(129)] {
        SessionId::new(refused).unwrap_err();
    }
    SettingId::new("a@host,b@host").unwrap_err();
    SettingId::new("a[b]@host").unwrap_err();
}

/// Protects the computer from a device with a right that only a newer clauth can judge.
#[test]
fn an_unknown_right_grants_nothing() {
    let held = [Right::Read, Right::read("root")];
    assert!(grants(&held, &Right::Read));
    assert!(!grants(&held, &Right::Control));
    assert!(!grants(&held, &Right::read("root")));
}

/// Protects against an action that opens because its lock is of a kind this build does not know.
#[test]
fn only_true_opens_an_action() {
    let json = json!({
        "run.end": true,
        "run.move": { "why": "not_yet", "fix": null },
        "run.set_chain": { "ask": "a newer build" },
        "run.interrupt": false,
    });
    let can: Can = serde_json::from_value(json).unwrap();
    let open: Vec<_> = can
        .0
        .iter()
        .filter(|(_, allowed)| **allowed == Allowed::Yes)
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(open, ["run.end"]);
}

/// Protects a person from an action that a newer client meant otherwise than this build reads it.
#[test]
fn an_action_refuses_a_word_it_does_not_know() {
    let start =
        |when: Value| json!({ "spec": { "folder": "/srv", "where": when, "harness": "claude" } });
    read_input::<SessionStart>(start(json!("terminal"))).unwrap();
    let refused = read_input::<SessionStart>(start(json!("orbit"))).unwrap_err();
    assert_eq!(refused.field.as_deref(), Some("/spec/where"));

    read_input::<MessageEdit>(json!({ "when": { "is": "turn_end" } })).unwrap();
    let refused = read_input::<MessageEdit>(json!({ "when": { "is": "full_moon" } })).unwrap_err();
    assert_eq!(refused.field.as_deref(), Some("/when/is"));

    let thresholds = |kind: &str| {
        json!({
            "profile": "p_1",
            "thresholds": [{ "id": "t_1", "usage_id": null, "type": kind, "at": 95 }],
        })
    };
    read_input::<chain::ChainEditMember>(thresholds("window")).unwrap();
    let refused = read_input::<chain::ChainEditMember>(thresholds("moon")).unwrap_err();
    assert_eq!(refused.field.as_deref(), Some("/thresholds/0/type"));

    let refused = read_input::<away::AwayStart>(json!({ "in_s": 5 })).unwrap_err();
    assert_eq!(refused.field.as_deref(), Some("/level"));
}

/// Protects a person whose action met a full disk: sent again with the same id it has to run. One
/// that was refused for a reason of its own keeps its answer.
#[test]
fn a_refusal_that_began_nothing_leaves_its_id_free() {
    let project_open = |refusal: Refused<ProjectOpen>| refusal.leaves_nothing();
    assert!(project_open(CommonRefusal::NotSaved.into()));
    assert!(project_open(CommonRefusal::NotRun.into()));
    assert!(project_open(CommonRefusal::ServiceDown.into()));
    assert!(project_open(ProjectOpenRefusal::ServiceDown.into()));
    assert!(!project_open(CommonRefusal::WrongState.into()));
    let edit_member: Refused<chain::ChainEditMember> =
        chain::ChainEditMemberRefusal::NotAMember.into();
    assert!(!edit_member.leaves_nothing());
}

/// Protects a change that only names some fields: a null orders something, silence nothing.
#[test]
fn an_input_tells_a_null_from_a_field_left_out() {
    use clauth::types::common::Given;
    let read = |json| read_input::<chain::ChainEdit>(json).unwrap().rest_s;
    assert_eq!(read(json!({})), Given::LeftOut);
    assert_eq!(read(json!({ "rest_s": null })), Given::Null);
    assert_eq!(read(json!({ "rest_s": 60 })), Given::Value(60));
}

/// Protects a stored item that is damaged from passing as one of a newer build.
#[test]
fn a_known_variant_that_is_broken_is_an_error() {
    let item = |json| serde_json::from_value::<Item>(json);
    item(json!({ "type": "question", "id": "i_1" })).unwrap_err();
    item(json!({ "id": "i_1" })).unwrap_err();
    assert!(matches!(
        item(json!({ "type": "drawing" })),
        Ok(Item::Unlisted(_))
    ));
}

#[test]
fn a_topic_names_its_object() {
    let session = SessionId::new("s_1").unwrap();
    assert_eq!(Topic::read("chat:s_1"), Topic::Chat(session));
    assert_eq!(Topic::read("inbox"), Topic::Inbox);
    for kept in ["chat:", "chat:s_1@4", "weather", "inbox:s_1"] {
        assert!(matches!(Topic::read(kept), Topic::Unlisted(_)), "{kept}");
        assert_eq!(Topic::read(kept).to_string(), kept);
    }
}

/// Protects the domains of later parts: one that the core forgot would never see an event.
#[test]
fn the_core_steps_every_domain_once() {
    let declared: BTreeSet<_> = types::tables()
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !["common", "stream"].contains(name))
        .collect();
    let stepped: BTreeSet<_> = ORDER.iter().map(|domain| Domain::name(*domain)).collect();
    assert_eq!(stepped, declared);
    assert_eq!(ORDER.len(), declared.len());
}

/// Protects a person who resets a setting: its default has to be a value that it takes.
#[test]
fn every_default_fits_its_own_setting() {
    let document = document().whole();
    let settings = document["settings"].as_array().unwrap();
    let keys: BTreeSet<_> = settings
        .iter()
        .map(|row| row["key"].as_str().unwrap())
        .collect();
    for row in settings {
        let (key, default) = (row["key"].as_str().unwrap(), &row["default"]);
        if let Some(needs) = row["needs"].as_str() {
            assert!(keys.contains(needs), "{key} needs {needs}");
        }
        if default.is_null() {
            continue;
        }
        let bounds = &row["bounds"];
        let fits = match row["type"].as_str().unwrap() {
            "switch" => default.is_boolean(),
            "number" => default.as_f64().is_some_and(|value| {
                value >= bounds["min"].as_f64().unwrap_or(f64::MIN)
                    && value <= bounds["max"].as_f64().unwrap_or(f64::MAX)
            }),
            "choice" => {
                let choices = row["choices"].as_array().unwrap();
                choices.iter().any(|choice| choice["value"] == *default)
            }
            "list" => default.is_array(),
            "map" => default.is_object(),
            _ => {
                let pattern = bounds["pattern"].as_str().unwrap_or("");
                jsonschema::is_valid(&json!({ "type": "string", "pattern": pattern }), default)
            }
        };
        assert!(fits, "{key}: {default} is no value of it");
    }
}

/// Protects the backup and the disk: what is written, when, is read off these marks.
#[test]
fn a_field_says_how_it_lives() {
    let document = document();
    assert_eq!(document.lives("Speed", "tokens_per_s"), Lives::Live);
    assert_eq!(document.lives("Usage", "pace"), Lives::Sampled);
    assert_eq!(document.lives("ItemMark", "say"), Lives::Rebuilt);
    assert_eq!(document.lives("Money", "amount"), Lives::Recorded);
    assert_eq!(document.lives("WantsSignIn", "show_code"), Lives::Secret);
    assert_eq!(document.lives("AnswerBody", "code"), Lives::Secret);
    assert_eq!(document.lives("Subscription", "auth"), Lives::Secret);
    assert_eq!(document.lives("profile.add", "secret"), Lives::Secret);
    assert_eq!(document.lives("ProfileAddInput", "secret"), Lives::Secret);
    assert_eq!(document.lives("profile.login", "secret"), Lives::Secret);
    assert_eq!(document.lives("ProfileLoginInput", "secret"), Lives::Secret);
    assert_eq!(document.lives("device.invite", "token"), Lives::Secret);
    assert_eq!(document.lives("DeviceInviteResult", "token"), Lives::Secret);
}

/// Protects a person's computer from whoever reads the database or a backup of it: with one of
/// these a device pairs.
#[test]
fn an_invitation_is_stored_without_its_secrets() {
    let document = document();
    for secret in ["link", "code", "token"] {
        assert_eq!(
            document.lives("device.invite", secret),
            Lives::Secret,
            "{secret}"
        );
        assert_eq!(
            document.lives("DeviceInviteResult", secret),
            Lives::Secret,
            "{secret}"
        );
    }
    assert_eq!(document.lives("device.invite", "device"), Lives::Recorded);
}

/// Protects the backup, the log and the error text: a field that holds a secret is typed
/// [`clauth::types::common::Secret`], and every text field named for one is accounted for.
#[test]
fn every_secret_field_is_listed() {
    const NAMES: [&str; 6] = ["secret", "token", "auth", "password", "show_code", "code"];
    // A route's body is words, not a type: there is no `Secret` to give it.
    const EXCEPTIONS: [(&str, &str); 2] = [
        (
            "route POST /pair takes.code",
            "the pairing code the device sends, checked once and dropped",
        ),
        (
            "route POST /pair gives.token",
            "the device's own token, shown once to the device that sends it",
        ),
    ];
    fn text(schema: &Value) -> bool {
        match schema.get("type") {
            Some(Value::String(name)) => name == "string",
            Some(Value::Array(names)) => names.iter().any(|name| name == "string"),
            _ => schema
                .get("oneOf")
                .and_then(Value::as_array)
                .is_some_and(|choices| choices.iter().any(text)),
        }
    }
    let document = document();
    let mut secrets: Vec<String> = document
        .marks()
        .filter(|(_, _, lives)| *lives == Lives::Secret)
        .map(|(shape, field, _)| format!("{shape}.{field}"))
        .collect();
    secrets.sort();
    assert_eq!(
        secrets,
        [
            "AnswerBody.code",
            "DeviceInviteResult.code",
            "DeviceInviteResult.link",
            "DeviceInviteResult.token",
            "ProfileAddInput.secret",
            "ProfileLoginInput.secret",
            "Subscription.auth",
            "WantsSignIn.show_code",
            "device.invite.code",
            "device.invite.link",
            "device.invite.token",
            "profile.add.secret",
            "profile.login.secret"
        ]
    );

    let mut exceptions = Vec::new();
    let whole = document.whole();
    for (name, shape) in whole["$defs"].as_object().unwrap() {
        let fields = shape["properties"].as_object().into_iter().flatten();
        for (field, schema) in fields {
            if NAMES.contains(&field.as_str())
                && text(schema)
                && document.lives(name, field) != Lives::Secret
            {
                exceptions.push(format!("shape {name}.{field}"));
            }
        }
    }
    for row in whole["actions"].as_array().unwrap() {
        let id = row["action"].as_str().unwrap();
        for column in ["with", "gives"] {
            let fields = row[column].as_object().into_iter().flatten();
            for (field, schema) in fields {
                if NAMES.contains(&field.as_str())
                    && text(schema)
                    && document.lives(id, field) != Lives::Secret
                {
                    exceptions.push(format!("action {id} {column}.{field}"));
                }
            }
        }
    }
    for row in whole["routes"].as_array().unwrap() {
        let route = row["route"].as_str().unwrap();
        for column in ["takes", "gives"] {
            let fields = row[column].as_object().into_iter().flatten();
            for (field, schema) in fields {
                let is_text = schema.as_str() == Some("string") || text(schema);
                if NAMES.contains(&field.as_str()) && is_text {
                    exceptions.push(format!("route {route} {column}.{field}"));
                }
            }
        }
    }
    exceptions.sort();
    for (_, why) in EXCEPTIONS {
        assert_ne!(why.len(), 0);
    }
    let mut expected: Vec<String> = EXCEPTIONS.iter().map(|(at, _)| (*at).to_owned()).collect();
    expected.sort();
    assert_eq!(exceptions, expected);
}

/// Protects a log or a terminal that prints an input or a result: a secret shows that it is
/// there and never what it is.
#[test]
fn a_debug_print_never_shows_a_secret() {
    let shows = |value: &dyn std::fmt::Debug, secret: &str, what: &str| {
        let printed = format!("{value:?}");
        assert!(
            printed.contains("Secret"),
            "{what}: shows nothing: {printed}"
        );
        assert!(
            !printed.contains(secret),
            "{what}: shows the secret: {printed}"
        );
    };
    let invite: clauth::types::device::DeviceInviteResult = serde_json::from_value(json!({
        "link": "clauth://pair#code=invite_link_sentinel",
        "code": "invite_code_sentinel",
        "until": "2026-12-27T10:00:00.000Z",
        "device": "dev_1",
        "token": "invite_token_sentinel",
    }))
    .unwrap();
    let shown = serde_json::to_value(&invite).unwrap();
    assert_eq!(shown["code"], json!("invite_code_sentinel"));
    assert_eq!(shown["token"], json!("invite_token_sentinel"));
    assert_eq!(
        shown["link"],
        json!("clauth://pair#code=invite_link_sentinel")
    );
    shows(&invite, "invite_code_sentinel", "device.invite code");
    shows(&invite, "invite_token_sentinel", "device.invite token");
    shows(&invite, "invite_link_sentinel", "device.invite link");

    let add: clauth::types::profile::ProfileAddInput = serde_json::from_value(json!({
        "name": "work",
        "how": "token",
        "secret": "profile_add_secret_sentinel",
    }))
    .unwrap();
    shows(&add, "profile_add_secret_sentinel", "profile.add secret");
    assert_eq!(
        serde_json::to_value(&add).unwrap()["secret"],
        json!("profile_add_secret_sentinel")
    );

    let login: clauth::types::profile::ProfileLoginInput = serde_json::from_value(json!({
        "how": "token",
        "secret": "profile_login_secret_sentinel",
    }))
    .unwrap();
    shows(
        &login,
        "profile_login_secret_sentinel",
        "profile.login secret",
    );

    let sign_in: clauth::types::question::WantsSignIn = serde_json::from_value(json!({
        "url": "https://example.test/sign-in",
        "code_wanted": true,
        "show_code": "sign_in_show_code_sentinel",
    }))
    .unwrap();
    shows(
        &sign_in,
        "sign_in_show_code_sentinel",
        "wants_sign_in show_code",
    );

    let answer: clauth::types::question::AnswerBody = serde_json::from_value(json!({
        "code": "answer_code_sentinel",
    }))
    .unwrap();
    shows(&answer, "answer_code_sentinel", "answer_body code");

    let subscription: clauth::types::device::Subscription = serde_json::from_value(json!({
        "endpoint": "https://push.example.test/sub",
        "p256dh": "p256dh-public-key",
        "auth": "subscription_auth_sentinel",
    }))
    .unwrap();
    shows(
        &subscription,
        "subscription_auth_sentinel",
        "subscription auth",
    );

    // Free JSON hides its values too: the keys show, the text does not.
    let hides = |value: &dyn std::fmt::Debug, secret: &str, key: &str, what: &str| {
        let printed = format!("{value:?}");
        assert!(
            !printed.contains(secret),
            "{what}: shows the value: {printed}"
        );
        assert!(
            printed.contains(key),
            "{what}: hides the key {key}: {printed}"
        );
    };
    let new_action: clauth::types::action::NewAction = serde_json::from_value(json!({
        "id": "act_1",
        "action": "profile.login",
        "with": { "secret": "new_action_secret_sentinel", "how": "token" },
    }))
    .unwrap();
    hides(
        &new_action,
        "new_action_secret_sentinel",
        "secret",
        "NewAction.with",
    );
    let action: clauth::types::action::Action = serde_json::from_value(json!({
        "id": "act_2",
        "rev": 1,
        "action": "device.invite",
        "outcome": "done",
        "made_at": "2026-12-27T10:00:00.000Z",
        "result": {
            "token": "action_result_token_sentinel",
            "code": "action_result_code_sentinel",
            "device": "dev_1",
        },
    }))
    .unwrap();
    hides(
        &action,
        "action_result_token_sentinel",
        "token",
        "Action.result",
    );
    hides(
        &action,
        "action_result_code_sentinel",
        "code",
        "Action.result",
    );
    let money: clauth::types::common::Money = serde_json::from_value(json!({
        "amount": 7,
        "currency": "USD",
        "estimate": true,
        "extra_sentinel": "extra_value_sentinel",
    }))
    .unwrap();
    hides(&money, "extra_value_sentinel", "extra_sentinel", "Extra");
    let condition: clauth::types::rule::Condition = serde_json::from_value(json!({
        "of": { "kind": "session" },
        "field": "state.is",
        "is": "equal",
        "value": "condition_value_sentinel",
    }))
    .unwrap();
    assert!(!format!("{condition:?}").contains("condition_value_sentinel"));
    let setting: clauth::types::setting::Setting = serde_json::from_value(json!({
        "id": "look.theme@host",
        "rev": 1,
        "key": "look.theme",
        "of": { "kind": "host" },
        "says": "Theme",
        "value": "setting_value_sentinel",
        "default": "setting_default_sentinel",
        "from": "default",
        "type": "text",
        "right": "settings",
        "applies": "now",
    }))
    .unwrap();
    let printed = format!("{setting:?}");
    assert!(!printed.contains("setting_value_sentinel"), "{printed}");
    assert!(!printed.contains("setting_default_sentinel"), "{printed}");
    let unlisted: clauth::types::item::Item = serde_json::from_value(json!({
        "type": "drawing",
        "token": "unlisted_body_sentinel",
    }))
    .unwrap();
    let printed = format!("{unlisted:?}");
    assert!(!printed.contains("unlisted_body_sentinel"), "{printed}");
    assert!(printed.contains("drawing"), "{printed}");
}

/// Protects the engine: an input that becomes an action or a message holds that object's kind of id.
#[test]
fn an_input_holds_the_id_of_the_object_it_makes() {
    for id in ["a@b", "a[b", &"a".repeat(129)] {
        let new_action = serde_json::from_value::<clauth::types::action::NewAction>(json!({
            "id": id,
            "action": "chain.save",
        }));
        assert!(new_action.is_err(), "NewAction took id {id:?}");
        let message = serde_json::from_value::<clauth::types::session::FirstMessage>(json!({
            "id": id,
            "text": "hello",
        }));
        assert!(message.is_err(), "FirstMessage took id {id:?}");
    }
    serde_json::from_value::<clauth::types::action::NewAction>(json!({
        "id": "act_1",
        "action": "chain.save",
    }))
    .unwrap();
    serde_json::from_value::<clauth::types::session::FirstMessage>(json!({
        "id": "msg_1",
        "text": "hello",
    }))
    .unwrap();
}

/// Protects a client that checks the published patterns: each is held against the parser of
/// its type, good and bad, so the two cannot differ.
#[test]
fn each_published_pattern_is_what_its_parser_takes() {
    let document = document().whole();
    let check = |schema: &Value,
                 parses: &dyn Fn(&str) -> bool,
                 good: &[String],
                 bad: &[String],
                 what: &str| {
        for value in good {
            assert!(
                jsonschema::is_valid(schema, &json!(value)),
                "{what}: {value:?} fits Rust and not the schema"
            );
            assert!(
                parses(value),
                "{what}: {value:?} fits the schema and not Rust"
            );
        }
        for value in bad {
            assert!(
                !jsonschema::is_valid(schema, &json!(value)),
                "{what}: {value:?} refused by Rust and fits the schema"
            );
            assert!(
                !parses(value),
                "{what}: {value:?} refused by the schema and fits Rust"
            );
        }
    };
    let strings = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };
    let long = |prefix: &str, count: usize| format!("{prefix}{}", "a".repeat(count));

    let id = &document["$defs"]["Id"];
    let mut id_good = strings(&["a", "a@b", "look.theme@host", "a:b", ""]);
    id_good.pop();
    id_good.push(long("", 128));
    let mut id_bad = strings(&["", "a,b", "a[b", "a]b"]);
    id_bad.push(long("", 129));
    check(id, &|value| Id::new(value).is_ok(), &id_good, &id_bad, "Id");

    let clocks = [
        &document["$defs"]["NextTime"]["properties"]["at"],
        &document["$defs"]["RuleWhenRepeat"]["properties"]["at"],
    ];
    let clock_good = strings(&["00:00", "09:30", "12:00", "23:59"]);
    let clock_bad = strings(&["24:00", "12:60", "9:30", "12:5", "ab:cd", ""]);
    for clock in clocks {
        check(
            clock,
            &|value| value.parse::<ClockTime>().is_ok(),
            &clock_good,
            &clock_bad,
            "ClockTime",
        );
    }

    let topic = &document["$defs"]["Topic"];
    let pattern = topic["pattern"].as_str().unwrap();
    assert_eq!(pattern.matches("[^@,\\[\\]]{1,128}").count(), 3);
    let mut topic_good = strings(&["inbox", "sessions", "chat:s_1", "text:abc", "project:p-1"]);
    topic_good.push(long("chat:", 128));
    let mut topic_bad = strings(&[
        "weather", "chat:", "chat:a@b", "chat:a,b", "chat:a[b", "chat:a]b",
    ]);
    topic_bad.push(long("chat:", 129));
    check(
        topic,
        &|value| !matches!(Topic::read(value), Topic::Unlisted(_)),
        &topic_good,
        &topic_bad,
        "Topic",
    );
}
