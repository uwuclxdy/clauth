//! Shared engine for clauth's carried-rank JSON reconcilers.
//!
//! Two Claude Code files need the same treatment: `.claude.json`
//! ([`crate::claude_json`]) and `settings.json` ([`crate::settings_sync`]). Both
//! exist as one logical document spread across the operator's own copy plus one
//! copy per profile runtime; both must converge on the fields that are user
//! preference while every copy keeps the fields that name its own account; and
//! both are rewritten in place by a Claude Code that can be caught mid-write.
//!
//! Only two things differ between them: the file name, and which keys are
//! per-profile. So the read/parse/skip, carried-rank winner, merge, member
//! enumeration, mtime-cache fast path, and atomic-write-only-on-change
//! machinery lives here once, and each caller supplies its base file plus one
//! [`KeyRule`] function.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::logline::logline;
use crate::profile::{atomic_write_600, atomic_write_600_with};

/// The one mtime every back-dated clauth copy is stamped at, in seconds since
/// `SystemTime::UNIX_EPOCH`: 1980-01-02T00:00:00Z. That is below every Claude
/// Code write on a clock past it, and inside the date range FAT and exFAT
/// store — their date field starts at 1980-01-01, local time — with one day of
/// margin, so in any UTC offset the stamp converts to a local time no earlier
/// than 1980-01-01.
pub(crate) const FLOOR_STAMP_SECS: u64 = 315_619_200;

/// [`FLOOR_STAMP_SECS`] as a `SystemTime`: the back-date stamp the wire's
/// created home and every seed carry.
pub(crate) fn floor_stamp() -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(FLOOR_STAMP_SECS)
}

/// Test-only per-path write counter: incremented once in [`write_member`] for
/// every member the syncer actually rewrites, so a test can pin how many times
/// each copy was written when N wrapper processes race. Process-global, so a
/// test driving several writer threads sums them; every reader resets it while
/// holding a `HomeSandbox`, whose `HOME_TEST_LOCK` serializes the whole sandbox
/// lifetime, and never reads it unsandboxed.
#[cfg(test)]
static WRITE_COUNTS: std::sync::LazyLock<Mutex<std::collections::HashMap<PathBuf, u64>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Clear [`WRITE_COUNTS`]. Test-only.
#[cfg(test)]
pub(crate) fn reset_write_counts() {
    WRITE_COUNTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// How many times `path` has been rewritten since the last
/// [`reset_write_counts`]. Test-only.
#[cfg(test)]
pub(crate) fn write_count(path: &Path) -> u64 {
    WRITE_COUNTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
        .copied()
        .unwrap_or(0)
}

/// Test-only interleave point inside [`sync_paths`], after every member is read
/// and before the first write. A test arms it to hold every reader at that
/// instant, making the read-then-write race the N-wrapper defect is built on
/// deterministic. `None` is inert. Process-global; armed and disarmed only while
/// the arming test holds a `HomeSandbox`, so `HOME_TEST_LOCK` already serializes
/// it (the hook is taken UNDER the sandbox, never beside it).
#[cfg(test)]
static INTERLEAVE_HOOK: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Arm or clear the [`INTERLEAVE_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_interleave_hook(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *INTERLEAVE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// Invoke the armed hook, if any. Clones the `Arc` so the hook runs OUTSIDE the
/// slot lock: the hook blocks readers, and holding the slot lock across it would
/// keep every other reader from even reaching the hook.
#[cfg(test)]
fn run_interleave_hook() {
    let hook = INTERLEAVE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Test-only interleave point inside [`sync_paths`]'s write loop, at the top of
/// each non-winner target's iteration — after the winner skip, before the
/// winner/target re-stat checks. A test arms it to park the loop between two
/// target writes, making the "Claude Code write lands mid-loop" race
/// deterministic. `None` is inert. Process-global; armed and disarmed only while
/// the arming test holds a `HomeSandbox`, so `HOME_TEST_LOCK` already serializes
/// it (the hook is taken UNDER the sandbox, never beside it).
#[cfg(test)]
static WRITE_LOOP_HOOK: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Arm or clear the [`WRITE_LOOP_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_write_loop_hook(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *WRITE_LOOP_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// Invoke the armed [`WRITE_LOOP_HOOK`], if any. Same clone-outside-the-slot
/// discipline as [`run_interleave_hook`]: the hook parks the writer, and the slot
/// lock must not be held across that park.
#[cfg(test)]
fn run_write_loop_hook() {
    let hook = WRITE_LOOP_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Test-only interleave point inside [`sync_paths`]'s write loop, after the
/// winner/target re-stat checks and the merge+serialize, immediately before the
/// [`write_member`] rename. A test arms it to park a Claude Code write on the
/// winner inside the span the per-iteration re-stat cannot see — making the
/// "write lands between the re-stat and the rename" race deterministic. `None`
/// is inert; armed and disarmed only while the arming test holds a
/// `HomeSandbox`, so `HOME_TEST_LOCK` already serializes it.
#[cfg(test)]
static PRE_RENAME_HOOK: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Arm or clear the [`PRE_RENAME_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_pre_rename_hook(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *PRE_RENAME_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// Invoke the armed [`PRE_RENAME_HOOK`], if any. Same clone-outside-the-slot
/// discipline as [`run_interleave_hook`]: the hook parks the writer, and the
/// slot lock must not be held across that park.
#[cfg(test)]
fn run_pre_rename_hook() {
    let hook = PRE_RENAME_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Test-only interleave point at the end of [`write_member`], after the rename
/// swapped the inode and before the call returns. A test arms it to land a
/// Claude Code write on the just-renamed destination, making the "a write
/// lands right after clauth's rename" race deterministic. `None` is inert;
/// armed and disarmed only while the arming test holds a `HomeSandbox`, so
/// `HOME_TEST_LOCK` already serializes it.
#[cfg(test)]
static POST_WRITE_HOOK: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Arm or clear the [`POST_WRITE_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_post_write_hook(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *POST_WRITE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// Invoke the armed [`POST_WRITE_HOOK`], if any. Same clone-outside-the-slot
/// discipline as [`run_interleave_hook`]: the hook runs OUTSIDE the slot lock.
#[cfg(test)]
fn run_post_write_hook() {
    let hook = POST_WRITE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Test-only interleave point inside [`write_member`]'s pre-rename callback,
/// after the temp file is written and before the winner re-stat that decides
/// the back-date. A test arms it to park a Claude Code write on the winner in
/// the span the back-date decision must still see.
/// `None` is inert; armed and disarmed only while the arming test holds a
/// `HomeSandbox`, so `HOME_TEST_LOCK` already serializes it.
#[cfg(test)]
static POST_TEMP_HOOK: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// Arm or clear the [`POST_TEMP_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_post_temp_hook(hook: Option<Box<dyn Fn() + Send + Sync>>) {
    *POST_TEMP_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook.map(std::sync::Arc::from);
}

/// Invoke the armed [`POST_TEMP_HOOK`], if any. Same clone-outside-the-slot
/// discipline as [`run_interleave_hook`]: the hook parks the writer, and the
/// slot lock must not be held across that park.
#[cfg(test)]
fn run_post_temp_hook() {
    let hook = POST_TEMP_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Test-only seam folded into [`write_copy_and_record`]'s back-date stamp
/// result, forcing the stamped write to fail the way a filesystem this stamp
/// cannot land on would. `false` is inert; armed only while the arming test
/// holds the home test lock (`HomeSandbox` or `with_fake_home`), so
/// `HOME_TEST_LOCK` already serializes it. A mutant that drops `set_modified`'s
/// own result before the fold survives: no portable fault makes that syscall
/// itself fail here.
#[cfg(test)]
static STAMP_ERROR_HOOK: Mutex<bool> = Mutex::new(false);

/// Arm or clear the [`STAMP_ERROR_HOOK`]. Test-only.
#[cfg(test)]
pub(crate) fn set_stamp_error_hook(armed: bool) {
    *STAMP_ERROR_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = armed;
}

/// Fail the stamp when the [`STAMP_ERROR_HOOK`] is armed, else `Ok(())`.
/// Test-only.
#[cfg(test)]
fn run_stamp_error_hook() -> std::io::Result<()> {
    if *STAMP_ERROR_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        Err(std::io::Error::other("test-forced stamp failure"))
    } else {
        Ok(())
    }
}

/// Where a key sits in a synced document. Only a nested rule descends.
#[derive(Debug, Clone, Copy)]
pub(crate) enum KeyPath<'a> {
    Top(&'a str),
    Nested { parent: &'a str, key: &'a str },
    Leaf { parent: &'a str, key: &'a str },
}

/// What the syncer does with one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyRule {
    /// The winner's value replaces every other member's, and a key the winner
    /// dropped is removed everywhere.
    Shared,
    /// Every member keeps its own value; the winner's never propagates.
    PerProfile,
    /// Object-valued: descend and rule its keys one by one.
    Nested,
}

/// One member's stat for [`run_with_cache`]'s fast path: its mtime and size,
/// and the date of a link the user keeps there ([`user_link_date`]), which may
/// lead to another file of the same mtime and size. A changed member SET, or
/// any change of a member's stat in either direction, reads as a change — so a
/// member appearing at the floor stamp (the wire's created home) wakes the pass
/// a newest-mtime-only key would skip forever.
#[derive(PartialEq)]
pub(crate) struct MemberSnapshot {
    path: PathBuf,
    mtime: SystemTime,
    size: u64,
    linked: Option<SystemTime>,
}

/// One [`MemberSnapshot`] per stattable member, sorted by path so a listing
/// whose order changed with the same members and stats reads as the same
/// snapshot. Stat-only — the fast path callers use to skip a tick with no
/// reads, parses, or writes. A member that cannot be statted (missing,
/// unreadable) is absent, so it reappearing reads as a set change.
fn stat_snapshot(paths: &[PathBuf]) -> Vec<MemberSnapshot> {
    let mut snapshot: Vec<MemberSnapshot> = paths
        .iter()
        .filter_map(|p| {
            let meta = std::fs::metadata(p).ok()?;
            Some(MemberSnapshot {
                path: p.clone(),
                mtime: meta.modified().ok()?,
                size: meta.len(),
                linked: user_link_date(p),
            })
        })
        .collect();
    snapshot.sort_by(|a, b| a.path.cmp(&b.path));
    snapshot
}

/// The NAMING walk: the operator's own copy under `base` plus each SHARED
/// runtime copy of `file`, live or dead. Every production call site takes
/// [`live_runtime_files_under`] instead, so this serves the `.claude.json`
/// fixture tests that pin the naming shape.
#[cfg(test)]
pub(crate) fn runtime_files_under(base: &Path, file: &str) -> Vec<PathBuf> {
    let mut paths = vec![base.join(file)];
    paths.extend(
        crate::runtime::shared_runtime_dirs()
            .into_iter()
            .map(|dir| dir.join(file)),
    );
    paths
}

/// The naming walk over the LIVE shared runtime trees only — the member
/// set a reconcile pass may join. A tree no live session holds and no live
/// Claude Code job names is left out: its copy may be a stray Claude Code's
/// first-start file, and merging one would delete the operator's own keys.
pub(crate) fn live_runtime_files_under(base: &Path, file: &str) -> Vec<PathBuf> {
    let mut paths = vec![base.join(file)];
    paths.extend(
        crate::runtime::live_shared_runtime_dirs()
            .into_iter()
            .map(|dir| dir.join(file)),
    );
    paths
}

/// Stat-only fast path around `body`: skip the tick when the stat snapshot of
/// `paths` — one [`MemberSnapshot`] per stattable member — is unchanged from what
/// `cache` records from the last pass that settled (no reads, parses, or
/// writes). `body` returns `Ok(true)` for a settled pass, one that ran and
/// wrote no file and failed to write none: `cache` then holds the snapshot,
/// provided every stat still reads as it did before the body.
/// Any other pass (`Ok(false)`, or an error) leaves `cache` as it was, so the
/// next tick whose stats differ from it runs the body again. A changed member
/// set or any change of a member's stat is a change, so a member appearing at
/// the floor stamp still wakes the pass.
pub(crate) fn run_with_cache(
    cache: &Mutex<Option<Vec<MemberSnapshot>>>,
    paths: &[PathBuf],
    body: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    let snapshot = stat_snapshot(paths);
    if snapshot.is_empty() {
        return Ok(());
    }
    {
        let last = cache.lock().unwrap_or_else(|p| p.into_inner());
        if last.as_ref() == Some(&snapshot) {
            return Ok(());
        }
    }
    if !body()? {
        return Ok(());
    }
    // The snapshot was statted before the body, which can wait on a lock while
    // another process rewrites a member: a pass whose inputs moved under it
    // keys nothing, or that member restored at the snapshot's stat would read
    // as settled. A member rewritten and then restored to its exact earlier
    // stat before this re-stat still reads as unmoved, and the pass keys it.
    if stat_snapshot(paths) != snapshot {
        return Ok(());
    }
    *cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot);
    Ok(())
}

struct Member {
    path: PathBuf,
    stat: ReadStat,
    /// [`link_edit_date`], taken after the bytes were read: a link moved
    /// before the read counts, and one moved after it fails the re-stat.
    linked: Option<SystemTime>,
    obj: Map<String, Value>,
    /// Hex SHA-256 of the bytes this pass read: the echo check's digest leg. A
    /// Claude Code write that keeps the size (one digit changed) and lands on
    /// clauth's own mtime still reads as a different digest, so it is a real
    /// write, not clauth's echo.
    digest: String,
}

impl Member {
    /// The rank of bytes no record entry matches ([`own_rank`]).
    fn own_rank(&self) -> (i64, u32) {
        own_rank(self.stat.mtime, self.linked)
    }
}

/// When the user last changed where a link they keep at the member `path`
/// leads ([`crate::canonical::link_date`]). A runtime copy is clauth's own
/// file, never a link of theirs, so it is not looked at.
fn user_link_date(path: &Path) -> Option<SystemTime> {
    if is_runtime_copy(path) {
        return None;
    }
    crate::canonical::link_date(path)
}

/// [`user_link_date`] as the edit it stands for, so never later than now: a
/// link dated ahead of the clock would outrank every later change.
/// [`MemberSnapshot`] keeps the link's own date, since one that moves with the
/// clock would run a full pass on every look.
fn link_edit_date(path: &Path) -> Option<SystemTime> {
    user_link_date(path).map(|at| at.min(SystemTime::now()))
}

/// The rank of a member no record entry matches: its mtime, or the date of the
/// link the user keeps there where that is later, since leading a link to
/// another file is an edit made then, however old that file is. A date before
/// the epoch cannot be represented and ranks below everything.
fn own_rank(mtime: SystemTime, linked: Option<SystemTime>) -> (i64, u32) {
    mtime_parts(mtime)
        .max(linked.and_then(mtime_parts))
        .unwrap_or((i64::MIN, 0))
}

/// The stat a file's bytes were read under.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadStat {
    pub(crate) mtime: SystemTime,
    pub(crate) size: u64,
    /// Device and inode, `None` off unix, where `std` reads none and clauth
    /// resolves no user link.
    file: Option<(u64, u64)>,
}

impl ReadStat {
    /// `None` where the file system keeps no mtime.
    pub(crate) fn of(meta: &std::fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::MetadataExt;
            Some((meta.dev(), meta.ino()))
        };
        #[cfg(not(unix))]
        let file = None;
        Some(Self {
            mtime: meta.modified().ok()?,
            size: meta.len(),
            file,
        })
    }
}

/// Whether `path` reads as another file, mtime or size than `read`.
/// A changed file means a concurrent in-place write (Claude Code's own) landed
/// inside the read→write window: propagating a stale merge over it would revert
/// that write on the next pass. A vanished or unstatable file counts as changed
/// — never clobber what cannot be re-read. So does another file of the same
/// mtime and size, which a link the user moved leads to: the bytes read are not
/// its own. Shared with [`crate::claude_json`]'s strip, which re-stats home
/// before its own write under the same discipline.
pub(crate) fn member_changed_since_read(path: &Path, read: ReadStat) -> bool {
    let now = std::fs::metadata(path).ok();
    now.and_then(|meta| ReadStat::of(&meta)) != Some(read)
}

/// A pass may delete at most this many shared top-level keys from the
/// operator's own file before it refuses. A winner lacking more than this is
/// almost never a preference deletion but a copy clauth never meant to take
/// part — a stray Claude Code in a runtime-named dir — and the merge would drop
/// those keys from the operator's file and every live sibling at once.
const MAX_SHARED_DELETIONS: usize = 3;

/// `settings.json` top-level keys a reconcile pass never deletes from the
/// operator's file, whatever the count: each one's ABSENCE is destructive in
/// its own right. Claude Code 2.1.314 reads `cleanupPeriodDays ?? wVt`
/// (`wVt = 30`) at startup and unlinks every transcript and most of its config
/// dir older than that; a runtime copy lacking the key while the operator file
/// sets it would make the next merge delete it from the home file and every
/// live copy, re-arming the 30-day default on shared data.
pub(crate) const SETTINGS_PROTECTED_KEYS: &[&str] = &["cleanupPeriodDays"];

/// How many backups of ONE operator file `~/.clauth/backups/` keeps.
const BACKUPS_KEPT: usize = 10;

/// One refused pass: `(operator file, winner path, winner mtime, winner size)`.
type RefusalKey = (PathBuf, PathBuf, SystemTime, u64);

/// The last refused pass per operator file whose backup landed. Both
/// reconcilers share this process, so one file's refusal must not reset the
/// other's latch. The watchdog ticks each reconciler many times a second, so a
/// standing refusal must back the operator's file up and log it once, not once
/// per tick.
static LAST_REFUSAL: Mutex<Vec<RefusalKey>> = Mutex::new(Vec::new());

/// The last refused pass per operator file whose backup failed, so the failure
/// line logs once per refused copy. Separate from [`LAST_REFUSAL`]: a failed
/// backup must stay unlatched there, so every later pass retries it.
static LAST_BACKUP_FAILURE: Mutex<Vec<RefusalKey>> = Mutex::new(Vec::new());

/// Whether `key` is latched in `latches`.
fn latched(latches: &Mutex<Vec<RefusalKey>>, key: &RefusalKey) -> bool {
    latches
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(key)
}

/// Latch `key` in `latches`, replacing that operator file's previous entry.
fn latch(latches: &Mutex<Vec<RefusalKey>>, key: RefusalKey) {
    let mut held = latches
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    held.retain(|k| k.0 != key.0);
    held.push(key);
}

/// Read and parse each file (skipping missing ones and partial writes), pick as
/// winner the member whose bytes carry the newest Claude Code write (a non-echo
/// ranks by [`own_rank`], an echo by the carried rank its record entry stores),
/// and rewrite every other as `winner.shared ∪ target.per_profile` — atomically,
/// only on change. Idempotent after convergence. A concurrent Claude Code write
/// that moves the winner aborts the pass and one that moves a target skips it;
/// the next event or tick re-reads and converges.
///
/// A runtime copy can win only while the written-copy record holds its path: a
/// copy clauth never wrote (a stray Claude Code's first start in a dir shaped
/// like a runtime tree) must never decide what the operator's own file loses.
/// A pass whose winner would delete more than [`MAX_SHARED_DELETIONS`] of the
/// operator file's shared top-level keys, or any key in `protected_keys` the
/// operator file holds, writes nothing, backs that file up and logs the
/// refusal once per distinct winner.
///
/// A runtime copy the record holds no entry for, whose content already equals
/// the merge, is recorded at the winner's rank without a rewrite, so its
/// session's later in-session edit can win. That happens only after the winner
/// is chosen, so an unrecorded copy still never wins the pass that records it.
///
/// Behind a link the user keeps, the operator's file is recorded as read too,
/// at its own rank. That entry is what tells a link made anew to the same file,
/// which changes nothing, from one that leads elsewhere or back again, which
/// ranks by the link's date.
///
/// `operator_file` is the one member Claude Code owns (the copy under the
/// operator's home rather than under `~/.clauth`); see [`write_member`] for why
/// it is written differently.
///
/// `protected_keys` is the reconciler's own list of keys whose absence is
/// destructive (empty for `.claude.json`); the engine only honours it.
pub(crate) fn sync_paths(
    paths: &[PathBuf],
    operator_file: Option<&Path>,
    record: Option<&Path>,
    protected_keys: &[&str],
    rule: impl Fn(KeyPath<'_>) -> KeyRule,
) -> Result<()> {
    sync_paths_reporting_writes(paths, operator_file, record, protected_keys, rule).map(drop)
}

/// [`sync_paths`], returning whether the pass wrote a file or failed to: a
/// member, the written-copy record, or a refusal's backup. A fast path keyed
/// on stats taken before such a pass must not keep them: they describe bytes
/// the pass replaced, or a write it still owes.
pub(crate) fn sync_paths_reporting_writes(
    paths: &[PathBuf],
    operator_file: Option<&Path>,
    record: Option<&Path>,
    protected_keys: &[&str],
    rule: impl Fn(KeyPath<'_>) -> KeyRule,
) -> Result<bool> {
    let mut members: Vec<Member> = Vec::new();
    for path in paths {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        let Some(stat) = ReadStat::of(&meta) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        // Partial CC in-place write fails to parse — skip until next tick.
        let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        members.push(Member {
            path: path.clone(),
            stat,
            linked: link_edit_date(path),
            obj,
            digest: hex::encode(Sha256::digest(&bytes)),
        });
    }
    // Test-only interleave: after every member is read, before the first write.
    #[cfg(test)]
    if members.len() >= 2 {
        run_interleave_hook();
    }

    // The written-copy record, read once before the winner selection (fail-open
    // to empty): a member matching clauth's own unchanged echo ranks by the
    // carried rank its entry stores, not by its own mtime. Read even when there
    // is nothing to merge, because the persist below runs on every pass.
    let written = record.map(read_record).unwrap_or_default();

    // Copies written, or recorded as read, this pass, as echoes. Persisted once
    // after the merge, on every exit path, together with the prune of entries
    // the keep rule drops (see [`persist_record`]).
    let mut recorded: Vec<WrittenEntry> = Vec::new();
    let result = merge_members(
        &members,
        &written,
        &mut recorded,
        operator_file,
        record.is_some(),
        protected_keys,
        &rule,
    );
    for member in members.iter().filter(|m| m.linked.is_some()) {
        if !written.iter().any(|e| e.matches(member))
            && !recorded
                .iter()
                .any(|e| Path::new(&e.path) == member.path.as_path())
            && let Some(entry) = recorded_as_read(member, member.own_rank())
        {
            recorded.push(entry);
        }
    }
    let record_attempted_write =
        record.is_some_and(|record| persist_record(record, paths, &recorded));
    result.map(|merge_attempted_write| merge_attempted_write || record_attempted_write)
}

/// [`sync_paths`]'s merge over the members it read: pick the winner, apply
/// the delete bound, then rewrite or record each other member, pushing each
/// recorded entry into `recorded`. `recording` is whether the pass has a
/// record to persist into. Returns whether it wrote a file or failed to: a
/// member, or a refusal's backup.
fn merge_members(
    members: &[Member],
    written: &[WrittenEntry],
    recorded: &mut Vec<WrittenEntry>,
    operator_file: Option<&Path>,
    recording: bool,
    protected_keys: &[&str],
    rule: &impl Fn(KeyPath<'_>) -> KeyRule,
) -> Result<bool> {
    if members.len() < 2 {
        return Ok(false);
    }

    // Every member ranks by the mtime of the Claude Code write its bytes carry:
    // a non-echo (path + mtime + size + digest does not match the record) ranks
    // by [`own_rank`]; an echo ranks by the carried rank its entry stores. The
    // winner is the highest rank; a rank tie goes to the non-echo, then path.
    // `is_echo` reversed so `false` (not an echo) sorts greater than `true`.
    // The operator's file is never clauth's echo, whatever its entry says: it
    // wins a tie with a copy built from it, so nothing is written to it. A
    // session's own save in the same tick still wins, since `~/.clauth` sorts
    // after `~/.claude` and `~/.claude.json`.
    // A record holding no entry for a runtime copy (missing, unreadable,
    // corrupt, or never written) bars that copy from winning in `can_win` below,
    // so the operator file alone can win — a lost record never promotes the
    // newest runtime copy.
    let is_echo = |m: &Member| is_runtime_copy(&m.path) && written.iter().any(|e| e.matches(m));
    let rank = |m: &Member| -> (i64, u32) {
        written
            .iter()
            .find(|e| e.matches(m))
            .map_or_else(|| m.own_rank(), |e| (e.rank_secs, e.rank_nanos))
    };
    // A runtime copy clauth never wrote can never win: an unrecorded copy
    // carries no Claude Code write clauth handed it, and letting one decide a
    // merge deletes the operator's own keys from every member. The operator
    // file is exempt (it is not a clauth copy at all).
    let can_win = |m: &Member| {
        !is_runtime_copy(&m.path)
            || written
                .iter()
                .any(|e| Path::new(&e.path) == m.path.as_path())
    };
    let winner = members
        .iter()
        .enumerate()
        .filter(|(_, m)| can_win(m))
        .max_by(|(_, a), (_, b)| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| is_echo(b).cmp(&is_echo(a)))
                .then_with(|| a.path.cmp(&b.path))
        })
        .map(|(i, _)| i);
    let Some(winner) = winner else {
        return Ok(false);
    };
    let winner_rank = rank(&members[winner]);

    // The delete bound: a winner that would drop more of the operator file's
    // shared keys than [`MAX_SHARED_DELETIONS`], or any protected key it holds,
    // is refused outright, before this pass writes anything anywhere.
    if let Some(operator) = operator_file
        && let Some(home_idx) = members.iter().position(|m| m.path.as_path() == operator)
        && home_idx != winner
        && let Refusal::Stop { attempted_write } = refuse_destructive_pass(
            &members[home_idx],
            &members[winner],
            operator
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or_default(),
            protected_keys,
            rule,
        )?
    {
        return Ok(attempted_write);
    }

    let mut attempted_write = false;
    for i in 0..members.len() {
        if i == winner {
            continue;
        }
        // Test-only interleave: between target writes, so a test can land a
        // write on the winner mid-loop deterministically.
        #[cfg(test)]
        run_write_loop_hook();
        // The winner is the merge source for every write below. Re-stat it
        // before EACH target write, not just once before the loop: a Claude
        // Code write to the winner landing mid-loop (after an earlier target's
        // rename, before this one's) would otherwise leave this target holding
        // stale bytes with a newer mtime, and the next pass would pick it as
        // winner and revert the winner's write. A moved winner aborts the rest
        // of this pass; the next event/tick re-reads and converges.
        if member_changed_since_read(&members[winner].path, members[winner].stat) {
            return Ok(attempted_write);
        }
        // A member CC rewrote between our read and now keeps its newer bytes:
        // skip it this pass; the next pass re-reads and re-merges it.
        if member_changed_since_read(&members[i].path, members[i].stat) {
            continue;
        }
        let merged = merge_member(&members[winner].obj, &members[i].obj, rule);
        if merged == members[i].obj {
            // An unrecorded runtime copy already holding the merge carries
            // nothing a rewrite would not: record its read bytes at the
            // winner's rank, so its session's later edit can win. The winner
            // is already chosen, so this pass's `can_win` gate stands.
            let member = &members[i];
            if recording
                && is_runtime_copy(&member.path)
                && !written
                    .iter()
                    .any(|e| Path::new(&e.path) == member.path.as_path())
                && let Some(entry) = recorded_as_read(member, winner_rank)
            {
                recorded.push(entry);
            }
            continue;
        }
        let path = &members[i].path;
        let bytes = serde_json::to_vec_pretty(&Value::Object(merged))
            .with_context(|| format!("failed to serialize merged {}", path.display()))?;
        // Test-only interleave: after the re-stat and serialize, before the
        // temp write — a write on the winner landing here is what the winner
        // re-stat inside `write_member` exists to catch.
        #[cfg(test)]
        run_pre_rename_hook();
        // Write the target. The temp is written first with a fresh mtime, then
        // the winner is re-statted on the still-open temp handle (inside
        // `write_member`) and the temp is back-dated to the winner's read mtime
        // only when the winner moved since this pass read it. The early re-stat
        // above aborted a move that landed between TARGETS; the in-writer
        // re-stat sees a move that landed between the early re-stat and the
        // rename (the hook window) and — running after the temp write — also a
        // move that landed between the decision and the temp write. In the
        // common case the winner held still, so the copy keeps the rename's
        // fresh mtime and a running Claude Code session whose cache cursor sits
        // after the winner's write still reloads it; the back-date stamps
        // clauth's own temp before the rename, so a Claude Code write landing on
        // this path right after the rename keeps its own mtime.
        if let Some(entry) =
            write_member(path, &bytes, operator_file, &members[winner], winner_rank)
                .with_context(|| format!("failed to write {}", path.display()))?
        {
            recorded.push(entry);
        }
        attempted_write = true;
    }
    Ok(attempted_write)
}

/// Overlay the winner's shared state onto one target: start from the target so
/// its key order and per-profile fields survive, drop the shared keys the winner
/// no longer carries, then upsert the winner's.
fn merge_member(
    winner: &Map<String, Value>,
    target: &Map<String, Value>,
    rule: &impl Fn(KeyPath<'_>) -> KeyRule,
) -> Map<String, Value> {
    merge_object(
        Some(winner),
        target,
        &|key| rule(KeyPath::Top(key)),
        true,
        &|parent, winner, target| {
            merge_object(
                winner,
                target,
                &|key| rule(KeyPath::Nested { parent, key }),
                false,
                &|_, winner, target| {
                    merge_object(
                        winner,
                        target,
                        &|key| rule(KeyPath::Leaf { parent, key }),
                        false,
                        &|_, _, _| Map::new(),
                    )
                },
            )
        },
    )
}

/// Keep the target's per-profile keys and take shared keys from the winner,
/// including deletions. A malformed winner object cannot replace local values.
fn merge_object(
    winner: Option<&Map<String, Value>>,
    target: &Map<String, Value>,
    rule: &impl Fn(&str) -> KeyRule,
    keep_nested_empty: bool,
    descend: &impl Fn(&str, Option<&Map<String, Value>>, &Map<String, Value>) -> Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = target.clone();
    merged.retain(|key, _| {
        rule(key) != KeyRule::Shared || winner.is_some_and(|w| w.contains_key(key))
    });
    let mut nested = Vec::new();
    for key in target.keys() {
        if rule(key) == KeyRule::Nested {
            nested.push(key);
        }
    }
    for (key, value) in winner.into_iter().flatten() {
        match rule(key) {
            KeyRule::Shared => {
                merged.insert(key.clone(), value.clone());
            }
            KeyRule::Nested if !target.contains_key(key) => nested.push(key),
            _ => {}
        }
    }
    let empty = Map::new();
    for key in nested {
        let incoming = winner.and_then(|w| w.get(key));
        if incoming.is_some_and(|value| !value.is_object()) {
            continue;
        }
        let incoming = incoming.and_then(Value::as_object);
        let local = target.get(key).and_then(Value::as_object);
        if incoming.is_none() && local.is_none() {
            continue;
        }
        let value = descend(key, incoming, local.unwrap_or(&empty));
        if !keep_nested_empty && value.is_empty() && !incoming.is_some_and(Map::is_empty) {
            merged.remove(key);
        } else {
            merged.insert(key.clone(), Value::Object(value));
        }
    }
    merged
}

/// Whether `path` is a copy under a runtime-named tree (by name only, isolated
/// and dead trees included). Wider than the live members
/// [`crate::runtime::live_shared_runtime_dirs`] joins a pass, which is the safe
/// direction for a winner gate. The operator's own file, and a caller's
/// arbitrary member, are not gated on the written-copy record.
fn is_runtime_copy(path: &Path) -> bool {
    path.parent()
        .is_some_and(crate::runtime::is_clauth_runtime_path)
}

/// Refuse a pass whose winner would drop too many of `home`'s shared top-level
/// keys, or any key in `protected` that `home` holds. The count is exactly what
/// [`merge_member`]'s top-level `retain` would remove from the operator file; a
/// protected key refuses at any count because its absence alone is destructive.
/// A refusal writes no member: the file is backed up first, and the one log line
/// is raised once per distinct winner so the watchdog's repeated ticks do not
/// fill the log with copies. A refusal whose backup write fails logs that
/// failure, with the io error, once per distinct winner and latches nothing
/// else, so every later pass retries the backup and logs the saved copy once it
/// lands. A refusal that cannot re-read home for the backup refuses with no
/// backup and no line, and the next pass retries.
/// An unresolvable `~/.clauth` (where the backups dir lives) is an error, and
/// the pass writes no member either way.
fn refuse_destructive_pass(
    home: &Member,
    winner: &Member,
    file: &str,
    protected: &[&str],
    rule: &impl Fn(KeyPath<'_>) -> KeyRule,
) -> Result<Refusal> {
    let dropped = home
        .obj
        .keys()
        .filter(|k| rule(KeyPath::Top(k.as_str())) == KeyRule::Shared)
        .filter(|k| !winner.obj.contains_key(k.as_str()))
        .count();
    let missing_protected = protected
        .iter()
        .any(|key| home.obj.contains_key(*key) && !winner.obj.contains_key(*key));
    if dropped <= MAX_SHARED_DELETIONS && !missing_protected {
        return Ok(Refusal::Merge);
    }
    let key = (
        home.path.clone(),
        winner.path.clone(),
        winner.stat.mtime,
        winner.stat.size,
    );
    if latched(&LAST_REFUSAL, &key) {
        return Ok(Refusal::Stop {
            attempted_write: false,
        });
    }
    let dir = crate::profile::clauth_dir()?.join("backups");
    // Home moved or became unreadable under the pass since its read: refuse
    // quietly with the backup still owed, and let the next pass, which
    // re-reads home, decide again. The owed backup keeps this pass uncached,
    // or an unreadable home whose stat held still would never be retried.
    let Ok(bytes) = std::fs::read(&home.path) else {
        return Ok(Refusal::Stop {
            attempted_write: true,
        });
    };
    // `<n>` is what the merge would really drop; only a protected key refuses
    // with n = 1.
    let noun = if dropped == 1 { "key" } else { "keys" };
    let backup = match save_home_backup(&bytes, &dir, file) {
        Ok(backup) => backup,
        Err(e) => {
            if !latched(&LAST_BACKUP_FAILURE, &key) {
                latch(&LAST_BACKUP_FAILURE, key);
                logline!(
                    "clauth: {file} sync skipped: applying {} would delete {dropped} {noun} \
                     from {}; could not save a copy in {}: {e}",
                    shorten_home(&winner.path),
                    shorten_home(&home.path),
                    shorten_home(&dir)
                );
            }
            return Ok(Refusal::Stop {
                attempted_write: true,
            });
        }
    };
    latch(&LAST_REFUSAL, key);
    logline!(
        "clauth: {file} sync skipped: applying {} would delete {dropped} {noun} from {}; \
         saved a copy at {}",
        shorten_home(&winner.path),
        shorten_home(&home.path),
        shorten_home(&backup)
    );
    Ok(Refusal::Stop {
        attempted_write: true,
    })
}

/// What [`refuse_destructive_pass`] decided for one pass.
enum Refusal {
    /// The winner deletes nothing the bound protects: the pass merges.
    Merge,
    /// The pass stops before writing any member. `attempted_write` is whether
    /// it wrote a backup, failed to, or still owes one.
    Stop { attempted_write: bool },
}

/// Save `bytes`, the operator file's own read before a refused pass could have
/// rewritten it, into `<dir>/<file>.<utc stamp>` (`dir` is
/// `~/.clauth/backups`; dir 0700, file 0600), then keep only the newest
/// [`BACKUPS_KEPT`] backups of that file. The error is the write of the copy,
/// for the refusal's failure line.
fn save_home_backup(bytes: &[u8], dir: &Path, file: &str) -> std::io::Result<PathBuf> {
    let target = free_backup_path(dir, file);
    crate::profile::atomic_write_600(&target, bytes)?;
    prune_backups(dir, file);
    Ok(target)
}

/// `<file>.<utc stamp>` under `dir`, advanced a second at a time until it names
/// no existing file: two refusals inside one second must not overwrite each
/// other, and name order stays recency order for [`prune_backups`].
fn free_backup_path(dir: &Path, file: &str) -> PathBuf {
    let mut at = chrono::Utc::now();
    loop {
        let candidate = dir.join(format!("{file}.{}", at.format("%Y-%m-%dT%H-%M-%SZ")));
        if !candidate.exists() {
            return candidate;
        }
        at += chrono::TimeDelta::seconds(1);
    }
}

/// Keep the newest [`BACKUPS_KEPT`] backups of `file`, deleting the older ones
/// by exact path. Backups of the other operator file are untouched.
fn prune_backups(dir: &Path, file: &str) {
    let prefix = format!("{file}.");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect();
    if names.len() <= BACKUPS_KEPT {
        return;
    }
    names.sort();
    for old in &names[..names.len() - BACKUPS_KEPT] {
        let _ = std::fs::remove_file(old);
    }
}

/// `path` with the resolved home rendered as `~`, for a line the operator
/// reads; any path outside the home renders through `Path::display`. The `~`
/// is followed by [`std::path::MAIN_SEPARATOR`] so the line never mixes
/// separators: the rest renders exactly as `Path::display` gives it.
pub(crate) fn shorten_home(path: &Path) -> String {
    let Ok(home) = crate::profile::home_dir() else {
        return path.display().to_string();
    };
    match path.strip_prefix(&home) {
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Record `path`'s on-disk bytes as clauth's own write, without touching them.
/// A copy clauth built and left alone is byte-identical to what clauth would
/// write, so it is clauth's own copy even though no write happened this run;
/// without the record a user's in-session edit could never win a pass.
/// [`seed_rank_of`] records the user's own linked file the same way, as read.
pub(crate) fn record_existing_copy(
    record_path: &Path,
    path: &Path,
    bytes: &[u8],
    carried_rank: (i64, u32),
) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(mtime) = meta.modified() else {
        return false;
    };
    let Some((mtime_secs, mtime_nanos)) = mtime_parts(mtime) else {
        return false;
    };
    let entry = WrittenEntry {
        path: path.to_string_lossy().into_owned(),
        mtime_secs,
        mtime_nanos,
        size: meta.len(),
        digest: hex::encode(Sha256::digest(bytes)),
        rank_secs: carried_rank.0,
        rank_nanos: carried_rank.1,
    };
    // A start rebuilds every session's tree, so skip the record write when the
    // entry already says exactly this.
    let already = read_record(record_path).iter().any(|e| {
        Path::new(&e.path) == path
            && e.mtime_secs == entry.mtime_secs
            && e.mtime_nanos == entry.mtime_nanos
            && e.size == entry.size
            && e.digest == entry.digest
            && e.rank_secs == entry.rank_secs
            && e.rank_nanos == entry.rank_nanos
    });
    if already {
        return false;
    }
    merge_record(record_path, &entry);
    true
}

/// Write one synced member. The rename swaps the inode, so the mode is the
/// writer's, not the file's: a clauth-owned copy (under `~/.clauth`) gets 0o600
/// so the syncer can't silently revert the seed's owner-only mode, while
/// `operator_file` — Claude Code's own copy under the operator's home — lands at
/// CC's own 0o644 posture as a plain file, matching what
/// `claude::apply_profile_to_claude_settings` already does to it: the writer
/// renames a fresh umask-moded temp over the path, so a hand-tightened plain
/// file is widened. Behind a link the user keeps there, the target stays as
/// closed as it was ([`crate::profile::atomic_write_with_through_link`]). Any
/// path that is not `operator_file` is treated as clauth-owned, the stricter
/// default.
///
/// `winner` is the merge source. The temp is written first with a fresh mtime,
/// then the winner is re-statted on the still-open temp handle and the temp is
/// back-dated to the winner's read mtime only when the winner moved since this
/// pass read it. The stamp lands on clauth's own temp before the
/// rename, so a Claude Code write landing on the destination right after the
/// rename keeps its own mtime. `carried_rank` is the rank the copy records — the
/// mtime of the Claude Code write its bytes carry (the winner's rank). Returns
/// the written-copy record entry, `None` when the copy's mtime is unrecordable
/// (fail-open: the copy then never reads as an echo).
fn write_member(
    path: &Path,
    bytes: &[u8],
    operator_file: Option<&Path>,
    winner: &Member,
    carried_rank: (i64, u32),
) -> std::io::Result<Option<WrittenEntry>> {
    #[cfg(test)]
    {
        *WRITE_COUNTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(path.to_path_buf())
            .or_insert(0) += 1;
    }
    let owner_only = operator_file != Some(path);
    let mut recorded: Option<WrittenEntry> = None;
    let result = write_staged(path, bytes, owner_only, |f| {
        // Test-only interleave: after the temp write, before the winner re-stat.
        #[cfg(test)]
        run_post_temp_hook();
        if member_changed_since_read(&winner.path, winner.stat) {
            f.set_modified(winner.stat.mtime)?;
        }
        recorded = record_written(path, f, bytes, carried_rank);
        Ok(())
    });
    // Test-only interleave: after the rename, before returning — the span a
    // Claude Code write landing on the fresh inode occupies.
    #[cfg(test)]
    run_post_write_hook();
    result.map(|_| recorded)
}

/// Stage `bytes` in `path`'s temp, run `before_rename` on the still-open temp
/// handle, then rename: through the 0o600 writer when `owner_only`, else
/// through the one that writes behind a link the user keeps at `path`. That one
/// runs `before_rename` once per temp: a write that cannot stay behind the link
/// is made again at `path`. Either writer removes the temp when any step fails.
fn write_staged(
    path: &Path,
    bytes: &[u8],
    owner_only: bool,
    mut before_rename: impl FnMut(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let write = |f: &mut std::fs::File| {
        std::io::Write::write_all(f, bytes)?;
        before_rename(f)
    };
    if owner_only {
        atomic_write_600_with(path, write)
    } else {
        // The user's own file: a link they keep there stays a link.
        crate::profile::atomic_write_with_through_link(path, write)
    }
}

// ── written-copy record (the echo) ───────────────────────────────────────────
//
// Under the sync lock clauth records each copy it wrote — path, the TEMP
// handle's post-write mtime and size, the SHA-256 of the bytes it wrote, and
// the carried rank — in a small owner-only `~/.clauth` file. A member matching
// its own record is clauth's unchanged echo and ranks by the carried rank its
// entry stores (the rank of the Claude Code write its bytes were built from); a
// member no entry matches ranks by its own mtime, or by the date of the user's
// link to it. The operator's file behind a link has an entry too, for its bytes
// as last read: that entry gives its rank, and says nothing about who wrote
// them. The record fails open: a missing, unreadable or unparseable record
// reads as empty (then nothing is an echo), and a record write failure is
// logged once and never fails the merge.

/// Latches for [`record_failure`]: one per record path, so the line fires once
/// per process for each record that keeps failing. A record's latch clears only
/// when its own write succeeds again — a clean write of one record never
/// re-arms another's.
static RECORD_WRITE_FAILURES: std::sync::LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// One file in the written-copy record: a copy clauth wrote, or the operator's
/// file behind a link as clauth last read it. Holds the file's path, its mtime
/// (secs + nanos since the epoch), size, the SHA-256 digest of its bytes, and
/// the carried rank (secs + nanos) — the time of the edit those bytes carry —
/// never the bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WrittenEntry {
    path: String,
    mtime_secs: i64,
    mtime_nanos: u32,
    size: u64,
    digest: String,
    rank_secs: i64,
    rank_nanos: u32,
}

impl WrittenEntry {
    /// Whether `member` still sits on disk byte for byte as this entry holds
    /// it, whoever wrote it. Every leg must match — path, mtime, size AND the
    /// digest of the bytes this pass read — so a Claude Code write that keeps a
    /// copy's size (one digit changed) and lands on clauth's own mtime is a
    /// real write, not an echo.
    fn matches(&self, member: &Member) -> bool {
        self.matches_parts(
            &member.path,
            member.stat.mtime,
            member.stat.size,
            &member.digest,
        )
    }

    /// Whether a member read as `(path, mtime, size, digest)` is this entry's
    /// echo — the same legs as [`WrittenEntry::matches`], on the strip's raw
    /// read of home rather than a [`Member`].
    fn matches_parts(&self, path: &Path, mtime: SystemTime, size: u64, digest: &str) -> bool {
        self.size == size
            && self.digest.as_str() == digest
            && Path::new(&self.path) == path
            && mtime_parts(mtime) == Some((self.mtime_secs, self.mtime_nanos))
    }
}

/// `SystemTime` as `(secs, nanos)` since the epoch, or `None` for a pre-epoch
/// time (unrecordable — such a copy then reads as a Claude Code write and ranks
/// by its own mtime).
fn mtime_parts(t: SystemTime) -> Option<(i64, u32)> {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some((d.as_secs() as i64, d.subsec_nanos()))
}

/// The temp handle's post-write mtime and size plus the SHA-256 of `bytes` and
/// the carried rank, for the record. Pins the temp's final mtime first so the
/// recorded one cannot drift when the handle closes; that pin is best-effort and
/// a failed pin may leave the recorded mtime unmatched after a restamp at close
/// (the copy then reads as a Claude Code write and ranks by its own mtime),
/// never fails the write. Stats the still-open TEMP handle — never the
/// destination after the rename — so a Claude Code write landing right after the
/// rename is not recorded as clauth's own. `None` when the temp's metadata
/// cannot be read or its mtime predates the epoch. Never an error: recording
/// must not fail the copy write.
fn record_written(
    path: &Path,
    f: &std::fs::File,
    bytes: &[u8],
    carried_rank: (i64, u32),
) -> Option<WrittenEntry> {
    if let Ok(final_mtime) = f.metadata().and_then(|m| m.modified()) {
        let _ = f.set_modified(final_mtime);
    }
    let meta = f.metadata().ok()?;
    let (mtime_secs, mtime_nanos) = mtime_parts(meta.modified().ok()?)?;
    Some(WrittenEntry {
        path: path.to_string_lossy().into_owned(),
        mtime_secs,
        mtime_nanos,
        size: meta.len(),
        digest: hex::encode(Sha256::digest(bytes)),
        rank_secs: carried_rank.0,
        rank_nanos: carried_rank.1,
    })
}

/// The record entry for a member left as this pass read it: its read mtime,
/// size and digest, carrying `carried_rank`. `None` for a pre-epoch mtime
/// (unrecordable, like [`record_written`]'s).
fn recorded_as_read(member: &Member, carried_rank: (i64, u32)) -> Option<WrittenEntry> {
    let (mtime_secs, mtime_nanos) = mtime_parts(member.stat.mtime)?;
    Some(WrittenEntry {
        path: member.path.to_string_lossy().into_owned(),
        mtime_secs,
        mtime_nanos,
        size: member.stat.size,
        digest: member.digest.clone(),
        rank_secs: carried_rank.0,
        rank_nanos: carried_rank.1,
    })
}

/// Read the record at `path` as a list of entries; a missing, unreadable or
/// unparseable record reads as empty (fail-open).
fn read_record(path: &Path) -> Vec<WrittenEntry> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<WrittenEntry>>(&bytes).unwrap_or_default()
}

/// Persist the record for one sync pass, run on every pass that has a record,
/// whether or not it wrote anything: `written` (copies rewritten or recorded as
/// read this pass) replace their old entries, entries for other members of
/// `paths` are kept, and so is the entry of a runtime copy this pass leaves out
/// whose tree still exists and does not read
/// [`crate::runtime::TreeLiveness::Dead`]: an unknown reading (a session the
/// pass could not confirm live, which may still be running), or a live one (a
/// session whose marker was claimed after this pass listed its members). Every
/// other entry is dropped: a removed or known-dead tree's entry goes on the
/// first pass that reads it so, which bounds the file and keeps an edit made
/// in that tree afterwards from winning once the tree is live again. A tree
/// that reads unknown on every pass until it is live again keeps its entry, so
/// an edit made in it meanwhile can still win. The record is rewritten only
/// when this changes it; returns whether it wrote the record or failed to.
fn persist_record(record_path: &Path, paths: &[PathBuf], written: &[WrittenEntry]) -> bool {
    let mut liveness = crate::runtime::TreeLivenessReader::default();
    let read = read_record(record_path);
    let read_len = read.len();
    let mut entries: Vec<WrittenEntry> = read
        .into_iter()
        .filter(|e| {
            let path = Path::new(&e.path);
            !written.iter().any(|w| Path::new(&w.path) == path)
                && (paths.iter().any(|p| p.as_path() == path)
                    || (is_runtime_copy(path)
                        && path.parent().is_some_and(|tree| {
                            tree.is_dir()
                                && liveness.liveness(tree) != crate::runtime::TreeLiveness::Dead
                        })))
        })
        .collect();
    // The filter only drops, so an unchanged length with nothing written is the
    // record as read.
    if written.is_empty() && entries.len() == read_len {
        return false;
    }
    entries.extend(written.iter().cloned());
    write_record_file(record_path, &entries);
    true
}

/// Merge one written entry into `record_path` (replace its path's old entry,
/// keep every other), then persist best-effort. The strip's single write has no
/// member list to bound the record, so nothing else is dropped.
fn merge_record(record_path: &Path, entry: &WrittenEntry) {
    let mut entries: Vec<WrittenEntry> = read_record(record_path)
        .into_iter()
        .filter(|e| Path::new(&e.path) != Path::new(&entry.path))
        .collect();
    entries.push(entry.clone());
    write_record_file(record_path, &entries);
}

/// The carried rank for a write of `path` whose bytes this pass read as
/// `(mtime, size, bytes)`: the record entry's carried rank when those bytes are
/// clauth's own unchanged echo, else [`own_rank`]. The strip's home rewrite
/// records this, so an older runtime copy never outranks home's own newer
/// Claude Code write the strip copied forward, nor an old file the user just
/// led their link to.
pub(crate) fn carried_rank_of(
    record_path: &Path,
    path: &Path,
    mtime: SystemTime,
    size: u64,
    bytes: &[u8],
) -> (i64, u32) {
    let digest = hex::encode(Sha256::digest(bytes));
    read_record(record_path)
        .iter()
        .find(|e| e.matches_parts(path, mtime, size, &digest))
        .map_or_else(
            || own_rank(mtime, link_edit_date(path)),
            |e| (e.rank_secs, e.rank_nanos),
        )
}

/// [`carried_rank_of`] for a copy a start builds from the user's own file at
/// `path`, recording that file as read when it is behind a link. Left to the
/// first pass, that entry comes too late for a link made anew before it: the
/// link's date would outrank what the session has saved since its start.
pub(crate) fn seed_rank_of(
    record_path: &Path,
    path: &Path,
    mtime: SystemTime,
    size: u64,
    bytes: &[u8],
) -> (i64, u32) {
    let rank = carried_rank_of(record_path, path, mtime, size, bytes);
    if user_link_date(path).is_some() {
        record_existing_copy(record_path, path, bytes, rank);
    }
    rank
}

/// Whether the written-copy record at `record_path` holds an entry for `path`:
/// the question `can_win` asks of a runtime copy. A missing, unreadable or
/// corrupt record holds none, like every reader of it.
pub(crate) fn is_recorded(record_path: &Path, path: &Path) -> bool {
    read_record(record_path)
        .iter()
        .any(|e| Path::new(&e.path) == path)
}

/// Write `path` and record the write into `record_path` when it is `Some`,
/// carrying `carried_rank` as the rank of the Claude Code write the rewritten
/// bytes carry. `owner_only` selects the write mode: the strip's home rewrite
/// and the wire's home edit land at the operator's 0o644 posture, or behind a
/// link as closed as its target was (`false`), the runtime seed's copy and a
/// wire-edited runtime copy at 0o600 (`true`).
/// `backdate` stamps the temp handle's mtime before the rename — the wire's
/// created home and a seed, recorded or unrecorded, to the floor stamp
/// ([`FLOOR_STAMP_SECS`], below every Claude Code write) — so a write whose
/// record cannot hold its rank ranks below every Claude Code write. A stamp the
/// filesystem refuses fails the write: the caller's error path runs, never a
/// clamp. The caller re-stats the member immediately before this call (the
/// re-stat-to-rename gap). The entry comes from the temp handle before the rename, like
/// [`write_member`]; the record persist never fails the write. Fires the
/// test-only [`run_post_write_hook`] after the rename — the same seam
/// [`write_member`] fires — so a Claude Code write landing right after the
/// rename is observable, and the seam tests land a concurrent write through.
pub(crate) fn write_copy_and_record(
    record_path: Option<&Path>,
    path: &Path,
    bytes: &[u8],
    carried_rank: (i64, u32),
    owner_only: bool,
    backdate: Option<SystemTime>,
) -> std::io::Result<()> {
    let mut recorded: Option<WrittenEntry> = None;
    write_staged(path, bytes, owner_only, |f| {
        if let Some(at) = backdate {
            // The stamp and the test seam share one `Result`, so an edit that
            // drops it drops both.
            let stamped = f.set_modified(at);
            #[cfg(test)]
            let stamped = stamped.and_then(|()| run_stamp_error_hook());
            stamped?;
        }
        if record_path.is_some() {
            recorded = record_written(path, f, bytes, carried_rank);
        }
        Ok(())
    })?;
    // Test-only interleave: after the rename, before returning — the span a
    // Claude Code write landing on the fresh inode occupies.
    #[cfg(test)]
    run_post_write_hook();
    if let (Some(record_path), Some(entry)) = (record_path, recorded) {
        merge_record(record_path, &entry);
    }
    Ok(())
}

/// Serialize and write the record at `record_path` owner-only (0o600 under a
/// 0o700 dir via [`atomic_write_600`]). Best-effort: a serialize or write
/// failure is logged once and never fails the merge.
fn write_record_file(record_path: &Path, entries: &[WrittenEntry]) {
    let Ok(json) = serde_json::to_vec_pretty(entries) else {
        return record_failure(record_path);
    };
    if atomic_write_600(record_path, &json).is_err() {
        record_failure(record_path);
    } else {
        RECORD_WRITE_FAILURES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(record_path);
    }
}

/// Log the record persist failure once per process per record path. A record
/// keeps its own latch, so one reconciler's clean write cannot re-arm the
/// other's failing one.
fn record_failure(record_path: &Path) {
    let first = RECORD_WRITE_FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(record_path.to_path_buf());
    if first {
        logline!(
            "clauth: failed to write the sync written-copy record {}; the copies \
             it wrote read as non-echoes until it writes cleanly",
            record_path.display()
        );
    }
}
