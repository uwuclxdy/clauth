//! A made-up home directory as clauth 0.20.0 and Claude Code leave it: 60
//! profiles under `~/.clauth`, 7,000 chats under `~/.claude/projects`, 60 live
//! sessions with their run folders, usage caches, a token ledger, and a manifest
//! beside the tree that says what a reader should find there. The same seed and
//! anchor give the same bytes; nothing here reads a clock or the OS's entropy.
//!
//! Test support first: [`write_home`] takes every count as a parameter, so a
//! 200-chat home costs a second and the default one about half a minute.

mod fsx;
mod rng;
mod timefmt;

mod clauth_state;
mod transcripts;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

/// The anchor every timestamp hangs off when the caller names none:
/// 2026-01-01T00:00:00Z. A fixed instant keeps two seed-identical runs
/// byte-identical; a caller that wants a "fresh" home passes its own clock.
pub const DEFAULT_NOW_MS: u64 = 1_767_225_600_000;

/// Linux's `PID_MAX_LIMIT` (2^22): no process id at or above it can exist on
/// any Linux box, whatever `pid_max` is set to, so the made-up sessions' pids
/// never name a live process.
pub const PID_CEILING: u32 = 1 << 22;

/// Every count the home is built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub seed: u64,
    /// The instant the home is "now" at, in epoch ms.
    pub now_ms: u64,
    /// Claude Code profiles in `profiles.toml` (logins and api keys).
    pub profiles: usize,
    /// Codex profiles in `codex-profiles.toml`.
    pub codex_profiles: usize,
    /// Top-level chats (transcripts directly under a project dir).
    pub chats: usize,
    /// Project folders under `.claude/projects`.
    pub projects: usize,
    /// Rows in the live-session registry.
    pub sessions: usize,
    /// Per cent of chats with subagent transcripts under `<sid>/subagents/`.
    pub subagent_pct: u8,
    /// Total transcript bytes, every file included.
    pub bytes: u64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            seed: 1,
            now_ms: DEFAULT_NOW_MS,
            profiles: 56,
            codex_profiles: 4,
            chats: 7_000,
            projects: 300,
            sessions: 60,
            subagent_pct: 5,
            bytes: 2_200_000_000,
        }
    }
}

/// Why a home was not written.
#[derive(Debug)]
pub enum Error {
    /// The target is refused before anything is written.
    Refused(String),
    Io(PathBuf, std::io::Error),
    Json(serde_json::Error),
    Toml(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // PLACEHOLDER(copy)
        match self {
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::Io(path, e) => write!(f, "{}: {e}", path.display()),
            Self::Json(e) => write!(f, "json: {e}"),
            Self::Toml(e) => write!(f, "toml: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// Write the home into `target` (made when absent) and the manifest to
/// `manifest`. Both paths are refused when, after links are resolved, they are
/// the real home, one of `.clauth`, `.claude`, `.codex` in it, or inside one;
/// `target` is also refused when it is `/` or holds anything. Any other folder
/// below the real home is allowed.
///
/// # Errors
/// [`Error::Refused`] for a bad target, [`Error::Io`] for a write that failed
/// (the tree is left as far as it got), [`Error::Json`] for a manifest that
/// would not serialize.
pub fn write_home(target: &Path, manifest: &Path, params: &Params) -> Result<(), Error> {
    refuse_at_home(target)?;
    refuse_at_home(manifest)?;
    refuse_non_empty(target)?;
    let plan = Plan::new(params, &resolve(target));
    for dir in [
        plan.root.join(".clauth").join("profiles"),
        plan.root.join(".clauth").join("live_sessions"),
        plan.root.join(".claude").join("sessions"),
    ] {
        fsx::mkdir(&dir)?;
    }
    clauth_state::write_rosters(&plan)?;
    clauth_state::write_profiles(&plan)?;
    let sums = transcripts::write_chats(&plan)?;
    clauth_state::write_sessions(&plan, &sums)?;
    clauth_state::write_claude_home(&plan, &sums)?;
    let manifest_bytes = write_manifest(manifest, &plan, &sums)?;
    // PLACEHOLDER(copy)
    eprintln!(
        "rig home: {} chats ({} listed), {} rows, {} transcript bytes, manifest {} ({} bytes)",
        plan.chats.len(),
        sums.listed,
        sums.rows,
        sums.bytes,
        manifest.display(),
        manifest_bytes
    );
    Ok(())
}

/// The manifest file's size in bytes.
fn write_manifest(path: &Path, plan: &Plan, sums: &transcripts::Sums) -> Result<u64, Error> {
    let body = manifest(plan, sums);
    let text = serde_json::to_string_pretty(&body).map_err(Error::Json)?;
    fsx::write_err(path, &text, plan.params.now_ms)?;
    Ok(u64::try_from(text.len()).unwrap_or(u64::MAX))
}

/// The login folders inside a real home: the made-up home is never written
/// into one, nor into the real home itself.
const LOGIN_FOLDERS: [&str; 3] = [".clauth", ".claude", ".codex"];

/// The real home with links resolved; refused when `HOME` names none.
fn real_home() -> Result<PathBuf, Error> {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        // PLACEHOLDER(copy)
        return Err(Error::Refused("HOME is not set or empty".to_string()));
    };
    Ok(resolve(Path::new(&home)))
}

/// Split `path` into the root it starts from and the components after it,
/// with `.` dropped and `..` kept.
fn split_components(path: &Path) -> (PathBuf, VecDeque<OsString>) {
    let mut root = PathBuf::new();
    let mut parts = VecDeque::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => root.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => parts.push_back(OsString::from("..")),
            Component::Normal(name) => parts.push_back(name.to_os_string()),
        }
    }
    (root, parts)
}

/// Resolve every link in `path`, whether or not the link's target exists, and
/// apply `.` and `..` after the links before them, the way the kernel does.
fn resolve(path: &Path) -> PathBuf {
    let (root, mut parts) = split_components(path);
    let mut base = if path.is_absolute() {
        root
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    };
    let mut hops = 0u8;
    while let Some(part) = parts.pop_front() {
        if part == ".." {
            base.pop();
            continue;
        }
        let next = base.join(&part);
        let is_link =
            std::fs::symlink_metadata(&next).is_ok_and(|meta| meta.file_type().is_symlink());
        if is_link
            && hops < 40
            && let Ok(link) = std::fs::read_link(&next)
        {
            hops += 1;
            let (link_root, link_parts) = split_components(&link);
            if link.is_absolute() {
                base = link_root;
            }
            for piece in link_parts.into_iter().rev() {
                parts.push_front(piece);
            }
            continue;
        }
        base = next;
    }
    base
}

/// A path is refused when, after links are resolved, it is the real home, one
/// of the login folders in it (`.clauth`, `.claude`, `.codex`) or inside one.
/// Any other folder below the real home is allowed.
fn refuse_at_home(target: &Path) -> Result<(), Error> {
    let home = real_home()?;
    let here = resolve(target);
    if here == home {
        // PLACEHOLDER(copy)
        return Err(Error::Refused(format!(
            "{} is the real home",
            target.display()
        )));
    }
    for name in LOGIN_FOLDERS {
        let login = resolve(&home.join(name));
        if here == login || here.starts_with(&login) {
            // PLACEHOLDER(copy)
            return Err(Error::Refused(format!(
                "{} is the real home's {name} folder or inside it",
                target.display()
            )));
        }
    }
    Ok(())
}

/// A target is refused when, after links are resolved, it is `/` or holds
/// anything.
fn refuse_non_empty(target: &Path) -> Result<(), Error> {
    let here = resolve(target);
    if here == Path::new("/") {
        // PLACEHOLDER(copy)
        return Err(Error::Refused("/ is not a target".to_string()));
    }
    match std::fs::read_dir(&here) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                // PLACEHOLDER(copy)
                return Err(Error::Refused(format!(
                    "{} exists and is not empty",
                    target.display()
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(target.to_path_buf(), e)),
    }
}

/// The manifest: every profile, chat and session, and the sums a test compares
/// a reader's answer with.
fn manifest(plan: &Plan, sums: &transcripts::Sums) -> Value {
    let mut profiles: Vec<Value> = plan
        .profiles
        .iter()
        .map(|p| {
            let windows: Vec<Value> = p
                .windows
                .iter()
                .map(|w| window_json(w.label, w.pct, w.resets_ms))
                .collect();
            json!({
                "name": p.name,
                "id": p.id.as_deref(),
                "harness": "claude",
                "active": p.active,
                "disabled": p.disabled,
                "api_key": p.kind.is_api_key(),
                "signed_out": p.kind.is_signed_out(),
                "chain": p.chain,
                "has_live_session": plan.sessions.iter().any(|s| s.profile == p.index),
                "tier": p.kind.tier_label(),
                "windows": windows,
                "spend": p.spend.map(|b| json!({"enabled": b.enabled, "percent": b.percent})),
                "extra_usage": p
                    .extra_usage
                    .map(|b| json!({"enabled": b.enabled, "percent": b.utilization})),
                "cache": p.cache,
            })
        })
        .collect();
    let now = plan.params.now_ms;
    for (i, c) in plan.codex.iter().enumerate() {
        profiles.push(json!({
            "name": c.name,
            "id": Value::Null,
            "harness": "codex",
            "active": i == 0,
            "disabled": false,
            "api_key": false,
            "signed_out": false,
            "chain": Value::Null,
            "has_live_session": false,
            "tier": codex_plan(c.n),
            "cache": "codex",
            "windows": [
                window_json("5h", codex_pct(c.n), now + 3 * HOUR_MS),
                window_json("7d", 45.0, now + 3 * DAY_MS),
            ],
            "spend": Value::Null,
            "extra_usage": Value::Null,
        }));
    }
    let sessions: Vec<Value> = plan
        .sessions
        .iter()
        .map(|s| {
            json!({
                "sid": s.sid,
                "pid": s.launcher_pid,
                "claude_pid": s.claude_pid,
                "profile": plan.profiles[s.profile].name,
                "cwd": plan.projects[plan.chats[s.chat].project].path,
                "transcript_id": plan.chats[s.chat].id,
                "started_ms": s.started_ms,
            })
        })
        .collect();
    json!({
        "version": 1,
        "seed": plan.params.seed,
        "now_ms": plan.params.now_ms,
        "pid_ceiling": PID_CEILING,
        "profiles": profiles,
        "chats": sums.chat_entries,
        "sessions": sessions,
        "sums": {
            "files": sums.chat_entries.len(),
            "listed": sums.listed,
            "rows": sums.rows,
            "bytes": sums.bytes,
            "tokens_per_model": sums.per_model,
            "tokens_per_day": sums.per_day,
        },
    })
}

fn window_json(label: &str, pct: f64, resets_ms: u64) -> Value {
    json!({
        "label": label,
        "utilization_pct": pct,
        "resets_at": timefmt::iso_secs(resets_ms),
        "resets_ms": resets_ms,
    })
}

/// Everything the writers need, decided before the first byte is written.
pub(crate) struct Plan {
    params: Params,
    root: PathBuf,
    profiles: Vec<ProfileSpec>,
    codex: Vec<CodexSpec>,
    projects: Vec<ProjectSpec>,
    chats: Vec<ChatSpec>,
    sessions: Vec<SessionSpec>,
}

/// One codex profile and the draw that picks its plan and figures.
pub(crate) struct CodexSpec {
    pub(crate) name: String,
    pub(crate) n: usize,
}

pub(crate) fn codex_plan(n: usize) -> &'static str {
    ["plus", "pro", "team", "business"][n % 4]
}

pub(crate) fn codex_pct(n: usize) -> f64 {
    20.0 + f64::from(u32::try_from(n).unwrap_or(0))
}

impl Plan {
    fn new(params: &Params, root: &Path) -> Self {
        let base = rng::Rng::new(params.seed);
        let now = params.now_ms;
        let profiles = plan_profiles(base.derive(1), params, now);
        let codex = plan_codex(base.derive(5), params);
        let projects = plan_projects(base.derive(2), params);
        let chats = transcripts::plan_chats(base.derive(3), params, &profiles);
        let sessions = plan_sessions(base.derive(4), params, &chats, &profiles, now);
        Self {
            params: *params,
            root: root.to_path_buf(),
            profiles,
            codex,
            projects,
            chats,
            sessions,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

pub(crate) struct ProfileSpec {
    index: usize,
    name: String,
    /// The profile's `id` in `config.toml`: all profiles but the last two.
    id: Option<String>,
    kind: ProfileKind,
    disabled: bool,
    active: bool,
    /// Position in the fallback chain.
    chain: Option<usize>,
    /// `fresh`, `lapsed` (a window past its reset), `missing` or `torn`.
    cache: &'static str,
    windows: Vec<WindowSpec>,
    /// The `spend` and `extra_usage` blocks the usage cache carries; three
    /// fresh logins have both.
    spend: Option<SpendBlock>,
    extra_usage: Option<ExtraUsageBlock>,
    fetched_ms: u64,
}

/// The `spend` block a usage cache carries, and 0.20 publishes as `{enabled,
/// percent}`.
#[derive(Clone, Copy)]
pub(crate) struct SpendBlock {
    pub(crate) enabled: bool,
    pub(crate) used: f64,
    pub(crate) limit: f64,
    pub(crate) percent: f64,
}

/// The `extra_usage` block a usage cache carries, published as `{enabled,
/// percent}` from its `is_enabled` and `utilization`.
#[derive(Clone, Copy)]
pub(crate) struct ExtraUsageBlock {
    pub(crate) enabled: bool,
    pub(crate) used: f64,
    pub(crate) limit: f64,
    pub(crate) utilization: f64,
}

/// The cap blocks of the three profiles that carry them: one enabled, one
/// disabled, one spent.
const CAP_BLOCKS: [(SpendBlock, ExtraUsageBlock); 3] = [
    (
        SpendBlock {
            enabled: true,
            used: 21.25,
            limit: 50.0,
            percent: 42.5,
        },
        ExtraUsageBlock {
            enabled: true,
            used: 62.5,
            limit: 100.0,
            utilization: 62.5,
        },
    ),
    (
        SpendBlock {
            enabled: false,
            used: 3.75,
            limit: 30.0,
            percent: 12.5,
        },
        ExtraUsageBlock {
            enabled: false,
            used: 10.0,
            limit: 80.0,
            utilization: 12.5,
        },
    ),
    (
        SpendBlock {
            enabled: true,
            used: 40.0,
            limit: 40.0,
            percent: 100.0,
        },
        ExtraUsageBlock {
            enabled: true,
            used: 50.0,
            limit: 50.0,
            utilization: 100.0,
        },
    ),
];

#[derive(Clone, Copy)]
pub(crate) enum ProfileKind {
    Oauth {
        tier: &'static str,
        sub: &'static str,
    },
    ApiKey {
        provider: usize,
    },
    SignedOut,
}

impl ProfileKind {
    pub(crate) fn is_api_key(self) -> bool {
        matches!(self, Self::ApiKey { .. })
    }
    pub(crate) fn is_signed_out(self) -> bool {
        matches!(self, Self::SignedOut)
    }
    pub(crate) fn is_login(self) -> bool {
        matches!(self, Self::Oauth { .. })
    }
    fn tier_label(self) -> Option<&'static str> {
        match self {
            Self::Oauth { tier, .. } => Some(tier),
            Self::ApiKey { .. } | Self::SignedOut => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WindowSpec {
    pub(crate) label: &'static str,
    pub(crate) pct: f64,
    pub(crate) resets_ms: u64,
}

pub(crate) struct ProjectSpec {
    pub(crate) slug: String,
    pub(crate) path: String,
}

#[derive(Clone)]
pub(crate) struct ChatSpec {
    pub(crate) id: String,
    pub(crate) project: usize,
    pub(crate) bytes: u64,
    pub(crate) subagent_bytes: Vec<u64>,
    pub(crate) updated_ms: u64,
    pub(crate) entrypoint: &'static str,
    pub(crate) model: &'static str,
    pub(crate) profile: String,
    pub(crate) subagents: usize,
    pub(crate) shape: Shape,
}

/// The shapes a chat comes in; the first few chats of a home take one each.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Normal,
    /// Zero bytes: listed by its filename stem alone.
    Empty,
    /// The last line cut mid-JSON.
    Torn,
    /// One tool result over 1 MB.
    BigRow,
    /// A workflow journal, which no session lookup may name.
    Journal,
    /// A second copy of chat 5's stem in another project, older: the listing
    /// keeps the newest file per stem.
    Duplicate,
}

pub(crate) struct SessionSpec {
    pub(crate) sid: String,
    pub(crate) launcher_pid: u32,
    pub(crate) claude_pid: u32,
    pub(crate) profile: usize,
    pub(crate) chat: usize,
    pub(crate) started_ms: u64,
}

pub(crate) const TIERS: &[(&str, &str)] = &[
    ("Max", "max"),
    ("Pro", "pro"),
    ("Max", "max"),
    ("Ultra", "ultra"),
    ("Team", "team"),
];
pub(crate) const API_HOSTS: &[&str] = &[
    "http://127.0.0.1:18401",
    "http://127.0.0.1:18402",
    "http://127.0.0.1:18403",
];
pub(crate) const MODELS: &[&str] = &[
    "claude-opus-5-5",
    "claude-sonnet-4-5",
    "claude-haiku-5-5",
    "claude-opus-4-8[1m]",
    "claude-sonnet-4-5[1m]",
    "claude-opus-5-6",
];
pub(crate) const ENTRYPOINTS: &[&str] = &["sdk-cli", "sdk-cli", "sdk-cli", "cli", "cli", "sdk-py"];
pub(crate) const NAMES: &[&str] = &[
    "ember", "harbor", "cinder", "wren", "lattice", "marble", "thistle", "comet", "dune", "fable",
    "garnet", "hollow", "ivy", "juniper", "kelp", "lumen", "mosaic", "nectar", "onyx", "pebble",
    "quill", "ripple", "saffron", "tundra", "umber", "vellum", "willow", "xenon", "yarrow",
    "zephyr",
];
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;

/// Claude Code profiles: the first sixth api keys over three providers, then
/// one signed out, a chain of six logins (the second of them active), two
/// disabled logins, the rest logins. Every fourth login's windows have lapsed;
/// one cache is missing and one torn.
fn plan_profiles(mut rng: rng::Rng, params: &Params, now: u64) -> Vec<ProfileSpec> {
    let n = params.profiles;
    let api_keys = n / 6;
    let chain_len = 6.min(n.saturating_sub(api_keys + 1));
    let mut names: Vec<String> = Vec::with_capacity(n);
    let mut used = std::collections::HashSet::new();
    while names.len() < n {
        let name = format!("{}-{:02}", rng.pick(NAMES), rng.span(1, 100));
        if used.insert(name.clone()) {
            names.push(name);
        }
    }
    let mut caps_left = 3usize;
    (0..n)
        .map(|i| {
            let kind = match i {
                i if i < api_keys => ProfileKind::ApiKey {
                    provider: i % API_HOSTS.len(),
                },
                i if i == api_keys => ProfileKind::SignedOut,
                _ => {
                    let (tier, sub) = TIERS[rng.span(0, TIERS.len())];
                    ProfileKind::Oauth { tier, sub }
                }
            };
            let chain_start = api_keys + 1;
            let chain = (i >= chain_start && i < chain_start + chain_len).then(|| i - chain_start);
            let cache = match i {
                i if i == chain_start + chain_len => "missing",
                i if i == chain_start + chain_len + 1 => "torn",
                i if matches!(kind, ProfileKind::Oauth { .. }) && i % 4 == 3 => "lapsed",
                _ => "fresh",
            };
            let fetched_ms = now - rng.range(60_000, 3 * HOUR_MS);
            // A missing or torn cache reads as no cache, so 0.20 shows no windows.
            let windows = if matches!(cache, "missing" | "torn") {
                Vec::new()
            } else {
                windows_for(rng, kind, now, cache == "lapsed")
            };
            let id = if i + 2 >= n {
                None
            } else {
                Some(
                    rng::Rng::new(params.seed)
                        .derive(11)
                        .derive(u64::try_from(i).unwrap_or(u64::MAX))
                        .hex(32),
                )
            };
            let (spend, extra_usage) =
                if matches!(kind, ProfileKind::Oauth { .. }) && cache == "fresh" && caps_left > 0 {
                    let (spend, extra) = CAP_BLOCKS[3 - caps_left];
                    caps_left -= 1;
                    (Some(spend), Some(extra))
                } else {
                    (None, None)
                };
            ProfileSpec {
                index: i,
                name: names[i].clone(),
                id,
                kind,
                disabled: i == chain_start + chain_len + 2 || i == chain_start + chain_len + 3,
                active: i == chain_start + 1,
                chain,
                cache,
                windows,
                spend,
                extra_usage,
                fetched_ms,
            }
        })
        .collect()
}

/// A profile's windows: 5h and 7d (and on some logins a per-model `7d fable`
/// window), none for a signed-out login. A reset sits at least an hour from
/// `now` on either side, so a read seconds later judges it the same way.
fn windows_for(mut rng: rng::Rng, kind: ProfileKind, now: u64, lapsed: bool) -> Vec<WindowSpec> {
    if kind.is_signed_out() {
        return Vec::new();
    }
    let (five, seven) = if lapsed {
        (
            now - rng.range(HOUR_MS, 5 * HOUR_MS),
            now - rng.range(HOUR_MS, 2 * DAY_MS),
        )
    } else {
        (
            now + rng.range(HOUR_MS, 5 * HOUR_MS),
            now + rng.range(HOUR_MS, 7 * DAY_MS),
        )
    };
    let mut windows = vec![
        WindowSpec {
            label: "5h",
            pct: pct(&mut rng),
            resets_ms: five,
        },
        WindowSpec {
            label: "7d",
            pct: pct(&mut rng),
            resets_ms: seven,
        },
    ];
    if kind.is_login() && rng.chance(40) {
        windows.push(WindowSpec {
            label: "7d fable",
            pct: pct(&mut rng),
            resets_ms: seven,
        });
    }
    windows
}

fn pct(rng: &mut rng::Rng) -> f64 {
    f64::from(u32::try_from(rng.range(0, 10_000)).unwrap_or(0)) / 100.0
}

fn plan_codex(mut rng: rng::Rng, params: &Params) -> Vec<CodexSpec> {
    let mut specs: Vec<CodexSpec> = Vec::with_capacity(params.codex_profiles);
    let mut used = std::collections::HashSet::new();
    while specs.len() < params.codex_profiles {
        let name = format!("cx-{}-{:02}", rng.pick(NAMES), rng.span(1, 100));
        if used.insert(name.clone()) {
            let n = rng.span(1, 99);
            specs.push(CodexSpec { name, n });
        }
    }
    specs
}

fn plan_projects(mut rng: rng::Rng, params: &Params) -> Vec<ProjectSpec> {
    let mut seen = std::collections::HashSet::new();
    (0..params.projects)
        .map(|i| {
            let word = rng.pick(NAMES);
            let mut path = match i % 4 {
                0 => format!("/home/madeup/src/{word}"),
                1 => format!("/home/madeup/src/{word}-{i}"),
                2 => format!("/home/madeup/repos/{word}"),
                _ => format!("/home/madeup/work/{word}/svc-{i}"),
            };
            if !seen.insert(path.clone()) {
                path = format!("{path}-{i}");
                seen.insert(path.clone());
            }
            let slug: String = path
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            ProjectSpec { slug, path }
        })
        .collect()
}

/// One row per session: a launcher pid and a claude pid above [`PID_CEILING`],
/// the chat the session runs (one of the newest chats), and the login it
/// launched on.
fn plan_sessions(
    mut rng: rng::Rng,
    params: &Params,
    chats: &[ChatSpec],
    profiles: &[ProfileSpec],
    now: u64,
) -> Vec<SessionSpec> {
    let mut newest: Vec<usize> = (0..chats.len()).collect();
    newest.sort_by_key(|&i| (std::cmp::Reverse(chats[i].updated_ms), chats[i].id.clone()));
    newest.retain(|&i| matches!(chats[i].shape, Shape::Normal | Shape::Torn));
    let logins: Vec<usize> = profiles
        .iter()
        .filter(|p| p.kind.is_login())
        .map(|p| p.index)
        .collect();
    (0..params.sessions)
        .map(|i| {
            let launcher_pid =
                PID_CEILING + 10_000 + u32::try_from(rng.range(0, 900_000)).unwrap_or(0);
            let claude_pid =
                PID_CEILING + 1_000_000 + u32::try_from(rng.range(0, 900_000)).unwrap_or(0);
            let chat = newest.get(i % newest.len().max(1)).copied().unwrap_or(0);
            SessionSpec {
                sid: format!("{launcher_pid}-{}", rng.range(1, 40)),
                launcher_pid,
                claude_pid,
                profile: logins.get(i % logins.len().max(1)).copied().unwrap_or(0),
                chat,
                started_ms: now
                    .saturating_sub(rng.range(60_000, 6 * HOUR_MS))
                    .max(chats[chat].updated_ms),
            }
        })
        .collect()
}
