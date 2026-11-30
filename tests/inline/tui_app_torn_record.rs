//! The torn-record refusals of the TUI divergence flows: the adoption and the
//! capture into a new name.
//!
//! `tests/inline/tui_app.rs` is already very large, so the flows whose write
//! sequence lives in `src/tui/app.rs` get their own file here, wired by that
//! file's `torn_record_tests` module. Each test drives the function the arm
//! calls, not the `App`.

use super::{App, commit_capture_name, land_adopted_divergence};
use crate::actions::{AnchorAction, CaptureSnapshot, capture_into_profile};
use crate::profile::{
    AppConfig, AppState, ClaudeCredentials, ModelSettings, OAuthToken, ProfileName,
};

/// An OAuth snapshot as a completed capture hands it over.
fn login_snapshot(refresh: &str) -> CaptureSnapshot {
    CaptureSnapshot {
        credentials: Some(ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: "acc".to_string(),
                refresh_token: Some(refresh.to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..OAuthToken::default_extra()
            }),
        }),
        base_url: None,
        api_key: None,
        anchor: AnchorAction::Unproven,
        plan: None,
    }
}

/// Seed `["a", "b"]` through a capture, `a` active.
fn seed_two_captured() -> (ProfileName, ProfileName) {
    let mut fresh = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    for name in ["a", "b"] {
        capture_into_profile(
            &mut fresh,
            name.to_string(),
            ModelSettings::default(),
            None,
            login_snapshot(name),
        )
        .expect("seed capture");
    }
    (ProfileName::from("a"), ProfileName::from("b"))
}

/// Give `name` a row for every model key a `[models]` table writes.
fn give_every_model_row(name: &ProfileName, tag: &str) {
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

fn base_env_path() -> std::path::PathBuf {
    crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("base-env.json")
}

fn live_credentials_path() -> std::path::PathBuf {
    crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json")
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

/// A divergence adoption that would write a model key is refused over a torn
/// record before the activation's marker write and the force-link: the live
/// login and the marker stay on the outgoing account, and the live file and
/// the record stay as they were.
#[test]
fn a_refused_divergence_adoption_leaves_the_live_link_and_marker() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, b) = seed_two_captured();
    give_every_model_row(&b, "b");
    let mut config = crate::profile::load_config().expect("read");
    let link_before = std::fs::read_link(live_credentials_path()).expect("control: a is linked");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    let live_before = std::fs::read(&settings).ok();
    let keys = crate::actions::outgoing_env_keys_now(&config).expect("strip list");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let err = land_adopted_divergence(&mut config, &b, &crate::testutil::profile_id("b"), &keys)
        .expect_err("the adoption refuses");
    assert_eq!(err.to_string(), base_env_refusal());
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live login stays on the outgoing account"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays on the outgoing account"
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
}

/// Write one top-level model key into the live settings, as a `/model` pick
/// would.
fn set_live_model(key: &str, value: &str) {
    let path = crate::claude::claude_settings_path().expect("settings path");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".to_string());
    let mut live: serde_json::Value = serde_json::from_str(&raw).expect("live settings json");
    live[key] = serde_json::json!(value);
    crate::profile::atomic_write(&path, serde_json::to_string(&live).expect("serialize"))
        .expect("hand-edit live settings");
}

/// The login a `/login` inside a running session leaves in the live slot.
fn login_credentials(refresh: &str) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "acc".to_string(),
            refresh_token: Some(refresh.to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..OAuthToken::default_extra()
        }),
    }
}

/// An unsaved re-login, left in the live slot linked to a file of its own: a
/// detach replaces the link with a regular file of the same bytes, so only a
/// linked slot shows one. A host whose link falls back to a copy gets the file
/// itself, where a detach has nothing to show.
fn relogin_live_linked(home: &crate::testutil::HomeSandbox, refresh: &str) {
    let unsaved = home.home().join("unsaved-login.json");
    std::fs::write(
        &unsaved,
        serde_json::to_vec(&login_credentials(refresh)).expect("serialize"),
    )
    .expect("write the unsaved login");
    let live = live_credentials_path();
    std::fs::remove_file(&live).expect("unlink the live slot");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&unsaved, &live).expect("link the unsaved login");
    #[cfg(not(unix))]
    std::fs::rename(&unsaved, &live).expect("put the unsaved login in the slot");
}

/// A divergence capture into a new name whose activation would judge a model
/// key is refused over a torn record before its detach and marker clear: the
/// unsaved live login and the active marker stay on the outgoing account, the
/// live file and the record stay as they were, and nothing is registered.
#[test]
fn a_refused_capture_into_a_new_name_leaves_the_live_link_and_marker() {
    let home = crate::testutil::HomeSandbox::new();
    let (a, b) = seed_two_captured();
    let config = crate::profile::load_config().expect("read");
    relogin_live_linked(&home, "d");
    #[cfg(unix)]
    let link_before = std::fs::read_link(live_credentials_path()).expect("read the live link");
    let live_before = std::fs::read(live_credentials_path()).expect("read the live login");
    let logged_in = crate::claude::read_claude_credentials()
        .expect("read the live login")
        .expect("the re-login is there");
    let settings = crate::claude::claude_settings_path().expect("settings path");
    set_live_model("model", "mine");
    let settings_before = std::fs::read(&settings).expect("read the live file");
    std::fs::write(base_env_path(), "{ torn").expect("tear the record");
    let mut app = App::new(config);
    commit_capture_name(
        &mut app,
        "d".to_string(),
        Box::new(CaptureSnapshot {
            credentials: Some(logged_in),
            base_url: None,
            api_key: None,
            anchor: AnchorAction::Unproven,
            plan: None,
        }),
        Some("a".to_string()),
    );
    let body = &app.toasts.back().expect("a toast").body;
    assert!(
        body.starts_with("capture failed"),
        "the capture's own toast head: {body}"
    );
    assert!(
        body.contains(&base_env_refusal()),
        "the torn-record refusal reaches the capture's toast: {body}"
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(live_credentials_path()).expect("read the live link"),
        link_before,
        "the live link stays"
    );
    assert_eq!(
        std::fs::read(live_credentials_path()).expect("read the live login"),
        live_before,
        "the unsaved live login stays as it was"
    );
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
            .as_ref(),
        Some(&a),
        "the marker stays on the outgoing account"
    );
    assert_eq!(
        crate::profile::load_app_state().expect("state").profiles,
        vec![a, b],
        "the refused capture registers nothing"
    );
    assert_eq!(
        std::fs::read(&settings).expect("read the live file"),
        settings_before,
        "the live file stays"
    );
    assert_eq!(
        std::fs::read_to_string(base_env_path()).expect("read the record"),
        "{ torn",
        "the record stays"
    );
}
