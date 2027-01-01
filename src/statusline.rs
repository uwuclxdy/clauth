//! `clauth statusline [-- <command>…]`: spool the usage Claude Code hands its
//! status line, then hand the same input to the status line you already use.
//!
//! Claude Code reads the `anthropic-ratelimit-unified-*` headers off every
//! reply and passes their 5h and 7d figures to the status line command as
//! `rate_limits` (`used_percentage` 0-100, `resets_at` epoch seconds). No hook
//! event carries them, so the status line is the one place a session hands
//! them out. Set it as the status line, in front of your own:
//!
//! ```json
//! "statusLine": { "type": "command", "command": "clauth statusline -- ccstatusline --flag" }
//! ```
//!
//! Each render spools the reading for the session's profile
//! ([`crate::usage::observed`]); the usage lease holder lands it. With no `--`
//! command it prints nothing.
//!
//! In a `clauth start` session the profile is the one whose runtime tree the
//! session's `CLAUDE_CONFIG_DIR` names exactly and whose own stored login the
//! tree's `.credentials.json` still carries. A tree the swap executor has moved
//! to another account is not the owner's any more, and spools nothing.
//!
//! A plain `claude` runs on the global login, which a switch replaces under it,
//! so its dir names no account. Spooling requires a readable session
//! environment with no login override or scrubbed config dir, and agreement
//! between the login file, its date and the stored weekly resets
//! ([`global_owner`]). A session on any other config dir is never spooled.
//!
//! The input carries the figures of the session's LAST reply but not when that
//! reply came, and Claude Code repaints the status line for as long as the
//! session is open: an idle session shows day-old figures on every repaint. So
//! each reading is dated by the session's last assistant entry in its
//! transcript (`transcript_path`), and a reading that cannot be dated is
//! dropped. That date is a lower bound (a subagent may have replied since), so
//! a reading is never taken for newer than it is.
//!
//! Spooling is best effort and silent: the status line renders either way,
//! the wrapped command gets the whole input, and its output and exit code pass
//! through unchanged.

use std::ffi::OsStr;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::profile::ProfileName;
use crate::usage::observed::{self, Reading, Spooled};

/// A status line input is a few kilobytes; parse no more than this.
const INPUT_CAP: u64 = 1 << 20;

/// How much of the transcript's end each look for the last reply reads. An
/// assistant entry can run to hundreds of kilobytes, so a larger read follows
/// when the first finds none.
const TRANSCRIPT_TAILS: [u64; 2] = [256 * 1024, 4 * 1024 * 1024];

/// How far a reading's 7d reset may sit from an account's stored one and still
/// name that account.
const RESET_MATCH_SECS: u64 = 60;

/// How long after a global login change a reply may still be from an
/// in-flight request on the previous account.
const LOGIN_SETTLE_SECS: i64 = 60;

/// What puts a session on a login other than the global one.
const OWN_LOGIN_ENVS: [&str; 8] = [
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "CLAUDE_CODE_GATEWAY_TOKEN_FILE_DESCRIPTOR",
    "CLAUDE_BG_AUTH_SNAPSHOT_PATH",
];

#[derive(Debug, Default, Deserialize)]
struct Period {
    used_percentage: Option<f64>,
    resets_at: Option<f64>,
}

impl Period {
    fn reading(&self) -> Option<Reading> {
        Reading::new(self.used_percentage?, self.resets_at?)
    }
}

#[derive(Debug, Default, Deserialize)]
struct RateLimits {
    five_hour: Option<Period>,
    seven_day: Option<Period>,
}

#[derive(Debug, Default, Deserialize)]
struct StatusInput {
    transcript_path: Option<String>,
    rate_limits: Option<RateLimits>,
}

/// One transcript line, read only as far as its kind and time.
#[derive(Debug, Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
}

/// When the session's last assistant entry was written, in epoch seconds:
/// the latest reply whose rate-limit headers the status line can be showing.
/// `None` when the transcript is unreadable or holds no reply.
fn last_reply_secs(path: &Path) -> Option<i64> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    for cap in TRANSCRIPT_TAILS {
        let start = len.saturating_sub(cap);
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut tail = Vec::new();
        Read::by_ref(&mut file)
            .take(cap)
            .read_to_end(&mut tail)
            .ok()?;
        if let Some(secs) = last_reply_in(&tail, start > 0) {
            return Some(secs);
        }
        if start == 0 {
            break;
        }
    }
    None
}

/// The last assistant entry's time in a tail of JSONL. `partial` drops the
/// first line, which a read that began mid-file cuts.
fn last_reply_in(tail: &[u8], partial: bool) -> Option<i64> {
    let body = if partial {
        tail.get(tail.iter().position(|b| *b == b'\n')? + 1..)?
    } else {
        tail
    };
    let entry = body
        .rsplit(|b| *b == b'\n')
        .filter(|line| line.windows(11).any(|w| w == b"\"assistant\""))
        .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
        .find(|entry| entry.kind.as_deref() == Some("assistant"))?;
    crate::usage::iso_to_epoch_secs(entry.timestamp.as_deref()?)
}

#[expect(
    clippy::exit,
    reason = "the wrapped status line command's exit code is this command's, as its output is"
)]
pub(crate) fn run(command: &[String]) -> Result<()> {
    let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
    let status = relay(
        std::io::stdin().lock(),
        config_dir.as_deref(),
        on_own_login(config_dir.as_deref()),
        command,
    )?;
    if let Some(status) = status
        && !status.success()
    {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

/// Spool the reading `stdin` carries for its account ([`record`]), then
/// run `command` on the same input, every byte of it: clauth parses an input
/// of at most [`INPUT_CAP`] bytes and spools nothing off a longer one. `None`
/// with no command.
fn relay(
    mut stdin: impl Read,
    config_dir: Option<&OsStr>,
    own_login: bool,
    command: &[String],
) -> Result<Option<ExitStatus>> {
    let mut head = Vec::new();
    // An unreadable stdin still runs the wrapped command, on what was read.
    drop(
        Read::by_ref(&mut stdin)
            .take(INPUT_CAP + 1)
            .read_to_end(&mut head),
    );
    if u64::try_from(head.len()).is_ok_and(|len| len <= INPUT_CAP) {
        record(&head, config_dir, own_login, crate::usage::now_epoch_secs);
    }
    let Some((program, args)) = command.split_first() else {
        return Ok(None);
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run the status line command {program:?}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        // A command that exits without reading its input is not an error.
        drop(
            pipe.write_all(&head)
                .and_then(|()| std::io::copy(&mut stdin, &mut pipe)),
        );
    }
    Ok(Some(child.wait()?))
}

/// Spool the input's `rate_limits` for the profile whose runtime tree
/// `config_dir` is or, on the global login, the active one ([`global_owner`]).
/// Silent.
fn record(input: &[u8], config_dir: Option<&OsStr>, own_login: bool, now: impl FnOnce() -> i64) {
    let config_dir = config_dir.filter(|d| !d.is_empty()).map(Path::new);
    let tree = config_dir.and_then(tree_owner);
    if tree.is_none() && (own_login || !is_global(config_dir)) {
        return;
    }
    let Ok(parsed) = serde_json::from_slice::<StatusInput>(input) else {
        return;
    };
    let Some(limits) = &parsed.rate_limits else {
        return;
    };
    let five_hour = limits.five_hour.as_ref().and_then(Period::reading);
    let seven_day = limits.seven_day.as_ref().and_then(Period::reading);
    // A clock that put the transcript ahead of this process reads as now.
    let Some(seen_at_ms) = parsed
        .transcript_path
        .as_deref()
        .and_then(|p| last_reply_secs(Path::new(p)))
        .map(|secs| secs.min(now()))
        .and_then(|secs| u64::try_from(secs).ok())
        .and_then(|secs| secs.checked_mul(1000))
    else {
        return;
    };
    let Some(profile) = tree.or_else(|| {
        let seen_at = i64::try_from(seen_at_ms / 1000).ok()?;
        global_owner(seven_day.as_ref()?.resets_at, seen_at)
    }) else {
        return;
    };
    let Some(reading) = Spooled::new(five_hour, seven_day, seen_at_ms) else {
        return;
    };
    if let Err(e) = observed::spool(&profile, &reading) {
        crate::logline::to_logfile(format_args!(
            "clauth statusline: could not spool the usage reading for {profile}: {e}"
        ));
    }
}

/// Whether a session on `config_dir` reads the global `~/.claude`.
fn is_global(config_dir: Option<&Path>) -> bool {
    let Some(dir) = config_dir else {
        return true;
    };
    let Ok(global) = crate::profile::claude_dir() else {
        return false;
    };
    match (
        crate::canonical::identity(dir),
        crate::canonical::identity(global),
    ) {
        (Ok(dir), Ok(global)) => dir == global,
        _ => false,
    }
}

/// Whether the environment prevents attributing a plain session to the global
/// login. Claude Code may scrub auth and config-dir variables before spawning
/// the tap, so require a readable environment from the session process too.
fn on_own_login(config_dir: Option<&OsStr>) -> bool {
    if OWN_LOGIN_ENVS
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
    {
        return true;
    }
    std::env::var_os("CLAUDE_PID")
        .and_then(|pid| pid.to_str()?.parse().ok())
        .and_then(crate::runtime::process_environ)
        .is_none_or(|env| sets_own_login(&env, config_dir))
}

fn sets_own_login(environ: &[u8], config_dir: Option<&OsStr>) -> bool {
    OWN_LOGIN_ENVS
        .iter()
        .any(|key| crate::runtime::environ_sets(environ, key))
        || (config_dir.is_none_or(OsStr::is_empty)
            && crate::runtime::environ_sets(environ, "CLAUDE_CONFIG_DIR"))
}

/// Attribute a global reading when the live login matches the active account,
/// its date precedes the reply by at least [`LOGIN_SETTLE_SECS`] whole seconds,
/// and the reading's 7d reset matches only the active account's stored reset
/// within [`RESET_MATCH_SECS`]. Missing resets cannot resolve collisions.
/// A large clock step or a request that stays in flight across a switch for
/// longer than the margin can still misdate a reading. macOS uses the Keychain.
fn global_owner(week_reset: i64, seen_at: i64) -> Option<ProfileName> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let state = crate::profile::load_app_state().ok()?;
    let active = state.active_profile.as_ref()?;
    let login = crate::profile::claude_dir().ok()?.join(".credentials.json");
    // Read the login first so the date check can see a subsequent write or
    // publication, including when a rename leaves the staged mtime in place.
    if !store_names(&login, active) || seen_at.checked_sub(written_at(&login)?)? < LOGIN_SETTLE_SECS
    {
        return None;
    }
    let resets_then = |name: &ProfileName| {
        crate::profile_cache::load_profile_cache::<crate::usage::UsageInfo>(
            name,
            crate::profile_cache::USAGE_CACHE_FILE,
        )
        .and_then(|info| crate::usage::iso_to_epoch_secs(info.seven_day?.resets_at.as_deref()?))
        .is_some_and(|at| at.abs_diff(week_reset) <= RESET_MATCH_SECS)
    };
    let shared = || state.profiles.iter().any(|n| n != active && resets_then(n));
    (resets_then(active) && !shared()).then(|| active.clone())
}

/// The latest write or metadata change of the live entry and its target, in
/// epoch seconds. A staged rename can preserve both mtimes, while Unix ctime
/// dates the moved inode.
fn written_at(path: &Path) -> Option<i64> {
    let link = std::fs::symlink_metadata(path).ok()?;
    let target = std::fs::metadata(path).ok()?;
    let mtime = link.modified().ok()?.max(target.modified().ok()?);
    let since = mtime.duration_since(std::time::UNIX_EPOCH).ok()?;
    let secs = i64::try_from(since.as_secs()).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Some(secs.max(link.ctime()).max(target.ctime()))
    }
    #[cfg(not(unix))]
    {
        Some(secs)
    }
}

/// The claude profile whose `clauth start` runtime tree `config_dir` is,
/// either flavor: the dir, resolved, sits exactly at
/// `~/.clauth/profiles/<name>/runtime*`, resolved, `<name>` is on the claude
/// roster, and the session's credentials still name that profile. Any other
/// dir, one nested inside a tree included, has no owner, and neither has a
/// tree the swap executor has moved to another account.
fn tree_owner(config_dir: &Path) -> Option<ProfileName> {
    let dir = crate::canonical::identity(config_dir).ok()?;
    let root =
        crate::canonical::identity(crate::profile::clauth_dir().ok()?.join("profiles")).ok()?;
    if !crate::runtime::is_clauth_runtime_path(&dir) {
        return None;
    }
    let profile_dir = dir.parent()?;
    if profile_dir.parent()? != root {
        return None;
    }
    let raw = profile_dir.file_name()?.to_str()?;
    if crate::actions::validate_name_chars(raw).ok()? != raw {
        return None;
    }
    let name = ProfileName::from(raw);
    if !crate::profile::is_configured(&name).ok()? {
        return None;
    }
    credentials_name_the_owner(&dir, profile_dir, &name).then_some(name)
}

/// Whether the session's credentials still belong to the tree's owner: the
/// tree's `.credentials.json`, followed, must carry the login the owner
/// stores — its refresh token, or the access token a switch would install for
/// a split profile. The swap executor moves a live session to another
/// account by repointing that file at the other account's store, leaving the
/// tree under its launch profile's dir; on Windows, where `create_symlink`
/// falls back to a copy, the same move leaves that store as a plain file.
/// Either way the file names another account and the reading cannot be
/// attributed: it fails closed, as a reading with no exact owner does. A link
/// resolving nowhere, an unreadable or unparseable file, and a login no
/// profile stores name no account either. A tree holding no file is the
/// api-key and copy-host shape, which spools as before.
fn credentials_name_the_owner(tree: &Path, profile_dir: &Path, owner: &ProfileName) -> bool {
    let link = tree.join(".credentials.json");
    let meta = match std::fs::symlink_metadata(&link) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    // The structural half: a link out of the owner's own profile dir points
    // at another account's store whatever bytes it holds.
    if meta.file_type().is_symlink()
        && !crate::canonical::identity(&link)
            .is_ok_and(|target| target.parent() == Some(profile_dir))
    {
        return false;
    }
    store_names(&link, owner)
}

/// Whether the login in the credentials file `file` is the one `owner` stores.
fn store_names(file: &Path, owner: &ProfileName) -> bool {
    let Ok(Some(bytes)) =
        crate::runtime::read_regular_capped(file, crate::runtime::CREDENTIALS_READ_CAP)
    else {
        return false;
    };
    let Ok(creds) = serde_json::from_slice::<crate::profile::ClaudeCredentials>(&bytes) else {
        return false;
    };
    let Ok(profile) = crate::profile::read_profile(owner) else {
        return false;
    };
    crate::which::credentials_name_profile(&creds, &profile)
}

#[cfg(test)]
#[path = "../tests/inline/statusline.rs"]
mod tests;
