//! `GET /api/v1/agents` and `POST /api/v1/agents/{id}/stop`: what the listing
//! holds and in what order, where each state comes from, what a row never
//! carries, and a stop from the route through the mod's poll and receipt to the
//! follow-up prompt.
//!
//! Every file is written as Claude Code or an older clauth leaves it, and the
//! mod's side is its own events and polls. Unix only: there is no bridge
//! elsewhere.

#![cfg(unix)]

use super::*;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::daemon::api::devices::Tier;
use crate::daemon::bridge::{Cap, Hub, Instance, MAX_QUEUED_COMMANDS, ModDelivery, PeerResolver};
use crate::testutil::{
    DEVICE, HomeSandbox, OTHER_TOKEN, TOKEN, body_json, call, req, seed_device, set_mtime,
};

/// A receipt wait no test reaches: a stop answering under it was woken.
const LONG_WAIT: Duration = Duration::from_secs(60);
/// A receipt wait a test reaches.
const SHORT_WAIT: Duration = Duration::from_millis(300);
/// Long enough that a stop sent on another thread has queued its command.
const SOON: Duration = Duration::from_secs(20);

/// What the plugin's mod declares.
const MOD_CAPS: &[Cap] = &[Cap::Notes, Cap::AnswerReceipts, Cap::AgentStop];
const OLD_CAPS: &[Cap] = &[Cap::Notes, Cap::AnswerReceipts];

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;

/// The live claude processes, as `(pid, session)`, behind one hub.
struct World {
    hub: Arc<Hub>,
    ctx: Arc<ApiContext>,
    table: Arc<Mutex<HashMap<u32, Instance>>>,
    seq: AtomicU64,
    now: u64,
    home: HomeSandbox,
}

impl World {
    fn new(wait: Duration) -> Self {
        let home = HomeSandbox::new();
        seed_device(DEVICE, Tier::Control, TOKEN);
        seed_device("viewer", Tier::View, OTHER_TOKEN);
        let table: Arc<Mutex<HashMap<u32, Instance>>> = Arc::default();
        let (hub, ctx) = Self::daemon(&table, wait);
        Self {
            hub,
            ctx,
            table,
            seq: AtomicU64::new(0),
            now: now_ms(),
            home,
        }
    }

    fn daemon(
        table: &Arc<Mutex<HashMap<u32, Instance>>>,
        wait: Duration,
    ) -> (Arc<Hub>, Arc<ApiContext>) {
        let rows = Arc::clone(table);
        let resolver: PeerResolver = Box::new(move |pid| rows.lock().unwrap().get(&pid).cloned());
        let hub = Hub::with_receipt_wait(true, resolver, wait);
        let config = Arc::new(crate::lockorder::RankedMutex::new(
            crate::profile::AppConfig {
                state: crate::profile::AppState::default(),
                profiles: Vec::new(),
            },
        ));
        let status_path = crate::profile::clauth_dir().unwrap().join("status.json");
        let ctx = ApiContext::for_tests_with_bridge(
            config,
            status_path,
            crate::daemon::api::panes::absent_probe(),
            Arc::clone(&hub),
        );
        (hub, ctx)
    }

    /// The same box under a daemon that just started.
    fn restarted(self) -> Self {
        let (hub, ctx) = Self::daemon(&self.table, LONG_WAIT);
        Self { hub, ctx, ..self }
    }

    /// Process `pid` is in `session`, its mod's poll declaring `caps`.
    fn open(&self, pid: u32, session: &str, caps: &[Cap]) {
        self.table.lock().unwrap().insert(
            pid,
            Instance {
                session_id: session.to_string(),
                proc_start: "1".to_string(),
            },
        );
        let (status, _) = self.hub.poll_declaring(pid, session, Duration::ZERO, caps);
        assert_eq!(status, 200);
    }

    fn event(&self, pid: u32, body: Value) -> u16 {
        let session = self.table.lock().unwrap()[&pid].session_id.clone();
        let mut body = body;
        body["session"] = json!(session);
        body["seq"] = json!(self.seq.fetch_add(1, Ordering::Relaxed) + 1);
        self.hub.event(pid, body.to_string().as_bytes()).0
    }

    /// A subagent's turn opens on `pid`'s mod.
    fn turn(&self, pid: u32, agent: &str) {
        assert_eq!(
            self.event(
                pid,
                json!({"kind": "agent_turn", "agent_id": agent, "state": "start", "turn": "t1"})
            ),
            200
        );
    }

    /// A subagent's turn ends on `pid`'s mod.
    fn turn_end(&self, pid: u32, agent: &str, aborted: bool) {
        let mut end =
            json!({"kind": "agent_turn", "agent_id": agent, "state": "end", "turn": "t1"});
        if aborted {
            end["aborted"] = json!(true);
        }
        assert_eq!(self.event(pid, end), 200);
    }

    /// The commands `pid`'s mod takes on one poll that waits for them.
    fn poll(&self, pid: u32) -> Vec<Value> {
        self.poll_for(pid, SOON)
    }

    fn poll_for(&self, pid: u32, wait: Duration) -> Vec<Value> {
        let session = self.table.lock().unwrap()[&pid].session_id.clone();
        let (status, body) = self.hub.poll_declaring(pid, &session, wait, MOD_CAPS);
        assert_eq!(status, 200);
        body["commands"].as_array().cloned().unwrap_or_default()
    }

    fn receipt(&self, pid: u32, stop: &Value, state: &str) {
        assert_eq!(
            self.event(
                pid,
                json!({"kind": "stop_receipt", "stop": stop, "state": state})
            ),
            200
        );
    }

    fn ago(&self, secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(self.now - secs * 1000)
    }

    fn iso(&self, secs_ago: u64) -> String {
        ms_to_iso(self.now - secs_ago * 1000)
    }

    /// A session's own transcript.
    fn session(&self, id: &str, lines: &[Value]) {
        let path = self
            .home
            .home()
            .join(format!(".claude/projects/-w-app/{id}.jsonl"));
        write(&path, &jsonl(lines));
    }

    fn subagents(&self, session: &str) -> PathBuf {
        self.home
            .home()
            .join(format!(".claude/projects/-w-app/{session}/subagents"))
    }

    /// A subagent of `session` that started and last wrote that long ago, its
    /// meta file holding `meta`.
    fn subagent(&self, session: &str, agent: &str, meta: &str, started: u64, wrote: u64) {
        let dir = self.subagents(session);
        let transcript = dir.join(format!("agent-{agent}.jsonl"));
        write(
            &transcript,
            &jsonl(&[
                json!({"type": "user", "timestamp": self.iso(started), "message": {"role": "user", "content": "go"}}),
            ]),
        );
        set_mtime(&transcript, self.ago(wrote));
        let file = dir.join(format!("agent-{agent}.meta.json"));
        write(&file, meta);
        set_mtime(&file, self.ago(started));
    }

    fn job_path(&self, name: &str) -> PathBuf {
        self.home.home().join(".clauth/jobs").join(name)
    }

    /// A job record as clauth writes it, `fields` over a run on `work` that
    /// `s-host` started.
    fn job(&self, name: &str, fields: Value) {
        let id = name.split('.').next().unwrap_or_default();
        let mut record = json!({
            "job_id": id,
            "profile": "work",
            "state": "done",
            "started_at": self.now - HOUR * 1000,
            "isolated": false,
            "host_session": "s-host",
        });
        overlay(&mut record, fields);
        write(&self.job_path(name), &record.to_string());
    }

    fn running_job(&self, name: &str, fields: Value) {
        let mut running = json!({
            "state": "running",
            "recorded_at": self.now - HOUR * 1000,
            "last_output_at": self.now,
        });
        overlay(&mut running, fields);
        self.job(name, running);
    }

    fn list(&self, query: &str) -> Value {
        let resp = call(
            &self.ctx,
            &req(
                "GET",
                &format!("/api/v1/agents{query}"),
                Some(OTHER_TOKEN),
                "",
            ),
        );
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        let body = body_json(&resp);
        crate::testutil::schema_agrees_with_type::<AgentsBody>(&body);
        body
    }

    /// The listing's rows as `(id, state, can_stop)`.
    fn states(&self) -> Vec<(String, String, bool)> {
        rows(&self.list(""))
            .iter()
            .map(|row| {
                (
                    text(&row["id"]),
                    text(&row["state"]),
                    row["can_stop"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    fn state_of(&self, id: &str) -> String {
        self.states()
            .into_iter()
            .find(|(row, ..)| row == id)
            .unwrap_or_else(|| panic!("{id} is not listed"))
            .1
    }

    fn stop(&self, id: &str) -> (u16, Value) {
        stop_as(&self.ctx, id, TOKEN)
    }

    /// A stop of `id` through the route, on its own thread.
    fn stopping(&self, id: &str) -> mpsc::Receiver<(u16, Value)> {
        let (tx, rx) = mpsc::channel();
        let ctx = Arc::clone(&self.ctx);
        let id = id.to_string();
        std::thread::spawn(move || {
            // A test that stopped reading has failed already.
            drop(tx.send(stop_as(&ctx, &id, TOKEN)));
        });
        rx
    }
}

fn stop_as(ctx: &ApiContext, id: &str, token: &str) -> (u16, Value) {
    let resp = call(
        ctx,
        &req(
            "POST",
            &format!("/api/v1/agents/{id}/stop"),
            Some(token),
            "",
        ),
    );
    (resp.status, body_json(&resp))
}

/// `fields`' keys over `base`'s.
fn overlay(base: &mut Value, fields: Value) {
    let Value::Object(fields) = fields else {
        panic!("the fields of a record are an object: {fields}");
    };
    base.as_object_mut().unwrap().extend(fields);
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn jsonl(lines: &[Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

fn rows(body: &Value) -> Vec<Value> {
    body["agents"].as_array().unwrap().clone()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn ids(body: &Value) -> Vec<String> {
    rows(body).iter().map(|row| text(&row["id"])).collect()
}

fn refusal(code: &str, reason: &str) -> Value {
    json!({"ok": false, "error": code, "reason": reason, "notice": null})
}

fn row(id: &str, state: &str, can_stop: bool) -> (String, String, bool) {
    (id.to_string(), state.to_string(), can_stop)
}

/// Every running run first, newest start first, then every one that ended
/// within a day, newest end first: subagents and delegates in one order, the
/// delegates off each phase their records can be in and off the ledger a
/// collected one left.
#[test]
fn running_runs_lead_and_those_that_ended_in_the_last_day_follow() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", r#"{"description":"older"}"#, 50 * MINUTE, 1);
    world.subagent("s-one", "a2", r#"{"description":"newer"}"#, 10 * MINUTE, 2);
    world.turn(100, "a1");
    world.turn(100, "a2");
    // Two sessions with no live mod: one subagent inside the day, one past it.
    let finished = r#"{"description":"x","finished":true}"#;
    world.subagent("s-gone", "a3", finished, 3 * HOUR, 2 * HOUR);
    world.subagent("s-gone", "a4", finished, 26 * HOUR, 25 * HOUR);

    let at = |secs: u64| world.now - secs * 1000;
    world.running_job("d-run-1-0.json", json!({"started_at": at(30 * MINUTE)}));
    world.running_job(
        "d-live-1-0.live.json",
        json!({"started_at": at(20 * MINUTE)}),
    );
    let envelope = |fields: Value| json!({"envelope": fields, "done_at": at(HOUR)});
    world.job(
        "d-done-1-0.json",
        envelope(json!({"is_error": false, "result": "ok"})),
    );
    world.job(
        "d-failed-1-0.json",
        json!({"envelope": {"is_error": true}, "done_at": at(90 * MINUTE)}),
    );
    world.job(
        "d-cancelled-1-0.json",
        json!({"envelope": {"is_error": true, "cancelled": true}, "done_at": at(3 * HOUR)}),
    );
    world.job(
        "d-stopped-1-0.json",
        json!({"stopped": true, "crashed": true, "done_at": at(4 * HOUR)}),
    );
    world.job(
        "d-crashed-1-0.json",
        json!({"crashed": true, "done_at": at(5 * HOUR)}),
    );
    // A blocking run its caller still held: settled in place, no envelope.
    world.job(
        "d-settled-1-0.live.json",
        json!({"outcome": true, "done_at": at(6 * HOUR)}),
    );
    world.job(
        "d-settledstop-1-0.live.json",
        json!({"outcome": false, "cancelled": true, "done_at": at(7 * HOUR)}),
    );
    world.job(
        "d-expired-1-0.json",
        json!({"envelope": {}, "done_at": at(25 * HOUR)}),
    );
    // The ledger an older clauth left of a collected run: no record inside.
    write(
        &world.job_path("d-ledger-1-0.json.delivered"),
        &json!({"job_id": "d-ledger-1-0", "by": "hook", "at": at(8 * HOUR), "profile": "work", "failed": true}).to_string(),
    );

    assert_eq!(
        world.states(),
        vec![
            row("agent:a2", "running", true),
            row("job:d-live-1-0", "running", false),
            row("job:d-run-1-0", "running", false),
            row("agent:a1", "running", true),
            row("job:d-done-1-0", "done", false),
            row("job:d-failed-1-0", "failed", false),
            row("agent:a3", "done", false),
            row("job:d-cancelled-1-0", "stopped", false),
            row("job:d-stopped-1-0", "stopped", false),
            row("job:d-crashed-1-0", "unknown", false),
            row("job:d-settled-1-0", "done", false),
            row("job:d-settledstop-1-0", "stopped", false),
            row("job:d-ledger-1-0", "failed", false),
        ]
    );
}

/// One subagent row and one delegate row, whole: each field off its own source,
/// and the three ids a row names kept apart.
#[test]
fn a_row_names_its_run_its_session_and_its_transcript() {
    let world = World::new(LONG_WAIT);
    world.session(
        "s-host",
        &[
            json!({"type": "user", "message": {"role": "user", "content": "hi"}}),
            json!({"type": "custom-title", "customTitle": "the app"}),
        ],
    );
    crate::sessions::stamp_exact_owner("s-host", "alpha");
    world.open(100, "s-host", MOD_CAPS);
    world.subagent(
        "s-host",
        "a1",
        r#"{"agentType":"general-purpose","description":"Build it","model":"opus","toolUseId":"tu1","spawnDepth":1,"parentAgentId":"a0"}"#,
        5 * MINUTE,
        0,
    );
    world.turn(100, "a1");
    world.session(
        "c-child",
        &[
            json!({"type": "user", "message": {"role": "user", "content": "Review the\nchange"}}),
            json!({"type": "assistant", "message": {"role": "assistant", "model": "<synthetic>"}}),
            json!({"type": "assistant", "message": {"role": "assistant", "model": "claude-haiku-4-5-20251001"}}),
        ],
    );
    world.job(
        "d-one-1-0.json",
        json!({
            "session_id": "c-child",
            "done_at": world.now - 2 * HOUR * 1000,
            "started_at": world.now - 3 * HOUR * 1000,
            "envelope": {"is_error": false},
        }),
    );

    assert_eq!(
        world.list(""),
        json!({
            "ok": true,
            "agents": [{
                "id": "agent:a1",
                "kind": "subagent",
                "title": "Build it",
                "agent_type": "general-purpose",
                "account": "alpha",
                "model": "opus",
                "session_id": "s-host",
                "session_title": "the app",
                "state": "running",
                "started": world.iso(5 * MINUTE),
                "ended": null,
                "transcript_id": "agent-a1",
                "can_stop": true,
            }, {
                "id": "job:d-one-1-0",
                "kind": "delegate",
                "title": "Review the change",
                "agent_type": null,
                "account": "work",
                "model": "claude-haiku-4-5-20251001",
                "session_id": "s-host",
                "session_title": "the app",
                "state": "done",
                "started": world.iso(3 * HOUR),
                "ended": world.iso(2 * HOUR),
                "transcript_id": "c-child",
                "can_stop": false,
            }],
            "next_before": null,
        })
    );
}

/// Only an open turn makes a subagent running, whatever its files say. Without
/// one its meta's `finished` says it answered, and the mod's word says it was
/// aborted, past the end of the session that said so; a daemon that restarted
/// has forgotten that word.
#[test]
fn a_subagents_state_is_its_open_turn_then_its_meta_then_the_mods_word() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    let unfinished = r#"{"description":"x"}"#;
    for agent in ["a1", "a2", "a3", "a4", "a5"] {
        world.subagent("s-one", agent, unfinished, MINUTE, 0);
    }
    world.subagent("s-one", "a6", r#"{"finished":true}"#, MINUTE, 0);
    world.turn(100, "a6");
    assert_eq!(world.state_of("agent:a1"), "unknown", "no turn, no word");
    assert_eq!(world.state_of("agent:a6"), "running", "an open turn wins");
    world.turn_end(100, "a6", false);
    assert_eq!(world.state_of("agent:a6"), "done");

    world.turn(100, "a2");
    world.turn_end(100, "a2", true);
    assert_eq!(world.state_of("agent:a2"), "stopped");
    world.turn(100, "a3");
    world.turn_end(100, "a3", false);
    assert_eq!(world.state_of("agent:a3"), "unknown", "ended, not aborted");
    // Aborted, then resumed: running, and its own end is the last word.
    world.turn_end(100, "a4", true);
    world.turn(100, "a4");
    assert_eq!(world.state_of("agent:a4"), "running");
    world.turn_end(100, "a4", false);
    assert_eq!(world.state_of("agent:a4"), "unknown");

    // An open turn on another session's mod is not this session's subagent.
    world.open(200, "s-two", MOD_CAPS);
    world.turn(200, "a5");
    assert_eq!(world.state_of("agent:a5"), "unknown");

    assert_eq!(world.event(100, json!({"kind": "end"})), 200);
    assert_eq!(world.state_of("agent:a2"), "stopped", "its session is gone");
    let world = world.restarted();
    assert_eq!(world.state_of("agent:a2"), "unknown", "the daemon forgot");
}

/// A title goes through the previews' own seam: no key, no escape sequence, one
/// line, at most 200 cells, whether it comes off a meta file or a transcript.
#[test]
fn a_title_shows_no_secret_no_control_character_and_at_most_200_cells() {
    let world = World::new(LONG_WAIT);
    let title_of = |id: &str| {
        let body = world.list("");
        let row = rows(&body)
            .into_iter()
            .find(|row| row["id"] == id)
            .expect("the row");
        text(&row["title"])
    };
    let meta =
        |description: &str| json!({"description": description, "agentType": "general-purpose"});
    world.subagent(
        "s-one",
        "a1",
        &meta("deploy sk-ABCDEFGH12345678\u{1b}[31m\nnow").to_string(),
        MINUTE,
        0,
    );
    assert_eq!(title_of("agent:a1"), "deploy [REDACTED] [31m now");
    world.subagent("s-one", "a2", &meta(&"x".repeat(10_240)).to_string(), 1, 0);
    assert_eq!(title_of("agent:a2"), format!("{}...", "x".repeat(197)));
    world.subagent("s-one", "a3", &meta(" \u{1b}\n").to_string(), MINUTE, 0);
    assert_eq!(title_of("agent:a3"), "general-purpose");
    world.subagent("s-one", "a4", "{}", MINUTE, 0);
    assert_eq!(title_of("agent:a4"), "subagent");

    let jwt = "eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl";
    world.session(
        "c-child",
        &[json!({"type": "user", "message": {"role": "user", "content": format!("use {jwt} here")}})],
    );
    world.running_job("d-one-1-0.json", json!({"session_id": "c-child"}));
    assert_eq!(title_of("job:d-one-1-0"), "use [REDACTED] here");
    world.running_job("d-two-1-0.json", json!({"session_id": "c-nowhere"}));
    assert_eq!(title_of("job:d-two-1-0"), "delegate");
}

/// What the store and a meta file hold past a row's fields never leaves: not
/// the delegate's answer, not its tail, not a key the row does not name.
#[test]
fn no_answer_tail_or_unnamed_key_reaches_the_body() {
    let world = World::new(LONG_WAIT);
    world.subagent(
        "s-one",
        "a1",
        r#"{"description":"x","MARKER-KEY-1":"MARKER-META-1","toolUseId":"MARKER-TOOL-1"}"#,
        MINUTE,
        0,
    );
    let held = json!({
        "envelope": {"result": "MARKER-ENVELOPE-1"},
        "tail": "MARKER-TAIL-1",
        "cwd": "/w/MARKER-CWD-1",
        "endpoint": "MARKER-ENDPOINT-1",
        "done_at": world.now,
    });
    world.job("d-done-1-0.json", held.clone());
    world.running_job("d-run-1-0.json", held);

    let resp = call(
        &world.ctx,
        &req("GET", "/api/v1/agents", Some(OTHER_TOKEN), ""),
    );
    let body = String::from_utf8(resp.body.clone()).unwrap();
    assert_eq!(ids(&body_json(&resp)).len(), 3, "{body}");
    assert!(!body.contains("MARKER"), "{body}");
}

/// A request opens at most 2,000 records and only its page's transcripts; a
/// page cut short by the bound, an empty one included, resumes right after the
/// last record it examined, and the walk ends on every row exactly once.
#[test]
fn a_request_examines_2000_records_and_the_cursor_reaches_every_row_once() {
    let world = World::new(LONG_WAIT);
    // 2,050 unreadable meta files ahead of three good ones.
    for n in 0..2_050 {
        world.subagent("s-one", &format!("bad{n:04}"), "{", 1, MINUTE);
    }
    for agent in ["g1", "g2", "g3"] {
        world.subagent("s-one", agent, "{}", HOUR, HOUR);
    }
    let opened = |query: &str| {
        let before = (record_opens(), crate::sessions::transcript_opens());
        let body = world.list(query);
        (
            record_opens() - before.0,
            crate::sessions::transcript_opens() - before.1,
            body,
        )
    };
    let (records, transcripts, first) = opened("");
    assert_eq!((records, transcripts), (2_000, 0));
    assert_eq!(ids(&first), Vec::<String>::new());
    let cursor = text(&first["next_before"]);
    let (records, transcripts, second) = opened(&format!("?limit=2&before={cursor}"));
    assert_eq!(
        (records, transcripts),
        (52, 2),
        "the page's two transcripts"
    );
    assert_eq!(ids(&second), ["agent:g1", "agent:g2"]);
    let cursor = text(&second["next_before"]);
    let (_, _, last) = opened(&format!("?before={cursor}"));
    assert_eq!(ids(&last), ["agent:g3"]);
    assert_eq!(last["next_before"], Value::Null);
}

/// A job store too large to read whole keeps the order, the bound and the
/// cursor: running delegates lead, each record is opened when the listing
/// reaches it, and every row comes once.
#[test]
fn a_job_store_past_the_whole_read_keeps_its_bands_and_yields_each_row_once() {
    let world = World::new(LONG_WAIT);
    let minted = |n: u64| format!("d-{}-1-{n}", base36(world.now - n * 1000));
    let mut done = Vec::new();
    for n in 0..2_100 {
        let id = minted(n);
        let name = format!("{id}.json");
        if n == 700 || n == 2_099 {
            world.running_job(&name, json!({"started_at": world.now - n * 1000}));
        } else {
            world.job(
                &name,
                json!({"envelope": {}, "done_at": world.now - n * 1000}),
            );
            set_mtime(&world.job_path(&name), world.ago(n));
            done.push(format!("job:{id}"));
        }
    }
    let mut seen = Vec::new();
    let mut query = "?limit=200".to_string();
    loop {
        let before = record_opens();
        let body = world.list(&query);
        assert!(record_opens() - before <= 2_000);
        seen.extend(ids(&body));
        match body["next_before"].as_str() {
            Some(cursor) => query = format!("?limit=200&before={cursor}"),
            None => break,
        }
    }
    let mut expected = vec![
        format!("job:{}", minted(700)),
        format!("job:{}", minted(2_099)),
    ];
    expected.extend(done);
    assert_eq!(seen, expected);
}

/// `n` in the job id's base 36, spelled apart from the code that mints ids.
fn base36(mut n: u64) -> String {
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit(u32::try_from(n % 36).unwrap(), 36).unwrap());
        n /= 36;
    }
    digits.iter().rev().collect()
}

/// Pages cut at `limit` across both kinds and bands, equal times included.
#[test]
fn following_the_cursor_yields_each_run_once_in_the_listings_order() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    for agent in ["a1", "a2", "a3"] {
        world.subagent("s-one", agent, "{}", MINUTE, 0);
        world.turn(100, agent);
    }
    for agent in ["b1", "b2"] {
        world.subagent("s-one", agent, "{}", HOUR, HOUR);
    }
    for name in ["d-x-1-0.json", "d-y-1-0.json"] {
        world.job(
            name,
            json!({"envelope": {}, "done_at": world.now - HOUR * 1000}),
        );
    }
    let whole = ids(&world.list(""));
    assert_eq!(
        whole,
        [
            "agent:a1",
            "agent:a2",
            "agent:a3",
            "agent:b1",
            "agent:b2",
            "job:d-x-1-0",
            "job:d-y-1-0"
        ]
    );
    let mut paged = Vec::new();
    let mut query = "?limit=2".to_string();
    loop {
        let body = world.list(&query);
        paged.extend(ids(&body));
        match body["next_before"].as_str() {
            Some(cursor) => query = format!("?limit=2&before={cursor}"),
            None => break,
        }
    }
    assert_eq!(paged, whole);

    for bad in [
        "?limit=0",
        "?limit=201",
        "?limit=x",
        "?before=x",
        "?before=",
    ] {
        let resp = call(
            &world.ctx,
            &req("GET", &format!("/api/v1/agents{bad}"), Some(TOKEN), ""),
        );
        assert_eq!(resp.status, 400, "{bad}");
        assert_eq!(body_json(&resp)["error"], "bad_request", "{bad}");
    }
}

/// A meta file or a job record that does not parse costs its own row alone.
#[test]
fn a_record_that_does_not_parse_drops_its_own_row() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    for (agent, meta) in [
        ("a1", r#"{"description":"torn"#),
        ("a2", r#"{"description":{"not":"text"}}"#),
        ("a3", r#"[]"#),
        ("a4", r#"{"description":"good"}"#),
    ] {
        world.subagent("s-one", agent, meta, MINUTE, 0);
        world.turn(100, agent);
    }
    // No meta file at all is no bad one.
    world.subagent("s-one", "a5", "{}", MINUTE, 0);
    std::fs::remove_file(world.subagents("s-one").join("agent-a5.meta.json")).unwrap();
    world.turn(100, "a5");
    write(
        &world.job_path("d-torn-1-0.json"),
        r#"{"job_id":"d-torn-1-0""#,
    );
    write(
        &world.job_path("d-noprofile-1-0.json"),
        r#"{"job_id":"d-noprofile-1-0","state":"running","started_at":1}"#,
    );
    write(&world.job_path("d-ledger-1-0.json.delivered"), "{}");
    world.job("d-other-1-0.json", json!({"job_id": "d-else-1-0"}));
    world.running_job("d-good-1-0.json", json!({}));

    let mut listed = ids(&world.list(""));
    listed.sort();
    assert_eq!(listed, ["agent:a4", "agent:a5", "job:d-good-1-0"]);
}

/// `can_stop` needs a running run and one live, not ending instance that owns
/// it and declares the capability; the stop refuses the same runs by name.
#[test]
fn can_stop_needs_one_live_owner_that_declares_it() {
    let world = World::new(LONG_WAIT);
    let sessions = ["s-old", "s-two", "s-end", "s-mod"];
    for session in sessions {
        world.subagent(session, &format!("{session}-a"), "{}", MINUTE, 0);
    }
    world.open(101, "s-old", OLD_CAPS);
    world.turn(101, "s-old-a");
    world.open(102, "s-two", MOD_CAPS);
    world.open(103, "s-two", MOD_CAPS);
    world.turn(102, "s-two-a");
    world.open(105, "s-mod", MOD_CAPS);
    world.turn(105, "s-mod-a");
    // A delegate whose host moved to another id on a `/clear`, one whose host
    // is gone, one on an ambiguous session and one whose record names no host.
    for (name, host, pid) in [
        ("d-cleared-1-0.json", "s-before-clear", 105),
        ("d-gone-1-0.json", "s-before-clear", 999),
        ("d-ambiguous-1-0.json", "s-two", 0),
    ] {
        world.running_job(name, json!({"host_session": host, "host_pid": pid}));
    }
    world.running_job("d-untied-1-0.json", json!({"host_session": null}));
    world.running_job("d-old-1-0.json", json!({"host_session": "s-old"}));

    let mut states = world.states();
    states.sort();
    assert_eq!(
        states,
        vec![
            row("agent:s-end-a", "unknown", false),
            row("agent:s-mod-a", "running", true),
            row("agent:s-old-a", "running", false),
            row("agent:s-two-a", "running", false),
            row("job:d-ambiguous-1-0", "running", false),
            row("job:d-cleared-1-0", "running", true),
            row("job:d-gone-1-0", "running", false),
            row("job:d-old-1-0", "running", false),
            row("job:d-untied-1-0", "running", false),
        ]
    );
    let unstoppable = (
        409,
        refusal(
            "agent_not_stoppable",
            "the session that started this run is not open with a clauth plugin that can stop it; stop it at the desk",
        ),
    );
    for id in [
        "agent:s-old-a",
        "agent:s-end-a",
        "job:d-gone-1-0",
        "job:d-old-1-0",
        "job:d-untied-1-0",
    ] {
        assert_eq!(world.stop(id), unstoppable, "{id}");
    }
    let ambiguous = (
        409,
        refusal(
            "session_ambiguous",
            "two live sessions share that id; refused rather than handed to either",
        ),
    );
    for id in ["agent:s-two-a", "job:d-ambiguous-1-0"] {
        assert_eq!(world.stop(id), ambiguous, "{id}");
    }
    for pid in [101, 102, 103, 105] {
        assert_eq!(world.poll_for(pid, Duration::ZERO), Vec::<Value>::new());
    }
}

/// The host process wins over another one now on the session id it left.
#[test]
fn a_delegates_own_process_wins_over_a_newcomer_on_its_old_session() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-after-clear", MOD_CAPS);
    world.open(200, "s-host", MOD_CAPS);
    world.running_job("d-one-1-0.json", json!({"host_pid": 100}));
    let answer = world.stopping("job:d-one-1-0");
    let commands = world.poll(100);
    assert_eq!(commands[0]["job"], "d-one-1-0");
    world.receipt(100, &commands[0]["stop"], "asked");
    assert_eq!(answer.recv_timeout(SOON), Ok((200, json!({"ok": true}))));
    assert_eq!(world.poll_for(200, Duration::ZERO), Vec::<Value>::new());
}

/// A view device reads the listing and stops nothing.
#[test]
fn a_view_device_lists_and_cannot_stop() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", "{}", MINUTE, 0);
    world.turn(100, "a1");
    assert_eq!(ids(&world.list("")), ["agent:a1"]);
    let (status, body) = stop_as(&world.ctx, "agent:a1", OTHER_TOKEN);
    assert_eq!(
        (status, text(&body["error"])),
        (403, "control_required".into())
    );
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
    assert_eq!(world.state_of("agent:a1"), "running");
}

/// An id is looked up among the rows, never on a path: one spelled as a path,
/// an unknown one, one of the wrong kind and one past the day answer 404, open
/// nothing and queue nothing.
#[test]
fn an_id_the_listing_does_not_serve_is_404_and_opens_nothing() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", "{}", MINUTE, 0);
    world.turn(100, "a1");
    world.subagent("s-one", "old", r#"{"finished":true}"#, 26 * HOUR, 25 * HOUR);
    world.running_job("d-one-1-0.json", json!({"host_session": "s-one"}));
    write(&world.home.home().join(".clauth/secret.json"), "{}");

    let before = (record_opens(), crate::sessions::transcript_opens());
    for id in [
        "..%2F..%2Fdevices.json",
        "agent:..%2Fa1",
        "agent:%2e%2e%2fsubagents%2fagent-a1",
        "job:..%2Fsecret",
        "job:d-one-1-0.json",
        "agent:nobody",
        "agent:d-one-1-0",
        "job:a1",
        "agent:old",
        "a1",
        "d-one-1-0",
        "agent-a1",
        "agent:",
    ] {
        assert_eq!(
            world.stop(id),
            (
                404,
                refusal(
                    "agent_not_found",
                    "no subagent or delegate in the list has that id"
                )
            ),
            "{id}"
        );
    }
    assert_eq!(
        (record_opens(), crate::sessions::transcript_opens()),
        before
    );
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
}

/// With two sessions open, a stop reaches the one whose subagent it names, ends
/// on that mod's word, and that session alone is told, once.
#[test]
fn a_stop_goes_to_the_owning_session_and_its_receipt_queues_one_prompt() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.open(200, "s-two", MOD_CAPS);
    world.subagent(
        "s-one",
        "a1",
        &json!({"description": "Look\nat sk-ABCDEFGH12345678"}).to_string(),
        MINUTE,
        0,
    );
    world.turn(100, "a1");
    let answer = world.stopping("agent:a1");
    let commands = world.poll(100);
    assert_eq!(commands.len(), 1);
    let stop = &commands[0]["stop"];
    assert_eq!(
        commands[0],
        json!({"kind": "stop_agent", "stop": stop, "agent": "a1"})
    );
    assert!(
        answer.recv_timeout(Duration::from_millis(200)).is_err(),
        "the stop answered before the mod's receipt"
    );
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());

    world.receipt(100, stop, "stopped");
    assert_eq!(answer.recv_timeout(SOON), Ok((200, json!({"ok": true}))));
    // Stopped the moment the receipt landed, whenever the turn's own end comes.
    assert_eq!(world.state_of("agent:a1"), "stopped");
    world.turn_end(100, "a1", true);
    assert_eq!(world.state_of("agent:a1"), "stopped");

    let told = world.poll_for(100, Duration::ZERO);
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0],
        json!({
            "kind": "prompt",
            "prompt": told[0]["prompt"],
            "text": "I stopped the subagent \"Look at [REDACTED]\" from my phone. Don't start it again unless I ask.",
        })
    );
    // The receipt again tells nobody again.
    world.receipt(100, stop, "stopped");
    for pid in [100, 200] {
        assert_eq!(world.poll_for(pid, Duration::ZERO), Vec::<Value>::new());
    }
}

/// A confirmed stop's follow-up still reaches a session whose queue a client
/// filled while the mod held the stop: the follow-up takes back the slot the
/// stop's own command left.
#[test]
fn a_stopped_subagents_follow_up_survives_a_full_queue() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", r#"{"description":"guard"}"#, MINUTE, 0);
    world.turn(100, "a1");
    let answer = world.stopping("agent:a1");
    let commands = world.poll(100);
    assert_eq!(commands.len(), 1);
    for _ in 0..MAX_QUEUED_COMMANDS {
        assert!(!matches!(
            world.hub.deliver("s-one", json!({"kind": "interrupt"})),
            ModDelivery::Busy
        ));
    }
    world.receipt(100, &commands[0]["stop"], "stopped");
    assert_eq!(answer.recv_timeout(SOON), Ok((200, json!({"ok": true}))));
    let told: Vec<Value> = world
        .poll_for(100, Duration::ZERO)
        .into_iter()
        .filter(|command| command["kind"] == "prompt")
        .collect();
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0]["text"],
        "I stopped the subagent \"guard\" from my phone. Don't start it again unless I ask."
    );
}

/// A stopped delegate's session is told nothing, background or blocking.
#[test]
fn a_stopped_delegate_queues_no_prompt() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-host", MOD_CAPS);
    for name in ["d-one-1-0.json", "d-two-1-0.live.json"] {
        world.running_job(name, json!({}));
        let job = name.split('.').next().unwrap();
        let answer = world.stopping(&format!("job:{job}"));
        let commands = world.poll(100);
        let stop = &commands[0]["stop"];
        assert_eq!(
            commands,
            vec![json!({"kind": "stop_agent", "stop": stop, "job": job})]
        );
        world.receipt(100, stop, "asked");
        assert_eq!(answer.recv_timeout(SOON), Ok((200, json!({"ok": true}))));
        assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
    }
}

/// A run that ended first is 409 whoever notices, the listing's own record or
/// the mod; one whose end nobody reported is 409 too, in words that claim no
/// end. No session is told it was stopped.
#[test]
fn a_run_that_ended_before_the_stop_is_not_running() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-host", MOD_CAPS);
    let ended = (
        409,
        refusal("agent_not_running", "that run is not running any more"),
    );
    world.subagent("s-host", "a1", r#"{"finished":true}"#, MINUTE, 0);
    world.subagent("s-host", "a2", "{}", MINUTE, 0);
    world.subagent("s-host", "a3", "{}", MINUTE, 0);
    world.turn(100, "a2");
    world.turn_end(100, "a2", false);
    world.turn(100, "a3");
    world.job(
        "d-done-1-0.json",
        json!({"envelope": {}, "done_at": world.now}),
    );
    for id in ["agent:a1", "job:d-done-1-0"] {
        assert_eq!(world.stop(id), ended, "{id}");
    }
    let unseen = refusal(
        "agent_not_running",
        "clauth cannot tell if that run is still going; check it at the desk",
    );
    assert_eq!(world.stop("agent:a2"), (409, unseen));
    let answer = world.stopping("agent:a3");
    let commands = world.poll(100);
    assert_eq!(commands.len(), 1, "the ended runs queued nothing");
    world.receipt(100, &commands[0]["stop"], "not_found");
    assert_eq!(answer.recv_timeout(SOON), Ok(ended));
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
}

/// A stop no poll takes in time is taken back and can stop nothing later; one a
/// poll took with no receipt is unconfirmed, and a receipt after that answer
/// tells the session nothing. A retry is a stop of its own.
#[test]
fn a_stop_without_a_receipt_is_withdrawn_or_unconfirmed() {
    let world = World::new(SHORT_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", "{}", MINUTE, 0);
    world.turn(100, "a1");
    assert_eq!(
        world.stop("agent:a1"),
        (
            503,
            refusal(
                "stop_withdrawn",
                "the session's mod did not take the stop in time, so it was taken back; send it again"
            )
        )
    );
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());

    let unconfirmed = (
        504,
        refusal(
            "stop_unconfirmed",
            "the session's mod took the stop but did not confirm it in time; the run may still stop",
        ),
    );
    let answer = world.stopping("agent:a1");
    let first = world.poll(100);
    assert_eq!(answer.recv_timeout(SOON), Ok(unconfirmed.clone()));
    world.receipt(100, &first[0]["stop"], "stopped");
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
    assert_eq!(world.state_of("agent:a1"), "running", "no word was taken");

    let answer = world.stopping("agent:a1");
    let retry = world.poll(100);
    assert_ne!(retry[0]["stop"], first[0]["stop"]);
    // The first stop's late word is no word on this one.
    world.receipt(100, &first[0]["stop"], "not_found");
    assert_eq!(answer.recv_timeout(SOON), Ok(unconfirmed));
}

/// A stop the mod never took dies with the session, at once.
#[test]
fn a_session_ending_under_a_waiting_stop_answers_it() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", "{}", MINUTE, 0);
    world.turn(100, "a1");
    let answer = world.stopping("agent:a1");
    while world.hub.stops_waiting(100) == 0 {
        std::thread::yield_now();
    }
    assert_eq!(world.event(100, json!({"kind": "end"})), 200);
    let (status, body) = answer.recv_timeout(SOON).unwrap();
    assert_eq!(
        (status, text(&body["error"])),
        (503, "stop_withdrawn".into())
    );

    world.open(100, "s-one", MOD_CAPS);
    world.turn(100, "a1");
    let answer = world.stopping("agent:a1");
    assert_eq!(world.poll(100).len(), 1);
    // A `/clear`: the process is in another session now.
    world.open(100, "s-next", MOD_CAPS);
    let (status, body) = answer.recv_timeout(SOON).unwrap();
    assert_eq!(
        (status, text(&body["error"])),
        (504, "stop_unconfirmed".into())
    );
}

/// Two stops of one run sent together are one command, one outcome and one
/// prompt.
#[test]
fn two_stops_of_one_run_stop_it_once() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent("s-one", "a1", "{}", MINUTE, 0);
    world.turn(100, "a1");
    let answers = [world.stopping("agent:a1"), world.stopping("agent:a1")];
    let commands = world.poll(100);
    while world.hub.stops_waiting(100) < 2 {
        std::thread::yield_now();
    }
    assert_eq!(commands.len(), 1);
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
    world.receipt(100, &commands[0]["stop"], "stopped");
    for answer in answers {
        assert_eq!(answer.recv_timeout(SOON), Ok((200, json!({"ok": true}))));
    }
    assert_eq!(world.poll_for(100, Duration::ZERO).len(), 1);
}

/// Stops waiting on their receipts hold the connections they came on and no
/// more: at the cap the next one is refused, and the first to end makes room.
#[test]
fn stops_parked_at_the_connection_cap_free_it_one_by_one() {
    use super::super::{MAX_CONNECTIONS, claim_slot};

    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    let mut answers = Vec::new();
    for n in 0..MAX_CONNECTIONS {
        let agent = format!("a{n:02}");
        world.subagent("s-one", &agent, "{}", MINUTE, 0);
        world.turn(100, &agent);
        let slot = claim_slot().expect("a slot under the cap");
        let (tx, rx) = mpsc::channel();
        let ctx = Arc::clone(&world.ctx);
        std::thread::spawn(move || {
            let answer = stop_as(&ctx, &format!("agent:{agent}"), TOKEN);
            drop(slot);
            drop(tx.send(answer));
        });
        answers.push(rx);
    }
    while world.hub.stops_waiting(100) < MAX_CONNECTIONS {
        std::thread::yield_now();
    }
    assert!(claim_slot().is_none(), "the 33rd connection got a slot");

    let commands = world.poll(100);
    assert_eq!(commands.len(), MAX_CONNECTIONS);
    let (first, rest) = commands.split_first().unwrap();
    let index: usize = text(&first["agent"])[1..].parse().unwrap();
    world.receipt(100, &first["stop"], "stopped");
    assert_eq!(
        answers[index].recv_timeout(SOON),
        Ok((200, json!({"ok": true})))
    );
    let slot = claim_slot();
    assert!(slot.is_some(), "the ended stop gave its slot back");
    assert_eq!(rows(&world.list("?limit=200")).len(), MAX_CONNECTIONS);
    drop(slot);
    for command in rest {
        world.receipt(100, &command["stop"], "stopped");
    }
    for (n, answer) in answers.iter().enumerate().filter(|(n, _)| *n != index) {
        assert_eq!(
            answer.recv_timeout(SOON),
            Ok((200, json!({"ok": true}))),
            "{n}"
        );
    }
}

/// Each stop leaves one line: who, which run, whose session, what came of it,
/// and never the title.
#[test]
fn each_stop_logs_one_line_without_the_title() {
    let world = World::new(SHORT_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    world.subagent(
        "s-one",
        "a1",
        r#"{"description":"MARKER-TITLE-1"}"#,
        MINUTE,
        0,
    );
    world.turn(100, "a1");
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    world.stop("agent:a1");
    world.stop("agent:no%0Abody");
    world.turn_end(100, "a1", true);
    world.stop("agent:a1");
    assert_eq!(
        lines.snapshot(),
        [
            "clauth api: device 'test' stop of 'agent:a1' on session 's-one': stop_withdrawn",
            "clauth api: device 'test' stop of 'agent:no body' on session '-': agent_not_found",
            "clauth api: device 'test' stop of 'agent:a1' on session 's-one': agent_not_running",
        ]
    );
}

/// A receipt the daemon cannot read is refused before it counts.
#[test]
fn a_malformed_stop_receipt_is_refused() {
    let world = World::new(LONG_WAIT);
    world.open(100, "s-one", MOD_CAPS);
    for body in [
        json!({"kind": "stop_receipt", "state": "stopped"}),
        json!({"kind": "stop_receipt", "stop": 7, "state": "stopped"}),
        json!({"kind": "stop_receipt", "stop": "s-1"}),
        json!({"kind": "stop_receipt", "stop": "s-1", "state": "done"}),
    ] {
        assert_eq!(world.event(100, body.clone()), 400, "{body}");
    }
    // One naming a stop nobody waits on is read and changes nothing.
    world.receipt(100, &json!("s-none"), "stopped");
    assert_eq!(world.poll_for(100, Duration::ZERO), Vec::<Value>::new());
}
