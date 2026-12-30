use super::*;
use crate::types::common::Outcome;

fn desk() -> Viewer {
    Viewer {
        device: "desk".to_owned(),
        may_act: true,
    }
}

fn action(id: &str, rev: u64, outcome: &Outcome) -> Object {
    let action = json!({
        "id": id, "rev": rev, "action": "profile.set_note", "by": { "type": "desk" },
        "outcome": outcome, "made_at": "2026-12-29T00:00:00.000Z",
    });
    serde_json::from_value(json!({ "kind": "action", "is": action })).unwrap()
}

/// What a client holds after these frames, applied as the contract says.
fn hold(held: &mut BTreeMap<String, u64>, frames: &[Value]) -> Option<u64> {
    let mut ready = None;
    for frame in frames {
        let id = frame["id"].as_str().unwrap_or_default().to_owned();
        match frame["op"].as_str().unwrap() {
            "reset" => held.clear(),
            "put" => {
                held.insert(id, frame["rev"].as_u64().unwrap());
            }
            "patch" => {
                assert_eq!(held[&id], frame["base"].as_u64().unwrap(), "{frame}");
                held.insert(id, frame["rev"].as_u64().unwrap());
            }
            "drop" => {
                held.remove(&id);
            }
            "ready" => ready = frame["n"].as_u64(),
            other => panic!("{other}"),
        }
    }
    ready
}

/// Protects a client that was away: whatever number it comes back with, it ends up with what is
/// there, and never keeps something that is gone.
#[test]
fn whoever_comes_back_holds_what_is_there() {
    let mut published = Published::default();
    for id in ["a", "b", "c"] {
        published.put(&action(id, 1, &Outcome::Accepted));
    }
    let mut held = BTreeMap::new();
    let mut cursor = Cursor::new(Topic::Actions, None);
    let number = hold(&mut held, &cursor.catch_up(&published, &desk()));
    assert_eq!(number, Some(3));

    published.put(&action("b", 2, &Outcome::Done));
    published.drop_object(&Kind::Action, "c");
    published.put(&action("d", 1, &Outcome::Accepted));
    published.put(&action("d", 2, &Outcome::Done));
    let want: BTreeMap<String, u64> = [("a", 1), ("b", 2), ("d", 2)]
        .map(|(id, rev)| (id.to_owned(), rev))
        .into();

    // The one that stayed.
    let mut stayed = held.clone();
    hold(&mut stayed, &cursor.catch_up(&published, &desk()));
    assert_eq!(stayed, want, "stayed");
    // With its number, only what changed is sent.
    let mut back = held.clone();
    let frames = Cursor::new(Topic::Actions, number).catch_up(&published, &desk());
    assert_eq!(hold(&mut back, &frames), Some(7));
    assert_eq!((back, frames.len()), (want.clone(), 4), "came back");
    // The server gives no number to one from another epoch; a number from the future is none.
    for from in [None, Some(99)] {
        let mut lost = held.clone();
        let frames = Cursor::new(Topic::Actions, from).catch_up(&published, &desk());
        hold(&mut lost, &frames);
        assert_eq!(lost, want, "{from:?}");
    }
    // Away for more drops than are remembered.
    for number in 0..=DROPS {
        let id = format!("x{number}");
        published.put(&action(&id, 1, &Outcome::Accepted));
        published.drop_object(&Kind::Action, &id);
    }
    let mut late = held.clone();
    let frames = Cursor::new(Topic::Actions, number).catch_up(&published, &desk());
    hold(&mut late, &frames);
    assert_eq!(late, want, "away for long");
    // One that stood still for long is sent the topic whole again.
    let frames = cursor.catch_up(&published, &desk());
    let mut again = held.clone();
    hold(&mut again, &frames);
    assert_eq!(
        (&again, frames[0]["op"].as_str()),
        (&want, Some("reset")),
        "stood still for long"
    );
}
