//! What a session did about its account's MCP server logins goes back to that
//! account.
//!
//! A sign-in or a sign-out inside a `clauth start` session lands in that
//! session's own copy: its per-session Keychain item on macOS, elsewhere a
//! `.credentials.json` Claude Code saved over the link. An expiry date cannot
//! say whether that copy or the account's store is the newer one, so each tree
//! carries a [`Taken`]: which logins the session took over from the account,
//! as fingerprints. [`hand_back`] reads the session's copy before it goes and
//! asks what changed since, on each side:
//!
//! - the session holds a login it took over: nothing;
//! - it holds a new one, and the store still holds what the session took over
//!   or a later link of the session's own chain: the new one takes its place;
//! - it holds a new one, and the store lacks what the session took over: the
//!   user signed out meanwhile, so it stays out;
//! - it holds a new one, and the store holds another login made meanwhile: the
//!   later-expiring one as the session ends, the stored one for a session
//!   found dead later;
//! - it lacks one it took over, and the store still holds that: a sign-out.
//!
//! What the watchdog of a running session sees is the latest act ([`Seen`]).
//! An account without a store starts its sessions from the logins it parked,
//! and those stand for its store here.
//!
//! The outcome is parked in the account's `mcp-logins.json` with a [`Mark`]
//! under [`HANDED_BACK_KEY`], never written into the store: a store a running
//! session links is not clauth's to write. Every MCP login sync pass reads the
//! file, records what the outcome replaced or signed out of
//! ([`crate::mcp_sync::SyncState::succeed`],
//! [`crate::mcp_sync::SyncState::sign_out`]), writes the stores nothing links,
//! and drops it from the file once every store of the account follows it and
//! the record is saved ([`drop_landed`]). A process killed anywhere in between
//! leaves the session's own copy or the parked outcome, and either is enough.
//!
//! Off with `sync_mcp_logins`: nothing here reads or writes then.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::claude::{sync_mcp_logins, token_entry_usable, token_expires_later};
use crate::lock::{StateLockHeld, with_state_lock};
use crate::logline::logline;
use crate::mcp_sync::{
    MCP_OAUTH_KEY, Plan, Source, SyncState, fingerprint, own_file_key, path_key,
};
use crate::profile::ProfileName;
use crate::profile_cache::MCP_LOGINS_FILE;

/// The `mcp-logins.json` key holding each handed-back server's [`Mark`], beside
/// the `mcpOAuth` holding the logins.
const HANDED_BACK_KEY: &str = "handedBack";

/// The names around a tree's own in the file holding its session's [`Taken`].
const NOTE_NAME: (&str, &str) = ("mcp-taken-", ".json");

/// The file holding the [`Taken`] of the session tree `runtime`: beside the
/// tree, which Claude Code reads and a session is told the whole layout of.
pub(crate) fn note_path(runtime: &Path) -> PathBuf {
    let tree = runtime.file_name().unwrap_or_default().to_string_lossy();
    runtime.with_file_name(format!("{}{tree}{}", NOTE_NAME.0, NOTE_NAME.1))
}

/// The tree `file` is the note of; `None` for any other file.
pub(crate) fn tree_of_note(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?;
    let tree = name.strip_prefix(NOTE_NAME.0)?.strip_suffix(NOTE_NAME.1)?;
    Some(file.with_file_name(tree))
}

/// The logins a session took over: what its Claude Code last read from the
/// account. Written when its tree is built, when it moves to another account,
/// and, where it reads its file, whenever that file is clauth's link or copy
/// again. Fingerprints alone, never a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Taken {
    /// The account whose store the session read.
    account: ProfileName,
    at_ms: u64,
    /// Per server, the login the account stored.
    logins: BTreeMap<String, String>,
    /// Per server, the login the session's own copy held then, where it was
    /// another: made in the session or carried along from an account it left,
    /// and in neither case made since.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    held: BTreeMap<String, String>,
    /// Per server: the login a sync pass last read in the session's item, for
    /// an item whose tree, and with it the sync's row, is gone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    passed_on: BTreeMap<String, String>,
}

impl Taken {
    /// The note of the session tree `runtime`; `None` where an older clauth
    /// built the tree or the sync was off then.
    pub(crate) fn of_tree(runtime: &Path) -> Option<Self> {
        crate::profile::read_json_file(&note_path(runtime)).ok()
    }

    pub(crate) fn account(&self) -> &ProfileName {
        &self.account
    }

    /// The same note, able to outlive the tree: with what the sync's record
    /// knows of the session's own copy under `own_key`.
    pub(crate) fn beyond_the_tree(mut self, own_key: &str) -> Self {
        self.passed_on = SyncState::load().held_by(own_key);
        self
    }

    /// Follow a rename of the account `old` to `new`; whether it named `old`.
    pub(crate) fn rename(&mut self, old: &ProfileName, new: &ProfileName) -> bool {
        let names_it = self.account == *old;
        if names_it {
            self.account = new.clone();
        }
        names_it
    }

    fn of_store(account: ProfileName, store: &Value, held: Option<&Value>) -> Self {
        let logins = fingerprints(store);
        let mut held = held.map_or_else(BTreeMap::new, fingerprints);
        held.retain(|server, fp| logins.get(server) != Some(fp));
        Self {
            account,
            at_ms: crate::usage::now_ms(),
            logins,
            held,
            passed_on: BTreeMap::new(),
        }
    }

    fn write(&self, runtime: &Path) -> Result<()> {
        let path = note_path(runtime);
        let bytes = serde_json::to_vec(self).context("failed to serialize the session's note")?;
        crate::profile::atomic_write_600(&path, bytes)
            .with_context(|| format!("failed to write {}", path.display()))
    }

    /// Whether the session's own copy held the login `fp` for `server` then.
    fn had(&self, server: &str, fp: &String) -> bool {
        self.logins.get(server) == Some(fp) || self.held.get(server) == Some(fp)
    }
}

/// Note that the session of the tree just built at `runtime` takes over the
/// logins in `store`, or, for an account without one, the logins it parked,
/// which the session then reads from a file of its own. None with the sync off,
/// and nothing over the copy an earlier session of a shared tree still holds.
///
/// # Errors
/// The note or the file could not be written, or a leftover note not removed.
pub(crate) fn start_note(runtime: &Path, account: &ProfileName, store: &Path) -> Result<()> {
    if !sync_mcp_logins() {
        return forget_note(runtime);
    }
    let file = runtime.join(".credentials.json");
    let stored = if store.exists() {
        crate::profile::read_json_file::<Value>(store).unwrap_or_default()
    } else {
        parked_logins(account).unwrap_or_default()
    };
    match own_copy(&file)? {
        Some(own) if logins_of(&own) != logins_of(&stored) => return Ok(()),
        None if !store.exists() && logins_of(&stored).is_some() => {
            let bytes = serde_json::to_vec(&stored).context("failed to serialize the logins")?;
            crate::profile::atomic_write_600(&file, bytes)
                .with_context(|| format!("failed to write {}", file.display()))?;
        }
        _ => {}
    }
    Taken::of_store(account.clone(), &stored, None).write(runtime)
}

/// The MCP server logins `account`, which has no store, keeps in its parked
/// file, as a credential object; none signed out of since.
fn parked_logins(account: &ProfileName) -> Result<Value> {
    let mut logins = Parked::read(&parked_path(account)?)?.as_store();
    crate::claude::drop_signed_out_logins(&mut logins);
    Ok(logins)
}

/// The session of the tree holding the credential file `file` reads `store`
/// from here on; `held` is what its own copy held until now. Only where a note
/// already stands: elsewhere nobody can tell what an earlier step took over.
///
/// # Errors
/// The note could not be written: what the session reads must not move.
pub(crate) fn took_over(file: &Path, store: &Path, held: Option<&Value>) -> Result<()> {
    let Some(runtime) = file.parent() else {
        return Ok(());
    };
    let Some(before) = Taken::of_tree(runtime) else {
        return Ok(());
    };
    let Some(account) = crate::claude::store_account(store) else {
        return Ok(());
    };
    let stored = match crate::profile::read_json_file::<Value>(store) {
        Ok(stored) => stored,
        Err(_) if store.exists() => return Ok(()),
        Err(_) => Value::Null,
    };
    let now = Taken::of_store(account, &stored, held);
    // A link shows the store's logins, which says nothing of an earlier copy.
    let same_held = held.is_none() || now.held == before.held;
    if now.account == before.account && now.logins == before.logins && same_held {
        return Ok(());
    }
    now.write(runtime)
}

/// A session's own copy of its MCP server logins.
pub(crate) struct SessionCopy<'a> {
    /// The account whose store the session read last.
    pub(crate) account: &'a ProfileName,
    /// The whole credential object the session's Claude Code kept.
    pub(crate) value: &'a Value,
    /// What the session took over; `None` where nobody can tell.
    pub(crate) taken: Option<&'a Taken>,
    /// The sync source key of this copy.
    pub(crate) own_key: &'a str,
    /// The session's Keychain item, which keeps across a move the logins the
    /// next account lacks. A file shows its account's store alone from then on.
    pub(crate) is_item: bool,
    pub(crate) seen: Seen,
}

/// When clauth reads a session's own copy, which says how its acts order
/// against what others did about the same server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    /// The watchdog, about a second after Claude Code saved it: the latest act,
    /// but for one another session's watchdog saw that was saved later.
    Running { saved_at_ms: u64 },
    /// As the session ends or moves: made at some time while it ran.
    Ending,
    /// Some time after the session died: anything else may be the later act.
    Late,
}

/// Park every login `copy` made or renewed and every sign-out in it that its
/// account's store has to follow, by the rules of the module doc.
///
/// # Errors
/// The roster, the parked file or the write failed, or the account is only half
/// renamed ([`crate::actions::HalfRenamed`]): the caller keeps the session's own
/// copy, the only one there is.
pub(crate) fn hand_back(copy: &SessionCopy<'_>, held: &StateLockHeld) -> Result<()> {
    if !sync_mcp_logins() {
        return Ok(());
    }
    // With no `mcpOAuth` object the copy was rebuilt: no sign-out.
    let Some(logins) = logins_of(copy.value) else {
        return Ok(());
    };
    crate::actions::refuse_half_renamed([copy.account])?;
    // An account that is gone gets nothing, and no directory made anew.
    let dir = crate::profile::profile_dir(copy.account)?.symlink_metadata();
    let dir_gone = dir.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if dir_gone || !crate::profile::is_configured(copy.account)? {
        return Ok(());
    }
    let state = SyncState::load();
    let (own, others): (Vec<_>, Vec<_>) = read_stores()
        .into_iter()
        .partition(|store| store.account == *copy.account);
    let path = parked_path(copy.account)?;
    let mut parked = Parked::read(&path)?;
    let before = parked.clone();
    let own: Vec<(String, Value)> = if own.is_empty() {
        vec![(path_key(&path), parked.as_store())]
    } else {
        own.into_iter().map(|s| (s.key, s.value)).collect()
    };
    let mut passed_on = state.held_by(copy.own_key);
    let taken = copy.taken;
    passed_on.extend(taken.into_iter().flat_map(|t| t.passed_on.clone()));
    let carried = taken.filter(|_| copy.is_item).map(|t| &t.held);
    let saved_at_ms = match copy.seen {
        Seen::Running { saved_at_ms } => Some(saved_at_ms),
        Seen::Ending | Seen::Late => None,
    };
    let servers: BTreeSet<&String> = logins
        .keys()
        .chain(passed_on.keys())
        .chain(taken.into_iter().flat_map(|t| t.logins.keys()))
        .chain(carried.into_iter().flat_map(BTreeMap::keys))
        .collect();
    for server in servers {
        let took = taken.and_then(|t| t.logins.get(server));
        let mut replaces: BTreeSet<String> = took
            .into_iter()
            .chain(passed_on.get(server))
            .cloned()
            .collect();
        // The login that waits may be this session's own earlier one, which stands
        // for what it replaced: a store it has not reached holds that.
        let mut follows = false;
        if let Some(waiting) = parked.handed.get(server) {
            follows = waiting.is_one_of(taken.and_then(|t| t.held.get(server)));
            if waiting.is_one_of(&replaces) {
                follows = true;
                replaces.extend(waiting.mark.replaces.iter().cloned());
            }
        }
        // The one the session brought along from an account it left: signing out
        // of it is an act on that login, signing in anew one on this account.
        if took.is_none() && !logins.contains_key(server) {
            replaces.extend(carried.and_then(|c| c.get(server)).cloned());
        }
        let mut outcome = match logins.get(server) {
            Some(entry) => {
                // Without a token it is a refused refresh, not a sign-out.
                let Some(fp) = fingerprint(entry) else {
                    continue;
                };
                let same = |store: &Value| {
                    login(store, server).is_some_and(|s| fingerprint(s).as_ref() == Some(&fp))
                };
                let renewed = own.iter().any(|(_, store)| {
                    same(store)
                        && login(store, server).is_some_and(|s| token_expires_later(entry, s))
                });
                let taken_over = taken.is_some_and(|t| t.had(server, &fp)) && !renewed;
                // Another account's own login, which this session never made.
                let foreign = others.iter().any(|store| same(&store.value))
                    && !replaces.contains(&fp)
                    && !state.one_login(server, &fp, &replaces);
                if taken_over || foreign {
                    continue;
                }
                replaces.remove(&fp);
                Outcome {
                    login: Some(entry.clone()),
                    mark: Mark {
                        replaces,
                        gap: took.is_none(),
                        took_at_ms: taken.map(|t| t.at_ms),
                        signed_out_at_ms: None,
                        saved_at_ms,
                    },
                }
            }
            None if replaces.is_empty() => continue,
            None => Outcome {
                login: None,
                mark: Mark {
                    replaces,
                    gap: false,
                    took_at_ms: taken.map(|t| t.at_ms),
                    signed_out_at_ms: Some(crate::usage::now_ms()),
                    saved_at_ms,
                },
            },
        };
        let mut fate = outcome.fate(&state, server, &own);
        if fate == Fate::Stands && copy.seen == Seen::Ending && taken.is_some() {
            let outlived = outcome.outlives(&state, server, &own);
            if !outlived.is_empty() {
                outcome.mark.replaces.extend(outlived);
                fate = Fate::Takes;
            }
        }
        let nothing_new = fate == Fate::Landed
            && outcome.mark.replaces.is_empty()
            && !parked.handed.contains_key(server);
        if fate != Fate::Stands && !nothing_new {
            let wins = parked.handed.get(server).is_none_or(|waiting| {
                let latest = saved_at_ms.is_some_and(|at| !waiting.saved_after(at));
                let later = follows || fate == Fate::Landed || latest;
                outcome.beats(waiting, later, copy.seen)
            });
            parked.take(server, outcome, wins);
        }
    }
    if parked == before {
        return Ok(());
    }
    parked.write(&path, held)
}

/// The credential object in `file`, a session's `.credentials.json`, where it
/// is the session's own file and holds an `mcpOAuth` object. `None` for a link,
/// an absent file, and one that does not parse: a write cut short.
///
/// # Errors
/// The file is there and did not read.
pub(crate) fn own_copy(file: &Path) -> Result<Option<Value>> {
    if !file.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Ok(None);
    }
    let bytes =
        std::fs::read(file).with_context(|| format!("failed to read {}", file.display()))?;
    Ok(serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(|value| logins_of(value).is_some()))
}

/// [`hand_back`] of the session's own `file` ([`own_copy`]).
///
/// # Errors
/// [`own_copy`]'s and [`hand_back`]'s.
pub(crate) fn hand_back_file(
    file: &Path,
    account: &ProfileName,
    seen: Seen,
    held: &StateLockHeld,
) -> Result<()> {
    let Some(value) = own_copy(file)? else {
        return Ok(());
    };
    let taken = file.parent().and_then(Taken::of_tree);
    hand_back(
        &SessionCopy {
            account,
            value: &value,
            taken: taken.as_ref(),
            own_key: &own_file_key(file, account.as_str()),
            is_item: false,
            seen,
        },
        held,
    )
}

/// Before a running session's own `file` goes for a link to, or a copy of,
/// `store`: hand back what its Claude Code did in it, taken by the store or
/// not. Returns what the file held. Nothing where the tree has no note.
///
/// # Errors
/// [`hand_back_file`]'s: the file must stay.
pub(crate) fn drop_own_file(file: &Path, store: &Path) -> Result<Option<Value>> {
    let Some(taken) = file.parent().and_then(Taken::of_tree) else {
        return Ok(None);
    };
    let Some(value) = own_copy(file)? else {
        return Ok(None);
    };
    let stored = crate::profile::read_json_file::<Value>(store).unwrap_or_default();
    if logins_of(&stored) != logins_of(&value) || fingerprints(&value) != taken.logins {
        let seen = Seen::Running {
            saved_at_ms: saved_at_ms(file)?,
        };
        with_state_lock(|held| hand_back_file(file, taken.account(), seen, held))?;
    }
    Ok(Some(value))
}

/// When `file` was saved.
fn saved_at_ms(file: &Path) -> Result<u64> {
    let saved = file
        .metadata()
        .and_then(|meta| meta.modified())
        .with_context(|| format!("failed to read {}", file.display()))?;
    let since_epoch = saved
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Ok(u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX))
}

/// Bring `sidecar`, the session token's store, to what the running session of
/// `file` last did about each server, or another one of its account later. Every
/// other store takes that file whole; this one keeps its token, and the merge of
/// the rest into it drops no login and picks between two by their dates.
///
/// # Errors
/// `file` did not read or `sidecar` could not be written: the file must stay.
pub(crate) fn follow_own_file(file: &Path, sidecar: &Path) -> Result<()> {
    if !sync_mcp_logins() {
        return Ok(());
    }
    let (Some(taken), Some(own)) = (file.parent().and_then(Taken::of_tree), own_copy(file)?) else {
        return Ok(());
    };
    let Ok(mut value) = crate::profile::read_json_file::<Value>(sidecar) else {
        return Ok(());
    };
    let (Some(now), Some(mut logins)) = (logins_of(&own), logins_of(&value).cloned()) else {
        return Ok(());
    };
    for (server, entry) in now {
        if fingerprint(entry).is_some_and(|fp| !taken.had(server, &fp)) {
            logins.insert(server.clone(), entry.clone());
        }
    }
    logins.retain(|server, _| now.contains_key(server) || !taken.logins.contains_key(server));
    // Another session's watchdog can come first with the later act.
    let saved = saved_at_ms(file)?;
    let waiting = Parked::read(&parked_path(taken.account())?)?.handed;
    for (server, later) in waiting.into_iter().filter(|(_, w)| w.saved_after(saved)) {
        match later.login {
            Some(login) => logins.insert(server, login),
            None => logins.remove(&server),
        };
    }
    if logins_of(&value) == Some(&logins) {
        return Ok(());
    }
    if let Some(obj) = value.as_object_mut() {
        obj.insert(MCP_OAUTH_KEY.to_string(), Value::Object(logins));
    }
    let bytes = serde_json::to_vec_pretty(&value).context("failed to serialize the store")?;
    crate::profile::atomic_write_600(sidecar, bytes)
        .with_context(|| format!("failed to write {}", sidecar.display()))
}

/// Give `file`, which was handed back, `store`'s own `mcpOAuth` less the
/// servers the session signed out of: what copies the file into the store
/// afterwards moves the Claude login and those sign-outs alone, and the logins
/// reach the store by the sync's rules. The tree's note goes with the
/// session's own logins, so nothing hands the file back a second time.
///
/// # Errors
/// The rewrite failed; the file still holds every login.
pub(crate) fn leave_the_stores_logins(
    file: &Path,
    account: &ProfileName,
    store: &Path,
) -> Result<()> {
    if !sync_mcp_logins() {
        return Ok(());
    }
    let Some(mut value) = own_copy(file)? else {
        return Ok(());
    };
    let written = file.symlink_metadata().and_then(|meta| meta.modified());
    let stored = std::fs::read(store).unwrap_or_default();
    let stored_value = serde_json::from_slice::<Value>(&stored).ok();
    let mut logins = stored_value.as_ref().and_then(logins_of).cloned();
    if let (Some(logins), Some(stored)) = (&mut logins, &stored_value) {
        let parked = Parked::read(&parked_path(account)?)?;
        let state = SyncState::load();
        let own = [(path_key(store), stored.clone())];
        for (server, outcome) in &parked.handed {
            if outcome.login.is_none() && outcome.fate(&state, server, &own) == Fate::Takes {
                logins.remove(server);
            }
        }
    }
    if logins_of(&value) == logins.as_ref() {
        return file.parent().map_or(Ok(()), forget_note);
    }
    if let Some(obj) = value.as_object_mut() {
        match logins {
            Some(logins) => obj.insert(MCP_OAUTH_KEY.to_string(), Value::Object(logins)),
            None => obj.remove(MCP_OAUTH_KEY),
        };
    }
    // The store's own bytes where nothing else differs, so nothing rewrites it.
    let out = if stored_value.as_ref() == Some(&value) {
        stored
    } else {
        serde_json::to_vec_pretty(&value).context("failed to serialize the session's file")?
    };
    // Which side was written last still decides between two Claude logins.
    crate::profile::atomic_write_600_dated(file, out, written.ok())
        .with_context(|| format!("failed to write {}", file.display()))?;
    file.parent().map_or(Ok(()), forget_note)
}

/// Take the note of the session tree `runtime` away: from here on nobody can
/// tell what its session took over.
///
/// # Errors
/// The note is there and could not be removed.
pub(crate) fn forget_note(runtime: &Path) -> Result<()> {
    let note = note_path(runtime);
    match std::fs::remove_file(&note) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("failed to remove {}", note.display()))
        }
        _ => Ok(()),
    }
}

/// One MCP login sync pass over the parked logins and every account's stores,
/// for a process that just ended or collected a session, daemon or not. Never
/// fails: what cannot land waits.
pub(crate) fn land() {
    if !sync_mcp_logins() {
        return;
    }
    let stores = crate::claude::mcp_carrier_store_paths();
    let mut sources = crate::claude::read_mcp_sources(&crate::claude::mcp_parked_login_paths());
    sources.extend(crate::claude::read_mcp_sources(&stores));
    let changed = crate::claude::sync_mcp_pass(&stores, &sources, false);
    if changed.is_empty() {
        return;
    }
    let servers: BTreeSet<&str> = changed
        .iter()
        .flat_map(|(_, servers)| servers)
        .map(|server| server_name(server))
        .collect();
    let mut accounts: Vec<ProfileName> = changed
        .iter()
        .filter_map(|(store, _)| crate::claude::store_account(store))
        .collect();
    accounts.dedup();
    logline!(
        "{}: updated {} MCP server logins in {}",
        crate::logline::role(crate::logline::stamped()),
        servers.into_iter().collect::<Vec<_>>().join(", "),
        accounts.join(", ")
    );
}

/// The name in a server's `mcpOAuth` key, `<name>|<endpoint digest>`.
fn server_name(server: &str) -> &str {
    server.rsplit_once('|').map_or(server, |(name, _)| name)
}

/// [`land`], only where a handed-back outcome waits, or a store still holds a
/// login the record knows as signed out of or moved on from: a session linked
/// it when the pass that recorded that ran.
pub(crate) fn land_waiting() {
    let waits = || {
        crate::claude::read_mcp_sources(&crate::claude::mcp_parked_login_paths())
            .into_iter()
            .filter_map(|source| source.value)
            .any(|value| !Parked::of(value).handed.is_empty())
    };
    let lags = || {
        let state = SyncState::load();
        read_stores().iter().any(|store| state.lags(&store.value))
    };
    if waits() || lags() {
        land();
    }
}

/// The account `old` is called `new` now: say so in the note of the session
/// tree `runtime`, where it names that account.
///
/// # Errors
/// The note could not be written.
pub(crate) fn rename_in_note(runtime: &Path, old: &ProfileName, new: &ProfileName) -> Result<()> {
    let Some(mut taken) = Taken::of_tree(runtime) else {
        return Ok(());
    };
    if taken.rename(old, new) {
        taken.write(runtime)
    } else {
        Ok(())
    }
}

/// One handed-back outcome a pass found waiting.
pub(crate) struct Waiting {
    parked: PathBuf,
    server: String,
    outcome: Outcome,
    /// The account's stores as the pass read them: each one's key and content.
    stores: Vec<(String, Value)>,
    /// What each of `stores` does with the outcome, and what they do together.
    fates: Vec<Fate>,
    fate: Fate,
}

/// The handed-back outcomes the parked files of `sources` hold, each judged
/// against the stores of `stores` its account reads, by what `sources` read.
pub(crate) fn waiting_in(
    stores: &[PathBuf],
    sources: &[Source],
    state: &SyncState,
) -> Vec<Waiting> {
    let read = |path: &Path| {
        let key = path_key(path);
        let source = sources.iter().find(|s| s.key.as_ref() == Some(&key))?;
        Some((key, source.value.clone()?))
    };
    let mut waiting = Vec::new();
    for parked in crate::claude::mcp_parked_login_paths() {
        let Some((_, value)) = read(&parked) else {
            continue;
        };
        let own: Vec<(String, Value)> = stores
            .iter()
            .filter(|store| store.parent() == parked.parent())
            .filter_map(|store| read(store))
            .filter(|(_, store)| crate::claude::is_mcp_carrier_store(store))
            .collect();
        for (server, outcome) in Parked::of(value).handed {
            waiting.push(Waiting {
                fates: outcome.fates(state, &server, &own),
                fate: outcome.fate(state, &server, &own),
                parked: parked.clone(),
                server,
                outcome,
                stores: own.clone(),
            });
        }
    }
    waiting
}

/// `sources` without the waiting logins their account's stores moved past, so
/// no pass copies one of those anywhere before it is dropped.
pub(crate) fn less_the_refused<'a>(
    sources: &'a [Source],
    waiting: &[Waiting],
) -> Cow<'a, [Source]> {
    let refused: Vec<(String, &String)> = waiting
        .iter()
        .filter(|w| w.fate == Fate::Stands)
        .map(|w| (path_key(&w.parked), &w.server))
        .collect();
    if refused.is_empty() {
        return Cow::Borrowed(sources);
    }
    let mut left = sources.to_vec();
    for (key, server) in refused {
        for source in left.iter_mut().filter(|s| s.key.as_ref() == Some(&key)) {
            if let Some(Value::Object(logins)) = source
                .value
                .as_mut()
                .and_then(|value| value.get_mut(MCP_OAUTH_KEY))
            {
                logins.remove(server);
            }
        }
    }
    Cow::Owned(left)
}

/// Record in `state` what each waiting outcome replaced or signed out of,
/// returning the source keys whose row changed.
pub(crate) fn record(waiting: &[Waiting], state: &mut SyncState) -> Vec<String> {
    let mut changed = Vec::new();
    let (logins, sign_outs): (Vec<_>, Vec<_>) = waiting
        .iter()
        .filter(|w| w.fate != Fate::Stands)
        .partition(|w| w.outcome.login.is_some());
    for w in logins {
        if let Some(login) = &w.outcome.login {
            state.succeed(&w.server, &w.outcome.mark.replaces, login);
        }
    }
    // Past the logins: a sign-out of one of them covers what it replaced too.
    for w in sign_outs {
        let mark = &w.outcome.mark;
        let gone_from: Vec<String> = w
            .stores
            .iter()
            .filter(|(_, store)| logins_of(store).is_some_and(|m| !m.contains_key(&w.server)))
            .map(|(key, _)| key.clone())
            .collect();
        let at_ms = mark.signed_out_at_ms.unwrap_or_default();
        let since_ms = mark.took_at_ms.unwrap_or(at_ms);
        state.sign_out(&w.server, &mark.replaces, at_ms, &gone_from, since_ms);
        changed.extend(gone_from);
    }
    changed
}

/// Make each waiting login the first choice of its own account's stores, over a
/// gap and over what it takes the place of in each.
pub(crate) fn prefer(waiting: &[Waiting], state: &SyncState, plan: &mut Plan) {
    for w in waiting.iter().filter(|w| w.fate == Fate::Takes) {
        if let Some(new) = &w.outcome.login {
            for ((key, store), fate) in w.stores.iter().zip(&w.fates) {
                let held = login(store, &w.server).filter(|_| *fate == Fate::Takes);
                plan.prefer(state, key, &w.server, new, held);
            }
        }
    }
}

/// Drop from its parked file each of `waiting` that has nothing left to do: a
/// login every store of its account holds or moved past, and a sign-out, which
/// `state` holds now and the caller saved. An account without a store keeps its
/// logins there. The stores and the file are read again inside the flock, so a
/// store another writer just changed keeps its login waiting.
pub(crate) fn drop_landed(stores: &[PathBuf], waiting: &[Waiting], state: &SyncState) {
    for w in waiting {
        let dropped = with_state_lock(|held| {
            let mut own = Vec::new();
            for store in stores.iter().filter(|s| s.parent() == w.parked.parent()) {
                // One that does not read may lack the login: it waits.
                let Ok(value) = crate::profile::read_json_file::<Value>(store) else {
                    return Ok(());
                };
                if crate::claude::is_mcp_carrier_store(&value) {
                    own.push((path_key(store), value));
                }
            }
            if w.outcome.login.is_some() && w.outcome.fate(state, &w.server, &own) == Fate::Takes {
                return Ok(());
            }
            let mut parked = Parked::read(&w.parked)?;
            // Another outcome for the server may have taken its place meanwhile.
            if parked.handed.get(&w.server) != Some(&w.outcome) {
                return Ok(());
            }
            parked.handed.remove(&w.server);
            parked.write(&w.parked, held)
        });
        if let Err(e) = dropped {
            logline!(
                "{}: could not remove saved MCP server login for {} from {}: {e:#}",
                crate::logline::role(crate::logline::stamped()),
                server_name(&w.server),
                w.parked.display()
            );
        }
    }
}

/// What the parked file `parked` holds of handed-back outcomes alone, or `None`
/// when it holds none.
pub(crate) fn handed_back_part(parked: &Value) -> Option<Value> {
    let mut parked = Parked::of(parked.clone());
    parked.block = Value::Null;
    (!parked.handed.is_empty()).then(|| parked.to_value())
}

/// `parked`'s logins no session handed back.
pub(crate) fn without_handed_back(parked: &Value) -> Value {
    Parked::of(parked.clone()).block
}

/// `block`, an account's logins about to be parked whole, beside the outcomes
/// already waiting in `parked`, each still marked: a login that takes the
/// block's place, or none where the session signed out.
pub(crate) fn beside_waiting(block: Value, parked: &Value) -> Value {
    let waiting = Parked::of(parked.clone()).handed;
    if waiting.is_empty() {
        return block;
    }
    let state = SyncState::load();
    let own = [(String::new(), block.clone())];
    let handed = waiting
        .into_iter()
        .filter(|(server, outcome)| outcome.fate(&state, server, &own) != Fate::Stands)
        .collect();
    Parked { block, handed }.to_value()
}

/// What a session left for one server.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    /// The login it made or renewed; `None` when it signed out.
    login: Option<Value>,
    mark: Mark,
}

/// What an [`Outcome`] answers, as the parked file spells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    /// The logins it takes the place of, or signed out of: what the session
    /// took over and every earlier link of its own chain.
    #[serde(default)]
    replaces: BTreeSet<String>,
    /// The account stored no login of the server when the session took over, so
    /// one missing now is no sign-out by itself.
    #[serde(default)]
    gap: bool,
    /// When the session took over: a sign-out after it stands. `None` where
    /// nobody can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    took_at_ms: Option<u64>,
    /// For a sign-out, and only for one: when it was seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signed_out_at_ms: Option<u64>,
    /// When the session's Claude Code saved it, where a watchdog saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
}

/// What an account's stores do with an [`Outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Some store has yet to follow it.
    Takes,
    /// Every store follows it already.
    Landed,
    /// The account's own state is the later act.
    Stands,
}

impl Outcome {
    /// What `stores`, one account's, do with this outcome. An account with no
    /// store follows it once it has one.
    fn fate(&self, state: &SyncState, server: &str, stores: &[(String, Value)]) -> Fate {
        let fates = self.fates(state, server, stores);
        // One store holding another login keeps the account signed in.
        if self.login.is_none() && fates.contains(&Fate::Stands) {
            Fate::Stands
        } else if fates.is_empty() || fates.contains(&Fate::Takes) {
            Fate::Takes
        } else if fates.contains(&Fate::Landed) {
            Fate::Landed
        } else {
            Fate::Stands
        }
    }

    /// What each of `stores` does with this outcome.
    fn fates(&self, state: &SyncState, server: &str, stores: &[(String, Value)]) -> Vec<Fate> {
        stores
            .iter()
            .map(|(key, store)| match &self.login {
                Some(login) => self.login_fate(login, state, server, key, store),
                None => self.sign_out_fate(server, store),
            })
            .collect()
    }

    fn login_fate(
        &self,
        new: &Value,
        state: &SyncState,
        server: &str,
        key: &str,
        store: &Value,
    ) -> Fate {
        let mark = &self.mark;
        let since = |at: u64| mark.took_at_ms.is_none_or(|taken| at > taken);
        if state.signed_out_at(server, new).is_some() {
            return Fate::Stands;
        }
        let Some(held) = logins_of(store) else {
            // Rebuilt, never signed out of.
            return Fate::Takes;
        };
        let Some(stored) = held.get(server).filter(|entry| token_entry_usable(entry)) else {
            let signed_out = (!mark.gap && !held.contains_key(server))
                || state.removed_at(key, server).is_some_and(since);
            return if signed_out {
                Fate::Stands
            } else {
                Fate::Takes
            };
        };
        let stored_fp = fingerprint(stored);
        if stored_fp == fingerprint(new) {
            return if token_expires_later(new, stored) {
                Fate::Takes
            } else {
                Fate::Landed
            };
        }
        let replaced = match state.signed_out_at(server, stored) {
            Some(at) => !since(at),
            // One another account made and shared says nothing about this one.
            None => stored_fp
                .iter()
                .chain(state.placed_over(key, server, stored))
                .any(|fp| mark.replaces.contains(fp)),
        };
        if replaced { Fate::Takes } else { Fate::Stands }
    }

    fn sign_out_fate(&self, server: &str, store: &Value) -> Fate {
        match login(store, server).and_then(fingerprint) {
            None => Fate::Landed,
            Some(fp) if self.mark.replaces.contains(&fp) => Fate::Takes,
            Some(_) => Fate::Stands,
        }
    }

    /// The logins `stores` hold that this one, made in a session that ended just
    /// now, expires later than. None where either side has no date.
    fn outlives(
        &self,
        state: &SyncState,
        server: &str,
        stores: &[(String, Value)],
    ) -> BTreeSet<String> {
        let Some(new) = &self.login else {
            return BTreeSet::new();
        };
        stores
            .iter()
            .filter_map(|(_, store)| login(store, server))
            .filter(|stored| state.signed_out_at(server, stored).is_none())
            .filter(|stored| token_expires_later(new, stored))
            .filter_map(fingerprint)
            .collect()
    }

    /// Whether its login is one of `fps`.
    fn is_one_of<'a>(&self, fps: impl IntoIterator<Item = &'a String>) -> bool {
        let fp = self.login.as_ref().and_then(fingerprint);
        fp.is_some_and(|fp| fps.into_iter().any(|other| *other == fp))
    }

    /// Whether a watchdog saw it, saved later than `at_ms`.
    fn saved_after(&self, at_ms: u64) -> bool {
        self.mark.saved_at_ms.is_some_and(|saved| saved > at_ms)
    }

    /// Whether this one stands in for `waiting`, an earlier outcome for the same
    /// server, unless `waiting` replaced it. `later`: known to be the later act.
    fn beats(&self, waiting: &Self, later: bool, seen: Seen) -> bool {
        if self.is_one_of(&waiting.mark.replaces) {
            return false;
        }
        if later {
            return true;
        }
        match (&waiting.login, &self.login) {
            (Some(old), Some(new)) => seen == Seen::Ending && token_expires_later(new, old),
            (Some(_), None) => seen == Seen::Ending,
            // Signed in again after it, from a state the sign-out had reached: a
            // gap is that state once the login signed out of had been there.
            (None, Some(_)) => {
                let out = &waiting.mark;
                let at = if self.mark.gap {
                    out.took_at_ms.or(out.signed_out_at_ms)
                } else {
                    out.signed_out_at_ms
                };
                self.mark.took_at_ms > at
            }
            (None, None) => true,
        }
    }
}

/// An account's `mcp-logins.json`: the block of logins a store that went left
/// behind, and what ended sessions handed back.
#[derive(Debug, Clone, PartialEq)]
struct Parked {
    /// The file without its handed-back part; `Null` for an absent file, or one
    /// that holds no JSON, which nothing can restore from.
    block: Value,
    handed: BTreeMap<String, Outcome>,
}

impl Parked {
    fn read(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Self::of(
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::of(Value::Null)),
            Err(e) => Err(e).with_context(|| format!("failed to read {}", path.display())),
        }
    }

    fn of(mut file: Value) -> Self {
        let marks = file
            .as_object_mut()
            .and_then(|obj| obj.remove(HANDED_BACK_KEY))
            .and_then(|marks| serde_json::from_value::<BTreeMap<String, Mark>>(marks).ok())
            .unwrap_or_default();
        let mut handed = BTreeMap::new();
        for (server, mark) in marks {
            let signed_out = mark.signed_out_at_ms.is_some();
            let login = match file.get_mut(MCP_OAUTH_KEY) {
                Some(Value::Object(logins)) if !signed_out => logins.remove(&server),
                _ => None,
            };
            if login.is_some() || signed_out {
                handed.insert(server, Outcome { login, mark });
            }
        }
        if !handed.is_empty()
            && let Some(obj) = file.as_object_mut()
            && obj.get(MCP_OAUTH_KEY) == Some(&Value::Object(Map::new()))
        {
            obj.remove(MCP_OAUTH_KEY);
        }
        Self {
            block: file,
            handed,
        }
    }

    fn to_value(&self) -> Value {
        if self.handed.is_empty() {
            return self.block.clone();
        }
        let mut out = self.block.as_object().cloned().unwrap_or_default();
        let mut logins = logins_of(&self.block).cloned().unwrap_or_default();
        let mut marks = Map::new();
        for (server, outcome) in &self.handed {
            match &outcome.login {
                Some(login) => logins.insert(server.clone(), login.clone()),
                None => logins.remove(server),
            };
            marks.insert(
                server.clone(),
                serde_json::to_value(&outcome.mark).unwrap_or_default(),
            );
        }
        // An empty object would read as an account's whole block of logins.
        if logins.is_empty() {
            out.remove(MCP_OAUTH_KEY);
        } else {
            out.insert(MCP_OAUTH_KEY.to_string(), Value::Object(logins));
        }
        out.insert(HANDED_BACK_KEY.to_string(), Value::Object(marks));
        Value::Object(out)
    }

    /// What an account without a store holds: this file's logins, with what is
    /// handed back in its place, as a credential object.
    fn as_store(&self) -> Value {
        let logins = logins_of(&self.to_value()).cloned().unwrap_or_default();
        serde_json::json!({ MCP_OAUTH_KEY: logins })
    }

    /// Keep `new` for `server` where it `wins` over the outcome already waiting
    /// ([`Outcome::beats`]), else that one. Whichever stays answers for what
    /// both replaced.
    fn take(&mut self, server: &str, new: Outcome, wins: bool) {
        let kept = match self.handed.remove(server) {
            None => new,
            Some(waiting) => {
                let (mut kept, lost) = if wins { (new, waiting) } else { (waiting, new) };
                kept.mark.replaces.extend(lost.mark.replaces);
                kept.mark
                    .replaces
                    .extend(lost.login.as_ref().and_then(fingerprint));
                if let Some(fp) = kept.login.as_ref().and_then(fingerprint) {
                    kept.mark.replaces.remove(&fp);
                }
                kept
            }
        };
        self.handed.insert(server.to_string(), kept);
    }

    fn write(&self, path: &Path, _held: &StateLockHeld) -> Result<()> {
        let value = self.to_value();
        let empty = value.as_object().is_none_or(|obj| {
            obj.values()
                .all(|v| v.as_object().is_some_and(Map::is_empty))
        });
        if empty {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(e).with_context(|| format!("failed to remove {}", path.display()))
                }
                _ => Ok(()),
            };
        }
        let bytes = serde_json::to_vec_pretty(&value).context("failed to serialize the logins")?;
        crate::profile::atomic_write_600(path, bytes)
            .with_context(|| format!("failed to write {}", path.display()))
    }
}

/// One account's carrier store as it reads now.
struct AccountStore {
    account: ProfileName,
    key: String,
    value: Value,
}

fn read_stores() -> Vec<AccountStore> {
    crate::claude::mcp_carrier_store_paths()
        .into_iter()
        .filter_map(|path| {
            let value: Value = crate::profile::read_json_file(&path).ok()?;
            crate::claude::is_mcp_carrier_store(&value).then_some(AccountStore {
                account: crate::claude::store_account(&path)?,
                key: path_key(&path),
                value,
            })
        })
        .collect()
}

fn parked_path(account: &ProfileName) -> Result<PathBuf> {
    Ok(crate::profile::profile_dir(account)?.join(MCP_LOGINS_FILE))
}

fn logins_of(value: &Value) -> Option<&Map<String, Value>> {
    value.get(MCP_OAUTH_KEY)?.as_object()
}

/// Per server, the fingerprint of the usable login `value`, a credential object,
/// holds.
fn fingerprints(value: &Value) -> BTreeMap<String, String> {
    logins_of(value)
        .into_iter()
        .flatten()
        .filter_map(|(server, entry)| Some((server.clone(), fingerprint(entry)?)))
        .collect()
}

/// The usable login `value`, a credential object, holds for `server`.
fn login<'a>(value: &'a Value, server: &str) -> Option<&'a Value> {
    logins_of(value)?
        .get(server)
        .filter(|entry| token_entry_usable(entry))
}
