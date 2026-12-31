//! The tables of the chats. Everything in them can be made again from the chat files.
//!
//! | table | key | value |
//! |---|---|---|
//! | `chat_files` | the file's number | a [`ChatFile`] |
//! | `chats` | the session's id | a [`Chat`] |
//! | `chats_at` | its last sign of life, its id | nothing |
//! | `chat_pages` | the chat's number, the place of the first item | a [`ChatPage`] |

use std::collections::BTreeMap;

use redb::{
    Key, ReadOnlyTable, ReadableDatabase, ReadableTable, TableDefinition, TableHandle, Value,
};
use serde::de::DeserializeOwned;

use super::{Database, Error, VERSIONS, seal, to_read, to_write, unseal};
use crate::{
    platform::seam,
    types::{
        common::Time,
        private::chat::{Chat, ChatBatch, ChatFile, ChatPage, ChatQuery, FileNumber},
    },
};

const FILES: TableDefinition<'_, u32, &[u8]> = TableDefinition::new("chat_files");
const CHATS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("chats");
const CHATS_AT: TableDefinition<'_, (i64, &str), ()> = TableDefinition::new("chats_at");
const PAGES: TableDefinition<'_, (u32, u64), &[u8]> = TableDefinition::new("chat_pages");

/// The number of the reader that wrote these tables. A reader of another number reads the chats
/// anew: raise it when a line becomes other items, or a row means something else.
pub(super) const READER_VERSION: u64 = 1;

fn active(chat: &Chat) -> i64 {
    chat.active().map_or(0, Time::as_millis)
}

/// What a row of this table holds.
fn read<T: DeserializeOwned>(
    table: &impl TableHandle,
    key: &impl ToString,
    body: &[u8],
) -> Result<T, Error> {
    unseal(body).ok_or_else(|| Error::Unreadable {
        table: table.name().to_owned(),
        key: key.to_string(),
    })
}

impl Database {
    /// Writes what a look at the chats changed, all of it or nothing.
    pub fn write_chats(&self, batch: &ChatBatch) -> Result<(), Error> {
        self.with(|database| {
            let transaction = database.begin_write()?;
            {
                let mut files = to_write(&transaction, FILES)?;
                let mut pages = to_write(&transaction, PAGES)?;
                let mut chats = to_write(&transaction, CHATS)?;
                let mut at = to_write(&transaction, CHATS_AT)?;
                let read = batch.chats.iter().flat_map(|change| &change.files);
                for (number, file) in batch.files.iter().chain(read) {
                    files.insert(number, seal(file)?.as_slice())?;
                }
                for change in &batch.chats {
                    let chat = &change.chat;
                    for number in &change.gone_files {
                        files.remove(number)?;
                    }
                    match chats.remove(&*chat.id)?.map(|body| unseal(body.value())) {
                        Some(Some(before)) => drop(at.remove((active(&before), &*chat.id))?),
                        // Nobody can say under which time it stood.
                        Some(None) => at.retain(|(_, id), ()| id != chat.id)?,
                        None => {}
                    }
                    if change.is_gone || change.is_anew {
                        let every = (chat.number, 0)..=(chat.number, u64::MAX);
                        pages.retain_in(every, |_, _| false)?;
                    }
                    if !change.is_gone {
                        chats.insert(&*chat.id, seal(chat)?.as_slice())?;
                        at.insert((active(chat), &*chat.id), ())?;
                    }
                    for page in &change.pages {
                        pages.insert((chat.number, page.first), seal(page)?.as_slice())?;
                    }
                }
            }
            seam::reach(seam::CHATS_WRITING);
            transaction.commit()?;
            seam::reach(seam::CHATS_WRITTEN);
            Ok(())
        })
    }

    /// Empties the tables of the chats, which are read anew then.
    pub fn clear_chats(&self) -> Result<(), Error> {
        self.with(|database| {
            let transaction = database.begin_write()?;
            to_write(&transaction, FILES)?.retain(|_, _| false)?;
            to_write(&transaction, CHATS)?.retain(|_, _| false)?;
            to_write(&transaction, CHATS_AT)?.retain(|_, ()| false)?;
            to_write(&transaction, PAGES)?.retain(|_, _| false)?;
            transaction.commit()?;
            Ok(())
        })
    }

    /// Runs `work` on a table. One that was never written to has nothing.
    fn on<K: Key + 'static, V: Value + 'static, T: Default>(
        &self,
        table: TableDefinition<'_, K, V>,
        work: impl FnOnce(&ReadOnlyTable<K, V>) -> Result<T, redb::Error>,
    ) -> Result<T, Error> {
        self.with(|database| {
            let table = to_read(&database.begin_read()?, table)?;
            table.as_ref().map_or_else(|| Ok(T::default()), work)
        })
    }

    /// Every file of a chat that is known. Tables that a reader of another number wrote are
    /// unreadable as a whole.
    pub fn chat_files(&self) -> Result<BTreeMap<FileNumber, ChatFile>, Error> {
        let version = self.on(VERSIONS, |table| {
            Ok(table.get(FILES.name())?.map(|version| version.value()))
        })?;
        if let Some(version) = version.filter(|version| *version != READER_VERSION) {
            return Err(Error::Unreadable {
                table: VERSIONS.name().to_owned(),
                key: format!("{} {version}", FILES.name()),
            });
        }
        let files = self.on(FILES, |table| {
            let files = table.iter()?.map(|row| {
                let (number, body) = row?;
                let number = number.value();
                Ok(read(&FILES, &number, body.value()).map(|file| (number, file)))
            });
            files.collect::<Result<Vec<_>, redb::Error>>()
        })?;
        files.into_iter().collect()
    }

    /// The paths of a chat's files.
    pub fn chat_paths(&self, chat: &Chat) -> Result<BTreeMap<FileNumber, String>, Error> {
        let files = self.on(FILES, |table| {
            let mut files = Vec::new();
            for number in &chat.files {
                let file = table.get(number)?;
                files.extend(file.map(|body| {
                    let file = read::<ChatFile>(&FILES, number, body.value());
                    file.map(|file| (*number, file.path))
                }));
            }
            Ok(files)
        })?;
        files.into_iter().collect()
    }

    pub fn chat(&self, id: &str) -> Result<Option<Chat>, Error> {
        let chat = self.on(CHATS, |table| {
            Ok(table.get(id)?.map(|body| read(&CHATS, &id, body.value())))
        })?;
        chat.transpose()
    }

    /// The page that holds this place, or the last one before it.
    pub fn chat_page(&self, chat: u32, place: u64) -> Result<Option<ChatPage>, Error> {
        let page = self.on(PAGES, |table| {
            let last = table.range((chat, 0)..=(chat, place))?.next_back();
            let page = last.transpose()?;
            Ok(page.map(|(key, body)| read(&PAGES, &format!("{:?}", key.value()), body.value())))
        })?;
        page.transpose()
    }

    /// Every page of a chat, in order.
    pub fn chat_pages(&self, chat: u32) -> Result<Vec<ChatPage>, Error> {
        let pages = self.on(PAGES, |table| {
            let pages = table.range((chat, 0)..=(chat, u64::MAX))?.map(|row| {
                let (key, body) = row?;
                Ok(read(&PAGES, &format!("{:?}", key.value()), body.value()))
            });
            pages.collect::<Result<Vec<_>, redb::Error>>()
        })?;
        pages.into_iter().collect()
    }

    /// The chats that a list wants, the one that was at work last first.
    pub fn chats(&self, query: &ChatQuery) -> Result<Vec<Chat>, Error> {
        let is_wanted = |chat: &Chat| match &query.parent {
            Some(parent) => chat.parent.as_ref() == Some(parent),
            None => query.every_role || chat.parent.is_none(),
        };
        let wanted = self.with(|database| {
            let transaction = database.begin_read()?;
            let mut wanted = Vec::new();
            let (Some(chats), Some(at)) = (
                to_read(&transaction, CHATS)?,
                to_read(&transaction, CHATS_AT)?,
            ) else {
                return Ok(wanted);
            };
            let (time, id) = query.before.clone().unwrap_or((i64::MAX, String::new()));
            for row in at.range(..(time, &*id))?.rev() {
                if wanted.len() >= query.limit {
                    break;
                }
                let key = row?.0;
                let id = key.value().1;
                let chat = chats.get(id)?.map(|body| read(&CHATS, &id, body.value()));
                wanted.extend(chat.filter(|chat| chat.as_ref().map_or(true, is_wanted)));
            }
            Ok(wanted)
        })?;
        wanted.into_iter().collect()
    }
}
