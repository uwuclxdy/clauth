#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(unsafe_code)]

use super::*;
use std::collections::BTreeMap;

use crate::profile::{AppConfig, AppState, ClaudeCredentials, OAuthToken, Profile, ProfileName};
use crate::profile_cache::{USAGE_CACHE_FILE, write_profile_cache};
use crate::providers::Provider;
use crate::testutil::HomeSandbox;
use crate::usage::{PlanInfo, PlanTier, UsageInfo};

fn oauth_profile(name: &str, refresh: &str) -> Profile {
    Profile {
        model_picker: None,
        name: name.into(),
        base_url: None,
        api_key: None,
        auto_start: false,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: BTreeMap::new(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: None,
        weekly_threshold: None,
        last_resort: false,
        preferred: false,
        preferred_days: Vec::new(),
        plan_ends: None,
        plan_renews: None,
        rolling_token: false,
        max_auto_spend: None,
        check_weekly: true,
        check_scoped: true,
        check_credit_cap: true,
        bell_threshold: None,
        disabled: false,
        console: None,
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: format!("at-{name}"),
                refresh_token: Some(refresh.to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        }),
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

fn endpoint_profile(name: &str) -> Profile {
    Profile {
        model_picker: None,
        name: name.into(),
        base_url: Some("https://example.test".to_string()),
        api_key: Some("sk-x".to_string()),
        auto_start: false,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: BTreeMap::new(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: None,
        weekly_threshold: None,
        last_resort: false,
        preferred: false,
        preferred_days: Vec::new(),
        plan_ends: None,
        plan_renews: None,
        rolling_token: false,
        max_auto_spend: None,
        check_weekly: true,
        check_scoped: true,
        check_credit_cap: true,
        bell_threshold: None,
        disabled: false,
        console: None,
        credentials: None,
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

fn blank_profile(name: &str) -> Profile {
    Profile {
        model_picker: None,
        name: name.into(),
        base_url: None,
        api_key: None,
        auto_start: false,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: BTreeMap::new(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: None,
        weekly_threshold: None,
        last_resort: false,
        preferred: false,
        preferred_days: Vec::new(),
        plan_ends: None,
        plan_renews: None,
        rolling_token: false,
        max_auto_spend: None,
        check_weekly: true,
        check_scoped: true,
        check_credit_cap: true,
        bell_threshold: None,
        disabled: false,
        console: None,
        credentials: None,
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

fn live_oauth(refresh: Option<&str>) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-live".to_string(),
            refresh_token: refresh.map(str::to_string),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// The CLA-SPLIT lookup for a tree where no profile carries a sidecar — the
/// shape every pre-split test resolves under.
fn no_sidecars(_name: &crate::profile::ProfileName) -> Option<String> {
    None
}

/// A tree with no Keychain evidence — the shape every pre-keychain-tier test
/// resolves under.
fn no_keychain() -> Option<serde_json::Value> {
    None
}

/// The login block a Keychain item carries, beside the sibling keys the same
/// object holds (a real item stores the login as one key among many). Built
/// from the typed credentials serializer, so the blob's wire shape cannot
/// drift from the real one; a blank login is a logged-out shell with its
/// tokens blanked in place, as CC writes it.
fn keychain_blob(refresh: Option<&str>) -> serde_json::Value {
    let creds = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: refresh.map(|rt| format!("at-{rt}")).unwrap_or_default(),
            refresh_token: Some(refresh.unwrap_or_default().to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut blob = serde_json::to_value(&creds).expect("serialize");
    blob["organizationUuid"] = serde_json::json!("org-1");
    blob["mcpOAuth"] = serde_json::json!({});
    blob
}

/// The keychain read the resolution tier asks, standing in for the macOS
/// `security` subprocess (test builds gate the real one off).
fn keychain_holding(refresh: Option<&'static str>) -> impl Fn() -> Option<serde_json::Value> {
    move || Some(keychain_blob(refresh))
}

/// A stub CLA-SPLIT lookup over `(profile, installed access token)` pairs,
/// standing in for `claude::installed_session_token`'s disk read. The real one
/// already filters mis-filled sidecars out, so anything listed here is a token a
/// switch would genuinely install.
fn sidecars(
    pairs: &'static [(&'static str, &'static str)],
) -> impl Fn(&crate::profile::ProfileName) -> Option<String> {
    move |name| {
        pairs
            .iter()
            .find(|(p, _)| *p == name)
            .map(|(_, token)| (*token).to_string())
    }
}

/// A login with no refresh token — what a `claude setup-token` mint installs.
fn live_session_token(access: &str) -> ClaudeCredentials {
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

fn config_with(profiles: Vec<Profile>, active: Option<&str>) -> AppConfig {
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    AppConfig {
        state: AppState {
            active_profile: active.map(Into::into),
            profiles: names,
            ..Default::default()
        },
        profiles,
    }
}

#[test]
fn matches_profile_by_refresh_token() {
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            oauth_profile("personal", "rt-personal"),
        ],
        Some("work"),
    );
    assert_eq!(
        match_by_refresh_token(&config, "rt-personal"),
        Some(&crate::profile::ProfileName::from("personal"))
    );
}

#[test]
fn returns_none_when_no_profile_holds_token() {
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    assert_eq!(match_by_refresh_token(&config, "rt-stranger"), None);
}

#[test]
fn ties_break_on_active_profile() {
    // degenerate: duplicate profile dir gives two profiles the same token; active wins
    let config = config_with(
        vec![
            oauth_profile("first", "rt-shared"),
            oauth_profile("second", "rt-shared"),
        ],
        Some("second"),
    );
    assert_eq!(
        match_by_refresh_token(&config, "rt-shared"),
        Some(&crate::profile::ProfileName::from("second"))
    );
}

#[test]
fn endpoint_profiles_without_oauth_are_skipped() {
    let config = config_with(
        vec![endpoint_profile("api"), oauth_profile("work", "rt-work")],
        None,
    );
    assert_eq!(
        match_by_refresh_token(&config, "rt-work"),
        Some(&crate::profile::ProfileName::from("work"))
    );
}

#[test]
fn attributes_unmatched_login_to_credential_less_active() {
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_oauth(Some("rt-fresh"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("new"),
            Source::CredentialLessActive
        ))
    );
}

#[test]
fn token_match_wins_over_credential_less_active() {
    let config = config_with(
        vec![
            oauth_profile("personal", "rt-personal"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_oauth(Some("rt-personal"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("personal"),
            Source::RefreshMatch
        ))
    );
}

#[test]
fn no_attribution_when_active_profile_has_creds() {
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_oauth(Some("rt-fresh"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        None
    );
}

#[test]
fn no_attribution_when_no_active_profile() {
    let config = config_with(
        vec![blank_profile(&crate::profile::ProfileName::from("new"))],
        None,
    );
    let live = live_oauth(Some("rt-fresh"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        None
    );
}

#[test]
fn attributes_credential_less_active_without_loaded_refresh_token() {
    // active credential-less profile owns the session even when the loaded
    // file carries no refresh token (API-key/endpoint auth carries none).
    let config = config_with(
        vec![blank_profile(&crate::profile::ProfileName::from("new"))],
        Some("new"),
    );
    let live = live_oauth(None);
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("new"),
            Source::CredentialLessActive
        ))
    );
}

#[test]
fn attributes_api_key_active_when_credentials_file_absent() {
    // switching to an API-key profile deletes ~/.claude/.credentials.json, so
    // the loaded creds are `None`. the active profile still owns the session.
    let config = config_with(vec![endpoint_profile("api")], Some("api"));
    assert_eq!(
        resolve_profile(&config, None, false, None, &no_sidecars, &no_keychain),
        Some((
            &crate::profile::ProfileName::from("api"),
            Source::CredentialLessActive
        ))
    );
}

#[test]
fn no_credential_less_attribution_inside_session() {
    // inside a session (CLAUDE_CONFIG_DIR set), creds belong to the runtime profile —
    // suppress attribution so a credential-less active isn't incorrectly credited
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("active")),
        ],
        Some("active"),
    );
    let live = live_oauth(Some("rt-from-runtime"));
    assert_eq!(
        resolve_profile(&config, Some(&live), true, None, &no_sidecars, &no_keychain),
        None
    );
}

#[test]
fn token_match_still_works_inside_session() {
    // token-exact match is always valid, even inside a session
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("active")),
        ],
        Some("active"),
    );
    let live = live_oauth(Some("rt-work"));
    assert_eq!(
        resolve_profile(&config, Some(&live), true, None, &no_sidecars, &no_keychain),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::RefreshMatch
        ))
    );
}

#[test]
fn resolves_started_profile_in_runtime_session() {
    // `clauth start <blank>`: credential-less started profile owns the runtime session
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("work"),
    );
    let live = live_oauth(Some("rt-fresh"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            Some("new"),
            &no_sidecars,
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("new"),
            Source::SessionDir
        ))
    );
}

#[test]
fn started_profile_resolves_with_no_loaded_creds() {
    // no creds yet (pre-first-login) — started profile still owns the session
    let config = config_with(
        vec![blank_profile(&crate::profile::ProfileName::from("new"))],
        Some("work"),
    );
    assert_eq!(
        resolve_profile(&config, None, true, Some("new"), &no_sidecars, &no_keychain),
        Some((
            &crate::profile::ProfileName::from("new"),
            Source::SessionDir
        ))
    );
}

#[test]
fn token_match_wins_over_started_profile() {
    // token match is more precise than path-derived profile
    let config = config_with(
        vec![
            oauth_profile("personal", "rt-personal"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_oauth(Some("rt-personal"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            Some("new"),
            &no_sidecars,
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("personal"),
            Source::RefreshMatch
        ))
    );
}

#[test]
fn unknown_started_profile_is_not_resolved() {
    // profile no longer exists → falls through to in-session suppression, no invented match
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_oauth(Some("rt-fresh"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            Some("ghost"),
            &no_sidecars,
            &no_keychain
        ),
        None
    );
}

#[test]
fn disabled_profile_is_never_resolved_even_on_a_stale_token_match() {
    // A disabled profile's stored creds are left on disk untouched (disable
    // only flips the flag), so a stale live file that still matches its
    // refresh token must NOT surface it — disabled accounts are invisible to
    // `which` regardless of which resolution tier would otherwise match.
    let mut disabled = oauth_profile("acme", "rt-acme");
    disabled.disabled = true;
    let config = config_with(vec![disabled], None);
    let live = live_oauth(Some("rt-acme"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        None
    );
}

#[test]
fn disabled_profile_is_never_resolved_as_credential_less_active() {
    // Belt-and-suspenders: even if a disabled profile were somehow still the
    // active one (a pre-existing on-disk state from before this gate
    // existed), `which` must not attribute the session to it.
    let mut disabled = blank_profile(&crate::profile::ProfileName::from("acme"));
    disabled.disabled = true;
    let config = config_with(vec![disabled], Some("acme"));
    let live = live_oauth(None);
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &no_keychain
        ),
        None
    );
}

#[test]
fn session_token_install_is_attributed_to_its_profile() {
    // The regression: a switch installs `session-token.json` for a CLA-SPLIT
    // profile, and that mint carries no refresh token, so tier 1 cannot see it.
    // Without the sidecar tier the whole resolution falls through unresolved
    // and every statusline reading `clauth which` loses its account.
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_session_token("oat-work");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("work", "oat-work")]),
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::SessionTokenMatch
        ))
    );
}

#[test]
fn a_rotating_login_is_never_attributed_to_a_sidecar() {
    // The tier is gated on the loaded file carrying NO refresh token. A rotating
    // login whose refresh token matches nothing must stay unresolved even when a
    // sidecar happens to hold the same access token, or a stale live slot mid-
    // rotation would name a profile it is not running as.
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "oat-work".to_string(),
            refresh_token: Some("rt-elsewhere".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("work", "oat-work")]),
            &no_keychain
        ),
        None
    );
}

#[test]
fn session_token_match_wins_over_credential_less_active() {
    // Same precedence the refresh tier already has: an exact credential match is
    // more precise than "the active profile stores nothing".
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_session_token("oat-work");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("work", "oat-work")]),
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::SessionTokenMatch
        ))
    );
}

#[test]
fn session_token_ties_break_on_the_active_profile() {
    // One mint captured into two profiles (a duplicated account). The active one
    // is the honest answer for the live slot.
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("copy")),
        ],
        Some("copy"),
    );
    let live = live_session_token("oat-shared");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("work", "oat-shared"), ("copy", "oat-shared")]),
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("copy"),
            Source::SessionTokenMatch
        ))
    );
}

#[test]
fn session_token_match_still_works_inside_a_session() {
    // An exact credential match is valid wherever it is asked from, so a session
    // on a custom `CLAUDE_CONFIG_DIR` resolves the same as a bare one.
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_session_token("oat-work");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            None,
            &sidecars(&[("work", "oat-work")]),
            &no_keychain
        ),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::SessionTokenMatch
        ))
    );
}

#[test]
fn disabled_profile_is_never_resolved_on_a_session_token_match() {
    // Disabling leaves the sidecar on disk, so the new tier needs the same gate
    // every other tier passes through.
    let mut disabled = oauth_profile("acme", "rt-acme");
    disabled.disabled = true;
    let config = config_with(vec![disabled], None);
    let live = live_session_token("oat-acme");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("acme", "oat-acme")]),
            &no_keychain
        ),
        None
    );
}

#[test]
fn a_blank_access_token_never_matches_a_sidecar() {
    // Claude Code's logged-out shell blanks the tokens in place. A stub sidecar
    // that also read back blank would otherwise attribute the shell to it.
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_session_token("");
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &sidecars(&[("work", "")]),
            &no_keychain
        ),
        None
    );
}

#[test]
fn keychain_login_is_attributed_when_the_file_tier_misses() {
    // The #105 shape: after CC migrates its login into the Keychain, the live
    // file is gone or stale, so tiers 1/1b miss — the item's login is the only
    // evidence left.
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_oauth(Some("rt-stale"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &keychain_holding(Some("rt-work"))
        ),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::KeychainMatch
        ))
    );
}

#[test]
fn keychain_match_outranks_the_session_dir_claim() {
    // A credential match is more precise than the path claim, exactly like
    // tiers 1/1b: the namespaced item holds the login CC actually runs on,
    // which outranks the runtime dir's name.
    let config = config_with(
        vec![
            oauth_profile("personal", "rt-personal"),
            blank_profile(&crate::profile::ProfileName::from("new")),
        ],
        Some("new"),
    );
    let live = live_oauth(Some("rt-stale"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            Some("new"),
            &no_sidecars,
            &keychain_holding(Some("rt-personal"))
        ),
        Some((
            &crate::profile::ProfileName::from("personal"),
            Source::KeychainMatch
        ))
    );
}

#[test]
fn file_refresh_match_outranks_the_keychain_item() {
    // Tier 1 keeps its precedence: the file still answering means the
    // migration has not happened, and the file's login is the live one.
    let config = config_with(
        vec![
            oauth_profile("work", "rt-work"),
            oauth_profile("personal", "rt-personal"),
        ],
        Some("work"),
    );
    let live = live_oauth(Some("rt-personal"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &keychain_holding(Some("rt-work"))
        ),
        Some((
            &crate::profile::ProfileName::from("personal"),
            Source::RefreshMatch
        ))
    );
}

#[test]
fn keychain_login_attributes_inside_a_custom_config_dir() {
    // A custom `CLAUDE_CONFIG_DIR` (not a clauth runtime) gets no SessionDir
    // tier — but its namespaced item is evidence, so the scope-both pick
    // resolves it too.
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let live = live_oauth(Some("rt-stale"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            true,
            None,
            &no_sidecars,
            &keychain_holding(Some("rt-work"))
        ),
        Some((
            &crate::profile::ProfileName::from("work"),
            Source::KeychainMatch
        ))
    );
}

#[test]
fn a_blank_keychain_login_is_no_evidence() {
    // A logged-out shell blanks its login in place: the tier must fall
    // through, never attribute the empty pair.
    let config = config_with(
        vec![blank_profile(&crate::profile::ProfileName::from("new"))],
        Some("new"),
    );
    let live = live_oauth(Some("rt-stale"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &keychain_holding(None)
        ),
        Some((
            &crate::profile::ProfileName::from("new"),
            Source::CredentialLessActive
        ))
    );
}

#[test]
fn disabled_profile_is_never_resolved_on_a_keychain_match() {
    let mut disabled = oauth_profile("acme", "rt-acme");
    disabled.disabled = true;
    let config = config_with(vec![disabled], None);
    let live = live_oauth(Some("rt-stale"));
    assert_eq!(
        resolve_profile(
            &config,
            Some(&live),
            false,
            None,
            &no_sidecars,
            &keychain_holding(Some("rt-acme"))
        ),
        None
    );
}

#[test]
fn the_global_keychain_evidence_service_is_the_bare_item() {
    // The bare arm is what the issue's repro needs; the namespaced arm needs
    // the canonicalized dir and is covered by the macOS real-item leg.
    assert_eq!(
        keychain_evidence_service(None).as_deref(),
        Some(crate::claude::CLAUDE_KEYCHAIN_SERVICE)
    );
}

#[test]
fn keychain_cache_entry_serves_fresh_and_rejects_stale() {
    let entry = KeychainEvidenceEntry {
        at: 1000,
        blob: Some(keychain_blob(Some("rt-work"))),
    };
    let entry = Some(&entry);
    assert!(
        keychain_cache_entry(entry, 1029).is_some(),
        "a 29 s old entry is fresh"
    );
    assert!(
        keychain_cache_entry(entry, 1030).is_some(),
        "a 30 s old entry is still fresh (TTL inclusive)"
    );
    assert!(
        keychain_cache_entry(entry, 1031).is_none(),
        "a 31 s old entry is stale"
    );
    assert!(
        keychain_cache_entry(None, 1000).is_none(),
        "an absent entry is a miss"
    );
}

#[test]
fn keychain_cache_write_reads_back_owner_only_and_preserves_other_services() {
    let _home = HomeSandbox::new();
    let dir = keychain_cache_dir().expect("the sandbox home resolves");
    write_keychain_cache_entry(
        &dir,
        "svc-a",
        &KeychainEvidenceEntry {
            at: 1000,
            blob: Some(keychain_blob(Some("rt-a"))),
        },
    )
    .expect("write a");
    write_keychain_cache_entry(
        &dir,
        "svc-b",
        &KeychainEvidenceEntry {
            at: 2000,
            blob: None,
        },
    )
    .expect("write b");
    let a = read_keychain_cache_entry(&dir, "svc-a").expect("read a");
    assert_eq!(a.at, 1000);
    assert_eq!(
        a.blob.as_ref().expect("a holds a blob")["claudeAiOauth"]["refreshToken"],
        "rt-a"
    );
    let b = read_keychain_cache_entry(&dir, "svc-b").expect("read b");
    assert_eq!(b.at, 2000);
    assert_eq!(b.blob, None, "an absent item caches as no evidence");
    #[cfg(unix)]
    {
        assert_eq!(
            mode(&keychain_cache_entry_path(&dir, "svc-a")),
            0o600,
            "the cache is owner-only"
        );
        assert_eq!(mode(&dir), 0o700, "the cache dir is owner-only");
    }
}

/// An entry wraps one credential blob, which an `mcpOAuth` map can push past
/// the 64 KiB record cap; the entry still reads back whole.
#[test]
fn a_keychain_cache_entry_past_the_record_cap_still_reads_back() {
    let _home = HomeSandbox::new();
    let dir = keychain_cache_dir().expect("the sandbox home resolves");
    let mut blob = keychain_blob(Some("rt-big"));
    blob["mcpOAuth"] = serde_json::json!({ "pad": "x".repeat(70 * 1024) });
    write_keychain_cache_entry(
        &dir,
        "svc-big",
        &KeychainEvidenceEntry {
            at: 1000,
            blob: Some(blob),
        },
    )
    .expect("write the large entry");
    let read = read_keychain_cache_entry(&dir, "svc-big").expect("a 70 KiB entry reads back");
    assert_eq!(
        read.blob.as_ref().expect("the entry holds its blob")["claudeAiOauth"]["refreshToken"],
        "rt-big"
    );
}

#[test]
fn an_unparseable_keychain_cache_is_a_miss() {
    let _home = HomeSandbox::new();
    let dir = keychain_cache_dir().expect("the sandbox home resolves");
    write_keychain_cache_entry(
        &dir,
        "svc",
        &KeychainEvidenceEntry {
            at: 1000,
            blob: None,
        },
    )
    .expect("seed the file (and its dir)");
    std::fs::write(keychain_cache_entry_path(&dir, "svc"), b"not json").expect("corrupt");
    assert!(
        read_keychain_cache_entry(&dir, "svc").is_none(),
        "a corrupt cache reads as absent"
    );
}

#[test]
fn a_stale_keychain_cache_entry_is_swept_on_the_next_write() {
    let _home = HomeSandbox::new();
    let dir = keychain_cache_dir().expect("the sandbox home resolves");
    write_keychain_cache_entry(
        &dir,
        "svc-old",
        &KeychainEvidenceEntry {
            at: 1000,
            blob: None,
        },
    )
    .expect("write old");
    let old_path = keychain_cache_entry_path(&dir, "svc-old");
    crate::testutil::set_mtime(
        &old_path,
        std::time::SystemTime::now()
            - std::time::Duration::from_secs(KEYCHAIN_EVIDENCE_RETENTION_SECS * 2),
    );
    write_keychain_cache_entry(
        &dir,
        "svc-new",
        &KeychainEvidenceEntry {
            at: 2000,
            blob: Some(keychain_blob(Some("rt-new"))),
        },
    )
    .expect("write new");
    assert!(!old_path.exists(), "the stale entry is swept");
    assert!(
        keychain_cache_entry_path(&dir, "svc-new").exists(),
        "the fresh entry stays"
    );
    assert_eq!(
        read_keychain_cache_entry(&dir, "svc-new")
            .expect("read new")
            .at,
        2000
    );
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

/// An OAuth profile whose login token claims `sub`, the tier this field reported
/// forever before the cache became the first answer.
fn oauth_profile_claiming(name: &str, refresh: &str, sub: &str) -> Profile {
    let mut profile = oauth_profile(name, refresh);
    if let Some(oauth) = profile
        .credentials
        .as_mut()
        .and_then(|c| c.claude_ai_oauth.as_mut())
    {
        oauth.subscription_type = Some(sub.to_string());
    }
    profile
}

/// Persist a `/profile` plan for `name` — the on-disk cache every JSON surface
/// resolves a tier through. Needs a live [`HomeSandbox`].
fn cache_plan(name: &str, tier: PlanTier, status: Option<&str>) {
    // The cache write is gated on the on-disk record; persisting this plan is
    // the helper's whole job.
    crate::testutil::register_names(&[name]);
    let usage = UsageInfo {
        plan: Some(PlanInfo {
            tier,
            plan_display_name: None,
            subscription_status: status.map(str::to_string),
            codex_plan: None,
            email: None,
        }),
        ..Default::default()
    };
    write_profile_cache(
        &crate::profile::ProfileName::from(name),
        USAGE_CACHE_FILE,
        &usage,
    );
}

/// `which --json`'s `tier` is `null` when nothing on disk claims a tier, which
/// is what `status.json` and the MCP tools already emit for the same account —
/// the bare "Claude" this field used to print was a plan the account never had,
/// and it made the three surfaces disagree.
#[test]
fn json_tier_is_null_when_no_tier_is_known() {
    let _home = HomeSandbox::new();
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let resolved = ("work".to_string(), Source::RefreshMatch);
    let value = json_view(&config, Some(&resolved));

    assert_eq!(
        value["profile"], "work",
        "fixture control: profile resolved"
    );
    assert!(
        value["tier"].is_null(),
        "tier must be null with no fetched plan and no token claim, got {}",
        value["tier"]
    );
}

/// A never-fetched account has no cache to read, so the login token's claim is
/// still the answer rather than a `null` that would read as "no plan".
#[test]
fn json_tier_falls_back_to_the_token_claim_with_no_cache() {
    let _home = HomeSandbox::new();
    let config = config_with(
        vec![oauth_profile_claiming("work", "rt-work", "max")],
        Some("work"),
    );
    let resolved = ("work".to_string(), Source::RefreshMatch);

    assert_eq!(json_view(&config, Some(&resolved))["tier"], "Max");
}

/// A cached plan outranks the token claim. The multiplier is the discriminator:
/// the token carries a bare `max` and nothing else, so `Ultra` (the 20x tier) is
/// unreachable by the token path and can only have come off the cache.
#[test]
fn json_tier_reports_the_cached_plan_over_the_token_claim() {
    let _home = HomeSandbox::new();
    let config = config_with(
        vec![oauth_profile_claiming("work", "rt-work", "max")],
        Some("work"),
    );
    cache_plan("work", PlanTier::Max(Some(20)), None);
    let resolved = ("work".to_string(), Source::RefreshMatch);

    assert_eq!(json_view(&config, Some(&resolved))["tier"], "Ultra");
}

/// The defect this field carried: a Pro account canceled AFTER login kept
/// reporting `Claude Pro` here forever. `subscription_type` is written once at
/// login and no refresh response carries a replacement, so the token cannot
/// learn about the `claude_free` downgrade — while `status.json` and the MCP
/// tools, reading the cache, had been reporting `Free` all along.
#[test]
fn json_tier_reports_a_canceled_accounts_real_tier_not_its_login_claim() {
    let _home = HomeSandbox::new();
    let profile = oauth_profile_claiming("kerry", "rt-kerry", "pro");
    assert_eq!(
        profile
            .credentials
            .as_ref()
            .and_then(|c| c.claude_ai_oauth.as_ref())
            .and_then(|o| o.subscription_type.as_deref()),
        Some("pro"),
        "fixture control: the stale login claim the cache has to outrank"
    );
    let config = config_with(vec![profile], Some("kerry"));
    cache_plan("kerry", PlanTier::Free, Some("canceled"));
    let resolved = ("kerry".to_string(), Source::RefreshMatch);

    assert_eq!(json_view(&config, Some(&resolved))["tier"], "Free");
}

/// One account, one tier, on both surfaces reachable from here. `status.json` is
/// driven through its own builder, so this is a real cross-surface check.
///
/// The MCP `profiles` surface is NOT asserted here: it resolves tiers through
/// `which::resolve_active`, and its tier pins live in
/// `tests/inline/mcp_profiles_tool.rs`. Recomputing `tier_label` in this test
/// instead would re-evaluate the very expression `json_view` runs internally and
/// assert a value against itself.
#[test]
fn json_tier_agrees_with_the_status_json_surface() {
    let _home = HomeSandbox::new();
    let config = config_with(
        vec![oauth_profile_claiming("kerry", "rt-kerry", "pro")],
        Some("kerry"),
    );
    cache_plan("kerry", PlanTier::Free, Some("canceled"));
    let resolved = ("kerry".to_string(), Source::RefreshMatch);

    let which = json_view(&config, Some(&resolved));
    let status =
        serde_json::to_value(crate::daemon::build_status(&config, 60_000, None, false)).unwrap();

    assert_eq!(which["tier"], "Free", "fixture control: the cached tier");
    assert_eq!(
        status["profiles"][0]["name"], "kerry",
        "fixture control: the status body's one row is this account"
    );
    assert_eq!(status["profiles"][0]["tier"], which["tier"]);
}

/// An unresolved session emits every field as `null` rather than dropping them,
/// so a consumer's key lookup never has to branch on presence.
#[test]
fn json_tier_is_null_when_nothing_resolved() {
    // `json_view` reaches `tps_view` -> `load_cache` -> `home_dir`, which panics
    // in a test build without a sandbox override.
    let _home = HomeSandbox::new();
    let config = config_with(vec![oauth_profile("work", "rt-work")], Some("work"));
    let value = json_view(&config, None);

    assert!(value["profile"].is_null());
    assert!(value["tier"].is_null());
    // `get`, not `value["base_url"]`: indexing answers `Null` for a key that was
    // never emitted, so it cannot tell a null field from a dropped one — the
    // very distinction this test's contract rests on.
    assert_eq!(value.get("base_url"), Some(&serde_json::Value::Null));
}

/// A third-party profile publishes the endpoint its requests route to, matching
/// what `status.json` publishes for the same profile. `tier` answers only for an
/// Anthropic plan, so this field is the one thing on the surface that names where
/// a third-party session actually goes.
#[test]
fn json_base_url_carries_a_third_partys_endpoint() {
    let _home = HomeSandbox::new();
    let mut profile = endpoint_profile("deepseek");
    profile.base_url = Some("https://api.deepseek.com/anthropic".to_string());
    profile.provider = Some(Provider::DeepSeek);
    let config = config_with(vec![profile], Some("deepseek"));
    let resolved = ("deepseek".to_string(), Source::CredentialLessActive);

    let value = json_view(&config, Some(&resolved));
    let status =
        serde_json::to_value(crate::daemon::build_status(&config, 60_000, None, false)).unwrap();

    assert_eq!(value["base_url"], "https://api.deepseek.com/anthropic");
    assert!(
        value["tier"].is_null(),
        "a third-party profile claims no Anthropic plan, got {}",
        value["tier"]
    );
    assert_eq!(
        status["profiles"][0]["base_url"], value["base_url"],
        "the endpoint reads the same on both JSON surfaces"
    );
}

/// The other direction: an Anthropic account routes nowhere special, so the
/// field is `null` while the tier still answers.
#[test]
fn json_base_url_is_null_for_an_anthropic_account() {
    let _home = HomeSandbox::new();
    let config = config_with(
        vec![oauth_profile_claiming("work", "rt-work", "max")],
        Some("work"),
    );
    let resolved = ("work".to_string(), Source::RefreshMatch);

    let value = json_view(&config, Some(&resolved));
    // Present-and-null, not absent: see `json_tier_is_null_when_nothing_resolved`.
    assert_eq!(value.get("base_url"), Some(&serde_json::Value::Null));
    assert_eq!(
        value["tier"], "Max",
        "fixture control: the account still reports its tier"
    );
}

/// The shape a reader gets wrong: a profile can hold a `base_url` AND stored
/// OAuth credentials, since setting an endpoint never drops them. With no api
/// key of its own the two fields are independent — `usage_cache_is_third_party`
/// stays false, its figures still live in the OAuth cache, so the stored pair's
/// tier still reports while requests route elsewhere.
#[test]
fn json_publishes_both_an_endpoint_and_a_tier_for_a_hybrid_profile() {
    let _home = HomeSandbox::new();
    let mut profile = oauth_profile_claiming("hybrid", "rt-hybrid", "max");
    profile.base_url = Some("https://example.test".to_string());
    let config = config_with(vec![profile], Some("hybrid"));
    let resolved = ("hybrid".to_string(), Source::RefreshMatch);

    let value = json_view(&config, Some(&resolved));
    assert_eq!(value["base_url"], "https://example.test");
    assert_eq!(value["tier"], "Max");
}

/// The arm the guard defends, and the limit of the independence above: give the
/// same hybrid a RECOGNISED provider and `tier_label`'s
/// `usage_cache_is_third_party` exit fires (its provider arm), so the
/// endpoint's presence does rule the tier out — `null` despite a stored pair
/// claiming `max`.
#[test]
fn json_tier_is_null_for_a_recognised_third_party_holding_oauth_creds() {
    let _home = HomeSandbox::new();
    let mut profile = oauth_profile_claiming("hybrid", "rt-hybrid", "max");
    profile.base_url = Some("https://api.deepseek.com/anthropic".to_string());
    profile.provider = Some(Provider::DeepSeek);
    let config = config_with(vec![profile], Some("hybrid"));
    let resolved = ("hybrid".to_string(), Source::RefreshMatch);

    let value = json_view(&config, Some(&resolved));
    assert_eq!(value["base_url"], "https://api.deepseek.com/anthropic");
    assert!(
        value["tier"].is_null(),
        "a recognised provider outranks the stored pair's claim, got {}",
        value["tier"]
    );
}

#[test]
fn source_maps_to_wire_strings() {
    assert_eq!(Source::RefreshMatch.as_str(), "refresh_match");
    assert_eq!(Source::SessionTokenMatch.as_str(), "session_token_match");
    assert_eq!(Source::SessionDir.as_str(), "session_dir");
    assert_eq!(
        Source::CredentialLessActive.as_str(),
        "credential_less_active"
    );
    assert_eq!(Source::KeychainMatch.as_str(), "keychain_match");
}

/// Tier 2 keys on the config dir's NAME, so per-session runtime dirs have to
/// resolve too — otherwise `clauth which` and `session_auth` stop recognizing
/// every `clauth start` session, with nothing failing loudly. The legacy
/// unsuffixed path must keep resolving alongside it.
#[test]
fn session_profile_extracted_from_runtime_path() {
    assert_eq!(
        session_profile_from_config_dir(std::path::Path::new(
            "/home/u/.clauth/profiles/work/runtime"
        )),
        Some("work".to_string())
    );
    assert_eq!(
        session_profile_from_config_dir(std::path::Path::new(
            "/home/u/.clauth/profiles/work/runtime-4242-0"
        )),
        Some("work".to_string())
    );
}

#[test]
fn session_profile_none_for_non_runtime_path() {
    assert_eq!(
        session_profile_from_config_dir(std::path::Path::new("/home/u/.claude")),
        None
    );
    assert_eq!(
        session_profile_from_config_dir(std::path::Path::new("/home/u/.clauth/profiles/work")),
        None
    );
    // The isolated flavor was never attributable through this tier; widening the
    // name check must not start attributing it.
    for isolated in [
        "/home/u/.clauth/profiles/work/runtime-isolated",
        "/home/u/.clauth/profiles/work/runtime-isolated-4242-0",
    ] {
        assert_eq!(
            session_profile_from_config_dir(std::path::Path::new(isolated)),
            None,
            "{isolated} must not resolve to a profile"
        );
    }
}

/// `CLAUDE_CONFIG_DIR` set to the DEFAULT `~/.claude` must not read as an
/// isolated custom session: the global switch repoints exactly the store that
/// session reads, so the switch-affectedness advisory has to say so (issue
/// #90). Serialized + restored: `session_auth` reads the process env, and no
/// other test drives it, but the lock keeps any future reader honest.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_default_config_dir_session_reads_as_global() {
    use std::sync::OnceLock;
    static ENV_LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    let _guard = ENV_LOCK.get_or_init(|| std::sync::Mutex::new(())).lock();
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("default dir");
    let saved = std::env::var_os("CLAUDE_CONFIG_DIR");
    // SAFETY: test-only, serialized by the lock above, restored below.
    unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", home.home().join(".claude")) };
    let verdict = session_auth();
    // SAFETY: same as above — restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
    };
    assert_eq!(
        verdict,
        SessionAuth::Global,
        "a session on the default dir reads the global credentials"
    );
}

/// The macOS twin of the test above: the Global arm is gated off there (the
/// Keychain item detaches on the first refresh), so the same env state reads
/// custom.
#[cfg(target_os = "macos")]
#[test]
fn a_default_config_dir_session_stays_custom_on_macos() {
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("default dir");
    let saved = std::env::var_os("CLAUDE_CONFIG_DIR");
    // SAFETY: test-only, macos-only, restored below.
    unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", home.home().join(".claude")) };
    let verdict = session_auth();
    // SAFETY: same as above — restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
    };
    assert_eq!(
        verdict,
        SessionAuth::IsolatedCustom,
        "macOS keeps the default-dir session custom: its Keychain item detaches"
    );
}

/// The pure decision behind [`session_auth`], pinned on every platform:
/// macOS gates the default-dir arm off (the Keychain item detaches on the
/// first refresh), and a dir that merely LOOKS like the default without
/// resolving to it stays custom.
#[test]
fn default_dir_verdicts_follow_the_macos_gate_and_the_canonical_compare() {
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("default dir");
    let cd = home.home().join(".claude");
    let with_slash = home.home().join(".claude/");
    let verdict =
        |dir: &std::ffi::OsStr| session_auth_for(Some(dir), Some(std::path::Path::new(&cd)));
    if cfg!(target_os = "macos") {
        assert_eq!(
            verdict(cd.as_os_str()),
            SessionAuth::IsolatedCustom,
            "macOS keeps the default-dir session custom: its Keychain item detaches"
        );
    } else {
        assert_eq!(
            verdict(cd.as_os_str()),
            SessionAuth::Global,
            "the default dir reads the global credentials"
        );
        assert_eq!(
            verdict(with_slash.as_os_str()),
            SessionAuth::Global,
            "a trailing slash still canonicalizes to the default dir"
        );
    }
    assert_eq!(
        verdict(std::ffi::OsStr::new(".claude")),
        SessionAuth::IsolatedCustom,
        "a relative form never resolves to the default dir"
    );
    assert_eq!(
        verdict(std::ffi::OsStr::new("~/.claude")),
        SessionAuth::IsolatedCustom,
        "an unexpanded tilde is not the default dir"
    );
    assert_eq!(
        session_auth_for(Some(std::ffi::OsStr::new(&cd)), None),
        SessionAuth::IsolatedCustom,
        "without a resolvable global dir the set value stays custom"
    );
}

/// `CLAUDE_CONFIG_DIR` describes the process ASKING, so it is the wrong input for
/// attributing another process's credentials. A TUI running inside a `clauth
/// start` session would otherwise claim every bare `claude` on the box for its
/// own runtime profile.
#[test]
fn resolve_global_ignores_claude_config_dir_in_the_readers_env() {
    let home = crate::testutil::HomeSandbox::new();
    let config = config_with(
        vec![
            blank_profile(&crate::profile::ProfileName::from("global")),
            blank_profile(&crate::profile::ProfileName::from("started")),
        ],
        Some("global"),
    );
    let runtime_dir = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("started")
        .join("runtime-4242-0");
    let _config_dir = crate::testutil::ConfigDirSandbox::new(&home, &runtime_dir);

    assert_eq!(
        resolve_active(&config),
        Some(("started".to_string(), Source::SessionDir)),
        "fixture control: the reader's own env attributes it to its runtime profile"
    );
    assert_eq!(
        resolve_global(&config),
        Some(("global".to_string(), Source::CredentialLessActive)),
        "the global credential link's owner does not depend on who is asking"
    );
}

/// The `--json` doc names which half of the endpoint question its fields
/// answer. `oauth` and `base_url` read the MANAGED field alone; a doc that
/// reads as the whole routing rule is what routed readers to the wrong
/// answer, so this pins the wording in source.
#[test]
fn json_view_doc_names_the_managed_half_and_points_at_the_routing_answer() {
    let src = include_str!("../../src/which.rs");
    let doc = &src[..src.find("fn json_view(").expect("json_view is defined")];
    let doc = &doc[doc
        .rfind("/// The `--json` payload")
        .expect("the doc opens with its subject")..];
    assert!(
        doc.contains("MANAGED half of routing"),
        "the doc names the half: {doc}"
    );
    assert!(
        doc.contains("crate::profile::stored_endpoint"),
        "the doc points at the reader that answers both halves: {doc}"
    );
}
// ── the codex arm off CODEX_HOME ───────────────────────────────────────────

/// The path parse is structural: `profiles/<name>/codex-home[-<sid>]` names
/// the profile; anything else — the operator's real `~/.codex`, a claude
/// runtime, a codex-home dir parked outside a profiles tree — names nothing.
#[test]
fn codex_home_parse_accepts_the_clauth_shape_only() {
    use std::path::Path;
    for good in [
        "/home/u/.clauth/profiles/cx/codex-home-4242-0",
        "/home/u/.clauth/profiles/cx/codex-home",
    ] {
        assert_eq!(
            session_profile_from_codex_home(Path::new(good)).as_deref(),
            Some("cx"),
            "{good}"
        );
    }
    for bad in [
        "/home/u/.codex",
        "/home/u/.clauth/profiles/cx/runtime-4242-0",
        "/home/u/codex-home-4242-0",
        "/home/u/.clauth/cx/codex-home-4242-0",
    ] {
        assert_eq!(
            session_profile_from_codex_home(Path::new(bad)),
            None,
            "{bad}"
        );
    }
}

/// The three outcomes stay three: a member answers, a well-shaped home the
/// roster misses fails CLOSED (its own outcome, never a fall-through to the
/// claude tiers — those would attribute this codex session to whatever the
/// global ~/.claude resolves to), and only a foreign path falls through.
#[test]
fn codex_home_attribution_is_roster_gated() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = home.home().join(".clauth");
    crate::testutil::write_codex_roster(&["cx"]);

    let member = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("cx")
        .join("codex-home-4242-0");
    let stranger = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("ghost")
        .join("codex-home-4242-0");

    assert!(matches!(
        codex_session_profile_at(&member),
        CodexClaim::Member(name) if name == "cx"
    ));
    assert!(
        matches!(codex_session_profile_at(&stranger), CodexClaim::UnknownHome),
        "a home naming no stored codex profile fails closed, not through"
    );
    assert!(matches!(
        codex_session_profile_at(std::path::Path::new("/home/u/.codex")),
        CodexClaim::NotACodexHome
    ));

    // An unreadable roster is UnknownHome too: attribution needs membership,
    // and membership is unknowable.
    std::fs::write(dir.join("codex-profiles.toml"), "profiles = [not toml")
        .expect("corrupt codex state");
    assert!(matches!(
        codex_session_profile_at(&member),
        CodexClaim::UnknownHome
    ));
}

/// `codex_json_view` promises to keep every claude-era key. Pinned against
/// `json_view`'s ACTUAL key set, not a hand-copied list, so a key added to
/// the claude payload reds this test until the codex payload carries it too.
#[test]
fn codex_json_view_tracks_the_claude_key_set() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    let config = config_with(vec![blank_profile("cl")], Some("cl"));

    let claude_keys: std::collections::BTreeSet<String> = match json_view(
        &config,
        Some(&("cl".to_string(), Source::CredentialLessActive)),
    ) {
        serde_json::Value::Object(map) => map.keys().cloned().collect(),
        other => panic!("json_view is an object, got {other}"),
    };
    let codex_keys: std::collections::BTreeSet<String> = match codex_json_view("cx") {
        serde_json::Value::Object(map) => map.keys().cloned().collect(),
        other => panic!("codex_json_view is an object, got {other}"),
    };

    let missing: Vec<_> = claude_keys.difference(&codex_keys).collect();
    assert!(
        missing.is_empty(),
        "claude-era keys the codex payload dropped: {missing:?}"
    );
    let extra: Vec<_> = codex_keys.difference(&claude_keys).collect();
    assert_eq!(
        extra,
        ["harness"],
        "the codex payload adds exactly the harness key"
    );
}

/// The codex `--json` payload keeps every claude-era key (null where the
/// claude question has no codex answer), adds the harness, and answers
/// `active` from the CODEX slot.
#[test]
fn codex_json_view_keeps_the_key_set_and_reads_the_codex_slot() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = home.home().join(".clauth");
    crate::profile::mkdir_700(&dir).expect("mkdir .clauth");
    std::fs::write(
        dir.join("codex-profiles.toml"),
        "active_profile = \"cx\"\nprofiles = [\"cx\", \"other\"]\n",
    )
    .expect("write codex state");

    let v = codex_json_view("cx");
    assert_eq!(v["profile"], "cx");
    assert_eq!(v["source"], "codex_home");
    assert_eq!(v["harness"], "codex");
    assert!(v["base_url"].is_null());
    assert!(v["tier"].is_null());
    assert!(v["oauth"].is_null());
    assert_eq!(v["active"], true);
    assert_eq!(codex_json_view("other")["active"], false);
}

/// Env vars inherit: a claude session started from inside a codex session
/// carries the ancestor's CODEX_HOME, and its own CLAUDE_CONFIG_DIR names the
/// clauth runtime that IS this process's identity. The runtime claim wins;
/// with no such claim, the inherited codex home answers.
#[test]
fn a_claude_runtime_claim_outranks_an_inherited_codex_home() {
    let home = crate::testutil::HomeSandbox::new();
    let clauth = home.home().join(".clauth");
    crate::testutil::write_codex_roster(&["cx"]);
    let codex_home = clauth.join("profiles").join("cx").join("codex-home-4242-0");
    let _codex_env = crate::testutil::CodexHomeSandbox::new(&home, &codex_home);

    assert!(
        !claude_session_dir_claims_this_process(),
        "fixture control: no claude runtime claim yet"
    );
    assert!(
        matches!(codex_session_profile(), CodexClaim::Member(name) if name == "cx"),
        "with no claude claim, the inherited codex home answers"
    );

    let runtime = clauth
        .join("profiles")
        .join("started")
        .join("runtime-4242-0");
    let _config_dir = crate::testutil::ConfigDirSandbox::new(&home, &runtime);
    assert!(
        claude_session_dir_claims_this_process(),
        "a clauth runtime CLAUDE_CONFIG_DIR is this process's identity and wins"
    );
}

// ── tps: `which --json` tps field ─────────────────────────────────────────────

/// Write a tps cache naming `account`, aged `age_ms` before `now_ms`, with an
/// optional `sess-1` session row.
fn write_tps_cache_at(
    home: &HomeSandbox,
    now_ms: u64,
    age_ms: u64,
    account: &str,
    with_session: bool,
) {
    let generated_at = chrono::DateTime::from_timestamp_millis(
        i64::try_from(now_ms - age_ms).expect("age in range"),
    )
    .expect("valid ms")
    .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
    .to_string();
    let figures = |rate: f64, speed: Option<f64>| crate::tps::Figures {
        live: crate::tps::Figure { rate, speed },
        ..crate::tps::Figures::default()
    };
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at,
        total: figures(67.0, Some(92.0)),
        ..crate::tps::Snapshot::default()
    };
    snap.accounts
        .insert(account.to_owned(), figures(67.0, Some(92.0)));
    if with_session {
        snap.sessions.insert(
            "sess-1".to_owned(),
            crate::tps::SessionFigures {
                account: Some(account.to_owned()),
                figures: figures(50.0, Some(33.0)),
            },
        );
    }
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&snap).unwrap()).unwrap();
}

fn resolved_cl() -> (String, Source) {
    ("cl".to_owned(), Source::CredentialLessActive)
}

/// No cache, or one older than 30 s, reads `tps: null`; a fresh cache carries
/// the resolved profile's live figures with `session: null` when the env names
/// no cached session.
#[test]
fn json_tps_is_null_without_a_fresh_cache_and_carries_live_figures_with_one() {
    let home = HomeSandbox::new();
    let config = config_with(vec![blank_profile("cl")], Some("cl"));
    let resolved = resolved_cl();

    assert_eq!(
        json_view(&config, Some(&resolved))["tps"],
        serde_json::Value::Null
    );

    // Stale by 5 s.
    write_tps_cache_at(
        &home,
        crate::usage::now_ms(),
        crate::tps::STALE_AFTER_MS + 5_000,
        "cl",
        false,
    );
    assert_eq!(
        json_view(&config, Some(&resolved))["tps"],
        serde_json::Value::Null
    );

    // Fresh: 5 s inside the staleness edge (the exact edge is pinned by
    // `json_tps_staleness_edge_is_exact` with a fixed clock).
    write_tps_cache_at(
        &home,
        crate::usage::now_ms(),
        crate::tps::STALE_AFTER_MS - 5_000,
        "cl",
        false,
    );
    let v = json_view(&config, Some(&resolved));
    assert_eq!(v["tps"]["speed"], 92.0);
    assert_eq!(v["tps"]["rate"], 67.0);
    assert_eq!(v["tps"]["session"], serde_json::Value::Null);
    let age = v["tps"]["age_secs"].as_u64().expect("age_secs is a number");
    assert!(age < 30, "age off generated_at: {}", v["tps"]);
}

/// The staleness edge is exact: age == 30 s is fresh, age == 30 s + 1 ms is
/// null. Pinned with a fixed clock through [`tps_view_at`].
#[test]
fn json_tps_staleness_edge_is_exact() {
    let home = HomeSandbox::new();
    let now = 1_800_000_000_000u64;
    write_tps_cache_at(&home, now, crate::tps::STALE_AFTER_MS, "cl", false);

    let fresh = tps_view_at(Some("cl"), now);
    assert_eq!(fresh["speed"], 92.0, "age == 30 s is fresh");
    assert_eq!(fresh["age_secs"], 30);

    // Query AFTER the stamp so the age is 30 s + 1 ms, exercising the
    // staleness check itself rather than the future-stamp guard.
    let stale = tps_view_at(Some("cl"), now + 1);
    assert_eq!(stale, serde_json::Value::Null, "age == 30 s + 1 ms is null");
}

/// With `CLAUDE_CODE_SESSION_ID` naming a session in the cache, `session`
/// carries that session's live figures.
#[test]
fn json_tps_reads_the_session_row_when_the_env_names_one() {
    let home = HomeSandbox::new();
    let config = config_with(vec![blank_profile("cl")], Some("cl"));
    let resolved = resolved_cl();
    write_tps_cache_at(&home, crate::usage::now_ms(), 3_000, "cl", true);
    // SAFETY: test-only, serialized by HomeSandbox's lock, restored on its Drop.
    unsafe { std::env::set_var("CLAUDE_CODE_SESSION_ID", "sess-1") };

    let v = json_view(&config, Some(&resolved));
    assert_eq!(v["tps"]["speed"], 92.0);
    assert_eq!(v["tps"]["session"]["speed"], 33.0);
    assert_eq!(v["tps"]["session"]["rate"], 50.0);
}

/// `which --json` carries the resolved profile's own peaks for today as
/// `tps.peaks.today` (the cache's `peaks.today.accounts[<profile>]`), so an
/// all-time half can join beside it.
#[test]
fn json_tps_carries_the_profiles_peaks_today() {
    let home = HomeSandbox::new();
    let config = config_with(vec![blank_profile("cl")], Some("cl"));
    let resolved = resolved_cl();
    write_tps_cache_at(&home, crate::usage::now_ms(), 1_000, "cl", false);
    let path = home.home().join(".clauth").join(crate::tps::TPS_CACHE_FILE);
    let mut cache: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let pair = serde_json::json!({
        "speed": {"value": 412.3, "at": "2026-10-19T21:14:03.120+00:00", "account": "cl", "model": "claude-opus-5-5"},
        "rate": {"value": 1803.0, "at": "2026-10-19T21:02:10.000+00:00"},
    });
    cache["peaks"] = serde_json::json!({
        "today": {"accounts": {"cl": pair.clone(), "other": {"rate": {"value": 9.0, "at": "2026-10-19T20:00:00.000+00:00"}}}, "models": {}},
        "ever": {"accounts": {}, "models": {}},
    });
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    let v = json_view(&config, Some(&resolved));
    assert_eq!(
        v["tps"]["peaks"],
        serde_json::json!({"today": pair}),
        "tps: {}",
        v["tps"]
    );

    // A profile with no peak today reads an empty `today`, never `null`.
    let none = config_with(vec![blank_profile("idle")], Some("idle"));
    let idle = ("idle".to_owned(), Source::CredentialLessActive);
    let v = json_view(&none, Some(&idle));
    assert_eq!(
        v["tps"]["peaks"],
        serde_json::json!({"today": {}}),
        "tps: {}",
        v["tps"]
    );
}

/// The producer's attribution timeline is producer-only state in its own
/// file: `which --json`'s tps view never carries it.
#[test]
fn json_tps_never_publishes_the_attribution_timeline() {
    let home = HomeSandbox::new();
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
    // The timeline lives in its own file, never in the cache the view reads.
    std::fs::write(
        home.home()
            .join(".clauth")
            .join(crate::tps::TPS_ATTRIBUTION_FILE),
        r#"{"version":1,"entries":[{"session":"s","since":0,"member":"cl","pos":null}]}"#,
    )
    .unwrap();
    let v = tps_view_at(Some("cl"), now);
    assert!(
        v.get("entries").is_none() && v.get("attribution").is_none(),
        "which --json hides the timeline: {v}"
    );
}

/// `.credentials.json` carries Claude Code's `mcpOAuth` block beside the login,
/// so a credentials file can run far past a job record's size. The read is
/// bounded by the Keychain blob ceiling instead: a padded file still resolves
/// its account, rather than failing its parse and going credential-less.
#[test]
fn a_credentials_file_with_a_large_mcp_oauth_block_still_resolves_its_account() {
    let _home = HomeSandbox::new();
    let config = config_with(vec![oauth_profile("solo", "rt-solo")], Some("solo"));
    crate::testutil::write_linked_credentials("rt-solo");
    crate::testutil::pad_linked_credentials_past_record_cap();

    assert_eq!(
        resolve_global(&config),
        Some(("solo".to_string(), Source::RefreshMatch)),
        "a credentials file padded past the job-record cap still attributes its login"
    );
}

// ── `which --pid` ──────────────────────────────────────────────────────────────

/// A fake process table: pid -> (parent, argv), and the `CLAUDE_CONFIG_DIR` of
/// each process started with one.
struct FakeProcs(BTreeMap<u32, (u32, Vec<String>)>, BTreeMap<u32, PathBuf>);

impl FakeProcs {
    fn new(rows: &[(u32, u32, &str)]) -> Self {
        Self(
            rows.iter()
                .map(|&(pid, parent, argv)| {
                    (pid, (parent, argv.split(' ').map(str::to_owned).collect()))
                })
                .collect(),
            BTreeMap::new(),
        )
    }

    fn with_config_dir(mut self, pid: u32, dir: impl Into<PathBuf>) -> Self {
        self.1.insert(pid, dir.into());
        self
    }
}

impl ProcTable for FakeProcs {
    fn parent(&self, pid: u32) -> Option<u32> {
        self.0.get(&pid).map(|(parent, _)| *parent)
    }
    fn argv(&self, pid: u32) -> Option<Vec<String>> {
        self.0.get(&pid).map(|(_, argv)| argv.clone())
    }
    fn config_dir(&self, pid: u32) -> Option<PathBuf> {
        self.1.get(&pid).cloned()
    }
}

/// A registry, profiles dir and codex home under one temp dir.
struct PidFixture {
    dir: tempfile::TempDir,
}

impl PidFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["live_sessions", "profiles", "codex"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self { dir }
    }
    fn registry(&self) -> PathBuf {
        self.dir.path().join("live_sessions")
    }
    fn profiles(&self) -> PathBuf {
        self.dir.path().join("profiles")
    }
    fn codex_home(&self) -> PathBuf {
        self.dir.path().join("codex")
    }
    /// Files `row` as `<sid>.json`, compact like the registry writes it, and
    /// returns its path.
    fn file_row(&self, row: &crate::live_sessions::LiveSession) -> PathBuf {
        let path = self.registry().join(format!("{}.json", row.session_id));
        std::fs::write(&path, serde_json::to_vec(row).unwrap()).unwrap();
        path
    }
    fn resolve(&self, pid: u32, procs: &FakeProcs) -> Option<PidResolution> {
        self.resolve_with_global(pid, procs, None)
    }
    fn resolve_with_global(
        &self,
        pid: u32,
        procs: &FakeProcs,
        global: Option<&str>,
    ) -> Option<PidResolution> {
        let registry = self.registry();
        let profiles = self.profiles();
        let codex_home = self.codex_home();
        let global = global.map(str::to_owned);
        let login = move |_: Option<&Path>| Some((global.clone()?, PidSource::Global));
        let ctx = PidContext {
            registry: &registry,
            profiles: &profiles,
            codex_home: &codex_home,
            login: &login,
        };
        resolve_pid(pid, procs, &ctx)
    }
}

fn row_at(sid: &str, profile: &str, pid: u32) -> crate::live_sessions::LiveSession {
    let mut row = crate::testutil::live_row(sid, profile);
    row.pid = pid;
    row
}

fn from_row(profile: &str, harness: crate::harness::Harness) -> Option<PidResolution> {
    Some(PidResolution {
        profile: profile.to_owned(),
        source: PidSource::LiveSession,
        harness,
    })
}

#[test]
fn a_swapped_start_supervisor_names_its_current_member() {
    let fx = PidFixture::new();
    let mut row = row_at("s1", "alpha", 500);
    row.current_member = Some("beta".to_owned());
    fx.file_row(&row);
    let procs = FakeProcs::new(&[(500, 1, "clauth start alpha --with-fallback")]);
    assert_eq!(
        fx.resolve(500, &procs),
        from_row("beta", crate::harness::Harness::Claude)
    );
}

#[test]
fn an_unswapped_row_names_its_start_profile() {
    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "alpha", 500));
    let procs = FakeProcs::new(&[(500, 1, "clauth start alpha")]);
    assert_eq!(
        fx.resolve(500, &procs),
        from_row("alpha", crate::harness::Harness::Claude)
    );
}

#[test]
fn the_claude_child_of_a_supervisor_resolves_through_its_parent() {
    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "alpha", 500));
    let procs = FakeProcs::new(&[
        (500, 1, "clauth start alpha"),
        (501, 500, "/home/u/.local/bin/claude --resume x"),
    ]);
    assert_eq!(
        fx.resolve(501, &procs),
        from_row("alpha", crate::harness::Harness::Claude)
    );
}

#[test]
fn a_row_keyed_on_clauth_mcp_never_names_the_pane() {
    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "alpha", 500));
    // A delegate run the pane hosts, keyed on the pane's `clauth mcp`.
    fx.file_row(&row_at("s2", "delegate-acct", 600));
    let procs = FakeProcs::new(&[
        (500, 1, "clauth start alpha"),
        (501, 500, "claude"),
        (600, 501, "clauth mcp"),
        (650, 600, "node /some/tool.js"),
    ]);
    assert_eq!(
        fx.resolve(650, &procs),
        from_row("alpha", crate::harness::Harness::Claude),
        "the climb passes through the mcp hop to the pane's own supervisor"
    );
    assert_eq!(
        fx.resolve(500, &procs),
        from_row("alpha", crate::harness::Harness::Claude)
    );
}

#[test]
fn an_mcp_hop_spelled_with_a_full_path_is_skipped_too() {
    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "alpha", 500));
    fx.file_row(&row_at("s2", "delegate-acct", 600));
    let procs = FakeProcs::new(&[
        (500, 1, "clauth start alpha"),
        (600, 500, "/home/u/.cargo/bin/clauth mcp --stdio"),
        (650, 600, "node /some/tool.js"),
    ]);
    assert_eq!(
        fx.resolve(650, &procs),
        from_row("alpha", crate::harness::Harness::Claude)
    );
}

#[test]
fn a_pid_never_matches_a_row_whose_pid_it_prefixes() {
    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "alpha", 1234));
    let procs = FakeProcs::new(&[(123, 1, "bash"), (1234, 1, "clauth start alpha")]);
    assert_eq!(fx.resolve(123, &procs), None);
}

#[test]
fn the_newest_row_wins_on_a_recycled_pid() {
    // Two orders, so neither a name-order nor a reverse-name-order pick can
    // pass both.
    let now = std::time::SystemTime::now();
    let earlier = now - std::time::Duration::from_secs(600);
    let procs = FakeProcs::new(&[(500, 1, "clauth start fresh")]);
    for (first, second) in [
        (("s-a", "stale"), ("s-b", "fresh")),
        (("s-a", "fresh"), ("s-b", "stale")),
    ] {
        let fx = PidFixture::new();
        for (sid, profile) in [first, second] {
            let path = fx.file_row(&row_at(sid, profile, 500));
            crate::testutil::set_mtime(&path, if profile == "fresh" { now } else { earlier });
        }
        assert_eq!(
            fx.resolve(500, &procs),
            from_row("fresh", crate::harness::Harness::Claude),
            "rows {first:?} {second:?}"
        );
    }
}

#[test]
fn a_row_from_before_the_harness_key_reads_claude() {
    let fx = PidFixture::new();
    let mut value = serde_json::to_value(row_at("s1", "alpha", 500)).unwrap();
    value.as_object_mut().unwrap().remove("harness").unwrap();
    std::fs::write(
        fx.registry().join("s1.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    let procs = FakeProcs::new(&[(500, 1, "clauth start alpha")]);
    assert_eq!(
        fx.resolve(500, &procs),
        from_row("alpha", crate::harness::Harness::Claude)
    );
}

#[test]
fn a_codex_row_reads_codex() {
    let fx = PidFixture::new();
    let mut row = row_at("s1", "cx", 500);
    row.harness = crate::harness::Harness::Codex;
    fx.file_row(&row);
    let procs = FakeProcs::new(&[(500, 1, "clauth start cx")]);
    assert_eq!(
        fx.resolve(500, &procs),
        from_row("cx", crate::harness::Harness::Codex)
    );
}

#[test]
fn the_walk_stops_after_eight_processes() {
    // Chain 10 -> 11 -> ... -> 20 (each pid's parent is pid + 1): a row on the
    // eighth process climbed (pid 17) resolves, one on the ninth (pid 18) does not.
    let chain: Vec<(u32, u32, &str)> = (10..20).map(|pid| (pid, pid + 1, "bash")).collect();
    let procs = FakeProcs::new(&chain);

    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "deep", 17));
    assert_eq!(
        fx.resolve(10, &procs),
        from_row("deep", crate::harness::Harness::Claude)
    );

    let fx = PidFixture::new();
    fx.file_row(&row_at("s1", "deep", 18));
    assert_eq!(fx.resolve(10, &procs), None);
}

#[test]
fn a_bare_claude_names_the_global_login() {
    let fx = PidFixture::new();
    let global = Some(PidResolution {
        profile: "glob".to_owned(),
        source: PidSource::Global,
        harness: crate::harness::Harness::Claude,
    });
    for argv in [
        "claude",
        "/home/u/.local/bin/claude --continue",
        "/home/u/.local/share/claude/versions/2.1.300 --resume x",
        "node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js",
    ] {
        let procs = FakeProcs::new(&[(700, 1, argv)]);
        assert_eq!(
            fx.resolve_with_global(700, &procs, Some("glob")),
            global,
            "argv {argv:?}"
        );
    }
}

#[test]
fn a_bare_claude_with_no_global_owner_is_unknown() {
    let fx = PidFixture::new();
    let procs = FakeProcs::new(&[(700, 1, "claude")]);
    assert_eq!(fx.resolve_with_global(700, &procs, None), None);
}

#[test]
fn a_process_that_is_no_agent_is_unknown() {
    let fx = PidFixture::new();
    for argv in [
        "bash",
        "vim /home/u/.codex/worktrees/x/claude",
        "rg codex",
        "clauth",
        "clauth list",
    ] {
        let procs = FakeProcs::new(&[(700, 1, argv)]);
        assert_eq!(
            fx.resolve_with_global(700, &procs, Some("glob")),
            None,
            "argv {argv:?}"
        );
    }
}

#[test]
fn a_clauth_start_with_no_row_yet_is_unknown_never_global() {
    let fx = PidFixture::new();
    for argv in ["clauth start alpha", "clauth resume abc"] {
        let procs = FakeProcs::new(&[(500, 1, argv)]);
        assert_eq!(
            fx.resolve_with_global(500, &procs, Some("glob")),
            None,
            "argv {argv:?}"
        );
    }
}

#[test]
fn a_vanished_process_is_unknown() {
    let fx = PidFixture::new();
    let procs = FakeProcs::new(&[]);
    assert_eq!(fx.resolve_with_global(700, &procs, Some("glob")), None);
}

#[cfg(unix)]
#[test]
fn a_bare_codex_on_an_adopted_login_names_its_profile() {
    let fx = PidFixture::new();
    let target = fx.profiles().join("cx").join("auth.json");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"{}").unwrap();
    std::os::unix::fs::symlink(&target, fx.codex_home().join("auth.json")).unwrap();
    let want = Some(PidResolution {
        profile: "cx".to_owned(),
        source: PidSource::CodexAdopted,
        harness: crate::harness::Harness::Codex,
    });
    for argv in [
        "codex",
        "/home/u/.local/bin/codex exec hi",
        "node /usr/lib/node_modules/@openai/codex/bin/codex.js",
    ] {
        let procs = FakeProcs::new(&[(800, 1, argv)]);
        assert_eq!(
            fx.resolve_with_global(800, &procs, Some("glob")),
            want,
            "argv {argv:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_relative_adoption_link_resolves_against_the_codex_home() {
    let fx = PidFixture::new();
    let target = fx.profiles().join("cx").join("auth.json");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"{}").unwrap();
    std::os::unix::fs::symlink(
        "../profiles/cx/auth.json",
        fx.codex_home().join("auth.json"),
    )
    .unwrap();
    let procs = FakeProcs::new(&[(800, 1, "codex")]);
    assert_eq!(
        fx.resolve(800, &procs),
        Some(PidResolution {
            profile: "cx".to_owned(),
            source: PidSource::CodexAdopted,
            harness: crate::harness::Harness::Codex,
        })
    );
}

#[cfg(unix)]
#[test]
fn a_bare_codex_on_a_login_never_adopted_is_unknown() {
    let procs = FakeProcs::new(&[(800, 1, "codex")]);

    // A plain file, as a login clauth never adopted leaves it.
    let fx = PidFixture::new();
    std::fs::write(fx.codex_home().join("auth.json"), b"{}").unwrap();
    assert_eq!(fx.resolve_with_global(800, &procs, Some("glob")), None);

    // A link outside the profiles dir.
    let fx = PidFixture::new();
    let elsewhere = fx.dir.path().join("elsewhere.json");
    std::fs::write(&elsewhere, b"{}").unwrap();
    std::os::unix::fs::symlink(&elsewhere, fx.codex_home().join("auth.json")).unwrap();
    assert_eq!(fx.resolve_with_global(800, &procs, Some("glob")), None);

    // A link to a nested path under the profiles dir.
    let fx = PidFixture::new();
    let nested = fx.profiles().join("a").join("b").join("auth.json");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::write(&nested, b"{}").unwrap();
    std::os::unix::fs::symlink(&nested, fx.codex_home().join("auth.json")).unwrap();
    assert_eq!(fx.resolve_with_global(800, &procs, Some("glob")), None);

    // No auth.json at all.
    let fx = PidFixture::new();
    assert_eq!(fx.resolve_with_global(800, &procs, Some("glob")), None);
}

// ── `which --pid` CLI emit and the real process table ────────────────────────

#[test]
fn which_pid_parses_beside_json() {
    use clap::Parser as _;
    for (args, want_json, want_pid) in [
        (&["clauth", "which", "--pid", "12"][..], false, Some(12)),
        (
            &["clauth", "which", "--json", "--pid", "12"][..],
            true,
            Some(12),
        ),
        (
            &["clauth", "which", "--pid", "12", "--json"][..],
            true,
            Some(12),
        ),
    ] {
        let cli = crate::cli::Cli::try_parse_from(args).expect("the pid form parses");
        match cli.command {
            Some(crate::cli::Command::Which { json, pid }) => {
                assert_eq!((json, pid), (want_json, want_pid), "args {args:?}");
            }
            other => panic!("`which` expected, got {other:?}"),
        }
    }
}

#[test]
fn pid_json_view_names_the_resolved_answer() {
    let resolved = PidResolution {
        profile: "alpha".to_owned(),
        source: PidSource::CodexAdopted,
        harness: crate::harness::Harness::Codex,
    };
    assert_eq!(
        pid_json_view(Some(&resolved)),
        serde_json::json!({
            "profile": "alpha",
            "source": "codex_adopted",
            "harness": "codex",
        })
    );
}

#[test]
fn pid_json_view_carries_the_three_keys_null_when_unresolved() {
    let value = pid_json_view(None);
    let object = value.as_object().expect("an object");
    let keys: Vec<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(keys, ["profile", "source", "harness"]);
    assert!(object.values().all(serde_json::Value::is_null));
}

#[cfg(target_os = "linux")]
#[test]
fn the_proc_stat_reader_cuts_after_the_last_close_paren() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("1000");
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(entry.join("stat"), "1000 (a) b) S 4321 1000 1000 0 -1\n").unwrap();

    assert_eq!(parent_at(dir.path(), 1000), Some(4321));
    assert_eq!(parent_at(dir.path(), 999), None, "a vanished pid");
}

#[cfg(target_os = "linux")]
#[test]
fn the_proc_cmdline_reader_splits_the_nul_separated_argv() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("700");
    std::fs::create_dir_all(&entry).unwrap();

    std::fs::write(entry.join("cmdline"), b"clauth\0mcp\0--stdio\0").unwrap();
    assert_eq!(
        argv_at(dir.path(), 700),
        Some(vec![
            "clauth".to_owned(),
            "mcp".to_owned(),
            "--stdio".to_owned()
        ])
    );

    // An empty argument keeps its slot, so the mcp matcher never reads the
    // next argument as the subcommand.
    std::fs::write(entry.join("cmdline"), b"clauth\0\0mcp\0").unwrap();
    assert_eq!(
        argv_at(dir.path(), 700),
        Some(vec!["clauth".to_owned(), String::new(), "mcp".to_owned()])
    );

    // A zombie's empty cmdline names no process at all.
    std::fs::write(entry.join("cmdline"), b"").unwrap();
    assert_eq!(argv_at(dir.path(), 700), None);
    assert_eq!(argv_at(dir.path(), 999), None, "a vanished pid");
}

/// A bare `claude` spends the GLOBAL login, whoever asks: a caller inside a
/// `clauth start` session (its own `CLAUDE_CONFIG_DIR` naming a runtime) must
/// not claim the bare process for its own profile.
#[test]
fn a_bare_claude_answers_the_global_login_for_a_caller_inside_a_session() {
    let home = crate::testutil::HomeSandbox::new();
    let config = config_with(
        vec![
            blank_profile(&crate::profile::ProfileName::from("global")),
            blank_profile(&crate::profile::ProfileName::from("started")),
        ],
        Some("global"),
    );
    let runtime_dir = home
        .home()
        .join(".clauth")
        .join("profiles")
        .join("started")
        .join("runtime-4242-0");
    let _config_dir = crate::testutil::ConfigDirSandbox::new(&home, &runtime_dir);
    assert_eq!(
        resolve_active(&config).map(|(name, _)| name),
        Some("started".to_string()),
        "fixture control: the caller's own env names its runtime profile"
    );
    let procs = FakeProcs::new(&[(700, 1, "claude")]);
    assert_eq!(
        resolve_pid_env(700, &procs, &|| Some(config.clone())).unwrap(),
        Some(PidResolution {
            profile: "global".to_owned(),
            source: PidSource::Global,
            harness: crate::harness::Harness::Claude,
        })
    );
}

/// A `claude` started with its own `CLAUDE_CONFIG_DIR` spends the login in that
/// dir, not the global one; naming `~/.claude` itself changes nothing.
#[cfg(unix)]
#[test]
fn a_claude_on_its_own_config_dir_answers_the_login_in_it() {
    let home = crate::testutil::HomeSandbox::new();
    let config = config_with(
        vec![oauth_profile("a", "rt-a"), oauth_profile("b", "rt-b")],
        Some("a"),
    );
    crate::testutil::write_linked_credentials("rt-a");
    let own = home.home().join(".claude-b");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(
        own.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"at-b","refreshToken":"rt-b"}}"#,
    )
    .unwrap();
    let empty = home.home().join(".claude-empty");
    std::fs::create_dir_all(&empty).unwrap();
    let answer = |procs: &FakeProcs| {
        resolve_pid_env(700, procs, &|| Some(config.clone()))
            .unwrap()
            .map(|resolved| (resolved.profile, resolved.source))
    };
    let bare = || FakeProcs::new(&[(700, 600, "claude"), (600, 1, "bash")]);
    let global = Some(("a".to_owned(), PidSource::Global));

    assert_eq!(answer(&bare()), global);
    assert_eq!(
        answer(&bare().with_config_dir(700, &own)),
        Some(("b".to_owned(), PidSource::ConfigDir))
    );
    assert_eq!(
        answer(&bare().with_config_dir(600, &own)),
        global,
        "the target's own environment decides, never an ancestor's"
    );
    assert_eq!(
        answer(&bare().with_config_dir(700, &empty)),
        None,
        "a dir holding no known login never answers the global one"
    );
    assert_eq!(
        answer(&bare().with_config_dir(700, ".claude-b")),
        None,
        "a relative dir hangs off the target's working directory"
    );
    // macOS namespaces the Keychain item per SET dir, so there it is its own.
    #[cfg(not(target_os = "macos"))]
    assert_eq!(
        answer(&bare().with_config_dir(700, home.home().join(".claude"))),
        global
    );
}

#[cfg(unix)]
#[test]
fn the_config_dir_is_read_off_the_environment_bytes() {
    let dir = |environ: &[u8]| environ_config_dir(environ);
    assert_eq!(
        dir(b"HOME=/h\0CLAUDE_CONFIG_DIR=/h/.claude-b\0TERM=x\0"),
        Some(PathBuf::from("/h/.claude-b"))
    );
    assert_eq!(dir(b"HOME=/h\0CLAUDE_CONFIG_DIR=\0"), None);
    assert_eq!(dir(b"MY_CLAUDE_CONFIG_DIR=/x\0"), None);
    assert_eq!(dir(b""), None);
}

/// A registry row answers without the config: a `profiles.toml` that cannot
/// load costs a bare `claude` its global answer and nothing else.
#[test]
fn a_registry_row_answers_without_loading_the_config() {
    let home = crate::testutil::HomeSandbox::new();
    let registry = home.home().join(".clauth").join("live_sessions");
    std::fs::create_dir_all(&registry).unwrap();
    let mut row = crate::testutil::live_row("s1", "alpha");
    row.pid = 500;
    std::fs::write(registry.join("s1.json"), serde_json::to_vec(&row).unwrap()).unwrap();
    let procs = FakeProcs::new(&[(500, 1, "clauth start alpha"), (700, 1, "claude")]);
    let loads = std::cell::Cell::new(0);
    let unloadable = || {
        loads.set(loads.get() + 1);
        None
    };
    assert_eq!(
        resolve_pid_env(500, &procs, &unloadable).unwrap(),
        Some(PidResolution {
            profile: "alpha".to_owned(),
            source: PidSource::LiveSession,
            harness: crate::harness::Harness::Claude,
        })
    );
    assert_eq!(loads.get(), 0, "a row hit never loads the config");
    assert_eq!(resolve_pid_env(700, &procs, &unloadable).unwrap(), None);
}

/// A bare codex's adoption is read from the caller's `CODEX_HOME`, else
/// `~/.codex`.
#[cfg(unix)]
#[test]
fn a_bare_codex_reads_the_adoption_from_the_callers_codex_home() {
    let home = crate::testutil::HomeSandbox::new();
    let config = config_with(Vec::new(), None);
    let adopt = |link_dir: &std::path::Path, profile: &str| {
        let target = home
            .home()
            .join(".clauth")
            .join("profiles")
            .join(profile)
            .join("auth.json");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"{}").unwrap();
        std::fs::create_dir_all(link_dir).unwrap();
        std::os::unix::fs::symlink(&target, link_dir.join("auth.json")).unwrap();
    };
    let default_home = home.home().join(".codex");
    let custom_home = home.home().join("custom-codex");
    adopt(&default_home, "dflt");
    adopt(&custom_home, "cust");
    let procs = FakeProcs::new(&[(800, 1, "codex")]);
    let codex = |profile: &str| {
        Some(PidResolution {
            profile: profile.to_owned(),
            source: PidSource::CodexAdopted,
            harness: crate::harness::Harness::Codex,
        })
    };

    {
        let _env = crate::testutil::EnvPin::new(&home, &[("CODEX_HOME", None)]);
        assert_eq!(
            resolve_pid_env(800, &procs, &|| Some(config.clone())).unwrap(),
            codex("dflt")
        );
    }
    {
        let _env =
            crate::testutil::EnvPin::new(&home, &[("CODEX_HOME", Some(custom_home.as_os_str()))]);
        assert_eq!(
            resolve_pid_env(800, &procs, &|| Some(config.clone())).unwrap(),
            codex("cust")
        );
    }
}

/// The host's process table reads the real `/proc` whatever the environment
/// says: no variable redirects what `which --pid` reports about a process.
#[cfg(target_os = "linux")]
#[test]
fn the_host_process_table_reads_the_real_proc_whatever_the_env_says() {
    let home = crate::testutil::HomeSandbox::new();
    let empty = tempfile::tempdir().unwrap();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[("CLAUTH_PROC_ROOT", Some(empty.path().as_os_str()))],
    );
    let me = std::process::id();
    assert_eq!(
        SystemProcs.parent(me),
        Some(std::os::unix::process::parent_id())
    );
    let argv = SystemProcs.argv(me).expect("this test's own argv");
    assert_eq!(argv.first(), std::env::args().next().as_ref());
}

/// A thread's id is no process in the host table: its `/proc/<tid>/stat` and
/// `cmdline` read like its process's, so a `--pid` the kernel reissued as
/// another program's thread id would walk that program's parents.
#[cfg(target_os = "linux")]
#[test]
fn the_host_process_table_reads_a_thread_id_as_no_process() {
    let thread = crate::testutil::ParkedThread::spawn();
    let verdicts = (SystemProcs.parent(thread.tid), SystemProcs.argv(thread.tid));
    drop(thread);
    assert_eq!(verdicts, (None, None), "(parent, argv) for a thread's id");
    let leader = std::process::id();
    assert!(
        SystemProcs.parent(leader).is_some() && SystemProcs.argv(leader).is_some(),
        "the leader still reads its parent and argv"
    );
}

/// Plain `which` and `which --pid` print the profile, and nothing at all when
/// nothing resolves, so a caller's `[ -n "$(clauth which)" ]` reads true only
/// for a real profile.
#[test]
fn the_plain_answer_is_the_profile_or_nothing() {
    let home = crate::testutil::HomeSandbox::new();
    let _env =
        crate::testutil::EnvPin::new(&home, &[("CLAUDE_CONFIG_DIR", None), ("CODEX_HOME", None)]);
    let printed = |run: &dyn Fn()| -> String {
        let out = crate::out::OutCapture::new();
        {
            let _capture = out.capture_here();
            run();
        }
        String::from_utf8(out.snapshot()).expect("utf8")
    };
    assert_eq!(printed(&|| emit_plain(Some("work"))), "work\n");
    assert_eq!(
        printed(&|| emit_plain(Some("unknown"))),
        "unknown\n",
        "a profile named unknown"
    );
    assert_eq!(
        printed(&|| run(false).expect("plain which")),
        "",
        "plain which with nothing to resolve"
    );
    #[cfg(unix)]
    assert_eq!(
        printed(&|| run_pid(999_999_999, false).expect("which --pid")),
        "",
        "which --pid on a pid that names nothing"
    );
    #[cfg(not(unix))]
    assert!(
        run_pid(999_999_999, false).is_err(),
        "Windows refuses which --pid"
    );
}

/// The macOS `ps` row parser keeps the column's own spelling: `ps` pads a
/// single-digit day ("Nov  3"), and the token the readers compare is the
/// column trimmed, so collapsing the padding would change the stored token
/// and break a marker written by a released binary after an update.
#[cfg(unix)]
#[test]
fn the_ps_parsers_keep_the_released_start_token_spelling() {
    // A padded single-digit day: the token keeps the column's internal
    // double space, exactly as the released reader stored it.
    assert_eq!(
        parse_ps_children_row("  123   45 Mon Nov  3 10:11:12 2025", 45),
        Some((123, "Mon Nov  3 10:11:12 2025".to_string())),
        "a padded day keeps its column spelling"
    );
    // A two-digit day: no padding, the same trimmed column.
    assert_eq!(
        parse_ps_children_row("123 45 Mon Nov 13 10:11:12 2025", 45),
        Some((123, "Mon Nov 13 10:11:12 2025".to_string())),
        "a two-digit day keeps its column spelling"
    );
    // A row whose ppid is not the daemon's is not a child.
    assert_eq!(
        parse_ps_children_row("123 46 Mon Nov 13 10:11:12 2025", 45),
        None,
        "a foreign ppid is not a child"
    );
    // The stat/lstart reader split: the same spelling, so the readers and
    // the capture produce one token.
    assert_eq!(
        split_stat_lstart("Ss   Mon Nov  3 10:11:12 2025"),
        Some(("Ss", "Mon Nov  3 10:11:12 2025")),
        "the reader split keeps the column's spelling"
    );
}

/// The macOS listing filter never admits the lister's own row (`ps -ax`
/// lists the lister itself): its pid is dropped, or every per-tick zombie
/// read would re-list it for the daemon's life.
#[cfg(unix)]
#[test]
fn the_ps_children_filter_never_lists_the_lister() {
    let text = "555 999 Mon Nov  3 10:11:12 2025\n777 999 Mon Nov  3 10:11:13 2025\n";
    assert_eq!(
        parse_ps_children_rows(text, 555, 999),
        vec![(777, "Mon Nov  3 10:11:13 2025".to_string())],
        "the lister's own row is filtered out"
    );
}
