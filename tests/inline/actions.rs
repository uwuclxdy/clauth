#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Per-account custom env editor: collision classification + `edit_profile_env`
//! persistence and the strip-removed-keys-on-active behaviour.

use super::*;
use crate::profile::AppState;
use crate::profile::load_profile;
use crate::profile::save_profile;
use crate::testutil::HomeSandbox;
use crate::testutil::hold_rotation_lock;
use crate::testutil::no_shunt_env;
use crate::testutil::through_handle;
use crate::testutil::write_codex_state;
use std::collections::HashMap;

const SWITCH_PUBLISH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn seed_keyless_switch_profiles() {
    let profiles = ["a", "b", "c"]
        .into_iter()
        .map(|name| {
            Profile::new(
                name.to_string(),
                Some("https://api.deepseek.com".to_string()),
                None,
            )
        })
        .collect::<Vec<_>>();
    for profile in &profiles {
        crate::profile::save_profile(profile).expect("persist keyless profile");
    }
    let state = AppState {
        profiles: profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect(),
        active_profile: Some("a".into()),
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("persist initial active profile");
}

fn switch_handle_from_disk() -> crate::profile::ConfigHandle {
    std::sync::Arc::new(crate::lockorder::RankedMutex::new(
        crate::profile::load_config().expect("load independent config handle"),
    ))
}

fn persisted_active() -> String {
    crate::profile::load_app_state()
        .expect("load persisted state")
        .active_profile
        .expect("fixture keeps an active profile")
        .to_string()
}

fn feed_active(home: &HomeSandbox) -> String {
    let body: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.home().join(".clauth/status.json")).expect("read status feed"),
    )
    .expect("status feed json");
    body["active_profile"]
        .as_str()
        .expect("feed active profile")
        .to_string()
}

/// The rotation guard every account mutation takes. Uncontended inside a
/// sandbox, so this is the fixture spelling of "no rotation is in flight" — the
/// contended direction is what the two refusal tests below drive.
fn rotation_guard(name: &str) -> crate::runtime::RotationGuard {
    rotation_guard_for_mutation(&crate::profile::ProfileName::from(name))
        .expect("uncontended rotation lock")
}

fn acct_config() -> AppConfig {
    let profiles = vec![Profile::new("acct".to_string(), None, None)];
    crate::testutil::persist_profiles(&profiles);
    AppConfig {
        state: AppState::default(),
        profiles,
    }
}

#[test]
fn a_delayed_daemonless_publish_keeps_the_current_active_profile() {
    let home = HomeSandbox::new();
    seed_keyless_switch_profiles();
    assert!(!crate::daemon::singleton_held().expect("probe daemon singleton"));

    let p1 = switch_handle_from_disk();
    let p2 = switch_handle_from_disk();
    let (reached_tx, reached_rx) = crossbeam_channel::bounded(1);
    let (release_tx, release_rx) = crossbeam_channel::bounded(1);

    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            switch_profile_synced(&p1, &"b".into(), || {
                reached_tx.send(()).expect("test awaits rendezvous");
                release_rx
                    .recv_timeout(SWITCH_PUBLISH_WAIT)
                    .expect("test releases publication before the hang deadline");
            })
        });

        reached_rx
            .recv_timeout(SWITCH_PUBLISH_WAIT)
            .expect("P1 built its body and released its locks before the commit");
        assert_eq!(persisted_active(), "b");
        crate::lock::with_state_lock(|_held| Ok(()))
            .expect("P1 holds no state flock while publication is delayed");

        switch_profile(&p2, &"c".into()).expect("P2 switches B to C");
        assert_eq!(persisted_active(), "c");
        assert_eq!(feed_active(&home), "c");

        release_tx.send(()).expect("release P1 publication");
        worker
            .join()
            .expect("P1 worker did not panic")
            .expect("P1 switch completed");
    });

    assert_eq!(persisted_active(), "c");
    assert_eq!(feed_active(&home), "c");
}

#[test]
fn ordered_daemonless_switch_publishes_the_latest_state() {
    let home = HomeSandbox::new();
    seed_keyless_switch_profiles();

    let p1 = switch_handle_from_disk();
    switch_profile(&p1, &"b".into()).expect("P1 switches A to B");
    let p2 = switch_handle_from_disk();
    switch_profile(&p2, &"c".into()).expect("P2 switches B to C");

    assert_eq!(persisted_active(), "c");
    assert_eq!(feed_active(&home), "c");
}

#[test]
fn classify_env_key_flags_managed_keys() {
    let p = Profile::new("acct".to_string(), None, None);
    assert!(matches!(
        classify_env_key(&p, &[], "ANTHROPIC_BASE_URL"),
        Some(EnvKeyCollision::Managed(_))
    ));
    assert!(matches!(
        classify_env_key(&p, &[], "CLAUDE_CODE_SUBAGENT_MODEL"),
        Some(EnvKeyCollision::Managed(_))
    ));
    assert_eq!(classify_env_key(&p, &[], "ANTHROPIC_CUSTOM_FLAG"), None);
}

/// The effort row writes `CLAUDE_CODE_EFFORT_LEVEL`, so a custom entry with
/// that name would silently override it: the collision prompt names the row.
#[test]
fn classify_env_key_names_the_effort_field() {
    let p = Profile::new("acct".to_string(), None, None);
    assert_eq!(
        classify_env_key(&p, &[], "CLAUDE_CODE_EFFORT_LEVEL"),
        Some(EnvKeyCollision::Managed("the effort field"))
    );
}

#[test]
fn classify_env_key_flags_own_field_by_sorted_index() {
    let mut p = Profile::new("acct".to_string(), None, None);
    p.env.insert("ZED".to_string(), "1".to_string());
    p.env.insert("ALPHA".to_string(), "2".to_string());
    // BTreeMap order: ALPHA(0), ZED(1).
    assert_eq!(
        classify_env_key(&p, &[], "ALPHA"),
        Some(EnvKeyCollision::ProfileField(0))
    );
    assert_eq!(
        classify_env_key(&p, &[], "ZED"),
        Some(EnvKeyCollision::ProfileField(1))
    );
}

#[test]
fn classify_env_key_base_settings_only_for_external_keys() {
    let mut p = Profile::new("acct".to_string(), None, None);
    p.env.insert("OWN".to_string(), "1".to_string());
    let base = vec![
        "OWN".to_string(),
        "EXTERNAL".to_string(),
        "ANTHROPIC_BASE_URL".to_string(),
    ];
    // Managed + own-field checks win before the base check, so only a key that is
    // neither (genuinely external) classifies as BaseSettings.
    assert_eq!(
        classify_env_key(&p, &base, "EXTERNAL"),
        Some(EnvKeyCollision::BaseSettings)
    );
    assert_eq!(
        classify_env_key(&p, &base, "OWN"),
        Some(EnvKeyCollision::ProfileField(0))
    );
    assert!(matches!(
        classify_env_key(&p, &base, "ANTHROPIC_BASE_URL"),
        Some(EnvKeyCollision::Managed(_))
    ));
    assert_eq!(classify_env_key(&p, &base, "FRESH"), None);
}

/// macOS reality: `~/.claude/.credentials.json` is a regular-file Keychain mirror
/// of the ACTIVE account (not clauth's symlink). Switching to another profile must
/// succeed — the live file matches the active profile (already captured), so it is
/// safe to replace even though it legitimately differs from the target. Regression
/// for `Error: refusing to replace .credentials.json — live file differs from
/// profile 'xfx'; resolve divergence first` on every `clauth <name>`.
#[test]
fn switch_replaces_active_account_mirror_without_refusing() {
    let _home = HomeSandbox::new();

    let mk = |name: &str, access: &str| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some(format!("{access}-refresh")),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&p).expect("save profile");
        p
    };
    let active = mk("cl-ax", "cl-ax-access");
    let target = mk("xfx", "xfx-access");

    // Live file = a plain regular file whose content matches the ACTIVE profile
    // (exactly what Claude Code mirrors from the Keychain on macOS).
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(active.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![active, target],
    };
    config.state.profiles = vec!["cl-ax".into(), "xfx".into()];
    config.state.active_profile = Some("cl-ax".into());
    crate::profile::save_app_state(&config.state).expect("persist state");

    // Must NOT bail — the live file is the active account's captured mirror.
    let (config, ()) = through_handle(config, |h| {
        switch_profile(h, &crate::profile::ProfileName::from("xfx"))
            .expect("switch replaces the active-account mirror");
    });

    assert!(config.is_active(&crate::profile::ProfileName::from("xfx")));
    assert_eq!(
        crate::claude::classify_credentials_link(&crate::profile::ProfileName::from("xfx"))
            .expect("classify"),
        crate::claude::LinkState::LinkedTo,
        "after the switch the live path resolves to xfx's stored creds",
    );
}

/// Two logged-in profiles with `one` active and the live file mirroring it —
/// the shape both feed-publishing tests below switch out of.
fn two_profiles_active_on_one() -> AppConfig {
    let mk = |name: &str| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: format!("{name}-access"),
                refresh_token: Some(format!("{name}-refresh")),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&p).expect("save profile");
        p
    };
    let outgoing = mk("one");
    let target = mk("two");

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(outgoing.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![outgoing, target],
    };
    config.state.active_profile = Some("one".into());
    // Persisted, not just in memory: `ensure_installable` gates on
    // `profile::is_configured`, which reads the roster back off disk so a target
    // deleted by a concurrent CLI bounces before the relink tears the live slot
    // down. A fixture holding the roster only in memory reads as "not found".
    config.state.profiles = vec!["one".into(), "two".into()];
    crate::profile::save_app_state(&config.state).expect("save app state");
    config
}

/// The published feed must name the account the switch just landed on.
///
/// `~/.clauth/status.json` is the contract external readers follow
/// (`wiki/Daemon.md`), and only `clauth daemon` ever wrote it — so a switch made
/// in the TUI, by `clauth <name>`, or through the MCP tool left the published
/// `active_profile` naming the account the operator had just switched away
/// from: until the next tick when a daemon happened to be running to notice the
/// `profiles.toml` mtime, and forever when one was not.
#[test]
fn switch_publishes_the_status_feed_when_no_daemon_owns_it() {
    let home = HomeSandbox::new();
    let config = two_profiles_active_on_one();

    let feed = home.home().join(".clauth").join("status.json");
    assert!(!feed.exists(), "nothing has published a feed yet");

    through_handle(config, |h| {
        switch_profile(h, &"two".into()).expect("switch");
    });

    let published = std::fs::read(&feed).expect("the switch itself published the feed");
    let body: serde_json::Value = serde_json::from_slice(&published).unwrap();
    assert_eq!(body["active_profile"], "two");
    let flags: Vec<(String, bool)> = body["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_string(),
                p["active"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        flags,
        vec![("one".to_string(), false), ("two".to_string(), true)],
        "the per-profile active flags move with the top-level name",
    );
}

/// The no-op arm: a switch to the account ALREADY active changes nothing, so
/// republishing would rewrite a feed whose bytes are already correct — and
/// `publish_status`'s probe-to-stamp flow (stat every profile cache, read the
/// old feed) would run that rewrite under no switch at all. `changed` gating
/// the republish is what keeps a no-op switch off the disk entirely.
#[test]
fn a_no_op_switch_does_not_republish_the_feed() {
    let home = HomeSandbox::new();
    let config = two_profiles_active_on_one();

    through_handle(config, |h| {
        switch_profile(h, &"one".into()).expect("already-active is a no-op success");
    });

    assert!(
        !home.home().join(".clauth").join("status.json").exists(),
        "a switch that changed nothing must not write the feed"
    );
}

/// A live daemon OWNS the feed: it republishes every tick with the scheduler's
/// in-memory `fetch_status` / `next_refresh_at` / `pending_switch`, which a
/// single-shot build cannot see. A switch must leave the file to that daemon —
/// whose next tick is at most a second out — rather than overwrite the richer
/// body with a thinner one.
#[test]
fn switch_leaves_the_feed_to_a_running_daemon() {
    let home = HomeSandbox::new();
    let config = two_profiles_active_on_one();
    let _daemon = crate::daemon::hold_daemon_lock();

    through_handle(config, |h| {
        switch_profile(h, &"two".into()).expect("switch");
    });
    // Off disk, not the handle clone: the closure's return is `()`, so the
    // switch's landed marker is observable here only through the store it
    // persisted, which is also what any later clauth process would read.
    assert!(
        crate::profile::load_config()
            .expect("load")
            .is_active(&"two".into()),
        "the switch itself still lands"
    );
    assert!(
        !home.home().join(".clauth").join("status.json").exists(),
        "a daemon owns status.json; its own next tick republishes it",
    );
}

/// `switch_profile` to a name with no profile must bail BEFORE any side
/// effect. Pre-fix the existence check lived in `finish_switch` — LAST in the
/// sequence — so `force_link_profile_credentials` had already torn down the
/// live `.credentials.json` for a ghost target (a profile deleted by
/// `clauth delete` while a queued auto-switch — e.g. a daemon's pending
/// switch — MCP switch, or CLI switch still held its name), destroying the
/// live login even though the switch itself failed.
#[test]
fn switch_to_a_missing_profile_bails_before_touching_the_live_link() {
    let _home = HomeSandbox::new();

    let mut p = Profile::new("keeper".to_string(), None, None);
    p.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "keeper-access".to_string(),
            refresh_token: Some("keeper-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&p).expect("save profile");

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(p.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![p],
    };
    config.state.active_profile = Some("keeper".into());

    let (config, err) = through_handle(config, |h| {
        switch_profile(h, &crate::profile::ProfileName::from("ghost")).expect_err("ghost must bail")
    });
    assert!(
        err.to_string().contains("not found"),
        "bail names the cause, got: {err}"
    );
    assert!(
        config.is_active(&crate::profile::ProfileName::from("keeper")),
        "active unchanged"
    );
    assert!(live_path.exists(), "the live credentials file survives");
    let stored = crate::profile::profile_dir(&crate::profile::ProfileName::from("keeper"))
        .unwrap()
        .join("credentials.json");
    assert!(stored.exists(), "keeper's stored credentials survive");
}

/// The fresh-membership gate in `ensure_switch_target_ok` (not the in-memory
/// `find`) is what bounces a target deleted on disk while a caller holds a
/// stale config. It runs BEFORE `force_link_profile_credentials`, so the live
/// slot is never torn down for a ghost — the failure mode a `finish_switch`-only
/// gate would leave open.
#[test]
fn switch_profile_refuses_a_target_deleted_on_disk() {
    let _home = HomeSandbox::new();

    let mk = |name: &str, access: &str| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some(format!("{access}-refresh")),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        save_profile(&p).expect("save profile");
        p
    };
    let active = mk("keeper", "keeper-access");
    let victim = mk("victim", "victim-access");

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(active.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("keeper".into()),
            profiles: vec!["keeper".into(), "victim".into()],
            ..AppState::default()
        },
        profiles: vec![active, victim],
    };
    save_app_state(&config.state).expect("persist state");

    // The leg's snapshot predates the delete.
    let stale = config.clone();

    // CLI account mutation: delete victim out from under the stale snapshot.
    // `victim` is not active on the delete config, so the live file survives and
    // the gate under test is what refuses, not a missing live slot.
    let mut disk = crate::profile::load_config().expect("load disk config");
    disk.state.active_profile = None;
    let guard = rotation_guard("victim");
    delete_profile(
        &mut disk,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect("delete");
    drop(guard);

    let (stale, err) = through_handle(stale, |h| {
        switch_profile(h, &crate::profile::ProfileName::from("victim"))
            .expect_err("a deleted target must be refused")
    });
    assert_eq!(err.to_string(), "profile 'victim' not found");
    assert!(
        stale.is_active(&crate::profile::ProfileName::from("keeper")),
        "the active profile is unchanged"
    );
    assert!(
        live_path.exists(),
        "the live credentials file must survive (the gate fires before force-link)"
    );
    assert!(
        !profile_dir(&crate::profile::ProfileName::from("victim"))
            .expect("dir")
            .exists(),
        "the deleted target's directory must stay deleted"
    );
}

/// The disabled gate is the shared locked action, not a CLI wrapper:
/// `switch_profile` itself — no `cmd_switch`, no MCP tool — refuses a
/// disabled target and leaves `active_profile` untouched. Covers #1/#4/#6:
/// every switch primitive funnels through the same `ensure_switch_target_ok`
/// chokepoint this exercises directly.
#[test]
fn switch_profile_refuses_a_disabled_target_and_leaves_active_unchanged() {
    let _home = HomeSandbox::new();
    let active = Profile::new("active".to_string(), None, None);
    save_profile(&active).expect("save active");
    let mut target = Profile::new("target".to_string(), None, None);
    target.disabled = true;

    let config = AppConfig {
        state: AppState {
            active_profile: Some("active".into()),
            profiles: vec!["active".into(), "target".into()],
            ..AppState::default()
        },
        profiles: vec![active, target],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let (config, err) = through_handle(config, |h| {
        switch_profile(h, &crate::profile::ProfileName::from("target"))
            .expect_err("a disabled target must be refused")
    });
    assert_eq!(err.to_string(), "'target': account is disabled");
    assert!(
        config.is_active(&crate::profile::ProfileName::from("active")),
        "active profile must be unchanged"
    );
}

/// AUTH-4 parity, TUI side: `auto_switch_if_needed` must leave an auth-broken
/// active even when its (frozen-stale) usage still reads as headroom — the
/// same wedge `scan_auto_switch` had on the daemon side. Pre-fix, the
/// exhaustion gate alone returned `None` here and the TUI parked on the dead
/// account forever.
#[test]
fn auto_switch_if_needed_walks_off_a_broken_active() {
    use crate::fallback::SwitchAction;
    use crate::usage::{UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = HomeSandbox::new();

    let mut usage_map = HashMap::new();
    let mut mk = |name: &str, access: &str, util: f64, resets_at: i64| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some(format!("{access}-refresh")),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        usage_map.insert(
            name.to_string(),
            UsageInfo {
                five_hour: Some(UsageWindow {
                    utilization: util,
                    resets_at: Some(epoch_secs_to_iso(resets_at)),
                }),
                ..Default::default()
            },
        );
        crate::profile::save_profile(&p).expect("save profile");
        p
    };
    // Active "a": broken, last-ever read maxed on a LAPSED window (reads as
    // idle headroom). Target "b": healthy, live window with real headroom.
    let a = mk("a", "a-access", 100.0, now_epoch_secs() - 3600);
    let b = mk("b", "b-access", 10.0, now_epoch_secs() + 3600);

    // Live file = the active account's own captured mirror (macOS shape), so
    // the switch's foreign-file guard sees its own mirror and proceeds.
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(a.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            auth_broken: vec!["a".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(
        action,
        Some(SwitchAction::To("b".to_string())),
        "a dead active with stale-headroom usage must still be walked away from"
    );
    assert!(config.is_active(&crate::profile::ProfileName::from("b")));
}

/// m1: the startup one-shot routes a key-rejected third-party ACTIVE through the
/// same bypass as an OAuth auth-broken one — the durable verdict (no live
/// `ThirdPartyBroken` set exists yet) so a rejected key never parks the TUI for
/// one cadence on a dead account.
#[test]
fn auto_switch_if_needed_walks_off_a_key_rejected_active() {
    use crate::fallback::SwitchAction;
    use crate::providers::Provider;
    use crate::usage::{UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["a", "b"]);

    // Active "a": a z.ai api-key member whose key was rejected, last read maxed
    // on a LAPSED window (reads as idle headroom — the wedge the bypass closes).
    let mut a = Profile::new("a".to_string(), None, None);
    a.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    a.api_key = Some("a-key".to_string());
    a.provider = Provider::from_base_url(a.base_url.as_deref().unwrap());
    let mut usage_map: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    usage_map.insert(
        "a".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 100.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() - 3600)),
            }),
            ..Default::default()
        },
    );
    let fp = crate::usage::profile_credential_fingerprint(&a).unwrap();
    crate::profile_cache::write_auth_expired(&a.name, fp);
    crate::profile::save_profile(&a).expect("save profile");

    // Target "b": healthy OAuth member with a live headroom window.
    let mut b = Profile::new("b".to_string(), None, None);
    b.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "b-access".to_string(),
            refresh_token: Some("b-access-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    usage_map.insert(
        "b".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 10.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
            }),
            ..Default::default()
        },
    );
    crate::profile::save_profile(&b).expect("save profile");

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(
        action,
        Some(SwitchAction::To("b".to_string())),
        "a key-rejected active with stale-headroom usage must still be walked away from"
    );
    assert!(config.is_active(&crate::profile::ProfileName::from("b")));
}

/// The scoped trigger through the REAL UI one-shot: `auto_switch_if_needed`
/// must hop off an otherwise-healthy active whose per-model week is spent —
/// through the scoped trigger's target walk — and actually land the switch.
#[test]
fn auto_switch_if_needed_hops_off_a_scoped_blocked_active() {
    use crate::fallback::SwitchAction;
    use crate::usage::{ScopedWindow, UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = HomeSandbox::new();

    let creds = |name: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(format!("rt-{name}")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut usage_map: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    let mut mk = |name: &str, scoped: Vec<ScopedWindow>| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(creds(name));
        usage_map.insert(
            name.to_string(),
            UsageInfo {
                five_hour: Some(UsageWindow {
                    utilization: 10.0,
                    resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
                }),
                seven_day: Some(UsageWindow {
                    utilization: 40.0,
                    resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
                }),
                weekly_scoped: scoped,
                ..Default::default()
            },
        );
        crate::profile::save_profile(&p).expect("save profile");
        p
    };
    let a = mk(
        "a",
        vec![ScopedWindow {
            label: "7d fable".into(),
            window: UsageWindow {
                utilization: 100.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
            },
        }],
    );
    let b = mk("b", vec![]);
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(a.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(
        action,
        Some(SwitchAction::To("b".to_string())),
        "a healthy active with a spent per-model week must hop to the clear member"
    );
    assert!(config.is_active(&crate::profile::ProfileName::from("b")));
}

/// Twin of the hop-off test above, but the only sibling is canceled: its
/// cached 5h window reads as idle headroom (the exact shape `is_canceled`
/// exists to catch), yet every request against it 403s. The scoped trigger's
/// target walk must skip it same as the main walk does, so the trigger finds
/// nothing and leaves the scoped-blocked active in place rather than relinking
/// onto a dead account.
#[test]
fn auto_switch_if_needed_does_not_hop_a_scoped_blocked_active_onto_a_canceled_member() {
    use crate::usage::{
        PlanInfo, PlanTier, ScopedWindow, UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs,
    };
    let _home = HomeSandbox::new();

    let creds = |name: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(format!("rt-{name}")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut a = Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("a"));
    let mut usage_map: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    usage_map.insert(
        "a".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 10.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
            }),
            seven_day: Some(UsageWindow {
                utilization: 40.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
            }),
            weekly_scoped: vec![ScopedWindow {
                label: "7d fable".into(),
                window: UsageWindow {
                    utilization: 100.0,
                    resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
                },
            }],
            ..Default::default()
        },
    );
    crate::profile::save_profile(&a).expect("save profile");

    let mut b = Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("b"));
    usage_map.insert(
        "b".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 5.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
            }),
            plan: Some(PlanInfo {
                tier: PlanTier::Free,
                plan_display_name: None,
                subscription_status: Some("canceled".to_string()),
                codex_plan: None,
                email: None,
            }),
            ..Default::default()
        },
    );
    crate::profile::save_profile(&b).expect("save profile");

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(a.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(
        action, None,
        "a scoped-blocked active must not hop onto a canceled member reading idle headroom"
    );
    assert!(
        config.is_active(&crate::profile::ProfileName::from("a")),
        "active must stay put when the only sibling is canceled"
    );
}

/// The pinned-sink guard on the same one-shot: identical shape, but the
/// active is `last_resort` — parked on purpose, so the scoped hop must not
/// un-park it (the scheduler-walk twin is
/// `scoped_active_trigger_stays_parked_on_a_pinned_sink`).
#[test]
fn auto_switch_if_needed_keeps_a_scoped_blocked_sink_parked() {
    use crate::usage::{ScopedWindow, UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = HomeSandbox::new();

    let creds = |name: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(format!("rt-{name}")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut a = Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("a"));
    a.last_resort = true;
    let mut usage_map: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    usage_map.insert(
        "a".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 10.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
            }),
            weekly_scoped: vec![ScopedWindow {
                label: "7d fable".into(),
                window: UsageWindow {
                    utilization: 100.0,
                    resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
                },
            }],
            ..Default::default()
        },
    );
    crate::profile::save_profile(&a).expect("save a");
    let mut b = Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("b"));
    crate::profile::save_profile(&b).expect("save b");
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(a.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(action, None, "a pinned sink stays parked");
    assert!(config.is_active(&crate::profile::ProfileName::from("a")));
}

/// The h3-probe fixture shape: fake-keyed third-party profiles (no network
/// path), persisted through the real writers. `a` is
/// the active chain head, `b` the chain's second member, `c` the explicit
/// writer's target. `active_util`/`sibling_util` pick the decision — a clear
/// sibling yields `To("b")`, an exhausted one under `switch_off_when_spent`
/// yields `Off`.
fn seed_auto_dispatch_fixture(
    active_util: f64,
    sibling_util: f64,
    wrap_off: bool,
) -> (AppConfig, HashMap<String, crate::usage::UsageInfo>) {
    use crate::usage::{UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let mut usage_map: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    let mut mk = |name: &str, util: f64| {
        let mut p = Profile::new(
            name.to_string(),
            Some("https://api.deepseek.com".to_string()),
            Some("k".to_string()),
        );
        p.fallback_threshold = Some(95.0);
        usage_map.insert(
            name.to_string(),
            UsageInfo {
                five_hour: Some(UsageWindow {
                    utilization: util,
                    resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
                }),
                ..Default::default()
            },
        );
        crate::profile::save_profile(&p).expect("persist profile fixture");
        p
    };
    let a = mk("a", active_util);
    let b = mk("b", sibling_util);
    let c = mk("c", 10.0);
    let state = AppState {
        profiles: ["a", "b", "c"].into_iter().map(Into::into).collect(),
        fallback_chain: ["a", "b"].into_iter().map(Into::into).collect(),
        active_profile: Some("a".into()),
        switch_off_when_spent: wrap_off,
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("persist fixture state");
    (
        AppConfig {
            state,
            profiles: vec![a, b, c],
        },
        usage_map,
    )
}

/// The store bundle `auto_switch_if_needed` reads, seeded from a per-name
/// usage map the test built beside its profiles. A third-party-classified
/// member takes its provider stats (one 5h bar at its 5h utilization); an
/// OAuth member its OAuth entry. Freshness/staleness/kick verdicts stay empty:
/// none of these tests drives a freshness preference or a kick bypass.
fn one_shot_stores(
    config: &AppConfig,
    usage: &HashMap<String, crate::usage::UsageInfo>,
) -> OneShotStores {
    use crate::providers::{ThirdPartyStats, UsageBar};
    use std::collections::HashMap;
    let mut oauth: HashMap<String, crate::usage::UsageInfo> = HashMap::new();
    let mut third_party: HashMap<String, ThirdPartyStats> = HashMap::new();
    for p in &config.profiles {
        let Some(info) = usage.get(p.name.as_str()) else {
            continue;
        };
        if p.usage_cache_is_third_party() {
            third_party.insert(
                p.name.to_string(),
                ThirdPartyStats {
                    is_available: true,
                    rows: Vec::new(),
                    bars: info
                        .five_hour
                        .as_ref()
                        .map(|w| UsageBar {
                            label: "5h".to_string(),
                            pct: w.utilization,
                            resets_at: w.resets_at.clone(),
                            used: None,
                            total: None,
                            inference_quota: false,
                        })
                        .into_iter()
                        .collect(),
                    plan: None,
                    endpoint: None,
                    best_effort: false,
                },
            );
        } else {
            oauth.insert(p.name.to_string(), info.clone());
        }
    }
    OneShotStores {
        store: std::sync::Arc::new(crate::lockorder::RankedMutex::new(oauth)),
        third_party_usage_store: std::sync::Arc::new(crate::lockorder::RankedMutex::new(
            third_party,
        )),
        status: std::sync::Arc::new(crate::lockorder::RankedMutex::new(HashMap::new())),
        third_party_status: std::sync::Arc::new(crate::lockorder::RankedMutex::new(HashMap::new())),
        streaks: std::sync::Arc::new(crate::lockorder::RankedMutex::new(HashMap::new())),
        third_party_streaks: std::sync::Arc::new(
            crate::lockorder::RankedMutex::new(HashMap::new()),
        ),
        kick_blocks: std::sync::Arc::new(crate::lockorder::RankedMutex::new(HashMap::new())),
    }
}

struct OneShotStores {
    store: crate::usage::UsageStore,
    third_party_usage_store: crate::usage::ThirdPartyUsageStore,
    status: crate::usage::StatusStore,
    third_party_status: crate::usage::ThirdPartyStatusStore,
    streaks: crate::usage::PollStreaks,
    third_party_streaks: crate::usage::ThirdPartyStreaks,
    kick_blocks: crate::usage::KickBlocks,
}

impl OneShotStores {
    fn run(
        &self,
        config: &crate::profile::ConfigHandle,
        rate: Option<f64>,
    ) -> Result<Option<crate::fallback::SwitchAction>> {
        crate::fallback::auto_switch_if_needed(
            config,
            rate,
            &self.store,
            &self.third_party_usage_store,
            &self.status,
            &self.third_party_status,
            &self.streaks,
            &self.third_party_streaks,
            &self.kick_blocks,
        )
        .map(|taken| taken.map(|taken| taken.action))
    }
}

/// Drive one decision/dispatch ordering cell: arm the rendezvous for
/// `expected`, run the REAL `auto_switch_if_needed` on its own thread, release
/// a REAL `switch_profile(&disk_handle, "c")` into the interval after the
/// decision, and assert the writer waits out the automatic transaction and
/// lands last. The bounded wait is a negative observation discharged by the
/// join: the seam sits at the decision/dispatch boundary inside the hold, so
/// a shape that releases State between the two lets the writer finish inside
/// the window and reds the blocked-witness assert here; a shape that instead
/// moves the boundary away from the seam falls through to the final
/// persisted-state assert.
fn assert_explicit_switch_waits_out_the_auto_transaction(
    expected: crate::fallback::SwitchAction,
    final_active: &str,
) {
    let wrap_off = expected == crate::fallback::SwitchAction::Off;
    let sibling_util = if wrap_off { 96.0 } else { 10.0 };
    let (config, usage_map) = seed_auto_dispatch_fixture(96.0, sibling_util, wrap_off);
    let stores = one_shot_stores(&config, &usage_map);

    let handle: crate::profile::ConfigHandle =
        std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
    let auto_handle = std::sync::Arc::clone(&handle);
    let (decision_rx, permit_tx) =
        crate::fallback::install_auto_decision_rendezvous(expected.clone());
    let auto_worker = std::thread::spawn(move || stores.run(&auto_handle, None));

    let reached = decision_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the automatic actor reached the decision/dispatch boundary");
    assert_eq!(
        reached.action, expected,
        "the fixture forces exactly this decision"
    );

    let (explicit_done_tx, explicit_done_rx) = std::sync::mpsc::channel::<()>();
    // Registered so a red that unwinds the driver while the writer is still
    // queued on the state lock still joins it BEFORE `HomeSandbox::drop`
    // clears the home override — the writer's switch must never resolve
    // against the operator's real `~/.clauth`.
    let worker_done = crate::testutil::register_background_task();
    let explicit_worker = std::thread::spawn(move || {
        let writer_handle = switch_handle_from_disk();
        let result = switch_profile(&writer_handle, &"c".into());
        let _ = explicit_done_tx.send(());
        let _ = worker_done.send(());
        result
    });

    match explicit_done_rx.recv_timeout(std::time::Duration::from_secs(3)) {
        Ok(()) => panic!(
            "the explicit switch completed while the automatic decision-and-dispatch \
             transaction held State: the dispatch left the decision's state hold"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        Err(e) => panic!("unexpected channel error {e:?}"),
    }
    assert_eq!(
        persisted_active(),
        "a",
        "the explicit switch has not landed while the transaction holds State"
    );

    permit_tx.send(()).expect("release the automatic dispatch");
    let auto_result = auto_worker
        .join()
        .expect("the automatic actor did not panic")
        .expect("the automatic switch succeeded");
    explicit_worker
        .join()
        .expect("the explicit writer did not panic")
        .expect("the explicit switch succeeded");
    assert_eq!(
        auto_result,
        Some(expected),
        "the automatic dispatch applied its decision"
    );
    assert_eq!(
        persisted_active(),
        final_active,
        "the explicit switch that waited out the transaction lands last and wins"
    );
}

/// The post-decision gap: an explicit switch (CLI/TUI/MCP) released into the
/// interval between the automatic decision and its dispatch must wait for the
/// transaction and win — not complete inside the gap and then be overwritten
/// by the already-made decision. The shape that returned the decision out of
/// the state hold, dropped the config guard, and let the dispatch wrappers
/// re-take both locks left a real interval exactly there (the h3 probe
/// measured the automatic's stale `To("b")` persisting over the operator's
/// `c`).
#[test]
fn an_explicit_switch_cannot_slip_between_the_auto_decision_and_its_dispatch() {
    let _home = HomeSandbox::new();
    assert_explicit_switch_waits_out_the_auto_transaction(
        crate::fallback::SwitchAction::To("b".to_string()),
        "c",
    );
}

/// The Off dispatch arm shares the gap the `To` arm has: wrap-off mode, the
/// whole chain spent, no sink — the decision is `Off`, and an explicit switch
/// released after that decision must still wait out the transaction and land.
#[test]
fn an_explicit_switch_cannot_slip_between_the_auto_off_decision_and_its_dispatch() {
    let _home = HomeSandbox::new();
    assert_explicit_switch_waits_out_the_auto_transaction(crate::fallback::SwitchAction::Off, "c");
}

/// The decide-then-hold gap's DISK half: a cross-process switch (the shape
/// `clauth switch` / MCP takes) writes only the on-disk active marker, never
/// this process's in-memory config. Landed after the decision but before the
/// hold, the re-validate's disk read must see it and drop the stale decision
/// instead of overwriting it. Removing the disk half of the re-validate
/// survives the re-check and reds here.
#[test]
fn a_disk_only_switch_landed_after_the_decision_is_not_overwritten() {
    let _home = HomeSandbox::new();
    let (config, usage_map) = seed_auto_dispatch_fixture(96.0, 10.0, false);
    let stores = one_shot_stores(&config, &usage_map);

    let handle: crate::profile::ConfigHandle =
        std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
    let auto_handle = std::sync::Arc::clone(&handle);
    let gap = crate::fallback::install_auto_decision_gap();
    let auto_worker = std::thread::spawn(move || stores.run(&auto_handle, None));

    let decided = gap
        .reached
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the automatic actor reached the decision/hold gap");
    assert_eq!(
        decided,
        crate::fallback::SwitchAction::To("b".to_string()),
        "the fixture forces exactly this decision"
    );
    // A disk-only switch: it lands on the independent handle, so this TUI's
    // in-memory config still names "a" while the on-disk marker becomes "c".
    let writer_handle = switch_handle_from_disk();
    switch_profile(&writer_handle, &"c".into()).expect("disk-only switch lands");
    gap.release.send(()).expect("release the automatic actor");

    let result = auto_worker
        .join()
        .expect("the automatic actor did not panic")
        .expect("the decision phase succeeded");
    assert_eq!(result, None, "the one-shot drops the stale decision");
    assert_eq!(persisted_active(), "c", "the disk-only switch survives");
}

/// The decide-then-hold gap's IN-MEMORY half: an in-process active change (the
/// shape a worker thread's switch takes) updates this process's config without
/// a matching disk write first. Landed after the decision but before the hold,
/// the re-validate's in-memory read must see it and drop the stale decision.
/// Removing the in-memory half of the re-validate survives the re-check and
/// reds here.
#[test]
fn an_in_process_active_change_landed_after_the_decision_is_not_overwritten() {
    let _home = HomeSandbox::new();
    let (config, usage_map) = seed_auto_dispatch_fixture(96.0, 10.0, false);
    let stores = one_shot_stores(&config, &usage_map);

    let handle: crate::profile::ConfigHandle =
        std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
    let auto_handle = std::sync::Arc::clone(&handle);
    let gap = crate::fallback::install_auto_decision_gap();
    let auto_worker = std::thread::spawn(move || stores.run(&auto_handle, None));

    let decided = gap
        .reached
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the automatic actor reached the decision/hold gap");
    assert_eq!(
        decided,
        crate::fallback::SwitchAction::To("b".to_string()),
        "the fixture forces exactly this decision"
    );
    // An in-memory-only change: the config names "c", the on-disk marker stays
    // "a" — no writer touched it.
    {
        let mut cfg = handle.lock().expect("config mutex poisoned");
        cfg.state.active_profile = Some("c".into());
    }
    gap.release.send(()).expect("release the automatic actor");

    let result = auto_worker
        .join()
        .expect("the automatic actor did not panic")
        .expect("the decision phase succeeded");
    assert_eq!(result, None, "the one-shot drops the stale decision");
    assert_eq!(
        handle
            .lock()
            .expect("config mutex poisoned")
            .state
            .active_profile
            .as_deref(),
        Some("c"),
        "the in-process active change survives"
    );
    assert_eq!(
        persisted_active(),
        "a",
        "an in-memory-only change never touches the on-disk marker"
    );
}

/// CONTROL, green before and after the fix: a healthy active below its
/// threshold yields no decision, the call dispatches nothing and republishes
/// nothing, and a following explicit switch lands and stays.
#[test]
fn auto_switch_with_headroom_yields_no_dispatch_and_leaves_an_explicit_switch_in_place() {
    let home = HomeSandbox::new();
    let (config, usage_map) = seed_auto_dispatch_fixture(10.0, 10.0, false);
    let stores = one_shot_stores(&config, &usage_map);

    let (_config, action) = through_handle(config, |h| stores.run(h, None).expect("auto decision"));
    assert_eq!(action, None, "a healthy active yields no decision");
    assert!(
        !home.home().join(".clauth").join("status.json").exists(),
        "no decision means no dispatch and no republish"
    );

    let writer_handle = switch_handle_from_disk();
    switch_profile(&writer_handle, &"c".into()).expect("explicit switch lands");
    assert_eq!(persisted_active(), "c");
}

#[test]
fn edit_profile_env_persists_to_config_toml() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    let mut env = BTreeMap::new();
    env.insert("FOO".to_string(), "bar".to_string());
    edit_profile_env(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |e| *e = env,
    )
    .expect("set env");

    assert_eq!(
        config
            .find(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .env
            .get("FOO"),
        Some(&"bar".to_string())
    );
    let toml = std::fs::read_to_string(
        profile_dir(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .join("config.toml"),
    )
    .expect("config.toml written");
    assert!(
        toml.contains("FOO"),
        "custom env key persisted to config.toml"
    );

    // Clearing the map persists too.
    edit_profile_env(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |e| *e = BTreeMap::new(),
    )
    .expect("clear env");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .env
            .is_empty()
    );
}

#[test]
fn edit_profile_env_strips_removed_keys_from_live_settings_when_active() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    config.state.active_profile = Some("acct".into());
    crate::profile::update_app_state(|s, held| s.set_active(Some("acct".into()), held))
        .expect("persist the active marker");

    let mut env = BTreeMap::new();
    env.insert("KEEP".to_string(), "1".to_string());
    env.insert("DROP".to_string(), "2".to_string());
    edit_profile_env(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |e| *e = env,
    )
    .expect("write both");
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(live.contains(&"KEEP".to_string()) && live.contains(&"DROP".to_string()));

    // Removing DROP must strip it from the live settings.json, not leak it.
    let mut env2 = BTreeMap::new();
    env2.insert("KEEP".to_string(), "1".to_string());
    edit_profile_env(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |e| *e = env2,
    )
    .expect("drop one");
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(live.contains(&"KEEP".to_string()));
    assert!(
        !live.contains(&"DROP".to_string()),
        "a removed key is stripped from the live settings on re-apply"
    );
}

// ── set_profile_default_model (`clauth login --model`, &crate::profile::ProfileName::from(the create-form row)) ──
// (the ensure_login_profile tests were dropped with the fn — `clauth login` now
//  mints tokens via the browser flow and captures a profile, rather than
//  pre-creating a blank one; `--model` is applied to the captured profile.)

/// `acct_config`'s account saved and claimed, the way a login claims the
/// account its `--model` lands on.
fn acct_on_disk(config: &AppConfig) -> crate::profile::ProfileId {
    let acct = config
        .find(&crate::profile::ProfileName::from("acct"))
        .expect("acct");
    crate::profile::save_profile(acct).expect("save acct");
    crate::testutil::profile_id("acct")
}

#[test]
fn set_profile_default_model_persists_to_config_toml() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    let account = acct_on_disk(&config);
    set_profile_default_model(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        &account,
        "opus",
    )
    .expect("set model");

    assert_eq!(
        config
            .find(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .models
            .default
            .as_deref(),
        Some("opus")
    );
    let toml = std::fs::read_to_string(
        profile_dir(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .join("config.toml"),
    )
    .expect("config.toml written");
    assert!(toml.contains("opus"), "model persisted to config.toml");
}

#[test]
fn set_profile_default_model_preserves_alias_overrides() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    let account = acct_on_disk(&config);
    edit_profile_model(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |m| {
            *m = ModelSettings {
                opus: Some("claude-opus-4-8".to_string()),
                ..ModelSettings::default()
            }
        },
    )
    .expect("seed opus alias");

    set_profile_default_model(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        &account,
        "sonnet",
    )
    .expect("set default");

    let profile = config
        .find(&crate::profile::ProfileName::from("acct"))
        .unwrap();
    assert_eq!(profile.models.default.as_deref(), Some("sonnet"));
    assert_eq!(
        profile.models.opus.as_deref(),
        Some("claude-opus-4-8"),
        "setting the default must not clobber an existing alias override"
    );
}

#[test]
fn set_profile_default_model_blank_clears_default() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    let account = acct_on_disk(&config);
    set_profile_default_model(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        &account,
        "opus",
    )
    .expect("set model");
    set_profile_default_model(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        &account,
        "   ",
    )
    .expect("clear model");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("acct"))
            .unwrap()
            .models
            .default
            .is_none(),
        "blank input clears the default, mirroring the Setup tab's ⏎ commit"
    );
}

#[test]
fn edit_profile_preset_writes_endpoint_and_models_in_one_shot() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();

    // Seed an api key + an old model block so we can prove both are preserved
    // (the key entirely, and the model block replaced — not merged).
    config.profiles[0].api_key = Some("sk-secret".to_string());
    config.profiles[0].models.opus = Some("old-opus".to_string());
    config.profiles[0].models.default = Some("old-default".to_string());

    edit_profile_preset(
        &mut config,
        &crate::profile::ProfileName::from("acct"),
        |url, models, _| {
            *url = Some("https://api.deepseek.com/anthropic".to_string());
            *models = ModelSettings {
                default: Some("deepseek-chat".to_string()),
                ..ModelSettings::default()
            };
            Ok(())
        },
    )
    .expect("preset applied");

    let profile = config
        .find(&crate::profile::ProfileName::from("acct"))
        .unwrap();
    assert_eq!(
        profile.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "endpoint landed"
    );
    assert_eq!(
        profile.models.default.as_deref(),
        Some("deepseek-chat"),
        "default model landed"
    );
    assert_eq!(
        profile.models.opus, None,
        "the model block is replaced wholesale, not merged"
    );
    assert_eq!(
        profile.api_key.as_deref(),
        Some("sk-secret"),
        "the account's own key survives a preset stamp"
    );
}

#[test]
fn validate_profile_name_accepts_email_rejects_path_chars() {
    let _home = HomeSandbox::new();
    for name in [
        "claude@domain.com",
        "user2@domain.com",
        "claude+work@gmail.com",
    ] {
        assert!(
            validate_profile_name(name, Harness::Claude, None).is_ok(),
            "{name} rejected"
        );
    }
    // path separators / windows-reserved chars stay blocked so the name can't
    // escape its profiles/<name> directory segment. The charset half alone
    // (what the preset store runs) blocks the same set.
    for name in ["a/b", "a\\b", "a:b", ".lead", "a b"] {
        assert!(
            validate_profile_name(name, Harness::Claude, None).is_err(),
            "{name} accepted"
        );
        assert!(validate_name_chars(name).is_err(), "{name} passed chars");
    }
}

/// The rosters are read from DISK inside the check — decision 2 of the codex
/// plan. A caller cannot curate the cross-harness half away by passing a
/// list, because there is no list to pass.
#[test]
fn a_name_the_other_harness_holds_is_refused_naming_the_holder() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    save_app_state(&crate::profile::AppState {
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    let err = validate_profile_name("cx", Harness::Claude, None)
        .expect_err("a codex-held name must refuse on the claude side");
    assert!(err.to_string().contains("codex"), "names the holder: {err}");
    // Case-insensitive, same as the own-roster duplicate rule.
    assert!(validate_profile_name("CX", Harness::Claude, None).is_err());

    let err = validate_profile_name("cl", Harness::Codex, None)
        .expect_err("a claude-held name must refuse on the codex side");
    assert!(
        err.to_string().contains("claude"),
        "names the holder: {err}"
    );

    // A free name passes on both sides.
    assert!(validate_profile_name("fresh", Harness::Claude, None).is_ok());
    assert!(validate_profile_name("fresh", Harness::Codex, None).is_ok());
}

/// The own-roster duplicate check keeps its rename-in-place exemption, and the
/// codex side gets the same rule against its own roster.
#[test]
fn the_own_roster_duplicate_keeps_the_rename_exemption() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    save_app_state(&crate::profile::AppState {
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    assert!(validate_profile_name("cl", Harness::Claude, None).is_err());
    assert!(validate_profile_name("cl", Harness::Claude, Some("cl")).is_ok());
    assert!(
        validate_profile_name("CL", Harness::Claude, Some("cl")).is_ok(),
        "a case-only rename of the same profile is a rename-in-place"
    );
    assert!(validate_profile_name("cx", Harness::Codex, None).is_err());
    assert!(validate_profile_name("cx", Harness::Codex, Some("cx")).is_ok());
}

/// A NEW name starting with `-` refuses on both harnesses: every command clauth
/// prints for it (`clauth login -x`) would parse it as a flag. The `.` refusal
/// shares the one line. The charset check alone keeps admitting it, because it
/// also re-checks names already stored (the Keychain ownership ledger, the API's
/// session create, the preset list, a codex re-login).
#[test]
fn a_new_name_starting_with_a_dash_is_refused() {
    let _home = HomeSandbox::new();
    let line = "name: letters, digits and - _ . @ + only, and can't start with '.' or '-'";
    for name in ["-x", "--x", "-", "---", " -x ", ".lead"] {
        for harness in [Harness::Claude, Harness::Codex] {
            let err = validate_profile_name(name, harness, None)
                .expect_err("a dash- or dot-led new name must refuse");
            assert_eq!(err.to_string(), line, "{name:?} on {harness}");
        }
    }
    assert!(
        validate_profile_name("-x", Harness::Claude, Some("-x")).is_err(),
        "a rename onto a dash-led name refuses too"
    );
    assert_eq!(
        validate_name_chars("-x").expect("a stored dash-led name still passes the charset"),
        "-x"
    );
    assert!(validate_profile_name("a-x", Harness::Claude, None).is_ok());
}

/// A NEW name equal to a clauth subcommand refuses: the bare `clauth <name>`
/// switch loses to the subcommand, so `clauth list` could never reach it.
/// Hidden subcommands and clap's generated `help` count; the match is exact,
/// since `clauth List` is no subcommand and does reach the account.
#[test]
fn a_new_name_a_subcommand_holds_is_refused() {
    let _home = HomeSandbox::new();
    for name in ["list", "start", "switch", "help", "__api-key", "run"] {
        for harness in [Harness::Claude, Harness::Codex] {
            let err = validate_profile_name(name, harness, None)
                .expect_err("a subcommand name must refuse");
            assert_eq!(
                err.to_string(),
                format!(
                    "'{name}' is a clauth command, so `clauth {name}` can never switch to it; \
                     pick another name"
                ),
                "{harness}"
            );
        }
    }
    assert!(validate_profile_name("List", Harness::Claude, None).is_ok());
    assert!(validate_profile_name("lister", Harness::Claude, None).is_ok());
}

/// The capture-name flavor: tolerate an own-roster collision (it routes into
/// capture-into-existing) while still refusing to shadow the other harness.
#[test]
fn the_cross_harness_half_stands_alone_for_the_capture_flow() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    save_app_state(&crate::profile::AppState {
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    assert!(
        validate_foreign_harness_free("cl", Harness::Claude).is_ok(),
        "an own-roster collision is this flavor's business to allow"
    );
    assert!(validate_foreign_harness_free("cx", Harness::Claude).is_err());
    assert!(
        validate_foreign_harness_free("CX", Harness::Claude).is_err(),
        "names fold case across the rosters, so `CX` is the codex `cx`"
    );
}

// ── codex CRUD: switch + delete against codex-profiles.toml ────────────────

/// A codex switch writes the codex file's active slot and nothing anywhere
/// else — decision 4's per-harness independence, observed rather than assumed.
#[test]
fn switch_codex_moves_only_the_codex_slot() {
    let _home = HomeSandbox::new();
    write_codex_state("active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\n");
    save_app_state(&crate::profile::AppState {
        active_profile: Some("cl".into()),
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    switch_codex_profile("cx2").expect("switch");

    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert_eq!(state.active_profile().map(|n| n.as_str()), Some("cx2"));
    assert_eq!(
        crate::profile::active_profile_name().as_deref(),
        Some("cl"),
        "the claude active slot must not move on a codex switch"
    );

    let err = switch_codex_profile("ghost").expect_err("unknown name refuses");
    assert_eq!(err.to_string(), "codex profile 'ghost' not found");
}

/// The codex delete mirrors the claude one's order (dir before state) and
/// clears every slot the name occupies: roster, chain, active marker.
#[test]
fn delete_codex_removes_the_dir_and_every_slot() {
    let _home = HomeSandbox::new();
    write_codex_state(
        "active_profile = \"cx2\"\nprofiles = [\"cx1\", \"cx2\"]\nfallback_chain = [\"cx2\", \"cx1\"]\n",
    );
    let dir = profile_dir(&crate::profile::ProfileName::from("cx2")).expect("profile dir");
    crate::profile::mkdir_700(&dir).expect("mkdir profile");
    std::fs::write(dir.join("auth.json"), b"{}").expect("write auth");

    let detach = delete_codex_profile("cx2", false, &rotation_guard("cx2")).expect("delete");
    assert!(
        detach.slots.is_empty(),
        "no operator slot points at this store, so nothing is detached"
    );

    assert!(!dir.exists(), "the profile dir is removed");
    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert_eq!(state.profiles(), ["cx1"]);
    assert_eq!(state.active_profile(), None, "the active marker is cleared");
    assert!(
        !state.holds("cx2"),
        "the roster no longer holds the deleted name"
    );
    // The chain slot too — asserted on the saved bytes, since the chain has
    // no accessor yet: the name must be gone from the whole file.
    let raw = std::fs::read_to_string(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("codex-profiles.toml"),
    )
    .expect("read state");
    assert!(
        !raw.contains("cx2"),
        "no slot in the saved state still names the deleted profile: {raw}"
    );
    #[cfg(unix)]
    {
        let violations = crate::testutil::owner_only_violations(
            &crate::profile::clauth_dir().expect("clauth dir"),
        );
        assert!(
            violations.is_empty(),
            "the rewritten state file keeps owner-only modes: {violations:?}"
        );
    }
}

/// Dir before state, observed from the failure side: when the dir removal
/// fails, the roster entry must survive so the delete is retryable — state
/// persisted first would strand an orphan dir behind a record that is gone.
#[cfg(unix)]
#[test]
fn a_failed_codex_dir_removal_keeps_the_record() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    let dir = profile_dir(&crate::profile::ProfileName::from("cx")).expect("profile dir");
    crate::profile::mkdir_700(&dir).expect("mkdir profile");
    let profiles_root = dir.parent().expect("profiles root").to_path_buf();
    let rotation = rotation_guard("cx");
    // Read-only profiles/ makes the final rmdir of the profile dir fail.
    std::fs::set_permissions(&profiles_root, std::fs::Permissions::from_mode(0o500))
        .expect("chmod profiles");

    let err = delete_codex_profile("cx", false, &rotation).expect_err("the dir removal must fail");
    std::fs::set_permissions(&profiles_root, std::fs::Permissions::from_mode(0o700))
        .expect("restore profiles");

    assert_eq!(
        err.to_string(),
        "failed to remove profile directory for 'cx'",
        "the failure names the step"
    );
    assert!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("cx"),
        "a failed removal must leave the record for a retry"
    );
}

/// The caller resolves from a lock-free snapshot and then parks on an
/// unbounded confirm prompt; the destructive step re-checks membership under
/// the lock, so a record that vanished in that window — with its dir perhaps
/// already re-created by the other harness — refuses instead of removing a
/// dir the state no longer owns.
#[test]
fn delete_codex_refuses_a_dir_the_roster_no_longer_owns() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["other"]);
    let dir = profile_dir(&crate::profile::ProfileName::from("cx")).expect("profile dir");
    crate::profile::mkdir_700(&dir).expect("mkdir profile");
    std::fs::write(dir.join("credentials.json"), b"{}").expect("write foreign login");

    let err = delete_codex_profile("cx", false, &rotation_guard("cx"))
        .expect_err("no record, no removal");
    assert_eq!(err.to_string(), "codex profile 'cx' not found");
    assert!(
        dir.join("credentials.json").exists(),
        "the dir the roster does not own must be left untouched"
    );
}

/// A no-op switch (already active) must leave the file's exact bytes and
/// mtime alone: a hand-edited file is not rewritten through this binary's
/// serializer, and the reload fingerprint does not churn.
#[test]
fn a_noop_codex_switch_leaves_the_file_untouched() {
    let _home = HomeSandbox::new();
    let body = "# hand note\nactive_profile = \"cx\"\nprofiles = [\"cx\"]\nfrom_the_future = 1\n";
    write_codex_state(body);
    let path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("codex-profiles.toml");
    let epoch = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(5_000);
    crate::testutil::set_mtime(&path, epoch);

    switch_codex_profile("cx").expect("no-op switch");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read state"),
        body,
        "the comment and the unknown key survive a no-op verb"
    );
    assert_eq!(
        std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime"),
        epoch,
        "no write happened at all"
    );
}

/// Same live gate as the claude delete, one predicate; the codex-side copy says
/// remove, the claude side keeps delete (decision 7 on #69).
#[test]
fn delete_codex_refuses_a_live_session_unforced() {
    let home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["busy"]);
    let sessions = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");

    let err = delete_codex_profile("busy", false, &rotation_guard("busy"))
        .expect_err("live session blocks");
    assert_eq!(err.to_string(), "'busy' has a live session");
    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert!(state.holds("busy"), "the refused delete leaves the record");

    delete_codex_profile("busy", true, &rotation_guard("busy"))
        .expect("--force overrides the gate");
    assert!(
        !crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("busy")
    );
}

/// The job store is Claude Code's own statement about CLAUDE sessions; a torn
/// record (a job dir holding only `tmp/`, no `state.json`) is a claude-side
/// fault. A codex profile's live-session gate reads its marker flock alone, so
/// that same unreadable store refuses neither a codex capture nor a codex
/// delete.
#[test]
fn a_torn_claude_job_record_does_not_refuse_a_codex_capture() {
    let home = HomeSandbox::new();
    // A job dir mid-creation: `tmp/` exists, `state.json` does not yet.
    let torn = home.home().join(".claude").join("jobs").join("torn");
    std::fs::create_dir_all(torn.join("tmp")).expect("mkdir torn job dir");
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);

    codex_login_capture("cx").expect("a torn claude job record is a claude-only fault");
}

/// Same fault, same gate shape, the codex delete half.
#[test]
fn a_torn_claude_job_record_does_not_refuse_a_codex_delete() {
    let home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    let torn = home.home().join(".claude").join("jobs").join("torn");
    std::fs::create_dir_all(torn.join("tmp")).expect("mkdir torn job dir");

    delete_codex_profile("cx", false, &rotation_guard("cx"))
        .expect("a torn claude job record is a claude-only fault");
}

/// The codex delete takes the guard the claude delete takes, for the race its
/// doc names: a standby rotation racing `remove_dir_all` either resurrects an
/// orphan `auth.json` holding the pair it minted, or loses that pair after the
/// old single-use token was spent — `refresh_token_reused`, re-login only.
/// Composed the way `cmd_delete_codex` composes it: guard first, the delete
/// only if granted; released, the same delete completes.
#[test]
fn delete_codex_refuses_while_a_rotation_holds_the_lock() {
    let _home = HomeSandbox::new();
    write_codex_state(
        "active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\nfallback_chain = [\"cx1\", \"cx2\"]\n",
    );
    crate::testutil::write_codex_store("cx1", "{}");
    let dir = profile_dir(&crate::profile::ProfileName::from("cx1")).expect("profile dir");

    let holder = hold_rotation_lock("cx1");
    let outcome = rotation_guard_for_mutation(&crate::profile::ProfileName::from("cx1"))
        .and_then(|rotation| delete_codex_profile("cx1", false, &rotation));

    // Untouched-state first, error second, for the reason the claude twin
    // states: a guard handed out under contention runs the whole delete.
    assert!(
        dir.join("auth.json").exists(),
        "the refused delete must leave the store and its directory in place"
    );
    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert_eq!(state.profiles(), ["cx1", "cx2"], "the roster is untouched");
    assert_eq!(
        state.active_profile().map(|n| n.as_str()),
        Some("cx1"),
        "the active marker is untouched"
    );
    assert_eq!(
        state.fallback_chain(),
        ["cx1", "cx2"],
        "the chain is untouched"
    );
    assert_eq!(
        outcome
            .expect_err("an in-flight rotation must block the codex delete")
            .to_string(),
        "'cx1' has a token rotation in progress, retry in a moment"
    );

    drop(holder);
    delete_codex_profile("cx1", false, &rotation_guard("cx1"))
        .expect("the delete goes through once the rotation releases");
    assert!(
        !dir.exists(),
        "a released lock must let the same delete complete"
    );
    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert_eq!(state.profiles(), ["cx2"]);
    assert_eq!(state.active_profile(), None);
}

/// A quarantined chain refuses the switch by name, naming the fix, and moves
/// nothing; a fresh chain landing through the store writer retires the verdict
/// and the same switch goes through.
#[test]
fn switch_codex_refuses_a_quarantined_chain_until_a_fresh_one_lands() {
    let home = HomeSandbox::new();
    write_codex_state("active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\n");
    crate::testutil::write_codex_store(
        "cx2",
        &crate::testutil::codex_auth_body(&crate::testutil::jwt_with_exp(1_700_000_060), "rt.a"),
    );
    let reused = |_t: &str| -> Result<
        crate::codex_auth::CodexTokenResponse,
        crate::codex_auth::CodexRefreshError,
    > { Err(crate::codex_auth::CodexRefreshError::Reused) };
    assert_eq!(
        crate::codex_auth::standby_pass(
            "cx2",
            1_700_000_000_000,
            "2026-08-13T00:00:00Z".into(),
            &reused,
            &crate::testutil::fresh_activity(),
            &std::sync::atomic::AtomicBool::new(false)
        ),
        crate::codex_auth::StandbyOutcome::Failed
    );

    let err = switch_codex_profile("cx2").expect_err("a dead chain is no switch target");
    assert_eq!(
        err.to_string(),
        "'cx2': codex chain is broken (reused since 2026-08-13T00:00:00Z), run `clauth login cx2 --codex --browser`"
    );
    assert_eq!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .active_profile()
            .map(|n| n.as_str()),
        Some("cx1"),
        "the refused switch moves nothing"
    );

    // A fresh chain through the shared store writer (here the capture of a
    // fresh operator login; the browser mint the refusal names takes the same
    // writer) retires the verdict.
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx2").expect("re-capture");
    assert_eq!(crate::codex_auth::read_quarantine("cx2"), None);
    assert!(
        !profile_dir(&crate::profile::ProfileName::from("cx2"))
            .expect("dir")
            .join("auth.quarantine.json")
            .exists(),
        "the store writer retires the record itself, not only its claim on the new token"
    );
    switch_codex_profile("cx2").expect("a fresh chain switches");
    assert_eq!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .active_profile()
            .map(|n| n.as_str()),
        Some("cx2")
    );
}

// ── capture-name collision overwrite (issue #7) ────────────────────────────

/// Overwriting an existing profile on a capture-name collision must mutate it
/// in place: chain position, env, model/fallback config, and auto_start
/// survive; only credentials/base_url/api_key change; usage_history.jsonl
/// (a persisted log, not a cache) is untouched; the stale per-account fetch
/// caches are dropped since they now describe the wrong credentials.
#[test]
fn overwrite_captured_profile_keeps_config_and_history_swaps_credentials() {
    let _home = HomeSandbox::new();

    // "acme" sits in the MIDDLE of a 3-profile chain — a blind delete+append
    // would move it to the end, so this actually proves position survives an
    // in-place mutation rather than merely proving membership.
    let first = Profile::new("first".to_string(), None, None);
    save_profile(&first).expect("save first");
    let last = Profile::new("last".to_string(), None, None);
    save_profile(&last).expect("save last");

    let mut target = Profile::new("acme".to_string(), None, None);
    target.auto_start = true;
    target.env.insert("FOO".to_string(), "bar".to_string());
    target.fallback_threshold = Some(42.0);
    target.bell_threshold = Some(77.0);
    target.effort = Some("max".to_string());
    target.models.opus = Some("claude-opus-4".to_string());
    target.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&target).expect("save target");

    let history_path = profile_dir(&crate::profile::ProfileName::from("acme"))
        .unwrap()
        .join("usage_history.jsonl");
    std::fs::write(&history_path, b"{\"ts\":1}\n").expect("seed usage history");

    // Seed the transient fetch-state caches the overwrite must drop.
    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        crate::throughput::THROUGHPUT_CACHE_FILE,
    ] {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("acme"),
            file,
            &"stale",
        );
    }

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["first".into(), "acme".into(), "last".into()],
            fallback_chain: vec!["first".into(), "acme".into(), "last".into()],
            active_profile: Some("first".into()),
            ..AppState::default()
        },
        profiles: vec![first, target, last],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let snapshot = CaptureSnapshot {
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }),
        base_url: Some("https://api.example.com".to_string()),
        api_key: Some("new-api-key".to_string()),
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        snapshot,
    )
    .expect("overwrite in place");

    assert_eq!(
        config.profiles.len(),
        3,
        "no duplicate entry from a blind append"
    );
    let acme = config
        .find(&crate::profile::ProfileName::from("acme"))
        .expect("profile still present under the same name");
    assert_eq!(
        acme.access_token(),
        Some("new-access"),
        "credentials replaced"
    );
    assert_eq!(
        acme.base_url.as_deref(),
        Some("https://api.example.com"),
        "base_url replaced"
    );
    assert_eq!(
        acme.api_key.as_deref(),
        Some("new-api-key"),
        "api_key replaced"
    );
    assert!(acme.auto_start, "auto_start config preserved");
    assert_eq!(
        acme.env.get("FOO"),
        Some(&"bar".to_string()),
        "env map preserved"
    );
    assert_eq!(
        acme.fallback_threshold,
        Some(42.0),
        "fallback_threshold preserved"
    );
    assert_eq!(acme.bell_threshold, Some(77.0), "bell_threshold preserved");
    assert_eq!(acme.effort.as_deref(), Some("max"), "effort preserved");
    assert_eq!(
        acme.models.opus.as_deref(),
        Some("claude-opus-4"),
        "model settings preserved"
    );

    assert_eq!(
        config.state.fallback_chain,
        vec![
            crate::profile::ProfileName::from("first"),
            crate::profile::ProfileName::from("acme"),
            crate::profile::ProfileName::from("last"),
        ],
        "chain position must survive an in-place overwrite, not delete+append"
    );

    assert_eq!(
        std::fs::read_to_string(&history_path).unwrap(),
        "{\"ts\":1}\n",
        "usage_history.jsonl is the persisted log, not a cache — must survive"
    );

    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        crate::throughput::THROUGHPUT_CACHE_FILE,
    ] {
        let path = crate::profile_cache::profile_cache_path(
            &crate::profile::ProfileName::from("acme"),
            file,
        )
        .unwrap();
        assert!(
            !path.exists(),
            "{file} must be dropped — it describes the old account"
        );
    }
}

/// "Preserve key on reauth" (owner ruling, 2026-08-30): a browser reauth's
/// snapshot carries the minted tokens and nothing else (`run_oauth`),
/// so the uniform replace stripped a third-party profile's endpoint and key —
/// a login about the OAuth chain deleting the working api-key credential. A
/// field the snapshot omits keeps the stored one on a provider-set profile.
/// The console rule is unchanged: it keys on the EFFECTIVE provider, so an
/// Alibaba reauth keeps its session and a non-Alibaba one still clears it.
#[test]
fn browser_reauth_on_a_third_party_profile_keeps_its_endpoint_and_key() {
    let _home = HomeSandbox::new();

    fn pair(access: &str) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some("fresh-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }
    }
    let console = || crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };

    let mut ds = Profile::new(
        "ds-hybrid".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-old".to_string()),
    );
    ds.credentials = Some(pair("old-access"));
    ds.console = Some(console());
    let mut qwen = Profile::new(
        "qwen-hybrid".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        Some("sk-sp-old".to_string()),
    );
    qwen.credentials = Some(pair("old-access"));
    qwen.console = Some(console());
    save_profile(&ds).expect("save ds");
    save_profile(&qwen).expect("save qwen");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec![ds.name.clone(), qwen.name.clone()],
            ..AppState::default()
        },
        profiles: vec![ds, qwen],
    };

    for (name, access) in [("ds-hybrid", "ds-new"), ("qwen-hybrid", "qwen-new")] {
        let snapshot = CaptureSnapshot {
            credentials: Some(pair(access)),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        };
        overwrite_captured_profile(
            &mut config,
            &crate::profile::ProfileName::from(name),
            &crate::testutil::profile_id(name),
            snapshot,
        )
        .expect("reauth");
    }

    let ds = config
        .find(&crate::profile::ProfileName::from("ds-hybrid"))
        .expect("profile");
    assert_eq!(
        ds.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "a snapshot that omits the endpoint keeps the stored one"
    );
    assert_eq!(
        ds.api_key.as_deref(),
        Some("sk-old"),
        "a snapshot that omits the key keeps the stored one"
    );
    assert_eq!(
        ds.provider,
        Some(crate::providers::Provider::DeepSeek),
        "the provider is re-derived off the PRESERVED endpoint"
    );
    assert_eq!(
        ds.access_token(),
        Some("ds-new"),
        "the credential set is still replaced"
    );
    assert!(
        ds.console.is_none(),
        "non-Alibaba keeps the console-clearing rule"
    );

    let qwen = config
        .find(&crate::profile::ProfileName::from("qwen-hybrid"))
        .expect("profile");
    assert_eq!(
        qwen.base_url.as_deref(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com")
    );
    assert_eq!(qwen.api_key.as_deref(), Some("sk-sp-old"));
    assert_eq!(
        qwen.provider,
        Some(crate::providers::Provider::Alibaba),
        "the preserved endpoint keeps the Alibaba identity"
    );
    assert!(
        qwen.console.is_some(),
        "an Alibaba reauth keeps its console session — the clear keys on the \
         effective provider, and preservation does not change that rule"
    );
    assert_eq!(qwen.access_token(), Some("qwen-new"));
}

/// A switch that follows `switch_off` has no outgoing marker to read, and a
/// cleared `active_profile` is clauth's record rather than a statement about
/// `settings.json` — `switch_off` never touches the file. Stripping nothing
/// there leaves the departed account's `[env]` entries live while the same
/// write repoints the endpoint and `apiKeyHelper` at the incoming account.
/// Reachable unattended: the fallback walk switches off, then switches to.
///
/// `ANTHROPIC_AUTH_TOKEN` cannot show this — `build_claude_settings_json`
/// clears that one on every write, whatever the strip list says.
#[test]
fn a_switch_after_a_switch_off_does_not_inherit_the_departed_accounts_env() {
    let _home = HomeSandbox::new();

    let mut departing = Profile::new("departing".to_string(), None, None);
    departing.env.insert(
        "ANTHROPIC_API_KEY".to_string(),
        "departing-token".to_string(),
    );
    departing.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-departing".to_string(),
            refresh_token: Some("rt-departing".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let mut incoming = Profile::new(
        "incoming".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-incoming".to_string()),
    );
    incoming.credentials = None;
    save_profile(&departing).expect("save departing");
    save_profile(&incoming).expect("save incoming");

    let config = AppConfig {
        state: AppState {
            profiles: vec!["departing".into(), "incoming".into()],
            active_profile: Some("departing".into()),
            ..AppState::default()
        },
        profiles: vec![departing, incoming],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");
    #[allow(clippy::expect_used, reason = "test")]
    let departing_ref = config
        .find(&crate::profile::ProfileName::from("departing"))
        .expect("profile");
    crate::claude::apply_profile_to_claude_settings(departing_ref, &[])
        .expect("seed the departing account's env into the live settings");

    let (config, _departed) = through_handle(config, |h| switch_off(h).expect("switch off"));
    assert_eq!(
        config.state.active_profile, None,
        "fixture: the marker must be cleared, which is what the switch then reads"
    );

    through_handle(config, |h| {
        switch_profile(h, &crate::profile::ProfileName::from("incoming"))
            .expect("switch to the incoming account");
    });

    let settings = crate::profile::claude_dir()
        .ok()
        .map(|d| d.join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    assert!(
        !settings.contains("departing-token"),
        "the departed account's env entry must not survive under the incoming \
         account's endpoint: {settings}"
    );
}

/// "Widen to any endpoint" (owner ruling, 2026-08-30): the preserve keys on a
/// stored endpoint plus working inference auth, never on a RECOGNISED provider
/// — most endpoints in use (litellm, LMStudio, ollama, a router) resolve to
/// `provider: None` and lose exactly as much. An endpoint that is empty once
/// trimmed is no endpoint, spelled the way `effective_base_url` spells the
/// same emptiness test for the api key beside it.
#[test]
fn browser_reauth_keeps_a_generic_endpoint_and_key() {
    let _home = HomeSandbox::new();

    fn oauth_pair(access: &str) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some("refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }
    }

    let mut generic = Profile::new(
        "litellm".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-generic".to_string()),
    );
    generic.credentials = Some(oauth_pair("old-access"));
    let mut blank_endpoint = Profile::new(
        "blank-endpoint".to_string(),
        Some("   ".to_string()),
        Some("sk-generic".to_string()),
    );
    blank_endpoint.credentials = Some(oauth_pair("old-access"));
    save_profile(&generic).expect("save generic");
    save_profile(&blank_endpoint).expect("save blank");
    assert_eq!(
        config_provider_of(&generic),
        None,
        "fixture: the endpoint must be one clauth has no provider for",
    );

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["litellm".into(), "blank-endpoint".into()],
            ..AppState::default()
        },
        profiles: vec![generic, blank_endpoint],
    };

    for name in ["litellm", "blank-endpoint"] {
        overwrite_captured_profile(
            &mut config,
            &crate::profile::ProfileName::from(name),
            &crate::testutil::profile_id(name),
            CaptureSnapshot {
                credentials: Some(oauth_pair("new-access")),
                base_url: None,
                api_key: None,
                anchor: crate::actions::AnchorAction::Unproven,
                plan: None,
            },
        )
        .expect("reauth");
    }

    let generic = config
        .find(&crate::profile::ProfileName::from("litellm"))
        .expect("profile");
    assert_eq!(
        generic.base_url.as_deref(),
        Some("http://127.0.0.1:4000"),
        "an unrecognised endpoint is preserved like a recognised one"
    );
    assert_eq!(generic.api_key.as_deref(), Some("sk-generic"));
    assert_eq!(generic.provider, None, "and stays unrecognised");
    assert_eq!(generic.access_token(), Some("new-access"));

    let blank = config
        .find(&crate::profile::ProfileName::from("blank-endpoint"))
        .expect("profile");
    assert_eq!(
        blank.base_url, None,
        "a whitespace-only endpoint is no endpoint to preserve"
    );
    assert_eq!(
        blank.api_key, None,
        "and its key goes with it, rather than being kept against nothing"
    );
}

/// The preserve arm and the load boundary must count the same credential
/// shapes. The preserve gate (`has_own_inference_endpoint`) counts an
/// `[env] ANTHROPIC_AUTH_TOKEN` as working inference auth; the load
/// boundary's `effective_base_url` once counted only the api key, so an
/// env-token profile kept its endpoint through the reauth and then had it
/// nulled at the next `load_profile` — the freshly stored pair read as the
/// bearer-leak shape. The ruled preserve outcome must hold DURABLY: this
/// drives the whole shape end to end, preserve result first, then the load
/// that must agree with it. Both env spellings `has_inference_auth` counts
/// run the same drive, so the preserve arm's env half is pinned for each
/// key, not just the one the defect was filed on.
#[test]
fn an_env_token_profiles_endpoint_survives_reauth_and_the_next_load() {
    let _home = HomeSandbox::new();

    for (name, env_key) in [
        ("env-token", "ANTHROPIC_AUTH_TOKEN"),
        ("env-api-key", "ANTHROPIC_API_KEY"),
    ] {
        let mut profile = Profile::new(
            name.to_string(),
            Some("http://127.0.0.1:4000".to_string()),
            None,
        );
        profile
            .env
            .insert(env_key.to_string(), "env-bearer".to_string());
        save_profile(&profile).expect("save profile");
        assert_eq!(
            config_provider_of(&profile),
            None,
            "fixture: the endpoint must be one clauth has no provider for, so \
             the preserve gate cannot pass through provider recognition"
        );

        let mut config = AppConfig {
            state: AppState {
                profiles: vec![name.into()],
                ..AppState::default()
            },
            profiles: vec![profile],
        };

        // A browser reauth snapshot: the minted pair, nothing else (each its
        // own chain, as every mint is). The profile's inference auth is the
        // env entry, so the endpoint must survive the overwrite
        // (`has_own_inference_endpoint`).
        overwrite_captured_profile(
            &mut config,
            &crate::profile::ProfileName::from(name),
            &crate::testutil::profile_id(name),
            CaptureSnapshot {
                credentials: Some(ClaudeCredentials {
                    claude_ai_oauth: Some(crate::profile::OAuthToken {
                        access_token: "new-access".to_string(),
                        refresh_token: Some(format!("new-refresh-{name}")),
                        expires_at: None,
                        scopes: None,
                        subscription_type: None,
                        ..crate::profile::OAuthToken::default_extra()
                    }),
                }),
                base_url: None,
                api_key: None,
                anchor: crate::actions::AnchorAction::Unproven,
                plan: None,
            },
        )
        .expect("reauth");

        let after_reauth = config
            .find(&crate::profile::ProfileName::from(name))
            .expect("profile");
        assert_eq!(
            after_reauth.base_url.as_deref(),
            Some("http://127.0.0.1:4000"),
            "[{env_key}] the env entry is working inference auth, so the \
             preserve arm keeps the endpoint"
        );

        // The reauth stored a pair, so the next load reads pair + endpoint +
        // no api key — and must still keep the endpoint, because the env
        // entry, not the bearer, is what the spawned claude authenticates
        // with.
        let loaded = crate::profile::load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile");
        assert_eq!(
            loaded.base_url.as_deref(),
            Some("http://127.0.0.1:4000"),
            "[{env_key}] the load boundary counts the env entry too: the \
             preserved endpoint must survive the next load_profile"
        );
        assert_eq!(
            loaded.env.get(env_key).map(String::as_str),
            Some("env-bearer"),
            "the surviving credential shape is the env entry, not a key"
        );
        assert_eq!(loaded.api_key.as_deref(), None);
    }
}

/// The provider a profile's endpoint resolves to, for a fixture control.
fn config_provider_of(profile: &Profile) -> Option<crate::providers::Provider> {
    profile
        .base_url
        .as_deref()
        .and_then(crate::providers::Provider::from_base_url)
}

/// The auto-activate arm writes the settings too. It never did before, and
/// never had to: a browser snapshot cleared the endpoint on its way through,
/// so there was nothing to write. With the endpoint preserved, an arm that
/// makes this profile active while leaving `settings.json` endpoint-less
/// routes the live session at Anthropic under a profile that says otherwise.
#[test]
fn the_auto_activate_arm_writes_a_preserved_endpoint_into_the_live_settings() {
    let _home = HomeSandbox::new();

    let mut ds = Profile::new(
        "ds-autoactivate".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-live".to_string()),
    );
    ds.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&ds).expect("save ds");

    // A DEPARTING account whose env entry is still sitting in the live
    // settings: a cleared `active_profile` is clauth's record, not a statement
    // about the file (`switch_off` and the TUI divergence arm clear the marker
    // without touching it), so this is the state the activation write lands on.
    // NOT `ANTHROPIC_AUTH_TOKEN`: `build_claude_settings_json` clears that one
    // unconditionally, so it is the single key that cannot leak. Everything
    // else in an `[env]` block survives on exactly the strip list it is handed.
    let mut departed = Profile::new("departed".to_string(), None, None);
    departed.env.insert(
        "ANTHROPIC_API_KEY".to_string(),
        "departing-token".to_string(),
    );
    save_profile(&departed).expect("save departed");
    crate::claude::apply_profile_to_claude_settings(&departed, &[])
        .expect("seed the departing account's env into the live settings");

    // No active profile at all: the shape left behind by deleting the active
    // one, which is what makes the next reauth auto-activate.
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["ds-autoactivate".into(), "departed".into()],
            active_profile: None,
            ..AppState::default()
        },
        profiles: vec![ds, departed],
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-autoactivate"),
        &crate::testutil::profile_id("ds-autoactivate"),
        CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "new-access".to_string(),
                    refresh_token: Some("new-refresh".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("reauth");

    assert_eq!(
        config.state.active_profile.as_deref(),
        Some("ds-autoactivate"),
        "fixture: the arm under test is the auto-activating one",
    );
    let settings = crate::profile::claude_dir()
        .ok()
        .map(|d| d.join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    assert!(
        !settings.contains("departing-token"),
        "a departing account's env entry must not survive under the incoming \
         account's endpoint: {settings}"
    );
    let live = crate::claude::read_claude_endpoint_config().expect("read live endpoint");
    assert_eq!(
        live.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "the profile it just made active must route where the profile says"
    );
    assert_eq!(live.api_key.as_deref(), Some("sk-live"));
}

/// `capture_into_profile` auto-activates on a live login and wrote NO settings
/// while doing it: after a `switch_off` the departed account's `[env]` entries
/// are still sitting in the live file (the marker was cleared, never the
/// file), so the freshly captured account activated in front of a stale key.
/// The auto-activate arm must write, stripping the departed account's keys.
///
/// NOT `ANTHROPIC_AUTH_TOKEN`: `build_claude_settings_json` clears that one
/// unconditionally, so it is the single key that cannot leak.
#[test]
fn a_fresh_capture_after_a_switch_off_strips_the_departed_accounts_env() {
    let _home = HomeSandbox::new();

    let mut departing = Profile::new("departing".to_string(), None, None);
    departing.env.insert(
        "ANTHROPIC_API_KEY".to_string(),
        "departing-token".to_string(),
    );
    departing.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-departing".to_string(),
            refresh_token: Some("rt-departing".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&departing).expect("save departing");
    let config = AppConfig {
        state: AppState {
            profiles: vec!["departing".into()],
            active_profile: Some("departing".into()),
            ..AppState::default()
        },
        profiles: vec![departing],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");
    let departing_ref = config
        .find(&crate::profile::ProfileName::from("departing"))
        .expect("profile");
    crate::claude::apply_profile_to_claude_settings(departing_ref, &[])
        .expect("seed the departing account's env into the live settings");

    let (mut config, _departed) = through_handle(config, |h| switch_off(h).expect("switch off"));
    assert_eq!(
        config.state.active_profile, None,
        "fixture: the marker must be cleared, which is what the capture then reads"
    );

    capture_into_profile(
        &mut config,
        "incoming".to_string(),
        Default::default(),
        None,
        login_snapshot("rt-incoming", None),
    )
    .expect("capture the incoming account");

    assert_eq!(
        config.state.active_profile.as_deref(),
        Some("incoming"),
        "fixture: the arm under test is the auto-activating one"
    );
    let settings = crate::profile::claude_dir()
        .ok()
        .map(|d| d.join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    assert!(
        !settings.contains("departing-token"),
        "a departed account's env entry must not survive under the incoming \
         account: {settings}"
    );
}

/// The TUI's create-account commit (`create_profile_from_login`) auto-activates
/// exactly like `capture_into_profile`, and wrote NO settings either — the same
/// reach: `switch_off`, then create a new account from the Setup tab.
#[test]
fn a_tui_create_account_after_a_switch_off_strips_the_departed_accounts_env() {
    let _home = HomeSandbox::new();

    let mut departing = Profile::new("departing".to_string(), None, None);
    departing.env.insert(
        "ANTHROPIC_API_KEY".to_string(),
        "departing-token".to_string(),
    );
    departing.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-departing".to_string(),
            refresh_token: Some("rt-departing".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&departing).expect("save departing");
    let config = AppConfig {
        state: AppState {
            profiles: vec!["departing".into()],
            active_profile: Some("departing".into()),
            ..AppState::default()
        },
        profiles: vec![departing],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");
    let departing_ref = config
        .find(&crate::profile::ProfileName::from("departing"))
        .expect("profile");
    crate::claude::apply_profile_to_claude_settings(departing_ref, &[])
        .expect("seed the departing account's env into the live settings");

    let (mut config, _departed) = through_handle(config, |h| switch_off(h).expect("switch off"));
    assert_eq!(
        config.state.active_profile, None,
        "fixture: the marker must be cleared, which is what the commit then reads"
    );

    create_profile_from_login(
        &mut config,
        "incoming".to_string(),
        Default::default(),
        None,
        ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-incoming".to_string(),
                refresh_token: Some("rt-incoming".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        },
        None,
        None,
    )
    .expect("create account");

    assert_eq!(
        config.state.active_profile.as_deref(),
        Some("incoming"),
        "fixture: the arm under test is the auto-activating one"
    );
    let settings = crate::profile::claude_dir()
        .ok()
        .map(|d| d.join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    assert!(
        !settings.contains("departing-token"),
        "a departed account's env entry must not survive under the incoming \
         account: {settings}"
    );
}

/// The preserve is PAIR-WISE: a snapshot carrying one endpoint field but not
/// the other takes both from the snapshot. Per-field fallback would marry one
/// vendor's stored key to another vendor's incoming host and then transmit it
/// there — a live-read snapshot (the divergence adopt) can arrive half-filled.
#[test]
fn a_half_filled_snapshot_never_pairs_a_stored_key_with_a_new_endpoint() {
    let _home = HomeSandbox::new();

    let ds = Profile::new(
        "ds-mixed".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-deepseek".to_string()),
    );
    let other = Profile::new(
        "ds-keyonly".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-deepseek".to_string()),
    );
    save_profile(&ds).expect("save ds");
    save_profile(&other).expect("save other");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["ds-mixed".into(), "ds-keyonly".into()],
            ..AppState::default()
        },
        profiles: vec![ds, other],
    };

    // Endpoint only: the incoming host must not inherit the stored key.
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-mixed"),
        &crate::testutil::profile_id("ds-mixed"),
        CaptureSnapshot {
            credentials: None,
            base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("endpoint-only capture");
    let mixed = config
        .find(&crate::profile::ProfileName::from("ds-mixed"))
        .expect("profile");
    assert_eq!(
        mixed.base_url.as_deref(),
        Some("https://api.z.ai/api/anthropic")
    );
    assert_eq!(
        mixed.api_key, None,
        "one vendor's key must never be re-paired with another vendor's host"
    );

    // Key only: the stored endpoint must not survive under a new key either.
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-keyonly"),
        &crate::testutil::profile_id("ds-keyonly"),
        CaptureSnapshot {
            credentials: None,
            base_url: None,
            api_key: Some("sk-foreign".to_string()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("key-only capture");
    let keyonly = config
        .find(&crate::profile::ProfileName::from("ds-keyonly"))
        .expect("profile");
    assert_eq!(keyonly.api_key.as_deref(), Some("sk-foreign"));
    assert_eq!(
        keyonly.base_url, None,
        "a half-filled snapshot replaces the endpoint set whole"
    );
}

/// The preserve arm stands down with no key behind the endpoint: preserving
/// the `base_url` alone would leave the freshly minted ANTHROPIC bearer
/// pointed at the third-party host, which the `was_active` leg writes into the
/// live settings at once. Reachable through `clear_profile_api_key` (the TUI
/// clears the key and keeps the endpoint) followed by a bare `clauth login`.
#[test]
fn browser_reauth_does_not_keep_an_endpoint_with_no_key_behind_it() {
    let _home = HomeSandbox::new();

    let keyless = Profile::new(
        "ds-keyless".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    save_profile(&keyless).expect("save keyless");
    crate::claude::apply_profile_to_claude_settings(&keyless, &[]).expect("seed live settings");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["ds-keyless".into()],
            active_profile: Some("ds-keyless".into()),
            ..AppState::default()
        },
        profiles: vec![keyless],
    };
    assert!(
        config
            .find(&crate::profile::ProfileName::from("ds-keyless"))
            .is_some_and(|p| p.is_third_party() && !crate::claude::has_inference_auth(p)),
        "fixture: the profile must be third-party with nothing to authenticate with",
    );

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-keyless"),
        &crate::testutil::profile_id("ds-keyless"),
        CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "anthropic-bearer".to_string(),
                    refresh_token: Some("anthropic-refresh".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("reauth");

    let profile = config
        .find(&crate::profile::ProfileName::from("ds-keyless"))
        .expect("profile");
    assert_eq!(
        profile.base_url, None,
        "an endpoint with no credential behind it must not survive an OAuth reauth"
    );
    assert_eq!(profile.provider, None);
    let live = crate::claude::read_claude_endpoint_config().expect("read live endpoint");
    assert_eq!(
        live.base_url, None,
        "and the live settings must not route the minted Anthropic bearer to a third-party host"
    );
}

/// The preserve arm through the ACTIVE profile's re-apply leg: `was_active`
/// re-writes `settings.json` from the just-saved record, so a browser reauth on
/// an active third-party profile must leave the live endpoint + key standing
/// rather than stripping the running `claude`'s only inference credential.
#[test]
fn browser_reauth_on_an_active_third_party_profile_keeps_the_live_endpoint() {
    let _home = HomeSandbox::new();

    let mut ds = Profile::new(
        "ds-active".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-live".to_string()),
    );
    ds.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&ds).expect("save ds");
    crate::claude::apply_profile_to_claude_settings(&ds, &[]).expect("seed live settings");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["ds-active".into()],
            active_profile: Some("ds-active".into()),
            ..AppState::default()
        },
        profiles: vec![ds],
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-active"),
        &crate::testutil::profile_id("ds-active"),
        CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "new-access".to_string(),
                    refresh_token: Some("new-refresh".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("reauth the active profile");

    let live = crate::claude::read_claude_endpoint_config().expect("read live endpoint");
    assert_eq!(
        live.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "the re-apply leg must write the PRESERVED endpoint, not clear it"
    );
    assert_eq!(
        live.api_key.as_deref(),
        Some("sk-live"),
        "a running claude keeps the key its inference authenticates with"
    );
}

/// The uniform replace survives everywhere the preserve arm does not apply:
/// a profile with NO stored endpoint has its stray key replaced by a browser
/// snapshot as before, and an api-mode snapshot — which carries both endpoint
/// fields — still replaces the endpoint set on an endpoint profile.
#[test]
fn overwrite_still_replaces_the_endpoint_set_outside_the_preserve_arm() {
    let _home = HomeSandbox::new();

    let mut plain = Profile::new(
        "plain-oauth".to_string(),
        None,
        Some("stray-key".to_string()),
    );
    plain.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let ds = Profile::new(
        "ds-keyed".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-old".to_string()),
    );
    save_profile(&plain).expect("save plain");
    save_profile(&ds).expect("save ds");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec![plain.name.clone(), ds.name.clone()],
            ..AppState::default()
        },
        profiles: vec![plain, ds],
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("plain-oauth"),
        &crate::testutil::profile_id("plain-oauth"),
        CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "fresh".to_string(),
                    refresh_token: Some("fresh-refresh".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("reauth");
    let plain = config
        .find(&crate::profile::ProfileName::from("plain-oauth"))
        .expect("profile");
    assert_eq!(
        plain.api_key, None,
        "off the preserve arm a browser snapshot still clears the fields it omits"
    );
    assert_eq!(plain.base_url, None);

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ds-keyed"),
        &crate::testutil::profile_id("ds-keyed"),
        CaptureSnapshot {
            credentials: None,
            base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            api_key: Some("zai-key".to_string()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("api-mode reauth");
    let ds = config
        .find(&crate::profile::ProfileName::from("ds-keyed"))
        .expect("profile");
    assert_eq!(
        ds.base_url.as_deref(),
        Some("https://api.z.ai/api/anthropic"),
        "an api-mode snapshot carries both fields and replaces them"
    );
    assert_eq!(ds.api_key.as_deref(), Some("zai-key"));
    assert_eq!(
        ds.provider,
        Some(crate::providers::Provider::Zai),
        "the provider follows the replaced endpoint"
    );
    assert_eq!(
        ds.access_token(),
        None,
        "a credentials-less snapshot clears the OAuth pair (only cmd_login's \
         api-mode reauth carries a stored chain through)"
    );
}

/// The chain-preserve must key on api-mode reauth ALONE (owner ruling): a
/// credentials-less endpoint-pair snapshot committed by any other producer is
/// the recapture shape, and its drop of the stored OAuth chain is a
/// deliberate sign-out. `cmd_login`'s api re-key is the one `Unchanged`
/// producer, and the writer keeps the store's chain only for that anchor, so
/// every other credentials-less snapshot keeps replacing.
#[test]
fn a_credentials_less_recapture_still_drops_the_stored_chain() {
    let _home = HomeSandbox::new();

    let mut acme = Profile::new(
        "acme".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-old".to_string()),
    );
    acme.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&acme).expect("save acme");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![acme],
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        CaptureSnapshot {
            credentials: None,
            base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            api_key: Some("zai-key".to_string()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("recapture");

    let acme = config
        .find(&crate::profile::ProfileName::from("acme"))
        .expect("profile");
    assert_eq!(
        acme.access_token(),
        None,
        "the recapture is a sign-out: only the api-mode reauth arm preserves a chain"
    );
}

/// Reachable via login → switch away → disable → delete the (now-inactive)
/// active (clears `active_profile` to `None` — `AppConfig::remove`) →
/// `clauth login <disabled>`, the documented revoked-token recovery: the
/// auto-activate branch must never make a disabled profile active, though it
/// still captures the fresh credentials the operator asked for. Condensed to
/// the minimal repro: a disabled profile + no active profile + a reauth
/// capture.
#[test]
fn overwrite_captured_profile_does_not_auto_activate_a_disabled_profile() {
    let _home = HomeSandbox::new();
    let mut target = Profile::new("acme".to_string(), None, None);
    target.disabled = true;
    save_profile(&target).expect("save target");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            active_profile: None,
            ..AppState::default()
        },
        profiles: vec![target],
    };

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        login_snapshot("fresh-refresh", None),
    )
    .expect("capture succeeds");

    assert_eq!(
        config.state.active_profile, None,
        "a disabled profile must never be auto-activated, even with no active profile at all"
    );
    assert_eq!(
        config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .access_token(),
        Some("acc"),
        "the fresh credentials must still be captured"
    );
}

// ── /profile TTL clock across account swaps ─────────────────────────────────
//
// The clock is per profile NAME but describes the account behind it. Swapping a
// different account onto a name (reauth, capture-overwrite, adopt-divergence)
// leaves an anchored profile whose stamp belongs to the old account — the anchor
// gate can't catch that, so the new account's tier would go unfetched for up to
// an hour, with `usage_cache.json` just dropped and nothing to render meanwhile.
// Asserting through `take_profile_fetch` (not the stamp file) covers BOTH halves:
// the TUI swaps in-process, where a surviving memo outranks a deleted file.

/// Save `name` as an ANCHORED profile — the anchor is what makes the durable half
/// of its clock count — and arm the clock exactly as a live fetch would.
fn armed_ttl_profile(name: &str, t0: u64) -> Profile {
    // The cache writes below are gated on the on-disk record, which
    // `save_profile` does not touch; the arm is a live fetch's arm.
    crate::testutil::register_names(&[name]);
    let profile = Profile::new(name.to_string(), None, None);
    save_profile(&profile).expect("save profile");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        &"uuid-old-account".to_string(),
    );
    assert!(
        crate::usage::take_profile_fetch(&crate::profile::ProfileName::from(name), false, t0),
        "the first attempt arms the clock"
    );
    assert!(
        !crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from(name),
            false,
            t0 + 60_000
        ),
        "precondition: the clock is armed and would mute /profile"
    );
    profile
}

/// Config holding `profile`, with a different profile marked active so the swap
/// paths skip their live-relink branches.
fn inactive_config(profile: Profile) -> AppConfig {
    AppConfig {
        state: AppState {
            profiles: vec![profile.name.clone()],
            fallback_chain: vec![profile.name.clone()],
            active_profile: Some("someone-else".into()),
            ..AppState::default()
        },
        profiles: vec![profile],
    }
}

// ── identity anchor rides the snapshot into the commit ───────────────────────
//
// The uuid an interactive login probed is only trustworthy once the credentials
// it belongs to are actually stored. Every path (CLI reauth, CLI new, TUI silent,
// TUI confirm-gated, session-save) funnels through these two fns, so they own the
// seeding — no call site does, and none can forget to.

/// Read the on-disk identity anchor for `name`.
fn anchor_of(name: &str) -> Option<String> {
    crate::profile_cache::load_profile_cache::<String>(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
    )
}

/// An OAuth snapshot as a completed login hands it over.
fn login_snapshot(refresh: &str, account_uuid: Option<&str>) -> CaptureSnapshot {
    CaptureSnapshot {
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "acc".to_string(),
                refresh_token: Some(refresh.to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }),
        base_url: None,
        api_key: None,
        anchor: account_uuid
            .map(crate::profile::AccountId::from)
            .map(AnchorAction::Proven)
            .unwrap_or(AnchorAction::Unproven),
        plan: None,
    }
}

#[test]
fn overwrite_captured_profile_anchors_the_account_it_committed() {
    let _home = HomeSandbox::new();
    let target = Profile::new("swap".to_string(), None, None);
    save_profile(&target).expect("save target");
    let mut config = inactive_config(target);
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("swap"),
        Some(&crate::profile::AccountId::from(
            "uuid-old-account".to_string(),
        )),
    );

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("swap"),
        &crate::testutil::profile_id("swap"),
        login_snapshot("new", Some("uuid-new")),
    )
    .expect("overwrite in place");

    assert_eq!(
        anchor_of("swap").as_deref(),
        Some("uuid-new"),
        "a reauth onto a DIFFERENT account replaces the anchor it invalidated"
    );
}

#[test]
fn capture_into_profile_anchors_the_account_it_committed() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        login_snapshot("minted", Some("uuid-fresh")),
    )
    .expect("capture");

    assert_eq!(
        anchor_of("fresh").as_deref(),
        Some("uuid-fresh"),
        "a new account is anchored by the login that created it"
    );
}

// ── first-account create over a foreign live login (issue #72) ────────────────

/// The #72 fixture: `claude` itself logged in on this box, so the live
/// `.credentials.json` is a plain file holding a login clauth never saved, and
/// clauth holds zero accounts.
fn foreign_plain_live_login() -> std::path::PathBuf {
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "cc-own-access".to_string(),
                refresh_token: Some("cc-own-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        })
        .expect("serialize live login"),
    )
    .expect("write live login");
    live
}

fn empty_config() -> AppConfig {
    AppConfig {
        state: AppState::default(),
        profiles: vec![],
    }
}

/// The refusal the issue reports, on `capture_into_profile`'s arm: the message
/// must name the two actions that actually save the login (never the divergence
/// modal, unreachable at zero accounts), and nothing may survive the attempt.
#[test]
fn first_capture_over_a_foreign_live_login_refuses_and_rolls_back() {
    let _home = HomeSandbox::new();
    let live = foreign_plain_live_login();
    save_app_state(&AppState::default()).expect("persist the empty state");
    let mut config = empty_config();

    let err = capture_into_profile(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        login_snapshot("minted-refresh", None),
    )
    .expect_err("the guarded link must refuse over a foreign live file");

    let msg = err.to_string();
    assert!(
        msg.contains("clauth capture"),
        "names the cli way out: {msg}"
    );
    assert!(
        msg.contains("+ capture current login"),
        "names the tui row: {msg}"
    );
    assert!(
        msg.contains("rolled back"),
        "says the create was rolled back: {msg}"
    );
    assert!(
        !msg.contains("divergence"),
        "the zero-account site must not point at the divergence modal: {msg}"
    );
    // The CLI error printer shows the whole chain in Debug (`Error: {e:?}`),
    // so the chain must carry the refusal WITHOUT the guard's divergence
    // pointer — the exact output surface the issue quoted.
    let debug = format!("{err:?}");
    assert!(
        debug.contains("refusing to replace"),
        "the guard's own refusal rides along as the cause, unmasked: {debug}"
    );
    assert!(
        !debug.contains("resolve the divergence"),
        "the CLI chain must not carry the divergence pointer: {debug}"
    );

    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no orphan profile dir"
    );
    assert!(
        config.profiles.is_empty() && config.state.profiles.is_empty(),
        "in-memory config matches disk again"
    );
    let state_toml = std::fs::read_to_string(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles.toml"),
    )
    .expect("profiles.toml readable");
    assert!(
        !state_toml.contains("work"),
        "profiles.toml does not list it"
    );
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the foreign live file is untouched"
    );
}

/// The same refusal on `create_profile_from_login`'s arm — the Setup tab's
/// `+ new` → login → create path the issue reproduces.
#[test]
fn first_create_from_login_over_a_foreign_live_login_refuses_and_rolls_back() {
    let _home = HomeSandbox::new();
    let live = foreign_plain_live_login();
    save_app_state(&AppState::default()).expect("persist the empty state");
    let mut config = empty_config();
    let minted = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "minted-access".to_string(),
            refresh_token: Some("minted-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    let err = create_profile_from_login(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        minted,
        None,
        None,
    )
    .expect_err("the guarded link must refuse over a foreign live file");

    let msg = err.to_string();
    assert!(
        msg.contains("clauth capture"),
        "names the cli way out: {msg}"
    );
    assert!(
        !msg.contains("divergence"),
        "the zero-account site must not point at the divergence modal: {msg}"
    );
    let debug = format!("{err:?}");
    assert!(
        debug.contains("refusing to replace"),
        "the guard's own refusal rides along as the cause, unmasked: {debug}"
    );
    assert!(
        !debug.contains("resolve the divergence"),
        "the CLI chain must not carry the divergence pointer: {debug}"
    );
    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no orphan profile dir"
    );
    assert!(
        config.profiles.is_empty() && config.state.profiles.is_empty(),
        "in-memory config matches disk again"
    );
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the foreign live file is untouched"
    );
}

/// The reporter's fixed flow: `clauth capture work` over the foreign plain file
/// saves the login, becomes the active account, and the live path ends up
/// clauth's own link.
#[test]
fn capture_current_login_saves_a_foreign_live_login_as_the_first_account() {
    let _home = HomeSandbox::new();
    let live = foreign_plain_live_login();
    let mut config = empty_config();

    let became_active = capture_current_login(&mut config, "work", false).expect("capture");

    assert!(became_active, "the first profile auto-activates");
    assert_eq!(config.state.active_profile.as_deref(), Some("work"));
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink()),
        "the live path is now clauth's link"
    );
    assert_eq!(
        crate::claude::classify_credentials_link(&ProfileName::from("work")).expect("classify"),
        crate::claude::LinkState::LinkedTo,
        "the account the login was saved under owns the live slot"
    );
}

/// A logged-out box (no live file at all) must refuse rather than persist an
/// empty profile behind a success line.
#[test]
fn capture_current_login_refuses_when_nothing_is_live() {
    let _home = HomeSandbox::new();
    let mut config = empty_config();

    let err = capture_current_login(&mut config, "work", false).expect_err("nothing to capture");

    assert_eq!(err.to_string(), "no live login found to capture");
    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "nothing written"
    );
    assert!(config.profiles.is_empty(), "no in-memory record either");
}

#[test]
fn capture_current_login_refuses_an_existing_name_pointing_at_login() {
    let _home = HomeSandbox::new();
    foreign_plain_live_login();
    let existing = Profile::new("work".to_string(), None, None);
    save_profile(&existing).expect("save existing");
    let mut config = empty_config();
    config.add(existing);

    // Case-different spelling: the refusal must name the canonical existing
    // profile, not mint a second one.
    let err = capture_current_login(&mut config, "WORK", false).expect_err("duplicate refused");

    let msg = err.to_string();
    assert!(
        msg.contains("clauth login work"),
        "points at the re-auth verb with the canonical name: {msg}"
    );
    assert_eq!(config.profiles.len(), 1, "no second profile added");
}

/// A capture beside an existing active account neither activates (that is the
/// first-account arm) nor relinks — the live slot is left exactly as it was.
/// The live login must be foreign to EVERY profile: one another profile owns
/// is refused by the ownership gate, not captured.
#[test]
fn capture_beside_an_active_account_leaves_the_active_alone() {
    let _home = HomeSandbox::new();
    // A live re-login no profile owns yet: the CC-side `/login` the active
    // account must not consume just because another capture happened.
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "uncaptured-access".to_string(),
                refresh_token: Some("uncaptured-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        })
        .expect("serialize live login"),
    )
    .expect("write live login");
    let mut first = Profile::new("first".to_string(), None, None);
    first.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "first-access".to_string(),
            refresh_token: Some("first-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&first).expect("save first");
    let mut config = empty_config();
    config.add(first);
    config.state.active_profile = Some(ProfileName::from("first"));
    crate::profile::save_app_state(&config.state).expect("persist state");

    let became_active = capture_current_login(&mut config, "work", false).expect("capture");

    assert!(!became_active, "a later profile needs an explicit switch");
    assert_eq!(config.state.active_profile.as_deref(), Some("first"));
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the live file is left exactly as it was"
    );
}

/// The CLI's twin of the TUI's capture-ownership confirm: a live login another
/// profile already owns must be refused by name, not duplicated silently.
#[test]
fn capture_current_login_refuses_a_login_an_existing_profile_owns() {
    let _home = HomeSandbox::new();
    let live = foreign_plain_live_login();
    let mut owner = Profile::new("first".to_string(), None, None);
    owner.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "cc-own-access".to_string(),
            refresh_token: Some("cc-own-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&owner).expect("save owner");
    let mut config = empty_config();
    config.add(owner);
    config.state.active_profile = Some(ProfileName::from("first"));

    let err = capture_current_login(&mut config, "work", false).expect_err("owned login refused");

    assert_eq!(
        err.to_string(),
        "these credentials already belong to 'first'; switch to it with:  clauth switch first",
        "names the owning profile and the switch to it"
    );
    assert_eq!(config.profiles.len(), 1, "no duplicate profile minted");
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the live file is untouched"
    );
}

/// Profile `b` holding an older pair of the account `uuid-b`, the live login
/// a newer pair no stored token matches (a bare `claude` refreshed it), and
/// `~/.claude.json` naming `uuid-b` as the account Claude Code last signed in
/// as. Returns the config and the live credentials path.
fn id_matched_live_login(home_uuid: Option<&str>) -> (AppConfig, std::path::PathBuf) {
    let live = foreign_plain_live_login();
    let mut owner = Profile::new("b".to_string(), None, None);
    owner.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "b-old-access".to_string(),
            refresh_token: Some("b-old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&owner).expect("save b");
    let mut config = empty_config();
    config.add(owner);
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::testutil::register_names(&["b"]);
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("b"),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        &"uuid-b".to_string(),
    );
    let mut identity = serde_json::json!({"numStartups": 1});
    if let Some(uuid) = home_uuid {
        identity["oauthAccount"] = serde_json::json!({"accountUuid": uuid});
    }
    std::fs::write(
        crate::profile::home_dir()
            .expect("home")
            .join(".claude.json"),
        serde_json::to_vec_pretty(&identity).expect("ser"),
    )
    .expect("write ~/.claude.json");
    (config, live)
}

fn stored_refresh(name: &str) -> Option<String> {
    crate::profile::load_profile(&ProfileName::from(name))
        .expect("load profile")
        .refresh_token()
        .map(str::to_string)
}

/// A capture under a new name over a login whose account an existing profile
/// holds (matched by account id, not by token) refuses, names the owner, and
/// offers both ways on.
#[test]
fn capture_refuses_a_login_whose_account_an_existing_profile_holds() {
    let home = HomeSandbox::new();
    let (mut config, live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    let err = capture_current_login(&mut config, "c", false).expect_err("id-matched refused");

    assert_eq!(
        err.to_string(),
        "this login looks like b's account (Claude Code last signed in as b)\n\
         save it into b with:  clauth capture b\n\
         or keep it as a new account with:  clauth capture c --new"
    );
    assert_eq!(config.profiles.len(), 1, "no duplicate profile minted");
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the live file is untouched"
    );
}

/// `clauth capture b` over a login whose account a proxy account holds refuses
/// through its proxy and writes nothing: no id lands in its `config.toml`, as
/// the TUI's save goes through the same claim guard.
#[test]
fn capture_into_an_id_matched_proxy_owner_refuses_and_mints_no_id() {
    let home = HomeSandbox::new();
    let (mut config, live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let b = ProfileName::from("b");
    let record = crate::profile::ProxyAccount {
        service: crate::proxy::Service::parse("stub").unwrap(),
        account: "acct-1".to_string(),
    };
    crate::profile::write_proxy_record(&b, &record).expect("write the proxy record");
    config
        .profiles
        .iter_mut()
        .find(|p| p.name == b)
        .expect("b")
        .proxy = Some(record);
    let toml = crate::profile::profile_subpath(&b, "config.toml").expect("config path");
    let before = std::fs::read(&toml).expect("read config");
    assert!(
        matches!(live_capture_owner(&config), CaptureOwner::LooksLike(_)),
        "fixture control: the login reads as b's"
    );

    let err = capture_current_login(&mut config, "b", false).expect_err("refused");

    assert_eq!(
        err.to_string(),
        "'b' is an account on proxy \"stub\": log in to it again with `clauth login b --proxy \
         stub`, or delete it with `clauth delete b` first"
    );
    assert!(
        std::fs::read(&toml).expect("read config") == before,
        "no id lands in the proxy account's config.toml"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink()),
        "the live file is untouched"
    );
}

/// Two profiles anchored to the login's account id: neither is named as the
/// owner, so no capture saves into one of them (the account may be another
/// org's); the capture falls back to the token tier alone.
#[test]
fn a_login_two_profiles_are_anchored_to_names_neither_as_its_owner() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    assert!(
        matches!(live_capture_owner(&config), CaptureOwner::LooksLike(_)),
        "control: with b alone anchored, b is offered"
    );
    let mut twin = Profile::new("a".to_string(), None, None);
    twin.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "a-old-access".to_string(),
            refresh_token: Some("a-old-refresh".to_string()),
            expires_at: Some(STORED_EXPIRES),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&twin).expect("save a");
    config.add(twin);
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::testutil::register_names(&["b", "a"]);
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("a"),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        &"uuid-b".to_string(),
    );

    assert_eq!(live_capture_owner(&config), CaptureOwner::Unowned);
    let err = capture_current_login(&mut config, "b", false)
        .expect_err("an existing name with two claimants is refused");
    assert_eq!(
        err.to_string(),
        "a profile named 'b' already exists; re-authenticate it with:  clauth login b"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
    assert_eq!(stored_refresh("a").as_deref(), Some("a-old-refresh"));

    capture_current_login(&mut config, "c", false).expect("captured as a new account");
    assert_eq!(stored_refresh("c").as_deref(), Some("cc-own-refresh"));
}

/// `clauth capture b` over a login whose account `b` holds saves the newer
/// pair into `b`, so `b` no longer carries the spent copy.
#[test]
fn capture_into_the_owners_name_saves_the_newer_login_into_it() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    capture_current_login(&mut config, "b", false).expect("save into b");

    assert_eq!(config.profiles.len(), 1, "still one profile");
    assert_eq!(stored_refresh("b").as_deref(), Some("cc-own-refresh"));
}

/// `--new` keeps an id-matched login as a new account and leaves the owner's
/// stored pair alone.
#[test]
fn capture_new_keeps_an_id_matched_login_as_a_new_account() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    capture_current_login(&mut config, "c", true).expect("capture as new");

    assert_eq!(config.profiles.len(), 2);
    assert_eq!(stored_refresh("c").as_deref(), Some("cc-own-refresh"));
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
}

/// With no account id naming `b`, a capture under `b`'s name is still the
/// existing-name refusal: the save-into arm needs the id match.
#[test]
fn capture_into_an_existing_name_without_an_id_match_is_still_refused() {
    let _home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    std::fs::write(
        crate::profile::home_dir()
            .expect("home")
            .join(".claude.json"),
        br#"{"numStartups":1,"oauthAccount":{"accountUuid":"uuid-other"}}"#,
    )
    .expect("write ~/.claude.json");

    let err = capture_current_login(&mut config, "b", false).expect_err("refused");

    assert_eq!(
        err.to_string(),
        "a profile named 'b' already exists; re-authenticate it with:  clauth login b"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
}

/// The save into `b` keeps `b`'s account-id anchor, where an off-disk
/// snapshot's unproven install would remove it.
#[test]
fn capture_into_the_owners_name_keeps_its_anchor() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    capture_current_login(&mut config, "b", false).expect("save into b");

    assert_eq!(
        crate::profile_cache::load_profile_cache::<crate::profile::AccountId>(
            &ProfileName::from("b"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        )
        .as_deref(),
        Some("uuid-b")
    );
}

/// With `b` active and its live slot diverged onto the newer pair, the save
/// into `b` leaves the live slot linked to `b`'s store again.
#[test]
fn capture_into_the_active_owner_relinks_the_live_slot() {
    let home = HomeSandbox::new();
    let (mut config, live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    config.state.active_profile = Some(ProfileName::from("b"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    assert_eq!(
        crate::claude::classify_credentials_link(&ProfileName::from("b")).expect("classify"),
        crate::claude::LinkState::Diverged,
        "precondition: the live slot holds a pair b does not store"
    );

    assert!(
        capture_current_login(&mut config, "b", false).expect("save into b"),
        "b stays the active account"
    );

    assert_eq!(stored_refresh("b").as_deref(), Some("cc-own-refresh"));
    assert_eq!(
        crate::claude::classify_credentials_link(&ProfileName::from("b")).expect("classify"),
        crate::claude::LinkState::LinkedTo
    );
    #[cfg(unix)]
    assert!(
        live.symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink()),
        "the live slot is a link to b's store again"
    );
    #[cfg(not(unix))]
    let _ = live;
}

/// What `b` stores expires at, in [`id_matched_login_with`]'s fixtures.
const STORED_EXPIRES: i64 = 1_000;

/// [`id_matched_live_login`] with the facts the save-into offer weighs: `b`
/// stores a pair expiring at `stored_expires`, and the live login is the
/// pair `cc-own-access` with `live_refresh`, expiring at `live_expires`.
fn id_matched_login_with(
    live_refresh: Option<&str>,
    live_expires: Option<i64>,
    stored_expires: Option<i64>,
) -> (AppConfig, std::path::PathBuf) {
    let (mut config, live) = id_matched_live_login(Some("uuid-b"));
    let owner = config
        .find_mut(&ProfileName::from("b"))
        .expect("b is in the config");
    owner
        .credentials
        .as_mut()
        .and_then(|c| c.claude_ai_oauth.as_mut())
        .expect("b stores a pair")
        .expires_at = stored_expires;
    save_profile(owner).expect("save b");
    std::fs::write(
        &live,
        serde_json::to_vec(&ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "cc-own-access".to_string(),
                refresh_token: live_refresh.map(str::to_string),
                expires_at: live_expires,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        })
        .expect("serialize live login"),
    )
    .expect("write live login");
    (config, live)
}

/// The shape the offer is for: a rotating pair that expires after `b`'s.
fn id_matched_newer_login() -> (AppConfig, std::path::PathBuf) {
    id_matched_login_with(
        Some("cc-own-refresh"),
        Some(STORED_EXPIRES + 1_000),
        Some(STORED_EXPIRES),
    )
}

fn live_capture_owner(config: &AppConfig) -> CaptureOwner {
    let live = read_claude_credentials().expect("read the live login");
    capture_owner_checked(config, live.as_ref())
}

/// A live login the save-into offer must not name `b` for: no menu or id
/// refusal (`capture_owner` says `Unowned`), a capture under `b`'s name is
/// the plain existing-name refusal, and a capture under a new name files the
/// login as its own account. `b`'s stored pair is never touched.
fn assert_not_offered_to_the_owner(config: &mut AppConfig) {
    assert_eq!(live_capture_owner(config), CaptureOwner::Unowned);

    let err = capture_current_login(config, "b", false).expect_err("existing name refused");
    assert_eq!(
        err.to_string(),
        "a profile named 'b' already exists; re-authenticate it with:  clauth login b"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));

    capture_current_login(config, "c", false).expect("a new name is not refused by the id arm");
    assert_eq!(config.profiles.len(), 2);
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
}

/// A rolling bearer or a mint carries no refresh token: saving it into `b`
/// would replace `b`'s rotating pair with a login that cannot rotate.
#[test]
fn a_live_login_without_a_refresh_token_is_not_offered_the_owner() {
    let _home = HomeSandbox::new();
    let (mut config, _live) =
        id_matched_login_with(None, Some(STORED_EXPIRES + 1_000), Some(STORED_EXPIRES));

    assert_not_offered_to_the_owner(&mut config);
}

/// The live slot lags the store: it holds a pair `b` already spent, which the
/// server will refuse.
#[test]
fn a_spent_live_pair_is_not_offered_the_owner() {
    let _home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    crate::oauth::record_spent(&ProfileName::from("b"), "cc-own-refresh");

    assert_not_offered_to_the_owner(&mut config);
}

/// A live pair that does not expire after `b`'s stored one is not a newer
/// one; neither is a pair with no known expiry, nor one against a stored
/// pair with none.
#[test]
fn a_live_pair_not_newer_than_the_owners_is_not_offered_the_owner() {
    for (live_expires, stored_expires) in [
        (Some(STORED_EXPIRES - 1), Some(STORED_EXPIRES)),
        (Some(STORED_EXPIRES), Some(STORED_EXPIRES)),
        (None, Some(STORED_EXPIRES)),
        (Some(STORED_EXPIRES + 1_000), None),
    ] {
        let _home = HomeSandbox::new();
        let (mut config, _live) =
            id_matched_login_with(Some("cc-own-refresh"), live_expires, stored_expires);

        assert_not_offered_to_the_owner(&mut config);
    }
}

/// The control for the three refusals above: a rotating pair expiring after
/// `b`'s, no spent record naming it, is offered `b` (`/profile` confirms the
/// live login is `b`'s account).
#[test]
fn a_newer_unspent_live_pair_is_offered_the_owner() {
    let home = HomeSandbox::new();
    let (config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    assert_eq!(
        live_capture_owner(&config),
        CaptureOwner::LooksLike(AccountIdMatch {
            owner: ProfileName::from("b"),
            account: crate::profile::AccountId::from("uuid-b"),
        })
    );
}

/// `/profile` with the live access token names another account than `b`'s
/// anchor: the login is not `b`'s, so nobody is offered it and `clauth
/// capture b` is the plain existing-name refusal. The probe ran: one
/// `/profile` request reached the stub.
#[test]
fn a_live_login_profile_names_as_another_account_is_not_offered_the_owner() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, server) = crate::testutil::serve_endpoints(3, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-z"}}"#.to_string())
    });
    let endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    assert_eq!(live_capture_owner(&config), CaptureOwner::Unowned);
    let err = capture_current_login(&mut config, "b", false).expect_err("existing name refused");
    assert_eq!(
        err.to_string(),
        "a profile named 'b' already exists; re-authenticate it with:  clauth login b"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
    drop(endpoints);
    let paths = server.join().expect("stub");
    assert!(
        paths.iter().any(|p| p.contains("profile")),
        "the account was asked for: {paths:?}"
    );
}

/// `/profile` confirms the live login is `b`'s account: it is offered `b`,
/// and the save into `b` lands with `b`'s anchor.
#[test]
fn a_live_login_profile_confirms_is_saved_into_the_owner() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(4, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    assert!(matches!(
        live_capture_owner(&config),
        CaptureOwner::LooksLike(_)
    ));
    capture_current_login(&mut config, "b", false).expect("save into b");
    assert_eq!(stored_refresh("b").as_deref(), Some("cc-own-refresh"));
    assert_eq!(
        crate::profile_cache::load_profile_cache::<crate::profile::AccountId>(
            &ProfileName::from("b"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        )
        .as_deref(),
        Some("uuid-b")
    );
}

/// `/profile` cannot answer (a server error): the account-id tier stands as
/// it would with no probe, so `b` is still offered.
#[test]
fn a_failed_profile_probe_still_offers_the_owner() {
    let home = HomeSandbox::new();
    let (config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(4, |_, _| (500, "{}".to_string()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);

    assert!(matches!(
        live_capture_owner(&config),
        CaptureOwner::LooksLike(_)
    ));
}

/// The save into `b` is an identity change for the caches: the old login's
/// usage reading and `/profile` stamp go, as an unproven install drops them,
/// while `b`'s anchor stays.
#[test]
fn capture_into_the_owners_name_forgets_the_old_readings_but_keeps_the_anchor() {
    let home = HomeSandbox::new();
    let (mut config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let b = ProfileName::from("b");
    let cache = |file: &str| crate::profile::profile_subpath(&b, file).expect("cache path");
    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
    ] {
        crate::profile_cache::write_profile_cache(&b, file, &"old login".to_string());
        assert!(cache(file).exists(), "precondition: {file} written");
    }

    capture_current_login(&mut config, "b", false).expect("save into b");

    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
    ] {
        assert!(!cache(file).exists(), "{file} is forgotten");
    }
    assert_eq!(anchor_of("b").as_deref(), Some("uuid-b"));
}

/// A live credentials file that cannot be read is that read's error: the
/// existing-name refusal would hide why the save into `b` was not tried.
#[test]
fn capture_into_an_existing_name_surfaces_an_unreadable_live_login() {
    let _home = HomeSandbox::new();
    let (mut config, live) = id_matched_newer_login();
    std::fs::write(&live, b"{ not json").expect("corrupt the live login");

    let err = capture_current_login(&mut config, "b", false).expect_err("unreadable live login");

    let msg = format!("{err:#}");
    assert!(
        msg.contains(".credentials.json") && !msg.contains("already exists"),
        "the read error, not the refusal: {msg}"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
}

/// `--new` reaches the capture through the dispatch seam.
#[test]
fn capture_new_through_dispatch_keeps_an_id_matched_login_as_a_new_account() {
    let home = HomeSandbox::new();
    let (_config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let cli =
        <crate::cli::Cli as clap::Parser>::try_parse_from(["clauth", "capture", "c", "--new"])
            .expect("parse");

    crate::dispatch(cli).expect("--new captures as new through dispatch");

    assert_eq!(stored_refresh("c").as_deref(), Some("cc-own-refresh"));
    assert_eq!(stored_refresh("b").as_deref(), Some("b-old-refresh"));
}

/// A name typed in another case saves into the profile and is reported by the
/// roster's spelling.
#[test]
fn capture_into_the_owner_by_another_spelling_reports_its_own_name() {
    let home = HomeSandbox::new();
    let (_config, _live) = id_matched_newer_login();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-b"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let cli = <crate::cli::Cli as clap::Parser>::try_parse_from(["clauth", "capture", "B"])
        .expect("parse");
    let out = crate::out::OutCapture::new();
    let _capture = out.capture_here();

    crate::dispatch(cli).expect("save into b");

    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: captured into profile 'b'. It is the active account.\n"
    );
    assert_eq!(stored_refresh("b").as_deref(), Some("cc-own-refresh"));
}

#[test]
fn a_snapshot_with_no_proven_identity_removes_the_anchor() {
    let _home = HomeSandbox::new();
    // The seed below is a cache write, gated on the on-disk record.
    crate::testutil::register_names(&["unproven"]);
    let target = Profile::new("unproven".to_string(), None, None);
    save_profile(&target).expect("save target");
    let mut config = inactive_config(target);
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("unproven"),
        Some(&crate::profile::AccountId::from(
            "uuid-existing".to_string(),
        )),
    );

    // `capture_snapshot()` reads live creds off disk and proves no identity; a
    // failed login probe reports none either. The old anchor names the account
    // the credentials USED to prove, so it must go — the next `/profile` read
    // backfills it from the new login's own body.
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("unproven"),
        &crate::testutil::profile_id("unproven"),
        login_snapshot("new", None),
    )
    .expect("overwrite in place");

    assert_eq!(
        anchor_of("unproven"),
        None,
        "an unproven swap removes the stale anchor rather than leaving it vouching for a login it never proved"
    );
}

/// A capture onto an orphan dir (a dir holding a stale anchor with no roster
/// row) removes that anchor inside the committing hold, and a capture onto a
/// brand-new name logs no removal line.
#[test]
fn a_capture_onto_an_orphan_dir_removes_its_stale_anchor() {
    let _home = HomeSandbox::new();
    let dir =
        crate::profile::profile_dir(&crate::profile::ProfileName::from("orphan")).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        dir.join(crate::profile_cache::ACCOUNT_ID_CACHE_FILE),
        br#""uuid-stale""#,
    )
    .expect("seed");
    assert_eq!(
        anchor_of("orphan").as_deref(),
        Some("uuid-stale"),
        "precondition"
    );
    let mut config = AppConfig {
        state: AppState {
            active_profile: Some("someone-else".into()),
            ..AppState::default()
        },
        profiles: vec![],
    };
    let sink = crate::logline::LogLines::new();
    let _capture = sink.capture_here();
    capture_into_profile(
        &mut config,
        "orphan".to_string(),
        Default::default(),
        None,
        login_snapshot("minted", None),
    )
    .expect("capture");
    capture_into_profile(
        &mut config,
        "brandnew".to_string(),
        Default::default(),
        None,
        login_snapshot("minted2", None),
    )
    .expect("capture brand new");
    let lines = sink.snapshot();
    assert_eq!(
        anchor_of("orphan"),
        None,
        "the orphan dir's stale anchor is removed"
    );
    assert!(
        !lines.iter().any(|l| l.contains("could not remove")),
        "a brand-new name logs no removal line"
    );
}

/// A credit refusal is the account's, so a login drops it only when it names
/// another account: a login proven as the anchored account and one that
/// proves no uuid both keep it, and a login proven as another account drops it
/// with a floor no older refusal passes.
#[test]
fn a_login_drops_a_credit_refusal_only_for_another_account() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("swap");
    let target = Profile::new("swap".to_string(), None, None);
    save_profile(&target).expect("save target");
    crate::testutil::register_names(&["swap"]);
    let mut config = inactive_config(target);
    crate::usage::seed_login_anchor(&name, Some(&crate::profile::AccountId::from("uuid-A")));
    let refusal = |at_ms| crate::profile_cache::CreditRefusal {
        at_ms,
        file: std::path::PathBuf::from("/p/a.jsonl"),
        uuid: None,
    };
    let first = crate::usage::now_ms();
    crate::profile_cache::write_credit_refusal(&name, &refusal(first));
    assert!(
        crate::profile_cache::credit_refusal(&name).is_some(),
        "fixture control: the refusal is on record"
    );

    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id("swap"),
        login_snapshot("r1", Some("uuid-A")),
    )
    .expect("log in as the anchored account");
    assert!(
        crate::profile_cache::credit_refusal(&name).is_some(),
        "a login proven as the same account keeps it"
    );

    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id("swap"),
        login_snapshot("r2", Some("uuid-B")),
    )
    .expect("log in as another account");
    assert!(
        crate::profile_cache::credit_refusal(&name).is_none(),
        "a login proven as another account drops it"
    );
    crate::profile_cache::write_credit_refusal(&name, &refusal(first));
    assert!(
        crate::profile_cache::credit_refusal(&name).is_none(),
        "a refusal from before the drop never lands again"
    );

    crate::profile_cache::write_credit_refusal(&name, &refusal(crate::usage::now_ms() + 60_000));
    assert!(
        crate::profile_cache::credit_refusal(&name).is_some(),
        "fixture control: a later refusal is on record"
    );
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id("swap"),
        login_snapshot("r3", None),
    )
    .expect("log in unproven");
    assert!(
        crate::profile_cache::credit_refusal(&name).is_some(),
        "a login that proves no uuid keeps it"
    );
}

/// A login that proves no uuid keeps the refusal and removes the anchor, so
/// the next `/profile` read cannot tell from the anchor whose refusal it is:
/// the record carries the account it went on record for, and a read naming
/// another one drops it. The control: a read naming that account keeps it.
#[test]
fn a_profile_read_after_an_unproven_login_drops_another_accounts_refusal() {
    let kept_after = |reads: &'static str| {
        let home = HomeSandbox::new();
        let name = crate::profile::ProfileName::from("swap");
        let target = Profile::new("swap".to_string(), None, None);
        save_profile(&target).expect("save target");
        crate::testutil::register_names(&["swap"]);
        let mut config = inactive_config(target);
        crate::usage::seed_login_anchor(&name, Some(&crate::profile::AccountId::from("uuid-A")));
        crate::profile_cache::write_credit_refusal(
            &name,
            &crate::profile_cache::CreditRefusal {
                at_ms: crate::usage::now_ms() + 60_000,
                file: std::path::PathBuf::from("/p/a.jsonl"),
                uuid: None,
            },
        );
        overwrite_captured_profile(
            &mut config,
            &name,
            &crate::testutil::profile_id("swap"),
            login_snapshot("r1", None),
        )
        .expect("log in unproven");
        assert!(
            crate::profile_cache::credit_refusal(&name).is_some(),
            "fixture control: the unproven login keeps the refusal"
        );
        assert_eq!(
            crate::profile_cache::load_profile_cache::<String>(
                &name,
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE
            ),
            None,
            "fixture control: the unproven login removed the anchor"
        );
        let (base, handle) = crate::testutil::serve_endpoints_raw(1, move |_path, _i| {
            (200, format!(r#"{{"account":{{"uuid":"{reads}"}}}}"#))
        });
        let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
        let mut decision = crate::usage::ProfileFetchDecision::default();
        let _ = crate::usage::fetch_profile_plan(&name, "unused", true, None, &mut decision);
        let _ = handle.join().expect("join stub");
        crate::profile_cache::credit_refusal(&name).is_some()
    };
    assert!(
        kept_after("uuid-A"),
        "control: a read naming the refusal's account keeps it"
    );
    assert!(!kept_after("uuid-B"));
}

/// The commit-side `AnchorAction::Unchanged` arm (the api re-key) leaves a
/// present anchor byte-for-byte: it is a not-a-login-write, never an install.
#[test]
fn an_unchanged_commit_keeps_the_anchor() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["unchanged"]);
    let target = Profile::new("unchanged".to_string(), None, None);
    save_profile(&target).expect("save target");
    let mut config = inactive_config(target);
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("unchanged"),
        Some(&crate::profile::AccountId::from(
            "uuid-existing".to_string(),
        )),
    );

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("unchanged"),
        &crate::testutil::profile_id("unchanged"),
        CaptureSnapshot {
            credentials: None,
            base_url: Some("https://api.example.com".to_string()),
            api_key: Some("sk-new".to_string()),
            anchor: AnchorAction::Unchanged,
            plan: None,
        },
    )
    .expect("overwrite in place");

    assert_eq!(
        anchor_of("unchanged").as_deref(),
        Some("uuid-existing"),
        "an Unchanged commit leaves the anchor byte-for-byte"
    );
}

/// A settings write failing AFTER `overwrite_captured_profile`'s store commit
/// must still leave the old anchor gone: the removal happens inside the hold,
/// before `save_profile`, so the failure never strands the new login under the
/// old account's anchor.
#[cfg(unix)]
#[test]
fn a_failed_overwrite_after_the_commit_leaves_no_stale_anchor() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p5");
    let tok = |a: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: a.to_string(),
            refresh_token: Some(format!("{a}-rt")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(tok("at-a"));
    save_profile(&profile).expect("save");
    crate::testutil::register_names(&["p5"]);
    crate::usage::seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let mut state = crate::profile::load_app_state().expect("state");
    state.active_profile = Some("p5".into());
    crate::profile::save_app_state(&state).expect("save state");
    let mut config = AppConfig {
        state,
        profiles: vec![profile],
    };
    let claude_dir = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&claude_dir).expect("mkdir .claude");
    // A settings.json whose `env` is not an object: the active-profile settings
    // write after the credential commit fails.
    std::fs::write(claude_dir.join("settings.json"), br#"{"env": 5}"#).expect("settings");
    let r = overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(tok("at-b")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        },
    );
    assert!(
        r.is_err(),
        "precondition: the settings write after the commit fails"
    );
    let stored = crate::profile::load_profile(&name).expect("load");
    assert_eq!(
        stored.access_token(),
        Some("at-b"),
        "precondition: the store took the new login"
    );
    assert_eq!(
        anchor_of("p5"),
        None,
        "the store holds a login the anchor never proved, so the old anchor must not survive the failed overwrite"
    );
}

#[test]
fn overwrite_captured_profile_expires_the_profile_ttl_clock() {
    let _home = HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    let mut config = inactive_config(armed_ttl_profile("ttl-swap", t0));

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("ttl-swap"),
        &crate::testutil::profile_id("ttl-swap"),
        CaptureSnapshot {
            // An OAuth re-login: the OAuth identity moves, so the old account's
            // stamp must go with it.
            credentials: Some(oauth_pair("at-new")),
            base_url: Some("https://api.example.com".to_string()),
            api_key: Some("new-api-key".to_string()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("overwrite in place");

    assert!(
        crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-swap"),
            false,
            t0 + 120_000
        ),
        "the swapped-in account must pull its own /profile now, not up to an hour later"
    );
}

#[test]
fn clear_profile_credentials_expires_the_profile_ttl_clock() {
    let _home = HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    let mut config = inactive_config(armed_ttl_profile("ttl-logout", t0));

    clear_profile_credentials(
        &mut config,
        &crate::profile::ProfileName::from("ttl-logout"),
    )
    .expect("log out");

    assert!(
        crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-logout"),
            false,
            t0 + 120_000
        ),
        "a re-login into the blanked shell must pull its own tier, not the old account's clock"
    );
}

#[test]
fn delete_profile_expires_the_profile_ttl_clock() {
    let _home = HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    let mut config = inactive_config(armed_ttl_profile("ttl-del", t0));

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("ttl-del"),
        false,
        &rotation_guard("ttl-del"),
    )
    .expect("delete");

    // `remove_dir_all` took the durable stamp; only the memo could survive here,
    // and it would mute the first /profile of a same-name relogin in this process.
    assert!(
        crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-del"),
            false,
            t0 + 120_000
        ),
        "the memo must not outlive the profile it describes"
    );
}

#[test]
fn rename_profile_expires_the_old_names_ttl_clock_and_carries_the_stamp() {
    let _home = HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    let mut config = inactive_config(armed_ttl_profile("ttl-ren-old", t0));

    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("ttl-ren-old"),
        &crate::profile::ProfileName::from("ttl-ren-new"),
        &rotation_guard("ttl-ren-old"),
    )
    .expect("rename");

    assert!(
        crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-ren-old"),
            false,
            t0 + 120_000
        ),
        "the old name's memo is stranded over a stamp that moved away — expire it"
    );
    // Same account, same clock: the dir move carried the anchor and the stamp, so
    // the new name inherits the hour rather than paying a fresh /profile for it.
    assert!(
        !crate::usage::take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-ren-new"),
            false,
            t0 + 120_000
        ),
        "a rename is not an account swap — the new name reuses the durable stamp"
    );
}

/// A rename of the ACTIVE profile whose relink is refused (a regular live file
/// holding another login) has still landed: the error says so and the roster
/// holds the new name.
#[test]
fn a_landed_rename_whose_relink_is_refused_says_so() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("rl-old");
    let new = crate::profile::ProfileName::from("rl-new");
    let creds = |access: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(format!("{access}-refresh")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    crate::testutil::register_names(&["rl-old"]);
    let mut profile = Profile::new("rl-old".to_string(), None, None);
    profile.credentials = Some(creds("rl-old-access"));
    save_profile(&profile).expect("save profile");
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(&creds("someone-elses-access")).unwrap(),
    )
    .unwrap();
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["rl-old".into()],
            active_profile: Some("rl-old".into()),
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let err = rename_profile(&mut config, &old, &new, &rotation_guard("rl-old"))
        .expect_err("the relink refuses the foreign live login");

    assert_eq!(
        err.to_string(),
        "renamed 'rl-old' to 'rl-new', but the live credentials were not relinked"
    );
    let landed = err
        .downcast_ref::<RenamedButNotRelinked>()
        .expect("callers tell a landed rename apart by its type");
    assert!(
        landed
            .relink
            .to_string()
            .starts_with("refusing to replace .credentials.json"),
        "the relink refusal rides as the source: {}",
        landed.relink
    );
    let source = std::error::Error::source(landed).expect("the relink refusal rides as the source");
    assert!(
        source
            .to_string()
            .starts_with("refusing to replace .credentials.json"),
        "{source}"
    );
    assert_eq!(config.canonical_name("rl-new").as_deref(), Some("rl-new"));
    let on_disk = crate::profile::load_app_state().expect("reload state");
    assert_eq!(
        (
            on_disk
                .profiles
                .iter()
                .map(|n| n.as_str())
                .collect::<Vec<_>>(),
            on_disk.active_profile.as_ref().map(|n| n.as_str())
        ),
        (vec!["rl-new"], Some("rl-new")),
        "the landed rename is on disk, active pick included"
    );
}

/// A stored name a hand edit gave a control byte prints escaped in the landed
/// rename's own line, so the refusal cannot drive the terminal.
#[test]
fn a_landed_rename_error_escapes_a_control_byte_in_the_old_name() {
    let landed = RenamedButNotRelinked {
        old: crate::profile::ProfileName::from("a\u{1b}x"),
        new: crate::profile::ProfileName::from("b"),
        relink: anyhow::anyhow!("boom"),
    };
    assert_eq!(
        landed.to_string(),
        "renamed 'a\\u{001b}x' to 'b', but the live credentials were not relinked"
    );
}

/// A reauth overwrite replaces the dead credential chain — the whole point of
/// re-logging in — so it must lift the profile's `auth_broken` quarantine,
/// exactly like the fresh-capture path (`capture_into_profile`) does. Left
/// set, the flag keeps the just-relogged account excluded from every chain
/// walk and keeps the "login expired" banner up (observed 2026-07-09: a
/// re-login via the menu bar left the profile quarantined).
#[test]
fn overwrite_captured_profile_clears_auth_broken_quarantine() {
    let _home = HomeSandbox::new();

    let first = Profile::new("first".to_string(), None, None);
    save_profile(&first).expect("save first");
    let target = Profile::new("acme".to_string(), None, None);
    save_profile(&target).expect("save target");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["first".into(), "acme".into()],
            fallback_chain: vec!["first".into(), "acme".into()],
            active_profile: Some("first".into()),
            auth_broken: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![first, target],
    };

    let snapshot = CaptureSnapshot {
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "fresh-access".to_string(),
                refresh_token: Some("fresh-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    };
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        snapshot,
    )
    .expect("overwrite");

    assert!(
        !config.is_auth_broken(&crate::profile::ProfileName::from("acme")),
        "in-memory quarantine must lift with the fresh credentials"
    );
    let persisted = crate::profile::load_config().expect("reload").state;
    assert!(
        !persisted.auth_broken.iter().any(|n| n.as_str() == "acme"),
        "persisted quarantine must lift too"
    );
}

/// Overwriting the ACTIVE profile must re-apply to live `~/.claude` state —
/// mirrors `edit_profile_endpoint`'s active-case handling. Without this a
/// running `claude` keeps reading the OLD endpoint/token until the next
/// explicit switch, and dropping OAuth creds on an active profile (a
/// third-party recapture) would leave `.credentials.json` a dangling
/// symlink instead of a clean absence.
#[test]
fn overwrite_captured_profile_reapplies_live_state_when_active() {
    let _home = HomeSandbox::new();

    let mut acme = Profile::new("acme".to_string(), None, None);
    acme.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&acme).expect("save acme");
    crate::claude::link_profile_credentials(&crate::profile::ProfileName::from("acme"))
        .expect("link acme live");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            fallback_chain: vec!["acme".into()],
            active_profile: Some("acme".into()),
            ..AppState::default()
        },
        profiles: vec![acme],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    // Overwrite the active profile with a third-party (no-OAuth) snapshot.
    let snapshot = CaptureSnapshot {
        credentials: None,
        base_url: Some("https://api.example.com".to_string()),
        api_key: Some("new-api-key".to_string()),
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    };
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        snapshot,
    )
    .expect("overwrite active profile");

    let live_endpoint = crate::claude::read_claude_endpoint_config().expect("read live endpoint");
    assert_eq!(
        live_endpoint.base_url.as_deref(),
        Some("https://api.example.com"),
        "live settings.json must pick up the new base_url immediately, not on next switch"
    );
    assert_eq!(
        live_endpoint.api_key.as_deref(),
        Some("new-api-key"),
        "live settings.json must pick up the new api_key immediately, not on next switch"
    );

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    assert!(
        live_path.symlink_metadata().is_err(),
        "no dangling .credentials.json symlink after credentials go to None while active"
    );
}

/// Re-applying live state must not be refusable by the very divergence the
/// overwrite just created. The operator asked for this profile's credentials to
/// be replaced, so a live slot holding the OLD login is the expected end of that
/// operation, never an unresolved re-login to protect: the guarded relink reads
/// any REGULAR live file as foreign and refuses, and nothing downstream can
/// resolve a divergence whose other half was overwritten a few lines earlier.
///
/// A regular live file is CC's own shape after a re-login on any host, and it is
/// what clauth itself leaves on a host whose `create_symlink` degrades to a copy
/// (Windows without `SeCreateSymbolicLinkPrivilege`) — where it is the ONLY
/// shape, so that host could not recapture an active profile at all. Measured
/// there 2026-08-12; this pins the fix without needing that host.
#[test]
fn overwriting_the_active_profile_replaces_a_regular_live_file() {
    let _home = HomeSandbox::new();

    let mut acme = Profile::new("acme".to_string(), None, None);
    acme.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&acme).expect("save acme");

    // A REGULAR file, not clauth's symlink: what CC leaves after a re-login, and
    // what clauth itself writes wherever the OS denies symlinks.
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).expect("mkdir .claude");
    std::fs::write(
        &live_path,
        serde_json::to_vec(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "live-side-login" } }),
        )
        .unwrap(),
    )
    .expect("write live");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            fallback_chain: vec!["acme".into()],
            active_profile: Some("acme".into()),
            ..AppState::default()
        },
        profiles: vec![acme],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let snapshot = CaptureSnapshot {
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    };
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        snapshot,
    )
    .expect("overwrite must re-apply live state over a regular live file");

    assert_eq!(
        crate::profile::read_json_file::<ClaudeCredentials>(&live_path)
            .expect("read live")
            .access_token(),
        Some("new-access"),
        "the live slot must carry the login the overwrite just stored"
    );
}

/// The other arm of the same branch: a recapture that stores NO credentials (a
/// third-party snapshot) must leave a clean absence, not a live slot still
/// serving the account that was just replaced. `overwrite_captured_profile_…_when_active`
/// pins this where the slot is clauth's symlink; this pins it where the slot is
/// a regular file, which is the shape a host that cannot symlink always has and
/// the one the forcing relink changed most.
///
/// Deliberately silent on `mcpOAuth`: the carry no-ops when the snapshot stored
/// no file to carry into, so those logins go with the slot. That is a live
/// defect, and a test asserting it here would pin it.
#[test]
fn overwriting_the_active_profile_with_no_credentials_clears_a_regular_live_file() {
    let _home = HomeSandbox::new();

    let mut acme = Profile::new("acme".to_string(), None, None);
    acme.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&acme).expect("save acme");

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).expect("mkdir .claude");
    std::fs::write(
        &live_path,
        serde_json::to_vec(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "old-access" } }),
        )
        .unwrap(),
    )
    .expect("write live");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            active_profile: Some("acme".into()),
            ..AppState::default()
        },
        profiles: vec![acme],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let snapshot = CaptureSnapshot {
        credentials: None,
        base_url: Some("https://api.example.com".to_string()),
        api_key: Some("new-api-key".to_string()),
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    };
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("acme"),
        &crate::testutil::profile_id("acme"),
        snapshot,
    )
    .expect("a third-party recapture of the active profile must not be refusable");

    assert!(
        live_path.symlink_metadata().is_err(),
        "the replaced account's login must not stay live once the profile stores none"
    );
}

/// Deleting the ACTIVE API-key profile must strip its endpoint + key from the
/// live `~/.claude/settings.json`, not only the (absent) credentials link.
/// Otherwise the deleted account's `ANTHROPIC_AUTH_TOKEN` lingers in plaintext
/// and the next session still routes to the dead endpoint.
#[test]
fn delete_active_api_profile_unwires_settings_endpoint() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "api-acct".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret".to_string()),
        Default::default(),
        None,
    )
    .expect("create api profile");
    // create_blank_profile does not activate; mark it active and wire the live
    // settings.json the way a switch would, then delete it out from under that.
    config.state.active_profile = Some("api-acct".into());
    crate::profile::save_app_state(&config.state).expect("persist state");
    let profile = config
        .find(&crate::profile::ProfileName::from("api-acct"))
        .expect("profile present")
        .clone();
    crate::claude::apply_profile_to_claude_settings(&profile, &[]).expect("seed settings.json");
    assert_eq!(
        crate::claude::read_claude_endpoint_config()
            .expect("read endpoint")
            .api_key
            .as_deref(),
        Some("sk-secret"),
        "precondition: active api key is wired into settings.json"
    );

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("api-acct"),
        false,
        &rotation_guard("api-acct"),
    )
    .expect("delete active api profile");

    let after = crate::claude::read_claude_endpoint_config().expect("read endpoint");
    assert_eq!(
        after.base_url, None,
        "deleted endpoint must not linger in settings.json"
    );
    assert_eq!(
        after.api_key, None,
        "deleted api key must not linger in settings.json"
    );
}

/// #4: a profile held by a live `clauth start` session must not be deleted
/// without `--force` — the running session's account can't be pulled out from
/// under it. An unforced delete refuses and leaves the record intact; `force`
/// overrides and removes it.
#[test]
fn delete_refuses_live_session_unless_forced() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // Simulate a live session: a locked pid file in the profile's sessions dir
    // reads as alive via `has_live_session` (the probe's `try_lock` on a
    // separate fd fails while this fd holds the flock).
    let sessions = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");

    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        false,
        &rotation_guard("busy"),
    )
    .expect_err("a live session must block an unforced delete");
    // Exact, and worded off the same `live session` noun as the `disable`
    // sibling below: one predicate (`has_live_session`) refusing in two nouns
    // is what sent an operator looking for two different conditions.
    assert_eq!(
        err.to_string(),
        "'busy' has a live session, pass --force to delete it anyway"
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_some(),
        "the refused delete must leave the profile record intact"
    );

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        true,
        &rotation_guard("busy"),
    )
    .expect("force overrides the live-session guard");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_none(),
        "force must remove the profile despite the live session"
    );
}

/// A delete whose caller has no `--force` (the TUI's) refuses a live session
/// without naming the flag.
#[test]
fn a_delete_with_no_force_flag_never_names_it_on_a_live_session() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let sessions = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");

    let err = delete_profile_offering(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        false,
        false,
        &rotation_guard("busy"),
    )
    .expect_err("a live session must block an unforced delete");
    assert_eq!(err.to_string(), "'busy' has a live session");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_some(),
        "the refused delete must leave the profile record intact"
    );
}

/// A blank profile `name` whose dir holds a dead shared copy-host tree: the bare
/// `runtime` a killed start left, its transcript only there, beside a sessions
/// dir no live marker holds. Returns the transcript's global path.
fn profile_with_a_dead_copy_tree(
    home: &HomeSandbox,
    config: &mut AppConfig,
    name: &str,
) -> std::path::PathBuf {
    create_blank_profile(
        config,
        name.to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let claude_home = home.home().join(".claude");
    std::fs::create_dir_all(&claude_home).expect("mkdir .claude");
    std::fs::write(claude_home.join("CLAUDE.md"), "memory").expect("global memory");
    let profile_dir = home.home().join(".clauth").join("profiles").join(name);
    let runtime = profile_dir.join("runtime");
    std::fs::create_dir_all(runtime.join("projects").join("-w-gone")).expect("mkdir tree");
    std::fs::write(runtime.join("CLAUDE.md"), "memory").expect("copied memory");
    std::fs::write(
        runtime.join("projects").join("-w-gone").join("s.jsonl"),
        "only copy",
    )
    .expect("tree-only transcript");
    let sessions = profile_dir.join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    std::fs::write(sessions.join("dead"), b"").expect("dead marker");
    claude_home.join("projects").join("-w-gone").join("s.jsonl")
}

/// Deleting an account first rescues what its dead runtime trees alone hold: a
/// killed start's transcript reaches the global store, then the profile goes.
#[test]
fn delete_rescues_a_dead_trees_transcript_before_removing_the_profile() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let global = profile_with_a_dead_copy_tree(&home, &mut config, "gone");

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("gone"),
        false,
        &rotation_guard("gone"),
    )
    .expect("a rescued profile deletes");

    assert_eq!(
        std::fs::read_to_string(&global).ok().as_deref(),
        Some("only copy"),
        "the dead tree's transcript must reach the global store"
    );
    assert!(
        !home.home().join(".clauth/profiles/gone").exists(),
        "the profile dir is removed once nothing in it is unrescued"
    );
}

/// A tree whose rescue leaves files behind refuses an unforced delete by name,
/// leaving the record and the files; `force` deletes anyway.
#[test]
fn delete_refuses_a_profile_with_unrescued_session_files_unless_forced() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    profile_with_a_dead_copy_tree(&home, &mut config, "stuck");
    let claude_home = home.home().join(".claude");
    std::fs::write(claude_home.join("projects"), "not a dir").expect("block the rescue");
    let tombstone = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("stuck")
        .join("runtime.rescuing");

    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("stuck"),
        false,
        &rotation_guard("stuck"),
    )
    .expect_err("unrescued session files must block an unforced delete");

    assert_eq!(
        err.to_string(),
        format!(
            "'stuck' has unrescued session files in {}, pass --force to delete them anyway",
            tombstone.display()
        )
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("stuck"))
            .is_some(),
        "the refused delete must leave the profile record intact"
    );
    assert_eq!(
        std::fs::read_to_string(tombstone.join("projects").join("-w-gone").join("s.jsonl"))
            .ok()
            .as_deref(),
        Some("only copy"),
        "the refused delete must leave the unrescued transcript"
    );

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("stuck"),
        true,
        &rotation_guard("stuck"),
    )
    .expect("force deletes despite unrescued files");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("stuck"))
            .is_none(),
        "force must remove the profile"
    );
}

/// The TUI's and the API's delete has no `--force`: the same refusal names the
/// files without the flag.
#[test]
fn a_delete_with_no_force_flag_names_unrescued_files_without_it() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    profile_with_a_dead_copy_tree(&home, &mut config, "stuck");
    let claude_home = home.home().join(".claude");
    std::fs::write(claude_home.join("projects"), "not a dir").expect("block the rescue");
    let tombstone = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("stuck")
        .join("runtime.rescuing");

    let err = delete_profile_offering(
        &mut config,
        &crate::profile::ProfileName::from("stuck"),
        false,
        false,
        &rotation_guard("stuck"),
    )
    .expect_err("unrescued session files must block the delete");

    assert_eq!(
        err.to_string(),
        format!(
            "'stuck' has unrescued session files in {}",
            tombstone.display()
        )
    );
}

/// `--force` waives the refusal, never the rescue: a forced delete still lands
/// a dead tree's transcript in the global store before the profile goes.
#[test]
fn a_forced_delete_still_rescues_a_dead_trees_transcript() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let global = profile_with_a_dead_copy_tree(&home, &mut config, "forced");

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("forced"),
        true,
        &rotation_guard("forced"),
    )
    .expect("a forced delete succeeds");

    assert_eq!(
        std::fs::read_to_string(&global).ok().as_deref(),
        Some("only copy"),
        "a forced delete must still rescue the dead tree's transcript"
    );
    assert!(
        !home.home().join(".clauth/profiles/forced").exists(),
        "the forced delete removes the profile dir"
    );
}

/// A tombstone an earlier rescue kept holds the name a dead `runtime` retires
/// to: the delete rescues the tombstone first, so the tree behind it retires
/// and is rescued in the same delete.
#[test]
fn delete_rescues_a_kept_tombstone_and_the_dead_tree_beside_it() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let global = profile_with_a_dead_copy_tree(&home, &mut config, "both");
    let kept = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("both")
        .join("runtime.rescuing")
        .join("projects")
        .join("-w-kept");
    std::fs::create_dir_all(&kept).expect("mkdir kept tombstone");
    std::fs::write(kept.join("k.jsonl"), "kept copy").expect("kept transcript");

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("both"),
        false,
        &rotation_guard("both"),
    )
    .expect("a profile whose trees all rescue deletes");

    let claude_projects = home.home().join(".claude").join("projects");
    assert_eq!(
        std::fs::read_to_string(claude_projects.join("-w-kept").join("k.jsonl"))
            .ok()
            .as_deref(),
        Some("kept copy"),
        "the kept tombstone's transcript must reach the global store"
    );
    assert_eq!(
        std::fs::read_to_string(&global).ok().as_deref(),
        Some("only copy"),
        "the dead tree behind it must be rescued in the same delete"
    );
}

/// A dead tree the delete could not retire (its rename refused, as another
/// process's open handle refuses it on Windows) still stands at its live name
/// after the walk: an unforced delete refuses naming it, and its transcript
/// stays where it is.
#[test]
fn a_delete_refuses_a_dead_tree_it_could_not_retire() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    profile_with_a_dead_copy_tree(&home, &mut config, "spared");
    let runtime = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("spared")
        .join("runtime");
    let _refused = crate::runtime::RetireRenameRefused::set();

    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("spared"),
        false,
        &rotation_guard("spared"),
    )
    .expect_err("a dead tree left at its live name must block an unforced delete");

    assert_eq!(
        err.to_string(),
        format!(
            "'spared' has unrescued session files in {}, pass --force to delete them anyway",
            runtime.display()
        )
    );
    assert_eq!(
        std::fs::read_to_string(runtime.join("projects").join("-w-gone").join("s.jsonl"))
            .ok()
            .as_deref(),
        Some("only copy"),
        "the refused delete must leave the unretired tree's transcript"
    );
}

/// Two trees left unrescued: the refusal names the first by name, where a
/// per-session `runtime-<sid>` tombstone sorts before the bare `runtime`'s.
#[test]
fn a_delete_refusal_names_the_first_unrescued_tree() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    profile_with_a_dead_copy_tree(&home, &mut config, "two");
    let claude_home = home.home().join(".claude");
    std::fs::write(claude_home.join("projects"), "not a dir").expect("block the rescue");
    let first = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("two")
        .join("runtime-7-0.rescuing");
    let kept = first.join("projects").join("-w-kept");
    std::fs::create_dir_all(&kept).expect("mkdir kept tombstone");
    std::fs::write(kept.join("k.jsonl"), "kept copy").expect("kept transcript");

    let err = delete_profile_offering(
        &mut config,
        &crate::profile::ProfileName::from("two"),
        false,
        false,
        &rotation_guard("two"),
    )
    .expect_err("unrescued session files must block the delete");

    assert_eq!(
        err.to_string(),
        format!("'two' has unrescued session files in {}", first.display())
    );
}

/// A caller sharing its config (the TUI's delete worker) hands the delete a way
/// to take it, and the delete takes it only once the rescue has landed, so the
/// config lock never spans the rescue's tree-sized IO.
#[test]
fn a_delete_takes_its_config_only_after_the_rescue() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let global = profile_with_a_dead_copy_tree(&home, &mut config, "late");
    let landed_when_taken = std::cell::Cell::new(None);
    let seen = &landed_when_taken;
    let target = &global;
    let shared = &mut config;

    delete_profile_taking_config(
        move || {
            seen.set(Some(target.exists()));
            shared
        },
        &crate::profile::ProfileName::from("late"),
        false,
        false,
        &rotation_guard("late"),
    )
    .expect("a rescued profile deletes");

    assert_eq!(
        landed_when_taken.get(),
        Some(true),
        "the config must be taken only after the rescue landed the transcript"
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("late"))
            .is_none(),
        "the delete removes the record"
    );
}

/// A Claude Code background job naming any tree under a profile's dir is a live
/// session for `delete_profile`'s refusal: `clauth start <p> -- --bg` leaves the
/// tree under a job the marker flock never sees, and pulling the profile dir out
/// from under it orphans the session. Same refusal, same message; `--force`
/// still overrides.
#[test]
fn delete_refuses_a_profile_with_a_background_job_tree_unless_forced() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // A job naming a runtime tree under the profile dir.
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let job = home.home().join(".claude").join("jobs").join("37560ded");
    std::fs::create_dir_all(job.join("tmp")).expect("mkdir job dir");
    let record = serde_json::json!({
        "providerEnv": { "CLAUDE_CONFIG_DIR": tree.to_string_lossy() },
    });
    std::fs::write(
        job.join("state.json"),
        serde_json::to_vec(&record).expect("encode job"),
    )
    .expect("write job");

    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        false,
        &rotation_guard("busy"),
    )
    .expect_err("a background job tree must block an unforced delete");
    assert_eq!(
        err.to_string(),
        "'busy' has a live session, pass --force to delete it anyway"
    );

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        true,
        &rotation_guard("busy"),
    )
    .expect("force overrides the background-job guard");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_none(),
        "force must remove the profile despite the background job tree"
    );
}

/// #16: the live-session job clause scopes to the profile's own dir — a job
/// naming a tree under a DIFFERENT profile's dir must not block deleting this
/// one. Pins [`crate::claude_jobs::JobTrees::spares_under`]'s per-component
/// `starts_with` (a `busy2/…` tree does not match the `busy` profile dir).
#[test]
fn a_job_under_another_profile_does_not_block_delete() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    for name in ["busy", "busy2"] {
        create_blank_profile(
            &mut config,
            name.to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect("create profile");
    }
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy2")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let job = home.home().join(".claude").join("jobs").join("37560ded");
    std::fs::create_dir_all(job.join("tmp")).expect("mkdir job dir");
    let record = serde_json::json!({
        "providerEnv": { "CLAUDE_CONFIG_DIR": tree.to_string_lossy() },
    });
    std::fs::write(
        job.join("state.json"),
        serde_json::to_vec(&record).expect("encode"),
    )
    .expect("write job");

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        false,
        &rotation_guard("busy"),
    )
    .expect("a job under busy2 must not block deleting busy");
}

/// #16: an unreadable job store is fail-closed for delete too — a torn record
/// (caught mid-rewrite) means nothing can rule out a live background job naming
/// a tree under this profile, so the unforced delete refuses. Pins
/// `spares_under`'s `Unreadable` arm (the `let … else { return true }` branch).
#[test]
fn delete_refuses_while_a_job_record_cannot_be_read() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let job = home.home().join(".claude").join("jobs").join("0add99ec");
    std::fs::create_dir_all(&job).expect("mkdir job dir");
    std::fs::write(
        job.join("state.json"),
        br#"{"state":"working","providerEnv":{"CLAUDE_CON"#,
    )
    .expect("torn job record");

    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        false,
        &rotation_guard("busy"),
    )
    .expect_err("an unreadable job store must refuse the unforced delete");
    assert_eq!(
        err.to_string(),
        "'busy' has a live session, pass --force to delete it anyway"
    );
}

/// A delete landing inside a rotation's HTTP window raced it: both took only
/// the state flock, so nothing serialized them. The delete now takes the
/// rotation lock first and refuses on busy — ahead of the credentials unwire,
/// which is the first write in the closure and the one a late refusal would
/// leave half-applied.
///
/// This is the ROTATION-FIRST direction. Its twin below drives delete-first,
/// which is the ordering that used to unlink the held lock inode.
#[test]
fn delete_refuses_while_a_rotation_holds_the_lock() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "rotating".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret".to_string()),
        Default::default(),
        None,
    )
    .expect("create api profile");
    // Active, so the delete's unwire leg is armed: an api key in the live
    // settings.json is a write the refusal has to land ahead of.
    config.state.active_profile = Some("rotating".into());
    let profile = config
        .find(&crate::profile::ProfileName::from("rotating"))
        .expect("profile present")
        .clone();
    crate::claude::apply_profile_to_claude_settings(&profile, &[]).expect("seed settings.json");

    let holder = hold_rotation_lock("rotating");

    // The caller's own sequence, both production call sites included: guard
    // first, mutation only if it was granted. Composed rather than asserted on
    // the helper alone, so a guard handed out under contention lets the delete
    // run and the untouched-state assertions below are what catch it.
    let outcome = rotation_guard_for_mutation(&crate::profile::ProfileName::from("rotating"))
        .and_then(|rotation| {
            delete_profile(
                &mut config,
                &crate::profile::ProfileName::from("rotating"),
                false,
                &rotation,
            )
        });

    // Untouched-state first, error second: a guard handed out under contention
    // runs the whole delete, and asserting the error first would abort the body
    // here and leave every line below unexercised.
    assert!(
        config
            .find(&crate::profile::ProfileName::from("rotating"))
            .is_some(),
        "the refused delete must leave the profile record intact"
    );
    assert!(
        profile_dir(&crate::profile::ProfileName::from("rotating"))
            .expect("profile dir")
            .exists(),
        "the refused delete must leave the profile directory in place"
    );
    assert_eq!(
        crate::claude::read_claude_endpoint_config()
            .expect("read endpoint")
            .api_key
            .as_deref(),
        Some("sk-secret"),
        "the refusal must land ahead of the unwire — settings.json is untouched"
    );
    assert_eq!(
        outcome
            .expect_err("an in-flight rotation must block the delete")
            .to_string(),
        "'rotating' has a token rotation in progress, retry in a moment"
    );
    // The row's own hazard, stated as a property rather than a story: while the
    // holder is alive, nothing else can hold this lock. Pre-guard the delete had
    // already unlinked the inode by here, so a relogin's acquire minted a second
    // holder against a rotation still spending the old refresh token. Driving
    // production's own acquire also proves the handle above locks the same path.
    assert!(
        crate::runtime::RotationGuard::try_acquire(&crate::profile::ProfileName::from("rotating"))
            .expect("try_acquire")
            .is_none(),
        "a same-name relogin must not mint a second holder while the rotation runs"
    );

    // Direction 2: the refusal is contention, not a permanent gate.
    drop(holder);
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("rotating"),
        false,
        &rotation_guard("rotating"),
    )
    .expect("the delete goes through once the rotation releases");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("rotating"))
            .is_none(),
        "a released lock must let the same delete complete"
    );
}

/// The rename half of the same race: `fs::rename` moves the directory holding
/// the lock inode out from under the rotation, whose persist then resolves the
/// profile by NAME and drops the freshly-minted pair — leaving the renamed
/// account on a refresh token the server has already killed.
#[test]
fn rename_refuses_while_a_rotation_holds_the_lock() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "ren-old".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    let holder = hold_rotation_lock("ren-old");

    // Composed the way both production call sites are, for the reason the
    // delete twin states.
    let outcome = rotation_guard_for_mutation(&crate::profile::ProfileName::from("ren-old"))
        .and_then(|rotation| {
            rename_profile(
                &mut config,
                &crate::profile::ProfileName::from("ren-old"),
                &crate::profile::ProfileName::from("ren-new"),
                &rotation,
            )
        });

    // Untouched-state first, for the reason the delete twin states.
    assert!(
        config
            .find(&crate::profile::ProfileName::from("ren-old"))
            .is_some()
            && config
                .find(&crate::profile::ProfileName::from("ren-new"))
                .is_none(),
        "the refused rename must leave the record under its old name"
    );
    assert!(
        profile_dir(&crate::profile::ProfileName::from("ren-old"))
            .expect("old dir")
            .exists()
            && !profile_dir(&crate::profile::ProfileName::from("ren-new"))
                .expect("new dir")
                .exists(),
        "the refused rename must leave the directory where it was"
    );
    assert_eq!(
        outcome
            .expect_err("an in-flight rotation must block the rename")
            .to_string(),
        "'ren-old' has a token rotation in progress, retry in a moment"
    );

    drop(holder);
    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("ren-old"),
        &crate::profile::ProfileName::from("ren-new"),
        &rotation_guard("ren-old"),
    )
    .expect("the rename goes through once the rotation releases");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("ren-new"))
            .is_some(),
        "a released lock must let the same rename complete"
    );
}

/// A comment written above an account in `profiles.toml` describes that
/// account: after a rename it stays on the new name, never on a neighbour.
#[test]
fn a_rename_keeps_the_comment_above_the_account_in_both_lists() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    for name in ["a", "b"] {
        create_blank_profile(
            &mut config,
            name.to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect("create profile");
    }
    let path = home.home().join(".clauth").join("profiles.toml");
    std::fs::write(
        &path,
        "profiles = [\n  # work account\n  \"a\",\n  \"b\",\n]\n\
         fallback_chain = [\n  # try first\n  \"a\",\n  \"b\",\n]\n",
    )
    .expect("hand edit");
    config.state = crate::profile::load_app_state().expect("load");

    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("a"),
        &crate::profile::ProfileName::from("z"),
        &rotation_guard("a"),
    )
    .expect("rename");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  # work account\n  \"z\",\n  \"b\",\n]\n\
         fallback_chain = [\n  # try first\n  \"z\",\n  \"b\",\n]\n"
    );
}

/// A profile held by a live `clauth start` session must not be renamed — the
/// rename moves the whole profile directory, which holds the session's runtime
/// tree, markers and env paths, and nothing rekeys the live-session registry
/// rows. Same predicate and copy as the disable sibling.
#[test]
fn rename_refuses_a_live_session() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // Simulate a live session: a locked pid file in the profile's sessions dir
    // reads as alive via `has_live_session` (the probe's `try_lock` on a
    // separate fd fails while this fd holds the flock).
    let sessions = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");

    let err = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        &crate::profile::ProfileName::from("calm"),
        &rotation_guard("busy"),
    )
    .expect_err("a live session must refuse the rename");
    assert_eq!(err.to_string(), "'busy' has a live session, close it first");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_some()
            && config
                .find(&crate::profile::ProfileName::from("calm"))
                .is_none(),
        "the refused rename must leave the record under its old name"
    );
    assert!(
        profile_dir(&crate::profile::ProfileName::from("busy"))
            .expect("old dir")
            .exists(),
        "the refused rename must leave the directory where it was"
    );
}

/// A Claude Code background job naming any tree under a profile's dir is a live
/// session for `rename_profile`'s refusal too: the rename moves the whole
/// profile dir, so a job's `CLAUDE_CONFIG_DIR` would name a path that no longer
/// exists — the same orphan delete's clause closed. Same refusal, same message
/// (the fold into `has_live_session` makes the call site's "same predicate and
/// copy" claim true again).
#[test]
fn rename_refuses_a_profile_with_a_background_job_tree() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // A job naming a runtime tree under the profile dir.
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let job = home.home().join(".claude").join("jobs").join("37560ded");
    std::fs::create_dir_all(job.join("tmp")).expect("mkdir job dir");
    let record = serde_json::json!({
        "providerEnv": { "CLAUDE_CONFIG_DIR": tree.to_string_lossy() },
    });
    std::fs::write(
        job.join("state.json"),
        serde_json::to_vec(&record).expect("encode job"),
    )
    .expect("write job");

    let err = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("busy"),
        &crate::profile::ProfileName::from("calm"),
        &rotation_guard("busy"),
    )
    .expect_err("a background job tree must refuse the rename");
    assert_eq!(err.to_string(), "'busy' has a live session, close it first");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("busy"))
            .is_some()
            && config
                .find(&crate::profile::ProfileName::from("calm"))
                .is_none(),
        "the refused rename must leave the record under its old name"
    );
}

/// The name check reads the RECORD; a directory can outlive it — a per-profile
/// cache a stale-config fetch leg wrote after the account was deleted re-creates
/// the dir. rename(2) onto that existing non-empty dir fails ENOTEMPTY, which
/// reads as an internal failure; refuse with the actionable shape instead.
#[test]
fn rename_refuses_a_leftover_target_directory() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "src".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // A leftover: the target's directory exists with a cache file in it, but no
    // record names the target.
    let leftover = profile_dir(&crate::profile::ProfileName::from("taken")).expect("target dir");
    std::fs::create_dir_all(&leftover).expect("mkdir leftover");
    std::fs::write(
        leftover.join(crate::profile_cache::THIRD_PARTY_CACHE_FILE),
        "{}",
    )
    .expect("write cache");

    let err = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("src"),
        &crate::profile::ProfileName::from("taken"),
        &rotation_guard("src"),
    )
    .expect_err("a leftover target directory must refuse the rename");
    let msg = err.to_string();
    assert!(
        msg.contains("'taken' already has a directory at")
            && msg.contains("with no account behind it"),
        "the refusal must name the leftover and the way out, got: {msg}"
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("src"))
            .is_some()
            && config
                .find(&crate::profile::ProfileName::from("taken"))
                .is_none(),
        "the refused rename must leave the record under its old name"
    );
}

/// The other half a leftover-shaped directory can be: the dir under `new` was
/// moved there BY a rename whose record write never landed (a kill or a failing
/// save between the move and `save_app_state`). It holds the profile's own
/// content, so the retry must complete the record rename — the pre-gate
/// self-heal — rather than refuse and send the operator to delete it.
#[test]
fn rename_retry_completes_the_record_when_the_old_dir_is_already_moved() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "mid-src".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // The crash window: the dir move happened, the record rename did not.
    std::fs::rename(
        profile_dir(&crate::profile::ProfileName::from("mid-src")).expect("old dir"),
        profile_dir(&crate::profile::ProfileName::from("mid-new")).expect("new dir"),
    )
    .expect("simulate the stranded move");

    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("mid-src"),
        &crate::profile::ProfileName::from("mid-new"),
        &rotation_guard("mid-src"),
    )
    .expect("a stranded dir holding the profile's own content must not refuse");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("mid-src"))
            .is_none()
            && config
                .find(&crate::profile::ProfileName::from("mid-new"))
                .is_some(),
        "the retry completes the record rename instead of refusing"
    );
    assert!(
        profile_dir(&crate::profile::ProfileName::from("mid-new"))
            .expect("new dir")
            .exists(),
        "the moved directory stays put under the name the record now carries"
    );
}

/// The fetch legs hold a stale in-memory config for up to a tick, so a cache
/// write for a name the record no longer carries used to re-create the deleted
/// profile's directory. The writer now skips those names.
#[test]
fn a_cache_write_does_not_resurrect_a_deleted_profiles_directory() {
    let _home = HomeSandbox::new();

    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("ghost"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &serde_json::json!({"is_available": true}),
    );

    assert!(
        !profile_dir(&crate::profile::ProfileName::from("ghost"))
            .expect("ghost dir")
            .exists(),
        "a cache write must not create a directory for a name no record carries"
    );
}

/// DELETE-FIRST, the direction the row's own premise describes and the one the
/// rotation-first twin above cannot reach. The delete used to `remove_dir_all`
/// the directory its own `rotation.lock` sat in, so it unlinked the inode it was
/// holding; an arriving acquire then found no file, was granted a SECOND holder
/// of one profile's lock, and recreated the profile directory to put it in.
///
/// The lock now lives outside the profile tree, so the delete cannot unlink it.
/// This closes the same-version race only: an older clauth still locks the old
/// path, and the two do not serialize against each other.
#[test]
fn a_delete_does_not_release_the_lock_it_is_holding() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    // Bound to a `let`, so the guard outlives the delete the way `cmd_delete`'s
    // does — it drops at end of scope, well after `remove_dir_all`.
    let own = rotation_guard("victim");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &own,
    )
    .expect("delete");

    assert!(
        !profile_dir(&crate::profile::ProfileName::from("victim"))
            .expect("dir")
            .exists(),
        "the delete still removes the profile directory"
    );
    // A second THREAD: a fresh rank stack, the way another process arrives. The
    // same-thread form re-enters ROTATION and trips the rank assert instead —
    // `try_lock` runs before `RankGuard::enter`, so it would mint the holder and
    // only then panic, which is evidence nobody can read.
    let minted = std::thread::spawn(|| {
        crate::runtime::RotationGuard::try_acquire(&crate::profile::ProfileName::from("victim"))
            .expect("try_acquire")
            .is_some()
    })
    .join()
    .expect("join");
    assert!(
        !minted,
        "the delete's own guard must still be the only holder of 'victim'"
    );
    assert!(
        !profile_dir(&crate::profile::ProfileName::from("victim"))
            .expect("dir")
            .exists(),
        "and no arriving acquire may resurrect the deleted profile directory"
    );
}

/// The fault arm — the lock cannot be created or opened at all — speaks the
/// same vocabulary as its `oauth` siblings rather than surfacing a raw errno,
/// and keeps the io error underneath so the chain still says which path failed.
#[test]
fn an_unopenable_rotation_lock_refuses_in_the_fault_vocabulary() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "broken".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    // A regular file where the locks DIRECTORY belongs, so `mkdir_700` fails.
    let lock = crate::runtime::rotation_lock_path(&crate::profile::ProfileName::from("broken"))
        .expect("rotation lock path");
    let locks_dir = lock.parent().expect("lock parent");
    std::fs::create_dir_all(locks_dir.parent().expect("clauth dir")).expect("clauth dir");
    std::fs::write(locks_dir, b"not a directory").expect("occupy the locks dir path");

    let err = match rotation_guard_for_mutation(&crate::profile::ProfileName::from("broken")) {
        Ok(_) => panic!("an unopenable lock must refuse"),
        Err(e) => e,
    };
    assert_eq!(
        err.to_string(),
        crate::format::Transient::new(
            crate::format::Cause::RotationLockUnavailable("broken".to_string()),
            crate::format::Retry::Stated,
        )
        .text(),
        "the fault arm names the fix, in the same words its oauth siblings use"
    );
    assert!(
        err.chain().count() > 1,
        "the io error stays underneath rather than being replaced"
    );
}

/// Re-spelling an account's own name in another case is not a collision with
/// itself — `validate_profile_name` clears it through its `exclude`, so the
/// duplicate guard on `rename_profile` has to carry that exclusion too. A bare
/// "no account resolves to `new`" fires here, since `canonical_name` folds.
#[test]
fn a_case_only_rename_is_not_a_collision_with_itself() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "work".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("work"),
        &crate::profile::ProfileName::from("Work"),
        &rotation_guard("work"),
    )
    .expect("an account may be re-spelled in another case");

    assert!(
        config
            .find(&crate::profile::ProfileName::from("Work"))
            .is_some(),
        "the new spelling is the one on record"
    );
}

/// Renaming onto a case VARIANT of a different account is the collision the
/// guard exists for: `canonical_name` folds at every resolution site, so
/// `work2` and `WORK2` are one account holding two directories, and which one
/// answers depends on the `profiles` vec's order. A case-exact guard passes this
/// and is why the assert derives its predicate from the folding resolver.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "already names an account")]
fn a_rename_onto_a_case_variant_of_another_account_is_refused() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "work".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");
    create_blank_profile(
        &mut config,
        "work2".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    let _ = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("work"),
        &crate::profile::ProfileName::from("WORK2"),
        &rotation_guard("work"),
    );
}

/// The refusal an operator meets from `clauth delete` / the TUI and the one the
/// scheduler's re-stamp leg logs are ONE condition, so they are one sentence.
/// Derived from both sides rather than spelled twice: the literal lives in the
/// `format` copy table alone.
#[test]
fn the_mutation_refusal_matches_the_rotation_lock_held_copy() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "shared".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    // Bound, not discarded: `let _ =` would drop the handle and release the
    // flock before the refusal under test is even attempted.
    let _holder = hold_rotation_lock("shared");

    // `RotationGuard` is not `Debug`, so match rather than `expect_err`.
    let refusal = match rotation_guard_for_mutation(&crate::profile::ProfileName::from("shared")) {
        Ok(_) => panic!("a held rotation lock must refuse"),
        Err(e) => e,
    };
    assert_eq!(
        refusal.to_string(),
        crate::format::Transient::new(
            crate::format::Cause::RotationLockHeld("shared".to_string()),
            crate::format::Retry::Stated,
        )
        .text(),
        "one condition reads as one condition on every surface"
    );
}

// ── disable_profile / enable_profile ────────────────────────────────────────

#[test]
fn disable_refuses_the_active_profile() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "acme".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");
    config.state.active_profile = Some("acme".into());

    let err = disable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect_err("active profile must be refused");
    assert_eq!(
        err.to_string(),
        "'acme' is the active account, switch away first"
    );
    assert!(
        !config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled(),
        "a refused disable must leave the flag untouched"
    );
}

#[test]
fn disable_refuses_a_profile_with_a_live_session() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    // Same live-session simulation as `delete_refuses_live_session_unless_forced`:
    // a locked pid file in the profile's sessions dir reads as alive.
    let sessions = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");

    let err = disable_profile(&mut config, &crate::profile::ProfileName::from("busy"))
        .expect_err("a live session must be refused");
    assert_eq!(err.to_string(), "'busy' has a live session, close it first");
    assert!(
        !config
            .find(&crate::profile::ProfileName::from("busy"))
            .unwrap()
            .is_disabled(),
        "a refused disable must leave the flag untouched"
    );
}

/// A Claude Code background job naming any tree under a profile's dir is a live
/// session for `disable_profile`'s refusal too: a disabled account must never
/// be reachable as an active target while a background session keeps spending
/// it. Same refusal, same message.
#[test]
fn disable_refuses_a_profile_with_a_background_job_tree() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "busy".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    // A job naming a runtime tree under the profile dir.
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("busy")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let job = home.home().join(".claude").join("jobs").join("37560ded");
    std::fs::create_dir_all(job.join("tmp")).expect("mkdir job dir");
    let record = serde_json::json!({
        "providerEnv": { "CLAUDE_CONFIG_DIR": tree.to_string_lossy() },
    });
    std::fs::write(
        job.join("state.json"),
        serde_json::to_vec(&record).expect("encode job"),
    )
    .expect("write job");

    let err = disable_profile(&mut config, &crate::profile::ProfileName::from("busy"))
        .expect_err("a background job tree must refuse the disable");
    assert_eq!(err.to_string(), "'busy' has a live session, close it first");
    assert!(
        !config
            .find(&crate::profile::ProfileName::from("busy"))
            .unwrap()
            .is_disabled(),
        "a refused disable must leave the flag untouched"
    );
}

#[test]
fn disable_sets_the_flag_and_a_reload_observes_it() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "acme".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    let changed = disable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect("disable succeeds");
    assert!(changed, "a fresh disable must report a real change");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled()
    );

    let reloaded = crate::profile::load_config().expect("reload from disk");
    assert!(
        reloaded
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled(),
        "the flag must survive a reload from disk"
    );
}

#[test]
fn disable_is_idempotent_on_an_already_disabled_profile() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "acme".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");
    disable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect("first disable");

    let changed = disable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect("re-disable is not an error");
    assert!(!changed, "a no-op disable must report no change");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled()
    );
}

#[test]
fn enable_clears_the_flag_leaving_everything_else_byte_identical() {
    let _home = HomeSandbox::new();
    let mut profile = Profile::new("acme".to_string(), None, None);
    profile.env.insert("FOO".to_string(), "bar".to_string());
    profile.fallback_threshold = Some(42.0);
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&profile).expect("save profile");
    crate::testutil::register_names(&["acme"]);
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![profile],
    };

    let config_path =
        crate::profile::profile_subpath(&crate::profile::ProfileName::from("acme"), "config.toml")
            .unwrap();
    let creds_path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from("acme"),
        "credentials.json",
    )
    .unwrap();
    let config_before = std::fs::read(&config_path).unwrap();
    let creds_before = std::fs::read(&creds_path).unwrap();

    disable_profile(&mut config, &crate::profile::ProfileName::from("acme")).expect("disable");
    assert!(
        config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled()
    );

    let changed = enable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect("enable succeeds");
    assert!(changed, "a real re-enable must report a change");

    let acme = config
        .find(&crate::profile::ProfileName::from("acme"))
        .unwrap();
    assert!(!acme.is_disabled());
    assert_eq!(
        acme.env.get("FOO"),
        Some(&"bar".to_string()),
        "env untouched"
    );
    assert_eq!(
        acme.fallback_threshold,
        Some(42.0),
        "fallback_threshold untouched"
    );
    assert_eq!(
        acme.access_token(),
        Some("at-acme"),
        "credentials untouched"
    );

    assert_eq!(
        std::fs::read(&config_path).unwrap(),
        config_before,
        "config.toml must round-trip byte-identical once re-enabled"
    );
    assert_eq!(
        std::fs::read(&creds_path).unwrap(),
        creds_before,
        "credentials.json must round-trip byte-identical once re-enabled"
    );
}

#[test]
fn enable_is_idempotent_on_an_already_enabled_profile() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "acme".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");

    let changed = enable_profile(&mut config, &crate::profile::ProfileName::from("acme"))
        .expect("enable on an enabled profile");
    assert!(!changed, "a no-op enable must report no change");
    assert!(
        !config
            .find(&crate::profile::ProfileName::from("acme"))
            .unwrap()
            .is_disabled()
    );
}

/// #5: for an ACTIVE profile the settings-unwire (a fallible external write) must
/// run BEFORE any irreversible local removal. When the unwire fails, the whole
/// delete fails leaving BOTH the record and the dir intact and fully retryable —
/// not the account stranded in live settings.json with its record already gone.
#[test]
fn delete_active_unwire_failure_keeps_profile_retryable() {
    let home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "api-acct".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret".to_string()),
        Default::default(),
        None,
    )
    .expect("create api profile");
    config.state.active_profile = Some("api-acct".into());
    crate::profile::save_app_state(&config.state).expect("persist state");

    // Force the settings unwire to fail: make ~/.claude/settings.json a directory
    // so the delete's pre-check build (`refuse_live_apply_build`, before
    // `clear_claude_credentials`) errors on its merge-read before any write.
    // Deterministic and root-safe (a read-only chmod would be bypassed when the
    // suite runs as root).
    let settings = home.home().join(".claude").join("settings.json");
    std::fs::create_dir_all(&settings).expect("settings.json as dir");

    let result = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("api-acct"),
        false,
        &rotation_guard("api-acct"),
    );
    assert!(
        result.is_err(),
        "a failed settings unwire must fail the whole delete"
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("api-acct"))
            .is_some(),
        "a failed unwire must leave the profile record intact and retryable"
    );
}

/// Setup-tab "log out" on an ACTIVE API account drops only the api key: the base
/// url stays wired (account keeps its API shell + active status), the live
/// `settings.json` loses `ANTHROPIC_AUTH_TOKEN` but keeps `ANTHROPIC_BASE_URL`,
/// and the stale third-party stats cache is removed.
#[test]
fn clear_profile_api_key_keeps_base_url_and_active_status() {
    let _home = HomeSandbox::new();

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "api-acct".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret".to_string()),
        Default::default(),
        None,
    )
    .expect("create api profile");
    config.state.active_profile = Some("api-acct".into());
    let profile = config
        .find(&crate::profile::ProfileName::from("api-acct"))
        .expect("profile present")
        .clone();
    crate::claude::apply_profile_to_claude_settings(&profile, &[]).expect("seed settings.json");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("api-acct"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &"stale",
    );

    clear_profile_api_key(&mut config, &crate::profile::ProfileName::from("api-acct"))
        .expect("clear api key");

    let profile = config
        .find(&crate::profile::ProfileName::from("api-acct"))
        .expect("profile still present");
    assert_eq!(profile.api_key, None, "api key dropped");
    assert_eq!(
        profile.base_url.as_deref(),
        Some("https://api.example.com"),
        "base-url shell preserved"
    );
    assert_eq!(
        config.state.active_profile.as_deref(),
        Some("api-acct"),
        "account stays active (only the key is gone)"
    );

    let after = crate::claude::read_claude_endpoint_config().expect("read endpoint");
    assert_eq!(
        after.base_url.as_deref(),
        Some("https://api.example.com"),
        "live base url kept so the account stays an API shell"
    );
    assert_eq!(after.api_key, None, "live auth token stripped on log out");

    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("api-acct"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    assert!(!cache.exists(), "stale third-party stats cache dropped");

    // The leak fix drops a base_url at the LOAD boundary, so verify the shell
    // survives a reload too: a cleared PURE api account (no OAuth pair) keeps its
    // base_url and is not flipped to an OAuth profile.
    let reloaded = crate::profile::load_profile(&crate::profile::ProfileName::from("api-acct"))
        .expect("reload");
    assert_eq!(
        reloaded.base_url.as_deref(),
        Some("https://api.example.com"),
        "a cleared api account keeps its base_url shell across a reload"
    );
    assert_eq!(reloaded.api_key, None, "still no key after reload");
}

/// Blanking an active profile drops its credentials + per-account fetch caches
/// and clears the live link + `active_profile`, while name/env/model survive.
#[test]
fn clear_profile_credentials_blanks_active_profile_keeping_shell() {
    let _home = HomeSandbox::new();

    let mut acct = Profile::new("acct".to_string(), None, None);
    acct.auto_start = true;
    acct.env.insert("FOO".to_string(), "bar".to_string());
    acct.models.opus = Some("claude-opus-4".to_string());
    acct.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc".to_string(),
            refresh_token: Some("ref".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&acct).expect("save acct");
    crate::claude::link_profile_credentials(&crate::profile::ProfileName::from("acct"))
        .expect("link acct live");

    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        crate::throughput::THROUGHPUT_CACHE_FILE,
    ] {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("acct"),
            file,
            &"stale",
        );
    }

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acct".into()],
            fallback_chain: vec!["acct".into()],
            active_profile: Some("acct".into()),
            ..AppState::default()
        },
        profiles: vec![acct],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    clear_profile_credentials(&mut config, &crate::profile::ProfileName::from("acct"))
        .expect("clear credentials");

    let profile = config
        .find(&crate::profile::ProfileName::from("acct"))
        .expect("profile still present");
    assert!(profile.credentials.is_none(), "credentials dropped");
    assert!(profile.auto_start, "shell preserved: auto_start");
    assert_eq!(
        profile.env.get("FOO"),
        Some(&"bar".to_string()),
        "shell preserved: env"
    );
    assert_eq!(
        profile.models.opus.as_deref(),
        Some("claude-opus-4"),
        "shell preserved: model"
    );
    assert!(
        config.state.active_profile.is_none(),
        "active profile deactivated"
    );

    let cred_path = profile_dir(&crate::profile::ProfileName::from("acct"))
        .unwrap()
        .join("credentials.json");
    assert!(!cred_path.exists(), "credentials.json removed");

    for file in [
        crate::profile_cache::USAGE_CACHE_FILE,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        crate::throughput::THROUGHPUT_CACHE_FILE,
    ] {
        let path = crate::profile_cache::profile_cache_path(
            &crate::profile::ProfileName::from("acct"),
            file,
        )
        .unwrap();
        assert!(!path.exists(), "{file} must be dropped");
    }

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    assert!(
        live_path.symlink_metadata().is_err(),
        "live .credentials.json link cleared on blanking the active profile"
    );
}

/// Blanking a NON-active profile must not touch the active link / `active_profile`,
/// and a lingering rotation sidecar must not resurrect the deleted login on the
/// next disk load (`recover_pending_credentials` treats a missing credentials.json
/// as a failed commit and adopts the sidecar).
#[test]
fn clear_profile_credentials_non_active_and_no_sidecar_resurrection() {
    let _home = HomeSandbox::new();

    let creds = || ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc".to_string(),
            refresh_token: Some("ref".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    let mut acct = Profile::new("acct".to_string(), None, None);
    acct.credentials = Some(creds());
    save_profile(&acct).expect("save acct");
    // A rotation sidecar that never committed — the resurrection vector.
    crate::profile::stage_rotated_credentials(&crate::profile::ProfileName::from("acct"), &creds())
        .expect("stage sidecar");

    let mut other = Profile::new("other".to_string(), None, None);
    other.credentials = Some(creds());
    save_profile(&other).expect("save other");
    crate::claude::link_profile_credentials(&crate::profile::ProfileName::from("other"))
        .expect("link other live");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["acct".into(), "other".into()],
            fallback_chain: vec!["acct".into(), "other".into()],
            active_profile: Some("other".into()),
            ..AppState::default()
        },
        profiles: vec![acct, other],
    };

    // Persist the profile list so `load_config` below can find both by name.
    crate::profile::save_app_state(&config.state).expect("persist state");

    clear_profile_credentials(&mut config, &crate::profile::ProfileName::from("acct"))
        .expect("clear credentials");

    // The active profile and its live link are untouched — only "acct" changed.
    assert_eq!(
        config.state.active_profile.as_deref(),
        Some("other"),
        "blanking a non-active profile leaves the active one set"
    );
    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    assert!(
        live_path.symlink_metadata().is_ok(),
        "the active profile's live link survives a non-active blank"
    );

    // Reload from disk: the sidecar must be gone, so the login stays deleted.
    let reloaded = crate::profile::load_config().expect("reload config");
    let acct = reloaded
        .find(&crate::profile::ProfileName::from("acct"))
        .expect("acct still present");
    assert!(
        acct.credentials.is_none(),
        "a lingering sidecar must not resurrect the blanked login"
    );
    let cred_path = profile_dir(&crate::profile::ProfileName::from("acct"))
        .unwrap()
        .join("credentials.json");
    assert!(
        !cred_path.exists(),
        "credentials.json stays gone after reload (sidecar not adopted)"
    );
}

// ── issue #17: stale oauthAccount deleted on every switch path ────────────

fn home_claude_json_path() -> std::path::PathBuf {
    crate::profile::home_dir().unwrap().join(".claude.json")
}

fn write_home_claude_json_with_identity() {
    std::fs::write(
        home_claude_json_path(),
        serde_json::to_vec_pretty(&serde_json::json!({
            "oauthAccount": {"emailAddress": "stale@x"},
            "numStartups": 7,
        }))
        .unwrap(),
    )
    .expect("write home .claude.json");
}

/// Every switch path deletes the stale `oauthAccount` block. The strip runs in
/// the switch WRAPPERS after the state flock (gated on the switch actually
/// moving the active profile): it takes the `.claude.json` sync lock, ranked
/// OUTSIDE the state flock, so it must never run under the flock. Driving the
/// wrapper — not `finish_switch`, which no longer strips — pins the behaviour.
#[test]
fn a_switch_deletes_the_stale_oauth_account_block() {
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();
    let config = two_profiles_active_on_one();

    through_handle(config, |h| {
        switch_profile(h, &"two".into()).expect("switch");
    });

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "the outgoing account's identity block must be gone after a switch"
    );
    assert_eq!(
        after["numStartups"],
        serde_json::json!(7),
        "unrelated keys must survive the switch untouched"
    );
}

/// `switch_off` (chain-exhausted / manual "turn off") clears live credentials
/// without going through `finish_switch` — a stale identity block is just as
/// wrong once creds are gone, so it needs its own coverage rather than relying
/// on the shared path.
#[test]
fn switch_off_also_deletes_stale_oauth_account_block() {
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();

    let profile = Profile::new("acct".to_string(), None, None);
    save_profile(&profile).expect("save profile");
    crate::claude::link_profile_credentials(&crate::profile::ProfileName::from("acct"))
        .expect("link acct live");

    let config = AppConfig {
        state: AppState {
            profiles: vec!["acct".into()],
            active_profile: Some("acct".into()),
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    save_app_state(&config.state).expect("persist state");

    let (config, _departed) = through_handle(config, |h| switch_off(h).expect("switch_off"));

    assert!(config.state.active_profile.is_none());
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "no active account remains, so the stale identity block must be gone too"
    );
    assert_eq!(after["numStartups"], serde_json::json!(7));
}

/// The REST/MCP Discard branch (`switch_profile_discard`) force-links without
/// capturing the diverged live login; it reaches the strip through its own
/// wrapper, so the outgoing identity block is dropped there too. Deleting that
/// one strip call must red this test and not any sibling.
#[test]
fn switch_profile_discard_also_deletes_stale_oauth_account_block() {
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();
    let config = two_profiles_active_on_one();

    through_handle(config, |h| {
        switch_profile_discard(h, &"two".into(), Some(&"one".into())).expect("discard switch");
    });

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "the discard path must strip the outgoing identity block too"
    );
}

/// The REST/MCP Overwrite branch (`switch_profile_reconciled`) snapshots the
/// live login into the outgoing profile then relinks; its own wrapper strips the
/// identity block after the flock, gated on the switch actually moving.
#[test]
fn switch_profile_reconciled_also_deletes_stale_oauth_account_block() {
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();
    let config = two_profiles_active_on_one();

    through_handle(config, |h| {
        switch_profile_reconciled(h, &"two".into(), Some(&"one".into()))
            .expect("reconciled switch");
    });

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "the reconciled path must strip the outgoing identity block too"
    );
}

/// The TUI startup one-shot (`fallback::auto_switch_if_needed`) strips the
/// outgoing identity block through its own post-flock site. Deleting that one
/// call must red this test and not the manual-switch tests.
#[test]
fn auto_switch_if_needed_also_deletes_stale_oauth_account_block() {
    use crate::fallback::SwitchAction;
    use crate::usage::{UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();

    let mut usage_map = HashMap::new();
    let mut mk = |name: &str, access: &str, util: f64, resets_at: i64| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some(format!("{access}-refresh")),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        usage_map.insert(
            name.to_string(),
            UsageInfo {
                five_hour: Some(UsageWindow {
                    utilization: util,
                    resets_at: Some(epoch_secs_to_iso(resets_at)),
                }),
                ..Default::default()
            },
        );
        crate::profile::save_profile(&p).expect("save profile");
        p
    };
    let a = mk("a", "a-access", 100.0, now_epoch_secs() - 3600);
    let b = mk("b", "b-access", 10.0, now_epoch_secs() + 3600);

    let live_path = crate::profile::claude_dir()
        .unwrap()
        .join(".credentials.json");
    std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
    std::fs::write(
        &live_path,
        serde_json::to_vec(a.credentials.as_ref().unwrap()).unwrap(),
    )
    .unwrap();

    let config = AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "b".into()],
            fallback_chain: vec!["a".into(), "b".into()],
            auth_broken: vec!["a".into()],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");

    let stores = one_shot_stores(&config, &usage_map);
    let (config, action) = through_handle(config, |h| stores.run(h, None).expect("auto switch"));
    assert_eq!(action, Some(SwitchAction::To("b".to_string())));
    assert!(config.is_active(&crate::profile::ProfileName::from("b")));

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "the startup one-shot must strip the outgoing identity block after its switch"
    );
}

/// A committed switch never fails on the identity strip. With the sync lock
/// held (a wedged peer), the strip defers, the switch still succeeds, and the
/// status republish still runs — only the strip is best-effort. The deferred
/// strip then lands on the next reconcile.
#[test]
fn a_switch_with_a_held_sync_lock_still_succeeds_and_republishes() {
    let _home = HomeSandbox::new();
    write_home_claude_json_with_identity();
    let config = two_profiles_active_on_one();

    let lock_dir = crate::profile::clauth_dir().unwrap();
    crate::profile::mkdir_700(&lock_dir).unwrap();
    let holder = crate::profile::open_state_file(&lock_dir.join(".claude-json-sync.lock")).unwrap();
    holder.lock().unwrap();

    let (config, ()) = through_handle(config, |h| {
        switch_profile(h, &"two".into()).expect("a held sync lock must not fail the switch");
    });

    assert!(
        config.is_active(&"two".into()),
        "the switch moved the active profile despite the held strip lock"
    );
    let feed = std::fs::read(lock_dir.join("status.json")).expect("the republish ran");
    let body: serde_json::Value = serde_json::from_slice(&feed).unwrap();
    assert_eq!(body["active_profile"], "two");

    // The strip was deferred, not applied: home still carries the stale block.
    let still: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        still.get("oauthAccount").is_some(),
        "a held lock defers the strip rather than failing the switch"
    );

    drop(holder);
    crate::claude_json::sync_once().expect("reconcile honours the deferred strip");
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home_claude_json_path()).unwrap()).unwrap();
    assert!(
        after.get("oauthAccount").is_none(),
        "the deferred strip lands on the next reconcile"
    );
}

/// `switch_off` on a DIVERGED live file: the foreign `/login` is dropped, never
/// absorbed. `snapshot_active_credentials` skips a diverged file so the profile
/// keeps its stored identity while the live creds are cleared; the divergence
/// flow's consent prompt is what stands between the user and this drop.
#[test]
fn switch_off_on_diverged_file_keeps_profile_snapshot_and_drops_login() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_creds("stored-token"));
    save_profile(&profile).expect("save profile");

    // A plain file with a different token where the symlink should sit = Diverged.
    let live = _home.home().join(".claude").join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&oauth_creds("fresh-login")).expect("serialize"),
    )
    .expect("write diverged live file");

    let config = AppConfig {
        state: AppState {
            profiles: vec!["acct".into()],
            active_profile: Some("acct".into()),
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    save_app_state(&config.state).expect("persist state");

    let (config, _departed) = through_handle(config, |h| switch_off(h).expect("switch_off"));

    assert!(config.state.active_profile.is_none());
    assert!(
        !live.exists(),
        "live creds cleared: the fresh login is gone"
    );
    assert_eq!(
        config.profiles[0]
            .credentials
            .as_ref()
            .and_then(|c| c.access_token()),
        Some("stored-token"),
        "a foreign login must never be absorbed into the profile snapshot"
    );
}

fn oauth_creds(access: &str) -> crate::profile::ClaudeCredentials {
    crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: None,
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// A proxy claim landing after the log out picked the login arm, readable or
/// not, blanks the key and keeps the stored chain: the claim is read under the
/// hold that writes. The plain account beside them loses its login and keeps
/// its key.
#[test]
fn a_proxy_claim_landing_after_the_log_out_picked_its_arm_keeps_the_stored_chain() {
    use crate::profile::ProfileName;
    let _home = HomeSandbox::new();
    let names = ["landed-record", "landed-unreadable", "landed-plain"];
    for name in names {
        let mut profile = crate::profile::Profile::new(
            name.to_string(),
            Some("http://127.0.0.1:9141".to_string()),
            Some("clp_key".to_string()),
        );
        profile.credentials = Some(oauth_creds(&format!("at-{name}")));
        save_profile(&profile).expect("save");
    }
    crate::testutil::register_names(&names);
    let mut stale = crate::profile::load_config().expect("the caller's read");
    for name in ["landed-record", "landed-unreadable"] {
        crate::profile::write_proxy_record(
            &ProfileName::from(name),
            &crate::profile::ProxyAccount {
                service: crate::proxy::Service::parse("stub").unwrap(),
                account: "acct-1".to_string(),
            },
        )
        .expect("write the record");
    }
    crate::claude::tests::break_proxy_record("landed-unreadable");

    let outcomes: Vec<_> = names
        .into_iter()
        .map(|name| {
            let name_of = ProfileName::from(name);
            let store = crate::profile::profile_subpath(&name_of, "credentials.json").unwrap();
            let stored = std::fs::read(&store).unwrap();
            let answer = clear_profile_credentials(&mut stale, &name_of).map_err(|e| e.to_string());
            (
                name,
                answer,
                std::fs::read(&store).ok() == Some(stored),
                load_profile(&name_of).unwrap().api_key,
            )
        })
        .collect();

    assert_eq!(
        outcomes,
        vec![
            ("landed-record", Ok(()), true, None),
            ("landed-unreadable", Ok(()), true, None),
            ("landed-plain", Ok(()), false, Some("clp_key".to_string())),
        ],
        "(account, the log out's answer, store kept byte for byte, api key)"
    );
}

/// AUTH-1 reauth: `clauth login <existing>` overwrites a quarantined profile's
/// stored tokens through `overwrite_captured_profile` — the documented recovery
/// for a revoked login — and must clear its auth-broken flag so the recovered
/// account rejoins the fallback chain and is a valid switch target again. The
/// active-but-dead account here is the Incident C scenario.
#[test]
fn reauth_overwrite_clears_broken_flag() {
    let _home = HomeSandbox::new();

    let mut stale = Profile::new("xfx".to_string(), None, None);
    stale.credentials = Some(oauth_creds("stale-access"));
    save_profile(&stale).expect("save profile");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["xfx".into()],
            active_profile: Some("xfx".into()),
            ..AppState::default()
        },
        profiles: vec![stale],
    };
    config.set_auth_broken(&crate::profile::ProfileName::from("xfx"), true);
    assert!(
        config.is_auth_broken(&crate::profile::ProfileName::from("xfx")),
        "precondition: quarantined"
    );

    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("xfx"),
        &crate::testutil::profile_id("xfx"),
        CaptureSnapshot {
            credentials: Some(oauth_creds("fresh-access")),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("re-auth overwrite");

    assert_eq!(
        config
            .find(&crate::profile::ProfileName::from("xfx"))
            .and_then(|p| p.access_token()),
        Some("fresh-access"),
        "credentials overwritten by re-auth",
    );
    assert!(
        !config.is_auth_broken(&crate::profile::ProfileName::from("xfx")),
        "auth-broken quarantine cleared by re-auth",
    );
}

/// What a re-auth does to a profile holding a long-lived session token, which
/// is what the TTY confirm says before the operator answers. The stored pair IS
/// replaced. The sidecar is NOT: no step of the login path reads or removes it,
/// and the relink resolves `install_source_path`, which keeps picking
/// `session-token.json` while it is long-lived. So the fresh login reaches
/// usage polling and the sessions keep running on the token, which is the whole
/// reason this marker asks for the login at all.
#[test]
fn a_reauth_replaces_the_pair_and_leaves_the_session_token_installed() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("split".to_string(), None, None);
    profile.credentials = Some(oauth_creds("stale-access"));
    save_profile(&profile).expect("save profile");
    let name = crate::profile::ProfileName::from("split");
    // The real writer, so the fixture is the shape `clauth static-token` leaves:
    // a refresh-less mint, which is what makes it long-lived.
    crate::claude::write_session_token(&name, "oat-mint", 0).expect("write the sidecar");
    let sidecar = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("session-token.json");
    let before = std::fs::read(&sidecar).expect("read the sidecar");

    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["split".into()],
            active_profile: Some("split".into()),
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_creds("fresh-access")),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("re-auth overwrite");

    assert_eq!(
        config.find(&name).and_then(|p| p.access_token()),
        Some("fresh-access"),
        "the stored pair is replaced, exactly as the confirm says",
    );
    assert_eq!(
        std::fs::read(&sidecar).expect("the sidecar is still there"),
        before,
        "and the long-lived token is untouched, byte for byte",
    );
    assert!(
        crate::claude::install_source_path(&name)
            .expect("install source")
            .ends_with("session-token.json"),
        "so a switch still installs the token, not the login just minted",
    );
}

/// AUTH-1 switch gate (Incident C): a CLI switch to a target whose OAuth login
/// is dead — expired access token, no refresh token, so unrecoverable without a
/// re-login — is refused with the exact `clauth login <name>` recovery hint
/// instead of installing the dead token into the Keychain. The no-refresh-token
/// path reaches `AuthGate::Broken` with no network call, so the assertion stays
/// hermetic.
#[test]
fn switch_cli_refuses_dead_target_with_login_hint() {
    let _home = HomeSandbox::new();

    let mut dead = Profile::new("dead-acct".to_string(), None, None);
    dead.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "expired".to_string(),
            refresh_token: None,
            expires_at: Some(1), // epoch-ms 1 → long expired
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });

    let config = AppConfig {
        state: AppState {
            profiles: vec!["dead-acct".into()],
            active_profile: None, // no outgoing profile → no link reconcile before the gate
            ..AppState::default()
        },
        profiles: vec![dead],
    };

    let err = switch_profile_cli(
        config,
        &crate::profile::ProfileName::from("dead-acct"),
        std::io::empty(),
    )
    .expect_err("a dead target must be refused");
    assert!(
        err.to_string().contains("clauth login dead-acct"),
        "the refusal must name the recovery command, got: {err}",
    );
}

// ── identify_live_login_owner: whose login sits in ~/.claude right now ──────
//
// Two tiers: token equality (authoritative), then account uuid (fallback for a
// sibling's CC re-login that mints fresh tokens no stored pair recognizes).

#[cfg(unix)]
mod identify_live_login_owner {
    use crate::profile::{AppConfig, AppState, ClaudeCredentials, OAuthToken, Profile};
    use crate::testutil::HomeSandbox;

    fn creds(access: &str, refresh: &str) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: access.to_string(),
                refresh_token: Some(refresh.to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }
    }

    fn config_with(profiles: Vec<(&str, ClaudeCredentials)>) -> AppConfig {
        let profiles: Vec<Profile> = profiles
            .into_iter()
            .map(|(name, c)| {
                let mut p = Profile::new(name.to_string(), None, None);
                p.credentials = Some(c);
                p
            })
            .collect();
        AppConfig {
            state: AppState {
                profiles: profiles.iter().map(|p| p.name.clone()).collect(),
                ..AppState::default()
            },
            profiles,
        }
    }

    fn write_live(c: &ClaudeCredentials) {
        let live = crate::profile::claude_dir()
            .expect("claude dir")
            .join(".credentials.json");
        std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir");
        std::fs::write(&live, serde_json::to_vec(c).expect("ser")).expect("write");
    }

    fn home_claude_json() -> std::path::PathBuf {
        crate::profile::home_dir().unwrap().join(".claude.json")
    }

    /// Write `~/.claude.json` carrying an `oauthAccount.accountUuid` of `uuid`,
    /// or a file with no `oauthAccount` block at all when `uuid` is `None`.
    fn write_home_identity(uuid: Option<&str>) {
        let mut obj = serde_json::json!({"numStartups": 1});
        if let Some(u) = uuid {
            obj["oauthAccount"] = serde_json::json!({"accountUuid": u});
        }
        std::fs::write(home_claude_json(), serde_json::to_vec_pretty(&obj).unwrap()).unwrap();
    }

    fn anchor(name: &str, uuid: &str) {
        // The cache write is gated on the on-disk record; pinning an anchor is
        // this helper's whole job, and a skipped write would read as "no anchor".
        crate::testutil::register_names(&[name]);
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            &uuid.to_string(),
        );
    }

    /// Exact token equality — the live file IS a profile's stored credential
    /// (stale mirror / half-landed switch).
    #[test]
    fn exact_token_match_identifies_the_owner() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![
            ("a", creds("at-a", "rt-a")),
            ("b", creds("at-b", "rt-b")),
        ]);
        write_live(&creds("at-b", "rt-b"));
        assert_eq!(
            crate::actions::identify_live_login_owner(&cfg).as_deref(),
            Some("b")
        );
    }

    /// No token match → unknown; a genuinely foreign account (no anchor on the
    /// live identity either) identifies nobody.
    #[test]
    fn a_foreign_login_identifies_nobody() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("a", creds("at-a", "rt-a"))]);
        write_live(&creds("at-foreign", "rt-foreign"));
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);
    }

    /// Token equality is authoritative: even when CC's identity block points at
    /// a DIFFERENT profile, a matching stored token still wins.
    #[test]
    fn token_tier_wins_over_uuid_tier_when_tokens_match() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![
            ("a", creds("at-a", "rt-a")),
            ("b", creds("at-b", "rt-b")),
        ]);
        // Live = b's exact tokens, but the identity block says a.
        write_live(&creds("at-b", "rt-b"));
        anchor("a", "uuid-a");
        write_home_identity(Some("uuid-a"));
        assert_eq!(
            crate::actions::identify_live_login_owner(&cfg).as_deref(),
            Some("b"),
        );
    }

    /// The fix target: a sibling's CC re-login mints fresh tokens that match no
    /// stored pair, but its `oauthAccount.accountUuid` equals profile b's cached
    /// anchor → returns `Some("b")`. Fails before the uuid tier existed.
    #[test]
    fn uuid_tier_identifies_a_sibling_relogin_when_no_token_matches() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![
            ("a", creds("at-a", "rt-a")),
            ("b", creds("at-b", "rt-b")),
        ]);
        // b re-logged in through CC — every token is new, no stored pair hits.
        write_live(&creds("fresh-at", "fresh-rt"));
        anchor("b", "uuid-b");
        write_home_identity(Some("uuid-b"));
        assert_eq!(
            crate::actions::identify_live_login_owner(&cfg).as_deref(),
            Some("b"),
        );
    }

    #[test]
    fn uuid_tier_no_cached_anchor_identifies_nobody() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("a", creds("at-a", "rt-a"))]);
        write_live(&creds("fresh-at", "fresh-rt"));
        write_home_identity(Some("uuid-a"));
        // a has NO cached anchor → no match.
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);
    }

    #[test]
    fn uuid_tier_no_oauth_account_block_identifies_nobody() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("a", creds("at-a", "rt-a"))]);
        write_live(&creds("fresh-at", "fresh-rt"));
        anchor("a", "uuid-a");
        // No oauthAccount block in ~/.claude.json → no live uuid.
        write_home_identity(None);
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);
    }

    /// A blank uuid on either side — and both blank — must never compare equal.
    #[test]
    fn uuid_tier_blank_uuid_on_either_side_identifies_nobody() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("a", creds("at-a", "rt-a"))]);
        write_live(&creds("fresh-at", "fresh-rt"));

        // Blank live uuid, real anchor.
        write_home_identity(Some("   "));
        anchor("a", "uuid-a");
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);

        // Real live uuid, blank anchor.
        write_home_identity(Some("uuid-a"));
        anchor("a", "   ");
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);

        // Both blank — must never prove identity.
        write_home_identity(Some(""));
        anchor("a", "");
        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);
    }

    /// A file caught mid-write by CC (unparseable) yields nobody and is left
    /// byte-for-byte untouched — never clobbered.
    #[test]
    fn uuid_tier_unparseable_claude_json_identifies_nobody_and_leaves_it() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("a", creds("at-a", "rt-a"))]);
        write_live(&creds("fresh-at", "fresh-rt"));
        anchor("a", "uuid-a");

        let path = home_claude_json();
        let garbage = b"{ this is not valid json ";
        std::fs::write(&path, garbage).unwrap();

        assert_eq!(crate::actions::identify_live_login_owner(&cfg), None);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            garbage,
            "an unparseable file caught mid-write by CC must be left untouched",
        );
    }

    /// A mint with no refresh token: only its stored sidecar can name the owner.
    fn mint(access: &str) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: access.to_string(),
                refresh_token: None,
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }
    }

    /// `find_matching_oauth_profile`'s refresh tier is blind to a mint, which
    /// carries no refresh token, so a live mint read as an unknown credential
    /// and capturing it duplicated the account it already belongs to. The
    /// sidecar tier answers it, and only for a genuine mint.
    #[test]
    fn a_live_mint_resolves_through_its_stored_sidecar() {
        let _home = HomeSandbox::new();
        let cfg = config_with(vec![("pair", creds("at-pair", "rt-pair"))]);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("pair"))
            .expect("profile dir");
        std::fs::create_dir_all(&dir).expect("mkdir profile");
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec(&mint("at-mint")).expect("serialize the mint"),
        )
        .expect("write the sidecar");

        assert_eq!(
            crate::actions::find_matching_oauth_profile(&cfg, Some(&mint("at-mint")))
                .map(|n| n.as_str().to_string()),
            Some("pair".to_string()),
            "the stored sidecar names the account a live mint belongs to",
        );
        assert_eq!(
            crate::actions::find_matching_oauth_profile(&cfg, Some(&mint("at-stranger"))),
            None,
            "a mint nobody stored still belongs to nobody",
        );
        assert_eq!(
            crate::actions::find_matching_oauth_profile(&cfg, Some(&creds("at-pair", "rt-pair")))
                .map(|n| n.as_str().to_string()),
            Some("pair".to_string()),
            "the refresh tier is unchanged",
        );
    }
}

// ── a console login never touches the profile's api key ──────────────────────

/// The console callback hands back a WORKSPACE key (`sk-ws-…`) against the
/// workspace endpoint — a different product, billed pay-as-you-go, from the
/// prepaid Token Plan the profile runs on (`sk-sp-…` against
/// `token-plan.<region>.maas.aliyuncs.com`). Persisting it would silently move
/// that account's spend onto the other product, so `store_console_login` writes
/// the session and NOTHING else: not over a stored key, and not into an empty
/// slot either, where it would leave the profile pointed at an endpoint its plan
/// does not cover.
#[test]
fn a_console_login_stores_the_session_and_leaves_the_api_key_alone() {
    let _home = HomeSandbox::new();
    let base = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";
    let session = || crate::profile::ConsoleCredential {
        token: "3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };

    // A profile already holding its plan key keeps it byte for byte.
    let with_key = Profile::new(
        "qwen-keyed".to_string(),
        Some(base.to_string()),
        Some("sk-sp-the-plan-key".to_string()),
    );
    crate::profile::save_profile(&with_key).expect("save the account");
    let mut config = inactive_config(with_key);
    store_console_login(
        &mut config,
        &crate::profile::ProfileName::from("qwen-keyed"),
        &crate::testutil::profile_id("qwen-keyed"),
        session(),
    )
    .expect("store_console_login");
    let loaded = crate::profile::load_profile(&crate::profile::ProfileName::from("qwen-keyed"))
        .expect("load_profile");
    assert_eq!(
        loaded.api_key.as_deref(),
        Some("sk-sp-the-plan-key"),
        "the plan key survives a console login",
    );
    assert_eq!(
        loaded.base_url.as_deref(),
        Some(base),
        "and so does the endpoint"
    );
    assert_eq!(
        loaded.console.expect("the session landed").token,
        "3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071"
    );

    // An EMPTY slot is not an invitation: the callback's key belongs to another
    // product, so filling it would point this profile at the wrong endpoint.
    let no_key = Profile::new("qwen-bare".to_string(), Some(base.to_string()), None);
    crate::profile::save_profile(&no_key).expect("save the account");
    let mut config = inactive_config(no_key);
    store_console_login(
        &mut config,
        &crate::profile::ProfileName::from("qwen-bare"),
        &crate::testutil::profile_id("qwen-bare"),
        session(),
    )
    .expect("store_console_login");
    let loaded = crate::profile::load_profile(&crate::profile::ProfileName::from("qwen-bare"))
        .expect("load_profile");
    assert_eq!(loaded.api_key, None, "no key is written into an empty slot");
    assert!(loaded.console.is_some(), "the session still landed");
}

/// The endpoint edit drops the third-party DISK cache with the in-memory
/// stats: `bootstrap_third_party` reseeds a leftover cache `Fresh` on the
/// restart/boot paths, and the usage-store mirror drives the auto-switch
/// walk off the reseed. A live process's in-memory mirror entry survives
/// until the profile's next fetch — the boundary the src comment names.
#[test]
fn an_endpoint_edit_drops_the_third_party_disk_cache() {
    let _home = HomeSandbox::new();
    let stats = || crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    let cache = |name: &str| {
        crate::profile_cache::load_profile_cache::<crate::providers::ThirdPartyStats>(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        )
    };

    // A provider change drops it.
    let p = Profile::new(
        "cache-moved".to_string(),
        Some("https://api.minimax.io/anthropic".to_string()),
        Some("sk-cp-k".to_string()),
    );
    crate::profile::save_profile(&p).expect("save the profile");
    crate::testutil::register_names(&["cache-moved", "cache-rotated"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cache-moved"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &stats(),
    );
    assert!(
        cache("cache-moved").is_some(),
        "the fixture wrote the old provider's cache"
    );
    let mut config = inactive_config(p);
    edit_profile_endpoint(
        &mut config,
        &crate::profile::ProfileName::from("cache-moved"),
        |base_url, api_key| {
            *base_url = Some("https://api.z.ai/api/anthropic".to_string());
            *api_key = Some("zai-key".to_string());
        },
    )
    .expect("edit_profile_endpoint");
    assert!(
        cache("cache-moved").is_none(),
        "the old provider's cache does not survive the move"
    );

    // …and so does a rotated key on the SAME provider — the stats were
    // fetched under a credential just replaced.
    let p = Profile::new(
        "cache-rotated".to_string(),
        Some("https://api.minimax.io/anthropic".to_string()),
        Some("sk-cp-k".to_string()),
    );
    crate::profile::save_profile(&p).expect("save the profile");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cache-rotated"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &stats(),
    );
    let mut config = inactive_config(p);
    edit_profile_endpoint(
        &mut config,
        &crate::profile::ProfileName::from("cache-rotated"),
        |base_url, api_key| {
            *base_url = Some("https://api.minimax.io/anthropic".to_string());
            *api_key = Some("sk-cp-rotated".to_string());
        },
    )
    .expect("edit_profile_endpoint");
    assert!(
        cache("cache-rotated").is_none(),
        "a rotated key drops the stats fetched under the old one"
    );

    // The preset-apply path moves the endpoint without touching the key, and
    // its own comment claims it re-derives the provider "exactly like
    // `edit_profile_endpoint`" — the cache drop has to hold there too.
    let p = Profile::new(
        "cache-preset".to_string(),
        Some("https://api.minimax.io/anthropic".to_string()),
        Some("sk-cp-k".to_string()),
    );
    crate::profile::save_profile(&p).expect("save the profile");
    crate::testutil::register_names(&["cache-preset"]);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cache-preset"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &stats(),
    );
    assert!(
        cache("cache-preset").is_some(),
        "the fixture wrote the old provider's cache"
    );
    let mut config = inactive_config(p);
    edit_profile_preset(
        &mut config,
        &crate::profile::ProfileName::from("cache-preset"),
        |url, models, _| {
            *url = Some("https://api.z.ai/api/anthropic".to_string());
            *models = crate::profile::ModelSettings::default();
            Ok(())
        },
    )
    .expect("edit_profile_preset");
    assert!(
        cache("cache-preset").is_none(),
        "a preset that moves the endpoint drops the old provider's cache"
    );
}

/// `main.rs`'s reauth contract is that the snapshot clears the old type's
/// leftovers. The console session is a FOURTH credential, and it is meaningless
/// off Alibaba: left behind, an endpoint move parks a live Model Studio session
/// on a profile that no longer talks to Model Studio, where it survives every
/// later reload.
#[test]
fn moving_the_endpoint_off_alibaba_clears_the_console_session() {
    let _home = HomeSandbox::new();
    let alibaba = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";
    let session = || crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };

    // edit_profile_endpoint: Alibaba → z.ai.
    let mut p = Profile::new(
        "moved".to_string(),
        Some(alibaba.to_string()),
        Some("sk-sp-k".to_string()),
    );
    p.console = Some(session());
    let mut config = inactive_config(p);
    crate::testutil::persist_profiles(&config.profiles);
    edit_profile_endpoint(
        &mut config,
        &crate::profile::ProfileName::from("moved"),
        |base_url, api_key| {
            *base_url = Some("https://api.z.ai/api/anthropic".to_string());
            *api_key = Some("zai-key".to_string());
        },
    )
    .expect("edit_profile_endpoint");
    assert!(
        crate::profile::load_profile(&crate::profile::ProfileName::from("moved"))
            .expect("load_profile")
            .console
            .is_none(),
        "the console session does not survive the endpoint moving off Alibaba",
    );

    // …and it DOES survive an edit that stays on Alibaba (a rotated api key).
    let mut p = Profile::new(
        "stayed".to_string(),
        Some(alibaba.to_string()),
        Some("sk-sp-k".to_string()),
    );
    p.console = Some(session());
    let mut config = inactive_config(p);
    crate::testutil::persist_profiles(&config.profiles);
    edit_profile_endpoint(
        &mut config,
        &crate::profile::ProfileName::from("stayed"),
        |base_url, api_key| {
            *base_url = Some(alibaba.to_string());
            *api_key = Some("sk-sp-rotated".to_string());
        },
    )
    .expect("edit_profile_endpoint");
    assert!(
        crate::profile::load_profile(&crate::profile::ProfileName::from("stayed"))
            .expect("load_profile")
            .console
            .is_some(),
        "a same-provider edit keeps the session the operator just captured",
    );

    // overwrite_captured_profile: the reauth path, Alibaba → an api-mode login
    // that moves the endpoint off Alibaba. "Preserve key on reauth" (owner,
    // 2026-08-30) keeps the endpoint a browser snapshot omits — and with it the
    // session — so the clearing this leg pins is the SNAPSHOT-side move: the
    // endpoint the reauth replaces off Alibaba takes the session with it.
    let mut p = Profile::new(
        "reauthed".to_string(),
        Some(alibaba.to_string()),
        Some("sk-sp-k".to_string()),
    );
    p.console = Some(session());
    crate::profile::save_profile(&p).expect("save the account");
    let mut config = inactive_config(p);
    overwrite_captured_profile(
        &mut config,
        &crate::profile::ProfileName::from("reauthed"),
        &crate::testutil::profile_id("reauthed"),
        CaptureSnapshot {
            credentials: None,
            base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            api_key: Some("zai-key".to_string()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("overwrite_captured_profile");
    assert!(
        crate::profile::load_profile(&crate::profile::ProfileName::from("reauthed"))
            .expect("load_profile")
            .console
            .is_none(),
        "a reauth that moves the endpoint off Alibaba clears the session with it",
    );
}

/// A failed endpoint save restores the in-memory profile to exactly its
/// pre-call value: the save mutates the profile first, so without the restore
/// the TUI's roster would hold the new endpoint/key while disk kept the old,
/// and the next write would persist the change the error said did not happen.
#[cfg(unix)]
#[test]
fn a_failed_endpoint_save_restores_the_in_memory_profile() {
    use std::os::unix::fs::PermissionsExt;
    let _home = HomeSandbox::new();
    let mut p = Profile::new(
        "alice".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("old-key".to_string()),
    );
    p.console = Some(crate::profile::ConsoleCredential {
        token: "3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    crate::profile::save_profile(&p).expect("save the profile");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("alice"))
        .expect("profile dir");
    let mut config = inactive_config(p);
    let before = config
        .find(&crate::profile::ProfileName::from("alice"))
        .expect("alice in the roster")
        .clone();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
        .expect("chmod the profile dir read-only");
    let err = edit_profile_endpoint(
        &mut config,
        &crate::profile::ProfileName::from("alice"),
        |base_url, api_key| {
            *base_url = Some("http://127.0.0.1:3001".to_string());
            *api_key = Some("new-key".to_string());
        },
    )
    .expect_err("the save must fail");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore the profile dir");
    let after = config
        .find(&crate::profile::ProfileName::from("alice"))
        .expect("alice still in the roster")
        .clone();
    assert_eq!(
        format!("{after:?}"),
        format!("{before:?}"),
        "the failed save restores the in-memory profile to exactly its pre-call value: {err:#}"
    );
}

/// A preset carrying a base URL, applied to an OAuth account with no key, saves
/// the URL unused: memory and the live settings hide it as a load would.
#[test]
fn a_url_preset_on_an_oauth_account_stays_out_of_memory_and_settings() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the OAuth profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);
    config.state.active_profile = Some("acct".into());
    crate::profile::save_app_state(&config.state).expect("persist the active marker");

    edit_profile_preset(&mut config, &name, |url, models, _| {
        *url = Some("https://y.example".to_string());
        *models = ModelSettings::default();
        Ok(())
    })
    .expect("the preset apply saves");

    let loaded = crate::profile::load_profile(&name).expect("load the profile");
    assert_eq!(
        loaded.base_url, None,
        "a load hides a keyless URL behind the login"
    );
    assert_eq!(
        config.find(&name).expect("acct in the roster").base_url,
        None,
        "memory derives the URL the way the load does"
    );
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        !live.contains(&"ANTHROPIC_BASE_URL".to_string()),
        "the live settings carry no base URL beside the OAuth login: {live:?}"
    );
}

/// A preset that moves an account off Alibaba drops its Model Studio console
/// session, in memory and on disk, as an endpoint edit off Alibaba does.
#[test]
fn a_preset_off_alibaba_drops_the_console_session() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("qwen");
    let mut p = Profile::new(
        "qwen".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        Some("sk-sp-key".to_string()),
    );
    p.set_console(Some(crate::profile::ConsoleCredential {
        token: "3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    }));
    save_profile(&p).expect("save the Alibaba profile");
    crate::testutil::register_names(&["qwen"]);
    let mut config = inactive_config(p);

    edit_profile_preset(&mut config, &name, |url, models, _| {
        *url = Some("https://api.deepseek.com/anthropic".to_string());
        *models = ModelSettings::default();
        Ok(())
    })
    .expect("the preset apply saves");

    assert!(
        config
            .find(&name)
            .expect("qwen in the roster")
            .console
            .is_none(),
        "memory drops the console session off Alibaba"
    );
    let loaded = crate::profile::load_profile(&name).expect("load the profile");
    assert!(
        loaded.console.is_none(),
        "disk drops the console session off Alibaba"
    );
}

/// Duplicating an OAuth account whose saved base URL is unused copies the URL it
/// routes to (none): the copy holds no login, so carrying the saved URL would
/// make it an endpoint account with no key.
#[test]
fn a_duplicate_of_an_unused_url_account_carries_no_url() {
    let _home = HomeSandbox::new();
    let mut p = Profile::new("src".to_string(), None, None);
    p.credentials = Some(oauth_pair("access-A"));
    p.replace_base_url(Some("https://y.example".to_string()));
    p.rederive_base_url();
    save_profile(&p).expect("save the source");
    crate::testutil::register_names(&["src"]);
    let mut config = inactive_config(p);

    duplicate_profile(&mut config, &ProfileName::from("src"), "dup".to_string())
        .expect("duplicate");

    let dup = ProfileName::from("dup");
    let in_memory = config.find(&dup).expect("dup in the roster");
    assert_eq!(in_memory.base_url, None, "the copy routes nowhere new");
    assert_eq!(in_memory.saved_base_url(), None, "the copy saves no URL");
    let loaded = crate::profile::load_profile(&dup).expect("load the copy");
    assert_eq!(
        loaded.saved_base_url(),
        None,
        "disk holds no URL for the copy"
    );
}

/// A base URL committed with no key on an OAuth account is saved but unused:
/// the next load hides it behind the login, so memory hides it too. Left live
/// in memory, the active-profile settings write would put the host in
/// `ANTHROPIC_BASE_URL` beside the OAuth login, and Claude Code would send the
/// account's OAuth bearer to it.
#[test]
fn a_keyless_url_on_an_oauth_account_stays_out_of_memory_and_settings() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the OAuth profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);
    config.state.active_profile = Some("acct".into());
    crate::profile::save_app_state(&config.state).expect("persist the active marker");

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://y.example".to_string());
        *key = None;
    })
    .expect("the endpoint edit saves");

    let on_disk = std::fs::read_to_string(
        crate::profile::profile_dir(&name)
            .expect("profile dir")
            .join("config.toml"),
    )
    .expect("read config.toml");
    assert!(
        on_disk.contains("base_url = \"https://y.example\""),
        "the typed URL is saved"
    );
    let loaded = crate::profile::load_profile(&name).expect("load the profile");
    assert_eq!(
        loaded.base_url, None,
        "a load hides a keyless URL behind the login"
    );
    assert_eq!(
        config.find(&name).expect("acct in the roster").base_url,
        None,
        "memory derives the URL the way the load does"
    );
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        !live.contains(&"ANTHROPIC_BASE_URL".to_string()),
        "the live settings carry no base URL beside the OAuth login: {live:?}"
    );
}

/// A failed env save restores the in-memory profile to exactly its pre-call
/// value, as a failed endpoint save does: the env edit re-derives the URL, so a
/// kept edit would route an unsaved inference token to a URL the disk hides.
#[cfg(unix)]
#[test]
fn a_failed_env_save_restores_the_in_memory_profile() {
    use std::os::unix::fs::PermissionsExt;
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut p = Profile::new(
        "acct".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        None,
    );
    p.credentials = Some(oauth_pair("access-A"));
    crate::profile::save_profile(&p).expect("save the profile");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    let mut config = inactive_config(crate::profile::load_profile(&name).expect("load"));
    let before = config.find(&name).expect("acct in the roster").clone();
    let mut env = BTreeMap::new();
    env.insert(
        "ANTHROPIC_AUTH_TOKEN".to_string(),
        "tok-unsaved".to_string(),
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
        .expect("chmod the profile dir read-only");
    let err = edit_profile_env(&mut config, &name, |e| *e = env).expect_err("the save must fail");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore the profile dir");
    let after = config
        .find(&name)
        .expect("acct still in the roster")
        .clone();
    assert_eq!(
        format!("{after:?}"),
        format!("{before:?}"),
        "the failed save restores the in-memory profile to exactly its pre-call value: {err:#}"
    );
}

/// Committing an EMPTY base-url row on an unused saved URL clears it on disk:
/// the row states the user's value outright, so emptying a saved-but-unused URL
/// is not a no-op that leaves the typed value in place.
#[test]
fn clearing_an_unused_url_removes_it_from_disk() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the OAuth profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://y.example".to_string());
        *key = None;
    })
    .expect("the keyless endpoint edit saves");
    assert_eq!(
        config
            .find(&name)
            .expect("acct in the roster")
            .saved_base_url()
            .as_deref(),
        Some("https://y.example"),
        "the keyless commit saves the typed URL"
    );

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = None;
        *key = None;
    })
    .expect("the clear saves");

    let p = config.find(&name).expect("acct in the roster");
    assert_eq!(
        p.saved_base_url(),
        None,
        "the cleared row drops the saved URL"
    );
    assert_eq!(p.base_url, None, "routing stays on the login");
    let on_disk = std::fs::read_to_string(
        crate::profile::profile_dir(&name)
            .expect("profile dir")
            .join("config.toml"),
    )
    .expect("read config.toml");
    assert!(
        !on_disk.lines().any(|l| l.starts_with("base_url")),
        "no base_url line survives on disk:\n{on_disk}"
    );
}

/// A preset apply whose save fails restores the in-memory profile: the next
/// unrelated save must not persist an endpoint the error said did not land.
#[cfg(unix)]
#[test]
fn a_failed_preset_save_restores_the_in_memory_profile() {
    use std::os::unix::fs::PermissionsExt;
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let p = Profile::new(
        "acct".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("sk-key".to_string()),
    );
    crate::profile::save_profile(&p).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    let mut config = inactive_config(crate::profile::load_profile(&name).expect("load"));
    let before = config.find(&name).expect("acct in the roster").clone();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
        .expect("chmod the profile dir read-only");
    let err = edit_profile_preset(&mut config, &name, |url, models, _| {
        *url = Some("https://api.example.com".to_string());
        *models = ModelSettings::default();
        Ok(())
    })
    .expect_err("the save must fail");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore the profile dir");
    let after = config
        .find(&name)
        .expect("acct still in the roster")
        .clone();
    assert_eq!(
        format!("{after:?}"),
        format!("{before:?}"),
        "the failed save restores the in-memory profile to exactly its pre-call value: {err:#}"
    );
}

/// A torn store counts as a login for an env edit's re-derive, as at load: a
/// keyless saved URL stays out of memory and the live settings.
#[test]
fn an_env_edit_beside_a_torn_store_keeps_a_keyless_url_hidden() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("torn");
    save_profile(&Profile::new(
        "torn".to_string(),
        Some("https://y.example".to_string()),
        None,
    ))
    .expect("save");
    crate::testutil::register_names(&["torn"]);
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    std::fs::write(store, "{").expect("tear the store");
    let mut config = crate::profile::load_config().expect("load");
    config.state.active_profile = Some("torn".into());
    crate::profile::save_app_state(&config.state).expect("persist the active marker");
    assert_eq!(config.find(&name).expect("torn").base_url, None);
    edit_profile_env(&mut config, &name, |env| {
        env.insert("FOO".to_string(), "bar".to_string());
    })
    .expect("the env edit saves");
    assert_eq!(config.find(&name).expect("torn").base_url, None);
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        !live.contains(&"ANTHROPIC_BASE_URL".to_string()),
        "the live settings carry no base URL beside the torn store: {live:?}"
    );
}

/// An edit that moves only the key hands the closure the URL saved on disk,
/// never the in-memory one: a key typed beside an OAuth login's unused saved
/// URL keeps that URL and makes it live.
#[test]
fn a_key_only_edit_beside_an_unused_saved_url_keeps_it_and_goes_live() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the OAuth profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://y.example".to_string());
        *key = None;
    })
    .expect("the keyless endpoint edit saves");

    let mut seen = None;
    edit_profile_endpoint(&mut config, &name, |url, key| {
        seen = url.clone();
        *key = Some("sk-1".to_string());
    })
    .expect("the key-only edit saves");

    assert_eq!(seen.as_deref(), Some("https://y.example"), "the saved URL");
    let after = load_profile(&name).expect("reload");
    assert_eq!(after.saved_base_url().as_deref(), Some("https://y.example"));
    assert_eq!(after.api_key.as_deref(), Some("sk-1"));
    assert_eq!(after.base_url.as_deref(), Some("https://y.example"));
}

/// A preset that carries no base URL, applied with "keep", keeps the account's
/// unused saved URL.
#[test]
fn a_models_only_preset_keeps_an_unused_saved_url() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("mp");
    let mut p = Profile::new("mp".to_string(), None, None);
    p.credentials = Some(oauth_pair("ref"));
    p.replace_base_url(Some("https://y.example".to_string()));
    p.rederive_base_url();
    assert_eq!(p.base_url, None, "the url hides behind the login");
    save_profile(&p).expect("save the account");
    crate::testutil::register_names(&["mp"]);
    let mut config = crate::profile::load_config().expect("load");
    let preset = crate::presets::Preset {
        name: "models-only".to_string(),
        base_url: None,
        models: crate::profile::ModelSettings {
            default: Some("m1".to_string()),
            ..Default::default()
        },
        builtin: false,
    };
    edit_profile_preset(&mut config, &name, |url, models, _| {
        (*url, *models) = preset.applied_clearing(url, models, &[]);
        Ok(())
    })
    .expect("the preset apply saves");
    let disk = load_profile(&name).expect("reload");
    assert_eq!(
        disk.saved_base_url().as_deref(),
        Some("https://y.example"),
        "keep keeps the saved url"
    );
    assert_eq!(disk.models.default.as_deref(), Some("m1"));
}

/// An api-key log-out keeps a base URL a peer saved after the caller's read.
#[test]
fn an_api_key_log_out_keeps_a_peer_base_url_edit() {
    let _home = HomeSandbox::new();
    let acct = ProfileName::from("acct");
    save_profile(&Profile::new(
        "acct".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fake-key".to_string()),
    ))
    .expect("save acct");
    crate::testutil::register_names(&["acct"]);
    let mut stale = crate::profile::load_config().expect("stale read");
    let mut peer = crate::profile::load_config().expect("peer read");
    edit_profile_endpoint(&mut peer, &acct, |url, _key| {
        *url = Some("https://api.example.com".to_string());
    })
    .expect("peer edit");
    clear_profile_api_key(&mut stale, &acct).expect("log out");
    let after = load_profile(&acct).expect("reload");
    assert_eq!(
        after.saved_base_url().as_deref(),
        Some("https://api.example.com"),
        "the peer's base-url edit is kept, not rewound"
    );
    assert_eq!(after.api_key, None);
}

/// Adding a key beside a previously unused URL makes memory live and the
/// active-profile settings carry the URL — the complement of the keyless case,
/// so the unconditional re-derive cannot strand a now-usable URL.
#[test]
fn adding_a_key_beside_an_unused_url_goes_live() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the OAuth profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);
    config.state.active_profile = Some("acct".into());
    crate::profile::save_app_state(&config.state).expect("persist the active marker");

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://y.example".to_string());
        *key = None;
    })
    .expect("the keyless endpoint edit saves");
    assert_eq!(
        config.find(&name).expect("acct in the roster").base_url,
        None,
        "the keyless URL stays hidden in memory"
    );

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://y.example".to_string());
        *key = Some("sk-1".to_string());
    })
    .expect("the keyed endpoint edit saves");

    assert_eq!(
        config
            .find(&name)
            .expect("acct in the roster")
            .base_url
            .as_deref(),
        Some("https://y.example"),
        "adding a key makes the saved URL live in memory"
    );
    assert_eq!(
        config
            .find(&name)
            .expect("acct in the roster")
            .api_key
            .as_deref(),
        Some("sk-1"),
        "the key lands beside the URL"
    );
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        live.contains(&"ANTHROPIC_BASE_URL".to_string()),
        "the live settings carry the URL once the key lands: {live:?}"
    );
}

/// The shunt mint shape — a gateway URL with a freshly minted client token —
/// keeps both halves live; the unconditional re-derive must not change it.
#[test]
fn the_shunt_mint_shape_stays_live() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = Profile::new("acct".to_string(), None, None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    let mut config = inactive_config(profile);

    edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("http://127.0.0.1:9101".to_string());
        *key = Some("minted-token".to_string());
    })
    .expect("the mint edit saves");

    let p = config.find(&name).expect("acct in the roster");
    assert_eq!(
        p.base_url.as_deref(),
        Some("http://127.0.0.1:9101"),
        "the mint keeps the gateway URL live"
    );
    assert_eq!(
        p.api_key.as_deref(),
        Some("minted-token"),
        "the mint keeps the client token"
    );
    assert_eq!(
        p.saved_base_url().as_deref(),
        Some("http://127.0.0.1:9101"),
        "the mint shape's saved URL equals its live URL"
    );
}

/// A failed endpoint save leaves the profile's IDENTITY on disk unchanged —
/// the in-memory profile is restored to its snapshot, so the next write cannot
/// persist a change the error said did not happen. `FailProfileConfigSave`
/// fails the write after the fresh read, so `forget_disk` has run. The
/// balance-marker cache IS dropped (`forget_disk` runs before the identity
/// write), but the durable dead-key verdict of the still-stored key survives:
/// it is fingerprint-bound, so the old key keeps its verdict while its fetch
/// stays suppressed.
#[test]
fn a_failed_endpoint_save_leaves_the_identity_unchanged() {
    let _home = HomeSandbox::new();
    let p = Profile::new(
        "alice".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("old-key".to_string()),
    );
    crate::profile::save_profile(&p).expect("save the profile");
    crate::testutil::register_names(&["alice"]);
    let name = crate::profile::ProfileName::from("alice");
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]),
    );
    crate::profile_cache::write_auth_expired(&name, 12345);
    let cache = crate::profile_cache::profile_cache_path(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("cache path");
    let verdict = crate::profile_cache::profile_cache_path(
        &name,
        crate::profile_cache::THIRD_PARTY_AUTH_FILE,
    )
    .expect("verdict path");
    assert!(cache.exists(), "the fixture wrote the cache file");
    assert!(verdict.exists(), "the fixture wrote the dead-key verdict");
    let mut config = inactive_config(p);
    let _fail = crate::profile::FailProfileConfigSave::new(&_home);
    let err = edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("http://127.0.0.1:3001".to_string());
        *api_key = Some("new-key".to_string());
    })
    .expect_err("the save must fail");
    let restored = config.find(&name).expect("the profile is still present");
    assert_eq!(
        restored.base_url.as_deref(),
        Some("https://api.deepseek.com"),
        "the failed save restores the in-memory identity: {err:#}"
    );
    assert_eq!(
        restored.api_key.as_deref(),
        Some("old-key"),
        "the failed save restores the in-memory key: {err:#}"
    );
    assert!(
        !cache.exists(),
        "forget_disk drops the cache before the failed save"
    );
    assert!(
        verdict.exists(),
        "the failed save keeps the still-stored key's dead-key verdict"
    );
}

// ── codex login capture (`clauth login <name> --codex`) ────────────────────

fn write_operator_codex(home: &HomeSandbox, auth: Option<&str>, config: Option<&str>) {
    let operator = home.home().join(".codex");
    std::fs::create_dir_all(&operator).expect("mkdir .codex");
    if let Some(body) = auth {
        std::fs::write(operator.join("auth.json"), body).expect("write operator auth");
    }
    if let Some(body) = config {
        std::fs::write(operator.join("config.toml"), body).expect("write operator config");
    }
}

// Deliberately NON-canonical JSON (spacing, key order, a unicode escape, keys
// clauth never wrote): the capture re-stamps `last_refresh` and must carry
// every other key and value across, which the parsed-map pin catches.
const OPERATOR_AUTH: &str = r#"{ "tokens": {"id_token": "id.x", "access_token": "at.x", "refresh_token": "rt.x", "account_id": "acc"},
  "auth_mode": "chatgpt",  "last_refresh": "2026-08-13T00:00:00Z", "note": "\u0063odex", "from_the_future": 1 }"#;

/// `body` as the capture at `now` lands it: every key and value codex wrote,
/// `last_refresh` re-stamped to the capture time.
fn captured_at(body: &str, now: &str) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(body).expect("operator auth parses");
    v["last_refresh"] = serde_json::json!(now);
    v
}

fn parsed(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).expect("read")).expect("parses")
}

/// The capture ADOPTS: the chain into the store (every key codex wrote,
/// unknown ones included, 0600) with `last_refresh` re-stamped to the capture
/// time — a capture is a chain event, and the stamp is what the store
/// convergence reads first — the belt seeded from those same bytes, and the
/// operator slot becomes a symlink to the store: one physical file, decision
/// 8's own mechanism, never a second carrier.
#[test]
fn codex_capture_adopts_the_operator_slot() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    let operator_auth = home.home().join(".codex").join("auth.json");

    codex_login_capture_at(
        "cx",
        "2026-09-16T12:00:00+00:00",
        crate::actions::CodexLandMode::CreateOrReauth,
    )
    .expect("capture");

    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert!(state.holds("cx"));
    let stored = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join("auth.json");
    assert_eq!(
        parsed(&stored),
        captured_at(OPERATOR_AUTH, "2026-09-16T12:00:00+00:00"),
        "every key moves, unknown ones included; last_refresh is the capture time"
    );
    assert_eq!(
        std::fs::read(stored.with_file_name("auth.lkg.json")).expect("belt"),
        std::fs::read(&stored).expect("store"),
        "the belt is seeded from the re-stamped bytes, never the operator's"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&stored)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "the writer lands auth.json at 0600 from birth, never waiting on a later sweep"
        );
    }
    assert_eq!(
        std::fs::read_to_string(
            profile_dir(&crate::profile::ProfileName::from("cx"))
                .expect("dir")
                .join("config.toml")
        )
        .expect("read marker"),
        "harness = \"codex\"\n"
    );
    assert!(
        operator_auth
            .symlink_metadata()
            .expect("operator slot")
            .file_type()
            .is_symlink(),
        "the operator slot follows the store now — one carrier"
    );
    assert_eq!(
        std::fs::read_link(&operator_auth).expect("read link"),
        stored
    );

    // An adopted slot has nothing left to capture — under any casing.
    codex_login_capture("CX").expect("an adopted slot is a clean no-op");
    let state = crate::codex_profiles::CodexState::load().expect("load");
    assert_eq!(
        state.profiles(),
        ["cx"],
        "no second roster entry, no case twin"
    );
}

/// A shell with no `CODEX_HOME` that still carries the operator's home: the
/// capture reads that home, the same one the switch and the delete read there;
/// the session-home refusal stays for a shell that still holds a session
/// `CODEX_HOME`.
#[test]
fn the_capture_reads_the_carried_operator_home() {
    let home = HomeSandbox::new();
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    std::fs::write(custom.join("auth.json"), OPERATOR_AUTH).expect("operator login");
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", None),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );

    codex_login_capture("cx").expect("the carried home is the operator's");

    let stored = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join("auth.json");
    assert_eq!(
        std::fs::read_link(custom.join("auth.json")).expect("adopted"),
        stored,
        "the carried home's slot is the one the capture adopted"
    );
    assert_eq!(
        parsed(&stored)["tokens"]["refresh_token"],
        "rt.x",
        "the chain read is the carried home's"
    );
}

/// The session-home refusal is the capture's own, not the shared resolver's
/// silent filter: a shell that still holds the session `CODEX_HOME` with no
/// carried home refuses by name instead of capturing whatever the resolver
/// falls back to.
#[test]
fn the_capture_refuses_a_session_codex_home_with_no_carried_home() {
    let home = HomeSandbox::new();
    let session = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    assert!(crate::runtime::is_codex_home_path(&session));
    std::fs::create_dir_all(&session).expect("mkdir session home");
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", None),
        ],
    );

    let err = codex_login_capture("cx").expect_err("a session home refuses the capture");

    assert_eq!(
        err.to_string(),
        "CODEX_HOME points into a clauth codex session home. Run the capture from a shell \
         outside `clauth start`, where ~/.codex (or your own CODEX_HOME) holds the operator's \
         login"
    );
}

/// A REAL re-auth: the operator logged in fresh (a regular file again), and
/// the re-capture replaces the profile's chain in place — unless a live
/// session still holds the old one, which refuses by name.
#[test]
fn codex_recapture_replaces_the_chain_unless_a_session_holds_it() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("first capture");

    // A fresh `codex login` overwrote the slot with a new chain (codex writes
    // in place THROUGH a symlink — here the operator re-logged after removing
    // the link, the worst case).
    let operator_auth = home.home().join(".codex").join("auth.json");
    std::fs::remove_file(&operator_auth).expect("drop link");
    let fresh = OPERATOR_AUTH.replace("rt.x", "rt.fresh");
    std::fs::write(&operator_auth, &fresh).expect("write fresh login");

    // A live session on the profile blocks the replacement.
    let sessions = home.home().join(".clauth/profiles/cx/sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("99999")).expect("open pid");
    pid.lock().expect("lock pid");
    let err = codex_login_capture("cx").expect_err("a live session blocks");
    assert!(err.to_string().contains("Close it first"), "{err}");
    drop(pid);
    std::fs::remove_dir_all(&sessions).expect("clear sessions");

    codex_login_capture_at(
        "cx",
        "2026-09-16T13:00:00+00:00",
        crate::actions::CodexLandMode::CreateOrReauth,
    )
    .expect("re-capture");
    assert_eq!(
        parsed(
            &profile_dir(&crate::profile::ProfileName::from("cx"))
                .expect("dir")
                .join("auth.json")
        ),
        captured_at(&fresh, "2026-09-16T13:00:00+00:00"),
        "the profile chain is replaced — that is what re-auth means"
    );
}

/// A slot already adopted by ANOTHER profile refuses by name: one chain, one
/// profile.
#[test]
fn codex_capture_refuses_a_slot_another_profile_adopted() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("first").expect("capture");

    let err = codex_login_capture("second").expect_err("the chain belongs to 'first'");
    assert!(
        err.to_string()
            .contains("already captured as codex profile 'first'"),
        "{err}"
    );
    assert!(
        !crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("second")
    );
    // The refusal must not prescribe the one command that destroys 'first'.
    // codex's login opens with logout_with_revoke, which loads the stored auth
    // THROUGH the adopted link and POSTs its refresh token to the revoke
    // endpoint — so "just run `codex login`" would kill 'first' server-side,
    // permanently, while looking like ordinary setup advice.
    let msg = err.to_string();
    assert!(
        msg.contains("revokes whatever it finds there"),
        "the refusal names the revoke hazard: {msg}"
    );
    assert!(
        msg.contains("Remove the link first"),
        "and prescribes detaching before minting: {msg}"
    );
}

/// Every refusal names its fix; nothing lands on the roster from any of
/// them. The store gate is an ALLOW-list: only the file default proceeds, so
/// `ephemeral` — and any mode a future codex invents — refuses instead of
/// snapshotting a stale leftover.
#[test]
fn codex_capture_refusals_name_the_fix() {
    let home = HomeSandbox::new();

    let err = codex_login_capture("cx").expect_err("no auth.json refuses");
    assert!(err.to_string().contains("Run `codex login` first"), "{err}");

    for mode in ["keyring", "auto", "ephemeral", "from-the-future"] {
        write_operator_codex(
            &home,
            Some(OPERATOR_AUTH),
            Some(&format!("cli_auth_credentials_store = \"{mode}\"\n")),
        );
        let err = codex_login_capture("cx").expect_err("a non-file store refuses");
        assert!(
            err.to_string().contains("cli_auth_credentials_store"),
            "{mode}: {err}"
        );
        assert!(err.to_string().contains(mode), "{mode} is named: {err}");
        assert!(err.to_string().contains("\"file\""), "{mode}: {err}");
    }

    write_operator_codex(
        &home,
        Some(r#"{"OPENAI_API_KEY":"sk-x"}"#),
        Some("cli_auth_credentials_store = \"file\"\n"),
    );
    let operator_auth = home.home().join(".codex").join("auth.json");
    let err = codex_login_capture("cx").expect_err("api-key-only refuses");
    assert_eq!(
        err.to_string(),
        format!(
            "{} holds no ChatGPT token chain (an API-key-only setup?). Only a \
             `codex login` chain can be captured",
            operator_auth.display()
        ),
        "the refusal is pinned whole, so a glyph or a `;` joint cannot ship silently"
    );

    assert!(
        !crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("cx"),
        "a refused capture creates nothing"
    );
}

/// The TUI's `+ new` create refuses a name the codex roster already holds,
/// both while the operator slot still follows that profile and once it holds
/// a fresh login of its own.
#[test]
fn a_create_only_capture_refuses_an_existing_codex_name() {
    let home = HomeSandbox::new();
    let operator = home.home().join(".codex");
    let _codex_home = crate::testutil::CodexHomeSandbox::new(&home, &operator);
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("first capture");
    let refusal = "codex profile 'cx' already exists. Create it under a new name";

    let operator_auth = operator.join("auth.json");
    assert_eq!(
        std::fs::read_link(&operator_auth).expect("the capture adopted the slot"),
        profile_dir(&crate::profile::ProfileName::from("cx"))
            .expect("dir")
            .join("auth.json"),
        "the first refusal runs while the slot still follows 'cx'"
    );
    let err = codex_login_capture_at("cx", "2026-10-25T00:00:00Z", CodexLandMode::CreateOnly)
        .err()
        .expect("the slot still follows 'cx'");
    assert_eq!(err.to_string(), refusal);

    std::fs::remove_file(&operator_auth).expect("drop link");
    std::fs::write(&operator_auth, OPERATOR_AUTH).expect("write a fresh login");
    let err = codex_login_capture_at("cx", "2026-10-25T00:00:00Z", CodexLandMode::CreateOnly)
        .err()
        .expect("the roster already holds 'cx'");
    assert_eq!(err.to_string(), refusal);
}

/// Cross-harness uniqueness holds at capture, checked under the lock.
#[test]
fn codex_capture_refuses_a_claude_held_name() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    save_app_state(&crate::profile::AppState {
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    let err = codex_login_capture("cl").expect_err("a claude-held name refuses");
    assert!(
        err.to_string().contains("claude"),
        "names the holder: {err}"
    );
}

/// A re-auth must be the SAME account: a different account_id refuses naming
/// both identities, while a corrupt existing store — the state re-capture
/// exists to repair — stays capturable.
#[test]
fn codex_recapture_refuses_a_different_account() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("first capture");

    let operator_auth = home.home().join(".codex").join("auth.json");
    std::fs::remove_file(&operator_auth).expect("drop link");
    let other = OPERATOR_AUTH.replace("\"acc\"", "\"acc-other\"");
    std::fs::write(&operator_auth, &other).expect("write other account");

    let err = codex_login_capture("cx").expect_err("identity swap refuses");
    assert_eq!(
        err.to_string(),
        "'cx' stores ChatGPT account acc, but this login is account acc-other. \
         Log into a new profile, or delete 'cx' first",
        "the refusal pins both identities and the fix, whole"
    );

    // A corrupt store is the state re-capture repairs — allowed through.
    std::fs::write(
        profile_dir(&crate::profile::ProfileName::from("cx"))
            .expect("dir")
            .join("auth.json"),
        b"{ half a wri",
    )
    .expect("corrupt store");
    codex_login_capture("cx").expect("a corrupt store re-captures");
}

/// Deleting an adopted profile detaches the operator slot the capture linked
/// onto its store — the link alone, before the dir goes — and reports it, so
/// the operator's bare codex is never left pointing at nothing in silence. A
/// slot linked to ANOTHER profile's store, or a regular file, survives
/// byte-identical; a refused delete touches nothing; and a `CODEX_HOME` inside
/// a clauth session home (a delete typed from a shell inside `clauth start`)
/// still finds the operator's real slot under the default `~/.codex`.
#[test]
fn delete_codex_detaches_only_the_slot_adopted_onto_it() {
    let home = HomeSandbox::new();
    let operator = home.home().join("operator-codex");
    std::fs::create_dir_all(&operator).expect("mkdir operator home");
    let cx_home = crate::testutil::CodexHomeSandbox::new(&home, &operator);
    let slot = operator.join("auth.json");
    std::fs::write(&slot, OPERATOR_AUTH).expect("operator login");
    codex_login_capture("cx1").expect("capture");
    let store = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join("auth.json");
    assert_eq!(std::fs::read_link(&slot).expect("adopted"), store);

    // A live session refuses BEFORE any of it: the slot survives the refusal.
    let pid = crate::testutil::arm_live_session(home.home(), "cx1");
    let err = delete_codex_profile("cx1", false, &rotation_guard("cx1"))
        .expect_err("a live session refuses");
    assert_eq!(err.to_string(), "'cx1' has a live session");
    assert_eq!(
        std::fs::read_link(&slot).expect("still adopted"),
        store,
        "a refused delete leaves the operator slot linked"
    );
    drop(pid);

    // The delete detaches the link and says which slot it was.
    let detach = delete_codex_profile("cx1", false, &rotation_guard("cx1")).expect("delete");
    assert_eq!(
        detach.slots,
        vec![crate::actions::DetachedOperatorSlot {
            slot: slot.clone(),
            under_operator_home: true,
        }]
    );
    assert!(
        slot.symlink_metadata().is_err(),
        "the dangling link is gone, not left for `codex login` to revoke through"
    );
    assert!(!store.exists());

    // A slot linked to ANOTHER profile's store survives byte-identical.
    std::fs::write(&slot, OPERATOR_AUTH).expect("fresh operator login");
    codex_login_capture_at(
        "cx2",
        "2026-09-16T12:00:00+00:00",
        crate::actions::CodexLandMode::CreateOrReauth,
    )
    .expect("capture into cx2");
    let other_store = profile_dir(&crate::profile::ProfileName::from("cx2"))
        .expect("dir")
        .join("auth.json");
    let other_bytes = std::fs::read(&other_store).expect("cx2's store");
    assert_eq!(
        parsed(&other_store),
        captured_at(OPERATOR_AUTH, "2026-09-16T12:00:00+00:00")
    );
    crate::codex_profiles::CodexState::update(|state| state.add_profile("cx3"))
        .expect("roster cx3");
    crate::testutil::write_codex_store("cx3", "{}");
    assert!(
        delete_codex_profile("cx3", false, &rotation_guard("cx3"))
            .expect("delete cx3")
            .slots
            .is_empty(),
        "another profile's store is not this delete's slot"
    );
    assert_eq!(
        std::fs::read_link(&slot).expect("cx2's link survives"),
        other_store
    );
    assert_eq!(
        std::fs::read(&slot).expect("through the link"),
        other_bytes,
        "the target is untouched too"
    );

    // A regular-file slot (the operator re-logged in on their own) survives.
    std::fs::remove_file(&slot).expect("drop link");
    std::fs::write(&slot, OPERATOR_AUTH).expect("regular file slot");
    assert!(
        delete_codex_profile("cx2", false, &rotation_guard("cx2"))
            .expect("delete cx2")
            .slots
            .is_empty(),
        "a regular file is the operator's own login, not a link this delete made"
    );
    assert!(
        !slot
            .symlink_metadata()
            .expect("slot")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read(&slot).expect("slot bytes"),
        OPERATOR_AUTH.as_bytes()
    );

    // `CODEX_HOME` inside a clauth session home: the shell is inside a codex
    // session, but the operator's real `~/.codex/auth.json` is still the link
    // the capture installed, and the delete detaches that one.
    drop(cx_home);
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx4").expect("capture into cx4");
    let default_slot = home.home().join(".codex").join("auth.json");
    let cx4_store = profile_dir(&crate::profile::ProfileName::from("cx4"))
        .expect("dir")
        .join("auth.json");
    assert_eq!(
        std::fs::read_link(&default_slot).expect("adopted"),
        cx4_store
    );
    let session_home = home.home().join(".clauth/profiles/cx4/codex-home-sessionx");
    std::fs::create_dir_all(&session_home).expect("mkdir session home");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&cx4_store, session_home.join("auth.json"))
            .expect("session link");
    }
    let _cx_session = crate::testutil::CodexHomeSandbox::new(&home, &session_home);
    let detach = delete_codex_profile("cx4", false, &rotation_guard("cx4")).expect("delete cx4");
    assert_eq!(
        detach
            .slots
            .iter()
            .map(|detached| detached.slot.clone())
            .collect::<Vec<_>>(),
        vec![default_slot.clone()],
        "a session home is not the operator's slot; the default home's link is"
    );
    assert!(
        default_slot.symlink_metadata().is_err(),
        "the operator's own slot is detached, not left dangling behind a session-home CODEX_HOME"
    );
    assert!(
        !crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("cx4")
    );
}

/// Dir before state, observed from the failure side with an adopted slot: the
/// detach precedes the removal and cannot be undone, so a removal that fails
/// after it says so — the retry finds no link and would never tell the
/// operator their codex has no login.
#[cfg(unix)]
#[test]
fn a_failed_codex_dir_removal_names_the_slot_it_detached() {
    use std::os::unix::fs::PermissionsExt;

    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("capture");
    let slot = home.home().join(".codex").join("auth.json");
    let dir = profile_dir(&crate::profile::ProfileName::from("cx")).expect("profile dir");
    assert_eq!(
        std::fs::read_link(&slot).expect("adopted"),
        dir.join("auth.json")
    );
    let profiles_root = dir.parent().expect("profiles root").to_path_buf();
    let rotation = rotation_guard("cx");
    std::fs::set_permissions(&profiles_root, std::fs::Permissions::from_mode(0o500))
        .expect("chmod profiles");

    let err = delete_codex_profile("cx", false, &rotation).expect_err("the dir removal must fail");
    std::fs::set_permissions(&profiles_root, std::fs::Permissions::from_mode(0o700))
        .expect("restore profiles");

    assert_eq!(
        err.to_string(),
        format!(
            "failed to remove profile directory for 'cx' after {} was detached from it, so your \
             own codex has no login now; run `codex login` to mint a fresh one",
            slot.display()
        )
    );
    assert!(
        slot.symlink_metadata().is_err(),
        "the detach happened and the message says so"
    );
    assert!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .holds("cx"),
        "a failed removal must leave the record for a retry"
    );
}

/// The two-slot arm of that failure: a slot under `~/.codex` and one under the
/// carried custom home both link this profile's store, and a removal that fails
/// after detaching both names both. Unix only: `UnwritableDir`'s Windows ACE
/// denies add-file/add-subdir, never the DELETE right `remove_dir_all` needs.
#[cfg(unix)]
#[test]
fn a_failed_codex_dir_removal_names_every_slot_it_detached() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    std::os::unix::fs::symlink(
        std::fs::read_link(&default_slot).expect("the cx1 link"),
        &custom_slot,
    )
    .expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );
    let profiles_root = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("profile dir")
        .parent()
        .expect("profiles root")
        .to_path_buf();
    let _unwritable = crate::testutil::UnwritableDir::new(&profiles_root);
    let rotation = rotation_guard("cx1");

    let err = delete_codex_profile("cx1", false, &rotation).expect_err("the dir removal must fail");

    assert_eq!(
        err.to_string(),
        format!(
            "failed to remove profile directory for 'cx1' after {} and {} were detached from \
             it, so your own codex has no login now; run `codex login` to mint a fresh one",
            custom_slot.display(),
            default_slot.display()
        )
    );
    assert!(custom_slot.symlink_metadata().is_err(), "the carried slot");
    assert!(default_slot.symlink_metadata().is_err(), "the default slot");
}

/// The same failure with the operator on a CUSTOM home: the one slot detached
/// is the default `~/.codex` one, and the operator's own codex does not read
/// it, so the message names the home that is unaffected instead of claiming a
/// logout.
#[cfg(unix)]
#[test]
fn a_failed_codex_dir_removal_leaves_the_carried_home_logged_in() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("capture");
    let slot = home.home().join(".codex").join("auth.json");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let session = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );
    let profiles_root = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("profile dir")
        .parent()
        .expect("profiles root")
        .to_path_buf();
    let _unwritable = crate::testutil::UnwritableDir::new(&profiles_root);
    let rotation = rotation_guard("cx");

    let err = delete_codex_profile("cx", false, &rotation).expect_err("the dir removal must fail");

    assert_eq!(
        err.to_string(),
        format!(
            "failed to remove profile directory for 'cx' after {} was detached from it; your own \
             codex reads {} and is unaffected",
            slot.display(),
            custom.display()
        )
    );
    assert!(
        slot.symlink_metadata().is_err(),
        "the detach happened and the message says which home it spared"
    );
}

/// A second detach that fails after the first one already ran names the first:
/// the operator's codex lost its login from that moment, and a retry finds no
/// link left that could tell them.
#[cfg(unix)]
#[test]
fn a_failed_second_detach_names_the_slot_already_gone() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    std::os::unix::fs::symlink(
        std::fs::read_link(&default_slot).expect("the cx1 link"),
        &custom_slot,
    )
    .expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );
    let default_home = default_slot.parent().expect("default home").to_path_buf();
    let _unwritable = crate::testutil::UnwritableDir::new(&default_home);
    let rotation = rotation_guard("cx1");

    let err =
        delete_codex_profile("cx1", false, &rotation).expect_err("the second detach must fail");

    assert_eq!(
        err.to_string(),
        format!(
            "failed to detach {} from 'cx1' after {} was detached from it, so your own codex has \
             no login now; run `codex login` to mint a fresh one",
            default_slot.display(),
            custom_slot.display()
        )
    );
    assert!(
        custom_slot.symlink_metadata().is_err(),
        "the operator home's slot is the one already gone"
    );
}

/// A delete from the operator's own shell says their codex is logged out now:
/// the one slot detached sits under the home their codex reads.
#[cfg(unix)]
#[test]
fn a_codex_delete_postscript_says_the_operators_own_home_has_no_login() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("capture");
    let slot = home.home().join(".codex").join("auth.json");
    let config = crate::profile::load_config().expect("config");

    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        crate::cmd_delete_codex(&config, "cx", true, false).expect("delete");
    }

    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!(
            "clauth: removed codex profile 'cx'.\nclauth: {} followed that profile's chain and is \
             detached now, so your own codex has no login; run `codex login` to mint a fresh one\n",
            slot.display()
        )
    );
}

/// The same delete from a session whose shell named a custom home: the slot
/// detached is the default home's, which the operator's codex does not read, so
/// the postscript names the home that is unaffected rather than a logout.
#[cfg(unix)]
#[test]
fn a_codex_delete_postscript_says_the_carried_operator_home_is_unaffected() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("capture");
    let slot = home.home().join(".codex").join("auth.json");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let session = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );
    let config = crate::profile::load_config().expect("config");

    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        crate::cmd_delete_codex(&config, "cx", true, false).expect("delete");
    }

    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!(
            "clauth: removed codex profile 'cx'.\nclauth: {} followed that profile's chain and is \
             detached now; your own codex reads {} and is unaffected\n",
            slot.display(),
            custom.display()
        )
    );
}

/// A delete that detaches BOTH the operator home's slot and the default
/// `~/.codex` one says the default went too: the `Unaffected` arm's promise
/// that the operator's login is intact would contradict the logout line just
/// before it, and that login is the one this same delete took away.
#[cfg(unix)]
#[test]
fn a_codex_delete_postscript_says_the_default_home_went_too() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    std::os::unix::fs::symlink(
        std::fs::read_link(&default_slot).expect("the cx1 link"),
        &custom_slot,
    )
    .expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );
    let config = crate::profile::load_config().expect("config");

    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        crate::cmd_delete_codex(&config, "cx1", true, false).expect("delete");
    }

    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!(
            "clauth: removed codex profile 'cx1'.\n\
             clauth: {} followed that profile's chain and is detached now, so your own codex has \
             no login; run `codex login` to mint a fresh one\n\
             clauth: {} followed that profile's chain and is detached now too\n",
            custom_slot.display(),
            default_slot.display()
        )
    );
}

/// The one reading every surface prints: the operator home's own slot logs the
/// operator out, the default `~/.codex` slot detached beside it says it went
/// too, and the default slot alone while the operator's codex reads another
/// home says that login is unaffected.
#[test]
fn the_codex_detach_postscript_names_what_each_slot_did() {
    let operator_home = std::path::PathBuf::from("/home/op/own");
    let default_home = std::path::PathBuf::from("/home/op/.codex");
    let operator_slot = operator_home.join("auth.json");
    let default_slot = default_home.join("auth.json");
    let slot = |slot: &std::path::PathBuf, under_operator_home: bool| {
        crate::actions::DetachedOperatorSlot {
            slot: slot.clone(),
            under_operator_home,
        }
    };

    let both = crate::actions::OperatorAuthDetach {
        operator_home: operator_home.clone(),
        slots: vec![slot(&operator_slot, true), slot(&default_slot, false)],
    };
    assert_eq!(
        crate::actions::codex_detach_postscript(&both),
        vec![
            (
                crate::actions::CodexDetachNotice::LoggedOut,
                format!(
                    "{} followed that profile's chain and is detached now, so your own codex \
                     has no login; run `codex login` to mint a fresh one",
                    operator_slot.display()
                ),
            ),
            (
                crate::actions::CodexDetachNotice::LoggedOutToo,
                format!(
                    "{} followed that profile's chain and is detached now too",
                    default_slot.display()
                ),
            ),
        ],
        "the slot the operator's codex reads is the logout; the one beside it went too"
    );

    let default_only = crate::actions::OperatorAuthDetach {
        operator_home: operator_home.clone(),
        slots: vec![slot(&default_slot, false)],
    };
    assert_eq!(
        crate::actions::codex_detach_postscript(&default_only),
        vec![(
            crate::actions::CodexDetachNotice::Unaffected,
            format!(
                "{} followed that profile's chain and is detached now; your own codex reads \
                 {} and is unaffected",
                default_slot.display(),
                operator_home.display()
            ),
        )],
        "the default slot alone leaves the home the operator's codex reads untouched"
    );
}

/// Both paths the postscript names come off the filesystem (`CODEX_HOME`, the
/// home dir), so a control or bidi character in either is spelled as its
/// escape where it enters the copy: the CLI line and the TUI toast print the
/// body as it stands, and a raw one could reorder or restyle it.
#[test]
fn the_codex_detach_postscript_escapes_both_paths_it_names() {
    let operator_home = std::path::PathBuf::from("/home/op/\u{202e}own");
    let operator_slot = operator_home.join("auth.json");
    let default_slot = std::path::PathBuf::from("/home/op/.co\u{1b}dex/auth.json");
    let slot = |slot: &std::path::PathBuf, under_operator_home: bool| {
        crate::actions::DetachedOperatorSlot {
            slot: slot.clone(),
            under_operator_home,
        }
    };
    let logged_out = crate::actions::OperatorAuthDetach {
        operator_home: operator_home.clone(),
        slots: vec![slot(&operator_slot, true)],
    };
    assert_eq!(
        crate::actions::codex_detach_postscript(&logged_out),
        vec![(
            crate::actions::CodexDetachNotice::LoggedOut,
            format!(
                "/home/op/\\u{{202e}}own{}auth.json followed that profile's chain and is detached \
                 now, so your own codex has no login; run `codex login` to mint a fresh one",
                std::path::MAIN_SEPARATOR
            ),
        )],
        "the detached slot's path is escaped"
    );
    let unaffected = crate::actions::OperatorAuthDetach {
        operator_home,
        slots: vec![slot(&default_slot, false)],
    };
    assert_eq!(
        crate::actions::codex_detach_postscript(&unaffected),
        vec![(
            crate::actions::CodexDetachNotice::Unaffected,
            "/home/op/.co\\u{1b}dex/auth.json followed that profile's chain and is detached now; \
             your own codex reads /home/op/\\u{202e}own and is unaffected"
                .to_string(),
        )],
        "the slot and the operator home are both escaped"
    );
}

/// The browser login's pre-flight refuses a cross-harness clash before ever
/// opening a browser — but an own-roster name is a RE-AUTH, so the pre-flight
/// must NOT refuse it (the earlier `.and(Err(e))` made every re-auth
/// unreachable). We can only drive the pre-flight without a real browser, so
/// this pins exactly that half.
#[test]
fn codex_browser_login_preflight_refuses_only_a_cross_harness_clash() {
    let _home = HomeSandbox::new();
    save_app_state(&crate::profile::AppState {
        profiles: vec!["cl".into()],
        ..Default::default()
    })
    .expect("save claude state");

    // A codex roster holding "cx" (a re-auth target).
    crate::testutil::write_codex_roster(&["cx"]);

    // A claude-held name refuses at the pre-flight (no browser).
    let err = codex_browser_preflight("cl").expect_err("cross-harness clash refuses");
    assert!(err.to_string().contains("claude"), "{err}");

    // An own-roster codex name is a RE-AUTH: the pre-flight must pass it (the
    // inverted `.and(Err)` the fleet caught refused every re-auth here).
    // It names the profile the landing re-auths.
    let (name, account) =
        codex_browser_preflight("cx").expect("an own-roster re-auth clears the pre-flight");
    assert_eq!(name, "cx");
    assert!(account.is_some(), "a re-auth carries the profile's id");
    // A fresh name passes too, naming no profile: the landing creates it.
    let (name, account) = codex_browser_preflight("fresh").expect("fresh clears");
    assert_eq!(name, "fresh");
    assert!(account.is_none(), "a create carries no id");
}

/// A NEW codex name takes the creation rules at the CLI's login entry, before
/// any browser opens: a leading `-` and a clauth subcommand are refused there,
/// never after the browser trip. A stored name of either shape is a re-auth
/// and stays exempt.
#[test]
fn codex_browser_login_refuses_a_new_unaddressable_name_before_the_trip() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["-c", "list"]);

    let err = crate::actions::codex_browser_login_with("-newc", || {
        panic!("the creation refusal must come before the browser trip");
    })
    .expect_err("a new dash-led name refuses");
    assert_eq!(
        err.to_string(),
        "name: letters, digits and - _ . @ + only, and can't start with '.' or '-'"
    );

    let err = crate::actions::codex_browser_login_with("start", || {
        panic!("the creation refusal must come before the browser trip");
    })
    .expect_err("a new subcommand name refuses");
    assert_eq!(
        err.to_string(),
        "'start' is a clauth command, so `clauth start` can never switch to it; pick another name"
    );

    let (name, account) = codex_browser_preflight("-c").expect("a stored dash name re-auths");
    assert_eq!(name, "-c");
    assert!(
        account.is_some(),
        "the re-auth carries the stored profile's id"
    );
}

/// `clauth login <name> --codex --browser` on a codex account deleted and
/// recreated under its name while the browser ran lands nothing on the
/// recreated one, even though the old store is still on disk and names the
/// same ChatGPT account the login minted for.
#[test]
fn a_cli_codex_login_lands_nothing_on_an_account_recreated_during_the_trip() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cdx"]);
    crate::testutil::write_codex_store(
        "cdx",
        &crate::testutil::codex_auth_body("acc.0", "refresh.old"),
    );
    let err = crate::actions::codex_browser_login_with("cdx", || {
        crate::codex_profiles::CodexState::update(|s| {
            s.remove_profile("cdx");
            s.add_profile("cdx")
        })?;
        Ok(cli_codex_mint())
    })
    .expect_err("the recreated account refuses the login");
    assert_eq!(err.to_string(), "codex profile 'cdx' no longer exists");
    assert!(
        !crate::testutil::read_codex_store("cdx").contains("refresh.new"),
        "the recreated account holds none of the login"
    );
}

fn cli_codex_mint() -> crate::codex_login::CodexLoginOutcome {
    crate::codex_login::CodexLoginOutcome {
        auth_json: crate::testutil::codex_auth_body("acc.1", "refresh.new").into_bytes(),
        account_id: Some("acc".to_string()),
    }
}

/// A CLI create whose name another codex account took during the trip lands
/// nothing on it: the landing refuses the taken name.
#[test]
fn a_cli_codex_create_refuses_a_name_taken_during_the_trip() {
    let _home = HomeSandbox::new();
    let err = crate::actions::codex_browser_login_with("cdx", || {
        crate::codex_profiles::CodexState::update(|s| s.add_profile("cdx"))?;
        crate::testutil::write_codex_store(
            "cdx",
            &crate::testutil::codex_auth_body("acc.0", "refresh.old"),
        );
        Ok(cli_codex_mint())
    })
    .expect_err("the taken name refuses the login");
    assert_eq!(
        err.to_string(),
        "codex profile 'cdx' already exists. Create it under a new name"
    );
    assert!(
        !crate::testutil::read_codex_store("cdx").contains("refresh.new"),
        "the account that took the name holds none of the login"
    );
}

/// The same CLI login lands when nothing moved during the trip: a re-auth of
/// the account the preflight found, and a create of a name it did not.
#[test]
fn a_cli_codex_login_lands_on_the_account_it_started_for() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cdx"]);
    crate::testutil::write_codex_store(
        "cdx",
        &crate::testutil::codex_auth_body("acc.0", "refresh.old"),
    );
    let (name, _) = crate::actions::codex_browser_login_with("cdx", || Ok(cli_codex_mint()))
        .expect("the re-auth lands");
    assert_eq!(name, "cdx");
    assert!(crate::testutil::read_codex_store("cdx").contains("refresh.new"));

    let (name, _) = crate::actions::codex_browser_login_with("fresh", || Ok(cli_codex_mint()))
        .expect("the create lands");
    assert_eq!(name, "fresh");
    assert!(crate::testutil::read_codex_store("fresh").contains("refresh.new"));
}

/// A codex profile's identity lives in the codex roster alone: its own
/// `config.toml` (the harness marker) never carries a claude-style `id`.
#[test]
fn a_codex_profile_config_carries_no_claude_id() {
    let _home = HomeSandbox::new();
    crate::actions::codex_browser_login_with("fresh", || Ok(cli_codex_mint()))
        .expect("the create lands");
    let config = std::fs::read_to_string(
        profile_dir(&crate::profile::ProfileName::from("fresh"))
            .expect("dir")
            .join("config.toml"),
    )
    .expect("the harness marker");
    assert_eq!(config, "harness = \"codex\"\n");
    assert!(
        crate::codex_profiles::CodexState::load()
            .expect("roster")
            .id("fresh")
            .is_some(),
        "the roster holds its id"
    );
    crate::profile::claim_profile_id(&crate::profile::ProfileName::from("fresh"))
        .expect_err("a codex name is no claude account to claim");
}

#[test]
fn a_late_commit_does_not_replace_a_newer_same_active_publication() {
    let home = HomeSandbox::new();
    seed_keyless_switch_profiles();

    let p1 = switch_handle_from_disk();
    let (reached_tx, reached_rx) = crossbeam_channel::bounded(1);
    let (release_tx, release_rx) = crossbeam_channel::bounded(1);

    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            switch_profile_synced(&p1, &"b".into(), || {
                reached_tx.send(()).expect("test awaits rendezvous");
                release_rx
                    .recv_timeout(SWITCH_PUBLISH_WAIT)
                    .expect("test releases publication before the hang deadline");
            })
        });

        reached_rx
            .recv_timeout(SWITCH_PUBLISH_WAIT)
            .expect("P1 built its body before the competing publications");
        assert_eq!(persisted_active(), "b");

        switch_profile(&switch_handle_from_disk(), &"c".into()).expect("P2 switches B to C");
        assert_eq!(feed_active(&home), "c");

        // A same-active change P1's frozen body cannot know: b's endpoint moves
        // after P1 built, before P3 publishes.
        crate::profile::save_profile(&Profile::new(
            "b".to_string(),
            Some("https://api.other.example".to_string()),
            None,
        ))
        .expect("edit b after P1 built");

        switch_profile(&switch_handle_from_disk(), &"b".into()).expect("P3 switches C back to B");
        assert_eq!(feed_active(&home), "b");

        release_tx.send(()).expect("release P1 commit");
        worker
            .join()
            .expect("P1 worker did not panic")
            .expect("P1 switch completed");
    });

    assert_eq!(persisted_active(), "b");
    let body: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.home().join(".clauth/status.json")).expect("read status feed"),
    )
    .expect("status feed json");
    let b_entry = body["profiles"]
        .as_array()
        .expect("feed profiles")
        .iter()
        .find(|entry| entry["name"] == "b")
        .expect("feed b entry");
    assert_eq!(
        b_entry["base_url"],
        serde_json::json!("https://api.other.example"),
        "the frozen body must not overwrite P3's same-active publication"
    );
    assert_eq!(feed_active(&home), "b");
}

#[test]
fn a_daemonless_publish_skips_when_a_later_switch_never_published() {
    let home = HomeSandbox::new();
    seed_keyless_switch_profiles();

    // An older feed from before the switches: nothing newer lands while P1 is
    // paused, so the publication-recency guard alone cannot explain a skip.
    let feed = home.home().join(".clauth/status.json");
    std::fs::write(&feed, br#"{"active_profile": "a", "sentinel": true}"#)
        .expect("seed pre-switch feed");

    let p1 = switch_handle_from_disk();
    let (reached_tx, reached_rx) = crossbeam_channel::bounded(1);
    let (release_tx, release_rx) = crossbeam_channel::bounded(1);

    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            switch_profile_synced(&p1, &"b".into(), || {
                reached_tx.send(()).expect("test awaits rendezvous");
                release_rx
                    .recv_timeout(SWITCH_PUBLISH_WAIT)
                    .expect("test releases publication before the hang deadline");
            })
        });

        reached_rx
            .recv_timeout(SWITCH_PUBLISH_WAIT)
            .expect("P1 built its body before the competing switch");
        {
            // Hold the singleton so P2's own republish defers: P2 persists the
            // switch, but no newer publication ever lands.
            let _singleton = crate::daemon::hold_daemon_lock();
            switch_profile(&switch_handle_from_disk(), &"c".into()).expect("P2 switches B to C");
            assert_eq!(persisted_active(), "c");
        }

        release_tx.send(()).expect("release P1 commit");
        worker
            .join()
            .expect("P1 worker did not panic")
            .expect("P1 switch completed");
    });

    assert_eq!(persisted_active(), "c");
    let body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&feed).expect("reread feed"))
            .expect("status feed json");
    assert_eq!(
        body["active_profile"],
        serde_json::json!("a"),
        "the stale body must not overwrite the feed while C is persisted"
    );
}

#[test]
fn the_daemonless_commit_serializes_on_the_state_flock() {
    let home = HomeSandbox::new();
    seed_keyless_switch_profiles();

    let p1 = switch_handle_from_disk();
    let (reached_tx, reached_rx) = crossbeam_channel::bounded(1);
    let (release_tx, release_rx) = crossbeam_channel::bounded(1);

    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            switch_profile_synced(&p1, &"b".into(), || {
                reached_tx.send(()).expect("test awaits rendezvous");
                release_rx
                    .recv_timeout(SWITCH_PUBLISH_WAIT)
                    .expect("test releases publication before the hang deadline");
            })
        });

        reached_rx
            .recv_timeout(SWITCH_PUBLISH_WAIT)
            .expect("P1 built its body before the state flock is taken");
        // Hold the cross-process state flock: the commit must queue behind it,
        // never write around it. Bound of this pin: it observes only a write
        // that lands while another holder owns the flock, so a half-refactor
        // that keeps the guards inside the hold but moves the write out stays
        // green; no non-racy test can observe that shape from outside.
        let state = crate::lock::StateLock::acquire().expect("test holds the state flock");
        release_tx.send(()).expect("release P1 commit");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            !home.home().join(".clauth/status.json").exists(),
            "the commit must not write status.json while another holder owns the state flock"
        );
        drop(state);

        worker
            .join()
            .expect("P1 worker did not panic")
            .expect("P1 switch completed");
    });

    assert_eq!(persisted_active(), "b");
    assert_eq!(feed_active(&home), "b");
}

// ── the operator's codex login follows a switch (2026-09-21) ────────────────
//
// A switch moved the marker and nothing else. Anyone running bare `codex` reads
// `~/.codex/auth.json`, which the capture linked onto ONE store and nothing ever
// moved again — so ccsbar showed x@computelabs.ai active while every codex the
// operator started kept spending the account before it.

/// The fixed `cx1`/`cx2` roster with a store each, the marker on `active`
/// and the operator slot linked onto `linked`'s store (the way
/// `codex_login_capture` leaves it). Only those two choices vary; both must
/// name a roster member.
#[cfg(unix)]
fn cx_pair_linked_onto(home: &HomeSandbox, active: &str, linked: &str) -> std::path::PathBuf {
    for name in [active, linked] {
        assert!(
            ["cx1", "cx2"].contains(&name),
            "{name} is not in the cx1/cx2 roster"
        );
    }
    write_codex_state(&format!(
        "active_profile = \"{active}\"\nprofiles = [\"cx1\", \"cx2\"]\n"
    ));
    for name in ["cx1", "cx2"] {
        crate::testutil::write_codex_store(name, &crate::testutil::codex_auth_body(name, name));
    }
    let operator = home.home().join(".codex");
    std::fs::create_dir_all(&operator).expect("mkdir .codex");
    let slot = operator.join("auth.json");
    let store = profile_dir(&crate::profile::ProfileName::from(linked))
        .expect("dir")
        .join("auth.json");
    std::os::unix::fs::symlink(&store, &slot).expect("link the slot");
    slot
}

#[cfg(unix)]
fn slot_points_at(slot: &std::path::Path) -> String {
    std::fs::read_link(slot)
        .expect("still a link")
        .parent()
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .expect("a profile dir")
}

/// Inside a `clauth start` codex session `CODEX_HOME` names the session home,
/// and the operator's own home (the custom `CODEX_HOME` the session replaced)
/// rides `CLAUTH_OPERATOR_CODEX_HOME`. A switch there follows that home's slot
/// and leaves `~/.codex`, a home this operator does not use, as found.
#[cfg(unix)]
#[test]
fn a_switch_inside_a_codex_session_follows_the_operators_custom_home() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    std::os::unix::fs::symlink(
        std::fs::read_link(&default_slot).expect("the cx1 link"),
        &custom_slot,
    )
    .expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    assert!(crate::runtime::is_codex_home_path(&session));
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );

    let repointed = switch_codex_profile("cx2").expect("switch");

    assert_eq!(repointed.as_deref(), Some(custom_slot.as_path()));
    assert_eq!(slot_points_at(&custom_slot), "cx2");
    assert_eq!(
        slot_points_at(&default_slot),
        "cx1",
        "~/.codex is not this operator's home"
    );
}

/// The delete's half of that carry: a session carrying the operator's custom
/// home detaches the slot linked under THAT home, and a `~/.codex` slot
/// holding another profile's store is left as found.
#[cfg(unix)]
#[test]
fn a_delete_inside_a_codex_session_detaches_the_operators_custom_home_slot() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx2");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    let cx1_store = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join("auth.json");
    std::os::unix::fs::symlink(&cx1_store, &custom_slot).expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    assert!(crate::runtime::is_codex_home_path(&session));
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );

    let _ = delete_codex_profile("cx1", false, &rotation_guard("cx1")).expect("delete");

    assert!(
        custom_slot.symlink_metadata().is_err(),
        "the carried home's link is detached, not left dangling"
    );
    assert_eq!(
        slot_points_at(&default_slot),
        "cx2",
        "~/.codex is not this operator's home"
    );
}

/// Both homes can hold clauth's link onto one store (a capture under one, a
/// switch under the other): the delete detaches every one of them, and reports
/// each slot it removed.
#[cfg(unix)]
#[test]
fn a_delete_detaches_every_operator_home_slot_for_the_profile() {
    let home = HomeSandbox::new();
    let default_slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let custom_slot = custom.join("auth.json");
    std::os::unix::fs::symlink(
        std::fs::read_link(&default_slot).expect("the cx1 link"),
        &custom_slot,
    )
    .expect("the custom slot links cx1");
    let session = profile_dir(&crate::profile::ProfileName::from("cx1"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );

    let detach = delete_codex_profile("cx1", false, &rotation_guard("cx1")).expect("delete");

    assert_eq!(
        detach,
        crate::actions::OperatorAuthDetach {
            operator_home: custom.clone(),
            slots: vec![
                crate::actions::DetachedOperatorSlot {
                    slot: custom_slot.clone(),
                    under_operator_home: true,
                },
                crate::actions::DetachedOperatorSlot {
                    slot: default_slot.clone(),
                    under_operator_home: false,
                },
            ],
        },
        "the carried home's slot first, then the default home's"
    );
    assert!(custom_slot.symlink_metadata().is_err());
    assert!(default_slot.symlink_metadata().is_err());
}

/// A capture from a shell with no `CODEX_HOME` linked the default home's
/// slot; the operator then starts a session whose shell names a custom home,
/// which carries with no link in it. The delete must detach the default
/// home's link too, or it dangles into the store the delete removes.
#[cfg(unix)]
#[test]
fn a_delete_detaches_the_default_home_slot_past_a_carried_one() {
    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    codex_login_capture("cx").expect("capture");
    let default_slot = home.home().join(".codex").join("auth.json");
    assert_eq!(
        std::fs::read_link(&default_slot).expect("adopted"),
        profile_dir(&crate::profile::ProfileName::from("cx"))
            .expect("dir")
            .join("auth.json")
    );
    let custom = home.home().join("my-codex");
    std::fs::create_dir_all(&custom).expect("mkdir the custom home");
    let session = profile_dir(&crate::profile::ProfileName::from("cx"))
        .expect("dir")
        .join(crate::runtime::CODEX_HOME_STEM);
    assert!(crate::runtime::is_codex_home_path(&session));
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            ("CODEX_HOME", Some(session.as_os_str())),
            ("CLAUTH_OPERATOR_CODEX_HOME", Some(custom.as_os_str())),
        ],
    );

    let _ = delete_codex_profile("cx", false, &rotation_guard("cx")).expect("delete");

    assert!(
        default_slot.symlink_metadata().is_err(),
        "the default home's link is detached, not left dangling behind a carried home"
    );
}

#[cfg(unix)]
#[test]
fn a_switch_moves_the_operator_link_clauth_installed() {
    let home = HomeSandbox::new();
    let slot = cx_pair_linked_onto(&home, "cx1", "cx1");

    let repointed = switch_codex_profile("cx2").expect("switch");

    assert_eq!(
        repointed.as_deref(),
        Some(slot.as_path()),
        "reports the slot it moved"
    );
    assert_eq!(
        slot_points_at(&slot),
        "cx2",
        "bare codex now reads cx2's store"
    );
    assert_eq!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .active_profile()
            .map(|n| n.as_str()),
        Some("cx2")
    );
}

#[cfg(unix)]
#[test]
fn switching_to_the_active_account_repairs_a_drifted_link() {
    // The state the operator was left in: marker on cx2, link still on cx1.
    // Re-selecting cx2 must fix it — the early return used to skip everything.
    let home = HomeSandbox::new();
    let slot = cx_pair_linked_onto(&home, "cx2", "cx1");

    let repointed = switch_codex_profile("cx2").expect("switch");

    assert!(
        repointed.is_some(),
        "the drift is repaired, not reported as a no-op"
    );
    assert_eq!(slot_points_at(&slot), "cx2");
}

#[test]
fn the_operators_own_login_is_never_touched_by_a_switch() {
    // A regular file is the operator's own `codex login`, not a link clauth made.
    let home = HomeSandbox::new();
    write_codex_state("active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\n");
    for name in ["cx1", "cx2"] {
        crate::testutil::write_codex_store(name, &crate::testutil::codex_auth_body(name, name));
    }
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    let slot = home.home().join(".codex").join("auth.json");

    let repointed = switch_codex_profile("cx2").expect("switch");

    assert_eq!(repointed, None);
    assert!(!slot.is_symlink(), "still the operator's own file");
    assert_eq!(std::fs::read_to_string(&slot).expect("read"), OPERATOR_AUTH);
}

#[test]
fn an_absent_operator_slot_stays_absent() {
    // No slot is a login the operator never handed us — a switch must not
    // create one.
    let home = HomeSandbox::new();
    write_codex_state("active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\n");
    crate::testutil::write_codex_store("cx2", &crate::testutil::codex_auth_body("a", "r"));

    assert_eq!(switch_codex_profile("cx2").expect("switch"), None);
    assert!(!home.home().join(".codex").join("auth.json").exists());
}

/// A link clauth did not install (it points outside any profile's store) is
/// the operator's own arrangement: a switch leaves it exactly as found.
#[cfg(unix)]
#[test]
fn a_foreign_operator_link_is_never_moved_by_a_switch() {
    let home = HomeSandbox::new();
    write_codex_state("active_profile = \"cx1\"\nprofiles = [\"cx1\", \"cx2\"]\n");
    for name in ["cx1", "cx2"] {
        crate::testutil::write_codex_store(name, &crate::testutil::codex_auth_body(name, name));
    }
    let elsewhere = home.home().join("my-own-codex-login.json");
    std::fs::write(&elsewhere, OPERATOR_AUTH).expect("write the operator's file");
    let operator = home.home().join(".codex");
    std::fs::create_dir_all(&operator).expect("mkdir .codex");
    let slot = operator.join("auth.json");
    std::os::unix::fs::symlink(&elsewhere, &slot).expect("the operator's own link");

    assert_eq!(switch_codex_profile("cx2").expect("switch"), None);
    assert_eq!(std::fs::read_link(&slot).expect("still a link"), elsewhere);
    assert_eq!(
        std::fs::read_to_string(&elsewhere).expect("read"),
        OPERATOR_AUTH
    );
}

#[cfg(unix)]
#[test]
fn a_link_that_cannot_follow_fails_the_switch_whole() {
    // The target has no store to point at. Moving the marker anyway would be
    // the original bug: a switch reported while codex stays where it was.
    let home = HomeSandbox::new();
    let slot = cx_pair_linked_onto(&home, "cx1", "cx1");
    std::fs::remove_file(
        profile_dir(&crate::profile::ProfileName::from("cx2"))
            .expect("dir")
            .join("auth.json"),
    )
    .expect("drop cx2's store");

    let err = switch_codex_profile("cx2").expect_err("refused");
    assert!(err.to_string().contains("no stored codex login"), "{err}");
    assert_eq!(slot_points_at(&slot), "cx1", "link unmoved");
    assert_eq!(
        crate::codex_profiles::CodexState::load()
            .expect("load")
            .active_profile()
            .map(|n| n.as_str()),
        Some("cx1"),
        "marker unmoved — the switch failed whole, not half"
    );
}

// ── the gateway's client tokens follow their profile ────────────────────────

/// An adopted gateway over `config` whose env file holds `env_text`, saved as
/// the record the token store's guards read.
fn adopt_gateway(
    home: &HomeSandbox,
    config: &str,
    env_text: &str,
) -> crate::gateway::GatewayRecord {
    let etc = home.home().join("etc");
    std::fs::create_dir_all(&etc).expect("etc");
    let path = etc.join("shunt.toml");
    std::fs::write(&path, config).expect("config");
    let env_file = home.home().join("tokens.env");
    std::fs::write(&env_file, env_text).expect("env file");
    let mut record = crate::gateway::GatewayRecord::new(path).expect("adoptable");
    record.env_file = Some(env_file);
    crate::gateway::GatewayRecord::update(|slot| {
        *slot = Some(record.clone());
        Ok(())
    })
    .expect("save the record");
    record
}

fn blank_profiles(names: &[&str]) -> AppConfig {
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    for name in names {
        create_blank_profile(
            &mut config,
            (*name).to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect("create profile");
    }
    config
}

fn stored_tokens() -> String {
    std::fs::read_to_string(
        crate::profile::clauth_dir()
            .expect("dir")
            .join("gateway-client-tokens.toml"),
    )
    .unwrap_or_default()
}

/// Deleting a profile revokes its client token: the store loses the entry,
/// so the gateway restarts once without it.
#[test]
fn deleting_a_profile_revokes_its_gateway_client_token() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server.auth]\n", "");
    let mut config = blank_profiles(&["keep", "gone"]);
    let keep = crate::gateway_tokens::add_client_token(&record, "keep")
        .expect("add")
        .expose()
        .to_string();
    crate::gateway_tokens::add_client_token(&record, "gone").expect("add");

    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("gone"),
        false,
        &rotation_guard("gone"),
    )
    .expect("delete");
    assert_eq!(stored_tokens(), format!("[tokens]\nkeep = \"{keep}\"\n"));
}

/// A delete that would remove the last token while the gateway requires one
/// refuses before anything is removed, a clean no-op like the live-session
/// refusal; with no `[server.auth]` the same delete revokes it.
#[test]
fn deleting_the_profile_holding_the_last_token_refuses_while_the_gateway_requires_one() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server.auth]\n", "");
    let mut config = blank_profiles(&["only"]);
    let only = crate::gateway_tokens::add_client_token(&record, "only")
        .expect("add")
        .expose()
        .to_string();
    let dir = home.home().join(".clauth").join("profiles").join("only");
    assert!(dir.exists(), "the profile has a directory");

    let refused = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("only"),
        false,
        &rotation_guard("only"),
    );
    assert_eq!(
        refused.map_err(|e| format!("{e:#}")),
        Err("cannot remove the last client token while the gateway requires tokens; add another token or remove [server.auth] from the config first".to_string())
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("only"))
            .is_some(),
        "the record stays"
    );
    assert!(dir.exists(), "the directory stays");
    assert_eq!(stored_tokens(), format!("[tokens]\nonly = \"{only}\"\n"));

    adopt_gateway(&home, "[server]\n", "");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("only"),
        false,
        &rotation_guard("only"),
    )
    .expect("an open gateway lets the last token go");
    assert_eq!(stored_tokens(), "[tokens]\n");
}

/// Renaming a profile moves its token to the new name, the same key, so the
/// profile's api key keeps working after the restart; a new name the env
/// file's value already uses refuses before anything moves.
#[test]
fn renaming_a_profile_moves_its_token_to_the_new_name() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server]\n", "SHUNT_CLIENT_TOKENS=taken:t1\n");
    let mut config = blank_profiles(&["old"]);
    let token = crate::gateway_tokens::add_client_token(&record, "old")
        .expect("add")
        .expose()
        .to_string();

    let refused = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("old"),
        &crate::profile::ProfileName::from("taken"),
        &rotation_guard("old"),
    );
    assert_eq!(
        refused.map_err(|e| format!("{e:#}")),
        Err(format!(
            "cannot rename profile \"old\" to \"taken\": the gateway's env file {} already names a client \"taken\" in SHUNT_CLIENT_TOKENS, and shunt refuses a duplicate name; remove that entry from the env file first",
            home.home().join("tokens.env").display()
        ))
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("old"))
            .is_some(),
        "the refused rename moved nothing"
    );

    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("old"),
        &crate::profile::ProfileName::from("new"),
        &rotation_guard("old"),
    )
    .expect("rename");
    assert_eq!(stored_tokens(), format!("[tokens]\nnew = \"{token}\"\n"));
}

/// A profile that gains a client token between the delete's plan (which read
/// none) and its hold refuses, asking for a rerun, so no token outlives its
/// profile; the rerun plans the token and revokes it.
#[test]
fn a_delete_whose_profile_gained_a_token_after_its_plan_refuses() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server]\n", "");
    let mut config = blank_profiles(&["keep", "late"]);
    let keep = crate::gateway_tokens::add_client_token(&record, "keep")
        .expect("add")
        .expose()
        .to_string();
    let other = record.clone();
    let late = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let minted = std::sync::Arc::clone(&late);
    crate::gateway_tokens::set_pre_hold_hook(
        "late",
        std::sync::Arc::new(move || {
            let token = crate::gateway_tokens::add_client_token(&other, "late")
                .expect("another process adds a token");
            *minted.lock().expect("lock") = token.expose().to_string();
        }),
    );
    assert_eq!(
        delete(&mut config, "late"),
        Err("cannot delete profile \"late\": the profile gained a client token while the delete was being prepared; run the delete again".to_string())
    );
    let late = late.lock().expect("lock").clone();
    assert_eq!(
        stored_tokens(),
        format!("[tokens]\nkeep = \"{keep}\"\nlate = \"{late}\"\n")
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("late"))
            .is_some(),
        "the refused delete removed nothing"
    );
    assert_eq!(delete(&mut config, "late"), Ok(()));
    assert_eq!(stored_tokens(), format!("[tokens]\nkeep = \"{keep}\"\n"));
}

/// A profile that gains a client token between the rename's plan (which read
/// none, so never checked the new name against the gateway's clients) and its
/// hold refuses, asking for a rerun; nothing moves.
#[test]
fn a_rename_whose_profile_gained_a_token_after_its_plan_refuses() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server]\n", "");
    let mut config = blank_profiles(&["old"]);
    let other = record.clone();
    let late = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let minted = std::sync::Arc::clone(&late);
    crate::gateway_tokens::set_pre_hold_hook(
        "old",
        std::sync::Arc::new(move || {
            let token = crate::gateway_tokens::add_client_token(&other, "old")
                .expect("another process adds a token");
            *minted.lock().expect("lock") = token.expose().to_string();
        }),
    );
    assert_eq!(
        rename(&mut config, "old", "new"),
        Err("cannot rename profile \"old\" to \"new\": the profile gained a client token while the rename was being prepared; run the rename again".to_string())
    );
    let late = late.lock().expect("lock").clone();
    assert_eq!(stored_tokens(), format!("[tokens]\nold = \"{late}\"\n"));
    assert!(
        config
            .find(&crate::profile::ProfileName::from("old"))
            .is_some(),
        "the refused rename moved nothing"
    );
}

/// Every path under `dir` with its bytes, a directory holding none.
fn tree_bytes(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
    let mut entries = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .expect("read the dir")
                    .map(|entry| entry.expect("read the entry").path()),
            );
            entries.push((path, None));
        } else {
            let bytes = std::fs::read(&path).expect("read the file");
            entries.push((path, Some(bytes)));
        }
    }
    entries.sort();
    entries
}

/// A proxy claim landing after the shared delete's lock-free read refuses in
/// the hold the removal runs under, with that claim's own sentence: the stored
/// chain, the profile's every other byte, the roster, the active mark and the
/// live link stay as the landing left them.
#[test]
fn a_proxy_claim_landing_after_the_deletes_read_refuses_in_its_hold() {
    use crate::claude::tests::{Unclassifiable, break_proxy_record};
    use crate::profile::{ProfileName, ProxyAccount};
    type Land = fn(&ProfileName);
    fn record(name: &ProfileName) {
        let account = ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-1".to_string(),
        };
        crate::profile::write_proxy_record(name, &account).expect("write the record");
    }
    fn table(name: &ProfileName) {
        record(name);
        break_proxy_record(name.as_str());
    }
    fn directory(name: &ProfileName) {
        Unclassifiable::Directory.pose(name.as_str());
    }
    fn noted_header(name: &ProfileName) {
        Unclassifiable::NotedProxyHeader.pose(name.as_str());
    }
    let unclassifiable = "can't read the config of 'work', so clauth can't tell whether it is \
                          an account on a proxy; fix its config.toml, then delete it again";

    // `None`: the sentence naming the record's path, which the sandbox picks.
    let cases: [(Option<&str>, Land); 4] = [
        (
            Some(
                "'work' is an account on proxy \"stub\": delete it with `clauth delete work`, \
                 which also deletes it on the proxy",
            ),
            record,
        ),
        (None, table),
        (Some(unclassifiable), directory),
        (Some(unclassifiable), noted_header),
    ];
    for (refusal, land) in cases {
        let _home = HomeSandbox::new();
        let name = ProfileName::from("work");
        let work = crate::testutil::oauth_profile("work", "rt-work");
        crate::testutil::persist_profiles(std::slice::from_ref(&work));
        let mut config = crate::profile::load_config().expect("load the config");
        config.state.active_profile = Some(name.clone());
        crate::profile::save_app_state(&config.state).expect("persist the active mark");
        crate::claude::link_profile_credentials(&name).expect("link the live slot");

        let dir = crate::profile::profile_dir(&name).expect("profile dir");
        let store = dir.join("credentials.json");
        let stored = std::fs::read(&store).expect("the stored chain");
        let roster_path = crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles.toml");
        let roster = std::fs::read(&roster_path).expect("the roster");
        let live = crate::claude::claude_credentials_path().expect("live slot");
        let live_login = std::fs::read(&live).expect("the live login");

        let landed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&landed);
        let (landing, tree) = (name.clone(), dir.clone());
        crate::gateway_tokens::set_pre_hold_hook(
            "work",
            std::sync::Arc::new(move || {
                land(&landing);
                *seen.lock().expect("lock") = tree_bytes(&tree);
            }),
        );

        let refused = delete(&mut config, "work");

        let path = crate::profile::profile_subpath(&name, "config.toml").expect("config path");
        let refusal = refusal.map_or_else(
            || {
                format!(
                    "profile 'work' has a [proxy] table in {path:?} that clauth cannot read, so \
                     its account on the proxy cannot be deleted; nothing was deleted. Give the \
                     table a valid `service` and `account`, or remove it to delete the profile \
                     alone"
                )
            },
            str::to_string,
        );
        assert_eq!(refused, Err(refusal));
        let landed = landed.lock().expect("lock").clone();
        assert_eq!(
            (
                !landed.is_empty(),
                tree_bytes(&dir) == landed,
                std::fs::read(&store).expect("the stored chain") == stored,
                std::fs::read(&roster_path).expect("the roster") == roster,
                config.find(&name).is_some(),
                std::fs::read(&live).ok() == Some(live_login),
            ),
            (true, true, true, true, true, true),
            "(the landing ran, the profile dir, the store, the roster on disk, in memory, the \
             live login)"
        );
    }
}

fn delete(config: &mut AppConfig, name: &str) -> std::result::Result<(), String> {
    delete_profile(
        config,
        &crate::profile::ProfileName::from(name),
        false,
        &rotation_guard(name),
    )
    .map_err(|e| format!("{e:#}"))
}

fn rename(config: &mut AppConfig, old: &str, new: &str) -> std::result::Result<(), String> {
    rename_profile(
        config,
        &crate::profile::ProfileName::from(old),
        &crate::profile::ProfileName::from(new),
        &rotation_guard(old),
    )
    .map_err(|e| format!("{e:#}"))
}

/// A delete reads the gateway only when its token is the store's last:
/// with another token left, a gateway read that would refuse if made (its
/// env file gone) blocks nothing, and the token is revoked.
#[test]
fn a_delete_with_other_tokens_left_reads_nothing_of_the_gateway() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server.auth]\n", "");
    let mut config = blank_profiles(&["a", "b"]);
    crate::gateway_tokens::add_client_token(&record, "a").expect("add");
    let b = crate::gateway_tokens::add_client_token(&record, "b")
        .expect("add")
        .expose()
        .to_string();
    std::fs::remove_file(home.home().join("tokens.env")).expect("remove the env file");
    assert_eq!(delete(&mut config, "a"), Ok(()));
    assert_eq!(stored_tokens(), format!("[tokens]\nb = \"{b}\"\n"));
}

/// Deleting the profile holding the last token: an absent config has
/// nothing to protect, so the delete proceeds, before the env file or a
/// daemon record is read; a read that hides whether the gateway would be
/// left with no token refuses, opening on the op and naming the fix, before
/// anything is removed. That includes a config that does not parse and a
/// record naming YAML, both of which a running gateway keeps serving on, and
/// an unreadable env file or a daemon that recorded no env.
#[test]
fn deleting_the_last_token_reads_the_gateway_and_refuses_only_what_it_cannot_tell() {
    let missing_env = |home: &HomeSandbox| {
        // Error 2 is a missing file on unix and Windows alike; each words it
        // its own way.
        format!(
            "cannot delete profile \"only\": clauth cannot tell whether the gateway would be left with no client token (failed to read env file {}: {}); fix that, or add another client token first",
            home.home().join("tokens.env").display(),
            std::io::Error::from_raw_os_error(2)
        )
    };
    let unread = |cause: &str| {
        format!(
            "cannot delete profile \"only\": clauth cannot tell whether the gateway would be left with no client token ({cause}); fix that, or add another client token first"
        )
    };
    let unrecorded = unread(
        "the running daemon recorded no environment, so clauth cannot read the client tokens the gateway inherits; try again in a moment, and restart the daemon if it persists",
    );
    let mut got = Vec::new();
    let mut want = Vec::new();
    for case in [
        "config missing",
        "config missing, daemon unrecorded",
        "config and env file missing",
        "config not TOML",
        "record names YAML",
        "env file missing",
        "daemon unrecorded",
    ] {
        let home = HomeSandbox::new();
        let _env = no_shunt_env(&home);
        let record = adopt_gateway(&home, "[server.auth]\n", "");
        let mut config = blank_profiles(&["only"]);
        crate::gateway_tokens::add_client_token(&record, "only").expect("add");
        let mut held = None;
        let expected = match case {
            "config missing" => {
                std::fs::remove_file(record.config()).expect("remove the config");
                Ok(())
            }
            "config missing, daemon unrecorded" => {
                std::fs::remove_file(record.config()).expect("remove the config");
                held = Some(crate::daemon::hold_daemon_lock());
                std::fs::write(
                    home.home().join(".clauth").join("clauthd.pid"),
                    format!("{}\n", std::process::id()),
                )
                .expect("pid file");
                Ok(())
            }
            "config and env file missing" => {
                std::fs::remove_file(record.config()).expect("remove the config");
                std::fs::remove_file(home.home().join("tokens.env")).expect("remove");
                Ok(())
            }
            "config not TOML" => {
                std::fs::write(record.config(), "[server.auth]\nheader = \"x").expect("config");
                Err(unread(
                    "the shunt config does not parse as TOML (line 2, column 12)",
                ))
            }
            "record names YAML" => {
                let yaml = home.home().join("etc").join("shunt.yaml");
                let record_file = home.home().join(".clauth").join("gateway.toml");
                std::fs::write(
                    &record_file,
                    format!("config = {:?}\n", yaml.display().to_string()),
                )
                .expect("hand-edit the record");
                Err(unread(&format!(
                    "invalid gateway record {}: the shunt config must be TOML, and {} is YAML",
                    record_file.display(),
                    yaml.display()
                )))
            }
            "env file missing" => {
                std::fs::remove_file(home.home().join("tokens.env")).expect("remove");
                Err(missing_env(&home))
            }
            _ => {
                held = Some(crate::daemon::hold_daemon_lock());
                std::fs::write(
                    home.home().join(".clauth").join("clauthd.pid"),
                    format!("{}\n", std::process::id()),
                )
                .expect("pid file");
                Err(unrecorded.clone())
            }
        };
        let outcome = delete(&mut config, "only");
        let kept = config
            .find(&crate::profile::ProfileName::from("only"))
            .is_some();
        got.push((
            case,
            outcome,
            kept,
            stored_tokens().starts_with("[tokens]\nonly"),
        ));
        let refused = expected.is_err();
        want.push((case, expected, refused, refused));
        drop(held);
    }
    assert_eq!(got, want);
}

/// A store clauth cannot parse refuses a delete and a rename of a profile,
/// opening on the op and naming the file and the fix, never a parser
/// message (it would quote a token).
#[test]
fn an_unparseable_store_refuses_delete_and_rename_naming_the_file() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    adopt_gateway(&home, "[server]\n", "");
    let mut config = blank_profiles(&["a"]);
    let store = crate::profile::clauth_dir()
        .expect("dir")
        .join("gateway-client-tokens.toml");
    std::fs::write(&store, "[tokens]\na = \"tok-secret\n").expect("store");
    let unreadable = format!(
        "clauth's client-token store does not parse; delete it and add the tokens again; store: {}",
        store.display()
    );
    assert_eq!(
        (delete(&mut config, "a"), rename(&mut config, "a", "b")),
        (
            Err(format!("cannot delete profile \"a\": {unreadable}")),
            Err(format!(
                "cannot rename profile \"a\" to \"b\": {unreadable}"
            ))
        )
    );
}

/// A rename whose new name the store already holds a token under (a hand
/// edit; a consistent store never does) refuses before anything moves,
/// never overwriting that token; a gateway read the rename cannot make
/// refuses opening on the op.
#[test]
fn a_rename_refuses_a_held_name_and_a_gateway_it_cannot_read() {
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server]\n", "");
    let mut config = blank_profiles(&["old", "plain"]);
    let old = crate::gateway_tokens::add_client_token(&record, "old")
        .expect("add")
        .expose()
        .to_string();
    let stale = crate::gateway_tokens::add_client_token(&record, "new")
        .expect("add")
        .expose()
        .to_string();
    assert_eq!(
        rename(&mut config, "old", "new"),
        Err("cannot rename profile \"old\" to \"new\": clauth's client-token store already holds a token for \"new\"; remove that token first".to_string())
    );
    assert_eq!(
        stored_tokens(),
        format!("[tokens]\nnew = \"{stale}\"\nold = \"{old}\"\n")
    );

    let held = crate::daemon::hold_daemon_lock();
    std::fs::write(
        home.home().join(".clauth").join("clauthd.pid"),
        format!("{}\n", std::process::id()),
    )
    .expect("pid file");
    assert_eq!(
        rename(&mut config, "old", "fresh"),
        Err("cannot rename profile \"old\" to \"fresh\": clauth cannot tell whether the new name clashes with a client the gateway already names (the running daemon recorded no environment, so clauth cannot read the client tokens the gateway inherits; try again in a moment, and restart the daemon if it persists); fix that, then try again".to_string())
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("old"))
            .is_some(),
        "the refused rename moved nothing"
    );
    assert_eq!(
        rename(&mut config, "plain", "plain2"),
        Ok(()),
        "a profile holding no token renames without reading the gateway"
    );
    drop(held);
}

/// A store that cannot be read refuses a delete and a rename of a profile,
/// opening on the op, typed, naming the file and the fix.
#[cfg(unix)]
#[test]
fn an_unreadable_store_refuses_delete_and_rename_naming_the_file() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server]\n", "");
    if std::fs::metadata(record.config()).expect("stat").uid() == 0 {
        eprintln!("SKIPPING: running as root, which can read any file");
        return;
    }
    let mut config = blank_profiles(&["a"]);
    crate::gateway_tokens::add_client_token(&record, "a").expect("add");
    let store = crate::profile::clauth_dir()
        .expect("dir")
        .join("gateway-client-tokens.toml");
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let unread = format!(
        "clauth's client-token store cannot be read (Permission denied (os error 13)); repair its permissions or remove it; store: {}",
        store.display()
    );
    let outcome = (delete(&mut config, "a"), rename(&mut config, "a", "b"));
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o600)).expect("chmod back");
    assert_eq!(
        outcome,
        (
            Err(format!("cannot delete profile \"a\": {unread}")),
            Err(format!("cannot rename profile \"a\" to \"b\": {unread}"))
        )
    );
}

/// Deleting the profile holding the last token over a config that exists but
/// cannot be read refuses: a running gateway keeps serving on it, so its
/// absence is no answer. Unix only, and skipped under root, which reads any
/// file.
#[cfg(unix)]
#[test]
fn deleting_the_last_token_refuses_over_an_unreadable_config() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let home = HomeSandbox::new();
    let _env = no_shunt_env(&home);
    let record = adopt_gateway(&home, "[server.auth]\n", "");
    if std::fs::metadata(record.config()).expect("stat").uid() == 0 {
        eprintln!("SKIPPING: running as root, which can read any file");
        return;
    }
    let mut config = blank_profiles(&["only"]);
    crate::gateway_tokens::add_client_token(&record, "only").expect("add");
    std::fs::set_permissions(record.config(), std::fs::Permissions::from_mode(0o000))
        .expect("chmod");
    let outcome = delete(&mut config, "only");
    std::fs::set_permissions(record.config(), std::fs::Permissions::from_mode(0o600))
        .expect("chmod back");
    assert_eq!(
        outcome,
        Err(format!(
            "cannot delete profile \"only\": clauth cannot tell whether the gateway would be left with no client token (failed to read {}: Permission denied (os error 13)); fix that, or add another client token first",
            record.config().display()
        ))
    );
    assert!(
        stored_tokens().starts_with("[tokens]\nonly"),
        "the refused delete revoked nothing"
    );
}

// ── settings edits save config.toml only ─────────────────────────────────────

/// Another process (the daemon's rotation) landed a new pair while this
/// process's in-memory profile still holds the old one. A model edit from that
/// stale memory must not write the old pair back over the store.
#[test]
fn a_model_edit_never_rewinds_a_pair_another_process_landed() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("settings-stale-pair");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-1".to_string(),
            refresh_token: Some("rt-1".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save the profile");
    let mut config = AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    crate::profile::save_app_state(&config.state).expect("save state");
    let store = crate::profile::profile_dir(&name)
        .expect("dir")
        .join("credentials.json");
    std::fs::write(
        &store,
        r#"{"claudeAiOauth":{"accessToken":"at-2","refreshToken":"rt-2"}}"#,
    )
    .expect("another process lands its pair");

    let models = ModelSettings {
        default: Some("opus".to_string()),
        ..ModelSettings::default()
    };
    edit_profile_model(&mut config, &name, |m| *m = models).expect("edit the model");

    let stored: ClaudeCredentials = crate::profile::read_json_file(&store).expect("read store");
    assert_eq!(
        stored.refresh_token(),
        Some("rt-2"),
        "a settings edit saves config.toml only"
    );
}

/// A profile holding a login and an UNPARSEABLE spent record beside it.
fn profile_with_a_corrupt_spent_record(name: &ProfileName) -> AppConfig {
    let mut profile = crate::testutil::blank_profile(name);
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-1".to_string(),
            refresh_token: Some("rt-1".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save the profile");
    let config = AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    crate::profile::save_app_state(&config.state).expect("save state");
    std::fs::write(
        crate::profile::profile_dir(name)
            .expect("dir")
            .join("auth.spent.json"),
        "not json",
    )
    .expect("corrupt the record");
    config
}

/// F6: a login install retires the spent record, so an unparseable one never
/// outlives the next login (it would hold every spend of the new login off).
#[test]
fn a_login_install_retires_the_spent_record() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("record-relogin");
    let mut config = profile_with_a_corrupt_spent_record(&name);

    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "at-relogin".to_string(),
                    refresh_token: Some("rt-relogin".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("install the re-login");

    assert!(
        !crate::profile::profile_dir(&name)
            .expect("dir")
            .join("auth.spent.json")
            .exists()
    );
}

/// F6: a clear retires it too.
#[test]
fn a_login_clear_retires_the_spent_record() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("record-clear");
    let mut config = profile_with_a_corrupt_spent_record(&name);

    clear_profile_credentials(&mut config, &name).expect("clear");

    assert!(
        !crate::profile::profile_dir(&name)
            .expect("dir")
            .join("auth.spent.json")
            .exists()
    );
}

// ── commit 3: readings follow the login ─────────────────────────────────────

/// A fresh set of reading stores, the shape `forget_memory` clears. The TUI's
/// `App` holds the same `Arc`s; the tests drive the change site, then drain the
/// pending forgets through the real `apply_pending_forgets`.
fn empty_memory_stores() -> crate::usage::MemoryStores {
    // Register, so a change site's `note_forget` records (a store-holding
    // process gates on this). The sandbox's drop resets it for the next test.
    crate::usage::register_memory_stores();
    crate::usage::MemoryStores::empty_for_test()
}

/// An OAuth pair for a fixture: distinct access token per account, so two
/// accounts never compare equal.
fn oauth_pair(access: &str) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(format!("refresh-{access}")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// A profile with an anchored OAuth login and (when `api_key` is set) a
/// provider endpoint — the hybrid shape.
fn hybrid_profile(name: &str, access: &str, provider_url: &str, api_key: Option<&str>) -> Profile {
    let mut profile = Profile::new(
        name.to_string(),
        Some(provider_url.to_string()),
        api_key.map(str::to_string),
    );
    profile.credentials = Some(oauth_pair(access));
    profile
}

/// Seed `acct`'s reading into the memory stores through the real startup seed,
/// and plant the provider streak by hand (the seed does not carry streaks).
fn seed_oauth_memory(stores: &crate::usage::MemoryStores, name: &str, interval_ms: u64) {
    crate::usage::bootstrap_fetch(
        &stores.usage,
        &stores.usage_status,
        &stores.last_fetched,
        &[(name.to_string(), interval_ms)],
    );
    stores.poll_streaks.lock().unwrap().insert(
        name.to_string(),
        crate::usage::StreakCounts {
            rate_limit: 3,
            refresh_fail: 0,
            last_fetch_failed: false,
        },
    );
}

/// An OAuth log out forgets the reading, status, streak and cadence in THIS
/// process and drops the disk cache, through the real change site.
#[test]
fn an_oauth_log_out_forgets_this_processs_reading_and_disk_cache() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::{FetchLeg, apply_pending_forgets};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    // Disk cache + memory seed, so the forget must drop BOTH.
    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "acct", 90_000);

    let mut config = inactive_config(profile);
    clear_profile_credentials(&mut config, &name).expect("log out");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
        "the OAuth disk cache goes with the login"
    );
    assert!(
        !stores.usage.lock().unwrap().contains_key("acct"),
        "the OAuth reading goes with the login"
    );
    assert!(
        !stores.usage_status.lock().unwrap().contains_key("acct"),
        "the OAuth status goes with the login"
    );
    assert!(
        !stores.poll_streaks.lock().unwrap().contains_key("acct"),
        "the OAuth streak goes with the login"
    );
    assert!(
        !stores
            .last_fetched
            .lock()
            .unwrap()
            .contains_key(&FetchLeg::OAuth.key(name.clone())),
        "the OAuth cadence stamp goes with the login"
    );
}

/// An own change site's forget plus a later reload compare advances the epoch
/// exactly once: the applied forget refreshes the snapshot, so the compare
/// finds no diff and does not forget the same change a second time.
#[test]
fn an_own_change_is_forgotten_once_across_a_reload_compare() {
    use crate::profile_cache::USAGE_CACHE_FILE;
    use crate::usage::{Half, apply_pending_forgets, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    let mut config = inactive_config(profile);
    clear_profile_credentials(&mut config, &name).expect("log out");
    apply_pending_forgets(&stores);
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "the change site's own forget bumped the epoch once"
    );

    reload_and_forget(&stores, std::slice::from_ref(&name));
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "the reload compare must not forget the process's own change a second time"
    );
}

/// The compare takes this process's pending forgets and applies each once, so a
/// change site that noted (but did not yet apply) its forget is forgotten
/// exactly once even when the compare runs before the site's own drain.
#[test]
fn the_compare_drains_pending_forgets_before_comparing() {
    use crate::profile_cache::USAGE_CACHE_FILE;
    use crate::usage::{Half, apply_pending_forgets, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    // The change site notes the forget but does NOT apply it.
    let mut config = inactive_config(profile);
    clear_profile_credentials(&mut config, &name).expect("log out");

    reload_and_forget(&stores, std::slice::from_ref(&name));
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "the compare forgets the noted forget exactly once"
    );
    // A further drain must find the queue empty: the compare itself applied the
    // noted forget, so nothing stayed queued to forget the change a second time.
    apply_pending_forgets(&stores);
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "nothing stayed queued to forget the change a second time"
    );
}

/// A compare over a torn `credentials.json` forgets nothing.
#[test]
fn a_compare_over_a_torn_credentials_file_forgets_nothing() {
    use crate::profile_cache::USAGE_CACHE_FILE;
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    crate::profile_cache::write_profile_cache(
        &name,
        USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    let cred_path = crate::profile::profile_subpath(&name, "credentials.json").expect("path");
    std::fs::write(&cred_path, r#"{"claudeAiOauth":"#).expect("write torn credentials");

    reload_and_forget(&stores, std::slice::from_ref(&name));

    assert!(
        stores.usage.lock().unwrap().contains_key("acct"),
        "a torn credentials.json forgets nothing"
    );
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base,
        "the epoch does not move on a torn credentials.json"
    );
}

/// A compare over a torn codex `auth.json` forgets nothing.
#[test]
fn a_compare_over_a_torn_codex_auth_file_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("cx");
    crate::testutil::write_codex_roster(&["cx"]);
    let auth_path = crate::profile::profile_subpath(&name, "auth.json").expect("auth path");
    std::fs::create_dir_all(auth_path.parent().expect("profile dir")).expect("mkdir profile");
    std::fs::write(
        &auth_path,
        r#"{"tokens":{"account_id":"codex-A","access_token":"t"}}"#,
    )
    .expect("write auth.json");

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    stores.usage.lock().unwrap().insert(
        "cx".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 9.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let base = epoch_value(&name, Half::Codex);

    std::fs::write(&auth_path, r#"{"tokens":{"account_id":"codex-"#).expect("write torn auth");

    reload_and_forget(&stores, &[]);

    assert!(
        stores.usage.lock().unwrap().contains_key("cx"),
        "a torn auth.json forgets nothing"
    );
    assert_eq!(
        epoch_value(&name, Half::Codex),
        base,
        "the epoch does not move on a torn auth.json"
    );
}

/// After a compare over a torn `credentials.json`, writing the same token back
/// whole and comparing again forgets nothing: the skipped half kept its
/// snapshot value rather than being overwritten with "no credential".
#[test]
fn a_compare_over_a_torn_credentials_file_then_a_whole_rewrite_forgets_nothing() {
    use crate::profile_cache::USAGE_CACHE_FILE;
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    crate::profile_cache::write_profile_cache(
        &name,
        USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    let cred_path = crate::profile::profile_subpath(&name, "credentials.json").expect("path");
    std::fs::write(&cred_path, r#"{"claudeAiOauth":"#).expect("write torn credentials");
    reload_and_forget(&stores, std::slice::from_ref(&name));

    // The torn read skipped the OAuth half; write the same token back whole.
    save_profile(&profile).expect("write the token back whole");
    reload_and_forget(&stores, std::slice::from_ref(&name));

    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base,
        "the skipped half kept its snapshot value, so the whole rewrite is not a change"
    );
}

/// After a compare over a torn codex `auth.json`, writing the same account back
/// whole and comparing again forgets nothing: the skipped half kept its
/// snapshot value rather than being overwritten with "no credential".
#[test]
fn a_compare_over_a_torn_codex_auth_file_then_a_whole_rewrite_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("cx");
    crate::testutil::write_codex_roster(&["cx"]);
    let auth_path = crate::profile::profile_subpath(&name, "auth.json").expect("auth path");
    std::fs::create_dir_all(auth_path.parent().expect("profile dir")).expect("mkdir profile");
    let whole = r#"{"tokens":{"account_id":"codex-A","access_token":"t"}}"#;
    std::fs::write(&auth_path, whole).expect("write auth.json");

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    stores.usage.lock().unwrap().insert(
        "cx".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 9.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let base = epoch_value(&name, Half::Codex);

    std::fs::write(&auth_path, r#"{"tokens":{"account_id":"codex-"#).expect("write torn auth");
    reload_and_forget(&stores, &[]);

    // The torn read skipped the codex half; write the same account back whole.
    std::fs::write(&auth_path, whole).expect("rewrite auth.json whole");
    reload_and_forget(&stores, &[]);

    assert_eq!(
        epoch_value(&name, Half::Codex),
        base,
        "the skipped codex half kept its snapshot value, so the whole rewrite is not a change"
    );
}

/// A drain overlapping a torn `credentials.json` leaves the snapshot half as it
/// was: `forget_memory` reads through the unreadable-aware reader and skips the
/// refresh rather than storing "no credential".
#[test]
fn a_drain_over_a_torn_credentials_file_leaves_the_snapshot_half() {
    use crate::usage::{Half, apply_pending_forgets, note_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    let seeded = stores
        .snapshot
        .lock()
        .unwrap()
        .get("acct")
        .unwrap()
        .oauth
        .clone();

    let cred_path = crate::profile::profile_subpath(&name, "credentials.json").expect("path");
    std::fs::write(&cred_path, r#"{"claudeAiOauth":"#).expect("write torn credentials");

    note_forget(&name, Half::OAuth);
    apply_pending_forgets(&stores);

    assert_eq!(
        stores.snapshot.lock().unwrap().get("acct").unwrap().oauth,
        seeded,
        "a torn identity file leaves the snapshot half untouched, never 'no credential'"
    );
}

/// A compare over a torn profile `config.toml` marks the third-party half
/// unreadable and forgets nothing.
#[test]
fn a_compare_over_a_torn_profile_config_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("tp");
    let profile = hybrid_profile(
        "tp",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key-A"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["tp"]);

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    stores.third_party_usage.lock().unwrap().insert(
        "tp".to_string(),
        crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]),
    );
    let base = epoch_value(&name, Half::ThirdParty);

    let cfg_path = crate::profile::profile_subpath(&name, "config.toml").expect("path");
    std::fs::write(&cfg_path, "not = [valid toml").expect("write torn config");

    reload_and_forget(&stores, std::slice::from_ref(&name));

    assert!(
        stores.third_party_usage.lock().unwrap().contains_key("tp"),
        "a torn config.toml forgets nothing"
    );
    assert_eq!(
        epoch_value(&name, Half::ThirdParty),
        base,
        "the epoch does not move on a torn config.toml"
    );
}

/// A failed codex roster read keeps the previous snapshot's codex names, so a
/// codex-only name is not evicted as vanished on a torn roster.
#[test]
fn a_failed_codex_roster_read_keeps_the_previous_codex_names() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("cx");
    crate::testutil::write_codex_roster(&["cx"]);
    let auth_path = crate::profile::profile_subpath(&name, "auth.json").expect("auth path");
    std::fs::create_dir_all(auth_path.parent().expect("profile dir")).expect("mkdir profile");
    std::fs::write(
        &auth_path,
        r#"{"tokens":{"account_id":"codex-A","access_token":"t"}}"#,
    )
    .expect("write auth.json");

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    stores.usage.lock().unwrap().insert(
        "cx".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 9.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    let base = epoch_value(&name, Half::Codex);

    let roster_path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("codex-profiles.toml");
    std::fs::write(&roster_path, "not = [valid toml").expect("write torn roster");

    reload_and_forget(&stores, &[]);

    assert!(
        stores.usage.lock().unwrap().contains_key("cx"),
        "a failed roster read keeps the previous codex names, so the codex reading stays"
    );
    assert_eq!(
        epoch_value(&name, Half::Codex),
        base,
        "a failed roster read forgets no codex names on a guess"
    );
}

/// A proven same-account re-login through the real install path leaves no gap
/// where a compare reads the anchor absent over a present login: a compare run
/// between the credentials write and the anchor write forgets nothing.
#[test]
fn a_same_account_relogin_through_the_install_path_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    // The hook runs this process's compare between the install's credentials
    // write and its anchor write (inside the install's hold). The
    // compare runs on its own thread, like a real second process: the install
    // thread holds the state flock, which ranks above the compare's epoch, so
    // an in-thread compare would invert the lock order.
    let hook_stores = std::sync::Arc::new(stores);
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::usage::set_compare_hook(
        "acct",
        std::sync::Arc::new({
            let stores = hook_stores.clone();
            let ran = hook_ran.clone();
            move || {
                ran.store(true, std::sync::atomic::Ordering::SeqCst);
                let stores = stores.clone();
                std::thread::spawn(move || {
                    reload_and_forget(&stores, std::slice::from_ref(&ProfileName::from("acct")));
                })
                .join()
                .expect("the compare thread runs to completion");
            }
        }),
    );

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        login_snapshot("access-A-again", Some("uuid-A")),
    )
    .expect("overwrite in place");

    assert!(
        hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "the in-hold compare hook ran"
    );
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base,
        "a same-account re-login re-anchors the same uuid, so the in-hold compare forgets nothing"
    );
}

/// A same-account re-login through `capture_into_profile` onto an orphan dir
/// holding that account's login refuses before it installs anything, so no
/// compare runs in the hold and nothing is forgotten.
#[test]
fn a_same_account_capture_through_the_install_path_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    // Same two-process shape as the overwrite hook test: the hook runs this
    // process's compare between the credentials write and the anchor write,
    // inside the install's hold, on its own thread.
    let hook_stores = std::sync::Arc::new(stores);
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::usage::set_compare_hook(
        "acct",
        std::sync::Arc::new({
            let stores = hook_stores.clone();
            let ran = hook_ran.clone();
            move || {
                ran.store(true, std::sync::atomic::Ordering::SeqCst);
                let stores = stores.clone();
                std::thread::spawn(move || {
                    reload_and_forget(&stores, std::slice::from_ref(&ProfileName::from("acct")));
                })
                .join()
                .expect("the compare thread runs to completion");
            }
        }),
    );

    // The record goes and the dir stays: the orphan a crash before the record
    // landed leaves, which is the account a create under this name meets.
    crate::profile::save_app_state(&AppState::default()).expect("drop the record");
    let mut config = AppConfig {
        state: AppState {
            active_profile: Some("someone-else".into()),
            ..AppState::default()
        },
        profiles: vec![],
    };
    // The orphan's login is no account's, so the create refuses before it
    // installs anything: no compare runs inside a hold it never takes.
    capture_into_profile(
        &mut config,
        "acct".to_string(),
        Default::default(),
        None,
        login_snapshot("access-A-again", Some("uuid-A")),
    )
    .expect_err("an orphan login refuses the capture");

    assert!(
        !hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "no install reached the in-hold compare"
    );
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base,
        "a refused capture forgets nothing"
    );
}

/// A same-account re-login through `create_profile_from_login` onto an orphan
/// dir holding that account's login refuses before it installs anything, so
/// no compare runs in the hold and nothing is forgotten.
#[test]
fn a_same_account_create_through_the_install_path_forgets_nothing() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    let hook_stores = std::sync::Arc::new(stores);
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    crate::usage::set_compare_hook(
        "acct",
        std::sync::Arc::new({
            let stores = hook_stores.clone();
            let ran = hook_ran.clone();
            move || {
                ran.store(true, std::sync::atomic::Ordering::SeqCst);
                let stores = stores.clone();
                std::thread::spawn(move || {
                    reload_and_forget(&stores, std::slice::from_ref(&ProfileName::from("acct")));
                })
                .join()
                .expect("the compare thread runs to completion");
            }
        }),
    );

    let mut config = AppConfig {
        state: AppState {
            active_profile: Some("someone-else".into()),
            ..AppState::default()
        },
        profiles: vec![],
    };
    // The orphan's login is no account's, so the create refuses before it
    // installs anything: no compare runs inside a hold it never takes.
    create_profile_from_login(
        &mut config,
        "acct".to_string(),
        Default::default(),
        None,
        oauth_pair("access-A-again"),
        Some(AccountId::from("uuid-A")),
        None,
    )
    .expect_err("an orphan login refuses the create");

    assert!(
        !hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "no install reached the in-hold compare"
    );
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base,
        "a refused create forgets nothing"
    );
}

/// A taken forget for a name that has since been deleted (absent from the
/// identity read set) sets its snapshot half to "no credential", so the
/// vanished arm does not forget it a second time: one forget.
#[test]
fn a_deleted_names_taken_forget_is_forgotten_once() {
    use crate::usage::{Half, epoch_value, note_forget, reload_and_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("gone");
    let profile = hybrid_profile("gone", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["gone"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "gone", 90_000);
    let base = epoch_value(&name, Half::OAuth);

    // Queue this process's own forget, then delete the profile out from under
    // it: the name leaves the config and its dir, so the identity read set no
    // longer holds it.
    note_forget(&name, Half::OAuth);
    crate::profile::save_app_state(&AppState {
        profiles: vec![],
        ..AppState::default()
    })
    .expect("persist the delete");
    std::fs::remove_dir_all(crate::profile::profile_dir(&name).expect("profile dir"))
        .expect("remove the profile dir");

    reload_and_forget(&stores, &[]);
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "the taken forget runs exactly once"
    );
}

/// An own rename moves the snapshot entry with the memory entries, so the
/// next compare over the new name forgets nothing (the identity rode the dir).
#[test]
fn an_own_rename_moves_the_snapshot_entry() {
    use crate::usage::{Half, apply_pending_forgets, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let old = ProfileName::from("acct");
    let new = ProfileName::from("acct-renamed");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);

    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&old));
    seed_oauth_memory(&stores, "acct", 90_000);
    let base = epoch_value(&new, Half::OAuth);

    let mut config = inactive_config(profile);
    rename_profile(&mut config, &old, &new, &rotation_guard("acct")).expect("rename");
    apply_pending_forgets(&stores);

    reload_and_forget(&stores, std::slice::from_ref(&new));
    assert_eq!(
        epoch_value(&new, Half::OAuth),
        base,
        "the rename moved the snapshot entry, so the compare over the new name forgets nothing"
    );
}

/// A key edit forgets the old provider's reading, status and streak and
/// drops the third-party disk cache, while the hybrid's OAuth leg stays.
#[test]
fn a_key_edit_forgets_the_old_provider_reading_and_keeps_the_oauth_leg() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::{FetchLeg, apply_pending_forgets};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("hybrid");
    let profile = hybrid_profile(
        "hybrid",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("old-key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["hybrid"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    // Third-party disk cache (the provider reading) + OAuth disk cache (the
    // OAuth leg's), so the forget must drop only the provider one.
    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let oauth_info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 10.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &oauth_info,
    );

    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "hybrid", 90_000);
    // Plant the provider reading/status/streak by hand (the third-party seed
    // needs a work list; these entries are what the forget must clear).
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), stats.clone());
    stores
        .third_party_status
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), crate::usage::FetchStatus::AuthExpired);
    stores
        .third_party_streaks
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), 9);

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.z.ai/api/anthropic".to_string());
        *api_key = Some("new-key".to_string());
    })
    .expect("re-key");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the provider disk cache goes with the old key"
    );
    assert!(
        !stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the old provider reading goes with the key"
    );
    assert!(
        !stores
            .third_party_status
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the old provider status goes with the key"
    );
    assert!(
        !stores
            .third_party_streaks
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the old provider streak goes with the key"
    );
    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(
            &name,
            crate::profile_cache::USAGE_CACHE_FILE
        )
        .is_some(),
        "the OAuth disk cache stays through a key edit"
    );
    assert!(
        stores.usage.lock().unwrap().contains_key("hybrid"),
        "the OAuth reading stays through a key edit"
    );
    assert!(
        stores.usage_status.lock().unwrap().contains_key("hybrid"),
        "the OAuth status stays through a key edit"
    );
    assert!(
        stores
            .last_fetched
            .lock()
            .unwrap()
            .contains_key(&FetchLeg::OAuth.key(name.clone())),
        "the OAuth cadence stamp stays through a key edit"
    );
}

/// A proven same-account re-login (the anchor re-seeds the SAME uuid) and a
/// no-op re-save forget nothing — on disk or in memory, the `/profile` stamp
/// included. A probe body (the normal interactive login) must not seed a
/// plan-only cache over the live windows either.
#[test]
fn a_proven_same_account_relogin_forgets_nothing() {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let resets_at = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + 3600);
    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(resets_at.clone()),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    crate::profile_cache::write_profile_cache(&name, PROFILE_FETCHED_CACHE_FILE, &123u64);
    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "acct", 90_000);

    // A fresh token for the SAME account uuid: the anchor is removed inside the
    // hold and re-seeded Proven with the same uuid after — not a change.
    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-B")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Proven(AccountId::from("uuid-A")),
            plan: Some(plan_for("uuid-A")),
        },
    )
    .expect("same-account re-login");
    apply_pending_forgets(&stores);

    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE);
    assert_eq!(
        disk.as_ref()
            .and_then(|u| u.five_hour.as_ref())
            .map(|w| (w.utilization, w.resets_at.as_deref())),
        Some((42.0, Some(resets_at.as_str()))),
        "a proven same-account re-login with a probe body keeps the on-disk 5h window"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_some(),
        "the /profile stamp survives a proven same-account re-login"
    );
    assert!(
        stores.usage.lock().unwrap().contains_key("acct"),
        "the OAuth reading survives a proven same-account re-login"
    );
    assert!(
        stores.usage_status.lock().unwrap().contains_key("acct"),
        "the OAuth status survives a proven same-account re-login"
    );
}

fn canceled_plan() -> crate::usage::PlanInfo {
    crate::usage::PlanInfo {
        tier: crate::usage::PlanTier::Free,
        subscription_status: Some("canceled".to_string()),
        ..crate::usage::PlanInfo::default()
    }
}

fn active_plan_for(account: &str) -> crate::usage::PlanInfo {
    crate::usage::PlanInfo {
        subscription_status: Some("active".to_string()),
        ..plan_for(account)
    }
}

/// Re-login `acct` as the same account over a usage cache holding `cached`, one
/// 5h window and an old mtime, with the login's probe reading `probe`. Runs
/// `before_login` with the usage-cache path once the fixture is seeded and
/// before the login, so a fault armed there sees only the login's own write.
/// Answers the mtime the cache was left with before the login, in epoch ms.
fn relogin_over_cached_plan(
    cached: crate::usage::PlanInfo,
    probe: crate::usage::PlanInfo,
    before_login: impl FnOnce(&std::path::Path),
) -> (HomeSandbox, ProfileName, u64) {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, profile_cache_path};

    let home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let info = crate::usage::UsageInfo {
        plan: Some(cached),
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: None,
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    crate::profile_cache::write_profile_cache(&name, PROFILE_FETCHED_CACHE_FILE, &123u64);
    let cache_path = profile_cache_path(&name, USAGE_CACHE_FILE).expect("the cache path");
    let dated_secs = 1_000_000u64;
    crate::testutil::set_mtime(
        &cache_path,
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(dated_secs),
    );
    before_login(&cache_path);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-B")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Proven(AccountId::from("uuid-A")),
            plan: Some(probe),
        },
    )
    .expect("same-account re-login");
    (home, name, dated_secs * 1000)
}

/// Resubscribing changes the plan and not the account, so a same-account
/// re-login must carry the plan its probe read: a cached `canceled` otherwise
/// keeps the account out of every walk until the next hourly `/profile` read.
/// Only the plan moves. The windows and the age they read as stay, and the
/// `/profile` clock lapses for the processes holding the old plan in memory.
#[test]
fn a_same_account_relogin_corrects_a_canceled_plan_and_keeps_the_windows() {
    use crate::profile_cache::{
        PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache, profile_cache_mtime_ms,
    };

    let (_home, name, dated_ms) =
        relogin_over_cached_plan(canceled_plan(), active_plan_for("uuid-A"), |_| {});

    let plan = seeded_plan("acct").expect("the cache keeps a plan");
    assert!(
        !plan.is_canceled(),
        "the login's own reading replaces the cached cancellation"
    );
    assert_eq!(plan.tier, crate::usage::PlanTier::Max(Some(5)));
    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the cache survives");
    assert_eq!(
        disk.five_hour.map(|w| w.utilization),
        Some(42.0),
        "only the plan moves"
    );
    assert_eq!(
        profile_cache_mtime_ms(&name, USAGE_CACHE_FILE),
        Some(dated_ms),
        "old windows must not read as fresh because the plan beside them changed"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_none(),
        "the /profile clock lapses, so a process holding the old plan re-reads it"
    );
}

/// A re-login whose probe agrees with the cached plan changes nothing, the
/// common case: the hourly clock keeps running.
#[test]
fn a_same_account_relogin_on_an_unchanged_plan_keeps_the_stamp() {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, load_profile_cache};

    let (_home, name, _) =
        relogin_over_cached_plan(active_plan_for("uuid-A"), active_plan_for("uuid-A"), |_| {});

    assert!(load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_some());
}

/// A probe plan paired with another account is not this login's plan, the
/// same refusal the new-account seed makes.
#[test]
fn a_same_account_relogin_ignores_a_plan_paired_with_another_account() {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, load_profile_cache};

    let (_home, name, _) =
        relogin_over_cached_plan(canceled_plan(), active_plan_for("uuid-B"), |_| {});

    assert!(
        seeded_plan("acct").is_some_and(|plan| plan.is_canceled()),
        "another account's plan never lands"
    );
    assert!(load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_some());
}

/// A status change alone is a disagreement: every walk excludes on the status,
/// so a probe reading `active` over a cached `canceled` corrects the plan on an
/// unchanged tier, keeping the windows and the file date and lapsing the clock.
#[test]
fn a_same_account_relogin_corrects_a_status_change_on_an_unchanged_tier() {
    use crate::profile_cache::{
        PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache, profile_cache_mtime_ms,
    };

    let cached = crate::usage::PlanInfo {
        subscription_status: Some("canceled".to_string()),
        ..active_plan_for("uuid-A")
    };
    let (_home, name, dated_ms) =
        relogin_over_cached_plan(cached, active_plan_for("uuid-A"), |_| {});

    let plan = seeded_plan("acct").expect("the cache keeps a plan");
    assert!(
        !plan.is_canceled(),
        "the login's own reading replaces the cached cancellation"
    );
    assert_eq!(
        plan.tier,
        crate::usage::PlanTier::Max(Some(5)),
        "the tier never moved"
    );
    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the cache survives");
    assert_eq!(
        disk.five_hour.map(|w| w.utilization),
        Some(42.0),
        "only the plan moves"
    );
    assert_eq!(
        profile_cache_mtime_ms(&name, USAGE_CACHE_FILE),
        Some(dated_ms),
        "the file keeps its date"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_none(),
        "the /profile clock lapses on a status-only disagreement"
    );
}

/// A tier change alone is a disagreement too: a probe reading a different tier
/// over the same `active` status corrects the plan, keeping the windows and the
/// file date and lapsing the clock.
#[test]
fn a_same_account_relogin_corrects_a_tier_change_on_an_unchanged_status() {
    use crate::profile_cache::{
        PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache, profile_cache_mtime_ms,
    };

    let cached = crate::usage::PlanInfo {
        tier: crate::usage::PlanTier::Pro,
        ..active_plan_for("uuid-A")
    };
    let (_home, name, dated_ms) =
        relogin_over_cached_plan(cached, active_plan_for("uuid-A"), |_| {});

    let plan = seeded_plan("acct").expect("the cache keeps a plan");
    assert_eq!(
        plan.tier,
        crate::usage::PlanTier::Max(Some(5)),
        "the login's own reading replaces the cached tier"
    );
    assert_eq!(
        plan.subscription_status.as_deref(),
        Some("active"),
        "the status never moved"
    );
    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the cache survives");
    assert_eq!(
        disk.five_hour.map(|w| w.utilization),
        Some(42.0),
        "only the plan moves"
    );
    assert_eq!(
        profile_cache_mtime_ms(&name, USAGE_CACHE_FILE),
        Some(dated_ms),
        "the file keeps its date"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_none(),
        "the /profile clock lapses on a tier-only disagreement"
    );
}

/// A correction whose cache write fails still lapses the `/profile` clock, so
/// the next read re-anchors the plan: the failed write leaves the cached
/// cancellation on disk, and the lapse is what makes that temporary.
#[test]
fn a_correction_whose_write_fails_still_lapses_the_profile_clock() {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, load_profile_cache};

    let (_home, name, _dated_ms) = relogin_over_cached_plan(
        canceled_plan(),
        active_plan_for("uuid-A"),
        crate::profile::fail_next_dating,
    );

    assert!(
        seeded_plan("acct").is_some_and(|plan| plan.is_canceled()),
        "the failed write leaves the cached cancellation on disk"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_none(),
        "a correction whose write failed still lapses the /profile clock"
    );
}

/// A hybrid's OAuth log out forgets the OAuth half alone — the provider
/// reading stays, on disk and in memory.
#[test]
fn a_hybrid_oauth_log_out_keeps_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("hybrid");
    let profile = hybrid_profile(
        "hybrid",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["hybrid"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), stats.clone());
    stores
        .third_party_status
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), crate::usage::FetchStatus::Fresh);

    let mut config = inactive_config(profile);
    clear_profile_credentials(&mut config, &name).expect("log out");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
        "the OAuth disk cache goes with the login"
    );
    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_some(),
        "the provider disk cache stays through an OAuth log out"
    );
    assert!(
        stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the provider reading stays through an OAuth log out"
    );
    assert!(
        stores
            .third_party_status
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the provider status stays through an OAuth log out"
    );
}

/// A rename moves the reading to the new name in memory.
#[test]
fn renaming_an_account_moves_its_readings() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("old");
    let profile = hybrid_profile(
        "old",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["old"]);
    let stores = empty_memory_stores();
    // Plant the readings directly: the rename move is a memory move, and the
    // seed path would need a disk cache this test does not write.
    stores.usage.lock().unwrap().insert(
        "old".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(
                    crate::usage::now_epoch_secs() + 3600,
                )),
            }),
            ..Default::default()
        },
    );
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("old".to_string(), crate::testutil::stats_with_bars(vec![]));

    let mut config = inactive_config(profile);
    let rotation = crate::actions::rotation_guard_for_mutation(&name).expect("rotation guard");
    rename_profile(&mut config, &name, &ProfileName::from("new"), &rotation).expect("rename");
    apply_pending_forgets(&stores);

    assert!(
        !stores.usage.lock().unwrap().contains_key("old"),
        "the old name's reading moves away"
    );
    assert!(
        stores.usage.lock().unwrap().contains_key("new"),
        "the reading moves under the new name"
    );
    assert!(
        !stores.third_party_usage.lock().unwrap().contains_key("old"),
        "the old name's provider reading moves away"
    );
    assert!(
        stores.third_party_usage.lock().unwrap().contains_key("new"),
        "the provider reading moves under the new name"
    );
}

/// Blanking the api key forgets the provider's reading, status and streak in
/// this process and drops the third-party disk cache, through the real
/// `clear_profile_api_key` → `edit_profile_endpoint` path.
#[test]
fn an_api_key_log_out_forgets_the_provider_reading_and_disk_cache() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::{FetchStatus, apply_pending_forgets};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("api-acct");
    let profile = Profile::new(
        "api-acct".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["api-acct"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("api-acct".to_string(), stats.clone());
    stores
        .third_party_status
        .lock()
        .unwrap()
        .insert("api-acct".to_string(), FetchStatus::Fresh);
    stores
        .third_party_streaks
        .lock()
        .unwrap()
        .insert("api-acct".to_string(), 7);

    let mut config = inactive_config(profile);
    clear_profile_api_key(&mut config, &name).expect("log out the key");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the provider disk cache goes with the key"
    );
    assert!(
        !stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("api-acct"),
        "the provider reading goes with the key"
    );
    assert!(
        !stores
            .third_party_status
            .lock()
            .unwrap()
            .contains_key("api-acct"),
        "the provider status goes with the key"
    );
    assert!(
        !stores
            .third_party_streaks
            .lock()
            .unwrap()
            .contains_key("api-acct"),
        "the provider streak goes with the key"
    );
}

/// Storing a NEW Alibaba console session forgets the reading the OLD
/// session filled.
#[test]
fn a_console_change_forgets_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("ali");
    let mut profile = Profile::new(
        "ali".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-key".to_string()),
    );
    profile.console = Some(crate::profile::ConsoleCredential {
        token: "console-token-old".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["ali"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("ali".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    store_console_login(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        crate::profile::ConsoleCredential {
            token: "console-token-new".to_string(),
            site: crate::profile::ConsoleSite::International,
            region: "ap-southeast-1".to_string(),
        },
    )
    .expect("store the new console session");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the provider disk cache goes with the old console session"
    );
    assert!(
        !stores.third_party_usage.lock().unwrap().contains_key("ali"),
        "the provider reading goes with the old console session"
    );
}

/// Moving the endpoint to another provider (same key) forgets the old
/// provider's reading.
#[test]
fn a_provider_change_forgets_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("prov");
    let profile = Profile::new(
        "prov".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["prov"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("prov".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.deepseek.com/anthropic".to_string());
        *api_key = Some("key".to_string());
    })
    .expect("repoint to another provider");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the provider disk cache goes with the old provider"
    );
    assert!(
        !stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("prov"),
        "the provider reading goes with the old provider"
    );
}

/// An inference-key edit keeps the console-read usage (the console session
/// alone is Alibaba's usage identity), on disk and in memory.
#[test]
fn an_alibaba_key_edit_keeps_the_console_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("ali");
    let mut profile = Profile::new(
        "ali".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-old".to_string()),
    );
    profile.console = Some(crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["ali"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("ali".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url =
            Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string());
        *api_key = Some("sk-new".to_string());
    })
    .expect("edit the inference key");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_some(),
        "the console-read disk cache survives an inference-key edit"
    );
    assert!(
        stores.third_party_usage.lock().unwrap().contains_key("ali"),
        "the console reading survives an inference-key edit"
    );
}

/// A base_url edit over the SAME provider and key keeps the reading — the
/// fetch sends the same key to the same provider.
#[test]
fn a_same_provider_base_url_edit_keeps_the_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("prov");
    let profile = Profile::new(
        "prov".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["prov"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("prov".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.z.ai/api/anthropic/v2".to_string());
        *api_key = Some("key".to_string());
    })
    .expect("edit the base_url");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_some(),
        "the disk cache survives a same-provider base_url edit"
    );
    assert!(
        stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("prov"),
        "the reading survives a same-provider base_url edit"
    );
}

/// A generic endpoint's base_url edit forgets the old reading (the resolved
/// base_url is part of its identity).
#[test]
fn a_generic_base_url_edit_forgets_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("gw");
    let profile = Profile::new(
        "gw".to_string(),
        Some("https://gw-a.example/v1".to_string()),
        Some("key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["gw"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("gw".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://gw-b.example/v1".to_string());
        *api_key = Some("key".to_string());
    })
    .expect("edit the generic base_url");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the generic disk cache goes with the old base_url"
    );
    assert!(
        !stores.third_party_usage.lock().unwrap().contains_key("gw"),
        "the generic reading goes with the old base_url"
    );
}

/// A keyless OAuth account whose stored `base_url` names Alibaba runs on its
/// login (the effective base_url drops the url), so it holds no third-party
/// half. Re-saving that same endpoint changes nothing it reads, so its
/// third-party epoch must not move: both sides of the compare read the
/// effective base_url.
#[test]
fn an_unchanged_endpoint_save_on_a_keyless_oauth_account_forgets_nothing() {
    use crate::usage::{Half, apply_pending_forgets, epoch_value};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("ali-oauth");
    let url = "https://token-plan.ap-southeast-1.maas.aliyuncs.com";
    let profile = hybrid_profile("ali-oauth", "access-A", url, None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["ali-oauth"]);
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    let base = epoch_value(&name, Half::ThirdParty);

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some(url.to_string());
        *api_key = None;
    })
    .expect("re-save the same endpoint");
    apply_pending_forgets(&stores);

    assert_eq!(
        epoch_value(&name, Half::ThirdParty),
        base,
        "a third-party half the account never had is not forgotten"
    );
}

/// A generic endpoint's key edit over the SAME base_url forgets the old
/// reading (the key is what its fetch sends).
#[test]
fn a_generic_key_edit_forgets_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("gw");
    let profile = Profile::new(
        "gw".to_string(),
        Some("https://gw.example/v1".to_string()),
        Some("old-key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["gw"]);

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("gw".to_string(), stats.clone());

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://gw.example/v1".to_string());
        *api_key = Some("new-key".to_string());
    })
    .expect("edit the generic key");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_none(),
        "the generic disk cache goes with the old key"
    );
    assert!(
        !stores.third_party_usage.lock().unwrap().contains_key("gw"),
        "the generic reading goes with the old key"
    );
}

/// A key edit forgets the throughput record (the delegates now run on
/// a different key).
#[test]
fn a_key_edit_forgets_the_throughput_record() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("thr");
    let profile = Profile::new(
        "thr".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("old-key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["thr"]);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::throughput::THROUGHPUT_CACHE_FILE,
        &serde_json::json!({"spent": 1}),
    );
    let stores = empty_memory_stores();

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.z.ai/api/anthropic".to_string());
        *api_key = Some("new-key".to_string());
    })
    .expect("re-key");
    apply_pending_forgets(&stores);

    assert!(
        crate::profile_cache::load_profile_cache::<serde_json::Value>(
            &name,
            crate::throughput::THROUGHPUT_CACHE_FILE
        )
        .is_none(),
        "the throughput record goes with the key"
    );
}

/// A hybrid's OAuth log out keeps the throughput record while the delegates
/// still run on the key: `clear_profile_credentials` leaves the throughput half
/// unchanged. A `throughput: true` plan would drop the record; this test pins
/// the keep.
#[test]
fn a_hybrid_oauth_log_out_keeps_the_throughput_record() {
    use crate::profile_cache::load_profile_cache;
    use crate::throughput::THROUGHPUT_CACHE_FILE;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("hy");
    let profile = hybrid_profile(
        "hy",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("sk-key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["hy"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    crate::profile_cache::write_profile_cache(
        &name,
        THROUGHPUT_CACHE_FILE,
        &serde_json::json!({"spent": 1}),
    );
    let stores = empty_memory_stores();

    let mut config = inactive_config(profile);
    clear_profile_credentials(&mut config, &name).expect("log out");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<serde_json::Value>(&name, THROUGHPUT_CACHE_FILE).is_some(),
        "the throughput record survives the OAuth log out while the delegates still run on the key"
    );
}

/// An OAuth login on an endpoint no provider claims, with no key or env token:
/// the bearer leak guard keeps delegates off that endpoint, so they run on the
/// login and the throughput identity is the login's on BOTH sides of a change.
/// A no-op endpoint re-save keeps the record; a log out drops it (the login the
/// record was measured on is gone).
#[test]
fn the_throughput_identity_reads_the_effective_endpoint_on_both_sides() {
    use crate::profile_cache::load_profile_cache;
    use crate::throughput::THROUGHPUT_CACHE_FILE;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("oe");
    let url = "https://llm.example.internal";
    let profile = hybrid_profile("oe", "access-A", url, None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["oe"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    let record = || {
        crate::profile_cache::write_profile_cache(
            &name,
            THROUGHPUT_CACHE_FILE,
            &serde_json::json!({"spent": 1}),
        );
    };
    let has_record =
        || load_profile_cache::<serde_json::Value>(&name, THROUGHPUT_CACHE_FILE).is_some();
    let stores = empty_memory_stores();
    let mut config = inactive_config(profile);

    record();
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some(url.to_string());
        *api_key = None;
    })
    .expect("no-op endpoint re-save");
    apply_pending_forgets(&stores);
    assert!(
        has_record(),
        "a no-op re-save keeps the record: the delegates still run on the same login"
    );

    record();
    clear_profile_credentials(&mut config, &name).expect("log out");
    apply_pending_forgets(&stores);
    assert!(
        !has_record(),
        "the log out removes the login the record was measured on, so the record goes"
    );
}

/// Re-saving the SAME stored chain (an api re-key's Unchanged anchor) forgets
/// nothing on disk or in memory.
#[test]
fn a_no_op_resave_forgets_nothing() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "acct", 90_000);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: None,
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unchanged,
            plan: None,
        },
    )
    .expect("no-op re-save");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_some(),
        "the OAuth disk cache survives a no-op re-save"
    );
    assert!(
        stores.usage.lock().unwrap().contains_key("acct"),
        "the OAuth reading survives a no-op re-save"
    );
}

/// An anchor appearing over an UNCHANGED stored token (the `/profile`
/// backfill) forgets nothing.
#[test]
fn an_anchor_backfill_forgets_nothing() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    // No `seed_login_anchor`: the profile is unanchored, as a backfill finds it.

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "acct", 90_000);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-A")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Proven(AccountId::from("uuid-A")),
            plan: None,
        },
    )
    .expect("backfill the anchor");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_some(),
        "the OAuth disk cache survives an anchor backfill over the same token"
    );
    assert!(
        stores.usage.lock().unwrap().contains_key("acct"),
        "the OAuth reading survives an anchor backfill over the same token"
    );
}

/// An unproven capture of another account over an anchored profile forgets
/// the OAuth half (the anchor is removed while a login stays).
#[test]
fn an_unproven_capture_over_an_anchored_profile_forgets_the_oauth_reading() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    let stores = empty_memory_stores();
    seed_oauth_memory(&stores, "acct", 90_000);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-B")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("capture account B");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
        "the OAuth disk cache goes with the displaced anchor"
    );
    assert!(
        !stores.usage.lock().unwrap().contains_key("acct"),
        "the OAuth reading goes with the displaced anchor"
    );
}

/// A hybrid's OAuth re-login forgets the OAuth half alone — the provider
/// reading stays, on disk and in memory.
#[test]
fn a_hybrid_oauth_relogin_keeps_the_provider_reading() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache};
    use crate::providers::ThirdPartyStats;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("hybrid");
    let profile = hybrid_profile(
        "hybrid",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["hybrid"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    let stats = crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 80.0)]);
    crate::profile_cache::write_profile_cache(&name, THIRD_PARTY_CACHE_FILE, &stats);
    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), stats.clone());
    stores
        .third_party_status
        .lock()
        .unwrap()
        .insert("hybrid".to_string(), crate::usage::FetchStatus::Fresh);
    seed_oauth_memory(&stores, "hybrid", 90_000);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-B")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("re-login");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
        "the OAuth disk cache goes with the login"
    );
    assert!(
        load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE).is_some(),
        "the provider disk cache stays through an OAuth re-login"
    );
    assert!(
        stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the provider reading stays through an OAuth re-login"
    );
    assert!(
        stores
            .third_party_status
            .lock()
            .unwrap()
            .contains_key("hybrid"),
        "the provider status stays through an OAuth re-login"
    );
}

/// Deleting an account forgets BOTH halves in this process's memory (the
/// directory removal swept the disk).
#[test]
fn deleting_an_account_forgets_both_halves() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("gone");
    let profile = hybrid_profile(
        "gone",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["gone"]);
    let stores = empty_memory_stores();
    stores.usage.lock().unwrap().insert(
        "gone".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(
                    crate::usage::now_epoch_secs() + 3600,
                )),
            }),
            ..Default::default()
        },
    );
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("gone".to_string(), crate::testutil::stats_with_bars(vec![]));

    let mut config = inactive_config(profile);
    let rotation = crate::actions::rotation_guard_for_mutation(&name).expect("rotation guard");
    delete_profile(&mut config, &name, false, &rotation).expect("delete");
    apply_pending_forgets(&stores);

    assert!(
        !stores.usage.lock().unwrap().contains_key("gone"),
        "the OAuth reading goes with the deleted account"
    );
    assert!(
        !stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("gone"),
        "the provider reading goes with the deleted account"
    );
}

/// Recreating under a deleted name does not resurrect the old account's
/// reading.
#[test]
fn a_delete_then_recreate_forgets_the_old_reading() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("re");
    let profile = hybrid_profile(
        "re",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["re"]);
    let stores = empty_memory_stores();
    stores.usage.lock().unwrap().insert(
        "re".to_string(),
        crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(
                    crate::usage::now_epoch_secs() + 3600,
                )),
            }),
            ..Default::default()
        },
    );

    let mut config = inactive_config(profile);
    let rotation = crate::actions::rotation_guard_for_mutation(&name).expect("rotation guard");
    delete_profile(&mut config, &name, false, &rotation).expect("delete");
    apply_pending_forgets(&stores);

    capture_into_profile(
        &mut config,
        "re".to_string(),
        Default::default(),
        None,
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-B")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("recreate the name");
    apply_pending_forgets(&stores);

    assert!(
        !stores.usage.lock().unwrap().contains_key("re"),
        "the recreated name shows none of the old account's reading"
    );
}

/// A duplicate onto a reused name forgets that name's stale readings instead of
/// inheriting them; the target exists nowhere but this process's memory.
#[test]
fn duplicating_onto_a_reused_name_forgets_its_stale_readings() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let source = Profile::new(
        "dup-src".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("key-A".to_string()),
    );
    save_profile(&source).expect("save the source");
    crate::testutil::register_names(&["dup-src"]);
    let stores = empty_memory_stores();
    stores.third_party_usage.lock().unwrap().insert(
        "dup-tgt".to_string(),
        crate::testutil::stats_with_bars(vec![]),
    );

    // The target is off disk and off the disk roster; only its stale reading
    // sits in this process's memory.
    let mut config = AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("dup-src")],
            fallback_chain: vec![ProfileName::from("dup-src")],
            active_profile: Some(ProfileName::from("dup-src")),
            ..AppState::default()
        },
        profiles: vec![source],
    };
    let src_name = ProfileName::from("dup-src");
    duplicate_profile(&mut config, &src_name, "dup-tgt".to_string()).expect("duplicate");
    apply_pending_forgets(&stores);

    assert!(
        !stores
            .third_party_usage
            .lock()
            .unwrap()
            .contains_key("dup-tgt"),
        "the old provider reading goes with the reused name"
    );
}

/// A rename bumps the OLD name's epochs, so a stale in-flight seed or landing
/// under the old name writes nothing.
#[test]
fn a_rename_bumps_the_old_names_epochs() {
    use crate::usage::{Half, apply_pending_forgets, epoch_value};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("old");
    let profile = hybrid_profile(
        "old",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["old"]);
    let stores = empty_memory_stores();

    let mut config = inactive_config(profile);
    let rotation = crate::actions::rotation_guard_for_mutation(&name).expect("rotation guard");
    rename_profile(&mut config, &name, &ProfileName::from("new"), &rotation).expect("rename");
    apply_pending_forgets(&stores);

    assert_ne!(
        epoch_value(&name, Half::OAuth),
        0,
        "the old name's OAuth epoch moved"
    );
    assert_ne!(
        epoch_value(&name, Half::ThirdParty),
        0,
        "the old name's third-party epoch moved"
    );
    assert_ne!(
        epoch_value(&name, Half::Codex),
        0,
        "the old name's codex epoch moved"
    );
}

/// The `weekly_reset_kicks` entry rides a rename (old -> new) and drops when the
/// OAuth half forgets.
#[test]
fn a_rename_moves_and_a_forget_clears_the_weekly_reset_kicks_entry() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("old");
    let profile = hybrid_profile(
        "old",
        "access-A",
        "https://api.z.ai/api/anthropic",
        Some("key"),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["old"]);
    let stores = empty_memory_stores();
    stores
        .weekly_reset_kicks
        .lock()
        .unwrap()
        .insert(name.clone());

    let mut config = inactive_config(profile);
    let rotation = crate::actions::rotation_guard_for_mutation(&name).expect("rotation guard");
    rename_profile(&mut config, &name, &ProfileName::from("new"), &rotation).expect("rename");
    apply_pending_forgets(&stores);

    assert!(
        !stores.weekly_reset_kicks.lock().unwrap().contains(&name),
        "the old name's weekly_reset_kicks entry moves with the rename"
    );
    assert!(
        stores
            .weekly_reset_kicks
            .lock()
            .unwrap()
            .contains(&ProfileName::from("new")),
        "the new name holds the moved weekly_reset_kicks entry"
    );

    clear_profile_credentials(&mut config, &ProfileName::from("new")).expect("clear");
    apply_pending_forgets(&stores);

    assert!(
        !stores
            .weekly_reset_kicks
            .lock()
            .unwrap()
            .contains(&ProfileName::from("new")),
        "an OAuth forget drops the weekly_reset_kicks entry"
    );
}

/// A sibling's undrained forget must not leak into this test's drain: the
/// pending queue and the registered-stores flag reset with the home sandbox.
#[test]
fn an_undrained_forget_does_not_leak_into_the_next_sandbox() {
    use crate::usage::apply_pending_forgets;

    // Sandbox 1: a re-key notes a provider forget and never drains it.
    {
        let _home = HomeSandbox::new();
        let name = ProfileName::from("gw");
        let profile = Profile::new(
            "gw".to_string(),
            Some("https://gw.example/v1".to_string()),
            Some("old-key".to_string()),
        );
        save_profile(&profile).expect("save the profile");
        crate::testutil::register_names(&["gw"]);
        let _ = empty_memory_stores();
        let mut config = inactive_config(profile);
        edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
            *base_url = Some("https://gw.example/v1".to_string());
            *api_key = Some("new-key".to_string());
        })
        .expect("re-key");
        // The sandbox drop clears the queue the undrained forget left.
    }

    // Sandbox 2: a fresh reading under the same name survives the drain.
    {
        let _home = HomeSandbox::new();
        let stores = empty_memory_stores();
        stores
            .third_party_usage
            .lock()
            .unwrap()
            .insert("gw".to_string(), crate::testutil::stats_with_bars(vec![]));
        apply_pending_forgets(&stores);
        assert!(
            stores.third_party_usage.lock().unwrap().contains_key("gw"),
            "a sibling's undrained forget must not clear this test's reading"
        );
    }
}

/// A codex capture re-seeds the shared reading from its disk cache: the codex
/// forget clears the shared `usage`/`usage_status` entries, then restores
/// whatever `usage_cache.json` holds, so a same-name reading is not blanked
/// until its next fetch.
#[test]
fn a_codex_capture_reseeds_the_shared_reading_from_disk() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};
    use crate::usage::{FetchStatus, apply_pending_forgets};

    let home = HomeSandbox::new();
    write_operator_codex(&home, Some(OPERATOR_AUTH), None);
    let name = ProfileName::from("cx");
    let stores = empty_memory_stores();
    codex_login_capture("cx").expect("capture the codex account");

    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
    stores.usage.lock().unwrap().insert("cx".to_string(), info);
    stores
        .usage_status
        .lock()
        .unwrap()
        .insert("cx".to_string(), FetchStatus::Fresh);

    apply_pending_forgets(&stores);

    assert!(
        stores.usage.lock().unwrap().contains_key("cx"),
        "the shared reading comes back from its own cache after the codex forget"
    );
    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_some(),
        "the shared disk cache is the re-seed source"
    );
}

/// A codex account change forgets the shared reading on disk — a stored
/// `auth.json` with no account id and a captured one with one (and the reverse)
/// removes `usage_cache.json`, so the re-seed finds nothing to bring back.
#[test]
fn a_codex_account_change_forgets_the_shared_reading_on_disk() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};

    let name = ProfileName::from("cx");
    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..Default::default()
    };

    // Stored auth with no account id, captured one with one.
    {
        let home = HomeSandbox::new();
        write_operator_codex(&home, Some(OPERATOR_AUTH), None);
        crate::testutil::write_codex_roster(&["cx"]);
        crate::testutil::write_codex_store(
            "cx",
            r#"{ "tokens": {"id_token": "id.x", "access_token": "at.s", "refresh_token": "rt.s"}, "keep_me": 7 }"#,
        );
        crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
        codex_login_capture("cx").expect("capture the codex account");
        assert!(
            load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
            "the shared reading goes when the stored auth had no account id and the capture has one"
        );
    }

    // Stored auth with an account id, captured one with none.
    {
        let home = HomeSandbox::new();
        write_operator_codex(
            &home,
            Some(
                r#"{ "tokens": {"id_token": "id.x", "access_token": "at.x", "refresh_token": "rt.x"}, "auth_mode": "chatgpt" }"#,
            ),
            None,
        );
        crate::testutil::write_codex_roster(&["cx"]);
        crate::testutil::write_codex_store("cx", &crate::testutil::codex_auth_body("at.s", "rt.s"));
        crate::profile_cache::write_profile_cache(&name, USAGE_CACHE_FILE, &info);
        codex_login_capture("cx").expect("capture the codex account");
        assert!(
            load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
            "the shared reading goes when the stored auth had an account id and the capture has none"
        );
    }
}

/// A memory forget touches memory only: the durable `/profile` stamp survives —
/// `forget_disk(OAuth)` owns that file, never `forget_memory`.
#[test]
fn a_memory_forget_leaves_the_durable_profile_stamp_in_place() {
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, load_profile_cache};
    use crate::usage::{Half, apply_pending_forgets, note_forget};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let profile = hybrid_profile("acct", "access-A", "https://api.z.ai/api/anthropic", None);
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::profile_cache::write_profile_cache(&name, PROFILE_FETCHED_CACHE_FILE, &123u64);
    let stores = empty_memory_stores();
    note_forget(&name, Half::OAuth);
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_some(),
        "the durable /profile stamp survives a memory forget"
    );
}

/// The AFTER throughput identity reads credential presence off `credentials.json`,
/// never the in-memory `Profile` a caller may hold stale: a TUI holding a stale
/// login must not drop the throughput record on a no-op endpoint edit.
#[test]
fn an_endpoint_edit_reads_credential_presence_from_disk() {
    use crate::profile_cache::load_profile_cache;
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("stale");
    let mut profile = Profile::new(
        "stale".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        None,
    );
    // config.toml alone: no `credentials.json` on disk, so the stored identity
    // has no login. The in-memory profile then carries a login the CLI cleared.
    save_profile(&profile).expect("save config.toml without credentials");
    crate::testutil::register_names(&["stale"]);
    profile.credentials = Some(oauth_pair("access-A"));
    crate::profile_cache::write_profile_cache(
        &name,
        crate::throughput::THROUGHPUT_CACHE_FILE,
        &serde_json::json!({"spent": 1}),
    );
    let stores = empty_memory_stores();

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.z.ai/api/anthropic".to_string());
        *api_key = None;
    })
    .expect("no-op endpoint edit");
    apply_pending_forgets(&stores);

    assert!(
        load_profile_cache::<serde_json::Value>(&name, crate::throughput::THROUGHPUT_CACHE_FILE)
            .is_some(),
        "the throughput record survives when the stored credential presence is unchanged"
    );
}

/// A process that never registered stores records nothing: a change site run
/// before `register_memory_stores` leaves the queue empty, so a later drain
/// cannot clear a reading seeded after the fact.
#[test]
fn a_change_site_records_nothing_until_stores_are_registered() {
    use crate::usage::apply_pending_forgets;

    let _home = HomeSandbox::new();
    let name = ProfileName::from("cli");
    let profile = Profile::new(
        "cli".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("old-key".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["cli"]);
    // No `empty_memory_stores()`: the process has not registered stores yet.

    let mut config = inactive_config(profile);
    edit_profile_endpoint(&mut config, &name, |base_url, api_key| {
        *base_url = Some("https://api.z.ai/api/anthropic".to_string());
        *api_key = Some("new-key".to_string());
    })
    .expect("re-key");

    let stores = empty_memory_stores();
    stores
        .third_party_usage
        .lock()
        .unwrap()
        .insert("cli".to_string(), crate::testutil::stats_with_bars(vec![]));
    apply_pending_forgets(&stores);

    assert!(
        stores.third_party_usage.lock().unwrap().contains_key("cli"),
        "an unregistered change site recorded nothing for the later drain"
    );
}

/// A proven install writes its anchor inside its hold, after the state write —
/// so a failed state write still leaves the profile anchored.
#[test]
fn a_proven_install_writes_its_anchor_inside_the_hold() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};

    let home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    // Claimed as the login starts, before the state write turns faulty.
    let account = crate::testutil::profile_id(&name);
    // Arm the failure only after the fixture writes its own app state.
    let _fail = crate::profile::FailAppStateSave::new(&home);

    let mut config = inactive_config(profile);
    overwrite_captured_profile(
        &mut config,
        &name,
        &account,
        CaptureSnapshot {
            credentials: Some(oauth_pair("access-A")),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Proven(AccountId::from("uuid-A")),
            plan: None,
        },
    )
    .expect_err("the state write fails");

    assert!(
        load_profile_cache::<AccountId>(&name, ACCOUNT_ID_CACHE_FILE).is_some(),
        "the proven anchor was written inside the hold after the state write failed"
    );
}

/// A duplicate carries every per-account usage gate off the source, and its
/// usage probe setting.
#[test]
fn a_duplicate_carries_the_usage_gates() {
    let _home = HomeSandbox::new();
    let mut source = crate::testutil::blank_profile(&ProfileName::from("src"));
    source.check_scoped = false;
    source.check_credit_cap = false;
    source.usage_probe = true;
    source.usage_probe_interval_ms = 120_000;
    save_profile(&source).expect("save the source");
    crate::testutil::register_names(&["src"]);
    let mut config = AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("src")],
            ..AppState::default()
        },
        profiles: vec![source],
    };
    duplicate_profile(&mut config, &ProfileName::from("src"), "dup".to_string())
        .expect("duplicate");
    let dup = config
        .find(&ProfileName::from("dup"))
        .expect("the duplicate exists");
    assert!(!dup.check_scoped, "the scoped gate is carried");
    assert!(!dup.check_credit_cap, "the credit gate is carried");
    assert!(dup.usage_probe, "the probe switch is carried");
    assert_eq!(dup.usage_probe_interval_ms, 120_000, "and its interval");
}

// ── a setup token is the identity of a profile with no pair ─────────────────

/// A live 5h reading, the shape a probe lands.
fn live_reading() -> crate::usage::UsageInfo {
    crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    }
}

/// Mint `token` into `name`'s sidecar the way `clauth static-token` does.
fn mint(name: &ProfileName, token: &str) {
    crate::claude::write_session_token(name, token, crate::usage::now_ms() as i64)
        .expect("write the setup token");
}

/// A profile holding `credentials` (none for a setup-token-only account) and
/// the setup token `token`, with its reading on disk and in the memory stores
/// and the snapshot taken after the mint.
fn minted_with_reading(
    name: &str,
    credentials: Option<ClaudeCredentials>,
    token: &str,
) -> (ProfileName, crate::usage::MemoryStores) {
    let name = ProfileName::from(name);
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = credentials;
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&[name.as_str()]);
    mint(&name, token);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &live_reading(),
    );
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, name.as_str(), 90_000);
    (name, stores)
}

/// Whether `name`'s reading is still on disk and in memory.
fn reading_kept(name: &ProfileName, stores: &crate::usage::MemoryStores) -> (bool, bool) {
    (
        crate::profile_cache::load_profile_cache::<crate::usage::UsageInfo>(
            name,
            crate::profile_cache::USAGE_CACHE_FILE,
        )
        .is_some(),
        stores.usage.lock().unwrap().contains_key(name.as_str()),
    )
}

#[test]
fn a_remint_on_a_profile_without_a_pair_forgets_its_reading() {
    use crate::usage::{Half, apply_pending_forgets, epoch_value};

    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    let base = epoch_value(&name, Half::OAuth);
    mint(&name, "sk-ant-oat01-B");
    apply_pending_forgets(&stores);
    assert_eq!(
        reading_kept(&name, &stores),
        (false, false),
        "the old mint's reading goes, on disk and in memory"
    );
    assert_eq!(
        epoch_value(&name, Half::OAuth),
        base + 1,
        "and a landing for the old mint is fenced off"
    );
}

#[test]
fn the_same_mint_written_again_keeps_the_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    mint(&name, "sk-ant-oat01-A");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (true, true));
}

/// Beside a pair, `/usage` reads the account and the sidecar is no part of
/// its identity.
#[test]
fn a_mint_beside_a_pair_forgets_nothing() {
    let _home = HomeSandbox::new();
    let (name, stores) =
        minted_with_reading("paired", Some(oauth_pair("access-A")), "sk-ant-oat01-A");
    mint(&name, "sk-ant-oat01-B");
    crate::claude::clear_session_token(&name).expect("clear the setup token");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (true, true));
}

#[test]
fn clearing_the_setup_token_of_a_profile_without_a_pair_forgets_its_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    assert!(crate::claude::clear_session_token(&name).expect("clear the setup token"));
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
}

/// The log out leaves the sidecar where it is, so the account it reads stays
/// the same one.
#[test]
fn logging_out_a_profile_without_a_pair_keeps_its_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    let mut config = inactive_config(load_profile(&name).expect("load"));
    clear_profile_credentials(&mut config, &name).expect("log out");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (true, true));
}

/// A re-mint another process ran (`clauth static-token` from a shell) reaches
/// this process through the reload compare, which reads the sidecar. The new
/// sidecar arrives past this process's writer, as the other process's file, and
/// the snapshot holds the new mint afterwards: a compare blind to the sidecar
/// would forget too, on the old mint's absence, and leave the snapshot on no
/// token at all, so the probe entry built on the new one would wait forever.
#[test]
fn a_remint_by_another_process_is_forgotten_at_the_reload_compare() {
    use crate::usage::{Half, epoch_value, reload_and_forget};

    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    let base = epoch_value(&name, Half::OAuth);
    // The other process's writer: the sidecar it writes, and the disk cache
    // it forgets.
    let elsewhere = ProfileName::from("elsewhere");
    save_profile(&crate::testutil::blank_profile(&elsewhere)).expect("save the scratch profile");
    mint(&elsewhere, "sk-ant-oat01-B");
    crate::usage::reset_pending_forgets_for_test();
    let sidecar = |n: &ProfileName| {
        crate::profile::profile_subpath(n, "session-token.json").expect("sidecar path")
    };
    std::fs::copy(sidecar(&elsewhere), sidecar(&name)).expect("the new mint lands");
    std::fs::remove_file(
        crate::profile_cache::profile_cache_path(&name, crate::profile_cache::USAGE_CACHE_FILE)
            .expect("cache path"),
    )
    .expect("the old reading leaves the disk");

    reload_and_forget(&stores, std::slice::from_ref(&name));
    assert!(!stores.usage.lock().unwrap().contains_key("setup"));
    assert_eq!(epoch_value(&name, Half::OAuth), base + 1);
    assert_eq!(
        stores.snapshot.lock().unwrap()["setup"].oauth,
        crate::usage::OAuthIdentity::for_setup_token("sk-ant-oat01-B"),
        "the compare read the new mint"
    );
}

/// The re-mint a rolling profile runs, with its backup in the same hold,
/// forgets the old mint's reading as a plain re-mint does.
#[test]
fn a_remint_with_its_backup_forgets_the_old_mints_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    crate::claude::write_session_token_with_backup(
        &name,
        "sk-ant-oat01-B",
        crate::usage::now_ms() as i64,
    )
    .expect("re-mint with its backup");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
}

/// A profile without a pair whose sidecar holds a rolling bearer over the
/// preserved mint, with the bearer's reading on disk and in memory.
fn rolled_with_reading(name: &str) -> (ProfileName, crate::usage::MemoryStores) {
    let name = ProfileName::from(name);
    save_profile(&crate::testutil::blank_profile(&name)).expect("save the profile");
    crate::testutil::register_names(&[name.as_str()]);
    mint(&name, "sk-ant-oat01-A");
    crate::claude::stamp_rolling_token(
        &name,
        &crate::profile::OAuthToken {
            access_token: "at-rolled".to_string(),
            refresh_token: None,
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &live_reading(),
    );
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, name.as_str(), 90_000);
    (name, stores)
}

/// Putting the preserved mint back over the rolling bearer moves a pairless
/// profile's setup token, so it forgets the bearer's reading as a re-mint does.
#[test]
fn restoring_the_mint_on_a_profile_without_a_pair_forgets_its_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = rolled_with_reading("roll");
    assert!(crate::claude::restore_static_mint(&name).expect("restore"));
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
}

/// Healing a mis-filled sidecar puts the mint back the same way.
#[test]
fn healing_a_misfill_on_a_profile_without_a_pair_forgets_its_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = rolled_with_reading("heal");
    let sidecar =
        crate::profile::profile_subpath(&name, "session-token.json").expect("sidecar path");
    std::fs::write(
        &sidecar,
        serde_json::to_vec(&oauth_pair("at-misfill")).expect("serialize"),
    )
    .expect("mis-fill");
    assert_eq!(
        crate::claude::heal_misfilled_sidecar(&name).expect("heal"),
        crate::claude::HealOutcome::Healed
    );
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
}

/// A re-mint into a profile dir that refuses new files fails before it changes
/// anything: the old token stays, and so does its reading, on disk and in
/// memory, since the forget comes only once the write lands.
#[test]
fn a_remint_whose_sidecar_write_fails_keeps_the_token_and_the_memory() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("refused", None, "sk-ant-oat01-A");
    let sidecar =
        crate::profile::profile_subpath(&name, "session-token.json").expect("sidecar path");
    let before = std::fs::read(&sidecar).expect("the old sidecar");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    let locked = crate::testutil::UnwritableDir::new(&dir);
    let written =
        crate::claude::write_session_token(&name, "sk-ant-oat01-B", crate::usage::now_ms() as i64);
    drop(locked);
    assert!(written.is_err(), "the write is refused");
    assert_eq!(std::fs::read(&sidecar).expect("sidecar"), before);
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (true, true));
}

/// A re-mint whose sidecar write fails keeps the old mint's reading, on disk
/// and in memory: it goes only once the new token is on disk. A directory at
/// the sidecar's path fails the write while the profile dir still lets the
/// cache go, the one state where forgetting first loses the reading.
#[test]
fn a_remint_whose_sidecar_write_fails_keeps_the_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("blocked", None, "sk-ant-oat01-A");
    let sidecar =
        crate::profile::profile_subpath(&name, "session-token.json").expect("sidecar path");
    std::fs::remove_file(&sidecar).expect("drop the old sidecar");
    std::fs::create_dir(&sidecar).expect("block the sidecar path with a directory");
    let written =
        crate::claude::write_session_token(&name, "sk-ant-oat01-B", crate::usage::now_ms() as i64);
    assert!(written.is_err(), "the write is refused");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (true, true));
}

/// A login on a setup-token account moves the OAuth half onto the pair:
/// `/usage` reads the account from then on, so the probe's reading goes.
#[test]
fn a_login_on_a_setup_token_account_forgets_its_probe_reading() {
    let _home = HomeSandbox::new();
    let (name, stores) = minted_with_reading("setup", None, "sk-ant-oat01-A");
    let mut config = inactive_config(load_profile(&name).expect("load"));
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        login_snapshot("rt-new", Some("uuid-new")),
    )
    .expect("log in");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
}

/// Logging out the pair beside a setup token moves the OAuth half onto the
/// token: the `/usage` reading goes, and what the snapshot holds afterwards is
/// the token, which a probe on it lands under.
#[test]
fn logging_out_the_pair_beside_a_setup_token_hands_the_identity_to_the_token() {
    let _home = HomeSandbox::new();
    let (name, stores) =
        minted_with_reading("paired", Some(oauth_pair("access-A")), "sk-ant-oat01-A");
    let mut config = inactive_config(load_profile(&name).expect("load"));
    clear_profile_credentials(&mut config, &name).expect("log out");
    crate::usage::apply_pending_forgets(&stores);
    assert_eq!(reading_kept(&name, &stores), (false, false));
    assert_eq!(
        stores.snapshot.lock().unwrap()["paired"].oauth,
        crate::usage::OAuthIdentity::for_setup_token("sk-ant-oat01-A")
    );
}

/// A torn sidecar is RETRY for the OAuth half, never "no setup token", but
/// only where the setup token is that half's identity.
#[test]
fn a_torn_setup_token_reads_unreadable_only_without_a_pair() {
    let _home = HomeSandbox::new();
    for (name, credentials, torn) in [
        ("setup", None, true),
        ("paired", Some(oauth_pair("access-A")), false),
    ] {
        let name = ProfileName::from(name);
        let mut profile = crate::testutil::blank_profile(&name);
        profile.credentials = credentials;
        save_profile(&profile).expect("save the profile");
        let sidecar =
            crate::profile::profile_subpath(&name, "session-token.json").expect("sidecar path");
        std::fs::write(&sidecar, "{\"claudeAiOauth\": ").expect("write a torn sidecar");
        assert_eq!(
            crate::usage::read_oauth_for_compare(&name).1,
            torn,
            "{name}"
        );
    }
}

/// A sidecar that parses with no login in it, a hand edit, holds no setup
/// token. It is no torn file, or every compare would skip the OAuth half and
/// cost a full reload at every change site.
#[test]
fn a_sidecar_that_parses_without_a_login_is_not_torn() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("setup");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save the profile");
    let sidecar =
        crate::profile::profile_subpath(&name, "session-token.json").expect("sidecar path");
    std::fs::write(&sidecar, "{}").expect("write an empty sidecar");
    let (identity, torn) = crate::usage::read_oauth_for_compare(&name);
    assert!(!torn);
    assert_eq!(identity, crate::usage::OAuthIdentity::default());
}

// ── commit 4: the login plan seed ────────────────────────────────────────────
//
// A login whose `/profile` probe ran seeds that body's plan into
// `usage_cache.json` inside the install's state-flock hold, after `forget_disk`
// and before the identity writes, so the account's real tier shows at once and
// a failed forced `/profile` afterwards keeps it.

/// The plan a probe body carries, paired with the account it was read for.
fn plan_for(account: &str) -> crate::usage::PlanInfo {
    crate::usage::PlanInfo {
        tier: crate::usage::PlanTier::Max(Some(5)),
        email: Some(crate::usage::AccountEmail {
            address: "cloudy@example.com".to_string(),
            account: AccountId::from(account),
        }),
        ..crate::usage::PlanInfo::default()
    }
}

/// Read `name`'s on-disk plan out of `usage_cache.json`, if one is seeded.
fn seeded_plan(name: &str) -> Option<crate::usage::PlanInfo> {
    crate::profile_cache::load_profile_cache::<crate::usage::UsageInfo>(
        &ProfileName::from(name),
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .and_then(|u| u.plan)
}

/// A new-account create whose snapshot carries the login's probe plan seeds a
/// plan-only `usage_cache.json`, so the tier shows at once before the first poll.
#[test]
fn capture_into_profile_seeds_the_probe_plan() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut snapshot = login_snapshot("minted", Some("uuid-fresh"));
    snapshot.plan = Some(plan_for("uuid-fresh"));

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect("capture");

    let disk = crate::profile_cache::load_profile_cache::<crate::usage::UsageInfo>(
        &ProfileName::from("fresh"),
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .expect("the seed lands in the on-disk cache");
    assert_eq!(
        disk.plan.as_ref().map(|p| p.tier.clone()),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the create seeds the mint's exact tier"
    );
    assert!(
        disk.five_hour.is_none() && disk.seven_day.is_none(),
        "the seed is a plan-only body"
    );
    assert!(
        crate::profile_cache::load_profile_cache::<u64>(
            &ProfileName::from("fresh"),
            crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
        )
        .is_none(),
        "the seed writes no /profile stamp, so the next /profile stays due"
    );
}

/// C2: an install whose seed landed but whose hold then fails (the app-state
/// save) leaves no `usage_cache.json` behind — the seeded plan is for a profile
/// the roster never registered, so the failed install must not strand it.
#[test]
fn a_failed_install_after_the_seed_leaves_no_usage_cache() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};

    let _home = HomeSandbox::new();
    let _fail = crate::profile::FailAppStateSave::new(&_home);
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut snapshot = login_snapshot("minted", Some("uuid-fresh"));
    snapshot.plan = Some(plan_for("uuid-fresh"));

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect_err("the app-state save fails after the seed");

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(
            &ProfileName::from("fresh"),
            USAGE_CACHE_FILE,
        )
        .is_none(),
        "a failed install after the seed leaves no seeded plan behind"
    );
}

/// The draft-commit arm: a stashed new-account mint commits through
/// `create_profile_from_login`, which seeds the plan it carried.
#[test]
fn create_profile_from_login_seeds_the_probe_plan() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };

    create_profile_from_login(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        Some(AccountId::from("uuid-fresh")),
        Some(plan_for("uuid-fresh")),
    )
    .expect("create the drafted account");

    assert_eq!(
        seeded_plan("fresh").map(|p| p.tier),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the draft commit seeds the mint's exact tier"
    );
}

/// A re-login into an existing account seeds the plan through
/// `overwrite_captured_profile`, the same hold the CLI reauth and TUI
/// confirm-gated re-login funnel through.
#[test]
fn overwrite_captured_profile_seeds_the_probe_plan() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("swap");
    let target = Profile::new("swap".to_string(), None, None);
    save_profile(&target).expect("save target");
    crate::testutil::register_names(&["swap"]);
    let mut config = inactive_config(target);

    let mut snapshot = login_snapshot("new", Some("uuid-new"));
    snapshot.plan = Some(plan_for("uuid-new"));
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        snapshot,
    )
    .expect("overwrite in place");

    assert_eq!(
        seeded_plan("swap").map(|p| p.tier),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the re-login seeds the mint's exact tier"
    );
}

/// An install whose snapshot carries no probe body (a failed probe, an off-disk
/// capture) seeds nothing.
#[test]
fn a_probe_less_install_seeds_nothing() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let snapshot = login_snapshot("minted", Some("uuid-fresh"));

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect("capture");

    assert!(seeded_plan("fresh").is_none(), "no probe body, no seed");
}

/// A plan whose account pairing names another account is not this login's plan
/// and is refused: the seed must never install another login's tier or address.
#[test]
fn a_plan_for_another_account_is_not_seeded() {
    let _home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut snapshot = login_snapshot("minted", Some("uuid-fresh"));
    snapshot.plan = Some(plan_for("uuid-other"));

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect("capture");

    assert!(
        seeded_plan("fresh").is_none(),
        "a plan read for another account is not seeded"
    );
}

/// The seed lands inside the install's hold, after `forget_disk` and before the
/// anchor write: a compare hook run inside `seed_login_anchor`'s hold (after the
/// credentials write, before the anchor write) must already see the plan on disk
/// — a seed written before the forget would have been deleted, and one written
/// after the hold would not be there yet.
#[test]
fn the_seed_lands_inside_the_hold_before_the_anchor_write() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    crate::usage::set_compare_hook(
        "acct",
        std::sync::Arc::new(move || {
            assert_eq!(
                seeded_plan("acct").map(|p| p.tier),
                Some(crate::usage::PlanTier::Max(Some(5))),
                "the seed is on disk before the anchor write, after the forget"
            );
        }),
    );

    let mut config = inactive_config(profile);
    let mut snapshot = login_snapshot("access-B", Some("uuid-B"));
    snapshot.plan = Some(plan_for("uuid-B"));
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        snapshot,
    )
    .expect("overwrite in place");

    assert_eq!(
        seeded_plan("acct").map(|p| p.tier),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the seed survives to the end of the install"
    );
}

/// The seed-order hook's fresh-install probe: the seeded `usage_cache.json` is
/// already on disk while neither identity file exists yet. Shared by the capture
/// and create order tests, which install into a brand-new name.
fn assert_seed_before_identity_writes(name: &str) {
    assert_eq!(
        seeded_plan(name).map(|p| p.tier),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the seed is on disk before the identity writes"
    );
    for file in ["credentials.json", "config.toml"] {
        let path =
            crate::profile::profile_subpath(&ProfileName::from(name), file).expect("identity path");
        assert!(
            !path.exists(),
            "{file} is not written yet — it follows the seed"
        );
    }
}

/// Registers `check` as `profile`'s seed-order hook and records each run's
/// profile name, so an order test also fails when the install never calls the
/// hook (a dropped or moved call would otherwise leave its asserts unrun).
fn arm_seed_order_probe(
    profile: &str,
    check: impl Fn(&str) + Send + Sync + 'static,
) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
    let runs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&runs);
    set_seed_order_hook(
        profile,
        std::sync::Arc::new(move |name: &str| {
            check(name);
            seen.lock().expect("probe runs").push(name.to_string());
        }),
    );
    runs
}

fn seed_order_probe_runs(runs: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    runs.lock().expect("probe runs").clone()
}

/// The capture site seeds the plan right after `forget_disk` and before the
/// identity writes: from inside the seed-order hook, the seeded
/// `usage_cache.json` is on disk while `credentials.json` and `config.toml` are
/// not yet written. A plant moving the capture seed past `save_profile` reds it.
#[test]
fn the_capture_seed_lands_before_the_identity_writes() {
    let _home = HomeSandbox::new();
    let fired = arm_seed_order_probe("fresh", assert_seed_before_identity_writes);
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut snapshot = login_snapshot("minted", Some("uuid-fresh"));
    snapshot.plan = Some(plan_for("uuid-fresh"));

    capture_into_profile(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect("capture");
    assert_eq!(seed_order_probe_runs(&fired), ["fresh"]);
}

/// The draft-commit site seeds the plan right after `forget_disk` and before the
/// identity writes, the same order the capture and overwrite sites keep. A plant
/// moving the create seed past `save_profile` reds it.
#[test]
fn the_create_seed_lands_before_the_identity_writes() {
    let _home = HomeSandbox::new();
    let fired = arm_seed_order_probe("fresh", assert_seed_before_identity_writes);
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };

    create_profile_from_login(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        Some(AccountId::from("uuid-fresh")),
        Some(plan_for("uuid-fresh")),
    )
    .expect("create the drafted account");
    assert_eq!(seed_order_probe_runs(&fired), ["fresh"]);
}

/// The overwrite site seeds the plan right after `forget_disk` and before the
/// identity writes: the target is a credential-less profile, so the hook must
/// see the seed on disk while the re-login's credentials store does not exist
/// yet. A plant moving the overwrite seed past `save_profile` reds it.
#[test]
fn the_overwrite_seed_lands_before_the_identity_writes() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("swap");
    let target = Profile::new("swap".to_string(), None, None);
    save_profile(&target).expect("save target");
    crate::testutil::register_names(&["swap"]);
    let mut config = inactive_config(target);

    let fired = arm_seed_order_probe("swap", |name: &str| {
        assert_eq!(
            seeded_plan(name).map(|p| p.tier),
            Some(crate::usage::PlanTier::Max(Some(5))),
            "the seed is on disk before the identity writes"
        );
        let creds = crate::profile::profile_subpath(&ProfileName::from(name), "credentials.json")
            .expect("credentials path");
        assert!(
            !creds.exists(),
            "the credentials write has not happened yet — it follows the seed"
        );
    });

    let mut snapshot = login_snapshot("new", Some("uuid-new"));
    snapshot.plan = Some(plan_for("uuid-new"));
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        snapshot,
    )
    .expect("overwrite in place");
    assert_eq!(seed_order_probe_runs(&fired), ["swap"]);
}

/// A peer process whose snapshot predates the login re-seeds the seeded plan on
/// its reload, so a failed forced `/profile` afterwards keeps the tier in both
/// processes (the A4-keep half).
#[test]
fn a_peer_reload_after_a_seeded_login_reseeds_the_plan() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));

    // A peer process whose snapshot and store predate the login.
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    seed_oauth_memory(&stores, "acct", 90_000);

    // This process installs a fresh login whose probe carried a plan.
    let mut config = inactive_config(profile);
    let mut snapshot = login_snapshot("access-B", Some("uuid-B"));
    snapshot.plan = Some(plan_for("uuid-B"));
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        snapshot,
    )
    .expect("overwrite in place");

    // The peer reloads: the identity moved, so it forgets and re-seeds the plan.
    crate::usage::reload_and_forget(&stores, std::slice::from_ref(&name));

    let store = stores.usage.lock().unwrap();
    assert_eq!(
        store
            .get("acct")
            .and_then(|u| u.plan.as_ref())
            .map(|p| p.tier.clone()),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the peer's reload re-seeds the seeded plan from disk"
    );
}

/// C3 fixture: overwrite "acct" (anchored uuid-A) with a changed-account login
/// (uuid-B) carrying `plan`, then drive the given memory path and return the
/// name's OAuth cadence stamp, the stored plan tier and its reading status.
fn changed_relogin_seed_state(
    plan: Option<crate::usage::PlanInfo>,
    peer: bool,
) -> (
    Option<u64>,
    Option<crate::usage::PlanTier>,
    Option<crate::usage::FetchStatus>,
) {
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    let stores = empty_memory_stores();
    stores.seed_snapshot(std::slice::from_ref(&name));
    let mut config = inactive_config(profile);
    let mut snapshot = login_snapshot("access-B", Some("uuid-B"));
    snapshot.plan = plan;
    overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        snapshot,
    )
    .expect("overwrite in place");
    if peer {
        crate::usage::reload_and_forget(&stores, std::slice::from_ref(&name));
    } else {
        crate::usage::apply_pending_forgets(&stores);
    }
    let stamp = stores
        .last_fetched
        .lock()
        .unwrap()
        .get(&crate::usage::FetchLeg::OAuth.key(name.clone()))
        .map(|s| s.as_millis());
    let tier = stores
        .usage
        .lock()
        .unwrap()
        .get("acct")
        .and_then(|u| u.plan.as_ref())
        .map(|p| p.tier.clone());
    let status = stores.usage_status.lock().unwrap().get("acct").cloned();
    (stamp, tier, status)
}

/// C3: a changed-account re-login that seeds the probe plan leaves the name's
/// OAuth cadence unstamped in THIS process — the plan-only seed carries no
/// windows to resume, so the new login's first `/usage` fetch stays due on the
/// next tick instead of waiting one interval on a `Fresh` status dated off the
/// plan rewrite's mtime.
#[test]
fn a_seeded_relogin_leaves_the_new_login_due_at_once() {
    let _home = HomeSandbox::new();
    let (stamp, tier, status) = changed_relogin_seed_state(Some(plan_for("uuid-B")), false);
    assert!(
        stamp.is_none(),
        "the seed stamped this process's OAuth cadence at {stamp:?}: the new login's first /usage fetch waits one interval"
    );
    assert_eq!(
        tier,
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the store still shows the seeded plan"
    );
    assert!(
        status.is_none(),
        "the seed wrote a {status:?} status: a Fresh status on a never-polled entry reads as a confirmed-live read"
    );
}

/// C3 (peer): the same seeded re-login leaves a peer process's OAuth cadence
/// unstamped too, while its reload still re-seeds the plan from disk.
#[test]
fn a_seeded_relogin_leaves_a_peer_due_at_once() {
    let _home = HomeSandbox::new();
    let (stamp, tier, status) = changed_relogin_seed_state(Some(plan_for("uuid-B")), true);
    assert!(
        stamp.is_none(),
        "the seed stamped the peer's OAuth cadence at {stamp:?}: the new login's first /usage fetch waits one interval"
    );
    assert_eq!(
        tier,
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the peer's store still shows the seeded plan"
    );
    assert!(
        status.is_none(),
        "the seed wrote a {status:?} status in the peer: a Fresh status on a never-polled entry reads as a confirmed-live read"
    );
}

/// C3 control: the same changed-account re-login with no probe plan seeds
/// nothing, so no stamp is expected in either process.
#[test]
fn an_unseeded_relogin_leaves_the_new_login_due_at_once() {
    let _home = HomeSandbox::new();
    let (stamp, tier, status) = changed_relogin_seed_state(None, false);
    assert!(stamp.is_none(), "control: no seed, no stamp ({stamp:?})");
    assert_eq!(tier, None, "control: no seed, no plan in the store");
    assert!(status.is_none(), "control: no seed, no status ({status:?})");
    let (peer_stamp, peer_tier, peer_status) = {
        drop(_home);
        let _home2 = HomeSandbox::new();
        changed_relogin_seed_state(None, true)
    };
    assert!(
        peer_stamp.is_none(),
        "control (peer): no seed, no stamp ({peer_stamp:?})"
    );
    assert_eq!(
        peer_tier, None,
        "control (peer): no seed, no plan in the store"
    );
    assert!(
        peer_status.is_none(),
        "control (peer): no seed, no status ({peer_status:?})"
    );
}

/// C3: a new-account create that seeds the probe plan leaves the name's OAuth
/// cadence unstamped (and unstamped with no `Fresh` status) in THIS process,
/// while the store still holds the plan.
#[test]
fn a_seeded_new_account_is_due_at_once() {
    let _home = HomeSandbox::new();
    let stores = empty_memory_stores();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    create_profile_from_login(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        Some(AccountId::from("uuid-fresh")),
        Some(plan_for("uuid-fresh")),
    )
    .expect("create the drafted account");
    crate::usage::apply_pending_forgets(&stores);
    let name = ProfileName::from("fresh");
    let stamp = stores
        .last_fetched
        .lock()
        .unwrap()
        .get(&crate::usage::FetchLeg::OAuth.key(name))
        .map(|s| s.as_millis());
    let status = stores.usage_status.lock().unwrap().get("fresh").cloned();
    assert!(
        stamp.is_none(),
        "a seeded new account's OAuth cadence is stamped at {stamp:?} (status {status:?}): its first /usage fetch waits one interval"
    );
    assert_eq!(
        stores
            .usage
            .lock()
            .unwrap()
            .get("fresh")
            .and_then(|u| u.plan.as_ref())
            .map(|p| p.tier.clone()),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the store still shows the seeded plan"
    );
}

/// C4: a new-account create whose hold fails after the seed (the app-state
/// save) leaves no `usage_cache.json` behind — the draft-commit guard removes
/// the plan-only seed for the profile the roster never registered.
#[test]
fn a_failed_create_after_the_seed_leaves_no_usage_cache() {
    let _home = HomeSandbox::new();
    let _fail = crate::profile::FailAppStateSave::new(&_home);
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    create_profile_from_login(
        &mut config,
        "fresh".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        Some(AccountId::from("uuid-fresh")),
        Some(plan_for("uuid-fresh")),
    )
    .expect_err("the app-state save fails after the seed");
    assert!(
        seeded_plan("fresh").is_none(),
        "the create guard left the seed"
    );
}

/// C4: a changed-account overwrite whose hold fails after the seed (the
/// app-state save) leaves no `usage_cache.json` behind — the state save fails
/// after B's credentials landed, and the guard still removes the plan-only seed
/// per the ruling.
#[test]
fn a_failed_changed_account_overwrite_after_the_seed_leaves_no_usage_cache() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    // Claimed as the login starts, before the state write turns faulty.
    let account = crate::testutil::profile_id(&name);
    // Arm the failure only after the roster + anchor setup: `register_names`
    // itself writes app state and would swallow the one-shot fault.
    let _fail = crate::profile::FailAppStateSave::new(&_home);
    let mut config = inactive_config(profile);
    let mut snapshot = login_snapshot("access-B", Some("uuid-B"));
    snapshot.plan = Some(plan_for("uuid-B"));
    overwrite_captured_profile(&mut config, &name, &account, snapshot)
        .expect_err("the app-state save fails after the seed");
    assert!(
        seeded_plan("acct").is_none(),
        "the overwrite guard left the seed"
    );
}

/// C5: a same-account capture onto an orphan dir (credentials + anchor for the
/// same uuid, the name off the roster) keeps the on-disk 5h window: the
/// orphan's login refuses the capture before it writes anything, so no
/// plan-only seed replaces the window.
#[test]
fn a_same_account_capture_onto_an_orphan_dir_keeps_the_window() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    let resets_at = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + 3600);
    crate::profile_cache::write_profile_cache(
        &name,
        USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some(resets_at.clone()),
            }),
            ..Default::default()
        },
    );
    // Hand-edit the roster away: credentials, anchor and cache are orphaned.
    let mut state = crate::profile::load_app_state().expect("load app state");
    state.profiles.retain(|n| n.as_str() != "acct");
    crate::profile::save_app_state(&state).expect("save app state");

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut snapshot = login_snapshot("minted", Some("uuid-A"));
    snapshot.plan = Some(plan_for("uuid-A"));
    capture_into_profile(
        &mut config,
        "acct".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect_err("the orphan's login refuses the capture");

    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the orphan's cache survives");
    assert_eq!(
        disk.five_hour
            .as_ref()
            .map(|w| (w.utilization, w.resets_at.as_deref())),
        Some((42.0, Some(resets_at.as_str()))),
        "a same-account capture onto an orphan dir keeps the on-disk 5h window"
    );
    assert!(
        disk.plan.is_none(),
        "no plan-only seed replaces the window for a same-account install"
    );
}

/// C5: the create twin — a same-account create onto the orphan dir refuses and
/// keeps the window by equality.
#[test]
fn a_same_account_create_onto_an_orphan_dir_keeps_the_window() {
    use crate::profile_cache::{USAGE_CACHE_FILE, load_profile_cache};

    let _home = HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_pair("access-A"));
    save_profile(&profile).expect("save the profile");
    crate::testutil::register_names(&["acct"]);
    crate::usage::seed_login_anchor(&name, Some(&AccountId::from("uuid-A")));
    let resets_at = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + 3600);
    crate::profile_cache::write_profile_cache(
        &name,
        USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: Some(resets_at.clone()),
            }),
            ..Default::default()
        },
    );
    // Hand-edit the roster away: credentials, anchor and cache are orphaned.
    let mut state = crate::profile::load_app_state().expect("load app state");
    state.profiles.retain(|n| n.as_str() != "acct");
    crate::profile::save_app_state(&state).expect("save app state");

    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    create_profile_from_login(
        &mut config,
        "acct".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        Some(AccountId::from("uuid-A")),
        Some(plan_for("uuid-A")),
    )
    .expect_err("the orphan's login refuses the create");

    let disk = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the orphan's cache survives");
    assert_eq!(
        disk.five_hour
            .as_ref()
            .map(|w| (w.utilization, w.resets_at.as_deref())),
        Some((42.0, Some(resets_at.as_str()))),
        "a same-account create onto an orphan dir keeps the on-disk 5h window"
    );
    assert!(
        disk.plan.is_none(),
        "no plan-only seed replaces the window for a same-account install"
    );
}

/// The CLI's capture report lines, by equality — the F2 pin that moving the
/// capture to a typed outcome changed no byte of what the operator sees.
#[test]
fn the_cli_capture_lines_are_unchanged() {
    use crate::actions::{CodexCaptureOutcome, codex_capture_lines};
    let path = std::path::PathBuf::from("/home/u/.codex/auth.json");
    assert_eq!(
        codex_capture_lines(&CodexCaptureOutcome::Captured {
            canonical: "cdx".to_string(),
            reauth: false,
            adopted: true,
            auth_path: path.clone(),
        }),
        vec![
            "clauth: captured the operator codex login into codex profile 'cdx'".to_string(),
            "clauth: /home/u/.codex/auth.json now follows the profile store. Your own codex and clauth sessions share one chain".to_string(),
            "clauth: while it does, `codex login` and `codex logout` reach 'cdx's chain through that link and revoke it server-side. Remove the link first if you mean to mint a chain for a different account".to_string(),
        ]
    );
    assert_eq!(
        codex_capture_lines(&CodexCaptureOutcome::Captured {
            canonical: "cdx".to_string(),
            reauth: true,
            adopted: false,
            auth_path: path.clone(),
        }),
        vec![
            "clauth: re-captured the operator codex login into 'cdx'".to_string(),
            "clauth: could not repoint /home/u/.codex/auth.json (no symlink support?). It is now a SEPARATE copy of a single-use rotating chain, and the first refresh on either side strands the other. Run codex only through `clauth start cdx` from here on, or `codex login` again for your own use".to_string(),
        ]
    );
    assert_eq!(
        codex_capture_lines(&CodexCaptureOutcome::AlreadyFollows {
            canonical: "cdx".to_string(),
            auth_path: path.clone(),
        }),
        vec![
            "clauth: /home/u/.codex/auth.json already follows codex profile 'cdx'. Nothing to capture".to_string(),
        ]
    );
}

/// deleting a profile first SIGTERMs every runtime tree's own
/// supervisor, then removes the profile dir — never a removal under a live
/// supervisor that would recreate the config dir bare.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_stops_a_tree_supervisor_first() {
    // A per-session tree and the account's background tree.
    for tree_name in ["runtime-4242-0", "runtime-bg"] {
        let home = HomeSandbox::new();
        let mut config = AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        };
        create_blank_profile(
            &mut config,
            "victim".to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect("create profile");
        let tree = home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("victim")
            .join(tree_name);
        std::fs::create_dir_all(&tree).expect("mkdir tree");
        let mut sup = crate::testutil::FakeSupervisor::spawn(&tree, false);
        crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

        let guard = rotation_guard("victim");
        delete_profile(
            &mut config,
            &crate::profile::ProfileName::from("victim"),
            false,
            &guard,
        )
        .expect("delete");
        drop(guard);

        let child = &mut sup.child;
        let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::testutil::reap_bounded(child)
        }))
        .unwrap_or_else(|_| panic!("the delete never SIGTERMed {tree_name}'s supervisor"));
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGTERM),
            "the delete SIGTERMed {tree_name}'s supervisor"
        );
        assert!(
            !tree.exists(),
            "the delete removed the profile dir with {tree_name}"
        );
    }
}

/// a supervisor that lands AFTER the stop (between the stop and the
/// delete's re-check) still refuses the delete — the re-check re-reads the lock
/// file before anything is removed, the same shape GC and teardown run.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_refuses_when_a_supervisor_lands_after_the_stop() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    // No supervisor yet: the stop proceeds; the hook poses a live one before
    // the re-check runs.
    let sup = crate::testutil::FakeSupervisor::spawn(&tree, false);
    crate::runtime::set_profile_stop_recheck_hook(Some(Box::new(move |runtime| {
        crate::testutil::write_daemon_lock(runtime, sup.pid, &sup.proc_start);
    })));

    let guard = rotation_guard("victim");
    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect_err("a supervisor landing after the stop must refuse the delete");
    drop(guard);
    crate::runtime::set_profile_stop_recheck_hook(None);

    assert_eq!(
        err.to_string(),
        format!(
            "'victim': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited, or pass --force \
             to remove it anyway",
            tree.display()
        ),
        "the re-check refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while a live supervisor names it"
    );
}

/// `--force` waives the refusal for a supervisor clauth cannot
/// verify, not the verified stop — a forced delete of a tree whose supervisor
/// IS verifiable still SIGTERMs that supervisor before removing the tree.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_with_force_still_stops_a_verifiable_supervisor() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut sup = crate::testutil::FakeSupervisor::spawn(&tree, false);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    let guard = rotation_guard("victim");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        true,
        &guard,
    )
    .expect("forced delete");
    drop(guard);

    let status = crate::testutil::reap_bounded(&mut sup.child);
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGTERM),
        "--force still SIGTERMs a verifiable supervisor"
    );
    assert!(!tree.exists(), "the forced delete removed the tree");
}

/// without `--force`, a VERIFIED supervisor that ignored SIGTERM (it
/// survived the wait) refuses the delete with the exact message — a wedged
/// verified supervisor is exactly the "clauth cannot stop" case the refusal
/// names, so `--force` is still the only way past it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_refuses_a_verified_supervisor_that_ignores_sigterm() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let sup = crate::testutil::FakeSupervisor::spawn(&tree, true);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    let _deadline =
        crate::runtime::SupervisorStopDeadlineGuard::set(std::time::Duration::from_millis(300));
    let guard = rotation_guard("victim");
    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect_err("a verified supervisor that ignores SIGTERM must refuse the delete");
    drop(guard);

    assert_eq!(
        err.to_string(),
        format!(
            "'victim': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited, or pass --force \
             to remove it anyway",
            tree.display()
        ),
        "the wedged-supervisor refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while its verified supervisor is still alive"
    );
}

/// `--force` is the escape the refusal names — a verified supervisor that
/// ignored SIGTERM is spared without `--force`, but a forced delete removes
/// the tree anyway.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_with_force_removes_a_verified_supervisor_that_ignores_sigterm() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let sup = crate::testutil::FakeSupervisor::spawn(&tree, true);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    let _deadline =
        crate::runtime::SupervisorStopDeadlineGuard::set(std::time::Duration::from_millis(300));
    let guard = rotation_guard("victim");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        true,
        &guard,
    )
    .expect("a forced delete removes a wedged verified supervisor's tree");
    drop(guard);

    assert!(
        !tree.exists(),
        "--force removed the tree despite the surviving supervisor"
    );
}

/// a liveness read that FAILS during the post-SIGTERM wait must not read as
/// gone — the delete keeps waiting to the (shortened) deadline, then spares
/// with the liveness-unreadable line and records no wedged row (clauth never
/// read the supervisor alive). The `/proc`-stat seam fails only the
/// post-signal reads (the verify's first read succeeds), so the liveness
/// reader's own `ProcStat::Unreadable => SupervisorLiveness::Unreadable`
/// mapping runs. Linux-only: the seam forces a `/proc/<pid>/stat` read, which
/// macOS replaces with a `proc_bsdinfo` read.
#[cfg(target_os = "linux")]
#[test]
fn delete_profile_spares_a_tree_whose_post_signal_liveness_read_fails() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let sup = crate::testutil::FakeSupervisor::spawn(&tree, true);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    let _seam = crate::runtime::UnreadableProcStatGuard::after(sup.pid, 1);
    let _deadline =
        crate::runtime::SupervisorStopDeadlineGuard::set(std::time::Duration::from_millis(300));
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    let guard = rotation_guard("victim");
    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect_err("a failed post-signal liveness read must refuse the delete");
    drop(guard);

    assert_eq!(
        err.to_string(),
        format!(
            "'victim': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited, or pass --force \
             to remove it anyway",
            tree.display()
        ),
        "the refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while its supervisor's liveness cannot be confirmed"
    );
    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth: {}: sparing: its supervisor pid {}'s liveness could not be read for 15s after SIGTERM",
            tree.display(),
            sup.pid
        )],
        "the failed liveness read keeps waiting and then spares, never reads as gone"
    );
    assert!(
        !crate::runtime::pid_has_wedged_stop(sup.pid),
        "a failed liveness read records no wedged row (clauth never read it alive)"
    );
}

/// a post-SIGTERM wait whose FIRST poll read the supervisor alive, then whose
/// later polls fail, still reads `Alive` at the deadline — the wedged row and
/// the "still alive" line, never the liveness-unreadable line. The verdict is
/// the WHOLE wait's reading, not the last poll. Linux-only: the seam forces a
/// `/proc/<pid>/stat` read, which macOS replaces with a `proc_bsdinfo` read.
#[cfg(target_os = "linux")]
#[test]
fn delete_wedges_when_any_wait_read_saw_the_supervisor_alive() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let sup = crate::testutil::FakeSupervisor::spawn(&tree, true);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    // The verify's read and the wait's first poll succeed (Alive), every later
    // poll fails: any alive read must still read the wedged `Alive` verdict.
    let _seam = crate::runtime::UnreadableProcStatGuard::after(sup.pid, 2);
    let _deadline =
        crate::runtime::SupervisorStopDeadlineGuard::set(std::time::Duration::from_millis(300));
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    let guard = rotation_guard("victim");
    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect_err("a supervisor read alive during the wait must refuse the delete");
    drop(guard);

    assert_eq!(
        err.to_string(),
        format!(
            "'victim': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited, or pass --force \
             to remove it anyway",
            tree.display()
        ),
        "the refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while its supervisor was read alive"
    );
    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth: {}: sparing: its supervisor pid {} is still alive 15s after SIGTERM",
            tree.display(),
            sup.pid
        )],
        "any alive read during the wait reads the wedged still-alive verdict"
    );
    assert!(
        crate::runtime::pid_has_wedged_stop(sup.pid),
        "any alive read during the wait records the wedged row"
    );
}

/// a tree whose supervisor cannot be verified (a live pid with
/// the recorded start time but argv that is not `daemon run`) refuses the
/// delete with the exact message — the tree, the host and the `--force` escape
/// — and the profile dir is left in place.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_refuses_an_unverifiable_supervisor_tree() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut foreign = crate::testutil::Owned(
        std::process::Command::new("sleep")
            .args(["100000"])
            .spawn()
            .expect("spawn foreign pid"),
    );
    let start = crate::testutil::proc_start_of(foreign.0.id()).expect("the live start");
    crate::testutil::write_daemon_lock(&tree, foreign.0.id(), &start);

    let guard = rotation_guard("victim");
    let err = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect_err("an unverifiable supervisor must refuse the delete");
    drop(guard);

    assert_eq!(
        err.to_string(),
        format!(
            "'victim': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited, or pass --force \
             to remove it anyway",
            tree.display()
        ),
        "the refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while its supervisor cannot be verified"
    );
    assert!(
        foreign.0.try_wait().is_ok_and(|status| status.is_none()),
        "the foreign pid must not be signalled"
    );
}

/// a `daemon.lock` that is a SYMLINK (an older clauth tree whose
/// supervisor used the home roster) names no private supervisor — the delete
/// removes the tree with no stop and no signal, unlink only.
#[cfg(unix)]
#[test]
fn delete_profile_removes_a_tree_with_a_symlinked_daemon_lock() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let target = home.home().join("lock-target");
    std::fs::write(&target, b"{}").expect("the symlink target");
    std::os::unix::fs::symlink(&target, tree.join("daemon.lock")).expect("symlinked daemon.lock");

    let guard = rotation_guard("victim");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        false,
        &guard,
    )
    .expect("a symlinked lock removes with no stop");
    drop(guard);

    assert!(!tree.exists(), "the delete removed the tree");
    assert!(
        target.is_file(),
        "the symlink target survived the collection"
    );
}

/// `--force` removes a tree whose supervisor cannot be verified —
/// without any stop and without a signal (the escape the refusal names).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn delete_profile_with_force_removes_an_unverifiable_supervisor_tree() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "victim".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("victim")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut foreign = crate::testutil::Owned(
        std::process::Command::new("sleep")
            .args(["100000"])
            .spawn()
            .expect("spawn foreign pid"),
    );
    let start = crate::testutil::proc_start_of(foreign.0.id()).expect("the live start");
    crate::testutil::write_daemon_lock(&tree, foreign.0.id(), &start);

    let guard = rotation_guard("victim");
    delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("victim"),
        true,
        &guard,
    )
    .expect("forced delete");
    drop(guard);

    assert!(!tree.exists(), "the forced delete removed the tree");
    assert!(
        foreign.0.try_wait().is_ok_and(|status| status.is_none()),
        "--force must remove the tree without a signal"
    );
}

/// the rename twin of the unverifiable-supervisor refusal, and
/// its exact message — rename has no `--force`, so its tail stops at the retry.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn rename_profile_refuses_an_unverifiable_supervisor_tree() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "old".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("old")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut foreign = crate::testutil::Owned(
        std::process::Command::new("sleep")
            .args(["100000"])
            .spawn()
            .expect("spawn foreign pid"),
    );
    let start = crate::testutil::proc_start_of(foreign.0.id()).expect("the live start");
    crate::testutil::write_daemon_lock(&tree, foreign.0.id(), &start);

    let guard = rotation_guard("old");
    let err = rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("old"),
        &crate::profile::ProfileName::from("new"),
        &guard,
    )
    .expect_err("an unverifiable supervisor must refuse the rename");
    drop(guard);

    assert_eq!(
        err.to_string(),
        format!(
            "'old': runtime tree {} still has a background supervisor clauth \
             cannot stop on this host; retry once it has exited",
            tree.display()
        ),
        "the rename refusal pins the exact message"
    );
    assert!(
        tree.exists(),
        "the tree is spared while its supervisor cannot be verified"
    );
    assert!(
        foreign.0.try_wait().is_ok_and(|status| status.is_none()),
        "the foreign pid must not be signalled"
    );
}

/// the stop decision runs BEFORE the unwire — a refused delete of
/// the ACTIVE api profile leaves settings.json, the credentials link and the
/// active marker exactly as they were (the refusal posed by a live foreign
/// pid rather than the now-collecting symlink).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_refused_delete_of_the_active_profile_leaves_it_wired() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "api-acct".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret".to_string()),
        Default::default(),
        None,
    )
    .expect("create api profile");
    config.state.active_profile = Some("api-acct".into());
    let profile = config
        .find(&crate::profile::ProfileName::from("api-acct"))
        .expect("profile present")
        .clone();
    crate::claude::apply_profile_to_claude_settings(&profile, &[]).expect("seed settings.json");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("api-acct")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut foreign = crate::testutil::Owned(
        std::process::Command::new("sleep")
            .args(["100000"])
            .spawn()
            .expect("spawn foreign pid"),
    );
    let start = crate::testutil::proc_start_of(foreign.0.id()).expect("the live start");
    crate::testutil::write_daemon_lock(&tree, foreign.0.id(), &start);

    let guard = rotation_guard("api-acct");
    let res = delete_profile(
        &mut config,
        &crate::profile::ProfileName::from("api-acct"),
        false,
        &guard,
    );
    drop(guard);
    let after = crate::claude::read_claude_endpoint_config().expect("read endpoint");
    let still_listed = config
        .find(&crate::profile::ProfileName::from("api-acct"))
        .is_some();

    assert!(
        res.is_err(),
        "the unverifiable supervisor refused the delete"
    );
    assert_eq!(
        after.api_key.as_deref(),
        Some("sk-secret"),
        "the refused delete kept the api key wired"
    );
    assert_eq!(
        after.base_url.as_deref(),
        Some("https://api.example.com"),
        "the refused delete kept the endpoint wired"
    );
    assert!(still_listed, "the profile is still listed");
    assert_eq!(
        config.state.active_profile,
        Some(crate::profile::ProfileName::from("api-acct")),
        "the active marker is unchanged"
    );
    assert!(
        foreign.0.try_wait().is_ok_and(|status| status.is_none()),
        "the foreign pid must not be signalled"
    );
}

/// renaming a profile first SIGTERMs every runtime tree's own
/// supervisor before the dir moves, the delete twin's stop.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn rename_profile_stops_a_tree_supervisor_first() {
    let home = HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    create_blank_profile(
        &mut config,
        "old".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let tree = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("old")
        .join("runtime-4242-0");
    std::fs::create_dir_all(&tree).expect("mkdir tree");
    let mut sup = crate::testutil::FakeSupervisor::spawn(&tree, false);
    crate::testutil::write_daemon_lock(&tree, sup.pid, &sup.proc_start);

    let guard = rotation_guard("old");
    rename_profile(
        &mut config,
        &crate::profile::ProfileName::from("old"),
        &crate::profile::ProfileName::from("new"),
        &guard,
    )
    .expect("rename");
    drop(guard);

    let status = crate::testutil::reap_bounded(&mut sup.child);
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGTERM),
        "the rename SIGTERMed the tree's supervisor"
    );
    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("old")
            .exists(),
        "the rename moved the profile dir"
    );
}

/// A rename that moves the active profile's directory takes the live link
/// with it before anything later in the rename can fail, so a refused relink
/// never leaves `~/.claude/.credentials.json` dangling; a link into any other
/// directory, and a regular live file, are left alone.
#[cfg(unix)]
#[test]
fn a_moved_profile_directory_takes_the_live_link_with_it() {
    let _home = HomeSandbox::new();
    let old_dir = crate::profile::profile_dir(&ProfileName::from("moved-old")).expect("dir");
    let new_dir = crate::profile::profile_dir(&ProfileName::from("moved-new")).expect("dir");
    let other_dir = crate::profile::profile_dir(&ProfileName::from("other")).expect("dir");
    for dir in [&old_dir, &other_dir] {
        std::fs::create_dir_all(dir).expect("mkdir");
        std::fs::write(dir.join("credentials.json"), b"{\"moved\":true}").expect("store");
    }
    let live = crate::claude::claude_credentials_path().expect("live path");
    crate::claude::publish_credential_link(&live, &old_dir.join("credentials.json")).expect("link");
    std::fs::rename(&old_dir, &new_dir).expect("move");
    repoint_link_into_moved_dir(&old_dir, &new_dir).expect("repoint");
    assert_eq!(
        std::fs::read_link(&live).expect("a link"),
        new_dir.join("credentials.json")
    );
    assert_eq!(std::fs::read(&live).expect("resolves"), b"{\"moved\":true}");

    crate::claude::publish_credential_link(&live, &other_dir.join("credentials.json"))
        .expect("link");
    repoint_link_into_moved_dir(&old_dir, &new_dir).expect("repoint");
    assert_eq!(
        std::fs::read_link(&live).expect("a link"),
        other_dir.join("credentials.json"),
        "a link into another directory stays"
    );

    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(&live, b"{\"regular\":true}").expect("regular file");
    repoint_link_into_moved_dir(&old_dir, &new_dir).expect("repoint");
    assert_eq!(std::fs::read(&live).expect("read"), b"{\"regular\":true}");
    assert!(
        !std::fs::symlink_metadata(&live)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
}

/// The rename moves the live link with the directory before it saves the
/// record or relinks, the steps that can refuse.
#[test]
fn the_rename_repoints_the_link_before_the_steps_that_can_refuse() {
    let src = include_str!("../../src/actions.rs");
    let body = src
        .split_once("pub(crate) fn rename_profile(")
        .expect("rename defined")
        .1
        .split_once("\n}\n")
        .expect("rename closes")
        .0;
    let at = |needle: &str| {
        body.find(needle)
            .unwrap_or_else(|| panic!("rename_profile calls {needle}"))
    };
    let moved = at("std::fs::rename(&old_dir, &new_dir)");
    let repointed = at("repoint_link_into_moved_dir(&old_dir, &new_dir)");
    assert!(moved < repointed, "after the move");
    assert!(repointed < at("save_app_state("), "before the record save");
    assert!(
        repointed < at("link_profile_credentials(new)"),
        "before the relink"
    );
}

/// The prompt's `which profile?` takes one of the two names, exactly, and
/// nothing else.
#[test]
fn the_owner_pick_takes_one_of_the_two_names() {
    let (first, second) = (ProfileName::from("work"), ProfileName::from("home"));
    for (line, picked) in [
        ("work\n", Some("work")),
        ("  home  \n", Some("home")),
        ("Work\n", None),
        ("w\n", None),
        ("\n", None),
        ("", None),
    ] {
        assert_eq!(
            pick_bare_item_owner(line, [&first, &second]).map(ProfileName::as_str),
            picked,
            "{line:?}"
        );
    }
}

/// A CLI settle that fails prints its whole cause chain under the `clauth: `
/// prefix its refusals carry.
#[test]
fn a_failed_cli_settle_prints_like_its_refusal() {
    assert_eq!(
        bare_item_refusal_line(
            &anyhow::anyhow!("connection refused").context("looking up the login's owner")
        ),
        "clauth: looking up the login's owner: connection refused"
    );
}

/// A new profile's save names the save and the profile over the cause it
/// failed on, which the CLI prints under its `clauth: ` prefix; a name the
/// save refuses keeps its own refusal.
#[test]
fn a_failed_new_profile_save_names_the_save_over_its_cause() {
    let home = HomeSandbox::new();
    let existing = Profile::new("work".to_string(), None, None);
    save_profile(&existing).expect("save existing");
    let mut config = empty_config();
    config.add(existing);
    let login: crate::profile::ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": { "accessToken": "item-acc", "refreshToken": "item-ref" }
    }))
    .expect("login");
    // An empty Claude Code settings file fails the save on every platform.
    let settings = home.home().join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().expect("parent")).expect("claude dir");
    std::fs::write(&settings, "").expect("settings");

    let err = save_bare_item_as_profile(&mut config, " fresh\n", login.clone(), None)
        .expect_err("the save fails");
    assert_eq!(
        bare_item_refusal_line(&err),
        format!(
            "clauth: saving the macOS Keychain login into fresh: failed to parse {}",
            settings.display()
        )
    );
    assert!(
        !profile_dir(&ProfileName::from("fresh"))
            .expect("dir")
            .exists()
    );

    let err = save_bare_item_as_profile(&mut config, "work\n", login, None)
        .expect_err("the name is taken");
    assert_eq!(
        bare_item_refusal_line(&err),
        "clauth: a profile named 'work' already exists; re-authenticate it with:  clauth login work"
    );
}

/// The new profile's store write failing (the store immutable on macOS) names
/// the save over its cause, as the snapshot step's failure does.
#[test]
fn a_failed_capture_into_a_new_profile_names_the_save() {
    let _home = HomeSandbox::new();
    let existing = Profile::new("work".to_string(), None, None);
    save_profile(&existing).expect("save existing");
    let mut config = empty_config();
    config.add(existing);
    let login: crate::profile::ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": { "accessToken": "item-acc", "refreshToken": "item-ref" }
    }))
    .expect("login");
    // A file where the new profile's directory goes fails the capture's store
    // write on every platform.
    let dir = profile_dir(&ProfileName::from("fresh")).expect("dir");
    std::fs::write(&dir, "").expect("blocker");

    let err = save_bare_item_as_profile(&mut config, " fresh\n", login, None)
        .expect_err("the capture fails");
    assert_eq!(
        err.to_string(),
        "saving the macOS Keychain login into fresh"
    );
    assert_eq!(
        err.root_cause()
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::AlreadyExists)
    );
    assert!(config.find(&ProfileName::from("fresh")).is_none());
}

/// The prompt's new-profile save lands on profiles.toml as it is once the
/// name was typed: a profile another clauth created and a switch the daemon
/// made while the prompts were open both survive it.
#[test]
fn the_prompts_new_profile_save_keeps_what_landed_during_the_prompts() {
    let _home = HomeSandbox::new();
    let work = Profile::new("work".to_string(), None, None);
    save_profile(&work).expect("save work");
    let mut stale = empty_config();
    stale.add(work);
    stale.state.profiles = vec![ProfileName::from("work")];
    stale.state.active_profile = Some(ProfileName::from("work"));
    save_profile(&Profile::new("other".to_string(), None, None)).expect("save other");
    crate::profile::save_app_state(&AppState {
        active_profile: Some(ProfileName::from("other")),
        profiles: vec![ProfileName::from("work"), ProfileName::from("other")],
        ..AppState::default()
    })
    .expect("persist state");
    let login: crate::profile::ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": { "accessToken": "item-acc", "refreshToken": "item-ref" }
    }))
    .expect("login");

    save_bare_item_as_profile_fresh(&mut stale, " fresh\n", login, None).expect("saved");
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(
        state.profiles,
        vec![
            ProfileName::from("work"),
            ProfileName::from("other"),
            ProfileName::from("fresh")
        ]
    );
    assert_eq!(state.active_profile, Some(ProfileName::from("other")));
    assert_eq!(stale.state.active_profile, Some(ProfileName::from("other")));
}

/// Every call under `src/` of the bare-item settle, its off-loop twin or the
/// prompt's save is a CLI one unless it sits in the daemon, the MCP server or
/// the headless switch the MCP server and the REST API share: a CLI one
/// reports its failure on stderr under the `clauth: ` prefix, a headless one
/// keeps its own reply, and no headless file or fn names the stderr report at
/// all. A name used other than by a call (an import, a function pointer)
/// fails the scan, which cannot follow it. The sites are macOS-only, so no
/// run on another platform reaches them. Unscanned: the engine defining the
/// settle, and the TUI, which reaches it through its source and is no CLI
/// surface. Unseen: a parenthesis inside a string literal in a call's
/// arguments, and a headless report reached through a helper fn.
#[test]
fn every_cli_settle_reports_its_failure_and_the_headless_switch_does_not() {
    const NAMES: [&str; 3] = [
        "settle_bare_keychain_item",
        "settle_bare_keychain_item_off_loop",
        "save_bare_keychain_item",
    ];
    const REPORTED: &str = "report_failed_cli_settle";
    // The byte after the parenthesis `text` opens with closes.
    fn closed(text: &str) -> Option<usize> {
        if !text.starts_with('(') {
            return None;
        }
        let mut depth = 0usize;
        for (at, c) in text.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at + 1);
                    }
                }
                _ => {}
            }
        }
        None
    }
    fn enclosing_fn(before: &str) -> Option<&str> {
        before.lines().rev().find_map(|line| {
            let line = line.trim_start();
            let (qualifiers, rest) = line.split_once("fn ")?;
            if qualifiers
                .split_whitespace()
                .all(|word| matches!(word, "pub" | "pub(crate)" | "async" | "const"))
            {
                rest.split(['(', '<']).next()
            } else {
                None
            }
        })
    }
    struct Site {
        at: String,
        within: String,
        reported: bool,
    }

    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = crate::testutil::rs_files(&src);
    assert!(
        files.len() > 10,
        "the scan found {} files under src/",
        files.len()
    );
    let (mut cli, mut headless) = (Vec::new(), Vec::new());
    for file in &files {
        let rel = file
            .strip_prefix(&src)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "claude.rs" || rel == "tui/app.rs" {
            continue;
        }
        let text = std::fs::read_to_string(file).expect("read");
        let code = text
            .lines()
            .map(|line| {
                if line.trim_start().starts_with("//") {
                    ""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        for (at, _) in code.match_indices(REPORTED) {
            let before = &code[..at];
            if before.ends_with("fn ") {
                continue;
            }
            let within = enclosing_fn(before).unwrap_or("");
            assert!(
                !(rel.starts_with("daemon/")
                    || rel.starts_with("mcp/")
                    || within == "switch_profile_noninteractive"),
                "{rel}:{} in {within} prints a CLI settle report",
                before.matches('\n').count() + 1
            );
        }
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        for (at, _) in code.match_indices("_bare_keychain_item") {
            let start = code[..at].rfind(|c| !ident(c)).map_or(0, |i| i + 1);
            let end = code[at..]
                .find(|c| !ident(c))
                .map_or(code.len(), |i| at + i);
            let name = &code[start..end];
            if !NAMES.contains(&name) {
                continue;
            }
            let before = &code[..start];
            if before.ends_with("fn ") {
                continue;
            }
            let line = before.matches('\n').count() + 1;
            let site = format!("{rel}:{line}");
            let after = &code[end..];
            assert!(
                after.starts_with('('),
                "{site} uses {name} other than by a call"
            );
            let call_end = closed(after).unwrap_or_else(|| panic!("{site}: the call closes"));
            let reported = after[call_end..]
                .trim_start()
                .strip_prefix(".map_err")
                .and_then(|mapped| {
                    let mapper_end = closed(mapped)?;
                    Some(
                        mapped[..mapper_end - 1].trim_end().ends_with(REPORTED)
                            && mapped[mapper_end..].starts_with('?'),
                    )
                })
                .unwrap_or(false);
            let within = enclosing_fn(before)
                .unwrap_or_else(|| panic!("{site} sits in a function"))
                .to_string();
            let site = Site {
                at: site,
                within,
                reported,
            };
            if rel.starts_with("daemon/")
                || rel.starts_with("mcp/")
                || site.within == "switch_profile_noninteractive"
            {
                headless.push(site);
            } else {
                cli.push(site);
            }
        }
    }
    for site in &cli {
        assert!(
            site.reported,
            "{} in {} reports a failed settle or save on stderr",
            site.at, site.within
        );
    }
    for site in &headless {
        assert!(
            !site.reported,
            "{} in {} keeps its own reply",
            site.at, site.within
        );
    }
    assert!(
        headless
            .iter()
            .any(|site| site.within == "switch_profile_noninteractive"),
        "the MCP and REST switch settles"
    );
    let at = |sites: &[Site]| sites.iter().map(|s| s.within.clone()).collect::<Vec<_>>();
    assert_eq!(cli.len(), 5, "the CLI sites: {:?}", at(&cli));
    assert_eq!(headless.len(), 4, "the headless sites: {:?}", at(&headless));
}

/// A switch and a chain edit another process lands while a capture's login
/// runs (the caller's `AppConfig` was read before it) survive the capture's
/// save, for a new account and an overwrite alike.
#[test]
fn a_capture_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in ["a", "b"] {
        capture_into_profile(
            &mut fresh,
            name.to_string(),
            Default::default(),
            None,
            login_snapshot(name, None),
        )
        .expect("seed capture");
    }
    let a = crate::profile::ProfileName::from("a");
    let b = crate::profile::ProfileName::from("b");
    let mut stale = crate::profile::load_config().expect("stale read");
    let stale_active = stale.state.active_profile.clone();

    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        let other = if stale_active.as_ref() == Some(&a) {
            &b
        } else {
            &a
        };
        state.set_active(Some(other.clone()), held);
        state.fallback_chain = vec![b.clone(), a.clone()];
        crate::profile::save_app_state(&state)
    })
    .expect("meantime switch");
    let meantime = crate::profile::load_app_state().expect("meantime read");

    capture_into_profile(
        &mut stale,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None),
    )
    .expect("capture over a stale config");
    let after = crate::profile::load_app_state().expect("after capture");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "a new-account capture keeps the switch made meanwhile"
    );
    assert_eq!(
        after.fallback_chain, meantime.fallback_chain,
        "a new-account capture keeps the chain edit made meanwhile"
    );
    assert!(
        after
            .profiles
            .contains(&crate::profile::ProfileName::from("c")),
        "the capture still registers its account"
    );

    let mut stale = crate::profile::load_config().expect("second stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.set_active(Some(b.clone()), held);
        state.fallback_chain = vec![a.clone()];
        crate::profile::save_app_state(&state)
    })
    .expect("second meantime switch");
    let meantime = crate::profile::load_app_state().expect("second meantime read");

    overwrite_captured_profile(
        &mut stale,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a2", None),
    )
    .expect("overwrite over a stale config");
    let after = crate::profile::load_app_state().expect("after overwrite");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "an overwrite keeps the switch made meanwhile"
    );
    assert_eq!(
        after.fallback_chain, meantime.fallback_chain,
        "an overwrite keeps the chain edit made meanwhile"
    );
}

/// Seed `["a", "b"]` through a capture so both exist on disk and the first is
/// the active one.
fn seed_two_captured() -> (crate::profile::ProfileName, crate::profile::ProfileName) {
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in ["a", "b"] {
        capture_into_profile(
            &mut fresh,
            name.to_string(),
            Default::default(),
            None,
            login_snapshot(name, None),
        )
        .expect("seed capture");
    }
    (
        crate::profile::ProfileName::from("a"),
        crate::profile::ProfileName::from("b"),
    )
}

/// A peer's ceiling of 7 on `name`, landed after the caller's read.
fn peer_sets_a_ceiling(name: &crate::profile::ProfileName) {
    crate::profile::update_profile_config(name, |p| {
        p.max_auto_spend = Some(7.0);
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    assert_eq!(
        crate::profile::load_profile(name)
            .expect("control read")
            .max_auto_spend,
        Some(7.0),
        "control: the peer edit landed"
    );
}

/// An overwrite (a `clauth login <existing>` landing after its slow browser
/// step) installs its login onto the profile re-read off disk: a peer's edit
/// to another field of the account survives it.
#[test]
fn an_overwrite_keeps_a_peer_edit_to_another_field() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    peer_sets_a_ceiling(&b);
    overwrite_captured_profile(
        &mut stale,
        &b,
        &crate::testutil::profile_id("b"),
        login_snapshot("b2", None),
    )
    .expect("overwrite");
    let disk = crate::profile::load_profile(&b).expect("reload");
    assert_eq!(
        disk.max_auto_spend,
        Some(7.0),
        "the peer's ceiling survives the overwrite"
    );
    assert_eq!(
        disk.refresh_token(),
        Some("b2"),
        "the overwrite's own login landed"
    );
    assert_eq!(
        stale.find(&b).expect("in memory").refresh_token(),
        Some("b2"),
        "memory mirrors the installed login"
    );
}

/// An OAuth reauth keeps the stored endpoint and key as a pair: the pair a
/// peer set after the caller's read is the one kept, never the caller's.
#[test]
fn a_reauth_overwrite_keeps_the_endpoint_and_key_a_peer_set() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        p.base_url = Some("https://api.deepseek.com/anthropic".into());
        p.api_key = Some("sk-fake-peer".into());
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    assert_eq!(
        crate::profile::load_profile(&b)
            .expect("control read")
            .api_key
            .as_deref(),
        Some("sk-fake-peer"),
        "control: the peer edit landed"
    );
    overwrite_captured_profile(
        &mut stale,
        &b,
        &crate::testutil::profile_id("b"),
        login_snapshot("b2", None),
    )
    .expect("overwrite");
    let disk = crate::profile::load_profile(&b).expect("reload");
    assert_eq!(
        disk.api_key.as_deref(),
        Some("sk-fake-peer"),
        "the peer's key survives the reauth"
    );
    assert_eq!(
        disk.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "the peer's endpoint survives the reauth"
    );
    assert_eq!(
        stale.find(&b).expect("in memory").api_key.as_deref(),
        Some("sk-fake-peer"),
        "memory mirrors the kept key"
    );
}

/// The switch snapshot (every `switch_profile_locked` runs it on the outgoing
/// account) lands the live login on the profile re-read off disk: a peer's
/// edit to another field of the outgoing account survives it.
#[test]
fn a_switch_snapshot_keeps_a_peer_edit_to_the_outgoing_account() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    assert_eq!(
        stale.state.active_profile.as_ref(),
        Some(&a),
        "fixture: a is active"
    );
    peer_sets_a_ceiling(&a);
    crate::claude::snapshot_active_credentials(&mut stale).expect("snapshot");
    assert_eq!(
        crate::profile::load_profile(&a)
            .expect("reload")
            .max_auto_spend,
        Some(7.0),
        "the peer's ceiling survives the switch snapshot"
    );
}

/// A log out blanks the login on the profile re-read off disk: a peer's edit
/// to another field of the account survives it.
#[test]
fn a_clear_keeps_a_peer_edit_to_another_field() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    peer_sets_a_ceiling(&b);
    clear_profile_credentials(&mut stale, &b).expect("clear");
    let disk = crate::profile::load_profile(&b).expect("reload");
    assert_eq!(
        disk.max_auto_spend,
        Some(7.0),
        "the peer's ceiling survives the clear"
    );
    assert!(disk.credentials.is_none(), "the clear's own blank landed");
}

/// `enable` decides "already enabled" off the profile re-read under its hold:
/// a peer's disable after the caller's read is cleared and reported as a
/// change.
#[test]
fn an_enable_clears_a_disable_a_peer_landed_meanwhile() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        p.disabled = true;
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    assert!(
        crate::profile::load_profile(&b)
            .expect("control read")
            .disabled,
        "control: the peer disable landed"
    );
    let changed = enable_profile(&mut stale, &b).expect("enable");
    assert!(
        !crate::profile::load_profile(&b).expect("reload").disabled,
        "the account is enabled on disk"
    );
    assert!(changed, "the enable reports the change it made");
}

/// `disable` refuses the account a peer made active after the caller's read
/// (the CLI's confirm prompt is an unbounded wait), leaving it enabled.
#[test]
fn a_disable_refuses_an_account_a_peer_made_active_meanwhile() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    assert_eq!(
        stale.state.active_profile.as_ref(),
        Some(&a),
        "fixture: a is active in the caller's read"
    );
    crate::profile::update_app_state(|s, held| s.set_active(Some(b.clone()), held))
        .expect("peer switch");
    let err = disable_profile(&mut stale, &b).expect_err("disable must refuse");
    assert_eq!(
        err.to_string(),
        "'b' is the active account, switch away first"
    );
    assert!(
        !crate::profile::load_profile(&b).expect("reload").disabled,
        "the active account stays enabled"
    );
}

/// The live settings may carry an env key only this process's copy still
/// holds (a peer dropped it from disk since): removing it strips it from the
/// live file too.
#[test]
fn an_env_edit_strips_a_key_only_memory_still_holds_from_live_settings() {
    let _home = HomeSandbox::new();
    let mut config = acct_config();
    config.state.active_profile = Some("acct".into());
    crate::profile::update_app_state(|s, held| s.set_active(Some("acct".into()), held))
        .expect("persist the active marker");
    let acct = crate::profile::ProfileName::from("acct");
    edit_profile_env(&mut config, &acct, |e| {
        *e = BTreeMap::from([
            ("KEEP".to_string(), "1".to_string()),
            ("DROP".to_string(), "2".to_string()),
        ]);
    })
    .expect("write both");
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        live.contains(&"KEEP".to_string()) && live.contains(&"DROP".to_string()),
        "control: both keys reached the live settings"
    );
    crate::profile::update_profile_config(&acct, |p| {
        p.env.remove("DROP");
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    edit_profile_env(&mut config, &acct, |e| {
        e.remove("DROP");
    })
    .expect("drop one");
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        live.contains(&"KEEP".to_string()),
        "the kept key stays live"
    );
    assert!(
        !live.contains(&"DROP".to_string()),
        "the key memory still held is stripped from the live settings"
    );
}

/// A duplicate copies its source as disk holds it under the create's hold: a
/// key a peer replaced after the caller's read is the one copied.
#[test]
fn a_duplicate_copies_the_source_as_disk_holds_it() {
    let _home = HomeSandbox::new();
    let a = crate::profile::ProfileName::from("a");
    crate::profile::save_profile(&Profile::new(
        "a".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fake-old".to_string()),
    ))
    .expect("save a");
    crate::testutil::register_names(&["a"]);
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&a, |p| {
        p.api_key = Some("sk-fake-new".into());
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    duplicate_profile(&mut stale, &a, "b".to_string()).expect("duplicate");
    let b = crate::profile::ProfileName::from("b");
    assert_eq!(
        crate::profile::load_profile(&b)
            .expect("reload")
            .api_key
            .as_deref(),
        Some("sk-fake-new"),
        "the duplicate starts on the key disk holds"
    );
}

/// An api-key log out deletes a torn credential store only while disk still
/// holds it torn: a store a peer repaired since the caller's read is kept.
#[test]
fn an_api_key_log_out_keeps_a_store_a_peer_repaired_meanwhile() {
    let _home = HomeSandbox::new();
    let acct = crate::profile::ProfileName::from("acct");
    save_profile(&Profile::new(
        "acct".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fake-key".to_string()),
    ))
    .expect("save acct");
    crate::testutil::register_names(&["acct"]);
    let store = crate::profile::profile_dir(&acct)
        .expect("dir")
        .join("credentials.json");
    std::fs::write(&store, "{ torn").expect("tear the store");
    let mut stale = crate::profile::load_config().expect("stale read");
    assert!(
        stale
            .find(&acct)
            .expect("in memory")
            .unreadable_credentials_store
            .is_some(),
        "control: the caller read a torn store"
    );
    crate::lock::with_state_lock(|held| {
        crate::profile::write_profile_credentials(&acct, Some(&oauth_pair("repaired")), held)
    })
    .expect("peer repair");
    clear_profile_api_key(&mut stale, &acct).expect("log out");
    assert!(store.exists(), "the repaired store stays");
}

/// A settings edit re-applies the live settings off the active marker disk
/// holds: an account a peer switched to after the caller's read gets its edit
/// stamped live, and the one it switched away from does not.
#[test]
fn a_settings_edit_applies_live_off_the_active_marker_on_disk() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_app_state(|s, held| s.set_active(Some(b.clone()), held))
        .expect("peer switch");
    edit_profile_env(&mut stale, &b, |e| {
        e.insert("NOW_ACTIVE".to_string(), "1".to_string());
    })
    .expect("edit b");
    edit_profile_env(&mut stale, &a, |e| {
        e.insert("NO_LONGER_ACTIVE".to_string(), "1".to_string());
    })
    .expect("edit a");
    let live = crate::claude::claude_settings_env_keys().expect("read settings");
    assert!(
        live.contains(&"NOW_ACTIVE".to_string()),
        "the account active on disk gets its edit live"
    );
    assert!(
        !live.contains(&"NO_LONGER_ACTIVE".to_string()),
        "the account switched away from does not"
    );
}

/// A disable of an account a peer deleted after the caller's read names it.
#[test]
fn a_disable_of_an_account_a_peer_deleted_names_it() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_app_state(|s, held| s.remove(&b, held)).expect("peer roster delete");
    let err = disable_profile(&mut stale, &b).expect_err("disable must refuse");
    assert_eq!(err.to_string(), "profile 'b' not found");
}

fn live_credentials_path() -> std::path::PathBuf {
    crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json")
}

fn live_settings() -> serde_json::Value {
    let path = crate::claude::claude_settings_path().expect("settings path");
    serde_json::from_str(&std::fs::read_to_string(path).expect("read settings"))
        .expect("parse settings")
}

/// The live `settings.json` env `ENDPOINT`, or `None` when absent.
fn live_endpoint() -> Option<String> {
    live_settings()["env"]["ENDPOINT"]
        .as_str()
        .map(str::to_string)
}

/// Seed the user's own `ENDPOINT = "user"` into the live `settings.json`.
fn seed_user_endpoint() {
    let path = crate::claude::claude_settings_path().expect("settings path");
    let mut live = if path.exists() {
        live_settings()
    } else {
        serde_json::json!({})
    };
    live["env"]["ENDPOINT"] = serde_json::json!("user");
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("ser"))
        .expect("seed user endpoint");
    assert_eq!(live_endpoint().as_deref(), Some("user"), "control: seeded");
}

/// A switch onto an account covering the user's key, made while no account is
/// active (after a switch-off), then a switch away, puts the user's value back.
#[test]
fn a_cover_landed_from_switched_off_comes_back_on_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit inactive b");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "an inactive edit writes nothing live"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "b covers");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value comes back"
    );
}

/// The same flow with a stays active throughout: the control for the test above.
#[test]
fn a_cover_landed_from_an_active_account_comes_back_on_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit inactive b");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "b covers");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value comes back"
    );
}

/// A switch onto an account a peer dropped the api key from mirrors the typed
/// endpoint and console beside the derived ones: every endpoint row in memory
/// answers what a fresh load of `config.toml` answers.
#[test]
fn a_switch_mirrors_the_typed_endpoint_a_peer_dropped_the_key_from() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    // An Alibaba endpoint the account's key makes live, beside its login.
    let url = "https://coding-intl.dashscope.aliyuncs.com";
    crate::profile::update_profile_config(&b, |p| {
        p.replace_base_url(Some(url.to_string()));
        p.api_key = Some("sk-b".to_string());
        Ok(())
    })
    .expect("stage the endpoint")
    .expect("b stays on the roster");
    let mut config = crate::profile::load_config().expect("load");
    assert_eq!(
        config.find(&b).expect("b in memory").base_url.as_deref(),
        Some(url),
        "control: memory routes the keyed url"
    );

    // The race: a peer logs the account out and moves its console session, so
    // disk hides the saved url behind the login while the typed url stands.
    crate::profile::update_profile_config(&b, |p| {
        p.api_key = None;
        p.set_console(Some(crate::profile::ConsoleCredential {
            token: "console-b".to_string(),
            site: crate::profile::ConsoleSite::International,
            region: "ap-southeast-1".to_string(),
        }));
        Ok(())
    })
    .expect("peer edit")
    .expect("b stays on the roster");
    let disk = crate::profile::load_profile(&b).expect("the peer state on disk");
    assert_eq!(disk.base_url, None, "control: the login hides the url");
    assert_eq!(
        disk.saved_base_url().as_deref(),
        Some(url),
        "control: the peer kept the typed url"
    );
    assert!(
        disk.console.is_some(),
        "control: the peer's console is saved"
    );

    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));

    let fresh = crate::profile::load_profile(&b).expect("fresh load");
    let memory = config.find(&b).expect("b in memory");
    assert_eq!(memory.base_url, fresh.base_url);
    assert_eq!(
        memory.saved_base_url(),
        fresh.saved_base_url(),
        "memory saves the url a fresh load saves"
    );
    assert_eq!(
        memory.console, fresh.console,
        "memory holds the console session a fresh load holds"
    );
}

/// A switch onto an account whose effort a peer changed on disk mirrors it
/// into memory: the Setup row answers what a fresh load of `config.toml`
/// answers.
#[test]
fn a_switch_mirrors_an_effort_a_peer_changed_meanwhile() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    crate::profile::update_profile_config(&b, |p| {
        p.effort = Some("high".to_string());
        Ok(())
    })
    .expect("stage the effort")
    .expect("b stays on the roster");
    let mut config = crate::profile::load_config().expect("load");
    assert_eq!(
        config.find(&b).expect("b in memory").effort.as_deref(),
        Some("high"),
        "control: memory holds the staged effort"
    );

    // The race: a peer changes the account's effort after this copy loaded.
    crate::profile::update_profile_config(&b, |p| {
        p.effort = Some("max".to_string());
        Ok(())
    })
    .expect("peer edit")
    .expect("b stays on the roster");
    assert_eq!(
        crate::profile::load_profile(&b)
            .expect("control read")
            .effort
            .as_deref(),
        Some("max"),
        "control: the peer edit landed"
    );

    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));

    let fresh = crate::profile::load_profile(&b).expect("fresh load");
    assert_eq!(
        config.find(&b).expect("b in memory").effort,
        fresh.effort,
        "memory mirrors the effort a fresh load holds"
    );
}

/// A covering account switched off, then deleted while inactive: the next
/// switch reads the user's value, never the deleted account's.
#[test]
fn deleting_a_switched_off_coverer_gives_the_user_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    let rotation = crate::actions::rotation_guard_for_mutation(&a).expect("rotation guard");
    delete_profile(&mut config, &a, false, &rotation).expect("delete a");
    drop(rotation);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value comes back"
    );
}

/// Deleting the ACTIVE covering account gives the user's value back.
#[test]
fn deleting_the_active_coverer_gives_the_user_value_back() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    let rotation = crate::actions::rotation_guard_for_mutation(&a).expect("rotation guard");
    delete_profile(&mut config, &a, false, &rotation).expect("delete a");
    drop(rotation);
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value comes back"
    );
}

/// A covering key the active account's `config.toml` gained outside the TUI
/// (a hand edit), landed by any later settings apply, comes back on switch away.
#[test]
fn a_hand_added_cover_comes_back_on_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "mine".to_string());
        Ok(())
    })
    .expect("hand edit")
    .expect("on roster");
    edit_profile_env(&mut config, &a, |e| {
        e.insert("OTHER".to_string(), "x".to_string());
    })
    .expect("an unrelated env edit applies the account");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value comes back"
    );
}

/// No cover ever lands: an inactive account names the user's key, the state is
/// switched off, and a switch onto an account lacking it keeps the user's value.
#[test]
fn a_switch_from_off_keeps_a_user_key_no_account_ever_applied() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit inactive b");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value stays"
    );
}

/// Hand-edit the live `settings.json` env: `key` set to `value`, or removed at
/// `None`, the way the user or a pre-record clauth would.
fn set_live_env(key: &str, value: Option<&str>) {
    let path = crate::claude::claude_settings_path().expect("settings path");
    let mut live = if path.exists() {
        live_settings()
    } else {
        serde_json::json!({ "env": {} })
    };
    let env = live["env"].as_object_mut().expect("env object");
    match value {
        Some(value) => env.insert(key.to_string(), serde_json::json!(value)),
        None => env.remove(key),
    };
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("ser"))
        .expect("hand-edit live settings");
}

fn base_env_path() -> std::path::PathBuf {
    crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("base-env.json")
}

/// The parsed `~/.clauth/base-env.json`.
fn base_env_record() -> serde_json::Value {
    crate::profile::read_json_file::<serde_json::Value>(&base_env_path()).expect("parse record")
}

/// Whether `~/.clauth/base-env.json` holds an entry for `key`.
fn base_env_record_names(key: &str) -> bool {
    base_env_path().exists() && base_env_record()["keys"].get(key).is_some()
}

/// Remove `~/.clauth/base-env.json`, stamp included: the state a clauth that
/// predates the record leaves behind.
fn forget_base_env_record() {
    match std::fs::remove_file(base_env_path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("remove record: {e}"),
        _ => {}
    }
}

fn seed_third_captured() -> crate::profile::ProfileName {
    let mut config = crate::profile::load_config().expect("read");
    capture_into_profile(
        &mut config,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None),
    )
    .expect("seed capture");
    crate::profile::ProfileName::from("c")
}

/// A value the user sets while an account covers the key is the user's newest:
/// the uncover keeps it instead of reverting to the value saved at cover start.
#[test]
fn a_user_edit_made_while_covered_survives_the_uncover() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    set_live_env("ENDPOINT", Some("user-later"));
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user-later"));
}

/// A cover a clauth without the record landed (the live value is the
/// outgoing account's own, no entry) is still stripped: from a sibling's
/// settings built off the live file, and from the live file on switch away.
#[test]
fn a_cover_from_before_the_record_is_stripped_from_a_sibling_and_on_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    forget_base_env_record();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "a-secret".to_string());
        Ok(())
    })
    .expect("a carries the key")
    .expect("on roster");
    config = crate::profile::load_config().expect("re-read");
    set_live_env("ENDPOINT", Some("a-secret"));
    assert!(!base_env_record_names("ENDPOINT"), "control: no entry");

    let strip = outgoing_env_keys_now(&config).expect("strip list");
    let sibling = config.find(&b).cloned().expect("b");
    let copy: serde_json::Value = serde_json::from_str(
        &crate::claude::build_claude_settings_json(
            Some(&crate::claude::claude_settings_path().expect("settings path")),
            &sibling,
            &strip,
        )
        .expect("build b's copy"),
    )
    .expect("copy parses");
    assert_eq!(
        copy["env"].get("ENDPOINT"),
        None,
        "the sibling never sees a's value"
    );

    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint(), None, "the switch away strips a's value");
}

/// The first apply after an upgrade that keeps a pre-record cover in place
/// never saves the account's own value as the user's: the switch away still
/// strips it instead of writing it back.
#[test]
fn a_cover_from_before_the_record_is_never_saved_as_the_users_value() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    forget_base_env_record();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "a-secret".to_string());
        Ok(())
    })
    .expect("a carries the key")
    .expect("on roster");
    config = crate::profile::load_config().expect("re-read");
    set_live_env("ENDPOINT", Some("a-secret"));
    edit_profile_env(&mut config, &a, |e| {
        e.insert("OTHER".to_string(), "x".to_string());
    })
    .expect("an unrelated env edit re-applies a");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("a-secret"),
        "a still covers"
    );
    assert_eq!(
        base_env_record()["v"],
        serde_json::json!(2),
        "the first apply after the upgrade stamps the record"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint(),
        None,
        "a's value never comes back as the user's"
    );
}

/// An account whose own value equals the user's covers and uncovers it, and
/// the user's value stays.
#[test]
fn an_account_value_equal_to_the_users_stays_after_the_cover() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit inactive b");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// Two accounts cover one key in turn, the first from a switched-off state;
/// the unset that ends the second account's cover gives the user's value back.
#[test]
fn two_accounts_covering_one_key_in_turn_give_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    for (name, value) in [(&a, "a-value"), (&b, "b-value")] {
        edit_profile_env(&mut config, name, |e| {
            e.insert("ENDPOINT".to_string(), value.to_string());
        })
        .expect("edit inactive account");
    }
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint().as_deref(), Some("a-value"), "a covers");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("b-value"),
        "b takes the cover"
    );
    edit_profile_env(&mut config, &b, |e| {
        e.remove("ENDPOINT");
    })
    .expect("unset on active b");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// A managed key no profile field sets (`ANTHROPIC_CUSTOM_HEADERS`) holding the
/// user's own value is saved when an account's `[env]` covers it and comes
/// back when the cover ends, like any custom key.
#[test]
fn a_users_own_unlabelled_managed_key_comes_back_after_a_cover() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    set_live_env("ANTHROPIC_CUSTOM_HEADERS", Some("x-user: 1"));
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ANTHROPIC_CUSTOM_HEADERS".to_string(), "x-a: 1".to_string());
    })
    .expect("edit active a");
    assert_eq!(
        live_settings()["env"]["ANTHROPIC_CUSTOM_HEADERS"].as_str(),
        Some("x-a: 1"),
        "a covers"
    );
    assert!(
        base_env_record_names("ANTHROPIC_CUSTOM_HEADERS"),
        "the user's value is saved"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_settings()["env"]["ANTHROPIC_CUSTOM_HEADERS"].as_str(),
        Some("x-user: 1")
    );
}

/// A covered key the user deletes from the live file during the cover stays
/// deleted when the cover ends: after the stamp only a current clauth writes,
/// and it never deletes a covered key, so a missing key is the user's call.
#[test]
fn a_key_the_user_deleted_during_a_cover_stays_deleted() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    set_live_env("ENDPOINT", None);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint(), None, "the deletion stands");
    assert!(!base_env_record_names("ENDPOINT"), "the entry retires");
    assert!(switch_profile_locked(&mut config, &a).expect("switch back to a"));
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers again");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b again"));
    assert_eq!(
        live_endpoint(),
        None,
        "a later cover's end never brings the deleted value back"
    );
}

/// An outgoing account whose `config.toml` no longer reads cannot say which
/// value it wrote, so a key it is listed for with no record entry counts as
/// clauth's: dropped from a sibling's copy and on switch away, never kept as
/// the user's.
#[test]
fn an_unreadable_outgoing_account_still_has_its_key_stripped() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    forget_base_env_record();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "a-secret".to_string());
        Ok(())
    })
    .expect("a carries the key")
    .expect("on roster");
    config = crate::profile::load_config().expect("re-read");
    set_live_env("ENDPOINT", Some("a-secret"));
    std::fs::write(
        crate::profile::profile_subpath(&a, "config.toml").expect("a's config path"),
        "not = [toml",
    )
    .expect("corrupt a's config");
    assert!(
        crate::profile::read_profile(&a).is_err(),
        "control: a no longer reads"
    );
    assert!(!base_env_record_names("ENDPOINT"), "control: no entry");

    let strip = outgoing_env_keys_now(&config).expect("strip list");
    assert!(strip.iter().any(|k| k == "ENDPOINT"), "control: listed");
    let sibling = config.find(&b).cloned().expect("b");
    let copy: serde_json::Value = serde_json::from_str(
        &crate::claude::build_claude_settings_json(
            Some(&crate::claude::claude_settings_path().expect("settings path")),
            &sibling,
            &strip,
        )
        .expect("an unreadable account never blocks the build"),
    )
    .expect("copy parses");
    assert_eq!(
        copy["env"].get("ENDPOINT"),
        None,
        "the sibling never sees a's value"
    );

    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint(), None, "the switch away strips a's value");
}

/// The first live settings apply stamps `~/.clauth/base-env.json` with the
/// record's version, and the stamp stays once no entry is left.
#[test]
fn the_first_settings_apply_stamps_the_record_and_keeps_it_while_empty() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    assert_eq!(
        base_env_record(),
        serde_json::json!({ "v": 2, "active": "a", "keys": {}, "models": {}, "marker": "a" }),
        "stamped at the first apply, naming the account it saw active"
    );
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert!(
        base_env_record_names("ENDPOINT"),
        "control: the cover saved"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        base_env_record(),
        serde_json::json!({ "v": 2, "active": "b", "keys": {}, "models": {}, "marker": "b" }),
        "the last entry retired, the stamp stays"
    );
}

/// From a switched-off state, a `config.toml` that no longer reads on an
/// account unrelated to the key never makes the user's value clauth's.
#[test]
fn an_unrelated_unreadable_account_never_takes_the_users_key_from_off() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit inactive b");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    std::fs::write(
        crate::profile::profile_subpath(&c, "config.toml").expect("c's config path"),
        "not = [toml",
    )
    .expect("corrupt c's config");
    assert!(
        crate::profile::read_profile(&c).is_err(),
        "control: c no longer reads"
    );
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the user's value stays"
    );
}

/// Committing, on the active account, the very value the user's key already
/// holds keeps it as the user's: the switch away leaves it in place.
#[test]
fn pinning_the_users_own_value_on_the_active_account_keeps_it_after_the_cover() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit active a");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// From a switched-off state, a switch onto an account whose own value equals
/// the user's, then away, keeps the user's value.
#[test]
fn a_switch_from_off_onto_an_account_holding_the_users_value_keeps_it() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit inactive b");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// b takes over a's cover, and the record update that follows b's live write
/// is lost (an io failure or a kill between the two writes): b's unset still
/// gives the user's value back and leaves nothing of b's live.
#[test]
fn a_takeover_whose_record_update_was_lost_still_gives_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    let before_takeover = std::fs::read(base_env_path()).expect("read record");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("b-value"),
        "b takes the cover"
    );
    std::fs::write(base_env_path(), &before_takeover).expect("lose the update");
    edit_profile_env(&mut config, &b, |e| {
        e.remove("ENDPOINT");
    })
    .expect("unset on active b");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// "switch off all" ends a cover like a switch away: the user's value comes
/// back at once and the entry retires.
#[test]
fn switching_off_gives_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(live_endpoint().as_deref(), Some("user"));
    assert!(!base_env_record_names("ENDPOINT"), "the entry retires");
}

/// The record keeps the user's own value (it is what comes back) but never a
/// covering account's raw value, which can be a secret.
#[test]
fn the_record_never_holds_an_accounts_own_value() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-secret-value".to_string());
    })
    .expect("edit active a");
    let raw = std::fs::read_to_string(base_env_path()).expect("read record");
    assert!(
        base_env_record_names("ENDPOINT"),
        "control: the cover saved"
    );
    assert!(
        !raw.contains("a-secret-value"),
        "the account's value is not in the record"
    );
    assert!(raw.contains("\"user\""), "the user's value is");
}

/// A record that does not parse never blocks a switch whose two accounts
/// cover no key, and the switch leaves the torn bytes for the user to repair.
#[test]
fn a_torn_record_never_blocks_a_switch_that_touches_no_covered_key() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read record"),
        "{ torn",
        "the torn bytes stay"
    );
}

/// The record save that precedes a first cover's live write is its crash
/// guard: when that save fails, the live file keeps the user's value.
#[test]
fn a_failed_record_save_leaves_the_live_file_untouched() {
    let home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    let fail = crate::claude::FailBaseEnvSave::new(&home);
    let edit = edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    });
    drop(fail);
    assert!(edit.is_err(), "the failed save fails the edit");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// A value the user sets during a cover, then commits on the covering account
/// itself, stays the user's: the edit's new value on disk never reads as
/// clauth's earlier write, so the switch away keeps it.
#[test]
fn committing_the_users_newer_value_on_the_covering_account_keeps_it() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    set_live_env("ENDPOINT", Some("user-later"));
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "user-later".to_string());
    })
    .expect("commit the user's newer value on a");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user-later"));
}

/// A switch-off drops an `[env]` key a profile field also sets, as a switch
/// away does: a `claude` started while off never runs on the departed
/// account's token.
#[test]
fn switching_off_drops_an_env_key_a_profile_field_sets() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ANTHROPIC_AUTH_TOKEN".to_string(), "a-token".to_string());
    })
    .expect("edit active a");
    assert_eq!(
        live_settings()["env"]["ANTHROPIC_AUTH_TOKEN"].as_str(),
        Some("a-token"),
        "control: a's token is live"
    );
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(live_settings()["env"].get("ANTHROPIC_AUTH_TOKEN"), None);
}

/// A record that does not parse refuses a switch onto an account covering the
/// user's key: the user's value would otherwise be covered with nothing
/// saved. The live file and the torn bytes stay as they were.
#[test]
fn a_torn_record_refuses_a_switch_onto_a_covering_account() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit inactive b");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    assert!(
        switch_profile_locked(&mut config, &b).is_err(),
        "the switch refuses"
    );
    assert_eq!(live_endpoint().as_deref(), Some("user"));
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read record"),
        "{ torn",
        "the torn bytes stay"
    );
}

/// Asserts the switch-off took effect: no account is active on disk and the
/// live credential slot is gone.
fn assert_switched_off() {
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "no account stays active"
    );
    assert!(
        std::fs::symlink_metadata(live_credentials_path()).is_err(),
        "the live credentials are cleared"
    );
}

/// A switch-off over a record that does not parse, while the active account
/// covers the user's key, still switches off: the credentials and the active
/// marker clear, so an account never keeps spending over a damaged record.
/// The cover stays live (nothing saved says what to put back) and the torn
/// bytes stay for the user to repair.
#[test]
fn a_torn_record_never_keeps_an_account_active_through_a_switch_off() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert!(
        std::fs::symlink_metadata(live_credentials_path()).is_ok(),
        "control: a is linked"
    );
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    assert!(
        switch_off_locked(&mut config)
            .expect("the switch-off lands")
            .is_some()
    );
    assert_switched_off();
    assert_eq!(live_endpoint().as_deref(), Some("mine"));
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read record"),
        "{ torn",
        "the torn bytes stay"
    );
}

/// A switch-off over a `settings.json` that does not parse still switches
/// off, and leaves the unparsable bytes as they were.
#[test]
fn a_malformed_settings_file_never_keeps_an_account_active_through_a_switch_off() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    let path = crate::claude::claude_settings_path().expect("settings path");
    std::fs::write(&path, "{ \"env\": { \"ENDPOINT\": \"mine\", } }").expect("break settings");
    assert!(
        switch_off_locked(&mut config)
            .expect("the switch-off lands")
            .is_some()
    );
    assert_switched_off();
    assert_eq!(
        std::fs::read_to_string(&path).expect("read settings"),
        "{ \"env\": { \"ENDPOINT\": \"mine\", } }",
        "the unparsable bytes stay"
    );
}

/// The switch-off that could not put the user's values back says so once:
/// the line names the departed account and the read failure's chain, which
/// carries the file's path and the parse position but none of its contents.
#[test]
fn a_switch_off_that_cannot_put_back_the_values_logs_one_line() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    let path = crate::claude::claude_settings_path().expect("settings path");
    std::fs::write(&path, "{ \"env\": { \"ENDPOINT\": \"mine\", } }").expect("break settings");
    // The failure text comes off the same read the put-back makes, so the
    // platform's path spelling is not restated here.
    let read_error = crate::profile::read_json_file::<serde_json::Value>(&path)
        .expect_err("control: the broken settings do not parse");
    assert_eq!(
        format!("{read_error:#}"),
        format!("failed to parse {} at line 1, column 32", path.display()),
        "the chain carries the path and the position, no contents"
    );
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    assert!(
        switch_off_locked(&mut config)
            .expect("the switch-off lands")
            .is_some()
    );
    assert_eq!(
        lines.snapshot(),
        [format!(
            "clauth: switched off, but could not put back the settings.json values a \
             covered: {read_error:#}; the next switch that lands puts them back"
        )],
        "one line, naming the account and the read failure"
    );
}

/// A switch-off that could not put the user's value back (its `settings.json`
/// did not parse) leaves it to the next switch that lands: once the user
/// repairs the file, a switch onto an account covering nothing gives the
/// user's value back and retires the entry.
#[test]
fn the_next_switch_puts_back_what_a_failed_switch_off_could_not() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    let path = crate::claude::claude_settings_path().expect("settings path");
    let good = std::fs::read(&path).expect("read settings");
    std::fs::write(&path, "{ broken").expect("break settings");
    assert!(
        switch_off_locked(&mut config)
            .expect("the switch-off lands")
            .is_some()
    );
    assert_switched_off();
    std::fs::write(&path, &good).expect("the user repairs settings");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("mine"),
        "control: a's cover is still live"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
    assert!(!base_env_record_names("ENDPOINT"), "the entry retires");
}

/// A switch-off whose marker save fails puts nothing back: the values go back
/// only after the credentials and the active marker are cleared.
#[test]
fn a_switch_off_whose_marker_save_fails_puts_nothing_back() {
    let home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    let _fail = crate::profile::FailAppStateSave::new(&home);
    assert!(
        switch_off_locked(&mut config).is_err(),
        "the marker save fails"
    );
    assert!(
        crate::claude::claude_credentials_path()
            .expect("link path")
            .symlink_metadata()
            .is_err(),
        "the credentials were cleared before the marker save failed"
    );
    assert_eq!(live_endpoint().as_deref(), Some("mine"));
}

/// A switch-off whose credential clear fails puts nothing back: the values go
/// back only after the live login is gone.
#[test]
fn a_switch_off_whose_credential_clear_fails_puts_nothing_back() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    let link = crate::claude::claude_credentials_path().expect("link path");
    std::fs::remove_file(&link).expect("remove the live link");
    std::fs::create_dir_all(link.join("x")).expect("a directory the clear cannot remove");
    assert!(
        switch_off_locked(&mut config).is_err(),
        "the credential clear fails"
    );
    assert_eq!(live_endpoint().as_deref(), Some("mine"));
}

/// b takes over a's cover by a switch and the record update after b's live
/// write is lost; the switch away from b still gives the user's value back,
/// recognising b's value as b's own off disk.
#[test]
fn a_switch_away_after_a_takeover_whose_record_update_was_lost_gives_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    let before_takeover = std::fs::read(base_env_path()).expect("read record");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_endpoint().as_deref(),
        Some("b-value"),
        "b takes the cover"
    );
    std::fs::write(base_env_path(), &before_takeover).expect("lose the update");
    assert!(switch_profile_locked(&mut config, &c).expect("switch to c"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// What a switch by a clauth that predates the record does: name `to` active
/// and set the live `ENDPOINT` to `live`, writing no record entry. A daemon or
/// TUI left running across an update is such a writer.
fn old_clauth_switches(
    config: &mut AppConfig,
    to: &crate::profile::ProfileName,
    live: Option<&str>,
) {
    set_live_env("ENDPOINT", live);
    let mut state = crate::profile::load_app_state().expect("read state");
    state.active_profile = Some(to.clone());
    crate::profile::save_app_state(&state).expect("save state");
    *config = crate::profile::load_config().expect("re-read");
}

/// What a "switch off all" by a clauth that predates the record does: clear
/// the active marker and leave the live file as it was.
fn old_clauth_switches_off(config: &mut AppConfig) {
    let mut state = crate::profile::load_app_state().expect("read state");
    state.active_profile = None;
    crate::profile::save_app_state(&state).expect("save state");
    *config = crate::profile::load_config().expect("re-read");
}

/// Renaming the active account moves the marker under this clauth's own hand,
/// never an older clauth's: a value of the user's that equals another
/// account's own value stays the user's across the next covers.
#[test]
fn renaming_the_active_account_never_reads_as_an_older_clauths_switch() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit inactive b");
    let renamed = crate::profile::ProfileName::from("a2");
    let rotation = crate::actions::rotation_guard_for_mutation(&a).expect("rotation guard");
    rename_profile(&mut config, &a, &renamed, &rotation).expect("rename active a");
    drop(rotation);
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &renamed).expect("switch to a2"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// Logging the active account out clears the marker through this clauth's
/// own save, so the next switch never judges the live file as an older
/// clauth's: the user's value equal to b's own stays the user's.
#[test]
fn logging_out_the_active_account_never_reads_as_an_older_clauths_switch() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit inactive b");
    clear_profile_credentials(&mut config, &a).expect("log out active a");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "control: no account active"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &c).expect("switch to c"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// The detaching capture clears the marker through this clauth's own save
/// before its re-activation writes the live file, so that write never judges
/// the live file as an older clauth's and keeps the user's value.
#[test]
fn the_detaching_capture_never_reads_as_an_older_clauths_switch() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("edit inactive b");
    overwrite_captured_profile_with(
        &mut config,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a-again", None),
        true,
    )
    .expect("detaching capture of a")
    .expect("a is no proxy account");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// The record's account lands before the marker a switch saves: a failed
/// record write leaves the marker where it was, so the two never part.
#[test]
fn a_failed_record_update_leaves_the_marker_where_it_was() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    assert_eq!(
        base_env_record()["active"],
        serde_json::json!("a"),
        "control"
    );
    let fail = crate::claude::FailBaseEnvSave::new(&home);
    let switched = switch_profile_locked(&mut config, &b);
    drop(fail);
    assert!(
        switched.is_err(),
        "the failed record write fails the switch"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "the marker stays on a"
    );
    assert_eq!(base_env_record()["active"], serde_json::json!("a"));
}

/// An older clauth's switch onto `b`, which covers `ENDPOINT` with `b-value`,
/// after the user seeded `ENDPOINT = "user"` with `a` active.
fn older_clauth_covers_with_b(
    config: &mut AppConfig,
    a: &crate::profile::ProfileName,
    b: &crate::profile::ProfileName,
) {
    assert!(switch_profile_locked(config, a).is_ok());
    seed_user_endpoint();
    edit_profile_env(config, b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    old_clauth_switches(config, b, Some("b-value"));
}

/// A log out of the account an older clauth switched onto keeps the evidence
/// of that unseen switch: the next apply still strips its value.
#[test]
fn a_log_out_after_an_older_clauths_cover_never_leaves_its_value_as_the_users() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    clear_profile_credentials(&mut config, &b).expect("log out active b");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// A rename of the account an older clauth switched onto keeps the evidence of
/// that unseen switch.
#[test]
fn a_rename_after_an_older_clauths_cover_never_leaves_its_value_as_the_users() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    let renamed = crate::profile::ProfileName::from("b2");
    let rotation = crate::actions::rotation_guard_for_mutation(&b).expect("rotation guard");
    rename_profile(&mut config, &b, &renamed, &rotation).expect("rename active b");
    drop(rotation);
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// A first-account create after an older clauth's cover and switch-off keeps
/// the evidence of those unseen writes.
#[test]
fn a_first_account_create_after_an_older_clauths_cover_never_keeps_its_value() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    old_clauth_switches_off(&mut config);
    create_profile_from_login(
        &mut config,
        "c".to_string(),
        Default::default(),
        None,
        oauth_pair("c-login"),
        None,
        None,
    )
    .expect("create c");
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// A rename after an older clauth's switch away from a cover keeps the
/// evidence too: the user's value still comes back.
#[test]
fn a_rename_after_an_older_clauths_switch_away_still_gives_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    old_clauth_switches(&mut config, &b, None);
    let renamed = crate::profile::ProfileName::from("b2");
    let rotation = crate::actions::rotation_guard_for_mutation(&b).expect("rotation guard");
    rename_profile(&mut config, &b, &renamed, &rotation).expect("rename active b");
    drop(rotation);
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert!(switch_profile_locked(&mut config, &renamed).expect("switch to b2"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// An apply that finds an older clauth's unseen switch and then fails to write
/// the live file keeps that evidence: the retry still strips the older
/// clauth's value instead of keeping it as the user's.
#[test]
fn a_failed_live_write_keeps_the_evidence_of_an_older_clauths_switch() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    let fault = crate::claude::FailLiveSettingsWrite::new(&home);
    let failed = switch_profile_locked(&mut config, &a);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &a).expect("retry the switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// The first apply after an upgrade that fails its live write leaves the
/// migration to its retry: with no account active, an older clauth's leftover
/// cover still reads as clauth's there, so the retry strips it and no later
/// cover saves it as the user's.
#[test]
fn a_failed_first_apply_after_the_upgrade_leaves_the_migration_to_its_retry() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "a-value".to_string());
        Ok(())
    })
    .expect("a carries the key")
    .expect("on roster");
    old_clauth_switches(&mut config, &a, Some("a-value"));
    old_clauth_switches_off(&mut config);
    forget_base_env_record();
    let fault = crate::claude::FailLiveSettingsWrite::new(&home);
    let failed = switch_profile_locked(&mut config, &b);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("retry the switch to b"));
    assert_eq!(
        live_endpoint(),
        None,
        "a's leftover never stays as the user's"
    );
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert!(switch_profile_locked(&mut config, &b).expect("switch back to b"));
    assert_eq!(live_endpoint(), None, "nor comes back after a later cover");
}

/// A takeover (b covers a key a covered) whose live write fails leaves a's
/// value live: it is still clauth's, so the next switch to an account without
/// the key gives the user's value back instead of keeping a's.
#[test]
fn a_takeover_whose_live_write_fails_still_gives_the_users_value_back() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    let fault = crate::claude::FailLiveSettingsWrite::new(&home);
    let failed = switch_profile_locked(&mut config, &b);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("a-value"),
        "control: a's cover stays"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &c).expect("switch to c"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// An edit of the covering account's own value whose live write fails leaves
/// the old value live: it is still clauth's, so the next switch away gives
/// the user's value back instead of keeping the old account value.
#[test]
fn an_edit_of_the_covering_value_whose_live_write_fails_still_gives_the_users_value_back() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    let fault = crate::claude::FailLiveSettingsWrite::new(&home);
    let failed = edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-newer".to_string());
    });
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("a-value"),
        "control: the old cover stays"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// The next live apply that lands after a failed takeover drops the old
/// account's digest it kept, so that digest can never later read a value the
/// user sets as clauth's.
#[test]
fn a_landed_apply_after_a_failed_takeover_drops_the_old_digest() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    let fault = crate::claude::FailLiveSettingsWrite::new(&home);
    let failed = switch_profile_locked(&mut config, &b);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    assert!(
        base_env_record()["keys"]["ENDPOINT"]
            .get("pending")
            .is_some(),
        "control: the failed takeover kept the old digest"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("retry the switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("b-value"), "b covers");
    assert_eq!(
        base_env_record()["keys"]["ENDPOINT"].get("pending"),
        None,
        "the landed apply dropped the old digest"
    );
}

/// Once a live apply has dealt with an older clauth's unseen switch, later
/// applies trust the record again: a value of the user's equal to another
/// account's own value stays the user's across that account's cover.
#[test]
fn a_handled_older_clauth_switch_leaves_later_applies_trusting_the_record() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(
        live_endpoint(),
        None,
        "control: the unseen switch was handled"
    );
    set_live_env("ENDPOINT", Some("user"));
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("b's value now equals the user's");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch back to a"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// The detaching capture of the account an older clauth switched onto keeps
/// the evidence of that unseen switch for the re-activation that follows it,
/// so b's value is still clauth's and the switch away removes it.
#[test]
fn a_detaching_capture_after_an_older_clauths_cover_never_leaves_its_value_as_the_users() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    overwrite_captured_profile_with(
        &mut config,
        &b,
        &crate::testutil::profile_id("b"),
        login_snapshot("b-again", None),
        true,
    )
    .expect("detaching capture of b")
    .expect("b is no proxy account");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// A live apply that handles an older clauth's unseen switch records the
/// marker it judged, so the switch onto a third account leaves the record
/// agreeing with the marker: later applies trust it, and the user's value
/// equal to b's own stays the user's across b's cover.
#[test]
fn handling_an_older_clauths_switch_onto_a_third_account_leaves_the_record_trusted() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    older_clauth_covers_with_b(&mut config, &a, &b);
    assert!(switch_profile_locked(&mut config, &c).expect("switch to c"));
    assert_eq!(
        live_endpoint(),
        None,
        "control: the unseen switch was handled"
    );
    set_live_env("ENDPOINT", Some("user"));
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "user".to_string());
    })
    .expect("b's value now equals the user's");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &c).expect("switch back to c"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// An older clauth covers a key and then switches off, so no account is
/// active: the covering account's value is still clauth's, never the user's.
/// The next switch removes it, and no later cover saves it as the user's.
#[test]
fn an_older_clauths_cover_then_switch_off_never_leaves_its_value_as_the_users() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    old_clauth_switches(&mut config, &b, Some("b-value"));
    old_clauth_switches_off(&mut config);
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a again"));
    assert_eq!(live_endpoint(), None, "nor comes back after a later cover");
}

/// With no older clauth in play, a value the user hand-adds to the active
/// account's `config.toml` that equals the live value is still the user's:
/// a re-apply saves it, and the switch away keeps it.
#[test]
fn a_hand_added_value_equal_to_the_users_stays_the_users_after_a_reapply() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert("ENDPOINT".to_string(), "user".to_string());
        Ok(())
    })
    .expect("hand edit")
    .expect("on roster");
    config = crate::profile::load_config().expect("re-read");
    switch_profile_locked(&mut config, &a).expect("re-apply the active account");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// After the stamp, an older clauth's switch away from a covering account
/// (it deletes the covered key) is an unseen switch, not the user's deletion:
/// the next apply puts the user's value back.
#[test]
fn an_older_clauths_switch_away_from_a_cover_gives_the_users_value_back() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a covers");
    old_clauth_switches(&mut config, &b, None);
    edit_profile_env(&mut config, &b, |e| {
        e.insert("OTHER".to_string(), "x".to_string());
    })
    .expect("an edit on active b re-applies it");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// After the stamp, an older clauth's switch onto a covering account leaves
/// that account's value live with no entry: it is clauth's, so the next switch
/// away removes it instead of keeping it as the user's.
#[test]
fn an_older_clauths_switch_onto_a_cover_never_leaves_its_value_as_the_users() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    set_live_env("EDITOR", Some("vim"));
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    assert_eq!(live_endpoint(), None, "control: no cover yet");
    old_clauth_switches(&mut config, &b, Some("b-value"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_endpoint(), None, "b's value never stays as the user's");
}

/// b takes over a's cover by a switch that dies right after its live write:
/// neither the record update after it nor the active marker lands. The next
/// switch away still gives the user's value back, never b's as the user's.
#[test]
fn a_takeover_that_dies_after_its_live_write_still_gives_the_users_value_back() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "a-value".to_string());
    })
    .expect("edit active a");
    edit_profile_env(&mut config, &b, |e| {
        e.insert("ENDPOINT".to_string(), "b-value".to_string());
    })
    .expect("edit inactive b");
    let state_path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("profiles.toml");
    let state_before = std::fs::read(&state_path).expect("read state");
    let fail = crate::claude::FailBaseEnvLanding::new(&home);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    drop(fail);
    assert_eq!(
        live_endpoint().as_deref(),
        Some("b-value"),
        "b's live write landed"
    );
    std::fs::write(&state_path, &state_before).expect("lose the marker save");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &c).expect("switch to c"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// A cover only the record still names (a hand edit dropped the key from the
/// active account's `config.toml`) is given back on switch away.
#[test]
fn a_cover_only_the_record_names_comes_back_on_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &a).is_ok());
    seed_user_endpoint();
    edit_profile_env(&mut config, &a, |e| {
        e.insert("ENDPOINT".to_string(), "mine".to_string());
    })
    .expect("edit active a");
    crate::profile::update_profile_config(&a, |p| {
        p.env.remove("ENDPOINT");
        Ok(())
    })
    .expect("hand edit")
    .expect("on roster");
    config = crate::profile::load_config().expect("re-read");
    assert_eq!(live_endpoint().as_deref(), Some("mine"), "a still covers");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_endpoint().as_deref(), Some("user"));
}

/// A switch refuses a target a peer disabled after the caller's read, and
/// links nothing.
#[test]
fn a_switch_refuses_a_target_a_peer_disabled_meanwhile() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        p.disabled = true;
        Ok(())
    })
    .expect("peer disable")
    .expect("on roster");
    let link_before = std::fs::read_link(live_credentials_path()).expect("a is linked");
    let err = switch_profile_locked(&mut stale, &b).expect_err("the switch must refuse");
    assert_eq!(err.to_string(), "'b': account is disabled");
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("still linked"),
        link_before,
        "the live link is untouched"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "the active account is unchanged"
    );
}

/// A switch writes the target into the live settings as disk holds it: an
/// endpoint and env value a peer set after the caller's read are the ones
/// stamped, and memory mirrors them.
#[test]
fn a_switch_writes_the_target_a_peer_edited_meanwhile_into_live_settings() {
    const PEER_URL: &str = "https://api.z.ai/api/anthropic";
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        // With a key: an OAuth account's endpoint without one loads dropped.
        p.base_url = Some(PEER_URL.to_string());
        p.api_key = Some("sk-fake-peer".to_string());
        p.env = BTreeMap::from([("PEER_KEY".to_string(), "peer".to_string())]);
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    assert!(switch_profile_locked(&mut stale, &b).expect("switch"));
    let live = live_settings();
    assert_eq!(
        live["env"]["ANTHROPIC_BASE_URL"].as_str(),
        Some(PEER_URL),
        "the endpoint a peer set is live"
    );
    assert_eq!(
        live["env"]["PEER_KEY"].as_str(),
        Some("peer"),
        "the env value a peer set is live"
    );
    assert_eq!(
        stale.find(&b).expect("in memory").base_url.as_deref(),
        Some(PEER_URL),
        "memory mirrors what was stamped"
    );
}

/// A switch strips the env keys the outgoing account holds on disk: a key a
/// peer stamped live for it after the caller's read goes with it.
#[test]
fn a_switch_strips_an_env_key_a_peer_stamped_for_the_outgoing_account() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    let mut peer = crate::profile::load_config().expect("peer read");
    edit_profile_env(&mut peer, &a, |e| {
        e.insert("PEER_KEY".to_string(), "1".to_string());
    })
    .expect("peer env edit");
    assert!(
        crate::claude::claude_settings_env_keys()
            .expect("read settings")
            .contains(&"PEER_KEY".to_string()),
        "control: the peer stamped its key live"
    );
    assert!(switch_profile_locked(&mut stale, &b).expect("switch"));
    assert!(
        !crate::claude::claude_settings_env_keys()
            .expect("read settings")
            .contains(&"PEER_KEY".to_string()),
        "the outgoing account's key is stripped"
    );
}

/// "Already active" reads disk too: a target active in the caller's copy that
/// a peer switched away from since is switched to, not skipped.
#[test]
fn a_switch_onto_an_account_a_peer_switched_away_from_is_not_a_no_op() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let a_store = crate::profile::profile_dir(&a)
        .expect("dir")
        .join("credentials.json");
    let mut stale = crate::profile::load_config().expect("stale read");
    let mut peer = crate::profile::load_config().expect("peer read");
    assert!(switch_profile_locked(&mut peer, &b).expect("peer switch"));
    assert!(
        stale.is_active(&a),
        "fixture: a is active in the caller's read"
    );
    assert!(
        switch_profile_locked(&mut stale, &a).expect("switch back"),
        "the switch runs"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "disk names a active again"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        a_store,
        "the live link points at a's store"
    );
}

/// Switch-off reads disk too: with no account active in the caller's copy, an
/// account a peer switched on since is switched off, its link cleared.
#[test]
fn a_switch_off_clears_an_account_a_peer_switched_on_meanwhile() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut peer = crate::profile::load_config().expect("peer read");
    assert!(
        switch_off_locked(&mut peer)
            .expect("peer switch-off")
            .is_some()
    );
    let mut stale = crate::profile::load_config().expect("stale read");
    assert_eq!(
        stale.state.active_profile, None,
        "fixture: nothing is active in the caller's read"
    );
    let mut peer = crate::profile::load_config().expect("peer read");
    assert!(switch_profile_locked(&mut peer, &b).expect("peer switch on"));
    assert!(
        switch_off_locked(&mut stale).expect("switch off").is_some(),
        "the switch-off runs"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "disk names no account active"
    );
    assert!(
        live_credentials_path().symlink_metadata().is_err(),
        "the live link is cleared"
    );
}

/// A create whose roster write fails removes only a dir it made: a dir already
/// at the name (an off-roster leftover) stays, with what it held.
#[test]
fn a_failed_roster_write_keeps_a_profile_dir_that_predates_the_create() {
    let home = HomeSandbox::new();
    let left = crate::profile::ProfileName::from("left");
    let dir = crate::profile::profile_dir(&left).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("note.txt"), "kept").expect("leftover file");
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let _fail = crate::profile::FailAppStateSave::new(&home);
    create_blank_profile(
        &mut config,
        "left".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect_err("the roster write fails");
    assert_eq!(
        std::fs::read_to_string(dir.join("note.txt")).expect("still there"),
        "kept",
        "a dir that predates the create stays"
    );
    assert!(config.find(&left).is_none(), "memory never gains it");
}

/// A first account's create whose roster write fails takes its live link back
/// before removing the store it pointed at: the live slot holds the login as
/// a regular file again.
#[test]
fn a_first_account_create_whose_roster_write_fails_keeps_the_login_live() {
    let home = HomeSandbox::new();
    let first = crate::profile::ProfileName::from("first");
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let _fail = crate::profile::FailAppStateSave::new(&home);
    create_profile_from_login(
        &mut config,
        "first".to_string(),
        Default::default(),
        None,
        oauth_pair("first-access"),
        None,
        None,
    )
    .expect_err("the roster write fails");
    let live = live_credentials_path();
    assert!(
        !live
            .symlink_metadata()
            .expect("the live slot exists")
            .file_type()
            .is_symlink(),
        "the live slot is a regular file again"
    );
    let held: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(&live).expect("read live")).expect("parse live");
    assert_eq!(
        held.access_token(),
        Some("first-access"),
        "it still holds the login"
    );
    assert!(
        !crate::profile::profile_dir(&first).expect("dir").exists(),
        "the dir the create made is gone"
    );
    assert!(config.find(&first).is_none(), "memory never gains it");
}

/// A capture and a duplicate whose roster write fails each undo themselves:
/// no dir, nothing in memory.
#[test]
fn a_capture_or_duplicate_whose_roster_write_fails_leaves_nothing() {
    let home = HomeSandbox::new();
    seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    {
        let _fail = crate::profile::FailAppStateSave::new(&home);
        capture_into_profile(
            &mut config,
            "c".to_string(),
            Default::default(),
            None,
            login_snapshot("c", None),
        )
        .expect_err("the roster write fails");
    }
    {
        let _fail = crate::profile::FailAppStateSave::new(&home);
        duplicate_profile(
            &mut config,
            &crate::profile::ProfileName::from("a"),
            "d".to_string(),
        )
        .expect_err("the roster write fails");
    }
    for name in ["c", "d"] {
        let name = crate::profile::ProfileName::from(name);
        assert!(
            !crate::profile::profile_dir(&name).expect("dir").exists(),
            "{name}: the dir the create made is gone"
        );
        assert!(
            config.find(&name).is_none(),
            "{name}: memory never gains it"
        );
    }
}

/// The refresh token `name`'s store holds on disk.
fn store_refresh(name: &str) -> Option<String> {
    let path = crate::profile::profile_dir(&ProfileName::from(name))
        .expect("dir")
        .join("credentials.json");
    let creds: ClaudeCredentials = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    creds.refresh_token().map(str::to_string)
}

/// A peer's switch to `name`, landed after the caller's read.
fn peer_switches_to(name: &ProfileName) {
    let mut peer = crate::profile::load_config().expect("peer read");
    assert!(switch_profile_locked(&mut peer, name).expect("peer switch"));
}

/// A reconciled switch back onto the account a stale copy names active, after a
/// peer switched away from it, answered for the account disk names active (as
/// a caller's re-read hands it over): the live login, that account's own
/// linked chain, lands in no other store, so each store keeps its own chain,
/// and disk and memory name the target active.
#[test]
fn a_reconciled_switch_back_after_a_peer_switch_keeps_each_accounts_own_login() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    assert_eq!(stale.state.active_profile.as_ref(), Some(&a), "fixture");
    let (stale, _) = through_handle(stale, |h| {
        switch_profile_reconciled(h, &a, Some(&b)).expect("switch back")
    });
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a.clone()),
        "disk names a active"
    );
    assert_eq!(stale.state.active_profile, Some(a), "memory follows");
}

/// The same stale outgoing with a third account as the target, answered for
/// the account disk names active: the live login never lands in the account
/// the copy names, so each store keeps its own chain.
#[test]
fn a_reconciled_switch_elsewhere_after_a_peer_switch_keeps_each_accounts_own_login() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut seeded = crate::profile::load_config().expect("read");
    capture_into_profile(
        &mut seeded,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None),
    )
    .expect("seed c");
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    through_handle(stale, |h| {
        switch_profile_reconciled(h, &ProfileName::from("c"), Some(&b)).expect("switch to c");
    });
    for name in ["a", "b", "c"] {
        assert_eq!(
            store_refresh(name).as_deref(),
            Some(name),
            "{name} keeps its own chain"
        );
    }
}

/// A reconciled switch over a stale copy saves the live login into the account
/// disk names active before relinking away from it: a newer login Claude Code
/// wrote for the peer-switched-to account is kept, never dropped.
#[test]
fn a_reconciled_switch_after_a_peer_switch_saves_the_live_login_into_the_disk_active_account() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(
        &live,
        serde_json::to_vec(&oauth_pair("b-new")).expect("serialize"),
    )
    .expect("a newer login for b");
    through_handle(stale, |h| {
        switch_profile_reconciled(h, &a, Some(&b)).expect("switch back");
    });
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("refresh-b-new"),
        "b's newer login is saved into b"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
}

/// The snapshot sink captures only into the account disk names active: a
/// forced snapshot over a copy naming another account writes nothing.
#[test]
fn a_forced_snapshot_over_a_stale_active_captures_nothing() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    assert_eq!(stale.state.active_profile.as_ref(), Some(&a), "fixture");
    assert!(
        !crate::claude::force_snapshot_active_credentials(&mut stale).expect("snapshot"),
        "nothing captured"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
}

/// A switch judges the live login against the account disk names active: a
/// regular-file copy of that account's own saved login (the macOS Keychain
/// mirror's shape, Windows' copy fallback) is nothing unsaved, so the switch
/// relinks instead of refusing.
#[test]
fn a_switch_judges_the_live_login_against_the_account_disk_names_active() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    // b's own login, which a's store does not hold.
    crate::lock::with_state_lock(|held| {
        crate::profile::write_profile_credentials(&b, Some(&oauth_pair("b-own")), held)
    })
    .expect("b's own login");
    let live = live_credentials_path();
    let b_store = crate::profile::profile_dir(&b)
        .expect("dir")
        .join("credentials.json");
    std::fs::remove_file(&live).expect("unlink");
    std::fs::copy(&b_store, &live).expect("a regular-file copy of b's login");
    assert!(
        switch_profile_locked(&mut stale, &a).expect("switch"),
        "the switch runs"
    );
    assert_eq!(
        std::fs::read_link(&live).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live link points at a's store"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("refresh-b-own"),
        "b keeps its own chain"
    );
}

/// A headless switch answers the account disk held active as the one it
/// switched away from, never the stale copy's.
#[test]
fn a_headless_switch_answers_the_account_disk_held_active_as_previous() {
    fn no_network(
        _rt: &str,
        _scopes: Option<&str>,
    ) -> std::result::Result<crate::oauth::TokenResponse, crate::oauth::RefreshError> {
        Err(crate::oauth::RefreshError::Transient(
            crate::oauth::TokenFailure::Transport,
        ))
    }
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    peer_switches_to(&b);
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&a);
    assert_eq!(stale.state.active_profile.as_ref(), Some(&b), "fixture");
    let (_, out) = through_handle(stale, |h| {
        switch_profile_noninteractive(h, &b, None, no_network, None)
    });
    let (previous, active, _) = out.expect("switch");
    assert_eq!(previous.as_deref(), Some("a"));
    assert_eq!(active, "b");
}

/// A switch away from an account whose `config.toml` does not parse still saves
/// that account's live login into its store and proceeds, leaving the file's
/// bytes as they were.
#[test]
fn a_switch_away_from_an_account_whose_config_does_not_parse_saves_its_login() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(
        &live,
        serde_json::to_vec(&oauth_pair("a-new")).expect("serialize"),
    )
    .expect("a newer login for a");
    let config_path = crate::profile::profile_dir(&a)
        .expect("dir")
        .join("config.toml");
    std::fs::write(&config_path, "this is = = not toml").expect("a typo");
    through_handle(stale, |h| {
        switch_profile_reconciled(h, &b, Some(&a)).expect("switch away");
    });
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("refresh-a-new"),
        "a's store gets the live login"
    );
    assert_eq!(
        std::fs::read_to_string(&config_path).expect("read config"),
        "this is = = not toml",
        "a's config.toml is untouched"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(b),
        "the switch landed"
    );
}

/// Over an unparseable `config.toml`, a store write that fails still fails the
/// switch: only the config leg is skipped.
#[cfg(unix)]
#[test]
fn a_switch_whose_store_write_fails_over_an_unparseable_config_fails() {
    use std::os::unix::fs::PermissionsExt as _;
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(
        &live,
        serde_json::to_vec(&oauth_pair("a-new")).expect("serialize"),
    )
    .expect("a newer login for a");
    let dir = crate::profile::profile_dir(&a).expect("dir");
    std::fs::write(dir.join("config.toml"), "this is = = not toml").expect("a typo");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("read-only");
    let (_, out) = through_handle(stale, |h| switch_profile_reconciled(h, &b, Some(&a)));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore");
    assert!(out.is_err(), "the failed store write fails the switch");
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "the store is as it was"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// The #72 link refusal's rollback removes only what the create wrote: a dir
/// already at the name keeps what it held.
#[test]
fn a_link_refusal_rollback_keeps_a_dir_that_predates_the_create() {
    let _home = HomeSandbox::new();
    foreign_plain_live_login();
    let work = ProfileName::from("work");
    let dir = crate::profile::profile_dir(&work).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("note.txt"), "kept").expect("leftover file");
    let mut config = empty_config();
    let err = capture_into_profile(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        login_snapshot("work", None),
    )
    .expect_err("the link refuses");
    assert!(
        err.to_string().contains("rolled back"),
        "control: the rollback ran: {err:#}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("note.txt"))
            .ok()
            .as_deref(),
        Some("kept"),
        "a dir that predates the create keeps what it held"
    );
    for file in ["config.toml", "credentials.json"] {
        assert!(
            !dir.join(file).exists(),
            "{file}: what the create wrote is removed"
        );
    }
}

/// A failed roster write into a dir that predates the create removes the files
/// the create wrote there, and only those.
#[test]
fn a_failed_roster_write_removes_only_the_files_the_create_wrote() {
    let home = HomeSandbox::new();
    let left = ProfileName::from("left");
    let dir = crate::profile::profile_dir(&left).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("note.txt"), "kept").expect("leftover file");
    let mut config = empty_config();
    let _fail = crate::profile::FailAppStateSave::new(&home);
    create_profile_from_login(
        &mut config,
        "left".to_string(),
        Default::default(),
        None,
        oauth_pair("left"),
        None,
        None,
    )
    .expect_err("the roster write fails");
    for file in ["config.toml", "credentials.json"] {
        assert!(
            !dir.join(file).exists(),
            "{file}: what the create wrote is removed"
        );
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("note.txt"))
            .ok()
            .as_deref(),
        Some("kept"),
        "what was there before stays"
    );
}

/// A create whose profile save fails after writing part of the account takes
/// back what it wrote: no login is left under a name no roster row owns.
#[test]
fn a_create_whose_profile_save_fails_removes_what_it_wrote() {
    let _home = HomeSandbox::new();
    let late = ProfileName::from("late");
    let dir = crate::profile::profile_dir(&late).expect("dir");
    // A directory where `config.toml` goes: the store lands, the config
    // write fails.
    std::fs::create_dir_all(dir.join("config.toml")).expect("blocker");
    let mut config = empty_config();
    create_profile_from_login(
        &mut config,
        "late".to_string(),
        Default::default(),
        None,
        oauth_pair("late"),
        None,
        None,
    )
    .expect_err("the profile save fails");
    assert!(
        !dir.join("credentials.json").exists(),
        "the store the create wrote is removed"
    );
    assert!(
        dir.join("config.toml").is_dir(),
        "what was there before stays"
    );
    assert!(config.find(&late).is_none(), "memory never gains it");
}

/// The undo's clause renders the real error text, and a dir kept because the
/// live link still resolves into it says so rather than claiming a removal
/// failed.
#[test]
fn a_create_undo_clause_names_what_was_left_and_why() {
    let removal = CreateUndoIncomplete {
        cause: anyhow::anyhow!("failed to write profiles.toml"),
        left: vec![UndoLeft::Removal(
            std::io::Error::from_raw_os_error(13).to_string(),
        )],
    };
    assert_eq!(
        removal.to_string(),
        format!(
            "failed to write profiles.toml (rollback could not remove the profile directory: {})",
            std::io::Error::from_raw_os_error(13)
        )
    );
    let detach = CreateUndoIncomplete {
        cause: anyhow::anyhow!("failed to write profiles.toml"),
        left: vec![UndoLeft::Detach(
            "failed to write detached .credentials.json".to_string(),
        )],
    };
    assert_eq!(
        detach.to_string(),
        "failed to write profiles.toml (rollback kept the profile directory, the live login \
         still links into it: failed to write detached .credentials.json)"
    );
}

/// A delete of the active account strips the env keys disk holds for it too: a
/// key a peer's edit stamped live after the caller's read goes with it.
#[test]
fn a_delete_strips_an_env_key_a_peer_stamped_for_the_deleted_account() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    let mut peer = crate::profile::load_config().expect("peer read");
    edit_profile_env(&mut peer, &a, |e| {
        e.insert("PEER_KEY".to_string(), "1".to_string());
    })
    .expect("peer env edit");
    assert!(
        crate::claude::claude_settings_env_keys()
            .expect("read settings")
            .contains(&"PEER_KEY".to_string()),
        "control: the peer stamped its key live"
    );
    delete_profile_taking_config(|| &mut stale, &a, false, false, &rotation_guard("a"))
        .expect("delete");
    assert!(
        !crate::claude::claude_settings_env_keys()
            .expect("read settings")
            .contains(&"PEER_KEY".to_string()),
        "the deleted account's key is stripped"
    );
}

/// Each settings writer re-applies the live settings off the active marker
/// disk holds: an edit to an account a peer switched away from stays off the
/// live settings, and one to the account a peer switched to lands there.
#[test]
fn every_settings_writer_applies_live_off_the_active_marker_on_disk() {
    type Run = fn(&mut AppConfig, &ProfileName) -> Result<()>;
    let cases: [(&str, &str, Run); 5] = [
        ("edit_profile_endpoint", QWEN_BASE, |c, n| {
            edit_profile_endpoint(c, n, |base_url, api_key| {
                *base_url = Some(QWEN_BASE.to_string());
                *api_key = Some("sk-sp-moved".into());
            })
        }),
        ("edit_profile_model", "own-model", |c, n| {
            edit_profile_model(c, n, |m| m.default = Some("own-model".into()))
        }),
        ("edit_profile_preset", "preset-model", |c, n| {
            edit_profile_preset(c, n, |_, m, _| {
                m.default = Some("preset-model".into());
                Ok(())
            })
        }),
        ("apply_rebind_account", "rebind-model", |c, n| {
            apply_rebind_account(
                c,
                n,
                &[crate::presets::RowMove {
                    row: "default",
                    old: None,
                    new: Some("rebind-model".into()),
                }],
            )
            .map(|applied| assert_eq!(applied, 1, "fixture: the rebind moved its row"))
        }),
        ("set_profile_default_model", "default-model", |c, n| {
            set_profile_default_model(
                c,
                n,
                &crate::testutil::profile_id(n.as_str()),
                "default-model",
            )
        }),
    ];
    let settings = || {
        std::fs::read_to_string(crate::claude::claude_settings_path().expect("path"))
            .unwrap_or_default()
    };
    for (label, marker, run) in cases {
        for (edit_a, lands) in [(true, false), (false, true)] {
            let _home = HomeSandbox::new();
            let (a, b) = seed_two_captured();
            let mut stale = crate::profile::load_config().expect("stale read");
            crate::profile::update_app_state(|s, held| s.set_active(Some(b.clone()), held))
                .expect("peer switch");
            let name = if edit_a { &a } else { &b };
            run(&mut stale, name).unwrap_or_else(|e| panic!("{label}: {e:#}"));
            assert_eq!(
                settings().contains(marker),
                lands,
                "{label} on {name}: live only for the account disk names active"
            );
        }
    }
}

/// A duplicate refuses a source a peer deleted after the caller's read, and
/// creates nothing.
#[test]
fn a_duplicate_of_a_source_a_peer_deleted_refuses() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_app_state(|s, held| s.remove(&b, held)).expect("peer roster delete");
    std::fs::remove_dir_all(crate::profile::profile_dir(&b).expect("dir"))
        .expect("peer dir delete");
    let err = duplicate_profile(&mut stale, &b, "c".to_string()).expect_err("must refuse");
    assert_eq!(err.to_string(), "profile 'b' not found");
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("c"))
            .expect("dir")
            .exists(),
        "no duplicate is created"
    );
}

/// A duplicate whose source is missing from the caller's copy names it the way
/// the disk miss does.
#[test]
fn a_duplicate_of_a_source_missing_from_memory_names_it() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let mut config = empty_config();
    let err = duplicate_profile(&mut config, &ProfileName::from("a"), "c".to_string())
        .expect_err("must refuse");
    assert_eq!(err.to_string(), "profile 'a' not found");
}

/// `save_new_profile(` is called only by the five creates, once each: a
/// whole-profile write of a caller-held profile anywhere else reds here. A call
/// spelled through a `use .. as` alias is the known residual.
#[test]
fn every_save_new_profile_call_is_one_of_the_five_creates() {
    fn enclosing_fn(before: &str) -> Option<&str> {
        before.lines().rev().find_map(|line| {
            let (qualifiers, rest) = line.trim_start().split_once("fn ")?;
            qualifiers
                .split_whitespace()
                .all(|word| matches!(word, "pub" | "pub(crate)"))
                .then(|| rest.split(['(', '<']).next())
                .flatten()
        })
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = crate::testutil::rs_files(&src);
    assert!(
        files.len() > 10,
        "the scan found {} files under src/",
        files.len()
    );
    let mut sites: Vec<(String, String)> = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(&src)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        let code = std::fs::read_to_string(file)
            .expect("read")
            .lines()
            .map(|line| line.split("//").next().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        for (at, _) in code.match_indices("save_new_profile(") {
            let before = &code[..at];
            if before.ends_with("fn ") {
                continue;
            }
            let within = enclosing_fn(before).unwrap_or("?").to_string();
            sites.push((rel.clone(), within));
        }
    }
    sites.sort();
    assert_eq!(
        sites,
        [
            "capture_into_profile",
            "create_blank_profile",
            "create_profile_from_login",
            "create_proxy_profile",
            "duplicate_profile",
        ]
        .map(|f| ("actions.rs".to_string(), f.to_string()))
        .to_vec(),
        "save_new_profile writes a whole profile: only a create may call it"
    );
}

/// Load a config, then land a switch away from it plus a chain edit from a
/// second process. Returns the stale config and the persisted meantime state.
fn stale_config_and_meantime() -> (AppConfig, AppState) {
    let stale = crate::profile::load_config().expect("stale read");
    let stale_active = stale.state.active_profile.clone();
    let a = crate::profile::ProfileName::from("a");
    let b = crate::profile::ProfileName::from("b");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        let other = if stale_active.as_ref() == Some(&a) {
            &b
        } else {
            &a
        };
        state.set_active(Some(other.clone()), held);
        state.fallback_chain = vec![b.clone(), a.clone()];
        crate::profile::save_app_state(&state)
    })
    .expect("meantime switch");
    let meantime = crate::profile::load_app_state().expect("meantime read");
    (stale, meantime)
}

#[test]
fn a_login_create_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, meantime) = stale_config_and_meantime();
    create_profile_from_login(
        &mut stale,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None).credentials.unwrap(),
        None,
        None,
    )
    .expect("create");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps switch"
    );
    assert_eq!(after.fallback_chain, meantime.fallback_chain, "keeps chain");
    assert!(
        after
            .profiles
            .contains(&crate::profile::ProfileName::from("c")),
        "registers the account"
    );
}

#[test]
fn a_clear_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, meantime) = stale_config_and_meantime();
    clear_profile_credentials(&mut stale, &crate::profile::ProfileName::from("a")).expect("clear");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps switch"
    );
    assert_eq!(after.fallback_chain, meantime.fallback_chain, "keeps chain");
}

#[test]
fn a_blank_create_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, meantime) = stale_config_and_meantime();
    create_blank_profile(
        &mut stale,
        "c".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps switch"
    );
    assert_eq!(after.fallback_chain, meantime.fallback_chain, "keeps chain");
    assert!(
        after
            .profiles
            .contains(&crate::profile::ProfileName::from("c")),
        "registers the account"
    );
}

#[test]
fn a_duplicate_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, meantime) = stale_config_and_meantime();
    duplicate_profile(
        &mut stale,
        &crate::profile::ProfileName::from("a"),
        "c".to_string(),
    )
    .expect("duplicate");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps switch"
    );
    assert_eq!(after.fallback_chain, meantime.fallback_chain, "keeps chain");
    assert!(
        after
            .profiles
            .contains(&crate::profile::ProfileName::from("c")),
        "registers the account"
    );
}

#[test]
fn a_rename_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, _meantime) = stale_config_and_meantime();
    let rotation = rotation_guard("a");
    rename_profile(
        &mut stale,
        &crate::profile::ProfileName::from("a"),
        &crate::profile::ProfileName::from("c"),
        &rotation,
    )
    .expect("rename");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile.as_deref(),
        Some("b"),
        "keeps the switch"
    );
    assert_eq!(
        after.fallback_chain,
        vec![
            crate::profile::ProfileName::from("b"),
            crate::profile::ProfileName::from("c")
        ],
        "keeps the chain with the renamed member"
    );
    assert!(
        !after
            .profiles
            .contains(&crate::profile::ProfileName::from("a"))
    );
    assert!(
        after
            .profiles
            .contains(&crate::profile::ProfileName::from("c"))
    );
}

#[test]
fn a_delete_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, _meantime) = stale_config_and_meantime();
    let rotation = rotation_guard("a");
    delete_profile_offering(
        &mut stale,
        &crate::profile::ProfileName::from("a"),
        false,
        false,
        &rotation,
    )
    .expect("delete");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile.as_deref(),
        Some("b"),
        "keeps the switch"
    );
    assert_eq!(
        after.fallback_chain,
        vec![crate::profile::ProfileName::from("b")],
        "keeps the chain minus the deleted member"
    );
    assert!(
        !after
            .profiles
            .contains(&crate::profile::ProfileName::from("a"))
    );
}

#[test]
fn a_reorder_keeps_the_switch_and_chain_edit_made_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let (mut stale, meantime) = stale_config_and_meantime();
    reorder_profile(&mut stale, 0, 1).expect("reorder");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps switch"
    );
    assert_eq!(after.fallback_chain, meantime.fallback_chain, "keeps chain");
    assert_eq!(
        after.profiles,
        vec![
            crate::profile::ProfileName::from("b"),
            crate::profile::ProfileName::from("a")
        ],
        "the roster order moves"
    );
}

/// An overwrite whose profile another process deleted while the login ran must
/// refuse on the FRESH roster, not recreate the deleted dir or re-mark it
/// active (the stale `config.find_mut` still carries it).
#[test]
fn an_overwrite_refuses_a_profile_deleted_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let account = crate::testutil::profile_id("a");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.remove(&a, held);
        crate::profile::save_app_state(&state)?;
        let dir = crate::profile::profile_dir(&a)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    })
    .expect("peer delete");
    let err = overwrite_captured_profile(&mut stale, &a, &account, login_snapshot("a2", None))
        .expect_err("overwrite must refuse");
    assert_eq!(err.to_string(), "profile 'a' vanished before overwrite");
    let after = crate::profile::load_app_state().expect("after");
    assert!(!after.profiles.contains(&a), "no resurrected roster row");
    assert_ne!(
        after.active_profile.as_ref(),
        Some(&a),
        "no active marker on the deleted name"
    );
    assert!(
        !crate::profile::profile_dir(&a)
            .expect("profile dir")
            .exists(),
        "no recreated profile dir"
    );
}

/// An off-roster name whose dir a peer's delete left behind refuses at the
/// fresh roster gate itself, dir or not.
#[test]
fn an_overwrite_of_an_off_roster_name_with_a_leftover_dir_refuses_as_vanished() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let account = crate::testutil::profile_id("a");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.remove(&a, held);
        crate::profile::save_app_state(&state)
    })
    .expect("peer roster delete");
    assert!(
        crate::profile::profile_dir(&a)
            .expect("profile dir")
            .exists(),
        "the fixture leaves the dir behind"
    );
    let err = overwrite_captured_profile(&mut stale, &a, &account, login_snapshot("a2", None))
        .expect_err("overwrite must refuse");
    assert_eq!(err.to_string(), "profile 'a' vanished before overwrite");
}

/// [`clear_profile_credentials`] carries the same off-roster gate: a profile
/// deleted meanwhile must not be recreated by its `save_profile`.
#[test]
fn a_clear_refuses_a_profile_deleted_meanwhile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.remove(&a, held);
        crate::profile::save_app_state(&state)?;
        let dir = crate::profile::profile_dir(&a)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    })
    .expect("peer delete");
    let err = clear_profile_credentials(&mut stale, &a).expect_err("clear must refuse");
    assert_eq!(err.to_string(), "profile 'a' not found");
    assert!(
        !crate::profile::profile_dir(&a)
            .expect("profile dir")
            .exists(),
        "no recreated profile dir"
    );
}

/// A reorder whose roster another process changed meanwhile moves the SELECTED
/// row by name, never by the caller's now-stale index.
#[test]
fn a_reorder_moves_by_name_when_the_roster_changed_meanwhile() {
    let _home = HomeSandbox::new();
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in ["a", "b", "c", "d"] {
        capture_into_profile(
            &mut fresh,
            name.to_string(),
            Default::default(),
            None,
            login_snapshot(name, None),
        )
        .expect("seed capture");
    }
    let a = crate::profile::ProfileName::from("a");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.remove(&a, held);
        crate::profile::save_app_state(&state)
    })
    .expect("peer delete");
    reorder_profile(&mut stale, 2, 1).expect("reorder");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.profiles,
        vec![
            crate::profile::ProfileName::from("c"),
            crate::profile::ProfileName::from("b"),
            crate::profile::ProfileName::from("d"),
        ],
        "the selected row moves by name, not by the caller's stale index"
    );
}

/// A reorder whose moved account a peer deleted meanwhile moves nothing, so it
/// leaves profiles.toml unrewritten and the reload fingerprint where it was.
#[test]
fn a_reorder_of_an_account_a_peer_deleted_rewrites_nothing() {
    let _home = HomeSandbox::new();
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in ["a", "b", "c"] {
        capture_into_profile(
            &mut fresh,
            name.to_string(),
            Default::default(),
            None,
            login_snapshot(name, None),
        )
        .expect("seed capture");
    }
    let c = crate::profile::ProfileName::from("c");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.remove(&c, held);
        crate::profile::save_app_state(&state)
    })
    .expect("peer delete");
    let path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("profiles.toml");
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    crate::testutil::set_mtime(&path, past);
    reorder_profile(&mut stale, 2, 0).expect("reorder");
    let mtime = std::fs::metadata(&path)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert_eq!(mtime, past, "a reorder that moves nothing rewrites nothing");
    assert_eq!(
        crate::profile::load_app_state().expect("after").profiles,
        vec![
            crate::profile::ProfileName::from("a"),
            crate::profile::ProfileName::from("b"),
        ],
        "the peer's delete stands"
    );
}

/// Lands the meantime switch on the OTHER profile, so an overwrite that
/// re-applies the caller's marker reds.
#[test]
fn an_overwrite_keeps_a_meantime_switch_that_moves_the_marker() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let b = crate::profile::ProfileName::from("b");
    let mut stale = crate::profile::load_config().expect("stale read");
    let target = if stale.state.active_profile.as_ref() == Some(&a) {
        &b
    } else {
        &a
    };
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.set_active(Some(target.clone()), held);
        state.fallback_chain = vec![target.clone()];
        crate::profile::save_app_state(&state)
    })
    .expect("meantime switch");
    let meantime = crate::profile::load_app_state().expect("meantime read");
    assert_ne!(
        stale.state.active_profile, meantime.active_profile,
        "the meantime switch moves the marker"
    );
    overwrite_captured_profile(
        &mut stale,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a2", None),
    )
    .expect("overwrite");
    let after = crate::profile::load_app_state().expect("after");
    assert_eq!(
        after.active_profile, meantime.active_profile,
        "keeps the switch made meanwhile"
    );
    assert_eq!(
        after.fallback_chain, meantime.fallback_chain,
        "keeps the chain"
    );
}

/// The delete's unwire decision is off the fresh marker: deleting the account
/// the stale config thinks is active must not tear down the live slot the
/// meantime switch moved onto `b`.
#[test]
fn a_delete_over_a_stale_config_keeps_the_live_slot_on_the_switched_to_profile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let b = crate::profile::ProfileName::from("b");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::claude::link_profile_credentials(&b).expect("live slot onto b");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.set_active(Some(b.clone()), held);
        crate::profile::save_app_state(&state)
    })
    .expect("meantime switch to b");
    let rotation = rotation_guard("a");
    delete_profile_offering(&mut stale, &a, false, false, &rotation).expect("delete");
    assert_eq!(
        crate::claude::classify_credentials_link(&b).expect("classify"),
        crate::claude::LinkState::LinkedTo,
        "the live slot still resolves to the switched-to profile"
    );
}

/// The rename's relink decision is off the fresh marker: renaming the account
/// the stale config thinks is active must not relink the live slot away from
/// the meantime-switched-to `b`.
#[test]
fn a_rename_over_a_stale_config_keeps_the_live_slot_on_the_switched_to_profile() {
    let _home = HomeSandbox::new();
    seed_two_captured();
    let a = crate::profile::ProfileName::from("a");
    let b = crate::profile::ProfileName::from("b");
    let mut stale = crate::profile::load_config().expect("stale read");
    crate::claude::link_profile_credentials(&b).expect("live slot onto b");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_app_state()?;
        state.set_active(Some(b.clone()), held);
        crate::profile::save_app_state(&state)
    })
    .expect("meantime switch to b");
    let rotation = rotation_guard("a");
    rename_profile(
        &mut stale,
        &a,
        &crate::profile::ProfileName::from("c"),
        &rotation,
    )
    .expect("rename");
    assert_eq!(
        crate::claude::classify_credentials_link(&b).expect("classify"),
        crate::claude::LinkState::LinkedTo,
        "the live slot still resolves to the switched-to profile"
    );
}

/// `capture_current_login` answers its activation verdict off the state the
/// capture just saved, not the caller's pre-capture marker: a peer activating an
/// account from an empty marker meanwhile must not read as this capture.
#[test]
fn capture_current_login_decides_activation_off_the_fresh_marker() {
    let _home = HomeSandbox::new();
    foreign_plain_live_login();
    let first = Profile::new("first".to_string(), None, None);
    save_profile(&first).expect("save first");
    let peer = AppState {
        profiles: vec![crate::profile::ProfileName::from("first")],
        active_profile: Some(crate::profile::ProfileName::from("first")),
        ..AppState::default()
    };
    crate::profile::save_app_state(&peer).expect("peer activation");
    let mut config = empty_config();
    let became_active = capture_current_login(&mut config, "work", false).expect("capture");
    assert!(
        !became_active,
        "the peer-activated account is active, not this capture"
    );
    assert_eq!(config.state.active_profile.as_deref(), Some("first"));
}

/// Every `save_app_state(` call under `src/` is pinned to its file: only
/// `profile.rs` (the fresh-save helper's two internal calls), `actions.rs` (the
/// fresh-read save legs, the first-account create's refusal leg that keeps a
/// refused create registered included) and `testutil.rs` (fixtures) may save
/// whole state. A call anywhere else — a TUI site reverting to
/// `save_app_state(&cfg.state)` included — reds here. A call spelled through a
/// `use .. as` alias is the known residual, as in the keychain-budget scan.
#[test]
fn every_save_app_state_call_under_src_is_a_known_site() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = crate::testutil::rs_files(&src);
    assert!(
        files.len() > 10,
        "the scan found {} files under src/ — it is not reading the crate",
        files.len()
    );
    let mut sites: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read a source file");
        let rel = file
            .strip_prefix(&src)
            .expect("a file under src/")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let n: usize = text
            .lines()
            .map(|line| {
                line.split("//")
                    .next()
                    .unwrap_or_default()
                    .matches("save_app_state(")
                    .count()
            })
            .sum();
        if n > 0 {
            sites.insert(rel, n);
        }
    }
    assert_eq!(
        sites,
        std::collections::BTreeMap::from([
            ("actions.rs".to_string(), 16),
            ("profile.rs".to_string(), 2),
            ("testutil.rs".to_string(), 4),
        ]),
        "a save_app_state call outside its known files: only the fresh-save helper, \
         the actions.rs fresh-read legs and test fixtures may save whole state"
    );
}

/// Every call under `src/` to a writer of the live credentials link, its
/// Keychain mirror or the active marker sits at a known site, classed below by
/// whether a live apply follows it and, where one does, the refusal that
/// precedes it. A new call site — a TUI arm relinking without its refusal
/// included — reds here until it is classed. Three call shapes are cut from the
/// scan: one spelled through a `use .. as` alias; one after a `//` inside a
/// string on its line (a URL), as in the save_app_state scan; and one reached
/// through a local binding or function pointer (`let f = keychain_install;
/// f(..)`, `.map(link_profile_credentials)`), which carries no `name(` to match.
///
/// A live apply follows, and the refusal precedes the move:
/// - `actions.rs` `switch_profile_locked_with`: `install_credentials` and
///   `force_install_credentials`, after `refuse_live_apply_before_credentials`
///   opens the hold.
/// - `actions.rs` `switch_profile_discard_gated` (`force_link_profile_credentials`)
///   and `switch_profile_reconciled_for_gated` (`force_link_profile_credentials`
///   twice): the same pre-check before the switch's force-link; the reconciled
///   `SavedIntoActive` arm's force-link has no settings apply after it.
/// - `actions.rs` `finish_switch` (`set_active` twice): the switch's landing
///   after its own apply, pre-checked before the install.
/// - `actions.rs` `activate_first_account` (`link_profile_credentials`,
///   `set_active`): the create's pre-check before the link.
/// - `actions.rs` `overwrite_captured_profile_held`: the active-none arm's
///   `link_profile_credentials` + `set_active`, the `was_active` arm's
///   `force_link_profile_credentials`, and the deactivate block's
///   `detach_credentials_link` + `set_active` (the clear, and the arm's
///   landing), each pre-checked first.
/// - `actions.rs` `delete_profile_inner` (`clear_claude_credentials`): the
///   blanking apply's build refusal precedes it.
/// - `tui/app.rs` `commit_capture_name` (`detach_credentials_link`,
///   `set_active`), `land_adopted_divergence` (`force_link_profile_credentials`)
///   and `activate_adopted` (`set_active`): the torn-record pre-check precedes
///   the capture's detach and the adoption's activation.
///
/// A put-back follows, and owes no pre-check:
/// - the switch-off (`actions.rs` `switch_off_locked`: `clear_claude_credentials`,
///   `set_active` twice, `mirror_active_on_disk`): `release_saved_base_env`
///   runs after them, writes no model key (it filters every model env key
///   out), and logs its own torn-record refusal instead of returning it, so
///   nothing before the moves can refuse this flow.
///
/// No live apply follows:
/// - blanking and rollback: `actions.rs` `clear_profile_credentials`,
///   `undo_unregistered_create`;
/// - the relinks: `actions.rs` `rename_profile`, `relink_login_saved_elsewhere`,
///   `repoint_link_into_moved_dir`, `while_disk_names_active`,
///   `switch_profile_cli`, `switch_profile_noninteractive`; `tui/app.rs`
///   `switch_to`, `perform_clear_session_token`, `relink_at_boot`,
///   `run_discard_divergence`, `run_divergence_choice`, `start_rolling_switch`,
///   `run_body` (shutdown); `claude.rs` `adopt_first_login`; `daemon/mod.rs`
///   `boot`; `main.rs` `clear_after_persist`, `cmd_rolling_token`,
///   `cmd_static_token`; `oauth.rs` `try_adopt_live_rotation`; `runtime.rs`
///   `relink_to_canonical`;
/// - the marker views that mirror memory alone, wherever they sit: `actions.rs`
///   `mirror_active_on_disk` and its callers' own calls in the three switch
///   flavors (at the top of each, before its pre-check) and in
///   `outgoing_env_keys_with_marker_cleared`;
/// - the delete's and the rename's marker writes: `profile.rs` `remove` (the
///   delete's marker clear, reached through `delete_profile_inner`'s save after
///   its pre-checked blanking apply) and `rename_all_occurrences` (the rename's
///   marker move, reached through `rename_profile`'s save, which no apply
///   follows);
/// - an account's own login mirrored after a rotation: `oauth.rs`
///   `land_pair_with` (twice) and `restamp_rolling_token`, whose rotations
///   write no settings;
/// - a `clauth start` session's own Keychain item, not the live slot's mirror:
///   `runtime.rs` `run_swap_item_legs`, `seed_session_keychain_item` and
///   `retry_seeded_keychain_item` (`keychain_mirror_source_for_config_dir`),
///   which write the session's copy and never the live `settings.json`;
/// - the writers' own bodies: `claude.rs` `link_profile_credentials` and
///   `force_link_profile_credentials` (their `keychain_mirror_source`, after
///   the pre-check that guards the flow's link call), `clear_claude_credentials`,
///   `keychain_mirror_source` (its `keychain_install` and `keychain_sign_out`),
///   `restore_bare_item` (its `keychain_sign_out` and `keychain_mirror_source`)
///   and `keychain_mirror_source_for_config_dir`
///   (`keychain_install_for_config_dir`); `harness.rs`'s engine impls; and the
///   `testutil.rs` fixture;
/// - the codex marker, which no claude settings apply follows: `actions.rs`
///   `switch_codex_profile_from` and `usage/scheduler.rs`
///   `apply_codex_switch_leased`.
///
/// Out of the scanned set: `create_symlink`, the link primitive (its
/// credential-link call sits inside `claude.rs` `publish_credential_link`, and
/// its other call, `runtime.rs` `reconcile_credentials`, links a `clauth start`
/// session's own `.credentials.json`); and a session's other namespaced-item
/// writers — `keychain_sign_out_for_config_dir`,
/// `keychain_hand_off_for_config_dir`, `repoint_config_dir_item_bearer` and
/// `salvage_delete_namespaced_item` — which delete, carry or repoint that
/// session's item and never the live slot's mirror. The per-session install
/// (`keychain_install_for_config_dir`) is in as the write half of the same
/// login, under CC's per-config-dir service.
#[test]
fn every_credential_link_and_marker_writer_call_under_src_is_a_known_site() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = crate::testutil::rs_files(&src);
    assert!(
        files.len() > 10,
        "the scan found {} files under src/ — it is not reading the crate",
        files.len()
    );
    let mut sites: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read a source file");
        let rel = file
            .strip_prefix(&src)
            .expect("a file under src/")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        for (site, n) in credential_writer_sites_in(&rel, &text) {
            *sites.entry(site).or_default() += n;
        }
    }
    assert_eq!(
        sites,
        known_credential_writer_sites(),
        "a credential-link, Keychain-mirror or active-marker writer call outside its known \
         sites: class each new site here with whether a live apply follows and its refusal"
    );
    // The scan itself: a synthetic call it must flag, a commented one it must
    // not, or a stub reading nothing could keep the table green.
    assert_eq!(
        credential_writer_sites_in(
            "synthetic.rs",
            "fn known() {\n    link_profile_credentials(&name)?;\n}\n\
             // detach_credentials_link() in a comment is not a call\n\
             fn idle() {}\n",
        ),
        std::collections::BTreeMap::from([(
            "synthetic.rs::known::link_profile_credentials".to_string(),
            1,
        )]),
        "the scan must flag a real call and skip a commented one"
    );
}

/// The writer names the credential-link and marker guard scans.
const CREDENTIAL_LINK_WRITERS: &[&str] = &[
    "link_profile_credentials",
    "force_link_profile_credentials",
    "install_credentials",
    "force_install_credentials",
    "detach_credentials_link",
    "clear_claude_credentials",
    "set_active",
    "mirror_active_on_disk",
    "publish_credential_link",
    "keychain_sign_out",
    "keychain_install",
    "keychain_install_for_config_dir",
    "keychain_mirror_rotation",
    "keychain_mirror_source",
    "keychain_mirror_source_for_config_dir",
];

/// Every credential-link, Keychain-mirror and active-marker writer call in
/// `text`, keyed `"<file>::<enclosing fn>::<writer>"` with its count.
fn credential_writer_sites_in(rel: &str, text: &str) -> std::collections::BTreeMap<String, usize> {
    let mut out: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut enclosing = String::from("<top>");
    for line in text.lines() {
        if let Some(name) = fn_name_on(line) {
            enclosing = name.to_string();
        }
        let code = line.split("//").next().unwrap_or_default();
        let trimmed = code.trim_start();
        if trimmed.starts_with("use ")
            || trimmed.starts_with("pub(crate) use ")
            || trimmed.starts_with("pub use ")
        {
            continue;
        }
        for writer in CREDENTIAL_LINK_WRITERS {
            let needle = format!("{writer}(");
            let mut from = 0;
            while let Some(at) = code[from..].find(&needle) {
                let pos = from + at;
                from = pos + 1;
                if pos > 0 {
                    let before = code.as_bytes()[pos - 1];
                    if before == b'_' || before.is_ascii_alphanumeric() {
                        continue;
                    }
                }
                if code[..pos].trim_end().ends_with("fn") {
                    continue;
                }
                *out.entry(format!("{rel}::{enclosing}::{writer}"))
                    .or_default() += 1;
            }
        }
    }
    out
}

/// The name on a `fn <name>` line (a visibility qualifier, `const`, `async` and
/// `unsafe` allowed before it), if the code line is one.
fn fn_name_on(code: &str) -> Option<&str> {
    let mut rest = code.trim_start();
    if let Some(after) = rest.strip_prefix("pub") {
        if let Some(after) = after.strip_prefix('(') {
            let close = after.find(')')?;
            rest = after[close + 1..].trim_start();
        } else if after.starts_with(char::is_whitespace) {
            rest = after.trim_start();
        } else {
            return None;
        }
    }
    for keyword in ["const", "async", "unsafe"] {
        if let Some(after) = rest.strip_prefix(keyword)
            && after.starts_with(char::is_whitespace)
        {
            rest = after.trim_start();
        }
    }
    let rest = rest.strip_prefix("fn")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// The classed site table [`every_credential_link_and_marker_writer_call_under_src_is_a_known_site`]
/// pins: one row per enclosing function and writer, counts where one function
/// calls the same writer twice.
fn known_credential_writer_sites() -> std::collections::BTreeMap<String, usize> {
    r"
actions.rs::activate_first_account::link_profile_credentials 1
actions.rs::activate_first_account::set_active 1
actions.rs::clear_profile_credentials::clear_claude_credentials 1
actions.rs::clear_profile_credentials::set_active 1
actions.rs::delete_profile_inner::clear_claude_credentials 1
actions.rs::finish_switch::set_active 2
actions.rs::mirror_active_on_disk::set_active 1
actions.rs::outgoing_env_keys_with_marker_cleared::set_active 1
actions.rs::overwrite_captured_profile_held::detach_credentials_link 1
actions.rs::overwrite_captured_profile_held::force_link_profile_credentials 1
actions.rs::overwrite_captured_profile_held::link_profile_credentials 1
actions.rs::overwrite_captured_profile_held::set_active 2
actions.rs::relink_login_saved_elsewhere::force_link_profile_credentials 1
actions.rs::rename_profile::link_profile_credentials 1
actions.rs::repoint_link_into_moved_dir::publish_credential_link 1
actions.rs::switch_codex_profile_from::set_active 1
actions.rs::switch_off_locked::clear_claude_credentials 1
actions.rs::switch_off_locked::mirror_active_on_disk 1
actions.rs::switch_off_locked::set_active 2
actions.rs::switch_profile_cli::mirror_active_on_disk 2
actions.rs::switch_profile_discard_gated::force_link_profile_credentials 1
actions.rs::switch_profile_discard_gated::mirror_active_on_disk 1
actions.rs::switch_profile_locked_with::force_install_credentials 1
actions.rs::switch_profile_locked_with::install_credentials 1
actions.rs::switch_profile_locked_with::mirror_active_on_disk 1
actions.rs::switch_profile_noninteractive::mirror_active_on_disk 2
actions.rs::switch_profile_reconciled_for_gated::force_link_profile_credentials 2
actions.rs::switch_profile_reconciled_for_gated::mirror_active_on_disk 1
actions.rs::undo_unregistered_create::detach_credentials_link 1
actions.rs::while_disk_names_active::mirror_active_on_disk 1
claude.rs::adopt_first_login::force_link_profile_credentials 1
claude.rs::clear_claude_credentials::keychain_sign_out 1
claude.rs::force_link_profile_credentials::keychain_mirror_source 1
claude.rs::force_link_profile_credentials::publish_credential_link 1
claude.rs::keychain_mirror_source::keychain_install 1
claude.rs::keychain_mirror_source::keychain_sign_out 1
claude.rs::keychain_mirror_source_for_config_dir::keychain_install_for_config_dir 1
claude.rs::link_profile_credentials::keychain_mirror_source 1
claude.rs::link_profile_credentials::publish_credential_link 1
claude.rs::restore_bare_item::keychain_mirror_source 1
claude.rs::restore_bare_item::keychain_sign_out 1
daemon/mod.rs::boot::link_profile_credentials 1
harness.rs::force_install_credentials::force_link_profile_credentials 1
harness.rs::force_install_credentials::install_credentials 1
harness.rs::install_credentials::link_profile_credentials 1
main.rs::clear_after_persist::force_link_profile_credentials 1
main.rs::cmd_rolling_token::force_link_profile_credentials 1
main.rs::cmd_static_token::force_link_profile_credentials 1
oauth.rs::land_pair_with::keychain_mirror_rotation 2
oauth.rs::restamp_rolling_token::keychain_mirror_rotation 1
oauth.rs::try_adopt_live_rotation::force_link_profile_credentials 1
profile.rs::remove::set_active 1
profile.rs::rename_all_occurrences::set_active 1
runtime.rs::relink_to_canonical::publish_credential_link 1
runtime.rs::retry_seeded_keychain_item::keychain_mirror_source_for_config_dir 1
runtime.rs::run_swap_item_legs::keychain_mirror_source_for_config_dir 1
runtime.rs::seed_session_keychain_item::keychain_mirror_source_for_config_dir 1
testutil.rs::keyless_walk_fixture::force_link_profile_credentials 1
tui/app.rs::activate_adopted::set_active 1
tui/app.rs::commit_capture_name::detach_credentials_link 1
tui/app.rs::commit_capture_name::set_active 1
tui/app.rs::land_adopted_divergence::force_link_profile_credentials 1
tui/app.rs::perform_clear_session_token::force_link_profile_credentials 1
tui/app.rs::relink_at_boot::link_profile_credentials 1
tui/app.rs::run_body::detach_credentials_link 1
tui/app.rs::run_discard_divergence::force_link_profile_credentials 1
tui/app.rs::run_divergence_choice::force_link_profile_credentials 1
tui/app.rs::start_rolling_switch::force_link_profile_credentials 1
tui/app.rs::switch_to::mirror_active_on_disk 1
usage/scheduler.rs::apply_codex_switch_leased::set_active 1
"
    .lines()
    .filter(|line| !line.trim().is_empty())
    .map(|line| {
        let (site, count) = line.rsplit_once(' ').expect("a site and its count");
        (site.to_string(), count.parse().expect("a count"))
    })
    .collect()
}

/// `clear_profile_credentials` refuses an off-roster name even when a leftover
/// profile dir still exists, so blank credentials never land in a dir no roster
/// row owns.
#[test]
fn a_clear_refuses_an_off_roster_name_with_a_leftover_dir() {
    let _home = HomeSandbox::new();
    let a = crate::profile::ProfileName::from("a");
    let profile = crate::profile::Profile::new("a".to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save a dir");
    let mut stale = crate::profile::AppConfig {
        state: AppState {
            profiles: vec![a.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    };
    let err = clear_profile_credentials(&mut stale, &a).expect_err("clear must refuse");
    assert_eq!(err.to_string(), "profile 'a' not found");
    assert!(
        crate::profile::profile_dir(&a)
            .expect("profile dir")
            .exists(),
        "the leftover dir is untouched"
    );
}

/// A duplicate reads the fresh roster before its first write: a read failure
/// must fail the create before `save_new_profile` strands the new profile's
/// dir, not after.
#[test]
fn a_duplicate_reads_state_before_the_first_write() {
    let _home = HomeSandbox::new();
    let source = crate::profile::ProfileName::from("a");
    let src = crate::profile::Profile::new("a".to_string(), None, None);
    crate::profile::save_profile(&src).expect("save source");
    crate::profile::save_app_state(&AppState {
        profiles: vec![source.clone()],
        ..AppState::default()
    })
    .expect("seed roster");
    let mut config = crate::profile::load_config().expect("load config");

    // Break profiles.toml after the caller's load: the fresh read inside the
    // duplicate's hold fails before the new dir is written.
    let path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("profiles.toml");
    std::fs::write(&path, "{ not toml").expect("corrupt state");

    let err = duplicate_profile(&mut config, &source, "b".to_string())
        .expect_err("the duplicate must fail on the unreadable state");
    assert!(
        !crate::profile::profile_dir(&crate::profile::ProfileName::from("b"))
            .expect("profile dir")
            .exists(),
        "no orphan dir is stranded: {err}"
    );
}

/// What a per-profile CLI writer changes on `b`, and how to read that back.
struct ConfigWriterCase {
    label: &'static str,
    disabled_before: bool,
    run: fn(&mut AppConfig, &ProfileName, &ProfileId) -> Result<()>,
    own_field_landed: fn(&Profile) -> bool,
}

const QWEN_BASE: &str = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";

fn config_writer_cases() -> Vec<ConfigWriterCase> {
    vec![
        ConfigWriterCase {
            label: "edit_profile_endpoint",
            disabled_before: false,
            run: |c, n, _| {
                edit_profile_endpoint(c, n, |base_url, api_key| {
                    *base_url = Some(QWEN_BASE.to_string());
                    *api_key = Some("sk-sp-moved".into());
                })
            },
            own_field_landed: |p| p.api_key.as_deref() == Some("sk-sp-moved"),
        },
        ConfigWriterCase {
            label: "edit_profile_model",
            disabled_before: false,
            run: |c, n, _| {
                let models = ModelSettings {
                    default: Some("own-model".into()),
                    ..ModelSettings::default()
                };
                edit_profile_model(c, n, |m| *m = models)
            },
            own_field_landed: |p| p.models.default.as_deref() == Some("own-model"),
        },
        ConfigWriterCase {
            label: "edit_profile_preset",
            disabled_before: false,
            run: |c, n, _| {
                let models = ModelSettings {
                    default: Some("preset-model".into()),
                    ..ModelSettings::default()
                };
                edit_profile_preset(c, n, |u, m, _| {
                    *u = Some(QWEN_BASE.to_string());
                    *m = models;
                    Ok(())
                })
            },
            own_field_landed: |p| p.models.default.as_deref() == Some("preset-model"),
        },
        ConfigWriterCase {
            label: "edit_profile_env",
            disabled_before: false,
            run: |c, n, _| {
                edit_profile_env(c, n, |e| {
                    *e = BTreeMap::from([("OWN_KEY".to_string(), "1".to_string())])
                })
            },
            own_field_landed: |p| p.env.get("OWN_KEY").map(String::as_str) == Some("1"),
        },
        ConfigWriterCase {
            label: "disable_profile",
            disabled_before: false,
            run: |c, n, _| disable_profile(c, n).map(|_| ()),
            own_field_landed: Profile::is_disabled,
        },
        ConfigWriterCase {
            label: "enable_profile",
            disabled_before: true,
            run: |c, n, _| enable_profile(c, n).map(|_| ()),
            own_field_landed: |p| !p.is_disabled(),
        },
        ConfigWriterCase {
            label: "store_console_login",
            disabled_before: false,
            run: |c, n, id| {
                store_console_login(
                    c,
                    n,
                    id,
                    crate::profile::ConsoleCredential {
                        token: "3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071".to_string(),
                        site: crate::profile::ConsoleSite::International,
                        region: "ap-southeast-1".to_string(),
                    },
                )
            },
            own_field_landed: |p| {
                p.console.as_ref().map(|c| c.token.as_str())
                    == Some("3f2b1c4d-5e6f-4708-9a1b-2c3d4e5f6071")
            },
        },
    ]
}

/// `b` saved on disk beside the active `a`, plus a caller config read before
/// any peer write, and the id `b` holds.
fn config_writer_fixture(case: &ConfigWriterCase) -> (AppConfig, ProfileName, ProfileId) {
    let a = ProfileName::from("a");
    let b = ProfileName::from("b");
    let mut b_p = Profile::new(
        "b".to_string(),
        Some(QWEN_BASE.to_string()),
        Some("sk-sp-b".into()),
    );
    b_p.disabled = case.disabled_before;
    crate::profile::save_profile(&Profile::new("a".to_string(), None, None)).expect("save a");
    crate::profile::save_profile(&b_p).expect("save b");
    crate::testutil::register_names(&["a", "b"]);
    let id = crate::testutil::profile_id("b");
    crate::lock::with_state_lock(|held| {
        let mut state = crate::profile::load_fresh_state(held)?;
        state.set_active(Some(a.clone()), held);
        crate::profile::save_app_state(&state)
    })
    .expect("mark a active");
    let config = crate::profile::load_config().expect("caller's read");
    (config, b, id)
}

/// Every per-profile CLI writer persists only its own field onto a fresh read:
/// a peer's edit to another field of the same account survives it.
#[test]
fn every_profile_config_writer_keeps_a_peer_edit_to_another_field() {
    for case in config_writer_cases() {
        let _home = HomeSandbox::new();
        let (mut config, b, id) = config_writer_fixture(&case);
        let mut peer = crate::profile::load_profile(&b).expect("peer read");
        peer.weekly_threshold = Some(61.0);
        crate::profile::save_profile_config(&peer).expect("peer edit");
        (case.run)(&mut config, &b, &id).unwrap_or_else(|e| panic!("{}: {e:#}", case.label));
        let on_disk = crate::profile::load_profile(&b).expect("reload");
        assert!(
            (case.own_field_landed)(&on_disk),
            "{}: its own field landed",
            case.label
        );
        assert_eq!(
            on_disk.weekly_threshold,
            Some(61.0),
            "{}: the peer's edit survives",
            case.label
        );
        assert!(
            (case.own_field_landed)(config.find(&b).expect("in memory")),
            "{}: memory mirrors the saved field",
            case.label
        );
    }
}

/// Every per-profile CLI writer refuses an account a peer deleted after the
/// caller's read, creating nothing on disk.
#[test]
fn every_profile_config_writer_refuses_an_account_a_peer_deleted() {
    for case in config_writer_cases() {
        let _home = HomeSandbox::new();
        let (mut config, b, id) = config_writer_fixture(&case);
        crate::lock::with_state_lock(|held| {
            let mut state = crate::profile::load_fresh_state(held)?;
            state.remove(&b, held);
            crate::profile::save_app_state(&state)
        })
        .expect("peer roster delete");
        let dir = crate::profile::profile_dir(&b).expect("dir");
        std::fs::remove_dir_all(&dir).expect("peer dir delete");
        assert!(
            (case.run)(&mut config, &b, &id).is_err(),
            "{}: the write refuses",
            case.label
        );
        assert!(!dir.exists(), "{}: no directory comes back", case.label);
    }
}

/// Replace the live login with a regular file holding `access`'s pair, the
/// shape a Claude Code re-login leaves.
fn relogin_live(access: &str) {
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(
        &live,
        serde_json::to_vec(&oauth_pair(access)).expect("serialize"),
    )
    .expect("a re-login");
}

/// The refresh token the live file holds, read through a regular file only:
/// `None` once a relink replaced it with clauth's symlink.
fn live_regular_refresh() -> Option<String> {
    let live = live_credentials_path();
    if live.symlink_metadata().ok()?.file_type().is_symlink() {
        return None;
    }
    let creds: ClaudeCredentials = serde_json::from_slice(&std::fs::read(live).ok()?).ok()?;
    creds.refresh_token().map(str::to_string)
}

/// A reconciled switch whose caller's copy predates the account disk names
/// active (a peer created it and switched to it) still saves the live login
/// into that account before relinking away from it.
#[test]
fn a_reconciled_switch_saves_the_live_login_into_an_account_the_copy_lacks() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    let c = ProfileName::from("c");
    let mut peer = crate::profile::load_config().expect("peer read");
    capture_into_profile(
        &mut peer,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None),
    )
    .expect("a peer creates c");
    peer_switches_to(&c);
    assert!(stale.find(&c).is_none(), "fixture: the copy lacks c");
    relogin_live("c-new");
    through_handle(stale, |h| {
        switch_profile_reconciled(h, &a, Some(&c)).expect("switch to a");
    });
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("refresh-c-new"),
        "c's newer login is saved into c"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live link points at a's store"
    );
}

/// A reconciled switch whose capture cannot land refuses before it relinks:
/// the live re-login of an account whose session token the switch installs is
/// never captured into its store, so the switch keeps it live.
#[test]
fn a_reconciled_switch_whose_capture_cannot_land_keeps_the_live_login() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    crate::testutil::write_long_lived_sidecar(&a);
    let stale = crate::profile::load_config().expect("stale read");
    relogin_live("a-relogin");
    let (_, out) = through_handle(stale, |h| switch_profile_reconciled(h, &b, Some(&a)));
    assert_eq!(
        out.expect_err("the switch refuses").to_string(),
        "'a' runs on a long-lived token and cannot hold this login; save it as another \
         account first: `clauth capture <new name>`"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-relogin"),
        "the live login stays"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "nothing switched"
    );
}

/// A capture that writes nothing refuses as the generic unsaved-login text
/// instead of reporting success: the live login and both stores stay, so the
/// relink riding on it never drops the login. Driven at the helper level with
/// a stale config naming `a` while disk names `b`; no caller passes such a
/// state (the reconciled arms mirror the disk marker under their hold first,
/// the TUI arm runs under `while_disk_names_active`), so this post-check has
/// no caller-level pin.
#[test]
fn a_capture_whose_sink_cannot_land_refuses_as_unsaved() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut stale = crate::profile::load_config().expect("stale read");
    assert_eq!(
        stale.state.active_profile.as_ref(),
        Some(&a),
        "fixture: the copy names a"
    );
    peer_switches_to(&b);
    relogin_live("y5");
    let err = crate::actions::force_capture_live_login(&mut stale)
        .expect_err("the capture refuses rather than report success");
    assert_eq!(
        err.to_string(),
        "'a' has a login clauth hasn't saved, resolve the divergence in the `clauth` TUI"
    );
    assert_eq!(store_refresh("a").as_deref(), Some("a"), "a's store");
    assert_eq!(store_refresh("b").as_deref(), Some("b"), "b's store");
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-y5"),
        "the live login stays"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(b),
        "disk keeps b active"
    );
}

/// A reconciled switch answered for one account refuses once disk names
/// another active whose live login is unsaved: the answer never covered that
/// account's login, so nothing is captured or relinked.
#[test]
fn a_reconciled_switch_answered_for_another_account_captures_nothing() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    relogin_live("y5");
    let (_, out) = through_handle(stale, |h| switch_profile_reconciled(h, &a, Some(&a)));
    assert_eq!(
        out.expect_err("the switch refuses").to_string(),
        "'b' has a login clauth hasn't saved, resolve the divergence in the `clauth` TUI"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-y5"),
        "the live login stays"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(b),
        "nothing switched"
    );
}

/// The discard twin: an answer to drop one account's live login never drops
/// the unsaved login of the account a peer's switch made active meanwhile.
#[test]
fn a_discard_answered_for_another_account_drops_nothing() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&b);
    relogin_live("y5");
    let (_, out) = through_handle(stale, |h| switch_profile_discard(h, &a, Some(&a)));
    assert_eq!(
        out.expect_err("the discard refuses").to_string(),
        "'b' has a login clauth hasn't saved, resolve the divergence in the `clauth` TUI"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-y5"),
        "the live login stays"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(b),
        "nothing switched"
    );
}

/// A discard onto the account disk names active is a no-op though the
/// caller's copy names another: that account's live re-login is kept.
#[test]
fn a_discard_onto_the_disk_active_account_keeps_its_live_login() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    peer_switches_to(&b);
    let stale = crate::profile::load_config().expect("stale read");
    peer_switches_to(&a);
    assert_eq!(stale.state.active_profile.as_ref(), Some(&b), "fixture");
    relogin_live("a-relogin");
    through_handle(stale, |h| {
        switch_profile_discard(h, &a, Some(&b)).expect("a no-op");
    });
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-relogin"),
        "the live login stays"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
}

/// `b` carries `[env] B_KEY`; a peer switches to it (stamping the key live)
/// then switches off, after `stale` was read naming `a` active, leaving the
/// key live with no record the way a clauth that predates the record does.
fn departed_account_keys_fixture() -> AppConfig {
    let (_a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        p.env.insert("B_KEY".to_string(), "b-secret".to_string());
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    peer_switches_to(&b);
    let mut peer = crate::profile::load_config().expect("peer read");
    assert!(
        switch_off_locked(&mut peer)
            .expect("peer switch-off")
            .is_some()
    );
    // The switch-off of a clauth that predates the record left b's key live.
    forget_base_env_record();
    set_live_env("B_KEY", Some("b-secret"));
    assert_eq!(
        live_settings()["env"]["B_KEY"],
        serde_json::json!("b-secret"),
        "fixture: b's key is live"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "fixture: disk names no account active"
    );
    stale
}

/// The first account's activation strips the departed account's env keys off
/// the live settings though the caller's copy still names another account.
#[test]
fn a_first_account_activation_strips_the_departed_accounts_keys() {
    let _home = HomeSandbox::new();
    let mut stale = departed_account_keys_fixture();
    create_profile_from_login(
        &mut stale,
        "c".to_string(),
        Default::default(),
        None,
        oauth_pair("c-login"),
        None,
        None,
    )
    .expect("create c");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("c")),
        "fixture: c is activated"
    );
    let settings = live_settings();
    assert!(
        settings["env"].get("B_KEY").is_none(),
        "the departed account's key is stripped: {settings}"
    );
}

/// The overwrite's activation of an account with no active marker on disk
/// strips the departed account's env keys the same way.
#[test]
fn an_overwrite_activation_strips_the_departed_accounts_keys() {
    let _home = HomeSandbox::new();
    let mut stale = departed_account_keys_fixture();
    let a = ProfileName::from("a");
    overwrite_captured_profile(
        &mut stale,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a-again", None),
    )
    .expect("overwrite a");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "fixture: a is activated"
    );
    let settings = live_settings();
    assert!(
        settings["env"].get("B_KEY").is_none(),
        "the departed account's key is stripped: {settings}"
    );
}

/// A session runtime's strip list carries the env keys disk holds for the
/// account active now, which the caller's copy predates.
#[test]
fn a_runtime_strip_list_carries_the_keys_a_peer_stamped_for_the_active_account() {
    let _home = HomeSandbox::new();
    let (_a, b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    crate::profile::update_profile_config(&b, |p| {
        p.env.insert("B_KEY".to_string(), "b-secret".to_string());
        Ok(())
    })
    .expect("peer edit")
    .expect("on roster");
    peer_switches_to(&b);
    let keys = outgoing_env_keys_now(&stale).expect("strip list");
    assert!(
        keys.contains(&"B_KEY".to_string()),
        "the active account's key is stripped: {keys:?}"
    );
}

/// A create into a dir that predates it, whose roster write fails, puts back
/// the file it overwrote and removes the one it wrote: a leftover config
/// survives the undo. (A leftover login refuses the create before any write.)
#[test]
fn a_failed_create_over_a_leftover_dir_puts_back_what_it_overwrote() {
    let home = HomeSandbox::new();
    let name = ProfileName::from("left");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("config.toml"), "# leftover\n").expect("leftover config");
    let mut config = empty_config();
    {
        let _fail = crate::profile::FailAppStateSave::new(&home);
        create_blank_profile(
            &mut config,
            "left".to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect_err("the roster write fails");
    }
    assert!(
        dir.join("credentials.json").symlink_metadata().is_err(),
        "no login is left where none was"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml"))
            .ok()
            .as_deref(),
        Some("# leftover\n"),
        "the leftover config is put back"
    );
    assert!(config.find(&name).is_none(), "memory never gains it");
}

/// The undo clause for a dir that predates the create names the file it
/// could not take back, and whether it was removing or putting it back.
#[test]
fn a_create_undo_clause_names_the_file_it_left() {
    let removal = CreateUndoIncomplete {
        cause: anyhow::anyhow!("failed to write profiles.toml"),
        left: vec![UndoLeft::File {
            file: "credentials.json",
            restore: false,
            error: "denied".to_string(),
        }],
    };
    assert_eq!(
        removal.to_string(),
        "failed to write profiles.toml (rollback could not remove the profile's \
         credentials.json: denied)"
    );
    let restore = CreateUndoIncomplete {
        cause: anyhow::anyhow!("failed to write profiles.toml"),
        left: vec![UndoLeft::File {
            file: "config.toml",
            restore: true,
            error: "denied".to_string(),
        }],
    };
    assert_eq!(
        restore.to_string(),
        "failed to write profiles.toml (rollback could not restore the profile's \
         config.toml: denied)"
    );
}

/// A create over a leftover dir whose undo cannot put a file back says so of
/// that file, never of the dir it never meant to remove.
#[test]
fn a_failed_undo_over_a_leftover_dir_names_the_file() {
    let home = HomeSandbox::new();
    let dir = crate::profile::profile_dir(&ProfileName::from("left")).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("config.toml"), "# leftover\n").expect("leftover config");
    let mut config = empty_config();
    let _fail = crate::profile::FailAppStateSave::new(&home);
    let _stuck = FailCreateUndo::new(&home);
    let err = create_blank_profile(
        &mut config,
        "left".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect_err("the roster write fails");
    assert_eq!(
        err.to_string(),
        format!(
            "failed to write profiles.toml: Permission denied (os error 13) (rollback could \
             not restore the profile's config.toml: {})",
            std::io::Error::from_raw_os_error(13)
        )
    );
    assert!(dir.is_dir(), "the dir that predates the create stays");
}

/// An undo that cannot take back two files names each, in the order it tried
/// them, with the approved clause per file.
#[test]
fn a_failed_undo_names_every_file_it_left() {
    let home = HomeSandbox::new();
    let dir = crate::profile::profile_dir(&ProfileName::from("left")).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover empty dir");
    let mut config = empty_config();
    let _fail = crate::profile::FailAppStateSave::new(&home);
    let _stuck = FailCreateUndo::steps(&home, 2);
    let err = create_blank_profile(
        &mut config,
        "left".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect_err("the roster write fails");
    let denied = std::io::Error::from_raw_os_error(13);
    assert_eq!(
        err.to_string(),
        format!(
            "failed to write profiles.toml: Permission denied (os error 13) (rollback could \
             not remove the profile's config.toml: {denied}) (rollback could not remove the \
             profile's credentials.json: {denied})"
        )
    );
}

/// A leftover file that did not read before the create cannot be put back:
/// the undo leaves it as the create wrote it and says so, with the read's own
/// error.
#[cfg(unix)]
#[test]
fn a_failed_undo_names_a_leftover_it_could_not_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = HomeSandbox::new();
    let dir = crate::profile::profile_dir(&ProfileName::from("left")).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    let config_path = dir.join("config.toml");
    std::fs::write(&config_path, "# leftover\n").expect("leftover config");
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o000))
        .expect("make the leftover unreadable");
    let read_error = std::fs::read(&config_path).expect_err("fixture: the leftover does not read");
    let mut config = empty_config();
    let _fail = crate::profile::FailAppStateSave::new(&home);
    let err = create_blank_profile(
        &mut config,
        "left".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect_err("the roster write fails");
    assert_eq!(
        err.to_string(),
        format!(
            "failed to write profiles.toml: Permission denied (os error 13) (rollback could \
             not restore the profile's config.toml: {read_error})"
        )
    );
}

/// The refusal of a create into an off-roster dir holding a login.
fn leftover_login_refusal(name: &str) -> String {
    format!(
        "profile '{name}' not created: {} holds a credentials.json no account owns, move or \
         delete that directory first",
        crate::profile::profile_dir(&ProfileName::from(name))
            .expect("dir")
            .display()
    )
}

/// Every create into an off-roster dir that holds a `credentials.json`
/// refuses before writing anything: the leftover login and config keep their
/// bytes, and neither the roster nor memory gains the name.
#[test]
fn a_create_over_a_leftover_login_refuses_and_keeps_its_bytes() {
    type Create = fn(&mut AppConfig) -> Result<()>;
    let creates: [(&str, Create); 5] = [
        ("blank", |config| {
            create_blank_profile(
                config,
                "left".to_string(),
                None,
                None,
                Default::default(),
                None,
            )
        }),
        ("duplicate", |config| {
            duplicate_profile(config, &ProfileName::from("src"), "left".to_string())
        }),
        ("capture", |config| {
            capture_into_profile(
                config,
                "left".to_string(),
                Default::default(),
                None,
                login_snapshot("minted", None),
            )
        }),
        ("login", |config| {
            create_profile_from_login(
                config,
                "left".to_string(),
                Default::default(),
                None,
                oauth_pair("minted"),
                None,
                None,
            )
        }),
        ("proxy", |config| {
            create_proxy_profile(
                config,
                "left".to_string(),
                crate::profile::ProxyAccount {
                    service: crate::proxy::Service::parse("stub").expect("service"),
                    account: "acct-left".to_string(),
                },
                "http://127.0.0.1:9141".to_string(),
                "clp_left-key".to_string(),
                None,
            )
        }),
    ];
    for (label, create) in creates {
        let _home = HomeSandbox::new();
        let mut config = empty_config();
        create_blank_profile(
            &mut config,
            "src".to_string(),
            None,
            None,
            Default::default(),
            None,
        )
        .expect("a source to duplicate");
        let dir = crate::profile::profile_dir(&ProfileName::from("left")).expect("dir");
        std::fs::create_dir_all(&dir).expect("leftover dir");
        let login = serde_json::to_vec(&oauth_pair("left-login")).expect("serialize");
        std::fs::write(dir.join("credentials.json"), &login).expect("leftover login");
        std::fs::write(dir.join("config.toml"), "# leftover\n").expect("leftover config");
        let err = create(&mut config).expect_err(label);
        assert_eq!(err.to_string(), leftover_login_refusal("left"), "{label}");
        assert_eq!(
            std::fs::read(dir.join("credentials.json")).ok(),
            Some(login),
            "{label}: the leftover login keeps its bytes"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml"))
                .ok()
                .as_deref(),
            Some("# leftover\n"),
            "{label}: the leftover config keeps its bytes"
        );
        assert!(
            !crate::profile::load_app_state()
                .expect("state")
                .profiles
                .contains(&ProfileName::from("left")),
            "{label}: the roster never gains it"
        );
        assert!(
            config.find(&ProfileName::from("left")).is_none(),
            "{label}: memory never gains it"
        );
    }
}

/// A leftover dir holding no `credentials.json` takes the create as before:
/// it lands, over the leftover config.
#[test]
fn a_create_over_a_leftover_config_alone_lands() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("left");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    std::fs::create_dir_all(&dir).expect("leftover dir");
    std::fs::write(dir.join("config.toml"), "# leftover\n").expect("leftover config");
    let mut config = empty_config();
    create_blank_profile(
        &mut config,
        "left".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("the create lands");
    assert!(
        crate::profile::load_app_state()
            .expect("state")
            .profiles
            .contains(&name),
        "the roster names it"
    );
    assert_ne!(
        std::fs::read_to_string(dir.join("config.toml"))
            .ok()
            .as_deref(),
        Some("# leftover\n"),
        "the create's config replaced the leftover"
    );
}

/// A stdin stand-in for the CLI switch prompt: each read first runs its
/// answer's action (what a peer does while the prompt waits), then yields the
/// answer; an empty answer, or none left, reads as a closed stdin.
struct ScriptedStdin {
    answers: std::collections::VecDeque<ScriptedAnswer>,
    pending: Vec<u8>,
}

/// What a peer does while the prompt waits, then the line typed at it.
type ScriptedAnswer = (Box<dyn FnOnce()>, &'static str);

impl ScriptedStdin {
    fn new(answers: Vec<ScriptedAnswer>) -> Self {
        Self {
            answers: answers.into(),
            pending: Vec::new(),
        }
    }
}

impl std::io::Read for ScriptedStdin {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = {
            let available = std::io::BufRead::fill_buf(self)?;
            buf.iter_mut()
                .zip(available)
                .map(|(to, from)| *to = *from)
                .count()
        };
        std::io::BufRead::consume(self, n);
        Ok(n)
    }
}

impl std::io::BufRead for ScriptedStdin {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.pending.is_empty()
            && let Some((act, answer)) = self.answers.pop_front()
        {
            act();
            self.pending = answer.as_bytes().to_vec();
        }
        Ok(&self.pending)
    }

    fn consume(&mut self, n: usize) {
        self.pending.drain(..n.min(self.pending.len()));
    }
}

/// `a`, `b` and `c` captured with their own chains (`a`, `b`, `c`), `a`
/// active with an unsaved re-login (`refresh-a-new`) in the live slot.
fn three_accounts_a_relogged() -> (ProfileName, ProfileName, ProfileName) {
    let (a, b) = seed_two_captured();
    let mut seeded = crate::profile::load_config().expect("read");
    capture_into_profile(
        &mut seeded,
        "c".to_string(),
        Default::default(),
        None,
        login_snapshot("c", None),
    )
    .expect("seed c");
    relogin_live("a-new");
    (a, b, ProfileName::from("c"))
}

/// The peer action E5 lands inside the first prompt: a peer answers for `a`'s
/// re-login and switches to `b`, then Claude Code re-logs `b`
/// (`refresh-b-new`).
fn peer_saves_a_switches_to_b_and_b_relogs(a: &ProfileName, b: &ProfileName) -> Box<dyn FnOnce()> {
    let (a, b) = (a.clone(), b.clone());
    Box::new(move || {
        through_handle(crate::profile::load_config().expect("peer read"), |h| {
            switch_profile_reconciled(h, &b, Some(&a)).expect("peer switch")
        });
        relogin_live("b-new");
    })
}

/// The stores and live slot after a re-ask about `b` that captured nothing.
fn assert_b_relogin_left_unsaved() {
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("refresh-a-new"),
        "the peer saved a's login"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-b-new"),
        "b's re-login stays live, unsaved"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("b")),
        "nothing switched"
    );
}

/// The two prompts E5 prints: the first about `a`, the re-ask about `b`.
const E5_PROMPTS: &str = "clauth: 'a' has a newer login in ~/.claude. save it into 'a' and \
    switch to 'c'? [Y/n] clauth: 'b' has a newer login in ~/.claude. save it into 'b' and \
    switch to 'c'? [Y/n] ";

/// A peer's switch landing while the CLI prompt waits moves the outgoing
/// account: the answer counts for nobody, and the prompt asks again under the
/// account disk names active now.
#[test]
fn a_peer_switch_during_the_prompt_re_asks_under_the_new_account() {
    let _home = HomeSandbox::new();
    let (a, b, c) = three_accounts_a_relogged();
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![
        (peer_saves_a_switches_to_b_and_b_relogs(&a, &b), "y\n"),
        (Box::new(|| {}), "n\n"),
    ]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &c, stdin).expect("an abort is no failure");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!("{E5_PROMPTS}clauth: aborted, no changes made\n")
    );
    assert_b_relogin_left_unsaved();
}

/// A closed stdin answers no re-ask: the re-ask about `b` captures nothing.
#[test]
fn a_closed_stdin_on_the_re_ask_captures_nothing() {
    let _home = HomeSandbox::new();
    let (a, b, c) = three_accounts_a_relogged();
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![
        (peer_saves_a_switches_to_b_and_b_relogs(&a, &b), "y\n"),
        (Box::new(|| {}), ""),
    ]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &c, stdin).expect("an abort is no failure");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!("{E5_PROMPTS}clauth: aborted, no changes made\n")
    );
    assert_b_relogin_left_unsaved();
}

/// `clauth <active>` over that account's own unsaved login asks to save it
/// there, saves it on a yes, relinks, and says it saved rather than switched.
#[test]
fn a_switch_onto_the_active_account_saves_its_unsaved_login() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    relogin_live("a-new");
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| {}), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the save");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: 'a' has a newer login in ~/.claude. save it into 'a'? [Y/n] clauth: saved live \
         credentials into 'a'\n"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("refresh-a-new"),
        "a holds its re-login"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("relinked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot links a's store"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// An outgoing account running on a long-lived token cannot hold an OAuth
/// login, so the CLI never offers to save one into it: it prints why and the
/// fix on the switch's refusal path, asks nothing and changes nothing.
#[test]
fn a_switch_off_a_long_lived_account_never_offers_to_save_into_it() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    crate::testutil::write_long_lived_sidecar(&a);
    relogin_live("a-new");
    assert!(
        crate::claude::live_diverged_and_unsaved(&a).expect("classify"),
        "fixture: a's live re-login is unsaved"
    );
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = crate::out::ErrCapture::new();
    let code = {
        let _out = out.capture_here();
        let _err = err.capture_here();
        crate::exit_code(switch_profile_cli(stale, &b, stdin))
    };
    assert_eq!(code, 1);
    assert!(out.snapshot().is_empty(), "no prompt");
    assert_eq!(
        String::from_utf8(err.snapshot())
            .expect("utf8")
            .lines()
            .next(),
        Some(
            "Error: 'a' runs on a long-lived token and cannot hold this login; save it as \
             another account first: `clauth capture <new name>`"
        )
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-new"),
        "the re-login stays live"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "nothing switched"
    );
}

/// A headless switch whose `Overwrite` default lands on an outgoing account
/// running on a long-lived token refuses with the long-lived line — that
/// account's store cannot hold the login, the same sentence the CLI's prompt
/// path refuses with — never the generic unsaved-login text, and changes
/// nothing.
#[test]
fn a_headless_overwrite_off_a_long_lived_account_refuses_with_the_long_lived_line() {
    fn no_network(
        _rt: &str,
        _scopes: Option<&str>,
    ) -> std::result::Result<crate::oauth::TokenResponse, crate::oauth::RefreshError> {
        Err(crate::oauth::RefreshError::Transient(
            crate::oauth::TokenFailure::Transport,
        ))
    }
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    crate::testutil::write_long_lived_sidecar(&a);
    relogin_live("a-new");
    assert!(
        crate::claude::live_diverged_and_unsaved(&a).expect("classify"),
        "fixture: a's live re-login is unsaved"
    );
    let stale = crate::profile::load_config().expect("stale read");
    let (_, result) = through_handle(stale, |h| {
        switch_profile_noninteractive(
            h,
            &b,
            Some(crate::profile::DivergenceChoice::Overwrite),
            no_network,
            None,
        )
    });
    let err = result.expect_err("refused");
    assert_eq!(
        err.deep_refusal(),
        Some(
            "'a' runs on a long-lived token and cannot hold this login; save it as another \
             account first: `clauth capture <new name>`"
                .to_string()
        ),
        "the long-lived line, not the generic unsaved-login text"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-new"),
        "the re-login stays live"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "nothing switched"
    );
}

/// A headless switch whose `Overwrite` default lands on the already-active
/// account running on a long-lived token refuses with the long-lived line —
/// that account's store cannot hold the login — never the generic
/// unsaved-login text, and changes nothing.
#[test]
fn a_headless_overwrite_onto_the_active_long_lived_account_refuses_with_the_long_lived_line() {
    fn no_network(
        _rt: &str,
        _scopes: Option<&str>,
    ) -> std::result::Result<crate::oauth::TokenResponse, crate::oauth::RefreshError> {
        Err(crate::oauth::RefreshError::Transient(
            crate::oauth::TokenFailure::Transport,
        ))
    }
    let _home = HomeSandbox::new();
    let (a, _) = seed_two_captured();
    crate::testutil::write_long_lived_sidecar(&a);
    relogin_live("a-new");
    assert!(
        crate::claude::live_diverged_and_unsaved(&a).expect("classify"),
        "fixture: a's live re-login is unsaved"
    );
    let stale = crate::profile::load_config().expect("stale read");
    let (_, result) = through_handle(stale, |h| {
        switch_profile_noninteractive(
            h,
            &a,
            Some(crate::profile::DivergenceChoice::Overwrite),
            no_network,
            None,
        )
    });
    let err = result.expect_err("refused");
    assert_eq!(
        err.deep_refusal(),
        Some(
            "'a' runs on a long-lived token and cannot hold this login; save it as another \
             account first: `clauth capture <new name>`"
                .to_string()
        ),
        "the long-lived line, not the generic unsaved-login text"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-new"),
        "the re-login stays live"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "nothing switched"
    );
}

/// Another re-login landing while the CLI prompt waits: the answer was about
/// the login the prompt saw, so it saves nothing and the prompt asks again
/// about the login live now.
#[test]
fn another_relogin_during_the_prompt_re_asks_about_the_live_login() {
    let _home = HomeSandbox::new();
    let (_a, _b, c) = three_accounts_a_relogged();
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![
        (Box::new(|| relogin_live("other")), "y\n"),
        (Box::new(|| {}), "n\n"),
    ]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &c, stdin).expect("an abort is no failure");
    }
    let prompt = "clauth: 'a' has a newer login in ~/.claude. save it into 'a' and switch to 'c'? \
                  [Y/n] ";
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        format!("{prompt}{prompt}clauth: aborted, no changes made\n")
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-other"),
        "the other re-login stays live, unsaved"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("a")),
        "nothing switched"
    );
}

/// `clauth a` over a's unsaved login, answered yes after a peer saved that
/// login into `a` first: this run switched and saved nothing, so it prints
/// neither.
#[test]
fn a_save_a_peer_made_first_claims_no_switch() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    relogin_live("a-new");
    let stale = crate::profile::load_config().expect("stale read");
    let peer = a.clone();
    let stdin = ScriptedStdin::new(vec![(
        Box::new(move || {
            through_handle(crate::profile::load_config().expect("peer read"), |h| {
                switch_profile_reconciled(h, &peer, Some(&peer)).expect("peer save")
            });
        }),
        "y\n",
    )]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("no failure");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: 'a' has a newer login in ~/.claude. save it into 'a'? [Y/n] "
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("refresh-a-new"),
        "the peer saved a's re-login"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot links a's store"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// `src` saved, and `n` created by a peer with an api key after the caller's
/// read: the caller's copy has never seen `n`.
fn a_peer_took_the_name_n() -> AppConfig {
    let mut config = empty_config();
    create_blank_profile(
        &mut config,
        "src".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("a source to duplicate");
    let stale = crate::profile::load_config().expect("stale read");
    create_blank_profile(
        &mut crate::profile::load_config().expect("peer read"),
        "n".to_string(),
        None,
        Some("sk-peer".to_string()),
        Default::default(),
        None,
    )
    .expect("the peer's create");
    stale
}

/// The peer's `n` as it created it: its key, no login, on the roster once.
fn assert_the_peers_n_stands() {
    let n = crate::profile::load_profile(&ProfileName::from("n")).expect("n");
    assert_eq!(
        n.api_key.as_deref(),
        Some("sk-peer"),
        "the peer's key stands"
    );
    assert!(n.credentials.is_none(), "n holds no login");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .profiles
            .iter()
            .filter(|name| name.as_str() == "n")
            .count(),
        1,
        "the roster names n once"
    );
}

/// A duplicate onto a name a peer took after the caller checked it refuses
/// under its hold, never overwriting the peer's account.
#[test]
fn a_duplicate_onto_a_name_a_peer_took_refuses() {
    let _home = HomeSandbox::new();
    let mut stale = a_peer_took_the_name_n();
    let err = duplicate_profile(&mut stale, &ProfileName::from("src"), "n".to_string())
        .expect_err("the taken name refuses");
    assert_eq!(err.to_string(), "a profile named 'n' already exists");
    assert_the_peers_n_stands();
}

/// A login create onto a name a peer took after the caller checked it
/// refuses under its hold, never overwriting the peer's account.
#[test]
fn a_login_create_onto_a_name_a_peer_took_refuses() {
    let _home = HomeSandbox::new();
    let mut stale = a_peer_took_the_name_n();
    let err = create_profile_from_login(
        &mut stale,
        "n".to_string(),
        Default::default(),
        None,
        oauth_pair("minted"),
        None,
        None,
    )
    .expect_err("the taken name refuses");
    assert_eq!(err.to_string(), "a profile named 'n' already exists");
    assert_the_peers_n_stands();
}

/// A capture or login create of a login another account already stores
/// refuses with the sentence every surface shows, before it writes anything:
/// a leftover usage cache under the new name, which the create's forget would
/// drop, keeps its bytes.
#[test]
fn a_create_of_a_login_another_account_stores_refuses() {
    type Create = fn(&mut AppConfig) -> Result<()>;
    let creates: [(&str, Create); 2] = [
        ("capture", |config| {
            capture_into_profile(
                config,
                "dup".to_string(),
                Default::default(),
                None,
                login_snapshot("a", None),
            )
        }),
        ("login", |config| {
            let mut login = oauth_pair("dup");
            if let Some(oauth) = login.claude_ai_oauth.as_mut() {
                oauth.refresh_token = Some("a".to_string());
            }
            create_profile_from_login(
                config,
                "dup".to_string(),
                Default::default(),
                None,
                login,
                None,
                None,
            )
        }),
    ];
    for (label, create) in creates {
        let _home = HomeSandbox::new();
        let (_a, _b) = seed_two_captured();
        let dir = crate::profile::profile_dir(&ProfileName::from("dup")).expect("dir");
        std::fs::create_dir_all(&dir).expect("leftover dir");
        let cache = dir.join(crate::profile_cache::USAGE_CACHE_FILE);
        std::fs::write(&cache, b"{}").expect("leftover cache");
        let mut config = crate::profile::load_config().expect("read");
        let err = create(&mut config).expect_err(label);
        assert_eq!(
            err.to_string(),
            "this login is already saved in 'a'",
            "{label}"
        );
        let left: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(
            left,
            vec![std::ffi::OsString::from(
                crate::profile_cache::USAGE_CACHE_FILE
            )],
            "{label}: nothing was written for dup"
        );
        assert_eq!(
            std::fs::read(&cache).ok(),
            Some(b"{}".to_vec()),
            "{label}: the cache"
        );
        assert_eq!(
            store_refresh("a").as_deref(),
            Some("a"),
            "{label}: a's chain"
        );
        assert_eq!(
            store_refresh("b").as_deref(),
            Some("b"),
            "{label}: b's chain"
        );
        assert!(
            config.find(&ProfileName::from("dup")).is_none(),
            "{label}: memory never gains it"
        );
    }
}

/// `a` (active), `b` and `c` captured with their own chains, and the live
/// slot a regular file holding b's saved login byte for byte: a login another
/// account already stores, live while `a` is active.
fn a_active_with_bs_saved_login_live() {
    let mut seeded = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    // Each its own access token too, so no login matches another account's
    // on the access token alone.
    for name in ["a", "b", "c"] {
        let mut snapshot = login_snapshot(name, None);
        if let Some(oauth) = snapshot
            .credentials
            .as_mut()
            .and_then(|c| c.claude_ai_oauth.as_mut())
        {
            oauth.access_token = format!("acc-{name}");
        }
        capture_into_profile(
            &mut seeded,
            name.to_string(),
            Default::default(),
            None,
            snapshot,
        )
        .expect("seed capture");
    }
    let b = ProfileName::from("b");
    let b_store = crate::profile::profile_dir(&b)
        .expect("dir")
        .join("credentials.json");
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(&live, std::fs::read(b_store).expect("b's store")).expect("b's login live");
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("b"),
        "fixture: the live login is b's saved chain, in a regular file"
    );
}

/// Seed `~/.claude.json` with a stale `oauthAccount` beside an unrelated key,
/// the shape a switch's identity strip removes (issue #17).
fn seed_home_oauth_account() {
    let path = crate::profile::home_dir()
        .expect("home")
        .join(".claude.json");
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&serde_json::json!({
            "oauthAccount": {"emailAddress": "stale@x"},
            "numStartups": 3,
        }))
        .expect("serialize"),
    )
    .expect("write .claude.json");
}

/// The `oauthAccount` key `~/.claude.json` holds, when the stale identity block
/// is still present.
fn home_oauth_account() -> Option<serde_json::Value> {
    let path = crate::profile::home_dir()
        .expect("home")
        .join(".claude.json");
    let parsed: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    parsed.get("oauthAccount").cloned()
}

/// A switch that captured nothing: every store holds its own chain, the live
/// slot links `target`'s store and disk names it active.
fn assert_switched_capturing_nothing(target: &str) {
    for name in ["a", "b", "c"] {
        assert_eq!(
            store_refresh(name).as_deref(),
            Some(name),
            "{name} keeps its own chain"
        );
    }
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&ProfileName::from(target))
            .expect("dir")
            .join("credentials.json"),
        "the live slot links {target}"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from(target)),
        "{target} is active"
    );
}

/// The primitive switch (daemon, fallback, TUI) over a live login another
/// account stores: the login is saved, so the switch lands and captures it
/// nowhere.
#[test]
fn a_switch_over_a_login_another_account_stores_lands_capturing_nothing() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let mut config = crate::profile::load_config().expect("read");
    assert!(
        switch_profile_locked(&mut config, &ProfileName::from("c")).expect("the switch"),
        "the switch lands"
    );
    assert_switched_capturing_nothing("c");
}

/// An `Overwrite` answer (or default) about a's live login, acting once that
/// login turns out saved in `b`: the switch lands and captures nothing.
#[test]
fn a_reconciled_switch_over_a_login_another_account_stores_captures_nothing() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let a = ProfileName::from("a");
    let (_, outcome) = through_handle(crate::profile::load_config().expect("read"), |h| {
        switch_profile_reconciled(h, &ProfileName::from("c"), Some(&a)).expect("the switch")
    });
    assert_eq!(outcome, Reconciled::Switched);
    assert_switched_capturing_nothing("c");
}

/// The CLI over a live login another account stores asks nothing and
/// switches.
#[test]
fn the_cli_switch_over_a_login_another_account_stores_asks_nothing() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &ProfileName::from("c"), stdin).expect("the switch");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: switched to 'c'\n"
    );
    assert_switched_capturing_nothing("c");
}

/// An active account with no login of its own (an api-key profile) and
/// another account's saved login live: that login is no first login to
/// adopt, so the switch lands and the api-key account stores nothing.
#[test]
fn a_switch_off_an_account_without_a_login_never_adopts_a_saved_one() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    create_blank_profile(
        &mut crate::profile::load_config().expect("read"),
        "keyed".to_string(),
        Some("https://api.example.test".to_string()),
        Some("sk-keyed".to_string()),
        Default::default(),
        None,
    )
    .expect("the api-key account");
    crate::profile::update_app_state(|s, held| s.set_active(Some("keyed".into()), held))
        .expect("keyed active");
    let mut config = crate::profile::load_config().expect("read");
    assert!(
        switch_profile_locked(&mut config, &ProfileName::from("c")).expect("the switch"),
        "the switch lands"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("keyed"))
            .expect("dir")
            .join("credentials.json")
            .exists(),
        "the api-key account stores no login"
    );
    assert_switched_capturing_nothing("c");
}

/// A re-login landing during the AUTH-1 gate's refresh, after the CLI prompt
/// was answered: the reconcile re-checks the live login in the hold that
/// captures, so it captures nothing and refuses on the new unsaved login.
#[test]
fn a_relogin_during_the_gates_refresh_is_never_captured_on_the_prompts_answer() {
    let home = HomeSandbox::new();
    let (_a, _b, c) = three_accounts_a_relogged();
    let expiring = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-c".to_string(),
            refresh_token: Some("c".to_string()),
            expires_at: Some(1),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    crate::lock::with_state_lock(|held| {
        crate::profile::write_profile_credentials(&c, Some(&expiring), held)
    })
    .expect("c expiring");
    let (base, _server) = crate::testutil::serve_endpoints(1, |_, _| {
        relogin_live("other");
        (
            200,
            r#"{"access_token":"at-c-new","refresh_token":"c-new","expires_in":28800}"#.to_string(),
        )
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| {}), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &c, stdin).expect_err("the new login refuses")
    };
    assert_eq!(
        err.to_string(),
        "'a' has a login clauth hasn't saved, resolve the divergence in the `clauth` TUI"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-other"),
        "the new re-login stays live, unsaved"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("a")),
        "nothing switched"
    );
}

/// An answer to save a's own re-login into `a`, acting after another re-login
/// replaced it: the reconcile saves nothing and refuses on the new login.
#[test]
fn a_relogin_on_the_active_account_during_the_wait_is_never_saved() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    relogin_live("a-new");
    let seen = crate::claude::live_creds_fingerprint();
    relogin_live("a-newer");
    let (_, result) = through_handle(crate::profile::load_config().expect("read"), |h| {
        switch_profile_reconciled_for(h, &a, Some(&a), AnsweredLogin::Seen(seen))
    });
    let err = result.expect_err("the newer login refuses");
    assert_eq!(
        err.to_string(),
        "'a' has a login clauth hasn't saved, resolve the divergence in the `clauth` TUI"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("refresh-a-newer"),
        "the newer re-login stays live, unsaved"
    );
}

/// The store write's refusal reaching a headless switch is the closed-set
/// sentence the API reflects, not its 500 literal.
#[test]
fn a_store_write_refusal_reflects_as_its_sentence() {
    let err = SwitchError::Failed(
        anyhow::Error::new(crate::profile::ChainHeldElsewhere {
            owner: ProfileName::from("b"),
        })
        .context("failed to persist rotated tokens"),
    );
    assert_eq!(
        err.deep_refusal().as_deref(),
        Some("this login is already saved in 'b'")
    );
}

/// `clauth <active>` with nothing diverged switches nothing, so it prints
/// nothing.
#[test]
fn a_switch_onto_the_active_account_with_nothing_to_save_prints_nothing() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("no failure");
    }
    assert_eq!(String::from_utf8(out.snapshot()).expect("utf8"), "");
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot still links a"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// `clauth a` while `a` is active and the live login is one the user saved
/// into another account (`claude /login`, then `clauth capture d`): that login
/// stays in `d`, `a`'s own login is relinked, and the CLI says it switched.
#[test]
fn the_cli_onto_the_active_account_over_a_login_another_account_stores_relinks_its_own() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    relogin_live("x15");
    let mut capturing = crate::profile::load_config().expect("read");
    assert!(
        !capture_current_login(&mut capturing, "d", false).expect("the capture"),
        "d is captured beside the active a"
    );
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the switch");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: switched to 'a'\n"
    );
    for (name, chain) in [("a", "a"), ("b", "b"), ("d", "refresh-x15")] {
        assert_eq!(
            store_refresh(name).as_deref(),
            Some(chain),
            "{name}'s store keeps its chain"
        );
    }
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot links a"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// `clauth a` answered `y` to saving a's re-login into `a` while a peer
/// captured that login into `d`: the answer saves nothing twice, the login
/// stays in `d`, `a`'s own login is relinked, and the CLI says it switched.
#[test]
fn the_cli_save_answer_after_a_peer_saved_the_login_elsewhere_relinks_the_active_account() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    relogin_live("x15");
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(
        Box::new(|| {
            let mut peer = crate::profile::load_config().expect("peer read");
            capture_current_login(&mut peer, "d", false).expect("the peer's capture");
        }),
        "y\n",
    )]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the switch");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: 'a' has a newer login in ~/.claude. save it into 'a'? [Y/n] \
         clauth: switched to 'a'\n"
    );
    for (name, chain) in [("a", "a"), ("b", "b"), ("d", "refresh-x15")] {
        assert_eq!(
            store_refresh(name).as_deref(),
            Some(chain),
            "{name}'s store keeps its chain"
        );
    }
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot links a"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// The primitive switch (daemon, fallback, TUI) onto the active account
/// while the live login is another account's saved one relinks the active
/// account's own login and says the live slot moved.
#[test]
fn a_switch_onto_the_active_account_over_a_login_another_account_stores_relinks_it() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let mut config = crate::profile::load_config().expect("read");
    assert!(
        switch_profile_locked(&mut config, &ProfileName::from("a")).expect("the switch"),
        "the live slot moved"
    );
    assert_switched_capturing_nothing("a");
}

/// A reconcile answered about the active account's own login, acting once
/// that login turns out saved in another account: nothing is captured and
/// the active account's own login is relinked.
#[test]
fn a_reconciled_switch_onto_the_active_account_over_a_saved_login_relinks_it() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let a = ProfileName::from("a");
    let (_, outcome) = through_handle(crate::profile::load_config().expect("read"), |h| {
        switch_profile_reconciled(h, &a, Some(&a)).expect("the switch")
    });
    assert_eq!(outcome, Reconciled::Relinked);
    assert_switched_capturing_nothing("a");
}

/// The plain arm's strip: `switch_profile` onto the active account over another
/// account's saved login relinks, so the stale cached identity is dropped from
/// `~/.claude.json`.
#[test]
fn the_plain_relink_strips_the_cached_identity() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    seed_home_oauth_account();
    let a = ProfileName::from("a");
    through_handle(crate::profile::load_config().expect("read"), |h| {
        assert!(switch_profile(h, &a).expect("the switch"));
    });
    assert!(
        home_oauth_account().is_none(),
        "the stale identity block must be gone"
    );
    assert_switched_capturing_nothing("a");
}

/// The reconcile arm's strip: a reconcile that relinks over another account's
/// saved login drops the stale cached identity from `~/.claude.json`.
#[test]
fn a_reconciled_relink_strips_the_cached_identity() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    seed_home_oauth_account();
    let a = ProfileName::from("a");
    let (_, outcome) = through_handle(crate::profile::load_config().expect("read"), |h| {
        switch_profile_reconciled(h, &a, Some(&a)).expect("the switch")
    });
    assert_eq!(outcome, Reconciled::Relinked);
    assert!(
        home_oauth_account().is_none(),
        "the stale identity block must be gone"
    );
    assert_switched_capturing_nothing("a");
}

/// A discard onto the active account while the live login is another
/// account's saved one drops nothing and relinks the active account's own.
#[test]
fn a_discard_onto_the_active_account_over_a_saved_login_relinks_it() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let a = ProfileName::from("a");
    through_handle(crate::profile::load_config().expect("read"), |h| {
        switch_profile_discard(h, &a, Some(&a)).expect("the discard")
    });
    assert_switched_capturing_nothing("a");
}

/// E15q: `clauth a` while `a` is active AND flagged `auth_broken`, and the live
/// slot serves another account's saved login: the switch would relink `a`'s own
/// (dead) login, so the AUTH-1 gate runs and refuses, leaving the live slot and
/// every store unchanged.
#[test]
fn the_cli_refuses_a_flagged_active_account_over_another_accounts_saved_login() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let a = ProfileName::from("a");
    // `a`'s own login is dead: no refresh token, long expired, and flagged.
    let dead = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-a".to_string(),
            refresh_token: None,
            expires_at: Some(1),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        serde_json::to_vec(&dead).expect("serialize"),
    )
    .expect("write a's dead store");
    let a_store_bytes = std::fs::read(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read a's store bytes");
    crate::profile::set_auth_broken_persisted(&a, true).expect("flag a");

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect_err("a flagged target must refuse")
    };
    assert_eq!(err.to_string(), crate::format::login_expired(&a).line());
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "",
        "nothing is printed before the refusal"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("b"),
        "the live slot still serves b's saved login, unrelinked"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == a_store_bytes,
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile, Some(a), "a stays active");
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
}

/// A live stage a failed persist left beside the active account's store lands
/// before the relink a switch onto the active account over another account's
/// saved login performs: the gate now runs for that relink, so the store holds
/// the staged pair and the stage is gone.
#[test]
fn the_cli_lands_a_live_stage_before_relinking_over_another_accounts_saved_login() {
    let _home = HomeSandbox::new();
    a_active_with_bs_saved_login_live();
    let a = ProfileName::from("a");
    let dir = crate::profile::profile_dir(&a).expect("dir");
    std::fs::write(
        dir.join("credentials.json.staged"),
        serde_json::json!({
            "base": crate::codex_auth::token_fingerprint("a"),
            "base_access": "acc-a",
            "creds": {"claudeAiOauth": {"accessToken": "at-mid", "refreshToken": "rt-mid",
                     "expiresAt": 4102444800000i64, "subscriptionType": "max"}},
        })
        .to_string(),
    )
    .expect("write the stage");

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the switch");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: switched to 'a'\n"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("rt-mid"),
        "the relinked store holds the staged pair"
    );
    assert!(
        !dir.join("credentials.json.staged").exists(),
        "the stage is gone"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot links a"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(a),
        "a stays active"
    );
}

/// `clauth a` while `a` is active AND flagged, but the live slot serves `a`'s
/// own login: the exemption is kept, so nothing is gated, printed or changed.
#[test]
fn the_cli_keeps_the_exemption_when_a_flagged_active_accounts_own_login_is_live() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    crate::profile::set_auth_broken_persisted(&a, true).expect("flag a");
    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the switch");
    }
    assert_eq!(String::from_utf8(out.snapshot()).expect("utf8"), "");
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot still links a"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        Some("a"),
        "a keeps its own chain"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile, Some(a), "a stays active");
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
}

/// `a` active and flagged with a DEAD stored login (no refresh token) live, `b`
/// beside it, and `c` holding its own login: a switch onto `a` skips the AUTH-1
/// gate unless a peer write between the decision and the hold changes what the
/// hold reads, and the gate then refuses the dead flagged target offline.
fn flagged_dead_a_with_own_login_live() -> (ProfileName, ProfileName) {
    let (a, b) = seed_two_captured();
    let dead = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-a".to_string(),
            refresh_token: None,
            expires_at: Some(1),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        serde_json::to_vec(&dead).expect("serialize"),
    )
    .expect("write a's dead store");
    crate::profile::set_auth_broken_persisted(&a, true).expect("flag a");
    let mut c = Profile::new("c".to_string(), None, None);
    c.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-c".to_string(),
            refresh_token: Some("c".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&c).expect("save c's store");
    let mut state = crate::profile::load_app_state().expect("state");
    if !state.profiles.iter().any(|n| n.as_str() == "c") {
        state.profiles.push(ProfileName::from("c"));
        crate::profile::save_app_state(&state).expect("persist state");
    }
    (a, b)
}

/// A peer relinking the live slot onto `c`'s login: the live login is now one
/// another account stores, the write a CLI switch's gate-decision/hold race
/// plants.
fn peer_relinks_live_to_c() {
    crate::claude::force_link_profile_credentials(&ProfileName::from("c"))
        .expect("relink live onto c's login");
}

/// A peer saving the live login elsewhere after the CLI's gate decision must
/// refuse the flagged active account through the gate: the hold re-reads the
/// predicate and sends the switch back for the gate it skipped.
#[test]
fn the_cli_gates_a_flagged_active_switch_after_a_peer_saves_the_live_login_elsewhere() {
    let _home = HomeSandbox::new();
    let (a, _b) = flagged_dead_a_with_own_login_live();
    let a_store_bytes = std::fs::read(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read a's store bytes");
    crate::testutil::switch_race_seam::plant(peer_relinks_live_to_c);

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect_err("a flagged active must refuse")
    };
    assert_eq!(err.to_string(), crate::format::login_expired(&a).line());
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "",
        "nothing is printed before the refusal"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&ProfileName::from("c"))
            .expect("dir")
            .join("credentials.json"),
        "the live slot still links the peer's relink target"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == a_store_bytes,
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile, Some(a), "a stays active");
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

/// A peer switching away from the target after the CLI's gate decision must
/// refuse the flagged target through the gate: the hold re-reads the predicate
/// and finds the target no longer active on disk.
#[test]
fn the_cli_gates_a_flagged_target_switch_after_a_peer_switches_away() {
    let _home = HomeSandbox::new();
    let (a, b) = flagged_dead_a_with_own_login_live();
    // The peer's full switch re-serializes `a`'s store (the snapshot it
    // captures), so the byte baseline is read AFTER the peer write, inside the
    // seam, not before it.
    let post_peer_bytes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let capture = post_peer_bytes.clone();
    let peer_target = b.clone();
    let a_for_capture = a.clone();
    crate::testutil::switch_race_seam::plant(move || {
        peer_switches_to(&peer_target);
        *capture.borrow_mut() = std::fs::read(
            crate::profile::profile_dir(&a_for_capture)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store after the peer switch");
    });

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect_err("a flagged target must refuse")
    };
    assert_eq!(err.to_string(), crate::format::login_expired(&a).line());
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "",
        "nothing is printed before the refusal"
    );
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&b)
            .expect("dir")
            .join("credentials.json"),
        "the live slot still links the peer's switch target"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == *post_peer_bytes.borrow(),
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(
        state.active_profile,
        Some(b),
        "the peer's switch stays active"
    );
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

/// An unsaved live login (`x`) for the CLI answered-prompt probes: a login no
/// store holds until a peer saves it elsewhere.
fn cli_unsaved_live() -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-x".to_string(),
            refresh_token: Some("x".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// A peer saving the unsaved live login into `c`'s store: the live login is
/// now one another account stores, the write a CLI switch's answered-prompt
/// gate-decision/hold race plants.
fn peer_saves_the_unsaved_live_into_c() {
    let mut c = crate::profile::load_profile(&ProfileName::from("c")).expect("load c");
    c.credentials = Some(cli_unsaved_live());
    crate::profile::save_profile(&c).expect("save c");
}

/// A peer moving the on-disk active marker to `b`: the other write a CLI
/// switch's answered-prompt gate-decision/hold race plants.
fn peer_moves_disk_active_to_b() {
    let mut st = crate::profile::load_app_state().expect("peer state");
    st.active_profile = Some(ProfileName::from("b"));
    crate::profile::save_app_state(&st).expect("peer persist");
}

/// A peer saving the live login elsewhere AFTER the CLI's answered prompt must
/// refuse the flagged active account through the gate: the reconcile's
/// already-active arm re-reads the predicate under the hold and the retry runs
/// the gate it skipped.
#[test]
fn the_cli_gates_a_flagged_active_switch_after_an_answered_prompt_and_a_peer_saves_the_live_login_elsewhere()
 {
    let _home = HomeSandbox::new();
    let (a, _b) = flagged_dead_a_with_own_login_live();
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(&live, serde_json::to_vec(&cli_unsaved_live()).expect("ser"))
        .expect("write live");
    let a_store_bytes = std::fs::read(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read a's store bytes");
    crate::testutil::switch_race_seam::plant(peer_saves_the_unsaved_live_into_c);

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| {}), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect_err("a flagged active must refuse")
    };
    assert_eq!(err.to_string(), crate::format::login_expired(&a).line());
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: 'a' has a newer login in ~/.claude. save it into 'a'? [Y/n] ",
        "the prompt asked before the refusal"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("x"),
        "the live slot still serves the peer's save target, unrelinked"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == a_store_bytes,
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("x"),
        "c keeps the peer's saved login"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile, Some(a), "a stays active");
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

/// A peer switching away from the target AFTER the CLI's answered prompt must
/// refuse the flagged active account through the gate: the hold finds the
/// target no longer active on disk and the retry runs the gate it skipped.
#[test]
fn the_cli_gates_a_flagged_active_switch_after_an_answered_prompt_and_a_peer_switches_away() {
    let _home = HomeSandbox::new();
    let (a, b) = flagged_dead_a_with_own_login_live();
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink");
    std::fs::write(&live, serde_json::to_vec(&cli_unsaved_live()).expect("ser"))
        .expect("write live");
    let a_store_bytes = std::fs::read(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read a's store bytes");
    crate::testutil::switch_race_seam::plant(peer_moves_disk_active_to_b);

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| {}), "y\n")]);
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect_err("a flagged active must refuse")
    };
    assert_eq!(err.to_string(), crate::format::login_expired(&a).line());
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "clauth: 'a' has a newer login in ~/.claude. save it into 'a'? [Y/n] ",
        "the prompt asked before the refusal"
    );
    assert_eq!(
        live_regular_refresh().as_deref(),
        Some("x"),
        "the live slot still serves the unsaved login, unrelinked"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == a_store_bytes,
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(
        state.active_profile,
        Some(b),
        "the peer's switch stays active"
    );
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

/// With no peer write the CLI exemption holds: the live slot serving the active
/// account's own login still skips the gate, so nothing is gated or changed.
#[test]
fn the_cli_keeps_the_exemption_with_no_peer_write() {
    let _home = HomeSandbox::new();
    let (a, _b) = flagged_dead_a_with_own_login_live();
    let a_store_bytes = std::fs::read(
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read a's store bytes");

    let stale = crate::profile::load_config().expect("stale read");
    let stdin = ScriptedStdin::new(vec![(Box::new(|| panic!("nothing is asked")), "y\n")]);
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        switch_profile_cli(stale, &a, stdin).expect("the exemption switch");
    }
    assert_eq!(String::from_utf8(out.snapshot()).expect("utf8"), "");
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("linked"),
        crate::profile::profile_dir(&a)
            .expect("dir")
            .join("credentials.json"),
        "the live slot still links a"
    );
    assert_eq!(
        store_refresh("a").as_deref(),
        None,
        "a's dead store is untouched"
    );
    assert!(
        std::fs::read(
            crate::profile::profile_dir(&a)
                .expect("dir")
                .join("credentials.json"),
        )
        .expect("read a's store bytes")
            == a_store_bytes,
        "a's dead store bytes are untouched"
    );
    assert_eq!(
        store_refresh("b").as_deref(),
        Some("b"),
        "b keeps its own chain"
    );
    assert_eq!(
        store_refresh("c").as_deref(),
        Some("c"),
        "c keeps its own chain"
    );
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile, Some(a), "a stays active");
    assert!(
        state.auth_broken.iter().any(|n| n.as_str() == "a"),
        "a stays flagged"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

// ── the shared rolling-token arm ────────────────────────────────────────────

/// The shared arm action rolls the flag back on a failed arm WITHOUT
/// rewinding a concurrent edit to another `config.toml` key made between the
/// flag write and the failure: the rollback re-reads the profile fresh, so
/// the peer's edit survives it.
#[test]
fn a_failed_arm_rolls_the_flag_back_without_rewinding_a_mid_arm_edit() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("roll-midarm");
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-expiring".to_string(),
            refresh_token: Some("rt-expiring".to_string()),
            // Within the gate's refresh grace, so the arm calls the refresher
            // instead of stamping from the stored chain.
            expires_at: Some(crate::usage::now_ms() as i64 + 60_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    let state = AppState {
        profiles: vec![profile.name.clone()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");

    let edited = name.clone();
    let pre = precheck_rolling_token(&name).expect("the pre-arm passes");
    let failure = arm_rolling_token(pre, move |_rt: &str, _scopes: Option<&str>| {
        // A peer's edit landing between the flag write and the arm's failure:
        // the refresher edits another config key through the same fresh-disk
        // writer the rollback uses, then fails the refresh.
        crate::profile::update_profile_config(&edited, |p| {
            p.models.default = Some("claude-sonnet-4-5".to_string());
            Ok(())
        })
        .expect("the mid-arm edit lands");
        Err(crate::oauth::RefreshError::Transient(
            crate::oauth::TokenFailure::Transport,
        ))
    })
    .expect_err("the failed refresh fails the arm");

    assert!(
        matches!(failure.refusal, RollingArmRefusal::Transient(_)),
        "{:?}",
        failure.refusal
    );
    let after = crate::profile::load_profile(&name).expect("reload");
    assert!(!after.rolling_token, "the failed arm rolls the flag back");
    assert_eq!(
        after.models.default.as_deref(),
        Some("claude-sonnet-4-5"),
        "the mid-arm edit survives the rollback"
    );
}

/// A pre-armed profile keeps its flag on a failed arm: the rollback restores
/// the PRIOR value, never a hardcoded off. The unrecorded grant refuses the
/// stamp without touching the network, so the panic refresher proves the
/// refresh never ran.
#[test]
fn a_pre_armed_profile_keeps_its_flag_on_a_failed_arm() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("roll-prearmed");
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-unrecorded".to_string(),
            refresh_token: Some("rt-unrecorded".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    let state = AppState {
        profiles: vec![profile.name.clone()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");

    let pre = precheck_rolling_token(&name).expect("the pre-arm passes");
    let failure = arm_rolling_token(pre, |_rt: &str, _scopes: Option<&str>| {
        panic!("an unrecorded grant refuses before any refresh")
    })
    .expect_err("the unrecorded grant refuses the arm");
    assert!(
        matches!(failure.refusal, RollingArmRefusal::Transient(_)),
        "{:?}",
        failure.refusal
    );
    let after = crate::profile::load_profile(&name).expect("reload");
    assert!(
        after.rolling_token,
        "a flag that was already on is left on — the rollback restores the PRIOR value"
    );
}

/// An account that left the roster between the pre-arm read and the flag
/// write refuses the arm as a typed refusal: the write silently wrote
/// nothing, so the arm must not run for it (and report a success nothing
/// will re-stamp).
#[test]
fn an_account_that_left_the_roster_refuses_the_arm_typed() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("roll-gone");
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-gone".to_string(),
            refresh_token: Some("rt-gone".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    let state = AppState {
        profiles: vec![profile.name.clone()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");

    let pre = precheck_rolling_token(&name).expect("the pre-arm passes on the roster");
    // The account leaves the roster after the pre-arm read, before the flag
    // write.
    crate::profile::save_app_state(&AppState {
        profiles: vec![],
        ..AppState::default()
    })
    .expect("the account leaves the roster");

    let failure = arm_rolling_token(pre, |_rt: &str, _scopes: Option<&str>| {
        panic!("the arm must not run for an account that left the roster")
    })
    .expect_err("the flag write refused");
    assert!(
        matches!(failure.refusal, RollingArmRefusal::GoneFromRoster),
        "{:?}",
        failure.refusal
    );
    assert_eq!(
        failure.refusal.sentence(&name),
        "profile 'roll-gone' not found",
        "the off-roster sentence is the CLI's own not-found head"
    );
    let after = crate::profile::load_profile(&name).expect("reload");
    assert!(!after.rolling_token, "no flag was ever written");
}

/// The roster a rename acts on is the one read under the flock. A racing rename
/// took `rs-old` after the caller loaded its config, so this one refuses with
/// the CLI's own not-found head instead of reporting a rename that moved nothing.
#[test]
fn a_rename_whose_old_name_left_the_fresh_roster_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("rs-old");
    let new = crate::profile::ProfileName::from("rs-new");
    let mut stale = AppConfig {
        state: AppState {
            profiles: vec!["rs-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("rs-old".to_string(), None, None)],
    };
    let on_disk = AppState {
        profiles: vec!["rs-taken".into()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&on_disk).expect("persist state");

    let err = rename_profile(&mut stale, &old, &new, &rotation_guard("rs-old"))
        .expect_err("the fresh roster no longer holds the old name");

    assert_eq!(err.to_string(), "profile 'rs-old' not found");
    let after = crate::profile::load_app_state().expect("reload state");
    assert_eq!(
        after.profiles,
        vec![crate::profile::ProfileName::from("rs-taken")]
    );
}

/// A name the fresh roster holds under another case is taken: every resolution
/// site folds, so landing it would leave one of the two unaddressable. The
/// caller's own check ran on a config loaded before the racing rename landed.
#[test]
fn a_rename_onto_a_name_the_fresh_roster_holds_by_case_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("rc-old");
    let new = crate::profile::ProfileName::from("rc-new");
    crate::testutil::register_names(&["rc-old"]);
    save_profile(&Profile::new("rc-old".to_string(), None, None)).expect("save profile");
    let mut stale = AppConfig {
        state: AppState {
            profiles: vec!["rc-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("rc-old".to_string(), None, None)],
    };
    let on_disk = AppState {
        profiles: vec!["rc-old".into(), "RC-NEW".into()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&on_disk).expect("persist state");

    let err = rename_profile(&mut stale, &old, &new, &rotation_guard("rc-old"))
        .expect_err("the fresh roster holds the new name under another case");

    assert_eq!(err.to_string(), "a profile named 'rc-new' already exists");
    let after = crate::profile::load_app_state().expect("reload state");
    assert_eq!(
        after.profiles,
        vec![
            crate::profile::ProfileName::from("rc-old"),
            crate::profile::ProfileName::from("RC-NEW"),
        ]
    );
    assert!(
        crate::profile::profile_dir(&old).unwrap().exists(),
        "the old directory stays put"
    );
}

/// A racing rename took the name and moved its directory there: that directory
/// holds a live account, so the loser hears the name is taken and is never told
/// to delete it as an orphan.
#[test]
fn a_rename_onto_a_name_a_racing_rename_took_never_calls_its_directory_an_orphan() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("rw-old");
    let new = crate::profile::ProfileName::from("rw-new");
    crate::testutil::register_names(&["rw-old", "rw-new"]);
    save_profile(&Profile::new("rw-old".to_string(), None, None)).expect("save old");
    save_profile(&Profile::new("rw-new".to_string(), None, None)).expect("save winner");
    let mut stale = AppConfig {
        state: AppState {
            profiles: vec!["rw-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("rw-old".to_string(), None, None)],
    };
    let on_disk = AppState {
        profiles: vec!["rw-old".into(), "rw-new".into()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&on_disk).expect("persist state");

    let err = rename_profile(&mut stale, &old, &new, &rotation_guard("rw-old"))
        .expect_err("the fresh roster holds the new name");

    assert_eq!(err.to_string(), "a profile named 'rw-new' already exists");
    assert!(
        crate::profile::profile_dir(&new).unwrap().exists(),
        "the winner's directory stays put"
    );
}

/// A codex create took the name and wrote its store: that directory holds a
/// single-use login, so the rename hears the name is a codex account and is
/// never told to delete it as an orphan.
#[test]
fn a_rename_onto_a_name_a_racing_codex_create_took_never_calls_its_directory_an_orphan() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("cw-old");
    let new = crate::profile::ProfileName::from("cw-new");
    crate::testutil::register_names(&["cw-old"]);
    save_profile(&Profile::new("cw-old".to_string(), None, None)).expect("save old");
    let mut stale = AppConfig {
        state: AppState {
            profiles: vec!["cw-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("cw-old".to_string(), None, None)],
    };
    let store = crate::profile::profile_dir(&new).unwrap().join("auth.json");
    let written = store.clone();
    crate::gateway_tokens::set_pre_hold_hook(
        "cw-old",
        std::sync::Arc::new(move || {
            crate::testutil::write_codex_roster(&["cw-new"]);
            std::fs::create_dir_all(written.parent().unwrap()).expect("create the codex directory");
            std::fs::write(&written, "{}").expect("write the codex store");
        }),
    );

    let err = rename_profile(&mut stale, &old, &new, &rotation_guard("cw-old"))
        .expect_err("the codex roster holds the new name");

    assert_eq!(
        err.to_string(),
        "'cw-new' is a codex profile. Profile names span both harnesses, so pick another"
    );
    assert!(store.exists(), "the codex store stays put");
    assert!(
        crate::profile::profile_dir(&old).unwrap().exists(),
        "the old directory stays put"
    );
}

/// A codex capture whose roster save failed left the only copy of its
/// single-use login in a directory no account claims: the rename keeps its
/// hands off and never advises deleting it.
#[test]
fn a_rename_onto_a_codex_store_no_account_claims_never_advises_deleting_it() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("cs-old");
    let new = crate::profile::ProfileName::from("cs-new");
    crate::testutil::register_names(&["cs-old"]);
    save_profile(&Profile::new("cs-old".to_string(), None, None)).expect("save old");
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["cs-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("cs-old".to_string(), None, None)],
    };
    let new_dir = crate::profile::profile_dir(&new).unwrap();
    std::fs::create_dir_all(&new_dir).expect("create the store's directory");
    std::fs::write(new_dir.join("auth.json"), "{}").expect("write the store");

    let err = rename_profile(&mut config, &old, &new, &rotation_guard("cs-old"))
        .expect_err("the directory holds a codex login");

    assert_eq!(
        err.to_string(),
        format!(
            "'cs-new' has a directory at {} holding a codex login with no account behind it, \
             keep the directory and pick another name",
            new_dir.display()
        )
    );
    assert!(new_dir.join("auth.json").exists(), "the store stays put");
    assert!(
        crate::profile::profile_dir(&old).unwrap().exists(),
        "the old directory stays put"
    );
}

/// A dangling `auth.json` link still marks a codex store: the name is refused
/// the same way, never read as an empty orphan.
#[cfg(unix)]
#[test]
fn a_rename_onto_a_dangling_codex_store_link_never_advises_deleting_it() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("cl-old");
    let new = crate::profile::ProfileName::from("cl-new");
    crate::testutil::register_names(&["cl-old"]);
    save_profile(&Profile::new("cl-old".to_string(), None, None)).expect("save old");
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["cl-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("cl-old".to_string(), None, None)],
    };
    let new_dir = crate::profile::profile_dir(&new).unwrap();
    std::fs::create_dir_all(&new_dir).expect("create the store's directory");
    std::os::unix::fs::symlink(new_dir.join("gone"), new_dir.join("auth.json"))
        .expect("link the store");

    let err = rename_profile(&mut config, &old, &new, &rotation_guard("cl-old"))
        .expect_err("the directory holds a codex store's link");

    assert_eq!(
        err.to_string(),
        format!(
            "'cl-new' has a directory at {} holding a codex login with no account behind it, \
             keep the directory and pick another name",
            new_dir.display()
        )
    );
}

/// A record whose directory is gone is no half-done rename of a codex store:
/// that path's retry would hand the store to a claude account, whose delete
/// then destroys the only copy of the login.
#[test]
fn a_rename_of_a_record_with_no_directory_never_adopts_a_codex_store() {
    let _home = HomeSandbox::new();
    let old = crate::profile::ProfileName::from("cd-old");
    let new = crate::profile::ProfileName::from("cd-new");
    crate::testutil::register_names(&["cd-old"]);
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["cd-old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("cd-old".to_string(), None, None)],
    };
    assert!(
        !crate::profile::profile_dir(&old).unwrap().exists(),
        "precondition: the record has no directory"
    );
    let new_dir = crate::profile::profile_dir(&new).unwrap();
    std::fs::create_dir_all(&new_dir).expect("create the store's directory");
    std::fs::write(new_dir.join("auth.json"), "{}").expect("write the store");

    let err = rename_profile(&mut config, &old, &new, &rotation_guard("cd-old"))
        .expect_err("the directory holds a codex login");

    assert_eq!(
        err.to_string(),
        format!(
            "'cd-new' has a directory at {} holding a codex login with no account behind it, \
             keep the directory and pick another name",
            new_dir.display()
        )
    );
    assert!(new_dir.join("auth.json").exists(), "the store stays put");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("reload state")
            .profiles
            .iter()
            .map(|n| n.as_str())
            .collect::<Vec<_>>(),
        ["cd-old"],
        "the record keeps its name"
    );
}

// ── model keys across a switch: clauth removes only what it wrote ───────────

/// Every settings key a `[models]` row writes, with whether it rides `env`.
const SWITCHED_MODEL_KEYS: [(&str, bool); 7] = [
    ("model", false),
    ("advisorModel", false),
    ("ANTHROPIC_DEFAULT_OPUS_MODEL", true),
    ("ANTHROPIC_DEFAULT_SONNET_MODEL", true),
    ("ANTHROPIC_DEFAULT_HAIKU_MODEL", true),
    ("ANTHROPIC_DEFAULT_FABLE_MODEL", true),
    ("CLAUDE_CODE_SUBAGENT_MODEL", true),
];

/// Give `name` a row for every model key on disk, each `"{tag}-{key}"`.
fn give_every_model_row(name: &crate::profile::ProfileName, tag: &str) {
    crate::profile::update_profile_config(name, |p| {
        let row = |key: &str| Some(format!("{tag}-{key}"));
        let models = &mut p.models;
        models.default = row("model");
        models.advisor = row("advisorModel");
        models.opus = row("ANTHROPIC_DEFAULT_OPUS_MODEL");
        models.sonnet = row("ANTHROPIC_DEFAULT_SONNET_MODEL");
        models.haiku = row("ANTHROPIC_DEFAULT_HAIKU_MODEL");
        models.fable = row("ANTHROPIC_DEFAULT_FABLE_MODEL");
        models.subagent = row("CLAUDE_CODE_SUBAGENT_MODEL");
        Ok(())
    })
    .expect("edit rows")
    .expect("on roster");
}

/// Each live model key's value, in [`SWITCHED_MODEL_KEYS`] order.
fn live_models() -> Vec<Option<String>> {
    let live = live_settings();
    SWITCHED_MODEL_KEYS
        .iter()
        .map(|&(key, in_env)| {
            let held = if in_env {
                live["env"].get(key)
            } else {
                live.get(key)
            };
            held.and_then(|v| v.as_str()).map(str::to_string)
        })
        .collect()
}

fn models_tagged(tag: &str) -> Vec<Option<String>> {
    SWITCHED_MODEL_KEYS
        .iter()
        .map(|(key, _)| Some(format!("{tag}-{key}")))
        .collect()
}

/// Hand-edit one live model key, as a `/model` pick or an editor would.
fn set_live_model(key: &str, value: &str) {
    let in_env = SWITCHED_MODEL_KEYS
        .iter()
        .any(|&(model_key, in_env)| in_env && model_key == key);
    if in_env {
        set_live_env(key, Some(value));
        return;
    }
    let path = crate::claude::claude_settings_path().expect("settings path");
    let mut live = live_settings();
    live[key] = serde_json::json!(value);
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("ser"))
        .expect("hand-edit live settings");
}

/// Switch onto `rows` from `other` with clauth's apply behind it: the
/// captures leave `rows` active without one.
fn land_on_rows(
    config: &mut AppConfig,
    rows: &crate::profile::ProfileName,
    other: &crate::profile::ProfileName,
) {
    assert!(switch_profile_locked(config, other).expect("switch away"));
    assert!(switch_profile_locked(config, rows).expect("switch onto the rows"));
}

fn set_every_live_model(tag: &str) {
    for (key, _) in SWITCHED_MODEL_KEYS {
        set_live_model(key, &format!("{tag}-{key}"));
    }
}

/// A preset's model ids written by a switch onto `a` leave on the switch to
/// `b`, which has no rows, and come back with the switch to `a`.
#[test]
fn a_presets_model_ids_never_follow_a_switch_onto_an_account_without_rows() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "preset");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    assert_eq!(live_models(), models_tagged("preset"), "control: a's rows");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7], "a's ids leave with a");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_models(), models_tagged("preset"));
}

/// A model the user set (a `/model` pick, a hand edit) under every key
/// survives a switch onto an account without rows, a row still writes over
/// it, and the value the row wrote leaves on the next switch.
#[test]
fn a_model_the_user_set_survives_a_switch_and_a_row_still_overwrites_it() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_every_live_model("mine");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_models(),
        models_tagged("mine"),
        "the user's values stay"
    );
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_models(), models_tagged("a"), "a's rows overwrite them");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7]);
}

/// Clearing a row on the active account removes the value its row wrote and
/// keeps one the user set under another key since.
#[test]
fn clearing_a_row_on_the_active_account_removes_only_what_the_row_wrote() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_live_model("CLAUDE_CODE_SUBAGENT_MODEL", "mine");
    edit_profile_model(&mut config, &a, |m| {
        m.default = None;
        m.subagent = None;
    })
    .expect("clear two rows");
    let live = live_models();
    assert_eq!(live[0], None, "the `default` row's value leaves");
    assert_eq!(
        live[6].as_deref(),
        Some("mine"),
        "the user's subagent stays"
    );
    assert_eq!(
        live[1].as_deref(),
        Some("a-advisorModel"),
        "a set row stays"
    );
}

/// A model key an account's own `[env]` carries is judged by the same rule:
/// its value leaves with the account, a value the user changed it to stays.
#[test]
fn an_env_carried_model_key_leaves_only_while_it_holds_the_accounts_value() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    crate::profile::update_profile_config(&a, |p| {
        p.env.insert(
            "CLAUDE_CODE_SUBAGENT_MODEL".to_string(),
            "a-env".to_string(),
        );
        p.env.insert(
            "ANTHROPIC_DEFAULT_OPUS_MODEL".to_string(),
            "a-env".to_string(),
        );
        Ok(())
    })
    .expect("edit env")
    .expect("on roster");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_live_model("CLAUDE_CODE_SUBAGENT_MODEL", "mine");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let live = live_models();
    assert_eq!(live[2], None, "a's unchanged `[env]` value leaves");
    assert_eq!(live[6].as_deref(), Some("mine"), "the user's change stays");
}

/// The upgrade: a model key the record holds no entry for (no record at all,
/// or one written before it recorded models) is clauth's when the outgoing
/// account's own row is its value, and the user's otherwise.
fn an_unrecorded_model_is_judged_by_the_outgoing_accounts_rows(forget: impl FnOnce()) {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    forget();
    set_live_model("model", "pick");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let mut expected = vec![None; 7];
    expected[0] = Some("pick".to_string());
    assert_eq!(live_models(), expected);
    assert_eq!(
        base_env_record()["models"],
        serde_json::json!({}),
        "the switch records models from now on"
    );
}

#[test]
fn with_no_record_an_upgrade_removes_only_the_outgoing_accounts_rows() {
    an_unrecorded_model_is_judged_by_the_outgoing_accounts_rows(forget_base_env_record);
}

#[test]
fn a_record_without_models_removes_only_the_outgoing_accounts_rows() {
    an_unrecorded_model_is_judged_by_the_outgoing_accounts_rows(|| {
        let mut record = base_env_record();
        record
            .as_object_mut()
            .expect("record object")
            .remove("models")
            .expect("control: models recorded");
        std::fs::write(base_env_path(), record.to_string()).expect("write record");
    });
}

/// After a clauth that predates the model entries switched (the marker moved
/// with no record), a live value equal to any account's own row is clauth's,
/// and one no account writes stays the user's.
#[test]
fn an_older_clauths_switch_leaves_its_model_rows_clauths() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_every_live_model("c");
    set_live_model("advisorModel", "mine");
    old_clauth_switches(&mut config, &c, None);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let mut expected = vec![None; 7];
    expected[1] = Some("mine".to_string());
    assert_eq!(live_models(), expected);
}

/// The upgrade's first removal, its live write failing: the record it
/// pre-wrote already names the outgoing account's values it was removing, so
/// the retry still reads them as clauth's though the record now holds models.
#[test]
fn a_failed_first_removal_after_the_upgrade_still_removes_on_the_retry() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let mut record = base_env_record();
    record
        .as_object_mut()
        .expect("record object")
        .remove("models")
        .expect("control: models recorded");
    std::fs::write(base_env_path(), record.to_string()).expect("write record");
    {
        let _fault = crate::claude::FailLiveSettingsWrite::new(&home);
        switch_profile_locked(&mut config, &b).expect_err("the live write fails");
    }
    assert_eq!(live_models(), models_tagged("a"), "control: nothing landed");
    assert!(
        base_env_record().get("models").is_some(),
        "control: the pre-write recorded models"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("retry"));
    assert_eq!(live_models(), vec![None; 7]);
}

// ── the upgrade judges against the account the marker named before a flow ──

/// Take `models` out of the record, as a clauth that recorded covers but not
/// model keys left it.
fn forget_recorded_models() {
    let mut record = base_env_record();
    record
        .as_object_mut()
        .expect("record object")
        .remove("models")
        .expect("control: models recorded");
    std::fs::write(base_env_path(), record.to_string()).expect("write record");
}

/// What a clauth from before the upgrade leaves for the first live apply that
/// judges the model keys: no record, or one without `models`.
const UPGRADES: [(&str, fn()); 2] = [
    ("no record", forget_base_env_record),
    ("no models", forget_recorded_models),
];

/// `a` active over the live file its rows (`a-*`) wrote, `c` holding rows
/// `c-*`, and the user's `advisorModel` pick equal to `c`'s own row; `forget`
/// then leaves the record as a clauth from before the upgrade did.
fn as_of_the_upgrade_with_a_pick_of_cs(
    forget: fn(),
) -> (
    AppConfig,
    crate::profile::ProfileName,
    crate::profile::ProfileName,
) {
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_live_model("advisorModel", "c-advisorModel");
    forget();
    (config, a, b)
}

/// `a`'s rows, with the user's pick under `advisorModel`.
fn a_rows_and_the_pick() -> Vec<Option<String>> {
    let mut live = models_tagged("a");
    live[1] = Some("c-advisorModel".to_string());
    live
}

/// The user's pick alone.
fn only_the_pick() -> Vec<Option<String>> {
    let mut live = vec![None; 7];
    live[1] = Some("c-advisorModel".to_string());
    live
}

/// A switch-off as the first live apply after the upgrade keeps the departed
/// account's model values, and the next switch onto an account without rows
/// removes them as clauth's. The user's pick stays though it equals another
/// account's own row: only the departed account wrote there.
#[test]
fn a_switch_off_first_after_the_upgrade_leaves_the_departed_rows_to_the_next_switch() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, _a, b) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        assert!(
            switch_off_locked(&mut config)
                .expect("switch off")
                .is_some(),
            "{label}"
        );
        assert_eq!(
            live_models(),
            a_rows_and_the_pick(),
            "{label}: control: a switch-off keeps the rows"
        );
        assert!(
            switch_profile_locked(&mut config, &b).expect("switch to b"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, only_the_pick())));
}

/// A first account's create after that switch-off judges the departed
/// account's rows as clauth's, as the switch would.
#[test]
fn a_first_account_create_after_a_switch_off_first_after_the_upgrade_removes_the_departed_rows() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, ..) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        assert!(
            switch_off_locked(&mut config)
                .expect("switch off")
                .is_some(),
            "{label}"
        );
        capture_into_profile(
            &mut config,
            "d".to_string(),
            ModelSettings::default(),
            None,
            login_snapshot("d", None),
        )
        .expect("create d");
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile
                .as_deref(),
            Some("d"),
            "{label}: control: the create activated d"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, only_the_pick())));
}

/// A first account's create after an older clauth's switch-off: no account
/// was active before the create, so every account's own value is clauth's.
#[test]
fn a_first_account_create_after_an_older_clauths_switch_off_removes_the_departed_rows() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, ..) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        old_clauth_switches_off(&mut config);
        capture_into_profile(
            &mut config,
            "d".to_string(),
            ModelSettings::default(),
            None,
            login_snapshot("d", None),
        )
        .expect("create d");
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, vec![None; 7])));
}

/// Logging the active account out moves the marker with no live apply; the
/// next switch still judges the live file against the logged-out account.
#[test]
fn logging_out_the_active_account_first_after_the_upgrade_leaves_its_rows_to_the_next_switch() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, a, b) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        clear_profile_credentials(&mut config, &a).expect("log a out");
        assert_eq!(
            live_models(),
            a_rows_and_the_pick(),
            "{label}: control: the log out leaves the live file"
        );
        assert!(
            switch_profile_locked(&mut config, &b).expect("switch to b"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, only_the_pick())));
}

/// A `clauth login` that activates an account after that switch-off removes
/// the departed account's rows and keeps the user's pick.
#[test]
fn a_login_that_activates_after_a_switch_off_first_after_the_upgrade_removes_the_departed_rows() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, _a, b) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        assert!(
            switch_off_locked(&mut config)
                .expect("switch off")
                .is_some(),
            "{label}"
        );
        overwrite_captured_profile(
            &mut config,
            &b,
            &crate::testutil::profile_id("b"),
            login_snapshot("b-new", None),
        )
        .expect("log b in");
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile,
            Some(b.clone()),
            "{label}: control: the login activated b"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, only_the_pick())));
}

/// Renaming the active account keeps it the account the live file was
/// written for: a switch-off and a switch after it judge its rows under the
/// new name.
#[test]
fn renaming_the_active_account_first_after_the_upgrade_keeps_its_rows_clauths() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, a, b) = as_of_the_upgrade_with_a_pick_of_cs(forget);
        let renamed = crate::profile::ProfileName::from("a2");
        rename_profile(&mut config, &a, &renamed, &rotation_guard("a")).expect("rename a");
        assert!(
            switch_off_locked(&mut config)
                .expect("switch off")
                .is_some(),
            "{label}"
        );
        assert!(
            switch_profile_locked(&mut config, &b).expect("switch to b"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, only_the_pick())));
}

/// `a` holding every row (`a-*`) over the live file they wrote, with `b`
/// rowless; `forget` then leaves the record as before the upgrade.
fn a_on_its_rows_as_of_the_upgrade(
    forget: fn(),
) -> (
    AppConfig,
    crate::profile::ProfileName,
    crate::profile::ProfileName,
) {
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    forget();
    (config, a, b)
}

type RowEdit = fn(&mut AppConfig, &ProfileName) -> Result<()>;

/// The active account's `[models]` writers that apply live, each clearing
/// `default`; the ones that reach another row also set `advisor` to `a-new`.
const ROW_EDITS: [(&str, bool, RowEdit); 5] = [
    ("edit_profile_model", true, |c, n| {
        edit_profile_model(c, n, |m| {
            m.default = None;
            m.advisor = Some("a-new".into());
        })
    }),
    ("edit_profile_preset", true, |c, n| {
        edit_profile_preset(c, n, |_, m, _| {
            m.default = None;
            m.advisor = Some("a-new".into());
            Ok(())
        })
    }),
    ("apply_rebind_account", true, |c, n| {
        apply_rebind_account(
            c,
            n,
            &[
                crate::presets::RowMove {
                    row: "default",
                    old: Some("a-model".into()),
                    new: None,
                },
                crate::presets::RowMove {
                    row: "advisor",
                    old: Some("a-advisorModel".into()),
                    new: Some("a-new".into()),
                },
            ],
        )
        .map(|applied| assert_eq!(applied, 2, "fixture: both rows moved"))
    }),
    ("set_profile_default_model", false, |c, n| {
        set_profile_default_model(c, n, &crate::testutil::profile_id(n.as_str()), "")
    }),
    ("update_proxy_login", false, |c, n| {
        let proxy = crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct".to_string(),
        };
        update_proxy_login(c, n, &proxy, Some("sk-proxy".to_string()), Some(""))
            .map(|saved| assert_eq!(saved, ProxyRelogin::Saved, "fixture: saved"))
    }),
];

/// An edit that clears a row of the active account, as the first live apply
/// after the upgrade, removes the value that row wrote; a row it sets in the
/// same edit is clauth's and leaves on the next switch onto `b`.
#[test]
fn a_row_cleared_as_the_first_apply_after_the_upgrade_leaves() {
    let mut got = Vec::new();
    let mut expected = Vec::new();
    for (label, sets_advisor, edit) in ROW_EDITS {
        for (upgrade, forget) in UPGRADES {
            let _home = HomeSandbox::new();
            let (mut config, a, b) = a_on_its_rows_as_of_the_upgrade(forget);
            edit(&mut config, &a).unwrap_or_else(|e| panic!("{label}: {e:#}"));
            let edited = live_models();
            assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
            got.push((label, upgrade, edited, live_models()));
            let mut after_edit = models_tagged("a");
            after_edit[0] = None;
            if sets_advisor {
                after_edit[1] = Some("a-new".to_string());
            }
            expected.push((label, upgrade, after_edit, vec![None; 7]));
        }
    }
    assert_eq!(got, expected);
}

/// An `[env]` edit that drops a model key the account's `[env]` carried, as
/// the first live apply after the upgrade, removes its value; a model key the
/// same edit adds is clauth's and leaves on the next switch onto `b`.
#[test]
fn an_env_carried_model_key_dropped_as_the_first_apply_after_the_upgrade_leaves() {
    let got = UPGRADES.map(|(upgrade, forget)| {
        let _home = HomeSandbox::new();
        let (a, b) = seed_two_captured();
        crate::profile::update_profile_config(&a, |p| {
            p.env.insert(
                "CLAUDE_CODE_SUBAGENT_MODEL".to_string(),
                "a-env".to_string(),
            );
            Ok(())
        })
        .expect("edit env")
        .expect("on roster");
        let mut config = crate::profile::load_config().expect("read");
        land_on_rows(&mut config, &a, &b);
        assert_eq!(
            live_models()[6].as_deref(),
            Some("a-env"),
            "{upgrade}: control"
        );
        forget();
        edit_profile_env(&mut config, &a, |env| {
            env.remove("CLAUDE_CODE_SUBAGENT_MODEL");
            env.insert(
                "ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(),
                "a-env-new".to_string(),
            );
        })
        .expect("edit active a");
        let edited = live_models();
        assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
        (upgrade, edited, live_models())
    });
    let mut after_edit = vec![None; 7];
    after_edit[4] = Some("a-env-new".to_string());
    assert_eq!(
        got,
        UPGRADES.map(|(upgrade, _)| (upgrade, after_edit.clone(), vec![None; 7]))
    );
}

/// A switch-off leaves every model key the departing account's `[env]` wrote
/// as it is, the value the user changed one to included; the next switch
/// removes the account's own value and keeps the user's.
#[test]
fn a_switch_off_keeps_an_env_carried_model_key_until_the_next_apply_judges_it() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    crate::profile::update_profile_config(&a, |p| {
        for key in ["CLAUDE_CODE_SUBAGENT_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL"] {
            p.env.insert(key.to_string(), "a-env".to_string());
        }
        Ok(())
    })
    .expect("edit env")
    .expect("on roster");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_live_model("CLAUDE_CODE_SUBAGENT_MODEL", "mine");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    let live = live_models();
    assert_eq!(live[6].as_deref(), Some("mine"), "the user's change stays");
    assert_eq!(live[2].as_deref(), Some("a-env"), "a's own value stays");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let live = live_models();
    assert_eq!(live[2], None, "the next switch removes a's own value");
    assert_eq!(live[6].as_deref(), Some("mine"));
}

/// A log-out freezes the record at the account it left active; renaming that
/// account while none is active leaves the record on it, so the next switch
/// still judges the live file's values as the renamed account's.
#[test]
fn a_frozen_account_renamed_before_the_next_apply_keeps_its_rows_clauths() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (a, b) = seed_two_captured();
        give_every_model_row(&a, "a");
        let mut config = crate::profile::load_config().expect("read");
        land_on_rows(&mut config, &a, &b);
        forget();
        clear_profile_credentials(&mut config, &a).expect("log a out");
        let renamed = crate::profile::ProfileName::from("a2");
        rename_profile(&mut config, &a, &renamed, &rotation_guard("a")).expect("rename a");
        assert!(
            switch_profile_locked(&mut config, &b).expect("switch to b"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, vec![None; 7])));
}

/// The first apply after the upgrade fails its live write and the retry
/// judges again: the record it pre-wrote names the marker the apply saw, so a
/// value only another account writes stays the user's.
#[test]
fn a_failed_first_apply_retry_names_the_marker_it_saw() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    set_live_model("advisorModel", "c-advisorModel");
    forget_base_env_record();
    {
        let _fault = crate::claude::FailLiveSettingsWrite::new(&home);
        switch_profile_locked(&mut config, &b).expect_err("the live write fails");
    }
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("retry"));
    let mut expected = vec![None; 7];
    expected[1] = Some("c-advisorModel".to_string());
    assert_eq!(
        live_models(),
        expected,
        "the pick only c writes stays the user's"
    );
}

// ── a marker move no save saw: the model values are judged as unseen ────────

/// `a` active over the live file its rows wrote, `b` holding rows `b-*`, `c`
/// and `d` rowless; `forget` leaves the record as a clauth from before the
/// upgrade did, and logging `a` out then leaves the record judging the live
/// file against `a`.
fn frozen_at_a_after_the_upgrade(
    forget: fn(),
) -> (
    AppConfig,
    crate::profile::ProfileName,
    crate::profile::ProfileName,
) {
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    capture_into_profile(
        &mut config,
        "d".to_string(),
        ModelSettings::default(),
        None,
        login_snapshot("d", None),
    )
    .expect("seed capture");
    give_every_model_row(&a, "a");
    give_every_model_row(&b, "b");
    config = crate::profile::load_config().expect("re-read");
    land_on_rows(&mut config, &a, &b);
    forget();
    clear_profile_credentials(&mut config, &a).expect("log a out");
    assert_eq!(
        live_models(),
        models_tagged("a"),
        "control: the log out kept a's rows"
    );
    (config, b, c)
}

/// An older clauth moves the marker onto `b` and writes `b`'s rows while the
/// record judges the live file against `a`: this build's next switch reads
/// the move off the record's `marker` and judges the live values as unseen,
/// so none of `b`'s rows stay.
#[test]
fn an_older_clauths_switch_while_the_record_judges_another_account_leaves_its_rows_clauths() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, b, c) = frozen_at_a_after_the_upgrade(forget);
        old_clauth_switches(&mut config, &b, None);
        set_every_live_model("b");
        assert_eq!(
            live_models(),
            models_tagged("b"),
            "{label}: control: b's rows are live"
        );
        assert!(
            switch_profile_locked(&mut config, &c).expect("switch to c"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, vec![None; 7])));
}

/// The same older switch, then a log-out by this clauth that moves the marker
/// back onto the one the record names: the move the record never saw still
/// decides the next switch.
#[test]
fn a_marker_moved_back_onto_the_records_after_an_older_clauths_switch_still_reads_as_unseen() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, b, c) = frozen_at_a_after_the_upgrade(forget);
        old_clauth_switches(&mut config, &b, None);
        set_every_live_model("b");
        clear_profile_credentials(&mut config, &b).expect("log b out");
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile
                .as_ref(),
            None,
            "{label}: control: the marker is back on none"
        );
        assert!(
            switch_profile_locked(&mut config, &c).expect("switch to c"),
            "{label}"
        );
        (label, live_models())
    });
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, vec![None; 7])));
}

/// After a marker move no save saw, a live model value equal to no account's
/// own row stays the user's, and one equal to any account's own row counts
/// as clauth's: here an account neither the record nor the older switch
/// named.
#[test]
fn after_a_move_no_save_saw_any_accounts_row_leaves_and_the_users_own_value_stays() {
    let got = UPGRADES.map(|(label, forget)| {
        let _home = HomeSandbox::new();
        let (mut config, b, c) = frozen_at_a_after_the_upgrade(forget);
        give_every_model_row(&crate::profile::ProfileName::from("d"), "d");
        old_clauth_switches(&mut config, &b, None);
        set_every_live_model("b");
        set_live_model("model", "mine");
        set_live_model("advisorModel", "d-advisorModel");
        assert!(
            switch_profile_locked(&mut config, &c).expect("switch to c"),
            "{label}"
        );
        (label, live_models())
    });
    let mut expected = vec![None; 7];
    expected[0] = Some("mine".to_string());
    assert_eq!(got, UPGRADES.map(|(label, _)| (label, expected.clone())));
}

/// A torn record refuses a switch onto an account whose rows set every model
/// key the live file holds: no key would be judged and the rows would land
/// with no entry, reading as the user's once the record is back. Nothing is
/// written: the live file, the record and the marker stay as they were.
#[test]
fn a_torn_record_refuses_a_switch_that_would_land_a_model_row() {
    for torn in ["{ torn", r#"{"v":3,"keys":{}}"#] {
        let _home = HomeSandbox::new();
        let (mut config, b, _c) = frozen_at_a_after_the_upgrade(forget_base_env_record);
        let settings = crate::claude::claude_settings_path().expect("settings path");
        let live_before = std::fs::read(&settings).expect("read the live file");
        let marker_before = crate::profile::load_app_state()
            .expect("state")
            .active_profile;
        std::fs::write(base_env_path(), torn).expect("tear the record");
        let err = switch_profile_locked(&mut config, &b).expect_err("the covering switch refuses");
        assert_eq!(err.to_string(), base_env_refusal(), "{torn}");
        assert_eq!(
            std::fs::read(&settings).expect("read the live file"),
            live_before,
            "{torn}: the live file stays"
        );
        assert_eq!(
            std::fs::read_to_string(base_env_path()).expect("read the record"),
            torn,
            "{torn}: the record stays"
        );
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile,
            marker_before,
            "{torn}: the marker stays"
        );
    }
}

/// A torn record refuses an edit of the active account's own rows that writes
/// a model key: the rows would land with no entry, reading as the user's once
/// the record is back. Both files stay byte-equal; the same edit over a
/// readable record lands.
#[test]
fn a_torn_record_refuses_an_edit_that_writes_a_model_row() {
    let got = [false, true].map(|tear| {
        let _home = HomeSandbox::new();
        let (a, b) = seed_two_captured();
        give_every_model_row(&a, "a");
        let mut config = crate::profile::load_config().expect("read");
        land_on_rows(&mut config, &a, &b);
        let settings = crate::claude::claude_settings_path().expect("settings path");
        if tear {
            std::fs::write(base_env_path(), "{ torn").expect("tear the record");
        }
        let live_before = std::fs::read(&settings).expect("read the live file");
        let record_before = std::fs::read(base_env_path()).expect("read the record");
        let result = edit_profile_model(&mut config, &a, |m| {
            m.default = Some("edited-model".to_string());
        });
        if tear {
            let err = result.expect_err("the torn record refuses the row");
            assert_eq!(err.to_string(), base_env_refusal());
            assert_eq!(
                std::fs::read(&settings).expect("read the live file"),
                live_before,
                "the refused edit leaves the live file byte-equal"
            );
            assert_eq!(
                std::fs::read(base_env_path()).expect("read the record"),
                record_before,
                "and the record"
            );
        } else {
            result.expect("control: the same edit lands over a readable record");
            assert_eq!(
                live_models()[0].as_deref(),
                Some("edited-model"),
                "control: the row lands"
            );
        }
        tear
    });
    assert_eq!(got, [false, true]);
}

/// A torn record (one that does not parse, or names a version this build does
/// not read) refuses a switch onto an account that leaves unset a model key
/// the live file holds, since only the record says whether that value is
/// clauth's: nothing is written, the live file, the record and the marker
/// stay as they were.
#[test]
fn a_torn_record_refuses_a_switch_that_must_judge_a_model_key() {
    for torn in ["{ torn", r#"{"v":3,"keys":{}}"#] {
        let _home = HomeSandbox::new();
        let (a, b) = seed_two_captured();
        give_every_model_row(&a, "a");
        let mut config = crate::profile::load_config().expect("read");
        land_on_rows(&mut config, &a, &b);
        std::fs::write(base_env_path(), torn).expect("tear the record");
        let settings = crate::claude::claude_settings_path().expect("settings path");
        let live_before = std::fs::read(&settings).expect("read the live file");
        let err = switch_profile_locked(&mut config, &b).expect_err("the switch refuses");
        assert_eq!(err.to_string(), base_env_refusal(), "{torn}");
        assert_eq!(
            std::fs::read(&settings).expect("read the live file"),
            live_before,
            "{torn}: the live file stays"
        );
        assert_eq!(
            std::fs::read_to_string(base_env_path()).expect("read the record"),
            torn,
            "{torn}: the record stays"
        );
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile
                .as_ref(),
            Some(&a),
            "{torn}: a stays active"
        );
    }
}

/// A switch refused over a torn record is decided before the credentials
/// install: the live link still names the outgoing account, and the marker,
/// the live file and the record stay as they were.
#[test]
fn a_refused_switch_leaves_the_live_credentials_link_as_it_was() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).expect("read the live file");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let err = switch_profile_locked(&mut config, &b).expect_err("the switch refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live login stays on the outgoing account"
    );
    assert_eq!(
        std::fs::read(&settings).expect("read the live file"),
        live_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays"
    );
}

/// The discard flavor's refusal is decided before the relink too.
#[test]
fn a_refused_discard_switch_leaves_the_live_credentials_link_as_it_was() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let (_, result) = through_handle(config, |h| switch_profile_discard(h, &b, Some(&a)));
    let err = result.expect_err("the discard switch refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live login stays on the outgoing account"
    );
}

/// The reconciled flavor's refusal is decided before the capture and the
/// relink too.
#[test]
fn a_refused_reconciled_switch_leaves_the_live_credentials_link_as_it_was() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let (_, result) = through_handle(config, |h| switch_profile_reconciled(h, &b, Some(&a)));
    let err = result.expect_err("the reconciled switch refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live login stays on the outgoing account"
    );
}

/// A switch whose pre-check build cannot read `settings.json` (a directory
/// there, or bytes that do not parse) fails whole, before the adopt: the live
/// login, the outgoing account's store, the active marker, `settings.json` and
/// the record stay as they were.
#[test]
fn a_switch_over_an_unreadable_settings_json_fails_whole() {
    for unparsable in [false, true] {
        let _home = HomeSandbox::new();
        let mut fresh = AppConfig {
            state: AppState::default(),
            profiles: vec![],
        };
        create_blank_profile(
            &mut fresh,
            "a".to_string(),
            None,
            None,
            crate::profile::ModelSettings::default(),
            None,
        )
        .expect("create a");
        capture_into_profile(
            &mut fresh,
            "b".to_string(),
            crate::profile::ModelSettings::default(),
            None,
            login_snapshot("b", None),
        )
        .expect("capture b");
        crate::profile::update_app_state(|state, held| {
            state.set_active(Some(crate::profile::ProfileName::from("a")), held)
        })
        .expect("name a active");
        let mut config = crate::profile::load_config().expect("read the config");
        // a stores no login, so the live slot is a first login for it: a
        // premature adopt would capture the login into a's store and relink
        // the live slot onto it.
        relogin_live("at-live");
        let a = crate::profile::ProfileName::from("a");
        let b = crate::profile::ProfileName::from("b");
        let live = live_credentials_path();
        let live_before = std::fs::read(&live).expect("read the live login");
        let store = crate::profile::profile_dir(&a)
            .expect("profile dir")
            .join("credentials.json");
        assert!(!store.exists(), "control: a stores no login yet");
        let record_before = std::fs::read(base_env_path()).expect("read the record");
        let settings = crate::claude::claude_settings_path().expect("settings path");
        assert!(!settings.exists(), "control: no live settings file yet");
        if unparsable {
            std::fs::write(&settings, "{ torn").expect("settings.json");
        } else {
            std::fs::create_dir_all(&settings).expect("settings.json as dir");
        }

        let err = switch_profile_locked(&mut config, &b).expect_err("the switch refuses");

        assert!(
            err.to_string().contains("settings.json"),
            "{unparsable}: the refusal names the unreadable live file: {err}"
        );
        assert_eq!(
            std::fs::read(&live).expect("read the live login"),
            live_before,
            "{unparsable}: the live login stays byte-equal"
        );
        assert!(
            !std::fs::symlink_metadata(&live)
                .expect("stat the live login")
                .file_type()
                .is_symlink(),
            "{unparsable}: and was never relinked onto the account's own store"
        );
        assert!(
            !store.exists(),
            "{unparsable}: the refused switch captured the live login into no store"
        );
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile
                .as_ref(),
            Some(&a),
            "{unparsable}: the marker stays"
        );
        if unparsable {
            assert_eq!(
                std::fs::read_to_string(&settings).expect("read settings.json"),
                "{ torn",
                "{unparsable}: settings.json stays byte-equal"
            );
        } else {
            assert!(
                std::fs::symlink_metadata(&settings)
                    .expect("stat settings.json")
                    .file_type()
                    .is_dir(),
                "{unparsable}: settings.json stays the unreadable path it was"
            );
        }
        assert_eq!(
            std::fs::read(base_env_path()).expect("read the record"),
            record_before,
            "{unparsable}: the record stays byte-equal"
        );
    }
}

/// A re-login that would make an account active is refused over a torn record
/// before the live link is created: the link stays absent and the marker stays
/// none.
#[test]
fn a_refused_login_that_would_activate_leaves_no_live_link() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    let mut state = crate::profile::load_app_state().expect("state");
    state.active_profile = None;
    crate::profile::save_app_state(&state).expect("clear the marker");
    crate::claude::clear_claude_credentials().expect("clear the live link");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let err = overwrite_captured_profile(
        &mut config,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a2", None),
    )
    .expect_err("the login refuses");
    assert!(format!("{err:#}").contains(&base_env_refusal()), "{err:#}");
    assert!(
        std::fs::symlink_metadata(live_credentials_path()).is_err(),
        "the refused login created no live link"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "the marker stays none"
    );
    // The active-none arm's refusal lands after the store write: the account
    // already holds the login, while the live link above stays absent.
    assert_eq!(
        crate::profile::read_profile(&a)
            .expect("read the account")
            .credentials
            .and_then(|c| c.refresh_token().map(str::to_string)),
        Some("a2".to_string()),
        "the refused login already rewrote the account's store"
    );
}

/// A delete of the active account is refused over a torn record before the
/// live link is cleared: the link, the live file, the record and the profile
/// stay as they were.
#[test]
fn a_refused_delete_of_the_active_account_leaves_the_live_link() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).expect("read the live file");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let rotation = crate::actions::rotation_guard_for_mutation(&a).expect("rotation guard");
    let err = delete_profile(&mut config, &a, false, &rotation).expect_err("the delete refuses");
    drop(rotation);
    assert!(format!("{err:#}").contains(&base_env_refusal()), "{err:#}");
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live link stays"
    );
    assert_eq!(
        std::fs::read(&settings).expect("read the live file"),
        live_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
    assert!(
        crate::profile::is_configured(&a).expect("roster"),
        "the profile stays registered"
    );
}

/// A first-account create that would write a model key is refused over a torn
/// record before the live link and the marker: the profile stays registered
/// with its stored login, never linked and never active, and the live file and
/// the record stay as they were.
#[test]
fn a_refused_first_account_create_leaves_the_link_and_marker_unset() {
    let _home = HomeSandbox::new();
    let (_a, _b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    let mut state = crate::profile::load_app_state().expect("state");
    state.active_profile = None;
    crate::profile::save_app_state(&state).expect("clear the marker");
    crate::claude::clear_claude_credentials().expect("clear the live link");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).ok();
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let models = ModelSettings {
        default: Some("d-model".to_string()),
        opus: Some("d-ANTHROPIC_DEFAULT_OPUS_MODEL".to_string()),
        sonnet: Some("d-ANTHROPIC_DEFAULT_SONNET_MODEL".to_string()),
        haiku: Some("d-ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string()),
        fable: Some("d-ANTHROPIC_DEFAULT_FABLE_MODEL".to_string()),
        subagent: Some("d-CLAUDE_CODE_SUBAGENT_MODEL".to_string()),
        advisor: Some("d-advisorModel".to_string()),
    };
    let err = capture_into_profile(
        &mut config,
        "d".to_string(),
        models,
        None,
        login_snapshot("d", None),
    )
    .expect_err("the create refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert!(
        std::fs::read_link(live_credentials_path()).is_err(),
        "the refused create linked no live login"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        None,
        "the marker stays none"
    );
    assert_eq!(
        std::fs::read(&settings).ok(),
        live_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
    let d = crate::profile::ProfileName::from("d");
    assert!(
        crate::profile::is_configured(&d).expect("roster"),
        "the refused create leaves the profile registered"
    );
    assert!(
        crate::profile::profile_dir(&d)
            .expect("dir")
            .join("credentials.json")
            .exists(),
        "and its captured login stored"
    );
}

/// A divergence capture that would write a model key is refused over a torn
/// record before its detach and marker clear: the live login and the marker
/// stay on the account the capture would have disowned, and the live file and
/// the record stay as they were.
#[test]
fn a_refused_divergence_capture_leaves_the_live_link_and_marker() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&b, "b");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).expect("read the live file");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let err = overwrite_captured_profile_with(
        &mut config,
        &b,
        &crate::testutil::profile_id("b"),
        login_snapshot("b", None),
        true,
    )
    .expect_err("the capture refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live login stays on the account the capture would have disowned"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays on it too"
    );
    assert_eq!(
        std::fs::read(&settings).expect("read the live file"),
        live_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
}

/// The deactivate capture's pre-check is decided before the detach, so it
/// refuses a torn record even when the marker clear would fail: the clear's
/// failure is only known after the marker write, and a refusal decided after
/// it could not leave the marker as it was. The same failed clear over an
/// intact record (the control leg) lands with no settings apply and leaves
/// the live slot detached while the marker still names the outgoing account —
/// the half-state the refusal, which moves nothing, spares the operator.
#[test]
fn a_failed_marker_clear_still_refuses_the_torn_record_capture() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&b, "b");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).expect("read the live file");
    let live_credentials = live_credentials_path();
    // Before the save-failure guard arms: the fixture saves the roster.
    let id_b = crate::testutil::profile_id("b");
    {
        // Control: the clear fails and the capture lands, with no apply.
        let _fail = crate::profile::FailAppStateSave::new(&home);
        let landed = overwrite_captured_profile_with(
            &mut config,
            &b,
            &id_b,
            login_snapshot("b", None),
            true,
        )
        .expect("the capture lands");
        assert!(landed.is_ok(), "no settings refusal: {landed:?}");
        assert_eq!(
            crate::profile::load_app_state()
                .expect("state")
                .active_profile
                .as_ref(),
            Some(&a),
            "the failed clear wrote no marker"
        );
        assert_eq!(
            std::fs::read(&settings).expect("read the live file"),
            live_before,
            "and no apply followed it"
        );
        assert!(
            !live_credentials
                .symlink_metadata()
                .expect("stat the live slot")
                .file_type()
                .is_symlink(),
            "the detach already ran: the slot is a detached file"
        );
    }
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    {
        // The failed clear and a torn record: refused, with nothing moved.
        let _fail = crate::profile::FailAppStateSave::new(&home);
        let err = overwrite_captured_profile_with(
            &mut config,
            &b,
            &id_b,
            login_snapshot("b", None),
            true,
        )
        .expect_err("the capture refuses");
        assert_eq!(err.to_string(), base_env_refusal());
    }
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays"
    );
    assert_eq!(
        std::fs::read(&settings).expect("read the live file"),
        live_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
}

/// A re-login of the active account that would write a model key is refused
/// over a torn record before its force-link: an unsaved login sitting in the
/// live slot stays exactly as it was.
#[test]
fn a_refused_relogin_of_the_active_account_leaves_the_live_login() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&a, "a");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    relogin_live("x");
    let live = live_credentials_path();
    let live_before = std::fs::read(&live).expect("read the unsaved live login");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let err = overwrite_captured_profile(
        &mut config,
        &a,
        &crate::testutil::profile_id("a"),
        login_snapshot("a2", None),
    )
    .expect_err("the re-login refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert!(
        !live
            .symlink_metadata()
            .expect("stat the live login")
            .file_type()
            .is_symlink(),
        "and is never relinked onto the account's own store"
    );
    assert_eq!(
        std::fs::read(&live).expect("read the live login"),
        live_before,
        "the unsaved live login stays as it was"
    );
    // A control, not a pin: the `was_active` arm never moves the marker, so
    // this leg reds on a change that makes it move, never on the arm's order.
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
    // The activating arm's refusal lands after the store write: the account
    // already holds the re-login, while the live slot above stays as it was.
    assert_eq!(
        crate::profile::read_profile(&a)
            .expect("read the account")
            .credentials
            .and_then(|c| c.refresh_token().map(str::to_string)),
        Some("a2".to_string()),
        "the refused re-login already rewrote the account's store"
    );
}

// ── the seam keeps a move no save saw visible past a move back ─────────────

/// An older clauth moves the marker from `a` to `c` and writes `c`'s rows
/// live; a save of this clauth's own lands the marker back on `a`, the one the
/// record names. The record keeps `c`, so the next switch reads the move and
/// removes `c`'s rows instead of trusting the account the record names.
#[test]
fn a_seam_save_that_lands_back_on_the_records_marker_keeps_the_move_visible() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    old_clauth_switches(&mut config, &c, None);
    set_every_live_model("c");
    crate::profile::update_app_state(|state, held| state.set_active(Some(a.clone()), held))
        .expect("move the marker back onto a");
    assert_eq!(
        live_models(),
        models_tagged("c"),
        "control: the save writes no live file"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7], "the foreign rows leave");
}

/// A switch-off after an older clauth moved the marker from the record's own
/// and wrote another account's rows live claims those rows as clauth's, so the
/// next switch onto an account without rows removes them.
#[test]
fn a_switch_off_after_a_marker_moved_behind_the_records_back_claims_the_foreign_rows() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some(),
        "control: a was active"
    );
    old_clauth_switches(&mut config, &c, None);
    set_every_live_model("c");
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off again")
            .is_some(),
        "the older clauth's account is active"
    );
    assert_eq!(
        live_models(),
        models_tagged("c"),
        "control: a switch-off keeps the rows"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7], "the foreign rows leave");
}

// ── the marker the seam writes around a pre-write and a markerless record ──

/// The first apply after the upgrade fails its live write; the record it
/// pre-wrote names the marker the apply saw, so a later switch by an older
/// clauth past it leaves the values that switch wrote clauth's for the retry.
#[test]
fn a_failed_first_apply_names_the_marker_a_later_older_switch_moves_past() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    forget_base_env_record();
    {
        let _fault = crate::claude::FailLiveSettingsWrite::new(&home);
        switch_profile_locked(&mut config, &b).expect_err("the live write fails");
    }
    assert_eq!(
        base_env_record()["marker"],
        "a",
        "control: the pre-write names the marker it saw"
    );
    config = crate::profile::load_config().expect("re-read");
    old_clauth_switches(&mut config, &c, None);
    set_every_live_model("c");
    assert!(switch_profile_locked(&mut config, &b).expect("retry"));
    assert_eq!(
        live_models(),
        vec![None; 7],
        "the moved marker leaves c's rows clauth's"
    );
}

/// A record without the field, saved by a seam save that moves the marker the
/// record names: the record gains the marker it leaves and the account.
#[test]
fn a_markerless_record_gains_the_marker_from_an_agreeing_save() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    switch_profile_locked(&mut config, &a).expect("switch to a");
    let mut record = base_env_record();
    record
        .as_object_mut()
        .expect("record object")
        .remove("marker")
        .expect("control: the record names a marker");
    std::fs::write(base_env_path(), record.to_string()).expect("drop the marker");
    crate::profile::update_app_state(|state, held| state.set_active(Some(b.clone()), held))
        .expect("move the marker onto b");
    let record = base_env_record();
    assert_eq!(
        record["marker"], "b",
        "the agreeing save names the marker it leaves"
    );
    assert_eq!(record["active"], "b", "and the account it left active");
}

/// A record without the field whose account is not the marker a save replaces
/// stays as it is: the field arrives only from a save the record agrees with,
/// as for a record written before it.
#[test]
fn a_markerless_record_that_disagrees_stays_markerless() {
    let _home = HomeSandbox::new();
    let (a, _b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    switch_profile_locked(&mut config, &a).expect("switch to a");
    let mut record = base_env_record();
    drop(
        record
            .as_object_mut()
            .expect("record object")
            .remove("marker"),
    );
    std::fs::write(base_env_path(), record.to_string()).expect("drop the marker");
    old_clauth_switches(&mut config, &c, None);
    crate::profile::update_app_state(|state, held| state.set_active(Some(a.clone()), held))
        .expect("move the marker back onto a");
    let record = base_env_record();
    assert!(
        record.get("marker").is_none(),
        "a save it disagrees with adds no field"
    );
    assert_eq!(
        record["active"], "a",
        "the record keeps the account it names"
    );
}

// ── the seam's evidence survives a second move and an open migration ───────

/// An older clauth moves the marker onto `c` and writes `c`'s rows live; a
/// save of this clauth's lands the marker back on `a`, so the record keeps
/// `c`. A second older clauth then moves it onto `d` and writes `d`'s rows,
/// and this clauth's next save lands on `a` again, neither the record's marker
/// nor `d`: the record keeps `c`, so the next switch still reads a move and
/// removes `d`'s rows.
#[test]
fn a_seam_save_landing_off_the_records_marker_keeps_the_earlier_move_visible() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    let mut config = crate::profile::load_config().expect("read");
    capture_into_profile(
        &mut config,
        "d".to_string(),
        ModelSettings::default(),
        None,
        login_snapshot("d", None),
    )
    .expect("seed d");
    let d = crate::profile::ProfileName::from("d");
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    give_every_model_row(&d, "d");
    config = crate::profile::load_config().expect("re-read");
    land_on_rows(&mut config, &a, &b);
    old_clauth_switches(&mut config, &c, None);
    set_every_live_model("c");
    crate::profile::update_app_state(|state, held| state.set_active(Some(a.clone()), held))
        .expect("land the marker back on a");
    old_clauth_switches(&mut config, &d, None);
    set_every_live_model("d");
    crate::profile::update_app_state(|state, held| state.set_active(Some(a.clone()), held))
        .expect("land the marker on a again");
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7], "the later foreign rows leave");
}

/// A frozen record (the upgrade's, naming `a`) after an older clauth's move
/// onto `b`, `b`'s rows live: a save of this clauth's lands the marker on `c`,
/// so the record cannot name the account the live file was written for, and
/// the next switch judges every account, removing `b`'s rows.
#[test]
fn a_frozen_record_after_a_foreign_move_judges_against_every_account() {
    let _home = HomeSandbox::new();
    let (mut config, b, c) = frozen_at_a_after_the_upgrade(forget_base_env_record);
    old_clauth_switches(&mut config, &b, None);
    set_every_live_model("b");
    crate::profile::update_app_state(|state, held| state.set_active(Some(c.clone()), held))
        .expect("land the marker on c");
    assert!(
        base_env_record().get("active").is_none(),
        "the frozen record names no account after the move"
    );
    config = crate::profile::load_config().expect("re-read");
    let d = crate::profile::ProfileName::from("d");
    assert!(switch_profile_locked(&mut config, &d).expect("switch to d"));
    assert_eq!(live_models(), vec![None; 7], "the foreign rows leave");
}

/// A failed first apply's pre-write leaves an open migration naming `a`; an
/// older clauth moves the marker onto `c` and writes `c`'s rows; this clauth
/// logs `c` out, a save landing off the record's marker. The record keeps the
/// marker it names, so the next switch still reads the move and `c`'s rows
/// leave.
#[test]
fn a_save_landing_off_the_records_marker_keeps_the_foreign_move_for_the_models() {
    let home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let c = seed_third_captured();
    give_every_model_row(&a, "a");
    give_every_model_row(&c, "c");
    let mut config = crate::profile::load_config().expect("read");
    land_on_rows(&mut config, &a, &b);
    forget_base_env_record();
    {
        let _fault = crate::claude::FailLiveSettingsWrite::new(&home);
        switch_profile_locked(&mut config, &b).expect_err("the live write fails");
    }
    config = crate::profile::load_config().expect("re-read");
    old_clauth_switches(&mut config, &c, None);
    set_every_live_model("c");
    clear_profile_credentials(&mut config, &c).expect("log c out");
    assert_eq!(
        base_env_record()["marker"],
        "a",
        "the record keeps the marker it names"
    );
    config = crate::profile::load_config().expect("re-read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_models(), vec![None; 7], "c's rows read as clauth's");
}

// A duplicate of an account holding a two-row [model_picker] carries the same
// picker.
#[test]
fn duplicate_profile_copies_the_model_picker() {
    let _home = HomeSandbox::new();
    let src = ProfileName::from("src");
    let dir = crate::profile::profile_dir(&src).expect("profile dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[model_picker]\nreplace_built_in = true\n\n\
         [[model_picker.options]]\nmodel = \"kimi-k3.1-pro-uncensored\"\nlabel = \"Kimi K3.1 Pro\"\n\n\
         [[model_picker.options]]\nmodel = \"glm-5.3-uncensored\"\ndescription = \"fast\"\nbehaves_as = \"claude-opus-4-8\"\n",
    )
    .unwrap();
    crate::testutil::register_names(&["src"]);
    let source = load_profile(&src).expect("load the source");
    let picker = source
        .model_picker
        .clone()
        .expect("the source holds a picker");
    assert_eq!(picker.options.len(), 2);
    let mut config = inactive_config(source);

    duplicate_profile(&mut config, &src, "dup".to_string()).expect("duplicate");

    let copy = load_profile(&ProfileName::from("dup")).expect("load the copy");
    assert_eq!(copy.model_picker, Some(picker));
}

// A duplicate whose new name already has a readable leftover config.toml (a
// delete-then-recreate) still gets the source's picker, and the leftover's own
// picker is replaced, not kept.
#[test]
fn duplicate_profile_over_a_leftover_config_writes_the_picker() {
    let _home = HomeSandbox::new();
    let src = ProfileName::from("src");
    let dir = crate::profile::profile_dir(&src).expect("profile dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[model_picker]\nreplace_built_in = true\n\n\
         [[model_picker.options]]\nmodel = \"glm-5.3-uncensored\"\nlabel = \"GLM-5.3\"\n",
    )
    .unwrap();
    let dup = ProfileName::from("dup");
    let dup_dir = crate::profile::profile_dir(&dup).expect("profile dir");
    std::fs::create_dir_all(&dup_dir).unwrap();
    std::fs::write(
        dup_dir.join("config.toml"),
        "[model_picker]\n\n[[model_picker.options]]\nmodel = \"stale-model\"\n",
    )
    .unwrap();
    crate::testutil::register_names(&["src"]);
    let source = load_profile(&src).expect("load the source");
    let picker = source
        .model_picker
        .clone()
        .expect("the source holds a picker");
    let mut config = inactive_config(source);

    duplicate_profile(&mut config, &src, "dup".to_string()).expect("duplicate");

    let copy = load_profile(&dup).expect("load the copy");
    assert_eq!(copy.model_picker, Some(picker));
}

// The drop direction: a duplicate of a picker-less source over a readable
// leftover config.toml that holds a [model_picker] drops the leftover table, so
// one account's picker never lands in another account's live settings.
#[test]
fn duplicate_picker_less_profile_over_a_leftover_config_drops_the_picker() {
    let _home = HomeSandbox::new();
    let src = ProfileName::from("src");
    let dir = crate::profile::profile_dir(&src).expect("profile dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "# no picker here\n").unwrap();
    let dup = ProfileName::from("dup");
    let dup_dir = crate::profile::profile_dir(&dup).expect("profile dir");
    std::fs::create_dir_all(&dup_dir).unwrap();
    std::fs::write(
        dup_dir.join("config.toml"),
        "[model_picker]\nreplace_built_in = true\n\n\
         [[model_picker.options]]\nmodel = \"stale-model\"\n",
    )
    .unwrap();
    crate::testutil::register_names(&["src"]);
    let source = load_profile(&src).expect("load the source");
    assert_eq!(source.model_picker, None, "the source holds no picker");
    let mut config = inactive_config(source);

    duplicate_profile(&mut config, &src, "dup".to_string()).expect("duplicate");

    let copy = load_profile(&dup).expect("load the copy");
    assert_eq!(copy.model_picker, None);
    let written = std::fs::read_to_string(dup_dir.join("config.toml")).expect("read config");
    assert!(
        !written.contains("[model_picker]") && !written.contains("stale-model"),
        "the leftover table is gone, got:\n{written}"
    );
}

/// Captured accounts named `names`, none active.
fn seed_captured(names: &[&str]) -> Vec<ProfileName> {
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in names {
        capture_into_profile(
            &mut fresh,
            (*name).to_string(),
            ModelSettings::default(),
            None,
            login_snapshot(name, None),
        )
        .expect("seed capture");
    }
    names.iter().map(|name| ProfileName::from(*name)).collect()
}

/// `name`'s `config.toml` gains a one-row `[model_picker]` naming `model`.
fn give_model_picker(name: &ProfileName, model: &str) {
    let path = crate::profile::profile_dir(name)
        .expect("profile dir")
        .join("config.toml");
    let mut body = std::fs::read_to_string(&path).expect("read config.toml");
    body.push_str("\n[model_picker]\n\n[[model_picker.options]]\nmodel = \"");
    body.push_str(model);
    body.push_str("\"\n");
    std::fs::write(&path, body).expect("write the picker");
}

/// The `modelPicker` a one-row `[model_picker]` naming `model` writes.
fn one_row_picker(model: &str) -> serde_json::Value {
    serde_json::json!({"options": [{"model": model}]})
}

fn live_model_picker() -> Option<serde_json::Value> {
    live_settings().get("modelPicker").cloned()
}

/// Write `picker` into the live `settings.json` by hand, as the user (or a
/// clauth that kept no record of it) would.
fn hand_set_model_picker(picker: &serde_json::Value) {
    let path = crate::claude::claude_settings_path().expect("settings path");
    let mut live = if path.exists() {
        live_settings()
    } else {
        serde_json::json!({})
    };
    live["modelPicker"] = picker.clone();
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("ser"))
        .expect("hand-set the picker");
    assert_eq!(
        live_model_picker().as_ref(),
        Some(picker),
        "control: seeded"
    );
}

/// Remove `modelPicker` from the live `settings.json` by hand.
fn hand_remove_model_picker() {
    let path = crate::claude::claude_settings_path().expect("settings path");
    let mut live = live_settings();
    live.as_object_mut()
        .expect("settings object")
        .remove("modelPicker");
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("ser"))
        .expect("hand-remove the picker");
    assert_eq!(live_model_picker(), None, "control: removed");
}

/// A switch onto an account without a picker removes the `modelPicker` clauth
/// wrote and keeps one the user set by hand; an account's own picker replaces
/// whatever the file held, and a hand-set one it replaced comes back on the
/// next switch onto an account without a picker.
#[test]
fn a_switch_removes_only_the_model_picker_clauth_wrote() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "d"]);
    let [a, b, d] = names.as_slice() else {
        panic!("three accounts");
    };
    give_model_picker(a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        None,
        "a's picker leaves with a: the file held none before it"
    );

    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    assert!(switch_profile_locked(&mut config, d).expect("switch to d"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "a hand-set picker stays through a switch onto a picker-less account"
    );

    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "a's picker leaves with a and the hand-set one comes back"
    );
}

/// A picker account's takeover over clauth's own value carries the hand-set
/// picker the record saved, so the next picker-less switch gives it back.
#[test]
fn a_picker_account_takeover_keeps_the_saved_hand_set_model_picker() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "c"]);
    let [a, b, c] = names.as_slice() else {
        panic!("three accounts");
    };
    give_model_picker(a, "a-model");
    give_model_picker(c, "c-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    assert!(switch_profile_locked(&mut config, c).expect("switch to c"));
    assert_eq!(live_model_picker(), Some(one_row_picker("c-model")));
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(mine),
        "c's picker leaves with c and the hand-set one a replaced comes back"
    );
}

/// A `modelPicker` the user deletes while clauth's is live stays deleted: a
/// switch away puts back none of the hand-set one clauth saved, and another
/// picker account's takeover carries none of it either.
#[test]
fn a_model_picker_deleted_by_hand_stays_deleted_through_a_switch_away() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "c"]);
    let [a, b, c] = names.as_slice() else {
        panic!("three accounts");
    };
    give_model_picker(a, "a-model");
    give_model_picker(c, "c-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    hand_set_model_picker(&one_row_picker("mine"));
    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    hand_remove_model_picker();
    assert!(switch_profile_locked(&mut config, c).expect("switch to c"));
    assert_eq!(
        live_model_picker(),
        Some(one_row_picker("c-model")),
        "c's own picker lands over the deletion"
    );
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        None,
        "the user's deletion survives the takeover"
    );
}

/// A picker clauth wrote that the user then edits in the live file is theirs:
/// a switch onto a picker-less account keeps it, and a picker account that
/// replaces it gives it back.
#[test]
fn a_model_picker_edited_in_the_live_file_survives_a_switch_away() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_model_picker(&a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    let edited = serde_json::json!({"options": [{"model": "a-model", "label": "Mine"}]});
    hand_set_model_picker(&edited);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_model_picker().as_ref(), Some(&edited));

    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(edited),
        "a's visit kept the edited picker and gives it back"
    );
}

/// Deleting the active account keeps a hand-set picker, gives back one its
/// picker replaced, and removes the one clauth wrote over none.
#[test]
fn deleting_the_active_account_removes_only_the_model_picker_clauth_wrote() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "c"]);
    let [a, b, c] = names.as_slice() else {
        panic!("three accounts");
    };
    give_model_picker(a, "a-model");
    give_model_picker(c, "c-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    let rotation = crate::actions::rotation_guard_for_mutation(b).expect("rotation guard");
    delete_profile(&mut config, b, false, &rotation).expect("delete b");
    drop(rotation);
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "the hand-set picker stays"
    );

    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    let rotation = crate::actions::rotation_guard_for_mutation(a).expect("rotation guard");
    delete_profile(&mut config, a, false, &rotation).expect("delete a");
    drop(rotation);
    assert_eq!(
        live_model_picker(),
        Some(mine),
        "a's picker leaves with a and the hand-set one comes back"
    );

    hand_remove_model_picker();
    assert!(switch_profile_locked(&mut config, c).expect("switch to c"));
    assert_eq!(live_model_picker(), Some(one_row_picker("c-model")));
    let rotation = crate::actions::rotation_guard_for_mutation(c).expect("rotation guard");
    delete_profile(&mut config, c, false, &rotation).expect("delete c");
    drop(rotation);
    assert_eq!(live_model_picker(), None, "c's picker leaves with c");
}

/// Every edit that re-applies the active account keeps a hand-set picker;
/// clauth's own leaves once the account no longer holds it.
#[test]
fn an_edit_to_the_active_account_removes_only_the_model_picker_clauth_wrote() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    edit_profile_effort(&mut config, &b, |effort| *effort = Some("high".to_string()))
        .expect("effort edit");
    assert_eq!(live_model_picker().as_ref(), Some(&mine), "effort edit");
    edit_profile_model(&mut config, &b, |models| {
        models.default = Some("opus".to_string());
    })
    .expect("models edit");
    assert_eq!(live_model_picker().as_ref(), Some(&mine), "models edit");
    edit_profile_env(&mut config, &b, |env| {
        env.insert("FOO".to_string(), "bar".to_string());
    })
    .expect("env edit");
    assert_eq!(live_model_picker().as_ref(), Some(&mine), "env edit");
    edit_profile_preset(&mut config, &b, |_, models, _| {
        models.sonnet = Some("sonnet-x".to_string());
        Ok(())
    })
    .expect("preset rebind");
    assert_eq!(live_model_picker().as_ref(), Some(&mine), "preset rebind");
    edit_profile_endpoint(&mut config, &b, |base_url, api_key| {
        *base_url = Some("https://api.example.com".to_string());
        *api_key = Some("sk-ant-test".to_string());
    })
    .expect("endpoint edit");
    assert_eq!(live_model_picker().as_ref(), Some(&mine), "endpoint edit");

    let path = crate::profile::profile_dir(&a)
        .expect("profile dir")
        .join("config.toml");
    let drop_picker = || {
        let body = std::fs::read_to_string(&path).expect("read config.toml");
        let (kept, _) = body
            .rsplit_once("\n[model_picker]\n")
            .expect("the picker table");
        std::fs::write(&path, kept).expect("drop the picker by hand");
    };
    give_model_picker(&a, "a-model");
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    drop_picker();
    edit_profile_effort(&mut config, &a, |effort| *effort = Some("low".to_string()))
        .expect("effort edit on a");
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "clauth's own picker leaves once a no longer holds it, and the hand-set one comes back"
    );

    hand_remove_model_picker();
    give_model_picker(&a, "a-model");
    edit_profile_effort(&mut config, &a, |effort| *effort = Some("high".to_string()))
        .expect("effort edit on a");
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    drop_picker();
    edit_profile_effort(&mut config, &a, |effort| *effort = Some("low".to_string()))
        .expect("effort edit on a");
    assert_eq!(
        live_model_picker(),
        None,
        "clauth's own picker that replaced none leaves once a no longer holds it"
    );
}

/// A live picker with no record entry is clauth's only while the record is
/// silent about it: the record-less first apply removes one equal to an
/// account's own picker, and keeps one no account holds; once the record
/// speaks for the live file, an entry-less picker is the user's and stays,
/// whatever it equals.
#[test]
fn a_live_model_picker_without_an_entry_is_clauths_only_while_the_record_is_silent() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "d"]);
    let [a, b, d] = names.as_slice() else {
        panic!("three accounts");
    };
    give_model_picker(a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    let a_picker = one_row_picker("a-model");

    // Recorded: the record names the marker this apply saw, so an entry-less
    // picker is the user's even when it equals a's own.
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    hand_set_model_picker(&a_picker);
    assert!(switch_profile_locked(&mut config, d).expect("switch to d"));
    assert_eq!(
        live_model_picker(),
        Some(a_picker),
        "the record speaks: an entry-less picker equal to a's own is the user's"
    );

    // Migrating: no record, so an account's own picker reads as clauth's.
    forget_base_env_record();
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        None,
        "the record-less first apply removes a's own picker"
    );

    // Migrating, a value no account holds: the user's, kept.
    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    forget_base_env_record();
    assert!(switch_profile_locked(&mut config, d).expect("switch to d"));
    assert_eq!(live_model_picker(), Some(mine), "no account holds it");
}

/// What a switch by a clauth that predates the record does to the picker it
/// finds: name `to` active and leave `picker` live, writing no record entry.
fn old_clauth_switches_with_picker(
    config: &mut AppConfig,
    to: &crate::profile::ProfileName,
    picker: &serde_json::Value,
) {
    hand_set_model_picker(picker);
    let mut state = crate::profile::load_app_state().expect("read state");
    state.active_profile = Some(to.clone());
    crate::profile::save_app_state(&state).expect("save state");
    *config = crate::profile::load_config().expect("re-read");
}

/// After a switch by a clauth that predates the record, a live picker equal
/// to some account's own is clauth's, with an entry naming another value or
/// none: a switch onto a picker-less account removes it, or gives back the
/// hand-set picker the entry saved. One no account holds stays the user's.
#[test]
fn a_live_model_picker_an_account_holds_is_clauths_after_an_older_clauths_switch() {
    let _home = HomeSandbox::new();
    let names = seed_captured(&["a", "b", "c", "d"]);
    let [a, b, c, d] = names.as_slice() else {
        panic!("four accounts");
    };
    give_model_picker(a, "a-model");
    give_model_picker(c, "c-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));

    // No entry: a's own picker reads as clauth's.
    old_clauth_switches_with_picker(&mut config, d, &one_row_picker("a-model"));
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        None,
        "an entry-less picker equal to a's own leaves"
    );

    // No entry, a value no account holds: the user's.
    let mine = one_row_picker("mine");
    old_clauth_switches_with_picker(&mut config, d, &mine);
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "an entry-less picker no account holds stays"
    );

    // An entry naming a's picker and saving `mine`; c's own picker is live.
    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    old_clauth_switches_with_picker(&mut config, c, &one_row_picker("c-model"));
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "c's own picker leaves and the saved one comes back"
    );

    // An entry naming a's picker; a value no account holds is live.
    assert!(switch_profile_locked(&mut config, a).expect("switch to a"));
    let theirs = one_row_picker("theirs");
    old_clauth_switches_with_picker(&mut config, d, &theirs);
    assert!(switch_profile_locked(&mut config, b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(theirs),
        "a picker no account holds stays, whatever the entry saved"
    );
}

/// A switch-off keeps a hand-set `modelPicker`, gives back one the departing
/// account's picker replaced, and leaves clauth's own that replaced none; the
/// next switch then judges the live value as any switch does.
#[test]
fn a_switch_off_puts_back_only_a_model_picker_clauth_replaced() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_model_picker(&a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    let mine = one_row_picker("mine");
    hand_set_model_picker(&mine);
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "switch-off keeps it"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "still the user's"
    );

    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert_eq!(live_model_picker(), Some(one_row_picker("a-model")));
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "switch-off gives back the hand-set picker a replaced"
    );
    let record: serde_json::Value =
        crate::profile::read_json_file(&base_env_path()).expect("read the record");
    assert!(
        record.get("top").is_none(),
        "the entry retires with the put-back"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker().as_ref(),
        Some(&mine),
        "and it is the user's again"
    );

    hand_remove_model_picker();
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(
        live_model_picker(),
        Some(one_row_picker("a-model")),
        "switch-off keeps clauth's own that replaced none"
    );
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(live_model_picker(), None, "and it is still clauth's after");

    hand_set_model_picker(&mine);
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    let edited = serde_json::json!({"options": [{"model": "a-model", "label": "Mine"}]});
    hand_set_model_picker(&edited);
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(
        live_model_picker(),
        Some(edited),
        "switch-off keeps a picker the user edited over clauth's"
    );
    assert!(
        base_env_record().get("top").is_none(),
        "and retires the entry the user's edit left unclaimed"
    );
    let own = one_row_picker("a-model");
    hand_set_model_picker(&own);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(own),
        "a's own picker, set by hand again, is the user's"
    );
}

/// A switch-off retires the recorded picker entry over a live picker the user
/// deleted too: a later hand-set equal to the departed account's own is the
/// user's, not clauth's.
#[test]
fn a_switch_off_retires_the_recorded_picker_entry_over_a_deleted_picker() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_model_picker(&a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    hand_set_model_picker(&one_row_picker("mine"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    hand_remove_model_picker();
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(live_model_picker(), None, "the user's deletion stands");
    assert!(
        base_env_record().get("top").is_none(),
        "and the entry retires"
    );
    let own = one_row_picker("a-model");
    hand_set_model_picker(&own);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(own),
        "a's own picker, set by hand again, is the user's"
    );
}

/// A switch-off retires a recorded picker entry that saved no value once the
/// user owns the live picker: over the user's edit, and over a deletion.
#[test]
fn a_switch_off_retires_a_no_base_entry_over_a_user_owned_picker() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_model_picker(&a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    // No live picker: the entry saves no `base`.
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    let edited = serde_json::json!({"options": [{"model": "a-model", "label": "Mine"}]});
    hand_set_model_picker(&edited);
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(
        live_model_picker(),
        Some(edited),
        "switch-off keeps the user's edit"
    );
    assert!(
        base_env_record().get("top").is_none(),
        "and retires the entry over it"
    );
    let own = one_row_picker("a-model");
    hand_set_model_picker(&own);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(own.clone()),
        "a's own picker, set by hand, is the user's"
    );

    // Over the user's deletion too.
    hand_remove_model_picker();
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    hand_remove_model_picker();
    assert!(
        switch_off_locked(&mut config)
            .expect("switch off")
            .is_some()
    );
    assert_eq!(live_model_picker(), None, "the deletion stands");
    assert!(
        base_env_record().get("top").is_none(),
        "the entry retires over the deletion too"
    );
    hand_set_model_picker(&own);
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    assert_eq!(
        live_model_picker(),
        Some(own),
        "and a's own stays the user's"
    );
}

/// A switch-off over a `~/.clauth/base-env.json` that does not read, with a
/// live picker whose saved value only the record holds, lands and says it
/// could not put it back, leaving the record as it was.
#[test]
fn a_switch_off_over_an_unreadable_record_with_a_live_picker_says_so() {
    let _home = HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_model_picker(&a, "a-model");
    let mut config = crate::profile::load_config().expect("read");
    assert!(switch_profile_locked(&mut config, &b).expect("switch to b"));
    hand_set_model_picker(&one_row_picker("mine"));
    assert!(switch_profile_locked(&mut config, &a).expect("switch to a"));
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    // The parse failure comes off the same read the put-back makes.
    let read_error = crate::profile::read_json_file::<serde_json::Value>(&base_env_path())
        .expect_err("control: the torn record does not parse");
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    assert!(
        switch_off_locked(&mut config)
            .expect("the switch-off lands")
            .is_some()
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record is as it was"
    );
    assert_eq!(
        lines.snapshot(),
        [format!(
            "clauth: switched off, but could not put back the settings.json values a \
             covered: {}: {read_error:#}; the next switch that lands puts them back",
            base_env_refusal()
        )],
        "one line, naming the account and the record's refusal"
    );
}

/// The refusal of a `~/.clauth/base-env.json` that does not read.
fn base_env_refusal() -> String {
    format!(
        "{} holds your own ~/.claude/settings.json values that clauth replaced (env \
         values, model keys, per-model effort levels, the modelPicker); repair it (removing \
         it gives those values up)",
        base_env_path().display()
    )
}

/// An active proxy account's delete decides the live apply's refusals before
/// the irreversible proxy request: a `~/.clauth/base-env.json` that does not
/// read, with a live picker the blank apply must judge, refuses the delete
/// with nothing deleted and no request reaching the proxy.
#[test]
fn a_proxy_delete_with_an_unreadable_record_refuses_before_any_proxy_request() {
    let _home = HomeSandbox::new();
    let (listener, base) = crate::testutil::deaf_listener();
    let port = listener.local_addr().expect("listener addr").port();
    let registry = crate::proxy::registry_path().expect("registry path");
    std::fs::create_dir_all(registry.parent().expect("registry dir")).expect("registry dir");
    std::fs::write(
        &registry,
        format!("[stub]\nport = {port}\nenabled = true\n"),
    )
    .expect("register the proxy");
    crate::proxy::ensure_proxy_token(&crate::proxy::Service::parse("stub").expect("service"))
        .expect("mint the admin token");
    let name = ProfileName::from("px");
    let profile = Profile::new(
        name.to_string(),
        Some(base),
        Some("sk-ant-test".to_string()),
    );
    save_profile(&profile).expect("save the profile");
    let record = crate::profile::ProxyAccount {
        service: crate::proxy::Service::parse("stub").expect("service"),
        account: "acct-1".to_string(),
    };
    crate::profile::write_proxy_record(&name, &record).expect("write the proxy record");
    let state = AppState {
        profiles: vec![name.clone()],
        active_profile: Some(name.clone()),
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("persist the state");
    hand_set_model_picker(&one_row_picker("mine"));
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let mut config = crate::profile::load_config().expect("read the config");

    let rotation = rotation_guard_for_mutation(&name).expect("rotation guard");
    let err = delete_proxy_profile(&mut config, &name, true, &rotation, &record)
        .expect_err("the delete refuses");
    drop(rotation);

    assert_eq!(err.to_string(), base_env_refusal());
    assert!(config.find(&name).is_some(), "the profile stays");
    crate::testutil::assert_nothing_sent(&listener);
}

/// A live apply whose only record need is the account's own `modelPicker`
/// refuses a record it cannot read: the entry the apply would write is the
/// only proof a later switch-away has that the picker is clauth's.
#[test]
fn a_picker_only_apply_refuses_a_record_it_cannot_read() {
    let _home = HomeSandbox::new();
    let path = crate::claude::claude_settings_path().expect("settings path");
    crate::profile::atomic_write(&path, "{}").expect("seed a live settings file");
    let mut profile = Profile::new("a".to_string(), None, None);
    profile.model_picker = Some(crate::profile::ModelPicker {
        replace_built_in: None,
        options: vec![crate::profile::ModelPickerOption {
            model: "a-model".to_string(),
            ..Default::default()
        }],
    });
    std::fs::create_dir_all(crate::profile::clauth_dir().expect("clauth dir"))
        .expect("create ~/.clauth");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");

    let err = crate::claude::apply_profile_to_claude_settings(&profile, &[])
        .expect_err("an unreadable record could hide the picker clauth wrote");
    assert!(format!("{err:#}").contains("base-env.json"), "{err:#}");
    assert_eq!(err.to_string(), base_env_refusal(), "it names the picker");
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the refused apply left the record alone"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read the live file"),
        "{}",
        "the live file is as seeded"
    );

    forget_base_env_record();
    crate::claude::apply_profile_to_claude_settings(&profile, &[])
        .expect("the same apply, no record");
    assert_eq!(
        live_settings().get("modelPicker"),
        Some(&one_row_picker("a-model")),
        "control: the picker lands once the record is readable"
    );
}

/// A live apply whose only record need is the account's own per-model levels
/// refuses a record it cannot read: the entries the apply would write carry
/// the levels back on the next switch-away.
#[test]
fn a_levels_only_apply_refuses_a_record_it_cannot_read() {
    let _home = HomeSandbox::new();
    let path = crate::claude::claude_settings_path().expect("settings path");
    crate::profile::atomic_write(&path, "{}").expect("seed a live settings file");
    let mut profile = Profile::new("a".to_string(), None, None);
    profile
        .model_effort
        .insert("opus".to_string(), "high".to_string());
    std::fs::create_dir_all(crate::profile::clauth_dir().expect("clauth dir"))
        .expect("create ~/.clauth");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");

    let err = crate::claude::apply_profile_to_claude_settings(&profile, &[])
        .expect_err("an unreadable record could hide a level clauth wrote");
    assert!(format!("{err:#}").contains("base-env.json"), "{err:#}");
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the refused apply left the record alone"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read the live file"),
        "{}",
        "the live file is as seeded"
    );

    forget_base_env_record();
    crate::claude::apply_profile_to_claude_settings(&profile, &[])
        .expect("the same apply, no record");
    assert_eq!(
        live_settings()["modelSettings"]["opus"]["effortLevel"],
        serde_json::json!("high"),
        "control: the level lands once the record is readable"
    );
}
