//! Usage a Claude Code session read off its own replies: the third usage
//! source beside `/usage` and the usage probe.
//!
//! Every `/v1/messages` reply carries the `anthropic-ratelimit-unified-*`
//! headers, and Claude Code hands their 5h and 7d figures to its status line
//! as `rate_limits`. `clauth statusline` ([`crate::statusline`]) spools each
//! reading as one file in its profile's [`SPOOL_DIR`], dated by the reply that
//! carried it. The usage lease holder drains the spool every tick and lands
//! each reading through the landing the usage probe uses, which folds it into
//! the last body with [`land_on`]: the poll's status, 429 streak and cadence
//! stay as they were.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use super::fetch::{
    LABEL_5H, LABEL_7D, UsageInfo, UsageWindow, epoch_secs_to_iso, iso_to_epoch_secs,
};
use crate::profile::ProfileName;

/// `~/.clauth/profiles/<name>/<SPOOL_DIR>/`, one file per reading.
pub(crate) const SPOOL_DIR: &str = "statusline-spool";

/// The only spool shape read; a file of any other is dropped.
const SCHEMA: u64 = 1;

/// Two resets this close name the same window (header resets are whole
/// seconds, `/usage` resets carry a fraction).
const SAME_WINDOW_SECS: i64 = 600;

/// A spool file is a couple of hundred bytes; anything far larger is not one.
const MAX_FILE_BYTES: u64 = 4 * 1024;

/// The most readings one profile's spool holds while nothing drains it (no
/// daemon or TUI holds the usage lease); later readings wait for room.
const SPOOL_CAP: usize = 256;

/// One window a status line input reported.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub(crate) struct Reading {
    /// 0-100.
    pub(crate) used_percentage: f64,
    /// Epoch seconds.
    pub(crate) resets_at: i64,
}

impl Reading {
    /// A finite, non-negative figure with a positive reset, else `None`.
    pub(crate) fn new(used_percentage: f64, resets_at: f64) -> Option<Self> {
        let valid = used_percentage.is_finite()
            && used_percentage >= 0.0
            && resets_at.is_finite()
            && resets_at > 0.0;
        // `as` saturates on a float past i64's range; the check above has
        // already refused NaN and the infinities.
        let resets_at = resets_at.floor() as i64;
        valid.then_some(Self {
            used_percentage,
            resets_at,
        })
    }

    fn is_valid(&self) -> bool {
        self.used_percentage.is_finite() && self.used_percentage >= 0.0 && self.resets_at > 0
    }
}

/// One spooled reading: the figures one reply carried and when it arrived.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub(crate) struct Spooled {
    schema: u64,
    #[serde(default, rename = "5h", skip_serializing_if = "Option::is_none")]
    pub(crate) five_hour: Option<Reading>,
    #[serde(default, rename = "7d", skip_serializing_if = "Option::is_none")]
    pub(crate) seven_day: Option<Reading>,
    /// When the reply carrying the figures arrived, epoch ms: never when a
    /// status line repainted it, since an idle session repaints its last
    /// reply's figures for as long as it stays open.
    pub(crate) seen_at_ms: u64,
}

impl Spooled {
    /// A reading of at least one window, else `None`.
    pub(crate) fn new(
        five_hour: Option<Reading>,
        seven_day: Option<Reading>,
        seen_at_ms: u64,
    ) -> Option<Self> {
        (five_hour.is_some() || seven_day.is_some()).then_some(Self {
            schema: SCHEMA,
            five_hour,
            seven_day,
            seen_at_ms,
        })
    }
}

/// `name`'s spool dir, when the home resolves.
pub(crate) fn spool_dir(name: &ProfileName) -> Option<PathBuf> {
    crate::profile::profile_dir(name)
        .ok()
        .map(|d| d.join(SPOOL_DIR))
}

/// A reading's file, named by its reply time so the spool lists oldest first
/// and every repaint of one reply is one file.
fn spool_file_name(seen_at_ms: u64) -> String {
    format!("{seen_at_ms:020}.json")
}

/// Whether a spool-dir entry is a reading slot: a `.json` file with no leading
/// dot. That is the one name [`spooled`] lists and [`SPOOL_CAP`] counts, so a
/// write's dot-prefixed temp sibling or any other name takes no room; a
/// non-parsing `.json` still holds its slot until a drain removes it.
fn is_spool_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.starts_with('.'))
}

/// Spool `reading` for `name` (dir 0o700, file 0o600, atomic). A repaint of a
/// reply already spooled with the same figures writes nothing, and a full
/// spool takes no new reading.
pub(crate) fn spool(name: &ProfileName, reading: &Spooled) -> std::io::Result<()> {
    let Some(dir) = spool_dir(name) else {
        return Ok(());
    };
    let path = dir.join(spool_file_name(reading.seen_at_ms));
    let bytes = serde_json::to_vec(reading).map_err(std::io::Error::other)?;
    match std::fs::read(&path) {
        Ok(existing) if existing == bytes => return Ok(()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let held = match std::fs::read_dir(&dir) {
                Ok(entries) => entries
                    .flatten()
                    .filter(|entry| is_spool_file(&entry.path()))
                    .count(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
                Err(e) => return Err(e),
            };
            if held >= SPOOL_CAP {
                return Ok(());
            }
        }
        Err(e) => return Err(e),
    }
    crate::profile::mkdir_700(&dir)?;
    crate::profile::atomic_write_600(&path, bytes)
}

/// `name`'s spool files, oldest reply first, each with its reading or `None`
/// for a file that is not one. A write's temp sibling is never listed.
pub(crate) fn spooled(name: &ProfileName) -> Vec<(PathBuf, Option<Spooled>)> {
    let Some(dir) = spool_dir(name) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_spool_file(path))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let reading = read_spooled(&path);
            (path, reading)
        })
        .collect()
}

fn read_spooled(path: &Path) -> Option<Spooled> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let spooled: Spooled = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (spooled.schema == SCHEMA).then_some(spooled)
}

/// Drop `name`'s undrained readings: the credential they were read under is
/// gone. Called from the OAuth half's disk forget and from the `/profile`
/// re-anchor's drain.
pub(crate) fn drop_spool(name: &ProfileName) {
    let Some(dir) = spool_dir(name) else {
        return;
    };
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            crate::logline::logline!(
                "clauth: {name}: could not drop its status line readings: {e}"
            );
        }
    }
}

/// Fold one reading into a stored window. Whether the reading is evidence
/// about the window: a figure on a window still running at `now` that is the
/// stored one or a later one. Inside one window the higher figure wins, since
/// usage never goes down inside a window.
fn fold_window(slot: &mut Option<UsageWindow>, reading: &Reading, now: i64) -> bool {
    if !reading.is_valid() || reading.resets_at <= now {
        return false;
    }
    let stored_reset = slot
        .as_ref()
        .and_then(|w| w.resets_at.as_deref())
        .and_then(iso_to_epoch_secs);
    match (slot.as_mut(), stored_reset) {
        (Some(window), Some(reset)) if (reading.resets_at - reset).abs() <= SAME_WINDOW_SECS => {
            if reading.used_percentage > window.utilization {
                window.utilization = reading.used_percentage;
            }
            true
        }
        (_, Some(reset)) if reading.resets_at < reset - SAME_WINDOW_SECS => false,
        _ => {
            *slot = Some(UsageWindow {
                utilization: reading.used_percentage,
                resets_at: Some(epoch_secs_to_iso(reading.resets_at)),
            });
            true
        }
    }
}

/// The body `reading` lands over `prev`, or `None` when it changes nothing.
/// Only the 5h and 7d windows move, each only when the reading is newer than
/// that window's own read ([`UsageInfo::window_read_at`]) and carries a
/// figure on a running window; a window it lands on is dated by the reading.
/// Everything else, `fetched_at` included, is the last body's. A plan marked
/// as having no 5h limit keeps its 5h window empty.
pub(crate) fn land_on(prev: Option<&UsageInfo>, reading: &Spooled, now: i64) -> Option<UsageInfo> {
    let mut info = prev.cloned().unwrap_or_default();
    let seen = reading.seen_at_ms;
    let newer =
        |info: &UsageInfo, label: &str| info.window_read_at(label).is_none_or(|at| at < seen);
    let seven_read = if let Some(seven) = &reading.seven_day
        && newer(&info, LABEL_7D)
        && fold_window(&mut info.seven_day, seven, now)
    {
        info.seven_day_read_at = Some(seen);
        true
    } else {
        false
    };
    let five_read = if !info.no_five_hour_limit
        && let Some(five) = &reading.five_hour
        && newer(&info, LABEL_5H)
        && fold_window(&mut info.five_hour, five, now)
    {
        info.five_hour_read_at = Some(seen);
        true
    } else {
        false
    };
    (seven_read || five_read).then_some(info)
}

/// The figures each profile's "observed usage moved" line last reported.
static REPORTED: LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    LazyLock::new(Mutex::default);

/// Whether `figures` is new for `name` since its last report, recording it.
/// A leaf lock.
pub(crate) fn first_report(name: &str, figures: &str) -> bool {
    let Ok(mut reported) = REPORTED.lock() else {
        return true;
    };
    if reported.get(name).is_some_and(|last| last == figures) {
        return false;
    }
    reported.insert(name.to_owned(), figures.to_owned());
    true
}

/// A body's 5h and 7d figures for a log line, e.g. `5h - / 7d 91%`.
pub(crate) fn figures(info: Option<&UsageInfo>) -> String {
    let pct = |w: Option<&UsageWindow>| {
        w.map_or_else(|| "-".to_owned(), |w| format!("{}%", w.utilization))
    };
    format!(
        "5h {} / 7d {}",
        pct(info.and_then(|i| i.five_hour.as_ref())),
        pct(info.and_then(|i| i.seven_day.as_ref()))
    )
}

#[cfg(test)]
#[path = "../../tests/inline/observed.rs"]
mod tests;
