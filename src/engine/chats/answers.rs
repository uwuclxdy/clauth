//! What clients are told about chats: the list, a session, a page of its items, its raw rows, the
//! rest of a text, and the topic of a chat while somebody looks at it.
//!
//! The list and a session come out of the database alone. A page reads the lines of its items. So
//! does the topic at the first look; from then on it takes the lines that the reader reads.

use std::{
    collections::BTreeSet,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    sync::{Arc, Mutex},
};

use super::{Ask, Engine, Event, MOST, Phase, failed, held, short};
use crate::{
    core::{
        item::{self, for_answer, for_page},
        session::of_chat,
    },
    engine::{blocking, run::joined},
    harness::chat::Showing,
    platform::open_to_read,
    store::{self, Database},
    types::{
        common::{Extra, Kind, Time, parse_chat_ref},
        item::ItemPage,
        private::chat::{Chat, ChatChange, ChatQuery},
        session::{Session, SessionId, SessionPage},
        stream::Topic,
    },
};

/// The most sessions of one answer.
const SESSIONS: usize = 100;
/// The most items that a client may ask for at once.
const LARGEST: u64 = 100;

/// Why there is no answer about a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoChat {
    NotFound,
    /// It was not read yet, or cannot be read at the moment.
    NotNow,
    /// The item that `around` names is not in the chat.
    NoItem(String),
}

/// Which items of a chat are wanted.
#[derive(Debug, Clone, Default)]
pub struct ItemsQuery {
    /// Those below this place.
    pub before: Option<u64>,
    /// Those from this place on.
    pub from: Option<u64>,
    /// Those beside this item.
    pub around: Option<String>,
    /// A client that has a number of the stream begins anew: the newest ones, marked so.
    pub is_reset: bool,
    pub limit: Option<u64>,
}

/// A chat that somebody looks at.
#[derive(Debug, Default)]
pub(super) struct Looked {
    /// How many look.
    by: u32,
    open: Arc<Mutex<Option<Open>>>,
}

/// What of a topic is still being written: the only items that a later line changes. They are kept,
/// so that a change costs its own lines and none before.
#[derive(Debug)]
struct Open {
    /// Up to which revision of the chat the topic is.
    rev: u64,
    showing: Showing,
}

/// Somebody looks at a chat, for as long as this lives.
#[derive(Debug)]
pub struct Looking {
    engine: Engine,
    chat: SessionId,
}

impl Drop for Looking {
    fn drop(&mut self) {
        let mut looked_at = held(&self.engine.0.chats.looked_at);
        let Some(looked) = looked_at.get_mut(self.chat.as_str()) else {
            return;
        };
        looked.by -= 1;
        if looked.by == 0 {
            looked_at.remove(self.chat.as_str());
            // With a full line its topic stays as it is until somebody looks at it again.
            drop(self.engine.0.asks.try_send(self.engine.left(&self.chat)));
        }
    }
}

/// Why a look into the database gave nothing.
enum Nothing {
    Chat(NoChat),
    Store(store::Error),
}

impl From<NoChat> for Nothing {
    fn from(why: NoChat) -> Self {
        Self::Chat(why)
    }
}

impl From<store::Error> for Nothing {
    fn from(error: store::Error) -> Self {
        Self::Store(error)
    }
}

/// Items of a chat, whole, and the lines that they were made from, each once.
struct Shown {
    showing: Showing,
    rows: Vec<Vec<u8>>,
}

impl Engine {
    /// Puts something that happened beside the loop into it.
    pub(super) async fn tell(&self, event: Event) {
        // When the loop is gone, so is the engine.
        drop(self.0.asks.send(Ask::News(event)).await);
    }

    /// Lets the loop open the database again.
    pub(super) async fn cannot_read(&self, error: store::Error) {
        let (tell, told) = tokio::sync::oneshot::channel();
        drop(self.0.asks.send(Ask::Unreadable(error, tell)).await);
        drop(told.await);
    }

    fn left(&self, chat: &SessionId) -> Ask {
        let session = chat.clone();
        Ask::News(Event::Item(self.entered(item::Event::Left { session })))
    }

    /// Keeps the topic of this chat for as long as the answer lives. It is filled when this returns.
    pub async fn look_into(&self, chat: &SessionId) -> Looking {
        held(&self.0.chats.looked_at)
            .entry(chat.to_string())
            .or_default()
            .by += 1;
        let looking = Looking {
            engine: self.clone(),
            chat: chat.clone(),
        };
        if self.show_newest(chat.as_str(), None).await {
            let topic = Topic::Chat(chat.clone());
            let mut published = self.follow();
            tokio::select! {
                // The sender lives in `self`, so it cannot be gone.
                _ = published.wait_for(|now| now.first_of(&topic, &Kind::Session).is_some()) => {}
                () = self.reached(Phase::Bye) => {}
            }
        }
        looking
    }

    /// Brings the topic of a chat up to what was read, when somebody looks at it: with the lines of
    /// this change when it is all that the topic lacks, else from the file. Whether there is such a
    /// chat.
    pub(super) async fn show_newest(&self, chat: &str, change: Option<ChatChange>) -> bool {
        let looked_at = held(&self.0.chats.looked_at)
            .get(chat)
            .map(|looked| Arc::clone(&looked.open));
        let (Some(open), Ok(id)) = (looked_at, SessionId::new(chat)) else {
            return false;
        };
        let engine = self.clone();
        let shown = self.look_up(chat, move |database| {
            // Held until the loop has the news, so a look that began earlier never ends later.
            let mut open = held(&open);
            let topic = Topic::Chat(id.clone());
            let is_there = open.is_some()
                || engine
                    .0
                    .published
                    .borrow()
                    .first_of(&topic, &Kind::Session)
                    .is_some();
            // The loop takes them from its line and never waits for this thread.
            let tell = |ask| drop(engine.0.asks.blocking_send(ask));
            let found = database.chat(id.as_str())?;
            let Some((session, chat)) = found.and_then(|chat| Some((of_chat(&chat)?, chat))) else {
                *open = None;
                if is_there {
                    tell(engine.left(&id));
                }
                return Err(NoChat::NotFound.into());
            };
            let first = (chat.known.places + 1).saturating_sub(MOST).max(1);
            let was_read_anew = change.as_ref().is_some_and(|change| change.is_anew);
            let kept = open.take().filter(|_| !was_read_anew);
            let lines = change.and_then(|change| change.lines);
            let (is_anew, mut showing) = match (kept, lines) {
                (Some(kept), _) if kept.rev == chat.rev => {
                    *open = Some(kept);
                    return Ok(());
                }
                (Some(mut kept), Some(lines)) if kept.rev + 1 == chat.rev => {
                    kept.showing.works_in(&chat.card.folder);
                    for line in lines {
                        kept.showing.read(&line, &(first..u64::MAX));
                    }
                    kept.showing.settle();
                    (false, kept.showing)
                }
                _ => {
                    let shown = shown(database, &chat, first..chat.known.places + 1)?;
                    (is_there, shown.showing)
                }
            };
            showing.items.retain(|place, _| *place >= first);
            showing.questions.retain(|place, _| *place >= first);
            let items = showing.items.values().cloned().map(for_answer);
            let questions = showing.questions.values().cloned().map(for_answer);
            let event = item::Event::Read {
                session: Box::new(session),
                items: engine.taken(id.as_str(), items),
                questions: engine.taken(id.as_str(), questions),
                is_anew,
            };
            tell(Ask::News(Event::Item(engine.entered(event))));
            let known = &showing.known;
            showing.items.retain(|place, _| known.is_open(*place));
            showing.questions.retain(|place, _| known.is_open(*place));
            *open = Some(Open {
                rev: chat.rev,
                showing,
            });
            if !held(&engine.0.chats.looked_at).contains_key(id.as_str()) {
                // The last who looked left meanwhile.
                tell(engine.left(&id));
            }
            Ok(())
        });
        shown.await.is_ok()
    }

    /// What the contract takes of these. The rest is a mistake of this build, and a line in the log.
    fn taken<T>(
        &self,
        chat: &str,
        made: impl Iterator<Item = Result<T, serde_json::Error>>,
    ) -> Vec<T> {
        let log = |error: &serde_json::Error| self.log(&failed(format!("{chat}: {error}")));
        made.filter_map(|made| made.inspect_err(log).ok()).collect()
    }

    /// Asks the database about a chat, on a thread for that. One with a row that cannot be read is
    /// read again.
    async fn look_up<T: Send + 'static>(
        &self,
        chat: &str,
        work: impl FnOnce(&Database) -> Result<T, Nothing> + Send + 'static,
    ) -> Result<T, NoChat> {
        let database = self.0.database.get().cloned().ok_or(NoChat::NotNow)?;
        let found = joined(blocking(move || work(&database)).await);
        match found.map_err(Nothing::Store).flatten() {
            Ok(found) => return Ok(found),
            Err(Nothing::Chat(why)) => return Err(why),
            Err(Nothing::Store(store::Error::Unreadable { table, key })) => {
                // A list does not know the chat, and of its table the key is the chat.
                let chat = if table == "chats" { &key } else { chat };
                self.log(&failed(format!("{chat}: {table} {key} cannot be read")));
                held(&self.0.chats.again).insert(chat.to_owned());
                self.0.chats.wake.notify_one();
            }
            Err(Nothing::Store(error)) => self.cannot_read(error).await,
        }
        Err(NoChat::NotNow)
    }

    pub async fn sessions(&self, mut query: ChatQuery) -> Result<SessionPage, NoChat> {
        let whole = *held(&self.0.chats.waiting) == Some(BTreeSet::new());
        let limit = query.limit.min(SESSIONS);
        query.limit = limit + 1;
        let chats = self.look_up("", move |database| Ok(database.chats(&query)?));
        let mut chats = chats.await?;
        let has_more = chats.len() > limit;
        chats.truncate(limit);
        let next = chats.last().filter(|_| has_more).map(|chat| {
            let at = chat.active().map_or(0, Time::as_millis);
            format!("{at}_{}", chat.id)
        });
        Ok(SessionPage {
            sessions: chats.iter().filter_map(of_chat).collect(),
            next,
            whole,
            extra: Extra::default(),
        })
    }

    pub async fn session(&self, id: &str) -> Result<Session, NoChat> {
        of_chat(&self.chat(id).await?).ok_or(NoChat::NotFound)
    }

    async fn chat(&self, id: &str) -> Result<Chat, NoChat> {
        let asked = id.to_owned();
        // Asked first: what is read meanwhile is there then.
        let waits = self.waits(id);
        let found = self.look_up(id, move |database| Ok(database.chat(&asked)?));
        let missing = if waits {
            NoChat::NotNow
        } else {
            NoChat::NotFound
        };
        found.await?.ok_or(missing)
    }

    /// Whether the chat may have more than what was read of it.
    fn waits(&self, chat: &str) -> bool {
        let waiting = held(&self.0.chats.waiting);
        waiting
            .as_ref()
            .is_none_or(|waiting| waiting.contains(chat))
    }

    /// A page of a chat. One that names no `limit` is the page of the store that holds the place
    /// before it, so that no line is read that is not shown.
    pub async fn items(&self, id: &str, query: ItemsQuery) -> Result<ItemPage, NoChat> {
        let reset = query.is_reset.then_some(true);
        let (chat, near, shown) = self.pages(id, query).await?;
        let Showing {
            items,
            mut questions,
            ..
        } = shown.showing;
        let page = for_page(items, near);
        questions.retain(|place, _| page.contains_key(place));
        let first = page.keys().next().filter(|first| **first > 1);
        let last = page.keys().next_back();
        let last = last.filter(|last| **last < chat.known.places);
        Ok(ItemPage {
            older: first.map(ToString::to_string),
            newer: last.map(|last| (last + 1).to_string()),
            items: self.taken(id, page.into_values()),
            questions: self.taken(id, questions.into_values().map(for_answer)),
            reset,
            whole: chat.is_whole && !self.waits(id),
            extra: Extra::default(),
        })
    }

    /// The lines that the items of a page were made from, as the harness wrote them: a JSON array.
    pub async fn raw(&self, id: &str, query: ItemsQuery) -> Result<Vec<u8>, NoChat> {
        let (_, _, shown) = self.pages(id, query).await?;
        Ok([b"[", &*shown.rows.join(&b","[..]), b"]"].concat())
    }

    /// A text that an item has only the beginning of, with its media type.
    pub async fn text_behind(&self, reference: &str) -> Result<(String, String), NoChat> {
        let (chat, place, part) = parse_chat_ref(reference).ok_or(NoChat::NotFound)?;
        let query = ItemsQuery {
            from: Some(place),
            limit: Some(1),
            ..ItemsQuery::default()
        };
        let (_, _, mut shown) = self.pages(chat, query).await?;
        let item = shown.showing.items.remove(&place);
        let mut item = item.ok_or(NoChat::NotFound)?;
        item::mask_all(&mut item);
        let (media, text) = match part {
            "text" | "say" => ("text/markdown", item[part].as_str().map(ToOwned::to_owned)),
            "files" => ("application/json", Some(item["files"][0].to_string())),
            _ => (
                item[part]["media"].as_str().unwrap_or("text/plain"),
                item[part]["preview"].as_str().map(ToOwned::to_owned),
            ),
        };
        let text = text.filter(|text| text != "null").ok_or(NoChat::NotFound)?;
        Ok((media.to_owned(), text))
    }

    /// The items that a query wants, and the place that it wants them near to.
    async fn pages(&self, id: &str, query: ItemsQuery) -> Result<(Chat, u64, Shown), NoChat> {
        let chat = self.chat(id).await?;
        let limit = query.limit.map(|limit| limit.min(LARGEST));
        let look = self.look_up(id, move |database| {
            if let Some(item) = query.around {
                let sign = short(&item);
                for page in database.chat_pages(chat.number)? {
                    let mut signs = page.ids.as_bytes().chunks(4);
                    if !signs.any(|other| other == sign.as_bytes()) {
                        continue;
                    }
                    let shown = shown(database, &chat, page.places())?;
                    let mut items = shown.showing.items.iter();
                    let place = items.find(|(_, made)| made["id"] == *item);
                    if let Some(place) = place.map(|(place, _)| *place) {
                        return Ok((chat, place, shown));
                    }
                }
                return Err(NoChat::NoItem(item).into());
            }
            let end = chat.known.places + 1;
            let page_at = |place| database.chat_page(chat.number, place);
            let (near, places) = if let Some(from) = query.from {
                let last = match limit {
                    Some(limit) => from.saturating_add(limit),
                    None => page_at(from)?.map_or(from, |page| page.places().end),
                };
                (from, from..last.min(end))
            } else {
                let before = query.before.unwrap_or(end).clamp(1, end);
                let first = match limit {
                    Some(limit) => before.saturating_sub(limit).max(1),
                    None => page_at(before - 1)?.map_or(before, |page| page.first),
                };
                (before, first..before)
            };
            let shown = shown(database, &chat, places)?;
            Ok((chat, near, shown))
        });
        look.await
    }
}

/// Reads the lines of these places and makes their items.
fn shown(database: &Database, chat: &Chat, places: Range<u64>) -> Result<Shown, Nothing> {
    let paths = database.chat_paths(chat)?;
    let mut showing = Showing::new(chat);
    // Two pages may share a line.
    let (mut rows, mut seen) = (Vec::new(), BTreeSet::new());
    let mut place = places.start;
    while place < places.end
        && let Some(page) = database.chat_page(chat.number, place)?
        && page.places().contains(&place)
    {
        let wanted = place..page.places().end.min(places.end);
        showing.known = page.before;
        for (file, mut at, len) in page.lines {
            let run = paths
                .get(&file)
                .map(|path| bytes_of(Path::new(path), at, len));
            let Some(Ok(run)) = run else {
                return Err(NoChat::NotNow.into());
            };
            for line in run.split_inclusive(|byte| *byte == b'\n') {
                if showing.read(line, &wanted) && seen.insert((file, at)) {
                    rows.push(line.trim_ascii().to_vec());
                }
                at += u64::try_from(line.len()).unwrap_or_default();
            }
        }
        place = wanted.end;
    }
    showing.known = chat.known.clone();
    showing.settle();
    Ok(Shown { showing, rows })
}

fn bytes_of(path: &Path, from: u64, len: u64) -> io::Result<Vec<u8>> {
    let mut file = open_to_read(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}
