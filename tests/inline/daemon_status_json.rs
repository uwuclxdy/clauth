#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `daemon::status_json::build_status` shape + field derivation.
//!
//! These exercise the single-shot path (`live = None`, freshness/next-refresh
//! from cache mtime) against a `HomeSandbox` so no real `~/.clauth` is touched.

use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::profile::{
    AppConfig, AppState, ClaudeCredentials, OAuthToken, Profile, ProfileName, save_profile,
};
use crate::profile_json::Window;
use crate::testutil::{HomeSandbox, schema_agrees_with_type, schema_deref};
use crate::usage::{FetchLeg, FetchStatus};
use utoipa::PartialSchema;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::Schema;

/// The typed body as a `Value`, for the tests that assert published values;
/// key order and byte shape are pinned by the `*_bytes` tests.
fn status_value(
    config: &AppConfig,
    interval_ms: u64,
    live: Option<&LiveSignals>,
    include_disabled: bool,
) -> serde_json::Value {
    serde_json::to_value(build_status(config, interval_ms, live, include_disabled)).unwrap()
}

fn oauth_profile(name: &str) -> Profile {
    let mut p = Profile::new(name.to_string(), None, None);
    p.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: format!("{name}-access"),
            refresh_token: Some(format!("{name}-refresh")),
            expires_at: None,
            scopes: None,
            subscription_type: Some("max".to_string()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    p
}

#[test]
fn build_status_top_level_shape_and_active() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work"), oauth_profile("home")],
    };
    config.state.active_profile = Some("work".into());
    config.state.refresh_interval_ms = 300_000;

    let v = status_value(&config, config.state.refresh_interval_ms, None, false);

    assert_eq!(v["schema"], SCHEMA_VERSION);
    assert_eq!(v["active_profile"], "work");
    assert_eq!(v["wrap_off"], false);
    assert_eq!(v["refresh_interval_ms"], 300_000);
    assert!(v["generated_at"].as_str().unwrap().contains('T'));
    // Exact key sets — a silent rename/removal anywhere in the contract fails
    // here rather than in a downstream reader.
    let mut top: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
    top.sort_unstable();
    assert_eq!(
        top,
        [
            "active_codex_profile",
            "active_profile",
            "binary_removed",
            "binary_replaced",
            "clauth_version",
            "codex_fallback_chain",
            "codex_wrap_off",
            // Additive (#93): the model families Claude Code bills against
            // usage credits.
            "credit_billed_families",
            "gateway",
            "generated_at",
            // Additive: the address a `--listen` daemon serves on, for the
            // pairing link.
            "listen",
            "pending_switch",
            "profiles",
            "proxies",
            "refresh_interval_ms",
            "schema",
            "tps",
            "wrap_off",
        ],
    );
    // A body built with no live daemon signals vouches for no listener.
    assert_eq!(v["listen"], serde_json::Value::Null);
    let profiles = v["profiles"].as_array().unwrap();
    let mut per: Vec<&str> = profiles[0]
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    per.sort_unstable();
    assert_eq!(
        per,
        [
            "active",
            "auth_status",
            "auto_start",
            // Additive (interleaved auto-start queue): the
            // profile's queue slot and the queue's shared next-open estimate,
            // `null` for a profile that holds no slot.
            "auto_start_queue",
            "base_url",
            "bell_threshold",
            // Additive (#93): the usage-credit cap, no dollar amounts.
            "credit_capped",
            // Additive: the account's disabled flag, on every body.
            "disabled",
            "extra_usage",
            "fallback",
            "fetch_status",
            "fetched_at",
            "harness",
            "has_live_session",
            // Additive: the banked usage-limit reset count clauth last read,
            // `null` with no reading.
            "limit_resets",
            // Additive: when that count was read, `null` with no reading.
            "limit_resets_read_at",
            "name",
            "next_refresh_at",
            // Additive: when the plan ends or renews, `null` when unknown.
            "plan_end",
            "provider",
            "rolling_token",
            "spend",
            "stale",
            "third_party",
            "tier",
            "windows",
        ],
    );
    assert_eq!(profiles.len(), 2);
    let work = profiles.iter().find(|p| p["name"] == "work").unwrap();
    assert_eq!(work["active"], true);
    assert_eq!(work["provider"], "anthropic");
    // No cache on disk → never-fetched profile reports nulls, not stale numbers.
    assert!(work["fetch_status"].is_null());
    assert!(work["fetched_at"].is_null());
    assert!(work["next_refresh_at"].is_null());
    assert!(work["windows"].as_array().unwrap().is_empty());
    let home = v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "home")
        .unwrap()
        .clone();
    assert_eq!(home["active"], false);
}

/// The status pass builds the claude and codex entries off ONE job-store read
/// (the `gc_runtime_trees` snapshot precedent), never one read per profile.
#[test]
fn the_status_pass_reads_the_job_store_once() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work"), oauth_profile("home")],
    };
    config.state.active_profile = Some("work".into());
    config.state.refresh_interval_ms = 300_000;

    crate::claude_jobs::reset_job_trees_reads();
    build_status(&config, config.state.refresh_interval_ms, None, false);
    assert_eq!(
        crate::claude_jobs::job_trees_reads(),
        1,
        "the whole pass reads the store once, never once per profile"
    );
}

/// A job naming a tree under `work/` makes `work`'s row read live while `home`
/// stays idle: the row derives `has_live_session` from the same per-pass job
/// snapshot, not from the marker alone.
#[test]
fn a_job_under_one_profile_reads_live_only_that_profiles_row() {
    let home = HomeSandbox::new();
    let work_dir = crate::profile::profile_dir(&ProfileName::from("work")).expect("work dir");
    let runtime = work_dir.join("runtime-4242-0");
    std::fs::create_dir_all(&runtime).expect("mkdir runtime tree");
    crate::testutil::write_claude_job(home.home(), "37560ded", &runtime);

    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work"), oauth_profile("home")],
    };
    let v = status_value(&config, 300_000, None, false);
    let row = |n: &str| {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(
        row("work")["has_live_session"],
        true,
        "a job under work/ is a live work session"
    );
    assert_eq!(
        row("home")["has_live_session"],
        false,
        "a job under work/ is nobody's home session"
    );
}

#[test]
fn build_status_fallback_membership_and_armed() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("a"), oauth_profile("b"), oauth_profile("c")],
    };
    for p in &config.profiles {
        save_profile(p).unwrap();
    }
    config.state.active_profile = Some("a".into());
    config.state.fallback_chain = vec!["a".into(), "b".into()];

    let v = status_value(&config, 300_000, None, false);
    let profiles = v["profiles"].as_array().unwrap();

    let a = profiles.iter().find(|p| p["name"] == "a").unwrap();
    assert_eq!(a["fallback"]["position"], 1);
    assert_eq!(a["fallback"]["threshold"], 95.0); // DEFAULT_THRESHOLD
    assert_eq!(a["fallback"]["armed"], true, "active + in chain = armed");

    let b = profiles.iter().find(|p| p["name"] == "b").unwrap();
    assert_eq!(b["fallback"]["position"], 2);
    assert_eq!(b["fallback"]["armed"], false, "in chain but not active");

    let c = profiles.iter().find(|p| p["name"] == "c").unwrap();
    assert!(c["fallback"].is_null(), "not a chain member → null");
}

// ── disabled: hidden from the feed by default, surfaced via include_disabled ──

#[test]
fn build_status_hides_disabled_by_default_and_shows_with_include_disabled() {
    let _home = HomeSandbox::new();
    let mut off = oauth_profile("off");
    off.disabled = true;
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("on"), off],
    };

    let hidden = status_value(&config, 300_000, None, false);
    let hidden_names: Vec<&str> = hidden["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        hidden_names,
        ["on"],
        "a disabled account must not appear in the default feed"
    );

    let shown = status_value(&config, 300_000, None, true);
    let mut shown_names: Vec<&str> = shown["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    shown_names.sort_unstable();
    assert_eq!(
        shown_names,
        ["off", "on"],
        "include_disabled=true must surface the full set"
    );
}

// A disabled ACTIVE must stay visible even under the default hide, or the
// top-level `active_profile` field names an entry `profiles[]` doesn't carry —
// a reader following wiki/Daemon.md's contract (resolve `active_profile`
// against `profiles[]`) would find nothing.
#[test]
fn build_status_keeps_a_disabled_active_visible_so_active_profile_never_dangles() {
    let _home = HomeSandbox::new();
    let mut active_off = oauth_profile("active-off");
    active_off.disabled = true;
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![active_off, oauth_profile("sibling")],
    };
    config.state.active_profile = Some("active-off".into());

    let v = status_value(&config, 300_000, None, false);
    let names: Vec<&str> = v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"active-off"),
        "the disabled ACTIVE profile must stay visible in profiles[] even under the default hide"
    );
    let active_name = v["active_profile"].as_str().unwrap();
    assert!(
        names.contains(&active_name),
        "active_profile must always resolve against an entry in profiles[] — no dangling reference"
    );
}

/// Each entry says whether its account is disabled, on the default body too:
/// the disabled ACTIVE account is the one absence cannot reveal there.
#[test]
fn every_entry_says_whether_its_account_is_disabled() {
    let _home = HomeSandbox::new();
    let mut active_off = oauth_profile("active-off");
    active_off.disabled = true;
    let mut other_off = oauth_profile("other-off");
    other_off.disabled = true;
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![active_off, oauth_profile("on"), other_off],
    };
    config.state.active_profile = Some("active-off".into());

    let flags = |include_disabled: bool| -> Vec<(String, serde_json::Value)> {
        status_value(&config, 300_000, None, include_disabled)["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["name"].as_str().unwrap().to_owned(),
                    p["disabled"].clone(),
                )
            })
            .collect()
    };
    let entry = |name: &str, disabled: bool| (name.to_owned(), serde_json::json!(disabled));
    assert_eq!(
        flags(false),
        [entry("active-off", true), entry("on", false)],
        "the default body marks the disabled active account"
    );
    assert_eq!(
        flags(true),
        [
            entry("active-off", true),
            entry("on", false),
            entry("other-off", true),
        ],
        "the whole-roster body marks every disabled account"
    );

    // Being active says nothing about being disabled.
    let mut enabled_active = config.clone();
    enabled_active.state.active_profile = Some("on".into());
    let body = status_value(&enabled_active, 300_000, None, false);
    let on = body["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "on")
        .expect("the active entry");
    assert_eq!(on["active"], serde_json::json!(true));
    assert_eq!(on["disabled"], serde_json::json!(false));
}

/// A codex entry carries the field too, so a reader needs no harness check;
/// the codex roster has no disabled state, so it always reads `false`.
#[test]
fn a_codex_entry_reads_as_enabled() {
    let _home = HomeSandbox::new();
    let dir = crate::profile::clauth_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("codex-profiles.toml"),
        "active_profile = \"cx1\"\nprofiles = [\"cx1\"]\n",
    )
    .unwrap();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("on")],
    };

    let v = status_value(&config, 300_000, None, false);
    let codex = v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "cx1")
        .expect("the codex entry");
    assert_eq!(codex["active"], serde_json::json!(true));
    assert_eq!(codex["disabled"], serde_json::json!(false));
}

// ── AUTH-2: auth_status + pending_switch contract ─────────────────────────────

fn set_expiry(p: &mut Profile, expires_at: i64) {
    p.credentials
        .as_mut()
        .unwrap()
        .claude_ai_oauth
        .as_mut()
        .unwrap()
        .expires_at = Some(expires_at);
}

#[test]
fn build_status_auth_status_ok_expired_broken() {
    let _home = HomeSandbox::new();
    let now = crate::usage::now_ms() as i64;

    let mut ok = oauth_profile("ok");
    set_expiry(&mut ok, now + 3_600_000); // real life left → ok
    let mut expired = oauth_profile("expired");
    set_expiry(&mut expired, now - 1_000); // past due, not flagged → expired
    let mut broken = oauth_profile("broken");
    set_expiry(&mut broken, now - 1_000); // past due AND flagged → broken wins

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![ok, expired, broken],
    };
    config.set_auth_broken(&crate::profile::ProfileName::from("broken"), true);

    let v = status_value(&config, 300_000, None, false);
    let profiles = v["profiles"].as_array().unwrap();
    let get = |n: &str| profiles.iter().find(|p| p["name"] == n).unwrap();
    assert_eq!(get("ok")["auth_status"], "ok");
    assert_eq!(get("expired")["auth_status"], "expired");
    assert_eq!(
        get("broken")["auth_status"],
        "broken",
        "broken outranks expired"
    );
}

/// `auth_status` reports on the credential a profile STORES, not on where its
/// requests route: a hybrid (OAuth pair + `base_url`) with a dead access token
/// must publish `expired`, while an endpoint-only profile has no token to expire.
#[test]
fn build_status_auth_status_types_the_hybrid_on_its_credential() {
    let _home = HomeSandbox::new();
    let now = crate::usage::now_ms() as i64;

    let mut hybrid = oauth_profile("hybrid");
    set_expiry(&mut hybrid, now - 1_000);
    hybrid.base_url = Some("https://api.z.ai/api/anthropic".to_string());

    let api_key_only = Profile::new(
        "apikey".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-test".to_string()),
    );

    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![hybrid, api_key_only],
    };

    let v = status_value(&config, 300_000, None, false);
    let profiles = v["profiles"].as_array().unwrap();
    let get = |n: &str| profiles.iter().find(|p| p["name"] == n).unwrap();
    assert_eq!(
        get("hybrid")["auth_status"],
        "expired",
        "a stored pair expires regardless of the endpoint it routes past"
    );
    assert_eq!(
        get("apikey")["auth_status"],
        "ok",
        "no stored pair → nothing to expire"
    );
}

#[test]
fn build_status_pending_switch_reflects_live_signal() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    let empty_status = std::collections::HashMap::new();
    let empty_next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();

    // single-shot (no daemon) → pending_switch is present-but-null.
    let none = status_value(&config, 300_000, None, false);
    assert!(
        none.get("pending_switch").is_some(),
        "pending_switch key is always present"
    );
    assert!(none["pending_switch"].is_null());

    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: Some("home"),
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(v["pending_switch"], "home");
    assert_eq!(
        v["schema"], SCHEMA_VERSION,
        "pending_switch is additive — no bump of its own"
    );
}

/// The queue object is pinned by VALUE, not key presence: `position` is the
/// member's 1-based slot in the shared order, `next_open_at` round-trips to
/// anchor + gap, and every null shape is spelled out — toggle off, not a
/// member, and member-with-no-anchor. Publishing `null` for every position
/// would otherwise survive the key-list test.
#[test]
fn build_status_auto_start_queue_positions_and_null_cases() {
    let _home = HomeSandbox::new();
    let queued = |name: &str| {
        let mut p = oauth_profile(name);
        p.auto_start = true;
        p
    };
    let mut config = AppConfig {
        state: AppState {
            fallback_chain: vec!["a".into(), "b".into()],
            auto_start_queue: true,
            ..AppState::default()
        },
        profiles: vec![queued("a"), queued("b"), oauth_profile("c")],
    };

    let empty_status = std::collections::HashMap::new();
    let empty_next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let anchor = 1_780_000_000i64;
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: Some(anchor),
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let queue_of = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .expect("profile published")["auto_start_queue"]
            .clone()
    };

    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(queue_of(&v, "a")["position"], 1);
    assert_eq!(queue_of(&v, "b")["position"], 2);
    // Round-trip rather than a formatted literal, so the pin is on the
    // arithmetic (anchor + gap) and not on the ISO renderer.
    let published = queue_of(&v, "a")["next_open_at"]
        .as_str()
        .expect("an anchored queue publishes a next-open stamp")
        .to_string();
    assert_eq!(
        crate::usage::iso_to_epoch_secs(&published),
        Some(anchor + crate::usage::queue_gap_secs(2, 300_000)),
    );
    assert_eq!(
        queue_of(&v, "a")["next_open_at"],
        queue_of(&v, "b")["next_open_at"],
        "the estimate is the queue's, shared by every member"
    );
    // Null case 1: an OAuth profile that never opted into auto_start.
    assert!(queue_of(&v, "c").is_null());

    // Null case 2: a member with no anchor yet — the slot publishes, the
    // stamp is null (reads as "due now").
    let cold = LiveSignals {
        queue_anchor: None,
        ..live
    };
    let v = status_value(&config, 300_000, Some(&cold), false);
    assert_eq!(queue_of(&v, "a")["position"], 1);
    assert!(queue_of(&v, "a")["next_open_at"].is_null());

    // Null case 3: the toggle off is a real off switch on the feed too.
    config.state.auto_start_queue = false;
    let v = status_value(&config, 300_000, Some(&live), false);
    for name in ["a", "b", "c"] {
        assert!(queue_of(&v, name).is_null());
    }
}

/// A plan with no 5h limit holds no published queue slot on EITHER arm, and
/// the members that can open a window size the gap: the daemonless arm reads
/// the disk usage cache, the live arm the daemon's in-memory usage store. A
/// call site handing the roster a constant closure would publish the marked
/// member's slot and size every other member's `next_open_at` off an inflated
/// `N`.
#[test]
fn a_plan_with_no_five_hour_limit_holds_no_published_queue_slot_on_either_arm() {
    use crate::usage::UsageInfo;
    let _home = HomeSandbox::new();
    let queued = |name: &str| {
        let mut p = oauth_profile(name);
        p.auto_start = true;
        p
    };
    crate::testutil::register_names(&["a", "b", "m"]);
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec!["a".into(), "b".into(), "m".into()],
            auto_start_queue: true,
            ..AppState::default()
        },
        profiles: vec![queued("a"), queued("b"), queued("m")],
    };
    let marked = UsageInfo {
        no_five_hour_limit: true,
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &"m".into(),
        crate::profile_cache::USAGE_CACHE_FILE,
        &marked,
    );
    let queue_of = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .expect("profile published")["auto_start_queue"]
            .clone()
    };

    // Daemonless arm: the disk usage cache is the marked source.
    let v = status_value(&config, 300_000, None, false);
    assert!(
        queue_of(&v, "m").is_null(),
        "the disk arm publishes no slot for a plan with no 5h limit"
    );
    assert_eq!(queue_of(&v, "a")["position"], 1);
    assert_eq!(queue_of(&v, "b")["position"], 2);

    // Live arm: the daemon's in-memory usage store is the marked source.
    let anchor = 1_780_000_000i64;
    let usage: HashMap<String, UsageInfo> = HashMap::from([("m".to_string(), marked.clone())]);
    let empty_status = HashMap::new();
    let empty_next = HashMap::new();
    let empty_streaks = HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: Some(anchor),
        queue_blocked: &[],
        usage: &usage,
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert!(
        queue_of(&v, "m").is_null(),
        "the live arm publishes no slot for a plan with no 5h limit"
    );
    let published = queue_of(&v, "b")["next_open_at"]
        .as_str()
        .expect("an anchored queue publishes a stamp")
        .to_string();
    assert_eq!(
        crate::usage::iso_to_epoch_secs(&published),
        Some(anchor + crate::usage::queue_gap_secs(2, 300_000)),
        "the gap comes from the two members that can open a window"
    );

    // Control: the same roster with nothing marked keeps N = 3.
    let unmarked = LiveSignals {
        usage: &Default::default(),
        ..live
    };
    let v = status_value(&config, 300_000, Some(&unmarked), false);
    assert_eq!(
        queue_of(&v, "m")["position"],
        3,
        "unmarked control: m takes the third slot"
    );
    let published = queue_of(&v, "a")["next_open_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        crate::usage::iso_to_epoch_secs(&published),
        Some(anchor + crate::usage::queue_gap_secs(3, 300_000)),
        "unmarked control: the gap is sized by three"
    );
}

/// An api-key profile's freshness derives from ITS cache
/// (`THIRD_PARTY_CACHE_FILE`), and a name the live stores don't carry falls
/// back to the same derivation — pre-fix both keyed on the OAuth
/// `USAGE_CACHE_FILE`/status store, so a healthy hourly-refreshed api-key
/// account rendered permanently as never-fetched (`fetch_status: null`).
#[test]
fn build_status_third_party_freshness_from_its_own_cache() {
    let _home = HomeSandbox::new();
    let mut api = Profile::new("zai".to_string(), None, None);
    api.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    api.api_key = Some("k".to_string());
    api.provider = crate::providers::Provider::from_base_url(api.base_url.as_deref().unwrap());
    assert!(api.is_third_party(), "fixture must be an api-key profile");
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![api],
    };

    // Warm third-party cache, no OAuth cache: the profile is fetched.
    crate::testutil::register_names(&["zai"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("zai"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::providers::ThirdPartyStats {
            is_available: true,
            rows: vec![],
            bars: vec![],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );

    // Single-shot: freshness from the third-party cache mtime (just written).
    let v = status_value(&config, 300_000, None, false);
    let p = &v["profiles"].as_array().unwrap()[0];
    assert_eq!(p["fetch_status"], "Fresh");
    assert!(!p["fetched_at"].is_null());
    assert!(!p["next_refresh_at"].is_null());
    assert_eq!(p["third_party"]["available"], true);

    // Live daemon whose stores don't carry the name (the OAuth-leg stores
    // never do for api-key profiles): same derivation, not null.
    let empty_status = std::collections::HashMap::new();
    let empty_next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    let p = &v["profiles"].as_array().unwrap()[0];
    assert_eq!(
        p["fetch_status"], "Fresh",
        "a live daemon must not blank an api-key profile's freshness"
    );
    assert!(!p["next_refresh_at"].is_null());
}

/// `refresh_spent_accounts` OFF + a spent (100%-capped) OAuth window: the
/// account is skipped until reset, so it has no pending refresh — the feed nulls
/// `next_refresh_at` instead of the past mtime+interval stamp the derivation
/// would otherwise emit. With the toggle ON (default) the same account keeps its
/// derived countdown.
#[test]
fn build_status_nulls_next_refresh_for_a_spent_skipped_account() {
    let _home = HomeSandbox::new();
    let config = |refresh_spent: bool| AppConfig {
        state: AppState {
            refresh_spent_accounts: refresh_spent,
            ..AppState::default()
        },
        profiles: vec![oauth_profile("maxed")],
    };
    // Warm the OAuth usage cache with a live 100%-capped 5h window.
    crate::testutil::register_names(&["maxed"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("maxed"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 100.0,
                resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
            }),
            ..Default::default()
        },
    );

    // Toggle OFF → skipped-spent → next_refresh_at nulled.
    let off = status_value(&config(false), 300_000, None, false);
    let p = &off["profiles"].as_array().unwrap()[0];
    assert!(
        p["next_refresh_at"].is_null(),
        "a spent skipped account has no pending refresh: {p}"
    );

    // Toggle ON (default) → still polled → derived countdown present.
    let on = status_value(&config(true), 300_000, None, false);
    let p = &on["profiles"].as_array().unwrap()[0];
    assert!(
        !p["next_refresh_at"].is_null(),
        "polling a spent account still schedules a refresh: {p}"
    );
}

/// A single-shot body derives `next_refresh_at` as mtime + interval. Once that
/// stamp is past (`now >= stamp`) no live countdown vouches for it, so the field
/// publishes `null` — pre-fix it published the overdue stamp, which reads as
/// perpetually overdue (#74). Live-store stamps stay verbatim.
#[test]
fn build_status_nulls_a_past_derived_next_refresh() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    crate::testutil::register_names(&["work"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let path = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .unwrap();
    // Back-date the cache by 2 × interval, so mtime + interval is a known
    // interval_ms in the past (mtime and interval are both ms, pinned here).
    let interval_ms = 300_000u64;
    crate::testutil::set_mtime(
        &path,
        std::time::SystemTime::now() - std::time::Duration::from_millis(2 * interval_ms),
    );

    let v = status_value(&config, interval_ms, None, false);
    let p = &v["profiles"].as_array().unwrap()[0];
    assert!(
        p["next_refresh_at"].is_null(),
        "a past derived stamp must publish null, got: {p}"
    );
}

/// A plan-only cache rewrite (`apply_outcome`'s `plan_refresh` write, the
/// hourly `/profile` ride on a 429'd `/usage`) moves the file's mtime to NOW
/// while the body's `fetched_at` still names the fetch that last read the
/// account. `fetch_status` and `next_refresh_at` derived off the mtime, so
/// that rewrite re-aged the account — Fresh again, countdown re-armed — the
/// #74 "stale reading served as live" shape reached through the plan leg
/// instead of a dead poller. Both fields derive off the body's own stamp
/// (R8): the one clock a plan-only write provably does not move.
#[test]
fn build_status_does_not_re_age_a_plan_only_rewrite() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    let interval_ms = 300_000u64;
    crate::testutil::register_names(&["work"]);
    let body = |fetched_at: Option<u64>| {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("work"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: Some(crate::usage::UsageWindow {
                    utilization: 42.0,
                    resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
                }),
                fetched_at,
                ..Default::default()
            },
        );
    };
    // The plan-only shape: a body 4 intervals old under a file rewritten now.
    // 20 min also clears this interval's staleness threshold
    // (2 × max(300s, 5min) + 300s = 15min), so the age arm pins on the same
    // body — it was already off the body (#74 R2); the re-age was these two
    // fields alone.
    let age_ms = 4 * interval_ms;
    body(Some(crate::usage::now_ms() - age_ms));

    let v = status_value(&config, interval_ms, None, false);
    let row = &v["profiles"].as_array().unwrap()[0];
    assert_eq!(
        row["fetch_status"], "Cached",
        "a rewrite is not a fetch: the status follows the body's stamp"
    );
    assert_eq!(
        row["stale"], true,
        "20 min past fetch is past the threshold"
    );
    assert_eq!(
        row["next_refresh_at"],
        serde_json::Value::Null,
        "the last fetch's slot is 3 intervals past; a rewrite cannot re-arm it"
    );
    // The published stamp keeps naming the fetch, never the rewrite.
    let published = row["fetched_at"].as_str().expect("a dated body publishes");
    let published_ms = crate::usage::iso_to_epoch_secs(published).expect("ISO-8601") * 1000;
    assert!(
        crate::usage::now_ms().saturating_sub(u64::try_from(published_ms).expect("positive"))
            > age_ms / 2,
        "the published stamp must date the fetch, not the file: {published}"
    );

    // Control: same file, stamp moved to now — a real fetch. Fresh, countdown
    // armed: the derivation still reads a live fetch correctly.
    body(Some(crate::usage::now_ms()));
    let v = status_value(&config, interval_ms, None, false);
    let row = &v["profiles"].as_array().unwrap()[0];
    assert_eq!(
        row["fetch_status"], "Fresh",
        "control: a live fetch is Fresh"
    );
    assert!(
        !row["next_refresh_at"].is_null(),
        "control: a live fetch has a pending refresh"
    );

    // An undatable body (a plan-only cold fill, a pre-`fetched_at` cache) has
    // no stamp; the file's own write is its only clock and stays the fallback.
    body(None);
    let path = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .unwrap();
    crate::testutil::set_mtime(
        &path,
        std::time::SystemTime::now() - std::time::Duration::from_millis(2 * interval_ms),
    );
    let v = status_value(&config, interval_ms, None, false);
    assert_eq!(
        v["profiles"].as_array().unwrap()[0]["fetch_status"],
        "Cached",
        "no stamp to trust, so the file's own write dates it"
    );
}

/// The half a spent-skip gate keyed on `is_third_party` gets wrong: a GENERIC
/// api-key endpoint (`provider` is `None`, so that predicate says false) is
/// fetched on the cadence by the third-party leg, and `drop_spent_oauth` blanks
/// the OAuth leg's countdown map alone — so a spent account is skipped on one
/// leg while the other still has a refresh pending, and the feed published
/// `null` over it.
///
/// The fixture is the HYBRID, which is the reachable shape: one Setup endpoint
/// edit on a spent OAuth account (`edit_profile_endpoint`) keeps the pair, the
/// key and the maxed `usage_cache.json`, so that reading is CURRENT rather than
/// leftover and the OAuth leg is genuinely mid-skip.
#[test]
fn build_status_keeps_a_generic_api_key_countdown_over_a_maxed_oauth_cache() {
    let _home = HomeSandbox::new();
    let mut api = oauth_profile("litellm");
    api.base_url = Some("http://127.0.0.1:4000".to_string());
    api.api_key = Some("k".to_string());
    api.provider = crate::providers::Provider::from_base_url(api.base_url.as_deref().unwrap());
    assert!(
        !api.is_third_party() && api.usage_cache_is_third_party(),
        "fixture must be the case the two predicates disagree on",
    );
    let config = AppConfig {
        state: AppState {
            refresh_spent_accounts: false,
            ..AppState::default()
        },
        profiles: vec![api],
    };
    crate::testutil::register_names(&["litellm"]);
    // Current, not stale: the OAuth leg still polls this pair, and this is the
    // reading `drop_spent_oauth` skips on.
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("litellm"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 100.0,
                resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
            }),
            ..Default::default()
        },
    );
    // The cache this account's own leg writes.
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("litellm"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::providers::ThirdPartyStats {
            is_available: true,
            rows: vec![],
            bars: vec![],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );

    // Single-shot: derived off the third-party cache's mtime, not suppressed.
    let single = status_value(&config, 300_000, None, false);
    let p = &single["profiles"].as_array().unwrap()[0];
    assert!(
        !p["next_refresh_at"].is_null(),
        "the third-party leg refreshes this account on the cadence: {p}"
    );

    // Live daemon: the countdown that leg published must reach the feed
    // verbatim — a stamp the mtime derivation could not have produced, so this
    // fails on suppression rather than on the two paths agreeing by accident.
    let next: std::collections::HashMap<crate::usage::LegKey, u64> = [(
        crate::usage::FetchLeg::ThirdParty.key(crate::profile::ProfileName::from("litellm")),
        4_102_444_800_000,
    )]
    .into_iter()
    .collect();
    let empty_status = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    let p = &v["profiles"].as_array().unwrap()[0];
    assert_eq!(
        p["next_refresh_at"], "2100-01-01T00:00:00+00:00",
        "the live third-party countdown must reach the feed: {p}"
    );
}

// RLS-1: the additive per-profile `stale` flag = the daemon distrusts this
// reading as a deep-slot stuck RateLimited (live status RateLimited AND the 429
// streak past the active cap) — the SAME predicate `scan_auto_switch` acts on,
// so the published cue and the switch decision cannot drift. Additive: the
// single-shot (no streaks) is always false.
#[test]
fn build_status_stale_flags_a_deep_slot_stuck_rate_limited_profile() {
    use crate::usage::FetchStatus;
    use std::collections::HashMap;

    let _home = HomeSandbox::new();
    // TWO profiles, so a "computed once and applied to every row" regression
    // (rather than keyed per profile name) is catchable.
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work"), oauth_profile("home")],
    };
    let next: HashMap<crate::usage::LegKey, u64> = HashMap::new();
    let deep = crate::usage::ACTIVE_CAP_MAX_STREAK + 1;
    let stale_of = |name: &str, v: &serde_json::Value| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["stale"]
            .clone()
    };

    // single-shot (no daemon / no streaks) → stale is present-and-false.
    let none = status_value(&config, 300_000, None, false);
    assert_eq!(
        none["schema"], SCHEMA_VERSION,
        "stale is additive — no bump of its own"
    );
    assert_eq!(
        stale_of("work", &none),
        false,
        "single-shot never publishes a distrusted reading"
    );

    // Two profiles in ONE body: `work` is a deep-slot stuck RateLimited (→ stale),
    // `home` is Fresh with an (irrelevant) equally-deep streak (→ NOT stale). This
    // one call proves the flag keys on the profile's OWN status+streak, is
    // per-profile (not one value smeared across the array), and that streak depth
    // alone never stales a live reading.
    let status = HashMap::from([
        ("work".to_string(), FetchStatus::RateLimited),
        ("home".to_string(), FetchStatus::Fresh),
    ]);
    let streaks = HashMap::from([("work".to_string(), deep), ("home".to_string(), deep)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("work", &v),
        true,
        "a deep-slot stuck RateLimited reading is published as stale"
    );
    assert_eq!(
        stale_of("home", &v),
        false,
        "a Fresh sibling is never stale however deep its streak — and stale is \
         per-profile, not computed once and applied to the whole array"
    );

    // Shallow RateLimited (≤ cap) → not yet distrusted.
    let status = HashMap::from([("work".to_string(), FetchStatus::RateLimited)]);
    let streaks = HashMap::from([("work".to_string(), crate::usage::ACTIVE_CAP_MAX_STREAK)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("work", &v),
        false,
        "a shallow RateLimited reading is not stale"
    );
}

/// The #74 age arm: past `2 × max(interval_ms, 5min) + interval` of cache age
/// the reading is stale on the single-shot path too — the exact surface that
/// reported `stale: false` at 22h. A live-maxed window under the spent-accounts
/// opt-out cannot change by polling, so its age arm stays silent: only the
/// opt-out skips it and the flag it would otherwise poll is still consulted.
#[test]
fn build_status_stale_flags_an_overdue_cache_on_the_single_shot_path() {
    use crate::usage::FetchStatus;
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    config.state.refresh_interval_ms = 90_000;
    crate::testutil::register_names(&["work"]);
    let stale_of = |name: &str, v: &serde_json::Value| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["stale"]
            .clone()
    };
    // Threshold at this interval: 2 × max(90s, the degraded ceiling) + 90s.
    let ceiling_secs = crate::usage::DEGRADED_GAP_CEILING_MS / 1000;
    let threshold_secs = 2 * ceiling_secs + 90;
    let write = |utilization: f64, age_secs: u64| {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("work"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: Some(crate::usage::UsageWindow {
                    utilization,
                    resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
                }),
                fetched_at: Some(crate::usage::now_ms() - age_secs * 1000),
                ..Default::default()
            },
        );
    };
    // Fresh and at-threshold → not stale; past it → stale on the single-shot.
    write(42.0, threshold_secs - 60);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(
        stale_of("work", &v),
        false,
        "a cache younger than the threshold is not stale"
    );
    write(42.0, threshold_secs + 60);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(
        stale_of("work", &v),
        true,
        "past 2 × max(interval, 5min) + interval the single-shot publishes stale — #74's 22h reading"
    );
    assert_eq!(
        v["schema"], SCHEMA_VERSION,
        "the age arm is additive — no bump of its own"
    );

    // A body this feed cannot date publishes `stale` and NO `fetched_at`: the
    // figures stay visible, and nothing claims to date them. Both undatable
    // shapes take the arm, and the file's mtime stays at now throughout, so a
    // regression back to mtime would read every case as fresh.
    for (case, fetched_at) in [
        ("no stamp", None),
        ("future stamp", Some(crate::usage::now_ms() + 3_600_000)),
    ] {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("work"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: Some(crate::usage::UsageWindow {
                    utilization: 42.0,
                    resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
                }),
                fetched_at,
                ..Default::default()
            },
        );
        let v = status_value(&config, 90_000, None, false);
        let row = v["profiles"].as_array().unwrap()[0].clone();
        assert_eq!(row["stale"], true, "{case}: an undatable body reads stale");
        assert_eq!(
            row["fetched_at"],
            serde_json::Value::Null,
            "{case}: the feed publishes no stamp it does not trust",
        );
        assert_eq!(
            row["windows"].as_array().map(Vec::len),
            Some(1),
            "{case}: the figure it dates stays visible",
        );
    }

    // The verdict qualifies a figure this feed publishes. An all-lapsed body
    // publishes an empty `windows[]`, so no age can make it stale — this is the
    // arm that separates the live-window predicate from a field count, which
    // answers `true` for the same body.
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some("2000-01-01T00:00:00+00:00".to_string()),
            }),
            fetched_at: Some(crate::usage::now_ms() - (threshold_secs + 60) * 1000),
            ..Default::default()
        },
    );
    let v = status_value(&config, 90_000, None, false);
    let row = v["profiles"].as_array().unwrap()[0].clone();
    assert_eq!(
        row["windows"].as_array().map(Vec::len),
        Some(0),
        "fixture control: the lapsed row really is dropped from the feed",
    );
    assert_eq!(
        stale_of("work", &v),
        false,
        "no published figure, so nothing for the marker to qualify"
    );

    // A live-maxed window under the spent-accounts opt-out is exempt from the
    // age arm: its figure cannot change by polling, so age distrusts nothing.
    config.state.refresh_spent_accounts = false;
    write(100.0, threshold_secs + 60);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(
        stale_of("work", &v),
        false,
        "a live-maxed window the opt-out skips is never age-stale"
    );
    // The two quadrants the maxed arm does not cover: a NON-maxed window under
    // the opt-out still takes the age verdict (the exemption is keyed on the
    // opt-out AND the live-maxed shape together, so the flag alone exempts
    // nothing), and a live-maxed window with the opt-out ON takes the verdict
    // too — the source derives the exemption only under
    // `!refresh_spent_accounts && windows_maxed`.
    write(42.0, threshold_secs + 60);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(
        stale_of("work", &v),
        true,
        "a non-maxed window is age-stale even with spent accounts skipped"
    );
    config.state.refresh_spent_accounts = true;
    write(100.0, threshold_secs + 60);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(
        stale_of("work", &v),
        true,
        "the live-maxed exemption is inherited from the opt-out alone: with the \
         opt-out on, a maxed window is still age-stale"
    );
    // The stuck-429 arm is untouched: the exemption shares the OR, it does not
    // replace the flag. Pinned by its own test above.

    // The age arm holds on the DAEMON feed too: same cache, live signals
    // attached, no stuck-429 (Fresh store entry, no streaks) — an old body
    // must read stale on the more-used surface, not only the single-shot.
    config.state.refresh_spent_accounts = true;
    write(42.0, threshold_secs + 60);
    let live = LiveSignals {
        fetches_here: true,
        status: &HashMap::from([("work".to_string(), FetchStatus::Fresh)]),
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &HashMap::new(),
        streaks: &HashMap::new(),
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 90_000, Some(&live), false);
    assert_eq!(
        stale_of("work", &v),
        true,
        "an overdue cache reads stale on the live daemon feed too"
    );
}

/// The third-party leg writes its outcomes to `third_party_status`, not the
/// OAuth `status` store the feed used to read alone. A name missing from that
/// one fell through to the mtime derivation — and an `AuthExpired` fetch writes
/// no cache, so the field came out `null`: a dead console session was
/// indistinguishable from a profile that had never been fetched. That is the
/// exact dishonesty "detect it, stop fetching, say why" was chosen to avoid.
#[test]
fn build_status_publishes_the_third_party_legs_own_status() {
    let _home = HomeSandbox::new();
    let base = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";
    let mut qwen = Profile::new("qwen".to_string(), Some(base.to_string()), None);
    qwen.provider = crate::providers::Provider::from_base_url(base);
    let config = AppConfig {
        state: AppState {
            profiles: vec!["qwen".into()],
            ..AppState::default()
        },
        profiles: vec![qwen],
    };
    let empty: HashMap<String, FetchStatus> = HashMap::new();
    let next = HashMap::new();
    let streaks = HashMap::new();

    // No cache on disk (an AuthExpired fetch writes none), so the mtime
    // derivation has nothing — the live third-party store is the only source.
    let tp = HashMap::from([("qwen".to_string(), FetchStatus::AuthExpired)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &empty,
        third_party_status: &tp,
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        v["profiles"][0]["fetch_status"], "AuthExpired",
        "a dead console session must not read as never-fetched",
    );
    // `stale` is contracted as a stuck 429 off the OAuth store and must not
    // start following the third-party leg.
    assert_eq!(v["profiles"][0]["stale"], false);

    // A third-party 429 reaches the feed too — pre-fix it published whatever the
    // cache mtime said, which is a freshness claim about a rejected poll.
    let tp = HashMap::from([("qwen".to_string(), FetchStatus::RateLimited)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &empty,
        third_party_status: &tp,
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(v["profiles"][0]["fetch_status"], "RateLimited");
}

/// The OAuth leg keeps precedence, exactly as the TUI's own merge does: a
/// hybrid profile carrying both must not have its OAuth verdict overwritten.
#[test]
fn build_status_prefers_the_oauth_leg_when_both_stores_carry_a_name() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState {
            profiles: vec!["both".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("both".to_string(), None, None)],
    };
    let status = HashMap::from([("both".to_string(), FetchStatus::Fresh)]);
    let tp = HashMap::from([("both".to_string(), FetchStatus::AuthExpired)]);
    let next = HashMap::new();
    let streaks = HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &status,
        third_party_status: &tp,
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(v["profiles"][0]["fetch_status"], "Fresh");
}

/// The fetch status a daemon publishes for `profile`, whose live OAuth status
/// reads `Fresh`, with a dead-login record written against `fingerprint`.
fn fetch_status_over_a_fresh_live_status(profile: Profile, fingerprint: u64) -> serde_json::Value {
    let name = profile.name.clone();
    crate::testutil::register_names(&[name.as_str()]);
    crate::profile_cache::write_auth_expired(&name, fingerprint);
    let config = AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    let status = HashMap::from([(name.to_string(), FetchStatus::Fresh)]);
    let next = HashMap::new();
    let streaks = HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &next,
        streaks: &streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    status_value(&config, 300_000, Some(&live), false)["profiles"][0]["fetch_status"].clone()
}

/// A refused setup token beside a stored pair: the pair keeps the `/usage`
/// poll fresh, while every session a switch starts runs on the refused token
/// it installs ahead of the pair, so the daemon says so as the single-shot
/// does.
#[test]
fn build_status_reads_a_refused_setup_token_over_a_fresh_pair() {
    let _home = HomeSandbox::new();
    let mut p = oauth_profile("minted");
    p.has_long_lived_sidecar = true;
    p.setup_token_digest = Some(0x5e7);
    assert!(crate::usage::dead_login_is_setup_token(&p));
    assert_eq!(
        fetch_status_over_a_fresh_live_status(p, 0x5e7),
        "AuthExpired"
    );
}

/// A hybrid's record is its key's, and its OAuth leg's live status keeps the
/// precedence the TUI's merge gives it.
#[test]
fn build_status_keeps_a_hybrids_fresh_oauth_leg_over_its_keys_record() {
    let _home = HomeSandbox::new();
    let mut p = oauth_profile("hybrid");
    p.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    p.api_key = Some("hybrid-key".to_string());
    let fingerprint =
        crate::usage::profile_credential_fingerprint(&p).expect("a hybrid's key fingerprint");
    assert_eq!(
        fetch_status_over_a_fresh_live_status(p, fingerprint),
        "Fresh"
    );
}

/// The daemonless surfaces (`clauth status --json`, `clauth list`) derive
/// freshness from the usage cache's mtime, so a warm cache behind a DEAD
/// console session published `fetch_status: "Fresh"` — a live measurement over
/// a credential that can never self-heal, which is the exact failure this
/// design was chosen over "keep last-known values" to avoid. The durable
/// verdict is keyed by credential fingerprint, so it can only ever say
/// "the last fetch under the credential you still hold died".
#[test]
fn build_status_reports_a_recorded_dead_credential_without_a_daemon() {
    let _home = HomeSandbox::new();
    let base = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";
    let session = |token: &str| crate::profile::ConsoleCredential {
        token: token.to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };
    let profile = |token: &str| {
        let mut p = Profile::new("qwen".to_string(), Some(base.to_string()), None);
        p.provider = crate::providers::Provider::from_base_url(base);
        p.console = Some(session(token));
        p
    };
    let config_of = |p: Profile| AppConfig {
        state: AppState {
            profiles: vec!["qwen".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    };

    // A cache written just now: the mtime derivation calls this "Fresh".
    crate::testutil::register_names(&["qwen"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("qwen"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::providers::ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: Vec::new(),
            plan: Some("lite".to_string()),
            endpoint: None,
            best_effort: false,
        },
    );
    let dead = config_of(profile("dead-token"));
    let v = status_value(&dead, 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["fetch_status"], "Fresh",
        "precondition: the mtime derivation alone calls a warm cache Fresh",
    );

    // Record the verdict against the credential the profile holds.
    let fp = crate::usage::profile_credential_fingerprint(&dead.profiles[0])
        .expect("a console-credentialed profile has a fingerprint");
    crate::profile_cache::write_auth_expired(&crate::profile::ProfileName::from("qwen"), fp);

    let v = status_value(&dead, 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["fetch_status"], "AuthExpired",
        "no daemon, warm cache, dead session — must not read as a live measurement",
    );

    // A re-login changes the credential, so the record stops applying on its
    // own. THIS is what makes persisting it safe.
    let relogged = config_of(profile("fresh-token"));
    let v = status_value(&relogged, 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["fetch_status"], "Fresh",
        "a record for a credential the profile no longer holds is inert",
    );
}

/// The record must never invent a reading for a profile nothing has fetched.
#[test]
fn build_status_leaves_a_never_fetched_profile_unknown() {
    let _home = HomeSandbox::new();
    let base = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";
    let mut p = Profile::new("cold".to_string(), Some(base.to_string()), None);
    p.provider = crate::providers::Provider::from_base_url(base);
    let config = AppConfig {
        state: AppState {
            profiles: vec!["cold".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    };
    let v = status_value(&config, 300_000, None, false);
    assert!(
        v["profiles"][0]["fetch_status"].is_null(),
        "no cache and no verdict is unknown, not a status",
    );
}

/// The published `rolling_token` is what the sidecar HOLDS — the same content
/// classification the TUI renders — never the config flag. status.json is the
/// one surface where a reader has no second source to check against, so a
/// flag-driven value would tell external readers a degraded mint is routine
/// hours-scale maintenance (or hide a rolling bearer behind a mint's 30-day
/// warning ramp).
#[test]
fn build_status_rolling_token_is_the_sidecar_content_not_the_config_flag() {
    let _home = HomeSandbox::new();
    let name = "roll-truth";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let config_with_flag = |rolling_token: bool| {
        let mut p = oauth_profile(name);
        p.rolling_token = rolling_token;
        AppConfig {
            state: AppState::default(),
            profiles: vec![p],
        }
    };
    let sidecar = |scopes: Vec<&str>, plan: Option<&str>| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-status-fixture".to_string(),
            refresh_token: None,
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: Some(scopes.into_iter().map(String::from).collect()),
            subscription_type: plan.map(String::from),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    // Flag ON, sidecar degraded onto the mint: publish the mint.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&sidecar(
            vec!["user:inference", "user:sessions:claude_code"],
            None,
        ))
        .unwrap(),
    )
    .unwrap();
    let v = status_value(&config_with_flag(true), 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["rolling_token"], false,
        "a degraded profile must publish the mint it is actually on"
    );

    // Flag OFF, sidecar holding a rolling bearer: publish the bearer.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&sidecar(
            vec!["user:inference", "user:profile"],
            Some("max"),
        ))
        .unwrap(),
    )
    .unwrap();
    let v = status_value(&config_with_flag(false), 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["rolling_token"], true,
        "what sessions actually hold outranks the flag in both directions"
    );
}

/// A mis-fill (rotating pair) publishes `rolling_token: false` even though its
/// chain-shaped scopes would scope-classify as rolling — the classifier's
/// refresh-token arm pre-empts the inference. Without it, status.json told
/// external readers "routine hours-scale maintenance" over the exact state the
/// TUI renders `[ mis-filled ]` for, on the same file, same frame.
#[test]
fn build_status_rolling_token_is_false_for_a_misfill() {
    let _home = HomeSandbox::new();
    let name = "roll-misfill";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let mut p = oauth_profile(name);
    p.rolling_token = true;
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![p],
    };
    // What a mis-fill IS: a copy of credentials.json — refresh token, chain
    // scopes, plan stamp and all.
    let misfill = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-misfill".to_string(),
            refresh_token: Some("rt-misfill".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".to_string()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&misfill).unwrap(),
    )
    .unwrap();
    let v = status_value(&config, 300_000, None, false);
    assert_eq!(
        v["profiles"][0]["rolling_token"], false,
        "a mis-fill is the state the split exists to detect, not a rolling token"
    );
}

/// The published `profiles[]` entries deserialize into [`ProfileEntry`] — the
/// typed spelling the reader (`clauth list`) derives its fields from. A field
/// the writer drops or renames reds here instead of in a reader's typed access.
#[test]
fn published_entries_deserialize_into_the_typed_contract() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    config.state.active_profile = Some("work".into());
    // Warm the cache so the entry carries real window rows.
    crate::testutil::register_names(&["work"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.4,
                resets_at: None,
            }),
            ..Default::default()
        },
    );

    let v = status_value(&config, 300_000, None, false);
    let entries: Vec<ProfileEntry> = serde_json::from_value(v["profiles"].clone()).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.name.as_str(), "work");
    assert!(entry.active);
    assert_eq!(entry.windows.len(), 1);
    assert_eq!(entry.windows[0].label, "5h");
    assert_eq!(entry.windows[0].utilization_pct, 42.4);
    // The window row's published key set, pinned like the entry's above: both
    // sides derive from one struct, so a rename compiles clean and would
    // silently change the wire shape for every external reader.
    let mut win_keys: Vec<&str> = v["profiles"][0]["windows"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    win_keys.sort_unstable();
    assert_eq!(
        win_keys,
        ["label", "read_at", "resets_at", "utilization_pct"]
    );
}

/// The typed entry carries its long-window PRESENCE label in-memory (`7d`, else
/// `30d`), so the push sender reads it off the entry instead of re-reading the
/// profile's cache every tick — and it never leaks into the published body.
#[test]
fn the_entry_carries_the_long_window_presence_label_unpublished() {
    let _home = HomeSandbox::new();
    // A monthly-only third-party account: label `30d`, one published 30d row.
    let url = "https://token-plan.maas.qwencloudapi.com/apps/anthropic";
    let mut qwen = Profile::new("qwen".to_string(), Some(url.to_string()), Some("k".into()));
    qwen.provider = crate::providers::Provider::from_base_url(url);
    crate::profile::save_profile(&qwen).expect("save the qwen profile");
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![qwen],
    };
    crate::testutil::register_names(&["qwen"]);
    crate::testutil::write_captured_third_party_cache("qwen", crate::testutil::QWEN_MONTHLY_CACHE);

    let entries = build_profile_entries(
        &config,
        config.state.refresh_interval_ms,
        None,
        false,
        &crate::claude_jobs::job_trees(),
    );
    assert_eq!(entries[0].long_window_label, Some("30d"));

    let v = status_value(&config, config.state.refresh_interval_ms, None, false);
    assert!(
        !v["profiles"][0]
            .as_object()
            .unwrap()
            .contains_key("long_window_label"),
        "the presence label is an in-memory field, never published"
    );
}

/// The codex half of the feed is ADDITIVE (decision 10): the top-level
/// `active_profile`/`wrap_off` stay the CLAUDE slots, the per-harness ones sit
/// beside them, and codex entries are APPENDED so a reader that predates codex
/// takes the prefix it always took.
#[test]
fn the_codex_surface_is_additive_and_appended() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = home.home().join(".clauth");
    crate::profile::mkdir_700(&dir).expect("mkdir .clauth");
    std::fs::write(
        dir.join("codex-profiles.toml"),
        "active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\nfallback_chain = [\"cx1\", \"cx2\"]\nwrap_off = true\n",
    )
    .expect("write codex state");

    let config = crate::profile::AppConfig {
        state: crate::profile::AppState {
            profiles: vec!["cl".into()],
            active_profile: Some("cl".into()),
            ..Default::default()
        },
        profiles: vec![crate::testutil::blank_profile(
            &crate::profile::ProfileName::from("cl"),
        )],
    };
    let v = serde_json::to_value(build_status(&config, 300_000, None, false))
        .expect("the status body serializes");

    assert_eq!(
        v["active_profile"], "cl",
        "the top-level slot stays CLAUDE's"
    );
    assert_eq!(v["wrap_off"], false, "…and so does the top-level wrap-off");
    assert_eq!(v["active_codex_profile"], "cx1");
    assert_eq!(v["codex_wrap_off"], true, "the codex slot carries its own");
    assert_eq!(
        v["codex_fallback_chain"].as_array().unwrap().len(),
        2,
        "the codex chain is published beside the claude one"
    );
    assert!(
        v["clauth_version"].as_str().is_some_and(|s| !s.is_empty()),
        "the writer names itself, so an old daemon is distinguishable from an empty roster"
    );

    let profiles = v["profiles"].as_array().unwrap();
    assert_eq!(profiles[0]["name"], "cl");
    assert_eq!(profiles[0]["harness"], "claude");
    assert_eq!(
        profiles.iter().filter(|p| p["harness"] == "codex").count(),
        2,
        "both codex accounts are entries, after the claude ones"
    );
    let cx1 = profiles.iter().find(|p| p["name"] == "cx1").expect("cx1");
    assert_eq!(
        cx1["active"], true,
        "the codex active marker is the codex slot's"
    );
    // One load feeds both halves: the entries' flags name exactly the profile
    // the top-level slot names, in one body.
    let flagged: Vec<&str> = profiles
        .iter()
        .filter(|p| p["harness"] == "codex" && p["active"] == true)
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(flagged, [v["active_codex_profile"].as_str().unwrap()]);
    assert_eq!(cx1["provider"], "openai");
    assert_eq!(
        cx1["rolling_token"], false,
        "a rolling sidecar is a claude mechanism; codex holds one chain in one auth.json"
    );
    assert!(
        cx1["tier"].is_null(),
        "no reading yet means no plan — never a fabricated Claude tier"
    );
}

/// The status feed marks an account a dead launcher's running child
/// still spends live — the row's marker is gone, and the recorded child is the
/// session's only trace.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn status_marks_an_orphaned_sessions_account_live() {
    let home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState {
            profiles: vec!["work".into()],
            active_profile: Some("work".into()),
            ..Default::default()
        },
        profiles: vec![crate::testutil::blank_profile(
            &crate::profile::ProfileName::from("work"),
        )],
    };
    let child = crate::testutil::spawn_parked(home.home(), None, &["parked-claude"]);
    let row = crate::live_sessions::LiveSession {
        session_id: "7113-0".to_string(),
        start_profile: "work".to_string(),
        harness: crate::harness::Harness::Claude,
        pid: 9_999_999,
        claude_pid: Some(child.0.id()),
        claude_proc_start: crate::testutil::proc_start_of(child.0.id()),
        host_token: None,
        launch_families: None,
        started_at: 1,
        cwd: None,
        isolated: false,
        follows_chain: false,
        chain: None,
        intended_member: None,
        chain_cursor: None,
        credit_leave: false,
        credit_leave_aware: false,
        current_member: None,
        member_claude_account: None,
        last_swap_at: None,
        launch_store: None,
        boot_transport: None,
        is_delegate: false,
        background: false,
        background_hold: false,
        visited_members: vec![],
    };
    crate::live_sessions::register(&row).expect("register the row");

    let entries = build_profile_entries(
        &config,
        config.state.refresh_interval_ms,
        None,
        false,
        &crate::claude_jobs::job_trees(),
    );
    assert_eq!(entries.len(), 1, "one configured account");
    assert!(
        entries[0].has_live_session,
        "the orphaned account reads live"
    );
}

/// The codex `tier`: the plan a poll cached is authoritative, the id_token's
/// `chatgpt_plan_type` claim stands in while no poll has answered (settled
/// question 5), and no claim plus no cache stays `null`. `auth_status` reads
/// `broken` off the quarantine record ahead of the cache-derived grades.
#[test]
fn codex_entries_fall_back_to_the_id_token_plan_and_publish_broken() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["claimed", "polled", "bare", "dead"]);
    let with_plan = |plan: &str| {
        let id_token = crate::testutil::codex_jwt(&format!(
            r#"{{"https://api.openai.com/auth":{{"chatgpt_account_id":"acc","chatgpt_plan_type":"{plan}"}}}}"#
        ));
        format!(
            r#"{{"tokens":{{"id_token":"{id_token}","access_token":"at","refresh_token":"rt"}}}}"#
        )
    };
    // Captured, never polled: the claim (normalized like the live plan).
    crate::testutil::write_codex_store("claimed", &with_plan(" Plus "));
    // Polled: the cache wins over a claim that disagrees.
    crate::testutil::write_codex_store("polled", &with_plan("plus"));
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("polled"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::map_codex_usage(
            r#"{"plan_type":"pro","rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#,
            crate::usage::now_epoch_secs(),
        )
        .expect("maps"),
    );
    // No claim, no cache.
    crate::testutil::write_codex_store(
        "bare",
        r#"{"tokens":{"access_token":"at","refresh_token":"rt"}}"#,
    );
    // A chain the server declared dead.
    crate::testutil::write_codex_store(
        "dead",
        &crate::testutil::codex_auth_body(&crate::testutil::jwt_with_exp(1_700_000_060), "rt.a"),
    );
    let invalidated = |_t: &str| -> Result<
        crate::codex_auth::CodexTokenResponse,
        crate::codex_auth::CodexRefreshError,
    > { Err(crate::codex_auth::CodexRefreshError::Dead("invalidated")) };
    assert_eq!(
        crate::codex_auth::standby_pass(
            "dead",
            1_700_000_000_000,
            "2026-08-13T00:00:00Z".into(),
            &invalidated,
            &crate::testutil::fresh_activity(),
            &std::sync::atomic::AtomicBool::new(false)
        ),
        crate::codex_auth::StandbyOutcome::Failed
    );

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = build_codex_entries(&codex, 300_000, true);
    let by_name = |name: &str| {
        entries
            .iter()
            .find(|e| e.name.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
    };
    assert_eq!(by_name("claimed").tier.as_deref(), Some("plus"));
    assert_eq!(by_name("claimed").auth_status, "unknown");
    assert_eq!(by_name("polled").tier.as_deref(), Some("pro"));
    assert_eq!(by_name("polled").auth_status, "ok");
    assert_eq!(by_name("bare").tier, None);
    assert_eq!(by_name("dead").auth_status, "broken");
    assert_eq!(by_name("dead").tier, None);
}

/// The feed must publish the queue the ELECTION is running, not a wider one.
/// `auto_start_queue_members` drops switch-grade kick-blocked profiles, and the
/// scheduler and the TUI both supply that set — the feed used to pass an empty
/// one, so a blocked account kept a position and inflated `N` for as long as
/// the limiter's advertised ceiling stood (hours, not the "one poll" the code
/// claimed). Every OTHER member's `next_open_at` is then computed off the wrong
/// `5h / N` and reads earlier than the gap actually applied (review round 4).
///
/// Both legs, because the two surfaces read the set from different places: a
/// live daemon passes its in-memory blocks through `LiveSignals`, and the
/// daemonless `status --json` re-derives them from the same `kick_block.json`
/// caches the scheduler writes through — on the same `kick_block_switch_grade`
/// predicate, which the third profile below pins by NOT being excluded.
#[test]
fn build_status_auto_start_queue_drops_switch_grade_kick_blocked_members() {
    use crate::profile_cache::{KICK_BLOCK_CACHE_FILE, write_profile_cache};
    use crate::usage::KickBlock;
    let _home = HomeSandbox::new();
    let queued = |name: &str| {
        let mut p = oauth_profile(name);
        p.auto_start = true;
        p
    };
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec!["a".into(), "b".into(), "c".into()],
            auto_start_queue: true,
            ..AppState::default()
        },
        profiles: vec![queued("a"), queued("b"), queued("c")],
    };
    let queue_of = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .expect("profile published")["auto_start_queue"]
            .clone()
    };

    // Live leg: the scheduler's own blocked set, handed over.
    let empty_status = std::collections::HashMap::new();
    let empty_next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let anchor = 1_780_000_000i64;
    let blocked = [crate::profile::ProfileName::from("b")];
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: Some(anchor),
        queue_blocked: &blocked,
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert!(
        queue_of(&v, "b").is_null(),
        "a kick-blocked member holds no published slot, as it holds none in the election"
    );
    assert_eq!(queue_of(&v, "a")["position"], 1);
    assert_eq!(
        queue_of(&v, "c")["position"],
        2,
        "the members behind it close up rather than leaving a hole"
    );
    // The N the estimate is sized from, which is the half of this that a
    // position assertion alone would miss.
    let published = queue_of(&v, "a")["next_open_at"]
        .as_str()
        .expect("an anchored queue publishes a next-open stamp")
        .to_string();
    assert_eq!(
        crate::usage::iso_to_epoch_secs(&published),
        Some(anchor + crate::usage::queue_gap_secs(2, 300_000)),
        "the gap is 5h/2, not the 5h/3 an un-excluded member would publish"
    );

    // Daemonless leg: the same verdict re-derived from disk. `c` gets a block
    // that is NOT switch-grade (one 429, no `rejected`), so the predicate is
    // pinned in both directions by the same run.
    crate::testutil::register_names(&["a", "b", "c"]);
    let far_ahead = crate::usage::now_epoch_secs() + 3600;
    write_profile_cache(
        &crate::profile::ProfileName::from("b"),
        KICK_BLOCK_CACHE_FILE,
        &KickBlock {
            streak: 2,
            rejected: true,
            until: Some(far_ahead),
            next_retry: far_ahead,
        },
    );
    write_profile_cache(
        &crate::profile::ProfileName::from("c"),
        KICK_BLOCK_CACHE_FILE,
        &KickBlock {
            streak: 1,
            rejected: false,
            until: Some(far_ahead),
            next_retry: far_ahead,
        },
    );
    let v = status_value(&config, 300_000, None, false);
    assert!(
        queue_of(&v, "b").is_null(),
        "`status --json` reads the same block off `kick_block.json`"
    );
    assert_eq!(queue_of(&v, "a")["position"], 1);
    assert_eq!(
        queue_of(&v, "c")["position"],
        2,
        "a burst 429 is not switch-grade and never costs a queue slot"
    );
}

/// Daemonless `status --json` drops a canceled account off the disk plan:
/// `usage_cache.json`'s `plan` carries the canceled status, and the single-shot
/// reader keys its queue exclusion on it (no store, no `Profile` reading field).
#[test]
fn daemonless_status_drops_a_canceled_account_from_its_usage_cache() {
    use crate::profile_cache::write_profile_cache;
    use crate::usage::{PlanInfo, UsageInfo};
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["a", "b"]);
    let queued = |name: &str| {
        let mut p = oauth_profile(name);
        p.auto_start = true;
        p
    };
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec!["a".into(), "b".into()],
            auto_start_queue: true,
            ..AppState::default()
        },
        profiles: vec![queued("a"), queued("b")],
    };
    write_profile_cache(
        &ProfileName::from("a"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &UsageInfo {
            plan: Some(PlanInfo {
                subscription_status: Some("canceled".to_string()),
                ..PlanInfo::default()
            }),
            ..UsageInfo::default()
        },
    );
    let queue_of = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .expect("profile published")["auto_start_queue"]
            .clone()
    };
    let v = status_value(&config, 300_000, None, false);
    assert!(
        queue_of(&v, "a").is_null(),
        "`status --json` drops the canceled account off its disk plan"
    );
    assert_eq!(
        queue_of(&v, "b")["position"],
        1,
        "the survivor closes up to position 1"
    );
}

/// Daemonless `status --json` drops an account its organization refuses off
/// the disk plan the same way, and the survivor closes up. The control: with no
/// refusal on that plan the account keeps its place.
#[test]
fn daemonless_status_drops_an_organization_refused_account_from_its_usage_cache() {
    use crate::profile_cache::write_profile_cache;
    use crate::usage::{PlanInfo, UsageInfo};
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["a", "b"]);
    let queued = |name: &str| {
        let mut p = oauth_profile(name);
        p.auto_start = true;
        p
    };
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec!["a".into(), "b".into()],
            auto_start_queue: true,
            ..AppState::default()
        },
        profiles: vec![queued("a"), queued("b")],
    };
    let write_plan = |status: Option<&str>| {
        write_profile_cache(
            &ProfileName::from("a"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &UsageInfo {
                plan: Some(PlanInfo {
                    subscription_status: status.map(str::to_string),
                    ..PlanInfo::default()
                }),
                ..UsageInfo::default()
            },
        );
    };
    let queue_of = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .expect("profile published")["auto_start_queue"]
            .clone()
    };
    write_plan(None);
    let v = status_value(&config, 300_000, None, false);
    assert_eq!(
        queue_of(&v, "a")["position"],
        1,
        "control: an unrefused plan keeps its place"
    );
    write_plan(Some(crate::usage::ORG_REFUSED_STATUS));
    let v = status_value(&config, 300_000, None, false);
    assert!(
        queue_of(&v, "a").is_null(),
        "`status --json` drops the account its organization refuses"
    );
    assert_eq!(
        queue_of(&v, "b")["position"],
        1,
        "the survivor closes up to position 1"
    );
}

/// Byte-parity pin for the `fallback` object: key order, `None` → `null`,
/// `Some` → the object, and a threshold with more significant digits than `f32`
/// carries so a narrowing of the field changes the bytes.
#[test]
fn fallback_object_matches_legacy_json_bytes() {
    let typed = Some(Fallback {
        position: 1,
        threshold: 92.345678901,
        armed: true,
    });
    assert_eq!(
        serde_json::to_string(&typed).unwrap(),
        r#"{"position":1,"threshold":92.345678901,"armed":true}"#,
    );

    let none: Option<Fallback> = None;
    assert_eq!(serde_json::to_string(&none).unwrap(), "null");
}

/// Byte-parity pin for the third-party availability object, `Some` and `None`.
#[test]
fn third_party_availability_matches_legacy_json_bytes() {
    let typed = Some(ThirdPartyAvailability { available: true });
    let legacy = serde_json::json!({"available": true});
    assert_eq!(
        serde_json::to_string(&typed).unwrap(),
        serde_json::to_string(&legacy).unwrap(),
    );

    let none: Option<ThirdPartyAvailability> = None;
    assert_eq!(serde_json::to_string(&none).unwrap(), "null");
}

/// Byte-parity pin for the full body including `profiles[]`: field order equals
/// the published key order, `Option` fields emit a present `null` when absent,
/// and one entry pins every optional field `Some` while another pins them
/// `None`/empty.
#[test]
fn status_body_matches_legacy_json_bytes() {
    let body = StatusBody {
        schema: 2,
        generated_at: "2026-09-13T00:00:00Z".to_string(),
        active_profile: Some("work".to_string()),
        pending_switch: Some("later".to_string()),
        wrap_off: true,
        active_codex_profile: Some("cx".to_string()),
        codex_fallback_chain: vec!["cx".into()],
        codex_wrap_off: true,
        refresh_interval_ms: 300_000,
        clauth_version: "9.9.9".to_string(),
        gateway: None,
        proxies: Vec::new(),
        tps: None,
        credit_billed_families: vec!["fable".to_string(), "mythos".to_string()],
        binary_replaced: true,
        binary_removed: true,
        listen: Some(ListenSlot {
            host: "box.example.net".to_string(),
            port: 8443,
        }),
        profiles: vec![
            ProfileEntry {
                name: "all-some".into(),
                active: true,
                rolling_token: true,
                provider: "anthropic".to_string(),
                base_url: Some("https://api.anthropic.com".to_string()),
                tier: Some("Max 5x".to_string()),
                harness: "claude".to_string(),
                has_live_session: true,
                auth_status: "ok".to_string(),
                fetch_status: Some("Fresh".to_string()),
                stale: true,
                alert_stale: true,
                fetched_at: Some("2026-09-13T00:00:00Z".to_string()),
                next_refresh_at: Some("2026-09-13T00:05:00Z".to_string()),
                auto_start: true,
                auto_start_queue: Some(QueueEntry {
                    position: 1,
                    next_open_at: Some("2026-09-13T00:05:00Z".to_string()),
                }),
                bell_threshold: Some(92.345678901),
                fallback: Some(Fallback {
                    position: 1,
                    threshold: 92.345678901,
                    armed: true,
                }),
                windows: vec![
                    Window {
                        label: "5h".to_string(),
                        utilization_pct: 42.123456789,
                        resets_at: Some("2026-09-13T05:00:00Z".to_string()),
                        read_at: Some("2026-09-12T23:59:00Z".to_string()),
                    },
                    Window {
                        label: "7d".to_string(),
                        utilization_pct: 13.123456789,
                        resets_at: None,
                        read_at: None,
                    },
                ],
                long_window_label: Some("7d"),
                third_party: Some(ThirdPartyAvailability { available: true }),
                spend: Some(CapBlock {
                    enabled: true,
                    percent: Some(62.0),
                }),
                extra_usage: Some(CapBlock {
                    enabled: true,
                    percent: Some(12.428),
                }),
                credit_capped: false,
                limit_resets: Some(3),
                limit_resets_read_at: Some("2026-09-12T23:40:00+00:00".to_string()),
                disabled: false,
                plan_end: Some(PlanEndEntry {
                    kind: "renews".to_string(),
                    date: "2026-10-15".to_string(),
                }),
            },
            ProfileEntry {
                name: "all-none".into(),
                active: false,
                rolling_token: false,
                provider: "anthropic".to_string(),
                base_url: None,
                tier: None,
                harness: "claude".to_string(),
                has_live_session: false,
                auth_status: "ok".to_string(),
                fetch_status: None,
                stale: false,
                alert_stale: false,
                fetched_at: None,
                next_refresh_at: None,
                auto_start: false,
                auto_start_queue: None,
                bell_threshold: None,
                fallback: None,
                windows: vec![],
                long_window_label: None,
                third_party: None,
                spend: None,
                extra_usage: None,
                credit_capped: false,
                limit_resets: None,
                limit_resets_read_at: None,
                disabled: false,
                plan_end: None,
            },
            ProfileEntry {
                name: "null-stamp".into(),
                active: false,
                rolling_token: false,
                provider: "anthropic".to_string(),
                base_url: None,
                tier: None,
                harness: "codex".to_string(),
                has_live_session: false,
                auth_status: "ok".to_string(),
                fetch_status: None,
                stale: false,
                alert_stale: false,
                fetched_at: None,
                next_refresh_at: None,
                auto_start: true,
                auto_start_queue: Some(QueueEntry {
                    position: 2,
                    next_open_at: None,
                }),
                bell_threshold: None,
                fallback: None,
                windows: vec![],
                long_window_label: None,
                third_party: None,
                spend: None,
                extra_usage: None,
                credit_capped: false,
                limit_resets: None,
                limit_resets_read_at: None,
                disabled: false,
                plan_end: None,
            },
        ],
    };
    let expected = concat!(
        r#"{"schema":2,"generated_at":"2026-09-13T00:00:00Z","active_profile":"work","#,
        r#""pending_switch":"later","wrap_off":true,"active_codex_profile":"cx","#,
        r#""codex_fallback_chain":["cx"],"codex_wrap_off":true,"refresh_interval_ms":300000,"#,
        r#""clauth_version":"9.9.9","gateway":null,"proxies":[],"tps":null,"#,
        r#""credit_billed_families":["fable","mythos"],"binary_replaced":true,"binary_removed":true,"listen":{"host":"box.example.net","port":8443},"profiles":["#,
        r#"{"name":"all-some","active":true,"rolling_token":true,"provider":"anthropic","#,
        r#""base_url":"https://api.anthropic.com","tier":"Max 5x","harness":"claude","has_live_session":true,"#,
        r#""auth_status":"ok","fetch_status":"Fresh","stale":true,"fetched_at":"2026-09-13T00:00:00Z","#,
        r#""next_refresh_at":"2026-09-13T00:05:00Z","auto_start":true,"#,
        r#""auto_start_queue":{"position":1,"next_open_at":"2026-09-13T00:05:00Z"},"#,
        r#""bell_threshold":92.345678901,"fallback":{"position":1,"threshold":92.345678901,"armed":true},"#,
        r#""windows":[{"label":"5h","utilization_pct":42.123456789,"resets_at":"2026-09-13T05:00:00Z","read_at":"2026-09-12T23:59:00Z"},"#,
        r#"{"label":"7d","utilization_pct":13.123456789,"resets_at":null,"read_at":null}],"#,
        r#""third_party":{"available":true},"spend":{"enabled":true,"percent":62.0},"#,
        r#""extra_usage":{"enabled":true,"percent":12.428},"credit_capped":false,"limit_resets":3,"#,
        r#""limit_resets_read_at":"2026-09-12T23:40:00+00:00","disabled":false,"#,
        r#""plan_end":{"kind":"renews","date":"2026-10-15"}},"#,
        r#"{"name":"all-none","active":false,"rolling_token":false,"provider":"anthropic","#,
        r#""base_url":null,"tier":null,"harness":"claude","has_live_session":false,"auth_status":"ok","#,
        r#""fetch_status":null,"stale":false,"fetched_at":null,"next_refresh_at":null,"#,
        r#""auto_start":false,"auto_start_queue":null,"bell_threshold":null,"fallback":null,"#,
        r#""windows":[],"third_party":null,"spend":null,"extra_usage":null,"credit_capped":false,"limit_resets":null,"#,
        r#""limit_resets_read_at":null,"disabled":false,"plan_end":null},"#,
        r#"{"name":"null-stamp","active":false,"rolling_token":false,"provider":"anthropic","#,
        r#""base_url":null,"tier":null,"harness":"codex","has_live_session":false,"auth_status":"ok","#,
        r#""fetch_status":null,"stale":false,"fetched_at":null,"next_refresh_at":null,"#,
        r#""auto_start":true,"auto_start_queue":{"position":2,"next_open_at":null},"#,
        r#""bell_threshold":null,"fallback":null,"windows":[],"third_party":null,"spend":null,"#,
        r#""extra_usage":null,"credit_capped":false,"limit_resets":null,"#,
        r#""limit_resets_read_at":null,"disabled":false,"plan_end":null}]}"#,
    );
    assert_eq!(serde_json::to_string(&body).unwrap(), expected);

    let body = StatusBody {
        schema: 2,
        generated_at: "2026-09-13T00:00:00Z".to_string(),
        active_profile: None,
        pending_switch: None,
        wrap_off: false,
        active_codex_profile: None,
        codex_fallback_chain: vec![],
        codex_wrap_off: false,
        refresh_interval_ms: 60_000,
        clauth_version: "9.9.9".to_string(),
        gateway: None,
        proxies: Vec::new(),
        tps: None,
        credit_billed_families: Vec::new(),
        binary_replaced: false,
        binary_removed: false,
        listen: None,
        profiles: vec![],
    };
    let expected = concat!(
        r#"{"schema":2,"generated_at":"2026-09-13T00:00:00Z","active_profile":null,"#,
        r#""pending_switch":null,"wrap_off":false,"active_codex_profile":null,"#,
        r#""codex_fallback_chain":[],"codex_wrap_off":false,"refresh_interval_ms":60000,"#,
        r#""clauth_version":"9.9.9","gateway":null,"proxies":[],"tps":null,"#,
        r#""credit_billed_families":[],"binary_replaced":false,"binary_removed":false,"listen":null,"profiles":[]}"#,
    );
    assert_eq!(serde_json::to_string(&body).unwrap(), expected);
}

/// The single-shot `next_open_at` must be the history-derived anchor's stamp,
/// not a `null` and not a live-anchor leftover. Its own test rather than the
/// canary's presence guard, so a `None => None` regression at the single-shot
/// match arm fails as a value mismatch, not a fixture message.
#[test]
fn status_body_derives_the_single_shot_queue_anchor_from_usage_history() {
    let _home = HomeSandbox::new();
    let now_secs = crate::usage::now_epoch_secs();
    let mut p = Profile::new("anchor-history".to_string(), None, None);
    p.auto_start = true;
    p.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "anchor-history-access".to_string(),
            refresh_token: Some("anchor-history-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: Some("max".to_string()),
            ..OAuthToken::default_extra()
        }),
    });
    save_profile(&p).unwrap();
    crate::profile::save_app_state(&AppState {
        profiles: vec![p.name.clone()],
        auto_start_queue: true,
        ..AppState::default()
    })
    .unwrap();

    // Two polls 90s apart over one unchanged 5h window, written through the
    // real history writer: the span pass confirms an open, so the anchor
    // derives from the series rather than reading as cold history.
    let window = |utilization: f64, hours: i64| crate::usage::UsageWindow {
        utilization,
        resets_at: Some(crate::usage::epoch_secs_to_iso(now_secs + hours * 3600)),
    };
    let reading = |utilization: f64| crate::usage::UsageInfo {
        five_hour: Some(window(utilization, 3)),
        ..Default::default()
    };
    let first = reading(40.0);
    crate::profile::append_usage_sample_at(&p.name, None, &first, (now_secs - 150) as u64 * 1000);
    crate::profile::append_usage_sample_at(
        &p.name,
        Some(&first),
        &reading(42.0),
        (now_secs - 60) as u64 * 1000,
    );

    let config = crate::profile::load_config().unwrap();
    let interval_ms = 300_000u64;
    let members = crate::usage::auto_start_queue_members(
        &config,
        &[],
        |n| {
            config
                .find(n)
                .is_some_and(crate::profile_json::is_canceled_cached)
        },
        crate::usage::no_five_hour_limit_cached,
    );
    let anchor = crate::usage::history_anchor(
        &config
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>(),
    );
    let expected = crate::usage::next_queue_open_secs(anchor, members.len(), interval_ms)
        .map(crate::usage::epoch_secs_to_iso);

    let body = build_status(&config, interval_ms, None, false);
    let queue = body
        .profiles
        .iter()
        .find(|e| e.name.as_str() == "anchor-history")
        .and_then(|e| e.auto_start_queue.as_ref())
        .expect("queue member publishes its slot");
    assert_eq!(
        queue.next_open_at, expected,
        "the single-shot queue stamp must be the history anchor plus the queue gap"
    );
    assert!(
        expected.is_some(),
        "history never anchored the queue (test would be vacuous)"
    );
}

/// Threat-model design defect 4: "`status.json` carries no secret" was asserted,
/// never enforced against the serialized body. Plant a unique marker in every
/// credential slot a real writer fills and write every cache the builder reads,
/// then prove no marker reaches the typed body (single-shot or live-signal), the
/// feed, or the file the writer publishes.
#[test]
fn status_body_never_leaks_a_credential() {
    let home = HomeSandbox::new();
    let now = crate::usage::now_ms() as i64;

    // One marker per slot, so an assertion message names the slot a leak came
    // from instead of blaming a shared string.
    let oauth_access = "clauth-canary-oauth-access-7f3a";
    let oauth_refresh = "clauth-canary-oauth-refresh-7f3a";
    let oauth_extra = "clauth-canary-oauth-extra-7f3a";
    let api_key = "clauth-canary-api-key-7f3a";
    let console = "clauth-canary-console-7f3a";
    let env_auth = "clauth-canary-env-auth-7f3a";
    let env_second = "clauth-canary-env-second-7f3a";
    let session = "clauth-canary-session-7f3a";
    let mcp = "clauth-canary-mcp-7f3a";
    let kick_access = "clauth-canary-kick-access-7f3a";
    let kick_refresh = "clauth-canary-kick-refresh-7f3a";

    let mut oauth = Profile::new("canary-oauth".to_string(), None, None);
    oauth.auto_start = true;
    let mut oauth_token = OAuthToken {
        access_token: oauth_access.to_string(),
        refresh_token: Some(oauth_refresh.to_string()),
        expires_at: Some(now),
        scopes: None,
        subscription_type: Some("max".to_string()),
        extra: serde_json::Map::new(),
    };
    oauth_token
        .extra
        .insert("canaryExtraKey".to_string(), serde_json::json!(oauth_extra));
    oauth.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(oauth_token),
    });
    save_profile(&oauth).unwrap();

    let mut api = Profile::new(
        "canary-api".to_string(),
        Some("https://api.anthropic.com".to_string()),
        Some(api_key.to_string()),
    );
    api.console = Some(crate::profile::ConsoleCredential {
        token: console.to_string(),
        site: crate::profile::ConsoleSite::Domestic,
        region: "cn-beijing".to_string(),
    });
    api.env
        .insert("ANTHROPIC_AUTH_TOKEN".to_string(), env_auth.to_string());
    api.env
        .insert("CLAUTH_CANARY_ENV".to_string(), env_second.to_string());
    save_profile(&api).unwrap();

    // A second queue member, so the kick block below excludes a planted name
    // from the single-shot queue while `canary-oauth` keeps its slot.
    let mut kick = Profile::new("canary-kick".to_string(), None, None);
    kick.auto_start = true;
    kick.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: kick_access.to_string(),
            refresh_token: Some(kick_refresh.to_string()),
            expires_at: Some(now),
            scopes: None,
            subscription_type: Some("max".to_string()),
            ..OAuthToken::default_extra()
        }),
    });
    save_profile(&kick).unwrap();

    // The setup-token capture slot, written through its own persistence fn.
    crate::claude::write_session_token(&oauth.name, session, now).unwrap();

    // The MCP park writer persists only for a profile the on-disk record
    // carries (`write_profile_cache` checks profiles.toml), so register both
    // profiles before planting. The active profile, the fallback chain and the
    // auto-start queue put a planted name on the builder's active, chain and
    // queue arms.
    crate::profile::save_app_state(&AppState {
        active_profile: Some(oauth.name.clone()),
        profiles: vec![oauth.name.clone(), api.name.clone(), kick.name.clone()],
        fallback_chain: vec![oauth.name.clone(), api.name.clone()],
        auto_start_queue: true,
        ..AppState::default()
    })
    .unwrap();

    // The durable dead-credential verdict and a live session for the planted
    // api-key profile, so the builder's `recorded_expired` and
    // `has_live_session` arms run over a planted name (each carries its own
    // presence guard below). Both land after `save_app_state` — the record's
    // writer checks `profiles.toml`, and the session dir resolves under this
    // sandbox.
    let api_fp = crate::usage::profile_credential_fingerprint(&api).expect("api fingerprint");
    crate::profile_cache::write_auth_expired(&api.name, api_fp);
    let _api_live = crate::testutil::arm_live_session(home.home(), "canary-api");

    // The parked MCP logins slot, written through its real park writer.
    let mcp_store = crate::profile::clauth_dir()
        .unwrap()
        .join("canary-mcp-store.json");
    std::fs::write(
        &mcp_store,
        serde_json::json!({ "mcpOAuth": { "linear": { "accessToken": mcp } } }).to_string(),
    )
    .unwrap();
    crate::claude::park_mcp_logins_from_store(&oauth.name, &mcp_store);
    let parked = crate::profile_cache::load_profile_cache::<serde_json::Value>(
        &oauth.name,
        crate::profile_cache::MCP_LOGINS_FILE,
    )
    .expect("park writer landed the mcpOAuth block");

    // Every cache the builder reads, written through the crate's real writers
    // with ordinary content, so each cache-gated branch runs over a planted
    // profile. Two history polls 90s apart over one 5h window are what the
    // single-shot queue anchor derives from.
    let now_secs = crate::usage::now_epoch_secs();
    let window = |utilization: f64, hours: i64| crate::usage::UsageWindow {
        utilization,
        resets_at: Some(crate::usage::epoch_secs_to_iso(now_secs + hours * 3600)),
    };
    let reading = |utilization: f64| crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            tier: crate::usage::PlanTier::Pro,
            plan_display_name: None,
            subscription_status: Some("active".to_string()),
            codex_plan: None,
            email: None,
        }),
        five_hour: Some(window(utilization, 3)),
        seven_day: Some(window(13.0, 72)),
        fetched_at: Some((now - 60_000) as u64),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &oauth.name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &reading(42.0),
    );
    let first = reading(40.0);
    crate::profile::append_usage_sample_at(
        &oauth.name,
        None,
        &first,
        (now_secs - 150) as u64 * 1000,
    );
    crate::profile::append_usage_sample_at(
        &oauth.name,
        Some(&first),
        &reading(42.0),
        (now_secs - 60) as u64 * 1000,
    );
    crate::profile_cache::write_profile_cache(
        &api.name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::providers::ThirdPartyStats {
            is_available: true,
            rows: vec![],
            bars: vec![crate::providers::UsageBar {
                label: crate::usage::LABEL_5H.to_string(),
                pct: 25.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(now_secs + 2 * 3600)),
                used: None,
                total: None,
                inference_quota: false,
            }],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );
    crate::profile_cache::write_profile_cache(
        &kick.name,
        crate::profile_cache::KICK_BLOCK_CACHE_FILE,
        &crate::usage::KickBlock {
            streak: 2,
            rejected: true,
            until: Some(now_secs + 3600),
            next_retry: now_secs + 3600,
        },
    );

    // Reload through the crate's own config loader, so the builder reads what the
    // loader fills from disk rather than the hand-built profiles.
    let config = crate::profile::load_config().unwrap();

    let body_none = build_status(&config, 300_000, None, true);
    let body_none_str =
        String::from_utf8_lossy(&serde_json::to_vec_pretty(&body_none).unwrap()).into_owned();

    // Live-signal path: non-empty maps for both planted names, a stuck 429
    // streak, a pending switch naming one, a queue anchor and a blocked list,
    // so a leak that fires only for the active profile or only under live
    // signals is caught.
    let oauth_p = config
        .profiles
        .iter()
        .find(|p| p.name.as_str() == "canary-oauth")
        .unwrap();
    let api_p = config
        .profiles
        .iter()
        .find(|p| p.name.as_str() == "canary-api")
        .unwrap();
    let status_map = HashMap::from([("canary-oauth".to_string(), FetchStatus::RateLimited)]);
    let third_party_map = HashMap::from([("canary-api".to_string(), FetchStatus::Cached)]);
    let next_refresh_map = HashMap::from([
        (
            FetchLeg::for_profile(oauth_p).key(oauth_p.name.clone()),
            now as u64,
        ),
        (
            FetchLeg::for_profile(api_p).key(api_p.name.clone()),
            now as u64,
        ),
    ]);
    let streaks_map = HashMap::from([("canary-oauth".to_string(), u32::MAX)]);
    let blocked: Vec<ProfileName> = vec!["canary-api".into()];
    let live = LiveSignals {
        fetches_here: true,
        status: &status_map,
        third_party_status: &third_party_map,
        third_party_streaks: &Default::default(),
        next_refresh: &next_refresh_map,
        streaks: &streaks_map,
        pending_switch: Some("canary-api"),
        queue_anchor: Some(now / 1000),
        queue_blocked: &blocked,
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let body_live = build_status(&config, 300_000, Some(&live), true);
    let body_live_str =
        String::from_utf8_lossy(&serde_json::to_vec_pretty(&body_live).unwrap()).into_owned();

    let feed = crate::daemon::status_feed_json(&config, Some(&live), Some("2026-09-13T00:00:00Z"))
        .unwrap();
    let feed_str = String::from_utf8_lossy(&feed).into_owned();

    // And the literal file that writer publishes.
    crate::daemon::write_status_json(&feed);
    let published =
        std::fs::read(crate::profile::clauth_dir().unwrap().join("status.json")).unwrap();
    let published_str = String::from_utf8_lossy(&published).into_owned();

    // Each cache must reach its branch, or its part of the canary proves nothing.
    let entry = |body: &StatusBody, name: &str| {
        body.profiles
            .iter()
            .find(|e| e.name.as_str() == name)
            .cloned()
            .expect("planted profile published")
    };
    let oauth_entry = entry(&body_none, "canary-oauth");
    assert!(
        oauth_entry.fetched_at.is_some() && !oauth_entry.windows.is_empty(),
        "usage cache never reached the build (canary would be vacuous)"
    );
    assert_eq!(
        oauth_entry.tier,
        crate::usage::PlanTier::Pro.short_label(),
        "cached plan never reached the build (canary would be vacuous)"
    );
    assert!(
        oauth_entry
            .auto_start_queue
            .is_some_and(|q| q.next_open_at.is_some()),
        "usage history never anchored the single-shot queue (canary would be vacuous)"
    );
    let api_entry = entry(&body_none, "canary-api");
    assert!(
        api_entry.third_party.is_some() && !api_entry.windows.is_empty(),
        "third-party cache never reached the build (canary would be vacuous)"
    );
    assert_eq!(
        api_entry.fetch_status.as_deref(),
        Some("AuthExpired"),
        "recorded dead-credential verdict never reached the build (canary would be vacuous)"
    );
    assert!(
        api_entry.has_live_session,
        "live session never reached the build (canary would be vacuous)"
    );
    assert!(
        entry(&body_none, "canary-kick").auto_start_queue.is_none()
            && entry(&body_live, "canary-kick").auto_start_queue.is_some(),
        "kick block never reached the single-shot build (canary would be vacuous)"
    );

    // Each slot's marker as the reloaded state carries it: a marker missing
    // here would make its absence from the outputs prove nothing.
    let login_of = |name: &str| {
        let p = config
            .profiles
            .iter()
            .find(|p| p.name.as_str() == name)
            .unwrap();
        let login = p
            .credentials
            .as_ref()
            .and_then(|c| c.claude_ai_oauth.as_ref());
        serde_json::to_string(login.unwrap()).unwrap()
    };
    let planted = [
        login_of("canary-oauth"),
        login_of("canary-kick"),
        format!(
            "{:?} {:?} {:?}",
            api_p.api_key,
            api_p.console.as_ref().map(|c| &c.token),
            api_p.env
        ),
        crate::claude::sidecar_summary(&oauth_p.name)
            .map(|(_, t)| t.access_token)
            .unwrap_or_default(),
        parked.to_string(),
    ]
    .join("\n");

    let markers: [(&str, &str); 11] = [
        ("oauth access_token", oauth_access),
        ("oauth refresh_token", oauth_refresh),
        ("oauth extra", oauth_extra),
        ("kick oauth access_token", kick_access),
        ("kick oauth refresh_token", kick_refresh),
        ("api_key", api_key),
        ("console token", console),
        ("env ANTHROPIC_AUTH_TOKEN", env_auth),
        ("env second key", env_second),
        ("session token", session),
        ("parked mcp login", mcp),
    ];
    for (slot, marker) in markers {
        assert!(
            planted.contains(marker),
            "{slot} marker never reached its slot (canary would be vacuous)"
        );
        assert!(
            !body_none_str.contains(marker),
            "{slot} marker leaked into the single-shot body"
        );
        assert!(
            !body_live_str.contains(marker),
            "{slot} marker leaked into the live-signal body"
        );
        assert!(
            !feed_str.contains(marker),
            "{slot} marker leaked into the feed"
        );
        assert!(
            !published_str.contains(marker),
            "{slot} marker leaked into the published status.json"
        );
    }

    // The apiKeyHelper command CC runs per request, built through the crate's
    // real settings builder for a planted api-key profile, then asserted absent
    // from every output.
    let settings = crate::claude::build_claude_settings_json(None, api_p, &[]).unwrap();
    let helper = serde_json::from_str::<serde_json::Value>(&settings).unwrap()["apiKeyHelper"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        !helper.is_empty(),
        "apiKeyHelper was not built (canary would be vacuous)"
    );
    // Every output is JSON, so a leaked helper appears escaped: a Windows exe
    // path carries backslashes and may carry quotes.
    let escaped = serde_json::to_string(&helper).unwrap();
    let helper = &escaped[1..escaped.len() - 1];
    assert!(
        !body_none_str.contains(helper),
        "apiKeyHelper leaked into the single-shot body"
    );
    assert!(
        !body_live_str.contains(helper),
        "apiKeyHelper leaked into the live-signal body"
    );
    assert!(
        !feed_str.contains(helper),
        "apiKeyHelper leaked into the feed"
    );
    assert!(
        !published_str.contains(helper),
        "apiKeyHelper leaked into the published status.json"
    );

    // Re-publish with the api-key profile ACTIVE: the api-key slots (api key,
    // console bearer, env) ride the active-only branch, so the oauth-active
    // bodies above prove nothing about a leak gated on `config.is_active`.
    crate::profile::save_app_state(&AppState {
        active_profile: Some(api.name.clone()),
        profiles: vec![oauth.name.clone(), api.name.clone(), kick.name.clone()],
        fallback_chain: vec![oauth.name.clone(), api.name.clone()],
        auto_start_queue: true,
        ..AppState::default()
    })
    .unwrap();
    let config_api_active = crate::profile::load_config().unwrap();
    let feed_api_active = crate::daemon::status_feed_json(
        &config_api_active,
        Some(&live),
        Some("2026-09-13T00:00:00Z"),
    )
    .unwrap();
    crate::daemon::write_status_json(&feed_api_active);
    let published_api_active =
        std::fs::read(crate::profile::clauth_dir().unwrap().join("status.json")).unwrap();
    let api_active_surfaces = [
        (
            "api-active single-shot body",
            String::from_utf8_lossy(
                &serde_json::to_vec_pretty(&build_status(&config_api_active, 300_000, None, true))
                    .unwrap(),
            )
            .into_owned(),
        ),
        (
            "api-active live-signal body",
            String::from_utf8_lossy(
                &serde_json::to_vec_pretty(&build_status(
                    &config_api_active,
                    300_000,
                    Some(&live),
                    true,
                ))
                .unwrap(),
            )
            .into_owned(),
        ),
        (
            "api-active feed",
            String::from_utf8_lossy(&feed_api_active).into_owned(),
        ),
        (
            "api-active published status.json",
            String::from_utf8_lossy(&published_api_active).into_owned(),
        ),
    ];
    for (slot, marker) in markers {
        for (surface, text) in &api_active_surfaces {
            assert!(
                !text.contains(marker),
                "{slot} marker leaked into the {surface}"
            );
        }
    }
}

/// The `ToSchema`-derived schema and a real `build_status` body agree key for
/// key: every schema property is a present, required body key, every body key
/// is a schema property, and the walk reaches every nested type through the
/// registered components.
#[test]
fn status_schema_agrees_with_the_serialized_body() {
    let _home = HomeSandbox::new();
    let now_secs = crate::usage::now_epoch_secs();

    // One OAuth profile in the fallback chain and the auto-start queue, a
    // second chain member, and a third-party profile, with caches written
    // through the crate's real writers so `windows` is non-empty. The first
    // carries a billing day, so the walk reaches `PlanEndEntry`.
    let mut oauth = oauth_profile("schema-oauth");
    oauth.auto_start = true;
    oauth.plan_renews = chrono::NaiveDate::from_ymd_opt(2099, 12, 15);
    save_profile(&oauth).unwrap();

    let mut chain = oauth_profile("schema-chain");
    chain.auto_start = true;
    save_profile(&chain).unwrap();

    let mut api = Profile::new(
        "schema-api".to_string(),
        Some("https://api.anthropic.com".to_string()),
        Some("schema-api-key".to_string()),
    );
    api.auto_start = true;
    save_profile(&api).unwrap();

    crate::profile::save_app_state(&AppState {
        active_profile: Some(oauth.name.clone()),
        profiles: vec![oauth.name.clone(), chain.name.clone(), api.name.clone()],
        fallback_chain: vec![oauth.name.clone(), chain.name.clone()],
        auto_start_queue: true,
        ..AppState::default()
    })
    .unwrap();

    let window = |utilization: f64, hours: i64| crate::usage::UsageWindow {
        utilization,
        resets_at: Some(crate::usage::epoch_secs_to_iso(now_secs + hours * 3600)),
    };
    let oauth_reading = crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            tier: crate::usage::PlanTier::Pro,
            plan_display_name: None,
            subscription_status: Some("active".to_string()),
            codex_plan: None,
            email: None,
        }),
        five_hour: Some(window(42.0, 3)),
        seven_day: Some(window(13.0, 72)),
        fetched_at: Some(crate::usage::now_ms() - 60_000),
        // Both credit blocks, one with an unread percent, so the walk reads
        // `CapBlock` with a number and with a `null`.
        spend: Some(crate::usage::SpendInfo {
            enabled: true,
            percent: Some(12.0),
            ..Default::default()
        }),
        extra_usage: Some(crate::usage::ExtraUsage {
            is_enabled: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &oauth.name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &oauth_reading,
    );
    crate::profile_cache::write_profile_cache(
        &chain.name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &oauth_reading,
    );
    crate::profile_cache::write_profile_cache(
        &api.name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::providers::ThirdPartyStats {
            is_available: true,
            rows: vec![],
            bars: vec![crate::providers::UsageBar {
                label: crate::usage::LABEL_5H.to_string(),
                pct: 25.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(now_secs + 2 * 3600)),
                used: None,
                total: None,
                inference_quota: false,
            }],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );

    let config = crate::profile::load_config().unwrap();
    let body = build_status(&config, 300_000, None, true);

    // The fixture must exercise every nested schema, or the walk proves
    // nothing about it.
    assert!(
        body.profiles.iter().any(|e| e.fallback.is_some()),
        "fixture never populates a fallback object"
    );
    assert!(
        body.profiles.iter().any(|e| e.auto_start_queue.is_some()),
        "fixture never populates a queue entry"
    );
    assert!(
        body.profiles.iter().any(|e| e.third_party.is_some()),
        "fixture never populates a third-party object"
    );
    assert!(
        body.profiles.iter().any(|e| !e.windows.is_empty()),
        "fixture never populates a window"
    );
    assert!(
        body.profiles.iter().any(|e| e.plan_end.is_some()),
        "fixture never populates a plan end"
    );
    let value = serde_json::to_value(&body).unwrap();
    assert!(
        value["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["spend"]["percent"].is_number()),
        "fixture never populates a credit block with a percent"
    );
    assert!(
        value["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["extra_usage"].is_object() && p["extra_usage"]["percent"].is_null()),
        "fixture never populates a credit block with an unread percent"
    );

    schema_agrees_with_type::<StatusBody>(&value);
}

/// The always-serialized `Option` fields in the answer bodies are required in
/// their schemas (`SwitchOk.previous`, `PaneEntry.title`/`agent`/`tag`/
/// `foreground_process_group_id`/`cwd`/`agent_session_id`, `PaneSession.cwd`,
/// `SessionsBody.next_before`, `SessionRow.last_ran_profile`/`first_message`/
/// `last_message`/`title`/`git_branch` and `HistoryBody.next_before` answer
/// `null`, never a dropped key), and the skip-when-absent `Option`s
/// (`ErrorBody.reason`, `HerdrState.reason`) stay optional. `SwitchOk.notice`
/// and `ErrorBody.notice` are serialized on every answer too, but stay
/// optional: they are additive, and a client generated from the new document
/// must still read an older daemon's reply, which has no such key.
#[test]
fn always_serialized_option_fields_are_required_and_skipped_ones_are_not() {
    use crate::daemon::api::panes::{HerdrState, PaneEntry, PaneSession};
    use crate::daemon::api::routes::{ErrorBody, SwitchOk};
    use crate::daemon::api::sessions::{HistoryBody, SessionRow, SessionsBody};

    let no_components: BTreeMap<String, RefOr<Schema>> = BTreeMap::new();

    let required = |schema: &RefOr<Schema>, name: &str| -> Vec<String> {
        match schema_deref(schema, &no_components) {
            Schema::Object(object) => object.required.clone(),
            _ => panic!("{name} must be an object"),
        }
    };

    let switch_ok_required = required(&SwitchOk::schema(), "SwitchOk");
    assert!(
        switch_ok_required.iter().any(|name| name == "previous"),
        "SwitchOk.previous is serialized on every answer, so its schema requires it"
    );
    assert!(
        !switch_ok_required.iter().any(|name| name == "notice"),
        "SwitchOk.notice is additive, so the schema leaves it optional"
    );

    let pane_entry_required = required(&PaneEntry::schema(), "PaneEntry");
    for field in [
        "title",
        "agent",
        "tag",
        "foreground_process_group_id",
        "cwd",
        "agent_session_id",
    ] {
        assert!(
            pane_entry_required.iter().any(|name| name == field),
            "PaneEntry.{field} is serialized on every answer, so its schema requires it"
        );
    }

    let pane_session_required = required(&PaneSession::schema(), "PaneSession");
    assert!(
        pane_session_required.iter().any(|name| name == "cwd"),
        "PaneSession.cwd is serialized on every answer, so its schema requires it"
    );

    let sessions_body_required = required(&SessionsBody::schema(), "SessionsBody");
    assert!(
        sessions_body_required
            .iter()
            .any(|name| name == "next_before"),
        "SessionsBody.next_before is serialized on every answer, so its schema requires it"
    );
    let session_row_required = required(&SessionRow::schema(), "SessionRow");
    for field in [
        "last_ran_profile",
        "first_message",
        "last_message",
        "title",
        "git_branch",
    ] {
        assert!(
            session_row_required.iter().any(|name| name == field),
            "SessionRow.{field} is serialized on every answer, so its schema requires it"
        );
    }
    let history_body_required = required(&HistoryBody::schema(), "HistoryBody");
    assert!(
        history_body_required
            .iter()
            .any(|name| name == "next_before"),
        "HistoryBody.next_before is serialized on every answer, so its schema requires it"
    );

    let herdr_state_required = required(&HerdrState::schema(), "HerdrState");
    assert!(
        !herdr_state_required.iter().any(|name| name == "reason"),
        "HerdrState.reason is skipped when absent, so its schema leaves it optional"
    );

    let error_body_required = required(&ErrorBody::schema(), "ErrorBody");
    assert!(
        !error_body_required.iter().any(|name| name == "reason"),
        "ErrorBody.reason is skipped when absent, so its schema leaves it optional"
    );
    assert!(
        !error_body_required.iter().any(|name| name == "notice"),
        "ErrorBody.notice is additive, so the schema leaves it optional: a client generated \
         from the new document must still read an older daemon's error"
    );
    match schema_deref(&ErrorBody::schema(), &no_components) {
        Schema::Object(object) => assert!(
            object.properties.contains_key("notice"),
            "ErrorBody documents the notice key every error body serializes"
        ),
        _ => panic!("ErrorBody must be an object"),
    }
}

/// The health, switch, pair, error and panes bodies' `ToSchema`-derived
/// schemas agree with their wire shapes: each required property present, each
/// body key a schema property, required-ness matching presence (the sessions,
/// history and agent bodies are walked in their own modules and the
/// router-wide pin). Request bodies are pinned by their literal JSON because
/// they only deserialize.
#[test]
fn every_rest_body_schema_agrees_with_its_wire_shape() {
    use crate::daemon::api::panes::PanesBody;
    use crate::daemon::api::routes::{
        ErrorBody, HealthBody, PairBody, PairOk, SwitchBody, SwitchOk,
    };

    schema_agrees_with_type::<HealthBody>(&serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "schema": crate::daemon::SCHEMA_VERSION,
    }));

    schema_agrees_with_type::<SwitchOk>(&serde_json::json!({
        "ok": true,
        "previous": "alpha",
        "active": "beta",
    }));
    schema_agrees_with_type::<SwitchOk>(&serde_json::json!({
        "ok": true,
        "previous": null,
        "active": "beta",
    }));
    schema_agrees_with_type::<SwitchOk>(&serde_json::json!({
        "ok": true,
        "previous": "alpha",
        "active": "beta",
        "notice": null,
    }));
    schema_agrees_with_type::<SwitchOk>(&serde_json::json!({
        "ok": true,
        "previous": "alpha",
        "active": "beta",
        "notice": "saved the Keychain login Claude Code wrote into alpha",
    }));

    schema_agrees_with_type::<PairOk>(&serde_json::json!({
        "ok": true,
        "name": "phone",
        "tier": "control",
        "token": "tok_0123456789",
    }));

    schema_agrees_with_type::<ErrorBody>(&serde_json::json!({
        "ok": false,
        "error": "bad_request",
        "reason": "the fix",
        "notice": null,
    }));
    schema_agrees_with_type::<ErrorBody>(&serde_json::json!({
        "ok": false,
        "error": "switch_refused",
        "reason": "a refusal",
        "notice": "saved the Keychain login Claude Code wrote into alpha",
    }));
    schema_agrees_with_type::<ErrorBody>(&serde_json::json!({
        "ok": false,
        "error": "bad_request",
        "notice": null,
    }));

    schema_agrees_with_type::<PanesBody>(&serde_json::json!({
        "ok": true,
        "herdr": {"present": false, "reason": "herdr is not installed on this host"},
        "panes": [],
    }));
    schema_agrees_with_type::<PanesBody>(&serde_json::json!({
        "ok": true,
        "herdr": {"present": true},
        "panes": [{
            "pane_id": "w0:pK",
            "workspace_id": "w0",
            "tab_id": "w0:tH",
            "title": null,
            "agent": null,
            "agent_status": "unknown",
            "cwd": null,
            "focused": false,
            "tag": null,
            "foreground_process_group_id": null,
            "sessions": [{
                "session_id": "1128637-0",
                "profile": "DS5",
                "kind": "session",
                "follows_chain": false,
                "isolated": false,
                "cwd": null,
            }],
            "agent_session_id": null,
        }],
    }));

    schema_agrees_with_type::<SwitchBody>(&serde_json::json!({"profile": "alpha"}));
    schema_agrees_with_type::<PairBody>(&serde_json::json!({"code": "01234567"}));
}

/// Ruling 1 (display parity): `stale`'s stuck arm is OAuth-first with a
/// third-party fallback. A pure third-party member (no OAuth status entry) with
/// a `RateLimited` reading and a provider-429 streak past the cap publishes
/// `stale: true`; at exactly the cap it stays false; a hybrid follows its OAuth
/// reading (a `Cached` OAuth entry keeps it false however deep the third-party
/// streak is).
#[test]
fn build_status_stale_reads_the_third_party_streak_for_a_member_without_oauth() {
    use crate::usage::FetchStatus;
    use std::collections::HashMap;

    let _home = HomeSandbox::new();
    let mut api = Profile::new("zai".to_string(), None, None);
    api.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    api.api_key = Some("k".to_string());
    api.provider = crate::providers::Provider::from_base_url(api.base_url.as_deref().unwrap());
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![api],
    };
    let stale_of = |name: &str, v: &serde_json::Value| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["stale"]
            .clone()
    };
    let next: HashMap<crate::usage::LegKey, u64> = HashMap::new();
    let deep = crate::usage::ACTIVE_CAP_MAX_STREAK + 1;

    // Pure third-party, deep streak, no OAuth status entry → stale.
    let tp_status = HashMap::from([("zai".to_string(), FetchStatus::RateLimited)]);
    let tp_streaks = HashMap::from([("zai".to_string(), deep)]);
    let empty_status = HashMap::new();
    let empty_streaks = HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &tp_status,
        third_party_streaks: &tp_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("zai", &v),
        true,
        "a deep provider-429 streak must publish stale for a pure third-party member"
    );

    // Exactly the cap → not yet distrusted.
    let tp_streaks = HashMap::from([("zai".to_string(), crate::usage::ACTIVE_CAP_MAX_STREAK)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &tp_status,
        third_party_streaks: &tp_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("zai", &v),
        false,
        "a shallow provider-429 streak is not stale for a pure third-party member"
    );

    // Hybrid: the OAuth reading stays authoritative — a `Cached` OAuth entry
    // keeps it false even with a deep third-party streak.
    let oauth_status = HashMap::from([("zai".to_string(), FetchStatus::Cached)]);
    let tp_streaks = HashMap::from([("zai".to_string(), deep)]);
    let live = LiveSignals {
        fetches_here: true,
        status: &oauth_status,
        third_party_status: &tp_status,
        third_party_streaks: &tp_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("zai", &v),
        false,
        "a hybrid's OAuth Cached reading outranks its third-party stuck reading"
    );

    // A status line reading lands on the OAuth leg alone: its mark must not
    // lift a provider member's stuck arm, whose 429 streak it says nothing of.
    let tp_streaks = HashMap::from([("zai".to_string(), deep)]);
    let oauth_usage = HashMap::from([(
        "zai".to_string(),
        crate::usage::UsageInfo {
            tapped_in_streak: true,
            ..Default::default()
        },
    )]);
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &tp_status,
        third_party_streaks: &tp_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &oauth_usage,
        gateway: None,
        proxies: None,
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    assert_eq!(
        stale_of("zai", &v),
        true,
        "an OAuth body's status line mark must not lift a provider stuck arm"
    );
}

/// The `proxies` array is additive: one record-only entry per registry row in
/// service order, the supervisor's slot where one is published. A row whose
/// recorded binary is gone reads `binary_missing` naming the recorded path.
#[test]
fn the_proxies_array_publishes_one_record_only_entry_per_row() {
    let _home = HomeSandbox::new();
    let dir = crate::profile::clauth_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    // An absolute path to a binary that does not exist, derived from the
    // sandbox dir and written with forward slashes, so it is absolute on every
    // platform and the hand-written TOML stays free of `\` escapes.
    let gone = dir
        .join("gone")
        .join("clauth-zcode-proxy")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(
        dir.join("proxies.toml"),
        format!(
            "[zcode]\nport = 9101\nenabled = true\nbinary = \"{gone}\"\n\n[qwen]\nport = 9102\nenabled = false\n"
        ),
    )
    .expect("registry");
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let v = status_value(&config, 300_000, None, false);
    let proxies = v["proxies"].as_array().expect("a proxies array");
    assert_eq!(proxies.len(), 2, "one entry per row, in service order");
    assert_eq!(proxies[0]["service"], "qwen");
    assert_eq!(proxies[0]["state"], "disabled");
    assert_eq!(proxies[0]["port"], 9102);
    assert_eq!(proxies[1]["service"], "zcode");
    assert_eq!(proxies[1]["state"], "binary_missing");
    assert_eq!(proxies[1]["port"], 9101);
    assert_eq!(proxies[1]["binary"], gone);
}

/// A live supervisor slot wins over the record-only verdict for its row, and
/// a sibling row without one reads its record-only verdict.
#[test]
fn the_proxies_array_merges_a_live_slot_over_the_record() {
    use crate::daemon::proxies::{ProxySlot, ProxyState};
    let _home = HomeSandbox::new();
    let dir = crate::profile::clauth_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("proxies.toml"),
        "[zcode]\nport = 9101\nenabled = true\n\n[qwen]\nport = 9102\nenabled = false\n",
    )
    .expect("registry");
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let slot = ProxySlot {
        service: "zcode".to_string(),
        state: ProxyState::Healthy,
        binary: Some("/usr/local/bin/clauth-zcode-proxy".to_string()),
        port: Some(9101),
        pid: Some(4242),
        version: Some("1.2.0".to_string()),
        contract: Some("1.0".to_string()),
        answerer: None,
        restarts: 0,
        last_exit: None,
        reason: None,
        since: Some("2026-09-29T00:00:00Z".to_string()),
    };
    let proxies = [slot];
    let empty_status = std::collections::HashMap::new();
    let empty_next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let live = LiveSignals {
        fetches_here: true,
        status: &empty_status,
        third_party_status: &Default::default(),
        third_party_streaks: &Default::default(),
        next_refresh: &empty_next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &Default::default(),
        gateway: None,
        proxies: Some(&proxies),
        listen: None,
    };
    let v = status_value(&config, 300_000, Some(&live), false);
    let proxies = v["proxies"].as_array().expect("a proxies array");
    assert_eq!(proxies.len(), 2, "one entry per row, in service order");
    assert_eq!(proxies[0]["service"], "qwen");
    assert_eq!(proxies[0]["state"], "disabled", "qwen has no live slot");
    assert_eq!(proxies[1]["service"], "zcode");
    assert_eq!(proxies[1]["state"], "healthy", "the live slot wins");
    assert_eq!(proxies[1]["version"], "1.2.0");
    assert_eq!(proxies[1]["contract"], "1.0");
    assert_eq!(proxies[1]["pid"], 4242);
}

/// The daemon republishes the lease holder's tps cache as one additive `tps`
/// slot: the cache minus its `days`, plus `age_secs`; schema stays 2. No cache
/// publishes `tps: null`, never a fabricated zero.
#[test]
fn build_status_republishes_the_tps_cache_as_an_additive_slot() {
    let home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    let none = status_value(&config, 300_000, None, false);
    assert_eq!(none["tps"], serde_json::Value::Null, "no cache: null");

    let now = crate::usage::now_ms();
    let generated_at = chrono::DateTime::from_timestamp_millis(i64::try_from(now - 3_000).unwrap())
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
        .to_string();
    let live = |rate: f64, speed: Option<f64>| crate::tps::Figures {
        live: crate::tps::Figure { rate, speed },
        ..crate::tps::Figures::default()
    };
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: generated_at.clone(),
        total: live(67.0, Some(92.0)),
        ..crate::tps::Snapshot::default()
    };
    snap.accounts.insert("work".into(), live(67.0, Some(92.0)));
    snap.sessions.insert(
        "s1".into(),
        crate::tps::SessionFigures {
            account: Some("work".into()),
            figures: live(67.0, Some(92.0)),
        },
    );
    snap.days
        .entry("2026-10-15".into())
        .or_default()
        .entry("work".into())
        .or_default()
        .insert(
            "claude-opus-5-5".into(),
            crate::tps::DaySum {
                output: 1222,
                gen_ms: 13_597,
                ..Default::default()
            },
        );
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&snap).unwrap()).unwrap();

    let v = status_value(&config, 300_000, None, false);
    assert_eq!(v["schema"], 2, "an additive field never bumps the schema");
    let tps = &v["tps"];
    assert_eq!(tps["generated_at"], generated_at.as_str());
    assert_eq!(tps["total"]["live"]["rate"], 67.0);
    assert_eq!(tps["accounts"]["work"]["live"]["speed"], 92.0);
    assert_eq!(tps["sessions"]["s1"]["account"], "work");
    assert_eq!(tps["sessions"]["s1"]["live"]["rate"], 67.0);
    assert!(tps.get("days").is_none(), "days stay in the cache: {tps}");
    let age = tps["age_secs"].as_u64().expect("age_secs is a number");
    assert!((3..=5).contains(&age), "age off generated_at: {age}");
}

// ── the usage-credit cap (#93) ───────────────────────────────────────────────

/// Each profile publishes its `spend` and `extra_usage` blocks as
/// `{enabled, percent}` (null without the block) plus the derived
/// `credit_capped`, and the body names the credit-billed families. No dollar
/// amount reaches the feed (wiki/Daemon.md: names, tiers, percentages,
/// timestamps only).
#[test]
fn build_status_publishes_the_credit_cap_without_amounts() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![
            oauth_profile("capped"),
            oauth_profile("stale"),
            oauth_profile("stale-full"),
            oauth_profile("unread"),
            oauth_profile("bare"),
        ],
    };
    crate::testutil::register_names(&["capped", "stale", "stale-full", "unread", "bare"]);
    let spend = |enabled, used, limit, percent| crate::usage::SpendInfo {
        enabled,
        used: Some(used),
        limit: Some(limit),
        percent: Some(percent),
        currency: Some("USD".to_string()),
    };
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("capped"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            spend: Some(spend(true, 50.0, 50.0, 100.0)),
            extra_usage: Some(crate::usage::ExtraUsage {
                is_enabled: true,
                monthly_limit: Some(25.0),
                used_credits: Some(3.107),
                utilization: Some(12.428),
                currency: Some("USD".to_string()),
                ..Default::default()
            }),
            fetched_at: Some(now_ms()),
            ..Default::default()
        },
    );
    // kerry's billing-off shape (2026-07-17): a stale limit, never a cap.
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("stale"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            spend: Some(spend(false, 31.07, 50.0, 62.0)),
            fetched_at: Some(now_ms()),
            ..Default::default()
        },
    );
    // The same billing-off account with its stale limit fully used: every
    // figure reads spent, and `enabled` alone says it is no cap. Its
    // `extra_usage` block is on with nothing read.
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("stale-full"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            spend: Some(spend(false, 50.0, 50.0, 100.0)),
            extra_usage: Some(crate::usage::ExtraUsage {
                is_enabled: true,
                ..Default::default()
            }),
            fetched_at: Some(now_ms()),
            ..Default::default()
        },
    );
    // Billing on, nothing read: no figure to publish, no cap to claim.
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("unread"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                ..Default::default()
            }),
            fetched_at: Some(now_ms()),
            ..Default::default()
        },
    );
    std::fs::write(
        crate::profile::home_dir().unwrap().join(".claude.json"),
        br#"{"cachedGrowthBookFeatures":{"tengu_calm_seal":["Mythos"]}}"#,
    )
    .unwrap();

    let v = status_value(&config, 300_000, None, false);
    assert_eq!(v["schema"], 2, "an additive field never bumps the schema");
    assert_eq!(
        v["credit_billed_families"],
        serde_json::json!(["fable", "mythos"])
    );
    let entry = |name: &str| {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()
            .clone()
    };

    let capped = entry("capped");
    assert_eq!(
        capped["spend"],
        serde_json::json!({"enabled": true, "percent": 100.0})
    );
    assert_eq!(
        capped["extra_usage"],
        serde_json::json!({"enabled": true, "percent": 12.428})
    );
    assert_eq!(capped["credit_capped"], true);

    let stale = entry("stale");
    assert_eq!(
        stale["spend"],
        serde_json::json!({"enabled": false, "percent": 62.0})
    );
    assert!(
        stale["extra_usage"].is_null(),
        "no block, no object: {stale}"
    );
    assert_eq!(stale["credit_capped"], false);

    let stale_full = entry("stale-full");
    assert_eq!(
        stale_full["spend"],
        serde_json::json!({"enabled": false, "percent": 100.0})
    );
    assert_eq!(
        stale_full["extra_usage"],
        serde_json::json!({"enabled": true, "percent": null}),
        "an unread percent publishes null, never a fabricated 0"
    );
    assert_eq!(stale_full["credit_capped"], false, "billing off is no cap");

    let unread = entry("unread");
    assert_eq!(
        unread["spend"],
        serde_json::json!({"enabled": true, "percent": null}),
        "an unread spend percent publishes null, never a fabricated 0"
    );
    assert_eq!(unread["credit_capped"], false, "nothing read is no cap");

    let bare = entry("bare");
    assert!(bare["spend"].is_null(), "no cache, no object: {bare}");
    assert!(bare["extra_usage"].is_null(), "no cache, no object: {bare}");
    assert_eq!(bare["credit_capped"], false);

    let body = serde_json::to_string(&v).unwrap();
    for amount in [
        "31.07",
        "3.107",
        "25.0",
        "50.0",
        "monthly_limit",
        "used_credits",
        "\"used\"",
        "\"limit\"",
    ] {
        assert!(
            !body.contains(amount),
            "no dollar amount reaches the feed: {amount}"
        );
    }
}

/// The `peaks` object fixture, shared by value across the feed tests.
fn peaks_fixture() -> serde_json::Value {
    let pair = |speed: f64, rate: f64| {
        serde_json::json!({
            "speed": {"value": speed, "at": "2026-10-19T21:14:03.120+00:00", "account": "kerry", "model": "claude-opus-5-5"},
            "rate": {"value": rate, "at": "2026-10-19T21:02:10.000+00:00"},
        })
    };
    let half = |speed: f64, rate: f64| {
        let mut h = pair(speed, rate);
        h["accounts"] = serde_json::json!({"kerry": pair(speed, rate - 1.0)});
        h["models"] = serde_json::json!({"claude-opus-5-5": pair(speed, rate - 2.0)});
        h
    };
    serde_json::json!({"today": half(412.3, 1803.0), "ever": half(612.0, 3104.0)})
}

/// `status.json`'s `tps` slot republishes the cache's `peaks` as is.
#[test]
fn the_tps_slot_republishes_the_caches_peaks() {
    let home = HomeSandbox::new();
    let now = crate::usage::now_ms();
    let mut cache = serde_json::to_value(crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: chrono::DateTime::from_timestamp_millis(i64::try_from(now).unwrap())
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string(),
        ..crate::tps::Snapshot::default()
    })
    .unwrap();
    cache["peaks"] = peaks_fixture();
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    let slot = serde_json::to_value(tps_slot().expect("a fresh cache yields a slot")).unwrap();
    assert_eq!(slot["peaks"], peaks_fixture(), "slot: {slot}");
}

/// The `TpsSlot` OpenAPI schema and a populated serialized slot agree key for
/// key (the `peaks` object included): the walk would red on a wire/schema
/// drift the value-only feed tests cannot see.
#[test]
fn the_tps_slot_schema_agrees_with_a_populated_slot() {
    let home = HomeSandbox::new();
    let now = crate::usage::now_ms();
    let mut cache = serde_json::to_value(crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: chrono::DateTime::from_timestamp_millis(i64::try_from(now).unwrap())
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string(),
        ..crate::tps::Snapshot::default()
    })
    .unwrap();
    cache["peaks"] = peaks_fixture();
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    let slot = tps_slot().expect("a fresh cache yields a slot");
    let value = serde_json::to_value(&slot).unwrap();
    schema_agrees_with_type::<TpsSlot>(&value);
}

/// The producer's attribution timeline is producer-only state in its own
/// file: it never reaches the `status.json` `tps` slot nor the full body
/// `GET /api/v1/status` serves (both are this one body).
#[test]
fn the_status_body_never_publishes_the_tps_attribution_timeline() {
    let home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    let now = crate::usage::now_ms();
    let snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: chrono::DateTime::from_timestamp_millis(i64::try_from(now).unwrap())
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string(),
        ..crate::tps::Snapshot::default()
    };
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&snap).unwrap()).unwrap();
    // The timeline lives in its own file, never in the cache the feed reads.
    std::fs::write(
        home.home()
            .join(".clauth")
            .join(crate::tps::TPS_ATTRIBUTION_FILE),
        r#"{"version":1,"entries":[{"session":"s","since":0,"member":"work","pos":null}]}"#,
    )
    .unwrap();

    let slot = serde_json::to_value(tps_slot().expect("a fresh cache yields a slot")).unwrap();
    assert!(
        slot.get("entries").is_none(),
        "the slot hides the timeline: {slot}"
    );

    let body = status_value(&config, 300_000, None, false);
    assert!(
        body.get("entries").is_none(),
        "the body hides the timeline: {body}"
    );
    assert!(
        body["tps"].get("entries").is_none(),
        "the tps slot hides the timeline: {}",
        body["tps"]
    );
}

/// `binary_replaced` is the writer's own plugin-heal stand-down verdict, never
/// a version compare: a same-path rename-replace (a rebuild at the same
/// version) publishes `true`, an untouched recorded binary `false`.
#[cfg(unix)]
#[test]
fn binary_replaced_publishes_the_writers_own_stand_down_verdict() {
    let home = HomeSandbox::new();
    crate::plugin_host::reset_stand_down_report_for_test();
    let config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let recorded = crate::testutil::write_shim(home.home(), "self-exe-recorded", "exit 0");
    let _self = crate::plugin_host::SelfExeOverride::pin(Some(recorded.as_path()));

    let v = status_value(&config, 300_000, None, false);
    assert_eq!(
        v["binary_replaced"],
        serde_json::json!(false),
        "an unchanged binary publishes false"
    );

    let replacement =
        crate::testutil::write_shim(home.home(), "self-exe-replacement", "exit 0 # replaced");
    std::fs::rename(&replacement, &recorded).expect("rename-replace the recorded file");
    let v = status_value(&config, 300_000, None, false);
    assert_eq!(
        v["binary_replaced"],
        serde_json::json!(true),
        "a replaced binary publishes true"
    );
    assert_eq!(
        v["binary_removed"],
        serde_json::json!(false),
        "a file at the path is never a removal"
    );

    std::fs::remove_file(&recorded).expect("remove the recorded file");
    let v = status_value(&config, 300_000, None, false);
    assert_eq!(
        (&v["binary_replaced"], &v["binary_removed"]),
        (&serde_json::json!(true), &serde_json::json!(true)),
        "a removed binary keeps binary_replaced true (changed or gone) and marks the removal"
    );
}

/// A daemonless republish carries a daemon's backdated stamp, so its writer's
/// own changed binary (replaced or removed) never reaches the feed: the same
/// writer publishes `true` under its own stamp and `false` under the backdated
/// one.
#[cfg(unix)]
#[test]
fn a_backdated_republish_never_publishes_its_writers_replaced_binary() {
    let home = HomeSandbox::new();
    crate::plugin_host::reset_stand_down_report_for_test();
    let config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let recorded = crate::testutil::write_shim(home.home(), "self-exe-recorded", "exit 0");
    let _self = crate::plugin_host::SelfExeOverride::pin(Some(recorded.as_path()));
    let replacement =
        crate::testutil::write_shim(home.home(), "self-exe-replacement", "exit 0 # replaced");
    std::fs::rename(&replacement, &recorded).expect("rename-replace the recorded file");

    let feed = |stamp: Option<&str>| -> serde_json::Value {
        serde_json::from_slice(
            &crate::daemon::status_feed_json(&config, None, stamp).expect("feed serializes"),
        )
        .expect("feed parses")
    };
    assert_eq!(
        feed(None)["binary_replaced"],
        serde_json::json!(true),
        "the writer's own stamp carries its verdict"
    );
    assert_eq!(
        feed(Some("2026-09-13T00:00:00+00:00"))["binary_replaced"],
        serde_json::json!(false),
        "a backdated stamp vouches for a daemon, so the writer's verdict stays out"
    );

    std::fs::remove_file(&recorded).expect("remove the recorded file");
    assert_eq!(
        feed(None)["binary_removed"],
        serde_json::json!(true),
        "the writer's own stamp carries its removal"
    );
    assert_eq!(
        feed(Some("2026-09-13T00:00:00+00:00"))["binary_removed"],
        serde_json::json!(false),
        "a backdated stamp keeps the writer's removal out too"
    );
}

/// A probed account's figures age at its probe interval, a polled one's at
/// the poll interval: the same reading is fresh and still due on the first,
/// cached and overdue on the second, and only the second goes stale first.
#[test]
fn build_status_ages_a_probed_account_at_its_probe_interval() {
    let _home = HomeSandbox::new();
    let mut probed = crate::testutil::blank_profile(&crate::profile::ProfileName::from("probed"));
    probed.usage_probe = true;
    probed.has_long_lived_sidecar = true;
    probed.usage_probe_interval_ms = 450_000;
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![probed, oauth_profile("polled")],
    };
    crate::testutil::register_names(&["probed", "polled"]);
    let write = |age_secs: u64| {
        for name in ["probed", "polled"] {
            crate::profile_cache::write_profile_cache(
                &crate::profile::ProfileName::from(name),
                crate::profile_cache::USAGE_CACHE_FILE,
                &crate::usage::UsageInfo {
                    five_hour: Some(crate::usage::UsageWindow {
                        utilization: 31.0,
                        resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
                    }),
                    fetched_at: Some(crate::usage::now_ms() - age_secs * 1000),
                    ..Default::default()
                },
            );
        }
    };
    let entry = |v: &serde_json::Value, name: &str| -> serde_json::Value {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()
            .clone()
    };

    write(200);
    let v = status_value(&config, 90_000, None, false);
    let (probed, polled) = (entry(&v, "probed"), entry(&v, "polled"));
    assert_eq!(probed["fetch_status"], "Fresh");
    assert_eq!(polled["fetch_status"], "Cached");
    assert!(!probed["next_refresh_at"].is_null(), "{probed}");
    assert!(polled["next_refresh_at"].is_null(), "{polled}");

    // Past the poll's threshold (2 × 5 min + 90 s), inside the probe's
    // (2 × 10 min + 10 min).
    write(1000);
    let v = status_value(&config, 90_000, None, false);
    assert_eq!(entry(&v, "probed")["stale"], false);
    assert_eq!(entry(&v, "polled")["stale"], true);
}

/// Every published entry's `(name, plan_end)`, in body order.
fn plan_ends_of(body: &serde_json::Value) -> Vec<(String, serde_json::Value)> {
    body["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_string(),
                p["plan_end"].clone(),
            )
        })
        .collect()
}

fn plan_day(y: i32, m: u32, d: u32) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::from_ymd_opt(y, m, d)
}

/// `profiles[].plan_end`: a coming `plan_ends` wins over `plan_renews`; a past
/// one still publishes `ends` with its own date, unless a `plan_renews` later
/// than it is set, which publishes that renewal; a billing day already past
/// carries forward to its next monthly anniversary; neither date publishes
/// `null`. Every date is hand-written, or for the carry hand-derived from the
/// 1st of a month, which no month clamps.
#[test]
fn build_status_publishes_the_plan_end() {
    use chrono::Datelike;

    let _home = HomeSandbox::new();
    let (body, next_first) = crate::testutil::on_one_local_day(|today| {
        let mut marked = oauth_profile("marked");
        marked.plan_ends = plan_day(2099, 11, 20);
        marked.plan_renews = plan_day(2099, 4, 10);
        let mut ended = oauth_profile("ended");
        ended.plan_ends = plan_day(2020, 3, 2);
        let mut lapsed = oauth_profile("lapsed");
        lapsed.plan_ends = plan_day(2020, 3, 2);
        lapsed.plan_renews = plan_day(2020, 1, 15);
        let mut resubscribed = oauth_profile("resubscribed");
        resubscribed.plan_ends = plan_day(2020, 3, 2);
        resubscribed.plan_renews = plan_day(2099, 12, 15);
        // The 1st of the month before last: its next anniversary on or after
        // today is today itself on a 1st, else the 1st of next month.
        let this_first = today.with_day(1).unwrap();
        let mut renewing = oauth_profile("renewing");
        renewing.plan_renews = Some(this_first - chrono::Months::new(2));
        let next_first = if today.day() == 1 {
            today
        } else {
            this_first + chrono::Months::new(1)
        };
        let names = [
            "marked",
            "ended",
            "lapsed",
            "resubscribed",
            "renewing",
            "bare",
        ];
        let config = AppConfig {
            state: AppState::default(),
            profiles: vec![
                marked,
                ended,
                lapsed,
                resubscribed,
                renewing,
                oauth_profile("bare"),
            ],
        };
        crate::testutil::register_names(&names);
        (status_value(&config, 60_000, None, false), next_first)
    });
    let entry = |name: &str, plan_end: serde_json::Value| (name.to_string(), plan_end);
    assert_eq!(
        plan_ends_of(&body),
        vec![
            entry(
                "marked",
                serde_json::json!({ "kind": "ends", "date": "2099-11-20" })
            ),
            entry(
                "ended",
                serde_json::json!({ "kind": "ends", "date": "2020-03-02" })
            ),
            entry(
                "lapsed",
                serde_json::json!({ "kind": "ends", "date": "2020-03-02" })
            ),
            entry(
                "resubscribed",
                serde_json::json!({ "kind": "renews", "date": "2099-12-15" })
            ),
            entry(
                "renewing",
                serde_json::json!({
                    "kind": "renews",
                    "date": format!("{}-{:02}-01", next_first.year(), next_first.month()),
                })
            ),
            entry("bare", serde_json::Value::Null),
        ]
    );
}

/// A plan whose cached `/profile` reading says it cannot serve, canceled or
/// refused by its organization, publishes no renewal: the billing day it
/// would roll is a guess that reading overrules. A marked end still
/// publishes, and an active reading keeps the renewal.
#[test]
fn build_status_publishes_no_renewal_for_a_plan_that_cannot_serve() {
    let _home = HomeSandbox::new();
    let reading = |status: &str| crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            tier: crate::usage::PlanTier::Pro,
            plan_display_name: None,
            subscription_status: Some(status.to_string()),
            codex_plan: None,
            email: None,
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    };
    let renewing = |name: &str| {
        let mut p = oauth_profile(name);
        p.plan_renews = plan_day(2099, 12, 15);
        p
    };
    let mut canceled_ending = renewing("canceled-ending");
    canceled_ending.plan_ends = plan_day(2099, 11, 20);
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![
            renewing("canceled"),
            renewing("refused"),
            canceled_ending,
            renewing("active"),
        ],
    };
    crate::testutil::register_names(&["canceled", "refused", "canceled-ending", "active"]);
    for (name, status) in [
        ("canceled", "canceled"),
        ("refused", crate::usage::ORG_REFUSED_STATUS),
        ("canceled-ending", "canceled"),
        ("active", "active"),
    ] {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::USAGE_CACHE_FILE,
            &reading(status),
        );
    }
    let body = status_value(&config, 60_000, None, false);
    let entry = |name: &str, plan_end: serde_json::Value| (name.to_string(), plan_end);
    assert_eq!(
        plan_ends_of(&body),
        vec![
            entry("canceled", serde_json::Value::Null),
            entry("refused", serde_json::Value::Null),
            entry(
                "canceled-ending",
                serde_json::json!({ "kind": "ends", "date": "2099-11-20" })
            ),
            entry(
                "active",
                serde_json::json!({ "kind": "renews", "date": "2099-12-15" })
            ),
        ]
    );
}

/// A claude entry publishes the count its `limit_resets.json` holds: a reading
/// of zero is `0`, and an account with no reading is `null`, never a zero
/// clauth did not read.
#[test]
fn a_claude_entry_publishes_the_banked_resets_it_read() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![
            oauth_profile("banked"),
            oauth_profile("spent"),
            oauth_profile("unread"),
            Profile::new(
                "keyed".to_string(),
                Some("https://api.deepseek.com/anthropic".to_string()),
                Some("key".to_string()),
            ),
        ],
    };
    crate::testutil::register_names(&["banked", "spent", "unread", "keyed"]);
    crate::testutil::write_claude_limit_resets("banked", 3, &["five_hour"], None, 1);
    crate::testutil::write_claude_limit_resets("spent", 0, &[], None, 1);
    crate::testutil::write_claude_limit_resets("keyed", 1, &[], None, 1);

    let v = status_value(&config, 300_000, None, false);
    let count = |name: &str| {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))["limit_resets"]
            .clone()
    };
    assert_eq!(count("banked"), 3);
    assert_eq!(count("spent"), 0);
    assert!(count("unread").is_null(), "nothing read publishes null");
    assert_eq!(
        count("keyed"),
        1,
        "the file decides, as on the Overview chip"
    );
}

/// A codex entry publishes the count its usage cache carries, the one the poll
/// read off `wham/usage`; a cache with no count is `null`.
#[test]
fn a_codex_entry_publishes_the_banked_resets_its_poll_read() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["held", "spent", "plain", "cold"]);
    let cache = |usable: Option<u32>| crate::usage::UsageInfo {
        limit_resets: usable.map(|usable| crate::usage::LimitResets {
            usable,
            ..Default::default()
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("held"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(Some(2)),
    );
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("spent"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(Some(0)),
    );
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("plain"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(None),
    );

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = build_codex_entries(&codex, 300_000, true);
    let count = |name: &str| {
        entries
            .iter()
            .find(|e| e.name.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .limit_resets
    };
    assert_eq!(count("held"), Some(2));
    assert_eq!(count("spent"), Some(0), "a read zero stays a zero");
    assert_eq!(count("plain"), None, "a cache with no count publishes null");
    assert_eq!(count("cold"), None, "no cache publishes null");
}

/// This reader takes a body from a daemon older than the field: a missing key
/// reads as no count.
#[test]
fn an_entry_from_an_older_daemon_reads_with_no_banked_resets() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    let mut v = status_value(&config, 300_000, None, false);
    let profiles = v["profiles"].as_array_mut().unwrap();
    let entry = profiles[0].as_object_mut().unwrap();
    entry.remove("limit_resets");
    entry.remove("limit_resets_read_at");

    let entries: Vec<ProfileEntry> = serde_json::from_value(v["profiles"].clone()).unwrap();
    assert_eq!(entries[0].limit_resets, None);
    assert_eq!(entries[0].limit_resets_read_at, None);
    assert_eq!(entries[0].name.as_str(), "work");
}

/// A claude count is dated by its own read, never the entry's `fetched_at`,
/// which dates the usage cache: `limit_resets_read_at` is the reading's stamp
/// in the feed's `+00:00` form, a zero count dated like any other. No reading,
/// or a reading with no stamp or one past the clock, publishes `null`.
#[test]
fn a_claude_entry_dates_its_banked_resets_by_their_own_read() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![
            oauth_profile("banked"),
            oauth_profile("spent"),
            oauth_profile("unread"),
            oauth_profile("unstamped"),
            oauth_profile("ahead"),
        ],
    };
    crate::testutil::register_names(&["banked", "spent", "unread", "unstamped", "ahead"]);
    let ahead_of_the_clock = crate::usage::now_ms() + 3 * 3_600_000;
    crate::testutil::write_claude_limit_resets("ahead", 1, &[], None, ahead_of_the_clock);
    // 1_790_000_000 s is 2026-09-21T14:13:20 UTC (`date -u -d @1790000000`).
    crate::testutil::write_claude_limit_resets(
        "banked",
        3,
        &["five_hour"],
        None,
        1_790_000_000_500,
    );
    crate::testutil::write_claude_limit_resets("spent", 0, &[], None, 1_790_000_060_000);
    let unstamped = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from("unstamped"),
        "limit_resets.json",
    )
    .expect("limit_resets path");
    crate::profile::mkdir_700(unstamped.parent().expect("profile dir")).expect("mkdir");
    std::fs::write(&unstamped, r#"{"usable":2}"#).expect("write limit_resets.json");

    let v = status_value(&config, 300_000, None, false);
    let row = |name: &str| {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .clone()
    };
    assert_eq!(
        row("banked")["limit_resets_read_at"],
        "2026-09-21T14:13:20+00:00"
    );
    assert_eq!(
        row("spent")["limit_resets_read_at"],
        "2026-09-21T14:14:20+00:00"
    );
    assert_eq!(
        row("unread").get("limit_resets_read_at"),
        Some(&serde_json::Value::Null),
        "nothing read publishes a present null"
    );
    assert_eq!(row("unstamped")["limit_resets"], 2);
    assert_eq!(
        row("unstamped").get("limit_resets_read_at"),
        Some(&serde_json::Value::Null),
        "a reading with no stamp keeps its count and dates nothing"
    );
    assert_eq!(row("ahead")["limit_resets"], 1);
    assert_eq!(
        row("ahead").get("limit_resets_read_at"),
        Some(&serde_json::Value::Null),
        "a stamp past the clock keeps its count and dates nothing"
    );
}

/// A codex count rides the usage cache, so its read is the entry's own
/// `fetched_at`; a read zero is dated too, and a cache with no count dates
/// nothing. The caches are dated in the past, so a stamp taken at build time
/// cannot pass for the poll's.
#[test]
fn a_codex_entry_dates_its_banked_resets_by_its_poll() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["held", "spent", "plain"]);
    let cache = |usable: Option<u32>| crate::usage::UsageInfo {
        limit_resets: usable.map(|usable| crate::usage::LimitResets {
            usable,
            ..Default::default()
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("held"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(Some(2)),
    );
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("spent"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(Some(0)),
    );
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("plain"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cache(None),
    );
    // 1_790_000_000 s is 2026-09-21T14:13:20 UTC (`date -u -d @1790000000`).
    let polled = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000);
    for name in ["held", "spent"] {
        let path = crate::profile::profile_subpath(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::USAGE_CACHE_FILE,
        )
        .expect("usage cache path");
        crate::testutil::set_mtime(&path, polled);
    }

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = serde_json::to_value(build_codex_entries(&codex, 300_000, true)).unwrap();
    let row = |name: &str| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .clone()
    };
    assert!(row("held")["fetched_at"].is_string(), "the poll dated it");
    let dated = "2026-09-21T14:13:20+00:00";
    assert_eq!(row("held")["limit_resets_read_at"], dated);
    assert_eq!(row("held")["fetched_at"], dated);
    assert_eq!(
        row("spent")["limit_resets_read_at"],
        dated,
        "a read zero is dated like any other"
    );
    assert_eq!(
        row("plain").get("limit_resets_read_at"),
        Some(&serde_json::Value::Null),
        "no count dates nothing"
    );
}

/// The state a poll landing between a stat and a load leaves such a reader
/// with: the body is the new poll's while the mtime is the older poll's. The
/// body's own stamp rides the bytes the count rides, so a count and its age
/// taken from it come from one read of one file, whatever else lands around it.
#[test]
fn a_codex_count_and_its_age_come_from_one_read_of_one_file() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["landed", "spent"]);
    // 1_790_000_000 s is 2026-09-21T14:13:20 UTC, 1_789_000_000 s is
    // 2026-09-10T00:26:40 UTC (`date -u -d @<secs>`).
    let new_poll_ms = 1_790_000_000_000;
    let old_poll = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_789_000_000);
    for (name, usable) in [("landed", 3), ("spent", 0)] {
        let profile = crate::profile::ProfileName::from(name);
        crate::profile_cache::write_profile_cache(
            &profile,
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                fetched_at: Some(new_poll_ms),
                limit_resets: Some(crate::usage::LimitResets {
                    usable,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let path =
            crate::profile::profile_subpath(&profile, crate::profile_cache::USAGE_CACHE_FILE)
                .expect("usage cache path");
        crate::testutil::set_mtime(&path, old_poll);
    }

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = serde_json::to_value(build_codex_entries(&codex, 300_000, true)).unwrap();
    let row = |name: &str| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .clone()
    };
    let new_poll = "2026-09-21T14:13:20+00:00";
    assert_eq!(row("landed")["limit_resets"], 3);
    assert_eq!(row("landed")["limit_resets_read_at"], new_poll);
    assert_eq!(row("landed")["fetched_at"], new_poll);
    assert_eq!(
        row("landed")["next_refresh_at"],
        "2026-09-21T14:18:20+00:00"
    );
    assert_eq!(row("spent")["limit_resets"], 0);
    assert_eq!(row("spent")["limit_resets_read_at"], new_poll);
}

/// A poll landing right after the entry's one load leaves the whole entry on
/// the body that load returned: the count, its age, every date and the windows.
#[test]
fn a_poll_landing_during_a_codex_entrys_build_changes_nothing_in_that_entry() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["mid-build"]);
    let profile = crate::profile::ProfileName::from("mid-build");
    // A reset far enough ahead that the published filter keeps the window.
    let body = |usable: u32, stamp_ms: u64, used: f64| crate::usage::UsageInfo {
        fetched_at: Some(stamp_ms),
        five_hour: Some(crate::usage::UsageWindow {
            utilization: used,
            resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
        }),
        limit_resets: Some(crate::usage::LimitResets {
            usable,
            ..Default::default()
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &profile,
        crate::profile_cache::USAGE_CACHE_FILE,
        // 1_790_000_000 s is 2026-09-21T14:13:20 UTC (`date -u -d @1790000000`).
        &body(3, 1_790_000_000_000, 10.0),
    );
    super::set_codex_entry_load_hook(
        "mid-build",
        Box::new(move |name| {
            crate::profile_cache::write_profile_cache(
                name,
                crate::profile_cache::USAGE_CACHE_FILE,
                &body(1, 1_790_000_600_000, 90.0),
            );
        }),
    );

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = serde_json::to_value(build_codex_entries(&codex, 300_000, true)).unwrap();
    let row = &entries.as_array().unwrap()[0];
    assert_eq!(row["limit_resets"], 3);
    assert_eq!(row["limit_resets_read_at"], "2026-09-21T14:13:20+00:00");
    assert_eq!(row["fetched_at"], "2026-09-21T14:13:20+00:00");
    assert_eq!(row["next_refresh_at"], "2026-09-21T14:18:20+00:00");
    assert_eq!(row["windows"][0]["utilization_pct"], 10.0);
}

/// `fetch_status` reads the clock the dates read: a usable stamp outranks the
/// file's mtime, in both directions the two can disagree.
#[test]
fn a_codex_entrys_freshness_reads_the_polls_stamp_over_the_mtime() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["polled-now", "polled-long-ago"]);
    let now = crate::usage::now_ms();
    let long_ago_ms = 1_790_000_000_000;
    let at = |ms: u64| std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
    for (name, stamp_ms, mtime_ms) in [
        ("polled-now", now - 1_000, long_ago_ms),
        ("polled-long-ago", long_ago_ms, now - 1_000),
    ] {
        let profile = crate::profile::ProfileName::from(name);
        crate::profile_cache::write_profile_cache(
            &profile,
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                fetched_at: Some(stamp_ms),
                ..Default::default()
            },
        );
        let path =
            crate::profile::profile_subpath(&profile, crate::profile_cache::USAGE_CACHE_FILE)
                .expect("usage cache path");
        crate::testutil::set_mtime(&path, at(mtime_ms));
    }

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = build_codex_entries(&codex, 300_000, true);
    let status = |name: &str| {
        entries
            .iter()
            .find(|e| e.name.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .fetch_status
            .clone()
    };
    assert_eq!(status("polled-now").as_deref(), Some("Fresh"));
    assert_eq!(status("polled-long-ago").as_deref(), Some("Cached"));
}

/// The Usage tab's codex row rule, on the feed: a stamp past the clock proves
/// the clock moved, so the file's mtime dates the entry and its count; a file
/// that does not parse holds no reading, so nothing dates it.
#[test]
fn a_codex_entry_falls_back_to_the_mtime_for_a_stamp_past_the_clock() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["ahead", "garbled"]);
    let ahead = crate::profile::ProfileName::from("ahead");
    crate::profile_cache::write_profile_cache(
        &ahead,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            fetched_at: Some(crate::usage::now_ms() + 86_400_000),
            limit_resets: Some(crate::usage::LimitResets {
                usable: 1,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    // 1_790_000_000 s is 2026-09-21T14:13:20 UTC (`date -u -d @1790000000`).
    let written = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000);
    let ahead_path =
        crate::profile::profile_subpath(&ahead, crate::profile_cache::USAGE_CACHE_FILE)
            .expect("usage cache path");
    crate::testutil::set_mtime(&ahead_path, written);
    let garbled_path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from("garbled"),
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .expect("usage cache path");
    std::fs::create_dir_all(garbled_path.parent().expect("profile dir")).expect("profile dir");
    std::fs::write(&garbled_path, "not json").expect("garbled cache");

    let codex = crate::codex_profiles::CodexState::load().expect("load");
    let entries = serde_json::to_value(build_codex_entries(&codex, 300_000, true)).unwrap();
    let row = |name: &str| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("{name} is an entry"))
            .clone()
    };
    let dated = "2026-09-21T14:13:20+00:00";
    assert_eq!(row("ahead")["fetched_at"], dated);
    assert_eq!(row("ahead")["limit_resets_read_at"], dated);
    assert_eq!(row("ahead")["fetch_status"], "Cached");
    assert_eq!(row("ahead")["next_refresh_at"], "2026-09-21T14:18:20+00:00");
    for key in [
        "fetched_at",
        "fetch_status",
        "next_refresh_at",
        "limit_resets",
        "limit_resets_read_at",
    ] {
        assert_eq!(
            row("garbled").get(key),
            Some(&serde_json::Value::Null),
            "garbled's {key} dates nothing"
        );
    }
}

/// A live snapshot whose daemon stood down from the fetch lease publishes
/// `next_refresh_at: null` even when its live countdown map carries an armed
/// stamp: the stamp is a mirror's cache-clock estimate, not a countdown this
/// daemon runs. The holder's arm (the flag true) keeps publishing its live
/// stamp verbatim — the split the tick's writer and the API republish share.
#[test]
fn build_status_nulls_next_refresh_for_a_stood_down_daemons_live_stamp() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![oauth_profile("work")],
    };
    crate::testutil::register_names(&["work"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("work"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let interval_ms = 300_000u64;
    let empty_status = std::collections::HashMap::new();
    let third_party_status = std::collections::HashMap::new();
    let third_party_streaks = std::collections::HashMap::new();
    let usage = std::collections::HashMap::new();
    let mut next = std::collections::HashMap::new();
    next.insert(
        crate::usage::FetchLeg::OAuth.key(crate::profile::ProfileName::from("work")),
        crate::usage::now_ms() + interval_ms,
    );
    let empty_streaks = std::collections::HashMap::new();
    let signals = |fetches_here| LiveSignals {
        fetches_here,
        status: &empty_status,
        third_party_status: &third_party_status,
        third_party_streaks: &third_party_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &usage,
        gateway: None,
        proxies: None,
        listen: None,
    };

    let held = status_value(&config, interval_ms, Some(&signals(true)), false);
    let p = &held["profiles"].as_array().unwrap()[0];
    assert!(
        p["next_refresh_at"].is_string(),
        "control: the holder publishes its armed stamp, got {p}"
    );

    let stood = status_value(&config, interval_ms, Some(&signals(false)), false);
    let p = &stood["profiles"].as_array().unwrap()[0];
    assert!(
        p["next_refresh_at"].is_null(),
        "a stood-down daemon publishes no countdown it does not run, got {p}"
    );
}

/// The codex half of `profiles[]` follows the claude half's null rule: a
/// stood-down daemon runs no codex poll, so its cache-derived stamp
/// publishes as `null`, and a holder keeps its own — the split the
/// single-shot and daemonless writers never join (they keep the derived
/// stamp).
#[test]
fn build_status_nulls_next_refresh_for_a_stood_down_daemons_codex_stamp() {
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    crate::testutil::write_codex_roster(&["polled"]);
    crate::testutil::write_codex_store(
        "polled",
        r#"{"tokens":{"access_token":"at","refresh_token":"rt"}}"#,
    );
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("polled"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::map_codex_usage(
            r#"{"plan_type":"pro","rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#,
            crate::usage::now_epoch_secs(),
        )
        .expect("maps"),
    );
    let interval_ms = 300_000u64;
    let empty_status = std::collections::HashMap::new();
    let third_party_status = std::collections::HashMap::new();
    let third_party_streaks = std::collections::HashMap::new();
    let usage = std::collections::HashMap::new();
    let next = std::collections::HashMap::new();
    let empty_streaks = std::collections::HashMap::new();
    let signals = |fetches_here| LiveSignals {
        fetches_here,
        status: &empty_status,
        third_party_status: &third_party_status,
        third_party_streaks: &third_party_streaks,
        next_refresh: &next,
        streaks: &empty_streaks,
        pending_switch: None,
        queue_anchor: None,
        queue_blocked: &[],
        usage: &usage,
        gateway: None,
        proxies: None,
        listen: None,
    };
    let codex_entry = |v: &serde_json::Value| {
        v["profiles"]
            .as_array()
            .expect("profiles publish")
            .iter()
            .find(|e| e["harness"] == "codex")
            .expect("the codex entry publishes")
            .clone()
    };

    let held = status_value(&config, interval_ms, Some(&signals(true)), false);
    assert!(
        codex_entry(&held)["next_refresh_at"].is_string(),
        "control: the holder publishes its derived stamp, got {}",
        codex_entry(&held)
    );

    let stood = status_value(&config, interval_ms, Some(&signals(false)), false);
    assert!(
        codex_entry(&stood)["next_refresh_at"].is_null(),
        "a stood-down daemon publishes no codex countdown it does not run, got {}",
        codex_entry(&stood)
    );

    // No live feed at all: the single-shot writer runs no poll either way, so
    // it keeps the cache-derived stamp instead of publishing a null no daemon
    // asked for.
    let single = status_value(&config, interval_ms, None, false);
    assert!(
        codex_entry(&single)["next_refresh_at"].is_string(),
        "a single-shot body keeps the codex entry's derived stamp, got {}",
        codex_entry(&single)
    );
}

// ── per-figure read times ──────────────────────────────────────────────────

/// A claude account whose usage cache holds `body`, written as JSON so a
/// fixture can carry the keys an older or a newer clauth writes.
fn read_times_profile(name: &str, body: serde_json::Value) -> Profile {
    crate::testutil::register_names(&[name]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::USAGE_CACHE_FILE,
        &serde_json::from_value::<crate::usage::UsageInfo>(body).unwrap(),
    );
    oauth_profile(name)
}

fn row(label: &str, pct: f64, read_at: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "label": label,
        "utilization_pct": pct,
        "resets_at": "2100-01-01T00:00:00+00:00",
        "read_at": read_at,
    })
}

/// A poll at 21:20 read the 5h, 7d, per-model and extra usage figures; a
/// status line reading landing at 21:40 read the 5h and 7d again. The feed
/// dates each row by its own read, the entry by its stalest figure, and an
/// account whose only figures are status line readings by the older of them.
#[test]
fn each_published_window_carries_its_own_read_time() {
    let _home = HomeSandbox::new();
    let reset = "2100-01-01T00:00:00+00:00";
    let polled = read_times_profile(
        "polled",
        serde_json::json!({
            "five_hour": {"utilization": 20.0, "resets_at": reset},
            "seven_day": {"utilization": 41.0, "resets_at": reset},
            "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": reset}],
            "extra_usage": {"is_enabled": true, "utilization": 6.0},
            "fetched_at": 1_794_000_000_000u64,
            "five_hour_read_at": 1_794_001_200_000u64,
            "seven_day_read_at": 1_794_001_200_000u64,
        }),
    );
    let tapped = |name: &str, five_read: u64, seven_read: u64| {
        read_times_profile(
            name,
            serde_json::json!({
                "five_hour": {"utilization": 20.0, "resets_at": reset},
                "seven_day": {"utilization": 41.0, "resets_at": reset},
                "five_hour_read_at": five_read,
                "seven_day_read_at": seven_read,
            }),
        )
    };
    let seven_older = tapped("tapped", 1_794_001_260_000, 1_794_001_200_000);
    let five_older = tapped("tapped5", 1_794_001_200_000, 1_794_001_260_000);
    let config = AppConfig {
        state: AppState {
            profiles: vec!["polled".into(), "tapped".into(), "tapped5".into()],
            ..AppState::default()
        },
        profiles: vec![polled, seven_older, five_older],
    };

    let v = status_value(&config, 300_000, None, false);
    let polled = &v["profiles"][0];
    assert_eq!(polled["fetched_at"], "2026-11-06T21:20:00+00:00");
    assert_eq!(
        polled["windows"],
        serde_json::json!([
            row("5h", 20.0, Some("2026-11-06T21:40:00+00:00")),
            row("7d", 41.0, Some("2026-11-06T21:40:00+00:00")),
            row("7d Opus", 12.0, Some("2026-11-06T21:20:00+00:00")),
        ])
    );
    assert_eq!(
        polled["extra_usage"],
        serde_json::json!({"enabled": true, "percent": 6.0})
    );
    let tapped = &v["profiles"][1];
    assert_eq!(tapped["fetched_at"], "2026-11-06T21:40:00+00:00");
    assert_eq!(
        tapped["windows"],
        serde_json::json!([
            row("5h", 20.0, Some("2026-11-06T21:41:00+00:00")),
            row("7d", 41.0, Some("2026-11-06T21:40:00+00:00")),
        ])
    );
    assert_eq!(v["profiles"][2]["fetched_at"], "2026-11-06T21:40:00+00:00");
}

/// A body an older clauth wrote carries no per-window read time: every row
/// reads at the body's own stamp, and an undated body dates no row.
#[test]
fn a_body_without_read_times_dates_every_window_at_its_stamp() {
    let _home = HomeSandbox::new();
    let reset = "2100-01-01T00:00:00+00:00";
    let older = |fetched_at: Option<u64>| {
        let mut body = serde_json::json!({
            "five_hour": {"utilization": 20.0, "resets_at": reset},
            "seven_day": {"utilization": 41.0, "resets_at": reset},
            "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": reset}],
        });
        if let Some(at) = fetched_at {
            body["fetched_at"] = serde_json::json!(at);
        }
        body
    };
    let dated = read_times_profile("dated", older(Some(1_794_000_000_000)));
    let undated = read_times_profile("undated", older(None));
    let config = AppConfig {
        state: AppState {
            profiles: vec!["dated".into(), "undated".into()],
            ..AppState::default()
        },
        profiles: vec![dated, undated],
    };

    let v = status_value(&config, 300_000, None, false);
    let at = Some("2026-11-06T21:20:00+00:00");
    assert_eq!(
        v["profiles"][0]["windows"],
        serde_json::json!([
            row("5h", 20.0, at),
            row("7d", 41.0, at),
            row("7d Opus", 12.0, at)
        ])
    );
    assert_eq!(
        v["profiles"][1]["windows"],
        serde_json::json!([
            row("5h", 20.0, None),
            row("7d", 41.0, None),
            row("7d Opus", 12.0, None)
        ])
    );
}

/// The age arm of `stale` reads the 5h and 7d figures' read: status line
/// readings landing inside the threshold keep an account current however old
/// its last poll, and the arm still fires once neither read them inside it.
#[test]
fn status_line_readings_inside_the_threshold_keep_an_account_current() {
    let _home = HomeSandbox::new();
    let interval_ms = 300_000;
    let threshold = crate::profile_json::stale_after_ms(interval_ms);
    let now = crate::usage::now_ms();
    let reset = "2100-01-01T00:00:00+00:00";
    let body = |five_read: u64, seven_read: u64| {
        serde_json::json!({
            "five_hour": {"utilization": 20.0, "resets_at": reset},
            "seven_day": {"utilization": 41.0, "resets_at": reset},
            "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": reset}],
            "fetched_at": now - threshold - 600_000,
            "five_hour_read_at": five_read,
            "seven_day_read_at": seven_read,
        })
    };
    let cases = [
        ("both read a minute ago", now - 60_000, now - 60_000, false),
        (
            "the 7d read past the threshold",
            now - 60_000,
            now - threshold - 60_000,
            true,
        ),
        (
            "the 5h read past the threshold",
            now - threshold - 60_000,
            now - 60_000,
            true,
        ),
        (
            "neither read inside it",
            now - threshold - 60_000,
            now - threshold - 60_000,
            true,
        ),
    ];
    for (case, five_read, seven_read, stale) in cases {
        let profile = read_times_profile("tap", body(five_read, seven_read));
        let config = AppConfig {
            state: AppState {
                profiles: vec!["tap".into()],
                ..AppState::default()
            },
            profiles: vec![profile],
        };
        let v = status_value(&config, interval_ms, None, false);
        assert_eq!(v["profiles"][0]["stale"], stale, "{case}");
    }
}
