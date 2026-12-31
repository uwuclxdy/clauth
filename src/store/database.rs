//! `state/clauth.redb`: what the engine remembers. Nobody outside this file sees a table.
//!
//! | table | key | value |
//! |---|---|---|
//! | `object.<kind>` | the id | the object |
//! | `actions` | the id | a [`KeptAction`] |
//! | `actions_at` | the action's number | its id, whether it is open, when it was asked for |
//! | `usage.*` | | see `usage` below this file |
//! | `settings` | the setting's id | the value that an action gave it last |
//! | `versions` | the name of a table | the version of its rows |
//!
//! The tables of the chats stand in [`chats`].
//!
//! Each body is JSON, `{"v": 1, "is": ..}`, but for the numbers of the series of `usage`.
//!
//! redb panics on some damage, at the first read as well as on opening, so every call into it goes
//! through [`guarded`].

mod chats;
mod usage;

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError, RwLock},
};

use redb::{
    Builder, ReadOnlyTable, ReadTransaction, ReadableDatabase, ReadableTable, Table,
    TableDefinition, TableError, TableHandle, WriteTransaction,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::{Error, overlay::Overlay};
use crate::{
    platform::{Durable, Home, caught, head, is_kept_by_another, remove, rename, replace},
    types::{
        action::{Action, ActionId},
        common::{Document, Id, Kind, Lives, Object, OpenEnum, Outcome, Time, document},
        private::{Kept, KeptAction, Row},
        setting::SettingId,
    },
};

pub use usage::{Remembered, Span};

const ACTIONS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("actions");
const ACTIONS_AT: TableDefinition<'_, u64, (&str, bool, i64)> = TableDefinition::new("actions_at");
const SETTINGS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("settings");
const VERSIONS: TableDefinition<'_, &str, u64> = TableDefinition::new("versions");

/// The version of the rows that this build writes, the same for every table but those of the chats.
const TABLE_VERSION: u64 = 1;
/// The version of a body.
const BODY_VERSION: u64 = 1;

/// The newest format of the file that this build's redb reads, and where the file says its own:
/// nine signs that name redb, a byte whose lowest bit says which of two slots counts, and in each
/// slot the format first.
const FORMAT: u8 = 3;
const SIGNS: &[u8] = b"redb\x1a\x0a\xa9\x0d\x0a";
const FLAGS_AT: usize = 9;
const SLOTS_AT: [usize; 2] = [64, 192];
const HEADER: usize = 320;

/// The settled actions that are loaded at the start. The topic `actions` holds as many.
const NEWEST: usize = 200;

/// Memory for pages that were read.
const CACHE: usize = 16 * 1024 * 1024;

/// What one group of changes writes, all of it or nothing.
#[derive(Debug, Default)]
pub struct Batch {
    pub objects: Vec<Object>,
    pub gone: Vec<(Kind, Id)>,
    pub rows: Vec<Row>,
}

impl Batch {
    /// Whether there is nothing to write. Some objects have their home elsewhere.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
            && !self.objects.iter().any(|object| has_table(&object.kind()))
            && !self.gone.iter().any(|(kind, _)| has_table(kind))
    }
}

/// Whether objects of this kind stand in a table of their own. A profile and a setting are made of
/// the person's file and of what was read, an action stands in its row.
fn has_table(kind: &Kind) -> bool {
    !matches!(kind, Kind::Profile | Kind::Setting | Kind::Action)
}

/// A damaged database that was moved aside, and the one that is used in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub from: PathBuf,
    pub to: PathBuf,
    pub why: String,
}

/// A database that was opened.
#[derive(Debug)]
pub struct Opened {
    pub database: Database,
    pub kept: Kept,
    pub recovered: Option<Recovered>,
}

/// The state of the file before anybody writes to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probed {
    Missing,
    Sound,
    Damaged { why: String },
}

/// Looks at the database without changing a byte: refuses one that is newer, that another process
/// has open or that cannot be read, and tells a damaged one.
pub fn probe(home: &Home) -> Result<Probed, Error> {
    let file = home.database();
    let header = match head(&file, HEADER as u64) {
        Err(error) if is_kept_by_another(&error) => return Err(Error::Locked { file }),
        header => header.map_err(Error::io(&file))?,
    };
    let header = header.unwrap_or_default();
    if header.is_empty() {
        return Ok(Probed::Missing);
    }
    let damaged = |why: String| Ok(Probed::Damaged { why });
    if header.len() < HEADER || !header.starts_with(SIGNS) {
        return damaged("not a database".to_owned());
    }
    let found = header[SLOTS_AT[usize::from(header[FLAGS_AT] & 1)]];
    if found > FORMAT {
        return Err(Error::NewerDatabase {
            file,
            found,
            known: FORMAT,
        });
    }
    // It asks for redb's own lock first, so a process that has the file open is found here, before
    // its half-written state could be taken for damage.
    let read = guarded(&file, || match builder().open_read_only(&file) {
        Err(redb::DatabaseError::RepairAborted) => Ok(None),
        opened => versions(&opened?.begin_read()?).map(Some),
    });
    let versions = match read {
        Ok(Some(versions)) => Ok(versions),
        Err(error) => Err(error),
        // Whoever had it open died, or a part is missing. The whole file is checked, and repaired
        // in memory alone.
        Ok(None) => {
            let copy = Overlay::over(&file).map_err(Error::io(&file))?;
            guarded(&file, || {
                let database = builder()
                    .set_check_integrity_on_open(true)
                    .create_with_backend(copy)?;
                versions(&database.begin_read()?)
            })
        }
    };
    match versions {
        Ok(versions) => {
            for (table, found) in versions {
                // What was made of the chats is made again when another reader wrote it.
                if found > TABLE_VERSION && !is_of_chats(&table) {
                    return Err(Error::NewerTable {
                        file,
                        table,
                        found,
                        known: TABLE_VERSION,
                    });
                }
            }
            Ok(Probed::Sound)
        }
        Err(Error::Damaged { why, .. }) => damaged(why),
        Err(error) => Err(error),
    }
}

/// The open database. Many may read while one writes.
#[derive(Debug)]
pub struct Database {
    file: PathBuf,
    /// `None` once it is closed, or when it could not be opened again.
    open: RwLock<Option<redb::Database>>,
    /// The damaged one that was moved aside, until the new one is open and somebody hears of both.
    moved: Mutex<Option<Recovered>>,
    /// The disk is full at the next commit.
    #[cfg(test)]
    is_full: std::sync::atomic::AtomicBool,
}

impl Database {
    /// Opens the database of the home. A damaged one is moved aside whole, and a new one begins.
    pub fn open(home: &Home, probed: Probed, now: Time) -> Result<Opened, Error> {
        let database = Self {
            file: home.database(),
            open: RwLock::new(None),
            moved: Mutex::default(),
            #[cfg(test)]
            is_full: std::sync::atomic::AtomicBool::new(false),
        };
        match probed {
            Probed::Missing => begin_anew(&database.file)?,
            Probed::Sound => {}
            Probed::Damaged { why } => database.move_aside(why, now)?,
        }
        let (kept, recovered) = database.open_or_begin_anew(now)?;
        Ok(Opened {
            database,
            kept,
            recovered,
        })
    }

    /// Opens it once more after something went wrong, and says what it holds. With `damaged` it is
    /// moved aside first.
    pub fn reopen(&self, damaged: bool, now: Time) -> Result<(Kept, Option<Recovered>), Error> {
        self.close();
        if damaged && self.moved().is_none() {
            self.move_aside("found while it was open".to_owned(), now)?;
        }
        self.open_or_begin_anew(now)
    }

    fn open_or_begin_anew(&self, now: Time) -> Result<(Kept, Option<Recovered>), Error> {
        let kept = match self.open_again(now) {
            Err(Error::Damaged { why, .. }) => {
                self.close();
                self.move_aside(why, now)?;
                self.open_again(now)?
            }
            opened => opened?,
        };
        Ok((kept, self.moved().take()))
    }

    fn moved(&self) -> MutexGuard<'_, Option<Recovered>> {
        self.moved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn move_aside(&self, why: String, now: Time) -> Result<(), Error> {
        *self.moved() = move_aside(&self.file, why, now)?;
        Ok(())
    }

    fn open_again(&self, now: Time) -> Result<Kept, Error> {
        let (database, kept) = guarded(&self.file, || {
            let database = builder().open(&self.file)?;
            let kept = load(&database.begin_read()?, now)?;
            Ok((database, kept))
        })?;
        *self.open.write().unwrap_or_else(PoisonError::into_inner) = Some(database);
        Ok(kept)
    }

    /// Runs `work` on the open database.
    fn with<T>(
        &self,
        work: impl FnOnce(&redb::Database) -> Result<T, redb::Error>,
    ) -> Result<T, Error> {
        let open = self.open.read().unwrap_or_else(PoisonError::into_inner);
        let database = open
            .as_ref()
            .ok_or_else(|| Error::io(&self.file)(io::ErrorKind::NotConnected.into()))?;
        guarded(&self.file, || work(database))
    }

    /// Writes the batch to the disk, all of it or nothing.
    pub fn commit(&self, batch: &Batch) -> Result<(), Error> {
        #[cfg(test)]
        if self
            .is_full
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return Err(Error::io(&self.file)(io::ErrorKind::StorageFull.into()));
        }
        self.with(|database| {
            let transaction = database.begin_write()?;
            write(&transaction, batch)?;
            transaction.commit()?;
            Ok(())
        })
    }

    /// Lets the next commit fail, as a full disk does.
    #[cfg(test)]
    pub(crate) fn fill_disk(&self) {
        self.is_full
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// The row of an action.
    pub fn action(&self, id: &ActionId) -> Result<Option<KeptAction>, Error> {
        self.with(|database| {
            let Some(actions) = to_read(&database.begin_read()?, ACTIONS)? else {
                return Ok(None);
            };
            let body = actions.get(id.as_str())?;
            Ok(body.and_then(|body| unseal(body.value())))
        })
    }

    /// An object of a kind that has a table, as it was written last.
    #[cfg(feature = "seams")]
    pub fn object(&self, kind: &Kind, id: &str) -> Result<Option<Value>, Error> {
        self.with(|database| {
            let all = objects::<Value>(&database.begin_read()?, kind)?;
            Ok(all.into_iter().find(|object| object["id"] == *id))
        })
    }

    /// Closes the file, so that the next one to open it knows that nothing was left half done.
    pub fn close(&self) {
        let open = self
            .open
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        // A database that was damaged may panic once more here. The next opening finds out.
        drop(caught(|| drop(open)));
    }
}

fn builder() -> Builder {
    let mut builder = Builder::new();
    builder.set_cache_size(CACHE);
    builder
}

/// Makes calls into redb, and tells its errors and panics apart by what is to be done.
fn guarded<T>(file: &Path, calls: impl FnOnce() -> Result<T, redb::Error>) -> Result<T, Error> {
    let file = file.to_path_buf();
    let error = match caught(calls) {
        Ok(Ok(done)) => return Ok(done),
        Ok(Err(error)) => error,
        Err(why) => return Err(Error::Damaged { file, why }),
    };
    Err(match error {
        redb::Error::Corrupted(why) => Error::Damaged { file, why },
        redb::Error::Io(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
            ) =>
        {
            Error::Damaged {
                file,
                why: error.to_string(),
            }
        }
        redb::Error::DatabaseAlreadyOpen => Error::Locked { file },
        redb::Error::Io(error) => Error::Io { file, error },
        // Neither proves damage, so nothing is moved.
        other => Error::Io {
            file,
            error: io::Error::other(other.to_string()),
        },
    })
}

/// Puts an empty database where there is none.
fn begin_anew(file: &Path) -> Result<(), Error> {
    let staged = create_beside(file)?;
    rename(&staged, file).map_err(Error::io(file))
}

/// Makes an empty database under another name, so nobody ever finds half of one.
fn create_beside(file: &Path) -> Result<PathBuf, Error> {
    let folder = file.parent().unwrap_or_else(|| Path::new("."));
    let staged = folder.join(format!(
        ".clauth.redb.{}.staged",
        crate::platform::random_hex(6)
    ));
    replace(&staged, b"", Durable::No).map_err(Error::io(&staged))?;
    let made = guarded(&staged, || {
        builder().create(&staged)?.close()?;
        Ok(())
    });
    if let Err(error) = made {
        // On a full disk this is tried again and again, and each try would leave one.
        drop(remove(&staged));
        return Err(error);
    }
    Ok(staged)
}

/// Gives a damaged file another name and begins a new one in its place. `None` when somebody took
/// the damaged one away already.
fn move_aside(file: &Path, why: String, now: Time) -> Result<Option<Recovered>, Error> {
    let at: String = now
        .to_string()
        .split('.')
        .next()
        .unwrap_or_default()
        .replace(['-', ':'], "");
    let mut to = file.as_os_str().to_owned();
    to.push(format!(".damaged-{at}Z"));
    let mut to = PathBuf::from(to);
    // Two in one second: the bytes of the first one stay too.
    if head(&to, 1).map_err(Error::io(&to))?.is_some() {
        let mut other = to.into_os_string();
        other.push(format!("-{}", crate::platform::random_hex(2)));
        to = other.into();
    }
    // The new one is made first: on a full disk that fails, and then nothing has moved.
    let staged = create_beside(file)?;
    let moved = rename(file, &to);
    let was_there = !matches!(&moved, Err(error) if error.kind() == io::ErrorKind::NotFound);
    let placed = if was_there { moved } else { Ok(()) }.and_then(|()| {
        rename(&staged, file).inspect_err(|_| {
            // The next try has to find what this one found.
            drop(rename(&to, file));
        })
    });
    if let Err(error) = placed {
        drop(remove(&staged));
        return Err(Error::io(file)(error));
    }
    Ok(was_there.then(|| Recovered {
        from: to,
        to: file.to_path_buf(),
        why,
    }))
}

/// The one way to a table for reading. `None`: nobody has written into it yet. So a table that a
/// later version adds is no trouble in an older database.
fn to_read<K: redb::Key + 'static, V: redb::Value + 'static>(
    transaction: &ReadTransaction,
    table: TableDefinition<'_, K, V>,
) -> Result<Option<ReadOnlyTable<K, V>>, redb::Error> {
    match transaction.open_table(table) {
        Ok(table) => Ok(Some(table)),
        Err(TableError::TableDoesNotExist(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The one way to a table for writing: it is made where there is none, with its version.
fn to_write<'t, K: redb::Key + 'static, V: redb::Value + 'static>(
    transaction: &'t WriteTransaction,
    table: TableDefinition<'_, K, V>,
) -> Result<Table<'t, K, V>, redb::Error> {
    transaction
        .open_table(VERSIONS)?
        .insert(table.name(), version_of(table.name()))?;
    Ok(transaction.open_table(table)?)
}

fn is_of_chats(table: &str) -> bool {
    table.starts_with("chat")
}

/// The version that a table has once this build wrote to it.
fn version_of(table: &str) -> u64 {
    if is_of_chats(table) {
        chats::READER_VERSION
    } else {
        TABLE_VERSION
    }
}

fn versions(transaction: &ReadTransaction) -> Result<BTreeMap<String, u64>, redb::Error> {
    let Some(table) = to_read(transaction, VERSIONS)? else {
        return Ok(BTreeMap::new());
    };
    table
        .iter()?
        .map(|row| {
            let (table, version) = row?;
            Ok((table.value().to_owned(), version.value()))
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
struct Body<T> {
    v: u64,
    is: T,
}

fn seal(is: &impl Serialize) -> Result<Vec<u8>, redb::Error> {
    serde_json::to_vec(&Body {
        v: BODY_VERSION,
        is,
    })
    .map_err(|error| redb::Error::Io(io::Error::other(error)))
}

/// `None` for a body that this build cannot read. Its row stays where it is.
fn unseal<T: DeserializeOwned>(body: &[u8]) -> Option<T> {
    serde_json::from_slice::<Body<T>>(body)
        .ok()
        .map(|body| body.is)
}

/// The table of a kind.
fn table_of(kind: &Kind) -> String {
    format!("object.{}", kind.as_str())
}

/// Every object of a kind. A kind that was never written has no table.
fn objects<T: DeserializeOwned>(
    transaction: &ReadTransaction,
    kind: &Kind,
) -> Result<Vec<T>, redb::Error> {
    let bodies = bodies(transaction, TableDefinition::new(&table_of(kind)))?;
    Ok(bodies.into_iter().map(|(_, object)| object).collect())
}

/// Every body of a table that this build can read, with its key.
fn bodies<T: DeserializeOwned>(
    transaction: &ReadTransaction,
    table: TableDefinition<'_, &'static str, &'static [u8]>,
) -> Result<Vec<(String, T)>, redb::Error> {
    let mut bodies = Vec::new();
    if let Some(table) = to_read(transaction, table)? {
        for row in table.iter()? {
            let (key, body) = row?;
            bodies.extend(unseal(body.value()).map(|body| (key.value().to_owned(), body)));
        }
    }
    Ok(bodies)
}

fn load(transaction: &ReadTransaction, now: Time) -> Result<Kept, redb::Error> {
    let mut kept = Kept {
        hosts: objects(transaction, &Kind::Host)?,
        slots: objects(transaction, &Kind::Slot)?,
        runs: objects(transaction, &Kind::Run)?,
        questions: objects(transaction, &Kind::Question)?,
        notifications: objects(transaction, &Kind::Notification)?,
        usage: usage::load(transaction, now)?,
        ..Kept::default()
    };
    for (setting, value) in bodies(transaction, SETTINGS)? {
        kept.settings
            .extend(SettingId::new(setting).ok().map(|setting| (setting, value)));
    }
    let actions = to_read(transaction, ACTIONS)?.zip(to_read(transaction, ACTIONS_AT)?);
    let Some((actions, actions_at)) = actions else {
        return Ok(kept);
    };
    let mut settled = 0;
    for row in actions_at.iter()?.rev() {
        let (seq, at) = row?;
        kept.next_seq = kept.next_seq.max(seq.value().saturating_add(1));
        let (id, is_open, _) = at.value();
        if !is_open {
            settled += 1;
        }
        if is_open || settled <= NEWEST {
            let body = actions.get(id)?;
            kept.actions
                .extend(body.and_then(|body| unseal(body.value())));
        }
    }
    kept.actions.reverse();
    Ok(kept)
}

fn write(transaction: &WriteTransaction, batch: &Batch) -> Result<(), redb::Error> {
    for object in &batch.objects {
        let kind = object.kind();
        if has_table(&kind) {
            let name = table_of(&kind);
            let body = whole(object)?;
            let id = body["id"].as_str().unwrap_or_default().to_owned();
            to_write(transaction, TableDefinition::<&str, &[u8]>::new(&name))?
                .insert(id.as_str(), seal(&body)?.as_slice())?;
        }
    }
    for (kind, id) in &batch.gone {
        if has_table(kind) {
            let name = table_of(kind);
            to_write(transaction, TableDefinition::<&str, &[u8]>::new(&name))?
                .remove(id.as_str())?;
        }
    }
    for row in &batch.rows {
        write_row(transaction, row)?;
    }
    Ok(())
}

fn write_row(transaction: &WriteTransaction, row: &Row) -> Result<(), redb::Error> {
    match row {
        Row::Usage(row) => usage::write(transaction, row)?,
        Row::SettingSet { setting, value } => {
            let mut table = to_write(transaction, SETTINGS)?;
            match value {
                Some(value) => table.insert(setting.as_str(), seal(value)?.as_slice())?,
                None => table.remove(setting.as_str())?,
            };
        }
        Row::Action(row) => {
            let action = &row.action;
            let is_open = matches!(action.outcome, Outcome::Accepted | Outcome::Running);
            let body = seal(&KeptAction {
                action: without_secrets(action),
                ..KeptAction::clone(row)
            })?;
            to_write(transaction, ACTIONS)?.insert(action.id.as_str(), body.as_slice())?;
            to_write(transaction, ACTIONS_AT)?.insert(
                row.seq,
                (action.id.as_str(), is_open, action.made_at.as_millis()),
            )?;
        }
        Row::ForgetAction { id, seq } => {
            to_write(transaction, ACTIONS)?.remove(id.as_str())?;
            to_write(transaction, ACTIONS_AT)?.remove(seq)?;
        }
        Row::ForgetActionsBefore(time) => {
            let mut at = to_write(transaction, ACTIONS_AT)?;
            let mut old = Vec::new();
            for row in at.iter()? {
                let (seq, about) = row?;
                let (id, is_open, made_at) = about.value();
                if made_at >= time.as_millis() {
                    break;
                }
                if !is_open {
                    old.push((seq.value(), id.to_owned()));
                }
            }
            let mut actions = to_write(transaction, ACTIONS)?;
            for (seq, id) in old {
                at.remove(seq)?;
                actions.remove(id.as_str())?;
            }
        }
    }
    Ok(())
}

/// How each field lives, worked out once.
static DECLARED: LazyLock<Document> = LazyLock::new(document);

fn is_never_written(shape: &str, field: &str) -> bool {
    matches!(
        DECLARED.lives(shape, field),
        Lives::Live | Lives::Rebuilt | Lives::Secret
    )
}

/// The object without the fields that are never written.
fn whole(object: &Object) -> Result<Value, redb::Error> {
    let shape = object.kind().shape().unwrap_or_default();
    let mut value =
        serde_json::to_value(object).map_err(|error| redb::Error::Io(io::Error::other(error)))?;
    let mut fields = value["is"].take();
    if let Some(fields) = fields.as_object_mut() {
        fields.retain(|field, _| !is_never_written(&shape, field));
    }
    Ok(fields)
}

/// The action with a null for each secret in its result.
fn without_secrets(action: &Action) -> Action {
    let mut action = action.clone();
    if let Some(result) = &mut action.result {
        for (field, value) in result.iter_mut() {
            if is_never_written(&action.action, field) {
                *value = Value::Null;
            }
        }
    }
    action
}
