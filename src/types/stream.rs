use std::{borrow::Cow, collections::BTreeMap, fmt};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use serde_json::json;

use super::{
    action::{Action, NewAction},
    common::{
        Error, Id, Json, Kind, KindAndObject, Object, Time, UnlistedWord, reads, shapes, tables,
    },
    item::ItemId,
    project::ProjectId,
    session::SessionId,
};

shapes! {
    union Frame by "op" {
        Open(FrameOpen) = "open",
        Reset(FrameReset) = "reset",
        Put(FramePut) = "put",
        Patch(FramePatch) = "patch",
        Drop(FrameDrop) = "drop",
        Ready(FrameReady) = "ready",
        Beat(FrameBeat) = "beat",
        Text(FrameText) = "text",
        Bye(FrameBye) = "bye",
        Actions(FrameActions) = "actions",
    }

    FrameOpen {
        stream: Id,
        epoch: String,
        now: Time,
    }

    FrameReset {
        topic: Topic,
    }

    FramePut {
        #[serde(flatten)]
        #[schemars(with = "KindAndObject")]
        is: Object,
        topic: Topic,
        n: u64,
        id: Id,
        rev: u64,
    }

    FramePatch {
        topic: Topic,
        n: u64,
        kind: Kind,
        id: Id,
        /// The revision of this object that this topic last sent to this client.
        base: u64,
        /// The revision it leads to.
        rev: u64,
        /// Each named top-level field, replaced whole. null is a value.
        set?: Json,
        /// For a list of things with ids: replace by id, or append. The key may be a path (`plan.items`).
        #[schemars(transform = each_has_an_id)]
        upsert?: BTreeMap<String, Vec<Json>>,
        remove?: BTreeMap<String, Vec<Id>>,
        /// The full order of a list, when it changed.
        order?: BTreeMap<String, Vec<Id>>,
    }

    FrameDrop {
        topic: Topic,
        n: u64,
        kind: Kind,
        id: Id,
    }

    FrameReady {
        topic: Topic,
        n: u64,
    }

    FrameBeat {
        /// Each topic's last number.
        last: BTreeMap<String, u64>,
    }

    /// Words as they are written. Not counted by `n`, never replayed: the item's own put is the truth.
    FrameText {
        topic: Topic,
        item: ItemId,
        /// Offset in UTF-16 code units at which `add` stands. A gap means: wait for the item.
        from: u64,
        #[schemars(extend("x-lives" = "live"))]
        add: String,
        /// Which text of the answer it belongs to; each has offsets of its own.
        #[schemars(extend("default" = "text"))]
        part?: FrameTextPart,
    }

    enum FrameTextPart { Text = "text", Thinking = "thinking" }

    FrameBye {
        why: FrameByeWhy,
        back_in_s?: Option<u64>,
    }

    enum FrameByeWhy {
        Stopping = "stopping", Updating = "updating", Removed = "removed", TooSlow = "too_slow",
    }

    /// Only over the WebSocket: the answer to one ClientFrame `actions`, what POST /actions would have answered.
    FrameActions {
        /// `tag` of the request.
        tag?: Option<String>,
        actions: Vec<Action>,
        error?: Option<Error>,
    }

    /// What a client sends over the WebSocket.
    union ClientFrame by "op" {
        Topics(ClientFrameTopics) = "topics",
        Shows(ClientFrameShows) = "shows",
        Actions(ClientFrameActions) = "actions",
    }

    ClientFrameTopics {
        add?: Vec<TopicFrom>,
        drop?: Vec<Topic>,
    }

    ClientFrameShows {
        session: Option<SessionId>,
        front?: bool,
    }

    ClientFrameActions {
        tag?: Option<String>,
        actions: Vec<NewAction>,
        stop_on_refusal?: bool,
    }

    TopicFrom {
        topic: Topic,
        /// The last number after which `ready` came, null for a snapshot.
        n?: Option<u64>,
    }
}

/// A list of objects that a client can follow. A topic of a newer build is kept as it was
/// written; asking for it is an error of the request.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Topic {
    Inbox,
    Sessions,
    Agents,
    Terminals,
    Profiles,
    Speed,
    Automations,
    Services,
    Jobs,
    Devices,
    Settings,
    Actions,
    /// One session whole, with its items.
    Chat(SessionId),
    /// The words of one session as they are written.
    Text(SessionId),
    Project(ProjectId),
    Unlisted(UnlistedWord),
}

/// The topics that are one word.
const PLAIN_TOPICS: [(&str, Topic); 12] = [
    ("inbox", Topic::Inbox),
    ("sessions", Topic::Sessions),
    ("agents", Topic::Agents),
    ("terminals", Topic::Terminals),
    ("profiles", Topic::Profiles),
    ("speed", Topic::Speed),
    ("automations", Topic::Automations),
    ("services", Topic::Services),
    ("jobs", Topic::Jobs),
    ("devices", Topic::Devices),
    ("settings", Topic::Settings),
    ("actions", Topic::Actions),
];

impl Topic {
    /// Reads any topic.
    pub fn read(text: &str) -> Self {
        let plain = || {
            let (_, topic) = PLAIN_TOPICS.into_iter().find(|(word, _)| *word == text)?;
            Some(topic)
        };
        let of_one = || {
            let (word, id) = text.split_once(':')?;
            match word {
                "chat" => SessionId::new(id).ok().map(Self::Chat),
                "text" => SessionId::new(id).ok().map(Self::Text),
                "project" => ProjectId::new(id).ok().map(Self::Project),
                _ => None,
            }
        };
        plain()
            .or_else(of_one)
            .unwrap_or_else(|| Self::Unlisted(UnlistedWord::new(text)))
    }
}

impl fmt::Display for Topic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Chat(session) => write!(f, "chat:{session}"),
            Self::Text(session) => write!(f, "text:{session}"),
            Self::Project(project) => write!(f, "project:{project}"),
            Self::Unlisted(word) => f.write_str(word.as_str()),
            plain => PLAIN_TOPICS
                .iter()
                .find(|(_, topic)| topic == plain)
                .map_or(Ok(()), |(word, _)| f.write_str(word)),
        }
    }
}

impl Serialize for Topic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unlisted(word) => word.serialize(serializer),
            listed => serializer.collect_str(listed),
        }
    }
}

impl<'de> Deserialize<'de> for Topic {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| Self::read(&text))
    }
}

impl JsonSchema for Topic {
    fn schema_name() -> Cow<'static, str> {
        "Topic".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let plain = PLAIN_TOPICS.map(|(word, _)| word).join("|");
        json_schema!({
            "type": "string",
            "pattern": format!(
                "^({plain}|chat:[^@,\\[\\]]{{1,128}}|text:[^@,\\[\\]]{{1,128}}|project:[^@,\\[\\]]{{1,128}})$"
            ),
            "x-domain": module_path!(),
        })
    }
}

/// What `upsert` puts into a list is found again by its id.
fn each_has_an_id(lists: &mut Schema) {
    if let Some(thing) = lists.pointer_mut("/additionalProperties/items") {
        *thing = json!({ "type": "object", "required": ["id"] });
    }
}

reads! {
    "GET /stream" (Read)
    query {
        topics: "list, each `<topic>` or `<topic>@<n>`", epoch: "string",
        beat: "seconds, 15 to 1500; 25 when left out", pace: "ms between two speeds",
    }
    gives "Frame, as an event stream; with `Upgrade: websocket` the same frames as text messages"
    also [Frame, ClientFrame]
    /// Over the WebSocket: ClientFrame `topics`.
    "POST /stream/{stream}/topics" (Read) takes { add: ["TopicFrom"], drop: ["Topic"] }
    /// What the person has in sight now. Counts only from a device with `control`. Over the WebSocket: ClientFrame `shows`.
    "POST /stream/{stream}/shows" (Read) takes { session: "Id or null", front: "boolean" }
}

tables!(reads);
