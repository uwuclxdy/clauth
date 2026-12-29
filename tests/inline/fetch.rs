use super::*;
use crate::profile_cache::write_profile_cache;

// 2026-05-17T14:20:00 UTC == 1779027600 epoch seconds.
const BASE_UTC: i64 = 1_779_027_600;

// ── identity-anchor backfill (rides the hourly /profile tier fetch) ──────────
//
// A profile that predates login-time anchor seeding has no `account_id.json`;
// once its stored pair is fully dead, `oauth::try_adopt_live_rotation` cannot
// prove a diverged live login is the same account and the profile wedges in
// `auth_broken` (observed 2026-07-09). The backfill closes that hole while the
// stored token is still alive, at zero extra HTTP.

fn raw_profile(uuid: Option<&str>) -> RawProfile {
    let text = match uuid {
        Some(u) => format!(r#"{{"account":{{"uuid":"{u}"}}}}"#),
        None => r#"{"account":{}}"#.to_string(),
    };
    serde_json::from_str(&text).expect("fixture profile parses")
}

// ── windows_maxed: the `refresh_spent_accounts` fetch-skip predicate ─────────

fn window(util: f64, resets_at: &str) -> UsageWindow {
    UsageWindow {
        utilization: util,
        resets_at: Some(resets_at.to_string()),
    }
}

const FUTURE: &str = "2999-01-01T00:00:00+00:00";
const PAST: &str = "2020-01-01T00:00:00+00:00";

/// A live window at (or past) the 100% cap reads as maxed on either the 5h or
/// the 7d leg; a live 7d cap alone is enough.
#[test]
fn windows_maxed_true_for_a_live_capped_window() {
    let now = BASE_UTC;
    let five_capped = UsageInfo {
        five_hour: Some(window(100.0, FUTURE)),
        ..Default::default()
    };
    assert!(windows_maxed(&five_capped, now), "live 5h at 100% is maxed");

    let seven_capped = UsageInfo {
        seven_day: Some(window(100.0, FUTURE)),
        ..Default::default()
    };
    assert!(
        windows_maxed(&seven_capped, now),
        "live 7d at 100% is maxed"
    );
}

/// Not maxed when the window is below the cap, lapsed (reset already passed, so
/// quota is renewed), or absent — each is a case the fetch must keep polling.
#[test]
fn windows_maxed_false_when_below_cap_or_lapsed_or_absent() {
    let now = BASE_UTC;

    let below = UsageInfo {
        five_hour: Some(window(99.9, FUTURE)),
        ..Default::default()
    };
    assert!(
        !windows_maxed(&below, now),
        "99.9% is still moving, not maxed"
    );

    let lapsed = UsageInfo {
        five_hour: Some(window(100.0, PAST)),
        ..Default::default()
    };
    assert!(
        !windows_maxed(&lapsed, now),
        "a 100% window whose reset has passed has renewed quota",
    );

    assert!(
        !windows_maxed(&UsageInfo::default(), now),
        "a windowless snapshot is never maxed",
    );
}

/// `spent_resume_in_secs` names when a spent account resumes polling: the LATEST
/// reset among the maxed windows, so a maxed weekly (7d) dominates a maxed 5h —
/// the account stays blocked until every maxed window lapses. `None` when not
/// maxed (below-cap or lapsed windows never gate polling).
#[test]
fn spent_resume_in_secs_takes_the_latest_maxed_reset() {
    let now = BASE_UTC;
    // 5h resets sooner than the maxed weekly; the weekly gates, so it wins.
    let five_soon = "2026-05-17T15:20:00Z"; // now + 1h
    let seven_late = "2026-05-24T14:20:00Z"; // now + 7d
    let both = UsageInfo {
        five_hour: Some(window(100.0, five_soon)),
        seven_day: Some(window(100.0, seven_late)),
        ..Default::default()
    };
    assert_eq!(
        spent_resume_in_secs(&both, now),
        Some(7 * 24 * 3600),
        "the maxed weekly reset dominates the sooner maxed 5h reset",
    );

    // Only the 5h is maxed → its reset; a below-cap weekly never gates.
    let five_only = UsageInfo {
        five_hour: Some(window(100.0, five_soon)),
        seven_day: Some(window(40.0, seven_late)),
        ..Default::default()
    };
    assert_eq!(spent_resume_in_secs(&five_only, now), Some(3600));

    // Not maxed anywhere → no resume time (the account still polls normally).
    assert_eq!(spent_resume_in_secs(&UsageInfo::default(), now), None);
    let below = UsageInfo {
        five_hour: Some(window(99.9, FUTURE)),
        ..Default::default()
    };
    assert_eq!(spent_resume_in_secs(&below, now), None);
}

/// The `/profile` read asks about the STORED login: after an install replaced
/// the login, the fetcher's in-memory token is stale, so the read is sent with
/// the stored token (spend-free) and re-anchors to the new account.
#[test]
fn a_profile_read_asks_about_the_stored_login() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p2");
    crate::testutil::register_names(&["p2"]);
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
    crate::profile::save_profile(&profile).expect("save");
    seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("u-a".to_string())),
    );
    let mut state = crate::profile::load_app_state().expect("state");
    state.active_profile = Some("someone-else".into());
    let mut config = crate::profile::AppConfig {
        state,
        profiles: vec![profile],
    };
    crate::actions::overwrite_captured_profile(
        &mut config,
        &name,
        &crate::testutil::profile_id(&name),
        crate::actions::CaptureSnapshot {
            credentials: Some(tok("at-b")),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .expect("install b with no proven uuid");
    assert_eq!(
        load_profile_cache::<String>(&name, ACCOUNT_ID_CACHE_FILE),
        None,
        "precondition: the unproven install removed the anchor"
    );

    // The fetcher still holds at-a; the read must send the STORED at-b and
    // re-anchor to u-b (the account at-b authenticates as).
    let (base, handle) = serve_endpoints_raw(1, |_path, _i| {
        (200, r#"{"account":{"uuid":"u-b"}}"#.to_string())
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);
    let _ = fetch_profile_plan(
        &name,
        "at-a",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    );
    let seen = handle.join().expect("join stub");
    let bearer = seen
        .iter()
        .find_map(|r| crate::testutil::request_header(r, "authorization"));
    assert_eq!(
        bearer.as_deref(),
        Some("Bearer at-b"),
        "the /profile read is sent with the stored token, not the fetcher's stale one"
    );
    assert_eq!(
        load_profile_cache::<String>(&name, ACCOUNT_ID_CACHE_FILE).as_deref(),
        Some("u-b"),
        "the read re-anchors to the new account"
    );
}

/// A replacement that changes the uuid is logged with both values (`{:?}` each).
#[test]
fn a_differing_account_replacement_logs_both_values() {
    use crate::profile_cache::load_profile_cache;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("acme"));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-live".to_string())),
    );

    let sink = crate::logline::LogLines::new();
    let _capture = sink.capture_here();
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-later")),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-later"),
        "precondition: the replacement landed"
    );
    assert_eq!(
        sink.snapshot(),
        vec![
            "clauth: acme: identity anchor AccountId(\"uuid-live\") -> AccountId(\"uuid-later\")"
                .to_string()
        ],
        "a differing-account replacement logs both values"
    );
}

/// A first fill (no prior anchor) logs nothing — the replacement line names two
/// values and must not fire when there was no old value.
#[test]
fn a_first_fill_logs_no_replacement_line() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("acme"));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");

    let sink = crate::logline::LogLines::new();
    let _capture = sink.capture_here();
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-live")),
    );
    assert!(
        sink.snapshot().is_empty(),
        "a first fill logs no replacement line"
    );
}

/// A failed anchor write logs its failure line alone, never a replacement line
/// for a transition that did not land.
/// A store that moves MID-read is refused by the production ride-along's
/// stored-token guard: a concurrent install rewrites `credentials.json` and drops
/// the anchor while the `/profile` round trip is in flight, so the body (for the
/// displaced token) must write no anchor and stamp no tier.
#[test]
fn a_store_moved_mid_read_writes_no_anchor() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("midread");
    crate::testutil::register_names(&["midread"]);
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-a".to_string(),
            refresh_token: Some("rt-a".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let dir = crate::profile::profile_dir(&name).expect("dir");
    let (base, handle) = serve_endpoints_raw(1, move |_path, _i| {
        let mut b = serde_json::json!({"claudeAiOauth": {}});
        b["claudeAiOauth"]["accessToken"] = "at-b".into();
        b["claudeAiOauth"]["refreshToken"] = "rt-b".into();
        std::fs::write(
            dir.join("credentials.json"),
            serde_json::to_vec(&b).expect("creds json"),
        )
        .expect("install b mid-read");
        let _ = std::fs::remove_file(dir.join(ACCOUNT_ID_CACHE_FILE));
        (200, r#"{"account":{"uuid":"uuid-a"}}"#.to_string())
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);
    let _ = fetch_profile_plan(
        &name,
        "at-a",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    );
    handle.join().expect("join stub");
    assert_eq!(
        load_profile_cache::<String>(&name, ACCOUNT_ID_CACHE_FILE),
        None,
        "a body for a token the store no longer holds writes nothing"
    );
}

/// A failed anchor write (the off-roster skip, the same `!landed` branch an
/// ENOSPC takes) leaves the profile UNANCHORED, never on the displaced account:
/// the write runs first and the removal only on a failed write, so a removable
/// old anchor is gone when the new write fails, and the log is exactly the
/// failure line.
#[test]
fn a_failed_reconcile_write_leaves_no_displaced_anchor() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("offroster");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-off".to_string(),
            refresh_token: Some("rt-off".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    std::fs::write(dir.join(ACCOUNT_ID_CACHE_FILE), br#""uuid-displaced""#).expect("seed anchor");
    let sink = crate::logline::LogLines::new();
    let _capture = sink.capture_here();
    reconcile_identity_anchor(&name, "at-off", &raw_profile(Some("uuid-new")));
    assert_eq!(
        load_profile_cache::<String>(&name, ACCOUNT_ID_CACHE_FILE),
        None,
        "a failed write leaves the profile unanchored, never on the displaced account"
    );
    assert_eq!(
        sink.snapshot(),
        vec!["clauth: offroster: could not write the identity anchor".to_string()],
        "the failed write logs its failure line alone"
    );
}

/// A failed seed write (the off-roster skip, the same `!landed` branch an
/// ENOSPC takes) leaves the profile UNANCHORED, never on the displaced account:
/// the write runs first and the removal only on a failed write, so a removable
/// old anchor is gone when the new write fails.
#[test]
fn a_failed_seed_write_leaves_no_displaced_anchor() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("offroster");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-off".to_string(),
            refresh_token: Some("rt-off".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    std::fs::write(dir.join(ACCOUNT_ID_CACHE_FILE), br#""uuid-old""#).expect("seed anchor");

    seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("uuid-new".to_string())),
    );
    assert_eq!(
        load_profile_cache::<String>(&name, ACCOUNT_ID_CACHE_FILE),
        None,
        "a failed seed leaves the profile unanchored, never on the old account"
    );
}

/// A failed anchor write (both the removal and the write fail on a read-only
/// dir) logs the failure line, never a replacement line for a transition that
/// did not land.
#[cfg(unix)]
#[test]
fn a_failed_reconcile_write_logs_only_the_failure() {
    use std::os::unix::fs::PermissionsExt;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("acme"));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-live".to_string())),
    );
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
        .expect("profile dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("ro");

    let sink = crate::logline::LogLines::new();
    let _capture = sink.capture_here();
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-later")),
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("rw");
    assert_eq!(
        sink.snapshot(),
        vec![
            "clauth: acme: could not remove its account_id.json cache: Permission denied \
             (os error 13)"
                .to_string(),
            "clauth: acme: could not write the identity anchor".to_string(),
        ],
        "a failed write logs its failure line, never a replacement line"
    );
}

/// A body for the SAME account writes nothing: the anchor file is not rewritten
/// (inode kept), so a same-account read never churns the anchor.
#[cfg(unix)]
#[test]
fn a_same_account_read_leaves_the_anchor_file_untouched() {
    use std::os::unix::fs::MetadataExt;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("acme"));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let anchor_path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from("acme"),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
    )
    .expect("anchor path");
    let ino_before = std::fs::metadata(&anchor_path).expect("anchor meta").ino();

    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-a")),
    );

    assert_eq!(
        std::fs::metadata(&anchor_path).expect("anchor meta").ino(),
        ino_before,
        "a same-account read writes nothing"
    );
}

/// A failed `/profile` read (the HTTP leg) changes nothing: the reconcile never
/// runs, so the anchor is kept and retried at the next refresh.
#[test]
fn a_failed_profile_read_keeps_the_anchor() {
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("failed-read");
    crate::testutil::register_names(&["failed-read"]);
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-a".to_string(),
            refresh_token: Some("rt-a".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    crate::usage::seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );

    let (base, handle) = serve_endpoints_raw(1, |_p, _i| (500, String::new()));
    let _sandbox = EndpointSandbox::new(&_home, &base);
    let _ = fetch_profile_plan(
        &name,
        "at-a",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    );
    handle.join().expect("join stub");

    assert_eq!(
        load_profile_cache::<String>(&name, crate::profile_cache::ACCOUNT_ID_CACHE_FILE).as_deref(),
        Some("uuid-a"),
        "a failed /profile read keeps the anchor"
    );
}

#[test]
fn identity_anchor_reconciles_the_stored_logins_account() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);
    // The reconcile only writes while the token the body answered for is still
    // the stored one, so the test stores that token first.
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("acme"));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-acme".to_string(),
            refresh_token: Some("rt-acme".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");

    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-live")),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-live"),
        "a missing anchor is written from the parsed /profile response"
    );

    // A body whose account DIFFERS from the anchor replaces it — the read is
    // the authority and repairs a wrong anchor.
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-later")),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-later"),
        "a differing account replaces the anchor"
    );

    // A body for the SAME account writes nothing.
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "at-acme",
        &raw_profile(Some("uuid-later")),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-later"),
        "a same-account read writes nothing"
    );
}

// ── #80 backfill: the poll stamps a missing tier through the /profile leg ────
//
// The identity anchor above rides the same body; the tier backfill is its
// store-writing sibling (decision 1 of the #80 review): a chain minted before
// the login-time stamp picks the tier up on the first hourly `/profile` pull
// whose token matches the stored one.

/// The full leg: `/profile` answers with the org's raw tier and the plan, the
/// stored chain holds the token the body answered for — the tier rides the
/// same response into `credentials.json`. The tier value is fixture-only, so a
/// plant hardcoding a plausible tier at the stamp call cannot ride through
/// (the stored value must equal the body's). A second forced pull, even with
/// a different polled tier, rewrites nothing.
#[test]
fn the_poll_backfills_the_tier_through_the_profile_leg() {
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = "feed-leg";
    crate::testutil::register_names(&[name]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-poll".into(),
            refresh_token: Some("rt-poll".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");

    let (base, handle) = serve_endpoints_raw(2, move |_path, i| {
        let tier = if i == 0 {
            "default_claude_max_50x"
        } else {
            "default_claude_max_20x"
        };
        (
            200,
            format!(
                r#"{{"organization":{{"organization_type":"claude_team","rate_limit_tier":"{tier}"}}}}"#
            ),
        )
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);

    let name = crate::profile::ProfileName::from(name);
    let plan = fetch_profile_plan(
        &name,
        "at-poll",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    )
    .expect("the /profile leg parses");
    assert!(
        matches!(plan.tier, PlanTier::Team),
        "the plan still maps alongside the backfill"
    );

    let cred_path = crate::profile::profile_subpath(&name, "credentials.json").expect("cred path");
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    assert_eq!(
        stored["claudeAiOauth"]["rateLimitTier"], "default_claude_max_50x",
        "the tier rides the same /profile body into the stored chain, verbatim"
    );
    let before = std::fs::read(&cred_path).expect("read store");

    fetch_profile_plan(
        &name,
        "at-poll",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    )
    .expect("second pull");
    assert_eq!(
        std::fs::read(&cred_path).expect("read store"),
        before,
        "the already-stamped chain is never rewritten"
    );

    let seen = handle.join().expect("join stub");
    assert_eq!(seen.len(), 2, "two /profile pulls, two calls");
    for raw in &seen {
        assert_eq!(
            crate::testutil::request_path(raw),
            "/api/oauth/profile",
            "the leg hits /profile and nothing else"
        );
    }
}

/// A corrupt store (a hand-edit, a foreign writer) makes the ride-along's
/// stored-token guard refuse, so no backfill write is attempted — the leg still
/// hands back the plan, and the store bytes are left as they were for the
/// operator's own recovery.
#[test]
fn a_corrupt_store_refuses_the_ride_along_without_failing_the_fetch() {
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = "feed-corrupt";
    crate::testutil::register_names(&[name]);
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-poll".into(),
            refresh_token: Some("rt-poll".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save profile");
    let cred_path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json",
    )
    .expect("cred path");
    std::fs::write(&cred_path, b"not json at all").expect("corrupt the store");

    let (base, handle) = serve_endpoints_raw(1, |_path, _i| {
        (
            200,
            r#"{"organization":{"organization_type":"claude_team","rate_limit_tier":"default_claude_max_50x"}}"#
                .to_string(),
        )
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);

    let name = crate::profile::ProfileName::from(name);
    let plan = fetch_profile_plan(
        &name,
        "at-poll",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    )
    .expect("the /profile leg parses");
    assert!(
        matches!(plan.tier, PlanTier::Team),
        "a corrupt store never fails the fetch"
    );
    assert_eq!(
        std::fs::read(&cred_path).expect("read store"),
        b"not json at all",
        "the corrupt store is left byte-identical for the operator's recovery"
    );
    handle.join().expect("join stub");
}

#[test]
fn identity_anchor_refuses_blank_or_absent_uuid() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();

    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "unused",
        &raw_profile(None),
    );
    reconcile_identity_anchor(
        &crate::profile::ProfileName::from("acme"),
        "unused",
        &raw_profile(Some("  ")),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "no anchor may be minted from an absent or blank uuid"
    );
}

// ── login /profile probe (one request, both values) ──────────────────────────
//
// `clauth login` used to hit /profile TWICE ~5s apart with the same fresh token:
// once for the tier, once for the uuid, each discarding what the other wanted.

/// A `/profile` body carrying any combination of the two values the login reads.
fn login_body(uuid: Option<&str>, max: bool) -> RawProfile {
    let account = match uuid {
        Some(u) => format!(r#"{{"uuid":"{u}","has_claude_max":{max}}}"#),
        None => format!(r#"{{"has_claude_max":{max}}}"#),
    };
    serde_json::from_str(&format!(r#"{{"account":{account}}}"#)).expect("fixture profile parses")
}

#[test]
fn one_login_body_yields_both_the_tier_and_the_uuid() {
    let probe = login_profile_from_raw(login_body(Some("uuid-live"), true));
    assert_eq!(
        probe.subscription_type.as_deref(),
        Some("max"),
        "the tier the login stamps onto the mint"
    );
    assert_eq!(
        probe.account_uuid.as_deref(),
        Some("uuid-live"),
        "the identity the login anchors — from the SAME body, not a second request"
    );
}

/// Every tier the login can stamp maps to the exact string Claude Code stores in
/// `subscriptionType`. The arms are a hand-written match, so a table over all of
/// them is what keeps a future edit from silently renaming one.
#[test]
fn every_tier_maps_to_the_string_claude_code_stores() {
    let body = |json: &str| -> Option<String> {
        let raw: RawProfile = serde_json::from_str(json).expect("fixture profile parses");
        login_profile_from_raw(raw).subscription_type
    };
    assert_eq!(
        body(r#"{"account":{"has_claude_max":true}}"#).as_deref(),
        Some("max")
    );
    assert_eq!(
        body(r#"{"account":{"has_claude_pro":true}}"#).as_deref(),
        Some("pro")
    );
    assert_eq!(
        body(r#"{"organization":{"organization_type":"claude_team"}}"#).as_deref(),
        Some("team")
    );
    assert_eq!(
        body(r#"{"organization":{"organization_type":"claude_enterprise"}}"#).as_deref(),
        Some("enterprise")
    );
    assert_eq!(
        body(r#"{"organization":{"organization_type":"claude_free"}}"#).as_deref(),
        Some("free")
    );
    assert_eq!(
        body(r#"{"account":{}}"#),
        None,
        "an unrecognized tier stamps nothing — the usage poll re-derives it"
    );
}

#[test]
fn a_login_body_without_a_uuid_still_yields_the_tier() {
    let probe = login_profile_from_raw(login_body(None, true));
    assert_eq!(probe.subscription_type.as_deref(), Some("max"));
    assert_eq!(
        probe.account_uuid, None,
        "no identity to anchor, but the tier still stands"
    );
}

#[test]
fn a_login_body_without_a_tier_still_yields_the_uuid() {
    let probe = login_profile_from_raw(login_body(Some("uuid-live"), false));
    assert_eq!(
        probe.subscription_type, None,
        "an unrecognized tier is None, exactly as the old probe reported it"
    );
    assert_eq!(
        probe.account_uuid.as_deref(),
        Some("uuid-live"),
        "one absent value must not suppress the other"
    );
}

#[test]
fn a_login_bodys_blank_uuid_reads_as_no_identity() {
    // Same contract as `fetch_account_uuid`: two blanks comparing equal must
    // never prove two tokens are the same account.
    assert_eq!(
        login_profile_from_raw(login_body(Some("   "), true)).account_uuid,
        None
    );
    assert_eq!(
        login_profile_from_raw(login_body(Some(""), true)).account_uuid,
        None
    );
}

/// The organization's raw `rate_limit_tier` rides the same body. Claude Code
/// stamps it verbatim as `claudeAiOauth.rateLimitTier` and reads it back at
/// startup as a flag-targeting attribute (#78), so the login must carry it
/// exactly as served — no mapping, no normalization beyond a trim-then-blank
/// check.
#[test]
fn a_login_body_yields_the_organizations_rate_limit_tier_verbatim() {
    let body = |json: &str| -> LoginProfile {
        let raw: RawProfile = serde_json::from_str(json).expect("fixture profile parses");
        login_profile_from_raw(raw)
    };
    let probe = body(
        r#"{"account":{"uuid":"uuid-live"},"organization":{"organization_type":"claude_team","rate_limit_tier":"default_claude_max_5x"}}"#,
    );
    assert_eq!(probe.subscription_type.as_deref(), Some("team"));
    assert_eq!(
        probe.rate_limit_tier.as_deref(),
        Some("default_claude_max_5x"),
        "the tier is the org's raw string, exactly as Claude Code would store it"
    );
    assert_eq!(probe.account_uuid.as_deref(), Some("uuid-live"));
    assert_eq!(
        body(r#"{"organization":{"organization_type":"claude_team"}}"#).rate_limit_tier,
        None,
        "an absent tier stamps nothing"
    );
    assert_eq!(
        body(r#"{"organization":{"organization_type":"claude_team","rate_limit_tier":"  "}}"#)
            .rate_limit_tier,
        None,
        "a blank tier is shape drift, not a tier"
    );
}

#[test]
fn a_login_anchor_overwrites_the_previous_account() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);

    seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-first".to_string())),
    );
    // The reauth-onto-a-DIFFERENT-account case: `clauth login` is the
    // authoritative (re)seeder, so unlike the ride-along backfill it must
    // replace the anchor rather than keep proving the old identity.
    seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-second".to_string())),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-second"),
        "a login re-seeds the anchor unconditionally"
    );
}

#[test]
fn a_login_with_no_proven_uuid_removes_the_anchor() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["acme"]);

    // A failed probe (`None`) or shape drift must never mint an anchor…
    seed_login_anchor(&crate::profile::ProfileName::from("acme"), None);
    seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("  ".to_string())),
    );
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "no anchor may be minted from an absent or blank uuid"
    );

    // …and it removes a good one too: an install with no proven uuid must not
    // leave the old account's anchor vouching for the new login. The next
    // `/profile` read backfills it from the new login's own body.
    seed_login_anchor(
        &crate::profile::ProfileName::from("acme"),
        Some(&crate::profile::AccountId::from("uuid-good".to_string())),
    );
    seed_login_anchor(&crate::profile::ProfileName::from("acme"), None);
    assert_eq!(
        load_profile_cache::<String>(
            &crate::profile::ProfileName::from("acme"),
            ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "a login with no proven uuid removes the existing anchor"
    );
}

// ── canceled subscription: parse + the /usage-429 decouple ───────────────────
//
// Ground truth captured 2026-07-20 (CC 2.1.215) via mitmproxy: a canceled Pro
// account returns /profile 200 with `organization_type:"claude_free"` +
// `subscription_status:"canceled"` while /usage 429s on every tick. The active
// control (filip3) stays `claude_pro`/`trialing`. These pin the exact shapes.

/// A `/profile` whose status happens to spell clauth's own word for an
/// organization's refusal is no such refusal: only the usage probe's landing
/// writes it, so the walks never skip an account off a status `/profile` sent.
#[test]
fn a_profile_status_spelling_the_org_refusal_reads_as_none() {
    let raw: RawProfile = serde_json::from_str(&format!(
        r#"{{"account":{{"has_claude_pro":true,"has_claude_max":false}},
            "organization":{{"organization_type":"claude_pro","subscription_status":"{}"}}}}"#,
        crate::usage::ORG_REFUSED_STATUS
    ))
    .expect("fixture parses");
    let plan = plan_from_profile(&raw);
    assert!(!plan.is_org_refused());
    assert!(!plan.refuses_service());
}

/// `plan_from_profile` reads BOTH the tier (a canceled Pro drops to Free) and the
/// precise canceled status off the real captured bodies, and keeps a canceled
/// subscription distinct from a never-subscribed free account.
#[test]
fn plan_from_profile_reads_tier_and_canceled_status() {
    // canceled account (filip/filip2 on the wire).
    let canceled: RawProfile = serde_json::from_str(
        r#"{"account":{"has_claude_pro":false,"has_claude_max":false},
            "organization":{"organization_type":"claude_free","subscription_status":"canceled",
                            "billing_type":"none","rate_limit_tier":"default_claude_ai"}}"#,
    )
    .expect("canceled fixture parses");
    let plan = plan_from_profile(&canceled);
    assert_eq!(
        plan.tier,
        PlanTier::Free,
        "a canceled Pro reads as the Free tier"
    );
    assert!(
        plan.is_canceled(),
        "subscription_status canceled is observed"
    );

    // active control (filip3): claude_pro / trialing.
    let active: RawProfile = serde_json::from_str(
        r#"{"account":{"has_claude_pro":true,"has_claude_max":false},
            "organization":{"organization_type":"claude_pro","subscription_status":"trialing",
                            "billing_type":"stripe_subscription","rate_limit_tier":"default_claude_ai"}}"#,
    )
    .expect("active fixture parses");
    let plan = plan_from_profile(&active);
    assert_eq!(plan.tier, PlanTier::Pro);
    assert!(
        !plan.is_canceled(),
        "a trialing Pro account is not canceled"
    );

    // A genuine, never-subscribed free account (no status field) is Free but
    // NOT canceled — the two must stay distinguishable.
    let free: RawProfile =
        serde_json::from_str(r#"{"organization":{"organization_type":"claude_free"}}"#)
            .expect("free fixture parses");
    let plan = plan_from_profile(&free);
    assert_eq!(plan.tier, PlanTier::Free);
    assert!(
        !plan.is_canceled(),
        "an absent status is never read as canceled"
    );
}

/// `/profile`'s `account.email` (the field Claude Code's own profile fetch maps
/// to its `emailAddress`) caches inside the plan, trimmed and paired with the
/// same body's `account.uuid`; a blank, null or absent value on either side is
/// shape drift, never an address, and caches as none.
#[test]
fn plan_from_profile_caches_the_account_email_blank_filtered() {
    let pair = |address: &str, account: &str| {
        Some(AccountEmail {
            address: address.to_string(),
            account: crate::profile::AccountId::from(account),
        })
    };
    let cases = [
        (
            r#"{"account":{"uuid":"u-1","email":"cloudy@example.com"}}"#,
            pair("cloudy@example.com", "u-1"),
            "a plain address",
        ),
        (
            r#"{"account":{"uuid":" u-1 ","email":"  cloudy@example.com \n"}}"#,
            pair("cloudy@example.com", "u-1"),
            "padded values trim",
        ),
        (
            r#"{"account":{"uuid":"u-1","email":"   "}}"#,
            None,
            "a blank address",
        ),
        (
            r#"{"account":{"uuid":"u-1","email":""}}"#,
            None,
            "an empty address",
        ),
        (
            r#"{"account":{"uuid":"u-1","email":null}}"#,
            None,
            "a null address",
        ),
        (r#"{"account":{"uuid":"u-1"}}"#, None, "no email field"),
        (
            r#"{"account":{"email":"cloudy@example.com"}}"#,
            None,
            "no uuid to pair it with",
        ),
        (
            r#"{"account":{"uuid":"  ","email":"cloudy@example.com"}}"#,
            None,
            "a blank uuid",
        ),
        ("{}", None, "no account object"),
    ];
    for (body, expected, case) in cases {
        let profile: RawProfile = serde_json::from_str(body).expect("fixture parses");
        assert_eq!(plan_from_profile(&profile).email, expected, "{case}");
    }
}

/// A plan with no email writes no `email` key, so the usage cache and history
/// lines of an account `/profile` reports no address for keep the shape they
/// had before the field existed; a cache written before it parses as none.
#[test]
fn a_plan_without_an_email_keeps_its_cache_shape() {
    let plan = PlanInfo {
        tier: PlanTier::Pro,
        ..PlanInfo::default()
    };
    assert_eq!(
        serde_json::to_string(&plan).expect("plan serializes"),
        r#"{"tier":"Pro"}"#,
        "no email key on a plan without one"
    );
    let old: PlanInfo = serde_json::from_str(r#"{"tier":"Pro","subscription_status":"active"}"#)
        .expect("a pre-email cache parses");
    assert_eq!(old.email, None, "a pre-email cache carries no address");
}

/// The load-bearing decouple: when `/usage` 429s, `assemble_usage` STILL runs the
/// `/profile` leg and the error carries the FRESHLY observed plan — never the
/// stale prior one. Without this a canceled account (whose `/usage` 429s forever)
/// stays frozen on its cached Pro tier. A skipped leg (TTL) carries no plan, so
/// the scheduler doesn't re-persist on every masked tick.
#[test]
fn a_usage_429_still_surfaces_a_freshly_fetched_plan() {
    let prev_pro = PlanInfo {
        tier: PlanTier::Pro,
        plan_display_name: None,
        subscription_status: None,
        codex_plan: None,
        email: None,
    };
    let canceled = PlanInfo {
        tier: PlanTier::Free,
        plan_display_name: None,
        subscription_status: Some("canceled".to_string()),
        codex_plan: None,
        email: None,
    };

    // /profile observed canceled this tick → the 429 carries canceled, not Pro.
    let out = assemble_usage(
        Err(FetchError::RateLimited {
            retry_after: None,
            plan: None,
        }),
        Some(prev_pro.clone()),
        || Some(canceled.clone()),
    );
    match out {
        Err(FetchError::RateLimited { plan: Some(p), .. }) => {
            assert_eq!(p.tier, PlanTier::Free, "the 429 surfaces the Free tier");
            assert!(
                p.is_canceled(),
                "and the canceled state, not the stale prior Pro"
            );
        }
        _ => panic!("a 429 must carry the freshly fetched canceled plan"),
    }

    // /profile skipped this tick (hourly TTL) → the 429 carries NO plan; the
    // stale prior plan is never smuggled onto the error.
    let out = assemble_usage(
        Err(FetchError::RateLimited {
            retry_after: None,
            plan: None,
        }),
        Some(prev_pro.clone()),
        || None,
    );
    assert!(
        matches!(out, Err(FetchError::RateLimited { plan: None, .. })),
        "a skipped /profile leg carries no plan — the prior one is not smuggled in",
    );
}

/// The `/usage` body of a plan with no 5h limit, trimmed from a real capture
/// (2026-10-31): `five_hour` is null and `limits[]` holds no `session` entry.
const NO_FIVE_HOUR_BODY: &str = r#"{
  "five_hour": null,
  "seven_day": {"utilization": 1.0, "resets_at": "2026-11-07T16:00:00.207828+00:00"},
  "limits": [
    {"kind": "weekly_all", "group": "weekly", "percent": 1, "resets_at": "2026-11-07T16:00:00.207828+00:00", "scope": null, "is_active": true},
    {"kind": "weekly_scoped", "group": "weekly", "percent": 0, "resets_at": "2026-11-07T16:00:00+00:00", "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null}, "is_active": false}
  ]
}"#;

#[test]
fn a_body_with_no_five_hour_window_marks_the_plan_as_having_no_five_hour_limit() {
    let info = assemble_usage(Ok(NO_FIVE_HOUR_BODY.to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(info.five_hour.is_none(), "no 5h window is invented");
    assert!(
        info.no_five_hour_limit,
        "a null five_hour with no session limit marks the plan as having no 5h limit"
    );
    assert_eq!(
        info.seven_day.as_ref().map(|w| w.utilization),
        Some(1.0),
        "the weekly window still reads"
    );
}

#[test]
fn an_idle_five_hour_window_is_not_a_missing_one() {
    // An idle account's window: 0% with a reset ~5h ahead, as `limits[]` sends it.
    let idle = r#"{
      "five_hour": {"utilization": 0.0, "resets_at": "2026-10-31T21:00:00+00:00"},
      "seven_day": {"utilization": 3.0, "resets_at": "2026-11-07T16:00:00+00:00"},
      "limits": [
        {"kind": "session", "percent": 0, "resets_at": "2026-10-31T21:00:00+00:00"},
        {"kind": "weekly_all", "percent": 3, "resets_at": "2026-11-07T16:00:00+00:00"}
      ]
    }"#;
    let info = assemble_usage(Ok(idle.to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(
        !info.no_five_hour_limit,
        "a 0% session window is a 5h limit"
    );
    assert_eq!(info.five_hour.as_ref().map(|w| w.utilization), Some(0.0));

    // The legacy shape: a top-level five_hour object and no limits[] at all.
    let legacy = r#"{
      "five_hour": {"utilization": 12.0, "resets_at": "2026-10-31T21:00:00+00:00"},
      "seven_day": {"utilization": 3.0, "resets_at": "2026-11-07T16:00:00+00:00"}
    }"#;
    let info = assemble_usage(Ok(legacy.to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(
        !info.no_five_hour_limit,
        "a legacy five_hour object is a 5h limit"
    );

    // A session limit with the top-level field null still counts.
    let session_only = r#"{
      "five_hour": null,
      "limits": [{"kind": "session", "percent": 40, "resets_at": "2026-10-31T21:00:00+00:00"}]
    }"#;
    let info = assemble_usage(Ok(session_only.to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(
        !info.no_five_hour_limit,
        "a session limit alone is a 5h limit"
    );

    // A body naming no window at all says nothing about the plan.
    let info = assemble_usage(Ok("{}".to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(
        !info.no_five_hour_limit,
        "a body with no weekly window either is no evidence of a plan without a 5h limit"
    );
}

/// The verdict keys on any weekly window, not on the aggregate one: a body
/// whose only weekly limits are per-model (`weekly_scoped`) entries still says
/// the plan has no 5h limit.
#[test]
fn a_body_with_only_a_scoped_weekly_window_marks_the_plan_as_having_no_five_hour_limit() {
    let scoped_only = r#"{
      "five_hour": null,
      "limits": [
        {"kind": "weekly_scoped", "group": "weekly", "percent": 0, "resets_at": "2026-11-07T16:00:00+00:00", "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null}, "is_active": true}
      ]
    }"#;
    let info = assemble_usage(Ok(scoped_only.to_string()), None, || None)
        .unwrap_or_else(|_| panic!("the body parses"));
    assert!(info.five_hour.is_none(), "no 5h window is invented");
    assert!(
        info.seven_day.is_none(),
        "the body sends no aggregate weekly window"
    );
    assert_eq!(
        info.weekly_scoped.len(),
        1,
        "the per-model weekly window still reads"
    );
    assert!(
        info.no_five_hour_limit,
        "a per-model weekly window is a weekly window: the plan has no 5h limit"
    );
}

/// GH #192: an idle Team account sends `five_hour: null` beside a weekly window
/// while it holds 5h windows at other times, so that body never marks a Team
/// plan — whether the plan is the one `/profile` just fetched or the previous
/// landing's — and no 5h window is invented for it.
#[test]
fn a_team_idle_body_never_marks_the_plan_and_invents_no_window() {
    let team = || PlanInfo {
        tier: PlanTier::Team,
        ..Default::default()
    };
    for (label, assembled) in [
        (
            "fresh profile plan",
            assemble_usage(Ok(NO_FIVE_HOUR_BODY.to_string()), None, || Some(team())),
        ),
        (
            "previous plan",
            assemble_usage(Ok(NO_FIVE_HOUR_BODY.to_string()), Some(team()), || None),
        ),
    ] {
        let info = assembled.unwrap_or_else(|_| panic!("{label}: the body parses"));
        assert!(
            !info.no_five_hour_limit,
            "{label}: an idle Team body never marks the plan"
        );
        assert!(
            info.five_hour.is_none(),
            "{label}: no 5h window is invented for the idle Team account"
        );
        assert_eq!(
            info.seven_day.as_ref().map(|w| w.utilization),
            Some(1.0),
            "{label}: the weekly window still reads"
        );
        assert_eq!(
            info.plan.as_ref().map(|p| &p.tier),
            Some(&PlanTier::Team),
            "{label}: the landing keeps the Team plan"
        );
    }
}

/// The mark is a field of the stored body, so it rides `usage_cache.json`'s
/// serde: a marked entry round-trips marked, and an unmarked one writes no key
/// at all (a cold cache file never grows a false verdict).
#[test]
fn a_marked_usage_info_round_trips_through_the_cache_serde_and_an_unmarked_one_writes_no_key() {
    let marked = UsageInfo {
        no_five_hour_limit: true,
        ..Default::default()
    };
    let json = serde_json::to_value(&marked).expect("a marked body serializes");
    assert_eq!(
        json.get("no_five_hour_limit"),
        Some(&serde_json::Value::Bool(true)),
        "a marked body writes the key: {json}"
    );
    let back: UsageInfo = serde_json::from_value(json).expect("a marked body parses");
    assert!(back.no_five_hour_limit, "the mark survives the round trip");

    let json = serde_json::to_value(UsageInfo::default()).expect("an unmarked body serializes");
    assert!(
        json.get("no_five_hour_limit").is_none(),
        "an unmarked body writes no key: {json}"
    );
    let back: UsageInfo = serde_json::from_value(json).expect("an unmarked body parses");
    assert!(!back.no_five_hour_limit, "an absent key reads unmarked");
}

#[test]
fn short_label_drops_claude_prefix() {
    assert_eq!(PlanTier::Max(None).short_label().as_deref(), Some("Max"));
    assert_eq!(PlanTier::Pro.short_label().as_deref(), Some("Pro"));
    // an unknown tier carries no label so the MCP omits it entirely.
    assert_eq!(PlanTier::Unknown.short_label(), None);
}

/// The wire still sends `claude_max` + `default_claude_max_20x` for the plan
/// this label names Ultra, and `_5x` for the one it names Max.
#[test]
fn the_twenty_x_max_tier_reads_as_ultra() {
    assert_eq!(
        PlanTier::Max(Some(20)).short_label().as_deref(),
        Some("Ultra")
    );
    assert_eq!(
        PlanTier::Max(Some(20)).display().as_deref(),
        Some("Claude Ultra")
    );
}

#[test]
fn the_five_x_max_tier_reads_as_max() {
    assert_eq!(PlanTier::Max(Some(5)).short_label().as_deref(), Some("Max"));
    assert_eq!(
        PlanTier::Max(Some(5)).display().as_deref(),
        Some("Claude Max")
    );
    assert_eq!(PlanTier::Max(None).display().as_deref(), Some("Claude Max"));
}

/// Only the two renamed multipliers move; any other figure the wire sends
/// keeps naming itself.
#[test]
fn another_max_multiplier_keeps_its_figure() {
    assert_eq!(
        PlanTier::Max(Some(50)).short_label().as_deref(),
        Some("Max 50x")
    );
    assert_eq!(
        PlanTier::Max(Some(50)).display().as_deref(),
        Some("Claude Max 50x")
    );
}

#[test]
fn an_ultra_organization_classifies_as_ultra() {
    assert_eq!(
        PlanTier::from_profile(
            Some("claude_ultra"),
            false,
            false,
            Some("default_claude_ultra")
        ),
        PlanTier::Ultra
    );
    assert_eq!(PlanTier::Ultra.short_label().as_deref(), Some("Ultra"));
    assert_eq!(PlanTier::Ultra.display().as_deref(), Some("Claude Ultra"));
}

#[test]
fn an_ultra_token_stamp_classifies_as_ultra() {
    assert_eq!(
        PlanTier::from_subscription_type(Some("ultra")),
        PlanTier::Ultra
    );
}

/// Claude Code 2.1.314 maps no `claude_ultra` organization to a
/// `subscriptionType` (its map holds max, pro, enterprise and team only), so a
/// login mints no stamp Claude Code would not mint itself.
#[test]
fn an_ultra_login_classifies_its_plan_and_mints_no_subscription_stamp() {
    let raw: RawProfile = serde_json::from_str(
        r#"{"account":{"uuid":"uuid-ultra","has_claude_max":false,"has_claude_pro":false},
            "organization":{"organization_type":"claude_ultra","rate_limit_tier":"default_claude_ultra"}}"#,
    )
    .expect("fixture parses");
    let probe = login_profile_from_raw(raw);
    assert_eq!(probe.plan.tier, PlanTier::Ultra);
    assert_eq!(probe.subscription_type, None);
    assert_eq!(
        probe.rate_limit_tier.as_deref(),
        Some("default_claude_ultra"),
        "the raw tier still rides through verbatim"
    );
}

fn max_body_named(display_name: &str) -> RawProfile {
    serde_json::from_value(serde_json::json!({
        "organization": {
            "organization_type": "claude_max",
            "rate_limit_tier": "default_claude_max_5x",
            "plan_display_name": display_name,
        }
    }))
    .expect("fixture parses")
}

/// The server's own plan name outranks the local map, on both label forms.
#[test]
fn the_server_plan_name_wins_over_the_local_map() {
    let plan = plan_from_profile(&max_body_named("Ultra Lite"));
    assert_eq!(plan.tier, PlanTier::Max(Some(5)));
    assert_eq!(plan.short_label().as_deref(), Some("Ultra Lite"));
    assert_eq!(plan.display().as_deref(), Some("Claude Ultra Lite"));
}

/// The name Claude Code accepts: 1 to 40 characters, letters and digits at
/// both ends (a `+` may also end it), letters, digits, space, `.`, `+` and `-`
/// between.
#[test]
fn a_server_plan_name_at_the_validators_edges_is_kept() {
    let forty = "A".repeat(40);
    for name in [
        "U",
        "Max 20x",
        "Pro+",
        "Ultra 2.0",
        "Team-Plus",
        "Ültra",
        forty.as_str(),
    ] {
        let plan = plan_from_profile(&max_body_named(name));
        assert_eq!(
            plan.short_label().as_deref(),
            Some(name),
            "{name:?} is a valid plan name"
        );
        assert_eq!(
            plan.display(),
            Some(format!("Claude {name}")),
            "{name:?} is a valid plan name"
        );
    }
}

#[test]
fn a_malformed_server_plan_name_falls_back_to_the_local_map() {
    let forty_one = "A".repeat(41);
    for name in [
        "",
        "   ",
        " Ultra",
        "Ultra ",
        "-Ultra",
        "Ultra.",
        "Max!",
        "Ultra\u{1b}[31m",
        "Ultra\nMax",
        "Ultra\u{e000}",
        forty_one.as_str(),
    ] {
        let plan = plan_from_profile(&max_body_named(name));
        assert_eq!(
            plan.short_label().as_deref(),
            Some("Max"),
            "{name:?} is not a plan name"
        );
        assert_eq!(
            plan.display().as_deref(),
            Some("Claude Max"),
            "{name:?} is not a plan name"
        );
    }
}

/// The server's name is part of the cached plan: a read back off
/// `usage_cache.json` still carries it.
#[test]
fn the_server_plan_name_survives_the_cache_round_trip() {
    let plan = plan_from_profile(&max_body_named("Ultra Lite"));
    let text = serde_json::to_string(&plan).expect("serializes");
    let back: PlanInfo = serde_json::from_str(&text).expect("reads back");
    assert_eq!(back.short_label().as_deref(), Some("Ultra Lite"));
}

/// A tier this build does not know (a newer clauth's variant, in either serde
/// shape) reads as `Unknown` and keeps the rest of the plan, instead of failing
/// the whole `usage_cache.json` read.
#[test]
fn an_unknown_stored_tier_reads_unknown_and_keeps_the_rest() {
    for tier in [serde_json::json!("Mega"), serde_json::json!({"Mega": 3})] {
        let mut v = serde_json::to_value(UsageInfo {
            plan: Some(PlanInfo {
                tier: PlanTier::Pro,
                subscription_status: Some("active".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("serializes");
        v["plan"]["tier"] = tier.clone();
        let read = serde_json::from_value::<UsageInfo>(v);
        assert!(read.is_ok(), "{tier} fails the whole read: {read:?}");
        let plan = read.expect("checked").plan.expect("the plan survives");
        assert_eq!(plan.tier, PlanTier::Unknown, "{tier}");
        assert_eq!(
            plan.subscription_status.as_deref(),
            Some("active"),
            "{tier}"
        );
    }
}

#[test]
fn an_ultra_tier_round_trips_through_the_cache() {
    let plan = PlanInfo {
        tier: PlanTier::Ultra,
        ..Default::default()
    };
    let back: PlanInfo =
        serde_json::from_str(&serde_json::to_string(&plan).expect("serializes")).expect("reads");
    assert_eq!(back.tier, PlanTier::Ultra);
}

/// The free tier is the organization's own word that no paid plan is live (a
/// canceled subscription drops to it): a paid name beside it never wins,
/// whatever the subscription status says.
#[test]
fn a_free_tier_outranks_a_server_plan_name() {
    for status in [Some("canceled"), Some("active"), None] {
        let plan = PlanInfo {
            tier: PlanTier::Free,
            plan_display_name: Some("Ultra".to_string()),
            subscription_status: status.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(plan.short_label().as_deref(), Some("Free"), "{status:?}");
        assert_eq!(plan.display().as_deref(), Some("Claude Free"), "{status:?}");
    }
}

/// A credential-less / no-claim profile must NOT fabricate a paid tier: `None`
/// (and any unrecognized value) map to `Unknown`, not `Pro`. A real claim still
/// resolves to its tier. Pins the "type Pro out of thin air" fix (issue #2's tell).
#[test]
fn from_subscription_type_defaults_to_unknown_not_pro() {
    assert_eq!(PlanTier::from_subscription_type(None), PlanTier::Unknown);
    assert_eq!(
        PlanTier::from_subscription_type(Some("nonsense")),
        PlanTier::Unknown
    );
    assert_eq!(PlanTier::from_subscription_type(Some("pro")), PlanTier::Pro);
    assert_eq!(
        PlanTier::from_subscription_type(Some("max")),
        PlanTier::Max(None)
    );
}

/// Round-trip: `login_profile_from_raw` writes `"free"` into the stored token for
/// a `Free` account, so `from_subscription_type` has to read it back. Without the
/// arm every Free login classified `Unknown` and rendered as no-tier — clauth
/// failing to read its own write, on the one tier that has no `has_claude_*` flag
/// to recover it.
#[test]
fn from_subscription_type_round_trips_every_token_a_login_mints() {
    for (raw, want) in [
        ("max", PlanTier::Max(None)),
        ("pro", PlanTier::Pro),
        ("team", PlanTier::Team),
        ("enterprise", PlanTier::Enterprise),
        ("free", PlanTier::Free),
    ] {
        assert_eq!(
            PlanTier::from_subscription_type(Some(raw)),
            want,
            "{raw} is a token `login_profile_from_raw` mints"
        );
    }
    assert_eq!(
        PlanTier::Free.display().as_deref(),
        Some("Claude Free"),
        "a free login still names its plan, never the no-data form"
    );
}

#[test]
fn parses_z_suffix() {
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00Z"), Some(BASE_UTC));
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00.121699Z"),
        Some(BASE_UTC)
    );
}

#[test]
fn parses_colon_offset() {
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+00:00"),
        Some(BASE_UTC)
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00.121699+00:00"),
        Some(BASE_UTC)
    );
    // +05:30 is 5h30m ahead, so the UTC instant is earlier.
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+05:30"),
        Some(BASE_UTC - (5 * 3600 + 30 * 60))
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00-05:30"),
        Some(BASE_UTC + (5 * 3600 + 30 * 60))
    );
}

#[test]
fn parses_colonless_offset() {
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+0000"),
        Some(BASE_UTC)
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00.121699+0000"),
        Some(BASE_UTC)
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+0530"),
        Some(BASE_UTC - (5 * 3600 + 30 * 60))
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00-0530"),
        Some(BASE_UTC + (5 * 3600 + 30 * 60))
    );
}

#[test]
fn parses_bare_hour_offset() {
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00+00"), Some(BASE_UTC));
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+05"),
        Some(BASE_UTC - 5 * 3600)
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00-05"),
        Some(BASE_UTC + 5 * 3600)
    );
}

#[test]
fn colon_and_colonless_agree() {
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00+0530"),
        iso_to_epoch_secs("2026-05-17T14:20:00+05:30")
    );
    assert_eq!(
        iso_to_epoch_secs("2026-05-17T14:20:00-0800"),
        iso_to_epoch_secs("2026-05-17T14:20:00-08:00")
    );
}

#[test]
fn rejects_malformed() {
    // Too short to hold a date-time.
    assert_eq!(iso_to_epoch_secs("2026-05-17"), None);
    // Bad separators.
    assert_eq!(iso_to_epoch_secs("2026/05/17T14:20:00Z"), None);
    // Non-sign, non-Z trailing char.
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00X"), None);
    // Garbage in the offset.
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00+ab:cd"), None);
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00+5"), None);
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00+12345"), None);
    assert_eq!(iso_to_epoch_secs("2026-05-17T14:20:00+05:3"), None);
}

/// `epoch_secs_to_iso` is the exact inverse of `iso_to_epoch_secs`: a round
/// trip through the formatter lands on the same epoch, and the output uses the
/// `+00:00` shape the parser accepts.
#[test]
fn epoch_to_iso_round_trips() {
    assert_eq!(epoch_secs_to_iso(BASE_UTC), "2026-05-17T14:20:00+00:00");
    for secs in [0, BASE_UTC, 951_867_122, 4_102_444_799] {
        assert_eq!(
            iso_to_epoch_secs(&epoch_secs_to_iso(secs)),
            Some(secs),
            "round trip failed for {secs}"
        );
    }
    // Negative input clamps to epoch 0 instead of underflowing the calendar.
    assert_eq!(epoch_secs_to_iso(-1), "1970-01-01T00:00:00+00:00");
}

/// `ms_to_iso` floors to whole seconds for signed and unsigned inputs alike;
/// a `u64` past `i64::MAX` must not wrap negative.
#[test]
fn epoch_millisecond_conversion_preserves_signed_and_unsigned_inputs() {
    for (ms, iso) in [
        (i128::from(i64::MIN), "1970-01-01T00:00:00+00:00"),
        (-1_001, "1970-01-01T00:00:00+00:00"),
        (-999, "1970-01-01T00:00:00+00:00"),
        (0, "1970-01-01T00:00:00+00:00"),
        (999, "1970-01-01T00:00:00+00:00"),
        (1_000, "1970-01-01T00:00:01+00:00"),
        (1_789_257_600_999, "2026-09-13T00:00:00+00:00"),
        (i128::from(i64::MAX), "292278994-08-17T07:12:55+00:00"),
        (i128::from(u64::MAX), "584556019-04-03T14:25:51+00:00"),
    ] {
        assert_eq!(ms_to_iso(ms), iso, "ms = {ms}");
    }
}

/// `retry-after` parsing accepts the delta-seconds form and the IMF-fixdate
/// HTTP-date form; a future date becomes the delay until it, a past date is
/// `Duration::ZERO`, and garbage is no-hint (`None`).
#[test]
fn retry_after_parses_delta_seconds_and_http_date() {
    assert_eq!(parse_retry_after("5"), Some(Duration::from_secs(5)));
    assert_eq!(parse_retry_after(" 30 "), Some(Duration::from_secs(30)));
    assert_eq!(parse_retry_after("0"), Some(Duration::ZERO));
    assert_eq!(parse_retry_after(""), None);
    assert_eq!(parse_retry_after("-5"), None);
    assert_eq!(parse_retry_after("1.5"), None);

    // HTTP-date form, evaluated against a fixed instant for determinism.
    // "Wed, 21 Oct 2015 07:28:00 GMT" == 1_445_412_480 epoch seconds.
    let date = "Wed, 21 Oct 2015 07:28:00 GMT";
    assert_eq!(
        parse_retry_after_at(date, 1_445_412_480),
        Some(Duration::ZERO)
    );
    assert_eq!(
        parse_retry_after_at(date, 1_445_412_480 - 90),
        Some(Duration::from_secs(90)),
        "a future HTTP-date yields the delay until it"
    );
    assert_eq!(
        parse_retry_after_at(date, 1_445_412_480 + 120),
        Some(Duration::ZERO),
        "a past HTTP-date saturates to zero"
    );
    // Malformed HTTP-dates are no-hint.
    assert_eq!(
        parse_retry_after_at("Wed, 21 Foo 2015 07:28:00 GMT", 0),
        None
    );
    assert_eq!(parse_retry_after_at("21 Oct 2015 07:28:00 GMT", 0), None);
    assert_eq!(
        parse_retry_after_at("Wed, 21 Oct 2015 07:28:00 PST", 0),
        None
    );
}

/// The parser clamps a server `retry-after` at
/// [`crate::usage::MAX_RETRY_AFTER_MS`] (the maintainer's 2026-09-07 ruling,
/// applied at the source so no consumer's `as_millis() as u64` cast can wrap:
/// 2^61 delta-seconds would otherwise cast to exactly 0 ms — "retry now"). A
/// hint past the cap becomes exactly the cap; at or under it passes verbatim;
/// `Duration::ZERO` survives.
#[test]
fn retry_after_clamps_huge_hints_at_max() {
    let cap = Duration::from_millis(crate::usage::MAX_RETRY_AFTER_MS);
    // 2^61 delta-seconds: unbounded today, and the wrapping-cast input.
    assert_eq!(
        parse_retry_after_at("2305843009213693952", 0),
        Some(cap),
        "2^61 delta-seconds clamps to the cap"
    );
    // The 15-minute boundary, both sides.
    assert_eq!(
        parse_retry_after_at("899", 0),
        Some(Duration::from_secs(899)),
        "just under the cap passes verbatim"
    );
    assert_eq!(
        parse_retry_after_at("900", 0),
        Some(cap),
        "exactly at the cap passes verbatim"
    );
    assert_eq!(
        parse_retry_after_at("901", 0),
        Some(cap),
        "just over the cap clamps to it"
    );
    // A far-future HTTP-date clamps the same way, on the date branch.
    assert_eq!(
        parse_retry_after_at("Fri, 31 Dec 9999 23:59:59 GMT", 0),
        Some(cap),
        "a far-future HTTP-date clamps to the cap"
    );
    // A past date is still `ZERO` ("retry now") — the clamp never widens it.
    assert_eq!(
        parse_retry_after_at("Wed, 21 Oct 2015 07:28:00 GMT", 1_445_412_480 + 120),
        Some(Duration::ZERO)
    );
}

/// Out-of-range HTTP-date fields are rejected BEFORE any calendar arithmetic:
/// `None`, never a garbage delay. The year bound is the IMF-fixdate 4DIGIT
/// grammar (0..=9999); the day must exist in its month (leap-year-correct
/// February); time fields must be non-negative.
#[test]
fn retry_after_rejects_invalid_calendar_dates() {
    // 30 Feb 2015 is not a calendar date.
    assert_eq!(
        parse_retry_after_at("Wed, 30 Feb 2015 07:28:00 GMT", 0),
        None
    );
    // 29 Feb parses in a leap year and only in a leap year.
    // 2016-02-29 07:28:00 GMT == 1_456_730_880 epoch seconds.
    assert_eq!(
        parse_retry_after_at("Mon, 29 Feb 2016 07:28:00 GMT", 1_456_730_880 - 60),
        Some(Duration::from_secs(60)),
        "leap-day February parses"
    );
    assert_eq!(
        parse_retry_after_at("Sun, 29 Feb 2015 07:28:00 GMT", 1_456_730_880 - 60),
        None,
        "non-leap February has no 29th"
    );
    // Negative time field: today `hour > 23` admits it and shifts the delay.
    assert_eq!(
        parse_retry_after_at("Wed, 21 Oct 2015 -07:28:00 GMT", 0),
        None,
        "a negative hour is malformed"
    );
    // 5-digit year: in range for i64, outside the 4DIGIT grammar.
    assert_eq!(
        parse_retry_after_at("Wed, 21 Oct 10000 07:28:00 GMT", 0),
        None
    );
}

/// An i64-scale year must be no-hint (`None`) on BOTH profiles: today it
/// overflows `days_from_civil`'s `era * 146097` in debug (panic) and wraps to
/// garbage in release.
#[test]
fn retry_after_rejects_huge_year_without_panic() {
    assert_eq!(
        parse_retry_after_at("Wed, 21 Oct 9223372036854775807 07:28:00 GMT", 0),
        None,
        "an i64-scale year is no hint, not a panic"
    );
}

/// `reserve_slot` spaces same-host requests by `REQUEST_SPACING_MS`: a cold slot
/// (now already past it) fires immediately, and a slot still ahead of now waits
/// until it — each reservation advancing that host's slot by exactly one spacing.
#[test]
fn reserve_slot_spaces_requests() {
    let now = 1_000_000u64;
    // Cold slot in the past → fire now, reserve one spacing out.
    let (next, wait) = reserve_slot(0, now);
    assert_eq!(wait, 0);
    assert_eq!(next, now + REQUEST_SPACING_MS);
    // Slot already ahead of now → wait until it, advance by one more spacing.
    let (next2, wait2) = reserve_slot(next, now);
    assert_eq!(wait2, REQUEST_SPACING_MS);
    assert_eq!(next2, next + REQUEST_SPACING_MS);
}

/// The ideal-pace marker tracks the fraction of the window already elapsed:
/// half-elapsed → 50%, just-opened → 0%, lapsed → clamped to 100%. Windows with
/// no reset time or no fixed duration return `None` (no marker).
#[test]
fn ideal_pace_tracks_elapsed_window_fraction() {
    let win = |reset_secs: i64| UsageWindow {
        utilization: 0.0,
        resets_at: Some(epoch_secs_to_iso(reset_secs)),
    };

    // 5h window with 2.5h left → half elapsed → 50%.
    let p = ideal_pace_pct(LABEL_5H, &win(BASE_UTC + 9_000), BASE_UTC).unwrap();
    assert!(
        (p - 50.0).abs() < 1e-6,
        "half-elapsed 5h window paces at 50%, got {p}"
    );

    // 7d window with its full duration left → just opened → 0%.
    let p = ideal_pace_pct(LABEL_7D, &win(BASE_UTC + 7 * 86_400), BASE_UTC).unwrap();
    assert!(
        p.abs() < 1e-6,
        "a freshly-opened window paces at 0%, got {p}"
    );

    // Reset already in the past → clamped to 100%.
    let p = ideal_pace_pct(LABEL_5H, &win(BASE_UTC - 1), BASE_UTC).unwrap();
    assert!(
        (p - 100.0).abs() < 1e-6,
        "a lapsed window paces at 100%, got {p}"
    );

    // No reset time, or a window with no fixed duration → no marker.
    let no_reset = UsageWindow {
        utilization: 0.0,
        resets_at: None,
    };
    assert_eq!(ideal_pace_pct(LABEL_5H, &no_reset, BASE_UTC), None);
    assert_eq!(
        ideal_pace_pct("extra", &win(BASE_UTC + 100), BASE_UTC),
        None
    );
}

const WEEK: i64 = 7 * 86_400;

fn pace_win(util: f64, reset_secs: i64) -> UsageWindow {
    UsageWindow {
        utilization: util,
        resets_at: Some(epoch_secs_to_iso(reset_secs)),
    }
}

/// A 7d window `elapsed` seconds into its week at `util`%.
fn pace_at(util: f64, elapsed: i64) -> f64 {
    window_avg_pace_per_day(
        LABEL_7D,
        &pace_win(util, BASE_UTC + WEEK - elapsed),
        BASE_UTC,
    )
    .expect("a live 7d window with elapsed time has a pace")
}

/// The exact figures an over-pace window reports, the only side
/// `PACE_PRIOR_FRACTION` touches. Every assertion here reds if that constant
/// moves; the shape invariants live in their own test so a constant change can't
/// abort the run before they execute.
#[test]
fn window_avg_pace_caps_an_over_pace_window() {
    // 7d window 12h into the week at 21%, well past the 7.14% ideal line: the
    // plain quotient reads 21 / 0.5d = 42 %/d, the cap trims it to 31 / 1.2d.
    let pace = pace_at(21.0, 12 * 3600);
    assert!((pace - 25.833_333).abs() < 1e-5, "12h/21%, got {pace}");

    // The reported bug: an hour after the weekly reset, 3% burned. The plain
    // form reads 72 %/d and projects the week dry in 1d 8h.
    let pace = pace_at(3.0, 3600);
    assert!(
        (pace - 17.528_089).abs() < 1e-5,
        "1h/3% must not read as a 72 %/d burn, got {pace}"
    );

    // Late in the window the cap has all but decayed out: 6d/90% trims the plain
    // 15.0 to 100 / 6.7d, half a percent off.
    let pace = pace_at(90.0, 6 * 86_400);
    assert!((pace - 14.925_373).abs() < 1e-5, "6d/90%, got {pace}");

    // Hard ceiling: the denominator never falls below the prior's own 0.7d, so
    // even a full window burned in an instant tops out at 110 / 0.7d = 157.14.
    // The plain form has no such ceiling.
    let saturated = pace_at(100.0, 1);
    assert!(
        (saturated - 157.142_857).abs() < 0.01,
        "an instant 100% saturates the ceiling, got {saturated}"
    );
}

/// Shape invariants that hold for any `PACE_PRIOR_FRACTION`: the cap is
/// one-sided, so an at-or-under-pace window reads its plain average exactly and
/// an idle one still paces at zero. Plus the three `None` arms.
#[test]
fn window_avg_pace_leaves_an_under_pace_window_alone() {
    // 3d into the week at 5%, far under the 42.9% ideal line → the untouched
    // plain average, not the prior.
    let under = pace_at(5.0, 3 * 86_400);
    assert!(
        (under - 5.0 / 3.0).abs() < 1e-9,
        "an under-pace window reads its plain average, got {under}"
    );

    // An idle window paces at 0 so its row stays bare (`Stat::render` gates the
    // rate on `> 0.0`). A positive rate here would claim a burn that never
    // happened, with an ETA longer than the window itself.
    assert_eq!(
        pace_at(0.0, 86_400),
        0.0,
        "a day of zero usage is zero burn"
    );

    // The branch flips at the ideal line and nowhere else. A point either side
    // of the day-one line (14.29%) picks a different form: below it the plain
    // average survives intact, above it the cap bites.
    let ideal = 100.0 / 7.0;
    let below = pace_at(ideal - 1.0, 86_400);
    assert!(
        (below - (ideal - 1.0)).abs() < 1e-9,
        "a hair under the line still reads the plain average, got {below}"
    );
    let above = pace_at(ideal + 1.0, 86_400);
    assert!(
        above < ideal + 1.0,
        "a hair over the line is capped below its plain average, got {above}"
    );

    // A window that has not opened yet → None, no divide-by-zero.
    assert_eq!(
        window_avg_pace_per_day(LABEL_7D, &pace_win(0.0, BASE_UTC + WEEK), BASE_UTC),
        None
    );

    // No reset time, or a label with no fixed window → None.
    let no_reset = UsageWindow {
        utilization: 21.0,
        resets_at: None,
    };
    assert_eq!(window_avg_pace_per_day(LABEL_7D, &no_reset, BASE_UTC), None);
    assert_eq!(
        window_avg_pace_per_day("extra", &pace_win(21.0, BASE_UTC + 100), BASE_UTC),
        None
    );
}

/// Provider window labels shaped `<n>h`/`<n>d` resolve to a duration so api-key
/// bars get the same pace + ideal-line as OAuth windows; named OAuth labels keep
/// their fixed durations and non-window/malformed labels stay `None`.
#[test]
fn window_duration_parses_provider_labels() {
    assert_eq!(window_duration_secs(LABEL_5H), Some(5 * 3600));
    assert_eq!(window_duration_secs(LABEL_7D), Some(7 * 86_400));
    // Dynamic per-model labels resolve to the 7-day window.
    assert_eq!(window_duration_secs("7d fable"), Some(7 * 86_400));
    assert_eq!(window_duration_secs("7d opus"), Some(7 * 86_400));
    assert_eq!(window_duration_secs("5h"), Some(5 * 3600));
    assert_eq!(window_duration_secs("30d"), Some(30 * 86_400));
    assert_eq!(window_duration_secs("14d"), Some(14 * 86_400));
    assert_eq!(window_duration_secs("balance"), None);
    assert_eq!(window_duration_secs("d"), None);
    assert_eq!(window_duration_secs("0d"), None);
    assert_eq!(window_duration_secs(""), None);
}

/// The label reaching [`window_duration_secs`] is a third-party provider's
/// free-form JSON string (`providers::generic`), so every shape has to resolve
/// rather than panic: a count that overflows its unit, and a label whose last
/// character is multi-byte (splitting one byte back lands mid-codepoint).
#[test]
fn window_duration_survives_a_hostile_provider_label() {
    // 2e14 days is inside i64 but 2e14 × 86_400 is not.
    assert_eq!(window_duration_secs("200000000000000d"), None);
    assert_eq!(window_duration_secs("9000000000000000h"), None);
    // Multi-byte tail: `°` and `日` both occupy the byte the old split used.
    assert_eq!(window_duration_secs("5°"), None);
    assert_eq!(window_duration_secs("7日"), None);
    assert_eq!(window_duration_secs("—"), None);
    // A count that still fits keeps resolving.
    assert_eq!(
        window_duration_secs("100000000000d"),
        Some(8_640_000_000_000_000)
    );
}

/// `/profile` re-fetch policy: fetches on first load (no stamp yet) and on a
/// `force` (401 retry), reuses the plan within the hourly TTL, re-pulls once it
/// lapses, and `expire_profile_ttl` (manual single refresh) re-arms it. A
/// persistently failing endpoint is still capped at one attempt per hour.
#[test]
fn take_profile_fetch_honors_ttl_force_and_expiry() {
    // Sandboxed: the decision now stamps a per-profile file, which must never
    // land in the real `~/.clauth`.
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;

    // First load (no stamp) → fetch; then the same name within the hour → reuse,
    // even though the prior attempt may have failed to yield a plan.
    assert!(
        take_profile_fetch(&crate::profile::ProfileName::from("ttl-first"), false, t0),
        "first load pulls /profile"
    );
    assert!(
        !take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-first"),
            false,
            t0 + 60_000
        ),
        "within the TTL the cached plan is reused — no per-tick re-pull"
    );

    // `force` overrides a fresh TTL (separate name to avoid cross-talk).
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-force"),
        false,
        t0
    ));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-force"),
            true,
            t0 + 60_000
        ),
        "force (401 retry) re-pulls /profile despite a fresh TTL"
    );

    // Past the TTL → re-pull.
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-stale"),
        false,
        t0
    ));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-stale"),
            false,
            t0 + PROFILE_TTL_MS + 1
        ),
        "a plan past the TTL is re-pulled"
    );

    // Manual single refresh expires the clock → re-pull even within the hour.
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-expire"),
        false,
        t0
    ));
    assert!(!take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-expire"),
        false,
        t0 + 60_000
    ));
    expire_profile_ttl(&crate::profile::ProfileName::from("ttl-expire"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-expire"),
            false,
            t0 + 120_000
        ),
        "expiring the TTL forces a re-pull"
    );
}

// ── durable /profile TTL (survives a restart) ────────────────────────────────
//
// The in-memory clock is empty at every process start, so the first tick after a
// launch used to pull `/profile` for EVERY profile at once — against a 429-prone
// host, and with the plan already sitting in `usage_cache.json`. The stamp is
// persisted per profile so the hour the policy claims is the hour it enforces.

/// Give `name` an identity anchor, the gate that lets its durable stamp count.
fn anchor(name: &str) {
    // The cache write is gated on the on-disk record; an unlanded anchor would
    // turn every durable-stamp test into its "unanchored" sibling.
    crate::testutil::register_names(&[name]);
    write_profile_cache(
        &crate::profile::ProfileName::from(name),
        ACCOUNT_ID_CACHE_FILE,
        &"uuid-anchored".to_string(),
    );
}

/// The persisted `/profile` attempt stamp, as the next process would read it.
fn durable_stamp(name: &str) -> Option<u64> {
    load_profile_cache::<u64>(
        &crate::profile::ProfileName::from(name),
        PROFILE_FETCHED_CACHE_FILE,
    )
}

#[test]
fn a_relaunch_inside_the_hour_reuses_the_durable_stamp() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-relaunch");

    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-relaunch"),
            false,
            t0
        ),
        "first ever load has no stamp anywhere → pull /profile"
    );
    assert_eq!(
        durable_stamp("ttl-relaunch"),
        Some(t0),
        "the attempt is stamped to disk, not just to the map"
    );

    forget_profile_memo(&crate::profile::ProfileName::from("ttl-relaunch"));
    assert!(
        !take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-relaunch"),
            false,
            t0 + 60_000
        ),
        "a relaunch inside the hour must reuse the cached plan — the whole point"
    );
}

#[test]
fn a_durable_stamp_past_the_ttl_still_re_pulls() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-durable-stale");

    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-durable-stale"),
        false,
        t0
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-durable-stale"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-durable-stale"),
            false,
            t0 + PROFILE_TTL_MS + 1
        ),
        "the hour lapses across a restart like any other — the stamp is a clock, not a mute"
    );
}

#[test]
fn an_unanchored_profile_ignores_the_durable_stamp() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    // No `anchor()` — `reconcile_identity_anchor`'s write rides the /profile body,
    // and deferring it by an hour is exactly what wedges an unanchored profile in
    // `auth_broken` once its stored pair dies.
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-unanchored"),
        false,
        t0
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-unanchored"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-unanchored"),
            false,
            t0 + 60_000
        ),
        "an anchor-less profile pays one /profile per launch until the backfill lands"
    );
}

#[test]
fn a_blank_anchor_counts_as_absent_for_the_durable_stamp() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    // Shape drift, not an identity — same contract as `reconcile_identity_anchor`.
    write_profile_cache(
        &crate::profile::ProfileName::from("ttl-blank-anchor"),
        ACCOUNT_ID_CACHE_FILE,
        &"   ".to_string(),
    );

    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-blank-anchor"),
        false,
        t0
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-blank-anchor"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-blank-anchor"),
            false,
            t0 + 60_000
        ),
        "a blank uuid is no anchor, so its durable stamp must not be honored"
    );
}

#[test]
fn expire_profile_ttl_clears_the_durable_stamp_too() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-expire-durable");

    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-expire-durable"),
        false,
        t0
    ));
    assert!(!take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-expire-durable"),
        false,
        t0 + 60_000
    ));

    expire_profile_ttl(&crate::profile::ProfileName::from("ttl-expire-durable"));
    assert_eq!(
        durable_stamp("ttl-expire-durable"),
        None,
        "the manual single refresh must drop the durable stamp, not only the memo"
    );
    // Dropping only the memo would fall straight back to the fresh disk stamp and
    // silently reduce the manual refresh to a no-op for /profile.
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-expire-durable"),
            false,
            t0 + 120_000
        ),
        "expiring the TTL forces a re-pull"
    );
}

#[test]
fn force_bypasses_a_fresh_durable_stamp_and_restamps_it() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-force-durable");

    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-force-durable"),
        false,
        t0
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-force-durable"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-force-durable"),
            true,
            t0 + 60_000
        ),
        "a 401 retry re-pulls /profile despite a fresh durable stamp"
    );
    assert_eq!(
        durable_stamp("ttl-force-durable"),
        Some(t0 + 60_000),
        "the forced attempt re-stamps the durable clock"
    );
}

#[test]
fn a_failing_endpoint_stays_capped_across_restarts() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-storm");

    // The decision is taken BEFORE the request, so an attempt that yields no plan
    // (a persistently 500ing /profile) is stamped exactly like a successful one.
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-storm"),
        false,
        t0
    ));
    assert_eq!(
        durable_stamp("ttl-storm"),
        Some(t0),
        "a failure can't un-stamp an attempt"
    );

    forget_profile_memo(&crate::profile::ProfileName::from("ttl-storm"));
    assert!(
        !take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-storm"),
            false,
            t0 + 60_000
        ),
        "a failing endpoint must not become a per-launch storm either"
    );
}

/// The TUI holds the `Config` guard across its account swaps (`let mut cfg =
/// app.config(); overwrite_captured_profile(&mut cfg, &crate::profile::ProfileName::from(..))`), so the clock is taken
/// at rank `Config`. Rank `ProfileTtl` INSIDE it or every debug-build TUI
/// rename/delete/reauth/logout panics on the lock-order assert. The action tests
/// pass a bare `&mut AppConfig` and never enter the ranked guard, so this is the
/// only place that sees it.
#[test]
fn the_ttl_clock_is_reachable_under_the_config_guard() {
    let _home = crate::testutil::HomeSandbox::new();
    let _config_rank = crate::lockorder::RankGuard::enter::<crate::lockorder::rank::Config>();

    // Both halves of the swap path: a lock-order violation panics here, it does
    // not merely return the wrong answer.
    expire_profile_ttl(&crate::profile::ProfileName::from("ttl-under-config"));
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-under-config"),
            false,
            1_000_000_000_000
        ),
        "the clock stays usable while the guard the TUI swaps hold is held"
    );
}

#[test]
fn a_stamp_in_the_future_is_not_freshness() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-rollback");

    // Stamped against a wall clock running an hour fast, which NTP then corrects
    // back. Saturating the age to 0 would read as perpetually fresh — and, now
    // that the stamp is durable, would mute /profile across every restart until
    // real time caught up.
    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-rollback"),
        false,
        t0 + PROFILE_TTL_MS
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-rollback"));

    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-rollback"),
            false,
            t0
        ),
        "a stamp in the future is not trustworthy freshness — fail toward fetching"
    );
    assert_eq!(
        durable_stamp("ttl-rollback"),
        Some(t0),
        "the corrected clock re-stamps the bogus one instead of preserving it"
    );
}

/// Ruling 3 outcome (b): a durable stamp ANOTHER process wrote (an attempt) never
/// forces this process to fetch again within the TTL — the memo-hit re-checks the
/// stamp's presence, not its value.
#[test]
fn a_foreign_durable_stamp_does_not_force_a_refetch() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    let name = crate::profile::ProfileName::from("cb");
    anchor("cb");
    assert!(take_profile_fetch(&name, false, t0));
    // Another process attempted /profile and wrote a different stamp value.
    write_profile_cache(
        &name,
        crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
        &(t0 + 30_000u64),
    );
    assert!(
        !take_profile_fetch(&name, false, t0 + 60_000),
        "a foreign durable stamp value never forces this process to fetch again within the TTL"
    );
}

#[test]
fn a_cross_process_stamp_removal_reads_as_lapsed() {
    let _home = crate::testutil::HomeSandbox::new();
    let t0 = 1_000_000_000_000u64;
    anchor("ttl-memo");

    assert!(take_profile_fetch(
        &crate::profile::ProfileName::from("ttl-memo"),
        false,
        t0
    ));
    forget_profile_memo(&crate::profile::ProfileName::from("ttl-memo"));
    assert!(
        !take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-memo"),
            false,
            t0 + 60_000
        ),
        "the cold map falls back to the durable stamp"
    );

    // Both inputs deleted: the memo's durable write landed, so the stamp now
    // absent (a cross-process install removed it) reads as lapsed and forces ONE
    // `/profile` pull — the durable stamp alone must not wait the removal out.
    remove_profile_cache(
        &crate::profile::ProfileName::from("ttl-memo"),
        PROFILE_FETCHED_CACHE_FILE,
    );
    remove_profile_cache(
        &crate::profile::ProfileName::from("ttl-memo"),
        ACCOUNT_ID_CACHE_FILE,
    );
    assert!(
        take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-memo"),
            false,
            t0 + 120_000
        ),
        "a landed durable stamp now absent reads as lapsed"
    );
    // That pull re-stamped: the next tick inside the TTL answers from the memo,
    // so a `/profile` that keeps failing still costs at most one attempt per TTL
    // per process.
    assert!(
        !take_profile_fetch(
            &crate::profile::ProfileName::from("ttl-memo"),
            false,
            t0 + 180_000
        ),
        "one forced pull, then the normal TTL applies again"
    );
}

/// Windows are derived from the normalized `limits[]` array, not the legacy
/// per-model top-level fields: `session` → 5h, `weekly_all` → 7d, and each
/// `weekly_scoped` entry becomes a dynamic `"7d <model>"` window — so a model
/// the server adds later (here Fable) is picked up with zero code change, and
/// `limits[]` wins over any stale top-level `five_hour`/`seven_day`. `spend`
/// parses its minor-unit money into dollars.
#[test]
fn limits_drive_windows_and_pick_up_new_models() {
    let json = r#"{
        "five_hour": {"utilization": 99, "resets_at": "2026-07-02T14:50:00+00:00"},
        "seven_day": {"utilization": 99, "resets_at": "2026-07-06T23:59:59+00:00"},
        "seven_day_opus": null,
        "limits": [
            {"kind": "session", "percent": 3, "resets_at": "2026-07-02T14:50:00+00:00"},
            {"kind": "weekly_all", "percent": 9, "resets_at": "2026-07-06T23:59:59+00:00"},
            {"kind": "weekly_scoped", "percent": 14, "resets_at": "2026-07-07T00:00:00+00:00",
             "scope": {"model": {"display_name": "Fable"}}}
        ],
        "spend": {"enabled": true, "percent": 32,
                  "used": {"amount_minor": 320, "currency": "USD", "exponent": 2},
                  "limit": {"amount_minor": 1000, "currency": "USD", "exponent": 2}}
    }"#;
    let raw: RawUsage = serde_json::from_str(json).unwrap();

    let w = windows_from_raw(&raw);
    // limits[] wins over the stale 99% top-level fields.
    assert_eq!(w.five_hour.map(|w| w.utilization), Some(3.0));
    assert_eq!(w.seven_day.map(|w| w.utilization), Some(9.0));
    // The new model is recognized purely from its scope name.
    assert_eq!(w.weekly_scoped.len(), 1);
    assert_eq!(w.weekly_scoped[0].label, "7d fable");
    assert_eq!(w.weekly_scoped[0].window.utilization, 14.0);
    assert_eq!(
        window_duration_secs(&w.weekly_scoped[0].label),
        Some(7 * 86_400)
    );

    let spend = SpendInfo::from_raw(raw.spend.as_ref().unwrap());
    assert!(spend.is_visible());
    assert_eq!(spend.used, Some(3.20));
    assert_eq!(spend.limit, Some(10.0));
    assert_eq!(spend.percent, Some(32.0));
    assert_eq!(spend.currency.as_deref(), Some("USD"));
}

/// A missing `session` / `weekly_all` limit falls back to the legacy top-level
/// window so an unmigrated account still renders 5h/7d; a disabled `spend` block
/// stays hidden.
#[test]
fn windows_fall_back_to_legacy_fields_when_limits_absent() {
    let json = r#"{
        "five_hour": {"utilization": 7, "resets_at": "2026-07-02T14:50:00+00:00"},
        "seven_day": {"utilization": 11, "resets_at": "2026-07-06T23:59:59+00:00"},
        "limits": [],
        "spend": {"enabled": false, "limit": null}
    }"#;
    let raw: RawUsage = serde_json::from_str(json).unwrap();

    let w = windows_from_raw(&raw);
    assert_eq!(w.five_hour.map(|w| w.utilization), Some(7.0));
    assert_eq!(w.seven_day.map(|w| w.utilization), Some(11.0));
    assert!(w.weekly_scoped.is_empty());
    assert!(!SpendInfo::from_raw(raw.spend.as_ref().unwrap()).is_visible());
}

/// `SpendInfo` money conversion + visibility edge cases (the bar is built blind
/// against the schema since no reachable account enables it): `exponent` scales
/// the minor units and defaults to cents when absent, a missing `limit` yields a
/// used-only bar, currency passes through, and a disabled block with no cap stays
/// hidden.
#[test]
fn spend_money_conversion_and_visibility() {
    let parse = |json: &str| SpendInfo::from_raw(&serde_json::from_str::<RawSpend>(json).unwrap());

    // exponent 3 → thousandths; non-USD currency preserved.
    let s = parse(
        r#"{"enabled": true, "percent": 50,
            "used": {"amount_minor": 1500, "currency": "EUR", "exponent": 3},
            "limit": {"amount_minor": 3000, "currency": "EUR", "exponent": 3}}"#,
    );
    assert_eq!(s.used, Some(1.5));
    assert_eq!(s.limit, Some(3.0));
    assert_eq!(s.currency.as_deref(), Some("EUR"));
    assert!(s.is_visible());

    // Missing exponent defaults to cents (2); missing limit → used-only, still
    // visible because the cap is enabled.
    let s = parse(r#"{"enabled": true, "used": {"amount_minor": 250, "currency": "USD"}}"#);
    assert_eq!(s.used, Some(2.5));
    assert_eq!(s.limit, None);
    assert!(s.is_visible());

    // A cap present but currently disabled is still worth showing.
    assert!(parse(r#"{"enabled": false, "limit": {"amount_minor": 1000}}"#).is_visible());

    // Fully disabled, no cap → hidden.
    let s = parse(r#"{"enabled": false}"#);
    assert!(!s.is_visible());
    assert_eq!(s.used, None);
}

/// The speculative fields (per-window `*_dollars`, surface-scoped limits,
/// `extra_usage.daily/weekly`) are null on every reachable account and their
/// shapes are unconfirmed, so they parse defensively: money in either shape, a
/// surface-named scoped label, and a period breakdown — and an unexpected shape
/// is ignored, never a `/usage` parse failure.
#[test]
fn blind_fields_parse_defensively() {
    // Lenient money: bare number = dollars, `{amount_minor,exponent}` = minor
    // units, `{amount}` = dollars, anything else = None.
    assert_eq!(json_to_dollars(&serde_json::json!(12.5)), Some(12.5));
    assert_eq!(
        json_to_dollars(&serde_json::json!({"amount_minor": 1234, "exponent": 2})),
        Some(12.34)
    );
    assert_eq!(
        json_to_dollars(&serde_json::json!({"amount": "7.5"})),
        Some(7.5)
    );
    assert_eq!(json_to_dollars(&serde_json::json!("garbage")), None);
    assert_eq!(json_to_dollars(&serde_json::json!({})), None);

    let json = r#"{
        "five_hour": {"utilization": 40, "resets_at": "2026-07-02T14:50:00+00:00",
                      "used_dollars": {"amount_minor": 320, "exponent": 2},
                      "limit_dollars": 10},
        "limits": [
            {"kind": "session", "percent": 40, "resets_at": "2026-07-02T14:50:00+00:00"},
            {"kind": "weekly_scoped", "percent": 5, "resets_at": "2026-07-07T00:00:00+00:00",
             "scope": {"surface": {"display_name": "Code"}}}
        ],
        "extra_usage": {"is_enabled": true, "currency": "USD",
                        "daily": {"used_credits": 1.5, "utilization": 15},
                        "weekly": 999}
    }"#;
    let raw: RawUsage = serde_json::from_str(json).unwrap();
    let w = windows_from_raw(&raw);

    // #5: both dollar shapes land on the 5h window (from the top-level object).
    let d = w.window_dollars.iter().find(|d| d.label == "5h").unwrap();
    assert_eq!(d.used, Some(3.20));
    assert_eq!(d.limit, Some(10.0));

    // #6: a surface-scoped limit (no model) is labeled from the surface name.
    assert_eq!(w.weekly_scoped.len(), 1);
    assert_eq!(w.weekly_scoped[0].label, "7d code");

    // #7: an object daily breakdown extracts; a bare-number weekly is ignored,
    // not a parse error.
    let extra = raw.extra_usage.as_ref().unwrap();
    let daily = ExtraPeriod::from_value(extra.daily.as_ref().unwrap()).unwrap();
    assert_eq!(daily.utilization, Some(15.0));
    assert_eq!(daily.used_credits, Some(1.5));
    assert!(ExtraPeriod::from_value(extra.weekly.as_ref().unwrap()).is_none());
}

// ── get_json emits Claude Code's exact per-client header set (wire parity) ────
//
// Captured 2026-07-14 against CC 2.1.209: CC polls /usage
// with its claude-cli client (+anthropic-beta, no cache-control) and reads
// /profile with a plain axios client (axios UA, Cache-Control: no-cache, no
// beta). This drives the REAL get_json builder against a loopback listener and
// asserts the bytes it actually emits — a header drift off CC's shape fails here.

fn capture_get_json_headers(client: AuthClient, path: &str) -> String {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        while let Ok(n) = sock.read(&mut tmp) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        // minimal 200 so get_json's read_to_string returns Ok
        let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        String::from_utf8_lossy(&buf).into_owned()
    });

    // bypass the 5s per-host request spacing so the test doesn't sleep
    if let Ok(mut m) = NEXT_REQUEST_SLOT.lock() {
        m.clear();
    }
    let url = format!("http://127.0.0.1:{port}{path}");
    let _ = get_json(
        &url,
        "TESTTOKEN",
        None,
        &crate::profile::ProfileName::from("wiretest"),
        client,
    );
    server.join().expect("listener thread")
}

fn header_value<'a>(req: &'a str, name: &str) -> Option<&'a str> {
    let want = format!("{}:", name.to_ascii_lowercase());
    req.lines()
        .find(|l| l.to_ascii_lowercase().starts_with(&want))
        .and_then(|l| l.split_once(':').map(|x| x.1))
        .map(str::trim)
}

#[test]
fn get_json_emits_cc_per_client_wire_headers() {
    let _home = crate::testutil::HomeSandbox::new();
    // /usage: the claude-cli client.
    let usage = capture_get_json_headers(AuthClient::Usage, "/api/oauth/usage");
    assert!(
        usage.starts_with("GET /api/oauth/usage "),
        "targets the usage path"
    );
    // version resolves from the locally-installed CC; bare `claude-cli` in a
    // no-CC environment (CI). Either way it's the claude-cli client prefix.
    let ua = header_value(&usage, "user-agent").unwrap_or("");
    assert!(
        ua.starts_with("claude-cli"),
        "usage UA is claude-cli, got {ua:?}"
    );
    assert_eq!(
        header_value(&usage, "accept"),
        Some("application/json, text/plain, */*")
    );
    assert_eq!(
        header_value(&usage, "content-type"),
        Some("application/json")
    );
    assert_eq!(
        header_value(&usage, "anthropic-beta"),
        Some("oauth-2025-04-20")
    );
    assert_eq!(
        header_value(&usage, "cache-control"),
        None,
        "usage sends no cache-control"
    );
    assert_eq!(
        header_value(&usage, "authorization"),
        Some("Bearer TESTTOKEN")
    );

    // /profile: the axios client — deterministic UA constant, cache-control, no beta.
    let profile = capture_get_json_headers(AuthClient::Profile, "/api/oauth/profile");
    assert!(profile.starts_with("GET /api/oauth/profile "));
    assert_eq!(header_value(&profile, "user-agent"), Some("axios/1.15.2"));
    assert_eq!(
        header_value(&profile, "accept"),
        Some("application/json, text/plain, */*")
    );
    assert_eq!(
        header_value(&profile, "content-type"),
        Some("application/json")
    );
    assert_eq!(header_value(&profile, "cache-control"), Some("no-cache"));
    assert_eq!(
        header_value(&profile, "anthropic-beta"),
        None,
        "profile sends no beta"
    );
}

// ── ureq's non-2xx default (the flag that keeps the rotate leg reachable) ────

/// ureq 3 answers a non-2xx with `Err(Error::StatusCode)` by DEFAULT, which once
/// turned every `status >= 400` branch on the `Ok` response into dead code here:
/// the 401 → rotate leg and the 429 retry-after read never fired, and every HTTP
/// error collapsed into `Network` (2026-06-07). The whole
/// fix is one builder flag on this agent, and nothing pinned it — dropping the
/// flag, or rebuilding the agent without it, would strand rotation exactly the
/// same way while every offline test in the tree kept passing, because no offline
/// test ever gives this agent a real non-2xx to answer. So this one does.
#[test]
fn non_2xx_arrives_as_ok_so_the_status_branches_stay_reachable() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("local_addr").port();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut tmp = [0u8; 1024];
        let _ = sock.read(&mut tmp);
        let _ = sock.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
    });

    let url = format!("http://127.0.0.1:{port}/unauthorized");
    let got = AGENT.get(&url).call();
    let _ = server.join();

    let response = got.expect(
        "a 401 must arrive as Ok: the rotate leg reads the status off the Ok response, and \
         ureq's default would collapse it into Err(StatusCode) -> Network",
    );
    assert_eq!(response.status().as_u16(), 401);
}

// ── humanize_duration: seconds under 5 min ───────────────────────────────────

#[test]
fn humanize_duration_shows_seconds_under_five_minutes() {
    assert_eq!(humanize_duration(0), "now");
    assert_eq!(humanize_duration(-5), "now");
    assert_eq!(humanize_duration(1), "1s");
    assert_eq!(humanize_duration(45), "45s");
    assert_eq!(humanize_duration(59), "59s");
    assert_eq!(humanize_duration(60), "1m");
    assert_eq!(humanize_duration(90), "1m 30s");
    assert_eq!(humanize_duration(120), "2m");
    assert_eq!(humanize_duration(299), "4m 59s");
}

#[test]
fn humanize_duration_five_minutes_and_up_stays_coarse() {
    // At 5 min the seconds drop: minute granularity is enough that far out, and
    // the old rounding stays for every longer span.
    assert_eq!(humanize_duration(300), "5m");
    assert_eq!(humanize_duration(59 * 60), "59m");
    assert_eq!(humanize_duration(3600), "1h 0m");
    assert_eq!(humanize_duration(90 * 60), "1h 30m");
    assert_eq!(humanize_duration(25 * 3600), "1d 1h");
}

// ── the usage-credit spend cap (#93) ─────────────────────────────────────────
//
// Claude Code refuses a credit-billed model once the account's credit cap is
// spent. `credit_capped` is the one predicate every account pick keys on; a
// billing-off account carrying a stale limit (kerry, 2026-07-17: enabled false,
// limit $50, used $31.07) is never capped, whatever its figures say.

fn spend(enabled: bool, used: Option<f64>, limit: Option<f64>, percent: Option<f64>) -> SpendInfo {
    SpendInfo {
        enabled,
        used,
        limit,
        percent,
        currency: Some("USD".to_string()),
    }
}

fn extra(
    is_enabled: bool,
    used_credits: Option<f64>,
    monthly_limit: Option<f64>,
    utilization: Option<f64>,
) -> ExtraUsage {
    ExtraUsage {
        is_enabled,
        monthly_limit,
        used_credits,
        utilization,
        currency: Some("USD".to_string()),
        ..ExtraUsage::default()
    }
}

#[test]
fn a_spend_block_with_billing_off_is_never_capped() {
    assert!(!spend(false, Some(50.0), Some(50.0), Some(100.0)).is_capped());
    assert!(!spend(false, Some(31.07), Some(50.0), Some(62.0)).is_capped());
    assert!(!spend(false, None, None, Some(100.0)).is_capped());
}

#[test]
fn a_spend_block_is_capped_once_used_reaches_the_limit() {
    assert!(spend(true, Some(50.0), Some(50.0), Some(100.0)).is_capped());
    assert!(spend(true, Some(60.0), Some(50.0), Some(100.0)).is_capped());
    // The amounts decide when both are read: 49.75 of 50 is 99.5%, which the
    // wire's integer `percent` rounds up to 100.
    assert!(!spend(true, Some(49.75), Some(50.0), Some(100.0)).is_capped());
    assert!(!spend(true, Some(6.0), Some(50.0), Some(12.0)).is_capped());
}

#[test]
fn a_spend_block_without_both_amounts_falls_back_to_its_percent() {
    assert!(spend(true, None, None, Some(100.0)).is_capped());
    assert!(spend(true, Some(50.0), None, Some(100.0)).is_capped());
    assert!(spend(true, None, Some(50.0), Some(100.0)).is_capped());
    assert!(!spend(true, None, None, Some(99.0)).is_capped());
    // Nothing read is no evidence of a cap.
    assert!(!spend(true, None, None, None).is_capped());
}

#[test]
fn an_extra_usage_block_is_capped_once_its_utilization_reaches_100() {
    assert!(extra(true, None, None, Some(100.0)).is_capped());
    assert!(extra(true, None, None, Some(100.4)).is_capped());
    assert!(!extra(true, None, None, Some(99.99)).is_capped());
    assert!(!extra(false, None, None, Some(100.0)).is_capped());
    // With no utilization read, the amounts decide.
    assert!(extra(true, Some(25.0), Some(25.0), None).is_capped());
    assert!(!extra(true, Some(24.0), Some(25.0), None).is_capped());
    assert!(!extra(true, None, None, None).is_capped());
}

#[test]
fn credit_capped_reads_either_block() {
    let base = UsageInfo::default();
    assert!(!base.credit_capped(), "no block at all is no cap");

    let spend_capped = UsageInfo {
        spend: Some(spend(true, Some(50.0), Some(50.0), Some(100.0))),
        extra_usage: Some(extra(true, None, None, Some(12.428))),
        ..UsageInfo::default()
    };
    assert!(spend_capped.credit_capped());

    let extra_capped = UsageInfo {
        spend: Some(spend(true, Some(6.0), Some(50.0), Some(12.0))),
        extra_usage: Some(extra(true, None, None, Some(100.0))),
        ..UsageInfo::default()
    };
    assert!(extra_capped.credit_capped());

    // kerry's live shape on 2026-10-18: 12% of the cap, nowhere near it.
    let kerry = UsageInfo {
        spend: Some(spend(true, None, None, Some(12.0))),
        extra_usage: Some(extra(true, None, None, Some(12.428))),
        ..UsageInfo::default()
    };
    assert!(!kerry.credit_capped());

    let stale = UsageInfo {
        spend: Some(spend(false, Some(50.0), Some(50.0), Some(100.0))),
        extra_usage: Some(extra(false, None, None, Some(100.0))),
        ..UsageInfo::default()
    };
    assert!(!stale.credit_capped(), "billing off on both blocks");
}

/// F8/M5+M6 (A7 re-anchor): a `clauth start` copy-back of a different account's
/// login leaves the profile anchored to A holding B's token; the next `/profile`
/// re-anchors A→B inside its hold — the usage cache is re-seeded with ONLY that
/// body's plan, the durable stamp is re-written, and the decision flags the
/// re-anchor for the drain's memory forget.
#[test]
fn a_profile_read_reanchors_and_seeds_only_the_body_plan() {
    use crate::profile_cache::{
        ACCOUNT_ID_CACHE_FILE, PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache,
    };
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p3");
    crate::testutil::register_names(&["p3"]);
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
    // A copy-back of account B's login: the store holds B's token while the
    // anchor still names account A.
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(tok("at-b"));
    crate::profile::save_profile(&profile).expect("save");
    seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("u-a".to_string())),
    );
    assert_eq!(
        load_profile_cache::<crate::profile::AccountId>(&name, ACCOUNT_ID_CACHE_FILE)
            .as_deref()
            .map(|u| u.to_string()),
        Some("u-a".to_string()),
        "precondition: the copy-back left the anchor at A"
    );
    // Seed a throughput cache on the plain-OAuth profile: its throughput
    // identity is the anchor digest, so A→B moves it and the re-anchor must
    // forget the file too (R2).
    crate::profile_cache::write_profile_cache(
        &name,
        crate::throughput::THROUGHPUT_CACHE_FILE,
        &0u64,
    );

    // `/profile` answers uuid u-b: the stored token at-b authenticates as B.
    let (base, handle) = serve_endpoints_raw(1, |_path, _i| {
        (200, r#"{"account":{"uuid":"u-b"}}"#.to_string())
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);
    let mut decision = ProfileFetchDecision::default();
    let _ = fetch_profile_plan(&name, "at-b", true, None, &mut decision);
    let _ = handle.join().expect("join stub");

    assert!(decision.reanchored, "the read re-anchors A→B");
    assert_eq!(
        load_profile_cache::<crate::profile::AccountId>(&name, ACCOUNT_ID_CACHE_FILE)
            .as_deref()
            .map(|u| u.to_string()),
        Some("u-b".to_string()),
        "the anchor moved to B"
    );
    assert!(
        !crate::profile_cache::profile_cache_path(&name, crate::throughput::THROUGHPUT_CACHE_FILE)
            .is_some_and(|p| p.exists()),
        "the re-anchor forgets the throughput cache when its identity moved"
    );
    let cache = load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
        .expect("the re-anchor seeded the usage cache");
    assert!(
        cache.five_hour.is_none() && cache.seven_day.is_none(),
        "the re-anchor seed holds only the body's plan, never a stale reading"
    );
    assert!(cache.plan.is_some(), "the plan comes from that body");
    // The scheduler's re-seed reads exactly this shape (a plan, no windows, no
    // `fetched_at`) as a plan-only seed and leaves the new login's `/usage` due
    // on the next tick; a dated or windowed seed would stamp its cadence.
    assert!(
        cache.windows().is_empty() && cache.fetched_at.is_none(),
        "the re-anchor seed is plan-only: no window and no fetch time"
    );
    assert!(
        crate::profile_cache::profile_cache_path(&name, PROFILE_FETCHED_CACHE_FILE)
            .is_some_and(|p| p.exists()),
        "the re-anchor re-writes the durable /profile stamp"
    );
}

/// The `/profile` ride-along is a write path of the fetch worker: one that runs
/// under a spent lease ticket re-anchors nothing and seeds nothing, and the
/// same read under a current ticket does.
#[test]
fn a_profile_read_under_a_spent_ticket_writes_no_ride_along() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache};
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p5");
    crate::testutil::register_names(&["p5"]);
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-b".to_string(),
            refresh_token: Some("at-b-rt".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("u-a".to_string())),
    );
    let anchor = || {
        load_profile_cache::<crate::profile::AccountId>(&name, ACCOUNT_ID_CACHE_FILE)
            .as_deref()
            .map(|u| u.to_string())
    };
    let lease = crate::daemon::FetchLease::new();
    let read_under = |ticket: crate::daemon::LeaseTicket<'_>| {
        let (base, handle) = serve_endpoints_raw(1, |_path, _i| {
            (200, r#"{"account":{"uuid":"u-b"}}"#.to_string())
        });
        let _sandbox = EndpointSandbox::new(&home, &base);
        let mut decision = ProfileFetchDecision {
            lease: Some(ticket),
            ..ProfileFetchDecision::default()
        };
        let _ = fetch_profile_plan(&name, "at-b", true, None, &mut decision);
        let _ = handle.join().expect("join stub");
        decision.reanchored
    };

    assert!(
        !read_under(crate::testutil::spent_lease_ticket(&lease)),
        "a read under a spent ticket re-anchored"
    );
    assert_eq!(
        anchor().as_deref(),
        Some("u-a"),
        "a read under a spent ticket moved the anchor"
    );
    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE).is_none(),
        "a read under a spent ticket seeded the usage cache"
    );

    let current = lease.acquire_ticket().expect("retake the fetch lease");
    assert!(
        read_under(current),
        "control: the same read under a current ticket re-anchors"
    );
    assert_eq!(
        anchor().as_deref(),
        Some("u-b"),
        "control: the anchor moves"
    );
}

/// A `/profile` read that re-anchors the profile on another account drops its
/// credit refusal, as a login as another account does: the refusal was the old
/// account's. The control, the same read naming the anchored account, keeps
/// it.
#[test]
fn a_profile_read_on_another_account_drops_a_credit_refusal() {
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};
    let home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["p3"]);
    let name = crate::profile::ProfileName::from("p3");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-b".to_string(),
            refresh_token: Some("at-b-rt".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    let refused_after = |uuid: &'static str| {
        seed_login_anchor(
            &name,
            Some(&crate::profile::AccountId::from("u-a".to_string())),
        );
        crate::profile_cache::write_credit_refusal(
            &name,
            &crate::profile_cache::CreditRefusal {
                at_ms: crate::usage::now_ms() + 60_000,
                file: std::path::PathBuf::from("/p/a.jsonl"),
                uuid: None,
            },
        );
        assert!(
            crate::profile_cache::credit_refusal(&name).is_some(),
            "fixture control: the refusal is on record"
        );
        let (base, handle) = serve_endpoints_raw(1, move |_path, _i| {
            (200, format!(r#"{{"account":{{"uuid":"{uuid}"}}}}"#))
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        let mut decision = ProfileFetchDecision::default();
        let _ = fetch_profile_plan(&name, "at-b", true, None, &mut decision);
        let _ = handle.join().expect("join stub");
        crate::profile_cache::credit_refusal(&name).is_some()
    };
    assert!(refused_after("u-a"), "the anchored account's read keeps it");
    assert!(!refused_after("u-b"), "a read on another account drops it");
}

/// F6/R2 (keyed arm): a hybrid's throughput identity is its endpoint auth
/// (base_url + key), which an OAuth re-anchor does not move — the throughput
/// cache is kept, unlike a plain-OAuth profile's anchor-digest identity.
#[test]
fn a_reanchor_keeps_a_hybrids_throughput_cache() {
    use crate::profile_cache::{ACCOUNT_ID_CACHE_FILE, load_profile_cache};
    use crate::testutil::{EndpointSandbox, serve_endpoints_raw};

    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p4");
    crate::testutil::register_names(&["p4"]);
    let mut profile = crate::profile::Profile::new(
        "p4".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("key".to_string()),
    );
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-b".to_string(),
            refresh_token: Some("at-b-rt".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    crate::usage::seed_login_anchor(
        &name,
        Some(&crate::profile::AccountId::from("u-a".to_string())),
    );
    crate::profile_cache::write_profile_cache(
        &name,
        crate::throughput::THROUGHPUT_CACHE_FILE,
        &0u64,
    );

    let (base, handle) = serve_endpoints_raw(1, |_path, _i| {
        (200, r#"{"account":{"uuid":"u-b"}}"#.to_string())
    });
    let _sandbox = EndpointSandbox::new(&_home, &base);
    let mut decision = ProfileFetchDecision::default();
    let _ = fetch_profile_plan(&name, "at-b", true, None, &mut decision);
    let _ = handle.join().expect("join stub");

    assert!(decision.reanchored, "the read re-anchors A→B");
    assert_eq!(
        load_profile_cache::<crate::profile::AccountId>(&name, ACCOUNT_ID_CACHE_FILE)
            .as_deref()
            .map(|u| u.to_string()),
        Some("u-b".to_string()),
        "the anchor moved to B"
    );
    assert!(
        crate::profile_cache::profile_cache_path(&name, crate::throughput::THROUGHPUT_CACHE_FILE)
            .is_some_and(|p| p.exists()),
        "a hybrid's endpoint-auth throughput identity survives an OAuth re-anchor"
    );
}

/// A seeded plan survives a forced `/profile` that fails (A4-keep): the seed
/// wrote no stamp, so the read stays due, and a failed read writes no plan —
/// the seeded tier stays on disk for the next read.
#[test]
fn the_seeded_plan_survives_a_failed_forced_profile() {
    use crate::profile::{AccountId, AppConfig, AppState, ClaudeCredentials, OAuthToken};
    use crate::profile_cache::{PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache};
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("acct");

    let plan = crate::usage::PlanInfo {
        tier: crate::usage::PlanTier::Max(Some(5)),
        email: Some(crate::usage::AccountEmail {
            address: "cloudy@example.com".to_string(),
            account: AccountId::from("u-1"),
        }),
        ..crate::usage::PlanInfo::default()
    };
    let creds = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "minted-access".to_string(),
            refresh_token: Some("minted-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..OAuthToken::default_extra()
        }),
    };
    let snapshot = crate::actions::CaptureSnapshot {
        credentials: Some(creds),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::Proven(AccountId::from("u-1")),
        plan: Some(plan),
    };
    crate::actions::capture_into_profile(
        &mut AppConfig {
            state: AppState::default(),
            profiles: vec![],
        },
        "acct".to_string(),
        Default::default(),
        None,
        snapshot,
    )
    .expect("install the seeded login");

    assert!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
            .and_then(|u| u.plan)
            .is_some(),
        "precondition: the seed is on disk"
    );
    assert!(
        load_profile_cache::<u64>(&name, PROFILE_FETCHED_CACHE_FILE).is_none(),
        "precondition: the seed wrote no stamp, so /profile is due"
    );

    // A forced `/profile` the endpoint answers with a 500.
    let (base, handle) =
        crate::testutil::serve_endpoints_raw(1, |_path, _i| (500, "{}".to_string()));
    let _sandbox = crate::testutil::EndpointSandbox::new(&_home, &base);
    let fetched = fetch_profile_plan(
        &name,
        "minted-access",
        true,
        None,
        &mut ProfileFetchDecision::default(),
    );
    handle.join().expect("join the stub");

    assert!(fetched.is_none(), "the failed read yields no plan");
    assert_eq!(
        load_profile_cache::<crate::usage::UsageInfo>(&name, USAGE_CACHE_FILE)
            .and_then(|u| u.plan)
            .map(|p| p.tier),
        Some(crate::usage::PlanTier::Max(Some(5))),
        "the failed forced read leaves the seeded plan on disk"
    );
}

/// The probe body's plan rides `LoginProfile` out of the raw-body mapping — the
/// same tier + paired email a `/profile` read would cache, so the login seed is
/// the exact plan the probe carried.
#[test]
fn login_profile_from_raw_carries_the_probe_plan() {
    let p: RawProfile = serde_json::from_str(
        r#"{"account":{"uuid":"u-1","email":"cloudy@example.com"},"organization":{"organization_type":"claude_max","rate_limit_tier":"default_claude_max_5x"}}"#,
    )
    .expect("the profile parses");
    let login = login_profile_from_raw(p);
    assert_eq!(
        login.plan.tier,
        crate::usage::PlanTier::Max(Some(5)),
        "the probe carries the body's exact tier"
    );
    assert_eq!(
        login.plan.email.as_ref().map(|e| e.account.as_str()),
        Some("u-1"),
        "and the email paired with the account it was read for"
    );
}

/// The shared usage agent (`/usage`, `/profile`, the typed providers) bounds
/// the whole call at its two phase deadlines (4 s connect + 8 s headers), so a
/// stalled body ends at 12 s instead of hanging the fetch leg.
#[test]
fn the_usage_agent_bounds_the_whole_call_at_its_deadlines() {
    let _home = crate::testutil::HomeSandbox::new();
    let timeouts = http_agent().config().timeouts();
    assert_eq!(timeouts.connect, Some(Duration::from_secs(4)));
    assert_eq!(timeouts.recv_response, Some(Duration::from_secs(8)));
    assert_eq!(timeouts.global, Some(Duration::from_secs(12)));
    assert_eq!(timeouts.global, Some(USAGE_HTTP_DEADLINES));
}

#[test]
fn a_usage_agent_fails_a_stalled_body_at_its_whole_call_bound() {
    let _home = crate::testutil::HomeSandbox::new();
    let bound = Duration::from_millis(200);
    crate::testutil::assert_stalled_body_fails_at(usage_agent(bound), bound);
}

#[test]
fn a_usage_agent_reads_a_body_served_within_its_bound() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::assert_prompt_body_reads(usage_agent(Duration::from_millis(200)));
}

/// Behind a TLS-inspecting proxy an endpoint presents a chain rooted in a CA
/// the OS trusts but the bundled WebPKI roots do not carry (ureq's default
/// `RootCerts::WebPki`, measured against the 3.4.2 registry source). The
/// production agent's root decision honors `SSL_CERT_FILE` — curl/OpenSSL
/// semantics: the env file replaces the store — so a chain rooted at the
/// vendored CA verifies once the env names it; on the pre-change build the
/// WebPKI store refuses it with `UnknownIssuer`.
#[test]
fn the_usage_agent_verifies_a_chain_whose_root_ssl_cert_file_names() {
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    // The pin borrows the sandbox, so HOME_TEST_LOCK serializes this env
    // mutation against every other test touching the env, and the compiler
    // rejects dropping the sandbox first.
    let home = crate::testutil::HomeSandbox::new();

    let dir = tempfile::tempdir().expect("tempdir");
    let ca = dir.path().join("gateway-ca.pem");
    std::fs::write(&ca, include_str!("../fixtures/tls-root-bundle/ca.crt")).expect("write ca");

    let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
        ureq::tls::parse_pem(include_str!("../fixtures/tls-root-bundle/leaf.crt").as_bytes())
            .filter_map(|item| match item {
                Ok(ureq::tls::PemItem::Certificate(cert)) => {
                    Some(rustls::pki_types::CertificateDer::from(cert.der().to_vec()))
                }
                _ => None,
            })
            .collect();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        include_bytes!("../fixtures/tls-root-bundle/leaf.key.der").to_vec(),
    ));
    // Pin the provider rather than taking a process-wide default: ureq builds
    // rustls in this binary too.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("server config");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let server_tls = Arc::new(config);

    let _env = crate::testutil::EnvPin::new(&home, &[("SSL_CERT_FILE", Some(ca.as_os_str()))]);

    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let port = listener.local_addr().expect("addr").port();

    let answer = std::thread::scope(|scope| {
        scope.spawn(move || {
            // Non-blocking accept polled against a deadline: a client that never
            // connects must fail the test, not hang the scope join in `accept`.
            let deadline = Instant::now() + Duration::from_secs(10);
            let stream = loop {
                if Instant::now() > deadline {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            };
            stream.set_nonblocking(false).ok();
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let conn = rustls::ServerConnection::new(server_tls).expect("server conn");
            let mut tls = rustls::StreamOwned::new(conn, stream);
            // Drain the WHOLE request before answering: a close that leaves
            // request bytes unread sends RST, and an RST can discard the
            // client's not-yet-read response.
            crate::testutil::drain_http_request(&mut tls);
            let body = br#"{"five_hour":{"utilization":1.0}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // A client that refused our chain hangs up mid-handshake: that is
            // the refusal under test, so it must end the server quietly and
            // leave the verdict to the client's own result.
            if tls.write_all(response.as_bytes()).is_err() {
                return;
            }
            if tls.write_all(body).is_err() || tls.flush().is_err() {
                return;
            }
            tls.conn.send_close_notify();
            let _ = tls.flush();
            let _ = tls.sock.shutdown(std::net::Shutdown::Write);
            let mut discard = [0u8; 4096];
            while tls.read(&mut discard).is_ok_and(|n| n > 0) {}
        });
        usage_agent(Duration::from_secs(10))
            .get(format!("https://127.0.0.1:{port}/v1/usage"))
            .header("User-Agent", "clauth-test")
            .call()
            .map(|response| response.status().as_u16())
    });

    assert_eq!(
        answer.expect("fetch over the SSL_CERT_FILE-rooted chain"),
        200,
        "SSL_CERT_FILE names the root, so the inspecting-proxy chain verifies"
    );
}
