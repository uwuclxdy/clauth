#![expect(
    clippy::disallowed_methods,
    reason = "a test makes the files that it is about"
)]

mod stream;

use std::fs;

use hyper::Method;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::*;
use crate::{
    client::{Client, Heard, Own},
    engine::{self, Cursor, Published, Rung, Viewer},
    platform::{Clock, EngineLock, Home, TempHome},
    store,
    types::{
        action::Action,
        common::{Harness, Outcome},
        private::{HostKind, Landed, LoginSeen},
        profile::ProfileId,
        stream::Topic,
    },
    wire::{Reply, anthropic::USAGE},
};

/// An engine without a socket, whose callers are who the test says they are.
struct Rig {
    engine: Engine,
    clock: Clock,
    home: Home,
    running: tokio::task::JoinHandle<Result<(), store::Error>>,
    _lock: EngineLock,
}

const PEER: Peer = Peer {
    same_user: true,
    uid: None,
    pid: Some(1),
};

fn caller(rung: Rung) -> Caller {
    Caller {
        rung,
        uid: None,
        pid: PEER.pid,
        program: "a test".to_owned(),
    }
}

impl Rig {
    async fn start(home: &Home, clock: &Clock) -> Self {
        fs::create_dir_all(home.config()).unwrap();
        let profiles = home.profiles_toml();
        if !fs::exists(&profiles).unwrap() {
            fs::write(profiles, "[profiles.prf_a]\nname = \"work\"\n").unwrap();
        }
        // The engine reads the chats that it finds, and those of whoever runs the test are none of
        // its business.
        let claude = home.root().join("claude");
        fs::create_dir_all(claude.join("projects")).unwrap();
        let settings = format!("[path]\nclaude_dir = '{}'\n", claude.display());
        fs::write(home.settings_toml(), settings).unwrap();
        let lock = EngineLock::try_take(&home.lock()).unwrap().unwrap();
        let note = engine::note_of(HostKind::Daemon, clock.wall());
        let (engine, run) = engine::new(&lock, home.clone(), clock.clone(), note).unwrap();
        let running = engine::spawn(run.run(store::probe(home).unwrap()));
        engine.reached(Phase::Ready).await;
        // How far the chats are read stands on the host, and none of its changes comes later then.
        let desk = Viewer::of(&caller(Rung::Desk));
        let is_read = |now: &Arc<Published>| {
            let frames = Cursor::new(Topic::Profiles, None).catch_up(now, &desk);
            let mut hosts = frames.iter().filter(|frame| frame["kind"] == "host");
            hosts.any(|host| host["is"]["reading"].is_null())
        };
        engine.follow().wait_for(is_read).await.unwrap();
        Self {
            engine,
            clock: clock.clone(),
            home: home.clone(),
            running,
            _lock: lock,
        }
    }

    fn client(&self, rung: Rung) -> Client {
        let engine = self.engine.clone();
        let own: Own = Arc::new(move || {
            let (client, server) = tokio::io::duplex(1024);
            let caller = OnceCell::new_with(Some(caller(rung.clone())));
            drop(engine::spawn(serve_caller(
                server,
                PEER,
                caller,
                engine.clone(),
            )));
            client
        });
        Client::of_own(self.home.clone(), self.clock.clone(), own)
    }

    async fn stop(self) {
        self.engine.let_go("the test is over");
        self.running.await.unwrap().unwrap();
        self.engine.close();
    }
}

async fn ask(client: &Client, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let body = body.map(|body| Bytes::from(body.to_string()));
    let mut answer = client.open(method, path, body).await.unwrap();
    let bytes = answer.rest().await.unwrap();
    (
        answer.status().as_u16(),
        serde_json::from_slice(&bytes).unwrap_or_default(),
    )
}

fn note(id: &str, text: &str) -> Value {
    json!({ "actions": [
        { "id": id, "action": "profile.set_note", "on": "prf_a", "with": { "note": text } },
    ]})
}

async fn act(client: &Client, action: Value) -> Action {
    let (status, answers) = ask(client, Method::POST, "/v1/actions", Some(action)).await;
    assert_eq!(status, 200);
    serde_json::from_value(answers["actions"][0].clone()).unwrap()
}

fn error(action: &Action) -> &str {
    action.error.as_ref().map_or("", |error| &error.error)
}

/// Protects this computer: a program that nobody can be named for, and a model, never change
/// anything and never read more than their share.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_reads_and_writes_no_more_than_its_share() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &Clock::real()).await;
    let reading = json!({ "v": 1, "session": "s", "chat": "/x" });
    let nobody = rig.client(Rung::Nobody { elsewhere: false });
    let elsewhere = rig.client(Rung::Nobody { elsewhere: true });
    let session = rig.client(Rung::Session(Harness::Claude));
    let desk = rig.client(Rung::Desk);
    // The route, and what nobody, one from another namespace, a session and the desk get.
    let table = [
        (Method::GET, "/v1/hello", None, [200, 200, 200, 200]),
        (Method::GET, "/v1/schema", None, [200, 200, 200, 200]),
        (Method::GET, "/v1/actions/a", None, [403, 403, 404, 404]),
        (Method::GET, "/v1/sessions", None, [403, 403, 200, 200]),
        (Method::GET, "/v1/search", None, [403, 403, 503, 503]),
        (Method::GET, "/v1/nonsense", None, [403, 403, 404, 404]),
        (Method::POST, "/v1/hello", None, [403, 403, 404, 404]),
        (
            Method::POST,
            "/v1/private/readings",
            Some(reading),
            [403, 403, 200, 200],
        ),
    ];
    for (method, path, body, want) in table {
        let mut got = Vec::new();
        for client in [&nobody, &elsewhere, &session, &desk] {
            got.push(ask(client, method.clone(), path, body.clone()).await.0);
        }
        assert_eq!(got, want, "{method} {path}");
    }
    // Whatever leads to the words of a chat.
    for path in ["a", "a/items", "a/raw"] {
        let path = format!("/v1/sessions/{path}");
        assert_eq!(
            ask(&nobody, Method::GET, &path, None).await.0,
            403,
            "{path}"
        );
    }
    let behind = ask(&nobody, Method::GET, "/v1/blobs/chat:a:1:text", None).await;
    assert_eq!(behind.0, 403);
    let path = "/v1/stream?topics=profiles";
    let opened = nobody.open(Method::GET, path, None);
    assert_eq!(opened.await.unwrap().status().as_u16(), 200);
    // A topic that nobody may not have is passed over, and a beat says what the stream carries.
    for (topic, held) in [
        ("actions", vec![]),
        ("profiles,inbox", vec!["profiles"]),
        ("chat:a", vec![]),
    ] {
        let path = format!("/v1/stream?topics={topic}");
        let mut opened = nobody.open(Method::GET, &path, None).await.unwrap();
        assert_eq!(opened.status().as_u16(), 200, "{topic}");
        let mut text = String::new();
        let beat = 'beat: loop {
            let chunk = opened.next().await.unwrap().unwrap();
            text.push_str(std::str::from_utf8(&chunk).unwrap());
            while let Some(end) = text.find("\n\n") {
                let line = text[..end].strip_prefix("data: ").unwrap();
                let frame: Value = serde_json::from_str(line).unwrap();
                text.drain(..end + 2);
                if frame["op"] == "beat" {
                    break 'beat frame;
                }
            }
        };
        let carried: Vec<&str> = beat["last"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(carried, held, "{topic}");
    }
    // The answer to a claim stays open, so only its beginning is looked at.
    for (client, want) in [&nobody, &elsewhere, &session, &desk]
        .into_iter()
        .zip([200, 403, 403, 200])
    {
        let claim = Bytes::from(r#"{"host":"window"}"#);
        let opened = client.open(Method::POST, "/v1/private/claim", Some(claim));
        assert_eq!(opened.await.unwrap().status().as_u16(), want, "a claim");
    }
    for client in [&nobody, &elsewhere, &session] {
        assert_eq!(error(&act(client, note("a", "mine")).await), "no_right");
        let mut follow = client.follow(&["profiles"]);
        while !matches!(follow.next().await, Heard::Ready { .. }) {}
        let profile = follow.object("profiles", "profile", "prf_a").unwrap();
        assert_eq!(
            profile["can"],
            json!({
                "profile.delete": { "why": "needs_right" },
                "profile.rename": { "why": "needs_right" },
                "profile.set_note": { "why": "needs_right" },
            })
        );
    }
    // Its id was not taken away from the person, and the control: the person may.
    let done = act(&desk, note("a", "yours")).await;
    assert_eq!(done.outcome, Outcome::Done);
    // Whoever may not act does not hear what became of it.
    assert_eq!(error(&act(&nobody, note("a", "yours")).await), "no_right");
    // The same id with another body does not run.
    let reused = act(&desk, note("a", "other")).await;
    assert_eq!(error(&reused), "id_reused");
    let file = fs::read_to_string(temp.home().profiles_toml()).unwrap();
    assert!(file.contains("yours"), "{file}");
    assert_eq!(act(&desk, note("a", "yours")).await, done);
    drop((nobody, elsewhere, session, desk));
    rig.stop().await;
}

/// Protects a person's action: refused because nothing could be begun, it leaves its id free, and
/// runs when it is sent again. One that is done is never called refused.
#[tokio::test(flavor = "multi_thread")]
async fn an_action_that_never_began_keeps_its_id() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &Clock::real()).await;
    let desk = rig.client(Rung::Desk);
    rig.engine.database().fill_disk();
    let refused = act(&desk, note("a", "first")).await;
    assert_eq!(error(&refused), "not_saved");
    assert_eq!(
        ask(&desk, Method::GET, "/v1/actions/a", None).await.0,
        404,
        "it left nothing"
    );
    assert_eq!(act(&desk, note("a", "first")).await.outcome, Outcome::Done);
    let chats = temp.home().root().join("claude/projects/p");
    fs::create_dir_all(&chats).unwrap();
    let line = json!({
        "type": "user", "uuid": "u", "timestamp": "2026-12-29T00:00:00.000Z",
        "message": { "content": "hello" },
    });
    fs::write(chats.join("c.jsonl"), format!("{line}\n")).unwrap();
    let is_read = async || {
        let read = async {
            while ask(&desk, Method::GET, "/v1/sessions/c", None).await.0 != 200 {
                rig.clock.pass(Duration::from_millis(5)).await;
            }
        };
        let until = rig.clock.boot() + Duration::from_secs(20);
        assert!(within(&rig.clock, until, read).await.is_some());
    };
    is_read().await;
    // The database goes away under the engine, which opens it again, and it is one without chats.
    rig.engine.database().clear_chats().unwrap();
    rig.engine.database().close();
    let done = act(&desk, note("b", "second")).await;
    assert_eq!(done.outcome, Outcome::Done);
    // They are read into the one that is open now, though no file changed.
    is_read().await;

    rig.engine.let_go("the test wants it");
    assert_eq!(act(&desk, note("b", "second")).await, done);
    let refused = act(&desk, note("c", "last")).await;
    assert_eq!(error(&refused), "service_down");
    drop(desk);
    rig.stop().await;
    let rig = Rig::start(temp.home(), &Clock::real()).await;
    let desk = rig.client(Rung::Desk);
    assert_eq!(act(&desk, note("c", "last")).await.outcome, Outcome::Done);
    drop(desk);
    rig.stop().await;
}

/// Protects a person's action: one that ends after two thousand others is known by its id like any
/// other, and does not run once more under it.
#[cfg(feature = "seams")]
#[tokio::test(flavor = "multi_thread")]
async fn an_action_that_ends_late_keeps_its_id() {
    let temp = TempHome::new();
    let clock = Clock::fake("2026-12-29T00:00:00.000Z".parse().unwrap());
    let rig = Rig::start(temp.home(), &clock).await;
    let desk = rig.client(Rung::Desk);
    let slow = json!({ "effect": { "id": "slow", "seconds": 100 } });
    ask(&desk, Method::POST, "/v1/private/seam", Some(slow)).await;
    // With the slow one it is as many as the state holds; one more, and it lets go of the oldest.
    let mut others = (0..2_000).map(|number| json!({ "id": format!("a{number}"), "action": "x" }));
    let last = others.next_back();
    let others: Vec<Value> = others.collect();
    for part in others.chunks(MOST) {
        let list = json!({ "actions": part, "stop_on_refusal": false });
        let (status, _) = ask(&desk, Method::POST, "/v1/actions", Some(list)).await;
        assert_eq!(status, 200);
    }
    clock.step(Duration::from_secs(100));
    let path = "/v1/actions/slow";
    let ended = loop {
        let (_, slow) = ask(&desk, Method::GET, path, None).await;
        if slow["outcome"] == "done" {
            break slow;
        }
    };
    act(&desk, json!({ "actions": [last] })).await;

    let again = act(&desk, note("slow", "again")).await;
    assert_eq!(error(&again), "id_reused");
    assert_eq!(ask(&desk, Method::GET, path, None).await.1, ended);
    let file = fs::read_to_string(temp.home().profiles_toml()).unwrap();
    assert!(!file.contains("again"), "{file}");
    drop(desk);
    rig.stop().await;
}

fn one(id: &str, action: &str, on: &str, with: &Value) -> Value {
    json!({ "actions": [{ "id": id, "action": action, "on": on, "with": with }] })
}

fn yes(id: &str, question: &str, basis: u64) -> Value {
    let with = json!({ "answer": { "option": "opt_yes" }, "basis": basis });
    one(id, "question.answer", question, &with)
}

/// Protects a person's yes, which deletes for good: it counts for the question that was on the
/// screen, once, in time, and only from somebody who may.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_counts_only_for_what_was_asked() {
    let temp = TempHome::new();
    let clock = Clock::fake("2026-12-30T00:00:00.000Z".parse().unwrap());
    let rig = Rig::start(temp.home(), &clock).await;
    let desk = rig.client(Rung::Desk);
    let session = rig.client(Rung::Session(Harness::Claude));
    let (rig, desk) = (&rig, &desk);
    let delete = async |id: &str| {
        let asked = act(desk, one(id, "profile.delete", "prf_a", &json!({}))).await;
        assert_eq!(asked.outcome, Outcome::Running);
        asked.question.unwrap().as_str().to_owned()
    };
    let now = async |id: &str| {
        ask(desk, Method::GET, &format!("/v1/actions/{id}"), None)
            .await
            .1
    };

    let first = delete("a").await;
    assert_eq!(error(&act(&session, yes("s", &first, 1)).await), "no_right");
    // The login changes, so the question is another one under the same id.
    let profile = ProfileId::new("prf_a").unwrap();
    let seen = LoginSeen {
        changed_at: Some("2026-12-29T00:00:00.000Z".parse().unwrap()),
        ..LoginSeen::default()
    };
    rig.engine.tell_login(&profile, seen).await;
    let mut asked = desk.follow(&["inbox"]);
    while asked
        .object("inbox", "question", &first)
        .is_none_or(|it| it["basis"] != 2)
    {
        asked.next().await;
    }
    assert_eq!(error(&act(desk, yes("b", &first, 1)).await), "moved");
    // Nobody answers in time. A late yes finds it closed, and none finds the next question.
    clock.step(Duration::from_mins(10));
    while now("a").await["error"]["error"] != "called_off" {}
    let second = delete("c").await;
    assert_ne!(first, second);
    assert_eq!(error(&act(desk, yes("d", &first, 2)).await), "closed");
    assert_eq!(now("c").await["outcome"], "running");
    let file = fs::read_to_string(temp.home().profiles_toml()).unwrap();
    assert!(file.contains("prf_a"), "{file}");
    // The control: the right one deletes.
    assert_eq!(act(desk, yes("e", &second, 1)).await.outcome, Outcome::Done);
    while now("c").await["outcome"] != "done" {}
    let file = fs::read_to_string(temp.home().profiles_toml()).unwrap();
    assert!(!file.contains("prf_a"), "{file}");
}

/// Protects a person's keys: a value of `profile.env` whose name says that it is one stands with
/// the login alone, whatever becomes of the action that brought it.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_in_the_environment_stands_with_the_login_alone() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &Clock::real()).await;
    let desk = rig.client(Rung::Desk);
    let secrets = [
        ("api_key", "s3cret-1"),
        ("MY_TOKEN", "s3cret-2"),
        ("OAuth", "s3cret-3"),
    ];
    let mut value = json!({ "PLAIN": "shown", "MONKEYS": "s3cret-4" });
    for (name, secret) in secrets {
        value[name] = json!(secret);
    }
    let mut follow = desk.follow(&["settings", "actions", "inbox"]);
    let setting = "profile.env@profile:prf_a";
    let set = one("a", "setting.set", setting, &json!({ "value": value }));
    let asked = act(&desk, set).await;
    let mut said = serde_json::to_string(&asked).unwrap();
    let pending = temp.home().logins().join(".pending-a");
    assert!(fs::exists(&pending).unwrap(), "it waits with the logins");
    act(&desk, yes("b", asked.question.unwrap().as_str(), 1)).await;
    let mut shown = Value::Null;
    while shown["from"] != "device" {
        follow.next().await;
        shown = follow
            .object("settings", "setting", setting)
            .cloned()
            .unwrap_or_default();
        said.push_str(&shown.to_string());
    }
    let nulls = json!({ "PLAIN": "shown", "MONKEYS": null, "api_key": null, "MY_TOKEN": null, "OAuth": null });
    assert_eq!(shown["value"], nulls);
    let kept = fs::read_to_string(temp.home().logins().join("prf_a/env.toml")).unwrap();
    assert_eq!(kept.matches("s3cret").count(), 4, "{kept}");
    // Windows denies a look at a file that is just being deleted.
    while fs::exists(&pending).unwrap_or(true) {
        tokio::task::yield_now().await;
    }
    // Whatever action brings one, by its declaration alone: nothing that is kept tells one secret
    // from another, not even whether two are the same.
    for (action, on, with) in [
        (
            "profile.login",
            "prf_a",
            json!({ "how": "key", "secret": "s3cret" }),
        ),
        (
            "question.answer",
            "qst_x",
            json!({ "basis": 1, "answer": { "code": "s3cret" } }),
        ),
        (
            "job.add",
            "",
            json!({ "launch": { "folder": "/", "env": { "X": "s3cret" } } }),
        ),
        (
            "setting.set",
            "profile.api_key@profile:prf_a",
            json!({ "value": "s3cret" }),
        ),
        ("an.action_of_later", "", json!({ "any": "s3cret" })),
    ] {
        let first = act(&desk, one(action, action, on, &with)).await;
        let other = with.to_string().replace("s3cret", "another");
        let other = serde_json::from_str(&other).unwrap();
        assert_eq!(act(&desk, one(action, action, on, &other)).await, first);
        assert_ne!(error(&first), "id_reused");
    }
    drop((follow, desk));
    rig.stop().await;
    let root = temp.home().root();
    let mut looked = 0;
    for folder in ["config", "state", "log"] {
        for entry in fs::read_dir(root.join(folder)).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            said.push_str(&String::from_utf8_lossy(&bytes));
            looked += 1;
        }
    }
    assert!(said.contains("PLAIN"), "it looked at {looked} files");
    assert!(!said.contains("s3cret"));
}

/// Protects a key that a person wrote into `env` in a shape that it cannot have: it stays in their
/// file, and the action that puts it right keeps no copy of it.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_variable_stays_in_the_persons_file() {
    let temp = TempHome::new();
    let (file, state) = (
        temp.home().profiles_toml(),
        temp.home().root().join("state"),
    );
    fs::create_dir_all(temp.home().config()).unwrap();
    for (id, env) in [
        ("a", "[[profiles.prf_a.env]]\nA_KEY = \"s3cret\"\n"),
        ("b", "env = \"A_KEY=s3cret\"\n"),
        ("c", "env = { A = { A_KEY = \"s3cret\" } }\n"),
    ] {
        fs::write(&file, format!("[profiles.prf_a]\n{env}")).unwrap();
        let rig = Rig::start(temp.home(), &Clock::real()).await;
        let desk = rig.client(Rung::Desk);
        let mut set = one(
            id,
            "setting.set",
            "profile.env@profile:prf_a",
            &json!({ "value": { "A": id } }),
        );
        set["actions"][0]["expect"] = json!({ "value": {} });
        let question = act(&desk, set).await.question.unwrap();
        // The row waits for a yes, with what it saw of the file. Windows lets nobody read the
        // database while an engine has it.
        drop(desk);
        rig.stop().await;
        let mut kept = String::new();
        for entry in fs::read_dir(&state).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            kept.push_str(&String::from_utf8_lossy(&bytes));
        }
        assert!(kept.contains("config.write"), "it looked at the row");
        assert!(!kept.contains("s3cret"), "{env}");
        let rig = Rig::start(temp.home(), &Clock::real()).await;
        let desk = rig.client(Rung::Desk);
        act(&desk, yes(&format!("{id}_yes"), question.as_str(), 1)).await;
        let path = format!("/v1/actions/{id}");
        while ask(&desk, Method::GET, &path, None).await.1["outcome"] == "running" {}
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("s3cret"), "{env}: it was not put right");
        drop(desk);
        rig.stop().await;
    }
}

/// The most actions of a list.
#[cfg(feature = "seams")]
const MOST: usize = 200;

/// Protects every other client: one that does not read is closed after ten seconds, and nobody
/// waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_does_not_read_is_closed_and_holds_nobody_up() {
    let temp = TempHome::new();
    let clock = Clock::fake("2026-12-29T00:00:00.000Z".parse().unwrap());
    let rig = Rig::start(temp.home(), &clock).await;
    let desk = rig.client(Rung::Desk);
    let (mut slow, server) = tokio::io::duplex(1024);
    let own = tokio::spawn(serve_caller(
        server,
        PEER,
        OnceCell::new_with(Some(caller(Rung::Desk))),
        rig.engine.clone(),
    ));
    slow.write_all(b"GET /v1/stream?topics=profiles HTTP/1.1\r\nhost: x\r\n\r\n")
        .await
        .unwrap();
    let mut quick = desk.follow(&["profiles"]);
    // More than every buffer between the two takes, while the slow one does not read.
    for number in 0..8 {
        let text = format!("{number}{}", "x".repeat(100_000));
        let done = act(&desk, note(&format!("a{number}"), &text)).await;
        assert_eq!(done.outcome, Outcome::Done);
        while quick
            .object("profiles", "profile", "prf_a")
            .is_none_or(|profile| profile["note"] != *text)
        {
            quick.next().await;
        }
    }
    let mut passed = Duration::ZERO;
    let (real, patience) = (Clock::real(), Duration::from_secs(30));
    let give_up = real.boot() + patience;
    while !own.is_finished() {
        assert!(real.boot() < give_up, "it is still open");
        clock.step(Duration::from_millis(100));
        passed += Duration::from_millis(100);
        tokio::task::yield_now().await;
    }
    assert!(passed >= TEN_SECONDS, "closed after {passed:?}");
    drop((quick, desk));
    rig.stop().await;
}

/// How long the contract gives a client that takes nothing.
const TEN_SECONDS: Duration = Duration::from_secs(10);

/// Protects a person who wants to hear once that a limit is near: not again after each reading and
/// each restart, and again in the next window. A notification goes when its cause is over.
#[tokio::test(flavor = "multi_thread")]
async fn an_alert_rings_once_for_each_time_the_line_is_reached() {
    let temp = TempHome::new();
    let clock = Clock::fake("2026-12-29T00:00:00.000Z".parse().unwrap());
    fs::create_dir_all(temp.home().config()).unwrap();
    let profiles = "[profiles.prf_a]\nname = \"work\"\nalert_at = 95.5\n";
    fs::write(temp.home().profiles_toml(), profiles).unwrap();
    let mut rig = Rig::start(temp.home(), &clock).await;
    let mut ids = Vec::new();
    let (first, second) = ("2026-12-29T02:00:00Z", "2026-12-29T07:00:00Z");
    // The share that is read, the end of its window, and the share in the sentence that stands.
    for (used, resets_at, want) in [
        (Some(95.4), first, None),
        (Some(95.5), first, Some("95.5%")),
        (Some(97.0), first, Some("95.5%")),
        (None, "a restart", Some("95.5%")),
        (Some(98.25), first, Some("95.5%")),
        // A line lowered at a restart rings at once for the share that stands above it.
        (None, "a restart at 40", Some("98.25%")),
        (Some(20.0), first, None),
        (Some(98.25), first, Some("98.25%")),
        (None, "the window ends", None),
        (Some(100.0), second, Some("100%")),
    ] {
        if let Some(used) = used {
            clock.step(Duration::from_secs(60));
            let window = json!({ "utilization": used, "resets_at": resets_at });
            let reply = Reply::good(json!({ "five_hour": window }).to_string());
            let landed = Landed {
                on: ProfileId::new("prf_a").ok(),
                source: USAGE.source,
                at: clock.wall(),
                read: (USAGE.read)(&[reply], clock.wall()),
                file: None,
            };
            rig.engine.land(landed).await;
        } else if resets_at.starts_with("a restart") {
            if resets_at == "a restart at 40" {
                let lowered = "[profiles.prf_a]\nname = \"work\"\nalert_at = 40\n";
                fs::write(temp.home().profiles_toml(), lowered).unwrap();
            }
            rig.stop().await;
            rig = Rig::start(temp.home(), &clock).await;
        } else {
            clock.step(Duration::from_hours(2));
        }
        let mut seen = rig.client(Rung::Desk).follow(&["profiles", "inbox"]);
        let want = want.map(|share| format!("alert: work 5h at {share}"));
        let mut ready = 0;
        // What was read is on its way in, so whatever comes next is waited for.
        loop {
            let heard = tokio::time::timeout(TEN_SECONDS, seen.next()).await;
            let heard = heard.unwrap_or_else(|_| panic!("{used:?} until {resets_at}: no {want:?}"));
            ready += u32::from(matches!(heard, Heard::Ready { .. }));
            let profile = seen.object("profiles", "profile", "prf_a");
            let shown = profile.and_then(|profile| profile["usage"][0]["used"].as_f64());
            let stands: Vec<&Value> = seen.objects("inbox", "notification").collect();
            let says = stands.iter().filter_map(|it| it["say"].as_str());
            if ready >= 2 && (used.is_none() || shown == used) && says.eq(want.as_deref()) {
                ids.extend(stands.iter().map(|it| it["id"].clone()));
                break;
            }
        }
    }
    ids.dedup();
    assert_eq!(ids.len(), 4, "one for each time: {ids:?}");
    rig.stop().await;
}
