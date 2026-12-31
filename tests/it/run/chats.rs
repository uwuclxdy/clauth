//! The chats of Claude Code, as the engine reads them and answers about them.
//!
//! `tests/chats/*.jsonl` is what Claude Code 2.1.358 wrote, with other ids and words; `odd.jsonl` is
//! made up. The items beside each file are written by hand, one a line: place, revision, type, id,
//! turn, time, and the fields of its own. `#c` is the id with this number, `@` the session, `^` its
//! parent; `in` and `out` are what stands behind a ref, `raw` is the number of a line.

use std::{
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use hyper::Method;
use serde_json::{Value, json};

use super::{Host, PATIENCE, Person};
use clauth::client;

const CHAT: &str = "00000001-0000-4000-8000-000000000001";

fn recorded(name: &str) -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/chats");
    fs::read_to_string(folder.join(name)).unwrap()
}

/// The items that stand beside a recorded chat, as the engine gives them for this session.
fn written_by_hand(name: &str, session: &str) -> Vec<Value> {
    let lines = recorded(&format!("{name}.jsonl"));
    let lines: Vec<&str> = lines.lines().collect();
    let parent = session.split_once('.').map(|(parent, _)| parent);
    let id = |short: &Value| {
        let Some(short) = short.as_str().and_then(|id| id.strip_prefix('#')) else {
            return short.clone();
        };
        let (number, what) = short
            .split_once('.')
            .map_or((short, None), |(number, what)| (number, Some(what)));
        let number = u64::from_str_radix(number, 16).unwrap();
        let mut id = format!("{number:08x}-0000-4000-8000-{number:012x}");
        if let Some(what) = what {
            write!(id, ".{what}").unwrap();
        }
        json!(id)
    };
    let items = recorded(&format!("{name}.items.jsonl"));
    let items = items.lines().map(|line| {
        let line: Vec<Value> = serde_json::from_str(line).unwrap();
        let [place, rev, kind, own, turn, at, fields] = &line[..] else {
            panic!("seven parts: {line:?}")
        };
        let mut item = fields.clone();
        let place_of = |part: &str| json!(format!("chat:{session}:{place}:{part}"));
        let behind = |part: &str, text: &str, bytes: Option<Value>, media: &str| {
            json!({
                "ref": place_of(part), "bytes": bytes.unwrap_or_else(|| json!(text.len())), "media": media,
                "preview": text.chars().take(400).collect::<String>(),
            })
        };
        let parts = item.as_object_mut().unwrap();
        let (bytes, in_bytes) = (parts.remove("bytes"), parts.remove("in_bytes"));
        if let Some(text) = parts.remove("in") {
            let input = behind("input", text.as_str().unwrap(), in_bytes, "application/json");
            parts.insert("input".to_owned(), input);
        }
        if let Some(text) = parts.remove("out") {
            let text = text.as_str().unwrap();
            let preview = text.trim().chars().take(400).collect::<String>();
            parts.insert("preview".to_owned(), json!(preview));
            parts.insert("output".to_owned(), behind("output", text, bytes, "text/plain"));
        }
        if let Some(number) = parts.get("raw").and_then(Value::as_u64) {
            let line = lines[usize::try_from(number).unwrap() - 1];
            parts.insert("raw".to_owned(), behind("raw", line, None, "application/json"));
        }
        for (name, value) in [
            ("place", place.clone()),
            ("rev", rev.clone()),
            ("type", kind.clone()),
            ("id", id(own)),
            ("turn", id(turn)),
            ("at", json!(format!("2026-12-30T{}Z", at.as_str().unwrap()))),
            ("session", json!(session)),
        ] {
            parts.insert(name.to_owned(), value);
        }
        if let Some(child) = item["child"].as_str() {
            item["child"] = json!(child.replace('@', session));
        }
        if item["by"]["id"] == "^" {
            item["by"]["id"] = json!(parent);
        }
        item
    });
    items.collect()
}

impl Person {
    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        let client = self.client();
        client::run(async {
            let mut answer = client
                .open(Method::GET, &format!("/v1{path}"), None)
                .await
                .unwrap();
            let bytes = answer.rest().await.unwrap();
            (answer.status().as_u16(), bytes)
        })
        .unwrap()
    }

    fn json(&self, path: &str) -> Value {
        let (status, bytes) = self.get(path);
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "status": status }))
    }

    /// Every item of a chat, by its pages from the newest to the oldest.
    fn items(&self, chat: &str) -> Vec<Value> {
        let mut items = Vec::new();
        let mut path = format!("/sessions/{chat}/items");
        loop {
            let page = self.json(&path);
            let mut older = page["items"].as_array().cloned().unwrap_or_default();
            older.append(&mut items);
            items = older;
            let Some(before) = page["older"].as_str() else {
                return items;
            };
            path = format!("/sessions/{chat}/items?before={before}");
        }
    }

    /// Every item on the topic of a chat, as somebody gets them who begins to look now.
    fn topic(&self, chat: &str) -> Vec<Value> {
        let client = self.client();
        let frames = client::run(async {
            let path = format!("/v1/stream?topics=chat:{chat}");
            let mut stream = client.open(Method::GET, &path, None).await.unwrap();
            let mut frames = String::new();
            while !frames.contains("\"op\":\"ready\"") {
                let part = stream.next().await.unwrap().expect("the stream goes on");
                frames.push_str(std::str::from_utf8(&part).unwrap());
            }
            frames
        });
        let frames = frames.unwrap();
        let frames = frames.lines().filter_map(|line| line.strip_prefix("data:"));
        let frames = frames.map(|frame| serde_json::from_str::<Value>(frame).unwrap());
        let items = frames.filter(|frame| frame["kind"] == "item");
        let mut items: Vec<Value> = items.map(|mut frame| frame["is"].take()).collect();
        items.sort_by_key(|item| item["place"].as_u64());
        items
    }

    /// Waits until this comes to what is wanted.
    fn comes_to<T: PartialEq + std::fmt::Debug>(&self, look: impl Fn() -> T, want: &T) {
        let client = self.client();
        let until = client.after(PATIENCE);
        loop {
            let is = look();
            if is == *want {
                return;
            }
            if client.clock().boot() > until {
                let (is, want) = (format!("{is:#?}"), format!("{want:#?}"));
                let first = is
                    .lines()
                    .zip(want.lines())
                    .position(|(is, want)| is != want);
                let near = |text: &str| -> Vec<String> {
                    let from = first.unwrap_or_default().saturating_sub(12);
                    text.lines()
                        .skip(from)
                        .take(20)
                        .map(ToOwned::to_owned)
                        .collect()
                };
                panic!("is {:#?}\nwanted {:#?}", near(&is), near(&want));
            }
            let pause = client.clock().pass(Duration::from_millis(20));
            client::run(pause).unwrap();
        }
    }

    fn put(&self, path: &str, bytes: &str) -> PathBuf {
        let file = self.0.join(".claude/projects").join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, bytes).unwrap();
        file
    }
}

/// Protects what a chat says: every kind of line that Claude Code writes becomes the item that a
/// person expects, a kind that nobody here knows is shown as it is, and no chat file changes.
#[test]
fn a_recorded_chat_becomes_the_items_beside_it() {
    let person = Person::new("items");
    let helper = format!("{CHAT}.agent-a18eae0b0d9176c82");
    let ids = ["chat", "helper", "fork", "cleared", "denied", "odd"];
    let ids = ids.map(|name| match name {
        "chat" => (name, CHAT.to_owned(), format!("p/{CHAT}.jsonl")),
        "helper" => (
            name,
            helper.clone(),
            format!("p/{CHAT}/subagents/agent-a18eae0b0d9176c82.jsonl"),
        ),
        _ => (name, format!("{name}-1"), format!("p/{name}-1.jsonl")),
    });
    let files = ids.clone().map(|(name, _, path)| {
        let file = person.put(&path, &recorded(&format!("{name}.jsonl")));
        let changed = fs::metadata(&file).unwrap().modified().unwrap();
        (file, name, changed)
    });
    let _host = person.host(&["daemon"]);
    for (name, session, _) in &ids {
        person.comes_to(|| person.items(session), &written_by_hand(name, session));
    }
    for (file, name, changed) in files {
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), changed);
        let is_same = fs::read_to_string(&file).unwrap() == recorded(&format!("{name}.jsonl"));
        assert!(is_same, "{name} was changed");
    }
}

/// The recorded chat several times over, as one that goes on: every id is another one each time.
fn long_chat(times: usize) -> Vec<String> {
    let once = recorded("chat.jsonl");
    let again = |time: usize| {
        let other = once
            .replace("-0000-4000-8000-", &format!("-{time:04}-4000-8000-"))
            .replace("_rec", &format!("_r{time}ec"));
        other.lines().map(ToOwned::to_owned).collect::<Vec<_>>()
    };
    (0..times).flat_map(again).collect()
}

/// Protects a person's history: however a chat is written, moved and cut, and wherever the engine
/// is ended as by `kill -9`, it reads as from one look at the whole.
///
/// It takes some seconds, because every row starts engines and ends them.
#[test]
fn no_line_is_lost_or_read_twice() {
    let lines = long_chat(8);
    let whole = lines.join("\n") + "\n";
    let one_look = |name: &str, bytes: &str, count: usize| {
        let person = Person::new(name);
        person.put("p/long.jsonl", bytes);
        let _host = person.host(&["daemon"]);
        person.comes_to(|| person.items("long").len(), &count);
        let mut card = person.json("/sessions/long");
        card["rev"] = Value::Null;
        (person.items("long"), card)
    };
    // Eight times the 68 items beside the recorded chat; the first model and effort of a later
    // round are another change.
    let (items, card) = one_look("whole", &whole, 8 * 68 + 7 * 2);
    let places: Vec<u64> = items
        .iter()
        .filter_map(|item| item["place"].as_u64())
        .collect();
    assert_eq!(places, (1..=558).collect::<Vec<u64>>());

    let person = Person::new("history");
    let file = person.put("p/long.jsonl", "");
    let mut writing = File::options().append(true).open(&file).unwrap();
    // Parts that end anywhere, also in the middle of a line or of a sign.
    let bytes = whole.as_bytes();
    let mut written = 0;
    // Before the first commit of an engine, behind it, before a later one, and at any moment.
    let points = [
        "chats-writing",
        "chats-written",
        "chats-writing:2",
        "chats-written:2",
    ];
    let rounds = points.map(Some).into_iter().chain([None, None]);
    for (round, point) in rounds.enumerate() {
        let mut args = vec!["daemon"];
        if let Some(point) = point {
            args.splice(..0, ["--end-at", point]);
        }
        let mut host = Host(person.clauth(&args).spawn().unwrap());
        let end = bytes.len() * (round + 1) / 6;
        while written < end {
            let next = (written + 7_919).min(end);
            writing.write_all(&bytes[written..next]).unwrap();
            written = next;
            let clock = person.client();
            client::run(clock.clock().pass(Duration::from_millis(10))).unwrap();
        }
        if point.is_some_and(|point| !point.contains(':')) {
            assert!(!host.0.wait().unwrap().success());
        }
    }
    let is_card = || {
        let mut card = person.json("/sessions/long");
        card["rev"] = Value::Null;
        card
    };
    let host = person.host(&["daemon"]);
    person.comes_to(|| person.items("long"), &items);
    person.comes_to(is_card, &card);

    // A broken line in the middle costs itself alone.
    writing.write_all(b"{\"type\":\"user\",\"uu\nhalf").unwrap();
    // It lies in another folder, and then has a second name.
    let moved = person.put("q/other.jsonl", "");
    let moved = moved.with_file_name("long.jsonl");
    fs::rename(&file, &moved).unwrap();
    fs::hard_link(&moved, moved.with_file_name("second.jsonl")).unwrap();
    writing.write_all(b" a line\n").unwrap();
    let more = lines[4].replace("-0000-4000-", "-9999-4000-");
    writing.write_all(format!("{more}\n").as_bytes()).unwrap();
    person.comes_to(|| person.items("long").len(), &560);
    assert_eq!(person.items("long")[..558], items);
    assert_eq!(person.get("/sessions/second").0, 404);

    // Written anew and shorter, while nobody looks.
    drop(host);
    let short = lines[..107].join("\n") + "\n";
    fs::write(&moved, &short).unwrap();
    let _host = person.host(&["daemon"]);
    person.comes_to(|| person.items("long"), &one_look("short", &short, 68).0);
    // Another file under its name, as long as the one before.
    let other = short.replace("Please greet", "Please count");
    let beside = moved.with_file_name("beside.tmp");
    fs::write(&beside, &other).unwrap();
    fs::rename(&beside, &moved).unwrap();
    person.comes_to(|| person.items("long"), &one_look("other", &other, 68).0);
    // Gone, with its second name.
    fs::remove_file(moved.with_file_name("second.jsonl")).unwrap();
    fs::remove_file(&moved).unwrap();
    person.comes_to(|| person.get("/sessions/long").0, &404);
}

/// Protects a person's history: a chat that lies in two files reads the same whichever of them was
/// read first, and no line of the copy stands twice.
#[test]
fn a_chat_in_two_files_is_one() {
    let lines = long_chat(2);
    let text = |lines: &[String]| lines.join("\n") + "\n";
    let one = Person::new("one-file");
    one.put("p/two.jsonl", &text(&lines[..200]));
    let _host = one.host(&["daemon"]);
    let is_read = || one.json("/sessions/two")["last"]["text"].is_string();
    one.comes_to(is_read, &true);
    let wanted = one.items("two");
    for (name, order) in [("oldest", [0, 1]), ("newest", [1, 0])] {
        let person = Person::new(name);
        // The chat went on in the copy, which was made later.
        let first = person.put("p/two.jsonl", &text(&lines[..107]));
        let clock = person.client();
        client::run(clock.clock().pass(Duration::from_millis(20))).unwrap();
        let files = [first, person.put("q/two.jsonl", &text(&lines[..200]))];
        let aside = |file: &Path| file.with_extension("aside");
        for file in &files {
            fs::rename(file, aside(file)).unwrap();
        }
        let _host = person.host(&["daemon"]);
        for file in order.map(|at| &files[at]) {
            fs::rename(aside(file), file).unwrap();
            person.comes_to(|| person.items("two").is_empty(), &false);
        }
        person.comes_to(|| person.items("two"), &wanted);
    }
}

/// Protects what somebody sees who follows a chat while it is written: the same as whoever reads its
/// pages, every item of which can be reached. The topic goes on from what it had and a page comes out
/// of the file, so nobody would notice that one of them is wrong.
///
/// It takes some seconds, because the engine has to read after every part.
#[test]
fn the_topic_of_a_chat_says_what_its_pages_say() {
    let person = Person::new("topic");
    let lines = long_chat(1);
    let mut parts: Vec<Vec<String>> = lines[1..].chunks(5).map(<[String]>::to_vec).collect();
    let answer = |id: u32, content: &Value| {
        json!({
            "type": "assistant", "uuid": format!("long-{id}"), "timestamp": "2026-12-30T11:00:00.000Z",
            "message": { "id": format!("msg-{id}"), "model": "x", "content": content },
        })
        .to_string()
    };
    // Two parts of one answer in the same instant, then answers that no single page has room for.
    let part = json!([{ "type": "text", "text": "part" }]);
    parts.extend([vec![answer(0, &part)], vec![answer(0, &part)]]);
    let long = json!([{ "type": "text", "text": "word ".repeat(4_000) }]);
    parts.push((1..8).map(|id| answer(id, &long)).collect());
    // A call that nobody waits for any more.
    let call = json!([{ "type": "tool_use", "id": "t1", "name": "Bash" }]);
    let prompt = json!({ "type": "user", "uuid": "next", "message": { "content": "go on" } });
    parts.extend([vec![answer(8, &call)], vec![prompt.to_string()]]);

    let file = person.put("p/t.jsonl", &(lines[0].clone() + "\n"));
    let host = person.host(&["daemon"]);
    person.comes_to(|| person.get("/sessions/t").0, &200);
    let (client, (begun, begins)) = (person.client(), mpsc::channel());
    let follows = thread::spawn(move || {
        let follow = async {
            let path = "/v1/stream?topics=chat:t";
            let mut stream = client.open(Method::GET, path, None).await.unwrap();
            stream.next().await.unwrap();
            begun.send(()).unwrap();
            // Until the engine ends.
            while let Ok(Some(_)) = stream.next().await {}
        };
        client::run(follow).unwrap();
    });
    begins.recv().unwrap();
    for part in parts {
        let before = person.json("/sessions/t")["rev"].clone();
        // Opened and closed for each write, as Claude Code does it: macOS and Windows tell of a
        // change once the file is closed.
        let mut writing = File::options().append(true).open(&file).unwrap();
        writing
            .write_all((part.join("\n") + "\n").as_bytes())
            .unwrap();
        drop(writing);
        person.comes_to(|| person.json("/sessions/t")["rev"] == before, &false);
        let differs = || {
            let (topic, pages) = (person.topic("t"), person.items("t"));
            let newest = pages[pages.len().saturating_sub(40)..].to_vec();
            (topic != newest).then_some((topic, newest))
        };
        person.comes_to(differs, &None);
    }
    // 68 beside the recorded chat; another model, 8 answers, a call and a prompt.
    let items = person.items("t");
    let places: Vec<u64> = items
        .iter()
        .filter_map(|item| item["place"].as_u64())
        .collect();
    assert_eq!(places, (1..=79).collect::<Vec<u64>>());
    drop(host);
    follows.join().unwrap();
}

/// Protects a secret that stands in a chat: no answer about the chat shows it, and clauth keeps it
/// nowhere. The harness's own rows alone are given as they are.
#[test]
fn a_secret_in_a_chat_is_shown_nowhere() {
    let person = Person::new("secret");
    // Joined here, because a scanner takes a whole one in a file for a real one.
    let secret = &["sk", "ant", "api03", "ABCDEFGHIJKLMNOPQRST"].join("-");
    // In the input's own JSON its quotes are escaped.
    let password = "hunter2-rosebud";
    let login = format!("curl -d '{{\"password\":\"{password}\"}}' http://x/login");
    // Beyond the first signs of a text, where only the ref leads.
    let long = format!("{} {secret} the end", "word ".repeat(4_000));
    let line = |id: u32, more: &Value| {
        let mut line = json!({
            "uuid": format!("0000000{id}-0000-4000-8000-000000000000"), "cwd": "/w",
            "timestamp": "2026-12-30T10:00:00.000Z",
        });
        line.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        line.to_string()
    };
    let call = json!([
        { "type": "thinking", "thinking": secret }, { "type": "text", "text": long },
        { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": secret, "description": secret } },
        { "type": "tool_use", "id": "t2", "name": "Write", "input": { "file_path": "/w/a", "content": secret } },
        { "type": "tool_use", "id": "t3", "name": "AskUserQuestion",
          "input": { "questions": [{ "question": secret, "options": [{ "label": secret }] }] } },
        { "type": "tool_use", "id": "t4", "name": "Bash", "input": { "command": login } },
    ]);
    let chat = [
        line(
            1,
            &json!({ "type": "user", "message": { "content": format!("{secret} {long}") } }),
        ),
        line(
            2,
            &json!({ "type": "assistant", "message": { "id": "m", "model": "x", "content": call } }),
        ),
        line(
            3,
            &json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "t1", "content": long },
        ] } }),
        ),
        line(4, &json!({ "type": "ai-title", "aiTitle": secret })),
        line(5, &json!({ "type": secret, "of": secret })),
    ];
    person.put("p/s.jsonl", &(chat.join("\n") + "\n"));
    let host = person.host(&["daemon"]);
    person.comes_to(|| person.items("s").len(), &7);
    let mut shown = Vec::new();
    let mut paths = vec!["/sessions".to_owned(), "/sessions/s".to_owned()];
    paths.push("/sessions/s/items".to_owned());
    let items = person.items("s");
    let fields = items
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|item| item.values());
    let refs: Vec<&str> = fields.filter_map(|field| field["ref"].as_str()).collect();
    // Two texts, two inputs, an output, and a line that nobody knows.
    assert_eq!(refs.len(), 6, "{refs:?}");
    paths.extend(refs.iter().map(|found| format!("/blobs/{found}")));
    for path in paths {
        let (status, bytes) = person.get(&path);
        assert_eq!(status, 200, "{path}");
        shown.push((path, String::from_utf8(bytes).unwrap()));
    }
    let client = person.client();
    let topic = client::run(async {
        let path = "/v1/stream?topics=chat:s";
        let mut stream = client.open(Method::GET, path, None).await.unwrap();
        let mut frames = String::new();
        while !frames.contains("\"ready\"") {
            let part = stream.next().await.unwrap().expect("the stream goes on");
            frames.push_str(std::str::from_utf8(&part).unwrap());
        }
        frames
    });
    let topic = topic.unwrap();
    assert_eq!(topic.matches("\"kind\":\"item\"").count(), 7);
    shown.push(("chat:s".to_owned(), topic));
    for (path, text) in shown {
        assert!(!text.contains(secret), "{path} shows it");
        assert!(!text.contains(password), "{path} shows the password");
        assert!(text.contains("[REDACTED]"), "{path} says nothing of it");
    }
    let rows = person.json("/sessions/s/raw");
    let wanted: Vec<Value> = [0, 1, 2, 4]
        .map(|at| serde_json::from_str(&chat[at]).unwrap())
        .into();
    assert_eq!(rows, json!(wanted));
    drop(host);
    let kept = fs::read(person.home().database()).unwrap();
    let is_kept = kept
        .windows(secret.len())
        .any(|part| part == secret.as_bytes());
    assert!(!is_kept, "the database holds it");
}

/// Protects a person's history: a chat file that cannot be read now is told as not read yet, and
/// the same chat is told of again when it can be read.
#[cfg(unix)]
#[test]
fn a_chat_that_cannot_be_read_is_told_and_comes_back() {
    use std::os::unix::fs::PermissionsExt;
    let person = Person::new("blocked");
    let path = person.put(
        "p/blocked.jsonl",
        &(json!({
            "type": "user", "uuid": "00000001-0000-4000-8000-000000000001",
            "timestamp": "2026-12-30T10:00:00.000Z",
            "message": { "role": "user", "content": "Please greet" },
        })
        .to_string()
            + "\n"),
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let _host = person.host(&["daemon"]);
    for _ in 0..18 {
        let client = person.client();
        client::run(client.clock().pass(Duration::from_millis(100))).unwrap();
    }
    assert_eq!(person.get("/sessions/blocked").0, 503);
    assert_eq!(person.json("/sessions")["whole"], json!(false));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    person.comes_to(|| person.get("/sessions/blocked").0, &200);
    person.comes_to(|| person.json("/sessions")["whole"].clone(), &json!(true));
    assert_eq!(person.items("blocked").len(), 1);
}

/// Protects what a chat says: every item keeps an id the contract takes and never vanishes; two
/// items of one line differ; text of another type and an origin nobody knows leave a note with
/// the line.
#[test]
fn an_item_keeps_an_id_and_a_line_of_another_shape_leaves_a_note() {
    let person = Person::new("shapes");
    let at = json!("2026-12-30T10:00:00.000Z");
    let lines = [
        json!({
            "type": "user", "timestamp": at,
            "message": { "role": "user", "content": "hello" },
        }),
        json!({
            "type": "assistant", "uuid": "a2", "timestamp": at,
            "message": { "id": "m1", "model": "x", "content": [
                { "type": "text", "text": "one" },
                { "type": "hologram" }, { "type": "hologram" },
            ], "stop_reason": "end_turn", "usage": { "input_tokens": 1, "output_tokens": 1 } },
        }),
        json!({
            "type": "assistant", "uuid": "a3", "timestamp": at,
            "message": { "id": "m2", "model": "x", "content": [
                { "type": "tool_use", "name": "Bash", "input": { "command": "ls" } },
            ], "stop_reason": "tool_use", "usage": { "input_tokens": 1, "output_tokens": 1 } },
        }),
        json!({
            "type": "assistant", "uuid": "a4", "timestamp": at,
            "message": { "id": "m4", "model": "x", "content": [
                { "type": "tool_use", "id": "t4", "name": "Bash", "input": { "command": "cut HALF" } },
            ], "stop_reason": "tool_use", "usage": { "input_tokens": 1, "output_tokens": 1 } },
        }),
        json!({
            "type": "user", "uuid": "u4", "timestamp": at,
            "message": { "role": "user", "content": ["Please greet"] },
        }),
        json!({
            "type": "assistant", "uuid": "a5", "timestamp": at,
            "message": { "id": "m3", "model": "x", "content": [
                { "type": "text", "text": ["lost phrase"] },
            ], "stop_reason": "end_turn", "usage": { "input_tokens": 1, "output_tokens": 1 } },
        }),
    ];
    let text = lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    // JavaScript writes half of a pair where it cut a text inside an emoji.
    let text = text.replace("HALF", &["\\u", "d83d"].concat());
    person.put("p/made.jsonl", &text);
    let _host = person.host(&["daemon"]);
    person.comes_to(|| person.items("made").len(), &10);
    let items = person.items("made");
    let places: Vec<u64> = items
        .iter()
        .filter_map(|item| item["place"].as_u64())
        .collect();
    assert_eq!(places, (1..=10).collect::<Vec<u64>>());
    assert_eq!(items[6]["subject"], json!("cut \u{fffd}"));
    let next = items[7]["raw"]["preview"].as_str().unwrap();
    assert!(next.contains("Please greet"), "{next}");
    let ids: Vec<&str> = items
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(ids.len(), 10);
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 10, "{ids:?}");
    assert!(ids.iter().all(|id| !id.is_empty()));
    let notes: Vec<&Value> = items.iter().filter(|item| item["type"] == "note").collect();
    let raw_of = |text: &str| {
        notes.iter().any(|note| {
            note["raw"]["preview"]
                .as_str()
                .is_some_and(|preview| preview.contains(text))
        })
    };
    assert!(raw_of("Please greet"), "{notes:?}");
    assert!(raw_of("lost phrase"), "{notes:?}");
}
