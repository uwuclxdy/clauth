//! The stream while a client says something on it.

use tokio::io::{AsyncReadExt, DuplexStream};

use super::*;

/// A client's end of a stream as a WebSocket.
struct Socket(DuplexStream);

impl Socket {
    async fn open(rig: &Rig, topics: &str, buffer: usize) -> Self {
        let (mut client, server) = tokio::io::duplex(buffer);
        drop(engine::spawn(serve_caller(
            server,
            PEER,
            OnceCell::new_with(Some(caller(Rung::Desk))),
            rig.engine.clone(),
        )));
        let head = format!(
            "GET /v1/stream?topics={topics} HTTP/1.1\r\nhost: x\r\nconnection: upgrade\r\n\
             upgrade: websocket\r\nsec-websocket-version: 13\r\n\
             sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            answer.push(client.read_u8().await.unwrap());
        }
        assert!(answer.starts_with(b"HTTP/1.1 101 "));
        Self(client)
    }

    async fn say(&mut self, frame: &Value) {
        let text = frame.to_string();
        // A message in one piece, whose length takes two bytes. The mask of zeros changes nothing.
        let mut message = vec![0x81, 0xfe];
        message.extend(u16::try_from(text.len()).unwrap().to_be_bytes());
        message.extend([0; 4]);
        message.extend(text.as_bytes());
        self.0.write_all(&message).await.unwrap();
    }

    /// The next text frame, answering a ping that comes before it. The mask of zeros changes nothing.
    async fn frame(&mut self) -> Value {
        loop {
            let mut head = [0u8; 2];
            self.0.read_exact(&mut head).await.unwrap();
            let length = match head[1] & 0x7f {
                126 => u64::from(self.0.read_u16().await.unwrap()),
                127 => self.0.read_u64().await.unwrap(),
                short => u64::from(short),
            };
            let mut body = vec![0; usize::try_from(length).unwrap()];
            self.0.read_exact(&mut body).await.unwrap();
            match head[0] & 0x0f {
                1 => return serde_json::from_slice(&body).unwrap(),
                9 => {
                    let mut answer = vec![0x8a, 0x80, 0, 0, 0, 0];
                    answer.extend(&body);
                    self.0.write_all(&answer).await.unwrap();
                }
                op => panic!("a frame of kind {op}"),
            }
        }
    }

    /// Every frame up to the first that is wanted.
    async fn until(&mut self, is_wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut frames = Vec::new();
        while !frames.last().is_some_and(&is_wanted) {
            frames.push(self.frame().await);
        }
        frames
    }
}

/// A clock that stands still: a list is answered once it is done, however slow the disk is.
fn still() -> Clock {
    Clock::fake("2026-12-29T00:00:00.000Z".parse().unwrap())
}

fn said(tag: &str, mut list: Value) -> Value {
    list["op"] = json!("actions");
    list["tag"] = json!(tag);
    list
}

/// Protects whoever changes something: the screen never calls it done and still shows the old
/// value, and of two changes sent one after the other the later one stays.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_done_before_its_change_was_told() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &still()).await;
    let mut socket = Socket::open(&rig, "actions,profiles", 64 * 1024).await;
    for _ in 0..2 {
        socket.until(|frame| frame["op"] == "ready").await;
    }
    let count = 100;
    let (mut shown, mut answers) = (0, 0);
    for number in 1..=count {
        let list = note(&number.to_string(), &number.to_string());
        socket.say(&said("t", list)).await;
        // Up to eight are under way at once.
        while answers < number.max(8) - 8 || number == count && answers < count {
            let frame = socket.frame().await;
            let number_of = |text: &Value| text.as_str().unwrap().parse::<i32>().unwrap();
            let done = if frame["topic"] == "profiles" {
                let before = std::mem::replace(&mut shown, number_of(&frame["set"]["note"]));
                assert!(before < shown, "{shown} came after {before}");
                continue;
            } else if frame["op"] == "actions" {
                answers += 1;
                assert_eq!(frame["actions"][0]["outcome"], "done", "{frame}");
                number_of(&frame["actions"][0]["id"])
            } else if frame["set"]["outcome"] == "done" {
                number_of(&frame["id"])
            } else {
                continue;
            };
            assert!(shown >= done, "{done} is done, and {shown} is shown");
        }
    }
    assert_eq!(shown, count);
    drop(socket);
    rig.stop().await;
}

/// Protects a client that missed something: it asks for the topic again with one frame that lets it
/// go and takes it back, and gets it from its number on. A topic that stays goes on as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_topic_that_goes_and_comes_starts_again() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &still()).await;
    let mut socket = Socket::open(&rig, "profiles", 64 * 1024).await;
    let frames = socket.until(|frame| frame["op"] == "ready").await;
    let number = frames.last().unwrap()["n"].clone();
    let from = json!([{ "topic": "profiles", "n": number }]);
    // What the frame changes, and what comes of the topic up to the answer of the action behind it.
    let table = [
        (json!({ "add": from }), vec!["patch", "actions"]),
        (
            json!({ "add": from, "drop": ["profiles"] }),
            vec!["put", "ready", "patch", "actions"],
        ),
        (
            json!({ "add": [{ "topic": "profiles" }], "drop": ["profiles"] }),
            // The host, the slot and the one profile.
            vec!["reset", "put", "put", "put", "ready", "patch", "actions"],
        ),
        (json!({ "drop": ["profiles"] }), vec!["actions"]),
    ];
    for (place, (mut change, want)) in table.into_iter().enumerate() {
        change["op"] = json!("topics");
        socket.say(&change).await;
        let id = format!("a{place}");
        socket.say(&said("t", note(&id, &id))).await;
        let frames = socket.until(|frame| frame["op"] == "actions").await;
        let told: Vec<&Value> = frames.iter().map(|frame| &frame["op"]).collect();
        assert_eq!(told, want, "{change}");
    }
    drop(socket);
    rig.stop().await;
}

/// Protects a person's stream: nobody else changes what it carries, or learns that it is there.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_is_changed_by_nobody_but_its_own_client() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &Clock::real()).await;
    let desk = rig.client(Rung::Desk);
    let session = rig.client(Rung::Session(Harness::Claude));
    let nobody = rig.client(Rung::Nobody { elsewhere: false });
    let path = |id: &str, what: &str| format!("/v1/stream/{id}/{what}");
    let more = Some(json!({ "add": [{ "topic": "actions" }] }));
    let shown = Some(json!({ "session": null, "front": true }));
    let (_, none) = ask(&desk, Method::POST, &path("0", "topics"), more.clone()).await;
    // Whose stream it is, and what the desk, a session and nobody get when they add a topic.
    for (owner, want) in [
        (&desk, [200, 404, 404]),
        (&session, [404, 200, 404]),
        (&nobody, [404, 404, 403]),
    ] {
        let opened = owner.open(Method::GET, "/v1/stream?topics=profiles", None);
        let mut stream = opened.await.unwrap();
        let first = stream.next().await.unwrap().unwrap();
        let line = first.split(|byte| *byte == b'\n').next().unwrap();
        let open: Value = serde_json::from_slice(line.strip_prefix(b"data: ").unwrap()).unwrap();
        let id = open["stream"].as_str().unwrap();
        for (client, want) in [&desk, &session, &nobody].into_iter().zip(want) {
            let topics = ask(client, Method::POST, &path(id, "topics"), more.clone()).await;
            let shows = ask(client, Method::POST, &path(id, "shows"), shown.clone()).await;
            assert_eq!(topics.0, want);
            // It only says what is in front, which everybody may on a stream of its own.
            assert_eq!(shows.0, if want == 404 { 404 } else { 200 });
            if want == 404 {
                assert_eq!([topics.1, shows.1], [none.clone(), none.clone()]);
            }
        }
    }
    drop((desk, session, nobody));
    rig.stop().await;
}

/// Protects a client that fell behind: a gap wider than the engine remembers sends the topic whole
/// again and the stream goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_gap_the_engine_forgot_sends_the_topic_whole_and_goes_on() {
    let temp = TempHome::new();
    let rig = Rig::start(temp.home(), &still()).await;
    let desk = rig.client(Rung::Desk);
    let mut socket = Socket::open(&rig, "actions&beat=1500", 64 * 1024).await;
    socket.until(|frame| frame["op"] == "ready").await;
    // Twelve lists of two hundred settled actions, while this client reads nothing.
    for list in 0..12 {
        let actions: Vec<Value> = (0..200)
            .map(|i| json!({ "id": format!("y{list}_{i}"), "action": "nothing.such" }))
            .collect();
        let body = json!({ "actions": actions, "stop_on_refusal": false });
        let (status, _) = ask(&desk, Method::POST, "/v1/actions", Some(body)).await;
        assert_eq!(status, 200);
    }
    let (mut reset, mut newest) = (false, false);
    loop {
        let frame = socket.frame().await;
        assert_ne!(frame["op"], "bye", "the stream ended: {frame}");
        reset |= frame["op"] == "reset";
        newest |= frame["op"] == "put" && frame["id"] == "y11_199";
        if reset && frame["op"] == "ready" {
            break;
        }
    }
    assert!(reset && newest, "reset {reset}, newest {newest}");
    drop(socket);
    rig.stop().await;
}

/// Protects a client that answers its pings: while eight lists of actions are under way the engine
/// does not read its socket, and the pings it answered are not counted as unanswered.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_ping_counts_only_while_the_engine_listens() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    let temp = TempHome::new();
    let clock = still();
    let day = clock.wall().to_string();
    let log = temp
        .home()
        .log()
        .join(format!("{}.log", day.split('T').next().unwrap()));
    fs::create_dir_all(temp.home().log()).unwrap();
    mkfifoat(CWD, &log, Mode::RUSR | Mode::WUSR).unwrap();
    let rig = Rig::start(temp.home(), &clock).await;
    // The pipe holds 64 bytes, so a list is read as it is written in, and the answers fit after.
    let mut socket = Socket::open(&rig, "profiles&beat=15", 64).await;
    socket.until(|frame| frame["op"] == "ready").await;
    for number in 0..8 {
        let list = note(&format!("slow{number}"), "x");
        socket.say(&said("t", list)).await;
    }
    // The log is a pipe nobody reads, so the engine waits to write it and takes no list.
    for _ in 0..5 {
        clock.step(Duration::from_secs(15));
        let frame = socket.frame().await;
        assert_eq!(frame["op"], "beat", "{frame}");
    }
    drop(socket);
    let reader = fs::File::open(&log).unwrap();
    rig.stop().await;
    drop(reader);
}
