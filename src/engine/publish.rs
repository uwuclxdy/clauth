//! What clients see: the last state that was committed, by topic, with the number that each change
//! got. Readers look at it and never wait for the loop.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use serde_json::{Map, Value, json};

use super::caller::{Caller, Rung, device_of};
use crate::{
    core::item::MOST,
    types::{
        common::{Kind, Object, OpenEnum},
        session::SessionId,
        stream::Topic,
    },
};

/// How many drops a topic remembers. Whoever was away for more gets the topic whole.
const DROPS: usize = 1_000;

/// The settled actions that stand on their topic.
const ACTIONS: usize = 200;

/// Every topic, each at one moment.
#[derive(Debug, Clone, Default)]
pub struct Published {
    topics: BTreeMap<Topic, Arc<TopicState>>,
    /// The name of the profile that a plain `claude` uses.
    pub claude_profile: Option<String>,
}

/// The kind and the id of an object.
type Key = (Arc<str>, Arc<str>);

/// One topic. Its number grows with every change.
#[derive(Debug, Clone, Default)]
struct TopicState {
    last: u64,
    objects: BTreeMap<Key, Entry>,
    /// The object that was touched last with each number.
    by_number: BTreeMap<u64, Key>,
    drops: VecDeque<Gone>,
    /// The number of the last drop that is no longer remembered.
    forgotten: u64,
}

#[derive(Debug, Clone)]
struct Entry {
    number: u64,
    rev: u64,
    /// The one device that may see it.
    only_for: Option<Arc<str>>,
    value: Arc<Value>,
}

#[derive(Debug, Clone)]
struct Gone {
    number: u64,
    key: Key,
    only_for: Option<Arc<str>>,
    /// What it was at the end, where clients hear of that first.
    last: Option<Entry>,
}

/// The topics on which objects of this kind stand.
fn topics_of(kind: &Kind) -> &'static [Topic] {
    match kind {
        Kind::Host => &[Topic::Sessions, Topic::Profiles],
        Kind::Profile | Kind::Slot => &[Topic::Profiles],
        Kind::Action => &[Topic::Actions],
        // On `actions` stand those that an action there waits for.
        Kind::Question => &[Topic::Inbox, Topic::Actions],
        Kind::Setting => &[Topic::Settings],
        Kind::Notification => &[Topic::Inbox],
        _ => &[],
    }
}

impl Published {
    /// Puts an object where it belongs. One that is there already, unchanged, is no change.
    pub(super) fn put(&mut self, object: &Object) {
        let kind = object.kind();
        let only_for = match object {
            Object::Action(action) => Some(Arc::from(
                action.by.as_ref().map_or_else(String::new, device_of),
            )),
            _ => None,
        };
        let value =
            serde_json::to_value(object).map_or(Value::Null, |mut object| object["is"].take());
        let id: Arc<str> = value["id"].as_str().unwrap_or_default().into();
        let entry = Entry {
            number: 0,
            rev: value["rev"].as_u64().unwrap_or_default(),
            only_for,
            value: Arc::new(value),
        };
        let session = match object {
            Object::Item(_) | Object::Question(_) => entry.value["session"].as_str(),
            Object::Session(_) => Some(&*id),
            _ => None,
        };
        let chat = session.and_then(|id| SessionId::new(id).ok());
        let topics = match object {
            // It comes out of a chat's file, where nobody can answer it.
            Object::Question(question) if question.session.is_some() => &[],
            _ => topics_of(&kind),
        };
        for topic in topics.iter().cloned().chain(chat.map(Topic::Chat)) {
            let state = Arc::make_mut(self.topics.entry(topic.clone()).or_default());
            let key = (kind.as_str().into(), Arc::clone(&id));
            let mut entry = entry.clone();
            if let Object::Question(question) = object {
                if topic == Topic::Actions {
                    // It is for whoever asked for the action, and for nobody else.
                    let action = question
                        .action
                        .as_ref()
                        .map(|action| action.as_str().into());
                    let action = action.and_then(|action| {
                        state.objects.get(&(Kind::Action.as_str().into(), action))
                    });
                    let Some(action) = action else {
                        continue;
                    };
                    entry.only_for.clone_from(&action.only_for);
                } else if topic == Topic::Inbox && question.closed.is_some() {
                    // Whoever has it hears whose answer closed it, and only then that it is gone.
                    state.close(&key, entry);
                    continue;
                }
            }
            state.put(key, entry);
            match topic {
                Topic::Actions => state.keep_newest_actions(),
                Topic::Chat(_) => state.keep_newest_items(),
                _ => {}
            }
        }
    }

    /// Takes an object off every topic. With a session goes everything on the topic of its chat.
    pub(super) fn drop_object(&mut self, kind: &Kind, id: &str) {
        let chat = SessionId::new(id).ok().filter(|_| *kind == Kind::Session);
        if let Some(state) = chat.and_then(|id| self.topics.get_mut(&Topic::Chat(id))) {
            let state = Arc::make_mut(state);
            while let Some(key) = state.objects.keys().next().cloned() {
                state.take_off(&key);
            }
        }
        for topic in topics_of(kind) {
            if let Some(state) = self.topics.get_mut(topic) {
                Arc::make_mut(state).take_off(&(kind.as_str().into(), id.into()));
            }
        }
    }

    /// Takes everything off that is not among these. A chat comes from its files, so a state that
    /// was built anew changes nothing about it.
    pub(super) fn keep_only(&mut self, keep: &BTreeSet<(String, String)>) {
        let is_chat = |topic: &Topic| matches!(topic, Topic::Chat(_));
        for (_, state) in self.topics.iter_mut().filter(|(topic, _)| !is_chat(topic)) {
            let gone: Vec<Key> = state
                .objects
                .keys()
                .filter(|(kind, id)| !keep.contains(&(kind.to_string(), id.to_string())))
                .cloned()
                .collect();
            for key in gone {
                Arc::make_mut(state).take_off(&key);
            }
        }
    }

    /// The revision that clients have seen of each object.
    pub(super) fn revs(&self) -> BTreeMap<(String, String), u64> {
        let every = self.topics.values().flat_map(|state| &state.objects);
        every
            .map(|((kind, id), entry)| ((kind.to_string(), id.to_string()), entry.rev))
            .collect()
    }

    /// One object as this device may see it.
    pub(super) fn object(&self, topic: &Topic, id: &str, device: &str) -> Option<&Value> {
        let state = self.topics.get(topic)?;
        state
            .objects
            .iter()
            .find(|((_, other), _)| **other == *id)
            .map(|(_, entry)| entry)
            .filter(|entry| is_for(entry.only_for.as_deref(), device))
            .map(|entry| &*entry.value)
    }

    /// The first object of a kind on a topic.
    pub(super) fn first_of(&self, topic: &Topic, kind: &Kind) -> Option<&Value> {
        let mut objects = self.topics.get(topic)?.objects.iter();
        objects
            .find(|((other, _), _)| **other == *kind.as_str())
            .map(|(_, entry)| &*entry.value)
    }

    fn topic(&self, topic: &Topic) -> Arc<TopicState> {
        self.topics.get(topic).cloned().unwrap_or_default()
    }
}

fn is_for(only_for: Option<&str>, device: &str) -> bool {
    only_for.is_none_or(|only| only == device)
}

impl TopicState {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn put(&mut self, key: Key, entry: Entry) {
        if let Some(before) = self.objects.get(&key) {
            if before.value == entry.value {
                return;
            }
            self.by_number.remove(&before.number);
        }
        let number = self.next();
        self.by_number.insert(number, key.clone());
        self.objects.insert(key, Entry { number, ..entry });
    }

    fn take_off(&mut self, key: &Key) {
        let Some(entry) = self.objects.remove(key) else {
            return;
        };
        self.by_number.remove(&entry.number);
        self.drop_with(key, entry.only_for, None);
    }

    /// Takes an object off that clients see change once more before it goes.
    fn close(&mut self, key: &Key, last: Entry) {
        if let Some(entry) = self.objects.remove(key) {
            self.by_number.remove(&entry.number);
            let number = self.next();
            let last = Entry { number, ..last };
            self.drop_with(key, entry.only_for, Some(last));
        }
    }

    fn drop_with(&mut self, key: &Key, only_for: Option<Arc<str>>, last: Option<Entry>) {
        let number = self.next();
        self.drops.push_back(Gone {
            number,
            key: key.clone(),
            only_for,
            last,
        });
        while self.drops.len() > DROPS {
            if let Some(gone) = self.drops.pop_front() {
                self.forgotten = gone.number;
            }
        }
    }

    fn keep_newest_actions(&mut self) {
        while self.objects.len() > ACTIONS {
            let is_settled = |key: &Key| {
                self.objects.get(key).is_none_or(|entry| {
                    let outcome = &entry.value["outcome"];
                    let is_question = *key.0 == *Kind::Question.as_str();
                    outcome != "accepted"
                        && outcome != "running"
                        && !(is_question && entry.value["closed"].is_null())
                })
            };
            let Some(oldest) = self.by_number.values().find(|key| is_settled(key)).cloned() else {
                return;
            };
            self.take_off(&oldest);
        }
    }

    /// One item is put at a time, so one is too many at most. Its question has the same id.
    fn keep_newest_items(&mut self) {
        let items = self
            .objects
            .iter()
            .filter(|((kind, _), _)| **kind == *"item");
        let items = items.map(|((_, id), entry)| (entry.value["place"].as_u64(), id));
        let items: BTreeSet<_> = items.collect();
        if items.len() as u64 > MOST
            && let Some((_, id)) = items.first()
        {
            let id = Arc::clone(id);
            for kind in ["item", "question"] {
                self.take_off(&(kind.into(), Arc::clone(&id)));
            }
        }
    }

    /// Whether everything that changed since this number is still known.
    fn knows(&self, number: u64) -> bool {
        (self.forgotten..=self.last).contains(&number)
    }
}

/// Where one client stands in one topic.
#[derive(Debug)]
pub struct Cursor {
    topic: Topic,
    /// Everything up to this number was told.
    at: u64,
    /// The last number that this client heard.
    heard: u64,
    /// What this client holds: each object as it was sent to it last.
    sent: BTreeMap<Key, (u64, Arc<Value>)>,
    begun: bool,
}

impl Cursor {
    /// Follows a topic from the start, or from a number of this epoch.
    pub fn new(topic: Topic, from: Option<u64>) -> Self {
        Self {
            topic,
            at: from.unwrap_or(u64::MAX),
            heard: 0,
            sent: BTreeMap::new(),
            begun: false,
        }
    }

    pub fn topic(&self) -> &Topic {
        &self.topic
    }

    /// The last number of the topic that this client heard.
    pub fn heard(&self) -> u64 {
        self.heard
    }

    /// The frames that bring this client up to what is published now. Several changes of one object
    /// become one, at the place of the latest. A gap that can no longer be told sends the topic
    /// whole again, as for a client that comes with an old number.
    pub fn catch_up(&mut self, published: &Published, viewer: &Viewer) -> Vec<Value> {
        let state = published.topic(&self.topic);
        let mut frames = Vec::new();
        if !self.begun {
            self.begin(&state, viewer, &mut frames);
        } else if self.at < state.last {
            if state.knows(self.at) {
                self.go_on(&state, viewer, &mut frames);
            } else {
                self.sent.clear();
                self.begin(&state, viewer, &mut frames);
            }
        }
        frames
    }

    /// The first frames: the topic whole, or what changed since the client's number.
    fn begin(&mut self, state: &TopicState, viewer: &Viewer, frames: &mut Vec<Value>) {
        let since = Some(self.at).filter(|at| state.knows(*at));
        if since.is_none() {
            frames.push(json!({ "op": "reset", "topic": self.topic }));
        }
        let since = since.unwrap_or_default();
        let is_whole = !frames.is_empty();
        let mut changes: BTreeMap<u64, Value> = BTreeMap::new();
        for (key, entry) in &state.objects {
            if !is_for(entry.only_for.as_deref(), &viewer.device) {
                continue;
            }
            let value = viewer.sees(&entry.value);
            // What did not change since is what the client has.
            if is_whole || entry.number > since {
                changes.insert(entry.number, self.put_frame(key, entry, &value));
            }
            self.sent.insert(key.clone(), (entry.rev, value));
        }
        if !is_whole {
            changes.extend(self.drop_frames(state, since, viewer));
        }
        frames.extend(changes.into_values());
        frames.push(json!({ "op": "ready", "topic": self.topic, "n": state.last }));
        self.at = state.last;
        self.heard = state.last;
        self.begun = true;
    }

    fn go_on(&mut self, state: &TopicState, viewer: &Viewer, frames: &mut Vec<Value>) {
        let mut changes = self.drop_frames(state, self.at, viewer);
        let start = (
            std::ops::Bound::Excluded(self.at),
            std::ops::Bound::Unbounded,
        );
        for (number, key) in state.by_number.range(start) {
            let Some(entry) = state.objects.get(key) else {
                continue;
            };
            if !is_for(entry.only_for.as_deref(), &viewer.device) {
                continue;
            }
            changes.insert(*number, self.change_frame(key, entry, viewer));
        }
        self.at = state.last;
        if let Some((number, _)) = changes.last_key_value() {
            self.heard = *number;
        }
        frames.extend(changes.into_values());
    }

    /// What turns the object that this client has into this one, or the object whole.
    fn change_frame(&mut self, key: &Key, entry: &Entry, viewer: &Viewer) -> Value {
        let value = viewer.sees(&entry.value);
        let known = self.sent.get(key);
        let patch = known.and_then(|(base, before)| {
            let mut fields = patch(before, &value)?;
            let head = [
                ("op", json!("patch")),
                ("topic", json!(self.topic)),
                ("n", json!(entry.number)),
                ("kind", json!(*key.0)),
                ("id", json!(*key.1)),
                ("base", json!(base)),
                ("rev", json!(entry.rev)),
            ];
            fields.extend(head.map(|(name, value)| (name.to_owned(), value)));
            Some(Value::Object(fields))
        });
        let frame = patch.unwrap_or_else(|| self.put_frame(key, entry, &value));
        self.sent.insert(key.clone(), (entry.rev, value));
        frame
    }

    fn put_frame(&self, (kind, id): &Key, entry: &Entry, value: &Value) -> Value {
        json!({
            "op": "put", "topic": self.topic, "n": entry.number, "kind": **kind, "id": **id,
            "rev": entry.rev, "is": value,
        })
    }

    /// A frame for each object that is gone since this number and did not come back, behind what it
    /// was at the end for whoever has it on this connection.
    fn drop_frames(
        &mut self,
        state: &TopicState,
        since: u64,
        viewer: &Viewer,
    ) -> BTreeMap<u64, Value> {
        let mut frames = BTreeMap::new();
        let gone = state.drops.iter().filter(|gone| gone.number > since);
        for gone in gone.filter(|gone| is_for(gone.only_for.as_deref(), &viewer.device)) {
            let last = gone.last.as_ref();
            if let Some(last) = last.filter(|_| self.sent.contains_key(&gone.key)) {
                frames.insert(last.number, self.change_frame(&gone.key, last, viewer));
            }
            // What was never sent on this connection may still be held from the one before.
            self.sent.remove(&gone.key);
            frames.insert(gone.number, drop_frame(&self.topic, &gone.key, gone.number));
        }
        frames
    }
}

fn drop_frame(topic: &Topic, (kind, id): &Key, number: u64) -> Value {
    json!({ "op": "drop", "topic": topic, "n": number, "kind": **kind, "id": **id })
}

/// Whose eyes an object is shown to.
#[derive(Debug, Clone)]
pub struct Viewer {
    device: String,
    may_act: bool,
}

impl Viewer {
    pub fn of(caller: &Caller) -> Self {
        Self {
            device: caller.device().as_str().to_owned(),
            may_act: caller.rung == Rung::Desk,
        }
    }

    /// The object for this viewer: every action is closed for one that may only read.
    fn sees(&self, value: &Arc<Value>) -> Arc<Value> {
        if self.may_act {
            return Arc::clone(value);
        }
        let mut value = Value::clone(value);
        if let Some(can) = value.get_mut("can").and_then(Value::as_object_mut) {
            for allowed in can.values_mut() {
                *allowed = json!({ "why": "needs_right" });
            }
        }
        Arc::new(value)
    }
}

/// What turns one object into the other. A list of things with ids is changed entry by entry, any
/// other field is replaced whole. `None` when a field is gone: a patch can only make it null, which
/// is not the same, so the object is sent whole.
fn patch(before: &Value, after: &Value) -> Option<Map<String, Value>> {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return None;
    };
    if before.keys().any(|name| !after.contains_key(name)) {
        return None;
    }
    let mut parts: [Map<String, Value>; 4] = Default::default();
    let [set, upsert, remove, order] = &mut parts;
    for (name, value) in after {
        let old = before.get(name);
        if old == Some(value) || name == "rev" {
            continue;
        }
        let lists = old.and_then(entries).zip(entries(value));
        let Some((old, new)) = lists.filter(|(old, _)| !old.is_empty()) else {
            set.insert(name.clone(), value.clone());
            continue;
        };
        let changed: Vec<Value> = new
            .iter()
            .filter(|(id, entry)| !old.iter().any(|(other, was)| other == id && was == entry))
            .map(|(_, entry)| (*entry).clone())
            .collect();
        let has = |list: &[(&str, &Value)], id: &str| list.iter().any(|(other, _)| *other == id);
        let missing: Vec<&str> = old
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !has(&new, id))
            .collect();
        // What `remove` and `upsert` make of the old order; `order` is only for another one.
        let kept = old.iter().map(|(id, _)| *id).filter(|id| has(&new, id));
        let added = new.iter().map(|(id, _)| *id).filter(|id| !has(&old, id));
        let came: Vec<&str> = kept.chain(added).collect();
        let wanted: Vec<&str> = new.iter().map(|(id, _)| *id).collect();
        if came != wanted {
            order.insert(name.clone(), json!(wanted));
        }
        if !missing.is_empty() {
            remove.insert(name.clone(), json!(missing));
        }
        if !changed.is_empty() {
            upsert.insert(name.clone(), Value::Array(changed));
        }
    }
    let names = ["set", "upsert", "remove", "order"];
    Some(
        names
            .into_iter()
            .zip(parts)
            .filter(|(_, part)| !part.is_empty())
            .map(|(name, part)| (name.to_owned(), Value::Object(part)))
            .collect(),
    )
}

/// The entries of a list with their ids, `None` when it is no list of things with ids.
fn entries(value: &Value) -> Option<Vec<(&str, &Value)>> {
    value
        .as_array()?
        .iter()
        .map(|entry| Some((entry.get("id")?.as_str()?, entry)))
        .collect()
}

#[cfg(test)]
mod tests;
