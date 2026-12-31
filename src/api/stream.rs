//! `GET /stream`: everything that a client looks at, over one connection.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::{
        Path, Query, State, WebSocketUpgrade,
        rejection::BytesRejection,
        ws::{close_code, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

use super::{
    Connection, Parts,
    errors::Refused,
    line::{Heard, Left, Line, Pinged},
    routes::{LARGEST, answer, body, json as read_json, when_ready},
};
use crate::{
    engine::{Change, Cursor, Engine, Looking, OpenStream, Phase, Viewer, spawn},
    platform::within,
    types::{
        common::Extra,
        private::{ClaimLine, HostKind},
        session::SessionId,
        stream::{ClientFrameShows, ClientFrameTopics, Topic, TopicFrom},
    },
};

/// The most topics one stream carries.
const MOST_TOPICS: usize = 300;
/// A client that takes nothing for so long is closed.
const TOO_SLOW: Duration = Duration::from_secs(10);
/// How long it may take after that to read what it has, so that it still hears why.
const LAST_CHANCE: Duration = Duration::from_secs(1);
/// How long the end of the engine waits for lists of actions that are not answered yet.
const LAST_ANSWERS: Duration = Duration::from_millis(500);
/// When a client comes back after the end of an engine.
const BACK_IN_S: u64 = 1;
/// So many lists of actions of one stream are under way at once. The next one waits in its socket.
const MOST_LISTS: usize = 8;
/// What a socket reads at once. A client says little.
const READ: usize = 8 * 1024;

/// The beat when the query names none, and what it may name, in seconds.
const BEAT: u64 = 25;
const BEATS: std::ops::RangeInclusive<u64> = 15..=1_500;

/// What the query asks for.
struct Wanted {
    asked: ClientFrameTopics,
    beat: Duration,
}

pub(super) async fn open(
    State(engine): State<Engine>,
    Extension(connection): Extension<Arc<Connection>>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, Refused> {
    when_ready(&engine)?;
    let caller = connection.caller().await;
    let wanted = read_query(&query, engine.epoch())?;
    let viewer = Viewer::of(caller);
    let stream = engine.open_stream(caller);
    let feed = {
        let connection = Arc::clone(&connection);
        move |line| Feed::new(engine, connection, viewer, stream, wanted, line)
    };
    // Any other protocol may be left out, and the answer is what it would be without the header.
    let is_socket = headers
        .get(header::UPGRADE)
        .is_some_and(|to| to.as_bytes().eq_ignore_ascii_case(b"websocket"));
    if is_socket {
        let bad = |_| Refused::bad("This is no request for a WebSocket.", None); // PLACEHOLDER(copy)
        let upgrade = upgrade.map_err(bad)?;
        let (hand, taken) = oneshot::channel();
        *connection.taken() = Some(taken);
        return Ok(upgrade
            .read_buffer_size(READ)
            .max_message_size(LARGEST)
            .max_frame_size(LARGEST)
            .on_upgrade(async move |socket| {
                // The connection is gone when nobody takes it.
                drop(hand.send(feed(Line::of(socket))));
            }));
    }
    let (out, parts) = mpsc::channel(1);
    let feed = feed(Line::Events(out));
    // It ends with its connection, whose other end of the channel is dropped then.
    drop(spawn(async move {
        if feed.run().await.is_err() {
            connection.cut.notify_one();
        }
    }));
    Ok(streaming("text/event-stream", parts))
}

fn streaming(media: &'static str, parts: mpsc::Receiver<Bytes>) -> Response {
    let headers = [
        (header::CONTENT_TYPE, media),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, Body::new(Parts(parts))).into_response()
}

/// Changes what a stream carries, for a client whose stream cannot say it.
pub(super) async fn topics(
    State(engine): State<Engine>,
    Extension(connection): Extension<Arc<Connection>>,
    Path(id): Path<String>,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Refused> {
    let changes = find(&engine, &connection, &id).await?;
    let asked: ClientFrameTopics = read_json(&body(bytes)?)?;
    may_follow(&engine, &connection, added(&asked)).await?;
    let (reply, told) = oneshot::channel();
    changes
        .send(Change(asked, Some(reply)))
        .await
        .map_err(|_| no_stream())?;
    match told.await.map_err(|_| no_stream())? {
        true => Ok(StatusCode::OK),
        false => Err(Refused::too_many()),
    }
}

/// Hears what is in front of the person. No object of this build asks for it yet.
pub(super) async fn shows(
    State(engine): State<Engine>,
    Extension(connection): Extension<Arc<Connection>>,
    Path(id): Path<String>,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Refused> {
    find(&engine, &connection, &id).await?;
    let _shown: ClientFrameShows = read_json(&body(bytes)?)?;
    Ok(StatusCode::OK)
}

async fn find(
    engine: &Engine,
    connection: &Connection,
    id: &str,
) -> Result<mpsc::Sender<Change>, Refused> {
    let stream = engine.stream(connection.caller().await, id);
    stream.ok_or_else(no_stream)
}

fn no_stream() -> Refused {
    Refused::no_object("There is no stream with this id.") // PLACEHOLDER(copy)
}

fn added(asked: &ClientFrameTopics) -> impl Iterator<Item = &Topic> + Clone {
    asked.add.iter().flatten().map(|from| &from.topic)
}

/// Refuses a topic that there is not, and one that is not for this caller.
async fn may_follow(
    engine: &Engine,
    connection: &Connection,
    mut topics: impl Iterator<Item = &Topic> + Clone,
) -> Result<(), Refused> {
    let caller = connection.caller().await;
    let is_unlisted = |topic| matches!(topic, &Topic::Unlisted(_));
    if topics.clone().any(is_unlisted) {
        return Err(Refused::bad("There is no such topic.", None)); // PLACEHOLDER(copy)
    }
    if let Some(topic) = topics.find(|topic| !Engine::may_follow(caller, topic)) {
        let what = format!("the topic {topic}");
        connection.log_refused(engine, &what).await;
        return Err(Refused::needs_right());
    }
    Ok(())
}

fn read_query(query: &BTreeMap<String, String>, epoch: &str) -> Result<Wanted, Refused> {
    let bad = |say| Refused::bad(say, None);
    let beat = match query.get("beat") {
        Some(beat) => beat
            .parse()
            .ok()
            .filter(|beat| BEATS.contains(beat))
            .ok_or_else(|| bad("The beat is 15 to 1500 seconds."))?, // PLACEHOLDER(copy)
        None => BEAT,
    };
    let is_of_this_epoch = query.get("epoch").is_some_and(|asked| asked == epoch);
    let mut asked = Vec::new();
    for piece in query
        .get("topics")
        .into_iter()
        .flat_map(|all| all.split(','))
        .filter(|piece| !piece.is_empty())
    {
        let (name, number) = match piece.split_once('@') {
            Some((name, number)) => (
                name,
                Some(
                    number
                        .parse()
                        .map_err(|_| bad("This is no number of a topic."))?,
                ), // PLACEHOLDER(copy)
            ),
            None => (piece, None),
        };
        // A number of another epoch says nothing here.
        let number = number.filter(|_| is_of_this_epoch);
        asked.push(TopicFrom {
            topic: Topic::read(name),
            n: number,
            extra: Extra::default(),
        });
    }
    if asked.is_empty() {
        return Err(bad("The query names no topic.")); // PLACEHOLDER(copy)
    }
    let asked = ClientFrameTopics {
        add: Some(asked),
        drop: None,
        extra: Extra::default(),
    };
    Ok(Wanted {
        asked,
        beat: Duration::from_secs(beat),
    })
}

/// Follows one more topic unless the stream is full, and says whether it is carried. One that is
/// followed already goes on as it is. `actions` stays last: its `done` goes out after its change.
fn follow(cursors: &mut Vec<Cursor>, topic: Topic, from: Option<u64>) -> bool {
    if cursors.iter().any(|cursor| *cursor.topic() == topic) {
        return true;
    }
    if cursors.len() == MOST_TOPICS {
        return false;
    }
    let behind = topic != Topic::Actions
        && cursors
            .last()
            .is_some_and(|last| *last.topic() == Topic::Actions);
    let at = cursors.len() - usize::from(behind);
    cursors.insert(at, Cursor::new(topic, from));
    true
}

/// Why a stream ends before the engine does.
enum Over {
    Left,
    TooSlow,
    /// The client said what is no frame.
    Nonsense(u16),
}

/// Writes the frames of one stream, whichever form it has. It looks at what is published only when
/// the client can take more, so changes that came meanwhile are one.
#[derive(Debug)]
pub(super) struct Feed {
    engine: Engine,
    connection: Arc<Connection>,
    viewer: Viewer,
    stream: OpenStream,
    asked: Option<ClientFrameTopics>,
    /// Every topic that it carries, `actions` last.
    cursors: Vec<Cursor>,
    /// Each chat among them stays on its topic for as long as it stands here.
    looking: BTreeMap<SessionId, Looking>,
    beat: Duration,
    beat_due: bool,
    line: Line,
    waiting: VecDeque<Vec<String>>,
    /// When the silence began.
    wrote_at: Duration,
    pinged_at: Duration,
    /// The lists of actions that are under way, each the frame that it ends as.
    lists: JoinSet<Value>,
    /// Ends when the newest list has its place in the engine's line.
    turn: Option<oneshot::Receiver<()>>,
}

impl Feed {
    fn new(
        engine: Engine,
        connection: Arc<Connection>,
        viewer: Viewer,
        stream: OpenStream,
        Wanted { asked, beat }: Wanted,
        line: Line,
    ) -> Self {
        let now = engine.clock().boot();
        Self {
            engine,
            connection,
            viewer,
            stream,
            asked: Some(asked),
            cursors: Vec::new(),
            looking: BTreeMap::new(),
            beat,
            beat_due: false,
            line,
            waiting: VecDeque::new(),
            wrote_at: now,
            pinged_at: now,
            lists: JoinSet::new(),
            turn: None,
        }
    }

    /// Runs until the client leaves or the engine ends. An error: the connection has to be cut.
    pub(super) async fn run(mut self) -> Result<(), ()> {
        let over = self.write_all().await;
        let engine = self.engine.clone();
        let until = engine.clock().boot().saturating_add(LAST_CHANCE);
        let code = match over {
            Ok(()) => close_code::AWAY,
            Err(Over::Left) => return Ok(()),
            Err(Over::Nonsense(code)) => code,
            Err(Over::TooSlow) => {
                let bye = json!({ "op": "bye", "why": "too_slow" }).to_string();
                match within(engine.clock(), until, self.line.send(vec![bye])).await {
                    Some(Ok(())) => close_code::AWAY,
                    Some(Err(Left)) => return Ok(()),
                    None => return Err(()),
                }
            }
        };
        // The last word can only be read by a client that reads.
        let read = within(engine.clock(), until, self.line.end(code)).await;
        read.ok_or(())
    }

    async fn write_all(&mut self) -> Result<(), Over> {
        let engine = self.engine.clone();
        let clock = engine.clock();
        let mut published = engine.follow();
        if let Some(asked) = self.asked.take() {
            self.beat_due = self.change(asked, false).await;
        }
        self.queue(vec![json!({
            "op": "open", "stream": self.stream.id, "epoch": engine.epoch(), "now": clock.wall(),
        })]);
        let mut answers = Vec::new();
        loop {
            // The phase first: what is published before the end is seen after it.
            let is_over = engine.phase() >= Phase::Bye;
            if is_over {
                answers.extend(self.last_answers().await);
            }
            // What an answer tells was published before the answer came, so it is in here.
            let now = Arc::clone(&published.borrow_and_update());
            let mut frames = Vec::new();
            for cursor in &mut self.cursors {
                frames.extend(cursor.catch_up(&now, &self.viewer));
            }
            drop(now);
            if std::mem::take(&mut self.beat_due) {
                frames.push(self.beat_frame());
            }
            frames.append(&mut answers);
            if is_over {
                frames.push(json!({ "op": "bye", "why": "stopping", "back_in_s": BACK_IN_S }));
            }
            self.queue(frames);
            while let Some(next) = self.waiting.pop_front() {
                self.write(next).await?;
            }
            if is_over {
                return Ok(());
            }
            let silence_ends = self.wrote_at.saturating_add(self.beat);
            let next_ping = self.pinged_at.saturating_add(self.beat);
            tokio::select! {
                changed = published.changed() => changed.map_err(|_| Over::Left)?,
                () = engine.reached(Phase::Bye) => {}
                heard = self.line.hear(), if self.lists.len() < MOST_LISTS => {
                    self.take(heard).await?;
                }
                Some(Change(asked, reply)) = self.stream.changes.recv() => {
                    let left_out = self.change(asked, true).await;
                    let _heard = reply.map(|reply| reply.send(!left_out));
                }
                Some(answer) = self.lists.join_next() => answers.extend(answer.ok()),
                () = clock.until(silence_ends.min(next_ping)) => {
                    if clock.boot() >= silence_ends {
                        self.write(vec![self.beat_frame().to_string()]).await?;
                    }
                    let until = clock.boot().saturating_add(TOO_SLOW);
                    let counts = self.lists.len() < MOST_LISTS;
                    let pinged = within(clock, until, self.line.ping(counts)).await;
                    match pinged {
                        Some(Ok(())) => {}
                        Some(Err(Pinged::Left)) => return Err(Over::Left),
                        Some(Err(Pinged::Unheard)) | None => return Err(Over::TooSlow),
                    }
                    // Never before the beat, so in a silence both come with one wake-up.
                    self.pinged_at = clock.boot();
                }
            }
        }
    }

    fn beat_frame(&self) -> Value {
        let last: serde_json::Map<String, Value> = self
            .cursors
            .iter()
            .map(|cursor| (cursor.topic().to_string(), json!(cursor.heard())))
            .collect();
        json!({ "op": "beat", "last": last })
    }

    /// Does what the client says.
    async fn take(&mut self, heard: Heard) -> Result<(), Over> {
        match heard {
            Heard::Topics(asked) => {
                let left_out = self.change(asked, false).await;
                self.beat_due |= left_out;
            }
            Heard::Actions { tag, list } => self.begin(tag, list),
            Heard::Sign => {}
            Heard::Nonsense(code) => return Err(Over::Nonsense(code)),
            Heard::Left => return Err(Over::Left),
        }
        Ok(())
    }

    /// Changes what the stream carries: topics this engine does not know or the caller may not have
    /// are passed over and logged, and drops come before adds, so one in both starts again. With
    /// `all`, an add past the bound leaves the whole change undone. Says whether anything was out.
    async fn change(
        &mut self,
        ClientFrameTopics { add, drop, .. }: ClientFrameTopics,
        all: bool,
    ) -> bool {
        let (adds, gone) = (add.unwrap_or_default(), drop.unwrap_or_default());
        if all {
            let kept = self.cursors.iter().filter(|c| !gone.contains(c.topic()));
            let mut topics: BTreeSet<&Topic> = kept.map(Cursor::topic).collect();
            topics.extend(adds.iter().map(|from| &from.topic));
            if topics.len() > MOST_TOPICS {
                return true;
            }
        }
        self.cursors.retain(|cursor| !gone.contains(cursor.topic()));
        let caller = self.connection.caller().await;
        let mut passed = false;
        for from in adds {
            let topic = &from.topic;
            if !matches!(topic, Topic::Unlisted(_)) && Engine::may_follow(caller, topic) {
                passed |= !follow(&mut self.cursors, from.topic, from.n);
            } else {
                let what = format!("the topic {topic}");
                self.connection.log_refused(&self.engine, &what).await;
                passed = true;
            }
        }
        self.look_into_chats().await;
        passed
    }

    /// Puts each chat that the stream carries on its topic before the first look at it, and lets go
    /// of those that it no longer carries.
    async fn look_into_chats(&mut self) {
        let mut before = std::mem::take(&mut self.looking);
        for cursor in &self.cursors {
            if let Topic::Chat(session) = cursor.topic() {
                let looking = match before.remove(session) {
                    Some(looking) => looking,
                    None => self.engine.look_into(session).await,
                };
                self.looking.insert(session.clone(), looking);
            }
        }
    }

    /// Asks for a list of actions beside the stream, in the order in which the lists came.
    fn begin(&mut self, tag: Option<Value>, list: Value) {
        let (engine, connection) = (self.engine.clone(), Arc::clone(&self.connection));
        let (begun, turn) = oneshot::channel();
        let before = self.turn.replace(turn);
        self.lists.spawn(async move {
            if let Some(before) = before {
                // It is dropped, never sent.
                let _dropped = before.await;
            }
            let mut frame = match answer(&engine, &connection, &list, Some(begun)).await {
                Ok(answers) => json!({ "op": "actions", "actions": answers.actions }),
                Err(refused) => {
                    json!({ "op": "actions", "actions": [], "error": refused.into_error() })
                }
            };
            if let Some(tag) = tag {
                frame["tag"] = tag;
            }
            frame
        });
    }

    /// What became of the lists that are still under way. The engine has settled everything by now.
    async fn last_answers(&mut self) -> Vec<Value> {
        let clock = self.engine.clock();
        let until = clock.boot().saturating_add(LAST_ANSWERS);
        let mut answers = Vec::new();
        while let Some(Some(answer)) = within(clock, until, self.lists.join_next()).await {
            answers.extend(answer.ok());
        }
        answers
    }

    /// Puts frames in line, several in one part where the line takes that.
    fn queue(&mut self, frames: Vec<Value>) {
        let mut together = Vec::new();
        let mut size = 0;
        for frame in frames {
            let frame = frame.to_string();
            size += frame.len();
            together.push(frame);
            if size >= self.line.part() {
                self.waiting.push_back(std::mem::take(&mut together));
                size = 0;
            }
        }
        if !together.is_empty() {
            self.waiting.push_back(together);
        }
    }

    async fn write(&mut self, part: Vec<String>) -> Result<(), Over> {
        let clock = self.engine.clock();
        let until = clock.boot().saturating_add(TOO_SLOW);
        self.wrote_at = clock.boot();
        match within(clock, until, self.line.send(part)).await {
            Some(sent) => sent.map_err(|_| Over::Left),
            None => Err(Over::TooSlow),
        }
    }
}

/// Answers a claim: who the engine is now, at once, and that it let go, when it did.
pub(super) fn answer_claim(engine: &Engine, claimant: HostKind) -> Response {
    let holder = ClaimLine::Holder {
        note: engine.note().clone(),
        yields: engine.claimed_by(claimant),
    };
    let (out, parts) = mpsc::channel(2);
    let engine = engine.clone();
    drop(spawn(async move {
        let line = |line: &ClaimLine| -> Bytes {
            let mut text = serde_json::to_string(line).unwrap_or_default();
            text.push('\n');
            text.into()
        };
        if out.send(line(&holder)).await.is_err() {
            return;
        }
        tokio::select! {
            () = engine.reached(Phase::Bye) => {
                // One that left does not wait for it.
                drop(out.send(line(&ClaimLine::LetGo)).await);
            }
            () = out.closed() => {}
        }
    }));
    streaming("application/x-ndjson", parts)
}
