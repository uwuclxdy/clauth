//! Uploaded files on the mod path: a prompt carrying files reaches only a mod
//! declaring `prompt_files` that reports outcomes, the model reads the text
//! then one line per file, and every poll answer to that mod's current load
//! lists the files its conversation may read without asking, from the prompt's
//! queueing until it drops for good or the store lets the file go.

#![cfg(unix)]

use super::*;

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::testutil::HomeSandbox;

const SESSION: &str = "s-one";
const ID_A: &str = "0123456789abcdef0123456789abcdef";
const ID_B: &str = "fedcba9876543210fedcba9876543210";
const ID_C: &str = "00000000000000000000000000000001";
const PATH_A: &str = "/home/u/.clauth/files/0123456789abcdef0123456789abcdef/notes.txt";
const PATH_B: &str = "/home/u/.clauth/files/fedcba9876543210fedcba9876543210/photo.jpg";
const PATH_C: &str = "/home/u/.clauth/files/00000000000000000000000000000001/table.csv";

type Table = Arc<Mutex<HashMap<u32, Instance>>>;

fn instance(session_id: &str, proc_start: &str) -> Instance {
    Instance {
        session_id: session_id.to_string(),
        proc_start: proc_start.to_string(),
    }
}

fn hub_over(rows: &[(u32, Instance)]) -> (Table, Arc<Hub>) {
    let table: Table = Arc::new(Mutex::new(rows.iter().cloned().collect()));
    let read = Arc::clone(&table);
    let resolver: PeerResolver = Box::new(move |pid| read.lock().unwrap().get(&pid).cloned());
    (table, Hub::new(true, resolver))
}

fn file(id: &str, path: &str) -> StoredFile {
    StoredFile {
        id: id.to_string(),
        path: path.to_string(),
    }
}

fn event(hub: &Hub, pid: u32, body: &Value) -> (u16, Value) {
    hub.event(pid, body.to_string().as_bytes())
}

/// The mod's `start` under load 1, declaring `caps`, reporting outcomes when
/// `reports`.
fn start(hub: &Hub, pid: u32, session: &str, caps: &[&str], reports: bool) {
    let (status, answer) = event(
        hub,
        pid,
        &json!({"session": session, "seq": 1, "kind": "start", "cwd": "/w", "interactive": true, "prompt_reports": reports, "caps": caps, "load": 1}),
    );
    assert_eq!(status, 200, "start {session}: {answer}");
}

/// One poll answer of `session`'s mod under `load`, declaring `caps` and
/// outcome reports, answered at once.
fn poll(hub: &Hub, pid: u32, session: &str, load: u64, caps: &[Cap]) -> Value {
    let announced = Announced {
        prompt_reports: true,
        caps: caps.iter().copied().collect(),
        load: Some(load),
        turns: None,
    };
    let PollAnswer {
        status,
        body,
        drained,
        ..
    } = hub.poll_announced(pid, session, Duration::ZERO, announced);
    if let Some(drained) = drained {
        hub.consume(drained);
    }
    assert_eq!(status, 200, "poll {session}: {body}");
    body
}

const TAKES_FILES: &[Cap] = &[Cap::PromptFiles];

fn queued(delivery: PromptDelivery) -> String {
    match delivery {
        PromptDelivery::Queued { prompt: Some(id) } => id,
        _ => panic!("the prompt was not queued with an id"),
    }
}

fn report(hub: &Hub, pid: u32, seq: u64, prompt: &str, state: &str, reason: Option<&str>) {
    let mut body =
        json!({"session": SESSION, "seq": seq, "kind": "prompt", "prompt": prompt, "state": state});
    if let Some(reason) = reason {
        body["reason"] = json!(reason);
    }
    let (status, answer) = event(hub, pid, &body);
    assert_eq!(status, 200, "report {prompt}: {answer}");
}

/// The `files` list a poll answer carries, as the set the mod keeps.
fn listed_set(body: &Value) -> BTreeSet<String> {
    body.get("files")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("no files key in {body}"))
        .iter()
        .map(|path| path.as_str().expect("a file path").to_string())
        .collect()
}

/// A prompt with files is queued for one live mod that declares
/// `prompt_files` and reports outcomes, and for no other: a mod declaring
/// neither, one reporting without the capability and one declaring it
/// without reports each refuse it with nothing queued, while a plain prompt
/// still reaches them. Two live mods on the id refuse it, and none hands it
/// to the route's fallback.
#[test]
fn a_prompt_with_files_reaches_only_a_mod_that_takes_them() {
    let _home = HomeSandbox::new();
    let a = [file(ID_A, PATH_A)];
    for (caps, reports) in [
        (&[][..], false),
        (&[][..], true),
        (&["prompt_files"][..], false),
    ] {
        let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
        start(&hub, 100, SESSION, caps, reports);
        assert!(
            matches!(
                hub.deliver_prompt(SESSION, "look", &a),
                PromptDelivery::FilesUnsupported
            ),
            "caps {caps:?} reports {reports}"
        );
        let inner = hub.inner.lock().unwrap();
        let live = &inner.instances[&100];
        assert!(live.commands.is_empty(), "caps {caps:?} reports {reports}");
        drop(inner);
        let answer = hub.poll_announced(
            100,
            SESSION,
            Duration::ZERO,
            Announced {
                prompt_reports: reports,
                caps: TAKES_FILES.iter().copied().collect(),
                load: Some(1),
                turns: None,
            },
        );
        assert_eq!(
            listed_set(&answer.body),
            BTreeSet::new(),
            "caps {caps:?} reports {reports}"
        );
        assert!(
            matches!(
                hub.deliver_prompt(SESSION, "look", &[]),
                PromptDelivery::Queued { .. }
            ),
            "a plain prompt still goes: caps {caps:?} reports {reports}"
        );
    }

    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    queued(hub.deliver_prompt(SESSION, "look", &a));
    assert!(matches!(
        hub.deliver_prompt("s-none", "look", &a),
        PromptDelivery::NoMod
    ));

    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1")), (200, instance(SESSION, "2"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert!(matches!(
        hub.deliver_prompt(SESSION, "look", &a),
        PromptDelivery::Ambiguous
    ));
}

/// The model reads the text, then one `Attached file:` line per file in the
/// order sent, and the command names the same paths in that order. A text
/// JavaScript's `trim()` empties leaves the lines alone (U+FEFF is JavaScript
/// whitespace, U+0085 is not); a text Claude Code reads as a command is
/// refused with or without files.
#[test]
fn the_model_reads_the_text_then_a_line_per_file_in_the_order_sent() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let sent = [file(ID_B, PATH_B), file(ID_A, PATH_A)];
    let lines = format!("Attached file: {PATH_B}\nAttached file: {PATH_A}");
    for (text, read) in [
        ("compare these", format!("compare these\n\n{lines}")),
        ("", lines.clone()),
        ("  \n\t", lines.clone()),
        ("\u{FEFF}", lines.clone()),
        ("\u{85}", format!("\u{85}\n\n{lines}")),
    ] {
        let id = queued(hub.deliver_prompt(SESSION, text, &sent));
        assert_eq!(
            poll(&hub, 100, SESSION, 1, TAKES_FILES)["commands"],
            json!([{"kind": "prompt", "text": read, "prompt": id, "files": [PATH_B, PATH_A]}]),
            "{text:?}"
        );
    }
    for text in ["/compact", "  /model"] {
        assert!(
            matches!(
                hub.deliver_prompt(SESSION, text, &sent),
                PromptDelivery::Refused(PromptRefusal::Command)
            ),
            "{text:?}"
        );
    }
    assert_eq!(
        poll(&hub, 100, SESSION, 1, TAKES_FILES)["commands"],
        json!([]),
        "a refused text queues nothing"
    );
}

/// A prompt's files are listed from the poll answer that carries its command
/// on, and stay once it was delivered or may have been (`unknown`), however
/// many prompts settle after it. A drop for good (`file_not_found`,
/// `refused`, `removed`) takes them out unless another prompt still queued
/// carries them; the drop's frame names `file_not_found`.
#[test]
fn a_prompts_files_are_listed_from_its_queueing_until_it_drops_for_good() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let frames = hub.subscribe();
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::new()
    );

    let gone = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(gone));
    assert_eq!(listed_set(&answer), BTreeSet::from([PATH_A.to_string()]));
    report(&hub, 100, 2, &gone, "dropped", Some("file_not_found"));
    let mut dropped = None;
    while let Some((kind, data)) = frames.recv_timeout(Duration::from_secs(5)) {
        if kind == "session.prompt" && data["state"] == json!("dropped") {
            dropped = Some(data);
            break;
        }
    }
    assert_eq!(
        dropped,
        Some(
            json!({"session": SESSION, "prompt": gone, "state": "dropped", "reason": "file_not_found"})
        )
    );
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::new()
    );

    let kept = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    report(&hub, 100, 3, &kept, "delivered", None);
    let mut seq = 4;
    for _ in 0..=KEPT_PROMPT_OUTCOMES {
        let plain = queued(hub.deliver_prompt(SESSION, "next", &[]));
        report(&hub, 100, seq, &plain, "delivered", None);
        seq += 1;
    }
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()]),
        "a delivered prompt's file outlives its outcome's eviction"
    );

    for reason in ["refused", "removed"] {
        let lost = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_B, PATH_B)]));
        report(&hub, 100, seq, &lost, "dropped", Some(reason));
        seq += 1;
        assert_eq!(
            listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
            BTreeSet::from([PATH_A.to_string()]),
            "{reason}"
        );
    }
    let maybe = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_B, PATH_B)]));
    report(&hub, 100, seq, &maybe, "dropped", Some("unknown"));
    seq += 1;
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string(), PATH_B.to_string()])
    );

    let first = queued(hub.deliver_prompt(SESSION, "one", &[file(ID_C, PATH_C)]));
    let second = queued(hub.deliver_prompt(SESSION, "two", &[file(ID_C, PATH_C)]));
    report(&hub, 100, seq, &first, "dropped", Some("refused"));
    seq += 1;
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_C.to_string(), PATH_A.to_string(), PATH_B.to_string()]),
        "the second prompt still carries it"
    );
    report(&hub, 100, seq, &second, "dropped", Some("removed"));
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string(), PATH_B.to_string()])
    );
}

/// Only an answer that speaks for the instance's current load of a mod
/// declaring `prompt_files` carries `files`: a fresh load gets the list back
/// on its first poll, an older load's poll and a poll declaring no such
/// capability carry no key, and a parked poll that runs out lists them while
/// one a newer poll replaced does not.
#[test]
fn only_an_answer_to_the_current_load_of_a_mod_taking_files_lists_them() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &id, "delivered", None);

    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 3, "kind": "start", "cwd": "/w", "interactive": true, "prompt_reports": true, "caps": ["prompt_files"], "load": 2}),
    );
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        poll(&hub, 100, SESSION, 2, TAKES_FILES),
        json!({"remote": false, "commands": [], "files": [PATH_A]})
    );
    assert_eq!(
        poll(&hub, 100, SESSION, 1, TAKES_FILES),
        json!({"remote": false, "commands": []}),
        "an older load's poll"
    );
    assert_eq!(
        poll(&hub, 100, SESSION, 3, &[]),
        json!({"remote": false, "commands": []}),
        "a load that does not take files"
    );
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 4, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );

    let announced = || Announced {
        prompt_reports: true,
        caps: TAKES_FILES.iter().copied().collect(),
        load: Some(4),
        turns: None,
    };
    let out = hub.poll_announced(100, SESSION, Duration::from_millis(50), announced());
    assert_eq!(
        out.body,
        json!({"remote": false, "commands": [], "files": [PATH_A]}),
        "a parked poll that ran out"
    );

    let epoch = hub.inner.lock().unwrap().instances[&100].poll_epoch;
    let parked = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            hub.poll_announced(100, SESSION, Duration::from_secs(10), announced())
                .body
        })
    };
    assert!(hub.wait_until_parked(100, epoch + 1, Duration::from_secs(5)));
    let newer = hub.poll_announced(100, SESSION, Duration::from_millis(50), announced());
    assert_eq!(
        parked.join().unwrap(),
        json!({"remote": false, "commands": []}),
        "a parked poll a newer one replaced"
    );
    assert_eq!(
        listed_set(&newer.body),
        BTreeSet::from([PATH_A.to_string()])
    );
}

/// A module load that has had no list of its conversation's files answers
/// its first poll at once with it, files or none, instead of parking through
/// the poll wait, so a reloaded mod or a restarted daemon arms or clears its
/// list before the model's next Read; the load's next poll parks.
#[test]
fn a_fresh_load_gets_its_files_on_its_first_poll_without_parking() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1")), (200, instance("s-two", "2"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    start(&hub, 200, "s-two", &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &id, "delivered", None);
    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 3, "kind": "start", "cwd": "/w", "interactive": true, "prompt_reports": true, "caps": ["prompt_files"], "load": 2}),
    );
    assert_eq!(status, 200, "{answer}");
    let timed = |pid: u32, session: &str, load: u64, wait: Duration| {
        let announced = Announced {
            prompt_reports: true,
            caps: TAKES_FILES.iter().copied().collect(),
            load: Some(load),
            turns: None,
        };
        let at = std::time::Instant::now();
        let body = hub.poll_announced(pid, session, wait, announced).body;
        (body, at.elapsed())
    };

    let (body, took) = timed(100, SESSION, 2, Duration::from_secs(5));
    assert_eq!(
        body,
        json!({"remote": false, "commands": [], "files": [PATH_A]})
    );
    assert!(
        took < Duration::from_secs(2),
        "the first poll parked {took:?}"
    );
    let (body, took) = timed(100, SESSION, 2, Duration::from_millis(300));
    assert_eq!(
        body,
        json!({"remote": false, "commands": [], "files": [PATH_A]})
    );
    assert!(
        took >= Duration::from_millis(300),
        "the next poll answered at {took:?}"
    );
    let (body, took) = timed(200, "s-two", 1, Duration::from_secs(5));
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took < Duration::from_secs(2),
        "a fresh load with nothing to list parked {took:?}"
    );
    let (body, took) = timed(200, "s-two", 1, Duration::from_millis(300));
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took >= Duration::from_millis(300),
        "the next poll answered at {took:?}"
    );
}

/// A silence close keeps the files beside the prompts, and the same process
/// on the same session gets them back on its next poll; a session the files
/// were never sent into lists none.
#[test]
fn a_silence_close_keeps_the_files_for_the_same_conversation() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1")), (200, instance("s-two", "2"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    start(&hub, 200, "s-two", &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    report(&hub, 100, 2, &id, "delivered", None);
    assert_eq!(
        listed_set(&poll(&hub, 200, "s-two", 1, TAKES_FILES)),
        BTreeSet::new()
    );

    hub.advance_clock(SILENCE_LIMIT + Duration::from_secs(1));
    hub.sweep();
    assert!(!hub.inner.lock().unwrap().instances.contains_key(&100));
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );
}

/// The prune forgets the files of the named session's grants that the store
/// no longer holds, and nothing else: a file still held, and another
/// session's grant of the very file, stay.
#[test]
fn a_prune_forgets_only_what_the_store_let_go_on_that_session() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1")), (200, instance("s-two", "2"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    start(&hub, 200, "s-two", &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    report(&hub, 100, 2, &id, "delivered", None);
    queued(hub.deliver_prompt(SESSION, "look", &[file(ID_B, PATH_B)]));
    queued(hub.deliver_prompt("s-two", "look", &[file(ID_A, PATH_A)]));

    let asked = Mutex::new(Vec::new());
    hub.prune_grants(SESSION, |file| {
        asked.lock().unwrap().push(file.to_string());
        file != ID_A
    });
    let mut asked = asked.into_inner().unwrap();
    asked.sort();
    assert_eq!(asked, [ID_A, ID_B]);
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_B.to_string()])
    );
    assert_eq!(
        listed_set(&poll(&hub, 200, "s-two", 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );
}

/// The grant follows the conversation's session id across instances: a
/// conversation that moves to another instance under its id, in one process
/// or a new one, gets its files back on its first poll, while another
/// conversation gets none and two live instances on the id both list them.
#[test]
fn the_grant_follows_the_conversation_across_instances_with_its_id() {
    let _home = HomeSandbox::new();
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &id, "delivered", None);
    let only_a = BTreeSet::from([PATH_A.to_string()]);

    // `/resume` away: the process goes on under another session id.
    table.lock().unwrap().insert(100, instance("s-other", "1"));
    start(&hub, 100, "s-other", &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 100, "s-other", 1, TAKES_FILES)),
        BTreeSet::new(),
        "another conversation gets none"
    );

    // `/resume` back: the same conversation in the same process.
    table.lock().unwrap().insert(100, instance(SESSION, "1"));
    start(&hub, 100, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        only_a,
        "back in the same process"
    );

    // The same session id resumed in a new process.
    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        only_a,
        "a new process on the same id"
    );
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        only_a,
        "two live instances on the id"
    );

    // A fork, or the id after a `/clear`: a new conversation.
    table.lock().unwrap().insert(300, instance("s-fork", "3"));
    start(&hub, 300, "s-fork", &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 300, "s-fork", 1, TAKES_FILES)),
        BTreeSet::new(),
        "a fork gets none"
    );
}

/// A prompt queued on an instance that ends drops `session_end`: one a poll
/// already handed to the mod keeps its files granted as possibly read, while
/// one no poll handed leaves its files out. A later instance on the same id
/// lists the files the conversation may still read.
#[test]
fn a_prompt_dropped_with_its_session_leaves_the_list() {
    let _home = HomeSandbox::new();
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let delivered = queued(hub.deliver_prompt(SESSION, "one", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &delivered, "delivered", None);
    // A prompt a poll handed to the mod, its delivered report lost.
    let handed = queued(hub.deliver_prompt(SESSION, "two", &[file(ID_C, PATH_C)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(handed));
    // A prompt queued with its command still undrained.
    let _undrained = queued(hub.deliver_prompt(SESSION, "three", &[file(ID_B, PATH_B)]));
    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 3, "kind": "end"}),
    );
    assert_eq!(status, 200, "{answer}");
    assert!(!hub.inner.lock().unwrap().instances.contains_key(&100));

    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string(), PATH_C.to_string()]),
        "the delivered and handed files stay, the undrained prompt's leaves"
    );
}

/// An answer to a parked poll is owed to the current load right away: a
/// prompt dropped for good and a file the store let go each wake a parked
/// poll with the new list, never after its wait.
#[test]
fn a_list_change_wakes_a_parked_poll_before_its_wait() {
    let _home = HomeSandbox::new();
    let announced = || Announced {
        prompt_reports: true,
        caps: TAKES_FILES.iter().copied().collect(),
        load: Some(1),
        turns: None,
    };
    let park = |hub: &Arc<Hub>| {
        let epoch = hub.inner.lock().unwrap().instances[&100].poll_epoch;
        let clone = Arc::clone(hub);
        let parked = std::thread::spawn(move || {
            let at = std::time::Instant::now();
            let body = clone
                .poll_announced(100, SESSION, Duration::from_secs(5), announced())
                .body;
            (body, at.elapsed())
        });
        assert!(hub.wait_until_parked(100, epoch + 1, Duration::from_secs(5)));
        parked
    };

    // A prompt dropped for good: the parked poll wakes with the list emptied.
    for reason in ["refused", "removed", "file_not_found"] {
        let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
        start(&hub, 100, SESSION, &["prompt_files"], true);
        let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
        assert_eq!(
            listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
            BTreeSet::from([PATH_A.to_string()])
        );
        let parked = park(&hub);
        report(&hub, 100, 2, &id, "dropped", Some(reason));
        let (body, took) = parked.join().unwrap();
        assert_eq!(
            body,
            json!({"remote": false, "commands": [], "files": []}),
            "{reason}"
        );
        assert!(
            took < Duration::from_secs(2),
            "{reason}: the parked poll answered after {took:?}"
        );
    }

    // A file the store let go: the parked poll wakes with the rest.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A), file(ID_B, PATH_B)]));
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string(), PATH_B.to_string()])
    );
    report(&hub, 100, 2, &id, "delivered", None);
    let parked = park(&hub);
    hub.prune_grants(SESSION, |file| file != ID_A);
    let (body, took) = parked.join().unwrap();
    assert_eq!(listed_set(&body), BTreeSet::from([PATH_B.to_string()]));
    assert_eq!(body["commands"], json!([]));
    assert!(
        took < Duration::from_secs(2),
        "the parked poll answered after {took:?}"
    );
}

/// A fresh module load's first answer carries the list alone. When its write
/// fails the mod never gets it, so the load's next poll answers with the list
/// at once instead of parking through the wait.
#[test]
fn a_list_answer_whose_write_failed_is_sent_again_without_parking() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let _home = HomeSandbox::new();
    let pid = std::process::id();
    let (_t, hub) = hub_over(&[(pid, instance(SESSION, "1"))]);
    start(&hub, pid, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    assert_eq!(
        listed_set(&poll(&hub, pid, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );
    report(&hub, pid, 2, &id, "delivered", None);
    let (status, answer) = event(
        &hub,
        pid,
        &json!({"session": SESSION, "seq": 3, "kind": "start", "cwd": "/w", "interactive": true, "prompt_reports": true, "caps": ["prompt_files"], "load": 2}),
    );
    assert_eq!(status, 200, "{answer}");
    let (mut a, b) = UnixStream::pair().expect("pair");
    a.write_all(
        format!(
            "GET /poll?session={SESSION}&prompt_reports=1&caps=prompt_files&load=2 HTTP/1.1\r\nHost: x\r\n\r\n"
        )
        .as_bytes(),
    )
    .expect("write request");
    drop(a);
    let events = AtomicUsize::new(0);
    let parked = AtomicUsize::new(0);
    let Some(stream) = claim_event(b, &events, Limits::default()) else {
        panic!("the event budget admits one poll");
    };
    let event = Slot(&events);
    serve(stream, &hub, event, &parked, Limits::default());

    let announced = Announced {
        prompt_reports: true,
        caps: TAKES_FILES.iter().copied().collect(),
        load: Some(2),
        turns: None,
    };
    let at = std::time::Instant::now();
    let out = hub.poll_announced(pid, SESSION, Duration::from_secs(5), announced);
    let took = at.elapsed();
    assert_eq!(listed_set(&out.body), BTreeSet::from([PATH_A.to_string()]));
    assert!(
        took < Duration::from_secs(2),
        "the next poll parked {took:?}"
    );
}

fn announced_taking_files(load: u64) -> Announced {
    Announced {
        prompt_reports: true,
        caps: TAKES_FILES.iter().copied().collect(),
        load: Some(load),
        turns: None,
    }
}

/// Run one poll up to its before-park seam, call `land` in that window,
/// release the poll, and return its answer and how long the poll took.
fn poll_through_window(hub: &Arc<Hub>, land: impl FnOnce(&Arc<Hub>)) -> (Value, Duration) {
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    hub.arm_before_park(reached_tx, release_rx);
    let clone = Arc::clone(hub);
    let parked = std::thread::spawn(move || {
        let at = std::time::Instant::now();
        let body = clone
            .poll_announced(
                100,
                SESSION,
                Duration::from_secs(2),
                announced_taking_files(1),
            )
            .body;
        (body, at.elapsed())
    });
    reached_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the poll reached the window before its park");
    land(hub);
    release_tx.send(()).expect("release the poll");
    parked.join().expect("the poll thread")
}

/// A list change or a queued command landing in the window between a poll's
/// first look and its park reaches the mod at once instead of waiting out the
/// wait: a queued command, a prompt carrying a file, a prompt dropped for
/// good, a pruned file and a swept file. A spurious wake still waits out the
/// wait.
#[test]
fn a_list_change_or_command_landing_before_a_polls_park_reaches_it_at_once() {
    let _home = HomeSandbox::new();

    // A command queued in the window.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    let (body, took) = poll_through_window(&hub, |hub| {
        assert!(matches!(
            hub.deliver(SESSION, json!({"kind": "interrupt"})),
            ModDelivery::Delivered
        ));
    });
    assert_eq!(
        body,
        json!({"remote": false, "commands": [{"kind": "interrupt"}], "files": []})
    );
    assert!(
        took < Duration::from_secs(1),
        "the command waited out the poll: {took:?}"
    );

    // A prompt carrying a file queued in the window.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    let (body, took) = poll_through_window(&hub, |hub| {
        let _prompt = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    });
    assert_eq!(listed_set(&body), BTreeSet::from([PATH_A.to_string()]));
    assert_eq!(body["commands"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        body["commands"][0]["text"],
        json!(format!("look\n\nAttached file: {PATH_A}"))
    );
    assert!(
        took < Duration::from_secs(1),
        "the queued prompt waited out the poll: {took:?}"
    );

    // A prompt dropped for good in the window.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let pending = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let listed = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(listed_set(&listed), BTreeSet::from([PATH_A.to_string()]));
    let (body, took) = poll_through_window(&hub, |hub| {
        report(hub, 100, 2, &pending, "dropped", Some("refused"));
    });
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took < Duration::from_secs(1),
        "the dropped prompt waited out the poll: {took:?}"
    );

    // A pruned file in the window.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let pending = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &pending, "delivered", None);
    let (body, took) = poll_through_window(&hub, |hub| {
        hub.prune_grants(SESSION, |_| false);
    });
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took < Duration::from_secs(1),
        "the pruned file waited out the poll: {took:?}"
    );

    // A file the sweep let go in the window.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let pending = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    report(&hub, 100, 2, &pending, "delivered", None);
    let (body, took) = poll_through_window(&hub, |hub| {
        hub.forget_store_files(&BTreeSet::from([ID_A.to_string()]));
    });
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took < Duration::from_secs(1),
        "the swept file waited out the poll: {took:?}"
    );

    // A spurious wake still waits out the poll's wait.
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let at = std::time::Instant::now();
    hub.arm_before_park(reached_tx, release_rx);
    let clone = Arc::clone(&hub);
    let parked = std::thread::spawn(move || {
        clone
            .poll_announced(
                100,
                SESSION,
                Duration::from_millis(400),
                announced_taking_files(1),
            )
            .body
    });
    reached_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the poll reached the window before its park");
    release_tx.send(()).expect("release the poll");
    assert!(hub.wait_until_parked(100, 1, Duration::from_secs(5)));
    hub.changed.notify_all();
    let body = parked.join().expect("the poll thread");
    let took = at.elapsed();
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took >= Duration::from_millis(300),
        "a spurious wake ended the poll early at {took:?}"
    );
}

/// A prompt a poll handed to the mod keeps its files granted when the
/// instance ends before any outcome lands: its delivered report was lost and
/// the pid's record moved first, so the report answers 403 session_mismatch
/// and the next revalidation closes the instance. A resumed instance on the
/// same session id lists the file back.
#[test]
fn a_handed_prompts_files_survive_a_lost_report_and_a_moved_record() {
    let _home = HomeSandbox::new();
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(id));

    table.lock().unwrap().insert(100, instance("s-other", "1"));
    let (status, refused) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 2, "kind": "prompt", "prompt": id, "state": "delivered"}),
    );
    assert_eq!(
        (status, refused),
        (403, json!({"error": "session_mismatch"}))
    );

    hub.snapshot();
    assert!(!hub.inner.lock().unwrap().instances.contains_key(&100));

    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()]),
        "a handed prompt counts as possibly read"
    );
}

/// Two live instances share one conversation id: when one ends, the prompt a
/// poll handed it keeps its file granted to the id while an undrained prompt
/// of the same instance leaves its own out. The other instance lists only the
/// handed file.
#[test]
fn two_live_instances_on_one_id_keep_a_handed_prompts_files_when_one_ends() {
    let _home = HomeSandbox::new();
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let handed = queued(hub.deliver_prompt(SESSION, "one", &[file(ID_A, PATH_A)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(handed));
    let _undrained = queued(hub.deliver_prompt(SESSION, "two", &[file(ID_B, PATH_B)]));

    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 2, "kind": "end"}),
    );
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()]),
        "the handed file stays, the undrained prompt's leaves"
    );
}

/// A silence close keeps a handed prompt in its kept set with its handed
/// mark: restored to the same process and conversation, its file is listed
/// back, and when that instance later ends the file stays granted. A kept
/// prompt dropped for another process also keeps its file.
#[test]
fn a_silence_close_keeps_a_handed_prompts_files_through_its_kept_restore() {
    let _home = HomeSandbox::new();

    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(id));
    hub.advance_clock(SILENCE_LIMIT + Duration::from_secs(1));
    hub.sweep();
    assert!(!hub.inner.lock().unwrap().instances.contains_key(&100));
    assert!(hub.inner.lock().unwrap().kept.contains_key(&100));

    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()]),
        "restored on the same process and conversation"
    );
    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 2, "kind": "end"}),
    );
    assert_eq!(status, 200, "{answer}");
    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );

    // Kept for another process, then dropped `session_end`.
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let answer = poll(&hub, 100, SESSION, 1, TAKES_FILES);
    assert_eq!(answer["commands"][0]["prompt"], json!(id));
    hub.advance_clock(SILENCE_LIMIT + Duration::from_secs(1));
    hub.sweep();
    table.lock().unwrap().insert(100, instance(SESSION, "2"));
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()]),
        "a kept prompt dropped for another process counts as possibly read"
    );
}

/// A poll whose answer write failed puts the prompt's command back undrained,
/// so if the instance ends before another poll hands it over the prompt
/// leaves its files out: no poll handed it to the mod.
#[test]
fn a_prompt_a_failed_poll_write_requeued_leaves_its_files_when_undrained() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let _home = HomeSandbox::new();
    let pid = std::process::id();
    let (table, hub) = hub_over(&[(pid, instance(SESSION, "1"))]);
    start(&hub, pid, SESSION, &["prompt_files"], true);
    let id = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));
    let (mut a, b) = UnixStream::pair().expect("pair");
    a.write_all(
        format!(
            "GET /poll?session={SESSION}&prompt_reports=1&caps=prompt_files&load=1 HTTP/1.1\r\nHost: x\r\n\r\n"
        )
        .as_bytes(),
    )
    .expect("write request");
    drop(a);
    let events = AtomicUsize::new(0);
    let parked = AtomicUsize::new(0);
    let Some(stream) = claim_event(b, &events, Limits::default()) else {
        panic!("the event budget admits one poll");
    };
    let slot = Slot(&events);
    serve(stream, &hub, slot, &parked, Limits::default());
    {
        let inner = hub.inner.lock().unwrap();
        let live = &inner.instances[&pid];
        assert_eq!(
            live.commands.len(),
            1,
            "the failed write put the prompt back"
        );
        assert_eq!(live.commands[0]["prompt"], json!(id));
    }

    let (status, answer) = event(
        &hub,
        pid,
        &json!({"session": SESSION, "seq": 2, "kind": "end"}),
    );
    assert_eq!(status, 200, "{answer}");
    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    assert_eq!(
        listed_set(&poll(&hub, 200, SESSION, 1, TAKES_FILES)),
        BTreeSet::new(),
        "a requeued prompt was never handed to the mod"
    );
}

/// One instance's `end` dropping an undrained prompt under a conversation id
/// changes the list a second live instance on that id lists, and wakes its
/// parked poll before the wait for the emptied list.
#[test]
fn a_session_end_drop_on_one_instance_wakes_another_instance_parked_on_the_id() {
    let _home = HomeSandbox::new();
    let (table, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let _pending = queued(hub.deliver_prompt(SESSION, "look", &[file(ID_A, PATH_A)]));

    // The first process goes silent with the prompt still queued: its kept
    // set holds the undrained prompt, and its file waits in the conversation.
    hub.advance_clock(SILENCE_LIMIT + Duration::from_secs(1));
    hub.sweep();
    assert!(hub.inner.lock().unwrap().kept.contains_key(&100));

    table.lock().unwrap().insert(200, instance(SESSION, "2"));
    start(&hub, 200, SESSION, &["prompt_files"], true);
    let listed = poll(&hub, 200, SESSION, 1, TAKES_FILES);
    assert_eq!(listed_set(&listed), BTreeSet::from([PATH_A.to_string()]));

    let epoch = hub.inner.lock().unwrap().instances[&200].poll_epoch;
    let parked = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let at = std::time::Instant::now();
            let body = hub
                .poll_announced(
                    200,
                    SESSION,
                    Duration::from_secs(5),
                    announced_taking_files(1),
                )
                .body;
            (body, at.elapsed())
        })
    };
    assert!(hub.wait_until_parked(200, epoch + 1, Duration::from_secs(5)));

    let (status, answer) = event(
        &hub,
        100,
        &json!({"session": SESSION, "seq": 2, "kind": "end"}),
    );
    assert_eq!(status, 200, "{answer}");
    let (body, took) = parked.join().unwrap();
    assert_eq!(body, json!({"remote": false, "commands": [], "files": []}));
    assert!(
        took < Duration::from_secs(2),
        "the parked poll answered after {took:?}"
    );
}

/// A conversation whose last file leaves holds no grant entry, and the next
/// prompt that grants a file gets a fresh epoch, so a load that listed the
/// old list is owed the new one.
#[test]
fn an_empty_conversations_grants_leave_no_entry_and_a_new_list_never_reuses_an_epoch() {
    let _home = HomeSandbox::new();
    let (_t, hub) = hub_over(&[(100, instance(SESSION, "1"))]);
    start(&hub, 100, SESSION, &["prompt_files"], true);
    let first = queued(hub.deliver_prompt(SESSION, "one", &[file(ID_A, PATH_A)]));
    assert_eq!(
        listed_set(&poll(&hub, 100, SESSION, 1, TAKES_FILES)),
        BTreeSet::from([PATH_A.to_string()])
    );
    let before = hub.inner.lock().unwrap().grants.epoch(SESSION);
    report(&hub, 100, 2, &first, "dropped", Some("refused"));
    assert!(
        hub.inner.lock().unwrap().grants.is_empty(),
        "an empty conversation leaves no grant entry"
    );

    let _second = queued(hub.deliver_prompt(SESSION, "two", &[file(ID_A, PATH_A)]));
    {
        let inner = hub.inner.lock().unwrap();
        assert_ne!(
            inner.grants.epoch(SESSION),
            before,
            "a recreated list never reuses an epoch"
        );
        assert!(
            owes_files(&inner.instances[&100], &inner.grants),
            "a load that listed the old list is owed the new one"
        );
    }
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    hub.prune_grants(SESSION, |_| false);
    assert!(
        hub.inner.lock().unwrap().grants.is_empty(),
        "a pruned conversation leaves no grant entry"
    );

    let _third = queued(hub.deliver_prompt(SESSION, "three", &[file(ID_B, PATH_B)]));
    poll(&hub, 100, SESSION, 1, TAKES_FILES);
    hub.forget_store_files(&BTreeSet::from([ID_B.to_string()]));
    assert!(
        hub.inner.lock().unwrap().grants.is_empty(),
        "a swept conversation leaves no grant entry"
    );
}
