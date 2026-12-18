//! `POST /api/v1/sessions/{id}/prompt` with `files`: the list judged before an
//! id reaches a path, each id resolved to the stored file's absolute path, the
//! prompt handed to a mod declaring `prompt_files` alone and never to a pane,
//! the audit line's file count, and a prompt without files exactly as before.

#![cfg(unix)]

use super::*;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::json;

use crate::daemon::api::devices::Tier;
use crate::daemon::api::files::FilesRefusal;
use crate::daemon::api::panes::PaneProbe;
use crate::daemon::bridge::{Cap, Hub, Instance, PeerResolver};
use crate::profile::{clauth_dir, mkdir_700};
use crate::testutil::{DEVICE, HomeSandbox, TOKEN, body_json, call, req, seed_device, set_mtime};

const SESSION: &str = "s-one";
const ROUTE: &str = "/api/v1/sessions/s-one/prompt";
const ID_A: &str = "0123456789abcdef0123456789abcdef";
const ID_B: &str = "fedcba9876543210fedcba9876543210";
const ID_C: &str = "00000000000000000000000000000001";
const HOUR: Duration = Duration::from_secs(3_600);

type Table = Arc<Mutex<std::collections::HashMap<u32, Instance>>>;
type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// A sandboxed home with a control device, a hub, a context over both, and a
/// herdr seam whose `pane list` joins `panes` panes on the session id.
struct Rig {
    home: HomeSandbox,
    table: Table,
    hub: Arc<Hub>,
    ctx: Arc<ApiContext>,
    calls: Calls,
}

fn setup(panes: usize) -> Rig {
    let home = HomeSandbox::new();
    seed_device(DEVICE, Tier::Control, TOKEN);
    mkdir_700(&clauth_dir().expect("clauth dir")).expect("make ~/.clauth");
    let table: Table = Arc::new(Mutex::new(
        [(
            100,
            Instance {
                session_id: SESSION.to_string(),
                proc_start: "1".to_string(),
            },
        )]
        .into_iter()
        .collect(),
    ));
    let read = Arc::clone(&table);
    let resolver: PeerResolver = Box::new(move |pid| read.lock().unwrap().get(&pid).cloned());
    let hub = Hub::new(true, resolver);
    let (probe, calls) = herdr(panes);
    let ctx = ApiContext::for_tests_with_bridge(config(), status_path(), probe, Arc::clone(&hub));
    Rig {
        home,
        table,
        hub,
        ctx,
        calls,
    }
}

fn config() -> crate::profile::ConfigHandle {
    Arc::new(crate::lockorder::RankedMutex::new(
        crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        },
    ))
}

fn status_path() -> PathBuf {
    clauth_dir().expect("clauth dir").join("status.json")
}

/// A herdr whose `pane list` joins `panes` panes on the session and whose
/// every other call succeeds; each argv is recorded.
fn herdr(panes: usize) -> (PaneProbe, Calls) {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let probe: PaneProbe = Box::new(move |args, _deadline| {
        recorded
            .lock()
            .unwrap()
            .push(args.iter().map(ToString::to_string).collect());
        let stdout = if args == ["pane", "list"] {
            let rows: Vec<String> = (1..=panes)
                .map(|n| {
                    format!(
                        r#"{{"pane_id":"w1:p{n}","workspace_id":"w1","tab_id":"w1:t1","agent_status":"ok","focused":false,"agent_session":{{"kind":"id","value":"{SESSION}"}}}}"#
                    )
                })
                .collect();
            format!(r#"{{"result":{{"panes":[{}]}}}}"#, rows.join(","))
        } else {
            String::new()
        };
        HerdrProbeOut::Ran(Some(HerdrOut {
            success: true,
            stdout: stdout.into_bytes(),
            stderr: Vec::new(),
        }))
    });
    (probe, calls)
}

impl Rig {
    /// The mod's `start`, declaring `caps` and outcome reports.
    fn start(&self, caps: &[&str]) {
        let start = json!({"session": SESSION, "seq": 1, "kind": "start", "cwd": "/w", "interactive": true, "prompt_reports": true, "caps": caps});
        assert_eq!(self.hub.event(100, start.to_string().as_bytes()).0, 200);
    }

    /// The absolute path a stored file lies at, the home spelled out.
    fn path(&self, id: &str, name: &str) -> String {
        format!("{}/.clauth/files/{id}/{name}", self.home.home().display())
    }

    /// A finished upload, as the store counts it once a sweep saw it.
    fn put(&self, id: &str, name: &str, uploaded: SystemTime) {
        self.plant(id, name, uploaded);
        self.ctx.uploads.sweep(SystemTime::now());
    }

    /// An upload's directory and file on disk, which no sweep has counted.
    fn plant(&self, id: &str, name: &str, uploaded: SystemTime) {
        let dir = clauth_dir().expect("clauth dir").join("files").join(id);
        mkdir_700(&dir).expect("make the upload's directory");
        let file = dir.join(name);
        std::fs::write(&file, b"bytes").expect("write the file");
        set_mtime(&file, uploaded);
    }

    fn prompt(&self, body: &serde_json::Value) -> (u16, serde_json::Value) {
        let resp = call(
            &self.ctx,
            &req("POST", ROUTE, Some(TOKEN), &body.to_string()),
        );
        (resp.status, body_json(&resp))
    }

    /// One poll answer of the mod declaring `prompt_files`.
    fn poll(&self) -> serde_json::Value {
        let (status, body) =
            self.hub
                .poll_declaring(100, SESSION, Duration::ZERO, &[Cap::PromptFiles]);
        assert_eq!(status, 200, "{body}");
        body
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    /// `[serve.files]` as a hand edit writes it.
    fn set(&self, table: &str) {
        std::fs::write(
            clauth_dir().expect("clauth dir").join("profiles.toml"),
            format!("profiles = []\n\n[serve.files]\n{table}\n"),
        )
        .expect("write profiles.toml");
    }
}

/// A refusal's status and code. Its reason is a fixed sentence, copy that
/// review reads; the shape carrying one is what is checked here.
fn refusal((status, answer): (u16, serde_json::Value)) -> (u16, serde_json::Value) {
    let mut keys: Vec<&String> = answer.as_object().expect("an object").keys().collect();
    keys.sort();
    assert_eq!(keys, ["error", "notice", "ok", "reason"], "{answer}");
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert_eq!(answer["notice"], json!(null), "{answer}");
    (status, answer["error"].clone())
}

/// The `files` list a poll answer carries, as the set the mod keeps.
fn listed_set(body: &serde_json::Value) -> std::collections::BTreeSet<String> {
    body["files"]
        .as_array()
        .unwrap_or_else(|| panic!("no files key in {body}"))
        .iter()
        .map(|path| path.as_str().expect("a file path").to_string())
        .collect()
}

fn minted(answer: &serde_json::Value) -> String {
    let id = answer["prompt"]
        .as_str()
        .expect("a minted prompt id")
        .to_string();
    assert_eq!(answer, &json!({"ok": true, "via": "mod", "prompt": id}));
    id
}

/// Each id reaches the mod as its stored file's absolute path, the home
/// spelled out, in the order sent: the text, a blank line, then one
/// `Attached file:` line per file. The poll answer that carries the command
/// lists both files, and the audit line counts them and names none.
#[test]
fn a_prompt_carries_stored_files_by_their_absolute_paths() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    let now = SystemTime::now();
    rig.put(ID_A, "notes.txt", now);
    rig.put(ID_B, "photo.jpg", now);
    let (path_a, path_b) = (rig.path(ID_A, "notes.txt"), rig.path(ID_B, "photo.jpg"));
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    let (status, answer) = rig.prompt(&json!({"text": "compare these", "files": [ID_B, ID_A]}));
    assert_eq!(status, 200, "{answer}");
    let id = minted(&answer);
    drop(capture);
    let answer = rig.poll();
    assert_eq!(
        listed_set(&answer),
        std::collections::BTreeSet::from([path_a.clone(), path_b.clone()])
    );
    assert_eq!(answer["files"].as_array().map(Vec::len), Some(2));
    assert_eq!(answer["remote"], json!(true));
    assert_eq!(
        answer["commands"],
        json!([{
            "kind": "prompt",
            "text": format!("compare these\n\nAttached file: {path_b}\nAttached file: {path_a}"),
            "prompt": id,
            "files": [path_b, path_a],
        }])
    );
    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth api: device 'test' prompted session 's-one' via mod text_len=13 files=2 prompt={id}"
        )]
    );
}

/// `files` that is not a list of at most `per_prompt` ids, each named once,
/// answers 400 `bad_file` with the sentence that names the setting, and
/// nothing is queued: another type, an entry that is no string, an id of the
/// wrong length, case or alphabet, an encoded path, a repeat, one id too many.
/// `per_prompt` ids exactly go; at 1 the sentence's unit is singular.
#[test]
fn files_that_are_not_a_short_list_of_ids_each_once_answer_bad_file() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    let now = SystemTime::now();
    rig.put(ID_A, "notes.txt", now);
    rig.put(ID_B, "photo.jpg", now);
    rig.put(ID_C, "table.csv", now);
    rig.set("per_prompt = 2");
    let refused = json!({"ok": false, "error": "bad_file", "reason": "a prompt takes up to 2 uploaded files, each once", "notice": null});
    for files in [
        json!(ID_A),
        json!(5),
        json!({"id": ID_A}),
        json!([5]),
        json!([null]),
        json!([[ID_A]]),
        json!(["0123456789ABCDEF0123456789ABCDEF"]),
        json!(["0123456789abcdef0123456789abcde"]),
        json!(["0123456789abcdef0123456789abcdef0"]),
        json!(["0123456789abcdefg123456789abcdef"]),
        json!(["..%2F..%2Fprofiles%2FD5%2Fconfig.toml"]),
        json!(["../../profiles/D5/config.toml"]),
        json!([ID_A, ID_A]),
        json!([ID_A, ID_B, ID_C]),
    ] {
        assert_eq!(
            rig.prompt(&json!({"text": "look", "files": files})),
            (400, refused.clone()),
            "{files}"
        );
    }
    assert_eq!(
        rig.poll()["commands"],
        json!([]),
        "a refused list queues nothing"
    );
    let (status, answer) = rig.prompt(&json!({"text": "look", "files": [ID_A, ID_B]}));
    assert_eq!(status, 200, "{answer}");

    rig.set("per_prompt = 1");
    assert_eq!(
        rig.prompt(&json!({"text": "look", "files": [ID_A, ID_B]})),
        (
            400,
            json!({"ok": false, "error": "bad_file", "reason": "a prompt takes up to 1 uploaded file, each once", "notice": null})
        )
    );
}

/// An id the store's ledger does not hold answers 404 `file_not_found` even
/// when a directory by that name sits on disk, so the id reaches no path
/// before it matched a stored file; so does one past its deletion time (one
/// a minute short of it goes), one whose directory went or holds anything but
/// its one file, and a list holding any such id beside a good one. Nothing is
/// queued, and the line names the refusal, never the file.
#[test]
fn an_id_the_store_does_not_hold_or_let_lapse_answers_file_not_found() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    let now = SystemTime::now();
    rig.put(ID_A, "notes.txt", now);
    let not_found = (404, json!("file_not_found"));
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_B]}))),
        not_found
    );
    drop(capture);
    assert_eq!(
        lines.snapshot(),
        vec!["clauth api: device 'test' refused on session 's-one': file_not_found".to_string()]
    );

    rig.plant(ID_B, "photo.jpg", now);
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_B]}))),
        not_found,
        "a directory no sweep counted"
    );
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_A, ID_B]}))),
        not_found,
        "a good id beside it"
    );

    rig.put(ID_C, "old.txt", now);
    let dir_c = clauth_dir().unwrap().join("files").join(ID_C);
    set_mtime(&dir_c.join("old.txt"), now - 24 * HOUR);
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_C]}))),
        not_found,
        "at its deletion time, before a sweep took it"
    );
    set_mtime(
        &dir_c.join("old.txt"),
        now - 24 * HOUR + Duration::from_secs(60),
    );
    let (status, answer) = rig.prompt(&json!({"text": "look", "files": [ID_C]}));
    assert_eq!(status, 200, "a minute short of it: {answer}");
    let short = minted(&answer);

    std::fs::write(dir_c.join("second.txt"), b"x").unwrap();
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_C]}))),
        not_found,
        "a second file beside it"
    );
    std::fs::remove_file(dir_c.join("second.txt")).unwrap();
    let elsewhere = rig.home.home().join("elsewhere");
    mkdir_700(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("old.txt"), b"x").unwrap();
    std::fs::remove_file(dir_c.join("old.txt")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("old.txt"), dir_c.join("old.txt")).unwrap();
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_C]}))),
        not_found,
        "a link in place of its file"
    );
    std::fs::remove_dir_all(&dir_c).unwrap();
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_C]}))),
        not_found,
        "its directory went"
    );
    std::os::unix::fs::symlink(&elsewhere, &dir_c).unwrap();
    assert_eq!(
        refusal(rig.prompt(&json!({"text": "look", "files": [ID_C]}))),
        not_found,
        "a link in place of its directory"
    );

    let path_c = rig.path(ID_C, "old.txt");
    assert_eq!(
        rig.poll()["commands"],
        json!([{
            "kind": "prompt",
            "text": format!("look\n\nAttached file: {path_c}"),
            "prompt": short,
            "files": [path_c],
        }]),
        "only the prompt a minute short of its time"
    );
}

/// A prompt whose `files` is absent, `null` or `[]` is today's prompt byte for
/// byte: the same answer, the same command with no `files`, the same line, no
/// read of `[serve.files]` (a bad value there logs nothing); an empty text is
/// still 400 `bad_request` and a blank one `prompt_blank`.
#[test]
fn a_prompt_without_files_is_queued_and_logged_as_before() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    rig.set("per_prompt = \"many\"");
    for body in [
        json!({"text": "fix it"}),
        json!({"text": "fix it", "files": null}),
        json!({"text": "fix it", "files": []}),
    ] {
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        let (status, answer) = rig.prompt(&body);
        drop(capture);
        assert_eq!(status, 200, "{body}: {answer}");
        let id = minted(&answer);
        assert_eq!(
            lines.snapshot(),
            vec![format!(
                "clauth api: device 'test' prompted session 's-one' via mod text_len=6 prompt={id}"
            )],
            "{body}"
        );
        assert_eq!(
            rig.poll()["commands"],
            json!([{"kind": "prompt", "text": "fix it", "prompt": id}]),
            "{body}"
        );
    }
    assert_eq!(
        rig.prompt(&json!({"text": "", "files": []})),
        (
            400,
            json!({"ok": false, "error": "bad_request", "notice": null})
        )
    );
    assert_eq!(
        rig.prompt(&json!({"text": "  ", "files": []})).1["error"],
        json!("prompt_blank")
    );
}

/// A text carrying a NUL is refused 400 `bad_request` before any file is
/// read, with or without files: a stored file, an unknown id, a malformed
/// list and no files all answer it, and nothing is queued.
#[test]
fn a_text_carrying_a_nul_is_refused_before_any_file_is_read() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    rig.put(ID_A, "notes.txt", SystemTime::now());
    let nul = char::from(0_u8);
    let with_nul = format!("a{nul}b");
    let refused: (u16, serde_json::Value) = (
        400,
        json!({"ok": false, "error": "bad_request", "notice": null}),
    );
    for body in [
        json!({"text": with_nul}),
        json!({"text": format!("{nul}")}),
        json!({"text": with_nul, "files": [ID_A]}),
        json!({"text": with_nul, "files": [ID_B]}),
        json!({"text": with_nul, "files": "x"}),
    ] {
        assert_eq!(rig.prompt(&body), refused, "{body}");
    }
    assert_eq!(
        rig.poll()["commands"],
        json!([]),
        "a text carrying a NUL queues nothing"
    );
}

/// A prompt with files reaches a mod declaring `prompt_files` alone: a live
/// mod without it, a session only a herdr pane reaches (one pane or two), and
/// a route with no bridge at all answer 400 `files_unsupported`, queue
/// nothing and type nothing into a pane, while the same pane still takes a
/// prompt without files. A session neither reaches answers as today.
#[test]
fn a_prompt_with_files_never_reaches_a_pane_or_a_mod_without_the_capability() {
    let unsupported = (400, json!("files_unsupported"));
    let body = json!({"text": "look", "files": [ID_A]});
    let pane_list = vec![vec!["pane".to_string(), "list".to_string()]];

    {
        let rig = setup(1);
        rig.start(&["notes", "answer_receipts", "agent_stop"]);
        rig.put(ID_A, "notes.txt", SystemTime::now());
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        assert_eq!(
            refusal(rig.prompt(&body)),
            unsupported,
            "a mod without the capability"
        );
        drop(capture);
        assert_eq!(
            lines.snapshot(),
            vec![
                "clauth api: device 'test' refused on session 's-one': files_unsupported"
                    .to_string()
            ]
        );
        assert_eq!(
            rig.hub.poll_as(100, SESSION, Duration::ZERO, true).1["commands"],
            json!([])
        );
        assert!(
            rig.calls().is_empty(),
            "the mod decided; herdr was never asked"
        );
    }

    for panes in [1, 2] {
        let rig = setup(panes);
        rig.put(ID_A, "notes.txt", SystemTime::now());
        assert_eq!(refusal(rig.prompt(&body)), unsupported, "{panes} panes");
        assert_eq!(rig.calls(), pane_list, "{panes} panes: only the pane list");
        if panes == 1 {
            let (status, answer) = rig.prompt(&json!({"text": "look"}));
            assert_eq!((status, answer["via"].clone()), (200, json!("herdr")));
        }
    }

    {
        let rig = setup(0);
        rig.put(ID_A, "notes.txt", SystemTime::now());
        assert_eq!(
            refusal(rig.prompt(&body)),
            (404, json!("session_not_live")),
            "nothing reaches the session"
        );
    }

    let rig = setup(0);
    rig.put(ID_A, "notes.txt", SystemTime::now());
    let (probe, calls) = herdr(1);
    let bare = ApiContext::for_tests(config(), status_path(), None, probe);
    let resp = call(&bare, &req("POST", ROUTE, Some(TOKEN), &body.to_string()));
    let bare_store = &bare.uploads;
    bare_store.sweep(SystemTime::now());
    let resp_stored = call(&bare, &req("POST", ROUTE, Some(TOKEN), &body.to_string()));
    assert_eq!(
        refusal((resp.status, body_json(&resp))),
        (404, json!("file_not_found")),
        "no bridge, its store not swept yet"
    );
    assert_eq!(
        refusal((resp_stored.status, body_json(&resp_stored))),
        unsupported,
        "no bridge"
    );
    assert_eq!(calls.lock().unwrap().clone(), pane_list);
}

/// A mod that goes away while the route decides — its process moved to
/// another session, or silent past the bound — leaves a prompt with files
/// refused 400 `files_unsupported` where a pane still joins the id, and 404
/// where nothing does: no command waits for the process's next instance and
/// no pane receives the prompt.
#[test]
fn a_mod_gone_while_the_route_decides_queues_nothing_and_types_nothing() {
    let body = json!({"text": "look", "files": [ID_A]});
    let typed = |calls: &[Vec<String>]| calls.iter().any(|argv| argv[..2] == ["agent", "prompt"]);
    for (panes, expected) in [(1, 400), (0, 404)] {
        {
            let rig = setup(panes);
            rig.start(&["prompt_files"]);
            rig.put(ID_A, "notes.txt", SystemTime::now());
            rig.table.lock().unwrap().insert(
                100,
                Instance {
                    session_id: "s-other".to_string(),
                    proc_start: "1".to_string(),
                },
            );
            let (status, answer) = rig.prompt(&body);
            assert_eq!(status, expected, "moved, {panes} panes: {answer}");
            assert!(
                !typed(&rig.calls()),
                "moved, {panes} panes: {:?}",
                rig.calls()
            );
            assert_eq!(
                rig.hub.poll_as(100, "s-other", Duration::ZERO, true).1["commands"],
                json!([]),
                "moved, {panes} panes"
            );
        }
        let rig = setup(panes);
        rig.start(&["prompt_files"]);
        rig.put(ID_A, "notes.txt", SystemTime::now());
        rig.hub.advance_clock(Duration::from_secs(41));
        let (status, answer) = rig.prompt(&body);
        assert_eq!(status, expected, "silent, {panes} panes: {answer}");
        assert!(
            !typed(&rig.calls()),
            "silent, {panes} panes: {:?}",
            rig.calls()
        );
        assert_eq!(
            rig.hub.poll_as(100, SESSION, Duration::ZERO, true).1["commands"],
            json!([]),
            "silent, {panes} panes"
        );
    }
}

/// A stored file at exactly its deletion time is not found, while one a
/// second short of it goes: the boundary is pinned through the store's own
/// clock so only one tick separates the two.
#[test]
fn a_stored_file_at_exactly_its_deletion_time_is_not_found() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    rig.put(ID_A, "notes.txt", SystemTime::now());
    let file = clauth_dir()
        .unwrap()
        .join("files")
        .join(ID_A)
        .join("notes.txt");
    let uploaded = std::fs::metadata(&file).unwrap().modified().unwrap();
    let keep = 24 * HOUR;
    assert!(matches!(
        rig.ctx
            .uploads
            .prompt_files(&json!([ID_A]), uploaded + keep),
        Err(FilesRefusal::NotFound)
    ));
    let files = rig
        .ctx
        .uploads
        .prompt_files(&json!([ID_A]), uploaded + keep - Duration::from_secs(1))
        .unwrap_or_else(|_| panic!("a second short of deletion must still be stored"));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, rig.path(ID_A, "notes.txt"));
}

/// An upload directory this process cannot list answers 500 `internal` and
/// one log line naming the upload id, never a 404 or a panic.
#[test]
fn an_unreadable_upload_directory_answers_internal_and_logs_it() {
    use std::os::unix::fs::PermissionsExt;

    let rig = setup(0);
    rig.start(&["prompt_files"]);
    rig.put(ID_A, "notes.txt", SystemTime::now());
    let dir = clauth_dir().unwrap().join("files").join(ID_A);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let answer = rig.prompt(&json!({"text": "look", "files": [ID_A]}));
    drop(capture);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        answer,
        (
            500,
            json!({"ok": false, "error": "internal", "notice": null})
        )
    );
    let logged = lines.snapshot();
    assert!(
        logged
            .iter()
            .any(|line| line.starts_with(&format!("clauth api: the upload {ID_A} cannot be read:"))),
        "{logged:?}"
    );
}

/// A file the store let go leaves the conversation's list at the sweep that
/// deletes it, before any new prompt arrives, while one it still holds stays.
#[test]
fn a_file_the_store_let_go_leaves_the_list_at_the_sweep() {
    let rig = setup(0);
    rig.start(&["prompt_files"]);
    let now = SystemTime::now();
    rig.put(ID_A, "notes.txt", now);
    rig.put(ID_B, "photo.jpg", now);
    rig.put(ID_C, "table.csv", now);
    assert_eq!(
        rig.prompt(&json!({"text": "look", "files": [ID_A, ID_B]}))
            .0,
        200
    );
    assert_eq!(
        listed_set(&rig.poll()),
        std::collections::BTreeSet::from([
            rig.path(ID_A, "notes.txt"),
            rig.path(ID_B, "photo.jpg"),
        ])
    );
    std::fs::remove_dir_all(clauth_dir().unwrap().join("files").join(ID_A)).unwrap();
    rig.ctx.uploads.sweep(SystemTime::now());
    assert_eq!(
        listed_set(&rig.poll()),
        std::collections::BTreeSet::from([rig.path(ID_B, "photo.jpg")]),
        "the sweep that deleted it drops it from the list"
    );
    assert_eq!(
        rig.prompt(&json!({"text": "again", "files": [ID_C]})).0,
        200
    );
    assert_eq!(
        listed_set(&rig.poll()),
        std::collections::BTreeSet::from([
            rig.path(ID_C, "table.csv"),
            rig.path(ID_B, "photo.jpg"),
        ])
    );

    let parked = {
        let hub = Arc::clone(&rig.hub);
        std::thread::spawn(move || {
            let at = std::time::Instant::now();
            let (status, body) =
                hub.poll_declaring(100, SESSION, Duration::from_secs(5), &[Cap::PromptFiles]);
            assert_eq!(status, 200, "{body}");
            (body, at.elapsed())
        })
    };
    assert!(rig.hub.wait_until_parked(100, 1, Duration::from_secs(5)));
    std::fs::remove_dir_all(clauth_dir().unwrap().join("files").join(ID_B)).unwrap();
    rig.ctx.uploads.sweep(SystemTime::now());
    let (body, took) = parked.join().unwrap();
    assert_eq!(
        listed_set(&body),
        std::collections::BTreeSet::from([rig.path(ID_C, "table.csv")]),
        "the sweep that deleted it wakes the parked poll with the rest"
    );
    assert!(
        took < Duration::from_secs(2),
        "the sweep's wake took {took:?}"
    );
}

/// The served document holds the prompt's `files`, the capability, the drop
/// reason and each refusal.
#[test]
fn the_document_holds_the_prompts_files() {
    let doc: serde_json::Value =
        serde_json::from_slice(&crate::daemon::api::routes::openapi_document_bytes().unwrap())
            .unwrap();
    let route = &doc["paths"]["/api/v1/sessions/{id}/prompt"]["post"];
    assert_eq!(
        route["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        json!("#/components/schemas/SessionPromptBody")
    );
    let body = &doc["components"]["schemas"]["SessionPromptBody"];
    assert_eq!(body["required"], json!(["text"]));
    assert_eq!(
        body["properties"]["files"]["items"],
        json!({"type": "string"})
    );
    for (status, code) in [
        ("400", "bad_file"),
        ("400", "files_unsupported"),
        ("404", "file_not_found"),
    ] {
        let description = route["responses"][status]["description"].as_str().unwrap();
        assert!(
            description.contains(&format!("`{code}`")),
            "{status} {code}"
        );
    }
    let events = doc["paths"]["/api/v1/events"]["get"]["responses"]["200"]["description"]
        .as_str()
        .unwrap();
    for named in ["`prompt_files`", "`file_not_found`"] {
        assert!(events.contains(named), "{named}");
    }
    let caps = doc["components"]["schemas"]["SessionRow"]["properties"]["caps"]["description"]
        .as_str()
        .unwrap();
    assert!(caps.contains("`prompt_files`"), "{caps}");
}
