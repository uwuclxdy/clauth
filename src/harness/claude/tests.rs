#![expect(
    clippy::disallowed_methods,
    reason = "a test makes the files that it is about"
)]

use std::fs;

use super::*;
use crate::platform::TempHome;

const REPLY: &str = r#"{"type":"assistant","timestamp":"2026-12-29T00:00:00.000Z"}"#;

/// Protects a person's figures: a reading belongs to the profile of a plain `claude` only when its
/// chat provably lies with that Claude Code.
#[test]
fn a_chat_outside_the_folder_of_claude_proves_nothing() {
    let temp = TempHome::new();
    let claude = temp.user().join(".claude");
    let inside = claude.join("projects/p");
    let outside = temp.user().join("other/projects/p");
    for folder in [&inside, &outside] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("s.jsonl"), REPLY).unwrap();
    }
    fs::write(claude.join("s.jsonl"), REPLY).unwrap();
    let now: Time = "2026-12-29T01:00:00.000Z".parse().unwrap();
    let look = |chat: &Path| last_reply(&claude, chat, now);

    let reply: Time = "2026-12-29T00:00:00.000Z".parse().unwrap();
    assert_eq!(look(&inside.join("s.jsonl")), Some(reply));
    assert_eq!(look(&outside.join("s.jsonl")), None, "another folder");
    assert_eq!(look(&claude.join("s.jsonl")), None, "beside projects");
    assert_eq!(look(&inside.join("../../s.jsonl")), None, "a way out");
    assert_eq!(look(&inside), None, "a folder");
    assert_eq!(look(&inside.join("none.jsonl")), None, "nothing");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.join("s.jsonl"), inside.join("out.jsonl")).unwrap();
        symlink(inside.join("s.jsonl"), outside.join("in.jsonl")).unwrap();
        assert_eq!(look(&inside.join("out.jsonl")), None, "a link out");
        assert_eq!(look(&outside.join("in.jsonl")), Some(reply), "a link in");
    }
}
