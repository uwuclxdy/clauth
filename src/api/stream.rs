//! `GET /stream`: everything that a client looks at, over one connection.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Duration,
};

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Connection, Parts, errors::Refused, routes::when_ready};
use crate::{
    engine::{Cursor, Engine, Phase, Viewer, spawn},
    platform::{random_hex, within},
    types::{
        private::{ClaimLine, HostKind},
        stream::Topic,
    },
};

/// A client that takes nothing for so long is closed.
const TOO_SLOW: Duration = Duration::from_secs(10);
/// How long it may take after that to read what it has, so that it still hears why.
const LAST_CHANCE: Duration = Duration::from_secs(1);
/// Frames are written together up to this size.
const PART: usize = 64 * 1024;
/// When a client comes back after the end of an engine.
const BACK_IN_S: u64 = 1;

/// The beat when the query names none, and what it may name, in seconds.
const BEAT: u64 = 25;
const BEATS: std::ops::RangeInclusive<u64> = 15..=1_500;

/// What the query asks for.
struct Wanted {
    cursors: Vec<Cursor>,
    beat: Duration,
}

pub(super) async fn open(
    State(engine): State<Engine>,
    Extension(connection): Extension<Arc<Connection>>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, Refused> {
    when_ready(&engine)?;
    if headers.contains_key(header::UPGRADE) {
        return Err(Refused::unavailable());
    }
    let caller = connection.caller().await;
    let wanted = read_query(&query, engine.epoch())?;
    let may_not = |cursor: &Cursor| !Engine::may_follow(caller, cursor.topic());
    if let Some(cursor) = wanted.cursors.iter().find(|cursor| may_not(cursor)) {
        let what = format!("the topic {}", cursor.topic());
        connection.log_refused(&engine, &what).await;
        return Err(Refused::needs_right());
    }
    let (out, parts) = mpsc::channel(1);
    let feed = Feed {
        viewer: Viewer::of(caller),
        engine,
        cursors: wanted.cursors,
        beat: wanted.beat,
        out,
        waiting: VecDeque::new(),
        wrote_at: Duration::ZERO,
    };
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
    let mut cursors: Vec<Cursor> = Vec::new();
    for asked in query
        .get("topics")
        .into_iter()
        .flat_map(|all| all.split(','))
    {
        let (name, number) = match asked.split_once('@') {
            Some((name, number)) => (
                name,
                Some(
                    number
                        .parse()
                        .map_err(|_| bad("This is no number of a topic."))?,
                ), // PLACEHOLDER(copy)
            ),
            None => (asked, None),
        };
        let topic = Topic::read(name);
        if matches!(topic, Topic::Unlisted(_)) {
            return Err(bad("There is no such topic.")); // PLACEHOLDER(copy)
        }
        // A number of another epoch says nothing here.
        let number = number.filter(|_| is_of_this_epoch);
        if cursors.iter().all(|cursor| *cursor.topic() != topic) {
            cursors.push(Cursor::new(topic, number));
        }
    }
    if cursors.is_empty() {
        return Err(bad("The query names no topic.")); // PLACEHOLDER(copy)
    }
    Ok(Wanted {
        cursors,
        beat: Duration::from_secs(beat),
    })
}

/// The client left, or it has to be cut off.
enum Over {
    Left,
    TooSlow,
}

/// Writes the frames of one stream. It looks at what is published only when the client can take
/// more, so changes that came meanwhile are one.
struct Feed {
    viewer: Viewer,
    engine: Engine,
    cursors: Vec<Cursor>,
    beat: Duration,
    out: mpsc::Sender<Bytes>,
    waiting: VecDeque<Bytes>,
    /// When the silence began.
    wrote_at: Duration,
}

impl Feed {
    /// Runs until the client leaves or the engine ends. An error: the connection has to be cut.
    async fn run(mut self) -> Result<(), ()> {
        match self.write_all().await {
            Ok(()) | Err(Over::Left) => Ok(()),
            Err(Over::TooSlow) => {
                self.waiting.clear();
                let until = self.engine.clock().boot().saturating_add(LAST_CHANCE);
                let bye = part(&[json!({ "op": "bye", "why": "too_slow" })]);
                let said = within(self.engine.clock(), until, self.out.send(bye)).await;
                // The word itself can only be read by a client that reads again.
                let read = async { self.out.reserve().await.is_ok() };
                match said {
                    Some(Ok(())) => within(self.engine.clock(), until, read)
                        .await
                        .map(drop)
                        .ok_or(()),
                    Some(Err(_)) => Ok(()),
                    None => Err(()),
                }
            }
        }
    }

    async fn write_all(&mut self) -> Result<(), Over> {
        let engine = self.engine.clone();
        let clock = engine.clock();
        let mut published = engine.follow();
        let open = json!({
            "op": "open", "stream": random_hex(8), "epoch": engine.epoch(), "now": clock.wall(),
        });
        self.waiting.push_back(part(&[open]));
        loop {
            // The phase first: what is published before the end is seen after it.
            let is_over = engine.phase() >= Phase::Bye;
            let now = Arc::clone(&published.borrow_and_update());
            let mut frames = Vec::new();
            for cursor in &mut self.cursors {
                frames.extend(cursor.catch_up(&now, &self.viewer).ok_or(Over::TooSlow)?);
            }
            drop(now);
            self.queue(frames);
            if is_over {
                self.queue(vec![
                    json!({ "op": "bye", "why": "stopping", "back_in_s": BACK_IN_S }),
                ]);
            }
            while let Some(next) = self.waiting.pop_front() {
                self.write(next).await?;
            }
            if is_over {
                return Ok(());
            }
            let silence_ends = self.wrote_at.saturating_add(self.beat);
            tokio::select! {
                changed = published.changed() => changed.map_err(|_| Over::Left)?,
                () = engine.reached(Phase::Bye) => {}
                () = self.out.closed() => return Err(Over::Left),
                () = clock.until(silence_ends) => {
                    let last: serde_json::Map<String, Value> = self
                        .cursors
                        .iter()
                        .map(|cursor| (cursor.topic().to_string(), json!(cursor.heard())))
                        .collect();
                    self.queue(vec![json!({ "op": "beat", "last": last })]);
                }
            }
        }
    }

    /// Puts frames in line, several in one part.
    fn queue(&mut self, frames: Vec<Value>) {
        let mut together: Vec<Value> = Vec::new();
        let mut size = 0;
        for frame in frames {
            size += frame["is"].to_string().len();
            together.push(frame);
            if size >= PART {
                self.waiting.push_back(part(&together));
                together.clear();
                size = 0;
            }
        }
        if !together.is_empty() {
            self.waiting.push_back(part(&together));
        }
    }

    async fn write(&mut self, part: Bytes) -> Result<(), Over> {
        let clock = self.engine.clock();
        let until = clock.boot().saturating_add(TOO_SLOW);
        self.wrote_at = clock.boot();
        match within(clock, until, self.out.send(part)).await {
            Some(sent) => sent.map_err(|_| Over::Left),
            None => Err(Over::TooSlow),
        }
    }
}

/// Frames as an event stream writes them.
fn part(frames: &[Value]) -> Bytes {
    let text: String = frames
        .iter()
        .flat_map(|frame| ["data: ".to_owned(), frame.to_string(), "\n\n".to_owned()])
        .collect();
    text.into()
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
