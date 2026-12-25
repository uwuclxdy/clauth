//! The MCP login sync's memory across passes, `~/.clauth/mcp-sync-state.json`:
//! which login LINEAGE every source holds per MCP server, and which lineages
//! were signed out.
//!
//! A lineage is one login's refresh chain, as a set of fingerprints known to
//! be that chain. It grows by three events only: the sync's own write of a copy
//! into a store ([`SyncState::note_written`]), a source's own entry
//! changing between passes ([`SyncState::observe`]: Claude Code's refresh, or a
//! re-login in that session), unless that lineage was signed out of, and a
//! session's login taking the place of the one its account stored
//! ([`SyncState::succeed`]). So a
//! copy left holding a token its chain has
//! since rotated away still reads as a copy of that chain, never as an
//! independent login. With the record lost, torn or of another version every
//! entry is a first sight: identical fingerprints group, every other usable
//! entry is kept, and only gaps fill.
//!
//! A fingerprint a chain moved on from is superseded: its refresh token may be
//! spent, so a copy of it never replaces a later one of its chain, whichever
//! expires later.
//!
//! A source that held a server on the previous pass and lacks it now, read
//! cleanly, signed out of it: the lineage is tombstoned, its copies are
//! removed from every store the sync may write, and a store that held it
//! takes for that server only a login the record did not know before the
//! sign-out, until it holds a usable copy of that server again (a signed-out
//! entry keeps it refusing). A re-login made in place over another account's
//! own login is that login's lineage, so it stays refused. A copy of the
//! signed-out login that changes in place (a source the sync does not write
//! still holds one: a re-login there, or a mere refresh) is a new login: it
//! stays and reaches every store, the signed-out ones included. The tombstone ends
//! once no source holds a copy of it on a pass that read every source; each
//! store's removal mark outlives it. A source that still reads but holds no
//! `mcpOAuth` object at all was rebuilt, never signed out: it is a gap again
//! and its record is cleared.
//!
//! A handed-off item's logins are lent to the fan-out unkeyed: they fold into
//! no source's row. One the item rotated since the daemon last read it, which
//! no keyed source holds yet, is a first sight there and starts a lineage of
//! its own, and the copies of the old one are never brought up to it: they
//! keep a copy that may be spent until Claude Code signs it out and the gap
//! fills, never a wrong login.
//!
//! The record holds no token: a fingerprint is a truncated SHA-256 of a token,
//! the server key is the `mcpOAuth` key. Written 0o600 under the state flock as
//! a read-modify-write that keeps a concurrent writer's observations.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::profile::ProfileName;

/// The record's file name under `~/.clauth`.
pub(crate) const STATE_FILE: &str = "mcp-sync-state.json";

/// The only version this build reads; any other reads as empty.
const VERSION: u32 = 1;

/// The credential-store key holding Claude Code's MCP-server logins.
pub(crate) const MCP_OAUTH_KEY: &str = "mcpOAuth";

/// The whole record. See the module doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SyncState {
    version: u32,
    #[serde(default)]
    lineages: BTreeMap<String, Lineage>,
    /// Per source key, per server: what that source held on the last pass.
    #[serde(default)]
    seen: BTreeMap<String, BTreeMap<String, Seen>>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            version: VERSION,
            lineages: BTreeMap::new(),
            seen: BTreeMap::new(),
        }
    }
}

/// One login's refresh chain on one server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Lineage {
    server: String,
    fps: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tombstoned_at_ms: Option<u64>,
    /// For a tombstone: the other logins of its server the record knew before
    /// the pass that saw the sign-out. A store that signed out takes none of
    /// them, since each was there to take before; a login first seen in that
    /// pass or later is a new one.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    rivals: BTreeSet<String>,
    /// Those of `fps` this chain moved on from.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    superseded: BTreeSet<String>,
}

impl Lineage {
    fn new(server: &str) -> Self {
        Self {
            server: server.to_string(),
            fps: BTreeSet::new(),
            tombstoned_at_ms: None,
            rivals: BTreeSet::new(),
            superseded: BTreeSet::new(),
        }
    }

    /// Take in what `other`, the same login under another id, knows. A
    /// sign-out of either is a sign-out of both.
    fn absorb(&mut self, other: Self) {
        self.fps.extend(other.fps);
        self.superseded.extend(other.superseded);
        if self.tombstoned_at_ms.is_none() {
            self.tombstoned_at_ms = other.tombstoned_at_ms;
        }
        self.rivals.extend(other.rivals);
    }
}

/// What one source held for one server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lineage: Option<String>,
    /// `None` for a signed-out entry (neither token) and for a removal mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fp: Option<String>,
    /// The source holds no entry: it signed out of `lineage`, or the sync
    /// removed that lineage from it.
    #[serde(default, skip_serializing_if = "is_false")]
    removed: bool,
    /// For a removal mark: the logins of the server this store takes none
    /// of ([`Lineage::rivals`] when it was made). Kept after the tombstone
    /// ends, until the store holds the server again: the store signed out.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    refused: BTreeSet<String>,
    /// For a removal mark: a time by which the store had held the login and
    /// after which it lacks it, so a session that took over nothing earlier
    /// than this started before the sign-out. 0 in a record an older clauth
    /// wrote.
    #[serde(default, skip_serializing_if = "is_zero")]
    removed_at_ms: u64,
    /// Where the sync brought `fp` here from another account: the login this
    /// account's own sessions had left in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placed_over: Option<String>,
}

impl Seen {
    fn holding(lineage: Option<String>, fp: Option<String>, placed_over: Option<String>) -> Self {
        Self {
            lineage,
            fp,
            removed: false,
            refused: BTreeSet::new(),
            removed_at_ms: 0,
            placed_over,
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_false(b: &bool) -> bool {
    !*b
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One source of a pass. `key` is `None` for a transient source (a handed-off
/// item's logins), which lends its entries and is never recorded. `value` is
/// `None` for a source that exists but did not read: it neither signs out nor
/// lets a tombstone end.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub(crate) key: Option<String>,
    pub(crate) value: Option<Value>,
}

/// The key of a credential file source: its canonical identity, so a live
/// link and the store it names are one source.
pub(crate) fn path_key(path: &Path) -> String {
    let id = crate::canonical::identity(path).unwrap_or_else(|_| path.to_path_buf());
    format!("path:{}", id.display())
}

/// The key of a session's per-session Keychain item, by its tree and the
/// account the session reads it for: a session moved to another account holds
/// that account's logins in the same item, and a login made there must never
/// read as the old account's own changing in place.
pub(crate) fn item_key(runtime: &Path, account: &str) -> String {
    format!("item:{}#{account}", runtime.display())
}

/// The key of a session's own credential file, by the account the session reads
/// it for, as [`item_key`].
pub(crate) fn own_file_key(file: &Path, account: &str) -> String {
    format!("{}#{account}", path_key(file))
}

/// The session's own copy an [`item_key`] or [`own_file_key`] names, by a path
/// that stands while the copy does: the item's tree, or the file. `None` for
/// any other source's key.
pub(crate) fn own_copy_of_key(key: &str) -> Option<&Path> {
    let (copy, Some(_account)) = key_parts(key) else {
        return None;
    };
    let path = copy
        .strip_prefix("item:")
        .or_else(|| copy.strip_prefix("path:"))?;
    Some(Path::new(path))
}

/// A source key's copy, and the account after it in an [`item_key`] or an
/// [`own_file_key`]. A `#` with no account after it is the path's own.
fn key_parts(key: &str) -> (&str, Option<&str>) {
    match key.rsplit_once('#') {
        Some((copy, account)) if account.chars().all(crate::actions::is_name_char) => {
            (copy, Some(account))
        }
        _ => (key, None),
    }
}

/// `key` once the account `old` is called `new`; `None` for a key that holds
/// `old` neither in its path, under one of `roots`, nor as its account.
fn renamed_key(key: &str, roots: &[PathBuf], old: &str, new: &str) -> Option<String> {
    let (copy, account) = key_parts(key);
    let (kind, path) = copy.split_once(':')?;
    let moved = roots.iter().find_map(|root| {
        let rest = Path::new(path).strip_prefix(root.join(old)).ok()?;
        Some(root.join(new).join(rest).display().to_string())
    });
    if moved.is_none() && account != Some(old) {
        return None;
    }
    let path = moved.as_deref().unwrap_or(path);
    Some(match account {
        Some(account) => {
            let account = if account == old { new } else { account };
            format!("{kind}:{path}#{account}")
        }
        None => format!("{kind}:{path}"),
    })
}

/// The directory holding every account's, as a source key can spell it: a file
/// is keyed by its resolved path, an item by its tree's path as it stands.
fn key_roots() -> Result<Vec<PathBuf>> {
    let root = crate::profile::clauth_dir()?.join("profiles");
    Ok(crate::canonical::identity(&root)
        .into_iter()
        .chain([root])
        .collect())
}

/// Of `keys`, those naming a store of one of `accounts`, or a session's own copy
/// that sits in its directory or belongs to it.
///
/// # Errors
/// `~/.clauth` did not resolve.
pub(crate) fn keys_of<'a>(
    keys: impl Iterator<Item = &'a str>,
    accounts: &[ProfileName],
) -> Result<BTreeSet<&'a str>> {
    let roots = key_roots()?;
    let names_one = |key: &&str| {
        accounts
            .iter()
            .any(|name| renamed_key(key, &roots, name.as_str(), name.as_str()).is_some())
    };
    Ok(keys.filter(names_one).collect())
}

/// Whether a server gone from the source `key` names was signed out of there.
/// Never in a parked file: a login leaves it by landing in a store.
fn signs_out(key: &str) -> bool {
    Path::new(key)
        .file_name()
        .is_none_or(|name| name != crate::profile_cache::MCP_LOGINS_FILE)
}

/// An entry's fingerprint: the first 16 hex chars of a SHA-256 over its
/// refresh token, else over its access token; `None` for a signed-out entry.
pub(crate) fn fingerprint(entry: &Value) -> Option<String> {
    let token = ["refreshToken", "accessToken"]
        .iter()
        .find_map(|key| entry.get(*key)?.as_str().filter(|t| !t.is_empty()))?;
    Some(short_digest(token.as_bytes()))
}

fn short_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(&digest[..8])
}

fn entries(value: &Value) -> Option<&Map<String, Value>> {
    value.get(MCP_OAUTH_KEY)?.as_object()
}

fn usable(entry: &Value) -> bool {
    crate::claude::token_entry_usable(entry)
}

/// What a pass writes: per lineage, its server and the copy that expires
/// latest. Tombstoned lineages hold none.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    by_lineage: BTreeMap<String, (String, Value)>,
    /// Per store key, per server: the lineage of the login that account's own
    /// session handed back, which a gap there takes first, and the fingerprint
    /// of the usable login it takes the place of there.
    first_choice: BTreeMap<String, BTreeMap<String, (String, Option<String>)>>,
}

impl Plan {
    /// Make `login` the one the store `key` names takes for `server`, whatever
    /// that store refuses: over a gap, and over `held`, what it stores now.
    pub(crate) fn prefer(
        &mut self,
        state: &SyncState,
        key: &str,
        server: &str,
        login: &Value,
        held: Option<&Value>,
    ) {
        if let Some(id) = state.entry_lineage(server, login) {
            self.first_choice
                .entry(key.to_string())
                .or_default()
                .insert(server.to_string(), (id, held.and_then(fingerprint)));
        }
    }

    /// What the store `key` names takes for `server` over `held`, by
    /// [`Plan::prefer`].
    fn own_choice(&self, key: Option<&str>, server: &str, held: Option<&Value>) -> Option<&Value> {
        let (id, over) = self.first_choice.get(key?)?.get(server)?;
        if held.is_some_and(|entry| fingerprint(entry) != *over) {
            return None;
        }
        self.by_lineage.get(id).map(|(_, winner)| winner)
    }
}

impl SyncState {
    /// The record on disk; absent, unreadable, torn or of another version
    /// reads as empty.
    pub(crate) fn load() -> Self {
        match state_path().map(|path| read_disk(&path)) {
            Ok(Disk::Read(state)) => state,
            Ok(Disk::Absent | Disk::Unreadable) | Err(_) => Self::default(),
        }
    }

    fn lineage_holding(&self, server: &str, fp: &str) -> Option<String> {
        self.lineages
            .iter()
            .find(|(_, l)| l.server == server && l.fps.contains(fp))
            .map(|(id, _)| id.clone())
    }

    /// Whether `entry` is a copy its own chain has moved on from.
    fn superseded(&self, server: &str, entry: &Value) -> bool {
        fingerprint(entry).is_some_and(|fp| {
            self.lineages
                .values()
                .any(|l| l.server == server && l.superseded.contains(&fp))
        })
    }

    /// Whether `store`, a credential object, holds a login signed out of or one
    /// its own chain has moved on from.
    pub(crate) fn lags(&self, store: &Value) -> bool {
        entries(store).into_iter().flatten().any(|(server, entry)| {
            self.superseded(server, entry) || self.signed_out_at(server, entry).is_some()
        })
    }

    /// When the login `entry` copies was signed out of, if it was.
    pub(crate) fn signed_out_at(&self, server: &str, entry: &Value) -> Option<u64> {
        let id = self.entry_lineage(server, entry)?;
        self.lineages.get(&id)?.tombstoned_at_ms
    }

    /// When the store `key` names signed out of `server`, if it has held no
    /// login of it since.
    pub(crate) fn removed_at(&self, key: &str, server: &str) -> Option<u64> {
        let seen = self.seen.get(key)?.get(server)?;
        seen.removed.then_some(seen.removed_at_ms)
    }

    /// Where the sync brought `entry`, which the store `key` names holds for
    /// `server`, from another account: the login its own sessions had left there.
    pub(crate) fn placed_over(&self, key: &str, server: &str, entry: &Value) -> Option<&String> {
        let seen = self.seen.get(key)?.get(server)?;
        seen.placed_over
            .as_ref()
            .filter(|_| seen.fp == fingerprint(entry))
    }

    /// Per server, the fingerprint of the login the source `key` names held on
    /// the last pass that read it.
    pub(crate) fn held_by(&self, key: &str) -> BTreeMap<String, String> {
        self.seen
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|(server, seen)| Some((server.clone(), seen.fp.clone()?)))
            .collect()
    }

    /// Whether the record knows `fp` as a link of the chain one of `others` is.
    pub(crate) fn one_login(&self, server: &str, fp: &str, others: &BTreeSet<String>) -> bool {
        self.lineage_holding(server, fp)
            .and_then(|id| self.lineages.get(&id))
            .is_some_and(|lineage| !lineage.fps.is_disjoint(others))
    }

    /// The keys of every source the record knows.
    pub(crate) fn source_keys(&self) -> impl Iterator<Item = &str> {
        self.seen.keys().map(String::as_str)
    }

    /// `login` took the place of the logins `replaced` names: from here on they
    /// are one login, and those are superseded. `login` stays superseded where a
    /// newer link took its own place already. Not one signed out of, nor one whose
    /// chain moved on to a login `replaced` does not name: two accounts that
    /// shared it each signed in anew, and each keeps its own. Nothing where
    /// `login` itself was signed out of.
    pub(crate) fn succeed(&mut self, server: &str, replaced: &BTreeSet<String>, login: &Value) {
        let Some(fp) = fingerprint(login) else {
            return;
        };
        let into = self.lineage_of(server, &fp);
        if self.tombstoned(&into) {
            return;
        }
        for old in replaced.iter().filter(|old| **old != fp) {
            match self.lineage_holding(server, old) {
                Some(id) if self.tombstoned(&id) => continue,
                Some(id) if id != into => {
                    let replaces_its_head = self.lineages.get(&id).is_some_and(|l| {
                        l.fps
                            .difference(&l.superseded)
                            .any(|head| replaced.contains(head))
                    });
                    if !replaces_its_head {
                        continue;
                    }
                    self.merge(&id, &into);
                }
                _ => {}
            }
            if let Some(lineage) = self.lineages.get_mut(&into) {
                lineage.fps.insert(old.clone());
                lineage.superseded.insert(old.clone());
            }
        }
    }

    /// A session signed out of the logins `fps` names, seen at `at_ms`: their
    /// lineages are tombstoned, and the stores `gone_from` names, which already
    /// lack `server`, take no login of it the record knows by now. `since_ms`
    /// is when those stores were last known to hold one of them.
    pub(crate) fn sign_out(
        &mut self,
        server: &str,
        fps: &BTreeSet<String>,
        at_ms: u64,
        gone_from: &[String],
        since_ms: u64,
    ) {
        let Some(first) = fps.first() else {
            return;
        };
        let mut ids: BTreeSet<String> = fps
            .iter()
            .filter_map(|fp| self.lineage_holding(server, fp))
            .collect();
        if ids.is_empty() {
            ids.insert(self.lineage_of(server, first));
        }
        let rivals: BTreeSet<String> = self
            .lineages
            .iter()
            .filter(|(id, l)| l.server == server && !ids.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            let Some(lineage) = self.lineages.get_mut(id) else {
                continue;
            };
            if lineage.tombstoned_at_ms.is_none() {
                lineage.rivals.clone_from(&rivals);
            }
            lineage.tombstoned_at_ms =
                Some(lineage.tombstoned_at_ms.map_or(at_ms, |at| at.min(at_ms)));
        }
        for key in gone_from {
            let row = self
                .seen
                .entry(key.clone())
                .or_default()
                .entry(server.to_string())
                .or_insert_with(|| Seen {
                    removed: true,
                    refused: rivals.clone(),
                    removed_at_ms: since_ms,
                    ..Seen::holding(ids.first().cloned(), None, None)
                });
            // A mark this pass made carries the pass's own time, one an earlier
            // sign-out left that one's.
            row.removed_at_ms = since_ms;
        }
    }

    /// Make the lineage `from` part of `into`, everywhere the record names it.
    fn merge(&mut self, from: &str, into: &str) {
        let Some(absorbed) = self.lineages.remove(from) else {
            return;
        };
        if let Some(lineage) = self.lineages.get_mut(into) {
            lineage.absorb(absorbed);
        }
        let rename = |ids: &mut BTreeSet<String>| {
            if ids.remove(from) {
                ids.insert(into.to_string());
            }
        };
        for lineage in self.lineages.values_mut() {
            rename(&mut lineage.rivals);
        }
        if let Some(lineage) = self.lineages.get_mut(into) {
            lineage.rivals.remove(into);
        }
        for seen in self.seen.values_mut().flat_map(BTreeMap::values_mut) {
            if seen.lineage.as_deref() == Some(from) {
                seen.lineage = Some(into.to_string());
            }
            rename(&mut seen.refused);
        }
    }

    /// Make one lineage of any two that share a fingerprint: two writers can
    /// each have placed one login under an id of its own.
    fn unite_shared(&mut self) {
        while let Some((from, into)) = self.shared_pair() {
            self.merge(&from, &into);
        }
    }

    fn shared_pair(&self) -> Option<(String, String)> {
        let mut holder: BTreeMap<(&str, &str), &String> = BTreeMap::new();
        for (id, lineage) in &self.lineages {
            for fp in &lineage.fps {
                let first = *holder.entry((&lineage.server, fp)).or_insert(id);
                if first != id {
                    return Some((id.clone(), first.clone()));
                }
            }
        }
        None
    }

    fn tombstoned(&self, id: &str) -> bool {
        self.lineages
            .get(id)
            .is_some_and(|l| l.tombstoned_at_ms.is_some())
    }

    /// The lineage of `entry` for `server`: the one holding its fingerprint,
    /// else, for an entry `key`'s source held on the last pass, that one's
    /// (an in-place change the next observation folds in).
    fn lineage_for(&self, key: Option<&str>, server: &str, entry: &Value) -> Option<String> {
        if let Some(id) = fingerprint(entry).and_then(|fp| self.lineage_holding(server, &fp)) {
            return Some(id);
        }
        key.and_then(|k| self.seen.get(k))
            .and_then(|m| m.get(server))
            .filter(|s| !s.removed)
            .and_then(|s| s.lineage.clone())
    }

    /// The lineage holding `entry`'s fingerprint for `server`.
    fn entry_lineage(&self, server: &str, entry: &Value) -> Option<String> {
        fingerprint(entry).and_then(|fp| self.lineage_holding(server, &fp))
    }

    /// The lineage `fp` belongs to on `server`, minting one for a first sight
    /// or folding it into `prev`'s for an in-place change. A change made in
    /// place on a copy of a login signed out of is a new login: a refresh and
    /// a re-login look alike by fingerprint, and the re-login must survive.
    /// The copy an in-place change replaced is superseded; where it was already,
    /// another source moved the chain on, and the change is a login of its own.
    fn resolve(&mut self, server: &str, fp: Option<&str>, prev: Option<&Seen>) -> Option<String> {
        let Some(fp) = fp else {
            return prev.and_then(|p| p.lineage.clone());
        };
        if let Some(id) = self.lineage_holding(server, fp) {
            return Some(id);
        }
        if let Some(prev) = prev
            && let Some(id) = &prev.lineage
            && let Some(lineage) = self.lineages.get_mut(id).filter(|l| {
                l.server == server
                    && l.tombstoned_at_ms.is_none()
                    && prev.fp.as_ref().is_none_or(|fp| !l.superseded.contains(fp))
            })
        {
            lineage.fps.insert(fp.to_string());
            if let Some(moved_on) = &prev.fp {
                lineage.superseded.insert(moved_on.clone());
            }
            return Some(id.clone());
        }
        Some(self.lineage_of(server, fp))
    }

    /// The lineage holding `fp` for `server`, minted where none does.
    fn lineage_of(&mut self, server: &str, fp: &str) -> String {
        if let Some(id) = self.lineage_holding(server, fp) {
            return id;
        }
        let id = format!("l-{}", short_digest(format!("{server}\0{fp}").as_bytes()));
        if !self.lineages.contains_key(&id) {
            self.forget_refusals_of(&id);
        }
        self.lineages
            .entry(id.clone())
            .or_insert_with(|| Lineage::new(server))
            .fps
            .insert(fp.to_string());
        id
    }

    /// Fold one pass's sources into the record: every entry's lineage, every
    /// vanish as a tombstone. `full` (the daemon's pass, which reads every
    /// source) also drops what no source holds any more. Returns the source
    /// keys whose record this pass rewrote.
    pub(crate) fn observe(
        &mut self,
        sources: &[Source],
        now_ms: u64,
        full: bool,
    ) -> BTreeSet<String> {
        let mut all_clean = true;
        let known_before: Vec<(String, String)> = self
            .lineages
            .iter()
            .map(|(id, l)| (id.clone(), l.server.clone()))
            .collect();
        let mut in_place: Vec<(usize, String, Option<String>, Option<Seen>)> = Vec::new();
        let mut first: Vec<(usize, String, Option<String>, Option<Seen>)> = Vec::new();
        // A live link and the store it names share one key: the first
        // occurrence speaks for both.
        let mut keys_read: BTreeSet<&String> = BTreeSet::new();
        let unique: Vec<(usize, &Source)> = sources
            .iter()
            .enumerate()
            .filter(|(_, src)| src.key.as_ref().is_none_or(|k| keys_read.insert(k)))
            .collect();
        for &(i, src) in &unique {
            let Some(value) = src.value.as_ref() else {
                all_clean = false;
                continue;
            };
            let Some(held) = entries(value) else {
                continue;
            };
            let prev = src.key.as_ref().and_then(|k| self.seen.get(k));
            for (server, entry) in held {
                let fp = fingerprint(entry);
                let prev_entry = prev
                    .and_then(|p| p.get(server))
                    .filter(|s| !s.removed)
                    .cloned();
                let row = (i, server.clone(), fp, prev_entry);
                if row.2.is_some() && row.3.is_some() {
                    in_place.push(row);
                } else {
                    first.push(row);
                }
            }
        }
        // Sign-outs first, so a change made in place on a copy of a login
        // signed out in this same pass is a new login as well.
        for &(_, src) in &unique {
            let (Some(key), Some(held)) = (src.key.as_ref(), src.value.as_ref().and_then(entries))
            else {
                continue;
            };
            if !signs_out(key) {
                continue;
            }
            let vanished: Vec<(String, String)> = self
                .seen
                .get(key)
                .into_iter()
                .flatten()
                .filter(|(server, s)| !s.removed && !held.contains_key(*server))
                .filter_map(|(server, s)| Some((server.clone(), s.lineage.clone()?)))
                .collect();
            for (server, id) in vanished {
                if let Some(lineage) = self.lineages.get_mut(&id)
                    && lineage.tombstoned_at_ms.is_none()
                {
                    lineage.tombstoned_at_ms = Some(now_ms);
                    lineage.rivals = known_before
                        .iter()
                        .filter(|(other, of)| *of == server && *other != id)
                        .map(|(other, _)| other.clone())
                        .collect();
                }
            }
        }
        let mut next: BTreeMap<String, BTreeMap<String, Seen>> = BTreeMap::new();
        // In-place changes first, so a rotated fingerprint joins its chain
        // before another source's first sight of it could mint a new one.
        for (i, server, fp, prev) in in_place.into_iter().chain(first) {
            let lineage = self.resolve(&server, fp.as_deref(), prev.as_ref());
            if let Some(key) = sources[i].key.clone() {
                let placed_over = prev.filter(|p| p.fp == fp).and_then(|p| p.placed_over);
                next.entry(key)
                    .or_default()
                    .insert(server, Seen::holding(lineage, fp, placed_over));
            }
        }
        let mut rewritten = BTreeSet::new();
        for &(_, src) in &unique {
            let (Some(key), Some(value)) = (src.key.as_ref(), src.value.as_ref()) else {
                continue;
            };
            // Claude Code's sign-out deletes one server's entry and keeps the
            // object; a file holding none at all was rebuilt (a fresh login
            // replaced it). Forgetting what it held makes a login later saved
            // there a first sight, never a rotation of the old one.
            let Some(held) = entries(value) else {
                if self.seen.remove(key).is_some() {
                    rewritten.insert(key.clone());
                }
                continue;
            };
            let mut now = next.remove(key).unwrap_or_default();
            for (server, prev) in self.seen.get(key).cloned().unwrap_or_default() {
                if let Some(entry) = held.get(&server) {
                    // A signed-out entry is no login: the store's sign-out
                    // stands, and so does what it refuses.
                    if prev.removed && !usable(entry) {
                        now.insert(server, prev);
                    }
                    continue;
                }
                if let Some(id) = prev.lineage.filter(|_| signs_out(key)) {
                    let (refused, removed_at_ms) = if prev.removed {
                        (prev.refused, prev.removed_at_ms)
                    } else {
                        (self.rivals_of(&id), now_ms)
                    };
                    now.insert(
                        server,
                        Seen {
                            removed: true,
                            refused,
                            removed_at_ms,
                            ..Seen::holding(Some(id), None, None)
                        },
                    );
                }
            }
            if self.seen.get(key) != Some(&now) {
                rewritten.insert(key.clone());
            }
            if now.is_empty() {
                self.seen.remove(key);
            } else {
                self.seen.insert(key.clone(), now);
            }
        }
        if full {
            let listed: BTreeSet<&String> = sources.iter().filter_map(|s| s.key.as_ref()).collect();
            let gone: Vec<String> = self
                .seen
                .keys()
                .filter(|k| !listed.contains(k))
                .cloned()
                .collect();
            for key in gone {
                self.seen.remove(&key);
                rewritten.insert(key);
            }
            self.prune(sources, all_clean);
        }
        rewritten
    }

    /// Keep each lineage's fingerprints some source holds now; drop a lineage
    /// nothing holds or names, a tombstoned one once nothing holds a copy of it
    /// on a pass that read every source. A removal mark keeps neither: it is
    /// the store's own sign-out, and goes when the store holds the server
    /// again, is rebuilt, or leaves the pass.
    fn prune(&mut self, sources: &[Source], all_clean: bool) {
        let mut held: BTreeSet<String> = self
            .seen
            .values()
            .flat_map(BTreeMap::values)
            .filter_map(|s| s.fp.clone())
            .collect();
        held.extend(
            sources
                .iter()
                .filter(|s| s.key.is_none())
                .filter_map(|s| s.value.as_ref().and_then(entries))
                .flat_map(|m| m.values().filter_map(fingerprint)),
        );
        let named: BTreeSet<String> = self
            .seen
            .values()
            .flat_map(BTreeMap::values)
            .filter(|s| !s.removed)
            .filter_map(|s| s.lineage.clone())
            .collect();
        self.lineages.retain(|id, lineage| {
            if lineage.tombstoned_at_ms.is_some() {
                // A tombstone keeps every fingerprint it covers: those are
                // what name a copy of the signed-out login wherever one turns
                // up. A source that did not read may hold one, which would
                // come back as a new login were the tombstone forgotten.
                return !all_clean || lineage.fps.iter().any(|fp| held.contains(fp));
            }
            lineage.fps.retain(|fp| held.contains(fp));
            lineage.superseded.retain(|fp| held.contains(fp));
            !lineage.fps.is_empty() || named.contains(id)
        });
    }

    /// A lineage minted under `id` is a login the record had forgotten: an id
    /// derives from a server and a fingerprint, so a copy put back after its
    /// lineage was dropped mints the id it had. Every refusal naming the old
    /// lineage goes, so the copy reads as the new login it now is.
    fn forget_refusals_of(&mut self, id: &str) {
        for seen in self.seen.values_mut().flat_map(BTreeMap::values_mut) {
            seen.refused.remove(id);
        }
        for lineage in self.lineages.values_mut() {
            lineage.rivals.remove(id);
        }
    }

    /// The rivals of the tombstone `id` (none for any other lineage).
    fn rivals_of(&self, id: &str) -> BTreeSet<String> {
        self.lineages
            .get(id)
            .filter(|l| l.tombstoned_at_ms.is_some())
            .map(|l| l.rivals.clone())
            .unwrap_or_default()
    }

    /// The pass's plan over `sources` (after [`SyncState::observe`]).
    pub(crate) fn plan(&self, sources: &[Source]) -> Plan {
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for value in sources.iter().filter_map(|s| s.value.as_ref()) {
            let Some(held) = entries(value) else {
                continue;
            };
            for (server, entry) in held {
                if !usable(entry) {
                    continue;
                }
                let Some(id) = self.entry_lineage(server, entry) else {
                    continue;
                };
                if self.tombstoned(&id) {
                    continue;
                }
                groups
                    .entry(id)
                    .or_default()
                    .push(serde_json::json!({ MCP_OAUTH_KEY: { server.clone(): entry.clone() } }));
            }
        }
        let mut plan = Plan::default();
        for (id, mut group) in groups {
            let moved_on = |copy: &Value| {
                entries(copy).is_some_and(|m| m.iter().any(|(s, e)| self.superseded(s, e)))
            };
            if !group.iter().all(moved_on) {
                group.retain(|copy| !moved_on(copy));
            }
            if let Some((server, winner)) =
                crate::claude::mcp_sync_winners(&group).into_iter().next()
            {
                plan.by_lineage.insert(id, (server, winner));
            }
        }
        plan
    }

    /// The latest-expiring of `plan`'s copies for `server`, none of a lineage
    /// `refused` names.
    fn newest_for(plan: &Plan, server: &str, refused: Option<&BTreeSet<String>>) -> Option<Value> {
        let candidates: Vec<Value> = plan
            .by_lineage
            .iter()
            .filter(|(id, (s, _))| s == server && refused.is_none_or(|r| !r.contains(*id)))
            .map(|(_, (s, winner))| serde_json::json!({ MCP_OAUTH_KEY: { s.clone(): winner.clone() } }))
            .collect();
        crate::claude::mcp_sync_winners(&candidates).remove(server)
    }

    /// Bring `target` (the store `key` names) up to `plan`, returning the
    /// servers changed. A copy of a tombstoned lineage is removed. A usable
    /// entry is replaced only by its own lineage's fresher copy; an absent or
    /// signed-out one takes the newest copy, except where the store signed
    /// out of that server (a removal mark, or a copy of a tombstoned lineage
    /// removed now): there no login the record knew before that sign-out
    /// lands ([`Lineage::rivals`]). A login [`Plan::prefer`] names goes ahead of
    /// all three rules. Every other key of `target` is left as it was. PURE.
    pub(crate) fn apply(&self, key: Option<&str>, target: &mut Value, plan: &Plan) -> Vec<String> {
        let Some(obj) = target.as_object_mut() else {
            return Vec::new();
        };
        let mut held = match obj.get(MCP_OAUTH_KEY) {
            None => Map::new(),
            Some(Value::Object(held)) => held.clone(),
            Some(_) => return Vec::new(),
        };
        let mut removed: BTreeMap<String, String> = BTreeMap::new();
        held.retain(|server, entry| {
            let Some(id) = self
                .entry_lineage(server, entry)
                .filter(|id| self.tombstoned(id))
            else {
                return true;
            };
            removed.insert(server.clone(), id);
            false
        });
        let marks = key.and_then(|k| self.seen.get(k));
        let servers: BTreeSet<&String> = plan.by_lineage.values().map(|(s, _)| s).collect();
        let mut chosen = Map::new();
        let mut moved_on: Vec<&String> = Vec::new();
        for server in servers {
            match held.get(server) {
                Some(entry) if usable(entry) => {
                    if let Some(winner) = plan.own_choice(key, server, Some(entry))
                        && fingerprint(winner) != fingerprint(entry)
                    {
                        moved_on.push(server);
                        chosen.insert(server.clone(), winner.clone());
                    } else if let Some(id) = self.lineage_for(key, server, entry)
                        && let Some((_, winner)) = plan.by_lineage.get(&id)
                    {
                        match (
                            self.superseded(server, entry),
                            self.superseded(server, winner),
                        ) {
                            (false, true) => continue,
                            (true, false) => moved_on.push(server),
                            _ => {}
                        }
                        chosen.insert(server.clone(), winner.clone());
                    }
                }
                _ => {
                    let refused = match removed.get(server) {
                        Some(id) => Some(self.rivals_of(id)),
                        None => marks
                            .and_then(|m| m.get(server))
                            .filter(|s| s.removed)
                            .map(|s| s.refused.clone()),
                    };
                    if let Some(winner) = plan
                        .own_choice(key, server, None)
                        .cloned()
                        .or_else(|| Self::newest_for(plan, server, refused.as_ref()))
                    {
                        chosen.insert(server.clone(), winner);
                    }
                }
            }
        }
        // A superseded copy goes first, so its later expiry cannot keep it.
        for server in &moved_on {
            held.remove(*server);
        }
        if !removed.is_empty() || !moved_on.is_empty() {
            obj.insert(MCP_OAUTH_KEY.to_string(), Value::Object(held));
        }
        let mut changed = crate::claude::mcp_sync_apply(target, &chosen);
        for server in removed.into_keys() {
            if !changed.contains(&server) {
                changed.push(server);
            }
        }
        changed
    }

    /// Record that `target` (the store `key` names) now holds what the sync
    /// wrote for `changed` by `plan`: a copy's lineage, or a removal mark.
    pub(crate) fn note_written(
        &mut self,
        key: &str,
        target: &Value,
        changed: &[String],
        plan: &Plan,
    ) {
        let held = entries(target);
        let rows: Vec<(String, Seen)> = changed
            .iter()
            .map(|server| {
                let seen = match held.and_then(|m| m.get(server)) {
                    Some(entry) => {
                        let fp = fingerprint(entry);
                        let own = plan.own_choice(Some(key), server, None);
                        let before = self.seen.get(key).and_then(|m| m.get(server));
                        let placed_over = before
                            .filter(|_| own.and_then(fingerprint) != fp)
                            .and_then(|b| b.placed_over.clone().or_else(|| b.fp.clone()));
                        Seen::holding(self.entry_lineage(server, entry), fp, placed_over)
                    }
                    None => {
                        let lineage = self
                            .seen
                            .get(key)
                            .and_then(|m| m.get(server))
                            .and_then(|s| s.lineage.clone());
                        let signed_out = lineage.as_ref().and_then(|id| self.lineages.get(id));
                        Seen {
                            refused: signed_out.map_or_else(BTreeSet::new, |l| l.rivals.clone()),
                            removed_at_ms: signed_out
                                .and_then(|l| l.tombstoned_at_ms)
                                .unwrap_or_default(),
                            lineage,
                            removed: true,
                            ..Seen::holding(None, None, None)
                        }
                    }
                };
                (server.clone(), seen)
            })
            .collect();
        self.seen.entry(key.to_string()).or_default().extend(rows);
    }

    /// The switch carry's same-login rule over `merged` (the target after
    /// the carry), against `own` (the target before it): an own usable login
    /// the record knows, which the carry replaced with a copy the record knows
    /// as another login, or dropped, goes back. A copy of the same login stays
    /// carried, and so does any copy the record cannot place (the carry's
    /// behaviour with the sync off); a tombstoned own login is not put back.
    /// Returns whether `merged` changed. PURE.
    pub(crate) fn keep_own_logins(
        &self,
        merged: &mut Value,
        own: &Value,
        live_key: Option<&str>,
        own_key: Option<&str>,
    ) -> bool {
        let Some(own_held) = entries(own) else {
            return false;
        };
        let Some(obj) = merged.as_object_mut() else {
            return false;
        };
        let mut out = match obj.get(MCP_OAUTH_KEY) {
            None => Map::new(),
            Some(Value::Object(held)) => held.clone(),
            Some(_) => return false,
        };
        let mut changed = false;
        for (server, mine) in own_held {
            if !usable(mine) {
                continue;
            }
            let my_lineage = self.lineage_for(own_key, server, mine);
            if my_lineage.as_ref().is_some_and(|id| self.tombstoned(id)) {
                continue;
            }
            // Only a login the record knows as another one is kept apart: an
            // unknown copy may be a rotation made since the last pass, which
            // the carry exists to bring over.
            let Some(my_lineage) = my_lineage else {
                continue;
            };
            let keep_mine = match out.get(server) {
                Some(carried) if carried == mine => false,
                Some(carried) => self
                    .lineage_for(live_key, server, carried)
                    .is_some_and(|theirs| theirs != my_lineage),
                None => true,
            };
            if keep_mine {
                out.insert(server.clone(), mine.clone());
                changed = true;
            }
        }
        if changed {
            obj.insert(MCP_OAUTH_KEY.to_string(), Value::Object(out));
        }
        changed
    }

    /// The switch carry's whole rule over `merged` (the target after the
    /// carry), against `own` (the target before it): an own login goes back
    /// ([`SyncState::keep_own_logins`]), then no copy of a signed-out login
    /// stays, whichever side it came from. Returns whether `merged` changed.
    /// PURE.
    pub(crate) fn carry_rule(
        &self,
        merged: &mut Value,
        own: &Value,
        live_key: Option<&str>,
        own_key: Option<&str>,
    ) -> bool {
        let kept = self.keep_own_logins(merged, own, live_key, own_key);
        let before = merged.get(MCP_OAUTH_KEY).cloned();
        if let Some(obj) = merged.as_object_mut() {
            self.drop_tombstoned(obj);
        }
        kept || merged.get(MCP_OAUTH_KEY) != before.as_ref()
    }

    /// Drop every copy of a tombstoned lineage from `carried` (a handed-off
    /// item's carried keys); an `mcpOAuth` left empty goes too. PURE.
    pub(crate) fn drop_tombstoned(&self, carried: &mut Map<String, Value>) {
        if let Some(Value::Object(held)) = carried.get_mut(MCP_OAUTH_KEY) {
            held.retain(|server, entry| {
                !self
                    .entry_lineage(server, entry)
                    .is_some_and(|id| self.tombstoned(&id))
            });
            if held.is_empty() {
                carried.remove(MCP_OAUTH_KEY);
            }
        }
    }

    /// `self` merged over `theirs` (the record on disk now), where `loaded`
    /// is what this pass started from and `rewritten` the source keys it
    /// observed or wrote: a concurrent writer's observation of any other key,
    /// and every fingerprint or tombstone it added, are kept.
    fn merged_over(&self, loaded: &Self, theirs: &Self, rewritten: &BTreeSet<String>) -> Self {
        let mut out = self.clone();
        for (key, by_server) in &theirs.seen {
            if !rewritten.contains(key) && loaded.seen.get(key) != Some(by_server) {
                out.seen.insert(key.clone(), by_server.clone());
            }
        }
        for (id, lineage) in &theirs.lineages {
            let base = loaded.lineages.get(id);
            let added: Vec<String> = lineage
                .fps
                .iter()
                .filter(|fp| base.is_none_or(|b| !b.fps.contains(*fp)))
                .cloned()
                .collect();
            let moved_on: Vec<String> = lineage
                .superseded
                .iter()
                .filter(|fp| base.is_none_or(|b| !b.superseded.contains(*fp)))
                .cloned()
                .collect();
            let tombstoned = lineage.tombstoned_at_ms.is_some()
                && base.is_none_or(|b| b.tombstoned_at_ms.is_none());
            if added.is_empty() && moved_on.is_empty() && !tombstoned {
                continue;
            }
            // A lineage this pass dropped comes back as the other writer left
            // it, a tombstone included: a copy it saw means the end was early.
            let entry = out.lineages.entry(id.clone()).or_insert_with(|| Lineage {
                tombstoned_at_ms: lineage.tombstoned_at_ms,
                rivals: lineage.rivals.clone(),
                ..Lineage::new(&lineage.server)
            });
            entry.fps.extend(added);
            entry.fps.extend(moved_on.iter().cloned());
            entry.superseded.extend(moved_on);
            if tombstoned && entry.tombstoned_at_ms.is_none() {
                entry.tombstoned_at_ms = lineage.tombstoned_at_ms;
                entry.rivals.clone_from(&lineage.rivals);
            }
        }
        out.unite_shared();
        out
    }
}

/// `~/.clauth/mcp-sync-state.json`.
pub(crate) fn state_path() -> Result<PathBuf> {
    Ok(crate::profile::clauth_dir()?.join(STATE_FILE))
}

enum Disk {
    Absent,
    Unreadable,
    Read(SyncState),
}

fn read_disk(path: &Path) -> Disk {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Disk::Absent,
        Err(_) => return Disk::Unreadable,
    };
    match serde_json::from_slice::<SyncState>(&bytes) {
        Ok(state) if state.version == VERSION => Disk::Read(state),
        Ok(_) | Err(_) => Disk::Unreadable,
    }
}

/// Write `ours` back over the record on disk, under the state flock, keeping
/// what a concurrent writer added since `loaded` ([`SyncState::merged_over`]).
/// Writes nothing when this pass changed nothing, and nothing when the merge
/// reproduces the file. A file that does not read is moved aside first
/// (`<name>.corrupt-<epoch_ms>`, 0o600), never written over.
///
/// # Errors
/// The flock, the record path or the write failed.
pub(crate) fn write_back(
    loaded: &SyncState,
    ours: &SyncState,
    rewritten: &BTreeSet<String>,
) -> Result<()> {
    if ours == loaded {
        return Ok(());
    }
    crate::lock::with_state_lock(|_held| {
        let path = state_path()?;
        let theirs = match read_disk(&path) {
            Disk::Read(state) => state,
            Disk::Absent => SyncState::default(),
            Disk::Unreadable => {
                if let Some(dir) = path.parent() {
                    crate::tps::move_aside(dir, STATE_FILE);
                }
                SyncState::default()
            }
        };
        let merged = ours.merged_over(loaded, &theirs, rewritten);
        if merged == theirs {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&merged)
            .context("failed to serialize the MCP sync record")?;
        crate::profile::atomic_write_600(&path, bytes)
            .with_context(|| format!("failed to write {}", path.display()))
    })
}

/// The account `old`, whose directory has moved already, is called `new` now:
/// the record's rows of its stores and of its sessions' own copies follow. Rows
/// already under `new` go then: they are a deleted account's of that name, or an
/// earlier move's that a pass running beside it wrote back under `old` since. A
/// record that does not read is left as it is.
///
/// # Errors
/// The flock, the record path or the write failed; the rows are all still
/// under `old`.
pub(crate) fn rename_sources(old: &ProfileName, new: &ProfileName) -> Result<()> {
    crate::lock::with_state_lock(|_held| {
        let path = state_path()?;
        let Disk::Read(mut state) = read_disk(&path) else {
            return Ok(());
        };
        let roots = key_roots()?;
        let (old, new) = (old.as_str(), new.as_str());
        let renamed = |key: &str| renamed_key(key, &roots, old, new);
        if old == new || !state.seen.keys().any(|key| renamed(key).is_some()) {
            return Ok(());
        }
        state
            .seen
            .retain(|key, _| renamed_key(key, &roots, new, new).is_none());
        state.seen = std::mem::take(&mut state.seen)
            .into_iter()
            .map(|(key, row)| (renamed(&key).unwrap_or(key), row))
            .collect();
        let bytes =
            serde_json::to_vec_pretty(&state).context("failed to serialize the MCP sync record")?;
        crate::profile::atomic_write_600(&path, bytes)
            .with_context(|| format!("failed to write {}", path.display()))
    })
}

#[cfg(test)]
#[path = "../tests/inline/mcp_sync.rs"]
mod tests;
