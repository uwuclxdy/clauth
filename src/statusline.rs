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
//! The profile is the one whose `clauth start` runtime tree the session's
//! `CLAUDE_CONFIG_DIR` names exactly and whose own stored login the tree's
//! `.credentials.json` still carries. A session on any other config dir, or on
//! none, is never spooled: nothing else proves which account its replies came
//! from, and a tree the swap executor has moved to another account is not the
//! tree's owner's either.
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
    let status = relay(
        std::io::stdin().lock(),
        std::env::var_os("CLAUDE_CONFIG_DIR").as_deref(),
        command,
    )?;
    if let Some(status) = status
        && !status.success()
    {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

/// Spool the reading `stdin` carries for the tree `config_dir` names, then
/// run `command` on the same input, every byte of it: clauth parses an input
/// of at most [`INPUT_CAP`] bytes and spools nothing off a longer one. `None`
/// with no command.
fn relay(
    mut stdin: impl Read,
    config_dir: Option<&OsStr>,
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
        record(&head, config_dir);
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
/// `config_dir` is. Silent.
fn record(input: &[u8], config_dir: Option<&OsStr>) {
    let Some(profile) = config_dir
        .filter(|d| !d.is_empty())
        .and_then(|d| tree_owner(Path::new(d)))
    else {
        return;
    };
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
        .map(|secs| secs.min(crate::usage::now_epoch_secs()))
        .and_then(|secs| u64::try_from(secs).ok())
        .and_then(|secs| secs.checked_mul(1000))
    else {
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
    let Ok(Some(bytes)) =
        crate::runtime::read_regular_capped(&link, crate::runtime::CREDENTIALS_READ_CAP)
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
