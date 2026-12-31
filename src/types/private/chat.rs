//! What the engine keeps of the chats: which files there are, how far each was read, and where every
//! item stands. Of a chat's words only those that a card shows are in here, masked.

use std::{collections::BTreeMap, ops::Range};

use serde::{Deserialize, Serialize};

use crate::types::common::Time;

/// The number under which a file of a chat is kept.
pub type FileNumber = u32;

/// A file, whatever its path is: the disk, its number there, and when it was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct FileId {
    pub disk: u64,
    pub node: u64,
    /// Milliseconds since 1970. It keeps a number that the system gives again from being taken for
    /// the old file.
    pub born: i64,
}

/// A file of a chat, and up to where it was read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatFile {
    pub path: String,
    pub id: FileId,
    /// The [`Chat::id`] that it belongs to.
    pub chat: String,
    /// When it was changed last, as the system says, and how long it was, before it was read last. As
    /// long as both stay there is nothing to read.
    pub changed: i64,
    pub len: u64,
    /// Every byte before this one was read, and it begins a line.
    pub read: u64,
    /// A digest of the last bytes before that place: other bytes there are another file.
    pub check: u64,
}

/// One conversation as its files show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    /// The id of its session.
    pub id: String,
    /// Its pages stand under this number.
    pub number: u32,
    /// Grows with every change.
    pub rev: u64,
    /// The harness's own id.
    pub name: String,
    /// The session whose helper it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The one that was made first stands first.
    pub files: Vec<FileNumber>,
    /// Whether each of them was read to its end.
    pub is_whole: bool,
    /// The place and the id of the prompt or answer that began last: more words may come.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub begun: Option<(u64, String)>,
    /// When one of the files was changed last.
    pub changed: Option<Time>,
    pub card: Card,
    pub known: Known,
}

impl Chat {
    /// Its last sign of life: what its lines say, else what its files do.
    pub fn active(&self) -> Option<Time> {
        self.card.active.or(self.changed)
    }
}

/// What a card shows of a chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub title: Option<String>,
    /// Whether a person gave the title.
    pub is_named: bool,
    pub first: Option<Words>,
    pub last: Option<Words>,
    pub folder: String,
    pub branch: String,
    /// The harness's name for this kind of helper.
    pub agent: Option<String>,
    /// The step of the parent that started it.
    pub call: Option<String>,
    /// The chat that it was copied out of, and the last item of the copy.
    pub fork: Option<(String, String)>,
    /// Whether a program wrote the prompts. `None` until a line says so.
    pub by_program: Option<bool>,
    pub started: Option<Time>,
    pub active: Option<Time>,
    /// The tokens that the last reply was given.
    pub context: u64,
}

/// A few words, and who said them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Words {
    pub is_person: bool,
    pub text: String,
    pub at: Time,
    pub item: String,
}

/// What a reader has to know of the lines before, to read the next one. A page keeps the one that
/// stood at its start, so it is read without the lines before it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// The place of the last item. The first one has 1.
    pub places: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Time>,
    /// The turn that runs, or ran last.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub turn: String,
    /// The number that the harness gave the person's last prompt.
    pub prompt: u64,
    pub model: String,
    pub effort: String,
    pub mode: String,
    /// The reply whose lines are being read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<OpenReply>,
    /// The tokens of the turn's replies before that one.
    pub spent: u64,
    /// The place of the turn's end, once it is there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
    /// The calls without a result, and their places.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub calls: BTreeMap<String, u64>,
    /// When the last line came that a reply may answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked: Option<Time>,
}

impl Known {
    /// Whether a later line may change the item at this place.
    pub fn is_open(&self, place: u64) -> bool {
        let answer = self.reply.as_ref().and_then(|reply| reply.answer);
        let mut open = self.calls.values().chain(&answer).chain(&self.end);
        open.any(|open| *open == place)
    }
}

/// A reply of which more lines may come.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenReply {
    pub id: String,
    /// Where its words stand, once it has some.
    pub answer: Option<u64>,
    /// The most that one of its lines counted.
    pub tokens: u64,
}

/// Lines that follow one another in a file: where they begin, and how many bytes they are.
pub type Lines = (FileNumber, u64, u64);

/// Up to 40 items that follow one another.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatPage {
    /// The place of its first item.
    pub first: u64,
    pub count: u64,
    /// Everything that its items are made from, in order, and nothing else.
    pub lines: Vec<Lines>,
    /// Four signs of a digest of each item's id, one after the other.
    pub ids: String,
    /// What was known before its first line.
    pub before: Known,
}

impl ChatPage {
    /// The places of its items.
    pub fn places(&self) -> Range<u64> {
        self.first..self.first + self.count
    }
}

/// One line of a reply, with its counts as they were written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    /// The harness's id of the reply. Several lines can have it, in several files.
    pub id: String,
    pub model: String,
    pub at: Option<Time>,
    /// When the last line came that it may answer.
    pub asked: Option<Time>,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// All of it. The parts for 5 minutes and for an hour are 0 where the line does not tell.
    pub cache_write: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub is_fast: bool,
}

/// What a look at one chat changes.
#[derive(Debug, Default)]
pub struct ChatChange {
    pub chat: Chat,
    /// None of its files is there any more.
    pub is_gone: bool,
    /// It was read from its first line again: its pages go before the new ones come.
    pub is_anew: bool,
    pub files: Vec<(FileNumber, ChatFile)>,
    pub gone_files: Vec<FileNumber>,
    /// The pages that changed.
    pub pages: Vec<ChatPage>,
    /// Every line of a reply that was read, with its file. Nothing keeps them yet.
    pub replies: Vec<(FileNumber, Reply)>,
    /// The lines that were read. `None` when nobody looked at the chat as they were.
    pub lines: Option<Vec<Vec<u8>>>,
}

/// What one look at the chats changes, all of it or nothing.
#[derive(Debug, Default)]
pub struct ChatBatch {
    pub chats: Vec<ChatChange>,
    /// Files that have another path or are new, whether or not they were read.
    pub files: Vec<(FileNumber, ChatFile)>,
}

/// Which chats a list wants.
#[derive(Debug, Clone, Default)]
pub struct ChatQuery {
    /// Helpers too.
    pub every_role: bool,
    pub parent: Option<String>,
    /// Those that stand behind this one: its last sign of life, and its id.
    pub before: Option<(i64, String)>,
    pub limit: usize,
}
