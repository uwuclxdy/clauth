//! The observer's view of a 0.20 home: the values `old-home.json` keeps and the
//! reader that takes the home folder and the time and returns them, opening
//! only the two rosters, each claude profile's config and the one cache 0.20
//! would take — never a login (only a stat of `credentials.json`).
use super::rules::{self, Config, Roster};
use crate::platform::{contents_settled, exists, resolve_missing};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
/// The names a file the observer opens may have wherever a link lands inside
/// the home.
#[rustfmt::skip]
const OPENABLE: [&str; 5] = ["profiles.toml", "codex-profiles.toml", "config.toml", "usage_cache.json", "third_party_cache.json"];
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OldHome {
    pub at: String,
    pub active: Option<String>,
    pub active_codex: Option<String>,
    pub unreadable: Vec<Unreadable>,
    pub profiles: Vec<OldProfile>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unreadable {
    pub file: String,
    pub why: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct OldProfile {
    pub name: String,
    pub id: Option<String>,
    pub harness: &'static str,
    /// `None` when the profile's `config.toml` could not be read.
    pub disabled: Option<bool>,
    pub plan: Option<String>,
    pub windows: Vec<OldWindow>,
    pub spend: Option<CapBlock>,
    pub extra_usage: Option<CapBlock>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OldWindow {
    pub label: String,
    pub used: f64,
    pub resets_at: Option<String>,
    pub read_at: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CapBlock {
    pub enabled: bool,
    pub percent: Option<f64>,
}
/// Reads `home` at `at_ms` (milliseconds since 1970) without writing to it or
/// opening a login; a roster that cannot be read is the one error.
pub fn read_home(home: &Path, at_ms: u64) -> Result<OldHome, String> {
    let resolved = resolve_missing(home)
        .map_err(|error| format!("cannot resolve the home folder: {error}"))?; // PLACEHOLDER(copy)
    let home = resolved.as_path();
    let claude = roster(home, "profiles.toml", false)?;
    let codex = roster(home, "codex-profiles.toml", true)?;
    for (roster, file) in [(&claude, "profiles.toml"), (&codex, "codex-profiles.toml")] {
        if roster.profiles.iter().any(|name| !is_folder_name(name)) {
            return Err(format!("{file}: a profile name is not a folder name")); // PLACEHOLDER(copy)
        }
    }
    let mut unreadable = Vec::new();
    let mut profiles = Vec::new();
    for name in &claude.profiles {
        profiles.push(claude_profile(home, name, at_ms, &mut unreadable));
    }
    for name in &codex.profiles {
        profiles.push(codex_profile(
            home,
            name,
            at_ms,
            &codex.ids,
            &mut unreadable,
        ));
    }
    Ok(OldHome {
        at: rules::ms_to_iso_z(at_ms),
        active: claude.active,
        active_codex: codex.active,
        unreadable,
        profiles,
    })
}
fn roster(home: &Path, file: &'static str, codex: bool) -> Result<Roster, String> {
    let place = openable(home, file).map_err(|why| format!("{file}: {why}"))?;
    let bytes = match contents_settled(&place) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Roster::default()),
        Err(_) => return Err(format!("{file}: cannot be read")), // PLACEHOLDER(copy)
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("{file}: not UTF-8"))?; // PLACEHOLDER(copy)
    rules::parse_roster(text, codex).map_err(|why| format!("{file}: {why}"))
}
fn is_folder_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}
fn fault(unreadable: &mut Vec<Unreadable>, file: &str, why: &str) {
    unreadable.push(Unreadable {
        file: file.to_string(),
        why: why.to_string(),
    });
}
/// Where `rel` under `home` lies with every link followed; refused outside
/// `home` or under a file name the observer does not read.
fn openable(home: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    let place = resolve_missing(&home.join(rel)).map_err(|_| "cannot be read")?; // PLACEHOLDER(copy)
    let named = place.file_name().and_then(|name| name.to_str());
    if !place.starts_with(home) {
        return Err("outside the home folder"); // PLACEHOLDER(copy)
    }
    if !named.is_some_and(|name| OPENABLE.contains(&name)) {
        return Err("not a file the observer reads"); // PLACEHOLDER(copy)
    }
    Ok(place)
}
fn read_bytes(home: &Path, rel: &str, unreadable: &mut Vec<Unreadable>) -> Option<Vec<u8>> {
    let place = openable(home, rel)
        .map_err(|why| fault(unreadable, rel, why))
        .ok()?;
    match contents_settled(&place) {
        Ok(Some(bytes)) => Some(bytes),
        Ok(None) => None,
        Err(_) => {
            fault(unreadable, rel, "cannot be read"); // PLACEHOLDER(copy)
            None
        }
    }
}
fn read_config(home: &Path, rel: &str, unreadable: &mut Vec<Unreadable>) -> Config {
    let Some(bytes) = read_bytes(home, rel, unreadable) else {
        return Config::default();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        fault(unreadable, rel, "not UTF-8"); // PLACEHOLDER(copy)
        return Config::default();
    };
    rules::parse_config(text).unwrap_or_else(|why| {
        fault(unreadable, rel, &why);
        Config::default()
    })
}
fn read_cache<T>(
    home: &Path,
    rel: &str,
    unreadable: &mut Vec<Unreadable>,
    parse: fn(&[u8]) -> Result<T, &'static str>,
) -> Option<T> {
    let bytes = read_bytes(home, rel, unreadable)?;
    match parse(&bytes) {
        Ok(cache) => Some(cache),
        Err(why) => {
            fault(unreadable, rel, why);
            None
        }
    }
}
fn claude_profile(
    home: &Path,
    name: &str,
    at_ms: u64,
    unreadable: &mut Vec<Unreadable>,
) -> OldProfile {
    let folder = format!("profiles/{name}");
    let faults = unreadable.len();
    let config = read_config(home, &format!("{folder}/config.toml"), unreadable);
    let disabled = (unreadable.len() == faults).then_some(config.disabled);
    let credentials = home.join(format!("{folder}/credentials.json"));
    let has_credentials = exists(&credentials);
    let third_party = rules::cache_is_third_party(&config, has_credentials);
    let mut plan = None;
    let mut windows = Vec::new();
    let mut spend = None;
    let mut extra_usage = None;
    if third_party {
        let rel = format!("{folder}/third_party_cache.json");
        if let Some(cache) = read_cache(home, &rel, unreadable, rules::parse_third_party_cache) {
            windows = rules::third_party_windows(&cache, at_ms);
        }
    } else {
        let rel = format!("{folder}/usage_cache.json");
        let cache = read_cache(home, &rel, unreadable, rules::parse_usage_cache);
        windows = cache
            .as_ref()
            .map_or_else(Vec::new, |cache| rules::usage_windows(cache, at_ms));
        // 0.20's `maintained_plan`: an endpoint with no `credentials.json` keeps no cached plan.
        let kept = config.base_url.is_none() || has_credentials;
        plan = rules::claude_plan(cache.as_ref()).filter(|_| kept);
        (spend, extra_usage) = rules::cap_blocks(cache.as_ref());
    }
    OldProfile {
        name: name.to_string(),
        id: config.id,
        harness: "claude",
        disabled,
        plan,
        windows,
        spend,
        extra_usage,
    }
}
fn codex_profile(
    home: &Path,
    name: &str,
    at_ms: u64,
    ids: &BTreeMap<String, String>,
    unreadable: &mut Vec<Unreadable>,
) -> OldProfile {
    let rel = format!("profiles/{name}/usage_cache.json");
    let cache = read_cache(home, &rel, unreadable, rules::parse_usage_cache);
    let windows = cache
        .as_ref()
        .map_or_else(Vec::new, |c| rules::usage_windows(c, at_ms));
    OldProfile {
        name: name.to_string(),
        id: ids.get(name).cloned(),
        harness: "codex",
        disabled: Some(false),
        plan: rules::codex_plan(cache.as_ref()),
        windows,
        ..OldProfile::default()
    }
}
