//! `POST /api/v1/files` and the store behind it, `~/.clauth/files/`.
//!
//! An upload is the one request whose body is not buffered: [`http`](super::http)
//! hands its head on alone, so the bearer, the tier, the length and the room are
//! all settled before a byte of it is read for storing. [`upload`] then admits
//! it and the connection loop feeds the body to [`Intake::receive`], which
//! writes it to disk in pieces of [`CHUNK`].
//!
//! The store holds exactly the bytes a client sent, at
//! `~/.clauth/files/<id>/<name>`. While an upload runs, its file carries the
//! name [`PARTIAL`], which no stored name can equal, so a file under its own
//! name is always a whole one. [`Store`] counts what is on disk beside what the
//! running uploads declared, so uploads running together cannot pass a bound
//! that each of them alone respects. None of it takes the state flock: a
//! credential write never waits on an upload.
//!
//! The daemon sweeps the store as it starts and every [`SWEEP_EVERY`] after. A
//! file is due `keep_hours` after its modification time, which is when its
//! upload ended; what an upload left that no longer runs is due at once. The
//! sweep judges each entry without following it, and touches only real
//! directories named like an id.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError};
use std::time::{Duration, SystemTime};

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;

use super::http::{Request, Response, UnreadBody, sanitize_for_log};
use super::routes::{API_PREFIX, ApiContext, Caller, ErrorBody};
use crate::format::unsafe_on_terminal;
use crate::lockorder::{RankedGuard, RankedMutex, rank};
use crate::logline::logline;
use crate::oauth_login::{Malformed, percent_decode_bytes};
use crate::profile::{UploadSettings, clauth_dir, create_new_600, mkdir_700, read_app_state};

/// The route's path under [`API_PREFIX`].
pub(crate) const FILES_PATH: &str = "/files";
/// How many uploads run at once.
const MAX_RUNNING: usize = 4;
/// How many files the store holds, running uploads included: a one-byte file
/// costs two inodes, so the byte bound alone bounds nothing.
const MAX_FILES: usize = 1_000;
/// What an upload must leave free on the store's disk, since the first writes a
/// full disk fails are the credential files a token rotation lands.
const RESERVED_FREE: u64 = 1_073_741_824;
const MB: u64 = 1_048_576;
/// The piece a body is read and written in.
const CHUNK: usize = 64 * 1024;
/// An upload's file until its last byte is on disk. `~` never survives into a
/// stored name.
const PARTIAL: &str = "~upload";
/// How long a stored name is at most, in bytes, once composed.
const MAX_NAME_BYTES: usize = 128;
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Whether a request's body goes to the store rather than into memory.
pub(super) fn takes_body(method: &str, path: &str) -> bool {
    method == "POST" && path.strip_prefix(API_PREFIX) == Some(FILES_PATH)
}

/// The answer to a stored upload.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct FileStored {
    ok: bool,
    /// 32 lowercase hex digits, the name later requests give the file.
    id: String,
    /// The name the file is stored under, which can differ from the one sent.
    name: String,
    size: u64,
}

/// Why an upload stored nothing.
enum Refusal {
    LengthRequired,
    BadName,
    TooLarge {
        max_mb: u32,
    },
    Busy,
    Full {
        keep_hours: u32,
    },
    /// The client left, or sent something that does not read.
    CutOff,
    /// The client stalled, or the upload's time ran out.
    TimedOut,
    /// clauth's own failure, already logged.
    Failed,
}

impl Refusal {
    fn response(&self) -> Response {
        match *self {
            Self::LengthRequired => Response::error(411, "length_required"),
            Self::BadName | Self::CutOff => Response::error(400, "bad_request"),
            Self::TooLarge { max_mb } => Response::refused(
                413,
                "payload_too_large",
                &format!("that file is over the limit of {max_mb} MB"),
            ),
            Self::Busy => Response::refused(
                503,
                "uploads_busy",
                &format!("{MAX_RUNNING} uploads are already running; send it again when one ends"),
            ),
            Self::Full { keep_hours } => {
                let unit = if keep_hours == 1 { "hour" } else { "hours" };
                Response::refused(
                    507,
                    "store_full",
                    &format!(
                        "clauth has no room for that file; uploads are deleted {keep_hours} \
                         {unit} after they arrive"
                    ),
                )
            }
            Self::TimedOut => Response::error(408, "request_timeout"),
            Self::Failed => Response::error(500, "internal"),
        }
    }

    /// A failed write in the store: a full disk is the store's own refusal, and
    /// anything else is logged here, since no answer names it.
    fn from_write(e: &std::io::Error, keep_hours: u32) -> Self {
        if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded) {
            return Self::Full { keep_hours };
        }
        Self::failed(e)
    }

    fn failed(e: &dyn std::fmt::Display) -> Self {
        logline!(
            "clauth api: an upload could not be stored: {}",
            sanitize_for_log(&e.to_string())
        );
        Self::Failed
    }
}

/// A stored file's name on the wire and on disk: 128 random bits as 32
/// lowercase hex digits, the one shape the sweep and a lookup accept.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FileId(String);

impl FileId {
    fn mint() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)?;
        Ok(Self(hex::encode(bytes)))
    }

    fn parse(text: &str) -> Option<Self> {
        let is_id = text.len() == 32
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        is_id.then(|| Self(text.to_string()))
    }
}

/// One stored file a prompt carries, in the order the prompt named it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredFile {
    /// The id the store holds it under, which [`Store::holds`] answers for.
    pub(crate) id: String,
    /// Where it lies, the home directory spelled out.
    pub(crate) path: String,
}

/// Why a prompt's `files` names nothing a prompt can carry.
pub(crate) enum FilesRefusal {
    /// Not a list of at most `per_prompt` ids, each once.
    BadFile { per_prompt: u32 },
    /// An id the store does not hold, or one past its deletion time.
    NotFound,
    /// clauth's own failure, already logged.
    Failed,
}

impl FilesRefusal {
    pub(crate) fn response(&self) -> Response {
        match *self {
            Self::BadFile { per_prompt } => {
                let unit = if per_prompt == 1 { "file" } else { "files" };
                Response::refused(
                    400,
                    "bad_file",
                    &format!("a prompt takes up to {per_prompt} uploaded {unit}, each once"),
                )
            }
            Self::NotFound => Response::refused(
                404,
                "file_not_found",
                "one of those files is not stored any more; upload it again",
            ),
            Self::Failed => Response::error(500, "internal"),
        }
    }
}

/// Every character that is no letter, digit or combining mark of any script, and
/// none of `.`, `-` and `_`.
#[expect(clippy::expect_used, reason = "the pattern is a literal")]
static REPLACED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[^\p{L}\p{M}\p{Nd}._-]").expect("the replaced-character pattern is a literal")
});

/// The name a file is stored under, `None` for one that is refused. `raw` is
/// the query value as it came: decoded once here, so a `%25` pair yields text
/// and never a second escape.
fn stored_name(raw: &str) -> Option<String> {
    let decoded = percent_decode_bytes(raw, false, Malformed::Refuse)?;
    let name: String = std::str::from_utf8(&decoded).ok()?.nfc().collect();
    let refused = name.is_empty()
        || name.len() > MAX_NAME_BYTES
        // `.` and `..` end in a dot too.
        || name.ends_with(['.', ' '])
        || name.contains(|c| matches!(c, '/' | '\\' | ':') || unsafe_on_terminal(c))
        || is_windows_device(&name);
    (!refused).then(|| REPLACED.replace_all(&name, "_").into_owned())
}

/// Whether Windows opens a device for this name in any directory: the part
/// before the first dot decides, in any case, trailing spaces aside.
fn is_windows_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    // Windows takes the superscripts one to three for a port's digit too.
    let is_port = |port: &str| {
        let mut digits = port.chars();
        matches!(
            digits.next(),
            Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
        ) && digits.next().is_none()
    };
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || port.is_some_and(is_port)
}

/// What is free for this user on the disk holding a path, in bytes.
type FreeSpace = Box<dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync>;
type WritePiece = Box<dyn Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()> + Send + Sync>;

/// The disk under the store. A test answers for one that is nearly full.
struct Disk {
    free: FreeSpace,
    write: WritePiece,
}

/// One upload between its admission and its end.
struct Running {
    declared: u64,
    written: u64,
}

#[derive(Default)]
struct Ledger {
    /// The bytes of each file on disk.
    kept: BTreeMap<FileId, u64>,
    running: BTreeMap<FileId, Running>,
    /// The last `[serve.files]` that read.
    last_settings: Option<UploadSettings>,
    /// Each `[serve.files]` fault already logged, as its key and its value.
    noted: BTreeSet<(String, String)>,
    /// What the last sweep could not do, so each lasting failure is one line.
    unswept: BTreeSet<String>,
}

impl Ledger {
    /// What the store holds, each running upload at its declared length.
    fn bytes(&self) -> u64 {
        let running = self.running.values().map(|upload| upload.declared);
        self.kept
            .values()
            .copied()
            .chain(running)
            .fold(0, u64::saturating_add)
    }

    /// What the running uploads have yet to take from the disk.
    fn unwritten(&self) -> u64 {
        self.running
            .values()
            .map(|upload| upload.declared.saturating_sub(upload.written))
            .fold(0, u64::saturating_add)
    }
}

/// What one directory of the store holds.
struct Found {
    bytes: u64,
    /// When its upload ended, `None` for one that never did.
    uploaded: Option<SystemTime>,
}

impl Found {
    fn read(dir: &Path) -> std::io::Result<Self> {
        let mut found = Self {
            bytes: 0,
            uploaded: None,
        };
        let mut whole = true;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // `DirEntry::metadata` reads a link as the link.
            let meta = entry.metadata()?;
            found.bytes = found.bytes.saturating_add(meta.len());
            whole &= entry.file_name() != PARTIAL;
            let modified = meta.modified()?;
            found.uploaded = Some(found.uploaded.map_or(modified, |seen| seen.min(modified)));
        }
        found.uploaded = found.uploaded.filter(|_| whole);
        Ok(found)
    }
}

/// The uploaded files and the room they take. One per daemon.
pub(crate) struct Store {
    ledger: RankedMutex<Ledger, rank::Uploads>,
    disk: Disk,
    /// What `upload_minutes` counts in, so a test can run one out.
    minute: Duration,
    /// The mod bridge hub, when one exists: a sweep that deletes uploads
    /// tells it which files left, so every conversation's list drops them.
    #[cfg(unix)]
    hub: Option<std::sync::Arc<crate::daemon::bridge::Hub>>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            ledger: RankedMutex::new(Ledger::default()),
            disk: Disk {
                free: Box::new(|path| fs4::available_space(path)),
                write: Box::new(Write::write_all),
            },
            minute: Duration::from_secs(60),
            #[cfg(unix)]
            hub: None,
        }
    }
}

impl Store {
    /// A store whose sweeps report the uploads they deleted to `bridge`'s hub.
    #[cfg(unix)]
    pub(crate) fn reporting_to(bridge: Option<std::sync::Arc<crate::daemon::bridge::Hub>>) -> Self {
        Self {
            hub: bridge,
            ..Self::default()
        }
    }
}

impl Store {
    fn ledger(&self) -> RankedGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `[serve.files]` read fresh, so an edit counts from the next upload on. A
    /// `profiles.toml` that does not read, or is missing as it is inside a
    /// rename-aside save, answers the last settings that read: a limit the user
    /// raised must not fall back while an editor saves. `None` when the file
    /// does not read and none did before. Each value that did not count as
    /// written is logged once.
    pub(super) fn settings(&self) -> Option<UploadSettings> {
        let read = read_app_state();
        let mut ledger = self.ledger();
        let settings = match read {
            Ok(Some(state)) => state.serve.files,
            Ok(None) => return Some(ledger.last_settings.clone().unwrap_or_default()),
            Err(_) => return ledger.last_settings.clone(),
        };
        let faults: Vec<_> = settings
            .faults
            .iter()
            .filter(|fault| {
                ledger
                    .noted
                    .insert((fault.key.clone(), fault.written.clone()))
            })
            .cloned()
            .collect();
        ledger.last_settings = Some(settings.clone());
        drop(ledger);
        for fault in faults {
            logline!(
                "clauth api: {} in profiles.toml holds {:?}: {}",
                fault.key,
                sanitize_for_log(&fault.written),
                fault.reason
            );
        }
        Some(settings)
    }

    /// Whether the store still holds the file `id`. Once it does not, it never
    /// will again: an id is minted for one upload and leaves the ledger only
    /// when the sweep finds its directory gone or deletes it. The mod bridge
    /// asks it, so it is unix-only as the bridge is.
    #[cfg(unix)]
    pub(crate) fn holds(&self, id: &str) -> bool {
        FileId::parse(id).is_some_and(|id| self.ledger().kept.contains_key(&id))
    }

    /// The stored files a prompt's `files` names, in its order: absent and `[]`
    /// name none; the route passes JSON `null` to this as absent. Each entry
    /// must be an id's shape, named once, and at
    /// most `per_prompt` of them; an id reaches the disk only once the ledger
    /// holds it, and its file then counts only while it is the one whole file
    /// in its directory and short of its deletion time. A `[serve.files]` that
    /// never read leaves every file short of it, as the sweep does.
    pub(crate) fn prompt_files(
        &self,
        files: &serde_json::Value,
        now: SystemTime,
    ) -> Result<Vec<StoredFile>, FilesRefusal> {
        if files.as_array().is_some_and(Vec::is_empty) {
            return Ok(Vec::new());
        }
        let settings = self.settings();
        let per_prompt = settings.as_ref().map_or_else(
            || UploadSettings::default().per_prompt,
            |settings| settings.per_prompt,
        );
        let bad = || FilesRefusal::BadFile { per_prompt };
        let named = files.as_array().ok_or_else(bad)?;
        if named.len() > usize::try_from(per_prompt).unwrap_or(usize::MAX) {
            return Err(bad());
        }
        let mut ids: Vec<FileId> = Vec::with_capacity(named.len());
        for entry in named {
            let id = entry.as_str().and_then(FileId::parse).ok_or_else(bad)?;
            if ids.contains(&id) {
                return Err(bad());
            }
            ids.push(id);
        }
        if !ids.iter().all(|id| self.ledger().kept.contains_key(id)) {
            return Err(FilesRefusal::NotFound);
        }
        let keep =
            settings.map(|settings| Duration::from_secs(u64::from(settings.keep_hours) * 3_600));
        let root = store_root().map_err(|e| {
            logline!(
                "clauth api: the upload store cannot be named: {}",
                sanitize_for_log(&format!("{e:#}"))
            );
            FilesRefusal::Failed
        })?;
        ids.into_iter()
            .map(|id| {
                let file = match whole_file(&root.join(&id.0)) {
                    Ok(Some((file, uploaded))) => {
                        let age = now.duration_since(uploaded).unwrap_or_default();
                        if keep.is_some_and(|keep| age >= keep) {
                            return Err(FilesRefusal::NotFound);
                        }
                        file
                    }
                    Ok(None) => return Err(FilesRefusal::NotFound),
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        return Err(FilesRefusal::NotFound);
                    }
                    Err(e) => {
                        logline!("clauth api: the upload {} cannot be read: {e}", id.0);
                        return Err(FilesRefusal::Failed);
                    }
                };
                let Some(path) = file.to_str() else {
                    logline!("clauth api: the upload {}'s path is not UTF-8", id.0);
                    return Err(FilesRefusal::Failed);
                };
                Ok(StoredFile {
                    path: path.to_owned(),
                    id: id.0,
                })
            })
            .collect()
    }

    /// How long one upload may run.
    pub(super) fn upload_time(&self) -> Duration {
        self.minute * self.settings().unwrap_or_default().upload_minutes
    }

    /// Hold room for an upload of `declared` bytes until the [`Reservation`]
    /// ends. The free space is read under the ledger's lock, after what the
    /// running uploads still owe the disk, so a write landing in between only
    /// ever lowers the figure.
    fn admit(
        self: &Arc<Self>,
        declared: u64,
        settings: &UploadSettings,
    ) -> Result<Reservation, Refusal> {
        let full = Refusal::Full {
            keep_hours: settings.keep_hours,
        };
        let root = store_root().map_err(|e| Refusal::failed(&format!("{e:#}")))?;
        // An upload refused here leaves no empty store behind, so the disk is
        // measured above one that does not exist yet.
        let measured = if is_real_dir(&root).map_err(|e| Refusal::failed(&e))? {
            root.as_path()
        } else {
            root.parent().unwrap_or(&root)
        };
        let id = FileId::mint().map_err(|e| Refusal::failed(&e))?;

        let mut ledger = self.ledger();
        if ledger.running.len() >= MAX_RUNNING {
            return Err(Refusal::Busy);
        }
        let files = ledger.kept.len() + ledger.running.len();
        if files >= MAX_FILES
            || ledger.bytes().saturating_add(declared) > u64::from(settings.store_mb) * MB
        {
            return Err(full);
        }
        let owed = ledger
            .unwritten()
            .saturating_add(declared)
            .saturating_add(RESERVED_FREE);
        match (self.disk.free)(measured) {
            Ok(free) if free >= owed => {}
            Ok(_) => return Err(full),
            Err(e) => {
                drop(ledger);
                return Err(Refusal::failed(&e));
            }
        }
        ledger.running.insert(
            id.clone(),
            Running {
                declared,
                written: 0,
            },
        );
        drop(ledger);
        Ok(Reservation {
            dir: root.join(&id.0),
            store: Arc::clone(self),
            id,
        })
    }

    /// Delete what is due at `now` and recount the rest. A failure is logged
    /// once while it lasts. Files the sweep deleted are reported to the mod
    /// bridge's hub, so no conversation keeps listing them.
    pub(super) fn sweep(&self, now: SystemTime) {
        let (faults, removed) = self.sweep_store(now).unwrap_or_else(|e| {
            (
                BTreeSet::from([format!("the upload store cannot be swept: {e:#}")]),
                BTreeSet::new(),
            )
        });
        let known = std::mem::replace(&mut self.ledger().unswept, faults.clone());
        for fault in faults.difference(&known) {
            logline!("clauth daemon: {}", sanitize_for_log(fault));
        }
        #[cfg(unix)]
        if let Some(hub) = &self.hub {
            hub.forget_store_files(&removed);
        }
        #[cfg(not(unix))]
        let _ = removed;
    }

    /// [`sweep`](Self::sweep)'s work: what it could not judge or delete comes
    /// back, and still counts; also the ids it deleted.
    fn sweep_store(&self, now: SystemTime) -> anyhow::Result<(BTreeSet<String>, BTreeSet<String>)> {
        // Without a setting to go by nothing is too old: the one it cannot read
        // may keep files for longer than the default.
        let keep = self
            .settings()
            .map(|settings| Duration::from_secs(u64::from(settings.keep_hours) * 3_600));
        let root = store_root()?;
        let before: BTreeSet<FileId> = self.ledger().kept.keys().cloned().collect();
        let mut faults = BTreeSet::new();
        let mut seen = BTreeMap::new();
        if is_real_dir(&root)? {
            for entry in std::fs::read_dir(&root)? {
                let entry = entry?;
                let Some(id) = entry.file_name().to_str().and_then(FileId::parse) else {
                    continue;
                };
                // An upload holds its place before its directory exists and
                // gives it up once the directory is whole or gone, so one
                // listed here that is not running is never written again.
                if self.ledger().running.contains_key(&id) {
                    continue;
                }
                match sweep_one(&entry, now, keep) {
                    Ok(None) => {}
                    Ok(Some(bytes)) => {
                        seen.insert(id, bytes);
                    }
                    Err(Unswept { bytes, e }) => {
                        faults.insert(format!("the upload {} cannot be deleted: {e}", id.0));
                        seen.insert(id, bytes);
                    }
                }
            }
        }
        let removed: BTreeSet<String> = before
            .iter()
            .filter(|id| !seen.contains_key(*id))
            .map(|id| id.0.clone())
            .collect();
        let mut ledger = self.ledger();
        // An upload that ended since `before` was taken counted itself.
        ledger
            .kept
            .retain(|id, _| !before.contains(id) || seen.contains_key(id));
        ledger.kept.extend(seen);
        drop(ledger);
        Ok((faults, removed))
    }
}

/// A store directory the sweep could not judge or delete, and the bytes it
/// still counts for, none where they cannot be read.
struct Unswept {
    bytes: u64,
    e: std::io::Error,
}

/// Delete the store directory `entry` if it is due; its bytes when it stays.
/// What is no real directory is none of the store's and stays uncounted.
fn sweep_one(
    entry: &std::fs::DirEntry,
    now: SystemTime,
    keep: Option<Duration>,
) -> Result<Option<u64>, Unswept> {
    // `DirEntry::file_type` reads a link as the link.
    let dir = entry.path();
    let found = match entry
        .file_type()
        .and_then(|kind| kind.is_dir().then(|| Found::read(&dir)).transpose())
    {
        Ok(Some(found)) => found,
        Ok(None) => return Ok(None),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Unswept { bytes: 0, e }),
    };
    let bytes = found.bytes;
    let due = found.uploaded.is_none_or(|uploaded| {
        // A time ahead of the clock has no age yet.
        let age = now.duration_since(uploaded).unwrap_or_default();
        keep.is_some_and(|keep| age >= keep)
    });
    if !due {
        return Ok(Some(bytes));
    }
    match remove_upload(&dir) {
        Ok(()) => Ok(None),
        Err(e) => Err(Unswept { bytes, e }),
    }
}

/// `remove_dir_all` removes a link it meets and never what the link names.
fn remove_upload(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn store_root() -> anyhow::Result<PathBuf> {
    Ok(clauth_dir()?.join("files"))
}

/// Whether the store's directory is there, `false` when nothing is. A link or a
/// file in its place is an error: the store never reaches through one.
fn is_real_dir(root: &Path) -> std::io::Result<bool> {
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(std::io::Error::new(
            ErrorKind::NotADirectory,
            format!("{} is not a directory", root.display()),
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The one whole file an upload's directory holds and when its upload ended;
/// `None` when the directory is a link or holds anything else. Nothing in it
/// is followed.
fn whole_file(dir: &Path) -> std::io::Result<Option<(PathBuf, SystemTime)>> {
    if !dir.symlink_metadata()?.is_dir() {
        return Ok(None);
    }
    let mut found = None;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        // `DirEntry::metadata` reads a link as the link.
        let meta = entry.metadata()?;
        if found.is_some() || !meta.is_file() || entry.file_name() == PARTIAL {
            return Ok(None);
        }
        found = Some((entry.path(), meta.modified()?));
    }
    Ok(found)
}

/// One running upload's place in the store. However the upload ends, dropping
/// this removes what it wrote and gives its room back, unless it was
/// [kept](Self::keep).
struct Reservation {
    store: Arc<Store>,
    id: FileId,
    dir: PathBuf,
}

impl Reservation {
    fn wrote(&self, bytes: u64) {
        if let Some(upload) = self.store.ledger().running.get_mut(&self.id) {
            upload.written = upload.written.saturating_add(bytes);
        }
    }

    /// Turn the place into that of a file on disk, in one step of the ledger.
    fn keep(&self) {
        let mut ledger = self.store.ledger();
        if let Some(upload) = ledger.running.remove(&self.id) {
            ledger.kept.insert(self.id.clone(), upload.written);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // Kept: no place is left to give back.
        if !self.store.ledger().running.contains_key(&self.id) {
            return;
        }
        // The files go first, so the room is never counted free while they
        // still take it. One that stays counts as a file until a sweep gets it.
        match remove_upload(&self.dir) {
            Ok(()) => {
                self.store.ledger().running.remove(&self.id);
            }
            Err(e) => {
                self.keep();
                logline!("clauth api: an ended upload's file could not be deleted: {e}");
            }
        }
    }
}

/// An admitted upload, waiting for its body.
pub(crate) struct Intake {
    place: Reservation,
    name: String,
    declared: u64,
    keep_hours: u32,
}

impl Intake {
    /// Take the body in and answer, with what the upload's log line says beside
    /// its size. Whatever ends it short of the last byte leaves no file behind.
    pub(crate) fn receive(
        self,
        body: &mut UnreadBody,
        stream: &mut dyn Read,
    ) -> (Response, String) {
        match self.store(body, stream) {
            Ok(stored) => (
                Response::serialize(200, &stored),
                format!(" id={} name={:?}", stored.id, stored.name),
            ),
            Err(refusal) => (
                refusal.response(),
                format!(" stopped after {} bytes", body.taken()),
            ),
        }
    }

    fn store(self, body: &mut UnreadBody, stream: &mut dyn Read) -> Result<FileStored, Refusal> {
        let Self {
            place,
            name,
            declared,
            keep_hours,
        } = self;
        let refuse = |e: std::io::Error| Refusal::from_write(&e, keep_hours);

        mkdir_700(&place.dir).map_err(refuse)?;
        let partial = place.dir.join(PARTIAL);
        let mut file = create_new_600(&partial).map_err(refuse)?;
        let mut piece = vec![0u8; CHUNK];
        while !body.is_spent() {
            let n = match body.read(stream, &mut piece) {
                Ok(0) => return Err(Refusal::CutOff),
                Ok(n) => n,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(Refusal::TimedOut);
                }
                Err(_) => return Err(Refusal::CutOff),
            };
            (place.store.disk.write)(&mut file, &piece[..n]).map_err(refuse)?;
            place.wrote(n as u64);
        }
        // A file system may report a full disk only here.
        file.sync_all().map_err(refuse)?;
        drop(file);
        std::fs::rename(&partial, place.dir.join(&name)).map_err(refuse)?;
        place.keep();
        Ok(FileStored {
            ok: true,
            id: place.id.0.clone(),
            name,
            size: declared,
        })
    }
}

/// Sweep `store` now, then every [`SWEEP_EVERY`] for the daemon's life, on a
/// thread of its own.
pub(crate) fn spawn_sweeper(store: Arc<Store>) -> std::io::Result<()> {
    spawn_sweeper_every(store, SWEEP_EVERY, crossbeam_channel::never()).map(drop)
}

/// [`spawn_sweeper`] at a given pace, until `shutdown` fires or disconnects.
fn spawn_sweeper_every(
    store: Arc<Store>,
    every: Duration,
    shutdown: crossbeam_channel::Receiver<()>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("clauth-files".to_string())
        .spawn(move || {
            loop {
                store.sweep(SystemTime::now());
                if shutdown.recv_timeout(every) != Err(crossbeam_channel::RecvTimeoutError::Timeout)
                {
                    return;
                }
            }
        })
}

/// The request body as the document shows it: raw bytes, which nothing here
/// holds whole.
enum FileBytes {}

impl utoipa::PartialSchema for FileBytes {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};

        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl utoipa::ToSchema for FileBytes {}

/// `POST /api/v1/files?name=<name>` — store one file, its bytes as the body.
///
/// What the request's head decides is answered at once, so a refusal can arrive
/// while the body is still being sent. The connection then takes the rest of
/// the body in, keeps none of it, and closes.
#[utoipa::path(
    post,
    path = "/api/v1/files",
    params(
        ("name" = String, Query, description = "the file's name, percent-encoded UTF-8, at most 128 bytes once decoded and composed (NFC). Letters, digits and combining marks of every script, `.`, `-` and `_` stay and every other character becomes `_`, so the stored name in the answer can differ. Refused: an empty name, `.`, `..`, one holding `/`, `\\`, `:`, a control character or a display-reordering one, one ending in a dot or a space, and a Windows device name (`CON`, `nul.txt`)")
    ),
    request_body(content = inline(FileBytes), description = "the file's bytes, stored as sent. `Content-Length` is required; an empty file is one of length 0", content_type = "application/octet-stream"),
    responses(
        (status = 200, description = "the file is stored and deleted `keep_hours` (`[serve.files]` in profiles.toml, 24 by default) from now; `name` is the name it is stored under", body = FileStored),
        (status = 400, description = "the name is missing or refused, or the body ended before its declared length (`bad_request`)", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 408, description = "the body stalled, or the upload ran longer than upload_minutes under [serve.files] in profiles.toml, 10 by default (`request_timeout`)", body = ErrorBody),
        (status = 411, description = "no Content-Length, a chunked body included (`length_required`)", body = ErrorBody),
        (status = 413, description = "the file is over max_mb under [serve.files], 30 by default; 1 MB is 1,048,576 bytes (`payload_too_large`)", body = ErrorBody),
        (status = 500, description = "the device list does not read, or the file could not be stored (`internal`)", body = ErrorBody),
        (status = 503, description = "4 uploads are already running (`uploads_busy`; retry once one ends)", body = ErrorBody),
        (status = 507, description = "the store would pass store_mb under [serve.files], 1024 by default, or 1,000 files, or leave under 1 GB free on its disk; running uploads count at their declared length (`store_full`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn upload(ctx: &ApiContext, req: &Request, _: &Caller<'_>) -> Response {
    match admit(&ctx.uploads, req) {
        Ok(intake) => Response::receiving(intake),
        Err(refusal) => refusal.response(),
    }
}

fn admit(store: &Arc<Store>, req: &Request) -> Result<Intake, Refusal> {
    let settings = store.settings().unwrap_or_default();
    let declared = req
        .unread
        .as_ref()
        .and_then(UnreadBody::declared)
        .ok_or(Refusal::LengthRequired)?;
    if declared > u64::from(settings.max_mb) * MB {
        return Err(Refusal::TooLarge {
            max_mb: settings.max_mb,
        });
    }
    let name = req
        .param("name")
        .and_then(stored_name)
        .ok_or(Refusal::BadName)?;
    Ok(Intake {
        place: store.admit(declared, &settings)?,
        name,
        declared,
        keep_hours: settings.keep_hours,
    })
}

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_files.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_files_wire.rs"]
mod wire_tests;
