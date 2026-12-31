//! The one reader of the chats that the harnesses write. It reads each byte once and remembers its
//! place; everybody else reads what it made.
//!
//! What a look found stands in one commit: the pages, the card, and how far each file was read. A
//! process that is ended at any moment leaves a state from which reading goes on.

mod answers;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::de::IgnoredAny;
use tokio::sync::Notify;

use answers::Looked;
pub use answers::{ItemsQuery, Looking, NoChat};

use super::{Ask, Engine, LogEvent, Phase, blocking};
use crate::{
    core::{
        Event,
        item::{self, MOST},
        session::for_card,
    },
    harness::chat::{By, Heard, Source, What, about_helper, read, source_of, well_formed},
    platform::{Found, Watch, contents_if_any, files_below, look_at, open_to_read, resolve},
    store::{self, Database},
    types::{
        common::{Extra, Time},
        host::HostReading,
        private::chat::{
            Card, Chat, ChatBatch, ChatChange, ChatFile, ChatPage, FileId, FileNumber, Known, Words,
        },
    },
};

/// How much of a file is read at once.
const PART: u64 = 4 * 1024 * 1024;
/// A line longer than this is passed over.
const LONGEST: u64 = 64 * 1024 * 1024;
/// How much is read for one commit, and of how many chats. Both together are a few milliseconds.
const BATCH: u64 = 8 * 1024 * 1024;
const CHATS: usize = 64;
/// How many bytes before its place tell whether a file is still the one that was read.
const TAIL: usize = 256;
/// When it looks again where nobody says that something changed, or where a read failed.
const LOOK_AGAIN: Duration = Duration::from_secs(30);
/// After so many failed reads a chat rests until it changes.
const FAILURES: u8 = 3;
/// How long it waits for more changes after the first one.
const QUIET: Duration = Duration::from_millis(50);
/// How often clients hear how far the reading is. What is read sooner is no news.
const TELL: Duration = Duration::from_secs(1);

/// What the engine knows of the chats beside the database.
#[derive(Debug, Default)]
pub(super) struct Chats {
    /// Those that wait to be read, or cannot be read now. `None` before the first look.
    waiting: Mutex<Option<BTreeSet<String>>>,
    /// Those that are to be read from their first line again.
    again: Mutex<BTreeSet<String>>,
    /// Something was put into `again`.
    wake: Notify,
    looked_at: Mutex<BTreeMap<String, Looked>>,
    /// The database was opened once more, and may be a new one.
    pub(super) reopened: Notify,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A digest that stays the same in every later version.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |digest, byte| {
        (digest ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Four signs that tell most ids apart.
fn short(id: &str) -> String {
    format!("{:04x}", digest(id.as_bytes()) & 0xffff)
}

fn failed(why: String) -> LogEvent {
    LogEvent::Failed {
        what: "chats.read".to_owned(),
        why,
    }
}

/// Reads the chats below these folders until the engine lets go.
pub(super) async fn run(engine: Engine, stores: Vec<PathBuf>) {
    let mut reader = None;
    // What clients heard last of the reading, and when they may hear more.
    let mut told = None;
    let mut tell_at = None;
    while engine.phase() < Phase::LettingGo {
        if reader.is_none() {
            // It may be another database, and nobody was told how far this one is.
            *held(&engine.0.chats.waiting) = None;
            told = Some(HostReading {
                done: 0,
                of: 0,
                extra: Extra::default(),
            });
        }
        let (worked, changes) = match look(&engine, reader.take(), &stores).await {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(error) => {
                engine.cannot_read(error).await;
                wait(&engine, None, Some(LOOK_AGAIN / 6)).await;
                continue;
            }
        };
        for change in changes {
            let id = change.chat.id.clone();
            engine.show_newest(&id, Some(change)).await;
        }
        let waiting = worked.waiting();
        let reading = worked.reading(&waiting);
        *held(&engine.0.chats.waiting) = Some(waiting);
        let now = engine.clock().boot();
        let at = *tell_at.get_or_insert_with(|| now.saturating_add(TELL));
        if told != reading && (reading.is_none() || now >= at) {
            told.clone_from(&reading);
            tell_at = Some(now.saturating_add(TELL));
            let event = item::Event::Reading(reading.clone());
            engine.tell(Event::Item(engine.entered(event))).await;
        }
        if reading.is_none() {
            tell_at = None;
        }
        if worked.todo.is_empty() {
            let tell_in = (told != reading).then(|| at.saturating_sub(now));
            let longest = tell_in.into_iter().chain(worked.rests_for(now)).min();
            if wait(&engine, worked.watch.as_ref(), longest).await {
                continue;
            }
        }
        reader = Some(worked);
    }
}

/// One look: what changed is read as far as one commit takes it, and written. `None` when there is
/// nobody left to write it.
async fn look(
    engine: &Engine,
    reader: Option<Reader>,
    stores: &[PathBuf],
) -> Result<Option<(Reader, Vec<ChatChange>)>, store::Error> {
    let (worker, stores) = (engine.clone(), stores.to_vec());
    let read = blocking(move || {
        let mut reader = reader.map_or_else(|| Reader::load(worker, &stores), Ok)?;
        let batch = reader.look()?;
        Ok((reader, batch))
    });
    let (reader, batch) = match read.await {
        Ok(read) => read?,
        Err(error) => {
            // Nothing was committed of what it held.
            engine.log(&failed(error.to_string()));
            return Ok(None);
        }
    };
    if batch.chats.is_empty() && batch.files.is_empty() {
        return Ok(Some((reader, batch.chats)));
    }
    let written = engine.write(move |database| database.write_chats(&batch).map(|()| batch.chats));
    match written.await {
        Ok(written) => Ok(Some((reader, written?))),
        // The engine let go.
        Err(_) => Ok(None),
    }
}

/// Waits for a change, for `longest`, or for the end of the engine. Whether the database was opened
/// again.
async fn wait(engine: &Engine, watch: Option<&Watch>, longest: Option<Duration>) -> bool {
    let changed = async {
        match watch {
            Some(watch) => {
                watch.changed().await;
                engine.clock().pass(QUIET).await;
            }
            None => std::future::pending().await,
        }
    };
    let over = async {
        match longest {
            Some(longest) => engine.clock().pass(longest).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = engine.0.chats.reopened.notified() => true,
        () = changed => false,
        () = over => false,
        () = engine.0.chats.wake.notified() => false,
        () = engine.reached(Phase::LettingGo) => false,
    }
}

/// What is known of the files, and what is still to be read.
struct Reader {
    engine: Engine,
    database: Arc<Database>,
    /// The folders in which a harness keeps its chats.
    stores: Vec<PathBuf>,
    /// `None` where nobody says what changes there: then it looks by itself.
    watch: Option<Watch>,
    next_look: Duration,
    files: BTreeMap<FileNumber, ChatFile>,
    numbers: HashMap<FileId, FileNumber>,
    chats: HashMap<String, BTreeSet<FileNumber>>,
    /// The chats to read, the one that was changed last at the end.
    todo: BTreeSet<(i64, String)>,
    /// Those that could not be read, and how often in a row.
    failures: HashMap<String, u8>,
    next_try: Duration,
    /// Those that are read from their first line.
    again: BTreeSet<String>,
    /// The lines that chats with several files have already, by a digest of their ids.
    seen: HashMap<String, HashSet<u64>>,
    /// Files whose row changed without a read.
    moved: BTreeSet<FileNumber>,
    /// Files that are gone, with their chats. A row goes in the commit in which its chat is read
    /// without it: until then it says that there is something to do.
    gone: Vec<(String, FileNumber)>,
    /// The highest number that a file had.
    last: FileNumber,
}

impl Reader {
    // ---- which files there are

    /// Begins with what was committed.
    fn load(engine: Engine, stores: &[PathBuf]) -> Result<Self, store::Error> {
        let database = engine.0.database.get().cloned();
        let database = database.expect("the loop opens the database before it starts the reader");
        let files = match database.chat_files() {
            Err(error @ store::Error::Unreadable { .. }) => {
                engine.log(&failed(error.to_string()));
                database.clear_chats()?;
                BTreeMap::new()
            }
            files => files?,
        };
        // The system names what changed by paths without links.
        let stores = stores.iter();
        let stores = stores.map(|store| resolve(store).unwrap_or_else(|_| store.clone()));
        let mut reader = Self {
            engine,
            database,
            stores: stores.collect(),
            watch: None,
            next_look: Duration::ZERO,
            files: BTreeMap::new(),
            numbers: HashMap::new(),
            chats: HashMap::new(),
            todo: BTreeSet::new(),
            failures: HashMap::new(),
            next_try: Duration::ZERO,
            again: BTreeSet::new(),
            seen: HashMap::new(),
            moved: BTreeSet::new(),
            gone: Vec::new(),
            last: 0,
        };
        for (number, file) in files {
            reader.keep(number, file);
        }
        Ok(reader)
    }

    fn keep(&mut self, number: FileNumber, file: ChatFile) {
        self.last = self.last.max(number);
        self.numbers.insert(file.id, number);
        let chat = self.chats.entry(file.chat.clone()).or_default();
        chat.insert(number);
        self.files.insert(number, file);
    }

    /// Looks at what changed, and reads of it as much as one commit takes.
    fn look(&mut self) -> Result<ChatBatch, store::Error> {
        let now = self.engine.clock().boot();
        if self.watch.is_none() && now >= self.next_look {
            // From before the look on, so nothing falls between the two.
            let watch = Watch::below(&self.stores, |name, is_folder| {
                let kind = name.rsplit_once('.').map(|(_, kind)| kind);
                // A folder that is gone is none any more, and has no extension.
                is_folder || kind.is_none_or(|kind| kind == "jsonl")
            });
            self.watch = watch.ok();
            self.next_look = now.saturating_add(LOOK_AGAIN);
            self.look_everywhere();
        } else if let Some(changed) = self.watch.as_ref().map(Watch::take) {
            match changed {
                Some(paths) => self.look_below(&paths),
                None => {
                    // It may have ended for a part: a new one is tried at the next look, which comes
                    // at once, and where the system gives none it looks by itself.
                    self.look_everywhere();
                    self.watch = None;
                    self.next_look = now;
                }
            }
        }
        if now >= self.next_try {
            let failed = self.failures.iter();
            let failed = failed.filter(|(_, count)| **count < FAILURES);
            self.todo
                .extend(failed.map(|(chat, _)| (i64::MIN, chat.clone())));
        }
        let again = std::mem::take(&mut *held(&self.engine.0.chats.again));
        self.todo
            .extend(again.iter().map(|chat| (i64::MAX, chat.clone())));
        self.again.extend(again);
        self.read_some()
    }

    /// How long it may rest when nobody says that something changed.
    fn rests_for(&self, now: Duration) -> Option<Duration> {
        let has_to_try = self.failures.values().any(|count| *count < FAILURES);
        let next_try = has_to_try.then_some(self.next_try);
        let next_look = self.watch.is_none().then_some(self.next_look);
        let next = next_try.into_iter().chain(next_look).min();
        next.map(|next| next.saturating_sub(now))
    }

    fn look_everywhere(&mut self) {
        let mut there = Vec::new();
        let mut unread = Vec::new();
        for store in &self.stores {
            let below = files_below(store, &|path| source_of(store, path).is_some());
            there.extend(below.0);
            unread.extend(below.1);
        }
        if self.stores.iter().any(|store| unread.contains(store)) {
            // The watch on it ended with it.
            self.watch = None;
        }
        let paths: HashSet<PathBuf> = there.iter().map(|file| file.path.clone()).collect();
        self.all_found(there);
        // What lies in a folder that cannot be read may be there still.
        self.went_where(|path| {
            !paths.contains(path) && !unread.iter().any(|folder| path.starts_with(folder))
        });
    }

    /// Looks at these paths, files and folders.
    fn look_below(&mut self, paths: &BTreeSet<PathBuf>) {
        let mut there = Vec::new();
        for path in paths {
            if let Some(source) = self.source_of(path) {
                there.extend(look_at(path).ok());
                // It may be another right that changed.
                if self.failures.remove(&source.chat).is_some() {
                    self.todo.insert((i64::MIN, source.chat));
                }
            } else {
                there.extend(files_below(path, &|path| self.source_of(path).is_some()).0);
            }
        }
        self.all_found(there);
        if self.stores.iter().any(|store| resolve(store).is_err()) {
            // A drive that is not there now took nothing away.
            self.watch = None;
            return;
        }
        // After every path was looked at, so a file that moved is known by its new one.
        self.went_where(|path| {
            let is_named = paths.iter().any(|changed| path.starts_with(changed));
            is_named && matches!(look_at(path), Err(error) if error.kind() == ErrorKind::NotFound)
        });
    }

    fn source_of(&self, path: &Path) -> Option<Source> {
        self.stores.iter().find_map(|store| source_of(store, path))
    }

    /// Takes in files that are there. Of several names of one file the one stays that names the
    /// chat it was known by.
    fn all_found(&mut self, there: Vec<Found>) {
        self.disks_changed(&there);
        let with_source = there.into_iter().filter_map(|found| {
            let source = self.source_of(&found.path)?;
            let known = self.numbers.get(&found.id);
            let known = known.and_then(|number| self.files.get(number));
            let is_other = known.is_some_and(|file| file.chat != source.chat);
            Some((is_other, found.path.to_str()?.to_owned(), source, found))
        });
        let mut files: Vec<_> = with_source.collect();
        files.sort_by(|one, other| (one.0, &one.1).cmp(&(other.0, &other.1)));
        for (_, path, source, found) in files {
            self.found(path, source, &found);
        }
    }

    /// The system gives a disk another number after a restart. A file that is the same but for that
    /// goes on where it was read to.
    fn disks_changed(&mut self, there: &[Found]) {
        let is_new = |found: &&Found| !self.numbers.contains_key(&found.id);
        let new: HashMap<&Path, FileId> = there
            .iter()
            .filter(is_new)
            .map(|found| (&*found.path, found.id))
            .collect();
        if new.is_empty() {
            return;
        }
        for (number, file) in &mut self.files {
            if let Some(id) = new.get(Path::new(&file.path))
                && (id.node, id.born) == (file.id.node, file.id.born)
            {
                self.numbers.remove(&file.id);
                self.numbers.insert(*id, *number);
                file.id = *id;
                self.moved.insert(*number);
            }
        }
    }

    fn found(&mut self, path: String, source: Source, found: &Found) {
        if let Some(number) = self.numbers.get(&found.id).copied()
            && let Some(file) = self.files.get_mut(&number)
            && file.path != path
        {
            if look_at(Path::new(&file.path)).is_ok_and(|other| other.id == found.id) {
                // A second name of the same file.
                return;
            }
            if file.chat == source.chat {
                file.path.clone_from(&path);
                self.moved.insert(number);
            } else {
                self.went(number);
            }
        }
        // Another file that had this path is gone.
        let known = self.numbers.get(&found.id).copied();
        let mut mine = self.chats.get(&source.chat).into_iter().flatten().copied();
        let before = mine.find(|number| {
            let file = self.files.get(number);
            Some(*number) != known && file.is_some_and(|file| file.path == path)
        });
        if let Some(before) = before {
            self.went(before);
        }
        let number = known.unwrap_or_else(|| {
            let number = self.last + 1;
            let file = ChatFile {
                path,
                id: found.id,
                chat: source.chat.clone(),
                ..ChatFile::default()
            };
            self.keep(number, file);
            self.moved.insert(number);
            number
        });
        if let Some(file) = self.files.get(&number)
            && (file.changed, file.len) != (found.changed, found.len)
        {
            self.failures.remove(&source.chat);
            self.todo.insert((found.changed, source.chat));
        }
    }

    /// Lets go of the files whose paths these are.
    fn went_where(&mut self, mut is_gone: impl FnMut(&Path) -> bool) {
        let files = self.files.iter();
        let gone = files.filter(|(_, file)| is_gone(Path::new(&file.path)));
        let gone: Vec<FileNumber> = gone.map(|(number, _)| *number).collect();
        for number in gone {
            self.went(number);
        }
    }

    /// Lets go of a file that is not there any more.
    fn went(&mut self, number: FileNumber) {
        let Some(file) = self.files.remove(&number) else {
            return;
        };
        self.numbers.remove(&file.id);
        self.moved.remove(&number);
        self.gone.push((file.chat.clone(), number));
        if let Some(files) = self.chats.get_mut(&file.chat) {
            files.remove(&number);
        }
        self.todo.insert((file.changed, file.chat));
    }

    /// The chats that wait to be read, those among them that could not be read.
    fn waiting(&self) -> BTreeSet<String> {
        let todo = self.todo.iter().map(|(_, chat)| chat);
        todo.chain(self.failures.keys()).cloned().collect()
    }

    /// How far the reading is, `None` once nothing waits.
    fn reading(&self, waiting: &BTreeSet<String>) -> Option<HostReading> {
        let files = waiting.iter().filter_map(|chat| self.chats.get(chat));
        let left: usize = files.map(BTreeSet::len).sum();
        let count = |files: usize| u64::try_from(files).unwrap_or(u64::MAX);
        (!waiting.is_empty()).then(|| HostReading {
            done: count(self.files.len().saturating_sub(left)),
            of: count(self.files.len()),
            extra: Extra::default(),
        })
    }

    // ---- reading

    /// Reads as much as one commit takes, what was changed last first.
    fn read_some(&mut self) -> Result<ChatBatch, store::Error> {
        let mut batch = ChatBatch::default();
        let mut left = BATCH;
        for _ in 0..CHATS {
            if left == 0 {
                break;
            }
            let Some((changed, id)) = self.todo.pop_last() else {
                break;
            };
            // It may be in line twice, with an earlier change.
            self.todo.retain(|(_, other)| *other != id);
            // What a read that failed halfway made is dropped whole.
            match self.read_chat(&id, &mut left) {
                Ok(mut change) => {
                    self.failures.remove(&id);
                    self.again.remove(&id);
                    let gone = self.gone.extract_if(.., |(chat, _)| *chat == id);
                    change.gone_files.extend(gone.map(|(_, number)| number));
                    self.files.extend(change.files.iter().cloned());
                    if !change.is_gone && !change.chat.is_whole {
                        self.todo.insert((changed, id));
                    }
                    batch.chats.push(change);
                }
                Err(Trouble::Store(error @ store::Error::Unreadable { .. })) => {
                    self.engine.log(&failed(error.to_string()));
                    self.again.insert(id.clone());
                    self.todo.insert((changed, id));
                }
                Err(Trouble::Store(error)) => return Err(error),
                Err(Trouble::File(number, error)) => self.has_failed(id, number, &error),
            }
        }
        let moved = std::mem::take(&mut self.moved).into_iter();
        let moved = moved.filter_map(|number| Some((number, self.files.get(&number)?.clone())));
        // The row of one that could not be read would say that there is nothing to do.
        batch
            .files
            .extend(moved.filter(|(_, file)| !self.failures.contains_key(&file.chat)));
        Ok(batch)
    }

    fn has_failed(&mut self, id: String, number: FileNumber, error: &io::Error) {
        self.seen.remove(&id);
        self.next_try = self.engine.after(LOOK_AGAIN);
        if let Some(file) = self.files.get_mut(&number) {
            if !self.failures.contains_key(&id) {
                let why = format!("{} at {}: {error}", file.path, file.read);
                self.engine.log(&failed(why));
            }
            if let Ok(found) = look_at(Path::new(&file.path)) {
                (file.changed, file.len) = (found.changed, found.len);
            }
        }
        let failures = self.failures.entry(id).or_default();
        *failures = failures.saturating_add(1);
    }

    /// Reads what is new of a chat.
    fn read_chat(&mut self, id: &str, left: &mut u64) -> Result<ChatChange, Trouble> {
        let is_again = self.again.contains(id);
        let kept = match self.database.chat(id) {
            // It is read from its first line anyway.
            Err(store::Error::Unreadable { .. }) if is_again => None,
            kept => kept?,
        };
        let numbers = self.chats.get(id).into_iter().flatten();
        let mut files: Vec<(FileNumber, ChatFile)> = numbers
            .filter_map(|number| Some((*number, self.files.get(number)?.clone())))
            .collect();
        // The one that was made first has the lines that others copied.
        files.sort_by(|(_, one), (_, other)| {
            (one.id.born, &one.path).cmp(&(other.id.born, &other.path))
        });
        let Some((first, begun)) = files.first() else {
            self.chats.remove(id);
            let chat = kept.unwrap_or_else(|| Chat {
                id: id.to_owned(),
                ..Chat::default()
            });
            return Ok(ChatChange {
                chat,
                is_gone: true,
                ..ChatChange::default()
            });
        };
        let (first, begun) = (*first, PathBuf::from(&begun.path));
        let mut parts = Vec::new();
        for (number, file) in &files {
            parts.push(Part::open(file).map_err(|error| Trouble::File(*number, error))?);
        }
        let numbers: Vec<FileNumber> = files.iter().map(|(number, _)| *number).collect();
        let goes_on = !is_again
            && parts.iter().all(|part| part.is_same)
            && kept
                .as_ref()
                .is_some_and(|kept| numbers.starts_with(&kept.files));
        let mut chat = match kept {
            Some(kept) if goes_on => kept,
            kept => {
                // Its pages begin anew, with the first line of its first file.
                self.seen.remove(id);
                for (_, file) in &mut files {
                    (file.read, file.check) = (0, 0);
                }
                Chat {
                    id: id.to_owned(),
                    number: kept.as_ref().map_or(first, |kept| kept.number),
                    rev: kept.map_or(0, |kept| kept.rev),
                    ..Chat::default()
                }
            }
        };
        let tail = if goes_on {
            self.database.chat_page(chat.number, u64::MAX)?
        } else {
            None
        };
        let title = chat.card.title.clone();
        if let Some(source) = self.source_of(&begun) {
            (chat.name, chat.parent) = (source.name, source.parent);
        }
        // It may be written after the first lines.
        if chat.parent.is_some()
            && chat.card.call.is_none()
            && let Ok(Some(about)) = contents_if_any(&begun.with_extension("meta.json"))
        {
            about_helper(&about, &mut chat.card);
        }
        chat.files = numbers;
        chat.is_whole = true;
        chat.rev += 1;
        let mut seen = (files.len() > 1).then(|| {
            let seen = self.seen.entry(id.to_owned());
            seen.or_insert_with(|| lines_of(&files))
        });
        let mut writing = Writing {
            title,
            pages: tail.into_iter().map(|page| (page.first, page)).collect(),
            last: None,
            change: ChatChange {
                chat,
                is_anew: !goes_on,
                lines: held(&self.engine.0.chats.looked_at)
                    .contains_key(id)
                    .then(Vec::new),
                ..ChatChange::default()
            },
        };
        for ((number, file), part) in files.iter_mut().zip(&mut parts) {
            while writing.change.chat.is_whole {
                if *left == 0 {
                    writing.change.chat.is_whole = false;
                    break;
                }
                let mut offset = file.read;
                let bytes = part.next(file);
                let bytes = bytes.map_err(|error| Trouble::File(*number, error))?;
                if bytes.is_empty() {
                    (file.changed, file.len) = (part.found.changed, part.found.len);
                    break;
                }
                *left = left.saturating_sub(file.read - offset);
                for line in bytes.split_inclusive(|byte| *byte == b'\n') {
                    let place = (*number, offset);
                    if !writing.line(&self.database, place, line, seen.as_deref_mut())? {
                        let why = format!("{} at {offset}: no JSON", file.path);
                        self.engine.log(&failed(why));
                    }
                    offset += u64::try_from(line.len()).unwrap_or_default();
                }
            }
        }
        Ok(writing.finish(files))
    }
}

/// Why a chat could not be read.
enum Trouble {
    Store(store::Error),
    File(FileNumber, io::Error),
}

impl From<store::Error> for Trouble {
    fn from(error: store::Error) -> Self {
        Self::Store(error)
    }
}

/// A digest of the id of each line in these files, up to where each was read.
fn lines_of(files: &[(FileNumber, ChatFile)]) -> HashSet<u64> {
    let mut ids = HashSet::new();
    for (_, known) in files {
        let mut bytes = Vec::new();
        let file = open_to_read(Path::new(&known.path));
        // One that cannot be read now was read before, and a line shown twice is no line lost.
        drop(file.and_then(|file| file.take(known.read).read_to_end(&mut bytes)));
        for line in bytes.split(|byte| *byte == b'\n') {
            let line = well_formed(line);
            let heard: Option<Heard<'_, IgnoredAny>> =
                read(&line, false, &mut Known::default(), &mut Card::default());
            ids.extend(heard.map(|heard| digest(heard.id.as_bytes())));
        }
    }
    ids
}

/// A file that is being read.
struct Part {
    file: std::fs::File,
    found: Found,
    /// Whether the bytes before its place are those that were read.
    is_same: bool,
}

impl Part {
    fn open(known: &ChatFile) -> io::Result<Self> {
        let path = Path::new(&known.path);
        // First how it is, then what stands in it: what comes between the two is a change to come.
        let found = look_at(path)?;
        let mut file = open_to_read(path)?;
        let is_same = known.read == 0 || check_of(&mut file, known.read)? == known.check;
        Ok(Self {
            file,
            found,
            is_same,
        })
    }

    /// The next whole lines, none at the end. Half a line waits for its other half.
    fn next(&mut self, known: &mut ChatFile) -> io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(known.read))?;
        let mut bytes = Vec::new();
        let mut most = PART;
        let end = loop {
            let got = (&mut self.file).take(most).read_to_end(&mut bytes)?;
            let end = bytes.iter().rposition(|byte| *byte == b'\n');
            if end.is_some() || u64::try_from(got).unwrap_or_default() < most {
                break end;
            }
            if u64::try_from(bytes.len()).unwrap_or_default() >= LONGEST {
                break Some(bytes.len() - 1);
            }
            most = most.saturating_mul(2);
        };
        bytes.truncate(end.map_or(0, |end| end + 1));
        if !bytes.is_empty() {
            known.read += u64::try_from(bytes.len()).unwrap_or_default();
            known.check = match bytes.last_chunk::<TAIL>() {
                Some(tail) => digest(tail),
                None => check_of(&mut self.file, known.read)?,
            };
        }
        Ok(bytes)
    }
}

/// A digest of the bytes before where the file was read; the first part may hold fewer.
fn check_of(file: &mut std::fs::File, read: u64) -> io::Result<u64> {
    let before = read.min(TAIL as u64);
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(read - before))?;
    file.take(before).read_to_end(&mut tail)?;
    Ok(digest(&tail))
}

/// A chat whose lines are being read.
struct Writing {
    change: ChatChange,
    /// The pages that change, by their first place. The last one is the chat's last.
    pages: BTreeMap<u64, ChatPage>,
    /// The last words, as they stand in the file.
    last: Option<Words>,
    /// The title that the card had, as a card shows it.
    title: Option<String>,
}

impl Writing {
    /// Takes one line. `false`: it is no JSON, and is passed over.
    fn line(
        &mut self,
        database: &Database,
        (file, offset): (FileNumber, u64),
        line: &[u8],
        seen: Option<&mut HashSet<u64>>,
    ) -> Result<bool, store::Error> {
        if line.trim_ascii().is_empty() {
            return Ok(true);
        }
        let chat = &mut self.change.chat;
        let before = chat.known.clone();
        let card = seen.is_some().then(|| chat.card.clone());
        let is_helper = chat.parent.is_some();
        let words = well_formed(line);
        let heard = read(&words, is_helper, &mut chat.known, &mut chat.card);
        let Some(heard): Option<Heard<'_, IgnoredAny>> = heard else {
            return Ok(false);
        };
        if let Some((seen, card)) = seen.zip(card)
            && !heard.id.is_empty()
            && !seen.insert(digest(heard.id.as_bytes()))
        {
            // It is in the chat already, from the file that this one was copied from.
            (chat.known, chat.card) = (before, card);
            return Ok(true);
        }
        if let Some(lines) = &mut self.change.lines {
            lines.push(line.to_vec());
        }
        let mut pages = BTreeSet::new();
        for piece in &heard.pieces {
            if let Some(id) = &piece.begins {
                let last = self.pages.last_key_value();
                if last.is_none_or(|(_, page)| page.count >= MOST) {
                    let page = ChatPage {
                        first: piece.place,
                        before: before.clone(),
                        ..ChatPage::default()
                    };
                    self.pages.insert(piece.place, page);
                }
                if let Some(mut page) = self.pages.last_entry() {
                    page.get_mut().count += 1;
                    page.get_mut().ids += &short(id);
                }
                if let What::Message { .. } | What::Answer { .. } = piece.what {
                    self.change.chat.begun = Some((piece.place, id.clone().into_owned()));
                }
            }
            pages.extend(self.page_of(database, piece.place)?);
            self.words(&piece.what, piece.place, heard.at);
        }
        // A line that only changes what is known decides about later ones.
        if before != self.change.chat.known {
            pages.extend(self.pages.last_key_value().map(|(first, _)| *first));
        }
        let len = u64::try_from(line.len()).unwrap_or_default();
        for page in pages {
            let Some(page) = self.pages.get_mut(&page) else {
                continue;
            };
            match page.lines.last_mut() {
                Some((last, at, size)) if *last == file && *at + *size == offset => *size += len,
                _ => page.lines.push((file, offset, len)),
            }
        }
        let replies = heard.reply.map(|reply| (file, reply));
        self.change.replies.extend(replies);
        Ok(true)
    }

    /// The first place of the page that holds this one. A late result may belong to an old page.
    fn page_of(&mut self, database: &Database, place: u64) -> Result<Option<u64>, store::Error> {
        let near = self.pages.range(..=place).next_back();
        if let Some((first, _)) = near.filter(|(_, page)| page.places().contains(&place)) {
            return Ok(Some(*first));
        }
        let page = database.chat_page(self.change.chat.number, place)?;
        let first = page.as_ref().map(|page| page.first);
        self.pages.extend(page.map(|page| (page.first, page)));
        Ok(first)
    }

    fn words(&mut self, what: &What<'_, IgnoredAny>, place: u64, at: Option<Time>) {
        let (text, is_person) = match what {
            What::Message {
                text,
                by,
                command: None,
            } => (text, *by == By::Person),
            What::Answer { text, .. } => (text, false),
            _ => return,
        };
        let Some(at) = at.filter(|_| !text.trim().is_empty()) else {
            return;
        };
        let chat = &mut self.change.chat;
        let item = chat.begun.as_ref().filter(|(begun, _)| *begun == place);
        let words = Words {
            is_person,
            text: text.clone().into_owned(),
            at,
            item: item.map_or_else(String::new, |(_, id)| id.clone()),
        };
        if chat.card.first.is_none() && matches!(what, What::Message { .. }) {
            chat.card.first = Some(on_a_card(words.clone()));
        }
        self.last = Some(words);
    }

    fn finish(mut self, files: Vec<(FileNumber, ChatFile)>) -> ChatChange {
        let chat = &mut self.change.chat;
        if let Some(last) = self.last {
            chat.card.last = Some(on_a_card(last));
        }
        if chat.card.title != self.title {
            chat.card.title = chat.card.title.as_deref().map(for_card);
        }
        let changed = files.iter().map(|(_, file)| file.changed).max();
        chat.changed = changed.and_then(Time::from_millis);
        self.change.files = files;
        self.change.pages = self.pages.into_values().collect();
        self.change
    }
}

fn on_a_card(words: Words) -> Words {
    Words {
        text: for_card(&words.text),
        ..words
    }
}
