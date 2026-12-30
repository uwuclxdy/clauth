//! `~/.clauth` and the non-transcript parts of `~/.claude`, as clauth 0.20.0 and
//! Claude Code write them: the two rosters, each profile's `config.toml`,
//! credential store and usage caches, the live-session registry with its run
//! folders, Claude Code's per-pid session records, `.claude.json`,
//! `settings.json`, the prompt log and the token ledger. Every credential is an
//! obvious fake, and every key a commit scan refuses is assembled at run time.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Map, Value, json};
use toml::Value as TomlValue;

use crate::fsx::{self, cred_key};
use crate::rng::Rng;
use crate::timefmt;
use crate::transcripts::{Ledger, Sums};
use crate::{
    API_HOSTS, Error, NAMES, Plan, ProfileKind, ProfileSpec, SessionSpec, codex_pct, codex_plan,
};

const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;

pub(crate) fn write_rosters(plan: &Plan) -> Result<(), Error> {
    let clauth = plan.root.join(".clauth");
    let strings = |names: &[&str]| -> TomlValue {
        TomlValue::Array(
            names
                .iter()
                .map(|n| TomlValue::String((*n).to_string()))
                .collect(),
        )
    };
    let names: Vec<&str> = plan.profiles.iter().map(|p| p.name.as_str()).collect();
    let chain: Vec<&str> = plan
        .profiles
        .iter()
        .filter(|p| p.chain.is_some())
        .map(|p| p.name.as_str())
        .collect();
    let mut state = toml::Table::new();
    if let Some(active) = plan.profiles.iter().find(|p| p.active) {
        state.insert(
            "active_profile".into(),
            TomlValue::String(active.name.clone()),
        );
    }
    state.insert("profiles".into(), strings(&names));
    state.insert("fallback_chain".into(), strings(&chain));
    state.insert("wrap_off".into(), TomlValue::Boolean(false));
    state.insert("refresh_interval_ms".into(), TomlValue::Integer(90_000));
    state.insert("theme".into(), TomlValue::String("auto".into()));
    write_table(&clauth.join("profiles.toml"), &state, plan.params.now_ms)?;

    let codex_names: Vec<&str> = plan.codex.iter().map(|c| c.name.as_str()).collect();
    let mut codex = toml::Table::new();
    if let Some(first) = codex_names.first() {
        codex.insert(
            "active_profile".into(),
            TomlValue::String((*first).to_string()),
        );
    }
    codex.insert("profiles".into(), strings(&codex_names));
    codex.insert("fallback_chain".into(), TomlValue::Array(Vec::new()));
    codex.insert("wrap_off".into(), TomlValue::Boolean(false));
    let mut ids = toml::Table::new();
    for (i, name) in codex_names.iter().enumerate() {
        ids.insert(
            (*name).to_string(),
            TomlValue::String(format!("{i:08x}-0000-4000-8000-000000000000")),
        );
    }
    codex.insert("ids".into(), TomlValue::Table(ids));
    write_table(
        &clauth.join("codex-profiles.toml"),
        &codex,
        plan.params.now_ms,
    )
}

fn write_table(path: &Path, table: &toml::Table, mtime_ms: u64) -> Result<(), Error> {
    let text = toml::to_string(table).map_err(|e| Error::Toml(e.to_string()))?;
    fsx::write_err(path, text, mtime_ms)
}

pub(crate) fn write_profiles(plan: &Plan) -> Result<(), Error> {
    let base = Rng::new(plan.params.seed);
    for p in &plan.profiles {
        let dir = plan.root.join(".clauth").join("profiles").join(&p.name);
        fsx::mkdir(&dir)?;
        let mut rng = base
            .derive(7)
            .derive(u64::try_from(p.index).unwrap_or(u64::MAX));
        write_config(&dir, p, &mut rng, plan.params.now_ms)?;
        match p.kind {
            ProfileKind::ApiKey { .. } => write_third_party_cache(&dir, p)?,
            ProfileKind::SignedOut => write_credentials(&dir, None)?,
            ProfileKind::Oauth { .. } => {
                write_credentials(&dir, Some(p))?;
                write_usage_cache(&dir, p)?;
                write_history(&dir, p, &mut rng)?;
            }
        }
    }
    for (i, c) in plan.codex.iter().enumerate() {
        let dir = plan.root.join(".clauth").join("profiles").join(&c.name);
        fsx::mkdir(&dir)?;
        let mut rng = base.derive(8).derive(u64::try_from(i).unwrap_or(u64::MAX));
        write_codex(&dir, &mut rng, plan.params.now_ms, c.n)?;
    }
    Ok(())
}

/// A profile's `config.toml`: the endpoint pair for an api key, the chain and
/// disabled flags for the logins, the rest as commented examples the way
/// clauth's template leaves them. The first api-key profile's file instead
/// carries every key 0.20 accepts, each with a made-up value.
fn write_config(dir: &Path, p: &ProfileSpec, rng: &mut Rng, now: u64) -> Result<(), Error> {
    if p.index == 0 && matches!(p.kind, ProfileKind::ApiKey { .. }) {
        return write_all_keys_config(dir, p, rng, now);
    }
    let mut out = String::from("# clauth profile configuration\n\n");
    if let Some(id) = &p.id {
        let _ = writeln!(out, "id = \"{id}\"");
    }
    match p.kind {
        ProfileKind::ApiKey { provider } => {
            let _ = writeln!(
                out,
                "base_url = \"{}\"",
                API_HOSTS[provider % API_HOSTS.len()]
            );
            let _ = writeln!(
                out,
                "{} = \"sk-fake-{:04}-{}\"\n",
                cred_key(&["api", "_key"]),
                p.index,
                rng.hex(12)
            );
        }
        ProfileKind::Oauth { .. } | ProfileKind::SignedOut => out.push('\n'),
    }
    let _ = writeln!(out, "auto_start = {}", p.chain.is_some() && rng.chance(50));
    if let Some(pos) = p.chain {
        let _ = writeln!(
            out,
            "fallback_threshold = {}",
            [80.0, 85.0, 90.0, 95.0][pos % 4]
        );
        if pos == 5 {
            out.push_str("last_resort = true\n");
        }
    }
    let _ = writeln!(out, "disabled = {}", p.disabled);
    fsx::write_err(
        &dir.join("config.toml"),
        out,
        now - rng.range(0, 40 * DAY_MS),
    )
}

/// The one `config.toml` with every key 0.20 accepts, each value a made-up
/// one: root scalars and the `id`, then the `[env]`, `[models]`,
/// `[model_effort]`, `[console]`, `[proxy]` and `[model_picker]` tables.
fn write_all_keys_config(
    dir: &Path,
    p: &ProfileSpec,
    rng: &mut Rng,
    now: u64,
) -> Result<(), Error> {
    let provider = match p.kind {
        ProfileKind::ApiKey { provider } => provider % API_HOSTS.len(),
        ProfileKind::Oauth { .. } | ProfileKind::SignedOut => 0,
    };
    let mut out = String::from("# clauth profile configuration\n\n");
    if let Some(id) = &p.id {
        let _ = writeln!(out, "id = \"{id}\"");
    }
    let _ = writeln!(out, "base_url = \"{}\"", API_HOSTS[provider]);
    let _ = writeln!(
        out,
        "{} = \"sk-fake-{:04}-{}\"",
        cred_key(&["api", "_key"]),
        p.index,
        rng.hex(12)
    );
    let _ = writeln!(out, "auto_start = true");
    let _ = writeln!(out, "usage_probe = true");
    let _ = writeln!(out, "usage_probe_interval_ms = 45000");
    let _ = writeln!(out, "effort = \"high\"");
    let _ = writeln!(out, "fallback_threshold = 85.0");
    let _ = writeln!(out, "weekly_threshold = 90.0");
    let _ = writeln!(out, "last_resort = true");
    let _ = writeln!(out, "rolling_token = false");
    let _ = writeln!(out, "preferred = true");
    let _ = writeln!(out, "preferred_days = [\"mon\", \"thu\"]");
    let _ = writeln!(out, "plan_ends = \"2027-02-01\"");
    let _ = writeln!(out, "plan_renews = \"2027-01-15\"");
    let _ = writeln!(out, "max_auto_spend = 12.5");
    let _ = writeln!(out, "check_weekly = true");
    let _ = writeln!(out, "check_scoped = true");
    let _ = writeln!(out, "check_credit_cap = true");
    let _ = writeln!(out, "bell_threshold = 80.0");
    let _ = writeln!(out, "disabled = {}", p.disabled);
    let _ = writeln!(out, "\n[env]");
    let _ = writeln!(
        out,
        "ANTHROPIC_API_KEY = \"sk-fake-env-{:04}-{}\"",
        p.index,
        rng.hex(12)
    );
    let _ = writeln!(
        out,
        "ANTHROPIC_AUTH_TOKEN = \"fake-auth-token-{:04}-{}\"",
        p.index,
        rng.hex(12)
    );
    let _ = writeln!(out, "MADEUP_SETTING = \"made-up-value\"");
    let _ = writeln!(out, "\n[models]");
    for (key, value) in [
        ("default", "claude-opus-5-5"),
        ("opus", "claude-opus-5-5"),
        ("sonnet", "claude-sonnet-4-5"),
        ("haiku", "claude-haiku-5-5"),
        ("fable", "claude-opus-5-6"),
        ("subagent", "claude-sonnet-4-5"),
        ("advisor", "claude-opus-5-5"),
    ] {
        let _ = writeln!(out, "{key} = \"{value}\"");
    }
    let _ = writeln!(out, "\n[model_effort]");
    let _ = writeln!(out, "\"claude-opus-5-5\" = \"high\"");
    let _ = writeln!(out, "\n[console]");
    let _ = writeln!(
        out,
        "token = \"fake-console-token-{:04}-{}\"",
        p.index,
        rng.hex(12)
    );
    let _ = writeln!(out, "site = \"https://console.madeup.invalid\"");
    let _ = writeln!(out, "region = \"made-up-region\"");
    let _ = writeln!(out, "\n[proxy]");
    let _ = writeln!(out, "service = \"madeup-proxy\"");
    let _ = writeln!(
        out,
        "account = \"fake-account-{:04}-{}\"",
        p.index,
        rng.hex(12)
    );
    let _ = writeln!(out, "\n[model_picker]");
    let _ = writeln!(out, "replace_built_in = true");
    let _ = writeln!(out, "\n[[model_picker.options]]");
    let _ = writeln!(out, "model = \"claude-opus-5-5\"");
    let _ = writeln!(out, "label = \"Made-up Opus\"");
    let _ = writeln!(out, "description = \"A made-up model picker option\"");
    let _ = writeln!(out, "behaves_as = \"opus\"");
    toml::from_str::<TomlValue>(&out).map_err(|e| Error::Toml(e.to_string()))?;
    fsx::write_err(
        &dir.join("config.toml"),
        out,
        now - rng.range(0, 40 * DAY_MS),
    )
}

/// Claude Code's credential store: the login block under `claudeAiOauth`, or
/// `null` for a signed-out login.
fn write_credentials(dir: &Path, p: Option<&ProfileSpec>) -> Result<(), Error> {
    let login = match p {
        None => Value::Null,
        Some(p) => {
            let n = p.index + 1;
            let sub = match p.kind {
                ProfileKind::Oauth { sub, .. } => sub,
                _ => "max",
            };
            let at = cred_key(&["access", "Token"]);
            let rt = cred_key(&["refresh", "Token"]);
            json!({
                at: format!("fake-access-{n:04}"), rt: format!("fake-refresh-{n:04}"),
                "expiresAt": p.fetched_ms + 8 * HOUR_MS, "scopes": ["user:inference", "user:profile", "user:oauth"],
                "subscriptionType": sub, "rateLimitTier": "default_claude_max_5x", "clientId": format!("fake-client-{n:04}"),
                "refreshTokenExpiresAt": p.fetched_ms + 30 * DAY_MS,
            })
        }
    };
    let mtime = p.map_or(0, |p| p.fetched_ms);
    fsx::write_json(&dir.join("credentials.json"), &creds_object(login), mtime)
}

fn creds_object(login: Value) -> Value {
    let mut creds = Map::new();
    creds.insert(cred_key(&["claudeAi", "Oauth"]), login);
    Value::Object(creds)
}

/// The OAuth usage cache: plan, 5h and 7d windows, dated at the fetch. A `torn`
/// cache is cut mid-file and a `missing` one never lands.
fn write_usage_cache(dir: &Path, p: &ProfileSpec) -> Result<(), Error> {
    if p.cache == "missing" {
        return Ok(());
    }
    let ProfileKind::Oauth { tier, .. } = p.kind else {
        return Ok(());
    };
    let window = |w: &crate::WindowSpec| json!({"utilization": w.pct, "resets_at": timefmt::iso_secs(w.resets_ms)});
    let tier_value = if tier == "Max" {
        json!({"Max": 5})
    } else {
        json!(tier)
    };
    let windows = shown_windows(p);
    let (five, seven) = (&windows[0], &windows[1]);
    let mut body = json!({
        "plan": {"tier": tier_value, "plan_display_name": tier, "subscription_status": "active"},
        "five_hour": window(five), "seven_day": window(seven), "fetched_at": p.fetched_ms, "five_hour_read_at": p.fetched_ms,
    });
    if windows.len() > 2 {
        body["weekly_scoped"] = Value::Array(windows[2..].iter().map(|w| json!({"label": w.label, "utilization": w.pct, "resets_at": timefmt::iso_secs(w.resets_ms)})).collect());
    }
    if let Some(spend) = p.spend {
        body["spend"] = json!({
            "enabled": spend.enabled,
            "used": spend.used,
            "limit": spend.limit,
            "percent": spend.percent,
            "currency": "USD",
        });
    }
    if let Some(extra) = p.extra_usage {
        body["extra_usage"] = json!({
            "is_enabled": extra.enabled,
            "monthly_limit": extra.limit,
            "used_credits": extra.used,
            "utilization": extra.utilization,
            "currency": "USD",
        });
    }
    let text = serde_json::to_string_pretty(&body).map_err(Error::Json)?;
    let bytes = if p.cache == "torn" {
        &text.as_bytes()[..text.len() * 4 / 7]
    } else {
        text.as_bytes()
    };
    fsx::write_err(&dir.join("usage_cache.json"), bytes, p.fetched_ms)
}

/// An api-key profile's figures, as the generic endpoint scan caches them.
fn write_third_party_cache(dir: &Path, p: &ProfileSpec) -> Result<(), Error> {
    let ProfileKind::ApiKey { provider } = p.kind else {
        return Ok(());
    };
    let bars: Vec<Value> = p
        .windows
        .iter()
        .map(|w| json!({"label": w.label, "pct": w.pct, "resets_at": timefmt::iso_secs(w.resets_ms)}))
        .collect();
    let body = json!({"is_available": true, "rows": [], "bars": bars, "endpoint": API_HOSTS[provider % API_HOSTS.len()], "best_effort": false});
    fsx::write_json(&dir.join("third_party_cache.json"), &body, p.fetched_ms)
}

/// The windows a profile's cache files carry: its own, or for a torn cache
/// (which no reader shows) stand-ins the cut file is made of.
fn shown_windows(p: &ProfileSpec) -> Vec<crate::WindowSpec> {
    if p.windows.len() >= 2 {
        return p.windows.clone();
    }
    vec![
        crate::WindowSpec {
            label: "5h",
            pct: 50.0,
            resets_ms: p.fetched_ms + HOUR_MS,
        },
        crate::WindowSpec {
            label: "7d",
            pct: 50.0,
            resets_ms: p.fetched_ms + DAY_MS,
        },
    ]
}

/// `usage_history.jsonl`: a reading every 10 to 30 minutes over the last two
/// days, the series the burn-rate estimates read.
fn write_history(dir: &Path, p: &ProfileSpec, rng: &mut Rng) -> Result<(), Error> {
    let windows = shown_windows(p);
    let mut out = String::new();
    let mut ts = p.fetched_ms.saturating_sub(2 * DAY_MS);
    while ts < p.fetched_ms {
        let usage = json!({
            "five_hour": {"utilization": windows[0].pct, "resets_at": timefmt::iso_secs(windows[0].resets_ms)},
            "seven_day": {"utilization": windows[1].pct, "resets_at": timefmt::iso_secs(windows[1].resets_ms)}, "fetched_at": ts,
        });
        let _ = writeln!(out, "{}", json!({"ts": ts, "name": p.name, "usage": usage}));
        ts += rng.range(600_000, 1_800_000);
    }
    fsx::write_err(&dir.join("usage_history.jsonl"), out, p.fetched_ms)
}

/// A codex profile: `auth.json` with the `ChatGPT` token trio and a codex-shaped
/// usage cache.
fn write_codex(dir: &Path, rng: &mut Rng, now: u64, n: usize) -> Result<(), Error> {
    let (id, access, refresh, openai) = (
        cred_key(&["id", "_token"]),
        cred_key(&["access", "_token"]),
        cred_key(&["refresh", "_token"]),
        cred_key(&["openai", "_api", "_key"]),
    );
    let auth = json!({
        openai: Value::Null,
        "tokens": {id: format!("fake-jwt-{}.{}.{}", rng.hex(36), rng.hex(64), rng.hex(43)), access: format!("fake-codex-access-{n:04}"),
                   refresh: format!("fake-codex-refresh-{n:04}"), "account_id": format!("fake-account-{n:04}")},
        "last_refresh": timefmt::iso_secs(now - HOUR_MS),
    });
    fsx::write_json(&dir.join("auth.json"), &auth, now - HOUR_MS)?;
    let pct = codex_pct(n);
    let body = json!({
        "plan": {"tier": "Unknown", "codex_plan": codex_plan(n), "subscription_status": "active"},
        "five_hour": {"utilization": pct, "resets_at": timefmt::iso_secs(now + 3 * HOUR_MS)},
        "seven_day": {"utilization": 45.0, "resets_at": timefmt::iso_secs(now + 3 * DAY_MS)},
        "limit_resets": {"usable": n % 4, "banked": 5, "fetched_at": now - 600_000}, "fetched_at": now - 600_000,
    });
    fsx::write_json(&dir.join("usage_cache.json"), &body, now - 600_000)
}

/// The registry rows, Claude Code's per-pid records and the session → owner
/// store the listing's `last_ran_profile` reads. The run folders come after
/// `.claude.json` exists ([`write_claude_home`]).
pub(crate) fn write_sessions(plan: &Plan, sums: &Sums) -> Result<(), Error> {
    let root = &plan.root;
    let mut owners = Map::new();
    for s in &plan.sessions {
        let mut rng = Rng::new(plan.params.seed)
            .derive(9)
            .derive(u64::from(s.launcher_pid));
        let profile = &plan.profiles[s.profile];
        let chat = &plan.chats[s.chat];
        let cwd = &plan.projects[chat.project].path;
        let proc_start = rng.range(100_000, 9_000_000).to_string();
        let row = json!({
            "session_id": s.sid, "start_profile": profile.name, "harness": "claude", "pid": s.launcher_pid, "claude_pid": s.claude_pid,
            "claude_proc_start": proc_start, "host_token": format!("{}-{}", rng.hex(32), rng.hex(8)), "launch_families": ["sonnet", "opus"],
            "started_at": s.started_ms, "cwd": cwd, "isolated": false, "follows_chain": profile.chain.is_some(), "intended_member": Value::Null,
            "chain_cursor": profile.chain, "current_member": profile.name, "member_claude_account": {"account": format!("fake-acct-{:04}", s.profile + 1)},
            "visited_members": [profile.name], "last_swap_at": Value::Null,
            "launch_store": root.join(".clauth").join("profiles").join(&profile.name).join("credentials.json").to_string_lossy(),
            "boot_transport": Value::Null, "is_delegate": false, "background": false, "background_hold": false,
        });
        let row_path = root
            .join(".clauth")
            .join("live_sessions")
            .join(format!("{}.json", s.sid));
        fsx::write_json(&row_path, &row, s.started_ms)?;
        let record = json!({
            "pid": s.claude_pid, "sessionId": chat.id, "procStart": proc_start, "kind": "cli", "entrypoint": "cli", "cwd": cwd,
            "name": format!("{}-{}", rng.pick(NAMES), rng.pick(NAMES)), "status": "idle", "startedAt": s.started_ms,
        });
        let record_path = root
            .join(".claude")
            .join("sessions")
            .join(format!("{}.json", s.claude_pid));
        fsx::write_json(&record_path, &record, s.started_ms)?;
    }
    // Every listed transcript's owner, subagent transcripts included: the run
    // sweep keys them by the filename stem, so a subagent row carries an owner too.
    for entry in &sums.chat_entries {
        if entry["listed"] != true {
            continue;
        }
        let (Some(id), Some(profile)) = (entry["id"].as_str(), entry["last_ran_profile"].as_str())
        else {
            continue;
        };
        owners.insert(id.to_string(), json!({"known": profile}));
    }
    fsx::write_json(
        &root.join(".clauth").join("session_profiles.json"),
        &json!({"sessions": Value::Object(owners)}),
        plan.params.now_ms,
    )
}

/// `profiles/<p>/runtime-<sid>/`: its own `settings.json`, a `.credentials.json`
/// link to the account's store, a `.claude.json` copy, and a link to every other
/// top-level entry of `~/.claude`; `sessions-<sid>/` holds the launcher's
/// (unheld, so released) marker.
fn write_run_folder(plan: &Plan, s: &SessionSpec, now: u64) -> Result<(), Error> {
    let profile = &plan.profiles[s.profile];
    let profile_dir = plan
        .root
        .join(".clauth")
        .join("profiles")
        .join(&profile.name);
    let runtime = profile_dir.join(format!("runtime-{}", s.sid));
    let sessions = profile_dir.join(format!("sessions-{}", s.sid));
    fsx::mkdir(&runtime)?;
    fsx::mkdir(&sessions)?;
    let claude = plan.root.join(".claude");
    for entry in std::fs::read_dir(&claude)
        .map_err(|e| fsx::io_err(&claude, e))?
        .flatten()
    {
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some("settings.json" | ".credentials.json" | ".claude.json" | "jobs")
        ) {
            continue;
        }
        let link = runtime.join(&name);
        fsx::symlink(&link, &claude.join(&name)).map_err(|e| fsx::io_err(&link, e))?;
    }
    let creds_link = runtime.join(".credentials.json");
    fsx::symlink(&creds_link, &profile_dir.join("credentials.json"))
        .map_err(|e| fsx::io_err(&creds_link, e))?;
    let global = plan.root.join(".claude.json");
    if let Ok(bytes) = std::fs::read(&global) {
        fsx::write_err(&runtime.join(".claude.json"), bytes, now)?;
    }
    let settings = r#"{"model": "sonnet", "env": {"CLAUDE_CODE_EFFORT_LEVEL": "high"}, "permissions": {"allow": ["Bash(git status:*)"], "deny": []}}"#;
    fsx::write_err(&runtime.join("settings.json"), settings, s.started_ms)?;
    fsx::write_err(&sessions.join(s.launcher_pid.to_string()), "", s.started_ms)
}

/// The rest of `~/.claude` once `.claude.json` is there, the run folders and
/// the token ledger.
pub(crate) fn write_claude_home(plan: &Plan, sums: &Sums) -> Result<(), Error> {
    let root = &plan.root;
    let now = plan.params.now_ms;
    write_claude_json(plan)?;
    let settings = r#"{
  "model": "opusplan",
  "env": {"ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-sonnet-4-5", "ANTHROPIC_DEFAULT_OPUS_MODEL": "claude-opus-5-5"},
  "permissions": {"allow": ["Bash(git diff:*)", "Read(~/.claude/**)"], "deny": ["Read(.env)"]},
  "enabledPlugins": {},
  "autoUpdates": true,
  "feedbackSurveyState": {"lastShown": 0}
}"#;
    fsx::write_err(
        &root.join(".claude").join("settings.json"),
        settings,
        now - DAY_MS,
    )?;
    for s in &plan.sessions {
        write_run_folder(plan, s, now)?;
    }
    write_ledger(plan, &sums.ledger)
}

/// `~/.claude.json`: Claude Code's own state, sized by its `projects` map (one
/// entry per project folder, each with a few prompt-history lines).
fn write_claude_json(plan: &Plan) -> Result<(), Error> {
    let mut rng = Rng::new(plan.params.seed).derive(10);
    let mut projects = Map::new();
    for (i, project) in plan.projects.iter().enumerate() {
        let history: Vec<Value> = (0..rng.span(4, 13)).map(|_| json!({
            "display": format!("{} the {} module and {}", rng.pick(&["refactor", "document", "profile", "test"]), rng.pick(NAMES), rng.pick(NAMES)), "pastedContents": {},
        })).collect();
        projects.insert(project.path.clone(), json!({
            "allowedTools": ["Bash(git status:*)", "Bash(git diff:*)"], "history": history, "mcpServers": {}, "enabledMcpjsonServers": [], "disabledMcpjsonServers": [],
            "hasTrustDialogAccepted": true, "projectOnboardingSeenCount": 1, "hasClaudeMdExternalIncludesApproved": false, "hasClaudeMdExternalIncludesWarningShown": false,
            "lastTotalWebSearchRequests": i % 5, "lastTotalWebFetchRequests": 0, "exampleFiles": ["src/main.rs", "README.md", "docs/notes.md"],
            "exampleFilesGeneratedAt": timefmt::iso_ms(plan.params.now_ms - DAY_MS), "lastCost": 0.12, "lastAPIDuration": 1234,
        }));
    }
    let body = json!({
        "numStartups": 4000 + plan.params.chats, "installMethod": "native", "autoUpdates": true, "theme": "dark", "hasCompletedOnboarding": true,
        "lastOnboardingVersion": "2.1.300", "userID": format!("fake-user-{}", rng.hex(64)),
        "oauthAccount": {"accountUuid": rng.uuid(), "organizationUuid": rng.uuid(), "organizationName": "Made Up Org", "emailAddress": "nobody@madeup.invalid", "subscriptionType": "max", "billingType": "stripe"},
        "mcpServers": {}, "shiftEnterKeyBindingInstalled": true, "promptProgressUseThemeColors": true, "autoCompactEnabled": true, "editorMode": "normal",
        "diffTool": "auto", "showTurnDuration": true, "projects": Value::Object(projects),
    });
    fsx::write_json(&plan.root.join(".claude.json"), &body, plan.params.now_ms)
}

/// `~/.clauth/token_ledger.json`: the days before today, per model, with hour
/// buckets; the watermark is the newest recorded day.
fn write_ledger(plan: &Plan, ledger: &Ledger) -> Result<(), Error> {
    const KEYS: [&str; 4] = ["input", "output", "cache_read", "cache_create"];
    let bucket = |v: &[u64; 4]| -> Value {
        let pairs: Vec<(String, Value)> = KEYS
            .iter()
            .enumerate()
            .map(|(k, name)| ((*name).to_string(), json!(v[k])))
            .collect();
        Value::Object(pairs.into_iter().collect())
    };
    let mut days = Map::new();
    for (day, models) in &ledger.days {
        let mut by_model = Map::new();
        for (model, m) in models {
            let mut entry = Map::new();
            for (k, name) in KEYS.iter().enumerate() {
                entry.insert((*name).to_string(), json!(m.flat[k]));
            }
            entry.insert(
                "hours".into(),
                Value::Array(m.hours.iter().map(bucket).collect()),
            );
            by_model.insert(model.clone(), Value::Object(entry));
        }
        days.insert(day.clone(), Value::Object(by_model));
    }
    let body = json!({"recorded_through": ledger.recorded_through, "days": Value::Object(days), "backfill_done": true, "shape_clf": 3, "model_map": 1});
    fsx::write_err(
        &plan.root.join(".clauth").join("token_ledger.json"),
        serde_json::to_string(&body).map_err(Error::Json)?,
        plan.params.now_ms,
    )
}
