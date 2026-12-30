//! Following topics: the frames of the stream become the objects they stand for.

use std::{collections::BTreeMap, time::Duration};

use hyper::Method;
use serde_json::Value;

use super::{Client, Exchange, FIRST_PAUSE, LONGEST_PAUSE, exchange::Pieces};
use crate::platform::within;

/// The beat that is asked for, in seconds.
const BEAT: u64 = 25;

/// What a client holds of one topic.
#[derive(Debug, Default)]
struct Held {
    /// The last number after which everything before it was there.
    number: Option<u64>,
    is_ready: bool,
    objects: BTreeMap<(String, String), Value>,
    /// Those that a snapshot brought so far. They count once it is whole.
    coming: Option<BTreeMap<(String, String), Value>>,
}

/// What a frame led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// Everything of the topic is there.
    Ready { topic: String },
    /// An object came or changed.
    Changed {
        topic: String,
        kind: String,
        id: String,
    },
    Dropped {
        topic: String,
        kind: String,
        id: String,
    },
}

/// Topics that are followed over every loss of the connection and every new engine.
#[derive(Debug)]
pub struct Follow {
    client: Client,
    topics: BTreeMap<String, Held>,
    epoch: Option<String>,
    line: Option<(Exchange, Pieces)>,
    pause: Duration,
}

impl Client {
    /// Follows these topics from now on.
    pub fn follow(&self, topics: &[&str]) -> Follow {
        Follow {
            client: self.clone(),
            topics: topics
                .iter()
                .map(|topic| ((*topic).to_owned(), Held::default()))
                .collect(),
            epoch: None,
            line: None,
            pause: FIRST_PAUSE,
        }
    }
}

impl Follow {
    /// An object as it is now.
    pub fn object(&self, topic: &str, kind: &str, id: &str) -> Option<&Value> {
        self.topics
            .get(topic)?
            .objects
            .get(&(kind.to_owned(), id.to_owned()))
    }

    /// Every object of a kind on a topic.
    pub fn objects(&self, topic: &str, kind: &str) -> impl Iterator<Item = &Value> {
        self.topics
            .get(topic)
            .into_iter()
            .flat_map(|held| &held.objects)
            .filter(move |((other, _), _)| other == kind)
            .map(|(_, object)| object)
    }

    /// Waits for the next thing that changed. It comes back by itself after a loss.
    pub async fn next(&mut self) -> Heard {
        loop {
            let Some(frame) = self.frame().await else {
                self.line = None;
                self.client.clock().pass(self.pause).await;
                self.pause = (self.pause * 2).min(LONGEST_PAUSE);
                continue;
            };
            if let Some(heard) = self.fold(&frame) {
                return heard;
            }
        }
    }

    /// The next frame, `None` when the line is lost.
    async fn frame(&mut self) -> Option<Value> {
        // Two beats that did not come: the line is dead, though nobody said so.
        let until = self.client.after(Duration::from_secs(2 * BEAT));
        if self.line.is_none() {
            let exchange = within(self.client.clock(), until, self.open()).await??;
            self.line = Some((exchange, Pieces::default()));
            for held in self.topics.values_mut() {
                held.is_ready = false;
                held.coming = None;
            }
        }
        let (exchange, pieces) = self.line.as_mut()?;
        within(self.client.clock(), until, async {
            loop {
                while let Some(line) = pieces.line() {
                    if let Some(frame) = line.strip_prefix(b"data:") {
                        return serde_json::from_slice(frame).ok();
                    }
                }
                pieces.add(&exchange.next().await.ok()??);
            }
        })
        .await?
    }

    async fn open(&self) -> Option<Exchange> {
        let topics: Vec<String> = self
            .topics
            .iter()
            .map(|(topic, held)| match held.number {
                Some(number) => format!("{topic}@{number}"),
                None => topic.clone(),
            })
            .collect();
        let epoch = self.epoch.as_deref().unwrap_or_default();
        let path = format!(
            "/v1/stream?topics={}&epoch={epoch}&beat={BEAT}",
            topics.join(",")
        );
        let exchange = self.client.open(Method::GET, &path, None).await.ok()?;
        exchange.status().is_success().then_some(exchange)
    }

    fn fold(&mut self, frame: &Value) -> Option<Heard> {
        let word = |name: &str| frame[name].as_str().unwrap_or_default().to_owned();
        let op = word("op");
        match op.as_str() {
            "open" => {
                self.pause = FIRST_PAUSE;
                let epoch = word("epoch");
                if self.epoch.as_ref() != Some(&epoch) {
                    // Every number from another epoch is void.
                    for held in self.topics.values_mut() {
                        held.number = None;
                    }
                }
                self.epoch = Some(epoch);
                return None;
            }
            "bye" => {
                self.line = None;
                return None;
            }
            _ => {}
        }
        let topic = word("topic");
        let held = self.topics.get_mut(&topic)?;
        let key = (word("kind"), word("id"));
        let number = frame["n"].as_u64();
        let heard = |change: fn(String, String, String) -> Heard| {
            let (kind, id) = key.clone();
            Some(change(topic.clone(), kind, id))
        };
        let changed = |topic, kind, id| Heard::Changed { topic, kind, id };
        let dropped = |topic, kind, id| Heard::Dropped { topic, kind, id };
        let result = match op.as_str() {
            "reset" => {
                held.coming = Some(BTreeMap::new());
                held.number = None;
                None
            }
            "put" => {
                let object = frame["is"].clone();
                match &mut held.coming {
                    Some(coming) => {
                        coming.insert(key.clone(), object);
                        None
                    }
                    None => {
                        held.objects.insert(key.clone(), object);
                        heard(changed)
                    }
                }
            }
            "patch" => {
                let object = held.objects.get_mut(&key)?;
                let rev = object["rev"].as_u64();
                if rev >= frame["rev"].as_u64() {
                    None
                } else if rev == frame["base"].as_u64() {
                    patch(object, frame);
                    heard(changed)
                } else {
                    // Something in between is missing: again from the last good number.
                    self.line = None;
                    return None;
                }
            }
            "drop" => {
                held.objects.remove(&key);
                heard(dropped)
            }
            "ready" => {
                if let Some(coming) = held.coming.take() {
                    held.objects = coming;
                }
                held.is_ready = true;
                held.number = number;
                Some(Heard::Ready {
                    topic: topic.clone(),
                })
            }
            _ => None,
        };
        if held.is_ready && number.is_some() {
            held.number = number;
        }
        result
    }
}

/// Applies a patch: set, remove, upsert, order.
fn patch(object: &mut Value, frame: &Value) {
    let parts = |name: &str| frame[name].as_object().into_iter().flatten();
    for (field, value) in parts("set") {
        object[field.as_str()] = value.clone();
    }
    for (path, ids) in parts("remove") {
        if let Some(list) = list_at(object, path) {
            list.retain(|entry| !holds(ids, &entry["id"]));
        }
    }
    for (path, entries) in parts("upsert") {
        let Some(list) = list_at(object, path) else {
            continue;
        };
        for entry in entries.as_array().into_iter().flatten() {
            match list.iter_mut().find(|known| known["id"] == entry["id"]) {
                Some(known) => *known = entry.clone(),
                None => list.push(entry.clone()),
            }
        }
    }
    for (path, ids) in parts("order") {
        if let Some(list) = list_at(object, path) {
            let place = |entry: &Value| {
                let ids = ids.as_array().map_or(&[][..], Vec::as_slice);
                ids.iter()
                    .position(|id| *id == entry["id"])
                    .unwrap_or(usize::MAX)
            };
            list.sort_by_key(place);
        }
    }
    object["rev"] = frame["rev"].clone();
}

fn holds(ids: &Value, id: &Value) -> bool {
    ids.as_array().is_some_and(|ids| ids.contains(id))
}

/// The list at a path such as `plan.items`.
fn list_at<'a>(object: &'a mut Value, path: &str) -> Option<&'a mut Vec<Value>> {
    path.split('.')
        .try_fold(object, |value, field| value.get_mut(field))?
        .as_array_mut()
}
