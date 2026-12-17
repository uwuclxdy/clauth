#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `GET /api/v1/sessions` and `GET /api/v1/sessions/{id}`: the page cut, the
//! cursor round trip, redaction, the verbatim history page, the id lookup.
//!
//! Every store lives under a [`HomeSandbox`]: the global one at
//! `~/.claude/projects`, a live isolated one under its profile's runtime with
//! the pid lock held so the runtime reads as live.

#![cfg(unix)]

use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::daemon::api::devices::Tier;
use crate::testutil::{
    HomeSandbox, OTHER_TOKEN, TOKEN, body_json, call, ctx_with, req, seed_device, set_mtime,
};

const HISTORY: &[u8] = include_bytes!("../fixtures/sessions/history.jsonl");
const HISTORY_PAGE_1: &str = include_str!("../fixtures/sessions/history-page-1.json");
const HISTORY_PAGE_2: &str = include_str!("../fixtures/sessions/history-page-2.json");
const LISTING_PAGE_1: &str = include_str!("../fixtures/sessions/listing-page-1.json");
const LISTING_PAGE_2: &str = include_str!("../fixtures/sessions/listing-page-2.json");
/// The transcript stem `history.jsonl` is stored under: the `agent_session`
/// id the `w1N:p19` fixture pane carries, so the pane-to-history join is one
/// real id end to end.
const HISTORY_ID: &str = "1cb26556-3532-45e1-8b39-37f0b53a8e4f";

fn config() -> crate::profile::ConfigHandle {
    std::sync::Arc::new(crate::lockorder::RankedMutex::new(
        crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        },
    ))
}

fn ctx() -> std::sync::Arc<ApiContext> {
    ctx_with(config())
}

fn write_lines(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, lines.join("\n")).unwrap();
}

fn user_line(sid: &str, cwd: &str, text: &str) -> String {
    serde_json::json!({"sessionId": sid, "cwd": cwd, "message": {"role": "user", "content": text}})
        .to_string()
}

/// A global-store transcript with the given mtime.
fn global_session(sb: &HomeSandbox, id: &str, lines: &[String], mtime_secs: u64) -> PathBuf {
    let path = sb
        .home()
        .join(format!(".claude/projects/-w-app/{id}.jsonl"));
    write_lines(&path, lines);
    set_mtime(
        &path,
        SystemTime::UNIX_EPOCH + Duration::from_secs(mtime_secs),
    );
    path
}

/// A transcript in a live isolated runtime's own store; the returned lock is
/// what makes the runtime read as live, so the caller holds it for the call.
fn live_isolated_session(
    sb: &HomeSandbox,
    profile: &str,
    id: &str,
    lines: &[String],
    mtime_secs: u64,
) -> fs::File {
    let path = sb.home().join(format!(
        ".clauth/profiles/{profile}/runtime-isolated/projects/-w-iso/{id}.jsonl"
    ));
    write_lines(&path, lines);
    set_mtime(
        &path,
        SystemTime::UNIX_EPOCH + Duration::from_secs(mtime_secs),
    );
    let sessions_dir = sb
        .home()
        .join(format!(".clauth/profiles/{profile}/sessions-isolated"));
    fs::create_dir_all(&sessions_dir).unwrap();
    let lock_file = crate::runtime::open_pid_file(&sessions_dir.join("12345")).unwrap();
    lock_file.lock().unwrap();
    lock_file
}

/// The captured transcript, stored under the global store as [`HISTORY_ID`].
fn seed_history(sb: &HomeSandbox) -> PathBuf {
    let path = sb.home().join(format!(
        ".claude/projects/-home-user-repos-app/{HISTORY_ID}.jsonl"
    ));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, HISTORY).unwrap();
    path
}

fn body_text(resp: &Response) -> String {
    String::from_utf8(resp.body.clone()).expect("a utf-8 body")
}

/// Two pages of two rows across a global store and a live isolated store:
/// the listing order, the `store` tag, the owner stamp, a redacted preview,
/// no `tokens`/`cost`, and the cursor carrying the page boundary exactly.
#[test]
fn the_listing_pages_newest_first_across_both_stores_with_a_round_trip_cursor() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    global_session(
        &sb,
        "s-newest",
        &[
            user_line(
                "s-newest",
                "/w/app",
                "start sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789 here",
            ),
            user_line("s-newest", "/w/app", "end"),
        ],
        3_000,
    );
    global_session(
        &sb,
        "s-middle",
        &[user_line("s-middle", "/w/app", "middle question")],
        2_000,
    );
    let mut oldest = global_session(
        &sb,
        "s-oldest",
        &[user_line("s-oldest", "/w/old", "old")],
        1_000,
    );
    oldest.set_file_name("s-tie.jsonl");
    write_lines(&oldest, &[user_line("s-tie", "/w/old", "tie")]);
    set_mtime(&oldest, SystemTime::UNIX_EPOCH + Duration::from_secs(1_000));
    let lock = live_isolated_session(
        &sb,
        "iso",
        "s-iso",
        &[user_line("s-iso", "/w/iso", "hi iso")],
        1_500,
    );
    crate::sessions::stamp_exact_owner("s-middle", "alpha");

    let first = call(
        &ctx,
        &req("GET", "/api/v1/sessions?limit=2", Some(TOKEN), ""),
    );
    assert_eq!(first.status, 200);
    assert_eq!(body_text(&first), LISTING_PAGE_1.trim_end());
    let first_body = body_json(&first);
    crate::testutil::schema_agrees_with_type::<SessionsBody>(&first_body);
    let cursor = first_body["next_before"]
        .as_str()
        .expect("a cursor")
        .to_string();

    let second = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions?limit=2&before={cursor}"),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(second.status, 200);
    assert_eq!(body_text(&second), LISTING_PAGE_2.trim_end());
    let cursor = body_json(&second)["next_before"]
        .as_str()
        .expect("a cursor")
        .to_string();

    let third = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions?before={cursor}"),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(third.status, 200);
    let third_body = body_json(&third);
    assert_eq!(
        third_body,
        serde_json::json!({
            "ok": true,
            "sessions": [{
                "id": "s-tie",
                "last_ran_profile": null,
                "workspace": "/w/old",
                "updated": "1970-01-01T00:16:40+00:00",
                "first_message": "tie",
                "last_message": "tie",
                "title": null,
                "git_branch": null,
                "store": "global",
                "via": [],
                "lacks": [],
                "caps": [],
                "unattended": false,
            }],
            "next_before": null,
        })
    );
    drop(lock);

    // A view device reads the same page.
    seed_device("phone", Tier::View, OTHER_TOKEN);
    let viewed = call(
        &ctx,
        &req("GET", "/api/v1/sessions?limit=2", Some(OTHER_TOKEN), ""),
    );
    assert_eq!(viewed.status, 200);
    assert_eq!(body_text(&viewed), LISTING_PAGE_1.trim_end());
}

/// A row carries the session's name, the newest `custom-title` record Claude
/// Code wrote (sanitized like a preview), found even when it sits before the
/// last user message; and the git branch off the newest user record that
/// names one. A session that wrote neither carries `null` for both.
#[test]
fn a_row_carries_the_newest_title_and_git_branch() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    let titled = |title: &str| {
        serde_json::json!({"type": "custom-title", "customTitle": title, "sessionId": "s-named"})
            .to_string()
    };
    let on_branch = |text: &str, branch: &str| {
        serde_json::json!({"sessionId": "s-named", "cwd": "/w/app", "gitBranch": branch, "message": {"role": "user", "content": text}})
            .to_string()
    };
    global_session(
        &sb,
        "s-named",
        &[
            titled("old-name"),
            on_branch("first", "main"),
            titled("new\u{1b}name"),
            on_branch("last", "mommy"),
        ],
        2_000,
    );
    global_session(
        &sb,
        "s-plain",
        &[user_line("s-plain", "/w/app", "hi")],
        1_000,
    );

    let listed = call(&ctx, &req("GET", "/api/v1/sessions", Some(TOKEN), ""));
    assert_eq!(listed.status, 200);
    let rows = body_json(&listed)["sessions"].clone();
    assert_eq!(rows[0]["id"], "s-named");
    assert_eq!(rows[0]["title"], "new name");
    assert_eq!(rows[0]["git_branch"], "mommy");
    assert_eq!(rows[0]["last_message"], "last");
    assert_eq!(rows[1]["id"], "s-plain");
    assert_eq!(rows[1]["title"], serde_json::Value::Null);
    assert_eq!(rows[1]["git_branch"], serde_json::Value::Null);
}

/// The newest `custom-title` record decides even when it names nothing usable:
/// the row reads `null`, never an older name. The branch comes from the newest
/// user record that names one, so a newer record without a branch falls back
/// to an older one; it reaches the phone with control and bidi characters
/// dropped and nothing else changed, so it still names the branch.
#[test]
fn a_row_skips_an_unnamed_newest_title_and_a_branchless_newest_message() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    let titled = |title: &str| {
        serde_json::json!({"type": "custom-title", "customTitle": title, "sessionId": "s-odd"})
            .to_string()
    };
    let user = |text: &str, branch: Option<&str>| {
        let mut record = serde_json::json!({"sessionId": "s-odd", "cwd": "/w/app", "message": {"role": "user", "content": text}});
        if let Some(branch) = branch {
            record["gitBranch"] = serde_json::json!(branch);
        }
        record.to_string()
    };
    global_session(
        &sb,
        "s-odd",
        &[
            titled("kept-name"),
            user("first", Some("fix\u{202e}evil")),
            titled("\u{1b}"),
            user("middle", Some("")),
            user("last", None),
            serde_json::json!({"sessionId": "s-odd", "type": "assistant", "gitBranch": "other", "message": {"role": "assistant", "content": "x"}})
                .to_string(),
        ],
        2_000,
    );

    let listed = call(&ctx, &req("GET", "/api/v1/sessions", Some(TOKEN), ""));
    assert_eq!(listed.status, 200);
    let row = body_json(&listed)["sessions"][0].clone();
    assert_eq!(row["id"], "s-odd");
    assert_eq!(row["last_message"], "last");
    assert_eq!(row["title"], serde_json::Value::Null);
    assert_eq!(row["git_branch"], "fixevil");
}

/// `next_before` is `null` on the last page that carries rows, never only on
/// an empty page after it: a store of exactly `limit` rows is one page, and
/// one of `limit + 1` rows ends on a one-row second page.
#[test]
fn next_before_is_null_on_the_last_page_that_carries_rows() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    global_session(&sb, "s-a", &[user_line("s-a", "/w", "a")], 2_000);
    global_session(&sb, "s-b", &[user_line("s-b", "/w", "b")], 1_000);

    let exact = body_json(&call(
        &ctx,
        &req("GET", "/api/v1/sessions?limit=2", Some(TOKEN), ""),
    ));
    let ids = |page: &serde_json::Value| -> Vec<String> {
        page["sessions"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| row["id"].as_str().expect("id").to_string())
            .collect()
    };
    assert_eq!(ids(&exact), vec!["s-a", "s-b"]);
    assert_eq!(exact["next_before"], serde_json::Value::Null);

    global_session(&sb, "s-c", &[user_line("s-c", "/w", "c")], 500);
    let first = body_json(&call(
        &ctx,
        &req("GET", "/api/v1/sessions?limit=2", Some(TOKEN), ""),
    ));
    assert_eq!(ids(&first), vec!["s-a", "s-b"]);
    let cursor = first["next_before"].as_str().expect("a third row follows");
    let second = body_json(&call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions?limit=2&before={cursor}"),
            Some(TOKEN),
            "",
        ),
    ));
    assert_eq!(ids(&second), vec!["s-c"]);
    assert_eq!(second["next_before"], serde_json::Value::Null);
}

/// An empty store is an empty page, not an error, and the default limit
/// serves up to 50 rows.
#[test]
fn an_empty_store_lists_nothing_and_the_default_limit_is_fifty() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    let empty = call(&ctx, &req("GET", "/api/v1/sessions", Some(TOKEN), ""));
    assert_eq!(empty.status, 200);
    assert_eq!(
        body_json(&empty),
        serde_json::json!({"ok": true, "sessions": [], "next_before": null})
    );

    for n in 0..51u64 {
        let id = format!("s-{n:02}");
        global_session(&sb, &id, &[user_line(&id, "/w", "q")], 10_000 + n);
    }
    let page = body_json(&call(
        &ctx,
        &req("GET", "/api/v1/sessions", Some(TOKEN), ""),
    ));
    let rows = page["sessions"].as_array().expect("rows");
    assert_eq!(rows.len(), 50);
    assert_eq!(rows[0]["id"], serde_json::json!("s-50"));
    assert_eq!(rows[49]["id"], serde_json::json!("s-01"));
    assert!(page["next_before"].is_string(), "one row remains");
    assert!(
        rows[0].get("tokens").is_none() && rows[0].get("cost").is_none(),
        "the full-parse figures are not served"
    );
}

/// A cursor no page issued, and a limit outside its bounds, are 400 before
/// any store is walked.
#[test]
fn a_bad_cursor_or_limit_is_400() {
    let _sb = HomeSandbox::new();
    let ctx = ctx();
    for query in [
        "before=nope",
        "before=",
        "before=NTo",
        "before=MjAwMDAwMDAwMDAwMDpzLW1pZGRsZQ%3D",
        "limit=0",
        "limit=201",
        "limit=abc",
        "limit=",
        "limit=-1",
    ] {
        let resp = call(
            &ctx,
            &req("GET", &format!("/api/v1/sessions?{query}"), Some(TOKEN), ""),
        );
        assert_eq!(
            (resp.status, body_json(&resp)),
            (
                400,
                serde_json::json!({"ok": false, "error": "bad_request", "notice": null})
            ),
            "{query}"
        );
    }
    let ok = call(
        &ctx,
        &req(
            "GET",
            "/api/v1/sessions?limit=200&before=MjAwMDAwMDAwMDAwMDpzLW1pZGRsZQ",
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(
        ok.status, 200,
        "the bounds are inclusive and the cursor shape is accepted"
    );
}

/// One transcript record: a user line plus `fields` at its top level.
fn record(fields: serde_json::Value) -> String {
    let mut record =
        serde_json::json!({"cwd": "/w/app", "message": {"role": "user", "content": "go"}});
    let serde_json::Value::Object(fields) = fields else {
        panic!("{fields} is no object of fields");
    };
    for (key, value) in fields {
        record[key] = value;
    }
    record.to_string()
}

fn sdk_record() -> String {
    record(serde_json::json!({"entrypoint": "sdk-cli", "promptSource": "sdk"}))
}

fn desk_record() -> String {
    record(serde_json::json!({"entrypoint": "cli", "promptSource": "typed"}))
}

/// A transcript nested under a session's own directory in the global store.
fn nested_session(sb: &HomeSandbox, rel: &str, lines: &[String], mtime_secs: u64) {
    let path = sb
        .home()
        .join(format!(".claude/projects/-w-app/s-parent/{rel}.jsonl"));
    write_lines(&path, lines);
    set_mtime(
        &path,
        SystemTime::UNIX_EPOCH + Duration::from_secs(mtime_secs),
    );
}

/// `GET /api/v1/sessions?<query>` as the paired control device, its 200 body.
fn listing(ctx: &ApiContext, query: &str) -> serde_json::Value {
    let resp = call(
        ctx,
        &req("GET", &format!("/api/v1/sessions?{query}"), Some(TOKEN), ""),
    );
    assert_eq!(resp.status, 200, "{query}");
    body_json(&resp)
}

/// A listing's `(id, unattended)` rows in order.
fn kinds(listing: &serde_json::Value) -> Vec<(String, serde_json::Value)> {
    listing["sessions"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            let id = row["id"].as_str().expect("id").to_string();
            (id, row["unattended"].clone())
        })
        .collect()
}

fn ids(listing: &serde_json::Value) -> Vec<String> {
    kinds(listing).into_iter().map(|(id, _)| id).collect()
}

/// Every id the listing yields when `next_before` is followed to its `null`,
/// `query` naming the filter and the page size.
fn followed(ctx: &ApiContext, query: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let mut before = String::new();
    for _ in 0..100 {
        let page = listing(ctx, &format!("{query}{before}"));
        seen.extend(ids(&page));
        match page["next_before"].as_str() {
            Some(cursor) => before = format!("&before={cursor}"),
            None => return seen,
        }
    }
    panic!("{query} never reached a null next_before: {seen:?}");
}

/// What tells a chat from an unattended run, one transcript a case: an `sdk-`
/// entrypoint without any sign of a person, each sign alone, the same words
/// quoted instead of recorded, every nested transcript, and the transcripts
/// that say nothing. The two filters split the listing on it, in its order.
#[test]
fn a_row_says_whether_its_run_was_unattended_and_each_filter_keeps_one_kind() {
    use std::os::unix::fs::PermissionsExt;

    let sb = HomeSandbox::new();
    let ctx = ctx();
    let field = |key: &str, value: &str| record(serde_json::json!({key: value}));
    let quoting = record(serde_json::json!({
        "entrypoint": "sdk-cli",
        "message": {"role": "user", "content": r#"{"promptSource":"typed","sessionKind":"bg"}"#},
        "toolUseResult": {"promptSource": "typed", "sessionKind": "bg", "entrypoint": "cli"},
    }));
    // Newest first, as the listing orders them.
    let top_level: [(&str, Vec<String>, bool); 18] = [
        ("s-sdk-cli", vec![sdk_record(), sdk_record()], true),
        ("s-sdk-py", vec![field("entrypoint", "sdk-py")], true),
        (
            "s-late-sdk",
            vec![user_line("x", "/w", "hi"), sdk_record()],
            true,
        ),
        ("s-quoting", vec![sdk_record(), quoting.clone()], true),
        ("s-quoting-first", vec![quoting], true),
        (
            "s-other-source",
            vec![sdk_record(), field("promptSource", "system")],
            true,
        ),
        (
            "s-other-kind",
            vec![sdk_record(), field("sessionKind", "interactive")],
            true,
        ),
        (
            "s-torn-desk",
            vec![sdk_record(), desk_record()[1..].to_string()],
            true,
        ),
        ("s-desk", vec![desk_record()], false),
        (
            "s-sdk-then-cli",
            vec![sdk_record(), field("entrypoint", "cli")],
            false,
        ),
        (
            "s-cli-then-sdk",
            vec![field("entrypoint", "cli"), sdk_record()],
            false,
        ),
        (
            "s-typed",
            vec![sdk_record(), field("promptSource", "typed")],
            false,
        ),
        (
            "s-bg",
            vec![sdk_record(), field("sessionKind", "bg")],
            false,
        ),
        (
            "s-typed-first",
            vec![r#"{"promptSource" : "typed", "entrypoint" : "sdk-cli"}"#.to_string()],
            false,
        ),
        (
            "s-near-sdk",
            vec![sdk_record(), field("entrypoint", "sdk")],
            false,
        ),
        ("s-unnamed", vec![user_line("s-unnamed", "/w", "hi")], false),
        (
            "s-garbage",
            vec![
                "not json".to_string(),
                r#"{"entrypoint":"sdk-cli","#.to_string(),
            ],
            false,
        ),
        ("s-empty", Vec::new(), false),
    ];
    let mut expected = Vec::new();
    for ((id, lines, unattended), mtime) in top_level.iter().zip((1_000..2_000).rev()) {
        global_session(&sb, id, lines, mtime);
        expected.push(((*id).to_string(), serde_json::json!(unattended)));
    }
    let denied = global_session(&sb, "s-unreadable", &[sdk_record()], 900);
    nested_session(&sb, "subagents/agent-a1", &[desk_record()], 800);
    nested_session(
        &sb,
        "subagents/workflows/wf_1/agent-b2",
        &[desk_record()],
        700,
    );
    nested_session(&sb, "subagents/agent-silent", &[], 600);
    let lock = live_isolated_session(&sb, "iso", "s-iso-sdk", &[sdk_record()], 500);
    for (id, unattended) in [
        ("s-unreadable", false),
        ("agent-a1", true),
        ("agent-b2", true),
        ("agent-silent", true),
        ("s-iso-sdk", true),
    ] {
        expected.push((id.to_string(), serde_json::json!(unattended)));
    }
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&denied).is_ok() {
        eprintln!("SKIPPING s-unreadable: this process opens a mode-0 file");
        fs::set_permissions(&denied, fs::Permissions::from_mode(0o600)).unwrap();
        write_lines(&denied, &[]);
        set_mtime(&denied, SystemTime::UNIX_EPOCH + Duration::from_mins(15));
    }

    let every = kinds(&listing(&ctx, "limit=200"));
    let chats = kinds(&listing(&ctx, "limit=200&unattended=false"));
    let runs = kinds(&listing(&ctx, "limit=200&unattended=true"));
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o600)).unwrap();
    drop(lock);

    assert_eq!(every, expected);
    let only = |kind: bool| -> Vec<(String, serde_json::Value)> {
        expected
            .iter()
            .filter(|(_, unattended)| *unattended == serde_json::json!(kind))
            .cloned()
            .collect()
    };
    assert_eq!(chats, only(false));
    assert_eq!(runs, only(true));
}

/// Following `next_before` to its `null` yields each session of the kind once
/// and in the listing's order, whatever the page size: across equal mtimes,
/// both stores and nested transcripts. A cursor is a place in the listing, so
/// one any page issued carries on under any other filter.
#[test]
fn following_the_cursor_yields_each_session_once_under_any_filter() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    global_session(&sb, "s-a", &[sdk_record()], 3_000);
    global_session(&sb, "s-b", &[desk_record()], 2_000);
    global_session(&sb, "s-c", &[sdk_record()], 2_000);
    let chat = live_isolated_session(&sb, "iso", "s-d", &[desk_record()], 2_000);
    global_session(&sb, "s-e", &[desk_record()], 2_000);
    let run = live_isolated_session(&sb, "other", "s-f", &[sdk_record()], 2_000);
    nested_session(&sb, "subagents/agent-g", &[desk_record()], 1_500);
    global_session(&sb, "s-h", &[desk_record()], 1_000);
    global_session(&sb, "s-i", &[sdk_record()], 500);

    let every = [
        "s-a", "s-b", "s-c", "s-d", "s-e", "s-f", "agent-g", "s-h", "s-i",
    ];
    let chats = ["s-b", "s-d", "s-e", "s-h"];
    let runs = ["s-a", "s-c", "s-f", "agent-g", "s-i"];
    for limit in 1..=10 {
        let limit = format!("limit={limit}");
        assert_eq!(followed(&ctx, &limit), every, "{limit}");
        assert_eq!(
            followed(&ctx, &format!("{limit}&unattended=false")),
            chats,
            "{limit}"
        );
        assert_eq!(
            followed(&ctx, &format!("{limit}&unattended=true")),
            runs,
            "{limit}"
        );
    }

    // Each page below ends at `s-c` or `s-d`; the next one starts right after.
    for (issuer, reader, rest) in [
        ("limit=3", "unattended=false", vec!["s-d", "s-e", "s-h"]),
        (
            "limit=2&unattended=true",
            "limit=50",
            vec!["s-d", "s-e", "s-f", "agent-g", "s-h", "s-i"],
        ),
        (
            "limit=2&unattended=false",
            "unattended=true",
            vec!["s-f", "agent-g", "s-i"],
        ),
    ] {
        let page = listing(&ctx, issuer);
        let cursor = page["next_before"].as_str().expect("more sessions follow");
        assert_eq!(
            ids(&listing(&ctx, &format!("{reader}&before={cursor}"))),
            rest,
            "{issuer} then {reader}"
        );
    }
    drop((chat, run));
}

/// A filtered request examines 2,000 transcripts and no more: past that bound
/// it answers what it found with a cursor right after the last one it
/// examined, and `null` is for an index with nothing left. A nested transcript
/// counts and is never opened.
#[test]
fn a_filtered_page_stops_after_2000_transcripts_and_resumes_after_them() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    for n in 0..1_990u64 {
        global_session(&sb, &format!("s-{n:04}"), &[sdk_record()], 100_000 - n);
    }
    for n in 1_990..2_000u64 {
        nested_session(
            &sb,
            &format!("subagents/agent-{n}"),
            &[desk_record()],
            100_000 - n,
        );
    }
    crate::sessions::reset_transcript_opens();
    let whole = listing(&ctx, "unattended=false");
    assert_eq!(
        (ids(&whole), &whole["next_before"]),
        (Vec::new(), &serde_json::Value::Null),
        "2,000 transcripts are one request's worth"
    );
    assert_eq!(
        crate::sessions::transcript_opens(),
        1_990,
        "each top-level transcript opens once, a nested one never"
    );

    global_session(&sb, "s-next", &[desk_record()], 90_000);
    global_session(&sb, "s-last", &[sdk_record()], 80_000);
    crate::sessions::reset_transcript_opens();
    let bounded = listing(&ctx, "unattended=false");
    assert_eq!(
        ids(&bounded),
        Vec::<String>::new(),
        "the chat lies past the bound"
    );
    // base64url of `98001000000000:agent-1999`, the 2,000th transcript's
    // mtime in nanoseconds and its id.
    assert_eq!(
        bounded["next_before"],
        serde_json::json!("OTgwMDEwMDAwMDAwMDA6YWdlbnQtMTk5OQ"),
        "the cursor of the last transcript examined"
    );
    assert_eq!(
        crate::sessions::transcript_opens(),
        1_990,
        "nothing past the bound opens"
    );
    let rest = listing(
        &ctx,
        "unattended=false&before=OTgwMDEwMDAwMDAwMDA6YWdlbnQtMTk5OQ",
    );
    assert_eq!(ids(&rest), ["s-next"]);
    assert_eq!(rest["next_before"], serde_json::Value::Null);

    // Rows found before the bound still come back, on a short page.
    global_session(&sb, "s-first", &[desk_record()], 200_000);
    let short = listing(&ctx, "unattended=false&limit=2");
    assert_eq!(ids(&short), ["s-first"]);
    assert!(short["next_before"].is_string(), "more is left to examine");
    assert_eq!(
        followed(&ctx, "unattended=false&limit=2"),
        ["s-first", "s-next"]
    );
}

/// A listing without the parameter opens its page's transcripts alone, three
/// times a row: the head, the tail and the kind.
#[test]
fn an_unfiltered_page_opens_only_its_own_transcripts() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    for n in 0..5u64 {
        global_session(&sb, &format!("s-{n}"), &[sdk_record()], 5_000 - n);
    }
    crate::sessions::reset_transcript_opens();
    let page = listing(&ctx, "limit=2");
    assert_eq!(ids(&page), ["s-0", "s-1"]);
    assert_eq!(crate::sessions::transcript_opens(), 6);
}

/// `unattended` is `true` or `false` and nothing near either.
#[test]
fn an_unattended_value_other_than_true_or_false_is_400() {
    let _sb = HomeSandbox::new();
    let ctx = ctx();
    for value in ["", "1", "0", "True", "FALSE", "yes", "true%20", "null"] {
        let resp = call(
            &ctx,
            &req(
                "GET",
                &format!("/api/v1/sessions?unattended={value}"),
                Some(TOKEN),
                "",
            ),
        );
        assert_eq!(
            (resp.status, body_json(&resp)),
            (
                400,
                serde_json::json!({"ok": false, "error": "bad_request", "notice": null})
            ),
            "{value:?}"
        );
    }
}

/// The captured transcript paged in two: the newest four records, then the
/// three older ones, byte for byte the pinned answers — key order and all —
/// with the torn trailing line counted once and never served.
#[test]
fn a_history_page_serves_the_records_verbatim_paged_backward() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    seed_history(&sb);

    let first = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions/{HISTORY_ID}?limit=4"),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(first.status, 200);
    assert_eq!(body_text(&first), HISTORY_PAGE_1.trim_end());
    let next_before = body_json(&first)["next_before"]
        .as_u64()
        .expect("an older page remains");

    let second = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions/{HISTORY_ID}?limit=4&before={next_before}"),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(second.status, 200);
    assert_eq!(body_text(&second), HISTORY_PAGE_2.trim_end());

    // The envelope agrees with the documented schema; the records are the
    // free-form object the document declares, so the walk sees them blanked.
    let mut envelope = body_json(&first);
    for record in envelope["records"].as_array_mut().expect("records") {
        record["record"] = serde_json::json!({});
    }
    crate::testutil::schema_agrees_with_type::<HistoryBody>(&envelope);

    // The default page: every record, oldest first, nothing older.
    let whole = body_json(&call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions/{HISTORY_ID}"),
            Some(TOKEN),
            "",
        ),
    ));
    let offsets: Vec<u64> = whole["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|record| record["offset"].as_u64().expect("offset"))
        .collect();
    assert_eq!(offsets, vec![0, 148, 325, 776, 978, 1404, 1544]);
    assert_eq!(whole["next_before"], serde_json::Value::Null);
    assert_eq!(whole["malformed"], serde_json::json!(1));
}

/// A transcript a live isolated run holds is paged like a shared one; its id
/// resolves to that store's file.
#[test]
fn a_live_isolated_transcript_is_paged_by_id() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    let lock = live_isolated_session(
        &sb,
        "iso",
        "s-iso",
        &[
            user_line("s-iso", "/w/iso", "hi iso"),
            user_line("s-iso", "/w/iso", "bye iso"),
        ],
        1_500,
    );
    let resp = call(&ctx, &req("GET", "/api/v1/sessions/s-iso", Some(TOKEN), ""));
    drop(lock);
    assert_eq!(resp.status, 200);
    assert_eq!(
        body_json(&resp),
        serde_json::json!({
            "ok": true,
            "id": "s-iso",
            "records": [
                {"offset": 0, "record": {"sessionId": "s-iso", "cwd": "/w/iso", "message": {"role": "user", "content": "hi iso"}}},
                {"offset": 82, "record": {"sessionId": "s-iso", "cwd": "/w/iso", "message": {"role": "user", "content": "bye iso"}}},
            ],
            "next_before": null,
            "malformed": 0,
        })
    );
}

/// A transcript the walk lists but the read cannot open answers the same 404
/// as an unknown id, with the failure on the log line, pinned by equality
/// against the very `io::Error` the read path propagates. The fixture is a
/// regular transcript with its mode cleared: the walk takes any `.jsonl`
/// entry that is not a directory (`collect_jsonl` recurses into a directory
/// of that name rather than listing it, so a directory cannot pose this),
/// `stat` still yields the mtime, and `File::open` fails on both unix
/// platforms without a privilege trick. Rights that ignore the mode (root)
/// cannot pose it: the open is probed first and the test says so and stops.
/// The id carries a newline (sent as `%0A`), so the log line also proves the
/// id is flattened before it is logged: unflattened, it would forge a second
/// log entry.
#[test]
fn a_transcript_that_cannot_be_opened_is_404_and_logged() {
    use std::os::unix::fs::PermissionsExt;

    let sb = HomeSandbox::new();
    let ctx = ctx();
    let id = "lo\ncked";
    let path = global_session(&sb, id, &[user_line(id, "/w", "sealed")], 1_000);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = match fs::File::open(&path) {
        Ok(_) => {
            eprintln!(
                "SKIPPING: this process opens a mode-0 file, so the read failure cannot be posed"
            );
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            return;
        }
        Err(e) => e,
    };
    assert!(
        crate::sessions::locate(id).is_some(),
        "the walk lists the transcript from its name and mtime alone"
    );

    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    let resp = call(
        &ctx,
        &req("GET", "/api/v1/sessions/lo%0Acked", Some(TOKEN), ""),
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        (resp.status, body_json(&resp)),
        (
            404,
            serde_json::json!({
                "ok": false,
                "error": "session_not_found",
                "reason": SESSION_NOT_FOUND,
                "notice": null,
            })
        )
    );
    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth api: session 'lo cked' failed to read: {denied}"
        )]
    );
}

/// An id no store holds and an id spelled as a traversal answer 404; a bad
/// query is 400.
#[test]
fn an_unknown_or_path_shaped_id_is_404_and_a_bad_query_400() {
    let sb = HomeSandbox::new();
    let ctx = ctx();
    seed_history(&sb);
    let not_found = serde_json::json!({
        "ok": false,
        "error": "session_not_found",
        "reason": SESSION_NOT_FOUND,
        "notice": null,
    });
    for id in [
        "ghost",
        "..",
        ".",
        "..%2Fx",
        "1CB26556-3532-45E1-8B39-37F0B53A8E4F",
    ] {
        let resp = call(
            &ctx,
            &req("GET", &format!("/api/v1/sessions/{id}"), Some(TOKEN), ""),
        );
        assert_eq!(
            (resp.status, body_json(&resp)),
            (404, not_found.clone()),
            "{id}"
        );
    }
    // A slash inside the id is another path, which the table does not hold.
    let routed = call(&ctx, &req("GET", "/api/v1/sessions/../x", Some(TOKEN), ""));
    assert_eq!(
        (routed.status, body_json(&routed)),
        (
            404,
            serde_json::json!({"ok": false, "error": "not_found", "notice": null}),
        )
    );
    for query in [
        "limit=0",
        "limit=501",
        "limit=x",
        "before=x",
        "before=-1",
        "before=",
    ] {
        let resp = call(
            &ctx,
            &req(
                "GET",
                &format!("/api/v1/sessions/{HISTORY_ID}?{query}"),
                Some(TOKEN),
                "",
            ),
        );
        assert_eq!(
            (resp.status, body_json(&resp)),
            (
                400,
                serde_json::json!({"ok": false, "error": "bad_request", "notice": null})
            ),
            "{query}"
        );
    }
    // A percent-encoded id decodes once at the binding, so a uuid a client
    // encoded (its dashes as `%2D`) round-trips to the same transcript.
    let encoded = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions/{}", HISTORY_ID.replace('-', "%2D")),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(encoded.status, 200);
    assert_eq!(body_json(&encoded)["id"], serde_json::json!(HISTORY_ID));
    let past_the_end = call(
        &ctx,
        &req(
            "GET",
            &format!("/api/v1/sessions/{HISTORY_ID}?limit=500&before=99999"),
            Some(TOKEN),
            "",
        ),
    );
    assert_eq!(past_the_end.status, 200, "a cursor past the end is the end");
    assert_eq!(
        body_json(&past_the_end)["records"]
            .as_array()
            .expect("records")
            .len(),
        7
    );
}
