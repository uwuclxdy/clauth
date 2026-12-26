use super::*;
use crate::profile::{ClaudeCredentials, OAuthToken, save_profile};
use std::fs;

fn creds(access: &str, refresh: Option<&str>) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: access.to_string(),
            refresh_token: refresh.map(str::to_string),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// #104: a refreshless live login with the SAME access token as a stored
/// pair is no divergence — the regular-file content test compares access
/// tokens alone, so a refresh-only difference must read LinkedTo.
#[test]
fn classify_reads_a_refresh_only_difference_as_linked_to() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    let live = creds("access-1", None);
    let stored = creds("access-1", Some("refresh-1"));
    std::fs::write(&link, serde_json::to_vec(&live).expect("ser")).expect("write live");
    std::fs::write(&expected, serde_json::to_vec(&stored).expect("ser")).expect("write stored");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::LinkedTo,
        "the content test is the access token alone"
    );
}

#[test]
fn classify_link_missing_when_path_absent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::Missing,
    );
}

#[test]
fn classify_link_diverged_when_plain_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(&link, b"{}").expect("write live");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::Diverged,
    );
}

/// macOS reality: Claude Code rewrites `~/.claude/.credentials.json` as a plain-file
/// mirror of the Keychain after every run, replacing clauth's symlink. When the live
/// token still matches the active profile's stored token, that is NOT divergence —
/// classify must report LinkedTo so an ordinary switch doesn't falsely prompt to
/// capture credentials that already match. (Regression: the switch prompt fired on
/// every `clauth <name>` because a plain file was unconditionally Diverged.)
#[test]
fn classify_link_linked_to_when_plain_file_token_matches_stored() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    let same = serde_json::to_vec(&creds("same-access", Some("same-refresh"))).expect("ser");
    fs::write(&link, &same).expect("write live");
    fs::write(&expected, &same).expect("write stored");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::LinkedTo,
        "a plain file whose token matches the profile is CC's mirror, not divergence",
    );
}

/// A plain file whose access token DIFFERS from the profile's stored token is a
/// genuine CC re-login / rotation — still Diverged so the capture prompt fires.
#[test]
fn classify_link_diverged_when_plain_file_token_differs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(
        &link,
        serde_json::to_vec(&creds("live-access", Some("r"))).expect("ser"),
    )
    .expect("write live");
    fs::write(
        &expected,
        serde_json::to_vec(&creds("stored-access", Some("r"))).expect("ser"),
    )
    .expect("write stored");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::Diverged,
    );
}

/// A degenerate empty access token on both sides is a corrupt/partial write, not
/// a completed login — it must NOT read as `LinkedTo` just because two empty
/// strings compare equal. Matches the completed-login intent of `is_first_login`.
#[test]
fn classify_link_diverged_when_plain_file_access_token_empty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    let empty = serde_json::to_vec(&creds("", Some("r"))).expect("ser");
    fs::write(&link, &empty).expect("write live");
    fs::write(&expected, &empty).expect("write stored");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::Diverged,
        "an empty access token is not a completed login, so it is not a mirror",
    );
}

#[cfg(unix)]
#[test]
fn classify_link_linked_to_when_pointing_at_expected() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(&expected, b"{}").expect("write target");
    std::os::unix::fs::symlink(&expected, &link).expect("symlink");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::LinkedTo,
    );
}

#[cfg(unix)]
#[test]
fn classify_link_diverged_when_symlink_points_elsewhere() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    let other = tmp.path().join("other.json");
    fs::write(&other, b"{}").expect("write other");
    fs::write(&expected, b"{}").expect("write target");
    std::os::unix::fs::symlink(&other, &link).expect("symlink");
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::Diverged,
    );
}

#[test]
fn first_login_true_when_no_stored_creds_and_plain_oauth_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(
        &link,
        serde_json::to_vec(&creds("a", Some("r"))).expect("ser"),
    )
    .expect("write");
    assert!(is_first_login_at(&link, &expected));
}

#[test]
fn first_login_false_when_stored_creds_exist() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(
        &link,
        serde_json::to_vec(&creds("a", Some("r"))).expect("ser"),
    )
    .expect("write");
    fs::write(&expected, b"{}").expect("write stored");
    assert!(!is_first_login_at(&link, &expected));
}

#[test]
fn first_login_false_when_link_missing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    assert!(!is_first_login_at(&link, &expected));
}

#[test]
fn first_login_false_when_oauth_block_absent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    // valid JSON but no OAuth block — mid-flight partial write
    fs::write(&link, b"{}").expect("write");
    assert!(!is_first_login_at(&link, &expected));
}

/// A logged-out CC shell keeps `claudeAiOauth` (just with blanked tokens) plus
/// unrelated keys like `mcpOAuth` — it must NOT classify as a first login, or
/// `adopt_first_login` deletes the live file (no install source to relink a
/// blank profile back to) and `mcpOAuth` is lost with it. Regression for the
/// gap PR #46's shell-awareness left in `is_first_login_at` specifically.
#[test]
fn first_login_false_when_live_is_a_logged_out_shell() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(
        &link,
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": "",
                "refreshToken": null,
                "expiresAt": 0,
            },
            "mcpOAuth": { "some-server": { "accessToken": "mcp-tok" } },
        })
        .to_string(),
    )
    .expect("write shell");
    assert!(!is_first_login_at(&link, &expected));
}

/// Companion to the shell case above, same seam: a completed login (non-blank
/// access token) with the same foreign `mcpOAuth` key still classifies as a
/// first login, so the shell fix can't over-correct and strand a real login.
#[test]
fn first_login_true_when_live_is_a_completed_login_with_foreign_keys() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    fs::write(
        &link,
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": "real-access",
                "refreshToken": "real-refresh",
                "expiresAt": 1_700_000_000_000_i64,
            },
            "mcpOAuth": { "some-server": { "accessToken": "mcp-tok" } },
        })
        .to_string(),
    )
    .expect("write completed login");
    assert!(is_first_login_at(&link, &expected));
}

#[cfg(unix)]
#[test]
fn first_login_false_when_link_is_symlink() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    let store = tmp.path().join("store.json");
    fs::write(
        &store,
        serde_json::to_vec(&creds("a", Some("r"))).expect("ser"),
    )
    .expect("write");
    std::os::unix::fs::symlink(&store, &link).expect("symlink");
    assert!(!is_first_login_at(&link, &expected));
}

#[cfg(unix)]
#[test]
fn classify_link_linked_to_even_when_target_missing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let link = tmp.path().join(".credentials.json");
    let expected = tmp.path().join("profile.json");
    std::os::unix::fs::symlink(&expected, &link).expect("symlink");
    // target absent (e.g. first-ever link, before save_profile writes it)
    assert_eq!(
        classify_link_at(&link, &expected).expect("classify"),
        LinkState::LinkedTo,
    );
}

// ── account-change `[Y/n]` overwrite path ──────────────────────────────────
//
// When Claude Code re-logged into a different account while clauth was closed,
// the live `~/.claude/.credentials.json` is a plain file diverging from the
// active profile's stored chain. clauth shows a `[Y/n]` prompt before the
// stored tokens are overwritten. These tests pin the prompt's GATE (when it
// fires) and both BRANCHES (confirm overwrites/captures, cancel is a no-op) at
// the home-derived seam the prompt actually drives, no TTY needed.

// Not `#[cfg(unix)]`: the ungated session-token tests below use HomeSandbox on
// every platform (it writes only a tempdir + files, no symlinks), so gating the
// import broke the Windows test build.
use crate::testutil::HomeSandbox;

/// Seed an active profile `name` with stored credentials, then simulate CC
/// re-logging into a different account: write a plain (non-symlink) live
/// `~/.claude/.credentials.json` carrying `live`. Returns the assembled config.
// Not `#[cfg(unix)]`: writes only plain files, and the ungated session-token
// tests call it on Windows too.
fn seed_relogin_scenario(
    name: &str,
    stored: ClaudeCredentials,
    live: ClaudeCredentials,
) -> AppConfig {
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.credentials = Some(stored);
    crate::profile::save_profile(&profile).expect("save profile");

    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(&live_path, serde_json::to_vec(&live).expect("ser live")).expect("write live");

    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some(name.into());
    config.state.profiles = vec![name.into()];
    crate::profile::save_app_state(&config.state).expect("persist state");
    config
}

/// The `[Y/n]` prompt's gate: a re-login is a Diverged plain file that is NOT a
/// first login (the profile already has stored creds), so the prompt fires.
#[cfg(unix)]
#[test]
fn relogin_is_diverged_and_not_first_login() {
    let _home = HomeSandbox::new();
    let _config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("relogin-access", Some("relogin-refresh")),
    );

    assert_eq!(
        classify_credentials_link(&crate::profile::ProfileName::from("active")).expect("classify"),
        LinkState::Diverged,
        "a CC re-login leaves a plain file diverging from the stored chain",
    );
    assert!(
        !is_first_login(&crate::profile::ProfileName::from("active")).expect("first login"),
        "stored creds exist, so this is a re-login overwrite, not a first login",
    );
}

/// Confirm branch (`y`): capture the live re-login into the active profile, then
/// relink. The stored chain is overwritten with the live one and the live path
/// becomes a symlink back to the profile's now-updated credentials.
#[cfg(unix)]
#[test]
fn overwrite_confirm_captures_relogin_into_profile() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("relogin-access", Some("relogin-refresh")),
    );

    // `y` answer = force-snapshot the live creds into the active profile, relink.
    force_snapshot_active_credentials(&mut config).expect("snapshot");
    force_link_profile_credentials(&crate::profile::ProfileName::from("active")).expect("relink");

    // The profile's stored chain now holds the re-logged tokens.
    let stored = config
        .find(&crate::profile::ProfileName::from("active"))
        .and_then(|p| p.credentials.as_ref())
        .and_then(|c| c.refresh_token());
    assert_eq!(
        stored,
        Some("relogin-refresh"),
        "confirm must overwrite the stored chain with the live re-login",
    );

    // The live path is reconciled back to a symlink into the profile.
    assert_eq!(
        classify_credentials_link(&crate::profile::ProfileName::from("active")).expect("classify"),
        LinkState::LinkedTo,
        "after capture+relink the live path links to the profile's creds",
    );

    // The on-disk profile credentials file carries the re-logged chain too.
    let on_disk: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("active"))
            .expect("profile dir")
            .join("credentials.json"),
    )
    .expect("read stored creds");
    assert_eq!(
        on_disk.refresh_token(),
        Some("relogin-refresh"),
        "the persisted profile credentials must hold the captured chain",
    );
}

/// Cancel branch (`n`): no capture, no relink. The stored chain keeps its old
/// tokens and the live path is left exactly as CC wrote it (untouched).
#[cfg(unix)]
#[test]
fn overwrite_cancel_leaves_stored_and_live_untouched() {
    let _home = HomeSandbox::new();
    let config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("relogin-access", Some("relogin-refresh")),
    );

    // `n` answer = abort. We perform no snapshot and no relink; assert the
    // pre-prompt state is preserved.
    let stored = config
        .find(&crate::profile::ProfileName::from("active"))
        .and_then(|p| p.credentials.as_ref())
        .and_then(|c| c.refresh_token());
    assert_eq!(
        stored,
        Some("stored-refresh"),
        "cancel must not overwrite the stored chain",
    );

    // The live file CC wrote is still a plain diverged file with its own chain.
    assert_eq!(
        classify_credentials_link(&crate::profile::ProfileName::from("active")).expect("classify"),
        LinkState::Diverged,
        "cancel leaves the live re-login in place (still diverged)",
    );
    let live = read_claude_credentials()
        .expect("read live")
        .expect("live present");
    assert_eq!(
        live.refresh_token(),
        Some("relogin-refresh"),
        "cancel must leave the live re-login bytes untouched",
    );
}

#[test]
fn build_settings_writes_model_knobs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json"); // absent → starts from `{}`
    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.models = crate::profile::ModelSettings {
        default: Some("opusplan".to_string()),
        opus: Some("claude-opus-4-8[1m]".to_string()),
        sonnet: None,
        haiku: None,
        fable: Some("claude-fable-5".to_string()),
        subagent: Some("claude-haiku-4-5".to_string()),
        advisor: Some("opus".to_string()),
    };
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert_eq!(v["model"], "opusplan", "default model → top-level `model`");
    assert_eq!(
        v["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"],
        "claude-opus-4-8[1m]"
    );
    assert_eq!(v["env"]["ANTHROPIC_DEFAULT_FABLE_MODEL"], "claude-fable-5");
    assert_eq!(v["env"]["CLAUDE_CODE_SUBAGENT_MODEL"], "claude-haiku-4-5");
    assert!(
        v["env"].get("ANTHROPIC_DEFAULT_SONNET_MODEL").is_none(),
        "an unset tier override writes no env key",
    );
    assert_eq!(
        v["advisorModel"], "opus",
        "the advisor row → top-level `advisorModel`, as `default` → `model`"
    );
    assert!(
        v["env"]
            .as_object()
            .expect("env object")
            .keys()
            .all(|k| !k.to_ascii_lowercase().contains("advisor")),
        "the advisor is a settings key, never an env key",
    );
}

/// A row-less profile removes an `advisorModel` clauth wrote, the way it
/// removes such a `model`, so it never inherits an earlier profile's advisor;
/// one set by hand or with `/advisor` stays. A row replaces either.
#[test]
fn build_settings_removes_only_an_advisor_model_clauth_wrote_when_the_profile_has_no_row() {
    let _home = HomeSandbox::new();
    let live = claude_settings_path().expect("settings path");
    fs::create_dir_all(live.parent().expect("parent")).expect("mkdir ~/.claude");
    fs::write(
        &live,
        r#"{"advisorModel":"opus","permissions":{"allow":["Bash"]}}"#,
    )
    .expect("seed live settings");
    let profile = crate::profile::Profile::new("p".to_string(), None, None);
    let json = build_claude_settings_json(Some(&live), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert_eq!(v["advisorModel"], "opus", "a hand-set advisor stays");

    let mut wrote = crate::profile::Profile::new("w".to_string(), None, None);
    wrote.models.advisor = Some("sonnet".to_string());
    apply_profile_to_claude_settings(&wrote, &[]).expect("clauth writes an advisor row");
    let json = build_claude_settings_json(Some(&live), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert!(
        v.get("advisorModel").is_none(),
        "no row → the advisor clauth wrote leaves"
    );
    assert_eq!(
        v["permissions"]["allow"][0], "Bash",
        "other top-level keys survive"
    );

    // With the row set, the base value is replaced rather than kept.
    let base = live;
    let mut with_row = crate::profile::Profile::new("p".to_string(), None, None);
    with_row.models.advisor = Some("claude-opus-5-5".to_string());
    let json = build_claude_settings_json(Some(&base), &with_row, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert_eq!(v["advisorModel"], "claude-opus-5-5");
}

/// The advisor row alone is a non-empty model block, so a profile that sets
/// nothing else still gets its settings written.
#[test]
fn an_advisor_row_alone_is_enough_to_write_settings() {
    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.models.advisor = Some("opus".to_string());
    assert!(!profile.models.is_empty());
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert_eq!(v["advisorModel"], "opus");
}

fn built_with_effort(base_json: Option<&str>, effort: Option<&str>) -> serde_json::Value {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    if let Some(seed) = base_json {
        fs::write(&base, seed).expect("seed base settings");
    }
    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.effort = effort.map(str::to_string);
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    serde_json::from_str(&json).expect("parse settings")
}

/// A running Claude Code re-reads only `env.CLAUDE_CODE_EFFORT_LEVEL` of the
/// effort carriers, and that key outranks `effortLevel` and `modelSettings`, so
/// every value (all five levels and a custom one, verbatim) rides it alone.
#[test]
fn every_effort_value_rides_the_env_override_alone() {
    for value in ["low", "medium", "high", "xhigh", "max", "ultracode"] {
        let v = built_with_effort(None, Some(value));
        assert_eq!(
            v["env"]["CLAUDE_CODE_EFFORT_LEVEL"], value,
            "{value} → env.CLAUDE_CODE_EFFORT_LEVEL"
        );
        assert!(
            v.get("effortLevel").is_none(),
            "{value}: clauth never writes `effortLevel`"
        );
    }
}

/// An empty value is no value, so a running session falls back to a level set
/// with `/effort`, else the `--effort` it was launched with (profiles.toml's
/// `start_effort`), else the per-model level its own settings held for the
/// model when it started, else the model default; removing the key instead
/// leaves it on the old value, so an account with no effort writes `""`.
#[test]
fn an_unset_effort_writes_an_empty_env_override() {
    let v = built_with_effort(None, None);
    assert_eq!(v["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "");
    assert!(v.get("effortLevel").is_none());
}

/// `effortLevel` is Claude Code's own key: an apply replaces only the env
/// override a previous account left and never touches `effortLevel`.
#[test]
fn effort_replaces_the_env_override_and_leaves_effort_level_alone() {
    let _home = crate::testutil::HomeSandbox::new();
    let stale = r#"{"effortLevel":"high","env":{"CLAUDE_CODE_EFFORT_LEVEL":"max","KEEP":"1"}}"#;

    let none = built_with_effort(Some(stale), None);
    assert_eq!(
        none["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "",
        "unset → empty override"
    );
    assert_eq!(
        none["effortLevel"], "high",
        "a hand-set effortLevel survives"
    );
    assert_eq!(none["env"]["KEEP"], "1", "unrelated env keys are preserved");

    let medium = built_with_effort(Some(stale), Some("medium"));
    assert_eq!(medium["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "medium");
    assert_eq!(medium["effortLevel"], "high");
}

/// An effort alone makes a profile worth writing settings for: the
/// `has_anything` gate in `apply_profile_to_claude_settings` must count it, or
/// an account whose only knob is effort never reaches `settings.json`. An
/// unset effort alone is no reason to create the file.
#[test]
fn an_effort_alone_is_enough_to_write_settings() {
    let _home = crate::testutil::HomeSandbox::new();
    let path = claude_settings_path().expect("settings path");

    let bare = crate::profile::Profile::new("p".to_string(), None, None);
    apply_profile_to_claude_settings(&bare, &[]).expect("apply bare");
    assert!(
        !path.exists(),
        "an unset effort alone writes no settings.json"
    );

    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.effort = Some("high".to_string());
    apply_profile_to_claude_settings(&profile, &[]).expect("apply");

    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("settings written"))
            .expect("parse settings");
    assert_eq!(v["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "high");
}

/// `ModelSettings::is_empty` is the gate that decides whether a profile with no
/// endpoint and no env is worth writing settings for at all, so a tier missing
/// from it makes that tier's ONLY-set case a silent no-write.
#[test]
fn a_tier_override_alone_is_enough_to_write_settings() {
    let _home = crate::testutil::HomeSandbox::new();
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json"); // absent → nothing to merge onto
    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.models.fable = Some("claude-fable-5".to_string());
    assert!(
        !profile.models.is_empty(),
        "a lone tier override is not an empty model block",
    );

    crate::profile::save_profile(&profile).expect("save profile");
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert_eq!(v["env"]["ANTHROPIC_DEFAULT_FABLE_MODEL"], "claude-fable-5");
}

// A profile with no model config must strip the model knobs a previous
// profile had clauth write into the base settings.json, so a switch never
// inherits stale model routing.
#[test]
fn build_settings_clears_stale_model_knobs() {
    // `KEEP` is a custom key the profile lacks, so the build consults the
    // saved base values under `~/.clauth`.
    let _home = HomeSandbox::new();
    let base = claude_settings_path().expect("settings path");
    fs::create_dir_all(base.parent().expect("parent")).expect("mkdir ~/.claude");
    fs::write(&base, r#"{"env":{"KEEP":"1"}}"#).expect("seed live settings");
    let mut previous = crate::profile::Profile::new("old".to_string(), None, None);
    previous.models.default = Some("opus".to_string());
    previous.models.opus = Some("old".to_string());
    previous.models.fable = Some("old".to_string());
    previous.models.subagent = Some("old".to_string());
    apply_profile_to_claude_settings(&previous, &[]).expect("the previous profile's apply");
    let profile = crate::profile::Profile::new("p".to_string(), None, None); // empty models
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert!(v.get("model").is_none(), "top-level `model` cleared");
    assert!(v["env"].get("ANTHROPIC_DEFAULT_OPUS_MODEL").is_none());
    assert!(v["env"].get("ANTHROPIC_DEFAULT_FABLE_MODEL").is_none());
    assert!(v["env"].get("CLAUDE_CODE_SUBAGENT_MODEL").is_none());
    assert_eq!(v["env"]["KEEP"], "1", "unrelated env keys are preserved");
}

// ── apiKeyHelper for api-key profiles ─────────────────────────────────────────
//
// `build_claude_settings_json` swaps `env.ANTHROPIC_AUTH_TOKEN` for CC's
// top-level `apiKeyHelper` when a profile carries an api_key, so the raw key
// leaves the settings.json `env` block and the spawned CC process's env. CC
// runs the helper per request and sends its stdout as both `X-Api-Key` and
// `Authorization: Bearer`.

/// An api-key profile writes `apiKeyHelper` at the top level (NOT under `env`),
/// keeps the raw key out of the rendered JSON, and clears `env.ANTHROPIC_AUTH_TOKEN`.
/// The helper string carries the live exe path, the hidden subcommand, and the
/// profile name — the three tokens CC's shell will re-split.
#[test]
fn build_settings_writes_api_key_helper_not_env_token() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json"); // absent → starts from `{}`
    let profile = crate::profile::Profile::new(
        "acme".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-secret-DO-NOT-LEAK".to_string()),
    );
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");

    // Top-level `apiKeyHelper` (not nested under `env`).
    let helper = v
        .get("apiKeyHelper")
        .and_then(|h| h.as_str())
        .expect("apiKeyHelper must be a top-level string");
    assert!(
        v["env"].get("apiKeyHelper").is_none(),
        "apiKeyHelper must NOT live under `env` (CC reads it only at the top level)"
    );

    // The helper command carries the exe path, the hidden subcommand, and the
    // profile name — so CC's shell-invocation of clauth can re-derive the key.
    let exe = std::env::current_exe().expect("test-bin current_exe");
    let exe_str = exe.to_string_lossy();
    // Compared through `shell_quote`: on windows it escapes every `\`, so an
    // absolute exe path never appears literally in the helper.
    assert!(
        helper.contains(&shell_quote(&exe_str)),
        "helper ({helper}) must carry the quoted current exe path ({exe_str})"
    );
    assert!(
        helper.contains("__api-key"),
        "helper ({helper}) must carry the hidden subcommand name"
    );
    assert!(
        helper.contains("acme"),
        "helper ({helper}) must carry the profile name"
    );

    // The raw key MUST NOT appear anywhere in the rendered settings.json:
    // not in env, not at the top level, not inside the helper string.
    assert!(
        !json.contains("sk-secret-DO-NOT-LEAK"),
        "raw api_key must not appear in settings.json; got: {json}"
    );
    assert!(
        v["env"].get("ANTHROPIC_AUTH_TOKEN").is_none(),
        "env.ANTHROPIC_AUTH_TOKEN must be absent (the helper replaces it)"
    );
}

/// A profile with no api_key (OAuth, local endpoint) writes NO `apiKeyHelper`
/// and NO `env.ANTHROPIC_AUTH_TOKEN` — bit-identical to the pre-helper stock
/// behavior. A switch from an api-key profile must clear both.
#[test]
fn build_settings_no_api_key_helper_for_non_api_profile() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    // Seed the base with stale keys the way a prior api-key profile would leave
    // behind — the non-api rebuild must strip both.
    fs::write(
        &base,
        r#"{"apiKeyHelper":"/old/bin/helper","env":{"ANTHROPIC_AUTH_TOKEN":"stale","ANTHROPIC_BASE_URL":"https://api.example.com"}}"#,
    )
    .expect("seed base settings");
    // A non-api-key profile: OAuth/login shape. Carries the seeded base_url so
    // the rebuild preserves it (the assertion below pins that unrelated env
    // keys survive — base_url would otherwise be cleared by `match base_url`).
    let profile = crate::profile::Profile::new(
        "p".to_string(),
        Some("https://api.example.com".to_string()),
        None,
    );
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");

    assert!(
        v.get("apiKeyHelper").is_none(),
        "non-api profile must not write apiKeyHelper; got: {json}"
    );
    assert!(
        v["env"].get("ANTHROPIC_AUTH_TOKEN").is_none(),
        "non-api profile must clear env.ANTHROPIC_AUTH_TOKEN"
    );
    // Unrelated base settings survive.
    assert_eq!(
        v["env"]["ANTHROPIC_BASE_URL"], "https://api.example.com",
        "unrelated env keys are preserved"
    );
}

/// Switching from an api-key profile to a base_url-only profile (no api_key)
/// must drop `apiKeyHelper` and `env.ANTHROPIC_AUTH_TOKEN` together — a stale
/// helper pointing at the old profile would route the new session's requests
/// through the old account.
#[test]
fn build_settings_switch_away_from_api_key_clears_helper() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    fs::write(
        &base,
        r#"{"apiKeyHelper":"/old/clauth __api-key oldacct","env":{"ANTHROPIC_AUTH_TOKEN":"sk-old","ANTHROPIC_BASE_URL":"https://old.example.com"}}"#,
    )
    .expect("seed api-key base settings");
    let profile = crate::profile::Profile::new(
        "new".to_string(),
        Some("https://new.example.com".to_string()),
        None,
    );
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build settings");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse settings");
    assert!(v.get("apiKeyHelper").is_none());
    assert!(v["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
    assert_eq!(v["env"]["ANTHROPIC_BASE_URL"], "https://new.example.com");
}

/// The helper command string shell-quotes a spaces-in-path exe so the system
/// shell re-splits it into three tokens. Unix-only because the quoter branches
/// on `cfg(unix)`; Windows quoting is covered structurally (it wraps the same
/// way) but cmd's grammar is too ambiguous to assert byte-exact.
#[test]
fn build_settings_api_key_helper_shell_quotes_exe_path() {
    #[cfg(unix)]
    {
        let quoted = shell_quote("/home/uwu clxdy/bin/clauth");
        // POSIX single-quote, with `'` inside escaped as `'\''`.
        assert_eq!(quoted, "'/home/uwu clxdy/bin/clauth'");

        // A safe-char-only path (the cargo-installed default) is left unquoted.
        let safe = shell_quote("/home/uwuclxdy/.cargo/bin/clauth");
        assert_eq!(safe, "/home/uwuclxdy/.cargo/bin/clauth");

        // An embedded single-quote closes, escapes, and reopens the outer quote.
        let tricky = shell_quote("/path/with/'/clauth");
        assert_eq!(tricky, "'/path/with/'\\''/clauth'");
    }
    #[cfg(not(unix))]
    {
        // Non-Unix quoter is structurally similar but covered only on Windows
        // targets; this test exists for the positive-control assertion on Unix.
    }
}

/// Profile names are validated to a shell-safe charset, so the helper command
/// never needs to quote them. This pins the fast-path: a regression that
/// started escaping profile names would still pass the round-trip but would
/// drift from CC's documented `/bin/<script>` example shape.
#[test]
fn build_settings_api_key_helper_leaves_profile_name_unquoted() {
    let exe = std::path::Path::new("/usr/local/bin/clauth");
    let cmd =
        build_api_key_helper_command(exe, &crate::profile::ProfileName::from("acme_corp-1.0+@"));
    assert_eq!(
        cmd, "/usr/local/bin/clauth __api-key acme_corp-1.0+@",
        "validated profile names must not be over-quoted"
    );
}

/// A long-lived process (daemon/TUI) that rebuilds settings after an in-place
/// self-update reads `env::current_exe()` as `<path> (deleted)` on Linux. The
/// helper strips that marker so CC execs the installed binary at the same path,
/// not a dead one — otherwise every mint 401s until a fresh process rebuilds.
#[test]
fn build_settings_api_key_helper_strips_deleted_exe_marker() {
    let exe = std::path::Path::new("/home/uwuclxdy/.cargo/bin/clauth (deleted)");
    let cmd = build_api_key_helper_command(exe, &crate::profile::ProfileName::from("acme"));
    assert_eq!(cmd, "/home/uwuclxdy/.cargo/bin/clauth __api-key acme");
}

/// A rename of the active account writes its helper through the user's
/// `settings.json` link. A linked file whose directory takes no write is no
/// refusal: a plain file takes the link's place then.
#[cfg(unix)]
#[test]
fn a_rename_writes_the_helper_through_the_users_settings_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = HomeSandbox::new();
    let (old, new) = (
        crate::profile::ProfileName::from("old"),
        crate::profile::ProfileName::from("new"),
    );
    let link = claude_settings_path().expect("settings path");
    let dir = home.home().join("dotfiles");
    let linked = dir.join("settings.json");
    fs::create_dir_all(&dir).expect("mkdir");
    fs::create_dir_all(link.parent().expect("parent")).expect("mkdir");
    fs::write(
        &linked,
        r#"{"apiKeyHelper":"/usr/bin/clauth __api-key old"}"#,
    )
    .expect("seed");
    symlink(&linked, &link).expect("link");
    let roster = [old.clone()];

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).expect("chmod");
    let behind_a_closed_link = refuse_live_helper_rename(&old, &old, &new, &roster);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod");
    behind_a_closed_link.expect("a plain file can replace the link");

    refuse_live_helper_rename(&old, &old, &new, &roster).expect("writable");
    with_state_lock(|held| rename_live_api_key_helper(&old, &new, &roster, held)).expect("rename");

    assert_eq!(fs::read_link(&link).expect("still a link"), linked);
    let settings: serde_json::Value = read_json_file(&linked).expect("linked file");
    let helper = settings["apiKeyHelper"].as_str().expect("helper");
    assert_eq!(account_in_clauth_helper(helper).as_deref(), Some("new"));
}

/// The Windows spelling of a helper reads back to its account, and a command
/// of the user's that ends the same way does not. The Unix spellings run
/// through the real rename in `tests/rename_cli.rs`.
#[cfg(windows)]
#[test]
fn a_windows_helper_reads_back_to_its_account() {
    for (command, account) in [
        (
            r#""C:\\Program Files\\clauth\\clauth.exe" __api-key main"#,
            Some("main"),
        ),
        (
            r#""C:\\it's\\clauth.exe" __api-key "my acct""#,
            Some("my acct"),
        ),
        (r#"ssh vault "C:\\bin\\clauth.exe" __api-key main"#, None),
        (r#"cmd /c "C:\\bin\\clauth.exe" __api-key main"#, None),
    ] {
        assert_eq!(
            account_in_clauth_helper(command).as_deref(),
            account,
            "{command}"
        );
    }
}

// ── profile_name_from_helper: structural parse of the helper command string ──
//
// `read_claude_endpoint_config` derives the live api_key by parsing the
// `apiKeyHelper` string the runtime settings.json carries. The parser must
// reject anything that isn't exactly `<exe> __api-key <profile>` — a
// hand-edited helper or a different command shape must NOT trigger a profile
// lookup, or `capture_snapshot` could pull the wrong account's key.

#[test]
fn profile_name_from_helper_parses_our_shape() {
    // The shape `build_api_key_helper_command` emits.
    assert_eq!(
        profile_name_from_helper("/usr/local/bin/clauth __api-key acme"),
        Some("acme".to_string()),
    );
    // Exe path with spaces is shell-quoted; split_whitespace still yields
    // three tokens.
    assert_eq!(
        profile_name_from_helper("'/home/uwu clxdy/bin/clauth' __api-key acme"),
        Some("acme".to_string()),
    );
    // Profile name with every validated charset char round-trips.
    assert_eq!(
        profile_name_from_helper("/x/clauth __api-key a_b.c@d+e-f"),
        Some("a_b.c@d+e-f".to_string()),
    );
}

#[test]
fn profile_name_from_helper_rejects_wrong_shape() {
    // Not enough tokens.
    assert_eq!(profile_name_from_helper("/x/clauth"), None);
    assert_eq!(profile_name_from_helper("/x/clauth __api-key"), None);
    assert_eq!(profile_name_from_helper(""), None);
    // Too many tokens — a future shape with flags after the name is NOT ours.
    assert_eq!(
        profile_name_from_helper("/x/clauth __api-key acme --flag"),
        None,
    );
    // Middle token isn't our subcommand name.
    assert_eq!(
        profile_name_from_helper("/custom/helper acme"),
        None,
        "a foreign helper must not trigger a profile lookup"
    );
    assert_eq!(
        profile_name_from_helper("/x/clauth __other-hidden-cmd acme"),
        None,
    );
    // Profile name fails `validate_profile_name`'s charset.
    assert_eq!(
        profile_name_from_helper("/x/clauth __api-key bad/name"),
        None,
        "a path-shaped third token must not parse as a profile name"
    );
    assert_eq!(
        profile_name_from_helper("/x/clauth __api-key .hidden"),
        None,
        "a leading-dot profile name is rejected by validate_profile_name"
    );
    assert_eq!(
        profile_name_from_helper("/x/clauth __api-key 'quoted'"),
        None,
        "a quoted profile name means it failed validate_profile_name's charset"
    );
}

/// The helper's profile keeps its key in `config.toml`, so an unparseable
/// `credentials.json` beside it never costs the live endpoint its api_key.
#[test]
fn the_helper_key_reads_past_a_torn_credentials_file() {
    let home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "acme".into(),
        Some("https://api.example.com".into()),
        Some("sk-acme".into()),
    ))
    .expect("save acme");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
        .expect("profile dir");
    fs::write(dir.join("credentials.json"), "{").expect("tear credentials");
    let claude = home.home().join(".claude");
    fs::create_dir_all(&claude).expect("claude dir");
    fs::write(
        claude.join("settings.json"),
        r#"{"apiKeyHelper":"/x/clauth __api-key acme"}"#,
    )
    .expect("settings");
    let live = read_claude_endpoint_config().expect("read live endpoint");
    assert_eq!(live.api_key.as_deref(), Some("sk-acme"));
}

/// A whitespace-only api_key is treated as absent at the build layer (matching
/// `api_key_for_profile`'s trim-and-filter at the helper end), so the helper
/// is NOT written for it and `cmd_api_key` will fail closed rather than mint
/// a blank credential.
#[test]
fn build_settings_blank_api_key_writes_no_helper() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    fs::write(&base, r#"{"apiKeyHelper":"/stale/bin/helper"}"#).expect("seed");
    let profile = crate::profile::Profile::new(
        "p".to_string(),
        Some("https://api.example.com".to_string()),
        Some("   ".to_string()),
    );
    let json = build_claude_settings_json(Some(&base), &profile, &[]).expect("build");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse");
    assert!(
        v.get("apiKeyHelper").is_none(),
        "a whitespace-only api_key must clear the helper, not write one"
    );
    assert!(
        v["env"].get("ANTHROPIC_AUTH_TOKEN").is_none(),
        "a whitespace-only api_key must not write the env var either"
    );
}

// ── logged-out shell detection ────────────────────────────────────────────────
//
// When Claude Code's own token refresh dies it does not delete the live
// `.credentials.json`: it blanks both tokens and zeroes `expiresAt`, keeping
// unrelated keys like `mcpOAuth` — a logged-out shell. A shell still
// classifies Diverged, so without the exemption every guard built on
// "diverged and unsaved" deferred switches behind a TUI decision about an
// empty file.

/// Truth table for [`live_login_is_empty`]: only a login with NO usable token
/// (both absent or blank, or no OAuth block at all) is empty — one live token
/// on either side keeps the login's protections.
#[test]
fn live_login_is_empty_truth_table() {
    // CC's logged-out shell: both tokens blanked.
    assert!(live_login_is_empty(&creds("", Some(""))));
    // Blank access token and no refresh token at all.
    assert!(live_login_is_empty(&creds("", None)));
    // No OAuth block (a file holding only foreign keys like mcpOAuth).
    assert!(live_login_is_empty(&ClaudeCredentials {
        claude_ai_oauth: None,
    }));
    // A live access token alone is a login.
    assert!(!live_login_is_empty(&creds("at-live", None)));
    assert!(!live_login_is_empty(&creds("at-live", Some(""))));
    // A refresh token alone is a login (the access side merely expired).
    assert!(!live_login_is_empty(&creds("", Some("rt-live"))));
    // A full pair is a login.
    assert!(!live_login_is_empty(&creds("at-live", Some("rt-live"))));
}

/// [`live_credentials_are_shell`] is true only for a PARSED empty login: a
/// missing file is not a shell, and an unreadable/non-JSON file is not a shell
/// either (it may be a CC write in progress — "possibly a login" must keep a
/// real login's protections).
#[test]
fn live_credentials_are_shell_requires_a_parsed_empty_login() {
    let _home = crate::testutil::HomeSandbox::new();
    let live = claude_credentials_path().expect("creds path");
    fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");

    // Missing file: nothing there to call a shell.
    assert!(!live_credentials_are_shell());

    // CC's logged-out shell, foreign keys and all.
    fs::write(
        &live,
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": "",
                "refreshToken": "",
                "expiresAt": 0,
                "scopes": ["user:inference"],
                "subscriptionType": "max",
            },
            "mcpOAuth": { "some-server": { "accessToken": "mcp-tok" } },
        })
        .to_string(),
    )
    .expect("write shell");
    assert!(live_credentials_are_shell());

    // No OAuth block at all is the same shell.
    fs::write(&live, r#"{"mcpOAuth":{}}"#).expect("write oauth-less file");
    assert!(live_credentials_are_shell());

    // Torn JSON (a write in progress): NOT a shell — guards stay armed.
    fs::write(&live, br#"{"claudeAiOauth":{"accessToken":""#).expect("write torn file");
    assert!(!live_credentials_are_shell());

    // A real login: not a shell.
    fs::write(
        &live,
        serde_json::to_vec(&creds("at-live", Some("rt-live"))).expect("ser live"),
    )
    .expect("write live");
    assert!(!live_credentials_are_shell());
}

/// `force_snapshot_active_credentials` is the shared sink `reconcile_startup`
/// reaches via `default_divergence: Overwrite` with no sibling owner — a
/// logged-out shell in the live slot must never overwrite the profile's real
/// stored login with blanks (recoverable only by re-login). The second half is
/// a positive control: the guard is narrow to shells only, so a REAL diverged
/// login is still captured by the same sink.
#[test]
fn force_snapshot_skips_shell_but_still_captures_real_divergence() {
    let _home = HomeSandbox::new();

    let mut shell_config = seed_relogin_scenario(
        "shell-active",
        creds("stored-access", Some("stored-refresh")),
        creds("", Some("")),
    );
    force_snapshot_active_credentials(&mut shell_config).expect("force snapshot shell");
    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("shell-active"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read stored");
    assert_eq!(
        stored.access_token(),
        Some("stored-access"),
        "a logged-out shell must never overwrite the stored access token",
    );
    assert_eq!(
        stored.refresh_token(),
        Some("stored-refresh"),
        "a logged-out shell must never overwrite the stored refresh token",
    );

    let mut real_config = seed_relogin_scenario(
        "real-active",
        creds("stored-access", Some("real-stored-refresh")),
        creds("relogin-access", Some("relogin-refresh")),
    );
    force_snapshot_active_credentials(&mut real_config).expect("force snapshot real");
    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("real-active"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read stored");
    assert_eq!(
        stored.access_token(),
        Some("relogin-access"),
        "a real diverged login must still be captured by the guard",
    );
    assert_eq!(
        stored.refresh_token(),
        Some("relogin-refresh"),
        "a real diverged login must still be captured by the guard",
    );
}

/// A force-snapshot (the TUI divergence Overwrite and the CLI switch's
/// reconcile) captures the live login off disk, so it proves no account uuid:
/// the profile's anchor must be removed, not left naming the old account for
/// the freshly captured login. The next `/profile` read re-seeds it from the new
/// login's own body.
#[test]
fn force_snapshot_removes_a_stale_identity_anchor() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("relogin-access", Some("relogin-refresh")),
    );
    // The stored chain last proved account u-a; the diverged live login proves nothing.
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("active"),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );

    force_snapshot_active_credentials(&mut config).expect("snapshot");

    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &crate::profile::ProfileName::from("active"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "the captured login proves no uuid, so the old anchor must go"
    );
}

/// A proven same-account snapshot keeps its anchor through the store write —
/// the removal step skips it, so a store write that fails AFTER the removal
/// step leaves the anchor on disk, never a displaced account's or none.
/// Without the keep guard the removal would leave the profile unanchored on
/// the same failure.
#[test]
fn a_proven_same_account_snapshot_whose_store_write_fails_keeps_its_anchor() {
    let home = HomeSandbox::new();
    // The stored chain's anchor names uuid-a; the live login's access token
    // is the one the memo proves as the SAME account, so the sink's keep arm
    // applies.
    let mut config = seed_relogin_scenario(
        "a",
        creds("stored-access", Some("stored-refresh")),
        creds("at-live", Some("rt-live")),
    );
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("a"),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let (base, server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-a"}}"#.to_string())
    });
    let endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    assert_eq!(
        crate::usage::probe_account_uuid_memoized("at-live").expect("probe"),
        crate::profile::AccountId::from("uuid-a".to_string()),
        "precondition: the memo proves the live token as a's account"
    );
    // Break the store write the sink runs AFTER its anchor removal step: a
    // directory at config.toml fails the re-read with an io error (a parse
    // failure would still write the store, by design).
    let cfg_path = crate::profile::profile_dir(&crate::profile::ProfileName::from("a"))
        .expect("dir")
        .join("config.toml");
    std::fs::remove_file(&cfg_path).expect("remove config.toml");
    std::fs::create_dir_all(&cfg_path).expect("replace config.toml with a directory");

    let err = force_snapshot_active_credentials(&mut config).expect_err("the store write fails");
    assert!(
        err.downcast_ref::<std::io::Error>().is_some(),
        "the failure is the io error, reached past the removal step: {err:#}"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &crate::profile::ProfileName::from("a"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-a"),
        "a proven same-account install keeps its anchor through a failed store write"
    );
    drop(endpoints);
    let seen = server.join().expect("listener");
    assert!(
        seen.iter().any(|p| p.starts_with("/api/oauth/profile")),
        "the memo probe ran: {seen:?}"
    );
}

/// With the anchor gone, the next `/profile` read cannot tell from it whose
/// credit refusal is on record: the record carries the account it went on
/// record for, and a read naming another one drops it. The control: a read
/// naming that account keeps it.
#[test]
fn a_profile_read_after_a_force_snapshot_drops_another_accounts_refusal() {
    let kept_after = |reads: &'static str| {
        let home = HomeSandbox::new();
        crate::testutil::register_names(&["active"]);
        let name = crate::profile::ProfileName::from("active");
        let mut config = seed_relogin_scenario(
            "active",
            creds("stored-access", Some("stored-refresh")),
            creds("relogin-access", Some("relogin-refresh")),
        );
        crate::usage::seed_login_anchor(
            &name,
            Some(&crate::profile::AccountId::from("uuid-a".to_string())),
        );
        crate::profile_cache::write_credit_refusal(
            &name,
            &crate::profile_cache::CreditRefusal {
                at_ms: crate::usage::now_ms() + 60_000,
                file: std::path::PathBuf::from("/p/a.jsonl"),
                uuid: None,
            },
        );
        force_snapshot_active_credentials(&mut config).expect("snapshot");
        assert!(
            crate::profile_cache::credit_refusal(&name).is_some(),
            "fixture control: the refusal outlives the snapshot"
        );
        assert_eq!(
            crate::profile_cache::load_profile_cache::<String>(
                &name,
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE
            ),
            None,
            "fixture control: the snapshot removed the anchor"
        );
        let (base, handle) = crate::testutil::serve_endpoints_raw(1, move |_path, _i| {
            (200, format!(r#"{{"account":{{"uuid":"{reads}"}}}}"#))
        });
        let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
        let mut decision = crate::usage::ProfileFetchDecision::default();
        let _ =
            crate::usage::fetch_profile_plan(&name, "relogin-access", true, None, &mut decision);
        let _ = handle.join().expect("join stub");
        crate::profile_cache::credit_refusal(&name).is_some()
    };
    assert!(
        kept_after("uuid-a"),
        "control: a read naming the refusal's account keeps it"
    );
    assert!(!kept_after("uuid-b"));
}

/// A LinkedTo snapshot (the switch-away, switch-off, TUI start and shutdown
/// sink) rewrites the SAME credential bytes the store already holds, so it is
/// not a login install: a present anchor must survive byte-for-byte.
#[test]
fn a_linked_to_snapshot_keeps_the_anchor() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("stored-access", Some("stored-refresh")),
    );
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("active"),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );

    snapshot_active_credentials(&mut config).expect("snapshot");

    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &crate::profile::ProfileName::from("active"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-a"),
        "a LinkedTo snapshot rewrites the same bytes, so the anchor stays"
    );
}

/// A torn active store whose live link points at it must skip the outgoing
/// snapshot instead of reading the torn bytes through the link: the snapshot
/// returns Ok and the torn bytes stay where they were.
#[cfg(unix)]
#[test]
fn a_torn_linked_active_store_skips_the_snapshot() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-active");
    let mut profile = crate::profile::Profile::new("torn-active".to_string(), None, None);
    profile.credentials = Some(crate::testutil::oauth_pair("torn-active-access"));
    crate::profile::save_profile(&profile).expect("save profile");
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    let torn = "{\"claudeAiOauth\": {\"accessToken\": ";
    std::fs::write(&store, torn).expect("write torn store");

    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::os::unix::fs::symlink(&store, &live).expect("link live to the torn store");

    // Load from disk so the profile carries the unreadable-store fact the
    // snapshot skip reads.
    let loaded = crate::profile::load_profile(&name).expect("a torn store loads");
    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![loaded],
    };
    config.state.active_profile = Some(name.clone());
    config.state.profiles = vec![name.clone()];
    crate::profile::save_app_state(&config.state).expect("persist state");

    snapshot_active_credentials(&mut config).expect("the torn linked active skips, not fails");

    assert_eq!(
        std::fs::read_to_string(&store).expect("read store"),
        torn,
        "the skip leaves the torn bytes as they were"
    );
}

/// A long-lived sidecar profile with a torn `credentials.json` must not read
/// its skip predicate as linked: the live link points at `session-token.json`,
/// not the torn store the flag is about, so the snapshot still runs.
#[cfg(unix)]
#[test]
fn a_torn_credentials_store_beside_a_linked_sidecar_still_snapshots() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("sidecar-torn");
    let mut profile = crate::profile::Profile::new("sidecar-torn".to_string(), None, None);
    profile.credentials = Some(crate::testutil::oauth_pair("sidecar-torn-access"));
    crate::profile::save_profile(&profile).expect("save profile");
    crate::testutil::write_long_lived_sidecar(&name);
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    std::fs::write(&store, "{\"claudeAiOauth\": {\"accessToken\": ").expect("write torn store");
    let sidecar = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("session-token.json");
    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::os::unix::fs::symlink(&sidecar, &live).expect("link live to the sidecar");

    let loaded = crate::profile::load_profile(&name).expect("a torn store beside a sidecar loads");
    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![loaded],
    };
    config.state.active_profile = Some(name.clone());
    config.state.profiles = vec![name.clone()];

    assert!(
        !active_unreadable_store_is_linked(&config).expect("predicate"),
        "a torn credentials.json beside a linked sidecar is not the store the flag guards"
    );
}

/// The guarded relink (the boot-reconcile and capture path) refuses to publish
/// a link to a torn store, exactly like the forcing twin: it links nothing and
/// leaves the torn bytes.
#[cfg(unix)]
#[test]
fn a_guarded_relink_onto_a_torn_store_links_nothing() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-target");
    let mut profile = crate::profile::Profile::new("torn-target".to_string(), None, None);
    profile.credentials = Some(crate::testutil::oauth_pair("torn-target-access"));
    crate::profile::save_profile(&profile).expect("save profile");
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    let torn = "{\"claudeAiOauth\": {\"accessToken\": ";
    std::fs::write(&store, torn).expect("write torn store");

    link_profile_credentials(&name).expect("a torn target links nothing, not fails");

    let live = claude_credentials_path().expect("creds path");
    assert!(
        live.symlink_metadata().is_err(),
        "no live link to the torn store"
    );
    assert_eq!(
        std::fs::read_to_string(&store).expect("read store"),
        torn,
        "the guarded relink leaves the torn bytes"
    );
}

/// The mirror's pure verdict routes an unreadable install source to the absent
/// arm the caller's policy chose and a linkable one to the install arm, so a
/// torn store never reaches the parse-refusing read boundary on macOS and a
/// switch to it links nothing.
#[test]
fn keychain_mirror_verdict_routes_an_unreadable_source_as_absent() {
    assert_eq!(
        keychain_mirror_verdict(true, AbsentSource::Leave),
        KeychainMirrorAction::Install,
        "a linkable source installs under Leave"
    );
    assert_eq!(
        keychain_mirror_verdict(true, AbsentSource::SignOut),
        KeychainMirrorAction::Install,
        "a linkable source installs under SignOut"
    );
    assert_eq!(
        keychain_mirror_verdict(false, AbsentSource::SignOut),
        KeychainMirrorAction::SignOut,
        "an unreadable source signs out like a missing store under SignOut"
    );
    assert_eq!(
        keychain_mirror_verdict(false, AbsentSource::Leave),
        KeychainMirrorAction::Leave,
        "an unreadable source stays inert like a missing store under Leave"
    );
}

/// A force snapshot that captures NOTHING (a logged-out shell) wrote no login,
/// so a present anchor must survive — the removal is only reached past the shell
/// gate.
#[test]
fn a_force_snapshot_over_a_shell_keeps_the_anchor() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "active",
        creds("stored-access", Some("stored-refresh")),
        creds("", Some("")),
    );
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from("active"),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );

    force_snapshot_active_credentials(&mut config).expect("snapshot");

    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &crate::profile::ProfileName::from("active"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-a"),
        "a shell captures nothing, so the anchor stays"
    );
}

/// A relink failing AFTER the first-login adopt's capture must still leave the
/// old anchor gone: the removal happens inside the hold, before the store write,
/// so the failure after the commit never strands the new login under the old
/// account's anchor.
#[cfg(unix)]
#[test]
fn a_failed_adopt_relink_leaves_no_stale_anchor() {
    use std::os::unix::fs::PermissionsExt;
    let _home = HomeSandbox::new();
    let name = "p3";
    let pname = crate::profile::ProfileName::from(name);
    let profile = crate::profile::Profile::new(name.to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some(name.into());
    config.state.profiles = vec![name.into()];
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::usage::seed_login_anchor(
        &pname,
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&creds("live-access", Some("live-refresh"))).expect("ser"),
    )
    .expect("write live");
    let dir = live.parent().expect("parent").to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("ro");
    let adopted = adopt_first_login(&mut config, &pname);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("rw");
    assert!(
        adopted.is_err(),
        "precondition: the relink after the capture fails"
    );
    let stored = crate::profile::load_profile(&pname).expect("load");
    assert_eq!(
        stored.access_token(),
        Some("live-access"),
        "precondition: the store took the adopted login before the relink failed"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &pname,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "the store holds the adopted login, so the old anchor must not survive the failed relink"
    );
}

/// A first-login adoption snapshots the live login off disk (no proven uuid),
/// so a stale anchor left by a prior logged-out login must be removed too —
/// otherwise it would vouch for a login it never proved, and a later adopt of
/// the NEW account's CC rotation would be refused as foreign.
#[test]
fn adopt_first_login_removes_a_stale_identity_anchor() {
    let _home = HomeSandbox::new();
    let name = "adopt-first";
    let profile = crate::profile::Profile::new(name.to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some(name.into());
    config.state.profiles = vec![name.into()];
    crate::profile::save_app_state(&config.state).expect("persist state");
    // A logged-out profile can still carry its old anchor: `clear_profile_credentials`
    // does not remove it, so a first-login adopt onto that shell must not let the
    // stale uuid vouch for the new login.
    crate::usage::seed_login_anchor(
        &crate::profile::ProfileName::from(name),
        Some(&crate::profile::AccountId::from("uuid-a".to_string())),
    );
    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&creds("live-access", Some("live-refresh"))).expect("ser"),
    )
    .expect("write live");

    adopt_first_login(&mut config, &crate::profile::ProfileName::from(name)).expect("adopt");

    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "a first-login adoption proves no uuid, so the stale anchor must go"
    );
}

/// `reconcile_startup`'s non-diverged sink, `snapshot_active_credentials`,
/// used to route a blank (credential-less) active profile's shell-shaped live
/// file through `is_first_login` -> `adopt_first_login`, which deletes the
/// live file to relink it — but a blank profile has no install source, so
/// nothing gets relinked and the live file (with `mcpOAuth`) is simply gone.
/// The 1Hz poll and the divergence prompt both already guard their own adopt
/// call with `live_credentials_are_shell()`; this pins the startup sink to
/// the same behavior via the shared `is_first_login` classification.
#[test]
fn snapshot_skips_shell_on_blank_profile_and_preserves_live_file() {
    let _home = HomeSandbox::new();

    let profile = crate::profile::Profile::new("blank-active".to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some("blank-active".into());
    config.state.profiles = vec!["blank-active".into()];
    crate::profile::save_app_state(&config.state).expect("persist state");

    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    let shell_json = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "",
            "refreshToken": null,
            "expiresAt": 0,
        },
        "mcpOAuth": { "some-server": { "accessToken": "mcp-tok" } },
    })
    .to_string();
    fs::write(&live, &shell_json).expect("write shell");

    snapshot_active_credentials(&mut config).expect("snapshot");

    assert!(
        live.exists(),
        "a logged-out shell must not be adopted as a first login, so the live file survives",
    );
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&live).expect("read live")).expect("parse");
    assert_eq!(
        after["mcpOAuth"]["some-server"]["accessToken"], "mcp-tok",
        "mcpOAuth must survive untouched — the sink never adopts, so it never rewrites the slot",
    );
    assert!(
        config
            .find(&crate::profile::ProfileName::from("blank-active"))
            .expect("profile")
            .credentials
            .is_none(),
        "nothing was adopted into the blank profile",
    );
}

/// Sibling hole to the shell case: a TOCTOU delete of the live file inside the
/// confirm window, or a dangling symlink, makes `read_claude_credentials`
/// return `Ok(None)`. That absence is not a login either — the sink must skip
/// the capture instead of wiping the stored login down to `None`.
#[test]
fn force_snapshot_skips_an_absent_live_file() {
    let _home = HomeSandbox::new();

    let mut profile = crate::profile::Profile::new("absent-active".to_string(), None, None);
    profile.credentials = Some(creds("stored-access", Some("stored-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some("absent-active".into());
    config.state.profiles = vec!["absent-active".into()];
    crate::profile::save_app_state(&config.state).expect("persist state");

    // No live `.credentials.json` written at all: `claude_credentials_path()`
    // does not exist, matching a TOCTOU delete or a dangling symlink.

    force_snapshot_active_credentials(&mut config).expect("force snapshot absent");

    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("absent-active"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read stored");
    assert_eq!(
        stored.access_token(),
        Some("stored-access"),
        "an absent live file must never overwrite the stored access token",
    );
    assert_eq!(
        stored.refresh_token(),
        Some("stored-refresh"),
        "an absent live file must never overwrite the stored refresh token",
    );
}

// ── CLA-SPLIT: long-lived session token beside the usage OAuth pair ───────────

/// Write a `session-token.json` (static long-lived login) into `name`'s
/// profile dir, as the split-credential fill does.
fn fill_session_token_by_hand(name: &str, access: &str) {
    let dir =
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("profile dir");
    fs::create_dir_all(&dir).expect("mkdir profile");
    fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds(access, None)).expect("ser session token"),
    )
    .expect("write session token");
}

/// The install source is `credentials.json` until a session token appears,
/// then the session token — and never the OAuth pair while it exists.
#[test]
fn install_source_prefers_session_token() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("split".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    assert!(!has_session_token(&crate::profile::ProfileName::from(
        "split"
    )));
    assert!(
        install_source_path(&crate::profile::ProfileName::from("split"))
            .expect("source")
            .ends_with("credentials.json")
    );

    fill_session_token_by_hand("split", "oat-access");
    assert!(has_session_token(&crate::profile::ProfileName::from(
        "split"
    )));
    assert!(
        install_source_path(&crate::profile::ProfileName::from("split"))
            .expect("source")
            .ends_with("session-token.json")
    );
}

/// `installed_session_token` answers with exactly the token a switch installs,
/// which is what `clauth which` attributes the live slot by. It has to track
/// `has_session_token`: a mis-filled sidecar (one carrying a refresh token) is
/// never installed, so attributing a profile by it would name an account no
/// session is running as.
#[test]
fn installed_session_token_tracks_what_a_switch_installs() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("split".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    assert_eq!(
        installed_session_token(&crate::profile::ProfileName::from("split")),
        None,
        "no sidecar yet"
    );

    fill_session_token_by_hand("split", "oat-access");
    assert_eq!(
        installed_session_token(&crate::profile::ProfileName::from("split")).as_deref(),
        Some("oat-access")
    );

    // CLA-ROLL: a rolling stamp is refresh-less by construction, exactly like
    // the mint, so it attributes the same way — `clauth which` must keep
    // naming a session when the daemon swaps the mint for a rolling bearer.
    // Re-gating this on a mint-only predicate is what would silently turn
    // every rolling session's statusline to `unknown`.
    stamp_rolling_token(
        &crate::profile::ProfileName::from("split"),
        &OAuthToken {
            access_token: "at-rolling".to_string(),
            refresh_token: Some("rt-chain".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: Some(vec!["user:profile".into(), "user:inference".into()]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("stamp rolling");
    assert_eq!(
        installed_session_token(&crate::profile::ProfileName::from("split")).as_deref(),
        Some("at-rolling"),
        "a rolling stamp attributes like the mint"
    );

    // Mis-fill: a rotating pair in the sidecar leaves the split disengaged, so
    // the install source is the OAuth pair and there is nothing to attribute by.
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
        .expect("profile dir");
    fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("oat-access", Some("rt-misfill"))).expect("ser sidecar"),
    )
    .expect("write sidecar");
    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("split")),
        Some(SessionTokenStatus::NotLongLived)
    );
    assert_eq!(
        installed_session_token(&crate::profile::ProfileName::from("split")),
        None,
        "mis-fill installs nothing"
    );

    // A blank access token is Claude Code's logged-out shell, not a login. It
    // must not become an attribution key, or every profile holding a blanked
    // sidecar would answer to the same empty string.
    fill_session_token_by_hand("split", "");
    assert!(
        has_session_token(&crate::profile::ProfileName::from("split")),
        "a blank mint is still long-lived"
    );
    assert_eq!(
        installed_session_token(&crate::profile::ProfileName::from("split")),
        None,
        "blank is not a token"
    );
}

/// The scheduler's re-login leash watches this fingerprint, and every recovery
/// it prescribes lands as a write to ONE of the three files — so each file
/// must move the fingerprint independently, or the recovery that touches the
/// untracked one waits out the full six-hour leash the watch exists to cut
/// short.
#[test]
fn the_credential_fingerprint_tracks_each_of_the_three_files() {
    let _home = HomeSandbox::new();
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("fp")).expect("dir");
    fs::create_dir_all(&dir).expect("mkdir");
    let f0 = credential_fingerprint(&crate::profile::ProfileName::from("fp"));
    assert_eq!(
        f0,
        [None, None, None],
        "an empty profile has no fingerprint"
    );

    fs::write(dir.join("credentials.json"), b"{\"a\":1}").expect("write");
    let f1 = credential_fingerprint(&crate::profile::ProfileName::from("fp"));
    assert_ne!(
        f1, f0,
        "a re-login (credentials.json) moves the fingerprint"
    );

    fs::write(dir.join("session-token.json"), b"{\"b\":22}").expect("write");
    let f2 = credential_fingerprint(&crate::profile::ProfileName::from("fp"));
    assert_ne!(
        f2, f1,
        "a re-mint (session-token.json) moves the fingerprint"
    );

    fs::write(dir.join("session-token.static.json"), b"{\"c\":333}").expect("write");
    let f3 = credential_fingerprint(&crate::profile::ProfileName::from("fp"));
    assert_ne!(
        f3, f2,
        "a hand-restored backup (session-token.static.json) moves the fingerprint"
    );
}

/// An MCP login sync write changes the store's bytes and leaves its login
/// alone, so it never moves the fingerprint a re-login leash watches; a login
/// written after it still does.
#[test]
fn an_mcp_login_sync_write_leaves_the_credential_fingerprint_alone() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["fp"], None);
    let name = crate::profile::ProfileName::from("fp");
    let before = credential_fingerprint(&name);
    let fresh = with_mcp(serde_json::json!({ "atlassian": mcp("fresh", Some(500)) }));

    let changed = sync_mcp_into_stores(&[store_of("fp")], &[fresh]);

    assert_eq!(changed.len(), 1, "the sync wrote the store: {changed:?}");
    assert_eq!(credential_fingerprint(&name), before);

    let mut relogin = read_value(&store_of("fp"));
    relogin["claudeAiOauth"]["accessToken"] = serde_json::json!("relogin");
    write_value(&store_of("fp"), &relogin);
    assert_ne!(
        credential_fingerprint(&name),
        before,
        "a login write moves the fingerprint"
    );
}

/// Clearing the sidecar is the only exit from the split. It flips the install
/// source back to the OAuth pair, and it is idempotent: the second call reports
/// "nothing to clear" rather than failing, so a repeated `--clear` is harmless.
#[test]
fn clear_session_token_flips_the_install_source_back() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("split".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");
    fill_session_token_by_hand("split", "oat-access");
    assert!(
        install_source_path(&crate::profile::ProfileName::from("split"))
            .expect("source")
            .ends_with("session-token.json")
    );

    assert!(
        clear_session_token(&crate::profile::ProfileName::from("split")).expect("clear"),
        "removed one"
    );
    assert!(!has_session_token(&crate::profile::ProfileName::from(
        "split"
    )));
    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("split")),
        None
    );
    assert!(
        install_source_path(&crate::profile::ProfileName::from("split"))
            .expect("source")
            .ends_with("credentials.json"),
        "install source flips back to the usage pair"
    );
    // The usage OAuth pair is untouched — clearing drops the sidecar only.
    assert_eq!(
        crate::profile::load_profile(&crate::profile::ProfileName::from("split"))
            .expect("reload")
            .credentials
            .and_then(|c| c.access_token().map(str::to_string))
            .as_deref(),
        Some("usage-access")
    );

    assert!(
        !clear_session_token(&crate::profile::ProfileName::from("split")).expect("second clear"),
        "idempotent: nothing left to remove"
    );
}

/// What a clear falls back TO is not the same question as whether it is allowed.
/// The gate passes on EITHER stored credential, so an api-key profile carrying a
/// sidecar clears onto an ABSENT install source: the forcing relink then removes
/// the live slot and, on macOS, signs the Keychain out. Every surface reporting
/// the clear promised "relinked onto its stored OAuth login" in both states until
/// 2026-08-12, so the predicate the copy branches on is pinned here beside the
/// clear itself.
///
/// Tracks the FILE rather than `Profile::credentials`, because the file is what
/// the relink branches on — asserted by removing the store out from under a
/// profile that still claims one in config.
#[test]
fn has_stored_oauth_login_tracks_the_store_the_relink_would_find() {
    let _home = HomeSandbox::new();

    // An api-key profile with a sidecar: clearable, nothing to relink onto.
    let mut api = crate::profile::Profile::new("apionly".to_string(), None, None);
    api.api_key = Some("sk-ant-api-key".to_string());
    crate::profile::save_profile(&api).expect("save api profile");
    fill_session_token_by_hand("apionly", "oat-access");
    assert!(
        !has_stored_oauth_login(&crate::profile::ProfileName::from("apionly")),
        "an api-key profile has no OAuth login for the clear to fall back to"
    );

    // A profile whose OAuth pair IS what the clear falls back to.
    let mut oauth = crate::profile::Profile::new("split".to_string(), None, None);
    oauth.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&oauth).expect("save oauth profile");
    fill_session_token_by_hand("split", "oat-access");
    assert!(has_stored_oauth_login(&crate::profile::ProfileName::from(
        "split"
    )));
    assert!(
        install_source_path(&crate::profile::ProfileName::from("split"))
            .expect("source")
            .ends_with("session-token.json"),
        "the sidecar still outranks it until the clear runs"
    );

    // The file is the authority: dropping the store flips the answer even though
    // the loaded config still carries the credentials.
    std::fs::remove_file(
        crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("remove the store");
    assert!(
        !has_stored_oauth_login(&crate::profile::ProfileName::from("split")),
        "reads the store on disk, which is what the relink resolves"
    );

    // An unknown profile has no directory at all, so it can fall back to nothing.
    assert!(!has_stored_oauth_login(&crate::profile::ProfileName::from(
        "nosuchprofile"
    )));
}

/// A live slot holding the profile's static session token is the designed
/// steady state: LinkedTo (the divergence machinery stays dormant), and a
/// snapshot leaves the clauth-private usage OAuth pair untouched instead of
/// clobbering it with the token just read.
#[test]
fn session_token_live_is_linked_and_snapshot_keeps_usage_oauth() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "split",
        creds("usage-access", Some("usage-refresh")),
        creds("oat-access", None),
    );
    fill_session_token_by_hand("split", "oat-access");

    assert_eq!(
        classify_credentials_link(&crate::profile::ProfileName::from("split")).expect("classify"),
        LinkState::LinkedTo,
        "live slot holding the session token is the steady state, not divergence",
    );

    snapshot_active_credentials(&mut config).expect("snapshot");
    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read stored");
    assert_eq!(
        stored.refresh_token(),
        Some("usage-refresh"),
        "snapshot must never overwrite the usage OAuth pair with the session token",
    );
}

/// A switch to a session-token profile links the LIVE slot to
/// `session-token.json` — the rotating usage pair is never installed, and it
/// survives the switch on disk byte-for-byte.
#[cfg(unix)]
#[test]
fn switch_installs_session_token_not_usage_oauth() {
    let _home = HomeSandbox::new();

    let mut a = crate::profile::Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("at-a", Some("rt-a")));
    crate::profile::save_profile(&a).expect("save a");
    let mut b = crate::profile::Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("usage-access-b", Some("usage-refresh-b")));
    crate::profile::save_profile(&b).expect("save b");
    fill_session_token_by_hand("b", "oat-b");

    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![a, b],
    };
    config.state.profiles = vec!["a".into(), "b".into()];
    config.state.active_profile = Some("a".into());
    crate::profile::save_app_state(&config.state).expect("persist state");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");

    crate::testutil::through_handle(config, |h| {
        crate::actions::switch_profile(h, &crate::profile::ProfileName::from("b"))
            .expect("switch to b");
    });

    let live_target =
        std::fs::read_link(claude_credentials_path().expect("path")).expect("live is a symlink");
    assert!(
        live_target.ends_with("session-token.json"),
        "the live slot must point at b's session token, got {live_target:?}",
    );
    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("b"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read b store");
    assert_eq!(
        stored.refresh_token(),
        Some("usage-refresh-b"),
        "b's usage OAuth pair must survive the switch untouched",
    );
}

// ── CLA-SPLIT-2: the `--setup-token` capture flow's building blocks ───────────

/// The paste validator refuses everything but a clean single-token mint: a
/// broken sidecar signs every session out on first use, so the failure has to
/// happen at the paste, loudly, and without echoing the value.
#[test]
fn validate_setup_token_accepts_a_mint_and_rejects_bad_pastes() {
    let good = format!("sk-ant-oat01-{}", "x".repeat(48));
    assert_eq!(
        validate_setup_token(&format!("  {good}\n")).expect("valid"),
        good,
        "surrounding whitespace trims away"
    );
    assert!(validate_setup_token("").is_err(), "empty paste");
    assert!(validate_setup_token("   \n").is_err(), "blank paste");
    assert!(
        validate_setup_token("api-key-not-a-mint-0123456789012345678901234567890").is_err(),
        "wrong prefix"
    );
    assert!(
        validate_setup_token(&format!("Setup token: {good}")).is_err(),
        "paste with prompt text in front fails the prefix check"
    );
    assert!(
        validate_setup_token("sk-ant-short").is_err(),
        "truncated paste"
    );
    let split_paste = format!("sk-ant-oat01-{} {}", "x".repeat(24), "x".repeat(24));
    assert_eq!(
        validate_setup_token(&split_paste)
            .expect_err("interior whitespace refuses")
            .to_string(),
        "the pasted token contains whitespace, likely a partial or padded paste"
    );
    assert_eq!(
        validate_setup_token(&format!("sk-ant-api03-{}", "z".repeat(48)))
            .expect_err("an API key must be rejected, not installed as the session bearer")
            .to_string(),
        "that looks like an API key (sk-ant-api...), not a `claude setup-token` mint. Installing \
         it as the session bearer signs sessions out on first use. Capture an API key with \
         `clauth login <name> --base-url <url> --api-key <key>` instead"
    );
}

/// The helper emits the api key verbatim to stdout, which CC forwards as an
/// `X-Api-Key`/`Authorization` header. An interior control char would inject or
/// malform that header, so a poisoned key must be refused, not minted.
#[test]
fn validate_api_key_rejects_control_and_whitespace() {
    assert!(
        validate_api_key("sk-ant-api03-abc123").is_ok(),
        "a clean key"
    );
    assert!(
        validate_api_key("sk-ant\r\nX-Evil: 1").is_err(),
        "CRLF injection"
    );
    assert!(validate_api_key("sk-ant\ndaemon").is_err(), "bare newline");
    assert!(validate_api_key("sk ant key").is_err(), "interior space");
    assert!(validate_api_key("sk-ant\tkey").is_err(), "tab");
    assert!(validate_api_key("sk-ant\u{0}key").is_err(), "nul");
}

/// Force-snapshot (the divergence-modal "overwrite" and the CLI reconciled
/// switch both reach it) must never capture the live login into a session-token
/// profile's clauth-private usage OAuth pair. Here the live slot holds a FOREIGN
/// login; the guard at the shared sink leaves the stored usage pair intact.
#[test]
fn force_snapshot_never_clobbers_the_session_token_usage_pair() {
    let _home = HomeSandbox::new();
    let mut config = seed_relogin_scenario(
        "split",
        creds("usage-access", Some("usage-refresh")),
        creds("foreign-access", Some("foreign-refresh")),
    );
    fill_session_token_by_hand("split", "oat-access");

    force_snapshot_active_credentials(&mut config).expect("force snapshot");

    let stored: ClaudeCredentials = crate::profile::read_json_file(
        &crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
            .expect("dir")
            .join("credentials.json"),
    )
    .expect("read stored");
    assert_eq!(
        stored.refresh_token(),
        Some("usage-refresh"),
        "force-snapshot must leave the clauth-private usage OAuth pair untouched",
    );
}

/// The capture writes a sidecar the whole CLA-SPLIT machinery recognises:
/// `has_session_token` flips, the install source re-points, the stamped
/// one-year horizon reads back through `session_token_expiry`, and the file
/// carries credential permissions.
#[test]
fn write_session_token_produces_a_recognised_sidecar() {
    let _home = HomeSandbox::new();
    let profile = crate::profile::Profile::new("cap".to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("cap")),
        None,
        "no sidecar yet"
    );

    let now = 1_700_000_000_000_i64;
    let token = format!("sk-ant-oat01-{}", "y".repeat(48));
    let stamped = write_session_token(&crate::profile::ProfileName::from("cap"), &token, now)
        .expect("write sidecar");
    assert_eq!(stamped, now + SETUP_TOKEN_ASSUMED_LIFETIME_MS);

    assert!(has_session_token(&crate::profile::ProfileName::from("cap")));
    assert!(
        install_source_path(&crate::profile::ProfileName::from("cap"))
            .expect("source")
            .ends_with("session-token.json")
    );
    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("cap")),
        Some(SessionTokenStatus::LongLived(Some(stamped)))
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(
            crate::profile::profile_dir(&crate::profile::ProfileName::from("cap"))
                .expect("dir")
                .join("session-token.json"),
        )
        .expect("meta")
        .permissions()
        .mode();
        assert_eq!(mode & 0o777, 0o600, "sidecar is a credential file");
    }
}

/// A hand-rolled sidecar without `expiresAt` still reports "present, horizon
/// unknown" — never `None` (which would hide the token row entirely).
#[test]
fn session_token_status_distinguishes_missing_from_unstamped() {
    let _home = HomeSandbox::new();
    let profile = crate::profile::Profile::new("hand".to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    fill_session_token_by_hand("hand", "oat-access");
    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("hand")),
        Some(SessionTokenStatus::LongLived(None))
    );
}

// ── #53 review: the split engages only for a genuinely LONG-LIVED token ──────

/// A sidecar mis-filled with a rotating pair (refresh token present) must NOT
/// engage the split: it reads `NotLongLived`, `has_session_token` stays
/// false, and the install source falls back to `credentials.json` exactly as
/// if the sidecar weren't there — installing a dies-in-hours token with no
/// refresher behind it is the failure this detection exists to prevent.
#[test]
fn a_rotating_pair_in_the_sidecar_never_engages_the_split() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("mis".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("mis"))
        .expect("profile dir");
    fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("rotating-access", Some("rotating-refresh")))
            .expect("ser sidecar"),
    )
    .expect("write sidecar");

    assert_eq!(
        session_token_status(&crate::profile::ProfileName::from("mis")),
        Some(SessionTokenStatus::NotLongLived)
    );
    assert!(
        !has_session_token(&crate::profile::ProfileName::from("mis")),
        "the split stays disengaged"
    );
    assert!(
        install_source_path(&crate::profile::ProfileName::from("mis"))
            .expect("source")
            .ends_with("credentials.json"),
        "switches keep installing the rotating pair from credentials.json"
    );
}

/// The macOS steady state, and the reason the exemption is content-based rather
/// than symlink-identity: after a switch, Claude Code rewrites
/// `~/.claude/.credentials.json` as a REGULAR-FILE mirror of the Keychain,
/// clobbering clauth's symlink with identical content. Capturing a `setup-token`
/// sidecar for the ACTIVE profile then flips the install source to
/// `session-token.json`, so classify reads Diverged over that regular file —
/// yet the live OAuth login is fully saved in the profile's `credentials.json`.
/// `live_login_is_stored` must exempt it by CONTENT (a symlink-identity check
/// reads a regular file as unsaved and defers every switch). Runs on every
/// platform — the content path is what makes the fix portable — so a Linux CI
/// exercises the macOS shape the maintainer can't.
#[test]
fn a_regular_file_mirror_of_a_stored_login_is_not_unsaved() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("split".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    // CC's regular-file mirror: same OAuth login as the stored credentials.json,
    // written as a plain file (not our symlink).
    let live = claude_credentials_path().expect("creds path");
    fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    fs::write(
        &live,
        serde_json::to_vec(&creds("usage-access", Some("usage-refresh"))).expect("ser"),
    )
    .expect("write regular-file mirror");

    // The sidecar capture flips the install source; classify reads Diverged over
    // the regular file (it no longer matches what a switch installs).
    fill_session_token_by_hand("split", "oat-access");
    assert!(
        matches!(
            classify_credentials_link(&crate::profile::ProfileName::from("split"))
                .expect("classify"),
            LinkState::Diverged
        ),
        "the mirror no longer matches the flipped install source"
    );
    assert!(
        live_login_is_stored(&crate::profile::ProfileName::from("split")),
        "…but the mirror's login is saved in credentials.json — not unsaved \
         (a symlink-identity check would read this regular file as unsaved)"
    );

    // A genuine CC re-login (a DIFFERENT token) is the state the gates exist for —
    // it matches neither store, so it is protected.
    fs::write(
        &live,
        serde_json::to_vec(&creds("cc-relogin", Some("cc-rt"))).expect("ser"),
    )
    .expect("write regular re-login");
    assert!(
        !live_login_is_stored(&crate::profile::ProfileName::from("split")),
        "a re-login whose token matches no store must stay protected"
    );

    // Absent live slot: nothing to match, nothing saved.
    fs::remove_file(&live).expect("drop file");
    assert!(!live_login_is_stored(&crate::profile::ProfileName::from(
        "split"
    )));
}

/// The symlink half of the same exemption, and the original 2026-07-21 repro:
/// capturing a sidecar for the ACTIVE profile flips the install source while the
/// live slot is still clauth's symlink into `credentials.json`. classify reads
/// Diverged (the link no longer points at what a switch installs), but a
/// clauth-owned symlink's target IS a profile store by construction, so nothing
/// is unsaved — `live_login_is_stored` exempts it both structurally (it's a
/// symlink) and by content (reading through it yields the stored login).
#[cfg(unix)]
#[test]
fn a_clauth_symlink_under_a_flipped_install_source_is_not_unsaved() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("split".to_string(), None, None);
    profile.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    let live = claude_credentials_path().expect("creds path");
    fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    let store = crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
        .expect("dir")
        .join("credentials.json");
    std::os::unix::fs::symlink(&store, &live).expect("symlink live");
    assert!(
        matches!(
            classify_credentials_link(&crate::profile::ProfileName::from("split"))
                .expect("classify"),
            LinkState::LinkedTo
        ),
        "before the capture the link points at the install source"
    );

    fill_session_token_by_hand("split", "oat-access");
    assert!(
        matches!(
            classify_credentials_link(&crate::profile::ProfileName::from("split"))
                .expect("classify"),
            LinkState::Diverged
        ),
        "the stale link no longer points at what a switch installs"
    );
    assert!(
        live_login_is_stored(&crate::profile::ProfileName::from("split")),
        "…but a clauth-owned symlink holds nothing unsaved"
    );

    // A dangling clauth symlink (its store file removed) still has no login to
    // protect — the structural half keeps exempting it, so a switch is never
    // deferred over an empty slot.
    fs::remove_file(&store).expect("drop store file");
    assert!(
        live_login_is_stored(&crate::profile::ProfileName::from("split")),
        "a dangling clauth symlink is a store slot, not an unsaved login"
    );
}

// ---------------------------------------------------------------------------
// mcpOAuth preservation. `~/.claude/.credentials.json` also holds each MCP
// server's OAuth login (`mcpOAuth`), which is independent of the Claude account;
// an account switch must not drop them. Every token below is synthetic.
// ---------------------------------------------------------------------------

/// A synthetic live-credentials body: a Claude login plus one MCP-server login.
fn live_with_mcp(login: &str, mcp_token: &str) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": { "accessToken": login },
        "mcpOAuth": { "linear": { "accessToken": mcp_token } }
    })
}

#[test]
fn carry_copies_mcp_oauth_and_leaves_the_target_login_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live = dir.path().join("live.json");
    let target = dir.path().join("credentials.json");
    fs::write(
        &live,
        serde_json::to_vec(&live_with_mcp("live-login", "mock-linear")).unwrap(),
    )
    .expect("write live");
    // Target store is a fresh browser login: a Claude login, no mcpOAuth.
    fs::write(
        &target,
        serde_json::to_vec(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "target-login" } }),
        )
        .unwrap(),
    )
    .expect("write target");

    carry_live_extra_into(
        &live,
        &target,
        &crate::profile::ProfileName::from("carrytest"),
        true,
    )
    .expect("carry");

    let got: serde_json::Value =
        serde_json::from_slice(&fs::read(&target).expect("read target")).expect("parse");
    assert_eq!(
        got["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "mcpOAuth carried onto the incoming profile"
    );
    assert_eq!(
        got["claudeAiOauth"]["accessToken"], "target-login",
        "the incoming account's own login is never overwritten by the live one"
    );
}

/// With the MCP login sync on, a switch's carry never replaces the incoming
/// account's own login of a server with the live slot's copy of a login the
/// sync's record knows as another one, and still carries a copy of the same
/// login; with the sync off the carry overwrites as it always has.
#[test]
fn a_switch_carry_keeps_the_incoming_accounts_own_login_while_the_sync_is_on() {
    for (sync, live_refresh, expected) in [
        (true, "r-live", "own"),
        (true, "r-own", "live"),
        (false, "r-live", "live"),
    ] {
        let home = HomeSandbox::new();
        seed_mcp_accounts(&["beta"], Some(sync));
        write_value(
            &store_of("beta"),
            &with_mcp(serde_json::json!({
                "atlassian": { "accessToken": "own", "refreshToken": "r-own", "expiresAt": 1 }
            })),
        );
        let live = home.home().join("live.json");
        write_value(
            &live,
            &with_mcp(serde_json::json!({
                "atlassian": { "accessToken": "live", "refreshToken": live_refresh, "expiresAt": 900 }
            })),
        );
        if sync {
            // A pass has seen both logins, as the daemon does every 15 s.
            sync_mcp_pass(
                &[],
                &read_mcp_sources(&[store_of("beta"), live.clone()]),
                false,
            );
        }

        carry_live_extra_best_effort(
            &live,
            &store_of("beta"),
            &crate::profile::ProfileName::from("beta"),
            true,
        );

        assert_eq!(
            read_value(&store_of("beta"))["mcpOAuth"]["atlassian"]["accessToken"],
            expected,
            "sync {sync}, live refresh {live_refresh}"
        );
    }
}

/// With the MCP login sync on, a switch never carries a login signed out of:
/// the live slot (a store a running session still links, so the sync left
/// its copy) holds a copy of a login another store signed out of, and the
/// incoming account's store, file or Keychain item, ends up without it while
/// the other server still travels.
#[test]
fn a_switch_carry_never_carries_a_signed_out_login() {
    let home = HomeSandbox::new();
    seed_mcp_accounts(&["alpha", "beta", "gamma"], Some(true));
    // gamma keeps no store: the carry parks what it would have carried.
    fs::remove_file(store_of("gamma")).expect("drop gamma's store");
    let srv = serde_json::json!({ "accessToken": "l", "refreshToken": "rl", "expiresAt": 9 });
    let keep = serde_json::json!({ "accessToken": "k", "refreshToken": "rk", "expiresAt": 9 });
    let live = home.home().join("live.json");
    write_value(
        &live,
        &with_mcp(serde_json::json!({ "srv": srv, "keep": keep })),
    );
    write_value(
        &store_of("alpha"),
        &with_mcp(serde_json::json!({ "srv": srv })),
    );
    write_value(&store_of("beta"), &with_mcp(serde_json::json!({})));
    let observe = || {
        sync_mcp_pass(
            &[],
            &read_mcp_sources(&[store_of("alpha"), live.clone()]),
            false,
        )
    };
    observe();
    write_value(&store_of("alpha"), &with_mcp(serde_json::json!({})));
    observe();

    carry_live_extra_best_effort(
        &live,
        &store_of("beta"),
        &crate::profile::ProfileName::from("beta"),
        true,
    );
    let mut item = with_mcp(serde_json::json!({ "srv": srv, "keep": keep }));
    keep_own_mcp_logins(&mut item, &with_mcp(serde_json::json!({})), None, None);
    carry_live_extra_best_effort(
        &live,
        &store_of("gamma"),
        &crate::profile::ProfileName::from("gamma"),
        true,
    );
    let parked = store_of("gamma").with_file_name(crate::profile_cache::MCP_LOGINS_FILE);

    for (side, value) in [
        ("store", read_value(&store_of("beta"))),
        ("item", item),
        ("parked logins", read_value(&parked)),
    ] {
        assert_eq!(
            value["mcpOAuth"],
            serde_json::json!({ "keep": keep }),
            "the {side} takes the other server and not the signed-out one"
        );
    }
}

/// With the MCP login sync on, no save of another file's MCP logins into an
/// account's store carries a login signed out of back: the relink's fresher
/// merge, the per-account sync of a live file, the macOS item's sync into its
/// store, the cleared token's hand-over, a parked block's restore and a first
/// mint's sidecar built from the account's `credentials.json` each leave it
/// out and still bring the other server.
#[test]
fn no_merge_into_a_store_carries_a_signed_out_login() {
    let home = HomeSandbox::new();
    let names = [
        "alpha", "fresher", "live", "item", "sidecar", "parked", "mint",
    ];
    seed_mcp_accounts(&names, Some(true));
    let srv = serde_json::json!({ "accessToken": "l", "refreshToken": "rl", "expiresAt": 9 });
    let keep = serde_json::json!({ "accessToken": "k", "refreshToken": "rk", "expiresAt": 9 });
    let both = with_mcp(serde_json::json!({ "srv": srv, "keep": keep }));
    let live = home.home().join("live.json");
    write_value(&live, &both);
    write_value(
        &store_of("alpha"),
        &with_mcp(serde_json::json!({ "srv": srv })),
    );
    let observe = || {
        sync_mcp_pass(
            &[],
            &read_mcp_sources(&[store_of("alpha"), live.clone()]),
            false,
        )
    };
    observe();
    write_value(&store_of("alpha"), &with_mcp(serde_json::json!({})));
    observe();
    let sidecar = store_of("sidecar").with_file_name("session-token.json");
    write_value(&sidecar, &both);
    let parked = store_of("parked").with_file_name(crate::profile_cache::MCP_LOGINS_FILE);
    write_value(
        &parked,
        &serde_json::json!({ "mcpOAuth": { "srv": srv, "keep": keep } }),
    );

    carry_live_extra_fresher_best_effort(&live, &store_of("fresher"), true);
    sync_live_extra_best_effort(&live, &store_of("live"));
    sync_item_into_its_store(&both, Some(&store_of("item")));
    hand_sidecar_keys_to_store(&sidecar);
    restore_parked_mcp_logins(
        &crate::profile::ProfileName::from("parked"),
        &store_of("parked"),
    );

    write_value(&store_of("mint"), &both);
    let minted: serde_json::Value = serde_json::from_slice(&keep_non_login_in_sidecar(
        br#"{ "claudeAiOauth": { "accessToken": "minted" } }"#,
        &store_of("mint").with_file_name("session-token.json"),
    ))
    .expect("the minted sidecar");

    for (name, value) in ["fresher", "live", "item", "sidecar", "parked"]
        .into_iter()
        .map(|name| (name, read_value(&store_of(name))))
        .chain([("mint", minted)])
    {
        let mcp = &value["mcpOAuth"];
        assert!(
            mcp["srv"].is_null(),
            "{name}: the signed-out login stays out"
        );
        assert_eq!(mcp["keep"], keep, "{name}: the other server comes across");
    }
}

/// The accepted ceiling, pinned end-to-end rather than at the helper: the carry
/// can add and overwrite, never delete, so a block the live file lacks survives
/// onto the live slot when that store becomes live. Pruning instead would wipe
/// real logins the first time a freshly-logged-in account went live. Anyone who
/// adds pruning fails here and has to go read why it is deliberate.
#[cfg(unix)]
#[test]
fn a_block_the_live_file_lacks_survives_onto_the_live_slot() {
    let _home = HomeSandbox::new();
    let mut a = crate::profile::Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("login-a", Some("refresh-a")));
    crate::profile::save_profile(&a).expect("save a");
    let mut b = crate::profile::Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("login-b", Some("refresh-b")));
    crate::profile::save_profile(&b).expect("save b");

    // B's store already holds an MCP login from an earlier era; the live file
    // (A, freshly logged in through the browser) carries none.
    let b_store = crate::profile::profile_dir(&crate::profile::ProfileName::from("b"))
        .expect("dir")
        .join("credentials.json");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&fs::read(&b_store).expect("read b")).expect("parse");
    stored["mcpOAuth"] = serde_json::json!({ "sentry": { "accessToken": "mock-sentry" } });
    fs::write(&b_store, serde_json::to_vec(&stored).unwrap()).expect("seed b");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");

    force_link_profile_credentials(&crate::profile::ProfileName::from("b")).expect("link b");

    let live_path = claude_credentials_path().expect("creds path");
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&live_path).expect("read after")).expect("parse");
    assert_eq!(
        after["mcpOAuth"]["sentry"]["accessToken"], "mock-sentry",
        "a login-only live file must not prune the incoming store's own blocks"
    );
}

/// With `preserve_non_login_keys` off the static-token sidecar is built by
/// [`write_session_token`] from the mint alone, so anything carried into it is
/// dropped at the next re-mint. Driven through the production writer on
/// purpose: the sidecar DOES carry a `claudeAiOauth` block, so a content-shaped
/// guard reads it as an OAuth store and writes MCP secrets into it.
#[test]
fn carry_skips_the_static_token_sidecar() {
    let _home = HomeSandbox::new();
    let mut split = crate::profile::Profile::new("split".to_string(), None, None);
    split.credentials = Some(creds("usage-access", Some("usage-refresh")));
    crate::profile::save_profile(&split).expect("save split");
    let target = crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
        .expect("dir")
        .join("session-token.json");
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("split"),
        &format!("sk-ant-{}", "m".repeat(40)),
        0,
    )
    .expect("mint");
    let before = fs::read(&target).expect("read sidecar");

    let live = crate::profile::profile_dir(&crate::profile::ProfileName::from("split"))
        .expect("dir")
        .join("live.json");
    fs::write(
        &live,
        serde_json::to_vec(&live_with_mcp("live-login", "mock-linear")).unwrap(),
    )
    .expect("write live");

    carry_live_extra_into(
        &live,
        &target,
        &crate::profile::ProfileName::from("carrytest"),
        false,
    )
    .expect("carry");

    assert_eq!(
        fs::read(&target).expect("read sidecar"),
        before,
        "the sidecar is rebuilt from the mint on every re-mint, so nothing may be carried into it"
    );
}

/// The carry is an allowlist: only `mcpOAuth` moves. Any other non-login key
/// Claude Code parks in that store stays with the account that minted it.
#[test]
fn carry_moves_only_the_allowlisted_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live = dir.path().join("live.json");
    let target = dir.path().join("credentials.json");
    fs::write(
        &live,
        serde_json::to_vec(&serde_json::json!({
            "claudeAiOauth": { "accessToken": "live-login" },
            "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
            "trustedDeviceToken": "mock-device-token"
        }))
        .unwrap(),
    )
    .expect("write live");
    fs::write(
        &target,
        serde_json::to_vec(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "target-login" } }),
        )
        .unwrap(),
    )
    .expect("write target");

    carry_live_extra_into(
        &live,
        &target,
        &crate::profile::ProfileName::from("carrytest"),
        true,
    )
    .expect("carry");

    let got: serde_json::Value =
        serde_json::from_slice(&fs::read(&target).expect("read target")).expect("parse");
    assert_eq!(
        got["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the allowlisted key is carried"
    );
    assert!(
        got.get("trustedDeviceToken").is_none(),
        "an unrecognised key must not cross accounts on a switch"
    );
}

/// The carry's value-level core reports whether it changed anything, and the
/// file path spends a write only when it did. A key the target already holds at
/// the same value is not a change, so an unchanged store is left alone.
#[test]
fn carrying_a_key_the_target_already_holds_reports_no_change() {
    let live = serde_json::json!({ "mcpOAuth": { "linear": { "accessToken": "same" } } });
    let mut target = serde_json::json!({
        "claudeAiOauth": { "accessToken": "target-login" },
        "mcpOAuth": { "linear": { "accessToken": "same" } }
    });

    let changed = carry_live_extra_over(
        target.as_object_mut().expect("target object"),
        live.as_object().expect("live object"),
    );

    assert!(!changed, "an identical block is not a change to write back");
    assert_eq!(
        target["mcpOAuth"]["linear"]["accessToken"], "same",
        "and the block is still there"
    );
}

/// With `preserve_non_login_keys` off, a sign-out drops exactly what belongs to
/// one Claude account and keeps what belongs to none, which is the line Claude
/// Code's own logout draws. Every key is asserted by name: dropping one from
/// the list would otherwise leave the outgoing account's block serving the next.
#[test]
fn a_sign_out_drops_the_account_keys_and_keeps_the_mcp_logins() {
    let mut blob = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "organizationUuid": "org-1",
        "trustedDeviceToken": "device-1",
        "enterpriseGateway": { "url": "https://gw.example" },
        "designOauth": { "accessToken": "design-1" },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
    });

    assert_eq!(
        strip_account_credentials(&mut blob, false),
        SignOut::Write,
        "an item still holding MCP logins is written back stripped"
    );

    for key in [
        "claudeAiOauth",
        "organizationUuid",
        "trustedDeviceToken",
        "enterpriseGateway",
        "designOauth",
    ] {
        assert!(
            blob.get(key).is_none(),
            "'{key}' is account-scoped and must not survive a sign-out"
        );
    }
    assert_eq!(
        blob["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "MCP-server logins belong to no account and stay"
    );
}

/// An item holding nothing but the login has nothing left to keep, and the
/// caller deletes it rather than leaving an empty husk where a clean absence was.
#[test]
fn a_sign_out_over_a_login_only_item_leaves_nothing_to_keep() {
    let mut login_only = serde_json::json!({ "claudeAiOauth": { "accessToken": "outgoing" } });
    assert_eq!(
        strip_account_credentials(&mut login_only, false),
        SignOut::Delete
    );
    let mut login_only = serde_json::json!({ "claudeAiOauth": { "accessToken": "outgoing" } });
    assert_eq!(
        strip_account_credentials(&mut login_only, true),
        SignOut::Delete,
        "preservation keeps no login, so a login-only item still goes"
    );

    let mut not_an_object = serde_json::json!("torn");
    assert_eq!(
        strip_account_credentials(&mut not_an_object, true),
        SignOut::Delete,
        "an item that is not an object carries nothing worth preserving"
    );
}

/// A store already carrying no account-scoped key is already signed out, and
/// says so instead of asking for a rewrite of identical bytes. The daemon and
/// the TUI relink the active profile on a tick, so on macOS the difference is a
/// `security` subprocess per tick against none.
#[test]
fn a_store_with_no_account_keys_is_already_signed_out() {
    let mut mcp_only =
        serde_json::json!({ "mcpOAuth": { "linear": { "accessToken": "mock-linear" } } });

    assert_eq!(
        strip_account_credentials(&mut mcp_only, false),
        SignOut::Nothing
    );
    assert_eq!(
        mcp_only["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "and it is left exactly as it was"
    );
}

/// The refreshless swap hand-off: an item holding a login and MCP logins puts
/// the MCP logins into the incoming store, beside the store's own login, and
/// the item is deleted. A strip-and-rewrite would leave an item holding only
/// `mcpOAuth`, which Claude Code reads before the file as "Not logged in".
#[test]
fn a_hand_off_moves_the_mcp_logins_into_the_store_and_deletes_the_item() {
    let item = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "organizationUuid": "org-1",
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
    });
    let mut store = serde_json::json!({
        "claudeAiOauth": { "accessToken": "incoming-bearer" }
    });

    let carried = carried_keys_of(&item).expect("the item carries its MCP logins");
    assert_eq!(
        carried.keys().map(String::as_str).collect::<Vec<_>>(),
        ["mcpOAuth"],
        "only the carried keys leave the item, never its login or identity"
    );
    assert!(merge_carried_into_store(&mut store, &carried).expect("merge"));
    assert_eq!(
        store["claudeAiOauth"]["accessToken"], "incoming-bearer",
        "the store keeps its own login"
    );
    assert_eq!(store["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert!(store.get("organizationUuid").is_none());
    assert_eq!(hand_off_after_carry(true), HandOff::Delete);
}

/// An item holding only the login carries nothing: the store is left as it is
/// and the item still goes.
#[test]
fn a_hand_off_over_a_login_only_item_leaves_the_store_unchanged() {
    let item = serde_json::json!({ "claudeAiOauth": { "accessToken": "outgoing-login" } });
    assert!(carried_keys_of(&item).is_none());
    // Nothing to carry reads as a landed carry: the item is deleted.
    assert_eq!(hand_off_after_carry(true), HandOff::Delete);

    let mut store = serde_json::json!({
        "claudeAiOauth": { "accessToken": "incoming-bearer" },
        "mcpOAuth": { "github": { "accessToken": "store-github" } }
    });
    let before = store.clone();
    assert!(
        !merge_carried_into_store(&mut store, &serde_json::Map::new()).expect("merge"),
        "an empty carry changes nothing"
    );
    assert_eq!(store, before);
}

/// With no expiry on either copy the item's MCP entry wins over the store's for
/// the same server, and a server only the store holds keeps its login: the
/// merge adds, never deletes.
#[test]
fn a_hand_off_takes_the_items_mcp_entry_and_keeps_the_stores_others() {
    let item = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "mcpOAuth": { "linear": { "accessToken": "newer-linear" } }
    });
    let mut store = serde_json::json!({
        "claudeAiOauth": { "accessToken": "incoming-bearer" },
        "mcpOAuth": {
            "linear": { "accessToken": "older-linear" },
            "github": { "accessToken": "store-github" }
        }
    });

    let carried = carried_keys_of(&item).expect("carried");
    assert!(merge_carried_into_store(&mut store, &carried).expect("merge"));
    assert_eq!(store["mcpOAuth"]["linear"]["accessToken"], "newer-linear");
    assert_eq!(
        store["mcpOAuth"]["github"]["accessToken"], "store-github",
        "a server only the store holds stays"
    );
    assert!(
        !merge_carried_into_store(&mut store, &carried).expect("merge"),
        "a second hand-off of the same item writes nothing"
    );
}

/// For a server both sides hold, the copy that expires later stays: the store
/// is shared by every session on its member, so another session's fresher
/// refresh must not be rewound by this item's older copy.
#[test]
fn a_hand_off_keeps_the_later_expiring_mcp_login() {
    let entry = |token: &str, expires: Option<i64>| match expires {
        Some(at) => serde_json::json!({ "accessToken": token, "expiresAt": at }),
        None => serde_json::json!({ "accessToken": token }),
    };
    let merge = |stored: serde_json::Value, item: serde_json::Value| {
        let mut store = serde_json::json!({
            "claudeAiOauth": { "accessToken": "incoming-bearer" },
            "mcpOAuth": { "srv": stored, "storeOnly": entry("store-only", Some(5)) }
        });
        let carried = carried_keys_of(&serde_json::json!({
            "mcpOAuth": { "srv": item, "itemOnly": entry("item-only", None) }
        }))
        .expect("carried");
        merge_carried_into_store(&mut store, &carried).expect("merge");
        assert_eq!(store["mcpOAuth"]["storeOnly"]["accessToken"], "store-only");
        assert_eq!(store["mcpOAuth"]["itemOnly"]["accessToken"], "item-only");
        store["mcpOAuth"]["srv"]["accessToken"].clone()
    };

    assert_eq!(
        merge(entry("store", Some(200)), entry("item", Some(100))),
        "store"
    );
    assert_eq!(
        merge(entry("store", Some(100)), entry("item", Some(200))),
        "item"
    );
    assert_eq!(
        merge(entry("store", Some(100)), entry("item", None)),
        "store"
    );
    assert_eq!(
        merge(entry("store", None), entry("item", Some(100))),
        "item"
    );
    assert_eq!(
        merge(entry("store", Some(100)), entry("item", Some(100))),
        "item"
    );
    assert_eq!(merge(entry("store", None), entry("item", None)), "item");
    assert_eq!(
        merge(serde_json::json!("torn"), entry("item", None)),
        "item",
        "a non-object entry has no expiry"
    );
}

/// The hand-off picks the copy to keep the way every switch carry does
/// (`copy_non_login_keys`): a signed-out entry, which carries no token field,
/// never replaces a store's working login, even one without an expiry.
#[test]
fn a_hand_off_never_carries_a_signed_out_entry_over_a_login() {
    let mut store = serde_json::json!({
        "claudeAiOauth": { "accessToken": "incoming-bearer" },
        "mcpOAuth": { "srv": { "accessToken": "working" } }
    });
    let carried = carried_keys_of(&serde_json::json!({
        "mcpOAuth": { "srv": { "serverName": "srv", "serverUrl": "https://mcp.example" } }
    }))
    .expect("carried");
    assert!(!merge_carried_into_store(&mut store, &carried).expect("merge"));
    assert_eq!(store["mcpOAuth"]["srv"]["accessToken"], "working");
}

/// Garbage on either side is handled without a panic: an item that is not an
/// object carries nothing, and a store that is not an object refuses the merge,
/// which the caller turns into quarantine-then-delete.
#[test]
fn a_hand_off_over_garbage_is_safe() {
    for item in [
        serde_json::json!("torn"),
        serde_json::json!(null),
        serde_json::json!([1, 2]),
        serde_json::json!({}),
    ] {
        assert!(carried_keys_of(&item).is_none(), "{item} carries nothing");
    }

    let carried = carried_keys_of(&serde_json::json!({
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
    }))
    .expect("carried");
    let mut not_a_store = serde_json::json!("torn");
    assert!(merge_carried_into_store(&mut not_a_store, &carried).is_err());
    assert_eq!(not_a_store, serde_json::json!("torn"), "left as it was");

    // A non-object `mcpOAuth` on either side replaces the store's whole.
    let mut store = serde_json::json!({ "mcpOAuth": "torn" });
    assert!(merge_carried_into_store(&mut store, &carried).expect("merge"));
    assert_eq!(store["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
}

// ── MCP login sync: one set of MCP logins for every account ──────────────────

fn mcp(token: &str, expires: Option<i64>) -> serde_json::Value {
    match expires {
        Some(at) => {
            serde_json::json!({ "accessToken": token, "refreshToken": "r", "expiresAt": at })
        }
        None => serde_json::json!({ "accessToken": token }),
    }
}

/// A signed-out entry: the server's names, neither token.
fn mcp_cleared() -> serde_json::Value {
    serde_json::json!({ "serverName": "srv", "serverUrl": "https://mcp.example" })
}

fn with_mcp(entries: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "claudeAiOauth": { "accessToken": "login" }, "mcpOAuth": entries })
}

#[test]
fn mcp_sync_the_later_expiry_wins() {
    let a = with_mcp(serde_json::json!({ "srv": mcp("old", Some(100)) }));
    let b = with_mcp(serde_json::json!({ "srv": mcp("new", Some(200)) }));
    assert_eq!(mcp_sync_winners([&a, &b])["srv"]["accessToken"], "new");
    assert_eq!(mcp_sync_winners([&b, &a])["srv"]["accessToken"], "new");
}

#[test]
fn mcp_sync_a_cleared_entry_never_wins_and_never_overwrites() {
    let usable = with_mcp(serde_json::json!({ "srv": mcp("live", Some(100)) }));
    let cleared = with_mcp(serde_json::json!({ "srv": mcp_cleared() }));
    let winners = mcp_sync_winners([&cleared, &usable]);
    assert_eq!(winners["srv"]["accessToken"], "live");

    let only_cleared = mcp_sync_winners([&cleared]);
    assert!(only_cleared.is_empty(), "nothing usable, nothing to write");

    // A cleared copy never replaces a usable one, in any carry...
    assert_eq!(
        fresher_copy(&mcp("live", Some(1)), &mcp_cleared())["accessToken"],
        "live"
    );
    // ...and a usable one heals a cleared target.
    let mut target = cleared.clone();
    assert_eq!(mcp_sync_apply(&mut target, &winners), vec!["srv"]);
    assert_eq!(target["mcpOAuth"]["srv"]["accessToken"], "live");
    // Empty token strings are no token.
    assert!(!token_entry_usable(
        &serde_json::json!({ "accessToken": "", "refreshToken": "" })
    ));
    assert!(token_entry_usable(
        &serde_json::json!({ "refreshToken": "r" })
    ));
}

/// A signed-out entry with token fields left empty and a LATER expiry than a
/// working copy still never replaces it, whichever side holds which: the
/// usable-first rule decides before the expiries do, in every carry.
#[test]
fn fresher_copy_keeps_a_working_entry_over_a_later_signed_out_one() {
    let signed_out = serde_json::json!({ "accessToken": "", "refreshToken": "", "expiresAt": 900 });
    let working = mcp("live", Some(100));
    assert_eq!(fresher_copy(&working, &signed_out), working);
    assert_eq!(fresher_copy(&signed_out, &working), working);
}

#[test]
fn mcp_sync_an_expiry_beats_none_and_none_never_replaces_one() {
    let with = mcp("with", Some(100));
    let without = mcp("without", None);
    assert_eq!(fresher_copy(&without, &with), with);
    assert_eq!(fresher_copy(&with, &without), with);
    let a = with_mcp(serde_json::json!({ "srv": without.clone() }));
    let b = with_mcp(serde_json::json!({ "srv": with.clone() }));
    assert_eq!(mcp_sync_winners([&a, &b])["srv"]["accessToken"], "with");
    assert_eq!(mcp_sync_winners([&b, &a])["srv"]["accessToken"], "with");
}

#[test]
fn mcp_sync_a_tie_converges_on_one_copy_then_stays() {
    // `fresher_copy` keeps the source's copy on a tie, as every switch carry
    // does: every target converges on the later source's copy once, and a
    // second pass changes nothing.
    let a = with_mcp(serde_json::json!({ "srv": mcp("a", Some(100)) }));
    let b = with_mcp(serde_json::json!({ "srv": mcp("b", Some(100)) }));
    let winners = mcp_sync_winners([&a, &b]);
    assert_eq!(winners["srv"]["accessToken"], "b");
    let mut copy = a.clone();
    assert_eq!(mcp_sync_apply(&mut copy, &winners), vec!["srv"]);
    assert!(mcp_sync_apply(&mut copy, &winners).is_empty());
    let mut copy = b.clone();
    assert!(mcp_sync_apply(&mut copy, &winners).is_empty(), "no churn");
}

#[test]
fn mcp_sync_a_server_one_source_holds_reaches_every_target() {
    let a = with_mcp(serde_json::json!({ "atlassian": mcp("fresh", Some(100)) }));
    let b = serde_json::json!({ "claudeAiOauth": { "accessToken": "other" } });
    let winners = mcp_sync_winners([&a, &b]);
    let mut target = b.clone();
    assert_eq!(mcp_sync_apply(&mut target, &winners), vec!["atlassian"]);
    assert_eq!(target["mcpOAuth"]["atlassian"]["accessToken"], "fresh");
}

#[test]
fn mcp_sync_ignores_non_object_entries_and_sources() {
    let garbage = [
        serde_json::json!("torn"),
        serde_json::json!(null),
        serde_json::json!({ "mcpOAuth": "torn" }),
        serde_json::json!({ "mcpOAuth": { "srv": "torn", "n": 5, "a": [1] } }),
    ];
    assert!(mcp_sync_winners(garbage.iter()).is_empty());
    let good = with_mcp(serde_json::json!({ "srv": mcp("ok", Some(1)) }));
    let winners = mcp_sync_winners(garbage.iter().chain([&good]));
    assert_eq!(winners["srv"]["accessToken"], "ok");
    // A target that is not an object, or whose mcpOAuth is not one, is left.
    for mut target in [
        serde_json::json!("torn"),
        serde_json::json!({ "mcpOAuth": 5 }),
    ] {
        let before = target.clone();
        assert!(mcp_sync_apply(&mut target, &winners).is_empty());
        assert_eq!(target, before);
    }
    // A non-object entry in the target is replaced by a usable winner.
    let mut target = with_mcp(serde_json::json!({ "srv": "torn" }));
    assert_eq!(mcp_sync_apply(&mut target, &winners), vec!["srv"]);
}

#[test]
fn mcp_sync_an_up_to_date_target_is_not_written_and_other_keys_survive() {
    let target = serde_json::json!({
        "claudeAiOauth": { "accessToken": "login", "refreshToken": "lr", "expiresAt": 9 },
        "designOauth": { "accessToken": "design" },
        "mcpOAuth": { "srv": mcp("same", Some(100)), "keep": mcp("keep", Some(1)) }
    });
    let source = with_mcp(serde_json::json!({ "srv": mcp("same", Some(100)) }));
    let winners = mcp_sync_winners([&source]);
    let mut copy = target.clone();
    assert!(mcp_sync_apply(&mut copy, &winners).is_empty());
    assert_eq!(copy, target);

    let fresher = with_mcp(serde_json::json!({ "srv": mcp("newer", Some(200)) }));
    let winners = mcp_sync_winners([&fresher]);
    let mut copy = target.clone();
    assert_eq!(mcp_sync_apply(&mut copy, &winners), vec!["srv"]);
    assert_eq!(copy["mcpOAuth"]["srv"]["accessToken"], "newer");
    assert_eq!(copy["mcpOAuth"]["keep"], target["mcpOAuth"]["keep"]);
    assert_eq!(copy["claudeAiOauth"], target["claudeAiOauth"]);
    assert_eq!(copy["designOauth"], target["designOauth"]);
}

#[test]
fn mcp_sync_line_names_servers_and_targets_only() {
    assert!(mcp_sync_line("clauth", "x", &[]).is_none());
    let line = mcp_sync_line(
        "clauth",
        "the daemon's sync",
        &[
            (
                std::path::PathBuf::from("/s/credentials.json"),
                vec!["atlassian".into()],
            ),
            (
                std::path::PathBuf::from("/t/credentials.json"),
                vec!["sentry".into(), "atlassian".into()],
            ),
        ],
    )
    .expect("a line");
    assert_eq!(
        line,
        "clauth: synced MCP server logins (atlassian, sentry) after the daemon's sync into \
         /s/credentials.json, /t/credentials.json"
    );
}

/// Seed OAuth accounts with a `credentials.json` each holding `entries`.
fn seed_mcp_accounts(names: &[&str], sync: Option<bool>) {
    let state = crate::profile::AppState {
        profiles: names.iter().map(|n| (*n).into()).collect(),
        sync_mcp_logins: sync.unwrap_or(true),
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");
    for name in names {
        crate::profile::save_profile(&crate::profile::Profile::new(name.to_string(), None, None))
            .expect("save profile");
        let stale = with_mcp(serde_json::json!({ "atlassian": mcp("stale", Some(1)) }));
        write_value(&store_of(name), &stale);
    }
}

fn carried_fresh() -> serde_json::Map<String, serde_json::Value> {
    carried_keys_of(&with_mcp(
        serde_json::json!({ "atlassian": mcp("fresh", Some(500)) }),
    ))
    .expect("carried")
}

#[test]
fn mcp_hand_off_fans_out_to_every_store_and_skips_garbage() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support", "ops"], None);
    let sidecar = sidecar_of("support");
    write_value(&sidecar, &with_mcp(serde_json::json!({})));
    fs::write(store_of("ops"), "{ torn").expect("garbage store");

    fan_out_carried_mcp_logins(&carried_fresh());

    for path in [store_of("mithra"), store_of("support"), sidecar] {
        let value = read_value(&path);
        assert_eq!(
            value["mcpOAuth"]["atlassian"]["accessToken"],
            "fresh",
            "{} gets the fresh login",
            path.display()
        );
        assert_eq!(value["claudeAiOauth"]["accessToken"], "login");
    }
    assert_eq!(
        fs::read_to_string(store_of("ops")).expect("read"),
        "{ torn",
        "a garbage store is left alone"
    );
}

/// A store holding a fresher copy than the handed-off item keeps it: the
/// fan-out never rewinds a login whose refresh token a peer session may
/// already have rotated. The stores are sources of the fan-out too, so a
/// staler store takes the freshest copy of that login any of them holds.
#[test]
fn mcp_hand_off_never_rewinds_a_store_holding_a_fresher_copy() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "ops"], None);
    write_value(
        &store_of("ops"),
        &with_mcp(serde_json::json!({ "atlassian": mcp("newer", Some(900)) })),
    );

    fan_out_carried_mcp_logins(&carried_fresh());

    assert_eq!(
        read_value(&store_of("ops"))["mcpOAuth"]["atlassian"]["accessToken"],
        "newer"
    );
    assert_eq!(
        read_value(&store_of("mithra"))["mcpOAuth"]["atlassian"]["accessToken"],
        "newer",
        "a staler store takes the freshest copy, never the item's older one"
    );
}

/// The hand-off's fan-out leaves the store a running session reads through its
/// link (here the global link, while a plain `claude` session runs) byte for
/// byte, and still writes every other store.
#[cfg(unix)]
#[test]
fn mcp_hand_off_leaves_a_store_a_running_session_links_alone() {
    let home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support"], None);
    let linked_bytes = fs::read(store_of("mithra")).expect("read");
    let global = claude_credentials_path().expect("global path");
    fs::create_dir_all(global.parent().expect("parent")).expect("claude dir");
    std::os::unix::fs::symlink(store_of("mithra"), &global).expect("global link");
    let pid = std::process::id();
    let sessions = home.home().join(".claude/sessions");
    fs::create_dir_all(&sessions).expect("sessions dir");
    let start = crate::daemon::gateway::process_start_time(pid).unwrap_or_default();
    fs::write(
        sessions.join(format!("{pid}.json")),
        serde_json::json!({ "sessionId": "plain-session", "pid": pid, "procStart": start })
            .to_string(),
    )
    .expect("session record");

    fan_out_carried_mcp_logins(&carried_fresh());

    assert_eq!(
        fs::read(store_of("mithra")).expect("read"),
        linked_bytes,
        "the linked store is left byte for byte"
    );
    assert_eq!(
        read_value(&store_of("support"))["mcpOAuth"]["atlassian"]["accessToken"],
        "fresh"
    );
}

/// With `preserve_non_login_keys` off the sync leaves both token files out,
/// read and written alike, and still brings `credentials.json` up to date.
#[test]
fn mcp_sync_skips_the_token_files_while_non_login_keys_are_not_preserved() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support"], None);
    let state = crate::profile::AppState {
        preserve_non_login_keys: false,
        ..crate::profile::load_app_state().expect("state")
    };
    crate::profile::save_app_state(&state).expect("save state");
    let rolling = sidecar_of("support");
    let backup = rolling.with_file_name("session-token.static.json");
    // A stale copy the fan-out would refresh, and a server only the token
    // files hold, which must not count as a source either.
    let token_file = with_mcp(serde_json::json!({
        "atlassian": mcp("stale", Some(1)),
        "linear": mcp("token-file", Some(900)),
    }));
    for path in [&rolling, &backup] {
        write_value(path, &token_file);
    }
    let token_bytes = fs::read(&rolling).expect("read");

    fan_out_carried_mcp_logins(&carried_fresh());

    for name in ["mithra", "support"] {
        assert_eq!(
            read_value(&store_of(name))["mcpOAuth"]["atlassian"]["accessToken"],
            "fresh",
            "{name}'s credentials.json still syncs"
        );
    }
    let paths = mcp_carrier_store_paths();
    assert_eq!(paths, vec![store_of("mithra"), store_of("support")]);
    assert!(
        sync_mcp_into_stores(&paths, &[]).is_empty(),
        "a token file's login is no source"
    );
    assert!(read_value(&store_of("mithra"))["mcpOAuth"]["linear"].is_null());
    for path in [&rolling, &backup] {
        assert_eq!(
            fs::read(path).expect("read"),
            token_bytes,
            "{} is left as it was",
            path.display()
        );
    }
}

#[test]
fn mcp_sync_off_leaves_every_store_alone() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support"], Some(false));
    assert!(!sync_mcp_logins());
    fan_out_carried_mcp_logins(&carried_fresh());
    for name in ["mithra", "support"] {
        assert_eq!(
            read_value(&store_of(name))["mcpOAuth"]["atlassian"]["accessToken"],
            "stale"
        );
    }
}

#[test]
fn mcp_store_sync_converges_on_the_freshest_store() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support", "apikey"], None);
    write_value(
        &store_of("support"),
        &with_mcp(serde_json::json!({ "atlassian": mcp("fresh", Some(500)) })),
    );
    // Not a carrier: an object with neither a login nor MCP logins.
    write_value(&store_of("apikey"), &serde_json::json!({ "other": 1 }));
    let paths = mcp_carrier_store_paths();
    let changed = sync_mcp_into_stores(&paths, &[]);
    assert_eq!(
        changed.len(),
        1,
        "only the stale store is written: {changed:?}"
    );
    assert_eq!(
        read_value(&store_of("mithra"))["mcpOAuth"]["atlassian"]["accessToken"],
        "fresh"
    );
    assert_eq!(
        read_value(&store_of("apikey")),
        serde_json::json!({ "other": 1 })
    );
    assert!(
        sync_mcp_into_stores(&paths, &[]).is_empty(),
        "a second pass changes nothing"
    );
}

/// A carry that fails never strands the session: the item's bytes are
/// quarantined and the item still goes, so Claude Code reaches the store.
#[test]
fn a_failed_hand_off_carry_quarantines_then_deletes() {
    assert_eq!(hand_off_after_carry(false), HandOff::QuarantineThenDelete);
}

/// The carry is a new writer of a file under `~/.clauth`, so it owes the tree's
/// 0600 invariant like every other one.
#[cfg(unix)]
#[test]
fn carry_keeps_the_store_at_0600() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let mut a = crate::profile::Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("login-a", Some("refresh-a")));
    crate::profile::save_profile(&a).expect("save a");
    let target = crate::profile::profile_dir(&crate::profile::ProfileName::from("a"))
        .expect("dir")
        .join("credentials.json");

    let live = crate::profile::profile_dir(&crate::profile::ProfileName::from("a"))
        .expect("dir")
        .join("live.json");
    fs::write(
        &live,
        serde_json::to_vec(&live_with_mcp("live-login", "mock-linear")).unwrap(),
    )
    .expect("write live");

    carry_live_extra_into(
        &live,
        &target,
        &crate::profile::ProfileName::from("carrytest"),
        true,
    )
    .expect("carry");

    // Assert the write HAPPENED before asserting its mode: a carry that never
    // runs leaves the mode `save_profile` set, so a mode check alone passes
    // against a no-op and the posture it claims to pin goes uncovered.
    let got: serde_json::Value =
        serde_json::from_slice(&fs::read(&target).expect("read target")).expect("parse");
    assert_eq!(
        got["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the carry must have rewritten the store for its mode to mean anything"
    );
    let mode = fs::metadata(&target).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the carry must not widen the store's mode");
}

/// Seed `name` with a store carrying a login AND an `mcpOAuth` block, the shape
/// a profile holds once it has been live with an authenticated MCP server.
/// Returns the store path. Built through `save_profile` rather than hand-written
/// so the file this parks out of is the one production writes.
fn seed_store_with_mcp_logins(name: &str) -> std::path::PathBuf {
    // The park the removal below writes is a cache write, gated on the on-disk
    // record — which `save_profile` does not touch.
    crate::testutil::register_names(&[name]);
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.credentials = Some(creds("stored-access", Some("stored-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");
    let store = crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
        .expect("profile dir")
        .join("credentials.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&store).expect("read store")).expect("parse store");
    value["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    fs::write(&store, serde_json::to_vec(&value).expect("ser")).expect("seed mcpOAuth");
    store
}

/// A profile that stops storing a login has `credentials.json` removed under it,
/// and where the live slot is clauth's symlink that file IS what the slot
/// resolves to. So its MCP-server logins are unreachable at the removal, before
/// any relink runs, and the switch-time carry never sees them. They belong to no
/// Claude account, so dropping them signs the operator out of every MCP server
/// with nothing on the box naming the cause.
#[test]
fn a_store_removal_parks_the_mcp_logins_it_was_holding() {
    let _home = HomeSandbox::new();
    let store = seed_store_with_mcp_logins("crossed");
    let mut profile = crate::profile::Profile::new("crossed".to_string(), None, None);

    profile.credentials = None;
    crate::profile::save_profile(&profile).expect("save without a login");

    assert!(!store.exists(), "the store is still removed");
    let parked: serde_json::Value = crate::profile_cache::load_profile_cache(
        &crate::profile::ProfileName::from("crossed"),
        crate::profile_cache::MCP_LOGINS_FILE,
    )
    .expect("the MCP logins must be parked, not dropped with the store");
    assert_eq!(parked["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert!(
        parked.get("claudeAiOauth").is_none(),
        "the account's own login is not parked with them"
    );
}

/// The other half: a later `clauth login <name>` writes a store again, and the
/// parked block goes back into it, because that store is where every reader of
/// `mcpOAuth` looks. The parked copy is dropped once the merged write lands, so
/// nothing keeps re-attaching a block the carry now maintains normally.
#[test]
fn a_regained_store_takes_its_parked_mcp_logins_back() {
    let _home = HomeSandbox::new();
    let store = seed_store_with_mcp_logins("crossed");
    let mut profile = crate::profile::Profile::new("crossed".to_string(), None, None);
    profile.credentials = None;
    crate::profile::save_profile(&profile).expect("save without a login");

    profile.credentials = Some(creds("fresh-access", Some("fresh-refresh")));
    crate::profile::save_profile(&profile).expect("save the recapture");

    let got: serde_json::Value =
        serde_json::from_slice(&fs::read(&store).expect("read store")).expect("parse");
    assert_eq!(
        got["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the parked MCP logins belong in the store the profile just regained"
    );
    assert_eq!(
        got["claudeAiOauth"]["accessToken"], "fresh-access",
        "and the restore must not overwrite the login the capture just wrote"
    );
    assert!(
        crate::profile_cache::load_profile_cache::<serde_json::Value>(
            &crate::profile::ProfileName::from("crossed"),
            crate::profile_cache::MCP_LOGINS_FILE
        )
        .is_none(),
        "the parked copy goes once the store holds them again"
    );
}

/// The second way the block goes unreachable, and the reason the park is not
/// scoped to the removal alone: switching onto a profile that stores no login at
/// all (an api-key or third-party account) leaves the carry no store to land in,
/// and the relink then drops the live slot.
#[test]
fn a_carry_with_no_store_to_land_in_parks_instead() {
    let _home = HomeSandbox::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let live = dir.path().join("live.json");
    fs::write(
        &live,
        serde_json::to_vec(&serde_json::json!({
            "claudeAiOauth": { "accessToken": "live-login" },
            "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
            "trustedDeviceToken": "mock-device-token"
        }))
        .expect("ser"),
    )
    .expect("write live");
    let absent = dir.path().join("credentials.json");

    // The park the carry falls back to is a cache write, gated on the record.
    crate::testutil::register_names(&["apikey"]);
    carry_live_extra_into(
        &live,
        &absent,
        &crate::profile::ProfileName::from("apikey"),
        true,
    )
    .expect("carry");

    let parked: serde_json::Value = crate::profile_cache::load_profile_cache(
        &crate::profile::ProfileName::from("apikey"),
        crate::profile_cache::MCP_LOGINS_FILE,
    )
    .expect("a carry with nowhere to land must park rather than drop");
    assert_eq!(parked["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert!(
        parked.get("trustedDeviceToken").is_none(),
        "the allowlist bounds what is parked exactly as it bounds what is carried"
    );
}

/// An absent parked file and an empty one must not both mean "parked, and there
/// was nothing": the restore re-attaches whatever the parked file holds, so an
/// empty one written on every login-less save would be a standing no-op file
/// under every api-key profile.
#[test]
fn a_store_with_no_mcp_logins_parks_nothing() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("plain".to_string(), None, None);
    profile.credentials = Some(creds("stored-access", Some("stored-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    profile.credentials = None;
    crate::profile::save_profile(&profile).expect("save without a login");

    assert!(
        crate::profile_cache::profile_cache_path(
            &crate::profile::ProfileName::from("plain"),
            crate::profile_cache::MCP_LOGINS_FILE
        )
        .is_some_and(|p| !p.exists()),
        "a store carrying no MCP logins parks no file at all"
    );
}

/// `~/.clauth` is 0600 files / 0700 dirs whole-tree, and a new writer that
/// reverts to the umask is the way that has been broken before. Asserts the park
/// HAPPENED first: a park that never runs leaves no file, and a mode check over
/// an absent file cannot fail for the reason this test is named for.
#[cfg(unix)]
#[test]
fn the_parked_mcp_logins_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    seed_store_with_mcp_logins("crossed");
    let mut profile = crate::profile::Profile::new("crossed".to_string(), None, None);
    profile.credentials = None;
    crate::profile::save_profile(&profile).expect("save without a login");

    let parked = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("crossed"),
        crate::profile_cache::MCP_LOGINS_FILE,
    )
    .expect("parked path");
    assert!(
        parked.exists(),
        "the park must have written for its mode to mean anything"
    );
    let mode = fs::metadata(&parked).expect("stat").permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "a parked file is owner-only like every ~/.clauth file"
    );
}

#[cfg(unix)]
#[test]
fn switching_accounts_preserves_mcp_oauth_end_to_end() {
    let _home = HomeSandbox::new();

    // Two OAuth profiles, each login-only in its store (as a browser login lands).
    let mut a = crate::profile::Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("login-a", Some("refresh-a")));
    crate::profile::save_profile(&a).expect("save a");
    let mut b = crate::profile::Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("login-b", Some("refresh-b")));
    crate::profile::save_profile(&b).expect("save b");

    // Make A live, then simulate Claude Code authenticating an MCP server: it
    // writes an mcpOAuth block through clauth's symlink into A's store.
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let live_path = claude_credentials_path().expect("creds path");
    let mut live: serde_json::Value =
        serde_json::from_slice(&fs::read(&live_path).expect("read live")).expect("parse live");
    live["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    fs::write(&live_path, serde_json::to_vec(&live).unwrap()).expect("write live mcp");

    // Switch to B.
    force_link_profile_credentials(&crate::profile::ProfileName::from("b")).expect("link b");

    // The live credential now resolves to B's login AND still carries mcpOAuth.
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&live_path).expect("read after")).expect("parse after");
    assert_eq!(
        after["claudeAiOauth"]["accessToken"], "login-b",
        "the switch installed account B's login"
    );
    assert_eq!(
        after["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP-server login survived the account switch"
    );
}

#[test]
fn link_adopts_a_matching_login_and_preserves_mcp_oauth() {
    let _home = HomeSandbox::new();
    // Profile "main" holds a login-only store — exactly how a snapshot of the live
    // account records it, since the typed model drops mcpOAuth.
    let mut main = crate::profile::Profile::new("main".to_string(), None, None);
    main.credentials = Some(creds("acct-login", Some("acct-refresh")));
    crate::profile::save_profile(&main).expect("save main");

    // The live file is the SAME account (an untracked regular file) carrying an
    // mcpOAuth block — the state that made the byte-compare guard falsely refuse.
    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &live_path,
        serde_json::to_vec(&serde_json::json!({
            "claudeAiOauth": { "accessToken": "acct-login" },
            "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
        }))
        .unwrap(),
    )
    .expect("write live");

    // Must NOT refuse (same login), and must carry mcpOAuth onto the store.
    link_profile_credentials(&crate::profile::ProfileName::from("main"))
        .expect("link adopts a matching login");

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&live_path).expect("read after")).expect("parse");
    assert_eq!(after["claudeAiOauth"]["accessToken"], "acct-login");
    assert_eq!(
        after["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "mcpOAuth survived the adoption link"
    );
}

#[test]
fn link_still_refuses_a_different_live_login() {
    let _home = HomeSandbox::new();
    let mut other = crate::profile::Profile::new("other".to_string(), None, None);
    other.credentials = Some(creds("other-login", Some("other-refresh")));
    crate::profile::save_profile(&other).expect("save other");

    // Live is an unresolved DIFFERENT account — a CC re-login the user hasn't saved.
    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &live_path,
        serde_json::to_vec(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "unsaved-live-login" } }),
        )
        .unwrap(),
    )
    .expect("write live");

    let err = link_profile_credentials(&crate::profile::ProfileName::from("other"))
        .expect_err("must refuse a different login");
    assert!(
        err.to_string().contains("refusing to replace"),
        "the guard still protects an unresolved different login: {err}"
    );
}

/// The refuse-guard compares logins, so it must not read "neither side names a
/// login" as "the logins match". A live file too torn to parse yields no login,
/// and so does an install source that does not exist — which is every profile
/// storing no `credentials.json`. Left to the login test alone the two compare
/// equal, the guard clears, and the live file is removed with nothing to relink.
/// The byte-compare fallback is what keeps refusing here.
#[test]
fn link_refuses_a_torn_live_file_over_a_profile_storing_no_login() {
    let _home = HomeSandbox::new();
    // An api-key profile: saved, and storing no credentials.json at all.
    let mut endpoint = crate::profile::Profile::new(
        "endpoint".to_string(),
        Some("https://api.example.invalid".to_string()),
        Some("mock-key".to_string()),
    );
    endpoint.credentials = None;
    crate::profile::save_profile(&endpoint).expect("save endpoint");

    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir");
    // Caught mid-write by CC: valid prefix, no closing brace.
    std::fs::write(&live_path, br#"{"claudeAiOauth":{"accessToken":"live"#).expect("write torn");

    let err = link_profile_credentials(&crate::profile::ProfileName::from("endpoint"))
        .expect_err("must refuse a torn live file");
    assert!(
        err.to_string().contains("refusing to replace"),
        "a file too torn to parse is a possible mid-write login, not a match: {err}"
    );
    assert!(
        live_path.exists(),
        "the torn live file must survive the refusal, not be deleted with nothing to relink"
    );
}

/// Same hole, reached by the other route: a live file carrying MCP-server logins
/// and no Claude login block parses fine and still names no login.
#[test]
fn link_refuses_a_login_less_live_file_over_a_profile_storing_no_login() {
    let _home = HomeSandbox::new();
    let mut endpoint = crate::profile::Profile::new(
        "endpoint".to_string(),
        Some("https://api.example.invalid".to_string()),
        Some("mock-key".to_string()),
    );
    endpoint.credentials = None;
    crate::profile::save_profile(&endpoint).expect("save endpoint");

    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &live_path,
        serde_json::to_vec(&serde_json::json!({
            "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
        }))
        .unwrap(),
    )
    .expect("write login-less live");

    let err = link_profile_credentials(&crate::profile::ProfileName::from("endpoint"))
        .expect_err("must refuse a login-less live file");
    assert!(
        err.to_string().contains("refusing to replace"),
        "no login on either side is not a matching login: {err}"
    );
    assert!(
        live_path.exists(),
        "the MCP blocks must survive the refusal — deleting them is the loss this feature exists to stop"
    );
}

/// Two logged-out shells are two blank tokens, and blank equals blank. The login
/// test carries `classify_link_at`'s non-empty clause so it never clears on them;
/// differing shells then fall to the byte compare and refuse.
#[test]
fn link_refuses_two_differing_logged_out_shells() {
    let _home = HomeSandbox::new();
    let mut acct = crate::profile::Profile::new("acct".to_string(), None, None);
    acct.credentials = Some(creds("", Some("")));
    crate::profile::save_profile(&acct).expect("save acct");

    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &live_path,
        serde_json::to_vec(&serde_json::json!({
            "claudeAiOauth": { "accessToken": "", "refreshToken": "", "expiresAt": 0 },
            "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
        }))
        .unwrap(),
    )
    .expect("write shell");

    let err = link_profile_credentials(&crate::profile::ProfileName::from("acct"))
        .expect_err("must refuse two blank logins");
    assert!(
        err.to_string().contains("refusing to replace"),
        "a blank token must never match another blank token: {err}"
    );
}

/// A carry failure must not strand the operator on the outgoing account.
/// Preserving MCP logins is a convenience; completing the switch is not, so an
/// unwritable profile directory reports and continues.
#[cfg(unix)]
#[test]
fn a_failed_carry_still_completes_the_switch() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let mut a = crate::profile::Profile::new("a".to_string(), None, None);
    a.credentials = Some(creds("login-a", Some("refresh-a")));
    crate::profile::save_profile(&a).expect("save a");
    let mut b = crate::profile::Profile::new("b".to_string(), None, None);
    b.credentials = Some(creds("login-b", Some("refresh-b")));
    crate::profile::save_profile(&b).expect("save b");

    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let live_path = claude_credentials_path().expect("creds path");
    let mut live: serde_json::Value =
        serde_json::from_slice(&fs::read(&live_path).expect("read live")).expect("parse live");
    live["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    fs::write(&live_path, serde_json::to_vec(&live).unwrap()).expect("write live mcp");

    // Lock B's directory so the carry's atomic write cannot land its temp file.
    let b_dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("b")).expect("dir");
    fs::set_permissions(&b_dir, fs::Permissions::from_mode(0o500)).expect("lock b");
    if fs::write(b_dir.join(".probe"), b"x").is_ok() {
        // Running as root: mode bits do not deny, so there is no failure to drive.
        fs::set_permissions(&b_dir, fs::Permissions::from_mode(0o700)).expect("unlock b");
        return;
    }

    let result = force_link_profile_credentials(&crate::profile::ProfileName::from("b"));
    fs::set_permissions(&b_dir, fs::Permissions::from_mode(0o700)).expect("unlock b");
    result.expect("an unwritable store must not fail the switch");

    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&live_path).expect("read after")).expect("parse after");
    assert_eq!(
        after["claudeAiOauth"]["accessToken"], "login-b",
        "the switch installed account B even though its MCP carry could not land"
    );
}

/// The fed sidecar carries the chain's access token, real expiry, scopes, and
/// subscriptionType — and NEVER a refresh token, so the classifier stays
/// LongLived and every split guard keeps working unmodified.
#[test]
fn stamp_rolling_token_writes_a_refreshless_long_lived_shape() {
    let _home = HomeSandbox::new();
    let name = "feed-shape";
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    let exp = crate::usage::now_ms() as i64 + 8 * 3_600_000;
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-chain".to_string(),
            refresh_token: Some("rt-chain".to_string()),
            expires_at: Some(exp),
            scopes: Some(vec!["user:profile".into(), "user:inference".into()]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("feed");
    let status = session_token_status(&crate::profile::ProfileName::from(name)).expect("sidecar");
    assert_eq!(status, SessionTokenStatus::LongLived(Some(exp)));
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    let creds: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    let oauth = creds.claude_ai_oauth.expect("oauth");
    assert_eq!(oauth.access_token, "at-chain");
    assert!(
        oauth.refresh_token.is_none(),
        "the pair never reaches the sidecar"
    );
    assert_eq!(oauth.subscription_type.as_deref(), Some("max"));
    assert_eq!(
        oauth.scopes.as_deref(),
        Some(&["user:profile".to_string(), "user:inference".to_string()][..])
    );
}

/// The rolling bearer is what a `clauth start` session's Claude Code reads at
/// startup, so the chain's `rateLimitTier` must ride along (#78) — and only
/// that key: the projection still starts from an empty extras map otherwise.
#[test]
fn stamp_rolling_token_carries_the_chains_rate_limit_tier() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("feed-tier");
    std::fs::create_dir_all(crate::profile::profile_dir(&name).expect("dir")).expect("mkdir");
    let exp = crate::usage::now_ms() as i64 + 8 * 3_600_000;
    let mut chain = OAuthToken {
        access_token: "at-chain".to_string(),
        refresh_token: Some("rt-chain".to_string()),
        expires_at: Some(exp),
        scopes: Some(vec!["user:profile".into(), "user:inference".into()]),
        subscription_type: Some("team".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    chain.set_rate_limit_tier("default_claude_max_5x".to_string());
    chain
        .extra
        .insert("clientId".to_string(), serde_json::json!("not-carried"));

    stamp_rolling_token(&name, &chain).expect("feed");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    let sidecar: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    let oauth = &sidecar["claudeAiOauth"];
    assert_eq!(
        oauth["rateLimitTier"], "default_claude_max_5x",
        "the tier lands under Claude Code's own key"
    );
    assert!(
        oauth.get("clientId").is_none(),
        "no other chain extra crosses into the sidecar"
    );
    assert!(oauth.get("refreshToken").is_none(), "still refresh-less");

    let untiered = OAuthToken {
        access_token: "at-chain".to_string(),
        refresh_token: Some("rt-chain".to_string()),
        expires_at: Some(exp),
        scopes: Some(vec!["user:profile".into(), "user:inference".into()]),
        subscription_type: Some("team".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    assert!(
        rolling_projection(&untiered).rate_limit_tier().is_none(),
        "a chain without a tier projects none — nothing is invented"
    );
}

/// First feed preserves a genuine mint exactly once; later feeds leave the
/// backup alone, and a fed (hours-horizon) sidecar is never mistaken for one.
#[test]
fn first_stamp_preserves_the_mint_once_and_only_the_mint() {
    let _home = HomeSandbox::new();
    let name = "feed-preserve";
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine-mint-value-1234567890",
        now,
    )
    .expect("mint");
    let fed = |token: &str| OAuthToken {
        access_token: token.to_string(),
        refresh_token: None,
        expires_at: Some(now + 8 * 3_600_000),
        scopes: None,
        subscription_type: Some("max".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    stamp_rolling_token(&crate::profile::ProfileName::from(name), &fed("at-1")).expect("feed 1");
    stamp_rolling_token(&crate::profile::ProfileName::from(name), &fed("at-2")).expect("feed 2");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    let backup: ClaudeCredentials = serde_json::from_slice(
        &std::fs::read(dir.join("session-token.static.json")).expect("backup exists"),
    )
    .expect("parse");
    assert_eq!(
        backup.access_token(),
        Some("sk-ant-oat01-genuine-mint-value-1234567890"),
        "the backup is the ORIGINAL mint, not a fed value"
    );

    // A fed sidecar with the backup consumed is never re-preserved as a mint
    // (subscriptionType + hours horizon both disqualify it).
    std::fs::remove_file(dir.join("session-token.static.json")).expect("consume");
    stamp_rolling_token(&crate::profile::ProfileName::from(name), &fed("at-3")).expect("feed 3");
    assert!(
        !dir.join("session-token.static.json").exists(),
        "a fed value must never become the degrade fallback"
    );
}

/// Restore round-trip: the mint comes back byte-identical, the backup is
/// consumed, and a second restore is a no-op `false`.
#[test]
fn restore_static_mint_round_trip() {
    let _home = HomeSandbox::new();
    let name = "feed-restore";
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine-mint-value-1234567890",
        now,
    )
    .expect("mint");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    let mint_bytes = std::fs::read(dir.join("session-token.json")).expect("mint bytes");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-fed".to_string(),
            refresh_token: None,
            expires_at: Some(now + 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("feed");
    assert!(restore_static_mint(&crate::profile::ProfileName::from(name)).expect("restore"));
    assert_eq!(
        std::fs::read(dir.join("session-token.json")).expect("sidecar"),
        mint_bytes,
        "mint restored byte-identical"
    );
    assert!(
        !restore_static_mint(&crate::profile::ProfileName::from(name)).expect("second restore"),
        "backup consumed"
    );
}

/// `write_session_token_with_backup` stamps the fresh mint into the sidecar
/// AND the degrade backup from the same bytes (one flock section — the
/// re-mint-on-a-feed-profile path, immune to a concurrent rotation feed
/// landing between a write and a read-back).
#[test]
fn write_session_token_with_backup_stamps_both_from_the_same_mint() {
    let _home = HomeSandbox::new();
    let name = "feed-remint";
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine-mint-value-1234567890",
        now,
    )
    .expect("mint 1");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-fed".to_string(),
            refresh_token: None,
            expires_at: Some(now + 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("feed preserves mint 1");
    write_session_token_with_backup(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-fresher-mint-value-0987654321",
        now,
    )
    .expect("re-mint");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    let sidecar = std::fs::read(dir.join("session-token.json")).expect("sidecar");
    let backup = std::fs::read(dir.join("session-token.static.json")).expect("backup");
    assert_eq!(sidecar, backup, "one mint, two byte-identical copies");
    let parsed: ClaudeCredentials = serde_json::from_slice(&backup).expect("parse");
    assert_eq!(
        parsed.access_token(),
        Some("sk-ant-oat01-fresher-mint-value-0987654321"),
        "the FRESH mint is the degrade fallback now"
    );
}

/// A feed profile's mis-filled sidecar heals when a backup exists: evidence
/// lands in quarantine, the mint comes back, the backup is consumed. Without
/// a backup nothing is touched (`NoLiveBackup` — the disengaged posture).
#[test]
fn heal_misfilled_sidecar_quarantines_and_restores_the_mint() {
    let _home = HomeSandbox::new();
    let name = "feed-heal";
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine-mint-value-1234567890",
        now,
    )
    .expect("mint");
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    let mint_bytes = std::fs::read(dir.join("session-token.json")).expect("mint bytes");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-fed".to_string(),
            refresh_token: None,
            expires_at: Some(now + 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("feed preserves mint");
    // Something scribbles a rotating pair into the sidecar (the mis-fill).
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("at-misfill", Some("rt-misfill"))).expect("ser"),
    )
    .expect("misfill");
    assert_eq!(
        heal_misfilled_sidecar(&crate::profile::ProfileName::from(name)).expect("heal"),
        HealOutcome::Healed
    );
    assert_eq!(
        std::fs::read(dir.join("session-token.json")).expect("sidecar"),
        mint_bytes,
        "mint restored"
    );
    assert!(
        !dir.join("session-token.static.json").exists(),
        "backup consumed"
    );
    // Under the PROFILE, so `clauth delete` sweeps the rotating pair it holds
    // along with everything else that account owns.
    let quarantine = dir.join("quarantine");
    let quarantined = std::fs::read_dir(&quarantine)
        .expect("quarantine dir")
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with(".session-token.json")
        });
    assert!(quarantined, "mis-fill evidence preserved in quarantine");

    // Second mis-fill, no backup left: nothing healed, nothing touched.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("at-misfill-2", Some("rt-misfill-2"))).expect("ser"),
    )
    .expect("misfill 2");
    assert_eq!(
        heal_misfilled_sidecar(&crate::profile::ProfileName::from(name)).expect("no-backup heal"),
        HealOutcome::NoLiveBackup
    );
    assert!(
        matches!(
            session_token_status(&crate::profile::ProfileName::from(name)),
            Some(SessionTokenStatus::NotLongLived)
        ),
        "mis-fill left in place without a backup"
    );
    // And a sidecar that is not mis-filled at all reports itself as exactly
    // that — the state the install gate lets fall through to the normal
    // rolling table, never the vanilla path.
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine-mint-value-1234567890",
        now,
    )
    .expect("re-mint");
    assert_eq!(
        heal_misfilled_sidecar(&crate::profile::ProfileName::from(name)).expect("healthy heal"),
        HealOutcome::NotMisfilled
    );
}

// ── the mint-vs-rolling discriminator ────────────────────────────────────────
//
// The two are told apart by the SCOPE SET, the one signal every sidecar ever
// written carries: a mint records `SETUP_TOKEN_SCOPES`, a rolling stamp clones
// the chain's grant, and a chain fit to be a usage chain can never carry the
// mint's set (`/api/oauth/usage` 403s exactly those scopes — the #52 root
// cause). The old 30-day-horizon inference was wrong on both sides of itself;
// these pin both failures as fixed, and pin that expiry no longer decides
// anything.

/// A refresh-less token builder for classification fixtures.
fn refreshless(
    scopes: Option<Vec<&str>>,
    plan: Option<&str>,
    expires_at: Option<i64>,
) -> OAuthToken {
    OAuthToken {
        access_token: "at".to_string(),
        refresh_token: None,
        expires_at,
        scopes: scopes.map(|s| s.into_iter().map(String::from).collect()),
        subscription_type: plan.map(String::from),
        ..crate::profile::OAuthToken::default_extra()
    }
}

#[test]
fn classification_is_the_scope_set_never_the_clock() {
    let now = crate::usage::now_ms() as i64;
    let mint_scopes = || Some(vec!["user:inference", "user:sessions:claude_code"]);
    let chain_scopes = || Some(vec!["user:inference", "user:profile"]);

    // A mint is a mint at any remaining life — ten days out included, which
    // the old horizon read as rolling and destroyed with no backup.
    for exp in [
        Some(now + 300 * 86_400_000),
        Some(now + 10 * 86_400_000),
        None,
    ] {
        assert_eq!(
            sidecar_kind_of(&refreshless(mint_scopes(), None, exp)),
            SidecarKind::Mint,
            "a mint's remaining life must not reclassify it (exp={exp:?})"
        );
    }
    // A chain grant is rolling at any stamped expiry — a year-scale stamp
    // included, which the old horizon read as a mint. Expiry is hand-editable
    // (`SETUP_TOKEN_ASSUMED_LIFETIME_MS`'s doc invites it); scopes are not.
    for exp in [Some(now + 3_600_000), Some(now + 300 * 86_400_000), None] {
        assert_eq!(
            sidecar_kind_of(&refreshless(chain_scopes(), None, exp)),
            SidecarKind::Rolling,
            "a scope beyond the setup pair proves the chain wrote it (exp={exp:?})"
        );
    }
    // The plan stamp is the belt: no mint write ever sets it.
    assert_eq!(
        sidecar_kind_of(&refreshless(None, Some("max"), Some(now + 3_600_000))),
        SidecarKind::Rolling
    );
    // Absent or subset scopes read Mint — the failure direction that KEEPS a
    // copy. `stamp_rolling_token` refuses to write such a bearer, so only a
    // hand-edit can reach these shapes.
    assert_eq!(
        sidecar_kind_of(&refreshless(None, None, Some(now + 3_600_000))),
        SidecarKind::Mint
    );
    assert_eq!(
        sidecar_kind_of(&refreshless(Some(vec!["user:inference"]), None, None)),
        SidecarKind::Mint
    );
    assert_eq!(
        sidecar_kind_of(&refreshless(Some(vec![]), None, None)),
        SidecarKind::Mint
    );
}

/// The write-site guard that makes the classifier total: the only writer of
/// rolling content refuses a chain grant it could not later tell from a mint,
/// and leaves the sidecar untouched when it does.
#[test]
fn stamp_rolling_token_refuses_a_mint_shaped_chain_grant() {
    let _home = HomeSandbox::new();
    let name = "stamp-refuse";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let err = stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &refreshless(
            Some(vec!["user:inference", "user:sessions:claude_code"]),
            None,
            Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
        ),
    );
    assert!(
        err.is_err(),
        "a mint-classifying grant must never be stamped as rolling"
    );
    assert!(
        !dir.join("session-token.json").exists(),
        "refusal writes nothing"
    );
}

/// Round 1's blocker 3, closed for EVERY sidecar in the field: a real mint in
/// its final month was read as a rolling value and destroyed with NO backup —
/// precisely the month in which having one matters most. The scope set makes
/// remaining life irrelevant, with no marker to have been written first: this
/// fixture is exactly what `write_session_token` leaves on disk, which is
/// exactly what every pre-upgrade install holds.
#[test]
fn a_mint_in_its_final_month_is_still_preserved() {
    let _home = HomeSandbox::new();
    let name = "kind-late-mint";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    // A genuine mint stamped only 10 days out: well inside the 30-day horizon
    // the old inference used to disqualify it.
    let mint = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-a-mint-in-its-final-month-1234".to_string(),
            refresh_token: None,
            expires_at: Some(now + 10 * 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&mint).expect("ser"),
    )
    .expect("write mint");

    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-rolling".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");

    let backup: ClaudeCredentials = serde_json::from_slice(
        &std::fs::read(dir.join("session-token.static.json"))
            .expect("the mint must have been preserved"),
    )
    .expect("parse");
    assert_eq!(
        backup.access_token(),
        Some("sk-ant-oat01-a-mint-in-its-final-month-1234"),
        "a mint's remaining life must not decide whether it is worth keeping"
    );
    assert!(
        matches!(
            sidecar_summary(&crate::profile::ProfileName::from(name)),
            Some((SidecarKind::Rolling, _))
        ),
        "and the sidecar now classifies as the rolling bearer it holds"
    );
}

/// The other side of the same inference: a rolling bearer must never be
/// snapshotted as "the mint", or a later restore installs a token that died
/// hours after it was taken. Two fixtures, because the second is the one the
/// old horizon heuristic got WRONG: a rolling bearer whose stamped expiry is
/// year-scale (a hand-edited clock, or a chain with an anomalous expiry) reads
/// mint-shaped on every axis except its scope set.
#[test]
fn a_rolling_bearer_is_never_preserved_as_the_mint() {
    let _home = HomeSandbox::new();
    let name = "kind-roll-shape";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    let chain_scoped = |at: &str, exp: i64, plan: Option<&str>| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: at.to_string(),
            refresh_token: None,
            expires_at: Some(exp),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: plan.map(String::from),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    // What a roll actually writes: hours-scale, plan-stamped, chain-scoped.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&chain_scoped(
            "at-rolling",
            now + 8 * 3_600_000,
            Some("max"),
        ))
        .expect("ser"),
    )
    .expect("write");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-next".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");
    assert!(
        !dir.join("session-token.static.json").exists(),
        "a rolling bearer must never become the degrade backup"
    );

    // The horizon heuristic's blind spot: year-scale expiry, no plan stamp —
    // only the chain scopes give it away. Under the old inference this was
    // snapshotted as "the mint", permanently, since a backup is never replaced.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&chain_scoped(
            "at-far-rolling",
            now + 300 * 86_400_000,
            None,
        ))
        .expect("ser"),
    )
    .expect("write");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-next-2".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll 2");
    assert!(
        !dir.join("session-token.static.json").exists(),
        "a far-future stamp must not launder a chain-scoped bearer into the backup"
    );
}

/// Quarantine (the CLI pre-clear) REMOVES a mis-filled sidecar after copying
/// the evidence under the profile.
#[test]
fn quarantining_a_misfill_removes_the_sidecar() {
    let _home = HomeSandbox::new();
    let name = "kind-quarantine";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let misfill = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at".to_string(),
            refresh_token: Some("rt-present".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&misfill).expect("ser"),
    )
    .expect("write");
    assert!(
        quarantine_misfilled_sidecar(&crate::profile::ProfileName::from(name)).expect("quarantine")
    );
    assert!(!dir.join("session-token.json").exists(), "sidecar removed");
    assert!(
        dir.join("quarantine").exists(),
        "evidence kept under the profile"
    );
}

/// `arm_rolling_from_disk` used to stamp the sidecar with the token it read
/// BEFORE taking the rotation guard. `RotationGuard::acquire` BLOCKS, so the
/// ordinary interleaving is: wait for the daemon's rotation to land, then write
/// the value that rotation just superseded. Whether a refresh invalidates its
/// predecessor or leaves it alive to its own `exp`, the outcome is wrong the
/// same way — the session gets a bearer with less life than it should have, or
/// a dead one with no refresh path behind it.
///
/// Reproduced for real: this thread HOLDS the guard while the arming thread is
/// blocked inside `acquire`, advances the stored chain underneath it, and only
/// then releases. What lands in the sidecar must be the post-guard read.
///
/// The interleaving is EXACT, not slept into: the armer runs through the
/// `arm_rolling_from_disk_synced` seam, whose closure fires after the
/// pre-guard read and immediately before `acquire` — so by the time this
/// thread passes the barrier and advances the chain, the pre-guard snapshot
/// provably holds the superseded value. Without the barrier, a pre-guard read
/// landing after the advance would pass against unfixed code too.
#[test]
fn arming_from_disk_stamps_the_post_guard_chain_not_a_stale_snapshot() {
    let _home = HomeSandbox::new();
    let name = "arm-postguard";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    let chain = |at: &str, rt: &str, life_h: i64| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: at.to_string(),
            refresh_token: Some(rt.to_string()),
            expires_at: Some(now + life_h * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(chain("at-superseded", "rt-old", 8));
    crate::profile::save_profile(&profile).expect("save");

    // A sidecar inside the arming grace, so the leg has work to do.
    let stale = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-stale-sidecar".to_string(),
            refresh_token: None,
            expires_at: Some(now + 60_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&stale).expect("ser"),
    )
    .expect("write sidecar");

    // Stand in for the daemon's in-flight rotation: hold the guard, let the
    // arming leg finish its pre-guard read and park on the flock, move the
    // chain, then release.
    let guard = crate::runtime::RotationGuard::acquire(&crate::profile::ProfileName::from(name))
        .expect("hold the guard");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let armer_barrier = std::sync::Arc::clone(&barrier);
    let armer = std::thread::spawn(move || {
        arm_rolling_from_disk_synced(&crate::profile::ProfileName::from("arm-postguard"), || {
            armer_barrier.wait();
        })
    });
    // Past this wait the armer has PROVABLY taken its pre-guard snapshot and
    // is headed into `acquire`, where the held guard parks it.
    barrier.wait();
    profile.credentials = Some(chain("at-rotated", "rt-new", 9));
    crate::profile::save_profile(&profile).expect("save rotated");
    drop(guard);
    armer.join().expect("arming thread");

    let creds: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    assert_eq!(
        creds.access_token(),
        Some("at-rotated"),
        "the sidecar must carry the POST-guard chain, never the pre-guard snapshot"
    );
    assert!(
        creds.refresh_token().is_none(),
        "nothing rotatable ever reaches the sidecar"
    );
}

/// The post-guard re-read covers the FLAG, not just the chain: a
/// `static-token --clear` can hold this same guard, disarm the profile, take
/// the sidecar and the preserved mint, and release — all while the arming leg
/// parks. Stamping from the pre-guard routing would land a fresh rolling
/// bearer on the profile the operator just cleared, with the flag now off so
/// nothing ever re-stamps it: a dies-in-hours credential with no exit. Same
/// Barrier seam as the chain test above, so the interleaving is pinned by
/// construction.
#[test]
fn arming_from_disk_skips_a_profile_cleared_while_it_waited() {
    let _home = HomeSandbox::new();
    let name = "arm-cleared";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-comfortable".to_string(),
            refresh_token: Some("rt-live".to_string()),
            expires_at: Some(now + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");

    // A stale sidecar, so the pre-guard pre-filter sees work to do.
    let stale = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-stale-sidecar".to_string(),
            refresh_token: None,
            expires_at: Some(now + 60_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&stale).expect("ser"),
    )
    .expect("write sidecar");

    // Stand in for the clear: hold the guard, let the arming leg pass its
    // pre-filter and park, then disarm the flag and take the sidecar — the
    // clear's own writes — and release.
    let guard = crate::runtime::RotationGuard::acquire(&crate::profile::ProfileName::from(name))
        .expect("hold the guard");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let armer_barrier = std::sync::Arc::clone(&barrier);
    let armer = std::thread::spawn(move || {
        arm_rolling_from_disk_synced(&crate::profile::ProfileName::from("arm-cleared"), || {
            armer_barrier.wait();
        })
    });
    barrier.wait();
    profile.rolling_token = false;
    crate::profile::save_profile(&profile).expect("disarm");
    std::fs::remove_file(dir.join("session-token.json")).expect("take the sidecar");
    drop(guard);
    armer.join().expect("arming thread");

    assert!(
        !dir.join("session-token.json").exists(),
        "a cleared profile stays cleared — the pre-guard routing must not re-create the sidecar"
    );
}

/// The restore paths CONSUME the backup, which under the marker design made
/// them the one place a stale claim could destroy the only copy. With
/// classification derived from content, the property is structural — a
/// restored mint classifies as a mint because it IS one — but the end-to-end
/// consequence still deserves its own pin: restore over a rolling sidecar,
/// roll again, and the mint must be back in the backup rather than gone.
#[test]
fn a_restored_mint_is_preserved_again_on_the_next_roll() {
    let _home = HomeSandbox::new();
    let name = "kind-restore-reroll";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    let mint = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-the-preserved-mint-111111111".to_string(),
            refresh_token: None,
            expires_at: Some(now + 300 * 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&mint).expect("ser"),
    )
    .expect("write backup");
    std::fs::write(dir.join("session-token.json"), b"{}").expect("write sidecar");

    assert!(restore_static_mint(&crate::profile::ProfileName::from(name)).expect("restore"));
    assert!(
        matches!(
            sidecar_summary(&crate::profile::ProfileName::from(name)),
            Some((SidecarKind::Mint, _))
        ),
        "a restored mint classifies as the mint it is"
    );
    assert!(
        !dir.join("session-token.static.json").exists(),
        "backup consumed"
    );

    // The next roll must put it straight back — the degrade ladder's rung is
    // rebuilt, not spent.
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-rolling".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("re-roll");
    let backup: ClaudeCredentials = serde_json::from_slice(
        &std::fs::read(dir.join("session-token.static.json"))
            .expect("the restored mint must be preserved again"),
    )
    .expect("parse");
    assert_eq!(
        backup.access_token(),
        Some("sk-ant-oat01-the-preserved-mint-111111111")
    );
}

/// The chain-staleness gate is re-applied AFTER the guard wait, against a
/// re-taken clock: the pre-guard pass only proved a comfortable chain existed
/// THEN, and `acquire` can block for a full rotation round trip. If the chain
/// re-read under the guard is already inside the arming grace, stamping it
/// would install a bearer with less life than a session can rely on — the
/// guarded refresh owns that case, so the armer must write nothing.
#[test]
fn arming_from_disk_rechecks_chain_staleness_after_the_guard_wait() {
    let _home = HomeSandbox::new();
    let name = "arm-restale";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;

    let chain = |at: &str, life_min: i64| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: at.to_string(),
            refresh_token: Some("rt".to_string()),
            expires_at: Some(now + life_min * 60_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    // Comfortable at the pre-guard read: 8h of life.
    profile.credentials = Some(chain("at-was-comfortable", 8 * 60));
    crate::profile::save_profile(&profile).expect("save");

    // A sidecar inside the arming grace, so the leg has work to do.
    let stale = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-stale-sidecar".to_string(),
            refresh_token: None,
            expires_at: Some(now + 60_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&stale).expect("ser"),
    )
    .expect("write sidecar");

    // While the armer is parked on the guard, the chain goes stale: the value
    // it will re-read post-guard has only 10 minutes left — inside the grace.
    let guard = crate::runtime::RotationGuard::acquire(&crate::profile::ProfileName::from(name))
        .expect("hold the guard");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let armer_barrier = std::sync::Arc::clone(&barrier);
    let armer = std::thread::spawn(move || {
        arm_rolling_from_disk_synced(&crate::profile::ProfileName::from("arm-restale"), || {
            armer_barrier.wait();
        })
    });
    barrier.wait();
    profile.credentials = Some(chain("at-now-stale", 10));
    crate::profile::save_profile(&profile).expect("save stale");
    drop(guard);
    armer.join().expect("arming thread");

    let creds: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    assert_eq!(
        creds.access_token(),
        Some("at-stale-sidecar"),
        "a chain that went stale during the guard wait must not be stamped"
    );
}

/// A mis-fill classifies as ITSELF, never as the rolling bearer its
/// chain-shaped scopes would suggest — the refresh token is a content fact
/// that pre-empts the scope inference. This is the arm `status.json` rides
/// on: without it a mis-fill published `rolling_token: true` while the TUI
/// rendered `[ mis-filled ]` on the same file, same frame.
#[test]
fn a_rotating_pair_classifies_misfilled_never_rolling() {
    let with_refresh = OAuthToken {
        access_token: "at".to_string(),
        refresh_token: Some("rt".to_string()),
        expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
        scopes: Some(vec![
            "user:inference".to_string(),
            "user:profile".to_string(),
        ]),
        subscription_type: Some("max".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    assert_eq!(sidecar_kind_of(&with_refresh), SidecarKind::Misfilled);
    // And a mis-fill is never preserved as the mint, through the classifier
    // rather than a sibling check.
    let _home = HomeSandbox::new();
    let name = "misfill-preserve";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&ClaudeCredentials {
            claude_ai_oauth: Some(with_refresh),
        })
        .expect("ser"),
    )
    .expect("write");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-next".to_string(),
            refresh_token: None,
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");
    assert!(
        !dir.join("session-token.static.json").exists(),
        "a rotating pair must never become the degrade backup"
    );
}

/// The backup slot's one shared rule ([`classify_backup_bytes`]): bytes that
/// are not a genuine mint never restore, from ANY consumer. The shape that
/// motivated it — a parseable file with no `claudeAiOauth` block — used to
/// split the pair: `preserve_static_mint` read it as dead (replace) while the
/// restore path read it as live, installed it, `has_session_token` went
/// false, and sessions got the rotating pair. Not-a-mint content is
/// quarantined (evidence, same as a mis-filled sidecar) and the slot cleared,
/// so it also cannot trap `clauth static-token` in a loop its own recovery
/// advice cannot exit.
#[test]
fn a_backup_that_is_not_a_mint_is_quarantined_never_restored() {
    let _home = HomeSandbox::new();
    let name = "nonmint-backup";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    // A live rolling bearer in the sidecar — what a bad restore would destroy.
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-alive".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("stamp");
    for (label, bytes) in [
        (
            "blockless",
            serde_json::to_vec(&ClaudeCredentials {
                claude_ai_oauth: None,
            })
            .expect("ser"),
        ),
        (
            "rotating pair",
            serde_json::to_vec(&creds("at-pair", Some("rt-pair"))).expect("ser"),
        ),
    ] {
        std::fs::write(dir.join("session-token.static.json"), &bytes).expect("write backup");
        assert!(
            !restore_static_mint(&crate::profile::ProfileName::from(name))
                .expect("restore verdict"),
            "a {label} backup restores nothing"
        );
        assert!(
            !dir.join("session-token.static.json").exists(),
            "the {label} slot-holder is quarantined away, not left in place"
        );
        let sidecar: ClaudeCredentials =
            serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
                .expect("parse");
        assert_eq!(
            sidecar.access_token(),
            Some("at-alive"),
            "the live bearer is untouched by a refused {label} restore"
        );
    }
    let quarantined = std::fs::read_dir(dir.join("quarantine"))
        .expect("quarantine dir")
        .filter(|e| {
            e.as_ref().is_ok_and(|e| {
                e.file_name()
                    .to_string_lossy()
                    .ends_with(".session-token.static.json")
            })
        })
        .count();
    assert_eq!(
        quarantined, 2,
        "both refused slot-holders survive as evidence"
    );
}

/// An EXPIRED backup is refused by every restore path and left on disk:
/// installing it would sign sessions out on first use, and consuming it would
/// also destroy whatever life the current sidecar has left.
#[test]
fn an_expired_backup_is_never_restored() {
    let _home = HomeSandbox::new();
    let name = "expired-backup";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    let expired = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-aged-out".to_string(),
            refresh_token: None,
            expires_at: Some(now - 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&expired).expect("ser"),
    )
    .expect("write backup");
    let live_bearer = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-still-alive".to_string(),
            refresh_token: None,
            expires_at: Some(now + 2 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&live_bearer).expect("ser"),
    )
    .expect("write sidecar");

    assert!(
        !restore_static_mint(&crate::profile::ProfileName::from(name)).expect("restore"),
        "an expired backup reads as nothing-to-restore"
    );
    assert!(
        dir.join("session-token.static.json").exists(),
        "and stays on disk as evidence"
    );
    let sidecar_now: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    assert_eq!(
        sidecar_now.access_token(),
        Some("at-still-alive"),
        "the sidecar's remaining live bearer is not destroyed for a dead mint"
    );

    // The heal path refuses the same way: a mis-fill plus an expired backup
    // keeps the disengaged-but-working posture instead of installing a dead
    // credential over it.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("at-misfill", Some("rt-misfill"))).expect("ser"),
    )
    .expect("misfill");
    assert_eq!(
        heal_misfilled_sidecar(&crate::profile::ProfileName::from(name)).expect("heal"),
        HealOutcome::NoLiveBackup
    );
    assert!(
        matches!(
            session_token_status(&crate::profile::ProfileName::from(name)),
            Some(SessionTokenStatus::NotLongLived)
        ),
        "the mis-fill stays in place rather than trading working-vanilla for a dead mint"
    );
    assert!(dir.join("session-token.static.json").exists());
}

/// One transient read failure on the sidecar must ABORT the roll, not forfeit
/// the mint: `preserve_static_mint`'s verdict decides whether the stamp may
/// overwrite the file, and a swallowed `EISDIR`/`EIO` there would destroy a
/// genuine mint with no backup written — the one unrecoverable direction.
#[test]
fn an_unreadable_sidecar_aborts_the_roll_instead_of_forfeiting_the_mint() {
    let _home = HomeSandbox::new();
    let name = "unreadable-sidecar";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    // A directory where the sidecar goes: reads fail with a non-NotFound
    // error on every platform, which is the shape of a transient fault.
    std::fs::create_dir(dir.join("session-token.json")).expect("block the sidecar path");
    let err = stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-next".to_string(),
            refresh_token: None,
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    );
    let err =
        err.expect_err("a roll that cannot read what it is about to overwrite must not proceed");
    // Pinned to the READ arm's context, not just "some error": a directory at
    // the sidecar path also fails the WRITE, so an any-error assert passed
    // against the unfixed code (verification fleet, round 3).
    assert!(
        format!("{err:#}").contains("before overwriting"),
        "the failure must come from the pre-overwrite read, not the later write: {err:#}"
    );
    assert!(
        !dir.join("session-token.static.json").exists(),
        "and no half-truth backup appears"
    );
}

/// An expired backup does not poison the slot: the next preserve REPLACES it
/// with the fresh mint being superseded. Left in place behind the bare
/// `exists()` idempotence guard, the dead file blocked every future mint from
/// preservation — re-mint, re-arm, and the fresh mint was destroyed on the
/// next roll with only the dead backup left to restore.
#[test]
fn a_fresh_mint_replaces_an_expired_backup_on_the_next_roll() {
    let _home = HomeSandbox::new();
    let name = "expired-backup-replaced";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    let expired = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-dead-m1".to_string(),
            refresh_token: None,
            expires_at: Some(now - 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&expired).expect("ser"),
    )
    .expect("write dead backup");
    // The fresh mint the operator just captured (flag was off, so no
    // with-backup write happened).
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-fresh-m2",
        now,
    )
    .expect("mint");

    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-rolled".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");

    let backup: ClaudeCredentials = serde_json::from_slice(
        &std::fs::read(dir.join("session-token.static.json")).expect("read backup"),
    )
    .expect("parse");
    assert_eq!(
        backup.access_token(),
        Some("sk-ant-oat01-fresh-m2"),
        "the fresh mint displaces the dead backup instead of dying behind it"
    );
}

/// A LIVE backup is not enough to stand — it must also be at least as FRESH
/// as the mint the roll is about to overwrite. The subtler variant of the
/// dead-slot failure: flag off, `clauth login --setup-token` writes the
/// sidecar alone, and "an existing backup is never replaced" let the next
/// roll destroy the fresh year-scale mint while preserving a stale
/// weeks-from-death one. A genuinely staler sidecar mint must NOT displace a
/// fresher backup, and repeated rolls (rolling content in the sidecar) must
/// touch nothing — the idempotence that made the old rule attractive, kept.
#[test]
fn a_fresher_sidecar_mint_upgrades_a_live_but_older_backup() {
    let _home = HomeSandbox::new();
    let name = "older-backup-upgraded";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    let mint = |token: &str, exp: i64| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at: Some(exp),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let roll = || {
        stamp_rolling_token(
            &crate::profile::ProfileName::from(name),
            &OAuthToken {
                access_token: "at-rolled".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            },
        )
        .expect("roll");
    };
    // Live but three days from death — the stale holder.
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&mint("sk-ant-oat01-stale-m1", now + 3 * 86_400_000))
            .expect("ser"),
    )
    .expect("write stale backup");
    // The fresh re-mint sits only in the sidecar (flag was off).
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-fresh-m2",
        now,
    )
    .expect("mint");
    roll();
    let read_backup = || -> ClaudeCredentials {
        serde_json::from_slice(
            &std::fs::read(dir.join("session-token.static.json")).expect("read backup"),
        )
        .expect("parse")
    };
    assert_eq!(
        read_backup().access_token(),
        Some("sk-ant-oat01-fresh-m2"),
        "the fresher mint displaces the live-but-older backup"
    );
    // A second roll sees rolling content in the sidecar: nothing to preserve,
    // the upgraded backup stands.
    roll();
    assert_eq!(read_backup().access_token(), Some("sk-ant-oat01-fresh-m2"));
    // And the comparison is not "sidecar always wins": a STALER mint placed
    // in the sidecar leaves a fresher live backup exactly where it is.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&mint("sk-ant-oat01-staler-m3", now + 86_400_000)).expect("ser"),
    )
    .expect("write staler sidecar mint");
    roll();
    assert_eq!(
        read_backup().access_token(),
        Some("sk-ant-oat01-fresh-m2"),
        "a staler sidecar mint never displaces a fresher live backup"
    );
}

/// The displaced-holder disposal rule matches `live_backup_bytes`: a slot
/// holder that never was a mint is quarantined as evidence before the mint
/// replaces it, while a dead mint is just a superseded credential and is
/// overwritten in place (the sibling tests above pin that half).
#[test]
fn preserve_quarantines_a_displaced_slot_holder_that_was_never_a_mint() {
    let _home = HomeSandbox::new();
    let name = "nonmint-slot-displaced";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec(&creds("at-pair", Some("rt-pair"))).expect("ser"),
    )
    .expect("write pair into the slot");
    write_session_token(
        &crate::profile::ProfileName::from(name),
        "sk-ant-oat01-genuine",
        now,
    )
    .expect("mint");
    stamp_rolling_token(
        &crate::profile::ProfileName::from(name),
        &OAuthToken {
            access_token: "at-rolled".to_string(),
            refresh_token: None,
            expires_at: Some(now + 8 * 3_600_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        },
    )
    .expect("roll");
    let backup: ClaudeCredentials = serde_json::from_slice(
        &std::fs::read(dir.join("session-token.static.json")).expect("read backup"),
    )
    .expect("parse");
    assert_eq!(
        backup.access_token(),
        Some("sk-ant-oat01-genuine"),
        "the mint takes the slot"
    );
    let quarantined = std::fs::read_dir(dir.join("quarantine"))
        .expect("quarantine dir")
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with(".session-token.static.json")
        });
    assert!(quarantined, "the displaced pair survives as evidence");
}

/// A backup inside Claude Code's own five-minute refresh window reads as
/// expired: CC refreshes a credential once it is inside five minutes of
/// expiry, and a refresh-less mint cannot answer that — restoring one
/// consumes the backup only to sign the session out moments later. Pins the
/// WINDOW itself, not just past-expiry (a zero grace leaves past-expiry
/// refusals intact and this test red).
#[test]
fn a_backup_inside_ccs_refresh_window_reads_as_expired() {
    let _home = HomeSandbox::new();
    let name = "window-backup";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    let closing = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-two-minutes-left".to_string(),
            refresh_token: None,
            expires_at: Some(now + 2 * 60 * 1000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&closing).expect("ser"),
    )
    .expect("write closing backup");
    assert!(
        !restore_static_mint(&crate::profile::ProfileName::from(name)).expect("restore verdict"),
        "two minutes of life is dead-on-arrival for a refresh-less mint"
    );
    assert!(
        dir.join("session-token.static.json").exists(),
        "refused like any expired mint: left in place, never quarantined"
    );
}

/// `restore_static_mint` overwrites the sidecar — and when the sidecar holds
/// a rotating pair (a mis-fill), that content is EVIDENCE, quarantined
/// exactly as the heal and CLI pre-clear paths quarantine it. This was the
/// one repair that destroyed the pair silently.
#[test]
fn restore_quarantines_a_misfilled_sidecar_before_overwriting_it() {
    let _home = HomeSandbox::new();
    let name = "restore-misfill-evidence";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let now = crate::usage::now_ms() as i64;
    let live_mint = ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-preserved".to_string(),
            refresh_token: None,
            expires_at: Some(now + 180 * 86_400_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:sessions:claude_code".to_string(),
            ]),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    std::fs::write(
        dir.join("session-token.static.json"),
        serde_json::to_vec_pretty(&live_mint).expect("ser"),
    )
    .expect("write backup");
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&creds("at-misfill", Some("rt-misfill"))).expect("ser"),
    )
    .expect("misfill");
    assert!(restore_static_mint(&crate::profile::ProfileName::from(name)).expect("restore"));
    let sidecar: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(dir.join("session-token.json")).expect("read"))
            .expect("parse");
    assert_eq!(sidecar.access_token(), Some("sk-ant-oat01-preserved"));
    let quarantined = std::fs::read_dir(dir.join("quarantine"))
        .expect("quarantine dir")
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with(".session-token.json")
        });
    assert!(
        quarantined,
        "the overwritten pair survives as evidence, same as every other repair path"
    );
}

// ── stale-config persist gate (lock-race row 3) ───────────────────────────────

/// The force-capture sink writes a whole profile, so it must not recreate the
/// directory of an active profile deleted by the CLI while a stale config held
/// the pre-delete snapshot. The live mirror file stays (the delete runs on a
/// config where the profile is not active), so the sink reaches its capture
/// branch rather than the absent-file skip.
#[test]
fn force_snapshot_does_not_resurrect_a_deleted_profile() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("gone".to_string(), None, None);
    profile.credentials = Some(creds("stored-access", Some("stored-refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    let mut config = AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![profile],
    };
    config.state.active_profile = Some("gone".into());
    config.state.profiles = vec!["gone".into()];
    crate::profile::save_app_state(&config.state).expect("persist state");

    // The leg's config is a snapshot taken BEFORE the delete.
    let mut stale = config.clone();

    let live = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&creds("relogin-access", Some("relogin-refresh"))).expect("ser"),
    )
    .expect("write live");

    // CLI account mutation: the delete's hold reads fresh disk state, where
    // `gone` is active, so it removes the live file; the answer covers that
    // login. Clearing the in-memory copy's marker does not reach that read.
    let mut disk = crate::profile::load_config().expect("load disk config");
    disk.state.active_profile = None;
    let guard = crate::runtime::RotationGuard::acquire(&crate::profile::ProfileName::from("gone"))
        .expect("rotation guard");
    crate::actions::delete_profile(
        &mut disk,
        &crate::profile::ProfileName::from("gone"),
        false,
        &guard,
        crate::actions::UnsavedLoginAnswer::Discard(crate::claude::live_file_fingerprint()),
    )
    .expect("delete");
    drop(guard);
    assert!(
        !crate::profile::profile_dir(&crate::profile::ProfileName::from("gone"))
            .expect("dir")
            .exists(),
        "fixture precondition: the delete removed the directory"
    );

    force_snapshot_active_credentials(&mut stale).expect("force snapshot");

    assert!(
        !crate::profile::profile_dir(&crate::profile::ProfileName::from("gone"))
            .expect("dir")
            .exists(),
        "a deleted profile's directory must not be resurrected by the capture sink"
    );
}

// ---------------------------------------------------------------------------
// Staged credential publishes. Every credential link is replaced by a rename
// over a staging sibling, so the live path is never absent between two calls
// and no staging file outlives the swap.
// ---------------------------------------------------------------------------

/// Names in `dir` that every tree walk skips by name (`watchdog::is_staging`).
/// One left behind is invisible to the mirror, so nothing ever collects it.
#[cfg(unix)]
fn staging_siblings(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.') && n.contains(".tmp."))
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
#[test]
fn a_credential_publish_repoints_the_live_link_and_strands_no_staging_file() {
    let _home = HomeSandbox::new();
    for name in ["from", "onto"] {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.credentials = Some(creds(&format!("{name}-access"), Some("refresh")));
        crate::profile::save_profile(&profile).expect("save profile");
    }
    let store = |name: &str| {
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
            .expect("dir")
            .join("credentials.json")
    };

    let live = claude_credentials_path().expect("creds path");
    let claude_home = live.parent().expect("parent").to_path_buf();
    fs::create_dir_all(&claude_home).expect("mkdir .claude");
    std::os::unix::fs::symlink(store("from"), &live).expect("seed the outgoing link");

    link_profile_credentials(&crate::profile::ProfileName::from("onto")).expect("publish");

    assert_eq!(
        fs::read_link(&live).expect("the live path is still a link"),
        store("onto"),
        "the publish repointed the live link at the incoming profile's store"
    );
    assert_eq!(
        staging_siblings(&claude_home),
        Vec::<String>::new(),
        "the staging sibling was renamed away rather than left in ~/.claude"
    );
}

/// A publish that cannot land leaves the destination exactly as it was and
/// takes its staging file with it. The unlink-then-create this replaced removed
/// the live path FIRST, so the same failure left it with nothing in it.
#[cfg(unix)]
#[test]
fn a_failed_credential_publish_keeps_the_destination_and_strands_nothing() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("onto".to_string(), None, None);
    profile.credentials = Some(creds("onto-access", Some("refresh")));
    crate::profile::save_profile(&profile).expect("save profile");

    let live = claude_credentials_path().expect("creds path");
    let claude_home = live.parent().expect("parent").to_path_buf();
    // A directory at the live path refuses the rename on every platform, which
    // fails the swap itself rather than its staging — the half under test.
    fs::create_dir_all(&live).expect("mkdir a destination no rename can replace");

    let err = force_link_profile_credentials(&crate::profile::ProfileName::from("onto"))
        .expect_err("the publish must fail");
    assert!(
        format!("{err:#}").contains("failed to publish"),
        "the error names the publish that failed: {err:#}"
    );
    assert!(
        live.is_dir(),
        "a failed publish leaves the destination untouched"
    );
    assert_eq!(
        staging_siblings(&claude_home),
        Vec::<String>::new(),
        "the staging file is cleaned up on the failure arm"
    );
}

/// A read-only destination refuses the rename with os error 5, where the
/// unlink this publish replaced cleared the attribute on its way past. Windows
/// only: on unix a rename answers to the DIRECTORY's permissions, so the
/// attribute on the destination changes nothing and there is no failure to
/// clear. Plain tempdir rather than `HomeSandbox`, because home resolution on
/// Windows ignores the env vars that sandbox pins.
#[cfg(windows)]
#[test]
fn a_publish_clears_a_read_only_destination() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let target = tmp.path().join("store.json");
    let link = tmp.path().join(".credentials.json");
    fs::write(&target, b"{}").expect("write the incoming store");
    fs::write(&link, b"old").expect("write the live path");
    let mut perms = fs::metadata(&link).expect("live metadata").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&link, perms).expect("mark the live path read-only");

    publish_credential_link(&link, &target).expect("the publish clears the attribute and lands");

    assert_eq!(
        fs::read(&link).expect("read the live path"),
        b"{}",
        "the live path resolves to the incoming store"
    );
}

/// The carry's deciding rule: the item's login is adopted when its expiry
/// strictly beats the store's, whatever top-level keys either side carries —
/// the org-scoped `organizationUuid` anchor the carry used to consult is
/// dropped, since no real blob holds one and the gate answered the org
/// question, never the account one. Pinned on every platform because the fn
/// is pure; the gated carry that consults it is macOS-only.
#[test]
fn the_carry_prefers_the_item_when_its_login_expires_later() {
    let item = |expires: i64, org: Option<&str>| {
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": "item-access",
                "refreshToken": "item-refresh",
                "expiresAt": expires,
            },
            "organizationUuid": org,
        })
    };
    let store = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "store-access",
            "refreshToken": "store-refresh",
            "expiresAt": 1000,
        },
        "organizationUuid": "org-store",
    });

    // The real-blob shape the old gate never fired on: no anchor on the item.
    assert!(item_login_outranks_store(&item(2000, None), Some(&store)));
    // A differing anchor used to refuse; it is gone from the deciding path,
    // so expiry alone admits this cross-member CC-refreshed item.
    assert!(item_login_outranks_store(
        &item(2000, Some("org-other")),
        Some(&store)
    ));
    // The same-account rescue the carry exists for keeps working.
    assert!(item_login_outranks_store(
        &item(2000, Some("org-store")),
        Some(&store)
    ));
}

#[test]
fn the_carry_keeps_the_store_when_the_item_is_stale_or_tied() {
    let stale_item = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "item-access",
            "refreshToken": "item-refresh",
            "expiresAt": 500,
        },
    });
    let tied_item = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "item-access",
            "refreshToken": "item-refresh",
            "expiresAt": 1000,
        },
    });
    let store = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "store-access",
            "refreshToken": "store-refresh",
            "expiresAt": 1000,
        },
    });
    assert!(!item_login_outranks_store(&stale_item, Some(&store)));
    // The `<=` boundary: a tie keeps the store, the carry must not revert it.
    assert!(!item_login_outranks_store(&tied_item, Some(&store)));
}

#[test]
fn the_carry_adopts_the_item_when_the_store_holds_no_expiry() {
    let item = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "item-access",
            "refreshToken": "item-refresh",
            "expiresAt": 2000,
        },
    });
    // An absent or torn store reads as holding no expiry, which the item's
    // live pair beats — the rescue direction, never a skip.
    assert!(item_login_outranks_store(&item, None));
    assert!(item_login_outranks_store(
        &item,
        Some(&serde_json::json!({"torn": true}))
    ));
}

#[test]
fn the_carry_never_adopts_an_item_holding_no_expiry() {
    let store = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "store-access",
            "refreshToken": "store-refresh",
            "expiresAt": 1000,
        },
    });
    let no_expiry = serde_json::json!({
        "claudeAiOauth": {"accessToken": "item-access", "refreshToken": "item-refresh"},
    });
    assert!(!item_login_outranks_store(&no_expiry, Some(&store)));
    let no_login = serde_json::json!({"mcpOAuth": {}});
    assert!(!item_login_outranks_store(&no_login, Some(&store)));
}

/// The namespaced service name is exactly what Claude Code computes for a
/// config dir — the bare service, a `-`, then the first 8 hex chars of the
/// SHA-256 of the dir's path string — pinned against literal digests so the
/// hashed INPUT (the path string, not its bytes-with-NUL or `Debug` form),
/// the slice width, and the prefix literal cannot drift. Pure and
/// cross-platform: the macOS module that shells out against the name compiles
/// nowhere else, so this is the suite that pins the rule (the
/// `item_login_outranks_store` split).
#[test]
fn namespaced_keychain_service_hashes_the_dir_path() {
    assert_eq!(
        namespaced_keychain_service(Path::new("/tmp/clauth-name-fixture")),
        "Claude Code-credentials-c56fc9bd"
    );
    assert_eq!(
        namespaced_keychain_service(Path::new("/tmp/second-fixture-dir")),
        "Claude Code-credentials-761072a6"
    );
}

/// Every config dir gets its own service, and none of them is the bare item a
/// global `claude` reads: the stale-runtime GC's delete guard admits only that
/// shape, so the naming rule must never produce anything else.
#[test]
fn namespaced_keychain_service_is_dir_specific_and_never_bare() {
    let one = namespaced_keychain_service(Path::new("/one"));
    let two = namespaced_keychain_service(Path::new("/two"));
    assert_ne!(one, two);
    for name in [&one, &two] {
        assert_eq!(
            name.strip_prefix("Claude Code-credentials-")
                .expect("namespaced service")
                .len(),
            8,
            "the suffix is the 8-hex sha256 slice: {name}"
        );
        assert_ne!(*name, "Claude Code-credentials", "never the bare item");
    }
}

/// The delete-side guard: only the bare service plus a `-` and EXACTLY eight
/// hex digits names a per-config-dir item. Everything else is refused — the
/// bare item itself (the operator's global login, which no GC path may touch)
/// most importantly, and a short, long or non-hex suffix beside it, so a
/// caller passing a hand-built name cannot reach an item it cannot explain.
#[test]
fn is_namespaced_keychain_service_admits_only_suffixed_hex() {
    assert!(is_namespaced_keychain_service(
        "Claude Code-credentials-c56fc9bd"
    ));
    assert!(!is_namespaced_keychain_service("Claude Code-credentials"));
    assert!(!is_namespaced_keychain_service("Claude Code-credentials-"));
    assert!(!is_namespaced_keychain_service(
        "Claude Code-credentials-c56fc9b"
    ));
    assert!(!is_namespaced_keychain_service(
        "Claude Code-credentials-c56fc9bd0"
    ));
    assert!(!is_namespaced_keychain_service(
        "Claude Code-credentials-c56fc9zz"
    ));
    // The naming rule emits lowercase only (node's toString('hex') and Rust's
    // {:02x} alike), so an uppercase twin is a hand-built name, not one the
    // rule produced — the delete-side guard refuses it.
    assert!(!is_namespaced_keychain_service(
        "Claude Code-credentials-C56FC9BD"
    ));
    assert!(!is_namespaced_keychain_service("something-else"));
}

/// The census decision over one `security dump-keychain`-shaped text: only a
/// NAMESPACED service that no live dir explains is collected. The bare item a
/// global `claude` reads, a non-namespaced name, a `<NULL>` value and the
/// account attribute (0x08) never are — and neither is a service a live dir
/// derives. PURE over text so the decision is pinned on every platform; the
/// `security` I/O it feeds is macOS-only (`keychain::census_namespaced_items`).
#[test]
fn the_census_spares_a_foreign_namespaced_item() {
    let dump = "    0x00000007 <blob>=\"Claude Code-credentials-deadbeef\"\n";

    assert!(
        census_orphan_keychain_services(
            dump,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
        )
        .is_empty(),
        "shape alone must not authorize deleting a foreign CLAUDE_CONFIG_DIR item"
    );
}

#[test]
fn the_census_collects_only_owned_namespaced_services_no_live_dir_explains() {
    let live = std::collections::BTreeSet::from(["Claude Code-credentials-c56fc9bd".to_string()]);
    let owned = std::collections::BTreeSet::from([
        "Claude Code-credentials-c56fc9bd".to_string(),
        "Claude Code-credentials-deadbeef".to_string(),
    ]);
    let dump = "\
keychain: \"/Users/u/Library/Keychains/login.keychain-db\"
version: 512
class: \"genp\"
attributes:
    0x00000007 <blob>=\"Claude Code-credentials-c56fc9bd\"
    0x00000008 <blob>=0x757775636C78786479  \"uwuclxdy\"
class: \"genp\"
attributes:
    0x00000007 <blob>=\"Claude Code-credentials-deadbeef\"
class: \"genp\"
attributes:
    0x00000007 <blob>=\"Claude Code-credentials\"
class: \"genp\"
attributes:
    0x00000007 <blob>=<NULL>
class: \"genp\"
attributes:
    0x00000007 <blob>=\"clauth-test-1234\"
";
    assert_eq!(
        census_orphan_keychain_services(dump, &live, &owned),
        vec!["Claude Code-credentials-deadbeef".to_string()],
        "exactly the owned namespaced service no live dir explains"
    );
    assert_eq!(
        census_orphan_keychain_services(dump, &std::collections::BTreeSet::new(), &owned,).len(),
        2,
        "an empty live set collects every ledgered namespaced service in the dump"
    );
    assert!(
        census_orphan_keychain_services(
            "    0x00000007 <blob>=\"Claude Code-credentials-c56fc9bd\"\n",
            &live,
            &owned,
        )
        .is_empty(),
        "a dump naming only a live dir's service collects nothing"
    );
}

#[test]
fn the_census_parses_the_real_hex_dump_form() {
    let service = "Claude Code-credentials-deadbeef";
    let owned = std::collections::BTreeSet::from([service.to_string()]);
    let dump = "    0x00000007 <blob>=0x436c6175646520436f64652d63726564656e7469616c732d6465616462656566  \"Claude Code-credentials-deadbeef\"\n";

    assert_eq!(
        census_orphan_keychain_services(dump, &std::collections::BTreeSet::new(), &owned),
        vec![service.to_string()],
        "the quoted service after a real hex value is still the service attribute"
    );
}

/// The shared salvage-then-delete ordering, pure over injected legs: readable
/// bytes are quarantined BEFORE the delete, a refused or failed salvage is
/// named rather than fabricated as success (and the delete still lands), and
/// the delete-side shape guard refuses a service the naming rule could not
/// produce. The real `/usr/bin/security` legs compile on macOS alone; this
/// pins the ordering every platform runs.
#[test]
fn the_namespaced_delete_salvages_readable_bytes_before_delete() {
    let order = std::cell::RefCell::new(Vec::new());
    let preserved = PathBuf::from("/sandbox/keychain-quarantine/item.json");
    let result = salvage_delete_namespaced_item_with(
        "Claude Code-credentials-deadbeef",
        "test-account",
        |_, _| {
            order.borrow_mut().push("read");
            Ok(Some("raw credential bytes".to_string()))
        },
        |_, raw| {
            order.borrow_mut().push("quarantine");
            assert_eq!(raw, "raw credential bytes");
            Ok(preserved.clone())
        },
        |_, raw| {
            order.borrow_mut().push("hand back");
            assert_eq!(raw, Some("raw credential bytes"));
            Ok(())
        },
        |_, _| {
            order.borrow_mut().push("delete");
            Ok(())
        },
    )
    .expect("collect ledgered item");

    assert!(
        matches!(result, SalvageOutcome::Preserved(path) if path == preserved),
        "the collection reports the landed salvage"
    );
    assert_eq!(
        order.into_inner(),
        vec!["read", "quarantine", "hand back", "delete"],
        "readable bytes are preserved and handed back before the destructive call"
    );

    // Logins that could not be saved, or not even read, keep the item: it may
    // be the only copy.
    for read in [Some("raw credential bytes"), None] {
        assert!(
            salvage_delete_namespaced_item_with(
                "Claude Code-credentials-deadbeef",
                "test-account",
                |_, _| match read {
                    Some(raw) => Ok(Some(raw.to_string())),
                    None => anyhow::bail!("read refused"),
                },
                |_, _| Ok(preserved.clone()),
                |_, raw| {
                    assert_eq!(raw, read);
                    anyhow::bail!("the item still owes its logins")
                },
                |_, _| unreachable!("the delete never runs over unsaved logins"),
            )
            .is_err(),
            "a refused hand-back refuses the collection of {read:?}"
        );
    }

    // A refused read over an item that owes nothing is named and the delete
    // still lands — never fabricated success, never a skipped collection.
    let failed = salvage_delete_namespaced_item_with(
        "Claude Code-credentials-deadbeef",
        "test-account",
        |_, _| anyhow::bail!("read refused"),
        |_, _| unreachable!("no bytes to quarantine after a refused read"),
        |_, _| Ok(()),
        |_, _| Ok(()),
    )
    .expect("the delete still runs after a refused read");
    let tail = salvage_tail(&failed);
    assert!(
        matches!(failed, SalvageOutcome::Failed(_)),
        "a refused read reports a failed salvage: {tail}"
    );
    assert!(
        tail.contains("could not be preserved first") && tail.contains("interaction prompt"),
        "the operator-visible tail names the refusal class without claiming a prompt always \
         appears: {tail}"
    );

    // The delete-side shape guard runs before any leg.
    assert!(
        salvage_delete_namespaced_item_with(
            "Claude Code-credentials",
            "test-account",
            |_, _| unreachable!("the shape guard refuses before the read"),
            |_, _| unreachable!("the shape guard refuses before the quarantine"),
            |_, _| unreachable!("the shape guard refuses before the hand-back"),
            |_, _| unreachable!("the shape guard refuses before the delete"),
        )
        .is_err(),
        "a service the naming rule could not produce is refused, legs untouched"
    );
}

/// The `security` exit-code classification, pinned by exact variant: 36 is
/// the one transient this codebase has measured (a locked keychain over a
/// context that cannot show a prompt), 44 the read leg's existing "absent"
/// tolerance, and everything else — 51, the KC-8 write-suppression fixture,
/// included — stays unclassified, because transient-or-not is unmeasured for
/// it. PURE and cross-platform: the macOS module that shells out consumes it,
/// the same split every keychain decision here takes.
#[test]
fn classify_security_exit_names_the_measured_codes() {
    assert_eq!(
        classify_security_exit(36),
        SecurityExitClass::InteractionNotAllowed
    );
    assert_eq!(classify_security_exit(44), SecurityExitClass::ItemNotFound);
    assert_eq!(classify_security_exit(51), SecurityExitClass::Unclassified);
    assert_eq!(classify_security_exit(0), SecurityExitClass::Unclassified);
    assert_eq!(classify_security_exit(128), SecurityExitClass::Unclassified);
}

/// The locked-keychain cause is a HARDCODED literal keyed on the classified
/// code, never the tool's stderr: the write arm must keep its suppression (a
/// write's stderr can echo the value being written, GH #66), so the one code
/// whose diagnostic lives in exactly those withheld bytes gets its cause
/// named by the classification instead. No other class claims a cause —
/// nothing is measured about them worth asserting.
#[test]
fn the_locked_keychain_cause_is_a_hardcoded_literal() {
    assert_eq!(
        SecurityExitClass::InteractionNotAllowed.cause(),
        Some(
            "the keychain is locked or cannot show a prompt (errSecInteractionNotAllowed). It \
             clears once the keychain is unlocked. Retry once it has"
        )
    );
    assert_eq!(SecurityExitClass::ItemNotFound.cause(), None);
    assert_eq!(SecurityExitClass::Unclassified.cause(), None);
}

/// The sign-out's failed-read branch deletes the item whole — its most
/// destructive arm — and a locked keychain's read says nothing about the
/// item's bytes, so it must not read as empty: that exact shape deleted a
/// live login in the field (2026-09-12, an ssh session's exit 36 reaching the
/// delete). Only the classified transient skips the delete; every other
/// failed read keeps the documented degrade (delete, quarantining whatever
/// bytes the read brought back).
#[test]
fn the_sign_out_skips_its_destructive_read_degrade_only_over_a_locked_keychain() {
    assert!(!failed_read_degrades_to_delete(
        SecurityExitClass::InteractionNotAllowed
    ));
    assert!(failed_read_degrades_to_delete(
        SecurityExitClass::ItemNotFound
    ));
    assert!(failed_read_degrades_to_delete(
        SecurityExitClass::Unclassified
    ));
}

/// The model read the start walk's per-member demand draws from: the runtime
/// overlay's top-level `model`, the `fallbackModel` array (non-string entries
/// skipped), then the subagent env key, each in its own slot. A profile with no
/// `[models] default` (and no subagent) drops the base model knobs — the
/// overlay removes them — so no model comes from that source: the demand
/// follows the session, not the global live settings.
#[test]
fn runtime_model_sources_read_the_runtime_models_and_drop_a_missing_default() {
    let _home = HomeSandbox::new();
    let base = claude_settings_path().expect("settings path");
    fs::create_dir_all(base.parent().expect("parent")).expect("mkdir ~/.claude");
    fs::write(
        &base,
        r#"{"fallbackModel":["claude-sonnet-5",7,null,"haiku"]}"#,
    )
    .expect("seed base settings");

    let mut profile = crate::profile::Profile::new("p".to_string(), None, None);
    profile.models.default = Some("opus".to_string());
    profile.models.subagent = Some("claude-haiku-4-5".to_string());
    // clauth writes the model and subagent into the live file, so a member
    // without the rows drops them.
    apply_profile_to_claude_settings(&profile, &[]).expect("live apply");
    let src = runtime_model_sources(Some(base.as_path()), &profile, &[]);
    assert_eq!(src.model.as_deref(), Some("opus"));
    assert_eq!(
        src.fallbacks,
        Some(vec!["claude-sonnet-5".to_owned(), "haiku".to_owned()])
    );
    assert_eq!(src.env_subagent.as_deref(), Some("claude-haiku-4-5"));
    assert_eq!(src.env_anthropic, None);

    let no_default = crate::profile::Profile::new("p".to_string(), None, None);
    let src = runtime_model_sources(Some(base.as_path()), &no_default, &[]);
    assert_eq!(
        src.model, None,
        "no [models] default drops the base model knob"
    );
    assert_eq!(
        src.fallbacks,
        Some(vec!["claude-sonnet-5".to_owned(), "haiku".to_owned()])
    );
    assert_eq!(src.env_subagent, None);

    let empty = runtime_model_sources(None, &no_default, &[]);
    assert!(empty.model.is_none() && empty.fallbacks.is_none());
}

// ── a refused runtime build keeps the member's own model rows ──────────────

/// The global model values a shared build reads off the live file, one per
/// slot the demand draws from: a torn record cannot judge any of them
/// clauth's, so none may reach the refused overlay.
const GLOBAL_MODEL_VALUES: &str = r#"{
  "model": "global-model",
  "advisorModel": "global-advisor",
  "agent": "global-agent",
  "fallbackModel": ["global-fallback"],
  "env": {
    "ANTHROPIC_MODEL": "global-env-model",
    "CLAUDE_CODE_SUBAGENT_MODEL": "global-subagent",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "global-opus",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "global-haiku",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "global-sonnet",
    "ANTHROPIC_DEFAULT_FABLE_MODEL": "global-fable",
    "CLAUDE_CODE_DISABLE_ADVISOR_TOOL": "1"
  }
}"#;

/// A member with its own `[models]` and `[env]` rows that leaves unset model
/// keys `GLOBAL_MODEL_VALUES` holds, so a torn record refuses its shared build.
fn member_with_own_rows() -> Profile {
    let mut profile = Profile::new("member".to_string(), None, None);
    profile.models.default = Some("member-default".to_string());
    profile.models.subagent = Some("member-subagent".to_string());
    profile.models.opus = Some("member-opus".to_string());
    profile.env.insert(
        "ANTHROPIC_MODEL".to_string(),
        "member-env-model".to_string(),
    );
    profile
}

/// The refused overlay is the isolated build of the same member on every
/// field `RuntimeModelSources` holds, so a leaked global value cannot hide
/// behind a matching headline.
fn assert_overlay_is_the_isolated_build(refused: &RuntimeModelSources, member: &Profile) {
    let isolated = runtime_model_sources(None, member, &[]);
    let RuntimeModelSources {
        model,
        agent,
        fallbacks,
        advisor,
        env_anthropic,
        env_subagent,
        env_disable_advisor,
        env_opus,
        env_sonnet,
        env_haiku,
        env_fable,
    } = refused;
    assert_eq!(*model, isolated.model);
    assert_eq!(*agent, isolated.agent);
    assert_eq!(*fallbacks, isolated.fallbacks);
    assert_eq!(*advisor, isolated.advisor);
    assert_eq!(*env_anthropic, isolated.env_anthropic);
    assert_eq!(*env_subagent, isolated.env_subagent);
    assert_eq!(*env_disable_advisor, isolated.env_disable_advisor);
    assert_eq!(*env_opus, isolated.env_opus);
    assert_eq!(*env_sonnet, isolated.env_sonnet);
    assert_eq!(*env_haiku, isolated.env_haiku);
    assert_eq!(*env_fable, isolated.env_fable);
}

/// A torn record refuses the shared launch build while the demand's overlay
/// keeps the member's own `[models]`/`[env]` rows and no global value.
#[test]
fn a_refused_overlay_falls_back_to_the_members_own_model_rows() {
    let _home = HomeSandbox::new();
    seed_live_settings(GLOBAL_MODEL_VALUES);
    atomic_write_600(&saved_base_env_record(), r#"{"models":"sk-saved-secret""#)
        .expect("seed a torn record");
    let member = member_with_own_rows();

    let error = build_runtime_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    )
    .expect_err("the shared launch build still refuses");
    assert!(
        format!("{error:#}").contains("base-env.json"),
        "names the record: {error:#}"
    );

    let refused = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(
        refused.model.as_deref(),
        Some("member-default"),
        "the member's own default, never the empty overlay"
    );
    assert_eq!(refused.agent, None, "the global agent is not judged");
    assert_eq!(
        refused.fallbacks, None,
        "the global fallback list is not judged"
    );
    assert_eq!(
        refused.advisor, None,
        "the global advisorModel is not judged"
    );
    assert_eq!(
        refused.env_anthropic.as_deref(),
        Some("member-env-model"),
        "the member's own [env] model key"
    );
    assert_eq!(
        refused.env_subagent.as_deref(),
        Some("member-subagent"),
        "the member's own [models] subagent row"
    );
    assert_eq!(
        refused.env_opus.as_deref(),
        Some("member-opus"),
        "the member's own alias remap row"
    );
    assert_eq!(refused.env_disable_advisor, None);
    assert_eq!(refused.env_sonnet, None);
    assert_eq!(refused.env_haiku, None, "the global env model key");
    assert_eq!(refused.env_fable, None);
    assert_overlay_is_the_isolated_build(&refused, &member);
}

/// An IO fault on the record (a directory at its path) reaches the same
/// fallback as a torn one.
#[test]
fn an_unreadable_record_falls_back_to_the_isolated_overlay() {
    let _home = HomeSandbox::new();
    seed_live_settings(GLOBAL_MODEL_VALUES);
    fs::create_dir_all(saved_base_env_record()).expect("a directory at the record path");
    let member = member_with_own_rows();

    build_runtime_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    )
    .expect_err("an unreadable record still refuses the shared build");
    let refused = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(refused.model.as_deref(), Some("member-default"));
    assert_eq!(refused.advisor, None);
    assert_overlay_is_the_isolated_build(&refused, &member);
}

/// A record naming a version this clauth does not read reaches the same
/// fallback.
#[test]
fn a_record_naming_another_version_falls_back_to_the_isolated_overlay() {
    let _home = HomeSandbox::new();
    seed_live_settings(GLOBAL_MODEL_VALUES);
    atomic_write_600(&saved_base_env_record(), r#"{"v":99,"keys":{}}"#)
        .expect("seed a record of another version");
    let member = member_with_own_rows();

    build_runtime_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    )
    .expect_err("a record of another version still refuses the shared build");
    let refused = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(refused.model.as_deref(), Some("member-default"));
    assert_eq!(refused.advisor, None);
    assert_overlay_is_the_isolated_build(&refused, &member);
}

/// A build that refuses on the live settings file itself, not the record,
/// reaches the same fallback: the demand still carries the member's own rows.
#[test]
fn a_torn_live_settings_file_falls_back_to_the_isolated_overlay() {
    let _home = HomeSandbox::new();
    seed_live_settings(r#"{"model": "#);
    let member = member_with_own_rows();

    build_runtime_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    )
    .expect_err("a torn live settings file refuses the shared build");
    let refused = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(refused.model.as_deref(), Some("member-default"));
    assert_overlay_is_the_isolated_build(&refused, &member);
}

/// A record that reads fine keeps the shared overlay for the same member: the
/// global `advisorModel` the record does not judge clauth's still counts,
/// beside the member's own rows.
#[test]
fn a_record_that_reads_fine_keeps_the_shared_overlays_global_values() {
    let _home = HomeSandbox::new();
    seed_live_settings(GLOBAL_MODEL_VALUES);
    atomic_write_600(
        &saved_base_env_record(),
        serde_json::to_vec(&SavedBaseEnv::default()).expect("ser"),
    )
    .expect("seed a record that reads");
    let member = member_with_own_rows();

    let overlay = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(overlay.model.as_deref(), Some("member-default"));
    assert_eq!(
        overlay.advisor.as_deref(),
        Some("global-advisor"),
        "the global advisorModel the record does not judge clauth's stays"
    );
    assert_eq!(overlay.agent.as_deref(), Some("global-agent"));
    assert_eq!(overlay.fallbacks, Some(vec!["global-fallback".to_owned()]));
    assert_eq!(
        overlay.env_anthropic.as_deref(),
        Some("member-env-model"),
        "the member's own [env] row wins over the global one"
    );
    assert_eq!(
        overlay.env_haiku.as_deref(),
        Some("global-haiku"),
        "a global model env key the record does not judge clauth's stays"
    );
    assert_eq!(overlay.env_disable_advisor.as_deref(), Some("1"));
    assert_eq!(
        overlay.env_subagent.as_deref(),
        Some("member-subagent"),
        "the member's own row"
    );
}

/// A refused shared build whose fallback build fails too — the base-less build
/// cannot resolve its `apiKeyHelper` exe — keeps the empty overlay, with no
/// panic: the arm the fallback's own failure reaches.
#[test]
fn a_refused_overlay_whose_fallback_build_fails_too_stays_empty() {
    let home = HomeSandbox::new();
    seed_live_settings(GLOBAL_MODEL_VALUES);
    atomic_write_600(&saved_base_env_record(), r#"{"models":"sk-saved-secret""#)
        .expect("seed a torn record");
    let mut member = member_with_own_rows();
    member.api_key = Some("sk-ant-api03-fallback-fails".to_string());
    let fault = FailApiKeyHelperExe::new(&home);

    let error = build_runtime_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    )
    .expect_err("the shared launch build still refuses");
    assert!(
        format!("{error:#}").contains("base-env.json"),
        "the shared refusal is the torn record, not the armed fault: {error:#}"
    );
    build_claude_settings_json(None, &member, &[])
        .expect_err("the base-less build fails while the fault is armed");
    build_claude_settings_json(None, &Profile::new("keyless".to_string(), None, None), &[])
        .expect("a member with no api key never reaches the helper's exe");

    let refused = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    let RuntimeModelSources {
        model,
        agent,
        fallbacks,
        advisor,
        env_anthropic,
        env_subagent,
        env_disable_advisor,
        env_opus,
        env_sonnet,
        env_haiku,
        env_fable,
    } = refused;
    assert_eq!(model, None);
    assert_eq!(agent, None);
    assert_eq!(fallbacks, None);
    assert_eq!(advisor, None);
    assert_eq!(env_anthropic, None);
    assert_eq!(env_subagent, None);
    assert_eq!(env_disable_advisor, None);
    assert_eq!(env_opus, None);
    assert_eq!(env_sonnet, None);
    assert_eq!(env_haiku, None);
    assert_eq!(env_fable, None);

    drop(fault);
    assert_eq!(
        runtime_model_sources(
            Some(&claude_settings_path().expect("settings path")),
            &member,
            &[],
        )
        .model
        .as_deref(),
        Some("member-default"),
        "the same refused call falls back to the member's own rows once the fault is gone"
    );
}

// ── preserve_non_login_keys: every non-login key stays with its account ─────

fn mint_for(name: &str) -> String {
    format!("sk-ant-oat01-{name}-{}", "m".repeat(40))
}

/// A synthetic design login, the shape Claude Code stores under `designOauth`.
fn design_login() -> serde_json::Value {
    serde_json::json!({
        "accessToken": "mock-design-access",
        "refreshToken": "mock-design-refresh",
        "expiresAt": 4_102_444_800_000_i64,
        "scopes": ["user:design"],
        "clientId": "mock-design-client"
    })
}

/// Seed static-token accounts: a sidecar each and no `credentials.json`, the
/// roster on disk with `active` active, and profiles.toml's
/// `preserve_non_login_keys` as given (`None` leaves the key out of the file,
/// which reads as on).
fn seed_static_token_accounts(names: &[&str], active: &str, preserve: Option<bool>) {
    let state = crate::profile::AppState {
        profiles: names.iter().map(|n| (*n).into()).collect(),
        active_profile: Some(active.into()),
        preserve_non_login_keys: preserve.unwrap_or(true),
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");
    for name in names {
        crate::profile::save_profile(&crate::profile::Profile::new(name.to_string(), None, None))
            .expect("save profile");
        write_session_token(
            &crate::profile::ProfileName::from(*name),
            &mint_for(name),
            crate::usage::now_ms() as i64,
        )
        .expect("mint");
    }
}

fn sidecar_of(name: &str) -> std::path::PathBuf {
    crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
        .expect("profile dir")
        .join("session-token.json")
}

fn store_of(name: &str) -> std::path::PathBuf {
    crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
        .expect("profile dir")
        .join("credentials.json")
}

fn read_value(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).expect("read")).expect("parse")
}

fn write_value(path: &std::path::Path, value: &serde_json::Value) {
    fs::write(path, serde_json::to_vec_pretty(value).expect("ser")).expect("write");
}

/// Claude Code saving its credential store the way 2.1.28x does: a staged file
/// renamed over the path, which replaces clauth's symlink with a regular file.
#[cfg(unix)]
fn claude_code_saves(live: &serde_json::Value) {
    let path = claude_credentials_path().expect("creds path");
    let staged = path.with_extension("staged");
    write_value(&staged, live);
    fs::rename(&staged, &path).expect("rename over the link");
    assert!(
        !path
            .symlink_metadata()
            .expect("stat")
            .file_type()
            .is_symlink(),
        "the fixture must leave the regular file Claude Code leaves"
    );
}

/// Link `active` live, then run `/design-login` on it: Claude Code adds
/// `designOauth` (and here an MCP login) beside the login it read.
#[cfg(unix)]
fn design_login_on_the_live_slot(active: &str) {
    force_link_profile_credentials(&crate::profile::ProfileName::from(active))
        .expect("link active");
    let mut live = read_value(&claude_credentials_path().expect("creds path"));
    live["designOauth"] = design_login();
    live["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    claude_code_saves(&live);
}

#[cfg(unix)]
fn switch_to(name: &str) {
    let handle = std::sync::Arc::new(crate::lockorder::RankedMutex::new(
        crate::profile::load_config().expect("load config"),
    ));
    crate::actions::switch_profile(&handle, &name.into()).expect("switch");
}

/// A rotating pair of ANOTHER account landed in the sidecar, with that account's
/// identity keys and a design login beside it: the shape heal and restore
/// quarantine as evidence.
fn misfill_of_another_account() -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "other-account-access",
            "refreshToken": "other-account-refresh",
            "scopes": ["user:inference", "user:profile"]
        },
        "organizationUuid": "other-org",
        "trustedDeviceToken": "other-device",
        "enterpriseGateway": { "url": "https://gw.example", "jwt": "other-jwt" },
        // Fresher than `design_login()`, and an MCP login no store holds: only
        // the mis-fill exclusion keeps these out, not the freshness rule.
        "designOauth": { "accessToken": "other-design", "expiresAt": 4_102_444_900_000_i64 },
        "mcpOAuth": { "other-server": { "accessToken": "other-mcp" } }
    })
}

/// The switch itself, through the path the CLI, the TUI and the daemon take, on
/// a host where every account is a static token: the design login stays with
/// the account it was made on, in that account's own sidecar, and comes back
/// when the operator switches back. Only the MCP logins cross, as the carry
/// always had them.
#[cfg(unix)]
#[test]
fn a_switch_keeps_the_design_login_with_the_account_it_was_made_on() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "a", None);
    design_login_on_the_live_slot("a");

    switch_to("b");

    assert_eq!(
        read_value(&sidecar_of("a"))["designOauth"],
        design_login(),
        "the switch-away synced a's design login into a's own sidecar"
    );
    assert_eq!(
        read_value(&sidecar_of("a"))["claudeAiOauth"]["accessToken"],
        mint_for("a"),
        "and left a's static token as it was"
    );
    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("b"));
    assert!(
        live.get("designOauth").is_none(),
        "a design login does not follow the switch"
    );
    assert_eq!(
        live["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP logins do, into b's sidecar too"
    );

    switch_to("a");

    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(
        live["designOauth"],
        design_login(),
        "switching back puts a's design login live again"
    );
    assert_eq!(
        live["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "and a's MCP login with it"
    );
}

/// The state #95 reports: the live slot is a regular file holding the active
/// sidecar's own login plus `designOauth`, which no store holds. The daemon's and the TUI's boot relink
/// (`link_profile_credentials` on the active profile) replaced that file with
/// the symlink and lost the design login with no switch at all.
#[cfg(unix)]
#[test]
fn the_boot_relink_keeps_a_design_login_only_the_live_file_holds() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "a", None);
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let mut live = read_value(&sidecar_of("a"));
    live["designOauth"] = design_login();
    claude_code_saves(&live);
    assert!(
        read_value(&sidecar_of("a")).get("designOauth").is_none(),
        "the fixture starts with the design login in the live file alone"
    );

    link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("boot relink");

    let path = claude_credentials_path().expect("creds path");
    assert!(
        path.symlink_metadata()
            .expect("stat")
            .file_type()
            .is_symlink(),
        "the relink still puts clauth's link back"
    );
    let after = read_value(&path);
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(
        after["designOauth"],
        design_login(),
        "the design login survives the boot relink, now in a's sidecar"
    );
}

/// An account whose store is `credentials.json`: the switch-away snapshot
/// captured the login alone, so a key only the live file held was dropped with
/// it. Now every non-login key lands in the account's store, an unknown one
/// included, and none of it reaches the incoming account.
#[cfg(unix)]
#[test]
fn a_switch_away_keeps_every_key_only_the_live_file_holds_in_an_oauth_store() {
    let _home = HomeSandbox::new();
    for (name, access) in [("a", "a-access"), ("b", "b-access")] {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.credentials = Some(creds(access, Some(&format!("{name}-refresh"))));
        crate::profile::save_profile(&profile).expect("save profile");
    }
    let state = crate::profile::AppState {
        profiles: vec!["a".into(), "b".into()],
        active_profile: Some("a".into()),
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let mut live = read_value(&store_of("a"));
    live["designOauth"] = design_login();
    live["aKeyClaudeCodeAddsLater"] = serde_json::json!({ "v": 1 });
    claude_code_saves(&live);

    switch_to("b");

    let a = read_value(&store_of("a"));
    assert_eq!(a["claudeAiOauth"]["accessToken"], "a-access");
    assert_eq!(a["designOauth"], design_login());
    assert_eq!(
        a["aKeyClaudeCodeAddsLater"]["v"], 1,
        "an unmodelled key the live file alone held is kept with its account"
    );
    let b = read_value(&store_of("b"));
    assert!(
        b.get("designOauth").is_none(),
        "nothing of a's crosses to b"
    );
    assert!(b.get("aKeyClaudeCodeAddsLater").is_none());
}

/// The sync's one precondition: the live login must be the store's. A live
/// file holding another login (a `/login` the operator has not resolved) is not
/// this account's data, even when the operator force-captures it onto a static
/// token profile, whose login the capture never touches.
#[cfg(unix)]
#[test]
fn a_live_file_holding_another_login_syncs_nothing_into_the_sidecar() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let before = fs::read(sidecar_of("a")).expect("read a");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    claude_code_saves(&serde_json::json!({
        "claudeAiOauth": { "accessToken": "someone-else", "refreshToken": "r" },
        "designOauth": design_login()
    }));

    let mut config = crate::profile::load_config().expect("load config");
    force_snapshot_active_credentials(&mut config).expect("force snapshot");

    assert_eq!(
        fs::read(sidecar_of("a")).expect("read a"),
        before,
        "a foreign live login's design login is not synced into a's sidecar"
    );
}

/// A re-minted setup token on a profile with no pair names no account, so it
/// keeps the credit refusal the account has on record.
#[test]
fn a_re_mint_keeps_a_credit_refusal() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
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
    write_session_token(&name, &mint_for("a2"), crate::usage::now_ms() as i64).expect("re-mint");
    assert!(crate::profile_cache::credit_refusal(&name).is_some());
}

/// Every sidecar writer rebuilds the file from its token, so a re-mint must put
/// the sidecar's non-login keys back or the next `clauth login <name>
/// --setup-token` drops what the account kept there. The re-mint with backup
/// writes the same bytes into the static backup, the account's own file too.
#[test]
fn a_re_mint_keeps_every_non_login_key_its_sidecar_holds() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let sidecar = sidecar_of("a");
    let mut held = read_value(&sidecar);
    held["designOauth"] = design_login();
    held["organizationUuid"] = serde_json::json!("a-org");
    write_value(&sidecar, &held);
    let name = crate::profile::ProfileName::from("a");
    let now = crate::usage::now_ms() as i64;

    write_session_token(&name, &mint_for("a2"), now).expect("re-mint");
    let after = read_value(&sidecar);
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a2"));
    assert_eq!(after["designOauth"], design_login());
    assert!(
        after.get("organizationUuid").is_none(),
        "the login's identity keys go with the login they came with: a re-mint can be \
         another account's token"
    );

    write_session_token_with_backup(&name, &mint_for("a3"), now).expect("re-mint with backup");
    let after = read_value(&sidecar);
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a3"));
    assert_eq!(after["designOauth"], design_login());
    assert_eq!(
        fs::read(sidecar.with_file_name("session-token.static.json")).expect("read backup"),
        fs::read(&sidecar).expect("read sidecar"),
        "the backup gets the same bytes, non-login keys included"
    );
}

/// The rolling re-stamp is a sidecar writer too, and runs every few hours on a
/// rolling profile: without the keep it would drop a design login within one
/// rotation.
#[test]
fn a_rolling_stamp_keeps_the_sidecars_non_login_keys() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let sidecar = sidecar_of("a");
    let mut held = read_value(&sidecar);
    held["designOauth"] = design_login();
    write_value(&sidecar, &held);
    let chain = crate::profile::OAuthToken {
        access_token: "a-chain-access".to_string(),
        refresh_token: Some("a-chain-refresh".to_string()),
        expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
        scopes: Some(vec![
            "user:inference".to_string(),
            "user:profile".to_string(),
        ]),
        subscription_type: Some("max".to_string()),
        ..crate::profile::OAuthToken::default_extra()
    };

    stamp_rolling_token(&crate::profile::ProfileName::from("a"), &chain).expect("stamp");

    let after = read_value(&sidecar);
    assert_eq!(after["claudeAiOauth"]["accessToken"], "a-chain-access");
    assert_eq!(after["designOauth"], design_login());
}

/// A mis-filled sidecar holds another account's login and keys, and a writer
/// over it keeps none of them: the org id, device token and gateway beside a
/// mis-fill are evidence, and kept they would sit beside this account's login
/// as a mixed identity that never self-corrects.
#[test]
fn a_sidecar_writer_over_a_misfill_keeps_nothing_of_it() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let sidecar = sidecar_of("a");
    write_value(&sidecar, &misfill_of_another_account());

    write_session_token(
        &crate::profile::ProfileName::from("a"),
        &mint_for("a2"),
        crate::usage::now_ms() as i64,
    )
    .expect("re-mint");

    let keys: Vec<String> = read_value(&sidecar)
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, ["claudeAiOauth"], "nothing of the mis-fill survives");
}

/// Heal and restore put the preserved mint back over a mis-fill and keep
/// nothing of the mis-fill beside it (#96 review): the backup comes back whole,
/// its own design login included, and the mis-fill's goes to quarantine with
/// the rest of the evidence.
#[test]
fn heal_and_restore_over_a_misfill_keep_nothing_of_it() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    let now = crate::usage::now_ms() as i64;
    let sidecar = sidecar_of("a");
    let backup = sidecar.with_file_name("session-token.static.json");

    for repair in ["heal", "restore"] {
        write_session_token_with_backup(&name, &mint_for("a"), now).expect("mint with backup");
        let mut in_backup = read_value(&backup);
        in_backup["designOauth"] = design_login();
        write_value(&backup, &in_backup);
        let backup_bytes = fs::read(&backup).expect("read backup");
        write_value(&sidecar, &misfill_of_another_account());

        match repair {
            "heal" => assert_eq!(
                heal_misfilled_sidecar(&name).expect("heal"),
                HealOutcome::Healed
            ),
            _ => assert!(restore_static_mint(&name).expect("restore")),
        }

        assert_eq!(
            fs::read(&sidecar).expect("read sidecar"),
            backup_bytes,
            "{repair}: the backup comes back byte for byte, nothing of the mis-fill beside it"
        );
    }
}

/// Restore over this account's own sidecar (a rolling bearer or a mint) keeps
/// the sidecar's non-login keys over the backup's older copies: every sync since
/// the backup was written landed in the sidecar, and the consumed backup is gone
/// once this returns.
#[test]
fn a_restore_over_the_accounts_own_sidecar_keeps_its_newer_copy() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    write_session_token_with_backup(&name, &mint_for("a"), crate::usage::now_ms() as i64)
        .expect("mint with backup");
    let sidecar = sidecar_of("a");
    let backup = sidecar.with_file_name("session-token.static.json");
    let mut older = design_login();
    older["accessToken"] = serde_json::json!("mock-design-access-older");
    let mut in_backup = read_value(&backup);
    in_backup["designOauth"] = older;
    in_backup["onlyInTheBackup"] = serde_json::json!(true);
    write_value(&backup, &in_backup);
    let mut in_sidecar = read_value(&sidecar);
    in_sidecar["designOauth"] = design_login();
    write_value(&sidecar, &in_sidecar);

    assert!(restore_static_mint(&name).expect("restore"));

    let after = read_value(&sidecar);
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(
        after["designOauth"],
        design_login(),
        "the sidecar's newer design login wins over the backup's"
    );
    assert_eq!(
        after["onlyInTheBackup"], true,
        "and a key only the backup holds comes back with it"
    );
}

/// `preserve_non_login_keys = false` is the behavior before the key existed,
/// pinned on purpose: the switch-away and the boot relink drop what the live
/// file alone held, and a re-mint rebuilds the sidecar from the mint alone.
#[cfg(unix)]
#[test]
fn with_preservation_off_static_tokens_behave_as_before() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "a", Some(false));
    let a_before = fs::read(sidecar_of("a")).expect("read a");
    let b_before = fs::read(sidecar_of("b")).expect("read b");
    design_login_on_the_live_slot("a");

    switch_to("b");

    assert_eq!(fs::read(sidecar_of("a")).expect("read a"), a_before);
    assert_eq!(fs::read(sidecar_of("b")).expect("read b"), b_before);
    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert!(live.get("designOauth").is_none());
    assert!(live.get("mcpOAuth").is_none());

    let mut live = read_value(&sidecar_of("b"));
    live["designOauth"] = design_login();
    claude_code_saves(&live);
    link_profile_credentials(&crate::profile::ProfileName::from("b")).expect("boot relink");
    assert_eq!(
        fs::read(sidecar_of("b")).expect("read b"),
        b_before,
        "the boot relink syncs nothing either"
    );

    let mut held = read_value(&sidecar_of("b"));
    held["designOauth"] = design_login();
    write_value(&sidecar_of("b"), &held);
    write_session_token(
        &crate::profile::ProfileName::from("b"),
        &mint_for("b2"),
        crate::usage::now_ms() as i64,
    )
    .expect("re-mint");
    let keys: Vec<String> = read_value(&sidecar_of("b"))
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        keys,
        ["claudeAiOauth"],
        "a re-mint with preservation off rebuilds the sidecar from the mint alone"
    );
}

/// A profiles.toml that does not load reads as preservation ON, on every side:
/// a broken hand-edit must not cost the design login the default kept.
#[cfg(unix)]
#[test]
fn an_unreadable_profiles_toml_preserves() {
    let home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    fs::write(
        home.home().join(".clauth").join("profiles.toml"),
        "profiles = [\"a\"\n",
    )
    .expect("break the state file");
    assert!(
        crate::profile::load_app_state().is_err(),
        "the fixture breaks the file"
    );
    assert!(preserve_non_login_keys());

    let mut live = read_value(&sidecar_of("a"));
    live["designOauth"] = design_login();
    claude_code_saves(&live);
    link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("boot relink");
    assert_eq!(read_value(&sidecar_of("a"))["designOauth"], design_login());

    write_session_token(
        &crate::profile::ProfileName::from("a"),
        &mint_for("a2"),
        crate::usage::now_ms() as i64,
    )
    .expect("re-mint");
    assert_eq!(
        read_value(&sidecar_of("a"))["designOauth"],
        design_login(),
        "the re-mint keeps it too"
    );
}

/// A present sidecar that does not parse cannot hand its keys to the write that
/// replaces it, and says so on the event line instead of dropping them unlogged
/// (#96 review).
#[test]
fn a_sidecar_that_does_not_parse_says_its_keys_were_not_kept() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let sidecar = sidecar_of("a");
    fs::write(&sidecar, b"{ \"claudeAiOauth\": { \"accessToken\": \"torn").expect("tear");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    write_session_token(
        &crate::profile::ProfileName::from("a"),
        &mint_for("a2"),
        crate::usage::now_ms() as i64,
    )
    .expect("the re-mint still lands");
    drop(capture);

    assert_eq!(
        read_value(&sidecar)["claudeAiOauth"]["accessToken"],
        mint_for("a2")
    );
    let snapshot = lines.snapshot();
    assert!(
        snapshot
            .iter()
            .any(|line| line.contains("is not valid JSON")
                && line.contains("session-token.json")
                && line.contains("non-login keys")),
        "the skip is on the event line: {snapshot:?}"
    );
}

/// The same tear with a token value renders the position alone.
#[test]
fn a_sidecar_that_does_not_parse_names_the_position() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let sidecar = sidecar_of("a");
    fs::write(
        &sidecar,
        b"{ \"claudeAiOauth\": { \"accessToken\": \"sk-c2probe-NOTAKEY",
    )
    .expect("tear the sidecar");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    write_session_token(
        &crate::profile::ProfileName::from("a"),
        &mint_for("a2"),
        crate::usage::now_ms() as i64,
    )
    .expect("the re-mint still lands");
    drop(capture);

    let snapshot = lines.snapshot();
    let expected = format!(
        "clauth: {} is not valid JSON (line 1, column 55), so this write goes ahead \
         without the non-login keys it may hold (a design login, MCP logins)",
        sidecar.display()
    );
    assert!(
        snapshot.iter().any(|line| line == &expected),
        "the skip line names the position: expected {expected:?} in {snapshot:?}"
    );
    assert!(
        snapshot
            .iter()
            .all(|line| !line.contains("sk-c2probe-NOTAKEY")),
        "the token must never reach the log: {snapshot:?}"
    );
}

/// With preservation on, a sign-out drops the login and the keys that
/// authenticate or identify its account, and keeps the design login and every
/// key no account owns. `enterpriseGateway` goes: it is a gateway credential,
/// and a signed-out store keeping it would go on serving the departed account.
#[test]
fn a_preserving_sign_out_keeps_the_design_login_and_drops_the_identity() {
    let mut blob = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "organizationUuid": "org-1",
        "trustedDeviceToken": "device-1",
        "enterpriseGateway": { "url": "https://gw.example" },
        "designOauth": { "accessToken": "design-1" },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
        "aKeyClaudeCodeAddsLater": true
    });

    assert_eq!(strip_account_credentials(&mut blob, true), SignOut::Write);

    for key in [
        "claudeAiOauth",
        "organizationUuid",
        "trustedDeviceToken",
        "enterpriseGateway",
    ] {
        assert!(
            blob.get(key).is_none(),
            "'{key}' must not survive a sign-out"
        );
    }
    assert_eq!(blob["designOauth"]["accessToken"], "design-1");
    assert_eq!(blob["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert_eq!(blob["aKeyClaudeCodeAddsLater"], true);
}

/// The #96 review's major: an item holding a login and a design login was
/// deleted whole by a sign-out, and on macOS the item can be that design
/// login's only copy. With preservation on it is written back holding the
/// design login; an item already down to it needs no write at all.
#[test]
fn a_preserving_sign_out_never_deletes_an_item_holding_a_design_login() {
    let mut item = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "designOauth": { "accessToken": "design-1" }
    });
    assert_eq!(strip_account_credentials(&mut item, true), SignOut::Write);
    assert_eq!(
        item,
        serde_json::json!({ "designOauth": { "accessToken": "design-1" } })
    );
    assert_eq!(
        strip_account_credentials(&mut item, true),
        SignOut::Nothing,
        "signed out already, so no rewrite of identical bytes"
    );

    let mut item = serde_json::json!({
        "claudeAiOauth": { "accessToken": "outgoing-login" },
        "designOauth": { "accessToken": "design-1" }
    });
    assert_eq!(
        strip_account_credentials(&mut item, false),
        SignOut::Delete,
        "preservation off deletes it, as before"
    );
}

/// The per-account sync puts a static-token account's MCP logins into its own
/// sidecar, so the carry has to keep them fresh there. A setup-token account
/// left for an OAuth one, whose session then rotates an MCP login, must get the
/// rotated copy back on the switch home, never its own older copy whose refresh
/// token the other session has spent.
#[cfg(unix)]
#[test]
fn a_switch_home_to_a_setup_token_account_brings_the_rotated_mcp_login() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let mut c = crate::profile::Profile::new("c".to_string(), None, None);
    c.credentials = Some(creds("c-access", Some("c-refresh")));
    crate::profile::save_profile(&c).expect("save c");
    crate::testutil::register_names(&["c"]);
    design_login_on_the_live_slot("a");

    switch_to("c");
    let mut live = read_value(&claude_credentials_path().expect("creds path"));
    live["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear-v2" } });
    claude_code_saves(&live);
    switch_to("a");

    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(
        live["mcpOAuth"]["linear"]["accessToken"], "mock-linear-v2",
        "the rotated MCP login came home, not a's older copy"
    );
    assert_eq!(
        live["designOauth"],
        design_login(),
        "and a's design login with it"
    );
}

/// The keys that identify the login's account never enter a store through
/// preservation, so a later login of another account cannot end up beside them.
/// The live file's `organizationUuid`, `trustedDeviceToken` and
/// `enterpriseGateway` stay out of the account's store while its design login
/// goes in, and a capture of another login onto that store (the divergence
/// overwrite) finds none of the old account's identity there.
#[cfg(unix)]
#[test]
fn the_identity_keys_never_enter_a_store_through_preservation() {
    let _home = HomeSandbox::new();
    for (name, access) in [("a", "a-access"), ("b", "b-access")] {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.credentials = Some(creds(access, Some(&format!("{name}-refresh"))));
        crate::profile::save_profile(&profile).expect("save profile");
    }
    let state = crate::profile::AppState {
        profiles: vec!["a".into(), "b".into()],
        active_profile: Some("a".into()),
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save state");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let mut live = read_value(&store_of("a"));
    live["designOauth"] = design_login();
    live["organizationUuid"] = serde_json::json!("a-org");
    live["trustedDeviceToken"] = serde_json::json!("a-device");
    live["enterpriseGateway"] = serde_json::json!({ "jwt": "a-jwt" });
    claude_code_saves(&live);

    switch_to("b");

    let a = read_value(&store_of("a"));
    assert_eq!(a["designOauth"], design_login());
    for key in [
        "organizationUuid",
        "trustedDeviceToken",
        "enterpriseGateway",
    ] {
        assert!(
            a.get(key).is_none(),
            "'{key}' belongs to the login and stays out"
        );
    }

    switch_to("a");
    claude_code_saves(&serde_json::json!({
        "claudeAiOauth": { "accessToken": "d-access", "refreshToken": "d-refresh" },
        "organizationUuid": "d-org"
    }));
    let mut config = crate::profile::load_config().expect("load config");
    force_snapshot_active_credentials(&mut config).expect("overwrite capture");

    let a = read_value(&store_of("a"));
    assert_eq!(a["claudeAiOauth"]["accessToken"], "d-access");
    assert!(
        a.get("enterpriseGateway").is_none(),
        "no gateway of the old account"
    );
    assert!(
        a.get("organizationUuid").is_none(),
        "and no org id beside the new login"
    );
}

/// A rolling profile re-stamps its sidecar every rotation, after which the live
/// file Claude Code wrote beside the old bearer is no longer recognisably this
/// account's. The stamp saves it first.
#[cfg(unix)]
#[test]
fn a_rolling_restamp_keeps_a_design_login_the_live_file_held() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    let chain = |access: &str| crate::profile::OAuthToken {
        access_token: access.to_string(),
        refresh_token: Some("a-chain-refresh".to_string()),
        expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
        scopes: Some(vec![
            "user:inference".to_string(),
            "user:profile".to_string(),
        ]),
        subscription_type: Some("max".to_string()),
        ..crate::profile::OAuthToken::default_extra()
    };
    stamp_rolling_token(&name, &chain("r1")).expect("first stamp");
    force_link_profile_credentials(&name).expect("link a");
    let mut live = read_value(&sidecar_of("a"));
    live["designOauth"] = design_login();
    claude_code_saves(&live);

    stamp_rolling_token(&name, &chain("r2")).expect("re-stamp");

    let after = read_value(&sidecar_of("a"));
    assert_eq!(after["claudeAiOauth"]["accessToken"], "r2");
    assert_eq!(after["designOauth"], design_login());
}

/// A usage chain for a rolling stamp in the tests below.
#[cfg(unix)]
fn rolling_chain(access: &str) -> crate::profile::OAuthToken {
    crate::profile::OAuthToken {
        access_token: access.to_string(),
        refresh_token: Some("a-chain-refresh".to_string()),
        expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
        scopes: Some(vec![
            "user:inference".to_string(),
            "user:profile".to_string(),
        ]),
        subscription_type: Some("max".to_string()),
        ..crate::profile::OAuthToken::default_extra()
    }
}

/// `clauth login <p> --setup-token` on the active profile rewrites the sidecar
/// and relinks nothing, so once the new mint lands the live file Claude Code
/// wrote beside the old one is no longer recognisably this account's, and the
/// next relink drops what it alone held. The re-mint saves it first, as the
/// rolling re-stamp does.
#[cfg(unix)]
#[test]
fn a_re_mint_keeps_a_design_login_only_the_live_file_holds() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    design_login_on_the_live_slot("a");
    let name = crate::profile::ProfileName::from("a");

    write_session_token(&name, &mint_for("a2"), crate::usage::now_ms() as i64).expect("re-mint");

    let after = read_value(&sidecar_of("a"));
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a2"));
    assert_eq!(
        after["designOauth"],
        design_login(),
        "the re-mint saved the live file's design login into the sidecar first"
    );
    force_link_profile_credentials(&name).expect("relink");
    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("a2"));
    assert_eq!(
        live["designOauth"],
        design_login(),
        "and it goes live with the new mint"
    );
}

/// The re-mint on a rolling profile writes the sidecar and the static backup
/// from the same bytes, over the rolling bearer the live file holds: the design
/// login Claude Code saved beside that bearer lands in both.
#[cfg(unix)]
#[test]
fn a_re_mint_with_backup_keeps_a_design_login_only_the_live_file_holds() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    stamp_rolling_token(&name, &rolling_chain("r1")).expect("stamp");
    design_login_on_the_live_slot("a");

    write_session_token_with_backup(&name, &mint_for("a2"), crate::usage::now_ms() as i64)
        .expect("re-mint with backup");

    let after = read_value(&sidecar_of("a"));
    assert_eq!(after["claudeAiOauth"]["accessToken"], mint_for("a2"));
    assert_eq!(
        after["designOauth"],
        design_login(),
        "the design login the live file held beside the rolling bearer is kept"
    );
    assert_eq!(
        fs::read(sidecar_of("a").with_file_name("session-token.static.json")).expect("read backup"),
        fs::read(sidecar_of("a")).expect("read sidecar"),
        "and the backup gets the same bytes"
    );
}

/// `clauth static-token <p>` on the active rolling profile restores the mint
/// over the rolling bearer, whose bearer the live file holds, and relinks: the
/// design login Claude Code saved beside that bearer comes along.
#[cfg(unix)]
#[test]
fn a_restore_keeps_a_design_login_the_live_file_held_beside_the_rolling_bearer() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    stamp_rolling_token(&name, &rolling_chain("r1")).expect("stamp");
    design_login_on_the_live_slot("a");

    assert!(restore_static_mint(&name).expect("restore"));
    force_link_profile_credentials(&name).expect("relink");

    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(
        live["designOauth"],
        design_login(),
        "the design login the live file held beside the bearer survives the restore"
    );
}

/// The restore whose mint the live file already holds (the sidecar was never
/// rolled): the relink's own sync recognises the live file, so this case never
/// lost the design login, and must not start to.
#[cfg(unix)]
#[test]
fn a_restore_onto_the_live_mint_keeps_the_design_login() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    let name = crate::profile::ProfileName::from("a");
    write_session_token_with_backup(&name, &mint_for("a"), crate::usage::now_ms() as i64)
        .expect("mint with backup");
    design_login_on_the_live_slot("a");

    assert!(restore_static_mint(&name).expect("restore"));
    force_link_profile_credentials(&name).expect("relink");

    let live = read_value(&claude_credentials_path().expect("creds path"));
    assert_eq!(live["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert_eq!(live["designOauth"], design_login());
}

/// A mis-filled sidecar is never installed, so the live file holds the login of
/// the account's `credentials.json`, and the save before a heal or a restore
/// goes there. The mis-fill is quarantined as it was found: nothing is synced
/// into the evidence, even when it is a copy of the account's own login.
#[cfg(unix)]
#[test]
fn heal_and_restore_over_a_misfill_save_the_live_keys_beside_the_login_not_into_the_evidence() {
    for repair in ["heal", "restore"] {
        let _home = HomeSandbox::new();
        seed_static_token_accounts(&["a"], "a", None);
        let name = crate::profile::ProfileName::from("a");
        write_session_token_with_backup(&name, &mint_for("a"), crate::usage::now_ms() as i64)
            .expect("mint with backup");
        let mut profile = crate::profile::load_profile(&name).expect("load a");
        profile.credentials = Some(creds("a-access", Some("a-refresh")));
        crate::profile::save_profile(&profile).expect("save a");
        let own_pair = read_value(&store_of("a"));
        write_value(&sidecar_of("a"), &own_pair);
        let misfill_bytes = fs::read(sidecar_of("a")).expect("read mis-fill");
        force_link_profile_credentials(&name).expect("link the OAuth store");
        let mut live = own_pair.clone();
        live["designOauth"] = design_login();
        claude_code_saves(&live);

        match repair {
            "heal" => assert_eq!(
                heal_misfilled_sidecar(&name).expect("heal"),
                HealOutcome::Healed
            ),
            _ => assert!(restore_static_mint(&name).expect("restore")),
        }

        let quarantine = sidecar_of("a").with_file_name("quarantine");
        let quarantined: Vec<Vec<u8>> = fs::read_dir(&quarantine)
            .expect("read quarantine")
            .map(|entry| fs::read(entry.expect("entry").path()).expect("read quarantined"))
            .collect();
        assert_eq!(
            quarantined,
            [misfill_bytes],
            "{repair}: the mis-fill is quarantined exactly as it was found"
        );
        assert_eq!(
            read_value(&store_of("a"))["designOauth"],
            design_login(),
            "{repair}: the live file's design login went into the store holding its login"
        );
    }
}

/// The rolling stamp and the clear save under the same rule: into the install
/// source, which a mis-filled sidecar never is. Their callers heal, skip or
/// quarantine a mis-fill first, so this pins each function's own rule: over a
/// mis-fill, the live file's design login goes into the store holding its
/// login, not into the mis-fill the write replaces or removes.
#[cfg(unix)]
#[test]
fn a_stamp_or_clear_over_a_misfill_saves_the_live_keys_beside_the_login() {
    for write in ["stamp", "clear"] {
        let _home = HomeSandbox::new();
        seed_static_token_accounts(&["a"], "a", None);
        let name = crate::profile::ProfileName::from("a");
        let mut profile = crate::profile::load_profile(&name).expect("load a");
        profile.credentials = Some(creds("a-access", Some("a-refresh")));
        crate::profile::save_profile(&profile).expect("save a");
        let own_pair = read_value(&store_of("a"));
        write_value(&sidecar_of("a"), &own_pair);
        force_link_profile_credentials(&name).expect("link the OAuth store");
        let mut live = own_pair.clone();
        live["designOauth"] = design_login();
        claude_code_saves(&live);

        match write {
            "stamp" => stamp_rolling_token(&name, &rolling_chain("r1")).expect("stamp"),
            _ => assert!(clear_session_token(&name).expect("clear")),
        }

        assert_eq!(
            read_value(&store_of("a"))["designOauth"],
            design_login(),
            "{write}: the live file's design login went into the store holding its login"
        );
    }
}

/// Clearing a long-lived token makes `credentials.json` the install source
/// again, and the design login the sidecar held moves there instead of going
/// with the file. The reverse holds too: a first setup token on an account
/// running on its OAuth login takes that login's design login along.
#[test]
fn a_design_login_survives_the_install_source_flipping_either_way() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("a".to_string(), None, None);
    profile.credentials = Some(creds("a-access", Some("a-refresh")));
    crate::profile::save_profile(&profile).expect("save a");
    let mut stored = read_value(&store_of("a"));
    stored["designOauth"] = design_login();
    write_value(&store_of("a"), &stored);
    let name = crate::profile::ProfileName::from("a");

    write_session_token(&name, &mint_for("a"), crate::usage::now_ms() as i64).expect("mint");
    assert_eq!(
        read_value(&sidecar_of("a"))["designOauth"],
        design_login(),
        "the first setup token takes the OAuth store's design login"
    );

    let mut held = read_value(&sidecar_of("a"));
    let mut newer = design_login();
    newer["accessToken"] = serde_json::json!("mock-design-access-newer");
    held["designOauth"] = newer.clone();
    write_value(&sidecar_of("a"), &held);
    assert!(clear_session_token(&name).expect("clear"));

    let stored = read_value(&store_of("a"));
    assert_eq!(stored["claudeAiOauth"]["accessToken"], "a-access");
    assert_eq!(
        stored["designOauth"], newer,
        "clearing the token hands its newer design login to credentials.json"
    );
}

/// Where both sides hold a differing copy of a key, the one that expires later
/// stays. A `clauth start` session's refresh of an MCP login lands in the store
/// while the global live file still holds the older copy, and a sync must not
/// put that older copy, whose refresh token the session has spent, back over
/// it. A newer live copy does go in.
#[cfg(unix)]
#[test]
fn an_older_live_copy_never_lands_over_a_newer_one() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a"], "a", None);
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let mcp = |token: &str, expires: i64| serde_json::json!({ "linear": { "accessToken": token, "expiresAt": expires } });
    let mut stored = read_value(&sidecar_of("a"));
    stored["mcpOAuth"] = mcp("v2", 2_000);
    write_value(&sidecar_of("a"), &stored);
    let mut live = stored.clone();
    live["mcpOAuth"] = mcp("v1", 1_000);
    live["designOauth"] = design_login();
    claude_code_saves(&live);
    let link = claude_credentials_path().expect("creds path");

    assert!(sync_live_extra_into(&link, &sidecar_of("a")).expect("sync"));
    let after = read_value(&sidecar_of("a"));
    assert_eq!(
        after["mcpOAuth"],
        mcp("v2", 2_000),
        "the newer store copy stays"
    );
    assert_eq!(
        after["designOauth"],
        design_login(),
        "a key the store lacked is added"
    );

    live["mcpOAuth"] = mcp("v3", 3_000);
    claude_code_saves(&live);
    assert!(sync_live_extra_into(&link, &sidecar_of("a")).expect("sync"));
    assert_eq!(
        read_value(&sidecar_of("a"))["mcpOAuth"],
        mcp("v3", 3_000),
        "a newer live copy replaces it"
    );
}

/// The MCP logins are one key holding a login per server, and a sync merges
/// them server by server. Each server keeps its fresher copy, a server only the
/// store holds stays, and an empty live map wipes nothing. Judged as one value,
/// a session's refresh of one server would be overwritten whenever the global
/// live file had refreshed another.
#[test]
fn the_mcp_logins_merge_server_by_server() {
    let store = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a-access" },
        "mcpOAuth": {
            "linear": { "accessToken": "v2", "expiresAt": 300 },
            "notion": { "accessToken": "n1", "expiresAt": 150 }
        }
    });
    let live = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a-access" },
        "mcpOAuth": {
            "linear": { "accessToken": "v1", "expiresAt": 200 },
            "github": { "accessToken": "g2", "expiresAt": 400 }
        }
    });

    let synced = non_login_keys_onto_own_store(&live, &store).expect("github is new");
    assert_eq!(
        synced["mcpOAuth"]["linear"]["accessToken"], "v2",
        "the newer copy stays"
    );
    assert_eq!(
        synced["mcpOAuth"]["github"]["accessToken"], "g2",
        "a new server is added"
    );
    assert_eq!(
        synced["mcpOAuth"]["notion"]["accessToken"], "n1",
        "no server is dropped"
    );

    let empty = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a-access" },
        "mcpOAuth": {}
    });
    assert_eq!(
        non_login_keys_onto_own_store(&empty, &store),
        None,
        "an empty live map changes nothing"
    );
}

/// A token keeps the copy that expires later however the expiry is written: a
/// float millisecond count compares like an integer, and a copy with no expiry
/// never replaces one that has one.
#[test]
fn a_token_keeps_the_copy_that_expires_later() {
    let held = serde_json::json!({ "accessToken": "newer", "expiresAt": 4.1e12 });
    let older = serde_json::json!({ "accessToken": "older", "expiresAt": 100 });
    assert_eq!(fresher_copy(&held, &older), held);
    assert_eq!(fresher_copy(&older, &held), held);
    let no_expiry = serde_json::json!({ "accessToken": "unknown" });
    assert_eq!(fresher_copy(&held, &no_expiry), held);
    assert_eq!(fresher_copy(&no_expiry, &held), held);
    assert_eq!(
        fresher_copy(&no_expiry, &serde_json::json!({})),
        no_expiry,
        "an emptied object never replaces a token"
    );
    assert_eq!(
        fresher_copy(&serde_json::json!("old"), &serde_json::json!("new")),
        serde_json::json!("new"),
        "a value that is no token takes the source's copy"
    );
}

/// A token is one value. Two copies of a token without an expiry are never
/// mixed field by field (an access token beside another version's refresh token
/// neither side held together), and a server entry without one is replaced
/// whole, nested fields included: the merge goes one level deep, into the map
/// of servers, and no further.
#[test]
fn a_token_is_never_mixed_field_by_field() {
    let held = serde_json::json!({ "accessToken": "A1", "refreshToken": "R1" });
    let source = serde_json::json!({ "accessToken": "A2" });
    assert_eq!(fresher_copy(&held, &source), source);

    let held = serde_json::json!({
        "linear": { "clientId": "c1", "clientSecret": "s1", "discoveryState": { "a": 1 } }
    });
    let source = serde_json::json!({
        "linear": { "clientId": "c2", "discoveryState": { "b": 2 } }
    });
    assert_eq!(
        fresher_copy(&held, &source),
        source,
        "the re-registered entry replaces the old one whole, no stale secret beside it"
    );
}

/// A design login the live file alone holds survives the install source
/// flipping. Clearing a long-lived token saves it into the sidecar while the
/// sidecar's token is still live, then hands it on; a first setup token saves
/// it into `credentials.json` while the OAuth login is still live, then seeds
/// the sidecar from there.
#[cfg(unix)]
#[test]
fn a_design_login_the_live_file_alone_holds_survives_the_flip() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("a".to_string(), None, None);
    profile.credentials = Some(creds("a-access", Some("a-refresh")));
    crate::profile::save_profile(&profile).expect("save a");
    let name = crate::profile::ProfileName::from("a");
    force_link_profile_credentials(&name).expect("link a");
    let mut live = read_value(&store_of("a"));
    live["designOauth"] = design_login();
    claude_code_saves(&live);

    write_session_token(&name, &mint_for("a"), crate::usage::now_ms() as i64).expect("mint");
    assert_eq!(read_value(&sidecar_of("a"))["designOauth"], design_login());

    force_link_profile_credentials(&name).expect("link the sidecar");
    let mut live = read_value(&sidecar_of("a"));
    let mut newer = design_login();
    newer["accessToken"] = serde_json::json!("mock-design-access-newer");
    newer["expiresAt"] = serde_json::json!(4_102_444_900_000_i64);
    live["designOauth"] = newer.clone();
    claude_code_saves(&live);

    assert!(clear_session_token(&name).expect("clear"));
    assert_eq!(read_value(&store_of("a"))["designOauth"], newer);
}

/// A rotation staged at `credentials.json.pending` is adopted on the next load
/// only while the store is not newer than the stage. A sync writing the store
/// in that window would get the rotated pair discarded, so it stands down until
/// the stage is resolved.
#[cfg(unix)]
#[test]
fn a_sync_stands_down_while_a_rotation_is_staged() {
    let _home = HomeSandbox::new();
    let mut profile = crate::profile::Profile::new("a".to_string(), None, None);
    profile.credentials = Some(creds("a-access", Some("a-refresh")));
    crate::profile::save_profile(&profile).expect("save a");
    let store = store_of("a");
    force_link_profile_credentials(&crate::profile::ProfileName::from("a")).expect("link a");
    let mut live = read_value(&store);
    live["designOauth"] = design_login();
    claude_code_saves(&live);
    fs::write(store.with_file_name("credentials.json.pending"), b"{}").expect("stage");
    let before = fs::read(&store).expect("read store");

    let link = claude_credentials_path().expect("creds path");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert!(!sync_live_extra_into(&link, &store).expect("sync"));
    drop(capture);
    assert_eq!(fs::read(&store).expect("read store"), before);
    assert!(
        lines
            .snapshot()
            .iter()
            .any(|line| line.contains("a rotation is staged")),
        "the stand-down says so: {:?}",
        lines.snapshot()
    );

    fs::remove_file(store.with_file_name("credentials.json.pending")).expect("resolve stage");
    assert!(
        sync_live_extra_into(&link, &store).expect("sync"),
        "and goes ahead after it"
    );
}

/// The rule every per-account sync applies: a source's non-login keys land on a
/// store only when the source's login is that store's, the login's identity
/// keys never move, and a merge that changes nothing writes nothing.
#[test]
fn a_sync_lands_only_on_the_store_holding_the_same_login() {
    let source = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a-access" },
        "designOauth": { "accessToken": "design-1" },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
        "organizationUuid": "a-org"
    });
    let own = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a-access", "refreshToken": "kept" },
        "onlyInTheStore": 1
    });

    let synced = non_login_keys_onto_own_store(&source, &own).expect("same login syncs");
    assert_eq!(synced["designOauth"]["accessToken"], "design-1");
    assert_eq!(synced["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert_eq!(
        synced["claudeAiOauth"]["refreshToken"], "kept",
        "the store's own login is never touched"
    );
    assert_eq!(synced["onlyInTheStore"], 1, "and nothing is deleted");
    assert!(
        synced.get("organizationUuid").is_none(),
        "the login's identity keys stay with the login they came with"
    );

    assert_eq!(
        non_login_keys_onto_own_store(&source, &synced),
        None,
        "a store already holding the keys needs no write"
    );
    let other = serde_json::json!({ "claudeAiOauth": { "accessToken": "b-access" } });
    assert_eq!(
        non_login_keys_onto_own_store(&source, &other),
        None,
        "another account's store takes nothing"
    );
    let blank = serde_json::json!({
        "claudeAiOauth": { "accessToken": "" },
        "designOauth": { "accessToken": "design-1" }
    });
    let blank_store = serde_json::json!({ "claudeAiOauth": { "accessToken": "" } });
    assert_eq!(
        non_login_keys_onto_own_store(&blank, &blank_store),
        None,
        "two logged-out shells are never the same account"
    );
}

/// The Keychain side of the #96 review's major cannot run on Linux, and no test
/// can reach the real item, so its wiring is pinned in the source: both sign-out
/// call sites hand the preservation reading to the strip.
#[test]
fn the_keychain_sign_outs_pass_the_preservation_reading() {
    let src = include_str!("../../src/claude.rs");
    let body = |start: &str| {
        let from = src.split_once(start).expect("fn defined").1;
        from.split_once("\n}\n")
            .expect("fn body closes")
            .0
            .to_string()
    };
    assert!(
        body("fn keychain_mirror_source(").contains("keychain_sign_out(preserve"),
        "the relink's sign-out takes the relink's preservation reading"
    );
    let clear = body("pub(crate) fn clear_claude_credentials(");
    assert!(
        clear.contains("let preserve = preserve_non_login_keys();")
            && clear.contains("keychain_sign_out(preserve"),
        "the wrap-off sign-out reads it off disk"
    );
    assert!(
        body("fn keychain_mirror_source(").contains("sync_item_into_its_store(item, Some(path))"),
        "the install hands the item it replaces to the owner search"
    );
    assert!(
        body("fn keychain_mirror_source(")
            .contains("preserve && sync_item_into_its_store(item, None)")
            && clear.contains("preserve && sync_item_into_its_store(item, None)"),
        "both sign-outs let the owner search take the item's keys first"
    );
    // The per-session items keep the strip preservation off gives: nothing
    // saves what they hold beside a login, and keeping it would hand it to the
    // session's next member.
    let keychain = include_str!("../../src/keychain.rs");
    let per_session = keychain
        .split_once("pub(crate) fn keychain_sign_out_for_config_dir(")
        .expect("fn defined")
        .1
        .split_once("\n}\n")
        .expect("fn body closes")
        .0;
    assert!(per_session.contains("sign_out_at(&service, &account()?, false)"));
}

/// A sign-out keeps the design login in the item only while preservation is on
/// and no store of its account took it: one copy of a rotating chain, never two.
#[test]
fn a_sign_out_keeps_the_design_login_only_where_no_store_took_it() {
    assert!(sign_out_keeps_non_login_keys(true, false));
    assert!(!sign_out_keeps_non_login_keys(true, true));
    assert!(!sign_out_keeps_non_login_keys(false, false));
    assert!(!sign_out_keeps_non_login_keys(false, true));
}

/// macOS: what a switch's Keychain write replaces goes into the store of the
/// account whose login the item holds, the outgoing one, which is still the
/// on-disk active profile while the switch relinks, and nowhere else. The
/// login's identity keys stay out, as for the file sync. The owner search runs
/// on every platform; only its callers are macOS-gated.
#[test]
fn a_replaced_keychain_item_saves_its_keys_into_the_store_holding_its_login() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "a", None);
    let b_before = fs::read(sidecar_of("b")).expect("read b");
    let mut item = read_value(&sidecar_of("a"));
    item["designOauth"] = design_login();
    item["organizationUuid"] = serde_json::json!("a-org");

    assert!(sync_item_into_its_store(&item, Some(&sidecar_of("b"))));

    let a = read_value(&sidecar_of("a"));
    assert_eq!(a["designOauth"], design_login());
    assert_eq!(a["claudeAiOauth"]["accessToken"], mint_for("a"));
    assert!(a.get("organizationUuid").is_none());
    assert_eq!(fs::read(sidecar_of("b")).expect("read b"), b_before);
    assert!(
        sync_item_into_its_store(&item, Some(&sidecar_of("a"))),
        "a relink of the owner finds it directly, and a store already holding the keys counts"
    );
}

/// Off the active profile the roster finds the owner, and a profiles.toml that
/// does not load falls back to the profile directories: the brief's "an
/// unreadable profiles.toml preserves too" on the Keychain install side.
#[test]
fn the_keychain_owner_search_finds_the_owner_off_the_active_profile() {
    let home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "b", None);
    let mut item = read_value(&sidecar_of("a"));
    item["designOauth"] = design_login();

    assert!(sync_item_into_its_store(&item, None), "the roster finds a");
    assert_eq!(read_value(&sidecar_of("a"))["designOauth"], design_login());

    let mut newer = design_login();
    newer["expiresAt"] = serde_json::json!(4_102_444_900_000_i64);
    item["designOauth"] = newer.clone();
    fs::write(
        home.home().join(".clauth").join("profiles.toml"),
        "profiles = [\"a\"\n",
    )
    .expect("break the state file");
    assert!(
        sync_item_into_its_store(&item, None),
        "the directories find a"
    );
    assert_eq!(read_value(&sidecar_of("a"))["designOauth"], newer);
}

/// No owner, or two stores claiming the item's login, saves nothing and says
/// so; so does an item holding a design login and no login, which the install
/// is about to drop. A guess could hand one account's design login to another.
#[test]
fn a_keychain_item_no_single_store_owns_saves_nothing_and_says_so() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b", "c"], "c", None);
    let mut item = read_value(&sidecar_of("a"));
    item["designOauth"] = design_login();
    item["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    write_value(&sidecar_of("b"), &read_value(&sidecar_of("a")));
    let a_before = fs::read(sidecar_of("a")).expect("read a");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(
        !sync_item_into_its_store(&item, None),
        "two stores claim the login"
    );
    let foreign = serde_json::json!({
        "claudeAiOauth": { "accessToken": "nobody-here" },
        "designOauth": design_login()
    });
    assert!(
        !sync_item_into_its_store(&foreign, None),
        "no store claims it"
    );
    let signed_out = serde_json::json!({ "designOauth": design_login() });
    assert!(!sync_item_into_its_store(
        &signed_out,
        Some(&sidecar_of("c"))
    ));
    drop(capture);

    assert_eq!(fs::read(sidecar_of("a")).expect("read a"), a_before);
    assert!(read_value(&sidecar_of("b")).get("designOauth").is_none());
    let snapshot = lines.snapshot();
    let skips: Vec<&String> = snapshot
        .iter()
        .filter(|line| line.contains("designOauth"))
        .collect();
    assert_eq!(
        skips.len(),
        3,
        "every skip is on the event line: {snapshot:?}"
    );
    assert!(
        skips.iter().all(|line| !line.contains("mcpOAuth")),
        "the MCP logins are carried or kept either way and never named as lost: {snapshot:?}"
    );
}

/// A sign-out whose item holds no keys beside the login reads no store and
/// names no loss: over a torn active store the owner search would read the
/// torn bytes and log the not-saved line for keys that do not exist.
#[test]
fn a_torn_store_sign_out_with_no_keys_to_save_logs_no_line() {
    let _home = HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let item = live_pair("a-acc", "a-ref");
    fs::write(store_of("a"), b"{torn").expect("tear the active store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(!sync_item_into_its_store(&item, None));
    drop(capture);

    let snapshot = lines.snapshot();
    let skips = snapshot
        .iter()
        .filter(|line| line.contains("not saved into its account's store"))
        .count();
    assert_eq!(
        skips, 0,
        "no keys to save, so the owner search must not run: {snapshot:?}"
    );
    assert!(
        snapshot.is_empty(),
        "an item holding no non-login key reads no store, so it logs nothing: {snapshot:?}"
    );
}

/// A sign-out whose item DOES hold keys reads each candidate store once, so a
/// torn active store (asked first as the outgoing account, then again in the
/// roster walk) logs the not-saved line once, not twice.
#[test]
fn a_torn_store_sign_out_with_keys_to_save_logs_once() {
    let _home = HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let mut item = live_pair("a-acc", "a-ref");
    item["designOauth"] = design_login();
    fs::write(store_of("a"), b"{torn").expect("tear the active store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(!sync_item_into_its_store(&item, None));
    drop(capture);

    let snapshot = lines.snapshot();
    let skips = snapshot
        .iter()
        .filter(|line| line.contains("not saved into its account's store"))
        .count();
    assert_eq!(
        skips, 1,
        "the torn store is read once per sign-out: {snapshot:?}"
    );
}

/// A sign-out whose item holds the login beside only the carried MCP logins
/// still runs the owner search — the MCP logins are what the store takes — and
/// over a torn active store says so on the merge line, naming no design login:
/// the not-saved line stays keyed on the keys the install would drop, which
/// this item does not hold.
#[test]
fn a_torn_store_sign_out_with_only_mcp_logins_logs_no_not_saved_line() {
    let _home = HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let mut item = live_pair("a-acc", "a-ref");
    item["mcpOAuth"] = serde_json::json!({
        "srv": { "accessToken": "k", "refreshToken": "rk", "expiresAt": 9 }
    });
    fs::write(store_of("a"), b"{torn").expect("tear the active store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(!sync_item_into_its_store(&item, None));
    drop(capture);

    let snapshot = lines.snapshot();
    let skips = snapshot
        .iter()
        .filter(|line| line.contains("not saved into its account's store"))
        .count();
    assert_eq!(
        skips, 0,
        "no design-login loss to name, so the not-saved line stays off: {snapshot:?}"
    );
    let merged = snapshot
        .iter()
        .filter(|line| line.contains("could not be merged into its account's store"))
        .count();
    assert_eq!(
        merged, 1,
        "the owner search ran once for the MCP logins the store takes: {snapshot:?}"
    );
}

/// A torn store that is not the owner is no lost merge: the search reads it as
/// a failed candidate, keeps going, and lands the item's MCP logins in the
/// owner further on. A line raised at the failed read would say they could not
/// be merged while the owner's store took them.
#[test]
fn a_torn_non_owner_store_logs_nothing_when_the_owner_is_found() {
    let _home = HomeSandbox::new();
    roster_holding(&[
        ("a", live_pair("a-acc", "a-ref"), "uuid-a"),
        ("b", live_pair("b-acc", "b-ref"), "uuid-b"),
    ]);
    let mut item = live_pair("b-acc", "b-ref");
    let mcp = serde_json::json!({
        "srv": { "accessToken": "k", "refreshToken": "rk", "expiresAt": 9 }
    });
    item["mcpOAuth"] = mcp.clone();
    fs::write(store_of("a"), b"{torn").expect("tear the active store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(
        sync_item_into_its_store(&item, None),
        "the roster's b owns the login and takes the MCP logins"
    );
    drop(capture);

    assert_eq!(
        read_value(&store_of("b"))["mcpOAuth"],
        mcp,
        "the merge landed in b"
    );
    let snapshot = lines.snapshot();
    assert!(
        snapshot.is_empty(),
        "a torn non-owner store raises no lost-merge line: {snapshot:?}"
    );
}

/// A live file holding nothing beside its login has no key to save, so a torn
/// store is never read: the not-saved line would name keys the file does not
/// hold.
#[test]
fn a_live_file_with_no_non_login_key_over_a_torn_store_logs_nothing() {
    let home = HomeSandbox::new();
    let stores = roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let live = home.home().join("live.json");
    write_value(&live, &live_pair("live-acc", "live-ref"));
    fs::write(&stores[0], b"{torn").expect("tear the store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    assert!(!sync_live_extra_into(&live, &stores[0]).expect("nothing to sync"));
    drop(capture);

    let snapshot = lines.snapshot();
    assert!(
        snapshot.is_empty(),
        "a login-only live file reads no store: {snapshot:?}"
    );
}

/// A cleared sidecar holding nothing beside its token has no key to hand over,
/// so a torn `credentials.json` is never read: the not-moved line would name
/// keys the sidecar does not hold.
#[test]
fn a_cleared_sidecar_with_no_non_login_key_over_a_torn_store_logs_nothing() {
    let _home = HomeSandbox::new();
    let stores = roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let sidecar = stores[0].with_file_name("session-token.json");
    write_value(
        &sidecar,
        &serde_json::json!({ "claudeAiOauth": { "accessToken": "mint-acc" } }),
    );
    fs::write(&stores[0], b"{torn").expect("tear the store");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    hand_sidecar_keys_to_store(&sidecar);
    drop(capture);

    let snapshot = lines.snapshot();
    assert!(
        snapshot.is_empty(),
        "a token-only sidecar reads no store: {snapshot:?}"
    );
}

/// The on-disk active profile is asked first: during a switch it is still the
/// outgoing account, whose login the item holds, so its store takes the keys
/// even where another store holds the same login and the roster alone could not
/// tell them apart.
#[test]
fn the_keychain_owner_search_asks_the_active_profile_first() {
    let _home = HomeSandbox::new();
    seed_static_token_accounts(&["a", "b"], "a", None);
    write_value(&sidecar_of("b"), &read_value(&sidecar_of("a")));
    let mut item = read_value(&sidecar_of("a"));
    item["designOauth"] = design_login();

    assert!(sync_item_into_its_store(&item, None));
    assert_eq!(read_value(&sidecar_of("a"))["designOauth"], design_login());
    assert!(read_value(&sidecar_of("b")).get("designOauth").is_none());
}

/// The start-time arm stamps from the stored chain, so a live stage a failed
/// persist left lands first: the store holds the staged pair (`rt-mid`) and the
/// stage is gone. The stage's base is fp("rt-old"), hand-computed: the first 8
/// bytes of its SHA-256, hex.
#[test]
fn arming_from_disk_lands_a_live_stage_before_it_stamps() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("arm-staged");
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-old".to_string(),
            refresh_token: Some("rt-old".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save");
    let state = crate::profile::AppState {
        profiles: vec![name.clone()],
        ..Default::default()
    };
    crate::profile::save_app_state(&state).expect("save state");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    std::fs::write(
        dir.join("credentials.json.staged"),
        r#"{"base":"068bfce5d78d07ac","base_access":"at-old",
            "creds":{"claudeAiOauth":{"accessToken":"at-mid","refreshToken":"rt-mid",
                     "expiresAt":4102444800000,"subscriptionType":"max"}}}"#,
    )
    .expect("write the stage");
    std::fs::write(dir.join("auth.spent.json"), r#"["068bfce5d78d07ac"]"#).expect("record P1");

    arm_rolling_from_disk(&name);

    let store: ClaudeCredentials =
        crate::profile::read_json_file(&dir.join("credentials.json")).expect("read store");
    assert_eq!(store.refresh_token(), Some("rt-mid"));
    assert!(!dir.join("credentials.json.staged").exists());
}

/// A rolling bearer the chain has rotated past is behind: the rotation revoked
/// it. Equal tokens, a dead chain, a chain with no refresh token and a static
/// mint are not.
#[test]
fn a_rolling_bearer_falls_behind_only_a_live_rotated_chain() {
    let now = 1_000_000;
    let rolled = |access: &str| crate::profile::OAuthToken {
        access_token: access.to_string(),
        refresh_token: None,
        expires_at: Some(now + 60_000),
        scopes: None,
        subscription_type: Some("max".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    let chain = |access: &str, refresh: Option<&str>, exp: i64| crate::profile::OAuthToken {
        access_token: access.to_string(),
        refresh_token: refresh.map(str::to_string),
        expires_at: Some(exp),
        scopes: None,
        subscription_type: Some("max".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    let live = now + 3_600_000;
    assert!(rolling_bearer_behind_chain(
        &rolled("old"),
        &chain("new", Some("r"), live),
        now
    ));
    assert!(!rolling_bearer_behind_chain(
        &rolled("new"),
        &chain("new", Some("r"), live),
        now
    ));
    assert!(!rolling_bearer_behind_chain(
        &rolled("old"),
        &chain("new", Some("r"), now),
        now
    ));
    assert!(!rolling_bearer_behind_chain(
        &rolled("old"),
        &chain("new", None, live),
        now
    ));
    assert!(!rolling_bearer_behind_chain(
        &rolled("old"),
        &chain("", Some("r"), live),
        now
    ));
    let mut mint = rolled("mint");
    mint.subscription_type = None;
    assert!(!rolling_bearer_behind_chain(
        &mint,
        &chain("new", Some("r"), live),
        now
    ));
}

// ── the bare-item settle off the daemon's run loop, and the prompt's save ──

/// A login that expires in 2096, so no test meets it expired.
fn live_pair(access: &str, refresh: &str) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": 4_000_000_000_000_i64,
        }
    })
}

/// A [`live_pair`] expiring later, so a store holding a `live_pair` takes it.
fn newer_pair(access: &str, refresh: &str) -> serde_json::Value {
    let mut pair = live_pair(access, refresh);
    pair["claudeAiOauth"]["expiresAt"] = serde_json::json!(4_000_000_002_000_i64);
    pair
}

/// Save each `(name, login, cached account id)` and a roster of them, `a`
/// active; return each store's path.
fn roster_holding(profiles: &[(&str, serde_json::Value, &str)]) -> Vec<std::path::PathBuf> {
    let mut stores = Vec::new();
    for (name, login, account) in profiles {
        save_profile(&crate::profile::Profile::new(name.to_string(), None, None)).expect("save");
        let store = profile_dir(&ProfileName::from(*name))
            .expect("profile dir")
            .join("credentials.json");
        fs::write(&store, serde_json::to_vec(login).expect("ser")).expect("write store");
        fs::write(
            store.with_file_name(crate::profile_cache::ACCOUNT_ID_CACHE_FILE),
            serde_json::to_vec(&crate::profile::AccountId::from(*account)).expect("ser"),
        )
        .expect("write account id");
        stores.push(store);
    }
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("a".into()),
        profiles: profiles
            .iter()
            .map(|(n, _, _)| ProfileName::from(*n))
            .collect(),
        ..Default::default()
    })
    .expect("persist state");
    stores
}

/// The daemon drain's settle never waits on `/profile`: a token with no
/// remembered answer kicks the lookup and defers, writing nothing; once the
/// lookup's answer is remembered, the next attempt settles off it with no
/// kick.
#[test]
fn the_off_loop_settle_defers_to_a_detached_lookup_then_settles_off_its_answer() {
    let _home = crate::testutil::HomeSandbox::new();
    let stores = roster_holding(&[
        ("a", live_pair("a-acc", "a-ref"), "uuid-a"),
        ("b", live_pair("b-acc", "b-ref"), "uuid-b"),
    ]);
    let before = fs::read(&stores[1]).expect("read");
    let item = newer_pair("offloop-succ-acc", "offloop-succ-ref");

    let mut kicked = Vec::new();
    let err = settle_bare_item_off_loop(&item, BareItemWriter::Switch, |access| {
        kicked.push(access.to_string())
    })
    .expect_err("deferred");
    assert!(is_bare_item_lookup_pending(&err), "{err:#}");
    assert_eq!(kicked, vec!["offloop-succ-acc".to_string()]);
    assert_eq!(fs::read(&stores[1]).expect("read"), before);

    memoize_bare_item_probe(
        crate::usage::identity_key("offloop-succ-acc"),
        Ok(crate::profile::AccountId::from("uuid-b")),
    );
    let settled = settle_bare_item_off_loop(&item, BareItemWriter::Switch, |_| {
        panic!("an answered lookup is not kicked again")
    })
    .expect("settled");
    assert_eq!(
        settled,
        BareItemSettle::Settled(BareItemSettled {
            notice: Some(crate::claude::BareItemNotice::Saved(
                "saved the Keychain login Claude Code wrote into b".to_string()
            )),
            saved_into: Some(ProfileName::from("b")),
            placed: None,
        })
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&stores[1]).expect("read")).expect("parse");
    assert_eq!(saved, item);
}

/// A remembered failed lookup refuses as a failed lookup does, naming its
/// cause, with no kick.
#[test]
fn the_off_loop_settle_refuses_on_a_remembered_failed_lookup() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let item = live_pair("offloop-failed-acc", "offloop-failed-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("offloop-failed-acc"),
        Err(BareItemProbeFailure {
            cause: "profile endpoint returned HTTP 503".to_string(),
            unauthorized: false,
        }),
    );
    let err = settle_bare_item_off_loop(&item, BareItemWriter::SignOut, |_| {
        panic!("a remembered answer is not kicked again")
    })
    .expect_err("refused");
    assert_eq!(
        format!("{err:#}"),
        "the macOS Keychain holds a login no clauth account has saved yet, and clauth could not \
         look up its owner (profile endpoint returned HTTP 503); not signing out, so that login \
         is not lost; try again once online"
    );
}

/// A queued switch onto an account that stores no login signs the bare item
/// out, so the daemon's drain settles it as a sign-out, as the CLI and REST
/// switches do: its refusal says so.
#[cfg(target_os = "macos")]
#[test]
fn the_daemons_switch_drain_onto_a_loginless_target_refuses_as_a_sign_out() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    save_profile(&crate::profile::Profile::new(
        "k".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-k".to_string()),
    ))
    .expect("save the key-only account");
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("a".into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from("k")],
        ..Default::default()
    })
    .expect("persist state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("a")).expect("link a");
    let _keychain = crate::keychain::fake::FakeKeychain::arm(Some(&live_pair(
        "drain-loginless-acc",
        "drain-loginless-ref",
    )));
    memoize_bare_item_probe(
        crate::usage::identity_key("drain-loginless-acc"),
        Err(BareItemProbeFailure {
            cause: "profile endpoint returned HTTP 503".to_string(),
            unauthorized: false,
        }),
    );
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();

    let queued = crate::daemon::tests::drain_queued_switch("k");

    drop(capture);
    assert_eq!(
        queued,
        vec!["k".to_string()],
        "the refused switch stays queued"
    );
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth daemon: deferring switch to 'k': the macOS Keychain holds a login no clauth \
             account has saved yet, and clauth could not look up its owner (profile endpoint \
             returned HTTP 503); not signing out, so that login is not lost; try again once online"
                .to_string()
        ]
    );
}

/// The same drain's write runs under the settle's writer too: the item
/// settles clean (it holds the active account's own login), a login nobody
/// saved lands in it before the hold, and the sign-out refuses in sign-out
/// words.
#[cfg(target_os = "macos")]
#[test]
fn the_daemons_switch_drain_onto_a_loginless_target_refuses_its_write_as_a_sign_out() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    save_profile(&crate::profile::Profile::new(
        "k".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-k".to_string()),
    ))
    .expect("save the key-only account");
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("a".into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from("k")],
        ..Default::default()
    })
    .expect("persist state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("a")).expect("link a");
    let keychain = std::rc::Rc::new(crate::keychain::fake::FakeKeychain::arm(Some(&live_pair(
        "a-acc", "a-ref",
    ))));
    let peer = std::rc::Rc::clone(&keychain);
    crate::testutil::switch_race_seam::plant(move || {
        peer.foreign_write(&live_pair("drain-foreign-acc", "drain-foreign-ref"));
    });
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    // The drain runs inside the daemon, whose lines carry its role.
    let _daemon = crate::logline::StampOverride::new(true);

    let queued = crate::daemon::tests::drain_queued_switch("k");

    drop(capture);
    assert_eq!(
        queued,
        vec!["k".to_string()],
        "the refused switch stays queued"
    );
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth daemon: the macOS Keychain holds a login no clauth account claims; left it in \
             place"
                .to_string(),
            "clauth daemon: deferring switch to 'k': switch failed: the macOS Keychain holds a \
             login no clauth account has saved; not signing out, so that login is not lost; save \
             it first with:  clauth capture <name>"
                .to_string(),
        ]
    );
    assert!(
        keychain
            .bare_item()
            .is_some_and(|item| item.contains("drain-foreign-ref")),
        "the refused sign-out left the unsaved login in the item"
    );
    crate::testutil::switch_race_seam::assert_empty();
}

/// The prompt's save carries the login into the profile cached with the
/// account its lookup proved, asks which when two are, and otherwise saves
/// into a new profile carrying that proof (or none, with no remembered
/// lookup).
#[test]
fn the_prompts_save_follows_the_remembered_lookup() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_holding(&[
        ("a", live_pair("a-acc", "a-ref"), "uuid-a"),
        ("b", live_pair("b-acc", "b-ref"), "uuid-shared"),
        ("c", live_pair("c-acc", "c-ref"), "uuid-shared"),
    ]);
    let shared = live_pair("save-shared-acc", "save-shared-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("save-shared-acc"),
        Ok(crate::profile::AccountId::from("uuid-shared")),
    );
    assert!(
        matches!(
            bare_item_save(&shared),
            BareItemSave::Owners(first, second) if first.as_str() == "b" && second.as_str() == "c"
        ),
        "both profiles cached with its account, for the user to pick"
    );
    let own = live_pair("save-own-acc", "save-own-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("save-own-acc"),
        Ok(crate::profile::AccountId::from("uuid-a")),
    );
    assert!(
        matches!(bare_item_save(&own), BareItemSave::Owner(owner) if owner.as_str() == "a"),
        "the one profile cached with its account"
    );

    let stranger = live_pair("save-stranger-acc", "save-stranger-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("save-stranger-acc"),
        Ok(crate::profile::AccountId::from("uuid-stranger")),
    );
    match bare_item_save(&stranger) {
        BareItemSave::NewProfile { login, account } => {
            assert_eq!(login.refresh_token(), Some("save-stranger-ref"));
            assert_eq!(account.as_deref(), Some("uuid-stranger"));
        }
        other => panic!("a new profile takes it: {other:?}"),
    }

    match bare_item_save(&live_pair("save-unprobed-acc", "save-unprobed-ref")) {
        BareItemSave::NewProfile { account, .. } => assert_eq!(account, None),
        other => panic!("a new unproven profile takes it: {other:?}"),
    }
    assert!(matches!(
        bare_item_save(&live_pair("b-acc", "b-ref")),
        BareItemSave::Nothing
    ));
}

/// The epoch-ms the probe memo keeps `access`'s answer until.
fn memo_until(access: &str) -> u64 {
    BARE_ITEM_PROBED
        .lock()
        .expect("memo")
        .get(&crate::usage::identity_key(access))
        .map(|(until, _)| *until)
        .expect("memoized")
}

/// A found account id is kept 15 minutes; a failed lookup only 30 seconds,
/// so one transient failure never blocks the daemon's auto-switch for the
/// found-id window.
#[test]
fn a_failed_lookup_is_remembered_thirty_seconds_and_a_found_id_fifteen_minutes() {
    let before = crate::usage::now_ms();
    memoize_bare_item_probe(
        crate::usage::identity_key("ttl-found-acc"),
        Ok(crate::profile::AccountId::from("uuid-ttl")),
    );
    memoize_bare_item_probe(
        crate::usage::identity_key("ttl-failed-acc"),
        Err(BareItemProbeFailure {
            cause: "network error reaching the profile endpoint".to_string(),
            unauthorized: false,
        }),
    );
    let after = crate::usage::now_ms();
    let found = memo_until("ttl-found-acc");
    let failed = memo_until("ttl-failed-acc");
    assert!(
        (before + 900_000..=after + 900_000).contains(&found),
        "a found id: {} ms",
        found - before
    );
    assert!(
        (before + 30_000..=after + 30_000).contains(&failed),
        "a failure: {} ms",
        failed - before
    );
}

/// `/profile` refusing an unexpired token (401: revoked, or a clock behind
/// the server's) asks as an expired login does, whether the lookup ran now
/// or is remembered, instead of refusing every switch until `expiresAt`.
#[test]
fn a_refused_token_asks_as_an_expired_login_does() {
    let _home = crate::testutil::HomeSandbox::new();
    let stores = roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    let before = fs::read(&stores[0]).expect("read");
    let item = live_pair("revoked-acc", "revoked-ref");
    let asked = settle_bare_item_before_write(&item, BareItemWriter::Switch, |_| {
        Err(crate::usage::ProfileUnauthorized.into())
    })
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Expired)
    );

    let remembered = live_pair("revoked-memo-acc", "revoked-memo-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("revoked-memo-acc"),
        Err(BareItemProbeFailure::of(
            &crate::usage::ProfileUnauthorized.into(),
        )),
    );
    let asked = settle_bare_item_off_loop(&remembered, BareItemWriter::SignOut, |_| {
        panic!("a remembered answer is not kicked again")
    })
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Expired)
    );
    assert_eq!(fs::read(&stores[0]).expect("read"), before);
}

/// Save `name` holding `login` with no cached account id, in a roster with
/// `a` (cached `uuid-a`) active.
fn roster_with_uncached(name: &str, login: &serde_json::Value) {
    roster_holding(&[("a", live_pair("a-acc", "a-ref"), "uuid-a")]);
    save_profile(&crate::profile::Profile::new(name.to_string(), None, None)).expect("save");
    let store = profile_dir(&ProfileName::from(name))
        .expect("profile dir")
        .join("credentials.json");
    fs::write(&store, serde_json::to_vec(login).expect("ser")).expect("write store");
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("a".into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from(name)],
        ..Default::default()
    })
    .expect("persist state");
}

/// An uncached profile whose own access token expired cannot be looked up:
/// the settle never probes it and asks.
#[test]
fn an_uncached_profiles_expired_token_is_never_probed() {
    let _home = crate::testutil::HomeSandbox::new();
    let past = i64::try_from(crate::usage::now_ms()).expect("epoch ms") - 60_000;
    let mut lapsed = live_pair("holder-lapsed-acc", "holder-lapsed-ref");
    lapsed["claudeAiOauth"]["expiresAt"] = serde_json::json!(past);
    roster_with_uncached("b", &lapsed);
    let mut probed = Vec::new();
    let asked = settle_bare_item_before_write(
        &live_pair("holder-lapsed-item-acc", "holder-lapsed-item-ref"),
        BareItemWriter::Switch,
        |access| {
            probed.push(access.to_string());
            Ok(crate::profile::AccountId::from("uuid-item"))
        },
    )
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::NotCached)
    );
    assert_eq!(probed, vec!["holder-lapsed-item-acc".to_string()]);
}

/// The daemon drain's settle looks an uncached profile's own token up off
/// the loop too: the item's remembered answer names nobody, so the holder's
/// token kicks a lookup and the drain defers, writing nothing; once that
/// lookup is remembered, the item places into the holder.
#[test]
fn the_off_loop_settle_looks_an_uncached_holder_up_before_it_asks() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_with_uncached("b", &live_pair("holder-offloop-acc", "holder-offloop-ref"));
    let item = newer_pair("holder-offloop-item-acc", "holder-offloop-item-ref");
    memoize_bare_item_probe(
        crate::usage::identity_key("holder-offloop-item-acc"),
        Ok(crate::profile::AccountId::from("uuid-holder-offloop")),
    );
    let mut kicked = Vec::new();
    let err = settle_bare_item_off_loop(&item, BareItemWriter::Switch, |access| {
        kicked.push(access.to_string())
    })
    .expect_err("deferred");
    assert!(is_bare_item_lookup_pending(&err), "{err:#}");
    assert_eq!(kicked, vec!["holder-offloop-acc".to_string()]);

    memoize_bare_item_probe(
        crate::usage::identity_key("holder-offloop-acc"),
        Ok(crate::profile::AccountId::from("uuid-holder-offloop")),
    );
    let settled = settle_bare_item_off_loop(&item, BareItemWriter::Switch, |_| {
        panic!("every lookup is answered")
    })
    .expect("settled");
    assert_eq!(
        settled,
        BareItemSettle::Settled(BareItemSettled {
            notice: Some(crate::claude::BareItemNotice::Saved(
                "saved the Keychain login Claude Code wrote into b".to_string()
            )),
            saved_into: Some(ProfileName::from("b")),
            placed: None,
        })
    );
}

/// `name`'s cached account id on disk.
fn anchor_on_disk(name: &str) -> Option<String> {
    crate::profile_cache::load_profile_cache::<crate::profile::AccountId>(
        &ProfileName::from(name),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
    )
    .map(|id| id.as_str().to_string())
}

/// A looked-up holder whose own account is another one than the item's
/// keeps its id cached, on disk too, and the item belongs to an account no
/// profile holds.
#[test]
fn a_looked_up_holder_on_another_account_leaves_the_item_unknown() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_with_uncached("b", &live_pair("holder-other-acc", "holder-other-ref"));
    let asked = settle_bare_item_before_write(
        &live_pair("holder-other-item-acc", "holder-other-item-ref"),
        BareItemWriter::Switch,
        |access| {
            Ok(crate::profile::AccountId::from(
                if access == "holder-other-acc" {
                    "uuid-holder-other-b"
                } else {
                    "uuid-holder-other-item"
                },
            ))
        },
    )
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::UnknownAccount)
    );
    assert_eq!(anchor_on_disk("b").as_deref(), Some("uuid-holder-other-b"));
}

/// A holder re-logged in while its lookup ran never takes the id its old
/// login answered: the store holds another login by then, which may be
/// another account's, so the holder stays uncached and the settle asks.
#[test]
fn a_holder_relogged_in_during_its_lookup_keeps_no_looked_up_id() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_with_uncached("b", &live_pair("relogin-old-acc", "relogin-old-ref"));
    let store = profile_dir(&ProfileName::from("b"))
        .expect("profile dir")
        .join("credentials.json");
    let asked = settle_bare_item_before_write(
        &live_pair("relogin-item-acc", "relogin-item-ref"),
        BareItemWriter::Switch,
        |access| {
            if access == "relogin-old-acc" {
                fs::write(
                    &store,
                    serde_json::to_vec(&live_pair("relogin-new-acc", "relogin-new-ref"))
                        .expect("ser"),
                )
                .expect("re-login b");
            }
            Ok(crate::profile::AccountId::from("uuid-relogin-old"))
        },
    )
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::NotCached)
    );
    assert_eq!(anchor_on_disk("b"), None);
    let kept: serde_json::Value =
        serde_json::from_slice(&fs::read(&store).expect("read")).expect("parse");
    assert_eq!(kept, live_pair("relogin-new-acc", "relogin-new-ref"));
}

/// The daemon leg looks an uncached holder up as the settle does: the
/// active account's own refreshed login, while the active profile has no
/// cached id, is adopted into its store, never restored over.
#[test]
fn the_leg_looks_an_uncached_active_holder_up_and_adopts_its_successor() {
    let _home = crate::testutil::HomeSandbox::new();
    roster_with_uncached("b", &live_pair("leg-holder-acc", "leg-holder-ref"));
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("b".into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from("b")],
        ..Default::default()
    })
    .expect("persist state");
    let item = newer_pair("leg-holder-item-acc", "leg-holder-item-ref");
    let mut probed = Vec::new();
    correct_bare_item(
        &item,
        Some(&ProfileName::from("b")),
        |access| {
            probed.push(access.to_string());
            Ok(crate::profile::AccountId::from("uuid-leg-holder"))
        },
        |_| -> Result<bool> { panic!("the adopted login is never restored over") },
    );
    let store: serde_json::Value = serde_json::from_slice(
        &fs::read(
            profile_dir(&ProfileName::from("b"))
                .expect("profile dir")
                .join("credentials.json"),
        )
        .expect("read"),
    )
    .expect("parse");
    assert_eq!(store, item);
    assert_eq!(
        probed,
        vec![
            "leg-holder-item-acc".to_string(),
            "leg-holder-acc".to_string()
        ]
    );
    assert_eq!(anchor_on_disk("b").as_deref(), Some("uuid-leg-holder"));
}

/// Profiles `a` and `b`, both holding a login with no cached id, `active`
/// active, and a lookup that names `a` the item's owner, then recreates `a`
/// under another login while `b`'s lookup runs. Returns `a`'s store.
fn roster_recreating_its_owner_during_the_fill(
    active: &str,
) -> (
    std::path::PathBuf,
    impl FnMut(&str) -> Result<crate::profile::AccountId>,
) {
    let stores = roster_holding(&[
        ("a", live_pair("gap-a-acc", "gap-a-ref"), ""),
        ("b", live_pair("gap-b-acc", "gap-b-ref"), ""),
    ]);
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some(active.into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from("b")],
        ..Default::default()
    })
    .expect("persist state");
    let store = stores[0].clone();
    let mut recreated = false;
    let probe = move |access: &str| {
        if access == "gap-b-acc" {
            assert!(!recreated, "b is looked up once");
            recreated = true;
            let mut fresh = crate::profile::Profile::new("a".to_string(), None, None);
            crate::lock::with_state_lock(|held| {
                fresh.set_credentials(
                    serde_json::from_value(live_pair("gap-new-acc", "gap-new-ref")).ok(),
                    held,
                );
                crate::profile::save_new_profile(&fresh)
            })
            .expect("recreate a");
            fs::remove_file(stores[0].with_file_name(crate::profile_cache::ACCOUNT_ID_CACHE_FILE))
                .expect("drop the old a's anchor");
            return Ok(crate::profile::AccountId::from("uuid-gap-b"));
        }
        Ok(crate::profile::AccountId::from(match access {
            "gap-item-acc" | "gap-a-acc" => "uuid-gap-x",
            other => panic!("unexpected lookup {other}"),
        }))
    };
    (store, probe)
}

/// An active store that exists but does not parse gives the restore nothing
/// to put back, so it signs the item out, and the leg's line says so.
#[test]
fn the_leg_over_a_torn_active_store_says_it_signed_the_keychain_out() {
    let _home = crate::testutil::HomeSandbox::new();
    let stores = roster_holding(&[
        ("a", live_pair("torn-a-acc", "torn-a-ref"), "uuid-torn-a"),
        ("b", live_pair("torn-b-acc", "torn-b-ref"), "uuid-torn-b"),
    ]);
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("b".into()),
        profiles: vec![ProfileName::from("a"), ProfileName::from("b")],
        ..Default::default()
    })
    .expect("persist state");
    fs::write(&stores[1], b"{").expect("tear b's store");
    let item = newer_pair("torn-item-acc", "torn-item-ref");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    correct_bare_item(
        &item,
        Some(&ProfileName::from("b")),
        |_| Ok(crate::profile::AccountId::from("uuid-torn-a")),
        |_| Ok(true),
    );
    drop(capture);
    assert_eq!(stored_refresh_at(&stores[0]), "torn-item-ref");
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth: saved the Keychain login Claude Code wrote into a and signed the Keychain \
             out, since b has no login to put back"
                .to_string()
        ]
    );
}

fn stored_refresh_at(store: &std::path::Path) -> serde_json::Value {
    let held: serde_json::Value =
        serde_json::from_slice(&fs::read(store).expect("read")).expect("parse");
    held["claudeAiOauth"]["refreshToken"].clone()
}

/// A settle whose own lookup named the owner refuses once that owner is
/// recreated under its name while a later holder's lookup runs: the
/// recreated account takes nothing.
#[test]
fn a_settle_never_carries_into_an_account_recreated_during_its_lookups() {
    let _home = crate::testutil::HomeSandbox::new();
    let (store, probe) = roster_recreating_its_owner_during_the_fill("a");
    let item = newer_pair("gap-item-acc", "gap-item-ref");
    let err = settle_bare_item_before_write(&item, BareItemWriter::Switch, probe)
        .expect_err("the carry is refused");
    assert_eq!(
        format!("{err:#}"),
        "saving the macOS Keychain login into a: profile 'a' no longer exists"
    );
    assert_eq!(stored_refresh_at(&store), "gap-new-ref");
}

/// The daemon leg holds the same rule: an owner its own lookup named and
/// that was recreated during a later lookup takes nothing.
#[test]
fn the_leg_never_carries_into_an_account_recreated_during_its_lookups() {
    let _home = crate::testutil::HomeSandbox::new();
    let (store, probe) = roster_recreating_its_owner_during_the_fill("b");
    let item = newer_pair("gap-item-acc", "gap-item-ref");
    correct_bare_item(&item, Some(&ProfileName::from("b")), probe, |_| Ok(true));
    assert_eq!(stored_refresh_at(&store), "gap-new-ref");
}

/// A save into a store that already holds a later login of the account
/// writes nothing and hands the writer the item's key, so the write goes on
/// over an item that strands nothing; a save that lands hands back none.
#[test]
fn a_save_into_a_store_holding_a_later_login_hands_back_the_items_key() {
    let _home = crate::testutil::HomeSandbox::new();
    let stores = roster_holding(&[
        (
            "a",
            newer_pair("kept-store-acc", "kept-store-ref"),
            "uuid-a",
        ),
        (
            "b",
            live_pair("saved-store-acc", "saved-store-ref"),
            "uuid-b",
        ),
    ]);
    let older = live_pair("kept-item-acc", "kept-item-ref");
    let key: [u8; 32] = Sha256::digest(b"kept-item-acc").into();
    assert_eq!(
        save_bare_item_into(
            &ProfileName::from("a"),
            &crate::testutil::profile_id("a"),
            &older,
            BareItemWriter::Switch
        )
        .expect("save"),
        Some(key)
    );
    let kept: serde_json::Value =
        serde_json::from_slice(&fs::read(&stores[0]).expect("read")).expect("parse");
    assert_eq!(kept, newer_pair("kept-store-acc", "kept-store-ref"));

    let newer = newer_pair("saved-item-acc", "saved-item-ref");
    assert_eq!(
        save_bare_item_into(
            &ProfileName::from("b"),
            &crate::testutil::profile_id("b"),
            &newer,
            BareItemWriter::Switch
        )
        .expect("save"),
        None
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&stores[1]).expect("read")).expect("parse");
    assert_eq!(saved, newer);
}

/// A save into a name whose account moved after the save named it (a
/// delete and recreate) lands nothing: the recreated account keeps its own
/// login, and the save names the account it no longer finds.
#[test]
fn a_save_into_an_account_recreated_since_it_was_named_is_refused() {
    let _home = crate::testutil::HomeSandbox::new();
    let stores = roster_holding(&[("a", live_pair("old-store-acc", "old-store-ref"), "uuid-a")]);
    let named = crate::testutil::profile_id("a");
    let mut recreated = crate::profile::Profile::new("a".to_string(), None, None);
    crate::lock::with_state_lock(|held| {
        recreated.set_credentials(
            serde_json::from_value(live_pair("new-store-acc", "new-store-ref")).ok(),
            held,
        );
        crate::profile::save_new_profile(&recreated)
    })
    .expect("recreate");
    let before = fs::read(&stores[0]).expect("read");
    let item = newer_pair("item-acc", "item-ref");
    let err = save_bare_item_into(
        &ProfileName::from("a"),
        &named,
        &item,
        BareItemWriter::Switch,
    )
    .expect_err("the save is refused");
    assert_eq!(
        format!("{err:#}"),
        "saving the macOS Keychain login into a: profile 'a' no longer exists"
    );
    assert_eq!(fs::read(&stores[0]).expect("read"), before);
}

/// The rotation mirror hands its caller the guard's refusal instead of
/// reporting it as a landed write; the macOS-only module cannot build here,
/// so the signature and body are pinned by source.
#[test]
fn the_rotation_mirror_tells_its_caller_the_guard_refused() {
    let keychain = include_str!("../../src/keychain.rs");
    let mirror = keychain
        .split_once(
            "pub(crate) fn keychain_mirror_rotation(creds: &ClaudeCredentials) -> Result<bool> {",
        )
        .expect("the mirror answers whether its write was refused")
        .1
        .split_once("\n}\n")
        .expect("mirror closes")
        .0;
    assert!(
        !mirror.contains(".map(|_| ())"),
        "the guard's answer reaches the caller: {mirror}"
    );
    let returned = mirror
        .trim_end()
        .rsplit_once(";\n")
        .expect("the mirror serializes the login before it writes")
        .1
        .trim_start();
    assert_eq!(
        returned,
        "put_merged_at(\n        SERVICE,\n        &account,\n        &login,\n        \
         Keep::Everything,\n        existing,\n        \
         |item| crate::claude::bare_item_may_be_replaced(item, None),\n    )",
        "the mirror returns the reporting write's own answer, the guard deciding it"
    );
}

/// The daemon leg's line when its worker cannot start names what did not
/// run and why, under the daemon's prefix.
#[test]
fn the_legs_unstarted_worker_line_names_the_check() {
    assert_eq!(
        format!(
            "{}: {}",
            crate::logline::role(true),
            bare_item_leg_unstarted_line(&"Resource temporarily unavailable (os error 11)")
        ),
        "clauth daemon: could not start the macOS Keychain check: Resource temporarily \
         unavailable (os error 11)"
    );
}

/// The drain reads the item only while one `security` call still fits the
/// budget its tick armed; with none armed the read arms its own.
#[test]
fn the_drain_reads_the_item_only_while_the_budget_affords_one_call() {
    let call = std::time::Duration::from_secs(10);
    for (left, affordable) in [
        (None, true),
        (Some(std::time::Duration::from_secs(25)), true),
        (Some(std::time::Duration::from_secs(20)), true),
        (Some(std::time::Duration::from_millis(19_999)), true),
        (Some(std::time::Duration::from_secs(10)), true),
        (Some(std::time::Duration::from_millis(9_999)), false),
        (Some(std::time::Duration::ZERO), false),
    ] {
        assert_eq!(
            bare_item_read_affordable(left, call),
            affordable,
            "{left:?}"
        );
    }
}

/// The window the daemon tick arms affords the drain's item read at once:
/// a drain right after the arm reads the item rather than deferring every
/// queued switch until it gives up. 10 s is the macOS
/// `keychain::SECURITY_TIMEOUT`, spelled out since that module builds on
/// macOS alone.
#[test]
fn the_ticks_fresh_window_affords_the_drain_read() {
    let _tick = crate::lock::SharedSubprocessBudget::arm_clamped(crate::lock::subprocess_budget());
    let left = crate::lock::armed_budget_remaining();
    assert!(
        bare_item_read_affordable(left, std::time::Duration::from_secs(10)),
        "tick window left {left:?}"
    );
}

/// A guard that refuses after the settle, or with no settle before it, says
/// so in the refusal copy, naming the way out.
#[test]
fn a_writer_guards_refusal_names_the_capture() {
    for (writer, verb) in [
        (BareItemWriter::Switch, "switching"),
        (BareItemWriter::SignOut, "signing out"),
    ] {
        assert_eq!(
            format!("{:#}", bare_item_changed_refusal(writer)),
            format!(
                "the macOS Keychain holds a login no clauth account has saved; not {verb}, so \
                 that login is not lost; save it first with:  clauth capture <name>"
            )
        );
    }
}

/// Only an expired (or refused) login's prompt carries a tip, under its
/// choices: a refreshed login can be looked up.
#[test]
fn only_the_expired_prompt_tips_a_refresh() {
    assert_eq!(
        BareItemUnplaced::Expired.tip(),
        Some("tip: start `claude` once so it refreshes the login, then run this again")
    );
    for unplaced in [
        BareItemUnplaced::NotCached,
        BareItemUnplaced::SharedBy("p1".into(), "p2".into()),
        BareItemUnplaced::UnknownAccount,
    ] {
        assert_eq!(unplaced.tip(), None, "{unplaced:?}");
    }
}

/// The macOS-only writers and entries this file's guards rest on, pinned by
/// source since no Linux build compiles them: the rotation mirror's item
/// write runs the bare-item guard, and `clauth login` settles before the
/// browser login it collects, so a refused settle never discards it.
#[test]
fn the_rotation_mirror_guards_the_item_and_login_settles_before_the_browser() {
    let keychain = include_str!("../../src/keychain.rs");
    let mirror = keychain
        .split_once("pub(crate) fn keychain_mirror_rotation(")
        .expect("mirror defined")
        .1
        .split_once("\n}\n")
        .expect("mirror closes")
        .0;
    assert!(
        mirror.contains("crate::claude::bare_item_may_be_replaced(item, None)"),
        "the rotation mirror guards the item it replaces"
    );
    let main = include_str!("../../src/main.rs");
    let login = main
        .split_once("fn cmd_login(args: LoginArgs)")
        .expect("cmd_login defined")
        .1
        .split_once("\n}\n")
        .expect("cmd_login closes")
        .0;
    let at = |needle: &str| -> Vec<usize> { login.match_indices(needle).map(|(i, _)| i).collect() };
    let settles = at("settle_bare_item_for_cli(");
    let logins = at("browser_login_snapshot(");
    assert_eq!(
        (settles.len(), logins.len()),
        (2, 2),
        "two arms, one settle each"
    );
    assert!(
        settles[0] < logins[0] && logins[0] < settles[1] && settles[1] < logins[1],
        "each arm settles above its browser login: settles {settles:?}, logins {logins:?}"
    );
}

// ── the bare Keychain item holding another account's login (GH #106) ──────

fn bare_login(access: &str, refresh: Option<&str>) -> serde_json::Value {
    let mut login = serde_json::json!({ "accessToken": access, "expiresAt": 1000 });
    if let Some(refresh) = refresh {
        login["refreshToken"] = refresh.into();
    }
    serde_json::json!({ "claudeAiOauth": login })
}

fn bare_stores() -> Vec<(crate::profile::ProfileName, serde_json::Value)> {
    vec![
        ("cld1".into(), bare_login("cld1-a", Some("cld1-r"))),
        ("cld0".into(), bare_login("cld0-a", Some("cld0-r"))),
        ("kerry".into(), bare_login("kerry-a", Some("kerry-r"))),
    ]
}

#[test]
fn a_bare_item_with_no_login_is_inert() {
    let active = crate::profile::ProfileName::from("cld1");
    for item in [
        serde_json::json!({ "mcpOAuth": {} }),
        serde_json::json!({ "claudeAiOauth": { "accessToken": "" } }),
        serde_json::json!({}),
    ] {
        assert_eq!(
            classify_bare_item_login(&item, &active, &bare_stores()),
            BareItemLogin::Inert,
            "{item}"
        );
    }
}

#[test]
fn a_bare_item_holding_the_active_login_is_its_own() {
    let active = crate::profile::ProfileName::from("cld1");
    assert_eq!(
        classify_bare_item_login(
            &bare_login("cld1-a", Some("cld1-r")),
            &active,
            &bare_stores()
        ),
        BareItemLogin::ActiveOwn
    );
}

#[test]
fn a_bare_item_holding_a_siblings_login_names_its_owner() {
    let active = crate::profile::ProfileName::from("cld1");
    // Refresh token alone decides, so a refreshed access token still matches.
    assert_eq!(
        classify_bare_item_login(
            &bare_login("other-a", Some("cld0-r")),
            &active,
            &bare_stores()
        ),
        BareItemLogin::Foreign {
            owner: "cld0".into()
        }
    );
    // A mint carries no refresh token: its access token decides.
    assert_eq!(
        classify_bare_item_login(&bare_login("kerry-a", None), &active, &bare_stores()),
        BareItemLogin::Foreign {
            owner: "kerry".into()
        }
    );
}

/// A Claude Code refresh mints a whole successor pair, so the item matches no
/// store by token: the active account's own successor included.
#[test]
fn a_bare_item_holding_a_successor_pair_is_unmatched() {
    let active = crate::profile::ProfileName::from("cld1");
    assert_eq!(
        classify_bare_item_login(
            &bare_login("succ-a", Some("succ-r")),
            &active,
            &bare_stores()
        ),
        BareItemLogin::Unmatched
    );
}

#[test]
fn a_token_two_siblings_hold_is_unmatched() {
    let active = crate::profile::ProfileName::from("cld1");
    let mut stores = bare_stores();
    stores.push(("dup".into(), bare_login("dup-a", Some("cld0-r"))));
    assert_eq!(
        classify_bare_item_login(&bare_login("x", Some("cld0-r")), &active, &stores),
        BareItemLogin::Unmatched
    );
}

#[test]
fn an_account_id_names_the_one_profile_cached_with_it() {
    let anchors: Vec<(
        crate::profile::ProfileName,
        Option<crate::profile::AccountId>,
    )> = vec![
        ("cld1".into(), Some("uuid-1".into())),
        ("cld0".into(), Some("uuid-0".into())),
        ("blank".into(), Some("".into())),
        ("none".into(), None),
    ];
    assert_eq!(
        profile_for_account_id("uuid-0", &anchors),
        Some(&crate::profile::ProfileName::from("cld0"))
    );
    assert_eq!(profile_for_account_id("uuid-9", &anchors), None);
    assert_eq!(
        profile_for_account_id("", &anchors),
        None,
        "two blanks never match"
    );
    assert_eq!(profile_for_account_id("  ", &anchors), None);
}

/// Two profiles cached with one account id cannot say which store takes the
/// login, so nothing is placed.
#[test]
fn an_account_id_two_profiles_hold_names_nobody() {
    let anchors: Vec<(
        crate::profile::ProfileName,
        Option<crate::profile::AccountId>,
    )> = vec![
        ("cld0".into(), Some("uuid-0".into())),
        ("cld0-copy".into(), Some("uuid-0".into())),
    ];
    assert_eq!(profile_for_account_id("uuid-0", &anchors), None);
}

#[test]
fn the_bare_item_correction_follows_the_owner() {
    let active = crate::profile::ProfileName::from("cld1");
    let cld0 = crate::profile::ProfileName::from("cld0");
    assert_eq!(
        bare_item_correction(&BareItemLogin::Inert, None, &active),
        BareItemCorrection::Nothing
    );
    assert_eq!(
        bare_item_correction(&BareItemLogin::ActiveOwn, None, &active),
        BareItemCorrection::Nothing
    );
    assert_eq!(
        bare_item_correction(
            &BareItemLogin::Foreign {
                owner: cld0.clone()
            },
            None,
            &active
        ),
        BareItemCorrection::Rescue {
            owner: cld0.clone()
        }
    );
    assert_eq!(
        bare_item_correction(&BareItemLogin::Unmatched, Some(&cld0), &active),
        BareItemCorrection::Rescue { owner: cld0 }
    );
}

/// The active account's own successor goes INTO the active store: restoring
/// the store's spent pair over it would strand the only live refresh token.
#[test]
fn the_active_accounts_successor_is_adopted_never_restored_over() {
    let active = crate::profile::ProfileName::from("cld1");
    assert_eq!(
        bare_item_correction(&BareItemLogin::Unmatched, Some(&active), &active),
        BareItemCorrection::AdoptIntoActive
    );
}

#[test]
fn an_unplaced_bare_item_is_warned_about_and_left() {
    let active = crate::profile::ProfileName::from("cld1");
    assert_eq!(
        bare_item_correction(&BareItemLogin::Unmatched, None, &active),
        BareItemCorrection::Warn
    );
}

#[test]
fn the_rescue_line_names_both_accounts() {
    assert_eq!(
        foreign_item_rescued_line("cld0", "cld1"),
        "saved the Keychain login Claude Code wrote into cld0 and put cld1 back"
    );
}

#[test]
fn a_startup_relink_refusal_names_the_relink() {
    assert_eq!(
        format!("{:#}", bare_item_changed_refusal(BareItemWriter::Relink)),
        "the macOS Keychain holds a login no clauth account has saved; not relinking, so that \
         login is not lost; save it first with:  clauth capture <name>"
    );
    assert_eq!(BareItemWriter::Relink.action(), "relink");
}

#[test]
fn a_startup_relink_refusal_asks_for_no_switch() {
    assert_eq!(
        format!(
            "{:#}",
            bare_item_unplaced_refusal(BareItemWriter::Relink, "offline")
        ),
        "the macOS Keychain holds a login no clauth account has saved yet, and clauth could not \
         look up its owner (offline); not relinking, so that login is not lost"
    );
    assert_eq!(
        format!(
            "{:#}",
            bare_item_owner_refusal(&ProfileName::from("cld0"), BareItemWriter::Relink)
        ),
        "the macOS Keychain holds cld0's login, but cld0's saved login is mid-rotation or \
         unreadable; not relinking, so that login is not lost"
    );
    assert_eq!(
        format!(
            "{:#}",
            bare_item_unplaced_refusal(BareItemWriter::Switch, "offline")
        ),
        "the macOS Keychain holds a login no clauth account has saved yet, and clauth could not \
         look up its owner (offline); not switching, so that login is not lost; run the switch \
         again once online"
    );
    assert_eq!(
        format!(
            "{:#}",
            bare_item_owner_refusal(&ProfileName::from("cld0"), BareItemWriter::SignOut)
        ),
        "the macOS Keychain holds cld0's login, but cld0's saved login is mid-rotation or \
         unreadable; not signing out, so that login is not lost; try again in a minute"
    );
}

/// A sign-out that only signs the item out (a delete, a log-out, a token
/// clear, a logged-out shell's heal) runs no switch, so its refusals say to
/// try again, not to run a switch again.
#[test]
fn a_sign_out_only_refusal_says_to_try_again() {
    assert_eq!(
        format!(
            "{:#}",
            bare_item_unplaced_refusal(BareItemWriter::SignOutOnly, "offline")
        ),
        "the macOS Keychain holds a login no clauth account has saved yet, and clauth could not \
         look up its owner (offline); not signing out, so that login is not lost; try again once \
         online"
    );
    assert_eq!(
        format!(
            "{:#}",
            bare_item_owner_refusal(&ProfileName::from("cld0"), BareItemWriter::SignOutOnly)
        ),
        "the macOS Keychain holds cld0's login, but cld0's saved login is mid-rotation or \
         unreadable; not signing out, so that login is not lost; try again in a minute"
    );
}

#[test]
fn an_owner_lookup_that_cannot_start_names_what_failed() {
    assert_eq!(
        bare_item_probe_unstarted_line(&std::io::Error::other("Resource temporarily unavailable")),
        "could not start the macOS Keychain owner lookup: Resource temporarily unavailable"
    );
}

// ── copied rolling bearers ──────────────────────────────────────────────────

fn rolled(access: &str, expires_at: i64) -> serde_json::Value {
    serde_json::json!({ "claudeAiOauth": {
        "accessToken": access,
        "expiresAt": expires_at,
        "scopes": ["user:inference", "user:profile"],
        "subscriptionType": "max"
    }})
}

fn item_with(access: &str) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": { "accessToken": access, "expiresAt": 5, "subscriptionType": "max" },
        "mcpOAuth": { "sentry": { "accessToken": "mcp", "expiresAt": 9 } }
    })
}

/// The item side of the re-point rule alone: the item still holds exactly the
/// revoked bearer, refreshless. Whatever the sidecar holds, an item failing
/// this has nothing to re-point, now or later.
#[test]
fn an_item_holds_the_revoked_bearer_only_as_its_exact_refreshless_copy() {
    assert!(item_holds_revoked(&item_with("old"), "old"));
    assert!(
        !item_holds_revoked(&item_with("other"), "old"),
        "another bearer"
    );
    assert!(
        !item_holds_revoked(&item_with("old"), ""),
        "an empty revoked bearer"
    );
    let mut with_refresh = item_with("old");
    with_refresh["claudeAiOauth"]["refreshToken"] = serde_json::json!("rt");
    assert!(!item_holds_revoked(&with_refresh, "old"), "a real login");
    let mut misfilled = item_with("old");
    misfilled["claudeAiOauth"]["refreshToken"] = serde_json::json!("");
    assert!(!item_holds_revoked(&misfilled, "old"), "a mis-fill");
    assert!(
        !item_holds_revoked(&serde_json::json!({ "mcpOAuth": {} }), "old"),
        "no login block"
    );
    assert!(
        !item_holds_revoked(&serde_json::json!({ "claudeAiOauth": 7 }), "old"),
        "a garbage block"
    );
    assert!(
        item_holds_revoked(&item_with("old"), "old")
            && !copied_bearer_repoint(&item_with("old"), "old", &rolled("new", i64::MAX), 0, true),
        "an item holding the revoked bearer while the sidecar is behind its chain is not yet re-pointable, not settled"
    );
}

#[test]
fn a_stamp_revokes_only_a_rolling_bearer_it_replaces() {
    let token =
        |access: &str, sub: Option<&str>, refresh: Option<&str>| crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: refresh.map(str::to_string),
            expires_at: Some(5),
            scopes: Some(vec![
                "user:inference".into(),
                "user:sessions:claude_code".into(),
            ]),
            subscription_type: sub.map(str::to_string),
            ..crate::profile::OAuthToken::default_extra()
        };
    assert_eq!(
        revoked_by_stamp(Some(&token("old", Some("max"), None)), "new"),
        Some("old".to_string())
    );
    assert_eq!(
        revoked_by_stamp(Some(&token("new", Some("max"), None)), "new"),
        None
    );
    assert_eq!(
        revoked_by_stamp(Some(&token("mint", None, None)), "new"),
        None,
        "a mint"
    );
    assert_eq!(
        revoked_by_stamp(Some(&token("old", Some("max"), Some("r"))), "new"),
        None,
        "a mis-fill"
    );
    assert_eq!(revoked_by_stamp(None, "new"), None, "the arming stamp");
}

#[test]
fn a_copied_bearer_is_repointed_only_when_it_is_the_revoked_one() {
    let now = 1_000;
    let live = rolled("new", now + 60_000);
    let mut item = item_with("old");
    assert!(copied_bearer_repoint(&item, "old", &live, now, false));
    assert!(repoint_copied_bearer(&mut item, "old", &live, now, false));
    assert_eq!(item["claudeAiOauth"], live["claudeAiOauth"]);
    assert_eq!(
        item["mcpOAuth"]["sentry"]["accessToken"], "mcp",
        "other keys kept"
    );
    assert!(
        !repoint_copied_bearer(&mut item, "old", &live, now, false),
        "then caught up"
    );

    // A static mint on a member later flipped to rolling: not the revoked bearer.
    let mint = serde_json::json!({ "claudeAiOauth": {
        "accessToken": "mint", "expiresAt": 9,
        "scopes": ["user:inference", "user:sessions:claude_code"] } });
    assert!(!copied_bearer_repoint(&mint, "old", &live, now, false));
    // Another account's bearer (a row whose member lags the item): not this one.
    assert!(!copied_bearer_repoint(
        &item_with("other-account"),
        "old",
        &live,
        now,
        false
    ));
    // A real login, and `refreshToken: ""`, which classifies as a mis-fill.
    for refresh in ["r", ""] {
        let login = serde_json::json!({ "claudeAiOauth": {
            "accessToken": "old", "refreshToken": refresh, "expiresAt": 5 } });
        assert!(
            !copied_bearer_repoint(&login, "old", &live, now, false),
            "{refresh:?}"
        );
    }
    // A sidecar behind its own chain holds a bearer the rotation revoked too.
    assert!(!copied_bearer_repoint(
        &item_with("old"),
        "old",
        &live,
        now,
        true
    ));
    // A dead sidecar, a mint sidecar, one still on the revoked bearer.
    assert!(!copied_bearer_repoint(
        &item_with("old"),
        "old",
        &rolled("new", now),
        now,
        false
    ));
    assert!(!copied_bearer_repoint(
        &item_with("old"),
        "old",
        &mint,
        now,
        false
    ));
    assert!(!copied_bearer_repoint(
        &item_with("old"),
        "old",
        &rolled("old", now + 60_000),
        now,
        false
    ));
    // Nothing revoked.
    assert!(!copied_bearer_repoint(
        &item_with(""),
        "",
        &live,
        now,
        false
    ));
    // Garbage on either side.
    for garbage in [
        serde_json::json!("torn"),
        serde_json::json!(null),
        serde_json::json!({}),
        serde_json::json!({ "claudeAiOauth": "torn" }),
    ] {
        assert!(
            !copied_bearer_repoint(&garbage, "old", &live, now, false),
            "{garbage}"
        );
        assert!(!copied_bearer_repoint(
            &item_with("old"),
            "old",
            &garbage,
            now,
            false
        ));
        let mut copy = garbage.clone();
        assert!(!repoint_copied_bearer(&mut copy, "old", &live, now, false));
        assert_eq!(copy, garbage);
    }
}

// ── stale copies no stamp names ─────────────────────────────────────────────

fn sidecar_token(access: &str, expires_at: i64) -> crate::profile::OAuthToken {
    serde_json::from_value(rolled(access, expires_at)["claudeAiOauth"].clone()).expect("rolled")
}

/// The sweep's item rule: a rolling copy that differs from the member's live
/// sidecar and is no other profile's current bearer is stale; the sidecar
/// itself, a real login, a mint, a foreign bearer and garbage are not.
#[test]
fn a_stale_copied_bearer_is_only_an_older_rolling_copy_of_the_members_sidecar() {
    let now = 1_000;
    let live = sidecar_token("new", now + 60_000);
    assert_eq!(
        stale_copied_bearer(&item_with("old"), &live, now, false, &[]),
        Some("old".to_string())
    );
    assert_eq!(
        stale_copied_bearer(&item_with("new"), &live, now, false, &[]),
        None,
        "the item already holds the current bearer"
    );
    let mut with_refresh = item_with("old");
    with_refresh["claudeAiOauth"]["refreshToken"] = serde_json::json!("r");
    assert_eq!(
        stale_copied_bearer(&with_refresh, &live, now, false, &[]),
        None,
        "a real login"
    );
    let mint = serde_json::json!({ "claudeAiOauth": {
        "accessToken": "old", "expiresAt": 5, "scopes": ["user:inference"]
    }});
    assert_eq!(
        stale_copied_bearer(&mint, &live, now, false, &[]),
        None,
        "a static mint"
    );
    assert_eq!(
        stale_copied_bearer(&item_with("old"), &live, now, false, &["old".to_string()]),
        None,
        "another profile's current bearer"
    );
    for garbage in [
        serde_json::json!({ "mcpOAuth": {} }),
        serde_json::json!({ "claudeAiOauth": 7 }),
        item_with(""),
    ] {
        assert_eq!(stale_copied_bearer(&garbage, &live, now, false, &[]), None);
    }
}

/// Nothing is stale against a sidecar that could not replace it: one behind
/// its chain, one past its expiry, one with no expiry, one with an empty
/// bearer and a static mint.
#[test]
fn nothing_is_stale_against_a_sidecar_that_cannot_replace_it() {
    let now = 1_000;
    let item = item_with("old");
    let live = sidecar_token("new", now + 60_000);
    assert!(sidecar_can_replace_copy(&live, now, false));
    assert_eq!(
        stale_copied_bearer(&item, &live, now, true, &[]),
        None,
        "behind its chain"
    );
    let expired = sidecar_token("new", now);
    assert_eq!(
        stale_copied_bearer(&item, &expired, now, false, &[]),
        None,
        "expired"
    );
    let mut no_expiry = live.clone();
    no_expiry.expires_at = None;
    assert_eq!(
        stale_copied_bearer(&item, &no_expiry, now, false, &[]),
        None,
        "no expiry"
    );
    assert_eq!(
        stale_copied_bearer(&item, &sidecar_token("", now + 60_000), now, false, &[]),
        None,
        "an empty bearer"
    );
    let mut mint = live;
    mint.subscription_type = None;
    mint.scopes = Some(vec!["user:inference".to_string()]);
    assert_eq!(
        stale_copied_bearer(&item, &mint, now, false, &[]),
        None,
        "a static mint"
    );
}

/// A profile carrying `ENDPOINT = value` and nothing else.
fn endpoint_profile(name: &str, value: &str) -> Profile {
    let mut profile = Profile::new(name.to_string(), None, None);
    profile
        .env
        .insert("ENDPOINT".to_string(), value.to_string());
    profile
}

/// The live `~/.claude/settings.json` env value of `ENDPOINT`.
fn live_endpoint() -> Option<String> {
    let settings: serde_json::Value =
        read_json_file(&claude_settings_path().expect("settings path")).expect("live settings");
    settings["env"]["ENDPOINT"].as_str().map(str::to_string)
}

fn seed_live_endpoint(value: &str) {
    crate::profile::atomic_write(
        &claude_settings_path().expect("settings path"),
        format!("{{\"env\":{{\"ENDPOINT\":\"{value}\"}}}}"),
    )
    .expect("seed live settings");
}

fn saved_base_env_record() -> std::path::PathBuf {
    crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("base-env.json")
}

#[test]
fn a_cover_handed_between_profiles_restores_the_users_value_not_the_first_profiles() {
    let _home = HomeSandbox::new();
    seed_live_endpoint("user");
    let strip = ["ENDPOINT".to_string()];
    apply_profile_to_claude_settings(&endpoint_profile("p", "p-value"), &[]).expect("cover");
    apply_profile_to_claude_settings(&endpoint_profile("q", "q-value"), &strip)
        .expect("hand the cover to q");
    assert_eq!(live_endpoint().as_deref(), Some("q-value"));
    apply_profile_to_claude_settings(&Profile::new("r".to_string(), None, None), &strip)
        .expect("end the cover");
    assert_eq!(
        live_endpoint().as_deref(),
        Some("user"),
        "the value p held over the user's is p's own, never saved as the user's"
    );
}

#[test]
fn the_saved_value_is_owner_only_while_covered_and_goes_when_the_live_cover_ends() {
    let _home = HomeSandbox::new();
    seed_live_endpoint("user");
    apply_profile_to_claude_settings(&endpoint_profile("p", "p-value"), &[]).expect("cover");
    assert!(
        saved_base_env_record().exists(),
        "the cover saves the user's value"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(saved_base_env_record())
            .expect("record metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the saved value is owner-only");
    }
    apply_profile_to_claude_settings(
        &Profile::new("r".to_string(), None, None),
        &["ENDPOINT".to_string()],
    )
    .expect("end the cover");
    assert_eq!(live_endpoint().as_deref(), Some("user"));
    let record: serde_json::Value =
        read_json_file(&saved_base_env_record()).expect("the stamped record stays");
    assert_eq!(
        record["keys"].get("ENDPOINT"),
        None,
        "the cover ending in the live file retires the saved value"
    );
}

#[test]
fn an_entry_a_crash_left_behind_never_outranks_the_users_later_value() {
    let _home = HomeSandbox::new();
    seed_live_endpoint("user-later");
    // A crash between a restore's live write and its retire leaves the entry
    // naming the value the user has since changed.
    atomic_write_600(
        &saved_base_env_record(),
        r#"{"v":1,"keys":{"ENDPOINT":{"base":"user-earlier","wrote":"f7f649ef12157671b2a5e395acfdeb457567b106fa30069f0536687e935e1f5f"}}}"#,
    )
    .expect("seed the left-behind entry");
    apply_profile_to_claude_settings(&endpoint_profile("p", "p-value"), &[]).expect("cover");
    apply_profile_to_claude_settings(
        &Profile::new("r".to_string(), None, None),
        &["ENDPOINT".to_string()],
    )
    .expect("end the cover");
    assert_eq!(live_endpoint().as_deref(), Some("user-later"));
}

#[test]
fn an_unparseable_saved_record_refuses_the_uncover_without_quoting_it() {
    let _home = HomeSandbox::new();
    seed_live_endpoint("p-value");
    atomic_write_600(&saved_base_env_record(), r#"{"ENDPOINT":"sk-saved-secret""#)
        .expect("seed a torn record");
    let error = apply_profile_to_claude_settings(
        &Profile::new("r".to_string(), None, None),
        &["ENDPOINT".to_string()],
    )
    .expect_err("an unreadable saved value refuses the write that would lose it");
    let text = format!("{error:#}");
    assert!(text.contains("base-env.json"), "names the record: {text}");
    assert!(
        !text.contains("sk-saved-secret"),
        "the error never quotes a saved value"
    );
    assert_eq!(
        live_endpoint().as_deref(),
        Some("p-value"),
        "the refused write leaves the live file as it was"
    );
}

// ── model keys: an unset row removes only the value clauth wrote ────────────

/// Every settings key a `[models]` row writes, with whether it rides `env`.
const EVERY_MODEL_KEY: [(&str, bool); 7] = [
    ("model", false),
    ("advisorModel", false),
    ("ANTHROPIC_DEFAULT_OPUS_MODEL", true),
    ("ANTHROPIC_DEFAULT_SONNET_MODEL", true),
    ("ANTHROPIC_DEFAULT_HAIKU_MODEL", true),
    ("ANTHROPIC_DEFAULT_FABLE_MODEL", true),
    ("CLAUDE_CODE_SUBAGENT_MODEL", true),
];

/// A profile with a row for every model key, each `"{tag}-{key}"`.
fn every_model_row(name: &str, tag: &str) -> Profile {
    let mut profile = Profile::new(name.to_string(), None, None);
    let row = |key: &str| Some(format!("{tag}-{key}"));
    let models = &mut profile.models;
    models.default = row("model");
    models.advisor = row("advisorModel");
    models.opus = row("ANTHROPIC_DEFAULT_OPUS_MODEL");
    models.sonnet = row("ANTHROPIC_DEFAULT_SONNET_MODEL");
    models.haiku = row("ANTHROPIC_DEFAULT_HAIKU_MODEL");
    models.fable = row("ANTHROPIC_DEFAULT_FABLE_MODEL");
    models.subagent = row("CLAUDE_CODE_SUBAGENT_MODEL");
    profile
}

/// Each model key's value in `settings`, in [`EVERY_MODEL_KEY`] order.
fn model_values(settings: &serde_json::Value) -> Vec<Option<String>> {
    EVERY_MODEL_KEY
        .iter()
        .map(|&(key, in_env)| {
            let held = if in_env {
                settings["env"].get(key)
            } else {
                settings.get(key)
            };
            held.and_then(|v| v.as_str()).map(str::to_string)
        })
        .collect()
}

/// `"{tag}-{key}"` for every model key, as [`model_values`] reads them.
fn tagged_models(tag: &str) -> Vec<Option<String>> {
    EVERY_MODEL_KEY
        .iter()
        .map(|(key, _)| Some(format!("{tag}-{key}")))
        .collect()
}

fn live_settings_value() -> serde_json::Value {
    read_json_file(&claude_settings_path().expect("settings path")).expect("live settings")
}

/// Hand-edit every model key of the live file to `"{tag}-{key}"`, as a
/// `/model` pick or an edit in an editor would.
fn hand_set_every_live_model(tag: &str) {
    let mut live = live_settings_value();
    for (key, in_env) in EVERY_MODEL_KEY {
        let value = serde_json::json!(format!("{tag}-{key}"));
        if in_env {
            live["env"][key] = value;
        } else {
            live[key] = value;
        }
    }
    crate::profile::atomic_write(
        &claude_settings_path().expect("settings path"),
        serde_json::to_string(&live).expect("ser"),
    )
    .expect("hand-edit live settings");
}

fn seed_live_settings(json: &str) {
    let path = claude_settings_path().expect("settings path");
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir ~/.claude");
    crate::profile::atomic_write(&path, json).expect("seed live settings");
}

fn built_over_live(profile: &Profile) -> serde_json::Value {
    let json = build_claude_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        profile,
        &[],
    )
    .expect("build settings");
    serde_json::from_str(&json).expect("parse settings")
}

/// The live apply behind a switch: every model value clauth wrote leaves on
/// an account without the rows (a preset's ids never follow onto it), every
/// value the user set instead stays, and a row still writes over either; the
/// user's value it wrote over comes back on the next account without rows.
#[test]
fn an_unset_model_row_removes_only_the_value_clauth_wrote_live() {
    let _home = HomeSandbox::new();
    seed_live_settings(r#"{"theme":"dark"}"#);
    let rowless = Profile::new("plain".to_string(), None, None);

    apply_profile_to_claude_settings(&every_model_row("preset", "preset"), &[]).expect("rows");
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("preset")
    );
    apply_profile_to_claude_settings(&rowless, &[]).expect("rowless");
    assert_eq!(
        model_values(&live_settings_value()),
        vec![None; 7],
        "every value clauth wrote leaves"
    );
    assert_eq!(live_settings_value()["theme"], "dark", "other keys stay");

    apply_profile_to_claude_settings(&every_model_row("preset", "preset"), &[]).expect("rows");
    hand_set_every_live_model("mine");
    apply_profile_to_claude_settings(&rowless, &[]).expect("rowless");
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("mine"),
        "every value the user set stays"
    );

    apply_profile_to_claude_settings(&every_model_row("other", "other"), &[]).expect("rows");
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("other"),
        "a row writes over the user's value"
    );
    apply_profile_to_claude_settings(&rowless, &[]).expect("rowless");
    assert_eq!(model_values(&live_settings_value()), tagged_models("mine"));
}

/// A `clauth start` copy and the start walk's demand read build over the live
/// file with the same rule: the user's `/model` pick follows a member without
/// a `default` row, the active account's own rows do not. An isolated build
/// has no base and keeps nothing.
#[test]
fn a_shared_start_build_keeps_the_users_model_and_drops_the_ones_clauth_wrote() {
    let _home = HomeSandbox::new();
    seed_live_settings("{}");
    apply_profile_to_claude_settings(&every_model_row("active", "active"), &[]).expect("rows");
    let mut live = live_settings_value();
    live["model"] = serde_json::json!("pick");
    crate::profile::atomic_write(
        &claude_settings_path().expect("settings path"),
        serde_json::to_string(&live).expect("ser"),
    )
    .expect("a /model pick");

    let member = Profile::new("member".to_string(), None, None);
    let mut expected = vec![None; 7];
    expected[0] = Some("pick".to_string());
    assert_eq!(model_values(&built_over_live(&member)), expected);

    let demand = runtime_model_sources(
        Some(&claude_settings_path().expect("settings path")),
        &member,
        &[],
    );
    assert_eq!(demand.model.as_deref(), Some("pick"));
    assert_eq!(demand.advisor, None, "the active account's advisor row");
    assert_eq!(
        demand.env_subagent, None,
        "the active account's subagent row"
    );
    assert_eq!(demand.env_opus, None, "the active account's opus remap");

    let isolated = runtime_model_sources(None, &member, &[]);
    assert_eq!(isolated.model, None, "an isolated build keeps nothing");
}

/// A record that does not parse refuses a build that must decide whether a
/// model value clauth may have written leaves, live or for a session, without
/// quoting the record and leaving the live file as it was. A live apply that
/// writes a model row refuses too, since no entry could say clauth wrote it; a
/// session build over the same record lands.
#[test]
fn an_unparseable_record_refuses_a_model_removal_it_would_decide() {
    let _home = HomeSandbox::new();
    seed_live_settings("{}");
    apply_profile_to_claude_settings(&every_model_row("preset", "preset"), &[]).expect("rows");
    atomic_write_600(&saved_base_env_record(), r#"{"models":"sk-saved-secret""#)
        .expect("seed a torn record");
    let rowless = Profile::new("plain".to_string(), None, None);

    let error = apply_profile_to_claude_settings(&rowless, &[])
        .expect_err("an unreadable record refuses the removal");
    let text = format!("{error:#}");
    assert!(text.contains("base-env.json"), "names the record: {text}");
    assert!(!text.contains("sk-saved-secret"), "never quotes it");
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("preset"),
        "the refused write leaves the live file as it was"
    );
    build_claude_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &rowless,
        &[],
    )
    .expect_err("a session build refuses the same decision");

    let live_before = model_values(&live_settings_value());
    let error = apply_profile_to_claude_settings(&every_model_row("other", "other"), &[])
        .expect_err("a live apply that writes a model row refuses");
    assert!(format!("{error:#}").contains("base-env.json"), "{error:#}");
    assert_eq!(
        model_values(&live_settings_value()),
        live_before,
        "the refused apply leaves the live file as it was"
    );
    let copy = build_claude_settings_json(
        Some(&claude_settings_path().expect("settings path")),
        &every_model_row("other", "other"),
        &[],
    )
    .expect("a session build over the same record lands");
    assert!(
        copy.contains("other-model"),
        "the session copy carries the rows: {copy}"
    );
}

/// With no record at all (the first build after an upgrade, before any live
/// apply recorded a model), a model value is the user's unless an outgoing
/// account's own row is that value; with none active, every account counts,
/// and with no accounts nothing does.
#[test]
fn with_no_record_a_hand_set_model_stays() {
    let _home = HomeSandbox::new();
    seed_live_settings(r#"{"model":"pick","env":{"CLAUDE_CODE_SUBAGENT_MODEL":"mine"}}"#);
    assert!(!saved_base_env_record().exists(), "control: no record");
    let rowless = Profile::new("plain".to_string(), None, None);
    let mut expected = vec![None; 7];
    expected[0] = Some("pick".to_string());
    expected[6] = Some("mine".to_string());
    assert_eq!(
        model_values(&built_over_live(&rowless)),
        expected,
        "a session build keeps both"
    );
    apply_profile_to_claude_settings(&rowless, &[]).expect("rowless");
    assert_eq!(model_values(&live_settings_value()), expected);
    let record: serde_json::Value =
        read_json_file(&saved_base_env_record()).expect("the apply stamps the record");
    assert_eq!(
        record["models"],
        serde_json::json!({}),
        "and records no model"
    );
}

/// A crash between the record's pre-write and the live write never turns
/// clauth's value into the user's: a removal that did not land, and a row
/// that replaced another but did not land, both still leave on the retry.
#[test]
fn a_failed_live_write_leaves_clauths_model_values_clauths() {
    let home = HomeSandbox::new();
    seed_live_settings("{}");
    let rowless = Profile::new("plain".to_string(), None, None);
    apply_profile_to_claude_settings(&every_model_row("preset", "preset"), &[]).expect("rows");

    {
        let _fault = FailLiveSettingsWrite::new(&home);
        apply_profile_to_claude_settings(&rowless, &[]).expect_err("the removal fails");
    }
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("preset")
    );
    apply_profile_to_claude_settings(&rowless, &[]).expect("retry");
    assert_eq!(model_values(&live_settings_value()), vec![None; 7]);

    apply_profile_to_claude_settings(&every_model_row("preset", "preset"), &[]).expect("rows");
    {
        let _fault = FailLiveSettingsWrite::new(&home);
        apply_profile_to_claude_settings(&every_model_row("other", "other"), &[])
            .expect_err("the replacement fails");
    }
    assert_eq!(
        model_values(&live_settings_value()),
        tagged_models("preset")
    );
    apply_profile_to_claude_settings(&rowless, &[]).expect("rowless");
    assert_eq!(
        model_values(&live_settings_value()),
        vec![None; 7],
        "the value the failed write would have replaced is still clauth's"
    );
}

/// A v1 record holding `models` (the shape the model-key change's own commits
/// wrote) still has its digests honoured: a switch removes the model value
/// clauth wrote and keeps a value the record does not name.
#[test]
fn a_v1_record_holding_models_keeps_the_removal_it_judged() {
    let _home = HomeSandbox::new();
    seed_live_settings(r#"{"model":"clauths-model","advisorModel":"mine"}"#);
    // The SHA-256 of the JSON value `"clauths-model"`, pinned as a known
    // answer so a change to the digest format reds here.
    let record = serde_json::json!({
        "v": 1,
        "active": "a",
        "migrating": false,
        "keys": {},
        "models": {"model": {"wrote": "9b4b4e004290fa2f9c0c695205f229cf3d46dc95fd1b8d1fa52ab689ae104505"}},
    });
    atomic_write_600(
        &saved_base_env_record(),
        serde_json::to_string(&record).expect("ser"),
    )
    .expect("seed a v1 record holding models");
    apply_profile_to_claude_settings(&Profile::new("plain".to_string(), None, None), &[])
        .expect("rowless");
    let live = live_settings_value();
    assert_eq!(
        live.get("model"),
        None,
        "the value clauth wrote leaves: {live}"
    );
    assert_eq!(
        live["advisorModel"], "mine",
        "a value the record does not name stays: {live}"
    );
}

/// A v1 record with no `models` (the shape a clauth before the v2 bump wrote)
/// still reads as the migration: the one account it names has its own model
/// value removed, and another account's own value stays.
#[test]
fn a_v1_record_without_models_reads_as_the_migration() {
    let _home = HomeSandbox::new();
    save_profile(&every_model_row("a", "preset")).expect("save the account the record names");
    save_profile(&every_model_row("c", "c")).expect("save another account");
    let state = crate::profile::AppState {
        profiles: vec!["a".into(), "c".into()],
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("persist the roster");
    seed_live_settings(r#"{"model":"preset-model","advisorModel":"c-advisorModel"}"#);
    atomic_write_600(
        &saved_base_env_record(),
        r#"{"v":1,"active":"a","migrating":true,"keys":{}}"#,
    )
    .expect("seed a v1 record without models");
    apply_profile_to_claude_settings(&Profile::new("plain".to_string(), None, None), &[])
        .expect("rowless");
    let live = live_settings_value();
    assert_eq!(
        live.get("model"),
        None,
        "the recorded account's own value leaves: {live}"
    );
    assert_eq!(
        live["advisorModel"], "c-advisorModel",
        "another account's own value stays: only the recorded account was judged: {live}"
    );
}

/// A v1 record holding `model_effort`, a field no v1 writer knew, is refused
/// as the unreadable record it is: a build that must judge a model key writes
/// neither file.
#[test]
fn a_v1_record_holding_model_effort_is_refused() {
    let _home = HomeSandbox::new();
    seed_live_settings(r#"{"model":"pick"}"#);
    atomic_write_600(
        &saved_base_env_record(),
        r#"{"v":1,"active":"a","migrating":false,"keys":{},"model_effort":{"model":{"wrote":"sk-v1-secret"}}}"#,
    )
    .expect("seed a v1 record with a v2-only field");
    let settings = claude_settings_path().expect("settings path");
    let live_before = fs::read(&settings).expect("read the live file");
    let record_before = fs::read(saved_base_env_record()).expect("read the record");
    let error =
        apply_profile_to_claude_settings(&Profile::new("plain".to_string(), None, None), &[])
            .expect_err("a v1 record holding model_effort is refused");
    let text = format!("{error:#}");
    assert!(text.contains("base-env.json"), "names the record: {text}");
    assert!(
        !text.contains("sk-v1-secret"),
        "never quotes a saved value: {text}"
    );
    assert_eq!(
        live_settings_value()["model"],
        "pick",
        "the refused write leaves the live file as it was"
    );
    assert_eq!(
        fs::read(&settings).expect("read the live file"),
        live_before,
        "the live file's bytes stay as they were"
    );
    assert_eq!(
        fs::read(saved_base_env_record()).expect("read the record"),
        record_before,
        "and so do the record's"
    );
}

/// A record written before `marker` existed reads as it always did: its open
/// migration judges the live file against the account it names whatever the
/// marker says, so a value only another account writes stays the user's.
/// From that apply on, the record names the marker it saw.
#[test]
fn a_record_without_the_marker_field_reads_as_before() {
    let _home = HomeSandbox::new();
    save_profile(&every_model_row("a", "a")).expect("save the account the record names");
    save_profile(&Profile::new("b".to_string(), None, None)).expect("save the active account");
    save_profile(&every_model_row("c", "c")).expect("save another account");
    let state = crate::profile::AppState {
        profiles: vec!["a".into(), "b".into(), "c".into()],
        active_profile: Some("b".into()),
        ..crate::profile::AppState::default()
    };
    crate::profile::save_app_state(&state).expect("persist the roster");
    seed_live_settings(r#"{"model":"a-model","advisorModel":"c-advisorModel"}"#);
    atomic_write_600(
        &saved_base_env_record(),
        r#"{"v":2,"active":"a","migrating":true,"keys":{}}"#,
    )
    .expect("seed a record without the marker field");
    apply_profile_to_claude_settings(&Profile::new("b".to_string(), None, None), &[])
        .expect("rowless");
    let mut expected = vec![None; 7];
    expected[1] = Some("c-advisorModel".to_string());
    assert_eq!(model_values(&live_settings_value()), expected);
    let record: serde_json::Value = read_json_file(&saved_base_env_record()).expect("record");
    assert_eq!(record["marker"], "b", "the apply records the marker it saw");
}

/// The stamp a first apply lands over no live file names no account when none
/// is active: `marker` is present and null, and `active` stays absent.
#[test]
fn a_stamp_with_no_active_account_names_no_marker() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new("a".to_string(), None, None)).expect("save a roster profile");
    apply_profile_to_claude_settings(&Profile::new("plain".to_string(), None, None), &[])
        .expect("rowless apply over no live file");
    let record: serde_json::Value = read_json_file(&saved_base_env_record()).expect("record");
    assert!(record.get("marker").is_some(), "the field is written");
    assert_eq!(
        record["marker"],
        serde_json::Value::Null,
        "no active account"
    );
    assert_eq!(record.get("active"), None, "no account recorded");
}

/// The swap's one-key rewrite stats the settings file before it reads it —
/// `write_copy_and_record`'s caller contract, and the order that keeps a
/// Claude Code write landing between the two from pairing the older bytes
/// with the newer mtime (the rank would then miss the record and fall back to
/// that newer mtime, recording the stale copy at the newer rank). A missing
/// file fails either way; which error text arrives depends on the order, so
/// the pin reads it: the stat must come first.
#[test]
fn set_settings_effort_stats_before_it_reads() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let missing = tmp.path().join("no-such-settings.json");
    let err = set_settings_effort(&missing, None, "CLAUDE_CODE_EFFORT_LEVEL", "max", None)
        .expect_err("a missing settings file fails the write");
    assert!(
        format!("{err:#}").contains("failed to stat"),
        "the stat must precede the read, so a missing file fails on the stat: {err:#}"
    );
}

/// A store with a rotation staged beside it is skipped, as every other writer
/// of `credentials.json` stands down for one; the next pass retries it.
#[test]
fn mcp_store_sync_stands_down_for_a_staged_rotation() {
    let _home = HomeSandbox::new();
    seed_mcp_accounts(&["mithra", "support"], None);
    let staged = store_of("mithra").with_file_name("credentials.json.pending");
    fs::write(&staged, "{}").expect("stage");
    let fresh = with_mcp(serde_json::json!({ "atlassian": mcp("fresh", Some(500)) }));
    let changed = sync_mcp_into_stores(
        &[store_of("mithra"), store_of("support")],
        std::slice::from_ref(&fresh),
    );
    assert_eq!(changed.len(), 1, "only the unstaged store: {changed:?}");
    assert_eq!(
        read_value(&store_of("mithra"))["mcpOAuth"]["atlassian"]["accessToken"],
        "stale"
    );
    fs::remove_file(&staged).expect("unstage");
    let changed = sync_mcp_into_stores(&[store_of("mithra")], &[fresh]);
    assert_eq!(changed.len(), 1, "the next pass retries it");
}

/// The start-time arming re-checks the profile it re-reads under the
/// rotation guard: a `[proxy]` record landing after the pre-guard read, while
/// the leg waits for the guard, stops the stamp. A plain account the same leg
/// arms with nothing landing is stamped.
#[test]
fn a_proxy_record_landing_before_the_guard_stops_the_start_time_stamp() {
    let _home = HomeSandbox::new();
    let plain = save_rolling_profile("arm-plain");
    let proxied = save_rolling_profile("arm-proxied");
    let sidecar_holds_chain = |name: &crate::profile::ProfileName| {
        let sidecar = crate::profile::profile_subpath(name, "session-token.json").expect("path");
        fs::read_to_string(sidecar)
            .ok()
            .map(|s| s.contains(&format!("at-{name}")))
    };

    arm_rolling_from_disk_synced(&plain, || {});
    let mut landed = false;
    arm_rolling_from_disk_synced(&proxied, || {
        crate::profile::write_proxy_record(
            &proxied,
            &crate::profile::ProxyAccount {
                service: crate::proxy::Service::parse("stub").expect("service"),
                account: "acct-1".to_string(),
            },
        )
        .expect("write the record");
        landed = true;
    });

    assert_eq!(
        (
            landed,
            crate::profile::load_profile(&proxied)
                .expect("reload")
                .proxy
                .is_some(),
            sidecar_holds_chain(&plain),
            sidecar_holds_chain(&proxied),
        ),
        (true, true, Some(true), None),
        "(the record landed before the guard, it reads back, the plain sidecar holding its \
         chain, the proxied one)"
    );
}

/// Save a `rolling_token` profile `name` whose stored chain (`at-<name>`,
/// `rt-<name>`) is comfortably live and classifies as rolling, so the
/// start-time arming's pre-filter lets it through.
fn save_rolling_profile(name: &str) -> crate::profile::ProfileName {
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(format!("rt-{name}")),
            expires_at: Some(crate::usage::now_ms() as i64 + 10 * 3_600_000),
            scopes: Some(vec!["user:inference".into(), "user:profile".into()]),
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&profile).expect("save");
    crate::profile::ProfileName::from(name)
}

fn write_stub_proxy_record(name: &crate::profile::ProfileName) {
    crate::profile::write_proxy_record(
        name,
        &crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-1".to_string(),
        },
    )
    .expect("write the record");
}

/// Empty proxy account `name`'s `[proxy]` account (`acct-1`, the account every
/// proxy fixture records), leaving a table clauth cannot read; returns the
/// `config.toml` path the refusals name.
pub(crate) fn break_proxy_record(name: &str) -> std::path::PathBuf {
    let path =
        crate::profile::profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
            .expect("config path");
    let text = fs::read_to_string(&path).expect("read config");
    let edited = text.replace("account = \"acct-1\"", "account = \"\"");
    assert_ne!(
        edited, text,
        "fixture control: the record's account was emptied"
    );
    fs::write(&path, edited).expect("write config");
    path
}

/// A `config.toml` no reading can classify as holding a `[proxy]` table or
/// not, which the lock-free claim read takes for a plain account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unclassifiable {
    /// A directory in the file's place: a read error on every platform.
    Directory,
    /// A `[proxy] # note` header over a text that fails to parse.
    NotedProxyHeader,
}

impl Unclassifiable {
    pub(crate) const BOTH: [Self; 2] = [Self::Directory, Self::NotedProxyHeader];

    /// Pose this shape as profile `name`'s `config.toml`.
    pub(crate) fn pose(self, name: &str) {
        let pn = crate::profile::ProfileName::from(name);
        let path = crate::profile::profile_subpath(&pn, "config.toml").expect("config path");
        fs::create_dir_all(path.parent().expect("the profile dir")).expect("mkdir the profile");
        if path.is_dir() {
            fs::remove_dir(&path).expect("remove the posed directory");
        }
        match self {
            Self::Directory => {
                if path.exists() {
                    fs::remove_file(&path).expect("remove config.toml");
                }
                fs::create_dir(&path).expect("a directory in its place");
            }
            Self::NotedProxyHeader => {
                let text = "[proxy] # note\nservice = \"stub\"\naccount = \"acct-1\"\nbroken =\n";
                assert!(
                    text.parse::<toml::Table>().is_err(),
                    "fixture control: the text fails to parse"
                );
                fs::write(&path, text).expect("write config.toml");
            }
        }
        assert_eq!(
            crate::profile::stored_proxy_claim(&pn),
            crate::profile::ProxyClaim::None,
            "fixture control: the lock-free read takes {self:?} for a plain account"
        );
    }
}

/// The start-time arming stops a proxy account at its pre-guard read, its
/// `[proxy]` table readable or not: the seam past the pre-filter, right before
/// the rotation guard, never runs for it, while it runs for a plain account of
/// the same shape.
#[test]
fn a_proxy_account_never_reaches_the_start_time_armings_guard() {
    let _home = HomeSandbox::new();
    let plain = save_rolling_profile("guard-plain");
    let proxied = save_rolling_profile("guard-proxied");
    let unreadable = save_rolling_profile("guard-unreadable");
    write_stub_proxy_record(&proxied);
    write_stub_proxy_record(&unreadable);
    break_proxy_record(unreadable.as_str());
    let shape = |name: &crate::profile::ProfileName| {
        let loaded = crate::profile::load_profile(name).expect("load");
        (
            loaded.proxy.is_some(),
            loaded.has_unreadable_proxy_record,
            loaded.rolling_token,
        )
    };
    assert_eq!(
        (shape(&plain), shape(&proxied), shape(&unreadable)),
        (
            (false, false, true),
            (true, false, true),
            (false, true, true)
        ),
        "fixture control: (a readable proxy claim, an unreadable one, the rolling flag) for \
         plain, proxied, unreadable"
    );

    let mut reached = (false, false, false);
    arm_rolling_from_disk_synced(&plain, || reached.0 = true);
    arm_rolling_from_disk_synced(&proxied, || reached.1 = true);
    arm_rolling_from_disk_synced(&unreadable, || reached.2 = true);

    assert_eq!(
        reached,
        (true, false, false),
        "the seam before the rotation guard reached by: plain, proxied, unreadable"
    );
}

/// A `[proxy]` record landing while the start-time arming waits for the
/// rotation guard stops it before anything of the account moves: a stage left
/// beside the store stays on disk byte for byte, and so does the stored pair.
/// A plain account of the same shape lands its stage. Each stage's base is
/// fp("rt-old"), hand-computed: the first 8 bytes of its SHA-256, hex; each
/// carries its own pair, since a store refuses a chain another store holds.
#[test]
fn a_proxy_record_landing_before_the_guard_leaves_the_stage_and_the_pair() {
    let _home = HomeSandbox::new();
    let staged = |name: &str| {
        let pn = crate::profile::ProfileName::from(name);
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = true;
        profile.credentials = Some(ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: "at-old".to_string(),
                refresh_token: Some("rt-old".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                scopes: None,
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        save_profile(&profile).expect("save");
        let dir = crate::profile::profile_dir(&pn).expect("dir");
        fs::write(
            dir.join("credentials.json.staged"),
            format!(
                r#"{{"base":"068bfce5d78d07ac","base_access":"at-old",
                    "creds":{{"claudeAiOauth":{{"accessToken":"at-mid-{name}",
                    "refreshToken":"rt-mid-{name}","expiresAt":4102444800000,
                    "subscriptionType":"max"}}}}}}"#
            ),
        )
        .expect("write the stage");
        fs::write(dir.join("auth.spent.json"), r#"["068bfce5d78d07ac"]"#).expect("record P1");
        (pn, dir)
    };
    let (plain, plain_dir) = staged("stage-plain");
    let (proxied, proxied_dir) = staged("stage-proxied");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![plain.clone(), proxied.clone()],
        ..Default::default()
    })
    .expect("save state");
    let files = |dir: &std::path::Path| {
        (
            fs::read(dir.join("credentials.json.staged")).ok(),
            fs::read(dir.join("credentials.json")).ok(),
        )
    };
    let before = files(&proxied_dir);

    arm_rolling_from_disk_synced(&plain, || {});
    arm_rolling_from_disk_synced(&proxied, || write_stub_proxy_record(&proxied));

    let plain_store: ClaudeCredentials =
        crate::profile::read_json_file(&plain_dir.join("credentials.json")).expect("read store");
    assert_eq!(
        (
            before.0.is_some() && before.1.is_some(),
            plain_store.refresh_token(),
            plain_dir.join("credentials.json.staged").exists(),
            crate::profile::load_profile(&proxied)
                .expect("reload")
                .proxy
                .is_some(),
            files(&proxied_dir) == before,
        ),
        (true, Some("rt-mid-stage-plain"), false, true, true),
        "(the proxied stage and store were there, the plain store's refresh token, a plain \
         stage left, the record reads back, the proxied stage and store kept byte for byte)"
    );
}

/// A `[proxy]` table clauth cannot read, landing while the start-time arming
/// waits for the rotation guard, stops it as a readable record does: the
/// stage, the store and the session-token sidecar stay byte for byte. The
/// stage's base is fp("rt-old"), hand-computed: the first 8 bytes of its
/// SHA-256, hex.
#[test]
fn an_unreadable_proxy_record_landing_before_the_guard_leaves_the_stage_and_the_pair() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("stage-unreadable");
    let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
    profile.rolling_token = true;
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-old".to_string(),
            refresh_token: Some("rt-old".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&profile).expect("save");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.clone()],
        ..Default::default()
    })
    .expect("save state");
    let dir = crate::profile::profile_dir(&name).expect("dir");
    fs::write(
        dir.join("credentials.json.staged"),
        r#"{"base":"068bfce5d78d07ac","base_access":"at-old",
            "creds":{"claudeAiOauth":{"accessToken":"at-mid","refreshToken":"rt-mid",
            "expiresAt":4102444800000,"subscriptionType":"max"}}}"#,
    )
    .expect("write the stage");
    fs::write(dir.join("auth.spent.json"), r#"["068bfce5d78d07ac"]"#).expect("record P1");
    let files = || {
        [
            "credentials.json.staged",
            "credentials.json",
            "session-token.json",
        ]
        .map(|file| fs::read(dir.join(file)).ok())
    };
    let before = files();

    arm_rolling_from_disk_synced(&name, || {
        write_stub_proxy_record(&name);
        break_proxy_record(name.as_str());
    });

    let loaded = crate::profile::load_profile(&name).expect("reload");
    assert_eq!(
        (
            before[0].is_some() && before[1].is_some(),
            loaded.proxy.is_some(),
            loaded.has_unreadable_proxy_record,
            files() == before,
        ),
        (true, false, true, true),
        "(the stage and store were there, a readable claim, an unreadable one, the stage, \
         store and sidecar kept byte for byte)"
    );
}

/// A proxy claim landing after the install gate's lock-free claim read and
/// before the heal takes the state flock stops the heal, whether it is a
/// readable record or a config no reading can classify: the mis-filled
/// sidecar and the preserved mint stay byte for byte and nothing is
/// quarantined.
#[test]
fn a_proxy_claim_landing_before_the_heals_hold_heals_no_sidecar() {
    let _home = HomeSandbox::new();
    let now = crate::usage::now_ms() as i64;
    let land = |name: &str| match name {
        "heal-record" => write_stub_proxy_record(&crate::profile::ProfileName::from(name)),
        "heal-directory" => Unclassifiable::Directory.pose(name),
        _ => Unclassifiable::NotedProxyHeader.pose(name),
    };
    let outcomes: Vec<_> = ["heal-record", "heal-directory", "heal-header"]
        .into_iter()
        .map(|name| {
            let pn = crate::profile::ProfileName::from(name);
            let dir = crate::profile::profile_dir(&pn).expect("dir");
            fs::create_dir_all(&dir).expect("mkdir");
            write_session_token(&pn, "sk-ant-oat01-genuine-mint-value-1234567890", now)
                .expect("mint");
            stamp_rolling_token(
                &pn,
                &OAuthToken {
                    access_token: "at-fed".to_string(),
                    refresh_token: None,
                    expires_at: Some(now + 3_600_000),
                    scopes: None,
                    subscription_type: Some("max".into()),
                    ..crate::profile::OAuthToken::default_extra()
                },
            )
            .expect("feed preserves mint");
            fs::write(
                dir.join("session-token.json"),
                serde_json::to_vec(&creds("at-misfill", Some("rt-misfill"))).expect("ser"),
            )
            .expect("misfill");
            let files = || {
                ["session-token.json", "session-token.static.json"]
                    .map(|file| fs::read(dir.join(file)).ok())
            };
            let before = files();
            assert_eq!(
                (
                    session_token_status(&pn),
                    before[1].is_some(),
                    crate::profile::stored_proxy_claim_failing_closed(&pn),
                ),
                (
                    Some(SessionTokenStatus::NotLongLived),
                    true,
                    crate::profile::ProxyClaim::None
                ),
                "fixture control: {name} is a mis-fill beside a preserved mint, and the gate's \
                 read before the heal claims nothing"
            );
            let outcome = heal_misfilled_sidecar_synced(&pn, || land(name)).expect("heal");
            (
                name,
                outcome,
                files() == before,
                dir.join("quarantine").exists(),
            )
        })
        .collect();

    assert_eq!(
        outcomes,
        ["heal-record", "heal-directory", "heal-header"]
            .map(|name| (name, HealOutcome::ProxyClaimed, true, false))
            .to_vec(),
        "(account, heal outcome, sidecar and mint kept byte for byte, a quarantine made)"
    );
}

/// A proxy claim landing after a caller's lock-free claim read and before the
/// stamp takes the state flock stops the stamp, whether it is a readable
/// record or a config no reading can classify: the sidecar stays byte for
/// byte and no mint is preserved. With no claim landing the stamp writes.
#[test]
fn a_proxy_claim_landing_before_the_stamps_hold_stamps_no_sidecar() {
    let _home = HomeSandbox::new();
    let now = crate::usage::now_ms() as i64;
    let chain = OAuthToken {
        access_token: "at-chain".to_string(),
        refresh_token: None,
        expires_at: Some(now + 3_600_000),
        scopes: None,
        subscription_type: Some("max".into()),
        ..crate::profile::OAuthToken::default_extra()
    };
    let outcomes: Vec<_> = [
        "stamp-record",
        "stamp-directory",
        "stamp-header",
        "stamp-plain",
    ]
    .into_iter()
    .map(|name| {
        let pn = crate::profile::ProfileName::from(name);
        let dir = crate::profile::profile_dir(&pn).expect("dir");
        fs::create_dir_all(&dir).expect("mkdir");
        write_session_token(&pn, "sk-ant-oat01-genuine-mint-value-1234567890", now).expect("mint");
        let files = || {
            ["session-token.json", "session-token.static.json"]
                .map(|file| fs::read(dir.join(file)).ok())
        };
        let before = files();
        let stamped = stamp_rolling_token_synced(&pn, &chain, || match name {
            "stamp-record" => write_stub_proxy_record(&pn),
            "stamp-directory" => Unclassifiable::Directory.pose(name),
            "stamp-header" => Unclassifiable::NotedProxyHeader.pose(name),
            _ => {}
        })
        .map_err(|e| e.to_string());
        (name, stamped, files() == before)
    })
    .collect();

    assert_eq!(
        outcomes,
        vec![
            ("stamp-record", Ok(()), true),
            ("stamp-directory", Ok(()), true),
            ("stamp-header", Ok(()), true),
            ("stamp-plain", Ok(()), false),
        ],
        "(account, the stamp's answer, sidecar and preserved mint kept byte for byte)"
    );
}

#[cfg(unix)]
/// Two stores stamped with one mtime, the case a global switch used to lose:
/// the link moved and every running session stayed on the account it had left.
fn seed_two_stores_with_equal_mtime() -> (
    std::path::PathBuf,
    std::path::PathBuf,
    std::time::SystemTime,
) {
    let store = |name: &str| {
        let mut p = crate::profile::Profile::new(name.to_string(), None, None);
        p.credentials = Some(creds(
            &format!("login-{name}"),
            Some(&format!("refresh-{name}")),
        ));
        crate::profile::save_profile(&p).expect("save");
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
            .expect("dir")
            .join("credentials.json")
    };
    let (a, b) = (store("a"), store("b"));
    // On the roster, as any switch target is: a touch receipt is only written
    // for a rostered account.
    let state = crate::profile::AppState {
        profiles: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    crate::profile::save_app_state(&state).expect("persist roster");
    let same = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for path in [&a, &b] {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open store")
            .set_times(fs::FileTimes::new().set_modified(same))
            .expect("stamp store");
    }
    (a, b, same)
}

#[cfg(unix)]
fn live_mtime() -> std::time::SystemTime {
    fs::metadata(claude_credentials_path().expect("creds path"))
        .expect("live metadata")
        .modified()
        .expect("live mtime")
}

#[cfg(unix)]
#[test]
fn global_switch_between_equal_mtime_stores_stays_visible_to_running_sessions() {
    let _home = HomeSandbox::new();
    let (_a, b, same) = seed_two_stores_with_equal_mtime();
    let name = crate::profile::ProfileName::from;

    force_link_profile_credentials(&name("a")).expect("link a");
    let on_a = live_mtime();
    assert_eq!(
        on_a, same,
        "the first link has nothing to differ from and must not stamp"
    );

    force_link_profile_credentials(&name("b")).expect("switch to b");
    let on_b = live_mtime();
    assert_ne!(
        on_b, on_a,
        "a running session memoized a's mtime; b must not resolve to the same one"
    );
    assert_eq!(
        crate::profile_cache::effective_write_time(&b),
        Some(same),
        "the swap's stamp, receipt included: b still reads as last written at `same`"
    );

    force_link_profile_credentials(&name("a")).expect("switch back to a");
    assert_ne!(live_mtime(), on_b, "the swap back must be visible too");
}

#[cfg(unix)]
#[test]
fn guarded_relink_between_equal_mtime_stores_stays_visible_to_running_sessions() {
    let _home = HomeSandbox::new();
    let (a, b, same) = seed_two_stores_with_equal_mtime();
    let name = crate::profile::ProfileName::from;

    link_profile_credentials(&name("a")).expect("link a");
    let on_a = live_mtime();
    link_profile_credentials(&name("b")).expect("relink to b");
    let on_b = live_mtime();
    assert_ne!(on_b, on_a, "the guarded relink repoints the same slot");
    assert_eq!(
        crate::profile_cache::effective_write_time(&b),
        Some(same),
        "the swap's stamp, receipt included: b still reads as last written at `same`"
    );

    link_profile_credentials(&name("a")).expect("relink back to a");
    assert_ne!(live_mtime(), on_b, "the relink back must be visible too");
    assert_eq!(
        crate::profile_cache::effective_write_time(&a),
        Some(same),
        "a's stamp, receipt included: a still reads as last written at `same`"
    );
}

/// The case the current mtimes miss: a session idle on `a` since before a's
/// last write memoized the value `a` carried then, which `b` still carries.
/// The two stores' current mtimes differ, and the switch must stamp anyway.
#[cfg(unix)]
#[test]
fn global_switch_stamps_a_store_whose_mtime_already_differs() {
    let _home = HomeSandbox::new();
    let (a, b, same) = seed_two_stores_with_equal_mtime();
    let earlier = same - std::time::Duration::from_secs(60);
    let set_mtime = |path: &std::path::Path, at: std::time::SystemTime| {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open store")
            .set_times(fs::FileTimes::new().set_modified(at))
            .expect("stamp store");
    };
    set_mtime(&a, earlier);
    set_mtime(&b, earlier);
    let name = crate::profile::ProfileName::from;

    force_link_profile_credentials(&name("a")).expect("link a");
    assert_eq!(live_mtime(), earlier, "what the idle session memoized");
    // A write to `a` the idle session never saw.
    set_mtime(&a, same);

    force_link_profile_credentials(&name("b")).expect("switch to b");
    let on_b = live_mtime();
    assert_ne!(
        on_b, earlier,
        "the idle session memoized `earlier`; b must not resolve to it"
    );
    assert_eq!(
        crate::profile_cache::effective_write_time(&b),
        Some(earlier),
        "the swap's stamp, receipt included: b still reads as last written at `earlier`"
    );

    force_link_profile_credentials(&name("b")).expect("relink b onto itself");
    assert_eq!(
        live_mtime(),
        on_b,
        "a relink onto the same store is not a swap"
    );
}

// ---- [model_picker] -> settings.json `modelPicker` ----

fn picker_row(model: &str) -> crate::profile::ModelPickerOption {
    crate::profile::ModelPickerOption {
        model: model.to_string(),
        label: None,
        description: None,
        behaves_as: None,
    }
}

fn picker_profile(
    replace_built_in: Option<bool>,
    options: Vec<crate::profile::ModelPickerOption>,
) -> Profile {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.model_picker = Some(crate::profile::ModelPicker {
        replace_built_in,
        options,
    });
    profile
}

/// Settings JSON built from `profile` over an optional base file body.
fn picker_settings(base_body: Option<&str>, profile: &Profile) -> serde_json::Value {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("settings.json");
    if let Some(body) = base_body {
        fs::write(&base, body).expect("write base");
    }
    let json = build_claude_settings_json(Some(&base), profile, &[]).expect("build settings");
    serde_json::from_str(&json).expect("parse settings")
}

// A two-row picker lands as camelCase `modelPicker`, with no null keys.
#[test]
fn a_model_picker_lands_as_camel_case() {
    let profile = picker_profile(
        Some(true),
        vec![
            crate::profile::ModelPickerOption {
                label: Some("Kimi K3.1 Pro".to_string()),
                ..picker_row("kimi-k3.1-pro-uncensored")
            },
            crate::profile::ModelPickerOption {
                description: Some("fast".to_string()),
                behaves_as: Some("claude-opus-4-8".to_string()),
                ..picker_row("glm-5.3-uncensored")
            },
        ],
    );
    let v = picker_settings(None, &profile);
    assert_eq!(
        v["modelPicker"],
        serde_json::json!({
            "replaceBuiltInOptions": true,
            "options": [
                {"model": "kimi-k3.1-pro-uncensored", "label": "Kimi K3.1 Pro"},
                {"model": "glm-5.3-uncensored", "description": "fast", "behavesAs": "claude-opus-4-8"}
            ]
        })
    );
}

// Account B's picker replaces account A's base `modelPicker` wholesale.
#[test]
fn a_profile_picker_replaces_the_base_picker() {
    let base = r#"{"modelPicker": {"replaceBuiltInOptions": true, "options": [{"model": "a-model", "label": "A"}]}}"#;
    let profile = picker_profile(Some(false), vec![picker_row("b-model")]);
    let v = picker_settings(Some(base), &profile);
    assert_eq!(
        v["modelPicker"],
        serde_json::json!({
            "replaceBuiltInOptions": false,
            "options": [{"model": "b-model"}]
        })
    );
}

fn write_live_settings(settings: &serde_json::Value) {
    let path = claude_settings_path().expect("settings path");
    fs::create_dir_all(path.parent().expect("settings dir")).expect("create ~/.claude");
    fs::write(&path, serde_json::to_string(settings).expect("ser")).expect("write settings");
}

fn read_live_settings() -> serde_json::Value {
    let path = claude_settings_path().expect("settings path");
    serde_json::from_str(&fs::read_to_string(path).expect("read settings")).expect("parse settings")
}

/// `~/.clauth/base-env.json` as JSON.
fn base_env_record() -> serde_json::Value {
    let path = saved_base_env_path().expect("record path");
    serde_json::from_str(&fs::read_to_string(path).expect("read record")).expect("parse record")
}

// A `modelPicker` set by hand in `~/.claude/settings.json` stays through the
// live apply of an account without a picker, and so do the other keys.
#[test]
fn a_hand_set_model_picker_survives_an_apply_without_a_picker() {
    let _home = crate::testutil::HomeSandbox::new();
    let hand_set = serde_json::json!({"options": [{"model": "x"}]});
    write_live_settings(&serde_json::json!({
        "modelPicker": hand_set,
        "theme": "dark",
        "hooks": {"Stop": []}
    }));
    let profile = Profile::new("p".to_string(), None, None);
    assert!(profile.model_picker.is_none());
    apply_profile_to_claude_settings(&profile, &[]).expect("apply");
    let v = read_live_settings();
    assert_eq!(v["modelPicker"], hand_set, "the hand-set picker stays: {v}");
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["hooks"], serde_json::json!({"Stop": []}));
}

// A `clauth start` copy is clauth's own file: a picker-less member's copy holds
// no `modelPicker` whatever the base holds, and a picker with no live row
// counts as none.
#[test]
fn a_runtime_copy_of_a_picker_less_member_holds_no_model_picker() {
    let base = r#"{"modelPicker": {"options": [{"model": "x"}]}, "theme": "dark"}"#;
    for (case, profile) in [
        ("no table", Profile::new("p".to_string(), None, None)),
        (
            "all blank rows",
            picker_profile(Some(true), vec![picker_row(""), picker_row("  ")]),
        ),
        ("options = []", picker_profile(Some(true), Vec::new())),
    ] {
        let v = picker_settings(Some(base), &profile);
        assert!(
            v.get("modelPicker").is_none(),
            "{case}: the copy holds no modelPicker: {v}"
        );
        assert_eq!(v["theme"], "dark", "{case}: other keys stay");
        let without_base = picker_settings(None, &profile);
        assert!(
            without_base.get("modelPicker").is_none(),
            "{case}: no modelPicker written: {without_base}"
        );
    }
}

// Blank rows are dropped, `model` is trimmed, and `label` is emitted as written.
#[test]
fn blank_picker_rows_are_dropped_and_models_trimmed() {
    let profile = picker_profile(
        None,
        vec![
            picker_row(""),
            picker_row("   "),
            crate::profile::ModelPickerOption {
                label: Some(" GLM ".to_string()),
                ..picker_row("  glm-5.3  ")
            },
        ],
    );
    let v = picker_settings(None, &profile);
    assert_eq!(
        v["modelPicker"]["options"],
        serde_json::json!([{"model": "glm-5.3", "label": " GLM "}])
    );
}

// An all-blank picker and an empty `options` each count as no picker on the
// live apply: a hand-set `modelPicker` stays.
#[test]
fn a_picker_without_live_rows_keeps_a_hand_set_model_picker() {
    let _home = crate::testutil::HomeSandbox::new();
    let hand_set = serde_json::json!({"options": [{"model": "x"}]});
    for (case, profile) in [
        (
            "all blank rows",
            picker_profile(Some(true), vec![picker_row(""), picker_row("  ")]),
        ),
        ("options = []", picker_profile(Some(true), Vec::new())),
    ] {
        write_live_settings(&serde_json::json!({"modelPicker": hand_set, "theme": "dark"}));
        apply_profile_to_claude_settings(&profile, &[]).expect("apply");
        let v = read_live_settings();
        assert_eq!(
            v["modelPicker"], hand_set,
            "{case}: the hand-set picker stays"
        );
        assert_eq!(v["theme"], "dark", "{case}: other keys stay");
    }
}

// The picker clauth wrote still reads as its own after the live file is
// rewritten with every object's keys in another order.
#[test]
fn clauths_own_picker_reads_as_its_own_after_a_key_reorder() {
    let written = serde_json::json!({
        "replaceBuiltInOptions": true,
        "options": [{"model": "m", "label": "M"}]
    });
    let reordered: serde_json::Value = serde_json::from_str(
        r#"{"options": [{"label": "M", "model": "m"}], "replaceBuiltInOptions": true}"#,
    )
    .expect("parse");
    assert_eq!(
        wrote_digest(&written),
        wrote_digest(&reordered),
        "the digest is key-order free"
    );

    let _home = crate::testutil::HomeSandbox::new();
    let profile = picker_profile(
        Some(true),
        vec![crate::profile::ModelPickerOption {
            label: Some("M".to_string()),
            ..picker_row("m")
        }],
    );
    apply_profile_to_claude_settings(&profile, &[]).expect("apply the picker");
    let mut live = read_live_settings();
    assert_eq!(live["modelPicker"], written, "control: the picker landed");
    live["modelPicker"] = reordered;
    let path = claude_settings_path().expect("settings path");
    fs::write(&path, serde_json::to_string(&live).expect("ser")).expect("reorder");
    assert!(
        fs::read_to_string(&path)
            .expect("read")
            .contains(r#""modelPicker":{"options":[{"label":"M","model":"m"}]"#),
        "control: the live file holds the reordered keys"
    );
    apply_profile_to_claude_settings(&Profile::new("q".to_string(), None, None), &[])
        .expect("apply without a picker");
    assert!(
        read_live_settings().get("modelPicker").is_none(),
        "clauth's own picker leaves"
    );
}

const PICKER_A_DIGEST: &str = "fc4a195c054f92a3fb48975748f02a89aeb31cd28c842d560ca9922a6cbfd48f";
const PICKER_C_DIGEST: &str = "ca0ffbd8f01699c286deda61bbf31368aaa9f9cfdac5df30b6c3529b48d242a8";

// The record names the picker clauth is about to write before the live write:
// a failed write leaves the value still live clauth's, and one that lands
// lands the entry alone.
#[test]
fn the_record_names_the_model_picker_before_the_live_write() {
    let home = crate::testutil::HomeSandbox::new();
    let a = picker_profile(None, vec![picker_row("a-model")]);
    let c = picker_profile(None, vec![picker_row("c-model")]);
    let none = Profile::new("b".to_string(), None, None);
    apply_profile_to_claude_settings(&a, &[]).expect("apply a");
    assert_eq!(
        base_env_record()["top"]["modelPicker"],
        serde_json::json!({"wrote": PICKER_A_DIGEST})
    );

    let fault = FailLiveSettingsWrite::new(&home);
    let failed = apply_profile_to_claude_settings(&c, &[]);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    assert_eq!(
        read_live_settings()["modelPicker"],
        serde_json::json!({"options": [{"model": "a-model"}]}),
        "a's picker is still live"
    );
    assert_eq!(
        base_env_record()["top"]["modelPicker"],
        serde_json::json!({"wrote": PICKER_C_DIGEST, "pending": PICKER_A_DIGEST})
    );
    apply_profile_to_claude_settings(&none, &[]).expect("apply without a picker");
    assert!(
        read_live_settings().get("modelPicker").is_none(),
        "a's picker is still clauth's, so it leaves"
    );
    assert!(
        base_env_record().get("top").is_none(),
        "the entry retires with the value"
    );

    apply_profile_to_claude_settings(&a, &[]).expect("apply a");
    apply_profile_to_claude_settings(&c, &[]).expect("apply c");
    assert_eq!(
        base_env_record()["top"]["modelPicker"],
        serde_json::json!({"wrote": PICKER_C_DIGEST}),
        "a landed takeover keeps no pending digest"
    );
    apply_profile_to_claude_settings(&none, &[]).expect("apply without a picker");
    assert!(read_live_settings().get("modelPicker").is_none());
}

// A hand-set picker an account's picker replaces rides the record as the
// entry's `base`, raw, through a failed live write too, and comes back on the
// apply of an account without a picker.
#[test]
fn a_hand_set_model_picker_rides_the_record_as_its_base() {
    let home = crate::testutil::HomeSandbox::new();
    let mine = serde_json::json!({"options": [{"model": "mine"}]});
    write_live_settings(&serde_json::json!({"modelPicker": mine}));
    let a = picker_profile(None, vec![picker_row("a-model")]);
    let c = picker_profile(None, vec![picker_row("c-model")]);
    let none = Profile::new("b".to_string(), None, None);
    apply_profile_to_claude_settings(&a, &[]).expect("apply a");
    assert_eq!(
        base_env_record()["top"]["modelPicker"],
        serde_json::json!({"base": mine, "wrote": PICKER_A_DIGEST})
    );

    let fault = FailLiveSettingsWrite::new(&home);
    let failed = apply_profile_to_claude_settings(&c, &[]);
    drop(fault);
    assert!(failed.is_err(), "control: the live write failed");
    assert_eq!(
        base_env_record()["top"]["modelPicker"],
        serde_json::json!({"base": mine, "wrote": PICKER_C_DIGEST, "pending": PICKER_A_DIGEST})
    );
    apply_profile_to_claude_settings(&none, &[]).expect("apply without a picker");
    assert_eq!(
        read_live_settings()["modelPicker"],
        mine,
        "the hand-set picker comes back"
    );
    assert!(
        base_env_record().get("top").is_none(),
        "the entry retires with the value"
    );
}

// A record written before top-level entries existed loads and writes back
// byte for byte; one holding an entry loads and keeps it.
#[test]
fn a_record_keeps_its_shape_with_and_without_top_level_entries() {
    let _home = crate::testutil::HomeSandbox::new();
    let path = saved_base_env_path().expect("record path");
    fs::create_dir_all(path.parent().expect("record dir")).expect("create ~/.clauth");
    let wrote = "0".repeat(64);
    let env_only = format!(
        "{{\n  \"v\": 1,\n  \"active\": \"a\",\n  \"keys\": {{\n    \"ENDPOINT\": {{\n      \"base\": \"user\",\n      \"wrote\": \"{wrote}\"\n    }}\n  }}\n}}"
    );
    let with_top = format!(
        "{{\n  \"v\": 1,\n  \"active\": \"a\",\n  \"keys\": {{}},\n  \"top\": {{\n    \"modelPicker\": {{\n      \"wrote\": \"{wrote}\"\n    }}\n  }}\n}}"
    );
    for (case, body) in [("env only", env_only), ("a top-level entry", with_top)] {
        fs::write(&path, &body).expect("write record");
        let saved = read_saved_base_env()
            .unwrap_or_else(|e| panic!("{case}: the record loads: {e:#}"))
            .expect("present");
        write_saved_base_env(&saved).expect("write back");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            body,
            "{case}: byte for byte"
        );
    }
}

// `replace_built_in` unset writes no `replaceBuiltInOptions` key.
#[test]
fn an_unset_replace_built_in_writes_no_key() {
    let profile = picker_profile(None, vec![picker_row("glm-5.3")]);
    let v = picker_settings(None, &profile);
    let picker = v["modelPicker"].as_object().expect("modelPicker object");
    assert!(
        !picker.contains_key("replaceBuiltInOptions"),
        "no replaceBuiltInOptions key: {picker:?}"
    );
    assert_eq!(
        v["modelPicker"]["options"],
        serde_json::json!([{"model": "glm-5.3"}])
    );
}

// A profile whose only setting is a live picker creates settings.json.
#[test]
fn a_live_picker_alone_writes_settings() {
    let _home = crate::testutil::HomeSandbox::new();
    let path = claude_settings_path().expect("settings path");
    assert!(!path.exists(), "sandbox starts without settings.json");

    let profile = picker_profile(None, vec![picker_row("glm-5.3-uncensored")]);
    apply_profile_to_claude_settings(&profile, &[]).expect("apply");

    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("settings written"))
            .expect("parse settings");
    assert_eq!(
        v["modelPicker"]["options"][0]["model"],
        "glm-5.3-uncensored"
    );
}

// An all-blank picker alone creates no settings.json. The live-row control at
// the end proves the gate reads the picker at all (without it the blank case
// passes vacuously before the gate counts pickers).
#[test]
fn a_blank_picker_alone_writes_no_settings() {
    let _home = crate::testutil::HomeSandbox::new();
    let path = claude_settings_path().expect("settings path");

    let blank = picker_profile(None, vec![picker_row("")]);
    apply_profile_to_claude_settings(&blank, &[]).expect("apply blank");
    assert!(
        !path.exists(),
        "an all-blank picker counts as unset: no settings.json"
    );

    let live = picker_profile(None, vec![picker_row("glm-5.3-uncensored")]);
    apply_profile_to_claude_settings(&live, &[]).expect("apply live");
    assert!(path.exists(), "a live picker does create settings.json");
}

fn switch_capture_fixture(
    stored: ClaudeCredentials,
    live: ClaudeCredentials,
) -> (
    crate::testutil::HomeSandbox,
    AppConfig,
    crate::profile::ProfileName,
) {
    let home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("work");
    let config = seed_relogin_scenario("work", stored, live);
    crate::usage::seed_login_anchor(&name, Some(&crate::profile::AccountId::from("uuid-old")));
    (home, config, name)
}

/// A switch capture whose store write lands and whose config.toml write then
/// fails keeps the account its memo proved anchored.
#[test]
fn a_switch_capture_that_lands_then_loses_its_config_write_keeps_the_proven_account_anchored() {
    crate::usage::reset_identity_memo();
    let (home, mut config, name) = switch_capture_fixture(
        creds("at-old", Some("rt-old")),
        creds("at-live", Some("rt-live")),
    );
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-live"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    assert_eq!(
        crate::usage::probe_account_uuid_memoized("at-live").expect("prove"),
        crate::profile::AccountId::from("uuid-live"),
        "precondition: the memo proves the live login's account"
    );
    let cfg_path = crate::profile::profile_dir(&name)
        .expect("dir")
        .join("config.toml");
    crate::profile::sync_in_tests();
    crate::profile::fail_next_sync(&cfg_path);
    let failed = force_snapshot_active_credentials(&mut config)
        .expect_err("the config.toml write fails after the store landed");
    assert!(
        failed.to_string().contains("failed to write config.toml"),
        "control: the config.toml write failed: {failed:#}"
    );
    assert_eq!(
        crate::profile::stored_access_token(&name).as_deref(),
        Some("at-live"),
        "precondition: the store write landed"
    );
    assert_eq!(
        failed.install,
        crate::actions::InstallStatus {
            unproven: false,
            account: Some(name.clone()),
            failed: None,
        },
        "the landed capture reports the account it installed"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        )
        .as_deref(),
        Some("uuid-live"),
        "the proven account stays anchored through the failed config.toml write"
    );
}

/// A switch capture whose store write lands and whose config.toml write then
/// fails tells its caller the unproven login landed.
#[test]
fn a_switch_capture_that_lands_then_loses_its_config_write_reports_the_unproven_login() {
    crate::usage::reset_identity_memo();
    let (_home, mut config, name) = switch_capture_fixture(
        creds("at-old", Some("rt-old")),
        creds("at-live", Some("rt-live")),
    );
    let cfg_path = crate::profile::profile_dir(&name)
        .expect("dir")
        .join("config.toml");
    crate::profile::sync_in_tests();
    crate::profile::fail_next_sync(&cfg_path);
    let failed = force_snapshot_active_credentials(&mut config)
        .expect_err("the config.toml write fails after the store landed");
    assert!(
        failed.to_string().contains("failed to write config.toml"),
        "control: the config.toml write failed: {failed:#}"
    );
    assert_eq!(
        crate::profile::stored_access_token(&name).as_deref(),
        Some("at-live"),
        "precondition: the store write landed"
    );
    assert_eq!(
        failed.install,
        crate::actions::InstallStatus {
            unproven: true,
            account: Some(name.clone()),
            failed: None,
        },
        "the landed capture tells its caller the unproven login landed"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "an unproven capture stays unanchored"
    );
}

/// A switch capture whose store write never landed seeds no proven anchor and
/// reports no install.
#[test]
fn a_switch_capture_whose_store_write_fails_seeds_no_proven_anchor() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-live"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    crate::usage::reset_identity_memo();
    assert_eq!(
        crate::usage::probe_account_uuid_memoized("at-live").expect("prove"),
        crate::profile::AccountId::from("uuid-live"),
        "precondition: the memo proves the live login's account"
    );
    let name = crate::profile::ProfileName::from("work");
    let mut config = seed_relogin_scenario(
        "work",
        creds("at-old", Some("rt-old")),
        creds("at-live", Some("rt-live")),
    );
    crate::usage::seed_login_anchor(&name, Some(&crate::profile::AccountId::from("uuid-old")));
    let cred_path =
        crate::profile::profile_subpath(&name, "credentials.json").expect("credentials path");
    crate::profile::sync_in_tests();
    crate::profile::fail_next_sync(&cred_path);
    let failed = force_snapshot_active_credentials(&mut config)
        .expect_err("the credentials.json write fails");
    assert!(
        failed
            .to_string()
            .contains("failed to write credentials.json"),
        "control: the store write failed: {failed:#}"
    );
    assert_eq!(
        crate::profile::stored_access_token(&name).as_deref(),
        Some("at-old"),
        "precondition: the store write did not land"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "a store write that never landed seeds no proven anchor"
    );
    assert_eq!(
        failed.install,
        crate::actions::InstallStatus::default(),
        "a store write that never landed reports no install"
    );
}

/// An unproven switch capture whose store write never landed reports no
/// install and seeds nothing.
#[test]
fn a_switch_capture_whose_store_write_fails_reports_no_install() {
    crate::usage::reset_identity_memo();
    let (_home, mut config, name) = switch_capture_fixture(
        creds("at-old", Some("rt-old")),
        creds("at-live", Some("rt-live")),
    );
    let cred_path =
        crate::profile::profile_subpath(&name, "credentials.json").expect("credentials path");
    crate::profile::sync_in_tests();
    crate::profile::fail_next_sync(&cred_path);
    let failed = force_snapshot_active_credentials(&mut config)
        .expect_err("the credentials.json write fails");
    assert!(
        failed
            .to_string()
            .contains("failed to write credentials.json"),
        "control: the store write failed: {failed:#}"
    );
    assert_eq!(
        crate::profile::stored_access_token(&name).as_deref(),
        Some("at-old"),
        "precondition: the store write did not land"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "a store write that never landed anchors nothing new"
    );
    assert_eq!(
        failed.install,
        crate::actions::InstallStatus::default(),
        "a store write that never landed reports no install"
    );
}

/// A first-login adopt whose store write lands and whose config.toml write
/// then fails tells its caller the unproven login landed, so the caller's error
/// path still runs the lookup.
#[test]
fn a_first_login_adopt_whose_config_write_fails_reports_its_unproven_install() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("work");
    let work = crate::profile::Profile::new("work".to_string(), None, None);
    crate::profile::save_profile(&work).expect("save the credential-less profile");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.clone()],
        active_profile: Some(name.clone()),
        ..crate::profile::AppState::default()
    })
    .expect("state");
    let live_path = claude_credentials_path().expect("creds path");
    std::fs::create_dir_all(live_path.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live_path,
        serde_json::to_vec(&creds("at-live", Some("rt-live"))).expect("json"),
    )
    .expect("write live");
    crate::usage::reset_identity_memo();
    let mut config = AppConfig {
        state: crate::profile::AppState {
            profiles: vec![name.clone()],
            active_profile: Some(name.clone()),
            ..crate::profile::AppState::default()
        },
        profiles: vec![work],
    };
    let cfg_path = crate::profile::profile_dir(&name)
        .expect("dir")
        .join("config.toml");
    crate::profile::sync_in_tests();
    crate::profile::fail_next_sync(&cfg_path);
    let failed = snapshot_active_credentials(&mut config)
        .expect_err("the config.toml write fails after the store landed");
    assert!(
        failed.to_string().contains("failed to write config.toml"),
        "control: the config.toml write failed: {failed:#}"
    );
    assert_eq!(
        crate::profile::stored_access_token(&name).as_deref(),
        Some("at-live"),
        "precondition: the store write landed"
    );
    assert_eq!(
        failed.install,
        crate::actions::InstallStatus {
            unproven: true,
            account: Some(name.clone()),
            failed: None,
        },
        "the adopt tells its caller the unproven login landed"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE
        ),
        None,
        "the unproven adopted login stays unanchored"
    );
}

/// A re-login of a rolling account, and what then puts its new bearer into a
/// live slot the login left behind: the start, the switch onto the active
/// account and the daemon's Keychain leg. Off macOS the slot is the live file;
/// the Keychain item's half of each test compiles on macOS alone.
mod rolling_live_slots {
    use super::*;
    use crate::testutil::HomeSandbox;
    use serde_json::json;

    const HOUR_MS: i64 = 3_600_000;

    /// `ms` from now, as a login's `expiresAt`.
    fn from_now(ms: i64) -> i64 {
        i64::try_from(crate::usage::now_ms()).expect("epoch ms fits i64") + ms
    }

    /// A rolling bearer: a usage chain's access token without its refresh token.
    fn bearer(access: &str, expires_at: i64) -> serde_json::Value {
        json!({"claudeAiOauth": {
            "accessToken": access,
            "expiresAt": expires_at,
            "scopes": ["user:inference", "user:profile"],
            "subscriptionType": "max",
        }})
    }

    /// The login a browser trip or a rotation stores.
    fn login(access: &str, refresh: &str, expires_at: i64) -> serde_json::Value {
        let mut login = bearer(access, expires_at);
        login["claudeAiOauth"]["refreshToken"] = json!(refresh);
        login
    }

    /// One account: its stored login, its sidecar and its `rolling_token` flag.
    struct Account {
        name: &'static str,
        login: serde_json::Value,
        sidecar: Option<serde_json::Value>,
        rolling: bool,
    }

    /// `roll`, a rolling account whose sidecar holds `sidecar` beside the live
    /// login `at-b`.
    fn roll(sidecar: serde_json::Value) -> Account {
        Account {
            name: "roll",
            login: login("at-b", "rt-b", from_now(8 * HOUR_MS)),
            sidecar: Some(sidecar),
            rolling: true,
        }
    }

    /// `other`, an account on a plain login of its own.
    fn other() -> Account {
        Account {
            name: "other",
            login: login("at-other", "rt-other", from_now(8 * HOUR_MS)),
            sidecar: None,
            rolling: false,
        }
    }

    fn file_of(name: &str, file: &str) -> PathBuf {
        profile_dir(&ProfileName::from(name))
            .expect("profile dir")
            .join(file)
    }

    fn live_path() -> PathBuf {
        claude_credentials_path().expect("live path")
    }

    fn read(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).expect("read")).expect("parse")
    }

    /// The access and refresh token `slot` holds.
    fn tokens(slot: &serde_json::Value) -> (Option<&str>, Option<&str>) {
        let field = |key: &str| slot["claudeAiOauth"].get(key)?.as_str();
        (field("accessToken"), field("refreshToken"))
    }

    /// `accounts` on the roster with `active` active, and `live` as a regular
    /// live file, the shape Claude Code's own write leaves.
    fn rig(accounts: &[Account], active: Option<&str>, live: &serde_json::Value) {
        for account in accounts {
            let mut profile = Profile::new(account.name.to_string(), None, None);
            profile.rolling_token = account.rolling;
            save_profile(&profile).expect("save profile");
            fs::write(
                file_of(account.name, "credentials.json"),
                account.login.to_string(),
            )
            .expect("write the login");
            if let Some(sidecar) = &account.sidecar {
                fs::write(
                    file_of(account.name, "session-token.json"),
                    sidecar.to_string(),
                )
                .expect("write the sidecar");
            }
        }
        crate::profile::save_app_state(&AppState {
            active_profile: active.map(ProfileName::from),
            profiles: accounts.iter().map(|a| a.name.into()).collect(),
            ..Default::default()
        })
        .expect("persist state");
        fs::create_dir_all(claude_dir().expect("claude dir")).expect("mkdir ~/.claude");
        fs::write(live_path(), live.to_string()).expect("write the live file");
    }

    /// `clauth login <name>`'s landing, past the browser trip that answered
    /// `login` and the lookup that named no account for it.
    fn log_in_again(name: &str, login: serde_json::Value) {
        log_in_again_as(name, login, crate::actions::AnchorAction::Unproven)
            .expect("the re-login lands");
    }

    /// [`log_in_again`] past a lookup that answered `anchor`.
    fn log_in_again_as(
        name: &str,
        login: serde_json::Value,
        anchor: crate::actions::AnchorAction,
    ) -> Result<()> {
        crate::reauth_profile(
            &ProfileName::from(name),
            None,
            |_| Ok(true),
            |_| {
                Ok(crate::actions::CaptureSnapshot {
                    credentials: Some(serde_json::from_value(login).expect("a login")),
                    base_url: None,
                    api_key: None,
                    anchor,
                    plan: None,
                })
            },
        )
        .map(|landed| assert!(landed.is_some(), "the re-login was confirmed"))
        .map_err(|failed| failed.error)
    }

    /// What a live slot holds beside `login`: MCP logins, a design login and an
    /// organization id.
    fn beside(mut login: serde_json::Value) -> serde_json::Value {
        login["mcpOAuth"] = json!({"server": {"accessToken": "mcp"}});
        login["designOauth"] = json!({"accessToken": "design"});
        login["organizationUuid"] = json!("org-a");
        login
    }

    /// `roll` with its login died, its sidecar on the same bearer unless
    /// `split` is off, and proven to be account `uuid-a`; `live` is what the
    /// live file holds.
    fn rig_dead(active: Option<&str>, split: bool, live: &serde_json::Value) {
        rig_dead_as(true, active, split, live);
    }

    /// [`rig_dead`] with `roll`'s `rolling_token` as `rolling` says.
    fn rig_dead_as(rolling: bool, active: Option<&str>, split: bool, live: &serde_json::Value) {
        let account = Account {
            login: login("at-a", "rt-a", from_now(-HOUR_MS)),
            sidecar: split.then(|| bearer("at-a", from_now(-HOUR_MS))),
            rolling,
            ..roll(json!({}))
        };
        rig(&[account], active, live);
        crate::usage::seed_login_anchor(&ProfileName::from("roll"), Some(&"uuid-a".into()));
    }

    fn proven(uuid: &str) -> crate::actions::AnchorAction {
        crate::actions::AnchorAction::Proven(uuid.into())
    }

    /// GitHub #189: the account's login died, so its sidecar and the live slots
    /// hold one expired bearer. The re-login itself puts the new one in all of
    /// them, and its refresh token in none.
    #[test]
    fn a_relogin_puts_the_new_bearer_in_every_live_slot() {
        let _home = HomeSandbox::new();
        let dead = bearer("at-a", from_now(-HOUR_MS));
        rig(
            &[Account {
                login: login("at-a", "rt-a", from_now(-HOUR_MS)),
                ..roll(dead.clone())
            }],
            Some("roll"),
            &dead,
        );
        #[cfg(target_os = "macos")]
        let keychain = FakeKeychain::arm(Some(&dead));

        log_in_again("roll", login("at-b", "rt-b", from_now(8 * HOUR_MS)));

        let sidecar = read(&file_of("roll", "session-token.json"));
        assert_eq!(tokens(&sidecar), (Some("at-b"), None));
        assert_eq!(tokens(&read(&live_path())), (Some("at-b"), None));
        #[cfg(target_os = "macos")]
        assert_eq!(tokens(&item_in(&keychain)), (Some("at-b"), None));
    }

    /// A re-login keeps what the live file held beside the login it replaced:
    /// every key but the ones that name the account, which no store keeps. An
    /// account whose first sidecar the re-login makes keeps them for its own
    /// login alone, and a live file still on the old login is no unresolved
    /// re-login where no account is active.
    #[test]
    fn a_relogin_keeps_what_sat_beside_the_login_it_replaced() {
        for (active, split, uuid, keeps_design) in [
            (Some("roll"), true, "uuid-a", true),
            (Some("roll"), true, "uuid-b", true),
            (Some("roll"), false, "uuid-a", true),
            (Some("roll"), false, "uuid-b", false),
            (None, true, "uuid-a", true),
        ] {
            let _home = HomeSandbox::new();
            let held = if split {
                bearer("at-a", from_now(-HOUR_MS))
            } else {
                login("at-a", "rt-a", from_now(-HOUR_MS))
            };
            rig_dead(active, split, &beside(held));
            let expires_at = from_now(8 * HOUR_MS);

            log_in_again_as("roll", login("at-b", "rt-b", expires_at), proven(uuid))
                .expect("the re-login lands");

            let mut expected = beside(bearer("at-b", expires_at));
            let keys = expected.as_object_mut().expect("an object");
            keys.remove("organizationUuid");
            if !keeps_design {
                keys.remove("designOauth");
            }
            assert_eq!(
                read(&live_path()),
                expected,
                "active: {active:?}, split: {split}, logged in as {uuid}"
            );
        }
    }

    /// The Keychain half of the test above, over an item Claude Code alone
    /// holds the keys in: they all stay, whichever account the new login is,
    /// and nothing says one was lost.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_relogin_keeps_what_the_item_held_beside_the_login_it_replaced() {
        for (split, uuid) in [(true, "uuid-a"), (true, "uuid-b"), (false, "uuid-a")] {
            let _home = HomeSandbox::new();
            let held = beside(if split {
                bearer("at-a", from_now(-HOUR_MS))
            } else {
                login("at-a", "rt-a", from_now(-HOUR_MS))
            });
            rig_dead(Some("roll"), split, &held);
            fs::remove_file(live_path()).expect("remove the live file");
            let keychain = FakeKeychain::arm(Some(&held));
            let lines = crate::logline::LogLines::new();
            let capture = lines.capture_here();
            let expires_at = from_now(8 * HOUR_MS);

            log_in_again_as("roll", login("at-b", "rt-b", expires_at), proven(uuid))
                .expect("the re-login lands");

            drop(capture);
            let case = format!("split: {split}, logged in as {uuid}");
            assert_eq!(
                item_in(&keychain),
                beside(bearer("at-b", expires_at)),
                "{case}"
            );
            let sidecar = read(&file_of("roll", "session-token.json"));
            assert_eq!(sidecar["designOauth"], held["designOauth"], "{case}");
            assert_eq!(lines.snapshot(), Vec::<String>::new(), "{case}");
        }
    }

    /// Only the pair a re-login took out of the account's store gives way to
    /// it: an item holding another refresh token keeps the only copy left.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_relogin_leaves_an_item_whose_pair_it_did_not_replace() {
        for rolling in [true, false] {
            for split in [true, false] {
                let _home = HomeSandbox::new();
                let held = login("at-a", "rt-theirs", from_now(-HOUR_MS));
                rig_dead_as(rolling, Some("roll"), split, &held);
                let keychain = FakeKeychain::arm(Some(&held));

                log_in_again_as(
                    "roll",
                    login("at-b", "rt-b", from_now(8 * HOUR_MS)),
                    proven("uuid-a"),
                )
                .expect_err("the relink refuses the item");

                assert_eq!(
                    item_in(&keychain),
                    held,
                    "rolling: {rolling}, split: {split}"
                );
            }
        }
    }

    /// `clauth login <name>` as the command line runs it, past a browser trip
    /// that answered `login` and a lookup that answered `anchor`.
    #[cfg(target_os = "macos")]
    fn run_login(
        home: &HomeSandbox,
        name: &str,
        login: serde_json::Value,
        anchor: crate::actions::AnchorAction,
    ) -> Result<()> {
        use clap::Parser as _;
        let _answer = crate::LoginBrowserAnswer::set(
            home,
            crate::actions::CaptureSnapshot {
                credentials: Some(serde_json::from_value(login).expect("a login")),
                base_url: None,
                api_key: None,
                anchor,
                plan: None,
            },
        );
        let parsed = crate::cli::Cli::parse_from(["clauth", "login", name]);
        let Some(crate::cli::Command::Login(args)) = parsed.command else {
            panic!("the command line reaches login");
        };
        crate::cmd_login(args)
    }

    /// The account's login died and the item still holds that pair, a plain
    /// `claude`'s own: the re-login that takes it out of the store takes it out
    /// of the item too, whichever account the new login is and also when nothing
    /// could name it. The keys beside the pair stay with a login of the same
    /// account; of another one, an account whose sidecar the item's bearer came
    /// from keeps them, and any other keeps the MCP logins, with a line that
    /// names the lost design login.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_relogin_takes_the_pair_it_replaced_out_of_the_item() {
        let unnamed = || {
            crate::actions::AnchorAction::LookupFailed(crate::usage::AccountLookupFailed::untyped())
        };
        for (rolling, split) in [(false, false), (true, false), (true, true)] {
            for (anchor, same_account) in [
                (proven("uuid-a"), true),
                (proven("uuid-b"), false),
                (unnamed(), false),
            ] {
                let case = format!("rolling: {rolling}, split: {split}, {anchor:?}");
                let home = HomeSandbox::new();
                let held = beside(login("at-a", "rt-a", from_now(-HOUR_MS)));
                rig_dead_as(rolling, Some("roll"), split, &held);
                fs::remove_file(live_path()).expect("remove the live file");
                let keychain = FakeKeychain::arm(Some(&held));
                let expires_at = from_now(8 * HOUR_MS);
                let lines = crate::logline::LogLines::new();
                let capture = lines.capture_here();

                run_login(&home, "roll", login("at-b", "rt-b", expires_at), anchor)
                    .unwrap_or_else(|e| panic!("{case}: {e:#}"));

                drop(capture);
                let new = if rolling {
                    bearer("at-b", expires_at)
                } else {
                    login("at-b", "rt-b", expires_at)
                };
                let mut expected = beside(new.clone());
                let mut said = Vec::new();
                if !same_account && !split {
                    expected = new;
                    expected["mcpOAuth"] = held["mcpOAuth"].clone();
                    said.push(
                        "clauth: no single profile holds the macOS Keychain item's login, so \
                         designOauth it held beside the login was not saved into an account's store"
                            .to_string(),
                    );
                }
                assert_eq!(item_in(&keychain), expected, "{case}");
                let spoken = lines.snapshot();
                let item_lines = spoken.iter().filter(|line| line.contains("Keychain"));
                assert_eq!(item_lines.cloned().collect::<Vec<_>>(), said, "{case}");
            }
        }
    }

    /// The per-session item of `session`, a copy of `bearer` Claude Code made of
    /// the file its tree held.
    #[cfg(target_os = "macos")]
    fn copy_into_session_item(session: &crate::runtime::LiveRuntime, bearer: &serde_json::Value) {
        let _ = fs::remove_file(session.runtime.join(".credentials.json"));
        let owned = crate::runtime::namespaced_keychain_ledger::authorize_live_write(
            &session.runtime,
            &session.profile,
            &session.session,
            session.background,
        )
        .expect("own the item");
        crate::keychain::keychain_install_for_config_dir(bearer, &session.runtime, &owned)
            .expect("write the item");
    }

    #[cfg(target_os = "macos")]
    fn session_item(session: &crate::runtime::LiveRuntime) -> serde_json::Value {
        crate::keychain::read_config_dir_item(&session.runtime)
            .expect("read the item")
            .expect("the item is there")
    }

    /// [`two_sessions`], each with a copy of `bearer` in its own item.
    #[cfg(target_os = "macos")]
    fn sessions_holding(
        bearer: &serde_json::Value,
    ) -> (
        [crate::runtime::ProfileRuntime; 2],
        Vec<crate::runtime::LiveRuntime>,
    ) {
        let (runtimes, sessions) = two_sessions();
        for session in &sessions {
            copy_into_session_item(session, bearer);
        }
        (runtimes, sessions)
    }

    /// Two running sessions of `roll` with no item of their own, one in the
    /// background and one that ran on `other` for a while. They run until the
    /// answered guards go.
    #[cfg(target_os = "macos")]
    fn two_sessions() -> (
        [crate::runtime::ProfileRuntime; 2],
        Vec<crate::runtime::LiveRuntime>,
    ) {
        let roll = ProfileName::from("roll");
        let runtimes = [
            crate::runtime::ProfileRuntime::acquire(
                &crate::profile::read_profile(&roll).expect("read the profile"),
                crate::runtime::Isolation::Shared,
                &[],
                false,
                crate::live_sessions::Launcher::Own,
            )
            .expect("the session starts"),
            crate::runtime::ProfileRuntime::acquire_background(
                &roll,
                crate::runtime::BackgroundHold::Daemon,
                &[],
                None,
            )
            .expect("the background session starts"),
        ];
        let sessions = crate::runtime::live_session_runtime_dirs();
        assert_eq!(sessions.len(), 2, "{sessions:?}");
        for session in &sessions {
            if !session.background {
                crate::live_sessions::update_as_session(&session.session, |row| {
                    row.record_visited_member("other");
                })
                .expect("the row takes the visit");
            }
        }
        (runtimes, sessions)
    }

    /// Whatever stamps the account's sidecar moves the copies its running
    /// sessions hold too, at once: `clauth login`, a start, and a switch onto
    /// the active account.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_stamp_reaches_the_sessions_that_copied_the_old_bearer() {
        type Entry = fn(&HomeSandbox);
        let entries: [(&str, Entry); 3] = [
            ("login", |home| {
                let new = login("at-b", "rt-b", from_now(8 * HOUR_MS));
                run_login(home, "roll", new, proven("uuid-a")).expect("the re-login lands");
            }),
            ("start", |_| start("roll")),
            ("switch", |_| switch_onto_roll(false)),
        ];
        for (case, entry) in entries {
            let home = HomeSandbox::new();
            let _ = crate::runtime::take_revoked_bearers();
            let old = bearer("at-a", from_now(HOUR_MS / 4));
            rig(&[roll(old.clone()), other()], Some("roll"), &old);
            // The sessions start on a sidecar a start leaves alone.
            let sidecar = file_of("roll", "session-token.json");
            fs::write(&sidecar, bearer("at-a", from_now(HOUR_MS)).to_string()).expect("write");
            let keychain = FakeKeychain::arm(Some(&old));
            let (_running, sessions) = sessions_holding(&old);
            fs::write(&sidecar, old.to_string()).expect("write the sidecar");

            entry(&home);

            assert_eq!(tokens(&item_in(&keychain)), (Some("at-b"), None), "{case}");
            for session in &sessions {
                assert_eq!(
                    tokens(&session_item(session)),
                    (Some("at-b"), None),
                    "{case}, background: {}",
                    session.background
                );
            }
        }
    }

    /// `clauth login` meets a Keychain that refuses a session's item, locked or
    /// over ssh, and exits, so nothing of it is left to try the item again: it
    /// leaves the sidecar to the next clauth that finds it behind the login,
    /// here the daemon's re-stamp scan, which moves the copies once the Keychain
    /// answers. Which session's item is refused makes no difference, nor what
    /// the read before it answered; where no session has an item, no copy is
    /// left behind and the login stamps at once. Takes over a second, since each
    /// row starts two sessions and runs a whole login.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_keychain_leaves_the_sessions_copies_to_the_next_clauth() {
        // The exit code of a read of the session's item, `None` without one.
        const READ: Option<i32> = Some(0);
        const FAILED: Option<i32> = Some(1);
        const REFUSED: Option<i32> = Some(36);
        for (items, stamped) in [
            ([REFUSED, REFUSED], "at-a"),
            ([None, REFUSED], "at-a"),
            ([REFUSED, None], "at-a"),
            ([READ, REFUSED], "at-a"),
            ([REFUSED, READ], "at-a"),
            ([FAILED, REFUSED], "at-a"),
            ([None, None], "at-b"),
        ] {
            let case = format!("exit codes of the sessions' items: {items:?}");
            let home = HomeSandbox::new();
            drop(crate::runtime::take_revoked_bearers());
            let old = bearer("at-a", from_now(5 * HOUR_MS));
            rig(&[roll(old.clone()), other()], Some("other"), &old);
            let keychain = FakeKeychain::arm(None);
            let (_running, sessions) = two_sessions();
            let holders: Vec<_> = sessions
                .iter()
                .zip(items)
                .filter_map(|(session, code)| Some((session, code?)))
                .collect();
            for (session, code) in &holders {
                copy_into_session_item(session, &old);
                if *code != 0 {
                    keychain.fail_session_reads(&session.runtime, *code);
                }
            }
            let new = login("at-b", "rt-b", from_now(8 * HOUR_MS));
            run_login(&home, "roll", new, proven("uuid-a")).expect("the re-login lands");
            drop(crate::runtime::take_revoked_bearers());
            keychain.answer_session_reads();
            let sidecar = read(&file_of("roll", "session-token.json"));
            assert_eq!(tokens(&sidecar), (Some(stamped), None), "{case}");

            let roll = ProfileName::from("roll");
            let config = crate::profile::load_config().expect("config");
            let config = std::sync::Arc::new(RankedMutex::new(config));
            if crate::oauth::rolling_sidecar_restamp_due(&config, &roll, from_now(0)) {
                crate::oauth::restamp_rolling_token(&config, &roll, |_, _| {
                    panic!("the stored login is live")
                });
            }

            let sidecar = read(&file_of("roll", "session-token.json"));
            assert_eq!(tokens(&sidecar), (Some("at-b"), None), "{case}");
            for (session, _) in holders {
                assert_eq!(
                    tokens(&session_item(session)),
                    (Some("at-b"), None),
                    "{case}, background: {}",
                    session.background
                );
            }
        }
    }

    /// An item whose read fails for another reason holds no stamp back, since
    /// the re-point never moves it either. A session the check ran out of time
    /// for does: its item may be a refused one.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_read_lets_the_stamp_through_and_a_session_left_unread_does_not() {
        let _home = HomeSandbox::new();
        let old = bearer("at-a", from_now(5 * HOUR_MS));
        rig(&[roll(old.clone()), other()], Some("other"), &old);
        let keychain = FakeKeychain::arm(None);
        let (_running, sessions) = sessions_holding(&old);

        keychain.fail_reads(1);
        assert!(crate::runtime::copied_bearers_reachable(
            &ProfileName::from("roll")
        ));

        assert!(!crate::runtime::no_item_refused(
            &sessions,
            std::time::Instant::now(),
            |_| panic!("no time left to read"),
        ));
    }

    /// `clauth switch <active>` stamps nothing either while a locked Keychain
    /// keeps the sessions' copies from following, also where the sidecar turns
    /// due only after the switch judged that it was not.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_switch_onto_the_active_account_stamps_nothing_its_sessions_cannot_follow() {
        for turns_due_late in [false, true] {
            let _home = HomeSandbox::new();
            drop(crate::runtime::take_revoked_bearers());
            let old = bearer("at-a", from_now(HOUR_MS / 4));
            rig(&[roll(old.clone()), other()], Some("roll"), &old);
            // An hour left is no stamp due, a quarter of one is.
            let sidecar = file_of("roll", "session-token.json");
            fs::write(&sidecar, bearer("at-a", from_now(HOUR_MS)).to_string()).expect("write");
            let keychain = FakeKeychain::arm(Some(&old));
            let (_running, _sessions) = sessions_holding(&old);
            let turn_due = || fs::write(&sidecar, old.to_string()).expect("write the sidecar");
            if !turns_due_late {
                turn_due();
            }
            keychain.lock_reads();

            repair_active_login_synced(&ProfileName::from("roll"), turn_due);

            assert_eq!(read(&sidecar), old, "turns due late: {turns_due_late}");
        }
    }

    /// With no stamp due, `clauth switch <active>` reads the global item and no
    /// session's: a session's can raise an access dialog, on every switch.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_switch_with_no_stamp_due_reads_no_sessions_item() {
        let _home = HomeSandbox::new();
        drop(crate::runtime::take_revoked_bearers());
        let fresh = bearer("at-b", from_now(8 * HOUR_MS));
        rig(&[roll(fresh.clone()), other()], Some("roll"), &fresh);
        let keychain = FakeKeychain::arm(Some(&fresh));
        let (_running, _sessions) = sessions_holding(&fresh);
        let before = keychain.reads();

        repair_active_login(&ProfileName::from("roll"));

        assert_eq!(keychain.reads() - before, 1);
    }

    /// The daemon's ~30 s leg comes for the item while a re-stamp has written
    /// the sidecar and not yet the item: whichever of the two writes first, the
    /// design login and the organization beside the login stay.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_restamp_keeps_the_items_keys_with_the_daemons_leg_beside_it() {
        let _home = HomeSandbox::new();
        let stale = bearer("at-restamped", from_now(-HOUR_MS));
        let held = beside(stale.clone());
        rig(&[roll(stale)], Some("roll"), &held);
        fs::remove_file(live_path()).expect("remove the live file");
        let keychain = FakeKeychain::arm(Some(&held));
        // The leg runs the moment it can: here while the rotation lock is free,
        // and past the re-stamp while the re-stamp holds that lock.
        let waited = std::rc::Rc::new(std::cell::Cell::new(false));
        let leg_waits = std::rc::Rc::clone(&waited);
        crate::testutil::switch_race_seam::plant(move || {
            let held = std::thread::spawn(|| {
                crate::runtime::RotationGuard::try_acquire(&ProfileName::from("roll"))
                    .expect("open the lock")
                    .is_none()
            })
            .join()
            .expect("the probe answers");
            leg_waits.set(held);
            if !held {
                correct_bare_keychain_item();
            }
        });

        let gate = crate::oauth::restamp_rolling_token(
            &std::sync::Arc::new(RankedMutex::new(
                crate::profile::load_config().expect("config"),
            )),
            &ProfileName::from("roll"),
            |_, _| panic!("the stored login is live"),
        );
        assert!(matches!(gate, crate::oauth::AuthGate::Ready));
        crate::testutil::switch_race_seam::assert_empty();
        if waited.get() {
            assert_eq!(leg_pass(), Vec::<String>::new());
        }

        let sidecar = read(&file_of("roll", "session-token.json"));
        let mut expected = held;
        expected["claudeAiOauth"] = sidecar["claudeAiOauth"].clone();
        assert_eq!(tokens(&expected), (Some("at-b"), None), "it stamped");
        assert_eq!(item_in(&keychain), expected);
    }

    /// A re-login stamps no sidecar it has no business in: a mis-filled one is
    /// the only trace of what wrote a rotating pair there, and an account with
    /// `rolling_token` off runs on its static token.
    #[test]
    fn a_relogin_leaves_a_misfill_and_a_static_token_as_they_were() {
        let mint = json!({"claudeAiOauth": {
            "accessToken": "at-mint",
            "expiresAt": from_now(300 * 24 * HOUR_MS),
            "scopes": SETUP_TOKEN_SCOPES,
        }});
        let misfill = login("at-stray", "rt-stray", from_now(HOUR_MS));
        for (sidecar, rolling) in [(misfill, true), (mint, false)] {
            let _home = HomeSandbox::new();
            let mut account = roll(sidecar);
            account.rolling = rolling;
            rig(&[account, other()], Some("other"), &json!({}));
            let sidecar = file_of("roll", "session-token.json");
            let before = fs::read(&sidecar).expect("read the sidecar");

            log_in_again("roll", login("at-new", "rt-new", from_now(8 * HOUR_MS)));

            let store = read(&file_of("roll", "credentials.json"));
            assert_eq!(tokens(&store), (Some("at-new"), Some("rt-new")));
            assert_eq!(
                fs::read(&sidecar).expect("read the sidecar"),
                before,
                "rolling: {rolling}"
            );
        }
    }

    /// A `clauth start <name>` that ends right after the spawn of Claude Code.
    fn start(name: &str) {
        drop(started(name));
    }

    /// `clauth start <name>` up to the spawn of Claude Code.
    fn started(name: &str) -> crate::runtime::ProfileRuntime {
        crate::runtime::ProfileRuntime::acquire(
            &crate::profile::read_profile(&ProfileName::from(name)).expect("read the profile"),
            crate::runtime::Isolation::Shared,
            &[],
            false,
            crate::live_sessions::Launcher::Own,
        )
        .expect("the session starts")
    }

    /// The start that finds the sidecar expired is the one that stamps it, so
    /// it is the one that carries the stamp: a plain `claude` runs on the new
    /// bearer too. A start on an account that is not active stamps that
    /// account's sidecar and leaves the active one's live slots alone.
    #[test]
    fn a_start_carries_its_stamp_to_the_active_accounts_live_slots() {
        for active in ["roll", "other"] {
            let _home = HomeSandbox::new();
            let mut held = bearer("at-a", from_now(-HOUR_MS));
            rig(&[roll(held.clone()), other()], Some(active), &held);
            held["organizationUuid"] = json!("org-roll");
            #[cfg(target_os = "macos")]
            let keychain = FakeKeychain::arm(Some(&held));

            start("roll");

            let sidecar = read(&file_of("roll", "session-token.json"));
            assert_eq!(tokens(&sidecar), (Some("at-b"), None));
            let carried = if active == "roll" { "at-b" } else { "at-a" };
            assert_eq!(tokens(&read(&live_path())), (Some(carried), None));
            #[cfg(target_os = "macos")]
            {
                held["claudeAiOauth"]["accessToken"] = json!(carried);
                if active == "roll" {
                    held["claudeAiOauth"]["expiresAt"] =
                        sidecar["claudeAiOauth"]["expiresAt"].clone();
                }
                assert_eq!(item_in(&keychain), held, "active: {active}");
            }
        }
    }

    /// What puts `roll`'s login back on a switch onto it while it is active, as
    /// the command line and the REST and MCP switches run it.
    fn switch_onto_roll(headless: bool) {
        let roll = ProfileName::from("roll");
        let config = crate::profile::load_config().expect("config");
        if headless {
            crate::actions::switch_profile_noninteractive(
                &std::sync::Arc::new(RankedMutex::new(config)),
                &roll,
                None,
                |_, _| panic!("a switch onto the active account refreshes nothing"),
                None,
            )
            .expect("the switch lands");
        } else {
            crate::actions::switch_profile_cli(config, &roll, std::io::empty())
                .expect("the switch lands");
        }
    }

    /// The line each repaired slot gets.
    fn replaced_in(slot: &str) -> String {
        format!("clauth: replaced an old login in {slot} with roll's")
    }

    /// `clauth switch <active>` puts the account's login back into live slots
    /// left on an old bearer: one no store holds any more, and one its own
    /// expired sidecar still holds beside a live stored login. The first may be
    /// a copy of another account's, so its design login goes with it and its
    /// line says so; the second keeps it without a word. The next switch finds
    /// nothing to do.
    #[test]
    fn a_switch_onto_the_active_account_repairs_its_live_slots() {
        for headless in [false, true] {
            for stamped in [true, false] {
                let _home = HomeSandbox::new();
                let stale = bearer("at-a", from_now(-HOUR_MS));
                let sidecar = if stamped {
                    bearer("at-b", from_now(8 * HOUR_MS))
                } else {
                    stale.clone()
                };
                let held = beside(stale);
                rig(&[roll(sidecar)], Some("roll"), &held);
                #[cfg(target_os = "macos")]
                let keychain = FakeKeychain::arm(Some(&held));
                let lines = crate::logline::LogLines::new();
                let capture = lines.capture_here();

                switch_onto_roll(headless);

                let design = (!stamped).then_some(&held["designOauth"]);
                let live = read(&live_path());
                assert_eq!(tokens(&live), (Some("at-b"), None));
                assert_eq!(live.get("designOauth"), design);
                #[cfg(target_os = "macos")]
                {
                    let item = item_in(&keychain);
                    assert_eq!(tokens(&item), (Some("at-b"), None));
                    assert_eq!(item.get("designOauth"), design);
                }
                let said = lines.snapshot();
                let mut expected = Vec::new();
                if stamped {
                    let line = |slot: &str| {
                        format!("{}, designOauth beside it is gone", replaced_in(slot))
                    };
                    #[cfg(target_os = "macos")]
                    expected.push(line("the macOS Keychain"));
                    expected.push(line("~/.claude/.credentials.json"));
                }
                assert_eq!(said, expected);

                let live = fs::read(live_path()).expect("read the live file");
                #[cfg(target_os = "macos")]
                let item = keychain.bare_item();
                switch_onto_roll(headless);
                drop(capture);
                assert_eq!(fs::read(live_path()).expect("read the live file"), live);
                #[cfg(target_os = "macos")]
                assert_eq!(keychain.bare_item(), item);
                assert_eq!(lines.snapshot(), said);
            }
        }
    }

    /// `rolling_token` is on and nothing has stamped the sidecar yet: the live
    /// slots still hold the stored pair, the file as a regular one or through
    /// clauth's own link. The start or the switch that makes the sidecar takes
    /// clauth's refresh token out of both.
    #[test]
    fn the_stamp_that_makes_the_sidecar_takes_the_pair_out_of_the_live_slots() {
        type Entry = fn();
        let entries: [Entry; 2] = [|| start("roll"), || switch_onto_roll(false)];
        for entry in entries {
            for linked in [false, true] {
                let _home = HomeSandbox::new();
                let account = Account {
                    sidecar: None,
                    ..roll(json!({}))
                };
                let pair = account.login.clone();
                rig(&[account], Some("roll"), &pair);
                if linked {
                    fs::remove_file(live_path()).expect("remove the live file");
                    create_symlink(&file_of("roll", "credentials.json"), &live_path())
                        .expect("link the store");
                }
                #[cfg(target_os = "macos")]
                let keychain = FakeKeychain::arm(Some(&pair));

                entry();

                let sidecar = read(&file_of("roll", "session-token.json"));
                assert_eq!(tokens(&sidecar), (Some("at-b"), None));
                assert_eq!(read(&live_path()), sidecar, "linked: {linked}");
                #[cfg(target_os = "macos")]
                assert_eq!(item_in(&keychain), sidecar);
                let store = read(&file_of("roll", "credentials.json"));
                assert_eq!(tokens(&store), (Some("at-b"), Some("rt-b")));
            }
        }
    }

    /// A live file holding a login nobody saved keeps it through a start that
    /// stamps the active account: its refresh token is that login's only copy,
    /// also beside the very bearer the stamp copied.
    #[test]
    fn a_start_leaves_an_unsaved_live_login_alone() {
        for access in ["at-theirs", "at-b"] {
            let _home = HomeSandbox::new();
            let unsaved = login(access, "rt-theirs", from_now(HOUR_MS));
            rig(
                &[roll(bearer("at-a", from_now(-HOUR_MS)))],
                Some("roll"),
                &unsaved,
            );
            #[cfg(target_os = "macos")]
            let keychain = FakeKeychain::arm(Some(&unsaved));

            start("roll");

            let sidecar = read(&file_of("roll", "session-token.json"));
            assert_eq!(tokens(&sidecar), (Some("at-b"), None), "the start stamped");
            assert_eq!(read(&live_path()), unsaved);
            #[cfg(target_os = "macos")]
            assert_eq!(item_in(&keychain), unsaved);
        }
    }

    /// `rolling_token` is on, nothing has stamped a sidecar yet, and the live
    /// file holds a login no account saved: `clauth switch <active>` asks to
    /// save it, a yes saves it into the account and a no changes nothing. A
    /// sidecar made first would refuse the save.
    #[test]
    fn a_switch_onto_the_active_account_still_offers_to_save_an_unsaved_login() {
        for (answer, stored) in [("y\n", "rt-new"), ("n\n", "rt-b")] {
            let home = HomeSandbox::new();
            // The saved login's owner lookup fails.
            let (base, _server) = crate::testutil::serve_endpoints(1, |_, _| (503, String::new()));
            let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
            let account = Account {
                sidecar: None,
                ..roll(json!({}))
            };
            let unsaved = login("at-new", "rt-new", from_now(HOUR_MS));
            rig(&[account], Some("roll"), &unsaved);
            let config = crate::profile::load_config().expect("config");

            crate::actions::switch_profile_cli(
                config,
                &ProfileName::from("roll"),
                answer.as_bytes(),
            )
            .expect("the switch asks");

            let store = read(&file_of("roll", "credentials.json"));
            assert_eq!(tokens(&store).1, Some(stored), "answered {answer:?}");
            assert_eq!(tokens(&read(&live_path())).1, Some("rt-new"));
            assert!(!file_of("roll", "session-token.json").exists());
        }
    }

    /// The same with the unsaved login in the Keychain item alone: the switch
    /// leaves the item, the account and its link to the stored login as they
    /// were. So does one that cannot read the item.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_switch_onto_the_active_account_stamps_nothing_over_an_unsaved_item() {
        for unread in [false, true] {
            let _home = HomeSandbox::new();
            let account = Account {
                sidecar: None,
                ..roll(json!({}))
            };
            rig(&[account], Some("roll"), &json!({}));
            let store = file_of("roll", "credentials.json");
            fs::remove_file(live_path()).expect("remove the live file");
            create_symlink(&store, &live_path()).expect("link the store");
            let unsaved = login("at-new", "rt-new", from_now(HOUR_MS));
            let keychain = FakeKeychain::arm(Some(&unsaved));
            if unread {
                keychain.lock_reads();
            }

            switch_onto_roll(false);

            assert_eq!(item_in(&keychain), unsaved, "unread: {unread}");
            assert!(!file_of("roll", "session-token.json").exists());
            assert_eq!(fs::read_link(live_path()).expect("a link"), store);
        }
    }

    /// A login Claude Code writes into the live file between the repair's
    /// judgment and its write stays: no store holds its refresh token yet.
    #[test]
    fn a_login_landing_in_the_live_file_during_the_repair_stays() {
        let _home = HomeSandbox::new();
        let stale = bearer("at-gone", from_now(-HOUR_MS));
        rig(
            &[roll(bearer("at-b", from_now(8 * HOUR_MS)))],
            Some("roll"),
            &stale,
        );
        let landed = login("at-landed", "rt-landed", from_now(HOUR_MS));
        let theirs = landed.to_string();
        crate::testutil::switch_race_seam::plant(move || {
            fs::write(live_path(), theirs).expect("Claude Code writes the file");
        });

        repair_active_login(&ProfileName::from("roll"));

        crate::testutil::switch_race_seam::assert_empty();
        assert_eq!(read(&live_path()), landed);
    }

    /// An item that holds no login, absent or signed out, takes the login a
    /// stamp just made and keeps its own keys. With nothing stamped a switch
    /// onto the active account leaves both as they are: it makes no item on a
    /// Mac that has none.
    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_stamp_fills_an_item_that_holds_no_login() {
        let signed_out = json!({
            "claudeAiOauth": {"accessToken": "", "refreshToken": "", "expiresAt": 0},
            "mcpOAuth": {"server": {"accessToken": "mcp"}},
        });
        for item in [None, Some(signed_out)] {
            for stamped in [false, true] {
                let _home = HomeSandbox::new();
                let fresh = bearer("at-b", from_now(8 * HOUR_MS));
                let sidecar = if stamped {
                    bearer("at-a", from_now(-HOUR_MS))
                } else {
                    fresh.clone()
                };
                rig(&[roll(sidecar.clone())], Some("roll"), &sidecar);
                let keychain = FakeKeychain::arm(item.as_ref());
                let before = keychain.bare_item();

                switch_onto_roll(false);

                if stamped {
                    let mut expected = item.clone().unwrap_or_else(|| json!({}));
                    let sidecar = read(&file_of("roll", "session-token.json"));
                    expected["claudeAiOauth"] = sidecar["claudeAiOauth"].clone();
                    assert_eq!(tokens(&expected), (Some("at-b"), None));
                    assert_eq!(item_in(&keychain), expected);
                } else {
                    assert_eq!(keychain.bare_item(), before, "{item:?}");
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    use crate::keychain::fake::FakeKeychain;

    #[cfg(target_os = "macos")]
    fn item_in(keychain: &FakeKeychain) -> serde_json::Value {
        serde_json::from_str(&keychain.bare_item().expect("the item is there")).expect("parse")
    }

    /// One pass of the daemon's leg, and what it said.
    #[cfg(target_os = "macos")]
    fn leg_pass() -> Vec<String> {
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        correct_bare_keychain_item();
        drop(capture);
        lines.snapshot()
    }

    /// The daemon's leg puts the active account's login over a rolling bearer
    /// no store holds, an item stuck one stamp behind for good until now. The
    /// MCP logins stay, another account's identity does not, a design login the
    /// account's own sidecar holds too is no loss to name, and the next pass
    /// finds nothing to do.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_leg_puts_the_active_login_over_a_rolling_bearer_no_store_holds() {
        let _home = HomeSandbox::new();
        let item = beside(bearer("at-leg-stale", from_now(HOUR_MS)));
        let mut sidecar = bearer("at-b", from_now(8 * HOUR_MS));
        sidecar["designOauth"] = item["designOauth"].clone();
        rig(&[roll(sidecar.clone())], Some("roll"), &sidecar);
        let keychain = FakeKeychain::arm(Some(&item));

        assert_eq!(leg_pass(), vec![replaced_in("the macOS Keychain")]);

        let mut repaired = sidecar;
        repaired["mcpOAuth"] = item["mcpOAuth"].clone();
        assert_eq!(item_in(&keychain), repaired);
        let bytes = keychain.bare_item();
        assert_eq!(leg_pass(), Vec::<String>::new());
        assert_eq!(keychain.bare_item(), bytes);
    }

    /// The items next to the one the leg repairs, each left byte for byte: a
    /// static token and a login with a refresh token, neither saved anywhere; a
    /// live bearer while the active account's own has expired; a rolling
    /// account with no sidecar, whose rotating pair is no session's to hold;
    /// and no active account to put back.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_leg_leaves_every_near_miss_as_it_was() {
        let live = || bearer("at-b", from_now(8 * HOUR_MS));
        let mint = json!({"claudeAiOauth": {
            "accessToken": "at-near-mint",
            "expiresAt": from_now(300 * 24 * HOUR_MS),
            "scopes": SETUP_TOKEN_SCOPES,
        }});
        let unsaved = login("at-near-unsaved", "rt-near-unsaved", from_now(HOUR_MS));
        let copy = |access: &str| bearer(access, from_now(HOUR_MS));
        let expired = Account {
            login: login("at-b", "rt-b", from_now(-HOUR_MS)),
            ..roll(bearer("at-b", from_now(-HOUR_MS)))
        };
        let unsplit = Account {
            sidecar: None,
            ..roll(live())
        };
        for (case, account, active, item) in [
            ("a static token", roll(live()), Some("roll"), mint),
            ("an unsaved login", roll(live()), Some("roll"), unsaved),
            ("expired", expired, Some("roll"), copy("at-near-expired")),
            ("no sidecar", unsplit, Some("roll"), copy("at-near-unsplit")),
            ("no active", roll(live()), None, copy("at-near-inactive")),
        ] {
            let home = HomeSandbox::new();
            // The unsaved login's owner lookup fails.
            let (base, _server) = crate::testutil::serve_endpoints(1, |_, _| (503, String::new()));
            let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
            rig(&[account], active, &live());
            let keychain = FakeKeychain::arm(Some(&item));
            let before = keychain.bare_item();

            leg_pass();

            assert_eq!(keychain.bare_item(), before, "{case}");
        }
    }

    /// A switch that lands between the leg's read and its write wins: the leg
    /// writes nothing for the account it read, and its next pass puts in the
    /// one that is active.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_switch_landing_during_the_repair_wins() {
        let _home = HomeSandbox::new();
        let sidecar = bearer("at-b", from_now(8 * HOUR_MS));
        rig(&[roll(sidecar.clone()), other()], Some("roll"), &sidecar);
        let stale = bearer("at-raced", from_now(-HOUR_MS));
        let keychain = FakeKeychain::arm(Some(&stale));
        crate::testutil::switch_race_seam::plant(|| {
            crate::testutil::peer_switches_active_to(Some("other"));
        });

        assert_eq!(leg_pass(), Vec::<String>::new());

        crate::testutil::switch_race_seam::assert_empty();
        assert_eq!(item_in(&keychain), stale);
        leg_pass();
        assert_eq!(
            tokens(&item_in(&keychain)),
            (Some("at-other"), Some("rt-other"))
        );
    }

    /// A login Claude Code writes into the item between the leg's read and its
    /// write stays: no store holds its refresh token yet.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_login_landing_in_the_item_during_the_repair_stays() {
        let _home = HomeSandbox::new();
        let sidecar = bearer("at-b", from_now(8 * HOUR_MS));
        rig(&[roll(sidecar.clone())], Some("roll"), &sidecar);
        let stale = bearer("at-overtaken", from_now(-HOUR_MS));
        let keychain = std::rc::Rc::new(FakeKeychain::arm(Some(&stale)));
        let landed = login("at-landed", "rt-landed", from_now(HOUR_MS));
        let (peer, theirs) = (std::rc::Rc::clone(&keychain), landed.clone());
        crate::testutil::switch_race_seam::plant(move || peer.foreign_write(&theirs));

        assert_eq!(leg_pass(), Vec::<String>::new());

        crate::testutil::switch_race_seam::assert_empty();
        assert_eq!(item_in(&keychain), landed);
    }

    /// A Keychain that answers no read costs the start one line: the session
    /// starts, the item stays, and the live file still takes the new bearer.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_start_goes_on_over_an_item_it_cannot_read() {
        for code in [1, 36] {
            let _home = HomeSandbox::new();
            let stale = bearer("at-a", from_now(-HOUR_MS));
            rig(&[roll(stale.clone())], Some("roll"), &stale);
            let keychain = FakeKeychain::arm(Some(&stale));
            keychain.fail_reads(code);
            let lines = crate::logline::LogLines::new();
            let capture = lines.capture_here();

            // Held past the count: its end reads the session's own item.
            let _running = started("roll");

            drop(capture);
            assert_eq!(item_in(&keychain), stale);
            assert_eq!(tokens(&read(&live_path())), (Some("at-b"), None));
            let said = lines.snapshot();
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].starts_with("clauth: putting roll's login back into the macOS Keychain: "),
                "{said:?}"
            );
        }
    }
}
