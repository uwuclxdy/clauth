#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(unsafe_code)]

//! `delegate` recursion-guard coverage. With `CLAUTH_MCP_DEPTH >= 1` the delegate must
//! short-circuit to an `is_error` envelope BEFORE any `claude` spawn (the
//! fork-bomb cap). We assert the error envelope without faking a `claude` binary;
//! the guard returns before `spawn_blocking`/`ProfileRuntime::acquire` runs.

use super::*;
use crate::testutil::HomeSandbox;

/// Drive the async `delegate` tool with `CLAUTH_MCP_DEPTH = depth` on a current-thread
/// runtime, restoring the prior env value before returning.
///
/// # Safety
/// `set_var`/`remove_var` are unsafe in Rust 2024 (not thread-safe). The lock
/// only serializes tests that also take it (the env/FS tests, now including
/// `update.rs`'s `with_no_update_env`); a test mutating env without it could
/// still race. Restored before the function returns, so no other thread that
/// holds the lock observes a torn value.
fn run_with_depth(depth: &str) -> CallToolResult {
    run_with_depth_args(
        depth,
        DelegateArgs {
            profiles: Some(vec!["any".to_string()]),
            prompt: Some("hello".to_string()),
            model: None,
            cwd: None,
            env: None,
            args: None,
            session_id: None,
            subagent_type: None,
            allowed_tools: None,
            permission_mode: None,
            result: None,
            isolated: None,
            background: None,
        },
    )
}

fn run_with_depth_args(depth: &str, args: DelegateArgs) -> CallToolResult {
    let _guard = crate::profile::HOME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by the lock above, restored unconditionally.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, depth) };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt.block_on(async { server.delegate_with(args, ProgressSink::none()).await });

    // SAFETY: same as above — restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }
    result.expect("delegate returns a tool result, never a transport error")
}

#[test]
fn depth_guard_refuses_at_depth_one_without_spawning() {
    let result = run_with_depth("1");

    assert_eq!(
        result.is_error,
        Some(true),
        "delegate at depth 1 is a tool error"
    );

    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("error envelope text");
    // The refusal fires before target validation, so it names the caller's
    // own spelling — `profiles` now, there is no singular field.
    assert!(text.contains("delegate to `any` failed: delegation depth exceeded (max 1)"));
}

#[test]
fn depth_guard_also_refuses_above_one() {
    let result = run_with_depth("3");
    assert_eq!(result.is_error, Some(true));
}

#[test]
fn depth_guard_names_the_fanout_targets_the_caller_spelled() {
    let fanout_args = || DelegateArgs {
        profiles: Some(vec!["solo".to_string(), "vendor".to_string()]),
        prompt: Some("hello".to_string()),
        model: None,
        cwd: None,
        env: None,
        args: None,
        session_id: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        result: None,
        isolated: None,
        background: Some(true),
    };

    // The reply names the caller's targets end to end, never `unknown`.
    let prose = run_with_depth_args("1", fanout_args());
    assert_eq!(prose.is_error, Some(true), "the refusal is a tool error");
    let text = prose
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("prose block");
    assert_eq!(
        text, "delegate to `solo`, `vendor` failed: delegation depth exceeded (max 1)",
        "prose names the targets the caller spelled"
    );
}

/// Mirrors `disable_profile`'s own live-session refusal from the other
/// direction: that guard stops disabling a profile mid-session, this one
/// stops `delegate` from opening a brand-new session on one already
/// disabled. Drives `run_delegate` directly — no async tool call, no `claude`
/// binary needed, since the guard fires before `ProfileRuntime::acquire`.
#[test]
fn run_delegate_refuses_a_disabled_target_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "off".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::disable_profile(&mut config, &crate::profile::ProfileName::from("off"))
        .expect("disable profile");

    let err = run_delegate(DelegateOpts {
        profile: "off",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a disabled target must be refused");
    assert_eq!(err, "'off': account is disabled");

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("off")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// The quarantine gate `switch` has always had, moved onto the spend path. A
/// profile whose refresh token was rejected (AUTH-1) authenticates nothing, and
/// clauth knows it from `AppState::auth_broken` without touching the network —
/// so the refusal is the SAME sentence `switch` refuses with, not a
/// `claude exited with 1` after the window is already gone.
///
/// The nonexistent `cwd` is the fixture's own control: without the gate this
/// call runs on to the cwd check and fails there instead, which is what the
/// red looked like.
#[test]
fn run_delegate_refuses_an_auth_broken_target_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "quarantined".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("quarantined"), true),
        "fixture control: the profile was not already quarantined",
    );
    crate::profile::save_app_state(&config.state).expect("persist the quarantine");

    let bad_cwd = home.home().join("does-not-exist");
    let err = run_delegate(DelegateOpts {
        profile: "quarantined",
        prompt: "hello",
        model: None,
        cwd: bad_cwd.to_str(),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a quarantined target must be refused");
    assert_eq!(
        err,
        crate::format::login_expired(&crate::profile::ProfileName::from("quarantined")).line()
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("quarantined")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

// ── usage-credit cap guard ──────────────────────────────────────────────────

/// One OAuth account `capped` whose usage-credit spend is past its limit
/// (`billing_on` names whether the spend block is enabled) with every window
/// clear, its `[models] default` and its credit gate as given. Returns a cwd
/// that does not exist: a delegate the gate admits runs on to the cwd check
/// and fails there, never spawning.
fn seed_credit_spend_target(
    home: &HomeSandbox,
    default: Option<&str>,
    check_credit_cap: bool,
    billing_on: bool,
) -> std::path::PathBuf {
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.models.default = default.map(str::to_owned);
    profile.check_credit_cap = check_credit_cap;
    crate::profile::save_profile(&profile).expect("save profile");
    let usage = crate::usage::UsageInfo {
        spend: Some(crate::usage::SpendInfo {
            enabled: billing_on,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    assert_eq!(
        usage.credit_capped(),
        billing_on,
        "fixture control: the cap reads capped only while billing is on"
    );
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );
    home.home().join("does-not-exist")
}

fn delegate_to_capped(
    model: Option<&str>,
    cwd: &std::path::Path,
) -> std::result::Result<serde_json::Value, String> {
    run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model,
        cwd: cwd.to_str(),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
}

/// The run reached the cwd check, past every pre-spawn refusal.
fn assert_admitted(result: std::result::Result<serde_json::Value, String>) {
    let err = result.expect_err("the nonexistent cwd stops an admitted run");
    assert!(
        !err.starts_with("credit cap spent"),
        "the credit gate must admit this run: {err}"
    );
    assert!(
        err.contains("does-not-exist"),
        "an admitted run fails at the cwd check: {err}"
    );
}

#[test]
fn a_credit_capped_target_refuses_a_credit_billed_model_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);

    let err = delegate_to_capped(Some("fable"), &cwd).expect_err("fable bills usage credits");
    assert_eq!(
        err,
        "credit cap spent: capped cannot run fable, which Claude Code bills against usage credits; name another account or another model"
    );
    assert!(
        !home.home().join(".clauth/profiles/capped/runtime").exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// A known demand decides by its own families whatever the gate says.
#[test]
fn a_credit_capped_target_refuses_a_credit_billed_model_with_its_gate_off() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped(Some("fable"), &cwd).expect_err("fable bills usage credits");
    assert_eq!(
        err,
        "credit cap spent: capped cannot run fable, which Claude Code bills against usage credits; name another account or another model"
    );
}

/// No `model` argument: the demand is the target's own runtime overlay, so
/// its `[models] default` names the family the run would spend.
#[test]
fn a_credit_capped_target_refuses_its_own_credit_billed_default() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, true);

    let err = delegate_to_capped(None, &cwd).expect_err("the target's default is fable");
    assert_eq!(
        err,
        "credit cap spent: capped cannot run fable, which Claude Code bills against usage credits; name another account or another model"
    );
}

/// An unknown demand may bill credits, so a capped account refuses it whatever
/// its credit gate says: the gate steers the chain walk only.
#[test]
fn a_credit_capped_target_refuses_a_run_naming_no_model_whatever_its_gate_says() {
    for gate in [true, false] {
        let home = HomeSandbox::new();
        let cwd = seed_credit_spend_target(&home, None, gate, true);

        let err = delegate_to_capped(None, &cwd).expect_err("an unknown model may bill credits");
        assert_eq!(
            err,
            "credit cap spent: capped names no model to run, and its default may bill usage credits; name another account or a model",
            "gate {gate}"
        );
        drop(home);
    }
}

/// [`delegate_to_capped`] with the call's own `args` and `env`.
fn delegate_to_capped_with(
    model: Option<&str>,
    args: &[&str],
    env: &[(&str, &str)],
    cwd: &std::path::Path,
) -> std::result::Result<serde_json::Value, String> {
    run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model,
        cwd: cwd.to_str(),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        extra_args: args.iter().map(|a| (*a).to_owned()).collect(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
}

const REFUSES_FABLE: &str = "credit cap spent: capped cannot run fable, which Claude Code bills against usage credits; name another account or another model";

/// A `--model` in the call's `args` is what the spawned `claude` runs (args
/// come last, so they win), and the gate judges it: the gate is off here, so
/// only the args' own family can refuse.
#[test]
fn a_credit_capped_target_refuses_a_credit_billed_model_named_in_args() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped_with(None, &["--model", "fable"], &[], &cwd)
        .expect_err("args name fable");
    assert_eq!(err, REFUSES_FABLE);
}

/// The last `--model` in `args` beats the `model` argument, since `args` go
/// after the `--model` clauth passes for it.
#[test]
fn a_model_in_args_outranks_the_model_argument() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped_with(Some("opus"), &["--model", "fable"], &[], &cwd)
        .expect_err("args win over model");
    assert_eq!(err, REFUSES_FABLE);
}

/// The call's `env` reaches the child after the profile scrub, so its model
/// keys are demand like any other source.
#[test]
fn a_credit_capped_target_refuses_a_credit_billed_model_named_in_env() {
    for key in ["ANTHROPIC_MODEL", "CLAUDE_CODE_SUBAGENT_MODEL"] {
        let home = HomeSandbox::new();
        let cwd = seed_credit_spend_target(&home, None, false, true);

        let err = delegate_to_capped_with(None, &[], &[(key, "fable")], &cwd)
            .expect_err("env names fable");
        assert_eq!(err, REFUSES_FABLE, "{key}");
        drop(home);
    }
}

/// The advisor runs on the delegate's account, so a credit-billed advisor is
/// demand like the subagent: a capped member refuses it, from `--advisor` in
/// the call's `args` and from the member's own `[models] advisor` row.
#[test]
fn a_credit_capped_target_refuses_a_credit_billed_advisor() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped_with(Some("opus"), &["--advisor", "fable"], &[], &cwd)
        .expect_err("args name a fable advisor");
    assert_eq!(err, REFUSES_FABLE);
    assert_admitted(delegate_to_capped_with(
        Some("opus"),
        &["--advisor", "haiku"],
        &[],
        &cwd,
    ));

    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.models.advisor = Some("fable".to_owned());
    crate::profile::save_profile(&profile).expect("save profile");
    let err = delegate_to_capped(Some("opus"), &cwd).expect_err("the row names a fable advisor");
    assert_eq!(err, REFUSES_FABLE);
}

/// The call's `env` reaches the child after the scrub, so a truthy
/// `CLAUDE_CODE_DISABLE_ADVISOR_TOOL` there turns the advisor off and the gate
/// no longer counts its family.
#[test]
fn a_disabled_advisor_tool_in_the_call_env_is_not_demand() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let key = "CLAUDE_CODE_DISABLE_ADVISOR_TOOL";

    assert_admitted(delegate_to_capped_with(
        Some("opus"),
        &["--advisor", "fable"],
        &[(key, "1")],
        &cwd,
    ));
    let err = delegate_to_capped_with(Some("opus"), &["--advisor", "fable"], &[(key, "0")], &cwd)
        .expect_err("a falsy switch keeps the advisor");
    assert_eq!(err, REFUSES_FABLE);
}

/// A named model replaces only the headline: the overlay's subagent model
/// still runs (a `Task` subagent spends the same account), so it is demand.
#[test]
fn a_named_model_keeps_the_overlays_subagent_model_in_the_demand() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.models.subagent = Some("fable".to_owned());
    crate::profile::save_profile(&profile).expect("save profile");

    let err = delegate_to_capped(Some("opus"), &cwd).expect_err("the subagent runs fable");
    assert_eq!(err, REFUSES_FABLE);
}

/// A named model replaces the overlay headline (`[models] default`): Claude
/// Code runs `--model` over the settings `model`, so a fable default never
/// runs (cloudy, 2026-10-22).
#[test]
fn a_named_model_replaces_the_overlays_default_in_the_demand() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, true);
    assert_admitted(delegate_to_capped(Some("opus"), &cwd));
    assert_admitted(delegate_to_capped_with(
        None,
        &["--model", "opus"],
        &[],
        &cwd,
    ));
}

/// A delegate `model` plus a blank `--model` in the args follows what the child
/// runs: the blank wins over the delegate model, so the member's fable default
/// is the headline and a capped member refuses it.
#[test]
fn a_delegate_model_follows_a_blank_args_model() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, true);

    let err = delegate_to_capped_with(Some("opus"), &["--model", ""], &[], &cwd)
        .expect_err("the blank args model clears the delegate model and runs the fable default");
    assert_eq!(err, REFUSES_FABLE);
}

/// A capped member refuses a no-model launch with a non-empty fallback list the
/// same way it refuses one with an empty list: the unknown headline may bill
/// credits whatever the fallback names.
#[test]
fn a_credit_capped_target_refuses_a_no_model_run_with_a_fallback() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);

    let err = delegate_to_capped_with(None, &["--fallback-model", "haiku"], &[], &cwd)
        .expect_err("an unknown headline may bill usage credits");
    assert_eq!(
        err,
        "credit cap spent: capped names no model to run, and its default may bill usage credits; name another account or a model"
    );
}

/// A named model clauth cannot place in a family gets its own arm, never the
/// "names no model" one (cloudy's copy, 2026-10-20).
#[test]
fn a_credit_capped_target_refuses_a_model_it_cannot_place() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);

    let err = delegate_to_capped(Some("glm-4.6"), &cwd).expect_err("an unplaceable model");
    assert_eq!(
        err,
        "credit cap spent: capped runs glm-4.6, which clauth cannot tell is billed against usage credits; name another account or a known model"
    );
}

/// The gate off changes nothing for an unplaceable model: a capped account
/// refuses it like a run naming no model at all.
#[test]
fn a_credit_capped_target_refuses_an_unplaceable_model_with_its_gate_off() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped(Some("glm-4.6"), &cwd).expect_err("an unplaceable model");
    assert_eq!(
        err,
        "credit cap spent: capped runs glm-4.6, which clauth cannot tell is billed against usage credits; name another account or a known model"
    );
}

/// The alias remap must not slice the original by a length measured on a
/// lowercased copy: a Kelvin-sign alias lowercases to a different byte width.
/// It is also NOT the `haiku` alias (ASCII-case-insensitive matching only),
/// and a mixed-case `[1M]` suffix does not panic.
#[test]
fn the_alias_remap_does_not_panic_on_a_non_ascii_alias_or_mixed_case_suffix() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut p = crate::profile::load_profile(&name).expect("load");
    p.models.haiku = Some("claude-haiku-x".to_owned());
    crate::profile::save_profile(&p).expect("save");
    let p = crate::profile::load_profile(&name).expect("reload");

    // The Kelvin sign is not the ASCII `haiku` alias, so the remap leaves the
    // string alone (a Unicode-lowercase match would remap it wrongly).
    let models = crate::start::member_launch_models(
        &p,
        Isolation::Shared,
        &[],
        &[],
        Some("hai\u{212A}u"),
        crate::start::EnvLeg::Caller,
        None,
        |_| None,
    );
    assert_eq!(
        models,
        ["hai\u{212A}u".to_string()],
        "the Kelvin-sign spelling is not the haiku alias"
    );

    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        delegate_to_capped(Some("hai\u{212A}u"), &cwd)
    }));
    assert!(
        r.is_ok(),
        "the alias remap must not panic on a non-ASCII model string"
    );

    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        delegate_to_capped(Some("haiku[1M]"), &cwd)
    }));
    assert!(r.is_ok(), "a mixed-case context suffix must not panic");
}

/// The caller env's alias key routes the alias the child runs: `model: "opus"`
/// with `ANTHROPIC_DEFAULT_OPUS_MODEL` naming a fable id refuses on a capped
/// target with the gate off.
#[test]
fn a_caller_env_alias_target_is_demand() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let r = delegate_to_capped_with(
        Some("opus"),
        &[],
        &[("ANTHROPIC_DEFAULT_OPUS_MODEL", "claude-fable-5")],
        &cwd,
    );
    assert_eq!(r.expect_err("refused"), REFUSES_FABLE);
}

/// A composite expands before the remap: `--model opusplan` with the member's
/// `[models] opus` on a fable id demands fable.
#[test]
fn a_composite_alias_remaps_through_the_member_opus_alias() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut p = crate::profile::load_profile(&name).expect("load");
    p.models.opus = Some("claude-fable-5".to_owned());
    crate::profile::save_profile(&p).expect("save");
    let r = delegate_to_capped_with(None, &["--model", "opusplan"], &[], &cwd);
    assert_eq!(r.expect_err("refused"), REFUSES_FABLE);
}

/// A `--settings` passthrough is the flag tier, which outranks the user,
/// project and local tiers: its `model` names the demand, so a fable inline
/// settings refuses on a capped target with the gate off.
#[test]
fn a_settings_flag_model_is_demand() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let r = delegate_to_capped_with(None, &["--settings", r#"{"model":"fable"}"#], &[], &cwd);
    assert_eq!(r.expect_err("refused"), REFUSES_FABLE);
}

/// An inline-JSON `--settings` value is self-contained and reads with no cwd
/// (production passes `None` only when `current_dir()` fails): the inline
/// model is still the demand.
#[test]
fn an_inline_settings_flag_model_is_demand_without_a_cwd() {
    let _home = HomeSandbox::new();
    let p = crate::profile::Profile::new("blank".to_string(), None, None);
    let models = crate::start::member_launch_models(
        &p,
        Isolation::Shared,
        &[],
        &["--settings".to_owned(), r#"{"model":"fable"}"#.to_owned()],
        None,
        crate::start::EnvLeg::Process,
        None,
        |_| None,
    );
    assert_eq!(
        models,
        ["fable".to_string()],
        "the inline settings model is demand even with no cwd"
    );
}

/// A blank `--model` value is absent: the fable-default capped target refuses
/// with the fable message, never an empty interpolation.
#[test]
fn a_blank_model_value_keeps_the_default_headline() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), false, true);
    let r = delegate_to_capped_with(None, &["--model="], &[], &cwd);
    let err = r.expect_err("the fable default refuses");
    assert!(!err.contains("runs , which"), "empty interpolation: {err}");
    assert_eq!(err, REFUSES_FABLE);
}

/// An account serving inference from its own endpoint + token never spends
/// its OAuth usage credits, so its cap refuses nothing.
#[test]
fn a_credit_capped_target_on_its_own_endpoint_admits_a_credit_billed_model() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.env.insert(
        "ANTHROPIC_BASE_URL".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    );
    profile
        .env
        .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
    crate::profile::save_profile(&profile).expect("save profile");
    let profile = crate::profile::load_profile(&name).expect("reload profile");
    assert!(
        crate::claude::has_own_inference_endpoint(&profile),
        "fixture control: the account serves from its own endpoint"
    );

    assert_admitted(delegate_to_capped(Some("fable"), &cwd));
    assert_admitted(delegate_to_capped(None, &cwd));
}

#[test]
fn a_credit_capped_target_admits_a_subscription_model() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, true);
    assert_admitted(delegate_to_capped(Some("opus"), &cwd));
}

/// A delegate whose spawn cwd holds a project `.claude/settings.json` `model`
/// is judged by it like a start's cwd is: fable bills the capped target's
/// usage credits and refuses before any spawn.
#[test]
fn a_delegate_reads_a_project_settings_model_from_its_spawn_cwd() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, true, true);
    let cwd = home.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();

    let err = delegate_to_capped(None, &cwd).expect_err("the project model is fable");
    assert_eq!(err, REFUSES_FABLE);
}

/// Run an admitted delegate with `cwd` through the fake `claude`, which dumps
/// the live row once it is re-keyed onto the shim's own pid, and return that row.
#[cfg(unix)]
fn delegate_live_row(cwd: &str) -> serde_json::Value {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    // `ProfileRuntime::acquire` refuses a start when `~/.claude` is absent.
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let mut fake = FakeClaude::new(&home);
    let dump = home.home().join("row-dump.json");
    fake.set_row_dump(&dump);

    // An admitted profile: the credit-cap check is off and the named model is a
    // subscription, so the gate admits; the real cwd then reaches the spawn,
    // where `claude` resolves to the shim.
    let _ = seed_credit_spend_target(&home, None, false, true);
    let result = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model: Some("opus"),
        cwd: Some(cwd),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    // The run's own result is not under test: the shim prints no stream-json,
    // so the envelope may be an error.
    let _ = result;

    let dumped = std::fs::read_to_string(&dump).expect("the shim dumped the re-keyed row");
    serde_json::from_str(&dumped).expect("the dumped row parses")
}

/// A delegate's live row must name the directory the delegate CHILD runs in,
/// not the mcp server's: `run_delegate` registers the row in-process, where
/// `current_dir()` is the server's, so the re-key that moves the pid onto the
/// child must move the cwd with it.
#[cfg(unix)]
#[test]
fn a_delegates_live_row_carries_the_delegates_own_cwd() {
    let cwd = tempfile::tempdir().expect("delegate cwd");
    let row = delegate_live_row(cwd.path().to_str().expect("utf-8 tempdir"));
    let row_cwd = row["cwd"].as_str().expect("the row carries a cwd");
    assert_eq!(
        crate::canonical::identity(row_cwd).expect("canonicalize the row cwd"),
        crate::canonical::identity(cwd.path()).expect("canonicalize the delegate cwd"),
        "the row's cwd is the delegate child's cwd, not the mcp server's"
    );
    let pid = row["pid"].as_u64().expect("the row carries a pid");
    assert_ne!(
        pid,
        std::process::id() as u64,
        "the row is re-keyed onto the child, not the registering mcp"
    );
}

/// A relative `cwd` is resolved where the child resolves it, against the
/// server's cwd, and the row stores the absolute result: a reader of the row
/// cannot see the server's cwd to resolve it later.
#[cfg(unix)]
#[test]
fn a_delegates_relative_cwd_lands_on_its_row_absolute() {
    let row = delegate_live_row("src");
    let row_cwd = row["cwd"].as_str().expect("the row carries a cwd");
    let expected = std::env::current_dir().expect("test cwd").join("src");
    assert_eq!(
        std::path::Path::new(row_cwd),
        expected.as_path(),
        "the row holds the resolved absolute dir, never the relative spelling"
    );
}

/// A delegate's live row records its child the way a `clauth start` row does:
/// `claude_pid` equal to the row's `pid`, the child's start time and this
/// host's token, while `launch_families` and `credit_leave_aware` stay absent
/// (a delegate never follows the chain). The sweep and the tally read that
/// recorded child as the session's liveness once the `clauth mcp` marker is
/// gone.
#[cfg(unix)]
#[test]
fn a_delegates_live_row_records_its_child_like_a_clauth_start_row() {
    let cwd = tempfile::tempdir().expect("delegate cwd");
    let row = delegate_live_row(cwd.path().to_str().expect("utf-8 tempdir"));
    let pid = row["pid"].as_u64().expect("the row carries a pid");
    assert_eq!(
        row["claude_pid"].as_u64(),
        Some(pid),
        "the row records the delegate child's pid beside the re-keyed pid"
    );
    assert!(
        row["claude_proc_start"]
            .as_str()
            .is_some_and(|start| !start.is_empty()),
        "the row records the child's start time"
    );
    assert!(
        row["host_token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "the row records this host's token"
    );
    let obj = row.as_object().expect("the row is an object");
    assert!(
        !obj.contains_key("launch_families"),
        "a delegate never follows the chain, so it records no launch demand"
    );
    assert!(
        !obj.contains_key("credit_leave_aware"),
        "a delegate never follows the chain, so it records no credit-leave awareness"
    );
    assert_eq!(row["is_delegate"], true, "the delegate mark stays");
}

/// Stops a held delegate shim's process group and joins its delegate thread on
/// drop, so a red assertion never leaves the delegate running under a cleared
/// sandbox.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct StopDelegateShim {
    pid: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl StopDelegateShim {
    fn stop(&mut self) {
        // Once only: the group's pid may name another process after the join.
        if let Some(thread) = self.thread.take() {
            jobs::signal_group(self.pid, libc::SIGTERM);
            drop(thread.join());
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for StopDelegateShim {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A running delegate records its child on the row the way `clauth start`
/// does, and that recorded child alone keeps the session live once the
/// `clauth mcp` marker is gone: the row's `claude_child_may_run`, the live
/// listing, the tally and a sweep's tree, sessions-dir, spawn-settings and row
/// spares all read it, and once the child exits the teardown leaves none of
/// them behind.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_running_delegates_recorded_child_keeps_its_tree_after_the_markers_loss() {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let mut fake = FakeClaude::new(&home);
    let hold = home.home().join("delegate-hold.log");
    fake.set_signal_hold(&hold);
    drop(seed_credit_spend_target(&home, None, false, true));
    let cwd = tempfile::tempdir().expect("delegate cwd");
    let cwd_path = cwd.path().to_str().expect("utf-8 tempdir").to_string();

    let delegate = std::thread::spawn(move || {
        drop(run_delegate(DelegateOpts {
            profile: "capped",
            prompt: "hello",
            model: Some("opus"),
            cwd: Some(cwd_path.as_str()),
            env: HashMap::new(),
            extra_args: Vec::new(),
            resume: None,
            subagent_type: None,
            allowed_tools: None,
            permission_mode: None,
            isolation: Isolation::Shared,
            depth: 0,
            handoff: None,
        }));
    });
    let (shim_pid, _grandchild_pid) = wait_for_hold(&hold);
    let mut shim = StopDelegateShim {
        pid: shim_pid,
        thread: Some(delegate),
    };

    let mut found = None;
    for _ in 0..100 {
        found = crate::live_sessions::list()
            .into_iter()
            .find(|row| row.is_delegate && row.claude_pid == Some(shim_pid));
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let row = found.expect("the delegate's row records its child");
    let sid = row.session_id.clone();
    #[cfg(target_os = "linux")]
    let expected_token = {
        use std::os::unix::fs::MetadataExt as _;
        let machine = std::fs::read_to_string("/etc/machine-id").expect("read the machine id");
        let ns_ino = std::fs::metadata("/proc/self/ns/pid")
            .expect("stat the pid namespace")
            .ino();
        format!("machine:{}:{ns_ino}", machine.trim())
    };
    #[cfg(target_os = "macos")]
    let expected_token = crate::runtime::host_token().expect("the host uuid token reads");
    let proc_start = crate::testutil::proc_start_of(shim_pid);

    let profile = crate::profile::ProfileName::from(row.start_profile.as_str());
    let tree = crate::runtime::session_runtime_trees(&profile, row.isolated, &row.session_id)
        .expect("the session's runtime tree candidates")
        .into_iter()
        .find(|tree| tree.is_dir())
        .expect("the delegate's runtime tree");
    let sessions = tree.with_file_name(format!(
        "sessions{}",
        tree.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("runtime"))
            .expect("runtime tree name")
    ));
    let marker = sessions.join(&row.session_id);
    let marker_present = marker.is_file();
    let settings = crate::runtime::spawn_settings_file(&tree, &row.session_id);

    // The mcp's marker gone while the delegate's child still runs: the row's
    // recorded child alone keeps the session live.
    std::fs::remove_file(&marker).expect("drop the mcp's marker");
    let orphaned = crate::live_sessions::get(&sid).expect("the row stays on disk");
    let marker_held = orphaned.marker_is_held();
    let child_may_run = orphaned.claude_child_may_run();
    let row_is_live = orphaned.session_is_live();
    let owns_child_pid = orphaned.owned_pids().any(|pid| pid == shim_pid);

    crate::runtime::gc_stale_runtimes();

    let sweep_kept_tree = tree.is_dir();
    let sweep_kept_sessions = sessions.is_dir();
    let sweep_kept_settings = settings.is_file();
    let listed_after_sweep = crate::live_sessions::live_rows().map(|rows| {
        rows.into_iter()
            .map(|row| (row.session_id, row.is_delegate))
            .collect::<Vec<_>>()
    });
    let tally =
        crate::live_sessions::LiveTally::collect(&crate::profile::load_config().expect("config"));

    shim.stop();
    let child_gone = !process_alive(shim_pid);
    let tree_after_end = tree.exists();
    let sessions_after_end = sessions.exists();
    let settings_after_end = settings.exists();
    let row_after_end = crate::live_sessions::get(&sid).is_some();

    assert_eq!(row.pid, shim_pid, "the row is re-keyed onto the child");
    assert_eq!(
        row.claude_pid,
        Some(shim_pid),
        "claude_pid names the same child as pid"
    );
    assert_eq!(
        row.claude_proc_start, proc_start,
        "the row records the running child's start time"
    );
    assert_eq!(
        row.host_token.as_deref(),
        Some(expected_token.as_str()),
        "the row records this host's token"
    );
    assert!(
        row.launch_families.is_none(),
        "a delegate never follows the chain, so it records no launch demand"
    );
    assert!(
        !row.credit_leave_aware,
        "a delegate never follows the chain, so it records no credit-leave awareness"
    );
    assert!(marker_present, "the marker sits in the paired sessions dir");
    assert!(!marker_held, "control: the marker now reads unheld");
    assert!(child_may_run, "the recorded child still runs");
    assert!(row_is_live, "the row is still live");
    assert!(owns_child_pid, "the row owns its child's pid");
    assert!(
        sweep_kept_tree,
        "a sweep spares the running delegate's tree"
    );
    assert!(sweep_kept_sessions, "and its sessions dir");
    assert!(
        sweep_kept_settings,
        "and the spawn-settings file its child launched with"
    );
    assert_eq!(
        listed_after_sweep,
        Some(vec![(sid, true)]),
        "the dead-mcp delegate stays listed once, as a delegate"
    );
    assert_eq!(
        (tally.total(), tally.delegates()),
        (Some(1), Some(1)),
        "the running delegate is counted once, as a delegate"
    );
    assert!(child_gone, "the recorded child is gone");
    assert!(
        !tree_after_end,
        "a delegate that ended leaves no runtime tree"
    );
    assert!(!sessions_after_end, "nor its sessions dir");
    assert!(
        !settings_after_end,
        "nor the spawn-settings file it launched with"
    );
    assert!(!row_after_end, "nor its live-session row");
}

/// Run one admitted delegate under the fake `claude` and return the settings
/// files its `claude` was handed, parsed.
#[cfg(unix)]
fn delegate_spawn_settings(isolation: Isolation, extra_args: &[&str]) -> Vec<serde_json::Value> {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    // A symlinked ancestor (a `TMPDIR` reached through a link, macOS's `/var`)
    // would make even an isolated runtime's `projects` spellings disagree and
    // send it down the symlink-repair path; the resolved home keeps the
    // isolated case on the no-symlink branch on every host.
    crate::profile::set_home_override(
        crate::canonical::identity(home.home()).expect("canonical sandbox home"),
    );
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let fake = FakeClaude::new(&home);
    let cwd = tempfile::tempdir().expect("delegate cwd");
    let _ = seed_credit_spend_target(&home, None, false, true);
    let _ = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model: Some("opus"),
        cwd: Some(cwd.path().to_str().expect("utf-8 tempdir")),
        env: HashMap::new(),
        extra_args: extra_args.iter().map(|a| (*a).to_string()).collect(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation,
        depth: 0,
        handoff: None,
    });
    fake.settings_files()
}

/// The `PreToolUse` entries of `settings` that run the foreground-spawn hook.
#[cfg(unix)]
fn foreground_spawn_entries(settings: &serde_json::Value) -> Vec<&serde_json::Value> {
    settings["hooks"]["PreToolUse"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| {
                    entry["hooks"].as_array().is_some_and(|hooks| {
                        hooks.iter().any(|h| {
                            h["command"].as_str().is_some_and(|c| {
                                c.ends_with(&format!(
                                    " {} || true",
                                    crate::cc_exempt::FOREGROUND_SPAWN_HOOK_SUBCOMMAND
                                ))
                            })
                        })
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A delegate is a `claude -p` run, which never waits on a shell a subagent
/// backgrounds, so every delegate spawn, shared or isolated, carries the hook
/// that refuses one, matched on the shell tool.
#[cfg(unix)]
#[test]
fn every_delegate_spawn_carries_the_foreground_spawn_hook() {
    for isolation in [Isolation::Shared, Isolation::Isolated] {
        let settings = delegate_spawn_settings(isolation, &[]);
        assert_eq!(
            settings.len(),
            1,
            "{isolation:?}: the delegate's claude gets exactly one --settings file"
        );
        let entries = foreground_spawn_entries(&settings[0]);
        assert_eq!(
            entries.len(),
            1,
            "{isolation:?}: exactly one PreToolUse entry runs the foreground-spawn hook"
        );
        assert_eq!(
            entries[0]["matcher"], "Bash",
            "{isolation:?}: the hook sees the shell tool alone"
        );
        assert_eq!(
            entries[0]["hooks"][0]["type"], "command",
            "{isolation:?}: a command hook"
        );
    }
    // The isolated runtime links no `projects`, so its file comes from the
    // foreground hook alone: no symlink repair rides in it.
    let isolated = delegate_spawn_settings(Isolation::Isolated, &[]);
    assert!(
        isolated[0].get("autoMemoryDirectory").is_none(),
        "an isolated delegate's file carries no memory dir repair"
    );
    assert_eq!(
        isolated[0]["hooks"]["PreToolUse"]
            .as_array()
            .expect("a PreToolUse array")
            .len(),
        1,
        "an isolated delegate's file holds the foreground hook alone"
    );
}

/// A shared delegate's runtime links `projects`, so its settings file also
/// carries the two symlink repairs; the foreground-spawn hook rides beside
/// them and takes neither's place.
#[cfg(unix)]
#[test]
fn a_shared_delegate_keeps_the_symlink_repairs_beside_the_foreground_hook() {
    let settings = delegate_spawn_settings(Isolation::Shared, &[]);
    assert_eq!(settings.len(), 1, "one --settings file");
    let read_entries: Vec<_> = settings[0]["hooks"]["PreToolUse"]
        .as_array()
        .expect("a PreToolUse array")
        .iter()
        .filter(|entry| entry["matcher"] == "Read")
        .collect();
    assert_eq!(read_entries.len(), 1, "the Read exemption hook stays");
    assert!(
        settings[0]["autoMemoryDirectory"].is_string(),
        "the memory dir repair stays"
    );
}

/// A user `--settings` is the merge base for every delegate: its own keys and
/// its own `PreToolUse` entries reach the child beside the foreground hook.
#[cfg(unix)]
#[test]
fn a_users_settings_survive_beside_the_foreground_hook() {
    let user = serde_json::json!({
        "model": "opus",
        "hooks": {"PreToolUse": [{
            "matcher": "Write",
            "hooks": [{"type": "command", "command": "true"}]
        }]}
    })
    .to_string();
    let user_dir = tempfile::tempdir().expect("user settings dir");
    let user_file = user_dir.path().join("user-settings.json");
    std::fs::write(&user_file, &user).expect("user settings file");
    let user_path = user_file.to_str().expect("utf-8 tempdir").to_string();
    for (isolation, value) in [
        (Isolation::Shared, user.as_str()),
        (Isolation::Isolated, user.as_str()),
        (Isolation::Shared, user_path.as_str()),
        (Isolation::Isolated, user_path.as_str()),
    ] {
        let settings = delegate_spawn_settings(isolation, &["--settings", value]);
        assert_eq!(
            settings.len(),
            1,
            "{isolation:?} {value}: the user's value is folded into clauth's one file"
        );
        assert_eq!(
            settings[0]["model"], "opus",
            "{isolation:?} {value}: the user's key survives"
        );
        let pre = settings[0]["hooks"]["PreToolUse"]
            .as_array()
            .expect("a PreToolUse array");
        assert_eq!(
            pre[0],
            serde_json::json!({
                "matcher": "Write",
                "hooks": [{"type": "command", "command": "true"}]
            }),
            "{isolation:?} {value}: the user's own entry leads, untouched"
        );
        assert_eq!(
            foreground_spawn_entries(&settings[0]).len(),
            1,
            "{isolation:?} {value}: the foreground hook is appended"
        );
    }
}

// A run started as an agent (`subagent_type`, `--agent`, the settings `agent`
// key) runs whatever model its def names, and clauth reads no def: with no
// named model, a capped account refuses it whatever its credit gate says; a
// named model decides alone.

fn delegate_as_agent(
    agent: &str,
    model: Option<&str>,
    args: &[&str],
    env: &[(&str, &str)],
    cwd: &std::path::Path,
) -> std::result::Result<serde_json::Value, String> {
    run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model,
        cwd: cwd.to_str(),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        extra_args: args.iter().map(|a| (*a).to_owned()).collect(),
        resume: None,
        subagent_type: Some(agent),
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
}

fn refuses_agent(agent: &str) -> String {
    format!(
        "credit cap spent: capped runs agent {agent}, whose model clauth cannot tell; name another account or a model"
    )
}

/// The account's own default is a subscription model, so only the agent makes
/// the run's model unknown.
#[test]
fn an_agent_run_naming_no_model_refuses_whatever_the_gate_says() {
    for gate in [true, false] {
        let home = HomeSandbox::new();
        let cwd = seed_credit_spend_target(&home, Some("opus"), gate, true);

        let err = delegate_as_agent("rev", None, &[], &[], &cwd)
            .expect_err("the agent's model is unknown");
        assert_eq!(err, refuses_agent("rev"), "gate {gate}");
        drop(home);
    }
}

/// A subscription model in the env and a def file naming one change nothing:
/// the def may override `ANTHROPIC_MODEL`, and clauth reads no def.
#[test]
fn an_agent_run_refuses_beside_a_subscription_model_it_cannot_trust() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let agents = home.home().join(".claude").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("rev.md"),
        "---\nname: rev\ndescription: d\nmodel: opus\n---\nYou review.\n",
    )
    .unwrap();

    let err = delegate_as_agent("rev", None, &[], &[("ANTHROPIC_MODEL", "opus")], &cwd)
        .expect_err("the agent's model is unknown");
    assert_eq!(err, refuses_agent("rev"));
}

/// A named model decides an agent run alone: `--model` outranks the def
/// (measured on Claude Code 2.1.308).
#[test]
fn a_named_model_decides_an_agent_run() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    assert_admitted(delegate_as_agent("rev", Some("opus"), &[], &[], &cwd));
    assert_admitted(delegate_as_agent(
        "rev",
        None,
        &["--model", "opus"],
        &[],
        &cwd,
    ));
    let err = delegate_as_agent("rev", Some("fable"), &[], &[], &cwd).expect_err("fable bills");
    assert_eq!(err, REFUSES_FABLE);
}

/// `--agent` in the args, a `--settings` passthrough's `agent` key and the
/// shared base settings' `agent` key each make an agent run.
#[test]
fn every_way_to_name_an_agent_makes_an_agent_run() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), false, true);

    let r = delegate_to_capped_with(None, &["--agent", "rev"], &[], &cwd);
    assert_eq!(r.expect_err("an args agent"), refuses_agent("rev"));
    let r = delegate_to_capped_with(None, &["--settings", r#"{"agent":"rev"}"#], &[], &cwd);
    assert_eq!(r.expect_err("a passthrough agent"), refuses_agent("rev"));

    std::fs::create_dir_all(home.home().join(".claude")).unwrap();
    std::fs::write(
        home.home().join(".claude").join("settings.json"),
        r#"{"agent":"usr"}"#,
    )
    .unwrap();
    let r = delegate_to_capped(None, &cwd);
    assert_eq!(r.expect_err("a user-settings agent"), refuses_agent("usr"));
}

/// A project's settings `agent` key in the spawn cwd makes an agent run. The
/// account names no default, so a miss refuses with the no-model line instead
/// of reaching a spawn in this real cwd.
#[test]
fn a_project_settings_agent_key_makes_an_agent_run() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let cwd = home.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"agent":"rev"}"#,
    )
    .unwrap();

    let err = delegate_to_capped(None, &cwd).expect_err("an agent run");
    assert_eq!(err, refuses_agent("rev"));
}

/// The refusal echoes the name the caller spelled, bounded to 64 chars through
/// the same echo helper the unknown-id arm uses.
#[test]
fn an_agent_name_is_truncated_in_the_refusal() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), false, true);
    let long = "x".repeat(100);

    let err = delegate_as_agent(&long, None, &[], &[], &cwd).expect_err("the agent is unknown");
    assert_eq!(err, refuses_agent(&format!("{}…", "x".repeat(64))));
}

/// A caller-supplied agent name crossing the trust boundary into a refusal is
/// flattened before it is echoed: a control character becomes a space, so an
/// embedded newline cannot forge a second line in the payload. The share
/// `truncate` is not the flattener: a multi-line child output keeps its lines.
#[test]
fn the_echoed_name_flattens_control_characters_in_an_error_payload() {
    assert_eq!(super::echo_name("a\nb"), "a b");
    assert_eq!(super::echo_name("a\u{1b}[31mred"), "a [31mred");
}

/// Control: an account whose cap is not spent, and one serving its own
/// endpoint, run an agent naming no model.
#[test]
fn an_agent_run_on_an_uncapped_or_own_endpoint_account_is_admitted() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), true, false);
    assert_admitted(delegate_as_agent("rev", None, &[], &[], &cwd));
    drop(home);

    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.env.insert(
        "ANTHROPIC_BASE_URL".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    );
    profile
        .env
        .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
    crate::profile::save_profile(&profile).expect("save profile");
    assert_admitted(delegate_as_agent("rev", None, &[], &[], &cwd));
}

/// Any model clauth cannot place refuses a capped account, even beside one it
/// can place.
#[test]
fn an_unplaceable_fallback_beside_a_known_model_refuses() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let r = delegate_to_capped_with(Some("opus"), &["--fallback-model", "glm-4.6"], &[], &cwd);
    assert_eq!(
        r.expect_err("glm-4.6 cannot be placed"),
        "credit cap spent: capped runs glm-4.6, which clauth cannot tell is billed against usage credits; name another account or a known model"
    );
}

/// A billing-off account carrying a stale full limit is never capped: the
/// delegate gate keys on `credit_capped()`, never a stale percent, so a fable
/// demand still runs there (on to the cwd check).
#[test]
fn a_target_admits_a_billing_off_account_with_a_stale_full_limit() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("fable"), true, false);
    assert_admitted(delegate_to_capped(Some("fable"), &cwd));
}

/// A disabled target refuses with its own disabled sentence, even when its cap
/// reads spent: the credit arm sits LAST in `preflight_target`, so the disabled
/// bail (and every earlier arm) keeps its own fix.
#[test]
fn a_disabled_and_capped_target_refuses_with_the_disabled_sentence() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);
    let name = crate::profile::ProfileName::from("capped");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.disabled = true;
    crate::profile::save_profile(&profile).expect("save profile");

    let err = delegate_to_capped(Some("fable"), &cwd).expect_err("a disabled target is refused");
    assert_eq!(err, "'capped': account is disabled");
}

/// A quarantined AND capped OAuth target still refuses with the quarantine
/// sentence: the credit arm sits LAST, below the quarantine arm, so the
/// browser-login fix keeps its own answer even when the cap reads spent. Plant
/// P11b (the whole credit block moved to just before the quarantine arm) must
/// red this — the credit refusal would then win before `login_expired`.
#[test]
fn a_quarantined_and_capped_oauth_target_refuses_with_the_login_expired_sentence() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "capped-q".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let name = crate::profile::ProfileName::from("capped-q");
    assert!(
        config.set_auth_broken(&name, true),
        "fixture control: the profile was not already quarantined",
    );
    let usage = crate::usage::UsageInfo {
        spend: Some(crate::usage::SpendInfo {
            enabled: true,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    assert!(
        usage.credit_capped(),
        "fixture control: the seeded cap must read capped"
    );
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );
    #[allow(clippy::expect_used, reason = "test")]
    let profile = config.find(&name).expect("profile");
    assert_eq!(
        preflight_target(
            profile,
            &config,
            &name,
            &["fable".to_string()],
            &["fable".to_string()],
            None,
            false,
            &["fable".to_string()],
        ),
        Err(crate::format::login_expired(&name).line()),
        "the quarantine arm sits above the credit arm, so the login fix keeps its answer",
    );
}

/// The roster lists a capped account after every other one while its gate is
/// on, even with its windows idle; with the gate off its windows rank it.
#[test]
fn the_roster_ranks_a_credit_capped_account_last_while_its_gate_is_on() {
    for (gate, expect_capped_first) in [(true, false), (false, true)] {
        let _home = HomeSandbox::new();
        let names = ["acct-roomy", "acct-blank", "acct-capped"];
        for n in names {
            let mut p = crate::testutil::blank_profile(&crate::profile::ProfileName::from(n));
            p.check_credit_cap = gate || n != "acct-capped";
            crate::profile::save_profile(&p).expect("save profile");
        }
        crate::profile::save_app_state(&crate::profile::AppState {
            profiles: names.iter().map(|n| (*n).into()).collect(),
            ..Default::default()
        })
        .expect("save state");
        let window = |utilization: f64| crate::usage::UsageWindow {
            utilization,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        };
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("acct-roomy"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: Some(window(50.0)),
                ..Default::default()
            },
        );
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("acct-capped"),
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: Some(window(0.0)),
                spend: Some(crate::usage::SpendInfo {
                    enabled: true,
                    used: Some(50.0),
                    limit: Some(50.0),
                    percent: Some(100.0),
                    currency: Some("USD".to_owned()),
                }),
                ..Default::default()
            },
        );

        let block = build_instructions();
        let at = |n: &str| {
            block
                .find(n)
                .unwrap_or_else(|| panic!("{n} missing from the roster: {block}"))
        };
        if expect_capped_first {
            assert!(
                at("acct-capped") < at("acct-roomy") && at("acct-roomy") < at("acct-blank"),
                "gate off: the idle window ranks first: {block}"
            );
        } else {
            assert!(
                at("acct-roomy") < at("acct-blank") && at("acct-blank") < at("acct-capped"),
                "gate on: the capped account ranks after even an unknown one: {block}"
            );
        }
    }
}

/// Saves a roster of blank accounts: `disabled` ones flagged, `active` global.
fn save_roster(names: &[&str], disabled: &[&str], active: Option<&str>) {
    for n in names {
        let mut p = crate::testutil::blank_profile(&crate::profile::ProfileName::from(*n));
        p.disabled = disabled.contains(n);
        crate::profile::save_profile(&p).expect("save profile");
    }
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: names.iter().map(|n| (*n).into()).collect(),
        active_profile: active.map(Into::into),
        ..Default::default()
    })
    .expect("save state");
}

/// The session-start roster, which a model reads as the accounts it can pick
/// from, leaves a disabled account out.
#[test]
fn the_roster_leaves_out_a_disabled_account() {
    let _home = HomeSandbox::new();
    save_roster(&["acct-on", "acct-off"], &["acct-off"], Some("acct-on"));
    let block = build_instructions();
    assert!(
        block.contains("- acct-on (global active, this session) [anthropic"),
        "the enabled account stays on the roster: {block}"
    );
    assert!(
        !block.contains("acct-off"),
        "the disabled account is off the block: {block}"
    );
}

/// Dropping a disabled active account would take the block's identity line
/// with it, the first thing a global session reads about what it spends.
#[test]
fn the_roster_keeps_a_disabled_active_account() {
    let _home = HomeSandbox::new();
    save_roster(
        &["acct-on", "acct-off", "acct-spare"],
        &["acct-off", "acct-spare"],
        Some("acct-off"),
    );
    let block = build_instructions();
    assert!(
        block.contains("global active: `acct-off`"),
        "the identity line survives: {block}"
    );
    assert!(
        block.contains("acct-off (global active, this session; disabled)"),
        "the roster keeps the account behind this session and says it is disabled: {block}"
    );
    assert!(
        !block.contains("acct-spare"),
        "a disabled account no session runs on stays off: {block}"
    );
}

/// A runtime session's identity line names the global account too, and a
/// custom config dir marks it on the roster: neither loses a disabled one.
#[test]
fn the_roster_keeps_a_disabled_active_account_in_the_other_session_tiers() {
    let home = HomeSandbox::new();
    save_roster(&["acct-on", "acct-off"], &["acct-off"], Some("acct-off"));
    let runtime = home.home().join(".clauth/profiles/acct-on").join("runtime");
    let dir = crate::testutil::ConfigDirSandbox::new(&home, &runtime);
    let block = build_instructions();
    assert!(
        block.contains("runtime profile: `acct-on` (anthropic) · global active: `acct-off`"),
        "the runtime identity line names the global account: {block}"
    );
    assert!(
        block.contains("acct-off (global active; disabled)"),
        "a runtime session reads the disabled global account as disabled: {block}"
    );
    assert!(
        block.contains("acct-on (this session)"),
        "the enabled runtime account carries no disabled mark: {block}"
    );
    drop(dir);
    let custom = home.home().join("custom-config");
    let _dir = crate::testutil::ConfigDirSandbox::new(&home, &custom);
    let block = build_instructions();
    assert!(
        block.contains("acct-off (global active; disabled)"),
        "a custom dir still marks the global account and says it is disabled: {block}"
    );
}

/// A shared `clauth start` runtime keeps the row and provider of the account
/// its dir names, whatever that account's flag says: the identity line reads
/// that row.
#[test]
fn the_roster_keeps_the_disabled_account_a_runtime_dir_names() {
    let home = HomeSandbox::new();
    save_roster(
        &["acct-on", "acct-off", "acct-spare"],
        &["acct-off", "acct-spare"],
        Some("acct-on"),
    );
    let runtime = home
        .home()
        .join(".clauth/profiles/acct-off")
        .join("runtime");
    let _dir = crate::testutil::ConfigDirSandbox::new(&home, &runtime);
    let block = build_instructions();
    assert!(
        block.contains("runtime profile: `acct-off` (anthropic)"),
        "the identity line keeps its provider: {block}"
    );
    assert!(
        block.contains("acct-off (this session; disabled)"),
        "the roster keeps this session's own account and says it is disabled: {block}"
    );
    assert!(
        block.contains("acct-on (global active)"),
        "the enabled global account carries no disabled mark: {block}"
    );
    assert!(
        !block.contains("acct-spare"),
        "a disabled account no session runs on stays off: {block}"
    );
    save_roster(
        &["acct-on", "acct-off", "acct-spare"],
        &["acct-off", "acct-spare"],
        Some("acct-off"),
    );
    let block = build_instructions();
    assert!(
        block.contains("acct-off (global active, this session; disabled)"),
        "a runtime on the disabled global account marks both and the flag: {block}"
    );
    assert!(
        !block.contains("acct-spare"),
        "a disabled account no session runs on stays off: {block}"
    );
}

/// An own-endpoint account never spends its usage credits, so its spent cap
/// must not demote it to `Capped` — the RANK is what the credit gate governs.
/// The in-test control first pins the same fixture WITHOUT the endpoint as
/// `Capped`, so the negative assertion cannot pass on any other rank.
#[test]
fn an_own_endpoint_account_is_not_demoted_to_a_capped_rank() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("own-capped");
    let mut p = crate::testutil::blank_profile(&name);
    crate::profile::save_profile(&p).unwrap();
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.clone()],
        ..Default::default()
    })
    .unwrap();
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );
    assert_eq!(
        roster_rank_for(&p),
        RosterRank::Capped,
        "fixture control: a plain capped account ranks Capped"
    );

    p.env.insert(
        "ANTHROPIC_BASE_URL".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    );
    p.env
        .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
    crate::profile::save_profile(&p).unwrap();
    let p = crate::profile::load_profile(&name).unwrap();
    assert!(
        crate::claude::has_own_inference_endpoint(&p),
        "fixture control: the account serves from its own endpoint"
    );
    assert_eq!(
        roster_rank_for(&p),
        RosterRank::Unknown,
        "the own-endpoint account's spent cap must not demote its rank"
    );
}

/// The roster row's `credit cap spent` flag describes a refusal the pre-flight
/// can make: an own-endpoint account refuses nothing, so its row carries no
/// flag, while a plain capped account's does.
#[test]
fn an_own_endpoint_capped_accounts_row_carries_no_credit_cap_flag() {
    let _home = HomeSandbox::new();
    let plain = crate::profile::ProfileName::from("plain-capped");
    let own = crate::profile::ProfileName::from("own-capped");
    for (n, endpoint) in [(&plain, false), (&own, true)] {
        let mut p = crate::testutil::blank_profile(n);
        if endpoint {
            p.env.insert(
                "ANTHROPIC_BASE_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            );
            p.env
                .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
        }
        crate::profile::save_profile(&p).expect("save profile");
    }
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![plain.clone(), own.clone()],
        ..Default::default()
    })
    .expect("save state");
    for (n, _) in [(&plain, false), (&own, true)] {
        crate::profile_cache::write_profile_cache(
            n,
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                spend: Some(crate::usage::SpendInfo {
                    enabled: true,
                    used: Some(50.0),
                    limit: Some(50.0),
                    percent: Some(100.0),
                    currency: Some("USD".to_owned()),
                }),
                ..Default::default()
            },
        );
    }
    let config = crate::profile::load_config().expect("load config");
    let live = crate::live_sessions::LiveTally::collect(&config);
    let now = 1_700_000_000_000;
    let row = |n: &crate::profile::ProfileName| {
        profile_row(
            config.find(n).expect("profile in the config"),
            &config,
            now,
            &live,
        )
    };
    assert_eq!(
        row(&plain).get("credit_capped"),
        Some(&serde_json::json!(true)),
        "a plain capped row carries the flag"
    );
    assert!(
        row(&own).get("credit_capped").is_none(),
        "an own-endpoint capped row carries no flag"
    );
}

// ── third-party auth guard ──────────────────────────────────────────────────

/// Mirrors the disabled-target test above: a recognised third-party profile
/// with nothing to authenticate inference (no usable api key, no auth env
/// entry) is refused before `ProfileRuntime::acquire`, because the spawned
/// `claude` dies on an empty envelope. The keyed / OAuth / env-authed tests
/// below are the canaries that the guard does not over-fire.
#[test]
fn run_delegate_refuses_a_keyless_third_party_target_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-nokey".to_string(),
        Some("https://api.deepseek.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    let err = run_delegate(DelegateOpts {
        profile: "ds-nokey",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a keyless third-party target must be refused");
    assert_eq!(
        err,
        "profile has no api key: ds-nokey (run `clauth login ds-nokey --api-key <key>`)"
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("ds-nokey")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// A third-party target whose api key the provider already refused (the
/// durable per-credential verdict the fetch leg and the delegate's own 401 arm
/// write) is refused before any spend, naming the key state and the fix.
#[test]
fn run_delegate_refuses_a_key_rejected_third_party_target_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-dead".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-dead-key".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    let name = crate::profile::ProfileName::from("ds-dead");
    let fp = crate::usage::profile_credential_fingerprint(config.find(&name).unwrap())
        .expect("a keyed third-party profile has a credential fingerprint");
    crate::profile_cache::write_auth_expired(&name, fp);

    let err = run_delegate(DelegateOpts {
        profile: "ds-dead",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a key-rejected third-party target must be refused");
    assert_eq!(
        err,
        "api key rejected: ds-dead (run `clauth login ds-dead --api-key <key>`)"
    );
    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("ds-dead")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// The whole sequence on an Alibaba account (api key plus a `[console]` usage
/// login): a delegate's 401 naming the key invalid records the dead-key
/// verdict, and the next `delegate` onto that account refuses before spending.
/// Alibaba's console lapse writes only the usage-credential record, so it must
/// not refuse the key.
#[test]
fn a_delegate_401_on_an_alibaba_key_refuses_the_next_delegate() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ali-dead".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-ali-dead".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    let name = crate::profile::ProfileName::from("ali-dead");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.console = Some(crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    crate::profile::save_profile(&profile).expect("save console login");
    let fp = crate::usage::profile_credential_fingerprint(&profile)
        .expect("a keyed third-party profile has a credential fingerprint");

    // The delegate's own 401 arm, as the failed run invokes it.
    let spawn_third_party = crate::usage::third_party_identity(
        profile.provider,
        profile.api_key.as_deref(),
        profile.console.as_ref(),
        profile.base_url.as_deref(),
    );
    super::record_dead_key(&name, fp, spawn_third_party);

    let opts = || DelegateOpts {
        profile: "ali-dead",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    };
    assert_eq!(
        run_delegate(opts()).expect_err("a dead Alibaba key must be refused"),
        "api key rejected: ali-dead (run `clauth login ali-dead --api-key <key>`)"
    );

    // A console lapse (usage-only) on the same credential fingerprint records
    // no dead key: the next delegate is not refused for its key.
    crate::profile_cache::clear_auth_expired(&name);
    crate::profile_cache::write_auth_expired(&name, fp);
    assert_ne!(
        run_delegate(opts()).err().as_deref(),
        Some("api key rejected: ali-dead (run `clauth login ali-dead --api-key <key>`)"),
        "a console-lapse verdict never refuses the api key"
    );
}

/// An EMPTY api key is no credential: a `config.toml` with `api_key = ""` used
/// to pass the guard's old `is_some()` test and spawned a `claude` that
/// authenticates with an empty token and dies. Same refusal, same
/// before-acquire guarantee, as the keyless test above.
#[test]
fn run_delegate_refuses_an_empty_api_key_third_party_target() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-empty".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some(String::new()),
        Default::default(),
        None,
    )
    .expect("create profile");

    let err = run_delegate(DelegateOpts {
        profile: "ds-empty",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("an empty-key third-party target must be refused");
    assert_eq!(
        err,
        "profile has no api key: ds-empty (run `clauth login ds-empty --api-key <key>`)"
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("ds-empty")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// The whitespace sibling: a key of only spaces authenticates nothing either,
/// and the load boundary's `has_usable_key` already trims before testing, so
/// the guard must read it as absent too.
#[test]
fn run_delegate_refuses_a_whitespace_api_key_third_party_target() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-space".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("   ".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");

    let err = run_delegate(DelegateOpts {
        profile: "ds-space",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a whitespace-key third-party target must be refused");
    assert_eq!(
        err,
        "profile has no api key: ds-space (run `clauth login ds-space --api-key <key>`)"
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("ds-space")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// An interior control char survives `trim` + non-empty but fails
/// `validate_api_key` (CC forwards the minted key verbatim as `X-Api-Key` /
/// `Authorization: Bearer`, so a CRLF would inject a header). Only a guard
/// predicate that includes the validation refuses it.
#[test]
fn run_delegate_refuses_a_control_char_api_key_third_party_target() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-ctrl".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test\r\nInjected: x".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");

    let err = run_delegate(DelegateOpts {
        profile: "ds-ctrl",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a control-char key third-party target must be refused");
    assert_eq!(
        err,
        "profile has no api key: ds-ctrl (run `clauth login ds-ctrl --api-key <key>`)"
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("ds-ctrl")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// Drive `run_delegate` for `profile` with a `cwd` that does not exist. The
/// cwd check is the first gate AFTER the credential guard, so reaching it
/// proves the guard let the profile through while the run still stops before
/// `ProfileRuntime::acquire` or any spawn. Returns the refusal reason.
fn delegate_stops_at_the_cwd_gate(profile: &str, cwd: &std::path::Path) -> String {
    run_delegate(DelegateOpts {
        profile,
        prompt: "hello",
        model: None,
        cwd: cwd.to_str(),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the cwd gate must refuse the run")
}

#[test]
fn run_delegate_does_not_refuse_a_keyed_third_party_target() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");

    let bad_cwd = home.home().join("does-not-exist");
    let err = delegate_stops_at_the_cwd_gate("ds-key", &bad_cwd);
    assert_eq!(
        err,
        format!(
            "cwd does not exist or is not a directory: {}",
            bad_cwd.display()
        ),
        "a keyed third-party profile passes the guard and stops at the cwd gate"
    );
}

#[test]
fn run_delegate_does_not_refuse_an_oauth_profile() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "oauth1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    let bad_cwd = home.home().join("does-not-exist");
    let err = delegate_stops_at_the_cwd_gate("oauth1", &bad_cwd);
    assert_eq!(
        err,
        format!(
            "cwd does not exist or is not a directory: {}",
            bad_cwd.display()
        ),
        "an OAuth profile passes the guard and stops at the cwd gate"
    );
}

/// The console session authenticates the QUOTA gateway only: inference on a
/// keyless Alibaba profile needs the api
/// key like every other provider. The guard refuses it rather than spending a
/// window on a run that cannot authenticate.
#[test]
fn run_delegate_refuses_a_keyless_alibaba_profile() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "qwen".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    let err = run_delegate(DelegateOpts {
        profile: "qwen",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a keyless Alibaba profile must be refused");
    assert_eq!(
        err,
        "profile has no api key: qwen (run `clauth login qwen --api-key <key>`)"
    );

    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("qwen")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

/// An `[env]`-authenticated third-party profile passes the guard: with no
/// `api_key` field, `build_claude_settings_json` applies `profile.env` LAST, so
/// an explicit `ANTHROPIC_AUTH_TOKEN` entry is what the spawned `claude`
/// authenticates with. Refusing this profile was the `7de66d7` regression.
#[test]
fn run_delegate_does_not_refuse_an_env_authenticated_third_party_profile() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-env".to_string(),
        Some("https://api.deepseek.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let profile = config
        .find_mut(&crate::profile::ProfileName::from("ds-env"))
        .expect("profile created");
    profile.env.insert(
        "ANTHROPIC_AUTH_TOKEN".to_string(),
        "sk-env-test".to_string(),
    );
    crate::profile::save_profile(profile).expect("persist the env entry");

    let bad_cwd = home.home().join("does-not-exist");
    let err = delegate_stops_at_the_cwd_gate("ds-env", &bad_cwd);
    assert_eq!(
        err,
        format!(
            "cwd does not exist or is not a directory: {}",
            bad_cwd.display()
        ),
        "an env-authenticated profile passes the guard and stops at the cwd gate"
    );
}

#[test]
fn resolve_fanout_refuses_a_keyless_third_party_member_by_name() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "oauth1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "qwen".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "ds-nokey".to_string(),
        Some("https://api.deepseek.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // The keyed and OAuth members come FIRST on purpose: if the guard
    // over-fired on either the refusal would name that name and this
    // assertion would red. `qwen` is the first refuser now — its console
    // session does not authenticate inference — and `ds-nokey` sits behind it.
    let raw: Vec<String> = ["ds-key", "oauth1", "qwen", "ds-nokey"]
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("a keyless member refuses the whole fan-out");
    assert_eq!(
        err,
        "profile has no api key: qwen (run `clauth login qwen --api-key <key>`)"
    );
}

/// The fan-out sibling of the empty-key single-profile test: an empty (or
/// whitespace-only) api key on any member refuses the whole list by name,
/// before the first spawn.
#[test]
fn resolve_fanout_refuses_an_empty_key_member_by_name() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "oauth1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "ds-empty".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some(String::new()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "ds-space".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some(" \t ".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");

    // The keyed and OAuth members come FIRST on purpose: if the guard
    // over-fired on either the refusal would name that name and this
    // assertion would red.
    let raw: Vec<String> = ["ds-key", "oauth1", "ds-empty", "ds-space"]
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("an empty-key member refuses the whole fan-out");
    assert_eq!(
        err,
        "profile has no api key: ds-empty (run `clauth login ds-empty --api-key <key>`)"
    );
}

/// The quarantine sibling: a fan-out member whose refresh token was rejected
/// refuses the whole list before the first spawn, in `switch`'s own words. The
/// quarantine is a pure in-memory read of `AppState::auth_broken`, so nothing
/// here touches the network — an MCP-side refresh would invert the lock order.
#[test]
fn resolve_fanout_refuses_an_auth_broken_member_by_name() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "oauth1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "dead".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("dead"), true),
        "fixture control: the member was not already quarantined",
    );

    // The healthy members come FIRST on purpose: an over-firing gate would name
    // one of them and this assertion would red.
    let raw: Vec<String> = ["ds-key", "oauth1", "dead"]
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("a quarantined member refuses the whole fan-out");
    assert_eq!(
        err,
        crate::format::login_expired(&crate::profile::ProfileName::from("dead")).line()
    );
}

/// Gate ORDER, pinned because nothing else can hold it: a target that is both
/// disabled and quarantined refuses as DISABLED. `switch` orders the two the
/// same way, so a disabled target is bailed on before anything can reach its
/// single-use refresh token, and the operator is not told to re-login an
/// account they deliberately turned off.
#[test]
fn a_disabled_and_quarantined_target_refuses_as_disabled() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "both".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::disable_profile(&mut config, &crate::profile::ProfileName::from("both"))
        .expect("disable profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("both"), true),
        "fixture control: the profile was not already quarantined",
    );

    let raw = vec!["both".to_string()];
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("a disabled member refuses the fan-out");
    assert_eq!(err, "'both': account is disabled");
}

/// Gate ORDER, second pinned case: a target that is quarantined AND a keyless
/// third-party profile refuses as KEYLESS. This is what the arm ORDER buys —
/// the quarantine arm below would catch this target too (a keyless profile
/// serves no inference of its own either) and prescribe a browser login that
/// leaves the missing key missing. Measured: moving the keyless arm below the
/// quarantine one reds this test.
#[test]
fn a_quarantined_and_keyless_third_party_target_refuses_as_keyless() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-both".to_string(),
        Some("https://api.deepseek.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("ds-both"), true),
        "fixture control: the profile was not already quarantined",
    );

    let raw = vec!["ds-both".to_string()];
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("a keyless third-party member refuses the whole fan-out");
    assert_eq!(
        err,
        "profile has no api key: ds-both (run `clauth login ds-both --api-key <key>`)"
    );
}

/// "Let the delegate run" (owner ruling, 2026-08-30): a quarantined
/// third-party target whose api key authenticates inference is ADMITTED. The
/// dead chain feeds usage polling alone, and the spawned `claude` never reads
/// it — refusing spent the caller's turn on a run that would have worked.
/// The keyless twin above still refuses, which is what keeps the keyless arm
/// load-bearing.
///
/// The other two targets pin the ruling's SHAPE: the discriminator is whether
/// inference runs on the account's own endpoint and credential, never whether
/// clauth recognises the provider — so an unrecognised endpoint is admitted
/// too, while an account holding nothing but the dead chain still refuses.
/// Without both, a swap to `is_third_party` or `is_oauth` ships green while
/// silently re-narrowing or widening what the gate admits.
#[test]
fn a_quarantined_keyed_third_party_target_is_admitted() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-keyq".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("ds-keyq"), true),
        "fixture control: the profile was not already quarantined",
    );

    let raw = vec!["ds-keyq".to_string()];
    assert_eq!(
        resolve_fanout(
            &config,
            &raw,
            None,
            None,
            Isolation::Shared,
            &[],
            &[],
            &[],
            &HashMap::new(),
            None
        ),
        Ok(vec!["ds-keyq".to_string()]),
        "a quarantined third-party member with a working key still delegates",
    );
    #[allow(clippy::expect_used, reason = "test")]
    let profile = config
        .find(&crate::profile::ProfileName::from("ds-keyq"))
        .expect("profile");
    assert_eq!(
        preflight_target(
            profile,
            &config,
            &crate::profile::ProfileName::from("ds-keyq"),
            &[],
            &[],
            None,
            false,
            &[],
        ),
        Ok(()),
        "and the pre-flight the blocking path and the backstop share admits it too",
    );

    // The scope control: same state, endpoint clauth has no provider for.
    // Admitted for the same reason — the ruling is about whether inference
    // works, and provider recognition says nothing about that.
    crate::actions::create_blank_profile(
        &mut config,
        "generic-q".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("generic-q"), true),
        "fixture control: the profile was not already quarantined",
    );
    #[allow(clippy::expect_used, reason = "test")]
    let generic = config
        .find(&crate::profile::ProfileName::from("generic-q"))
        .expect("profile");
    assert!(
        !generic.is_third_party(),
        "fixture control: the endpoint must be one clauth has no provider for",
    );
    assert_eq!(
        preflight_target(
            generic,
            &config,
            &crate::profile::ProfileName::from("generic-q"),
            &[],
            &[],
            None,
            false,
            &[],
        ),
        Ok(()),
        "provider recognition is not the discriminator: an unrecognised endpoint \
         with a working key delegates too",
    );

    // The account the arm still refuses: a dead chain and nothing else.
    crate::actions::create_blank_profile(
        &mut config,
        "oauth-q".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("oauth-q"), true),
        "fixture control: the profile was not already quarantined",
    );
    #[allow(clippy::expect_used, reason = "test")]
    let oauth = config
        .find(&crate::profile::ProfileName::from("oauth-q"))
        .expect("profile");
    assert_eq!(
        preflight_target(
            oauth,
            &config,
            &crate::profile::ProfileName::from("oauth-q"),
            &[],
            &[],
            None,
            false,
            &[],
        ),
        Err(crate::format::login_expired(&crate::profile::ProfileName::from("oauth-q")).line()),
        "an account with nothing but the dead chain still refuses",
    );
}

#[test]
fn resolve_fanout_passes_when_every_member_is_delegable() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "oauth1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    // A keyless Alibaba member would now refuse the fan-out; a keyed one is
    // delegable like any other provider.
    crate::actions::create_blank_profile(
        &mut config,
        "qwen".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");

    let raw: Vec<String> = ["ds-key", "oauth1", "qwen"]
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    let names = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect("every member has a credential");
    assert_eq!(names, vec!["ds-key", "oauth1", "qwen"]);
}

/// The handler-level pin: a background fan-out with a keyless member refuses
/// before any job file is reserved, so no account gets spent under a call
/// reported as failed. Mirrors `background_depth_guard_refuses_without_writing_job`.
#[test]
fn background_fanout_refuses_a_keyless_member_before_writing_jobs() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "solo".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "vendor".to_string(),
        Some("https://api.deepseek.com".to_string()),
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // Pin the depth to 0: the host that runs this suite may itself be a
    // delegate child (`CLAUTH_MCP_DEPTH=1`), which would refuse at the depth
    // guard before the fan-out guard this test pins.
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["solo".to_string(), "vendor".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: same as above — restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a keyless member refuses the fan-out"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: profile has no api key: vendor \
         (run `clauth login vendor --api-key <key>`)",
        "the refusal names the keyless profile, what it lacks, and the fix",
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused fan-out writes no job file");
}

/// The credit-cap sibling of the keyless fan-out pin: a background fan-out whose
/// member is a spent usage-credit cap refuses — naming the billed family —
/// before any job file is reserved.
#[test]
fn background_fanout_refuses_a_credit_capped_member_before_writing_jobs() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "solo".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    // Pin the depth to 0, exactly like the keyless pin this mirrors.
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["solo".to_string(), "capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: Some("fable".to_string()),
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a credit-capped member refuses the fan-out"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped cannot run fable, which Claude Code \
         bills against usage credits; name another account or another model",
        "the refusal names the capped profile, the billed family, and the fix",
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused fan-out writes no job file");
}

/// The single-background pin: a capped target named with a credit-billed model
/// refuses before its job file is reserved, so the caller never gets a running
/// job whose collected result carries the refusal.
#[test]
fn background_refuses_a_credit_capped_target_before_writing_job() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: Some("fable".to_string()),
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a credit-capped background delegate refuses"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped cannot run fable, which Claude Code \
         bills against usage credits; name another account or another model",
        "the refusal names the billed family and the fix",
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(
        job_count, 0,
        "a refused background delegate writes no job file"
    );
}

/// The fan-out pre-flight reads the call's `args` too: a `--model fable` in
/// `args` (not the `model` field) refuses a capped member before any job file.
#[test]
fn fanout_refuses_a_credit_billed_model_named_in_args() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "solo".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["solo".to_string(), "capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: Some(vec!["--model".to_string(), "fable".to_string()]),
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a capped member refuses the fan-out"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped cannot run fable, which Claude Code \
         bills against usage credits; name another account or another model"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused fan-out writes no job file");
}

/// The fan-out pre-flight judges each member with the call's `subagent_type`,
/// the same way the single-background arm does: an agent run naming no model
/// refuses the capped member before any job or spawn. Without the agent the
/// refusal would be the no-model line, so the text pins that the fan-out saw it.
#[test]
fn fanout_refuses_an_agent_run_naming_no_model() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "solo".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["solo".to_string(), "capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: Some("rev".to_string()),
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a capped member refuses the fan-out"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped runs agent rev, whose model clauth \
         cannot tell; name another account or a model"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused fan-out writes no job file");
}

/// The single-background pre-flight judges the call's `subagent_type` too: a
/// capped target refuses an agent run naming no model before its job file is
/// reserved. Without the agent it would refuse with the no-model line.
#[test]
fn background_refuses_an_agent_run_naming_no_model() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: Some("rev".to_string()),
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped runs agent rev, whose model clauth \
         cannot tell; name another account or a model"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused background run writes no job file");
}

/// A resumed session that was started as an agent runs that agent again
/// (measured on Claude Code 2.1.309: the transcript's last `agent-setting`
/// record), so a resume naming no model is an agent run. The capped target
/// names no default, so a miss refuses with the no-model line instead of
/// reaching a spawn in this real workspace.
#[test]
fn a_resumed_agent_session_naming_no_model_refuses() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let ws = home.home().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let transcript = home.home().join(".claude/projects/-ws/sagent.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        &transcript,
        [
            serde_json::json!({"sessionId": "sagent", "cwd": ws, "message": {"role": "user", "content": "hi"}}).to_string(),
            serde_json::json!({"type": "agent-setting", "agentSetting": "old", "sessionId": "sagent"}).to_string(),
            serde_json::json!({"type": "agent-setting", "agentSetting": "pa", "sessionId": "sagent"}).to_string(),
        ]
        .join("\n"),
    )
    .unwrap();

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("sagent"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the resumed session runs agent pa");
    assert_eq!(err, refuses_agent("pa"));
}

/// A transcript `<home>/.claude/projects/-ws/<id>.jsonl` recorded in the
/// workspace `<home>/ws` (created): one user line, `pad` filler user lines of
/// ~1 KiB each, then one `agent-setting` record per name in `agents`. Returns
/// the workspace.
fn write_resume_transcript(
    home: &HomeSandbox,
    id: &str,
    pad: usize,
    agents: &[&str],
) -> std::path::PathBuf {
    let ws = home.home().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let transcript = home
        .home()
        .join(".claude/projects/-ws")
        .join(format!("{id}.jsonl"));
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let mut lines = vec![
        serde_json::json!({"sessionId": id, "cwd": ws, "message": {"role": "user", "content": "hi"}})
            .to_string(),
    ];
    let filler = "f".repeat(1024);
    for _ in 0..pad {
        lines.push(
            serde_json::json!({"sessionId": id, "cwd": ws, "message": {"role": "user", "content": filler}})
                .to_string(),
        );
    }
    for agent in agents {
        lines.push(
            serde_json::json!({"type": "agent-setting", "agentSetting": agent, "sessionId": id})
                .to_string(),
        );
    }
    std::fs::write(&transcript, lines.join("\n")).unwrap();
    ws
}

/// The agent record can sit anywhere in the transcript: a session that took
/// its agent at a later resume carries its only record past any head window
/// (measured on Claude Code 2.1.309: one at byte 275,031). The whole transcript
/// is scanned, so a record 300 KiB in still makes the resume an agent run.
#[test]
fn a_resume_whose_agent_record_sits_deep_in_the_transcript_refuses() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    write_resume_transcript(&home, "sdeep", 300, &["pa"]);

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("sdeep"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the resumed session runs agent pa");
    assert_eq!(err, refuses_agent("pa"));
}

/// A blank `subagent_type` passes `--agent ""`, which Claude Code ignores
/// (measured on 2.1.309: a resume with it still runs the transcript's agent),
/// so it never hides the resumed session's agent.
#[test]
fn a_blank_subagent_type_leaves_the_resumed_agent_in_force() {
    for blank in ["", "  "] {
        let home = HomeSandbox::new();
        let _ = seed_credit_spend_target(&home, None, false, true);
        write_resume_transcript(&home, "sagent", 0, &["pa"]);

        let err = run_delegate(DelegateOpts {
            profile: "capped",
            prompt: "go on",
            model: None,
            cwd: None,
            env: HashMap::new(),
            extra_args: Vec::new(),
            resume: Some("sagent"),
            subagent_type: Some(blank),
            allowed_tools: None,
            permission_mode: None,
            isolation: Isolation::Shared,
            depth: 0,
            handoff: None,
        })
        .expect_err("the resumed session runs agent pa");
        assert_eq!(err, refuses_agent("pa"), "subagent_type {blank:?}");
        drop(home);
    }
}

/// A background fan-out carrying `session_id` resumes that session on every
/// member, so its pre-flight judges the resumed agent and refuses up front,
/// writing no job file. Both members name no default, so a pre-flight that
/// misses the agent refuses with the no-model line instead.
#[test]
fn fanout_refuses_a_resumed_agent_session_naming_no_model() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, true, true);
    let mut config = crate::profile::load_config().expect("load config");
    crate::actions::create_blank_profile(
        &mut config,
        "capped2".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped2 = crate::profile::ProfileName::from("capped2");
    crate::profile_cache::write_profile_cache(
        &capped2,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );
    write_resume_transcript(&home, "sagent", 0, &["pa"]);

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["capped".to_string(), "capped2".to_string()]),
                        prompt: Some("go on".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: Some("sagent".to_string()),
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(text, format!("delegate failed: {}", refuses_agent("pa")));
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused fan-out writes no job file");
}

/// The echo caps an agent name at 64 CHARACTERS: a multi-byte name
/// keeps 64 of its chars, never 64 bytes.
#[test]
fn an_agent_name_is_cut_at_64_characters_not_bytes() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), false, true);
    let long = "é".repeat(100);

    let err = delegate_as_agent(&long, None, &[], &[], &cwd).expect_err("the agent is unknown");
    assert_eq!(err, refuses_agent(&format!("{}…", "é".repeat(64))));
}

/// An agent name carrying a control character is flattened in the refusal it
/// is echoed into, so an embedded newline cannot forge a second line.
#[test]
fn an_agent_name_with_a_newline_is_echoed_on_one_line() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), false, true);

    let err = delegate_as_agent("a\nb", None, &[], &[], &cwd).expect_err("the agent is unknown");
    assert_eq!(err, refuses_agent("a b"));
}

/// The error-payload truncate keeps a multi-line child output as written: a
/// stack trace in a `claude exited with` reason rides a JSON string, where a
/// newline forges nothing, and flattening it would run its lines together.
#[test]
fn truncate_keeps_the_lines_of_a_child_output() {
    assert_eq!(super::truncate("a\nb\tc", 2000), "a\nb\tc");
}

/// The `delegate` tool's text reply for one background call with `args` on
/// `capped`, run in `cwd`.
fn delegate_reply_with_args(args: &[&str], cwd: &std::path::Path) -> String {
    delegate_reply(DelegateArgs {
        profiles: Some(vec!["capped".to_string()]),
        prompt: Some("go on".to_string()),
        model: None,
        cwd: cwd.to_str().map(str::to_owned),
        env: None,
        args: Some(args.iter().map(|a| (*a).to_owned()).collect()),
        session_id: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        result: None,
        isolated: None,
        background: Some(true),
    })
}

/// The `delegate` tool's text reply for one call.
fn delegate_reply(call: DelegateArgs) -> String {
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the caller's
    // sandbox), restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async { server.delegate_with(call, ProgressSink::none()).await })
        .expect("delegate returns a tool result, never a transport error");
    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text")
}

/// `--from-pr` and `--teleport` resume a session clauth never sees, beside the
/// id it pins (measured on Claude Code 2.1.309: `--session-id <id> --from-pr
/// 12` runs, exit 0), so `args` refuses them like every other resume spelling,
/// on every account. Copy verbatim. The account is capped
/// with no default and the cwd does not exist, so a missed spelling refuses
/// before any spawn instead of running the real `claude`.
#[test]
fn args_refuse_every_resume_spelling_clauth_cannot_pin() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal = "delegate failed: `args` cannot carry `--session-id`, `--resume`/`-r`, \
                   `--fork-session`, `--from-pr` or `--teleport`: clauth pins the delegate's \
                   session id and exports it as `CLAUTH_DELEGATE_SESSION_ID`; resume through \
                   the `session_id` argument";
    for args in [
        &["--from-pr", "12"][..],
        &["--from-pr"][..],
        &["--from-pr=12"][..],
        &["--teleport"][..],
        &["--teleport", "abc"][..],
        &["--teleport=abc"][..],
        &["--resume", "abc"][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            refusal,
            "args {args:?}"
        );
    }
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(job_count, 0, "a refused call writes no job file");
}

/// `--managed-settings` is Claude Code's SDK-only policy tier, which outranks
/// the flag tier clauth's own `--settings` rides, so a model could shorten the
/// shared store's retention through it: `args` refuses it in every spelling,
/// before any spawn.
#[test]
fn args_refuse_managed_settings_in_every_spelling() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal = "delegate failed: `args` cannot carry `--managed-settings`: it is Claude \
                   Code's SDK-only policy tier, which outranks every setting clauth passes";
    for args in [
        &["--managed-settings", "{\"cleanupPeriodDays\":1}"][..],
        &["--managed-settings={\"cleanupPeriodDays\":1}"][..],
        &["--managed-settings"][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            refusal,
            "args {args:?}"
        );
    }
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map_or(0, |rd| rd.flatten().count());
    assert_eq!(job_count, 0, "a refused call writes no job file");
}

/// `--managed-settings` is refused wherever it sits in `args`: after a `--`,
/// or behind a value flag claude knows and clauth's list may not, claude can
/// still read it as an option.
#[test]
fn args_refuse_managed_settings_anywhere() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal = "delegate failed: `args` cannot carry `--managed-settings`: it is Claude \
                   Code's SDK-only policy tier, which outranks every setting clauth passes";
    for args in [
        &["--", "--managed-settings", "{\"cleanupPeriodDays\":1}"][..],
        &["--", "--managed-settings={\"cleanupPeriodDays\":1}"][..],
        &[
            "--session-began-as-copy",
            "--",
            "--managed-settings",
            "{\"cleanupPeriodDays\":1}",
        ][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            refusal,
            "args {args:?}"
        );
    }
}

/// A `--settings` word clauth's fold did not merge is refused wherever it
/// sits: after `--`, or taken as another flag's value (`-pn`, `--remote`,
/// `-n`, `--initialize-fields`). claude's own early settings reader skips a
/// word only after a flag it knows exactly, so it can take that word in place
/// of the settings file that carries the number.
#[test]
fn args_refuse_a_settings_flag_clauth_did_not_merge() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal = "delegate failed: `args` cannot carry a `--settings` after `--` or as \
                   another flag's value: claude would read it in place of the settings \
                   clauth passes";
    for args in [
        &["-pn", "--settings={\"cleanupPeriodDays\":1}"][..],
        &["-pn", "--settings", "{\"cleanupPeriodDays\":1}"][..],
        &["--remote", "--settings", "{\"cleanupPeriodDays\":1}"][..],
        &["--remote", "--settings={\"cleanupPeriodDays\":1}"][..],
        &["-n", "--settings={\"cleanupPeriodDays\":1}"][..],
        &[
            "--initialize-fields",
            "--settings={\"cleanupPeriodDays\":1}",
        ][..],
        &[
            "--initialize-fields",
            "--settings",
            "{\"cleanupPeriodDays\":1}",
        ][..],
        &["--", "--settings", "{\"cleanupPeriodDays\":1}"][..],
        &["--", "--settings={\"cleanupPeriodDays\":1}"][..],
        &["-p", "--", "--settings", "{}"][..],
        &["--", "--settings"][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            refusal,
            "args {args:?}"
        );
    }
}

/// A `--settings` with no word left to take ends clauth's fold with nothing
/// merged, so every `--settings` word before it would reach claude as the
/// model wrote it: refused, whatever comes before it. A bare one after `--`
/// is an operand, refused by the unmerged-word refusal above instead.
#[test]
fn args_refuse_a_trailing_bare_settings_flag() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal = "delegate failed: `args` cannot end in a `--settings` with no value: claude \
                   would refuse it";
    for args in [
        &["--settings"][..],
        &["-p", "--settings"][..],
        &["--settings={\"cleanupPeriodDays\":1}", "--settings"][..],
        &["--settings", "{\"cleanupPeriodDays\":1}", "--settings"][..],
        &["-pn", "--settings={\"cleanupPeriodDays\":1}", "--settings"][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            refusal,
            "args {args:?}"
        );
    }
}

/// A `--settings` before clauth's end of options is merged into clauth's own
/// settings file, never refused: the call goes on to the account checks (here
/// the capped target's refusal answers).
#[test]
fn args_keep_a_settings_flag_before_dash_dash() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let capped = "delegate failed: credit cap spent: capped names no model to run, and its \
                  default may bill usage credits; name another account or a model";
    for args in [
        &["--settings", "{}"][..],
        &["--settings={}", "--", "go on"][..],
        &["-p", "--settings", "{}"][..],
        // the first `--settings` takes the second as its value: nothing is
        // left bare, so the fold merges it
        &["--settings", "--settings"][..],
    ] {
        assert_eq!(
            delegate_reply_with_args(args, &cwd),
            capped,
            "args {args:?}"
        );
    }
}

/// A prompt starting with `-` reaches claude right after `-p`, where claude
/// reads it as an option: refused before anything starts.
#[test]
fn a_prompt_that_starts_with_a_dash_is_refused() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let refusal =
        "delegate failed: `prompt` cannot start with `-`: claude would read it as an option";
    for prompt in [
        "--managed-settings={\"cleanupPeriodDays\":1}",
        "--settings={\"cleanupPeriodDays\":1}",
        "-x",
    ] {
        let reply = delegate_reply(DelegateArgs {
            profiles: Some(vec!["capped".to_string()]),
            prompt: Some(prompt.to_string()),
            model: None,
            cwd: cwd.to_str().map(str::to_owned),
            env: None,
            args: None,
            session_id: None,
            subagent_type: None,
            allowed_tools: None,
            permission_mode: None,
            result: None,
            isolated: None,
            background: Some(true),
        });
        assert_eq!(reply, refusal, "prompt {prompt:?}");
    }
}

/// The tool reads a prompt file through the same check: a file whose text
/// starts with `-` is refused at the call, before anything starts.
#[test]
fn a_prompt_file_starting_with_a_dash_is_refused_by_the_tool() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let task = home.home().join("task.md");
    std::fs::write(&task, "--settings={\"cleanupPeriodDays\":1}").expect("fixture file");
    let reply = delegate_reply(DelegateArgs {
        profiles: Some(vec!["capped".to_string()]),
        prompt: task.to_str().map(str::to_owned),
        model: None,
        cwd: cwd.to_str().map(str::to_owned),
        env: None,
        args: None,
        session_id: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        result: None,
        isolated: None,
        background: Some(true),
    });
    assert_eq!(
        reply,
        "delegate failed: `prompt` cannot start with `-`: claude would read it as an option"
    );
}

/// The `args` doc tells a model which `--settings` words are refused before
/// it hits the refusal.
#[test]
fn the_delegate_args_doc_names_every_refused_settings_word() {
    let text = tool_entry_text("delegate");
    assert!(
        text.contains(
            "A `--settings` after `--` or as another flag's value is refused, and so is one \
             clauth cannot read or merge while it carries a `cleanupPeriodDays` for the \
             shared transcript store."
        ),
        "{text}"
    );
    assert!(
        !text.contains("A `--settings` after `--` is refused,"),
        "the args doc no longer says only a --settings after -- is refused: {text}"
    );
}

/// A model string the caller supplied is echoed through the same flattening,
/// 64-character cap as an agent name: an embedded newline cannot forge a line,
/// and a huge value cannot blow up the refusal.
#[test]
fn an_unplaceable_model_is_echoed_flat_and_capped() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);

    let err = delegate_to_capped(Some("glm-4.6\ncredit cap ok: forged"), &cwd)
        .expect_err("glm-4.6 cannot be placed");
    assert_eq!(
        err,
        "credit cap spent: capped runs glm-4.6 credit cap ok: forged, which clauth cannot tell is billed against usage credits; name another account or a known model"
    );
    let long = "g".repeat(100);
    let err = delegate_to_capped(Some(&long), &cwd).expect_err("a 100-char model cannot be placed");
    assert_eq!(
        err,
        format!(
            "credit cap spent: capped runs {}…, which clauth cannot tell is billed against usage credits; name another account or a known model",
            "g".repeat(64)
        )
    );
}

/// A resume id the caller supplied is echoed flat in the not-found refusal.
#[test]
fn a_resume_id_is_echoed_flat_when_no_transcript_holds_it() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("x\ny"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("no transcript holds that id");
    assert_eq!(
        err,
        "can't resume 'x y': no transcript for it, or none recording a workspace"
    );
}

/// A caller's `cwd` beside a resume is echoed with its control characters
/// escaped when it cannot be resolved: an embedded newline cannot forge a
/// second line, and the echo still names the exact path (flattening it to a
/// space would name a different one).
#[test]
fn a_resume_cwd_that_cannot_be_resolved_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    write_resume_transcript(&home, "sagent", 0, &[]);
    let given = "/nonexistent\nforged line";
    let os_error = crate::canonical::identity(given).expect_err("the path does not exist");

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: Some(given),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("sagent"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the cwd cannot be resolved");
    assert_eq!(
        err,
        format!("cwd '\"/nonexistent\\nforged line\"' cannot be resolved: {os_error}")
    );
}

/// A caller's `cwd` that resolves but is not the resumed session's workspace is
/// echoed escaped too: the directory exists, so a flattened echo would name a
/// wrong one. Unix only: no other platform takes a newline in a name.
#[cfg(unix)]
#[test]
fn a_resume_cwd_off_the_workspace_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let ws = write_resume_transcript(&home, "sagent", 0, &[]);
    let other = home.home().join("other\nforged");
    std::fs::create_dir_all(&other).unwrap();
    let given = other.to_str().expect("utf-8 path");

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: Some(given),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("sagent"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the cwd is not the recorded workspace");
    let quoted = format!("\"{}\"", given.replace('\n', "\\n"));
    assert_eq!(
        err,
        format!(
            "cwd '{}' is not the workspace this session was recorded in ('{}'); drop `cwd` and clauth uses the recorded one",
            quoted,
            ws.display()
        )
    );
}

/// An unrecognized `result` value is echoed flat in its refusal.
#[test]
fn an_unrecognized_result_value_is_echoed_flat() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    let reply = delegate_reply(DelegateArgs {
        profiles: Some(vec!["capped".to_string()]),
        prompt: Some("go on".to_string()),
        model: None,
        cwd: cwd.to_str().map(str::to_owned),
        env: None,
        args: None,
        session_id: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        result: Some("bogus\nforged".to_string()),
        isolated: None,
        background: Some(true),
    });
    assert_eq!(
        reply,
        "delegate failed: unrecognized result \"bogus forged\": accepted \"file\""
    );
}

/// A prompt path read under a caller's `cwd` that cannot be resolved echoes
/// that `cwd` with its control characters escaped.
#[test]
fn a_prompt_files_unresolvable_cwd_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let given = "/nonexistent\nforged line";
    let os_error = crate::canonical::identity(given).expect_err("the path does not exist");
    let reply = delegate_reply(DelegateArgs {
        profiles: Some(vec!["capped".to_string()]),
        prompt: Some("./prompt.md".to_string()),
        model: None,
        cwd: Some(given.to_string()),
        env: None,
        args: None,
        session_id: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        result: None,
        isolated: None,
        background: Some(true),
    });
    assert_eq!(
        reply,
        format!(
            "delegate failed: cwd '\"/nonexistent\\nforged line\"' cannot be resolved: {os_error}"
        )
    );
}

/// A path echo keeps an ordinary path exactly as written (a Windows `\` and a
/// literal backslash-`n` included) and quotes-and-escapes one holding any
/// character that can break or reorder a line (a control character, U+2028,
/// U+2029, a bidi override), so the two can never read the same.
#[test]
fn a_path_echo_is_raw_when_ordinary_and_quoted_when_it_holds_a_line_breaker() {
    assert_eq!(
        super::echo_path("C:\\Users\\new\\file"),
        "C:\\Users\\new\\file"
    );
    assert_eq!(super::echo_path("/w/a\\nb"), "/w/a\\nb");
    assert_eq!(super::echo_path("/w/café"), "/w/café");
    assert_eq!(super::echo_path("/w/a\nb"), "\"/w/a\\nb\"");
    assert_eq!(super::echo_path("/w/a\u{2028}b"), "\"/w/a\\u{2028}b\"");
    assert_eq!(super::echo_path("/w/a\u{2029}b"), "\"/w/a\\u{2029}b\"");
    assert_eq!(super::echo_path("/w/a\u{202e}b"), "\"/w/a\\u{202e}b\"");
}

/// A path echo keeps every character that cannot break or reorder a line as
/// written (a decomposed accent, as macOS stores names; a zero-width joiner; a
/// no-break space; a BOM), quotes one holding a C1 control or a bidi isolate,
/// and quotes one holding a `"` so a raw echo can never read like a quoted one.
#[test]
fn a_path_echo_keeps_ordinary_unicode_and_quotes_a_double_quote() {
    assert_eq!(super::echo_path("/w/cafe\u{301}"), "/w/cafe\u{301}");
    assert_eq!(super::echo_path("/w/a\u{200d}b"), "/w/a\u{200d}b");
    assert_eq!(
        super::echo_path("/w/a\u{a0}b\u{feff}"),
        "/w/a\u{a0}b\u{feff}"
    );
    assert_eq!(super::echo_path("/w/a\u{85}b"), "\"/w/a\\u{85}b\"");
    assert_eq!(super::echo_path("/w/a\u{2066}b"), "\"/w/a\\u{2066}b\"");
    assert_eq!(super::echo_path("/w/\"q\""), "\"/w/\\\"q\\\"\"");
}

/// A name echo keeps accents and joined emoji as written and flattens only
/// the characters that can break or reorder a line.
#[test]
fn a_name_echo_keeps_accents_and_joiners_and_flattens_bidi_controls() {
    assert_eq!(super::echo_name("cafe\u{301}"), "cafe\u{301}");
    assert_eq!(super::echo_name("👨\u{200d}👩"), "👨\u{200d}👩");
    assert_eq!(super::echo_name("a\u{2066}b\u{200f}c\u{85}d"), "a b c d");
    assert_eq!(super::echo_name("a\u{61c}b"), "a b");
    assert_eq!(super::echo_path("/w/a\u{61c}b"), "\"/w/a\\u{61c}b\"");
}

/// A name echo flattens every character that can break or reorder a line, not
/// only the ASCII control set.
#[test]
fn a_name_echo_flattens_unicode_line_breakers() {
    assert_eq!(super::echo_name("a\u{2028}b\u{2029}c\u{202e}d"), "a b c d");
    assert_eq!(super::echo_name("café"), "café");
}

/// The nested-delegate depth refusal names the targets as the caller spelled
/// them, each echoed flat and cut at 64 characters.
#[test]
fn the_depth_refusal_echoes_each_target_flat_and_capped() {
    let _home = HomeSandbox::new();
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "1") };
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["a\nforged".to_string(), "x".repeat(100)]),
                        prompt: Some("go on".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: None,
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");
    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        format!(
            "delegate to `a forged`, `{}…` failed: delegation depth exceeded (max 1)",
            "x".repeat(64)
        )
    );
}

/// A `monitor` batch names each unknown job id flat and cut at 64 characters,
/// as the single-id path already refuses an unsafe one.
#[test]
fn a_monitor_batch_echoes_each_unknown_id_flat_and_capped() {
    let _home = HomeSandbox::new();
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .monitor_with(MonitorArgs {
                    job_ids: Some(vec!["a\nforged".to_string(), "x".repeat(100)]),
                    cancel: None,
                })
                .await
        })
        .expect("monitor returns a tool result, never a transport error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job `a forged` unknown\njob `{}…` unknown\n2 unknown job id(s): use monitor without `job_ids` to list the existing jobs.",
            "x".repeat(64)
        )
    );
}

/// A resumed id whose transcript records no workspace refuses by name before
/// any spawn.
#[test]
fn a_resume_whose_transcript_records_no_workspace_refuses() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let transcript = home.home().join(".claude/projects/-ws/snocwd.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        &transcript,
        serde_json::json!({"sessionId": "snocwd", "message": {"role": "user", "content": "hi"}})
            .to_string(),
    )
    .unwrap();

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("snocwd"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the transcript records no workspace");
    assert_eq!(
        err,
        "can't resume 'snocwd': no transcript for it, or none recording a workspace"
    );
}

/// A resumed id whose recorded workspace is gone refuses by name before any
/// spawn.
#[test]
fn a_resume_whose_workspace_is_gone_refuses() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, None, false, true);
    let ws = write_resume_transcript(&home, "sgone", 0, &[]);
    std::fs::remove_dir(&ws).unwrap();

    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: Some("sgone"),
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the recorded workspace is gone");
    assert_eq!(
        err,
        format!(
            "can't resume 'sgone': workspace '{}' no longer exists",
            ws.display()
        )
    );
}

/// A caller-spelled profile name is echoed flat in the not-found refusal: an
/// embedded newline cannot forge a second line.
#[test]
fn an_unknown_profile_name_is_echoed_flat() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, false, true);
    assert_eq!(
        delegate_reply(DelegateArgs {
            profiles: Some(vec!["ghost\nforged".to_string()]),
            prompt: Some("go on".to_string()),
            model: None,
            cwd: cwd.to_str().map(str::to_owned),
            env: None,
            args: None,
            session_id: None,
            subagent_type: None,
            allowed_tools: None,
            permission_mode: None,
            result: None,
            isolated: None,
            background: Some(true),
        }),
        "delegate failed: profile not found: ghost forged; call `profiles` for valid names"
    );
}

/// A duplicate name in a `profiles` fan-out is echoed flat too.
#[test]
fn a_duplicate_profile_name_is_echoed_flat() {
    let _home = HomeSandbox::new();
    assert_eq!(
        delegate_reply(DelegateArgs {
            profiles: Some(vec!["zz\nforged".to_string(), "zz\nforged".to_string()]),
            prompt: Some("go on".to_string()),
            model: None,
            cwd: None,
            env: None,
            args: None,
            session_id: None,
            subagent_type: None,
            allowed_tools: None,
            permission_mode: None,
            result: None,
            isolated: None,
            background: Some(true),
        }),
        "delegate failed: duplicate profile in `profiles`: `zz forged` (case-insensitive)"
    );
}

/// A prompt path that misses under an existing `cwd` echoes the path with its
/// control characters escaped.
#[test]
fn a_prompt_path_that_misses_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let base = home.home().join("promptdir");
    std::fs::create_dir_all(&base).expect("create the cwd");
    let base_real = crate::canonical::identity(&base).expect("the cwd resolves");
    let os_error = crate::canonical::identity(base_real.join("missing\nforged"))
        .expect_err("the prompt file does not exist");
    assert_eq!(
        super::read_prompt_file(Some(base.to_str().expect("utf-8 path")), "missing\nforged",)
            .expect_err("the prompt file does not exist"),
        format!(
            "prompt `\"missing\\nforged\"` does not resolve under cwd '{}': {os_error}; check the path, or pass the prompt as text",
            crate::canonical::display(&base_real).display()
        )
    );
}

/// A `..` that escapes `cwd` is echoed escaped in its refusal.
#[test]
fn an_escaping_prompt_path_is_echoed_escaped() {
    assert_eq!(
        super::normalize_join(std::path::Path::new("/w/base"), "../x\ny")
            .expect_err("the path escapes the cwd"),
        "prompt `\"../x\\ny\"` refused: path escapes `cwd`"
    );
}

/// An absolute prompt path that does not resolve echoes it escaped. Unix only:
/// no other platform takes a newline in a name.
#[cfg(unix)]
#[test]
fn an_unresolvable_absolute_prompt_path_is_echoed_escaped() {
    let given = "/nonexistent\nforged";
    let os_error = crate::canonical::identity(given).expect_err("the path does not exist");
    assert_eq!(
        super::read_prompt_path(None, given).expect_err("the path does not resolve"),
        format!(
            "prompt `\"/nonexistent\\nforged\"` does not resolve: {os_error}; check the path or pass text"
        )
    );
}

/// A prompt file refused by the shared reader echoes its label escaped.
#[test]
fn a_refused_prompt_file_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let dir = home.home().join("adir");
    std::fs::create_dir_all(&dir).expect("create a directory");
    assert_eq!(
        super::read_resolved_prompt(&dir, "p\nforged").expect_err("a directory is not a file"),
        "prompt `\"p\\nforged\"` refused: not a regular file"
    );
}

/// A prompt symlink resolving outside `cwd` is refused with the path escaped.
/// Unix only: no other platform takes a newline in a name.
#[cfg(unix)]
#[test]
fn a_prompt_symlink_outside_cwd_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let base = home.home().join("ws");
    std::fs::create_dir_all(&base).expect("create the cwd");
    let outside = home.home().join("outside.txt");
    std::fs::write(&outside, "x").expect("write the target");
    std::os::unix::fs::symlink(&outside, base.join("li\nnk")).expect("link the target");
    assert_eq!(
        super::read_prompt_file(Some(base.to_str().expect("utf-8 path")), "li\nnk")
            .expect_err("the link resolves outside the cwd"),
        "prompt `\"li\\nnk\"` refused: symlink target resolves outside `cwd`"
    );
}

/// A delegate `cwd` that is not a directory echoes it escaped.
#[test]
fn a_cwd_that_is_not_a_directory_is_echoed_escaped() {
    let home = HomeSandbox::new();
    let _ = seed_credit_spend_target(&home, Some("opus"), false, true);
    let err = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "go on",
        model: Some("opus"),
        cwd: Some("/nonexistent\nforged"),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("the cwd is not a directory");
    assert_eq!(
        err,
        "cwd does not exist or is not a directory: \"/nonexistent\\nforged\""
    );
}

/// An agent launch naming no model keeps its union side: a credit-billed
/// `--fallback-model` refuses first with its own line,
/// before the agent line, so the user fixes the fallback in one step.
#[test]
fn an_agent_run_with_a_credit_billed_fallback_refuses_with_the_fallback_line() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, Some("opus"), false, true);

    let err = delegate_as_agent("rev", None, &["--fallback-model", "fable"], &[], &cwd)
        .expect_err("the fallback fable bills usage credits");
    assert_eq!(err, REFUSES_FABLE);
}

/// The single-background pre-flight reads the call's `args` too: a `--model
/// fable` in `args` refuses a capped target before its job file is reserved.
#[test]
fn background_refuses_a_credit_billed_model_named_in_args() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: Some(vec!["--model".to_string(), "fable".to_string()]),
                        session_id: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "a capped background delegate refuses"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped cannot run fable, which Claude Code \
         bills against usage credits; name another account or another model"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(
        job_count, 0,
        "a refused background delegate writes no job file"
    );
}

/// A background resume spawns in the transcript's workspace, so the pre-flight
/// reads THAT workspace's project settings: a workspace `.claude/settings.json`
/// naming fable refuses synchronously, before any job file is reserved.
#[test]
fn a_background_resume_reads_its_workspaces_project_model() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "capped".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let capped_name = crate::profile::ProfileName::from("capped");
    let mut capped = crate::profile::load_profile(&capped_name).expect("load capped");
    capped.check_credit_cap = true;
    crate::profile::save_profile(&capped).expect("save capped");
    crate::profile_cache::write_profile_cache(
        &capped_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            spend: Some(crate::usage::SpendInfo {
                enabled: true,
                used: Some(50.0),
                limit: Some(50.0),
                percent: Some(100.0),
                currency: Some("USD".to_owned()),
            }),
            ..Default::default()
        },
    );

    // A transcript whose recorded workspace carries the fable project model.
    let id = "sess-bg-1";
    let slug = crate::profile::claude_dir()
        .expect("claude dir")
        .join("projects")
        .join("-w-bg");
    std::fs::create_dir_all(&slug).expect("projects dir");
    let workspace = _home.home().join("w-bg");
    std::fs::create_dir_all(workspace.join(".claude")).expect("workspace dir");
    std::fs::write(
        workspace.join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .expect("workspace settings");
    std::fs::write(
        slug.join(format!("{id}.jsonl")),
        format!(
            "{{\"type\":\"user\",\"cwd\":{},\"message\":{{\"content\":\"hi\"}}}}\n",
            serde_json::Value::String(workspace.to_string_lossy().into_owned())
        ),
    )
    .expect("transcript fixture");

    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt
        .block_on(async {
            server
                .delegate_with(
                    DelegateArgs {
                        profiles: Some(vec!["capped".to_string()]),
                        prompt: Some("hello".to_string()),
                        model: None,
                        cwd: None,
                        env: None,
                        args: None,
                        session_id: Some(id.to_string()),
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result: None,
                        isolated: None,
                        background: Some(true),
                    },
                    ProgressSink::none(),
                )
                .await
        })
        .expect("delegate returns a tool result, never a transport error");

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    assert_eq!(
        result.is_error,
        Some(true),
        "the workspace's fable model refuses"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert_eq!(
        text,
        "delegate failed: credit cap spent: capped cannot run fable, which Claude Code \
         bills against usage credits; name another account or another model"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(
        job_count, 0,
        "a refused background resume writes no job file"
    );
}

// TODO(manual/integration): the live-spawn paths cannot be unit-tested without a
// real `claude` on PATH, and we deliberately do NOT fake one (a fake binary
// would assert nothing about the real envelope contract). Verify by hand:
//   1. concurrent-different-profile: `delegate` two different profiles at once; each
//      gets its own runtime + PID namespace and they complete without contention.
//   2. same-profile rotation safety: with an interactive session of profile P
//      live, `delegate` P; the delegate shares P's runtime + `RotationGuard` flock and
//      gets a fresh token chain only after the live watchdog reconciles.
//   3. happy path: a valid prompt returns `{is_error:false, result, ...}` parsed
//      from `claude -p --output-format stream-json --verbose
//      --include-partial-messages`, and the child inherits `CLAUTH_MCP_DEPTH=1`
//      + `--strict-mcp-config`, and every stream line's `session_id` equals the
//      `--session-id` the spawn passed and `CLAUTH_DELEGATE_SESSION_ID` names.
//   4. idle kill + salvage: the idle guard fires on stream SILENCE — no stdout
//      line for `idle_secs`, counted per line by `read_stdout` — so a child stuck
//      in a long tool call is NOT idle. Measured 2026-08-25: a foreground
//      `sleep 90` under `idle_secs: 30` finished normally, because the verbose
//      stream kept emitting lines during the tool call and each reset the clock.
//      Expect `timed_out:"idle"` + `partial_result` only for a child whose
//      stream dies.

// ---- delegate env composition (provider-routing isolation) ----

#[test]
fn delegate_env_strips_inherited_provider_routing() {
    let mut cmd = Command::new("claude");
    apply_delegate_env(
        &mut cmd,
        &HashMap::new(),
        &[],
        std::path::Path::new("/cfg"),
        0,
        "sid-1",
        None,
    );
    let envs = crate::testutil::env_overrides(&cmd);

    // every provider-routing key is queued for removal so a parent session's
    // endpoint/token can't cross-route the delegate to the wrong provider.
    for key in crate::runtime::MANAGED_ENV_KEYS {
        assert_eq!(
            envs.get(*key),
            Some(&None),
            "{key} must be stripped from the inherited env",
        );
    }
    // clauth's own keys are always set.
    assert_eq!(
        envs.get("CLAUDE_CONFIG_DIR"),
        Some(&Some("/cfg".to_string()))
    );
    assert_eq!(envs.get("CLAUTH_MCP_DEPTH"), Some(&Some("1".to_string())));
    assert_eq!(
        envs.get("CLAUTH_DELEGATE_SESSION_ID"),
        Some(&Some("sid-1".to_string())),
        "the delegate's own session id is exported for hook exemptions",
    );
    assert_eq!(
        envs.get("CLAUDE_CODE_MAX_OUTPUT_TOKENS"),
        Some(&Some(DEFAULT_MAX_OUTPUT_TOKENS.to_string())),
    );
}

/// A delegate is not the pane's agent: with the parent pane's herdr session
/// inherited, its own hooks (herdr's Claude Code integration and clauth's
/// resume leg) re-anchor the parent pane on the delegate's conversation.
#[test]
fn delegate_env_strips_the_parent_panes_herdr_session() {
    let mut cmd = Command::new("claude");
    apply_delegate_env(
        &mut cmd,
        &HashMap::new(),
        &[],
        std::path::Path::new("/cfg"),
        0,
        "s",
        None,
    );
    let envs = crate::testutil::env_overrides(&cmd);
    for key in [
        "HERDR_ENV",
        "HERDR_SOCKET_PATH",
        "HERDR_PANE_ID",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
    ] {
        assert_eq!(envs.get(key), Some(&None), "{key} must be stripped");
    }
    // The strip runs before the caller's `env`, so a deliberate re-add wins.
    let mut caller = HashMap::new();
    caller.insert("HERDR_PANE_ID".to_string(), "w1:p1".to_string());
    let mut cmd = Command::new("claude");
    apply_delegate_env(
        &mut cmd,
        &caller,
        &[],
        std::path::Path::new("/cfg"),
        0,
        "s",
        None,
    );
    assert_eq!(
        crate::testutil::env_overrides(&cmd).get("HERDR_PANE_ID"),
        Some(&Some("w1:p1".to_string()))
    );
}

#[test]
fn delegate_env_strips_active_profile_custom_env() {
    // the active profile's custom env keys are scrubbed from the inherited
    // process env too, so a delegate aimed at profile B drops profile A's
    // custom `[env]`. Mirrors the settings.json channel (active_env_keys).
    let mut cmd = Command::new("claude");
    apply_delegate_env(
        &mut cmd,
        &HashMap::new(),
        &["FOO".to_string(), "BAR".to_string()],
        std::path::Path::new("/cfg"),
        0,
        "s",
        None,
    );
    let envs = crate::testutil::env_overrides(&cmd);
    assert_eq!(
        envs.get("FOO"),
        Some(&None),
        "active custom env key must be stripped",
    );
    assert_eq!(envs.get("BAR"), Some(&None));
}

#[test]
fn delegate_env_caller_reauthority_and_clauth_keys_win() {
    let mut caller = HashMap::new();
    // a caller may deliberately re-route by re-adding a stripped key,
    caller.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://example.test".to_string(),
    );
    // must NOT be able to defeat the depth guard,
    caller.insert("CLAUTH_MCP_DEPTH".to_string(), "0".to_string());
    // nor hijack the exemption marker onto another session,
    caller.insert(
        "CLAUTH_DELEGATE_SESSION_ID".to_string(),
        "spoofed-session".to_string(),
    );
    // nor point the escaped-process sweep at another run's processes,
    caller.insert(
        "CLAUTH_DELEGATE_JOB_ID".to_string(),
        "spoofed-job".to_string(),
    );
    // and a caller-set max-tokens is respected, not overwritten by the default.
    caller.insert(
        "CLAUDE_CODE_MAX_OUTPUT_TOKENS".to_string(),
        "999".to_string(),
    );

    let mut cmd = Command::new("claude");
    apply_delegate_env(
        &mut cmd,
        &caller,
        &[],
        std::path::Path::new("/cfg"),
        0,
        "sid-9",
        Some("job-9"),
    );
    let envs = crate::testutil::env_overrides(&cmd);

    assert_eq!(
        envs.get("ANTHROPIC_BASE_URL"),
        Some(&Some("https://example.test".to_string())),
        "a caller can re-add a stripped routing key deliberately",
    );
    assert_eq!(
        envs.get("CLAUTH_MCP_DEPTH"),
        Some(&Some("1".to_string())),
        "the depth guard always wins over a caller value",
    );
    assert_eq!(
        envs.get("CLAUTH_DELEGATE_JOB_ID"),
        Some(&Some("job-9".to_string())),
        "the run's job id always wins over a caller value",
    );
    assert_eq!(
        envs.get("CLAUDE_CODE_MAX_OUTPUT_TOKENS"),
        Some(&Some("999".to_string())),
        "a caller-set max-tokens is not clobbered by the default",
    );
    assert_eq!(
        envs.get("CLAUTH_DELEGATE_SESSION_ID"),
        Some(&Some("sid-9".to_string())),
        "the session-id marker always wins over a caller value",
    );
}

#[test]
fn a_resume_keeps_its_session_id_and_a_fresh_run_pins_a_new_one() {
    assert_eq!(
        delegate_session_id(Some("0f0e0d0c-1111-4222-8333-444455556666")).as_deref(),
        Ok("0f0e0d0c-1111-4222-8333-444455556666"),
        "a resume runs under the id it continues, so an exemption keyed on the \
         exported id keeps covering it",
    );
    let a = delegate_session_id(None).expect("fresh id");
    let b = delegate_session_id(None).expect("fresh id");
    assert_ne!(a, b, "two fresh runs pin two different ids");
    assert_eq!(a.len(), 36, "uuid shape: {a}");
    for (i, c) in a.chars().enumerate() {
        match i {
            8 | 13 | 18 | 23 => assert_eq!(c, '-', "hyphen at byte {i}: {a}"),
            _ => assert!(c.is_ascii_hexdigit(), "hex digit at byte {i}: {a}"),
        }
    }
    assert_eq!(a.as_bytes()[14], b'4', "uuid v4 version nibble: {a}");
    assert!(
        "89ab".contains(a.chars().nth(19).expect("byte 19")),
        "RFC 4122 variant nibble: {a}"
    );
}

// ---- the delegate runtime merge's strip list -----------------------------

/// The delegate's runtime settings merge strips the OUTGOING activation's
/// custom env from the shared base — `actions::outgoing_env_keys`, which with
/// no marker to read answers every configured profile's keys. Passing an
/// empty list there (what the site did before) leaves the departed account's
/// `[env]` entries in the base untouched, and the merge then pairs them with
/// the delegate target's endpoint in the runtime settings. Reach: `switch_off`
/// (clears the marker, never the file), then any `delegate`.
///
/// Drives the real `run_delegate` against a slow shim, so the list under test
/// is the one the delegate path itself computes, and reads the runtime
/// settings.json MID-run: the drop removes the tree once the child exits,
/// leaving nothing to assert.
#[cfg(unix)]
#[test]
#[cfg(unix)]
fn a_delegate_after_a_switch_off_does_not_pair_the_departed_key_with_the_target_endpoint() {
    use crate::testutil::HomeSandbox;

    let sb = HomeSandbox::new();
    let claude_home = sb.home().join(".claude");
    std::fs::create_dir_all(&claude_home).expect("~/.claude");

    let mut departing = crate::profile::Profile::new("departing".to_string(), None, None);
    departing.env.insert(
        "ANTHROPIC_API_KEY".to_string(),
        "departing-token".to_string(),
    );
    departing.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-departing".to_string(),
            refresh_token: Some("rt-departing".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let target = crate::profile::Profile::new(
        "ds-target".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-target".to_string()),
    );
    crate::profile::save_profile(&departing).expect("save departing");
    crate::profile::save_profile(&target).expect("save target");
    let config = crate::profile::AppConfig {
        state: crate::profile::AppState {
            profiles: vec!["departing".into(), "ds-target".into()],
            active_profile: Some("departing".into()),
            ..crate::profile::AppState::default()
        },
        profiles: vec![departing, target],
    };
    crate::profile::save_app_state(&config.state).expect("persist state");
    let departing_ref = config
        .find(&crate::profile::ProfileName::from("departing"))
        .expect("profile");
    crate::claude::apply_profile_to_claude_settings(departing_ref, &[])
        .expect("seed the departing account's env into the live settings");

    let config = crate::testutil::through_handle(config, |h| {
        crate::actions::switch_off(h).expect("switch off")
    })
    .0;
    assert_eq!(
        config.state.active_profile, None,
        "fixture: the marker must be cleared, which is what the delegate then reads"
    );

    let shim = crate::testutil::SlowClaude::new(&sb);
    let target_dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("ds-target"))
        .expect("profile dir");
    let observer = std::thread::spawn(move || crate::testutil::runtime_settings_until(&target_dir));
    let _ = run_delegate(DelegateOpts {
        profile: "ds-target",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    let settings = observer
        .join()
        .expect("observer thread")
        .expect("the runtime settings never appeared");
    drop(shim);

    let json: serde_json::Value = serde_json::from_str(&settings).expect("parse settings");
    assert_eq!(
        json["env"]["ANTHROPIC_BASE_URL"],
        serde_json::json!("https://api.deepseek.com/anthropic"),
        "fixture: the merge ran, pointing the runtime at the delegate target's endpoint"
    );
    assert!(
        json["env"].get("ANTHROPIC_API_KEY").is_none(),
        "a departed account's env key must not survive in front of the delegate \
         target's endpoint: {settings}"
    );
}

// ---- background delegation + monitor ----

/// The reserved running record a test seeds a job from, in the shape a real
/// reserve writes for a default `delegate({background: true})`: streaming, so no
/// wall clock and an idle guard at the default. A test that needs the other
/// producible shape overrides both fields together, never one of them.
fn running_spec(job_id: &str, profile: &str, started_at: u64) -> jobs::RunningSpec {
    jobs::RunningSpec {
        job_id: job_id.to_string(),
        profile: profile.to_string(),
        started_at,
        // Equal, as it is for every job that started out background: the reserve
        // mints the record at the run's own birth. Only a hand-off separates
        // them.
        recorded_at: started_at,
        timeout_secs: 0,
        endpoint: None,
        provider: None,
        isolated: false,
        cwd: None,
        spawned_by: None,
        host_session: None,
        host_pid: 0,
        idle_secs: Some(300),
        // A background job's record is collectable from its reserve; the
        // liveness spelling belongs to a blocking run alone.
        kind: jobs::RecordKind::Collectable,
        // The legacy shape: a record an older server wrote carries no owner, so
        // the silence window is its only corpse rule.
        owner_pid: 0,
        owner_started_at: 0,
    }
}

/// Seed one `running` job file the way `reserve_background_job` would.
///
/// Every caller passes a real `now_ms()`, and that is not decoration: a `running`
/// record is reaped once it has been SILENT past the corpse window, and one
/// stamped at epoch 1 has never said anything, so it IS an orphan and the
/// collect path is right to sweep it. A `done` fixture has no such constraint —
/// its retention runs from `done_at`, and a reader never sweeps one — so those
/// keep their arbitrary stamps.
fn seed_running(job_id: &str, profile: &str, started_at: u64) {
    jobs::write_running(&running_spec(job_id, profile, started_at)).unwrap();
}

/// Drive `monitor` with raw args on a current-thread runtime under a home
/// sandbox the caller has already entered. Enters through `monitor_with`, the
/// inner entry, because an in-process test cannot construct a
/// `Peer<RoleServer>`.
fn call_monitor_args(args: MonitorArgs) -> CallToolResult {
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    rt.block_on(async { server.monitor_with(args).await })
        .expect("monitor returns a tool result, never a transport error")
}

/// Drive `monitor` on one job id (the single-job shape).
fn call_monitor(job_id: &str) -> CallToolResult {
    call_monitor_args(MonitorArgs {
        job_ids: Some(vec![job_id.to_string()]),
        cancel: None,
    })
}

/// Drive `monitor` on several job ids (the batch shape).
fn call_monitor_batch(job_ids: Vec<&str>) -> CallToolResult {
    call_monitor_args(MonitorArgs {
        job_ids: Some(job_ids.into_iter().map(str::to_string).collect()),
        cancel: None,
    })
}

#[test]
fn monitor_unknown_job_is_error() {
    let _home = HomeSandbox::new();
    let result = call_monitor("d-doesnotexist-0");
    assert_eq!(
        result.is_error,
        Some(true),
        "unknown job_id is a tool error"
    );
}

#[test]
fn monitor_invalid_job_id_is_error() {
    let _home = HomeSandbox::new();
    let result = call_monitor("../escape");
    assert_eq!(result.is_error, Some(true), "path-unsafe job_id refused");
}

/// The whole-second figure a running check rendered after `label`, e.g.
/// `"wall-kill in "` -> `2900`.
///
/// Every one of these is a floor-divided second computed from a stamp written at
/// one instant and read at another, so the rendered value is only ever pinned as
/// a RANGE: pinning the exact second makes the test hold on the gap between
/// those two instants staying under a millisecond boundary, which is a property
/// of the machine rather than of the code.
fn rendered_secs(text: &str, label: &str) -> u64 {
    let rest = text
        .split_once(label)
        .unwrap_or_else(|| panic!("{label:?} missing from: {text}"))
        .1;
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("no figure after {label:?} in: {text}"))
}

/// The prose of one `monitor` reply, for the tests that read it.
fn monitor_reply_text(result: &CallToolResult) -> String {
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("status text")
}

/// The prose of a running check, for the tests that read it.
fn monitor_text(job_id: &str) -> String {
    monitor_reply_text(&call_monitor(job_id))
}

#[test]
fn monitor_running_reports_status() {
    let _home = HomeSandbox::new();
    seed_running("d-run-0", "work", now_ms());
    let result = call_monitor("d-run-0");
    assert_ne!(result.is_error, Some(true), "a running job is not an error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("status text");
    assert!(
        text.starts_with("job `d-run-0` running on `work`, elapsed "),
        "running status with its id, account and elapsed time: {text}",
    );
    // The quota clause is unconditional now: the `monitor: true` flag that used
    // to gate it bought one free cache read and nothing else.
    assert!(
        text.contains("; quota: "),
        "a running check names the account's headroom: {text}",
    );
}

/// Finding 3/10: a running check's `quota` used to read `usage_cache.json` and
/// nothing else, so for the 17-of-29 accounts whose fetch leg writes the OTHER
/// cache the answer was `usage unknown` by construction — on the reply whose one
/// job is to say whether the account being spent still has headroom.
#[test]
fn a_running_check_on_a_third_party_target_reports_that_accounts_own_figures() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save third-party profile");
    // Shaped-from-a-capture provider-cache bytes through the production reader:
    // the consumer must parse the shape the fetch leg actually writes.
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("vendor"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(&cache, crate::testutil::DEEPSEEK_CACHE_BYTES).expect("provider cache");
    seed_running("d-vendor-0", "vendor", now_ms());

    let text = monitor_text("d-vendor-0");
    assert!(
        text.contains("; quota: api balance: 31.45 CNY"),
        "the target's own cache answers, and the wallet figure rides no denial: {text}",
    );
    assert!(
        !text.contains("quota: usage unknown"),
        "clauth holds this account's figures, so nothing here is unknown: {text}",
    );
}

/// The half a selector keyed on `is_third_party` still answers wrong: a GENERIC
/// api-key endpoint has no typed integration, so `provider` is `None`, while the
/// same scheduler leg fetches and caches it (`ThirdPartyTarget::Generic`). Its
/// figures are on disk and every MCP surface must read them — the check's quota
/// and the folded live-usage clause both.
#[test]
fn a_generic_api_key_target_answers_with_the_figures_clauth_holds() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "litellm".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save generic api-key profile");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("litellm"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(&cache, crate::testutil::THIRD_PARTY_CACHE_BYTES).expect("provider cache");
    seed_running("d-generic-0", "litellm", now_ms());

    let text = monitor_text("d-generic-0");
    assert!(
        text.contains("; quota: total: 31.45 CNY"),
        "a generic endpoint's own cache answers its quota, its parseable balance \
         row riding no denial: {text}",
    );

    let folded = render::delegate_prose(&fold_delegate_live_usage(
        serde_json::json!({"is_error": false, "result": "ok"}),
        &crate::profile::ProfileName::from("litellm"),
        delegate_call_endpoint("litellm", &HashMap::new()),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        folded.contains("target `litellm`: total: 31.45 CNY"),
        "and the same figures ride the delegate footer: {folded}",
    );
}

/// The cost basis asks where a request GOES, and an operator-authored
/// `[env] ANTHROPIC_BASE_URL` is where it goes: `build_claude_settings_json`
/// applies `profile.env` LAST, so such an entry wins over the managed
/// `base_url` field, and routes the run on its own when there is no managed
/// field at all. A predicate reading only the managed field prices that run at
/// Anthropic's card and lets the figure read as the bill.
///
/// A minimal pair driven through the REAL stored read: the two accounts differ
/// only by that env entry.
#[test]
fn an_env_authored_endpoint_qualifies_the_cost_clause() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "plain".to_string(),
        None,
        None,
    ))
    .expect("save oauth profile");
    let mut env_only = crate::profile::Profile::new("envhost".to_string(), None, None);
    env_only.env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.deepseek.com/anthropic".to_string(),
    );
    crate::profile::save_profile(&env_only).expect("save env-endpoint profile");

    let priced = |name: &str| {
        render::delegate_prose(&fold_delegate_live_usage(
            serde_json::json!({"is_error": false, "result": "ok", "total_cost_usd": 2.06}),
            &crate::profile::ProfileName::from(name),
            delegate_call_endpoint(name, &HashMap::new()),
            None,
            0,
            DigestMode::Skip,
        ))
    };
    let plain = priced("plain");
    assert!(
        plain.contains("(cost $2.06)"),
        "control: an account with no endpoint of any kind stays bare: {plain}",
    );
    let env_priced = priced("envhost");
    assert!(
        env_priced.contains("(equivalent Anthropic API rate cost: $2.06)"),
        "an env-only endpoint is still an endpoint: {env_priced}",
    );
}

/// The fail-safe arm, driven through the real read rather than a hand-built
/// payload: a name whose profile config cannot be read at all is `Unknown`,
/// never `Anthropic`. It earns the qualifier — and its OWN qualifier, because
/// `not this endpoint's` would assert an endpoint clauth never saw.
#[test]
fn an_unreadable_profile_config_prices_as_endpoint_unknown() {
    let _home = HomeSandbox::new();

    let prose = render::delegate_prose(&fold_delegate_live_usage(
        serde_json::json!({"is_error": false, "result": "ok", "total_cost_usd": 2.06}),
        &crate::profile::ProfileName::from("never-stored"),
        delegate_call_endpoint("never-stored", &HashMap::new()),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        prose.contains("(equivalent Anthropic API rate cost: $2.06, endpoint unknown)"),
        "an unclassifiable target neither reads as Anthropic-priced nor claims \
         to know the endpoint: {prose}",
    );
}

/// The fold writes `live_usage.served_by` off the CALL's resolved provider, so a
/// caller `env` override can retarget one run without touching the profile. The
/// resolver reads the caller's `ANTHROPIC_BASE_URL` first, then the target's
/// stored endpoint: three stored shapes cover a recognised provider's display
/// name, a generic endpoint, and Anthropic for no endpoint of its own, and an
/// unreadable profile is `cannot say`, so the key stays absent like the sibling
/// `endpoint` key.
#[test]
fn the_fold_labels_the_serving_provider_from_the_calls_resolution() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save recognised provider profile");
    crate::profile::save_profile(&crate::profile::Profile::new(
        "litellm".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save generic api-key profile");
    crate::profile::save_profile(&crate::profile::Profile::new(
        "work".to_string(),
        None,
        None,
    ))
    .expect("save oauth profile");

    let fold = |name: &str, caller_env: &HashMap<String, String>| {
        fold_delegate_live_usage(
            serde_json::json!({"is_error": false, "result": "ok", "usage": {"input_tokens": 5}}),
            &crate::profile::ProfileName::from(name),
            delegate_call_endpoint(name, caller_env),
            delegate_call_provider(name, caller_env),
            0,
            DigestMode::Skip,
        )
    };

    let label = |value: &serde_json::Value| -> Option<String> {
        value
            .pointer("/live_usage/served_by")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    assert_eq!(
        label(&fold("vendor", &HashMap::new())),
        Some("DeepSeek".to_string()),
        "a recognised provider folds its display name"
    );
    assert_eq!(
        label(&fold("litellm", &HashMap::new())),
        Some("generic".to_string()),
        "a generic endpoint folds `generic`"
    );
    assert_eq!(
        label(&fold("work", &HashMap::new())),
        Some("anthropic".to_string()),
        "no endpoint of its own folds `anthropic`"
    );
    assert!(
        fold("never-stored", &HashMap::new())
            .get("live_usage")
            .and_then(|lu| lu.get("served_by"))
            .is_none(),
        "an unreadable profile is `cannot say`: the key stays absent",
    );

    let mut localhost = HashMap::new();
    localhost.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://localhost:4000/v1".to_string(),
    );
    assert_eq!(
        delegate_call_provider("work", &localhost).as_deref(),
        Some("generic"),
        "an unrecognised caller override serves as generic"
    );
    let local = render::envelope_prose(&fold("work", &localhost));
    assert!(
        local.contains("usage: input 5 tokens (served by generic)"),
        "the override's generic label reaches the prose: {local}",
    );

    let mut deepseek = HashMap::new();
    deepseek.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.deepseek.com/anthropic".to_string(),
    );
    assert_eq!(
        delegate_call_provider("work", &deepseek).as_deref(),
        Some("DeepSeek"),
        "a recognised caller override folds its display name"
    );
    let deepseek_prose = render::envelope_prose(&fold("work", &deepseek));
    assert!(
        deepseek_prose.contains("usage: input 5 tokens (served by DeepSeek)"),
        "the override's recognised label reaches the prose: {deepseek_prose}",
    );

    let mut anthropic_url = HashMap::new();
    anthropic_url.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.anthropic.com".to_string(),
    );
    assert_eq!(
        delegate_call_provider("work", &anthropic_url).as_deref(),
        Some("anthropic"),
        "Anthropic's own origin folds `anthropic`, never `generic`"
    );
    let anthropic_url_prose = render::envelope_prose(&fold("work", &anthropic_url));
    assert!(
        !anthropic_url_prose.contains("served by"),
        "the anthropic origin renders the bare clause: {anthropic_url_prose}",
    );

    let anthro = render::envelope_prose(&fold("work", &HashMap::new()));
    assert!(
        !anthro.contains("served by"),
        "an anthropic label renders the bare clause: {anthro}",
    );
}

/// The heartbeat writes `RunningSpec.provider` onto the running record, and the
/// done fold reads that record's field into `live_usage.served_by` for the
/// served-by clause. Seeded through the real writers, so dropping any link in
/// the chain reds here rather than only in the call-time resolver test.
#[test]
fn a_minted_provider_rides_the_record_to_the_served_by_clause() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(1000);
    let spec = jobs::RunningSpec {
        provider: Some("DeepSeek".to_string()),
        ..running_spec(&id, "work", 1000)
    };
    jobs::write_heartbeat_with_session(&spec, 0, "", None).unwrap();
    let record = jobs::read(&id).unwrap();
    assert_eq!(
        record.provider.as_deref(),
        Some("DeepSeek"),
        "the heartbeat writes the mint's provider onto the running record"
    );

    jobs::write_done_parts(
        &id,
        "work",
        1000,
        None,
        Some("DeepSeek".to_string()),
        false,
        serde_json::json!({"is_error": false, "result": "ok", "usage": {"input_tokens": 5}}),
    )
    .unwrap();
    let done = jobs::read(&id).unwrap();
    let (payload, _) = fold_done_envelope(&done, DigestMode::Skip);
    assert_eq!(
        payload
            .pointer("/live_usage/served_by")
            .and_then(serde_json::Value::as_str),
        Some("DeepSeek"),
        "the fold reads the record's provider into live_usage"
    );
    let prose = render::envelope_prose(&payload);
    assert!(
        prose.contains("usage: input 5 tokens (served by DeepSeek)"),
        "and the prose qualifies the bytes: {prose}",
    );
}

/// A normal isolated finish still renders its envelope: `fold_done_envelope`
/// must gate the tombstone arm on `record.crashed`, not on `isolated`, or an
/// isolated delegate's result reads as a crash because the isolated copy does
/// not consult the handle.
#[test]
fn a_normal_isolated_done_record_renders_its_envelope() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(1000);
    jobs::write_done_parts(
        &id,
        "work",
        1000,
        None,
        None,
        true,
        serde_json::json!({"is_error": false, "result": "ok", "usage": {"input_tokens": 5}}),
    )
    .unwrap();
    let record = jobs::read(&id).unwrap();

    let (payload, _) = fold_done_envelope(&record, DigestMode::Skip);
    let prose = render::envelope_prose(&payload);
    assert!(
        prose.contains("finished: ok"),
        "a normal isolated finish renders its envelope: {prose}",
    );
    assert!(
        !prose.contains("died without finishing"),
        "and never the tombstone copy: {prose}",
    );
}

/// A caller-supplied `env` override retargets ONE delegate call without
/// touching the profile, so the blocking reply's cost clause must read the
/// CALL's endpoint, never the account's stored one. The envelope rides the
/// real producer (`parse_delegate_envelope`, whatever `claude -p` printed in
/// its bare `--output-format json` shape) and the fold the handler runs it
/// through.
#[test]
fn a_delegate_env_override_qualifies_the_blocking_reply_cost_clause() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "work".to_string(),
        None,
        None,
    ))
    .expect("save oauth profile");
    let mut caller_env = HashMap::new();
    caller_env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://localhost:4000/v1".to_string(),
    );

    assert_eq!(
        delegate_call_endpoint("work", &caller_env).as_deref(),
        Some("localhost:4000"),
        "the caller's env entry is what the child routes to"
    );
    assert_eq!(
        delegate_call_endpoint("work", &HashMap::new()).as_deref(),
        Some("anthropic"),
        "control: without the override the account's stored answer is Anthropic"
    );
    let mut blank = HashMap::new();
    blank.insert("ANTHROPIC_BASE_URL".to_string(), "   ".to_string());
    assert_eq!(
        delegate_call_endpoint("work", &blank).as_deref(),
        Some("anthropic"),
        "a blank override is no override; the stored answer stands"
    );

    let envelope = || {
        parse_delegate_envelope(r#"{"result":"ok","is_error":false,"total_cost_usd":2.06}"#)
            .expect("a delegate's own stdout parses")
    };
    let prose = render::delegate_prose(&fold_delegate_live_usage(
        envelope(),
        &crate::profile::ProfileName::from("work"),
        delegate_call_endpoint("work", &caller_env),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        prose.contains("(equivalent Anthropic API rate cost: $2.06)"),
        "the override's endpoint qualifies the blocking reply: {prose}"
    );
    let control = render::delegate_prose(&fold_delegate_live_usage(
        envelope(),
        &crate::profile::ProfileName::from("work"),
        delegate_call_endpoint("work", &HashMap::new()),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        control.contains("(cost $2.06)"),
        "control: the same call without the override stays bare: {control}"
    );
}

/// The call's endpoint travels with the job: a blocking run whose caller
/// walks away hands off a record carrying the resolved endpoint; the
/// collect reply prices against it. Driven through the production seam
/// (`MintSpec` to hand-off to `Handoff::finalize` to `write_done`), so the
/// record is exactly what the server writes.
#[test]
fn a_delegate_env_override_qualifies_the_collected_reply_cost_clause() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "work".to_string(),
        None,
        None,
    ))
    .expect("save oauth profile");
    let mut caller_env = HashMap::new();
    caller_env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.deepseek.com/anthropic".to_string(),
    );
    let endpoint = delegate_call_endpoint("work", &caller_env);
    assert_eq!(endpoint.as_deref(), Some("api.deepseek.com"), "resolved");

    let mut mint = mint_spec("work");
    mint.endpoint = endpoint;
    let handoff = super::Handoff::blocking(mint);
    handoff.mark_spawned();
    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    let running = jobs::read(&job_id).expect("the hand-off promoted the running record");
    assert_eq!(
        running.endpoint.as_deref(),
        Some("api.deepseek.com"),
        "the heartbeat-written record carries the endpoint, not only the finalize"
    );
    let envelope =
        parse_delegate_envelope(r#"{"result":"ok","is_error":false,"total_cost_usd":2.06}"#)
            .expect("a delegate's own stdout parses");
    handoff.finalize(&envelope);

    let record = jobs::read(&job_id).expect("the handed-off run finalized");
    assert_eq!(
        record.endpoint.as_deref(),
        Some("api.deepseek.com"),
        "the record carries the call's endpoint, not the account's stored answer"
    );
    let text = monitor_text(&job_id);
    assert!(
        text.contains("(equivalent Anthropic API rate cost: $2.06)"),
        "the collect reply prices against the recorded endpoint: {text}"
    );
}

/// A record an older server wrote carries no `endpoint` field; the absent
/// field still parses, and the collect reads "cannot say" rather than
/// asserting the account's stored endpoint for a call that may have been
/// retargeted by its own `env` argument. A `None` endpoint serializes as an
/// absent field, so the store's own writer produces the old shape
/// byte-for-byte.
#[test]
fn an_endpointless_done_record_collects_as_endpoint_unknown() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "work".to_string(),
        None,
        None,
    ))
    .expect("save oauth profile");
    jobs::write_done_parts(
        "d-old-0",
        "work",
        1,
        None,
        None,
        false,
        parse_delegate_envelope(
            r#"{"profile":"work","is_error":false,"result":"ok","total_cost_usd":2.06}"#,
        )
        .expect("a delegate's own stdout parses"),
    )
    .expect("finalize the record");
    let path = jobs::jobs_dir().expect("jobs dir").join("d-old-0.json");
    assert!(
        !std::fs::read_to_string(&path)
            .expect("record on disk")
            .contains("\"endpoint\""),
        "the absent field is absent on the wire, like an older server's file"
    );
    let record = jobs::read("d-old-0").expect("a file without the field still parses");
    assert!(
        record.endpoint.is_none(),
        "no endpoint field on the old record"
    );

    let text = monitor_text("d-old-0");
    assert!(
        text.contains("(equivalent Anthropic API rate cost: $2.06, endpoint unknown)"),
        "an unrecorded endpoint reads cannot-say, never the account's stored Anthropic: {text}"
    );
}

/// The same check against the OTHER shape a provider cache really takes: bars
/// and a plan label instead of balance rows (a wallet provider writes no `bars`
/// and no `plan` at all). Both are real captures, so a reader that assumed one
/// shape reds here rather than in front of a model.
#[test]
fn a_running_check_renders_a_bar_shaped_provider_cache_too() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "bars".to_string(),
        Some("https://api.z.ai/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save third-party profile");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("bars"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    // Through the captured-cache writer, which re-anchors the bars' absolute
    // `resets_at` stamps to now: this test pins the bars SHAPE, and the raw
    // captured stamps drift past as real time moves.
    std::fs::create_dir_all(cache.parent().unwrap()).expect("cache dir");
    std::fs::write(
        &cache,
        crate::testutil::reanchored_bars_cache_bytes(crate::testutil::THIRD_PARTY_BARS_CACHE_BYTES),
    )
    .expect("provider cache");
    seed_running("d-bars-0", "bars", now_ms());

    let text = monitor_text("d-bars-0");
    assert!(
        text.contains("; quota: pro: 5h 12.5%, 7d 48%, 30d 3%"),
        "the provider's own bars and plan reach the check: {text}",
    );
    assert!(
        !text.contains("no 5h/7d limits"),
        "a provider publishing 5h and 7d bars is never told it has neither: {text}",
    );
}

/// The denial is a claim about the PROVIDER, so an empty bar list is not the
/// evidence for it. Alibaba's `window_bar` drops a window whose percentage the
/// response omitted, and both percentages are optional, so a qwen account really
/// can cache a bar-less response — the operator's own qwen cache carries one
/// window rather than two today. Reading "no 5h/7d limits" off that empty list
/// tells a picker the opposite of the truth about an account that has them, on
/// the surface it routes from. z.ai reaches the same state through an empty
/// `data.limits`.
#[test]
fn a_windows_publishing_provider_is_never_denied_over_a_bar_less_response() {
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&crate::profile::Profile::new(
        "qwen".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save alibaba profile");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("qwen"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(&cache, crate::testutil::ALIBABA_NO_BARS_CACHE_BYTES).expect("provider cache");
    seed_running("d-qwen-0", "qwen", now_ms());

    let text = monitor_text("d-qwen-0");
    assert!(
        !text.contains("no 5h/7d limits"),
        "the provider publishes windows whether or not this response carried any: {text}",
    );
    assert!(
        text.contains("; quota: coding plan: status: valid"),
        "and it still reports whatever the response did carry: {text}",
    );
}

/// Finding 1: `StreamCapture` held the delegate's live text and the progress
/// stamp, both died with the detached task, and a poll read only the disk file.
/// A heartbeat is what carries them across, so a check must show them.
#[test]
fn a_heartbeat_reaches_a_running_check() {
    let _home = HomeSandbox::new();
    let started_at = now_ms() - 733_000;
    let spec = jobs::RunningSpec {
        started_at,
        ..running_spec("d-beat-0", "DS0", started_at)
    };
    jobs::write_running(&spec).unwrap();
    assert!(
        monitor_text("d-beat-0").contains("no output yet"),
        "before any line arrives the check says so, rather than inventing an age",
    );

    // An EPOCH stamp, the same anchor `started_at` carries: 4s ago.
    let t0 = now_ms();
    jobs::write_heartbeat(&spec, t0 - 4000, "clippy clean, 0 warnings. moving on").unwrap();
    let text = monitor_text("d-beat-0");
    let ago = rendered_secs(&text, "last output ");
    let slack = (now_ms() - t0) / 1000;
    assert!(
        (4..=5 + slack).contains(&ago),
        "the heartbeat's stamp reaches the check: 4s at the write, so 4 or 5 by \
         the read: {text}",
    );
    assert!(
        text.contains("\"clippy clean, 0 warnings. moving on\""),
        "the heartbeat's tail reaches the check, quoted on its own line: {text}",
    );
}

/// Finding 4: `JobRecord` stored neither deadline, so a poll could not say how
/// close the run sat to either kill. Both are recorded at reserve time now — and
/// a run with the idle leg off must read as HAVING no idle deadline, never as
/// clauth having lost the figure.
///
/// The first arm is the only CROSS-VERSION pin in this file, and it is not a
/// hypothetical: `(3600, Some(300))` is exactly what every clauth before the
/// wall clock came out wrote for a default `delegate({background: true})` —
/// `resolve_deadlines` defaulted a streaming run to 3600 and
/// `reserve_background_job` stored it beside `idle_secs: Some(300)`. Those files
/// sit in `~/.clauth/jobs/` on any box that ran one, and a post-update server
/// reads and renders them, so the pair has to keep rendering both countdowns.
/// Today's reserve cannot emit it — that shape is
/// `a_run_with_no_wall_clock_still_reports_its_idle_countdown_and_tail` — so do
/// not delete this arm as an impossible fixture.
#[test]
fn both_deadlines_reach_a_running_check() {
    let _home = HomeSandbox::new();
    let t0 = now_ms();
    let started_at = t0 - 700_000;
    jobs::write_running(&jobs::RunningSpec {
        started_at,
        timeout_secs: 3600,
        idle_secs: Some(300),
        ..running_spec("d-dl-0", "work", started_at)
    })
    .unwrap();
    let text = monitor_text("d-dl-0");
    let slack = (now_ms() - t0) / 1000;
    let wall = rendered_secs(&text, "wall-kill in ");
    assert!(
        (2899 - slack..=2900).contains(&wall),
        "the wall clock counts down from the recorded 3600s ceiling, 700s in: {text}",
    );
    assert!(
        text.contains("idle-kill in 0s"),
        "with no output yet the idle clock has run since the start: {text}",
    );

    // A caller-pinned `--output-format` turns the idle leg off, so clauth knows
    // there IS no such deadline.
    jobs::write_running(&jobs::RunningSpec {
        started_at,
        timeout_secs: 900,
        idle_secs: None,
        ..running_spec("d-dl-1", "work", started_at)
    })
    .unwrap();
    let text = monitor_text("d-dl-1");
    assert!(
        !text.contains("idle-kill"),
        "a record with no idle deadline renders no idle countdown: {text}",
    );
    let slack = (now_ms() - t0) / 1000;
    let wall = rendered_secs(&text, "wall-kill in ");
    assert!(
        (199 - slack..=200).contains(&wall),
        "the wall clock is still recorded, counting down from 900s: {text}",
    );

    // A job file from a server that recorded neither still renders its output
    // age, and invents no deadline countdown.
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("d-dl-2.json"),
        format!(
            r#"{{"job_id":"d-dl-2","profile":"work","state":"running","started_at":{}}}"#,
            now_ms()
        ),
    )
    .unwrap();
    let text = monitor_text("d-dl-2");
    assert!(
        text.contains("no output yet"),
        "a record with no stamp still renders output age: {text}",
    );
    assert!(
        !text.contains("wall-kill") && !text.contains("idle-kill"),
        "no deadline is invented for a record that carries none: {text}",
    );
}

/// A streaming delegate has NO wall clock: its record carries `timeout_secs: 0`
/// with an `idle_secs`, and the heartbeat still delivers its output age and
/// tail. The idle countdown renders, no wall countdown does.
#[test]
fn a_run_with_no_wall_clock_still_reports_its_idle_countdown_and_tail() {
    let _home = HomeSandbox::new();
    // Over an hour in, and healthy: the case that has no wall clock to hit.
    let started_at = now_ms() - 4_000_000;
    let spec = jobs::RunningSpec {
        started_at,
        timeout_secs: 0,
        idle_secs: Some(300),
        ..running_spec("d-nowall-0", "DS0", started_at)
    };
    let t0 = now_ms();
    jobs::write_heartbeat(&spec, t0 - 4000, "moving to the fallback tests").unwrap();

    let text = monitor_text("d-nowall-0");
    let slack = (now_ms() - t0) / 1000;
    let idle = rendered_secs(&text, "idle-kill in ");
    assert!(
        (295 - slack..=296).contains(&idle),
        "the idle guard is the only deadline left, and it still counts down: {text}",
    );
    let ago = rendered_secs(&text, "last output ");
    assert!(
        (4..=5 + slack).contains(&ago),
        "the heartbeat's stamp still reaches the check: {text}",
    );
    assert!(
        text.contains("\"moving to the fallback tests\""),
        "and so does its tail: {text}",
    );
    assert!(
        !text.contains("wall-kill"),
        "a run with no wall clock must not count one down from zero: {text}",
    );
}

/// The shared-capture structure's single-exit guarantee: `run_delegate` must
/// reach the capture take on every path, because an early `return` between the
/// reader spawn and the take drops the shared slots while the readers are
/// still writing into them — the whole result is lost, and the run finalizes
/// an envelope built from nothing.
///
/// The old join-based invariant is gone with the join itself: beats can no
/// longer overwrite a finalized record because `Handoff::finalize` sets
/// `Finished` first and then drains the in-flight beat counter before any
/// write, so the guard now protects result completeness alone.
///
/// The precondition is a `waitpid` failure, which has no practical repro, so the
/// guarantee is structural: there is exactly one exit between those two points.
/// A doc comment asserting it would be a convention, not a guarantee.
///
/// It rejects a bare `?` rather than only `?;`, because `?` early-returns in
/// every spelling it takes (`foo()?;`, `let x = foo()?.bar()`, `Some(foo()?)`)
/// and this guard is the only thing carrying the invariant. A `?` local to a
/// closure in that window would be a false positive; there is none today, and
/// the right answer to one is to restructure it rather than to loosen this,
/// since a reader cannot tell the two apart at a glance either.
#[test]
fn run_delegate_never_returns_between_spawning_the_reader_and_taking_the_capture() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn run_delegate(")
        .expect("run_delegate is defined")
        .1;
    let spawn = body
        .find("let stdout_reader_eof = child.stdout.take()")
        .expect("the reader thread is spawned");
    let take = body
        .find("let capture = capture_slot")
        .expect("the capture is taken");
    assert!(spawn < take, "the take follows the spawn");
    let window: String = body[spawn..take]
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for shape in ["return ", "return;", "?"] {
        assert!(
            !window.contains(shape),
            "an early exit ({shape:?}) between the reader spawn and the capture \
             take drops the shared slots while the readers still write into \
             them, losing the run's whole result: {window}",
        );
    }
}

#[test]
fn monitor_done_returns_envelope_and_evicts() {
    let _home = HomeSandbox::new();
    let env = serde_json::json!({ "profile": "work", "is_error": false, "result": "all done" });
    jobs::write_done_parts("d-done-0", "work", 1, None, None, false, env).unwrap();

    let result = call_monitor("d-done-0");
    assert_ne!(result.is_error, Some(true));
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("envelope text");
    assert!(text.contains("all done"), "envelope result delivered");
    assert!(
        jobs::read("d-done-0").is_none(),
        "done job evicted on fetch"
    );
}

/// A delegate whose `claude -p` printed a bare JSON scalar (`parse_delegate_envelope`'s
/// fall-through arm returns non-objects verbatim) must not panic the fold, and
/// its own output must reach the caller.
#[test]
fn monitor_done_scalar_envelope_is_wrapped_not_panicked() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-scalar-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!("unauthorized"),
    )
    .unwrap();

    let result = call_monitor("d-scalar-0");
    assert_ne!(
        result.is_error,
        Some(true),
        "a scalar self-report is delivered, not an error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("envelope text");
    assert!(
        text.contains("delegate to `work` finished: unauthorized"),
        "the delegate's own output survives the fold: {text}",
    );
    assert!(
        text.contains("; target `work`: 5h"),
        "live usage still folds in around the wrapped result",
    );
    assert!(
        jobs::read("d-scalar-0").is_none(),
        "the delivered job is evicted"
    );
}

/// The claim owns the file the moment the wait resolves a `Done` record, so
/// a render panic cannot leave a second collectable copy: the old
/// evict-after-render ordering died with the double delivery, since the
/// render IS the delivery the claim serializes. The Ok arm pins the
/// eviction; the Err arm is a safety net no live panic seam can reach
/// (the fold wraps every non-object), and the ordering's live pin is the
/// claim itself — removing it reds the collect and hook tests. The pre-fix
/// scalar fold panic is the reason both arms assert against the store.
#[test]
fn monitor_done_claims_the_job_before_the_result_renders() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-keep-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!(42),
    )
    .unwrap();

    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call_monitor("d-keep-0")));
    match outcome {
        Ok(result) => {
            let text = result
                .content
                .first()
                .and_then(|c| c.as_text())
                .map(|t| t.text.clone())
                .expect("envelope text");
            assert!(
                text.contains("finished: 42"),
                "a numeric self-report survives the fold: {text}",
            );
            assert!(
                jobs::read("d-keep-0").is_none(),
                "the delivered job is evicted"
            );
        }
        Err(_) => {
            assert!(
                jobs::read("d-keep-0").is_none(),
                "a failed render leaves nothing collectable: the claim already owned the delivery"
            );
        }
    }
}

/// The done-arm renderer is pure of the job store: it renders without
/// evicting. The claim is what evicts, and it runs before the render, in
/// the wait — a renderer that evicted would destroy a refused record's
/// restored file.
#[test]
fn render_done_envelope_leaves_the_job_until_the_caller_evicts() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-render-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!("unauthorized"),
    )
    .unwrap();
    let record = jobs::read("d-render-0").expect("seeded job");

    let (blocks, is_error) = render_done_envelope("d-render-0", record, &DigestTracker::new());

    assert!(
        !is_error,
        "a scalar self-report renders as a delivery, not an error"
    );
    assert!(
        jobs::read("d-render-0").is_some(),
        "rendering never evicts; the claim does, before the render"
    );
    let text = blocks
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("block text");
    assert!(
        text.contains("delegate to `work` finished: unauthorized"),
        "the delegate's own output survives the fold: {text}",
    );
}

#[test]
fn monitor_batch_returns_one_result_per_id_in_order() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-b1-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "all done"}),
    )
    .unwrap();
    seed_running("d-b2-0", "work", now_ms());

    let result = call_monitor_batch(vec!["d-b1-0", "d-b2-0", "d-b3-0"]);
    assert_ne!(
        result.is_error,
        Some(true),
        "a batch with an absent id is not an error"
    );
    assert_eq!(
        result.content.len(),
        1,
        "the batch is a single content block"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "one line per requested id plus the one tail clause: {text}"
    );

    // The compact entry names the result file the claim just wrote: the path
    // is parsed back out of the reply, the file must exist and its bytes must
    // hash to the sha256 the entry carries.
    let (path, sha) = lines[0]
        .split_once("result written to ")
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split_once(" (sha256 "))
        .map(|(path, rest)| {
            let sha: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            (path.to_string(), sha)
        })
        .expect("a done entry names its result file and sha256");
    assert!(
        lines[0].starts_with("job `d-b1-0` finished: all done; result written to "),
        "a done id carries a compact entry, in the order given: {}",
        lines[0]
    );
    let body = std::fs::read(&path).expect("the named result file exists");
    let digest = sha2::Sha256::digest(&body);
    assert_eq!(
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        sha,
        "the entry's sha256 matches the file's bytes: {}",
        lines[0]
    );
    assert!(
        jobs::read("d-b1-0").is_none(),
        "a done job is evicted on batch fetch"
    );

    assert!(
        lines[1].starts_with("job `d-b2-0` running on `work`, elapsed"),
        "a running line names its id, state and elapsed: {text}",
    );
    assert!(
        jobs::read("d-b2-0").is_some(),
        "a running job is not evicted"
    );

    assert_eq!(
        lines[2], "job `d-b3-0` unknown",
        "an absent id is reported per-id, never dropped"
    );
    assert_eq!(
        lines[3], "1 unknown job id(s): use monitor without `job_ids` to list the existing jobs.",
        "the tail clause names the batch's unknown count once: {text}"
    );
}

/// One unknown id among real ones names its cause exactly once, as ONE
/// batch-level clause on the tail — and the unknown row itself stays bare,
/// because the cause is the batch's, not the row's.
#[test]
fn monitor_batch_names_an_unknown_cause_once_at_the_tail() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-cause-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "all done"}),
    )
    .unwrap();
    seed_running("d-cause-1", "work", now_ms());

    let result = call_monitor_batch(vec!["d-cause-0", "d-cause-1", "d-cause-2"]);
    assert_ne!(result.is_error, Some(true));
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    assert_eq!(
        text.matches("unknown job id(s): use monitor without `job_ids`")
            .count(),
        1,
        "the cause clause renders once for the whole batch: {text}",
    );
    assert!(
        text.ends_with(
            "1 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
        ),
        "the tail clause carries the batch's own count: {text}",
    );
    let row = text
        .lines()
        .find(|l| l.starts_with("job `d-cause-2`"))
        .expect("the unknown id has its row");
    assert_eq!(
        row, "job `d-cause-2` unknown",
        "a per-row unknown line carries no cause text: {row}"
    );
}

/// An all-unknown cap batch grows the reply by exactly the one tail clause:
/// 256 bare rows, no per-row cause text, one clause naming the count.
#[test]
fn monitor_batch_an_all_unknown_cap_batch_grows_by_exactly_one_clause() {
    let _home = HomeSandbox::new();
    let ids: Vec<String> = (0..256).map(|i| format!("d-none-{i}")).collect();
    let result = call_monitor_batch(ids.iter().map(String::as_str).collect());
    assert_ne!(
        result.is_error,
        Some(true),
        "an all-unknown batch is not an error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        257,
        "256 rows plus exactly one tail clause: {text}"
    );
    assert_eq!(
        text.matches("unknown job id(s): use monitor without `job_ids`")
            .count(),
        1,
        "one clause, however many ids the batch holds: {text}",
    );
    assert!(
        text.ends_with(
            "256 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
        ),
        "the clause names the full count: {text}",
    );
    for line in &lines[..256] {
        let (_, verdict) = line.split_once("` ").expect("a row opens `job `<id>`");
        assert_eq!(
            verdict, "unknown",
            "a per-row unknown line carries no cause text: {line}"
        );
    }
}

#[test]
fn monitor_batch_prose_is_one_block_with_one_line_per_job() {
    let _home = HomeSandbox::new();
    // The done result is multi-line on purpose: real delegate output wraps,
    // and a single-line fixture would let the line count pass for the wrong
    // reason. The first line only rides the reply; the second is the body's,
    // in the file the entry names.
    jobs::write_done_parts(
        "d-b1-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "line one\nline two"}),
    )
    .unwrap();
    // The running job carries a tail: it is the one thing in the running line
    // that adds a line of its own, so a tail-less fixture would pin the count
    // against the only shape that cannot break it.
    let spec = running_spec("d-b2-0", "work", now_ms());
    jobs::write_running(&spec).unwrap();
    jobs::write_heartbeat(&spec, now_ms(), "still compiling").unwrap();

    let result = call_monitor_batch(vec!["d-b1-0", "d-b2-0", "d-b3-0"]);
    assert_ne!(result.is_error, Some(true));
    assert_eq!(result.content.len(), 1, "prose is a single content block");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("prose text");
    assert!(
        serde_json::from_str::<serde_json::Value>(&text).is_err(),
        "the prose default must not be a JSON blob"
    );
    let lines: Vec<&str> = text.split('\n').collect();
    let named: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("job `"))
        .collect();
    assert_eq!(
        lines.len(),
        5,
        "three named job lines, the running job's own quoted tail line, and the \
         one unknown-count clause; a done result's body no longer wraps into the \
         reply — the entry names the file that holds it"
    );
    assert_eq!(
        lines[2], "    \"still compiling\"",
        "a tail rides its own indented line under its job",
    );
    assert_eq!(named.len(), 3, "one named line per job");
    assert!(
        named[0].starts_with("job `d-b1-0` finished: line one; result written to "),
        "a done entry names the first line and the result file: {named:?}"
    );
    assert!(
        named[1].starts_with("job `d-b2-0` running on `work`, elapsed"),
        "a running line names its id and state: {lines:?}"
    );
    assert_eq!(named[2], "job `d-b3-0` unknown");
}

/// A batch over finished jobs writes each envelope through the same result-file
/// writer `result: "file"` uses and replies one compact entry per job — status,
/// first line, path, sha256 — with the full body in the file. Seven oversized
/// envelopes were the shape that used to inline 78 KB into one reply, so the
/// entry cap is measured on the whole reply, not per row.
#[test]
fn a_batch_over_finished_jobs_writes_compact_result_files_and_names_first_lines() {
    let _home = HomeSandbox::new();
    let ids: Vec<String> = (0..7).map(|i| format!("d-mb7-{i}")).collect();
    for id in &ids {
        jobs::write_done_parts(
            id,
            "work",
            1,
            None,
            None,
            false,
            serde_json::json!({
                "profile": "work",
                "is_error": false,
                "result": format!("result line one {id}\nsecond line"),
            }),
        )
        .unwrap();
    }

    let result = call_monitor_batch(ids.iter().map(String::as_str).collect());
    assert_ne!(
        result.is_error,
        Some(true),
        "a batch over finished, healthy jobs is not an error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        7,
        "one compact line per finished job, nothing else: {text}"
    );
    assert!(
        text.len() < 4096,
        "the whole reply stays under 4 KB with seven entries: {} bytes",
        text.len()
    );

    for (i, id) in ids.iter().enumerate() {
        let line = lines[i];
        let needle = format!("job `{id}` finished: result line one {id}; result written to ");
        assert!(
            line.starts_with(&needle),
            "the entry names the status and the result's first line, then the file: {line}"
        );
        let (path, sha) = line
            .split_once("result written to ")
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split_once(" (sha256 "))
            .map(|(path, rest)| {
                let sha: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                (path.to_string(), sha)
            })
            .expect("the entry carries path and sha256");
        assert_eq!(sha.len(), 64, "the sha256 is the full hex digest: {line}");
        let body = std::fs::read(&path).expect("the result file exists");
        let mut hasher = sha2::Sha256::new();
        sha2::Digest::update(&mut hasher, &body);
        let digest: String = sha2::Digest::finalize(hasher)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            digest, sha,
            "the entry's sha256 matches the file's bytes: {line}"
        );
        let envelope: serde_json::Value =
            serde_json::from_slice(&body).expect("the file holds the folded envelope");
        assert_eq!(
            envelope["result"],
            format!("result line one {id}\nsecond line"),
            "the file holds the FULL envelope, both lines: {path}"
        );
        assert!(
            jobs::read(id).is_none(),
            "the job file is still evicted by its claim"
        );
    }
}

/// A result-file write that fails falls back to the inline envelope row, for
/// that job alone — the body is never lost and the batch's other jobs keep the
/// compact shape. A directory at the file's own path makes the atomic rename
/// inside `write_result_file` fail deterministically, with no permission games.
#[test]
fn a_batch_result_file_write_failure_falls_back_inline() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-mbfail-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "all done"}),
    )
    .unwrap();
    jobs::write_done_parts(
        "d-mbfail-1",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "fine"}),
    )
    .unwrap();
    let blocked = crate::profile::clauth_dir()
        .expect("clauth dir under the sandbox")
        .join("jobs")
        .join("results")
        .join("d-mbfail-0.txt");
    std::fs::create_dir_all(&blocked).expect("block the result path");

    let result = call_monitor_batch(vec!["d-mbfail-0", "d-mbfail-1"]);
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0], "job `d-mbfail-0` finished: all done",
        "the failed write falls back to the inline envelope row: {text}"
    );
    assert!(
        lines[1].starts_with("job `d-mbfail-1` finished: fine; result written to "),
        "the batch's healthy job keeps the compact shape: {text}"
    );
}

/// A one-id collect of a job whose result file already exists (the job was
/// spawned with `result: "file"`) answers with the path, sha256 and first line
/// instead of inlining the body that is already on disk. A job without a result
/// file keeps the inline reply unchanged.
#[test]
fn a_result_file_job_collected_by_one_id_answers_path_and_first_line() {
    let _home = HomeSandbox::new();
    let envelope = serde_json::json!({
        "profile": "work",
        "is_error": false,
        "result": "the answer",
    });
    jobs::write_done_parts("d-rf1-0", "work", 1, None, None, false, envelope.clone()).unwrap();
    write_result_file("d-rf1-0", &envelope).expect("seed the result file");
    jobs::write_done_parts("d-rf2-0", "work", 1, None, None, false, envelope).unwrap();

    let text = monitor_text("d-rf1-0");
    assert!(
        text.starts_with("result written to ") && text.contains("first line: the answer"),
        "the collect answers with the path and the first line: {text}"
    );

    let inline = monitor_text("d-rf2-0");
    assert!(
        inline.contains("delegate to `work` finished: the answer"),
        "a job with no result file keeps the inline reply: {inline}"
    );
}

/// A batch scan whose deadline passes mid-pass must resolve every id checked
/// A collect must never destroy what it came for. The Done TTL is measured from
/// the FINISH, and the sweep a collect runs reaps only orphaned `running` files
/// — a mint-anchored done sweep here deletes the salvage envelope of every
/// delegate that ran longer than that TTL, on the very next check, and tells the
/// caller to spend another window.
#[test]
fn a_collect_never_sweeps_the_envelope_it_came_for() {
    let _home = HomeSandbox::new();
    // Minted two hours ago, finalized a moment ago: the shape of any long run.
    let minted = now_ms() - 2 * 60 * 60 * 1000;
    jobs::write_done_parts(
        "d-salvage-0",
        "work",
        minted,
        None,
        None,
        false,
        serde_json::json!({
            "profile": "work",
            "is_error": true,
            "cancelled": true,
            "result": "delegate cancelled after 3600s",
            "partial_result": "the answer it had already written",
        }),
    )
    .unwrap();
    jobs::write_done_parts(
        "d-bystander-0",
        "work",
        minted,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "someone else's answer"}),
    )
    .unwrap();

    // A result that finished over the retention TTL ago is the case the two
    // sweeps disagree on: startup is entitled to reap it, a reader never is.
    // Its own stamp, aged past `DONE_TTL_MS` rather than riding `minted`: at the
    // day-long TTL a two-hour-old finish sits inside the window, where a reader
    // applying the done TTL would keep it anyway and the arm proves nothing.
    let late = now_ms() - jobs::DONE_TTL_MS - 1000;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("d-late-0.json"),
        format!(
            r#"{{"job_id":"d-late-0","profile":"work","state":"done","started_at":{late},
               "done_at":{late},"envelope":{{"result":"collected late"}}}}"#
        ),
    )
    .unwrap();

    // A check on an unrelated, absent id must not reap a bystander's result
    // either — the sweep runs before the read on every job-mode call.
    let _ = call_monitor("d-1-0");
    assert!(
        jobs::read("d-bystander-0").is_some(),
        "a check on one id must not destroy another job's result",
    );
    assert!(
        jobs::read("d-late-0").is_some(),
        "a reader never applies the done TTL: that is startup's call, and here it \
         would delete a result nobody has read yet",
    );

    let text = call_monitor("d-salvage-0")
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("envelope text");
    assert!(
        text.contains("the answer it had already written"),
        "the salvage envelope is delivered, not swept: {text}",
    );
}

#[test]
fn monitor_batch_failed_job_is_a_protocol_error() {
    let _home = HomeSandbox::new();
    jobs::write_done_parts(
        "d-fail-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": true, "result": "boom"}),
    )
    .unwrap();
    jobs::write_done_parts(
        "d-ok-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "fine"}),
    )
    .unwrap();

    let result = call_monitor_batch(vec!["d-fail-0", "d-ok-0"]);
    assert_eq!(
        result.is_error,
        Some(true),
        "any failed job makes the batch a protocol-level error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    assert!(
        text.contains("job `d-fail-0` failed: boom"),
        "the per-result verdict survives inside the content: {text}",
    );
    assert!(
        text.contains("job `d-ok-0` finished: fine"),
        "an ok result keeps its own verdict: {text}",
    );
    assert!(
        jobs::read("d-fail-0").is_none(),
        "a failed job is still evicted"
    );
    assert!(jobs::read("d-ok-0").is_none(), "an ok job is still evicted");

    jobs::write_done_parts(
        "d-ok2-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "fine"}),
    )
    .unwrap();
    let ok_only = call_monitor_batch(vec!["d-ok2-0"]);
    assert_eq!(
        ok_only.is_error,
        Some(false),
        "an all-ok batch is a protocol-level success"
    );
}

#[test]
fn monitor_batch_never_evicts_a_mismatched_stored_job_id() {
    let _home = HomeSandbox::new();
    // The unrelated file the stored `job_id` names: it must survive a fetch
    // of the mismatched file. With the pre-fix code the batch evicted by the
    // stored id, deleting whatever path the hand-written file pointed at.
    jobs::write_done_parts(
        "d-decoy-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "decoy"}),
    )
    .unwrap();
    // A hand-written job file whose stored `job_id` disagrees with its
    // filename, a shape `jobs::read` deserializes without complaint.
    let dir = jobs::jobs_dir().expect("jobs dir");
    let record = serde_json::json!({
        "job_id": "d-decoy-0",
        "profile": "work",
        "state": "done",
        "started_at": 1,
        "envelope": {"profile": "work", "is_error": false, "result": "stolen"},
    });
    std::fs::write(
        dir.join("d-mis-0.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    // A second, absent id forces the several-ids path; one id alone renders
    // through the single-job spelling.
    let result = call_monitor_batch(vec!["d-mis-0", "d-absent-0"]);
    assert_eq!(
        result.is_error,
        Some(false),
        "a delivered mismatched file is not an error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("results text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.get(1..3),
        Some(
            &[
                "job `d-absent-0` unknown",
                "1 unknown job id(s): use monitor without `job_ids` to list the existing jobs.",
            ][..]
        ),
        "the batch's one unknown-count clause stays on the tail: {text}",
    );
    let (path, sha) = lines
        .first()
        .and_then(|l| l.split_once("result written to "))
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split_once(" (sha256 "))
        .map(|(path, rest)| {
            let sha: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            (path.to_string(), sha)
        })
        .expect("the mismatched result is reported under the caller-supplied id");
    assert!(
        std::path::Path::new(&path).ends_with(
            std::path::Path::new("jobs")
                .join("results")
                .join("d-mis-0.txt")
        ),
        "the result file is keyed by the id the job was collected under, never \
         the record's stored id: {path}"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("the result file exists"))
            .expect("the envelope lands in the file intact");
    assert_eq!(body["result"], "stolen", "the envelope is intact: {body}");
    assert_eq!(sha.len(), 64, "the entry carries the full sha256: {sha}");
    assert!(
        !crate::profile::clauth_dir()
            .unwrap()
            .join("jobs")
            .join("results")
            .join("d-decoy-0.txt")
            .exists(),
        "the stored id's own result file is never written from a mismatched record"
    );
    assert!(
        jobs::read("d-decoy-0").is_some(),
        "the file the stored id names is never evicted"
    );
    assert!(
        jobs::read("d-mis-0").is_some(),
        "the mismatched file itself is not evicted"
    );
}

/// The one-id collect used to evict a mismatched hand-written record
/// unconditionally while the batch arm's self-report guard spared it. The
/// claim made both arms one rule: a refused record renders and its file
/// stays, eviction keeps following the stored id.
#[test]
fn monitor_one_renders_a_mismatched_stored_id_without_evicting() {
    let _home = HomeSandbox::new();
    let dir = jobs::jobs_dir().expect("jobs dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("d-mis-1.json"),
        serde_json::json!({
            "job_id": "d-other-1",
            "profile": "work",
            "state": "done",
            "started_at": 1,
            "envelope": {"profile": "work", "is_error": false, "result": "stolen"},
        })
        .to_string(),
    )
    .unwrap();

    let text = monitor_text("d-mis-1");
    assert!(
        text.contains("finished: stolen"),
        "the record renders under the caller's id: {text}"
    );
    assert!(
        jobs::read("d-mis-1").is_some(),
        "the refused record was renamed back, never evicted"
    );
}

#[test]
fn monitor_batch_refuses_over_cap_and_empty_list() {
    let _home = HomeSandbox::new();
    let over = call_monitor_args(MonitorArgs {
        job_ids: Some((0..257).map(|i| format!("d-{i}")).collect()),
        cancel: None,
    });
    assert_eq!(over.is_error, Some(true), "a list over the cap is refused");
    // Moved with the fix clause (placement rule 4's corollary): the refusal is the only
    // place the lesson lives, so the pin holds the whole sentence and a
    // dropped fix clause reds here instead of passing on the ceiling alone.
    assert_eq!(
        over.content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("refusal text"),
        "error: `job_ids` capped at 256 ids; got 257 — split the ids across calls of 256 or fewer"
    );

    // An empty `job_ids` is job mode with no ids, not the listing mode:
    // omitting the parameter entirely is what asks for the listing.
    let empty = call_monitor_args(MonitorArgs {
        job_ids: Some(Vec::new()),
        cancel: None,
    });
    assert_eq!(empty.is_error, Some(true), "an empty list is refused");
    assert_eq!(
        empty
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("refusal text"),
        "error: `job_ids` is empty: name at least one job_id"
    );
}

/// The one-id spelling, pinned verbatim: a several-ids caller must never change
/// what an existing one-id caller sees. The done arm is byte-identical to the
/// pre-merge tool; the unknown arm deliberately is not — it keeps the pre-merge
/// lead and id and appends the cause, which `unknown job_id` alone never
/// carried.
#[test]
fn monitor_single_spelling_keeps_the_pre_merge_done_bytes_and_names_its_unknown_cause() {
    let _home = HomeSandbox::new();

    let unknown = call_monitor("d-pin-unknown-0");
    assert_eq!(unknown.is_error, Some(true));
    // The lead and the id are the pre-merge bytes; what follows is the named
    // cause, which `unknown job_id` alone never carried.
    assert_eq!(
        unknown
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("refusal text"),
        "error: unknown job_id: d-pin-unknown-0 — clauth never minted it (a real id reads \
         `d-<base36-ms>-<pid>-<counter>`); check the id `delegate` handed back"
    );

    jobs::write_done_parts(
        "d-pin-done-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "all done"}),
    )
    .unwrap();
    let done = call_monitor("d-pin-done-0");
    assert_eq!(
        done.content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("done text"),
        "delegate to `work` finished: all done; target `work`: 5h unknown, 7d unknown"
    );
}

/// Every non-object envelope shape folds without panicking and keeps the
/// delegate's own output verbatim under `result`.
#[test]
fn fold_delegate_live_usage_wraps_non_objects_and_folds_objects() {
    let _home = HomeSandbox::new();
    let digest = DigestTracker::new();
    for scalar in [
        serde_json::json!("unauthorized"),
        serde_json::json!(42),
        serde_json::json!(true),
        serde_json::json!([1, 2]),
    ] {
        let folded = fold_delegate_live_usage(
            scalar.clone(),
            &crate::profile::ProfileName::from("work"),
            delegate_call_endpoint("work", &HashMap::new()),
            None,
            0,
            DigestMode::Report(&digest),
        );
        let obj = folded.as_object().expect("a folded envelope is an object");
        assert_eq!(
            obj.get("result"),
            Some(&scalar),
            "the delegate's own output survives the fold verbatim"
        );
        assert!(obj.get("live_usage").is_some(), "live usage folds in");
    }

    // An object envelope folds in place and keeps its own fields.
    let folded = fold_delegate_live_usage(
        serde_json::json!({"profile": "work", "is_error": false, "result": "all done"}),
        &crate::profile::ProfileName::from("work"),
        delegate_call_endpoint("work", &HashMap::new()),
        None,
        0,
        DigestMode::Report(&digest),
    );
    assert_eq!(folded["result"], "all done");
    assert_eq!(folded["live_usage"]["profile"], "work");
    assert!(
        folded.get("is_error").is_some(),
        "the envelope's own fields survive"
    );
}

/// Finding 9: the MCP server runs no scheduler, so with no daemon its cache is
/// arbitrarily old — and every figure it reported was undated, which is a
/// routing decision made on a number of unknown age. A folded figure now carries
/// how old it is, and one past any refresh cadence still carries its number
/// rather than being dropped for a `unknown` that reads as a lost account.
#[test]
fn a_folded_live_usage_clause_dates_the_figure_it_carries() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    // The age rides the BODY's fetch stamp, so the fixture ages the stamp. The
    // file's mtime is deliberately left at now: a surface reading it would date
    // both legs of this test `just now`.
    let seed = |secs_ago: u64| {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("work"),
            USAGE_CACHE_FILE,
            &UsageInfo {
                five_hour: Some(crate::usage::UsageWindow {
                    utilization: 12.0,
                    resets_at: None,
                }),
                fetched_at: Some(crate::usage::now_ms() - secs_ago * 1000),
                ..Default::default()
            },
        );
    };

    // 300 lands the figure on a 60s plateau: `humanize_duration` spells `5m` for
    // 300..=359s, so the pin holds whatever the real gap between this stamp
    // and the render's own `now` does to the floored second. 300 is well
    // under `STALE_AFTER_MS` (2h), so this is still the fresh arm.
    seed(300);
    let fresh = render::delegate_prose(&fold_delegate_live_usage(
        serde_json::json!({"is_error": false, "result": "ok"}),
        &crate::profile::ProfileName::from("work"),
        delegate_call_endpoint("work", &HashMap::new()),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        fresh.contains("target `work`: 5h 12% used, 7d unknown (cached 5m ago)"),
        "the figure names the age of the cache it came from: {fresh}",
    );

    // Past the longest gap a live scheduler can leave (interval ceiling plus the
    // widen-only backoff ceiling, doubled for the fetch's own latency), so
    // nothing is maintaining this figure — and it still carries its number.
    seed(3 * 60 * 60);
    let stale = render::delegate_prose(&fold_delegate_live_usage(
        serde_json::json!({"is_error": false, "result": "ok"}),
        &crate::profile::ProfileName::from("work"),
        delegate_call_endpoint("work", &HashMap::new()),
        None,
        0,
        DigestMode::Skip,
    ));
    assert!(
        stale.contains("5h 12% used, 7d unknown (cached 3h 0m ago, stale)"),
        "a stale figure is dated and marked, never suppressed: {stale}",
    );
}

/// Every non-object payload folds without panicking and keeps the caller's
/// payload verbatim under `result`.
#[test]
fn fold_active_live_usage_wraps_non_objects_and_folds_objects() {
    let _home = HomeSandbox::new();
    let config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    let digest = DigestTracker::new();
    for scalar in [
        serde_json::json!("oops"),
        serde_json::json!(42),
        serde_json::json!([1, 2]),
    ] {
        let folded = fold_active_live_usage(scalar.clone(), &config, DigestMode::Report(&digest));
        let obj = folded.as_object().expect("a folded payload is an object");
        assert_eq!(
            obj.get("result"),
            Some(&scalar),
            "the caller's payload survives the fold verbatim"
        );
        assert!(obj.get("live_usage").is_some(), "live usage folds in");
    }

    // An object payload folds in place and keeps its own fields.
    let folded = fold_active_live_usage(
        serde_json::json!({"ok": true, "previous": "a", "active": "b"}),
        &config,
        DigestMode::Report(&digest),
    );
    assert_eq!(folded["ok"], true);
    assert_eq!(folded["previous"], "a");
    assert!(
        folded.get("live_usage").is_some(),
        "the payload's own fields survive"
    );
}

#[test]
fn background_depth_guard_refuses_without_writing_job() {
    let _home = HomeSandbox::new();
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by HOME_TEST_LOCK (held by the sandbox),
    // restored unconditionally below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "1") };

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt.block_on(async {
        server
            .delegate_with(
                DelegateArgs {
                    profiles: Some(vec!["any".to_string()]),
                    prompt: Some("hello".to_string()),
                    model: None,
                    cwd: None,
                    env: None,
                    args: None,
                    session_id: None,
                    subagent_type: None,
                    allowed_tools: None,
                    permission_mode: None,
                    result: None,
                    isolated: None,
                    background: Some(true),
                },
                ProgressSink::none(),
            )
            .await
    });

    // SAFETY: restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }

    let result = result.expect("delegate returns a tool result, never a transport error");
    assert_eq!(
        result.is_error,
        Some(true),
        "depth-1 background delegate refuses"
    );
    let job_count = jobs::jobs_dir()
        .ok()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(
        job_count, 0,
        "a refused background delegate writes no job file"
    );
}

// `parse_delegate_envelope` normalizes whatever `claude` writes to stdout down to
// the single terminal result object. The regression that motivated it: a caller's
// `--verbose` flips `--output-format json` to the full transcript ARRAY, which
// parsed cleanly and got stored/dumped verbatim (~900K of per-token + tool-io
// events for a multi-minute run) instead of the ~1K envelope.

#[test]
fn parse_envelope_passes_plain_json_object_through() {
    let stdout = r#"{"type":"result","is_error":false,"result":"ok","total_cost_usd":0.01}"#;
    let env = super::parse_delegate_envelope(stdout).expect("plain object parses");
    assert_eq!(env["result"], "ok");
    assert_eq!(env["is_error"], false);
}

#[test]
fn parse_envelope_collapses_verbose_transcript_array() {
    // `--output-format json --verbose`: a leading 10KB+ `system` event, an
    // `assistant` turn, then the terminal `result`. Only the result must survive.
    let stdout = r#"[
        {"type":"system","subtype":"init","blob":"AAAAAAAAAAAAAAAAAAAA"},
        {"type":"assistant","message":{"content":[{"type":"thinking","thinking":"x"}]}},
        {"type":"result","is_error":false,"result":"final report","total_cost_usd":0.5}
    ]"#;
    let env = super::parse_delegate_envelope(stdout).expect("array collapses");
    assert!(
        env.is_object(),
        "envelope is the result object, not the array"
    );
    assert_eq!(env["result"], "final report");
    assert!(env.get("blob").is_none(), "transcript noise is dropped");
    assert!(env.get("thinking").is_none());
}

#[test]
fn parse_envelope_recovers_result_from_ndjson_stream() {
    // `--output-format stream-json`: newline-delimited events, not a single value.
    let stdout = "{\"type\":\"system\",\"subtype\":\"thinking_tokens\",\"estimated_tokens\":1}\n\
                  {\"type\":\"assistant\"}\n\
                  {\"type\":\"result\",\"is_error\":false,\"result\":\"streamed\"}";
    let env = super::parse_delegate_envelope(stdout).expect("ndjson recovers result");
    assert_eq!(env["result"], "streamed");
}

#[test]
fn parse_envelope_errors_on_unparseable_output() {
    let err = super::parse_delegate_envelope("not json at all").expect_err("garbage is an error");
    assert!(err.contains("failed to parse claude output"));
}

/// Structural pin: the `session_id` description must name the split (`cwd`
/// travels, `env` does not), so a future change that carries the spawn's env
/// forward must also edit the description, and dropping the disclosure reds. A
/// wording rewrite stays free.
#[test]
fn the_session_id_description_discloses_the_env_split() {
    let tools = ClauthServer::new().tool_router.list_all();
    let delegate = tools
        .iter()
        .find(|t| t.name == "delegate")
        .expect("delegate tool is registered");
    let props = delegate.input_schema["properties"]
        .as_object()
        .expect("the schema carries its parameters");
    let text = props["session_id"]["description"]
        .as_str()
        .expect("every parameter carries a description");
    assert!(
        text.contains("env") && text.contains("does not travel"),
        "`session_id` must disclose that `env` does not travel: {text}",
    );
}

#[test]
fn a_pinned_output_format_is_recognized_in_both_spellings() {
    assert!(super::sets_output_format(&[
        "--output-format".to_string(),
        "json".to_string()
    ]));
    assert!(super::sets_output_format(&[
        "--output-format=stream-json".to_string()
    ]));
    assert!(!super::sets_output_format(&[
        "--verbose".to_string(),
        "--model".to_string(),
        "haiku".to_string()
    ]));
}

// ── streamed-output capture + salvage ────────────────────────────────────────

/// One NDJSON event per line, in the order a real `claude -p --output-format
/// stream-json --verbose --include-partial-messages` emits them: a thinking
/// delta, then the deltas of a text block, then the completed `assistant`
/// message carrying that same text, then the terminal envelope.
const STREAM: &str = concat!(
    r#"{"type":"system","subtype":"init","session_id":"s1","blob":"AAAAAAAAAAAA"}"#,
    "\n",
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"weighing it"}}}"#,
    "\n",
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"al"}}}"#,
    "\n",
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"pha"}}}"#,
    "\n",
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"alpha"}]}}"#,
    "\n",
    r#"{"type":"result","is_error":false,"result":"final report","total_cost_usd":0.5}"#,
    "\n",
    // A Stop hook fires after the envelope, so the terminal result is not
    // reliably the last line on the wire.
    r#"{"type":"system","subtype":"hook_response","hook_event":"Stop","exit_code":0}"#,
    "\n",
);

#[test]
fn a_finished_stream_yields_only_its_terminal_envelope() {
    let mut capture = super::StreamCapture::default();
    for line in STREAM.lines() {
        capture.push_line(line);
    }
    let envelope = super::parse_delegate_envelope(capture.envelope_src()).expect("result parses");
    assert_eq!(envelope["result"], "final report");
    assert!(
        envelope.get("blob").is_none(),
        "transcript noise never reaches the caller"
    );
}

/// The deltas and the completed block carry the same text. Counting both would
/// hand a killed delegate's salvage back doubled.
#[test]
fn streamed_deltas_are_not_counted_twice_against_their_own_block() {
    let mut capture = super::StreamCapture::default();
    for line in STREAM.lines() {
        capture.push_line(line);
    }
    assert_eq!(capture.partial_text(), "alpha");
}

/// Claude Code finds a session only under its own workspace, so a `cwd` that
/// disagrees is refused by name instead of spawning where the transcript is
/// invisible. Both sides canonicalize: one spelling of a path is still that path,
/// which is not academic on macOS, where a tempdir's `/var` is a symlink to
/// `/private/var`.
#[test]
fn a_resume_refuses_a_cwd_that_is_not_the_recorded_workspace() {
    let home = HomeSandbox::new();
    let workspace = home.home().join("ws");
    let elsewhere = home.home().join("other");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::create_dir_all(&elsewhere).expect("other dir");

    super::check_resume_cwd(workspace.to_str().expect("utf8"), &workspace)
        .expect("the recorded workspace agrees with itself");
    let respelled = workspace.join("..").join("ws");
    super::check_resume_cwd(respelled.to_str().expect("utf8"), &workspace)
        .expect("another spelling of one directory is not another directory");

    let err = super::check_resume_cwd(elsewhere.to_str().expect("utf8"), &workspace)
        .expect_err("a different directory is refused");
    assert!(
        err.contains("not the workspace"),
        "the refusal names what went wrong: {err}"
    );
}

#[test]
fn a_resume_refuses_the_cli_only_latest_shorthand() {
    let err = super::resolve_resume_workspace("latest").expect_err("latest is refused");
    assert!(
        err.contains("exact session id"),
        "a delegate resuming whatever ran last would spend a window on an unrelated session: {err}"
    );
}

/// The stream is the only source for these two on a run that never reached its
/// terminal envelope.
#[test]
fn the_capture_keeps_the_session_id_and_the_newest_throttle_line() {
    let mut capture = super::StreamCapture::default();
    capture.push_line(r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
    capture.push_line(
        r#"{"type":"rate_limit_event","session_id":"s1","rate_limit_info":{"status":"allowed"}}"#,
    );
    capture.push_line(
        r#"{"type":"rate_limit_event","session_id":"s1","rate_limit_info":{"status":"rejected"}}"#,
    );
    assert_eq!(capture.session_id.as_deref(), Some("s1"));
    let throttle = capture.rate_limit_line.as_deref().expect("throttle line");
    assert!(
        throttle.contains("rejected"),
        "the newest throttle line is the one that describes now: {throttle}"
    );
    assert!(
        !capture.envelope_src().contains("rate_limit_event"),
        "a throttle line is not a terminal envelope"
    );
}

/// Salvage is bounded, and the tail is what's kept: the newest text is the part
/// closest to a usable answer.
#[test]
fn salvaged_text_keeps_its_tail_on_a_char_boundary() {
    let mut s = "ä".repeat(40); // 80 bytes, 2 per char
    super::keep_tail(&mut s, 15);
    assert_eq!(s.chars().count(), 7, "clipped to whole chars under the cap");
    assert!(s.chars().all(|c| c == 'ä'));
}

/// A reader that hands back one line per `read` call, sleeping the matching gap
/// first, so a throttle test drives a real clock instead of a fake one.
struct PacedReader {
    lines: std::collections::VecDeque<(std::time::Duration, &'static str)>,
}

impl std::io::Read for PacedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some((gap, line)) = self.lines.pop_front() else {
            return Ok(0);
        };
        std::thread::sleep(gap);
        let bytes = line.as_bytes();
        assert!(bytes.len() <= buf.len(), "fixture line fits one read");
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

/// The heartbeat throttle lives in `read_stdout` so it is testable in one place
/// and the sink stays a pure "write this now" callback. Every job write is an
/// atomic tmp+rename and token deltas arrive at tens per second, so a burst
/// inside one interval must cost exactly one write.
#[test]
fn the_stdout_reader_throttles_the_heartbeat_sink() {
    let delta = |text: &str| {
        format!(
            r#"{{"type":"stream_event","event":{{"delta":{{"type":"text_delta","text":"{text}"}}}}}}"#
        )
    };
    // Leaked so the fixture lines outlive the reader without a lifetime param;
    // four in one burst, then one past the interval.
    let burst: &'static str = Box::leak(format!("{}\n", delta("a")).into_boxed_str());
    let late: &'static str = Box::leak(format!("{}\n", delta("b")).into_boxed_str());
    let zero = std::time::Duration::ZERO;
    let past = super::HEARTBEAT_INTERVAL + std::time::Duration::from_millis(100);
    let reader = PacedReader {
        lines: [
            (zero, burst),
            (zero, burst),
            (zero, burst),
            (zero, burst),
            (past, late),
        ]
        .into_iter()
        .collect(),
    };

    let capture = std::sync::Arc::new(std::sync::Mutex::new(super::StreamCapture::default()));
    let mut beats: Vec<String> = Vec::new();
    let mut sink = |tail: String, _session: Option<String>| {
        beats.push(tail);
    };
    super::read_stdout(reader, true, &capture, Some(&mut sink));

    assert_eq!(
        beats.len(),
        2,
        "four lines inside one interval cost one write, the line past it a second: {beats:?}",
    );
    assert_eq!(beats[0], "a", "the first line beats immediately");
    assert_eq!(
        beats[1], "aaaab",
        "the second beat carries everything read since"
    );
}

/// A crashed run's record carries the resume handle: the reader captures the
/// child's session id off the first streamed event that names one, and the
/// heartbeat writer stamps it onto the running record — so what a killed server
/// left on disk is the same value a salvage envelope would hand a caller for
/// `delegate({resume})`. Driven through the production pair (`read_stdout`'s
/// capture plus the jobs writer), never a hand-built record.
#[test]
fn a_streamed_session_id_round_trips_through_the_running_record() {
    let _home = HomeSandbox::new();
    let started_at = now_ms();
    let spec = running_spec("d-stream-0", "work", started_at);
    jobs::write_running(&spec).unwrap();
    assert_eq!(
        jobs::read("d-stream-0").expect("record").session_id,
        None,
        "the mint precedes the first event, so it carries no session id yet",
    );

    // The stream's first event names the session, the same shape a real
    // `system/init` event carries; the id is a real session id's shape.
    let stream = concat!(
        r#"{"type":"system","subtype":"init","session_id":"28d9c6c3-84c4-4b64-9c0e-31f3ad85dd28"}"#,
        "\n",
        r#"{"type":"stream_event","session_id":"28d9c6c3-84c4-4b64-9c0e-31f3ad85dd28","event":{"delta":{"type":"text_delta","text":"thinking"}}}"#,
        "\n",
    );
    let capture = std::sync::Arc::new(std::sync::Mutex::new(super::StreamCapture::default()));
    let mut sink = |tail: String, session: Option<String>| {
        // The production beat: what `run_delegate`'s reader thread writes on
        // every throttle slice.
        let _ = jobs::write_heartbeat_with_session(&spec, now_ms(), &tail, session.as_deref());
    };
    super::read_stdout(
        std::io::Cursor::new(stream.as_bytes()),
        true,
        &capture,
        Some(&mut sink),
    );

    let id = capture
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session_id
        .clone()
        .expect("the stream named a session");
    let record = jobs::read("d-stream-0").expect("record");
    assert_eq!(
        record.session_id.as_deref(),
        Some(id.as_str()),
        "the running record carries the exact value the capture held — the one \
         `delegate({{resume}})` accepts, byte for byte",
    );
}

/// The production beat is the wiring the round-trip test above mirrors: the
/// reader thread's heartbeat must write the session id its capture holds, or a
/// crashed run's record carries no resume handle however well the store
/// round-trips a value handed it directly. The closure lives inside
/// `run_delegate`; the pin is a source scan, the same mechanism the
/// capture-take guarantee uses.
#[test]
fn the_production_heartbeat_passes_the_captured_session_id() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn run_delegate(")
        .expect("run_delegate is defined")
        .1;
    let beat = body
        .split_once("let mut beat = |tail: String, session: Option<String>| {")
        .expect("the heartbeat closure exists")
        .1
        .split_once("read_stdout(h, streaming, &capture")
        .expect("the beat closure ends at the reader spawn")
        .0;
    assert!(
        beat.contains("handoff.heartbeat"),
        "the production beat is `Handoff::heartbeat`, the one writer the \
         counter-based finalize serializes against: {beat}",
    );
    assert!(
        beat.contains("session.as_deref()"),
        "and passes the value the capture held: {beat}",
    );
}

/// The sinkless arm is the purity seam this test needs, never a shape a
/// server-produced delegate takes: every run passes a sink, and a run beats
/// once it OWNS a record. Passing `None` here keeps `read_stdout` pure under
/// test, the same rule `read_stdout`'s own doc states for the sink.
#[test]
fn a_sinkless_reader_never_beats() {
    let capture = std::sync::Arc::new(std::sync::Mutex::new(super::StreamCapture::default()));
    super::read_stdout(
        std::io::Cursor::new(STREAM.as_bytes()),
        true,
        &capture,
        None,
    );
    assert_eq!(
        capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .partial_text(),
        "alpha"
    );
}

/// A current-thread runtime with a PAUSED clock: both the ticker's sleep and the
/// stand-in delegate's are tokio timers, so the runtime advances to each in turn
/// and the schedule is exact rather than raced against a real one.
fn paused_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("runtime")
}

/// A blocking `delegate` sent no progress at all, which only survived because a
/// wall clock capped every run under Claude Code's 30-minute stdio idle abort.
/// With a streaming run given no wall clock, a run past that abort is expected,
/// and the call would die while the child kept spending the target's window. So
/// the wait re-anchors the client's idle clock itself, on the same throttle
/// `monitor`'s waits use.
#[test]
fn a_blocking_delegate_ticks_progress_on_the_heartbeat_throttle() {
    let rt = paused_rt();
    let ticks = rt.block_on(async {
        let handle = tokio::spawn(async {
            tokio::time::sleep(super::HEARTBEAT_INTERVAL * 3 + Duration::from_secs(1)).await;
            "envelope"
        });
        let ct = tokio_util::sync::CancellationToken::new();
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_ticking(
            handle,
            &ct,
            || unreachable!("nothing is abandoned here"),
            async |elapsed: Duration| {
                ticks.push(elapsed.as_secs());
            },
        )
        .await
        .expect("the delegate task joins");
        assert_eq!(
            joined,
            super::Joined::Ran {
                value: "envelope",
                abandoned: false
            },
            "the run's own result still comes back"
        );
        ticks
    });
    assert_eq!(
        ticks,
        vec![2, 4, 6],
        "one tick per HEARTBEAT_INTERVAL for as long as the run takes, and none after it lands",
    );
}

/// A cancelled request stops the ticking — nothing is listening on a request id
/// the client has abandoned. With nothing to hand off — most often because no
/// child exists yet, so the window was never spent and the run is being stopped
/// instead — the join is STILL awaited: rmcp awaits the handler bare, so nothing
/// else would ever read what comes back.
#[test]
fn a_cancelled_blocking_delegate_with_nothing_to_hand_off_still_waits_for_its_child() {
    let rt = paused_rt();
    let ticks = rt.block_on(async {
        let handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(11)).await;
            "envelope"
        });
        let ct = tokio_util::sync::CancellationToken::new();
        let firing = ct.clone();
        tokio::spawn(async move {
            // Off the throttle's own beat, so the two cannot tie.
            tokio::time::sleep(Duration::from_secs(5)).await;
            firing.cancel();
        });
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_ticking(
            handle,
            &ct,
            || super::Abandoned::Kept,
            async |elapsed: Duration| {
                ticks.push(elapsed.as_secs());
            },
        )
        .await
        .expect("a cancelled call still joins its task rather than aborting it");
        assert_eq!(
            joined,
            super::Joined::Ran {
                value: "envelope",
                abandoned: true,
            },
            "the run is awaited to completion, not dropped at the cancel — and \
             the result is flagged as reached AFTER the caller left, so the \
             reply built from it consumes nothing it cannot deliver",
        );
        ticks
    });
    assert_eq!(
        ticks,
        vec![2, 4],
        "every beat before the cancel fires, and none after",
    );
}

/// The other side of the same cancel: a run with a child already spending is
/// handed off to a job file, and the wait ends THERE rather than sitting out a
/// run whose result now lands on disk. Before this, the handler awaited a join
/// nobody would read and the envelope died with the request.
#[test]
fn an_abandoned_blocking_wait_ends_the_moment_its_run_is_handed_off() {
    let rt = paused_rt();
    let (joined, ticks, elapsed) = rt.block_on(async {
        let started = tokio::time::Instant::now();
        let handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
            "envelope"
        });
        let ct = tokio_util::sync::CancellationToken::new();
        let firing = ct.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            firing.cancel();
        });
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_ticking(
            handle,
            &ct,
            || super::Abandoned::HandedOff("d-900000-0".to_string()),
            async |elapsed: Duration| {
                ticks.push(elapsed.as_secs());
            },
        )
        .await
        .expect("a hand-off is not a join error");
        (joined, ticks, started.elapsed())
    });
    assert_eq!(
        joined,
        super::Joined::HandedOff("d-900000-0".to_string()),
        "the wait reports the id the run continues under",
    );
    assert_eq!(
        elapsed,
        Duration::from_secs(5),
        "and returns at the cancel, not at the run's own end",
    );
    assert_eq!(ticks, vec![2, 4], "the ticking stops with the caller");
}

/// The multi-account sibling of the heartbeat-throttle test: N blocking runs
/// share one ticker, so the call still re-anchors the client's idle clock on
/// the same throttle while it waits for all of them.
#[test]
fn a_blocking_fanout_ticks_progress_on_the_heartbeat_throttle() {
    let rt = paused_rt();
    let ticks = rt.block_on(async {
        let handles = vec![
            tokio::spawn(async {
                tokio::time::sleep(super::HEARTBEAT_INTERVAL * 3 + Duration::from_secs(1)).await;
                "a"
            }),
            tokio::spawn(async {
                tokio::time::sleep(super::HEARTBEAT_INTERVAL * 3 + Duration::from_secs(1)).await;
                "b"
            }),
        ];
        let ct = tokio_util::sync::CancellationToken::new();
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_all_ticking(
            handles,
            &ct,
            || unreachable!("nothing is abandoned here"),
            async |elapsed: Duration| {
                ticks.push(elapsed.as_secs());
            },
        )
        .await;
        let super::JoinedAll::Ran { values, abandoned } = joined else {
            panic!("the fan-out lands, it does not hand off");
        };
        assert_eq!(values.len(), 2, "each member's own result comes back");
        assert!(
            matches!(&values[0], Ok("a")),
            "the first member keeps its result in caller order: {values:?}",
        );
        assert!(
            matches!(&values[1], Ok("b")),
            "the second member keeps its result in caller order: {values:?}",
        );
        assert!(!abandoned, "nothing was abandoned");
        ticks
    });
    assert_eq!(
        ticks,
        vec![2, 4, 6],
        "one tick per HEARTBEAT_INTERVAL for as long as the fan-out takes, and none after it lands",
    );
}

/// A cancelled fan-out with nothing to hand off (every member stopped or
/// already landed) keeps joining: rmcp awaits the handler bare, and the
/// results are real even if the reply built from them is never sent.
#[test]
fn a_cancelled_blocking_fanout_with_nothing_to_hand_off_still_waits_for_every_child() {
    let rt = paused_rt();
    let ticks = rt.block_on(async {
        let handles = vec![
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(11)).await;
                "a"
            }),
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(11)).await;
                "b"
            }),
        ];
        let ct = tokio_util::sync::CancellationToken::new();
        let firing = ct.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            firing.cancel();
        });
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_all_ticking(handles, &ct, Vec::new, async |elapsed: Duration| {
            ticks.push(elapsed.as_secs());
        })
        .await;
        let super::JoinedAll::Ran { values, abandoned } = joined else {
            panic!("a cancelled fan-out with nothing to hand off still joins");
        };
        assert_eq!(values.len(), 2, "every child is awaited to completion");
        assert!(
            matches!(&values[0], Ok("a")),
            "the first child's result is kept: {values:?}",
        );
        assert!(
            matches!(&values[1], Ok("b")),
            "the second child's result is kept: {values:?}",
        );
        assert!(
            abandoned,
            "the set is flagged as reached after the caller left",
        );
        ticks
    });
    assert_eq!(
        ticks,
        vec![2, 4],
        "every beat before the cancel fires, and none after",
    );
}

/// The fan-out side of the hand-off: when the caller goes away, every member
/// still spending is handed off to its own job file and the wait ends at the
/// cancel rather than sitting out N runs whose results now land on disk. The
/// closure is the real one, each collected member is checked against the job
/// file it minted, and one member reaches `finalize` inside the abandon window
/// so the collected id is proven to survive a run that lands after its hand-off.
#[test]
fn an_abandoned_blocking_fanout_hands_every_member_off() {
    let home = crate::testutil::HomeSandbox::new();
    let rt = paused_rt();
    let (joined, ticks, elapsed) = rt.block_on(async {
        let started = tokio::time::Instant::now();
        let names = vec!["solo".to_string(), "vendor".to_string()];
        let starts = vec![900_000u64, 900_001u64];
        let handoffs: Vec<std::sync::Arc<super::Handoff>> = names
            .iter()
            .zip(&starts)
            .map(|(name, started_at)| {
                let handoff = super::Handoff::blocking(super::MintSpec {
                    profile: name.clone(),
                    started_at: *started_at,
                    endpoint: None,
                    provider: None,
                    isolation: Isolation::Shared,
                    origin: super::DelegateOrigin::default(),
                });
                handoff.mark_spawned();
                handoff
            })
            .collect();
        let handles = vec![
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(600)).await;
                "a"
            }),
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(600)).await;
                "b"
            }),
        ];
        let ct = tokio_util::sync::CancellationToken::new();
        let firing = ct.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            firing.cancel();
        });
        let mut ticks: Vec<u64> = Vec::new();
        let joined = super::join_all_ticking(
            handles,
            &ct,
            || {
                let members = super::hand_off_members(&names, &handoffs, &starts);
                // The solo member's run lands right after its hand-off, moving
                // it to `Finished` before the reply reads anything.
                handoffs[0].finalize(&serde_json::json!({ "result": "done" }));
                assert!(
                    handoffs[0].spec().is_none(),
                    "the finalized member reached Finished",
                );
                members
            },
            async |elapsed: Duration| {
                ticks.push(elapsed.as_secs());
            },
        )
        .await;
        (joined, ticks, started.elapsed())
    });
    let super::JoinedAll::HandedOff(members) = joined else {
        panic!("the fan-out hands every member off, it does not land");
    };
    assert_eq!(members.len(), 2, "every member is handed off");
    for member in &members {
        let expected_start = match member.profile.as_str() {
            "solo" => 900_000,
            "vendor" => 900_001,
            other => panic!("unexpected member profile {other}"),
        };
        assert_eq!(
            member.started_at, expected_start,
            "the member's start time travels with its account",
        );
        assert_eq!(
            job_id_minted_at(&member.job_id),
            Some(expected_start),
            "the job id is minted from its own member's start time: {}",
            member.job_id,
        );
        let job_file = home
            .home()
            .join(".clauth/jobs")
            .join(format!("{}.json", member.job_id));
        assert!(
            job_file.exists(),
            "the collected id names a job file that actually landed: {}",
            member.job_id,
        );
    }
    assert_eq!(
        elapsed,
        Duration::from_secs(5),
        "and returns at the cancel, not at the runs' own end",
    );
    assert_eq!(ticks, vec![2, 4], "the ticking stops with the caller");
}

/// One member's task panic must not throw away every sibling's spent window:
/// each member comes back as its own `Result` in caller order, and the healthy
/// ones keep their envelopes.
#[test]
fn a_blocking_fanout_keeps_every_sibling_when_one_member_panics() {
    let rt = paused_rt();
    let joined = rt.block_on(async {
        let handles = vec![
            tokio::spawn(async { "healthy" }),
            tokio::spawn(async { panic!("boom") }),
        ];
        let ct = tokio_util::sync::CancellationToken::new();
        super::join_all_ticking(handles, &ct, Vec::new, async |_elapsed: Duration| {}).await
    });
    let super::JoinedAll::Ran { values, abandoned } = joined else {
        panic!("every member lands as a result, the set does not hand off");
    };
    assert!(!abandoned, "nothing was abandoned");
    assert_eq!(values.len(), 2, "both members come back");
    assert!(
        values[0].is_ok(),
        "the healthy member keeps its result: {values:?}",
    );
    assert!(
        values[1].is_err(),
        "the panicking member reports its own error: {values:?}",
    );
}

/// A peer that sent no progress token still gets its delegate awaited: the
/// channel-less sink is a real path, not test scaffolding, which is why every
/// blocking-`delegate` test in this file enters through the same door.
#[test]
fn a_peer_that_sent_no_progress_token_still_gets_its_delegate_awaited() {
    let rt = paused_rt();
    let joined = rt.block_on(async {
        let mut sink = ProgressSink::none();
        let ct = sink.cancel_token();
        let handle = tokio::spawn(async {
            tokio::time::sleep(super::HEARTBEAT_INTERVAL * 3).await;
            "envelope"
        });
        super::join_ticking(
            handle,
            &ct,
            || unreachable!("nothing is abandoned here"),
            async |elapsed: Duration| {
                sink.tick(|| format!("{}s", elapsed.as_secs())).await;
            },
        )
        .await
        .expect("the delegate task joins")
    });
    assert_eq!(
        joined,
        super::Joined::Ran {
            value: "envelope",
            abandoned: false
        }
    );
}

/// `tick` is the only thing that ever reaches `notify_progress`, and until the
/// recording sink existed nothing in the suite executed a single line of it: a
/// channel-less sink returns on its first branch, so the throttle, the counter
/// and the message were all dead under test while reading as covered.
#[test]
fn a_tick_sends_one_message_per_throttle_window_and_nothing_inside_it() {
    let rt = paused_rt();
    let sink = rt.block_on(async {
        let mut sink = ProgressSink::recording();
        sink.tick(|| "first".to_string()).await;
        // Same window: the burst a fast wait loop produces between two beats.
        sink.tick(|| "swallowed".to_string()).await;
        tokio::time::sleep(super::HEARTBEAT_INTERVAL - Duration::from_millis(1)).await;
        sink.tick(|| "still inside".to_string()).await;
        // One millisecond past it.
        tokio::time::sleep(Duration::from_millis(2)).await;
        sink.tick(|| "second".to_string()).await;
        sink
    });
    assert_eq!(
        sink.recorded(),
        ["first", "second"],
        "one message per window, and each carries exactly what its caller built",
    );
}

/// A peer that sent no `progressToken` cannot be notified, so `tick` must stop
/// before it builds anything — and must not burn the throttle window either, or
/// a sink that later gained a channel would sit out its first beat.
#[test]
fn a_tick_on_a_token_less_peer_builds_nothing_and_sends_nothing() {
    let rt = paused_rt();
    rt.block_on(async {
        let mut sink = ProgressSink::none();
        let mut built = 0_u32;
        for _ in 0..3 {
            sink.tick(|| {
                built += 1;
                "never".to_string()
            })
            .await;
        }
        assert_eq!(built, 0, "the message is not even built");
        // NOT `recorded().is_empty()`: a `none()` sink's `recorded` is `None`,
        // so that reads `&[]` whatever `tick` does and would pass with the
        // guard deleted. `last` is the state the guard actually protects.
        assert!(
            sink.last.is_none(),
            "and the throttle window is not burned: a sink that cannot send must \
             not leave the next tick sitting out its first beat",
        );
    });
}

/// The three tests above drive [`super::join_ticking`] directly, which leaves
/// one link they cannot see: whether the handler's blocking path still goes
/// through it. A `FakeClaude` signal hold can keep a child past one throttle
/// window, so a runtime test could reach that link; the link is pinned
/// structurally instead — the same posture as
/// `run_delegate_never_returns_between_spawning_the_reader…`.
///
/// Three assertions over the blocking wait's source: the `join_ticking` call is
/// present, the argument list it is given names `progress.tick(`, and nothing
/// awaits the join bare beside it. Each covers a shape the other two admit — the
/// call can be deleted, a `handle.await` can be added next to it (what a refactor
/// reaching for "just await the join" produces), or the closure can be emptied,
/// which satisfies the call's shape, keeps the whole suite green and ships the
/// pre-change defect exactly.
///
/// What it does NOT decide, stated because a scan reads as stronger than it is:
/// whether that `tick` is REACHABLE at runtime. `if false { progress.tick(…) }`
/// inside the closure passes here, and no text scan can settle it — this repo
/// has already shipped an `if false && …` past a scan that only checked a
/// literal appeared. The runtime half is covered behaviourally instead, by
/// `a_blocking_delegate_ticks_progress_on_the_heartbeat_throttle` over the loop
/// and `a_tick_sends_one_message_per_throttle_window_and_nothing_inside_it` over
/// the sink; this test only carries the link between them, which needs a child
/// process that outlives a throttle window to reach.
#[test]
fn the_blocking_delegate_awaits_its_task_through_the_progress_ticker() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("async fn delegate_with(")
        .expect("delegate_with is defined")
        .1;
    let spawn = body
        .find("let handle = spawn_delegate(")
        .expect("the blocking delegate is spawned");
    let collect = body[spawn..]
        .find("match joined {")
        .expect("its outcome is folded into an envelope");
    // Whitespace-free, so the needles do not have to track how rustfmt broke
    // the call across lines this week.
    let window: String = body[spawn..spawn + collect]
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let needle = "join_ticking(handle,&ct,";
    let at = window
        .find(needle)
        .unwrap_or_else(|| panic!("the blocking wait must route through the ticker: {window}"));
    // To the BALANCED close of `join_ticking(`, not to the end of the window: a
    // `progress.tick(` on any later statement would otherwise satisfy the
    // assertion below while the closure itself stayed empty — and a tick that
    // fires after the join has landed resets no idle clock. Counting parens
    // over source text would miscount one inside a string literal; that can
    // only cut the slice SHORT, which reds this test rather than passing it.
    let open = at + "join_ticking".len(); // the `(` itself
    let mut depth = 0_i32;
    let end = window[open..]
        .char_indices()
        .find_map(|(i, c)| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(open + i)
        })
        .expect("the ticker call closes inside the blocking window");
    let call = &window[at..=end];
    assert!(
        call.contains("progress.tick("),
        "and the closure it hands over must be the one that notifies the caller, \
         not an empty body that satisfies the call shape: {call}",
    );
    assert!(
        !window.contains("handle.await"),
        "and nothing may await the join bare beside it: {window}",
    );
}

/// The tail rides a reply a model may fetch repeatedly, so it is bounded far
/// under the 8 KiB salvage that rides one terminal envelope, and it is one line:
/// a delegate's answer is full of newlines, and a running status is a status.
#[test]
fn tail_line_collapses_whitespace_and_bounds_its_length() {
    let capture = super::StreamCapture {
        text: "  clippy   clean,\n0 warnings.\n\n  moving on \t".to_string(),
        ..Default::default()
    };
    assert_eq!(
        super::tail_line(&capture),
        "clippy clean, 0 warnings. moving on",
        "every whitespace run collapses to one space, and the ends are trimmed",
    );

    // A multi-byte char straddling the cap must not be split. The cap is even,
    // so a 3-byte char is what actually lands the clip mid-codepoint and makes
    // `keep_tail` walk forward to the next boundary.
    // 3 bytes per char.
    let capture = super::StreamCapture {
        text: "€".repeat(super::TAIL_CAP),
        ..Default::default()
    };
    let line = super::tail_line(&capture);
    assert!(
        line.len() <= super::TAIL_CAP,
        "bounded: {} bytes",
        line.len()
    );
    assert!(
        line.chars().all(|c| c == '€'),
        "no replacement char crept in"
    );
    assert_eq!(
        line.chars().count(),
        super::TAIL_CAP / 3,
        "clipped to whole chars under the cap"
    );
}

/// `unknown job_id` conflated five causes and named none. Each branch says what
/// the caller can do about it; already collected and auto-delivered leave
/// nothing on disk to tell them apart, so they share a branch rather than
/// inventing a distinction.
#[test]
fn an_unknown_job_id_names_which_cause_it_was() {
    let _home = crate::testutil::HomeSandbox::new();
    // A REAL 2026 clock, not a round synthetic one: which age branch a
    // never-minted token reaches is decided by its decoded stamp against `now`,
    // so a far-future `now` silently routes the whole class into one branch and
    // hides whatever the other branch says.
    let now = 1_786_881_748_135u64;

    let never = unknown_job_reason("not-a-job", now);
    assert!(
        never.contains("never minted") && never.contains("d-<base36-ms>-<pid>-<counter>"),
        "an id off the mint shape says so and names the shape: {never}",
    );

    // Minted through the producer so the id really decodes to the stamp below;
    // a hand-spelled decimal id would parse as a far-future base-36 stamp and
    // take the fresh branch instead.
    let swept = unknown_job_reason(&jobs::new_job_id(now - 25 * 60 * 60 * 1000), now);
    assert!(
        swept.contains("swept") && swept.contains("re-run"),
        "an id older than the done TTL names the sweep and the fix: {swept}",
    );
    // Collection leads even on the aged branch: every collect evicts, while the
    // day-after-finish sweep runs at startup alone, so on a session that has
    // been up a while the sweep is the rarer cause of the two.
    assert!(
        swept.find("already collected") < swept.find("swept"),
        "the likelier cause leads: {swept}",
    );
    assert!(
        swept.contains("stamp reads over a day old"),
        "the age is attributed to the stamp, never asserted as a mint: {swept}",
    );

    // A lowercase word is valid base-36, so it passes the shape gate and gets an
    // age branch it was never minted into. WHICH branch is the stamp's accident:
    // `day` decodes to 1970 and ages, `notebook` decodes past this clock and
    // reads fresh, and every pre-M5 all-digit id lands with `notebook`. Both
    // classes are driven, because covering one leaves the other free to
    // presuppose a job that never existed.
    let aged_word = unknown_job_reason("d-day-1", now);
    let fresh_word = unknown_job_reason("d-notebook-1", now);
    // The sweep claim is the branch discriminator: only the aged branch names
    // it, and the fresh branch must not, since neither reap runs from less
    // than a day back.
    assert!(
        aged_word.contains("swept") && !fresh_word.contains("swept"),
        "fixture control: the two words really take opposite age branches: \
         {aged_word} / {fresh_word}",
    );
    for reason in [&aged_word, &fresh_word] {
        assert!(
            reason.contains("never have minted it")
                && reason.contains("d-<base36-ms>-<pid>-<counter>"),
            "an id clauth may never have minted is never told it had one: {reason}",
        );
    }

    let collected = unknown_job_reason(&jobs::new_job_id(now - 1000), now);
    assert!(
        collected.contains("already collected")
            && !collected.contains("swept")
            && !collected.contains("newest jobs"),
        "a fresh id names collection and nothing the store no longer does: {collected}",
    );
    for reason in [&never, &swept, &collected] {
        assert!(
            reason.starts_with("unknown job_id: "),
            "every cause keeps the lead the caller greps for: {reason}"
        );
    }
}

/// The row's demanded shape for the unknown-id text: a collected or
/// auto-delivered job left a ledger behind, so the answer says what happened to
/// it — by whom, when — instead of speculating it was never minted.
#[test]
fn an_unknown_id_with_a_delivery_on_record_names_the_delivery() {
    let _home = HomeSandbox::new();
    let now = 1_786_881_748_135u64;

    let hooked = jobs::new_job_id(now - 1_000);
    jobs::write_delivery_ledger_for_test(&hooked, jobs::Claimant::Hook, now - 900);
    let reason = unknown_job_reason(&hooked, now);
    assert!(
        reason.contains("delivered by clauth's auto-delivery hook"),
        "the hook delivery is named: {reason}"
    );
    assert!(
        reason.contains("check this session's earlier replies"),
        "the fix clause points at the reply the hook injected: {reason}"
    );
    assert!(
        !reason.contains("never minted") && !reason.contains("most likely"),
        "a delivery on record is a fact, not a hedge: {reason}"
    );

    let collected = jobs::new_job_id(now - 2_000);
    jobs::write_delivery_ledger_for_test(&collected, jobs::Claimant::Monitor, now - 1_800);
    let reason = unknown_job_reason(&collected, now);
    assert!(
        reason.contains("collected by an earlier `monitor` call"),
        "the monitor collection is named: {reason}"
    );
    assert!(
        !reason.contains("never minted") && !reason.contains("most likely"),
        "a collection on record is a fact, not a hedge: {reason}"
    );

    // A `by` value this build does not write is NAMED for what it says, never
    // asserted to be one of the two known deliverers.
    let odd = jobs::new_job_id(now - 3_000);
    jobs::write_delivery_ledger_for_test_with_by(&odd, "carrier-pigeon", now - 2_700);
    let reason = unknown_job_reason(&odd, now);
    assert!(
        reason.contains("delivered by `carrier-pigeon`"),
        "an unknown deliverer is named for what the ledger says: {reason}"
    );
    assert!(
        !reason.contains("auto-delivery hook") && !reason.contains("earlier `monitor` call"),
        "an unknown deliverer is not asserted to be a known one: {reason}"
    );

    // The ledger names the delivery, so the mint-shape gate cannot refuse a
    // real id early: the reason still leads with the unknown marker.
    for reason in [
        unknown_job_reason(&hooked, now),
        unknown_job_reason(&collected, now),
    ] {
        assert!(
            reason.starts_with("unknown job_id: "),
            "every cause keeps the lead the caller greps for: {reason}"
        );
    }
}

/// A dead owner's row lists as `stopped` — a dead state — in the no-`job_ids`
/// listing, at most one poll after the owner's death, never as `running` off
/// the stored phase alone.
#[test]
fn a_dead_owners_row_lists_as_stopped_not_running() {
    let _home = HomeSandbox::new();
    let id = "d-779500-0";
    jobs::write_heartbeat_with_session(
        &jobs::RunningSpec {
            owner_pid: 42_424,
            ..running_spec(id, "work", crate::usage::now_ms())
        },
        0,
        "",
        Some("sess-listed-1"),
    )
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: None,
        cancel: None,
    });
    assert_eq!(
        result.is_error,
        Some(false),
        "the listing is a success-shaped reply"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains(&format!("job `{id}` stopped")),
        "a dead owner's row lists with a dead state, not as running: {text}"
    );
    assert!(
        text.contains("resume with session id `sess-listed-1`"),
        "the stopped row keeps its resume sentence: {text}"
    );
    assert!(
        jobs::read(id).is_some(),
        "the listing destroys nothing: the record survives for a collect"
    );
}

/// A corpse whose server died answers the collect with its session id, the
/// stop copy — the owner marker makes that fire at the owner's death rather
/// than a day later, and the sweep keeps the record as a stopped tombstone so
/// the collect can name the handle it carries.
#[test]
fn a_dead_owners_record_answered_by_id_names_the_stop_and_its_handle() {
    let _home = HomeSandbox::new();
    let id = "d-779600-0";
    jobs::write_heartbeat_with_session(
        &jobs::RunningSpec {
            owner_pid: 42_424,
            ..running_spec(id, "work", crate::usage::now_ms())
        },
        0,
        "",
        Some("sess-orph-owner-1"),
    )
    .unwrap();

    let result = call_monitor(id);
    assert_eq!(result.is_error, Some(true), "a corpse's id is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} was stopped when its session exited and left no result. \
             it's still resumable from its session id: sess-orph-owner-1"
        ),
        "the reply is the stop copy with the surviving handle: {text}"
    );
    assert!(
        jobs::read(id).is_none(),
        "the collect consumed the tombstone it answered"
    );
}

/// Seed a `running` record silent past the corpse window — the file a dead
/// server leaves behind — with the session id the test names, under an id whose
/// stamp really decodes that old. The real clock rather than a synthetic one:
/// the collect path's sweep stamps its own `now`, and a seed relative to that
/// is the only way to be silent past the window at the instant the call runs.
fn seed_corpse(job_id: &str, session_id: Option<&str>, isolated: bool) {
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let spec = jobs::RunningSpec {
        started_at,
        isolated,
        ..running_spec(job_id, "work", started_at)
    };
    jobs::write_heartbeat_with_session(&spec, 0, "", session_id).unwrap();
}

/// A caller polling a crashed run past the 24h+600 s window used to be answered
/// by the aged branch — "most likely already collected … swept a day after it
/// finished" — which is false for a crash, and handed back in place of the
/// `session_id` the sweep had just deleted. The handle read before the sweep
/// must survive it and ride the reply (owner-ruled copy, never reworded).
#[test]
fn a_corpse_polled_past_the_window_is_answered_with_its_session_id_not_the_aged_copy() {
    let _home = HomeSandbox::new();
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let id = jobs::new_job_id(started_at);
    seed_corpse(&id, Some("sess-orph-1"), false);

    let result = call_monitor(&id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a corpse's id is still a tool error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "error: unknown job_id: {id}. it died without finishing and its record was removed. \
             it's still resumable from its session id: sess-orph-1"
        ),
        "the reply is the owner's orphan copy with the surviving handle: {text}"
    );
    assert!(
        jobs::read(&id).is_none(),
        "the sweep really reaped the record before the wait read it, so the pin \
         drives the real ordering, not a stubbed one"
    );
}

/// A collect from a session other than the one a kept corpse is tied to never
/// takes that session's lost wake away: the record stays for its owner, whose
/// next turn end still adopts it and wakes with the lost line.
#[test]
fn a_collect_from_another_session_leaves_the_owners_lost_wake() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "CLAUDE_CODE_SESSION_ID",
                Some(std::ffi::OsStr::new("sess-peer")),
            ),
            ("CLAUDE_CODE_ENTRYPOINT", Some(std::ffi::OsStr::new("cli"))),
        ],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let _ = call_monitor(&id);
    assert!(
        jobs::read(&id).is_some(),
        "another session's collect leaves the owner's kept corpse"
    );

    let owner_turn_end = crate::hook_note::Payload {
        event: "Stop".to_string(),
        session_id: "sess-owner".to_string(),
        agent_id: None,
        tool_name: None,
        source: None,
        transcript: None,
    };
    let watch =
        turn_end_watch(Some(&owner_turn_end)).expect("the owner's turn end adopts the dead job");
    assert_eq!(watch.adopted, std::slice::from_ref(&id));
    let limits = AwaitLimits {
        deadline: std::time::Duration::from_secs(60),
        idle_wake_ms: AWAIT_IDLE_WAKE_SECS * 1000,
        poll: std::time::Duration::from_millis(5),
        rescan: std::time::Duration::from_millis(5),
    };
    let outcome = await_job_outcomes(&watch, &limits, &|| true, &|_| false);
    assert_eq!(
        await_job_wake(&outcome),
        (
            2,
            Some(format!(
                "delegate job `{id}` ended with its server; its result is lost. run the task again."
            )),
        ),
        "{outcome:?}"
    );
}

/// A collect of a corpse tied to another session leaves the record and
/// answers the crashed copy's shared arm — the existing line that reads true
/// for a record still on disk — so the answer never claims a removal that
/// did not happen.
#[test]
fn a_foreign_collect_answers_the_crashed_copy_and_leaves_the_record() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "session_id": "d-run-1",
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let result = call_monitor(&id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a foreign corpse's id is a tool error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "error: job {id} died without finishing and left no result. \
             it's still resumable from its session id: d-run-1"
        ),
        "the foreign collect answers the crashed copy, whole string: {text}"
    );
    assert!(
        jobs::read(&id).is_some(),
        "the record stays on disk for its owner's wake"
    );
}

/// A foreign corpse that never recorded a session id has no handle to name:
/// the collect says the job died, no more, and leaves the record for its
/// owner's wake.
#[test]
fn a_foreign_collect_of_a_handleless_corpse_says_it_died_and_leaves_the_record() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let result = call_monitor(&id);
    assert_eq!(result.is_error, Some(true));
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!("error: job {id} died without finishing and left no result.")
    );
    assert!(
        jobs::read(&id).is_some(),
        "the record stays on disk for its owner's wake"
    );
}

/// The isolated arm of the same answer: a foreign isolated corpse's
/// transcript left with the throwaway tree, so the collect names no resume
/// handle it could not honour.
#[test]
fn a_foreign_isolated_collect_answers_the_crashed_copy_and_leaves_the_record() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "session_id": "d-run-1",
        "host_session": "sess-owner",
        "isolated": true,
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let result = call_monitor(&id);
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "error: job {id} died without finishing and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ),
        "the foreign isolated collect answers the isolated arm, whole string: {text}"
    );
    assert!(
        jobs::read(&id).is_some(),
        "the record stays on disk for its owner's wake"
    );
}

/// A server launched outside Claude Code resolves no host session of its
/// own, so it owns no corpse tied to a session: the collect leaves the
/// record for the session the corpse is tied to.
#[test]
fn a_collect_without_a_host_session_leaves_a_tied_corpse() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(&home, &[("CLAUDE_CODE_SESSION_ID", None)]);
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "session_id": "d-run-1",
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let result = call_monitor(&id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a foreign corpse's id is a tool error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "error: job {id} died without finishing and left no result. \
             it's still resumable from its session id: d-run-1"
        ),
        "the sessionless collect answers the crashed copy: {text}"
    );
    assert!(
        jobs::read(&id).is_some(),
        "a sessionless server owns no tied corpse: the record stays"
    );
}

/// The batch arm follows the same rule per id: a foreign corpse's row reads
/// the crashed copy, the record stays, and the batch is an error like the
/// one-id spelling.
#[test]
fn a_batch_collect_leaves_a_foreign_corpse_and_answers_its_row() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "session_id": "d-run-1",
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let result = call_monitor_batch(vec![&id, "d-absent-0"]);
    assert_eq!(
        result.is_error,
        Some(true),
        "a foreign corpse makes the batch an error, like the one-id spelling"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.starts_with(&format!(
            "job {id} died without finishing and left no result. \
             it's still resumable from its session id: d-run-1"
        )),
        "the foreign row reads the crashed copy, raw like a tombstone's: {text}"
    );
    assert!(
        text.contains("job `d-absent-0` unknown"),
        "the batch still reports its other rows: {text}"
    );
    assert!(
        jobs::read(&id).is_some(),
        "the batch leaves the record for its owner's wake"
    );
}

/// A crashed tombstone tied to `host_session`, with `session_id` as its resume
/// handle when it has one, written raw as the sweep writes it.
fn seed_tied_tombstone(id: &str, host_session: &str, session_id: Option<&str>) {
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let mut record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "done",
        "started_at": now - 10_000,
        "done_at": now,
        "crashed": true,
        "host_session": host_session,
    });
    if let Some(sid) = session_id {
        record["session_id"] = sid.into();
    }
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
}

/// The text of a by-id `monitor` reply, asserting it is a tool error.
fn monitor_reply(id: &str) -> String {
    let result = call_monitor(id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a dead job's id is a tool error"
    );
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text")
}

/// Another session's collect of a crashed tombstone that never named a
/// session id says the job died, no more, and leaves the record.
#[test]
fn a_foreign_collect_of_a_handleless_tombstone_says_it_died_and_leaves_it() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let id = jobs::new_job_id(now_ms() - 10_000);
    seed_tied_tombstone(&id, "sess-owner", None);

    assert_eq!(
        monitor_reply(&id),
        format!("error: job {id} died without finishing and left no result.")
    );
    assert!(jobs::read(&id).is_some(), "the record stays for its owner");
}

/// The owning session's own collect of its tied crashed tombstone claims it:
/// the owner's copy, raw, and the record is gone, so no later turn end wakes
/// about a job its model already asked after.
#[test]
fn the_owners_collect_of_its_tied_tombstone_claims_it() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-owner")),
        )],
    );
    let id = jobs::new_job_id(now_ms() - 10_000);
    seed_tied_tombstone(&id, "sess-owner", Some("d-run-1"));

    assert_eq!(
        monitor_reply(&id),
        format!(
            "job {id} died without finishing and left no result. \
             it's still resumable from its session id: d-run-1"
        )
    );
    assert!(jobs::read(&id).is_none(), "the owner's collect claims it");
}

/// A dead BLOCKING run's lost wake rides its crashed tombstone; a collect from
/// another session leaves that tombstone for its owner, whose turn end still
/// wakes with the lost line.
#[test]
fn a_collect_from_another_session_leaves_the_owners_crashed_tombstone() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "CLAUDE_CODE_SESSION_ID",
                Some(std::ffi::OsStr::new("sess-peer")),
            ),
            ("CLAUDE_CODE_ENTRYPOINT", Some(std::ffi::OsStr::new("cli"))),
        ],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "done",
        "started_at": now - 10_000,
        "done_at": now,
        "crashed": true,
        "session_id": "d-run-1",
        "host_session": "sess-owner",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    assert_eq!(
        monitor_reply(&id),
        format!(
            "error: job {id} died without finishing and left no result. \
             it's still resumable from its session id: d-run-1"
        ),
        "a foreign collect answers the crashed copy"
    );
    assert!(
        jobs::read(&id).is_some(),
        "another session's collect leaves the owner's crashed tombstone"
    );

    let owner_turn_end = crate::hook_note::Payload {
        event: "Stop".to_string(),
        session_id: "sess-owner".to_string(),
        agent_id: None,
        tool_name: None,
        source: None,
        transcript: None,
    };
    let watch =
        turn_end_watch(Some(&owner_turn_end)).expect("the owner's turn end adopts the tombstone");
    assert_eq!(watch.adopted, std::slice::from_ref(&id));
    let limits = AwaitLimits {
        deadline: std::time::Duration::from_secs(60),
        idle_wake_ms: AWAIT_IDLE_WAKE_SECS * 1000,
        poll: std::time::Duration::from_millis(5),
        rescan: std::time::Duration::from_millis(5),
    };
    let outcome = await_job_outcomes(&watch, &limits, &|| true, &|_| false);
    assert_eq!(
        await_job_wake(&outcome),
        (
            2,
            Some(format!(
                "delegate job `{id}` ended with its server; its result is lost. \
                 resume it with `delegate` `session_id: d-run-1`, or run the task again."
            )),
        ),
        "{outcome:?}"
    );
}

/// A `monitor` collect on a dead job tied to a session: the collect's own
/// sweep classifies the corpse as an exit-shaped stop (its record carries the
/// resume handle), consumes the stopped tombstone and answers the stop copy
/// with that handle; nothing is left for a later turn end to adopt.
#[test]
fn a_collect_of_a_tied_corpse_answers_the_stopped_copy_and_consumes_it() {
    let home = HomeSandbox::new();
    // The collect consumes a dead job only when it is the collecting
    // session's own; pin this collector to the corpse's host session, since
    // the bare test process resolves no session of its own.
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-kept-1")),
        )],
    );
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    let now = now_ms();
    let id = jobs::new_job_id(now - 10_000);
    let record = serde_json::json!({
        "job_id": id,
        "profile": "acct",
        "state": "running",
        "started_at": now - 10_000,
        "owner_pid": 4242,
        "session_id": "sess-kept-1",
        "host_session": "sess-kept-1",
    });
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc_running_corpses(now);
    let swept = jobs::read(&id).expect("the collect's own sweep leaves the record");
    assert!(
        swept.stopped,
        "the sweep classifies the tied corpse as the exit's stop"
    );

    let result = call_monitor(&id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a corpse's id is still a tool error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} was stopped when its session exited and left no result. \
             it's still resumable from its session id: sess-kept-1"
        ),
        "the collect answers the stopped copy the sweep's classification earns: {text}"
    );
    assert!(
        jobs::read(&id).is_none(),
        "the collect consumed the tombstone it answered"
    );
    assert!(
        !crate::hook_jobs::own_jobs("sess-kept-1", now, None).contains(&id),
        "no later turn end of the session adopts the job"
    );
}

/// The owner ruling's fallback: a corpse whose record carries no session id (a
/// file written before the field existed) keeps the existing aged branch,
/// byte-for-byte as shipped — the orphan copy names a handle and must not fire
/// with nothing to name.
#[test]
fn a_handleless_corpse_falls_back_to_the_aged_branch() {
    let _home = HomeSandbox::new();
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let id = jobs::new_job_id(started_at);
    seed_corpse(&id, None, false);

    let result = call_monitor(&id);
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains("stamp reads over a day old")
            && text.contains("swept a day after it finished")
            && text.contains("already collected"),
        "a corpse without a session id keeps the aged branch unchanged: {text}"
    );
    assert!(
        !text.contains("died without finishing"),
        "and the orphan copy, which names a handle, stays silent: {text}"
    );
}

/// The several-ids arm runs the same sweep before the same wait, so a corpse
/// there lost its handle the same way and its row read a bare `unknown`. The
/// pre-sweep read covers both arms: the row keeps its `unknown` verdict — the
/// file really is missing — and the owner's copy rides the tail with the
/// surviving session id.
#[test]
fn a_batch_polling_a_corpse_names_the_crash_and_hands_back_the_session_id() {
    let _home = HomeSandbox::new();
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let orphan = jobs::new_job_id(started_at);
    seed_corpse(&orphan, Some("sess-orph-1"), false);
    let isolated = jobs::new_job_id(started_at);
    seed_corpse(&isolated, Some("sess-orph-2"), true);

    let result = call_monitor_batch(vec![&orphan, &isolated, "d-away-9"]);
    assert_ne!(
        result.is_error,
        Some(true),
        "absent ids never make a batch an error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        format!("job `{orphan}` unknown"),
        "the corpse's row keeps the batch's bare unknown verdict: {text}"
    );
    assert_eq!(
        lines[1],
        format!("job `{isolated}` unknown"),
        "and so does the isolated one's: {text}"
    );
    assert_eq!(lines[2], "job `d-away-9` unknown");
    assert_eq!(
        lines[3], "3 unknown job id(s): use monitor without `job_ids` to list the existing jobs.",
        "the tail clause counts every unknown row, the corpses' included: {text}"
    );
    assert_eq!(
        lines[4],
        format!(
            "unknown job_id: {orphan}. it died without finishing and its record was removed. \
             it's still resumable from its session id: sess-orph-1"
        ),
        "the owner's copy names the crash and hands back the handle: {text}"
    );
    assert_eq!(
        lines[5],
        format!(
            "unknown job_id: {isolated}. it died without finishing and its record was removed; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ),
        "the isolated copy ships for an isolated corpse, in the order asked: {text}"
    );
    assert_eq!(
        lines.len(),
        6,
        "one orphan line per reaped corpse with a handle, never per unknown row: {text}"
    );
    assert!(
        jobs::read(&orphan).is_none() && jobs::read(&isolated).is_none(),
        "the sweep really reaped the corpses before the wait read them"
    );
}

/// The isolation split: a crashed ISOLATED delegate's transcript lived in a
/// throwaway tree that left with the run, so offering its `session_id` as a
/// resume handle would send the caller on a round trip `delegate({resume})`
/// refuses ("no transcript for it"). The owner's isolated copy says the run
/// cannot be resumed instead, and never names the handle.
#[test]
fn an_isolated_corpse_offers_no_resume_handle() {
    let _home = HomeSandbox::new();
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let id = jobs::new_job_id(started_at);
    seed_corpse(&id, Some("sess-orph-2"), true);

    let result = call_monitor(&id);
    assert_eq!(
        result.is_error,
        Some(true),
        "a corpse's id is still a tool error"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "error: unknown job_id: {id}. it died without finishing and its record was removed; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ),
        "the isolated copy ships, and offers no handle it cannot honour: {text}"
    );
    assert!(
        !text.contains("resumable from its session id"),
        "the resumable promise is the shared arm's alone: {text}"
    );
}

/// Seed a crashed TOMBSTONE: the `Done` record the sweep leaves for a blocking
/// run whose server died, `crashed: true`, no envelope, the handle and isolation
/// flag kept. Written raw, the same bytes the sweep writes.
fn seed_tombstone(job_id: &str, session_id: Option<&str>, isolated: bool) {
    let started_at = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let mut record = serde_json::json!({
        "job_id": job_id,
        "profile": "work",
        "state": "done",
        "started_at": started_at,
        "done_at": now_ms(),
        "crashed": true,
        "isolated": isolated,
    });
    if let Some(session_id) = session_id {
        record["session_id"] = serde_json::json!(session_id);
    }
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
}

/// The sweep's TOMBSTONE (a `Done` record with `crashed: true`, no envelope, the
/// handle kept) renders the owner's copy raw: no `delegate to`, no
/// `finished`/`failed`, no target footer. The shared arm names the handle the
/// sweep kept.
#[test]
fn a_crashed_tombstone_renders_the_owners_shared_copy() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(now_ms());
    seed_tombstone(&id, Some("sess-tomb-1"), false);

    let result = call_monitor(&id);
    assert_eq!(result.is_error, Some(true), "a crashed run is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} died without finishing and left no result. \
             it's still resumable from its session id: sess-tomb-1"
        ),
        "the owner's shared tombstone copy ships, raw: {text}"
    );
}

/// The isolation split of the tombstone: an isolated run's transcript left with
/// its throwaway tree, so the copy says the run cannot be resumed and never
/// names the handle.
#[test]
fn a_crashed_tombstone_renders_the_owners_isolated_copy() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(now_ms());
    seed_tombstone(&id, Some("sess-tomb-2"), true);

    let result = call_monitor(&id);
    assert_eq!(result.is_error, Some(true), "a crashed run is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} died without finishing and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ),
        "the owner's isolated tombstone copy ships, raw: {text}"
    );
    assert!(
        !text.contains("resumable from its session id"),
        "the resumable promise is the shared arm's alone: {text}"
    );
}

/// A crashed tombstone with no session id cannot name a handle it does not
/// have: the tombstone copy stays silent and the envelope fallback answers.
#[test]
fn a_handleless_tombstone_promises_no_resume_handle() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(now_ms());
    seed_tombstone(&id, None, false);

    let result = call_monitor(&id);
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains("job finished without an envelope"),
        "a handleless tombstone keeps the envelope fallback: {text}"
    );
    assert!(
        !text.contains("died without finishing"),
        "and the tombstone copy, which names a handle, stays silent: {text}"
    );
    assert!(
        !text.contains("resumable from its session id"),
        "no handle is promised: {text}"
    );
}

/// The batch's done row normally opens with `job \`id\` finished:`; the
/// tombstone copy already names the job, so the batch renders it raw like the
/// one-id arm, and the batch still fails.
#[test]
fn a_batch_polling_a_crashed_tombstone_renders_the_owners_copy_raw() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(now_ms());
    seed_tombstone(&id, Some("sess-tomb-3"), false);

    let result = call_monitor_batch(vec![&id]);
    assert_eq!(
        result.is_error,
        Some(true),
        "a crashed run makes the batch fail"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} died without finishing and left no result. \
             it's still resumable from its session id: sess-tomb-3"
        ),
        "the batch renders the tombstone copy raw: {text}"
    );
}

/// The shortened id is minted and parsed at opposite ends of one shape; pin that
/// they agree, so a change to the encoder without the parser (or vice versa)
/// reds here. A base-36 stamp carries letters, which the old digits-only shape
/// refused.
#[test]
fn minted_job_ids_round_trip_through_job_id_minted_at() {
    let stamp = 1_786_881_748_135;
    let id = jobs::new_job_id(stamp);
    assert_eq!(
        job_id_minted_at(&id),
        Some(stamp),
        "minted id parses back: {id}"
    );
    assert_eq!(
        job_id_minted_at("d-msvr98yv-0"),
        Some(stamp),
        "a letter-bearing base-36 stamp parses"
    );
    // `0` encodes as `0`, never the empty string, so `new_job_id(0)` is not
    // `d--<n>` (which the shape gate rejects).
    assert_eq!(job_id_minted_at(&jobs::new_job_id(0)), Some(0));
}

#[test]
fn token_is_job_id_accepts_fresh_and_legacy_and_rejects_bad_shapes() {
    assert!(
        token_is_job_id("d-msvr98yv-1234-0"),
        "the current four-part id: base-36 stamp, decimal pid, decimal counter"
    );
    assert!(token_is_job_id("d-msvr98yv-0"), "an older three-part id");
    assert!(
        token_is_job_id("d-1786881748135-0"),
        "a legacy decimal stamp is also valid base-36"
    );
    assert!(!token_is_job_id("d-0"), "two segments");
    assert!(
        token_is_job_id("d-abc-1-0"),
        "four segments: stamp, pid, counter"
    );
    assert!(!token_is_job_id("d-abc-1-0-0"), "five segments");
    assert!(!token_is_job_id("d--1"), "empty stamp");
    assert!(!token_is_job_id("d-abc-"), "empty counter");
    assert!(!token_is_job_id("d-abc-1-"), "empty counter after the pid");
    assert!(!token_is_job_id("d-ABC-1"), "uppercase stamp char");
    assert!(!token_is_job_id("d-ab!c-1"), "non-base-36 stamp char");
    assert!(!token_is_job_id("d-abc-1x"), "non-digit counter");
    assert!(!token_is_job_id("d-abc-x-0"), "non-digit pid");
    assert!(
        !token_is_job_id("d-abc-1-x"),
        "non-digit counter after a pid"
    );
    assert!(!token_is_job_id("nope"));
    assert!(!token_is_job_id(""));
}

/// A caller-pinned format is read whole: it is one JSON document, and splitting
/// it on lines would break a pretty-printed one.
#[test]
fn a_pinned_output_format_is_captured_as_one_document() {
    let raw = "{\n  \"type\": \"result\",\n  \"result\": \"pinned\"\n}\n";
    let capture = std::sync::Arc::new(std::sync::Mutex::new(super::StreamCapture::default()));
    super::read_stdout(std::io::Cursor::new(raw.as_bytes()), false, &capture, None);
    let capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    let envelope = super::parse_delegate_envelope(capture.envelope_src().trim())
        .expect("whole document parses");
    assert_eq!(envelope["result"], "pinned");
}

// ── bare-session marker gate ─────────────────────────────────────────────────

/// A `clauth mcp` reading the GLOBAL credentials is the MCP half of a bare
/// `claude`; every isolated tier reads its own `.credentials.json` — a supervised
/// `clauth start` session (already registered) or a `delegate` child (which gets
/// `CLAUDE_CONFIG_DIR` in the same builder as its depth marker).
#[test]
fn only_a_globally_authenticated_server_registers_a_bare_marker() {
    use crate::which::SessionAuth;

    assert!(bare_marker_wanted(&SessionAuth::Global, false));
    assert!(!bare_marker_wanted(
        &SessionAuth::IsolatedRuntime("work".to_string()),
        false
    ));
    assert!(!bare_marker_wanted(&SessionAuth::IsolatedCustom, false));
}

/// The Services tab's `r` handshake boots a real `clauth mcp` child. Without the
/// marker its 3s life would land on the tally as a session nobody is running —
/// and the probe inherits no `CLAUDE_CONFIG_DIR` of its own to be caught by.
#[test]
fn the_plugin_probes_own_child_registers_no_bare_marker() {
    assert!(!bare_marker_wanted(
        &crate::which::SessionAuth::Global,
        true
    ));
}

/// One tool's whole ENTRY as whitespace-collapsed text: its
/// `#[tool(description = ...)]` plus every argument's rendered schema
/// description.
///
/// The unit is the entry, not the description. rmcp renders a JSON Schema
/// `description` per argument off each field's doc comment, and both halves ship
/// in the same entry and load together. Measured 2026-08-19 on `delegate`: 584
/// tokens of description against 947 of argument docs, so pinning only the
/// description watched the smaller half. A phrase asserted through this helper
/// is required SOMEWHERE in the entry, which leaves which half owns it a
/// placement decision the next sweep can revisit without redding a test.
///
/// Collapsed because a doc comment's wrap column is a formatting artifact
/// `cargo fmt` can move, and schemars preserves it as a newline in the rendered
/// description: a pinned phrase would otherwise red purely for spanning a line
/// break. The pins built on this assert content, not layout.
fn tool_entry_text(name: &str) -> String {
    let tools = ClauthServer::new().tool_router.list_all();
    let tool = tools
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("`{name}` tool is registered"));
    let mut text = tool.description.as_deref().unwrap_or_default().to_string();
    let props = tool
        .input_schema
        .get("properties")
        .and_then(|p| p.as_object());
    for (arg, spec) in props.unwrap_or_else(|| panic!("`{name}` takes arguments")) {
        let doc = spec
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or_else(|| panic!("`{name}` argument `{arg}` has no description"));
        text.push('\n');
        text.push_str(doc);
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The load-bearing warnings `delegate`'s description must keep, per the
/// slice-1 replacement text (plan §5's kept list: what a delegate is, that it
/// spends, blindness to this conversation, the four cost shapes, the
/// `background` steer, the `isolated` choice, the `cwd` footgun, spot
/// verification). A `#[tool(description = ...)]` attribute has no other test
/// reaching it, so dropping one during a prose edit would otherwise be silent.
#[test]
fn the_delegate_description_keeps_its_load_bearing_warnings() {
    let text = tool_entry_text("delegate");
    let text = text.as_str();

    for phrase in [
        // it spends a real account, and which shape that spend takes
        // The provider-by-provider cost table left on 2026-08-19: the owner
        // ruled it inferrable from the `instructions` roster, which already
        // names each account's provider and host. The spend warning itself
        // stays, because nothing else in the entry carries it.
        "Delegating spends the target account",
        // a delegate is blind to this conversation, so the prompt is the whole
        // brief
        "knows nothing about this conversation",
        // the `isolated` arms. The owner's 2026-08-17 ruling (M8) widened the
        // shared default from repo-tools work to ALL delegated work, because a
        // native subagent runs with the operator's context loaded; the shared
        // arm therefore states what it loads and says to use it for real work.
        // Both arms are pinned: a reader who only meets `true` has to infer
        // `false`.
        "`isolated: false` (default)",
        "`isolated: true`",
        "Use this for real work",
        // `only ` dropped from the needle 2026-08-20: the load-bearing claim is
        // that the prompt is the isolated run's ONLY steer, and the owner's copy
        // spells it `only its `prompt` steers it`. The determiner is free.
        "`prompt` steers it",
        // both `background` arms, same reason
        "`background: false` (default)",
        "`background: true`",
        // the write-permission flag: this entry is the ONLY home of the fact
        // since the 2026-08-24 dedup removed it from cc-agent-use.md, so a
        // prose edit dropping it would be silent here too
        "dangerously-skip-permissions",
        // the typed subagent arg, which replaced the `@`-mention teaching
        "`subagent_type`",
        "`--agent`",
    ] {
        assert!(
            text.contains(phrase),
            "`delegate` description dropped {phrase:?}: {text}",
        );
    }

    // The removal is pinned as hard as the phrases above, so it cannot read as
    // an accidental deletion and cannot be undone by someone restoring a
    // "helpful" steer. `isolated: true` was documented as billing fewer tokens;
    // a controlled A/B on 2026-08-17 measured it billing 15.5% MORE, and the
    // direction is a property of the operator's own configuration (five MCP
    // servers push the session over Claude Code's tool-deferral threshold, so
    // dropping them re-emits every built-in tool schema in full). A description
    // is per-user text, so neither the claim nor its inverse may ship here.
    // These three literals fence the exact sentence that shipped and was
    // measured false, NOT the class of claim it belongs to. `bill less`,
    // `costs less`, `uses less input` and `lighter on tokens` all pass this
    // check. Widening the list does not fix that: a ban list transfers only to
    // the tokens it names, so more literals buy confidence rather than
    // coverage. Read a pass here as "the known-false sentence has not
    // returned", never as "no cost claim about `isolated` can ship".
    for banned in ["fewer tokens", "cheaper", "bills less"] {
        assert!(
            !text.contains(banned),
            "`delegate` description states a cost claim about `isolated` again ({banned:?}): {text}",
        );
    }
}

/// The description names the uncapped contract, the host Task parking
/// threshold, the cost of a blocking call, the fan-out guidance and the
/// long-queue recipe. Dropping any one during a prose edit would otherwise be
/// silent.
#[test]
fn the_delegate_description_names_the_usage_contract() {
    let text = tool_entry_text("delegate");
    let text = text.as_str();

    for phrase in [
        "no time limit",
        "parked by the host as a Task",
        "~120s",
        "task notification",
        "holds this conversation's turn",
        "until the delegate returns",
        "use `background: true` plus `monitor`",
        "N parallel calls",
        "distinct prompts",
        "fans the SAME prompt out",
        "pick the account with `profiles` first",
        // The long-queue recipe, right after the fan-out sentence it extends.
        "across accounts. A long queue runs the same way: keep a batch of \
         `background: true` calls in flight and start the next as each result arrives.",
    ] {
        assert!(
            text.contains(phrase),
            "`delegate` description dropped {phrase:?}: {text}",
        );
    }

    // `tool_entry_text` folds every whitespace run to one space; only the raw
    // description shows the recipe still shares the fan-out paragraph.
    let tools = ClauthServer::new().tool_router.list_all();
    let raw = tools
        .iter()
        .find(|t| t.name == "delegate")
        .and_then(|t| t.description.as_deref())
        .expect("the delegate tool carries a description");
    assert!(
        raw.contains("across accounts. A long queue runs the same way:"),
        "the long-queue recipe left the fan-out paragraph: {raw:?}",
    );
}

/// `which` folded into `profiles({scope: "session"})`, and the old
/// `source`-value enumeration went with it: the reply carries `source` in
/// plain text, so pre-teaching four variant names buys nothing. What the ENTRY
/// must still name is both scopes — M12 moved them out of the description and
/// into `scope`'s own doc comment, where the parameter that owns them lives —
/// plus the two facts no single parameter can own.
#[test]
fn the_profiles_entry_names_both_scopes_and_the_reply_shape() {
    let text = tool_entry_text("profiles");
    let text = text.as_str();

    for phrase in [
        // Both arms, per the param-led rule: a reader who meets only `session`
        // has to infer `all`.
        "`scope: \"all\"` (default)",
        "`scope: \"session\"`",
        // The `zero quota` pin was REMOVED 2026-08-20, not reworded: the owner
        // declined restoring the cost fact to this description, ruling that the
        // `instructions` router already carries it. Recorded here rather than
        // deleted silently, because placement rule 1 says a client may drop that
        // block, so nothing loaded on every client states this call is free.
        // Restoring the fact is a copy decision, not a test decision.
        //
        // The reply-shape facts. No parameter owns them, so the description is
        // the only half that can carry them, and without them the largest
        // payload clauth puts in front of a model arrives unexplained.
        //
        // These are the words `profile_line` RENDERS, not the JSON keys behind
        // them: `format` was deleted from every tool in slice 1, so every
        // `profiles` return is `profiles_prose`, and a caller never
        // receives `utilization_pct`, `keyless` or `auth_broken` in any reply.
        // `mcp_profiles_tool.rs` pins these same three spellings on whole
        // roster lines, so both halves are owned by `render.rs` and cannot
        // drift apart.
        //
        // Backticked deliberately: `disabled` is an ordinary English word and a
        // bare needle for it passed a mutant that deleted the key and left the
        // word standing. The three are pinned individually because each one
        // separately means `delegate` refuses that account, and `mcp_run.rs`
        // reds a refusal test per state.
        //
        // The refusal correspondence the description used to assert in prose
        // ("`delegate` refuses X accounts") left on 2026-08-26 (R18, the R13
        // de-dup): the refusal itself owns that mapping — it names the state
        // and the fix at call time — so the description now carries the flags
        // as reply spellings and cites the refusal instead of restating its
        // set. The three needles stay, pinning the renderer agreement; what
        // moved is the prose around them.
        "`disabled`",
        "`login expired`",
        "`no api key`",
        // A key the provider refused refuses a delegate too, and so does a
        // setup token it refused.
        "`key rejected`",
        "`token rejected`",
        // R7 shipped the canceled clause in the description but nothing pinned
        // it (convention-held until now), so a prose edit could drop it or
        // flip its direction silently. Two needles: presence, and the
        // non-refusal direction — dropping the clause reds the second, and
        // flipping it to "means a refusal" reds the second without touching
        // the first. `subscription canceled` is the one flag no refusal ever
        // names (a canceled account still delegates), so the description is
        // the only surface that can carry the fact.
        "`subscription canceled`",
        "never means a refusal",
        // An organization's refusal, named apart from a canceled plan, is the
        // same kind of flag: no refusal names it either.
        "`org refused`",
        "`org refused` stops no delegate on its own",
        // The same shape for `login expired` since the 2026-08-30 ruling: an
        // account with its own endpoint and key delegates while carrying it,
        // so a picker that reads the flag as a refusal skips a target it
        // could have spent. The needle is the non-refusal direction, for the
        // reason the canceled clause above states.
        // Keyed on `host`, the field the row actually carries for exactly the
        // accounts this exempts: the roster spells a generic endpoint's
        // provider `anthropic`, so a scope term naming provider recognition
        // would be one the reader cannot check against the row it filters.
        "does not mean one on an account that has its own `host` and api key",
        // `credit cap spent` refuses by model, never the whole account: an
        // opus delegate still runs there. The list needle pins the flag's
        // presence in the row-can-carry list without overlapping the next
        // needle; the non-blanket direction, for the reason the canceled
        // clause above states.
        "`no api key`, `key rejected`, `token rejected`, `credit cap spent` or",
        "`credit cap spent` refuses a delegate whose model bills usage credits, and one whose model clauth cannot tell: none named, one it cannot place, or an agent run with no model named",
        // The direction of the percentage. A caller reading it backwards picks
        // the most-spent account. Relaxed 2026-08-20 from `less headroom` to the
        // clause the owner's copy states it with: the direction is what matters,
        // and either spelling carries it.
        "already used",
    ] {
        assert!(
            text.contains(phrase),
            "`profiles` entry dropped {phrase:?}: {text}",
        );
    }
}

/// C1: the `profiles` description's credit-cap clause carries the owner's
/// sentence verbatim — the unplaceable-model and agent-run arms changed what
/// the clause must say, and the old "refuses only" wording is gone.
#[test]
fn the_profiles_description_carries_the_credit_cap_sentence_verbatim() {
    let text = tool_entry_text("profiles");
    assert!(
        text.contains(
            "`credit cap spent` refuses a delegate whose model bills usage credits, \
             and one whose model clauth cannot tell: none named, one it cannot place, or \
             an agent run with no model named."
        ),
        "the C1 sentence must appear verbatim: {text}"
    );
    assert!(
        !text.contains("refuses only a delegate whose model bills usage credits"),
        "the old wording is gone: {text}"
    );
}

/// The roster's sort key. `roster_lines` is pinned on the value, so nothing else
/// reaches the code that PRODUCES it: an inverted subtraction here would order
/// every session's roster backwards, most-spent account first, and the render
/// test would stay green.
#[test]
fn roster_rank_reports_free_percent_from_the_best_known_window() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, write_profile_cache};
    use crate::usage::{UsageInfo, UsageWindow};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["both", "weekly", "bars", "balance"]);
    let window = |utilization: f64| UsageWindow {
        utilization,
        resets_at: None,
    };

    // 5h wins when both are cached: it is the pool a delegate competes for.
    write_profile_cache(
        &crate::profile::ProfileName::from("both"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            five_hour: Some(window(70.0)),
            seven_day: Some(window(10.0)),
            ..Default::default()
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "both".to_string(),
            None,
            None
        )),
        RosterRank::Window(30.0)
    );

    // 7d carries it when the 5h window is absent.
    write_profile_cache(
        &crate::profile::ProfileName::from("weekly"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            seven_day: Some(window(25.0)),
            ..Default::default()
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "weekly".to_string(),
            None,
            None
        )),
        RosterRank::Window(75.0)
    );

    // A third-party provider has no `windows`, but its own bars carry the same
    // percentages, and 5h still outranks 7d.
    write_profile_cache(
        &crate::profile::ProfileName::from("bars"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![
                crate::testutil::bar("7d", 94.0),
                crate::testutil::bar("5h", 8.0),
            ],
            plan: Some("pro".to_string()),
            endpoint: None,
            best_effort: false,
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "bars".to_string(),
            None,
            None
        )),
        RosterRank::Window(92.0)
    );

    // A balance-only provider ranks on its wallet instead, carrying the currency
    // so `roster_lines` can keep two of them from ever being compared. The row is
    // labelled the way the generic scanner passes an endpoint's own `total` key
    // through — the spelling DeepSeek no longer uses, and still a wallet.
    write_profile_cache(
        &crate::profile::ProfileName::from("balance"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: vec![crate::providers::StatRow {
                label: "total".to_string(),
                value: "1117.10 CNY".to_string(),
                kind: crate::providers::StatRowKind::Body,
                raw: None,
            }],
            bars: Vec::new(),
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "balance".to_string(),
            None,
            None
        )),
        RosterRank::Balance {
            currency: "CNY".to_string(),
            amount: 1117.10,
        }
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "never-cached".to_string(),
            None,
            None
        )),
        RosterRank::Unknown
    );
}

/// A window whose reset has passed is the previous window's last reading, not
/// headroom anyone can spend (#74). The rank must not sort a lapsed 5h at
/// `100% used` to the bottom of the roster: it falls through to the next live
/// figure, exactly as the dropped row leaves `usage unknown` in the prose.
#[test]
fn roster_rank_skips_a_window_whose_reset_has_passed() {
    use crate::profile_cache::{USAGE_CACHE_FILE, write_profile_cache};
    use crate::usage::UsageInfo;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["lapsed"]);
    let stamp = |offset_secs: i64| {
        crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + offset_secs)
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("lapsed"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 100.0,
                resets_at: Some(stamp(-3600)),
            }),
            seven_day: Some(crate::usage::UsageWindow {
                utilization: 25.0,
                resets_at: Some(stamp(3600)),
            }),
            ..Default::default()
        },
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "lapsed".to_string(),
            None,
            None
        )),
        RosterRank::Window(75.0),
        "a lapsed 5h at 100% ranks on the live 7d beside it, never as 0% free",
    );
}

/// The same rule for the third-party arm (#74): a provider's cached bar whose
/// reset has passed is not headroom, so the rank falls to the next live bar —
/// never to the wallet arm, which would rank a windows-publishing provider as a
/// scalar account.
#[test]
fn roster_rank_skips_a_third_party_bar_whose_reset_has_passed() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, write_profile_cache};
    use crate::providers::{ThirdPartyStats, UsageBar};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["zai"]);
    let stamp = |offset_secs: i64| {
        crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + offset_secs)
    };
    let bar = |label: &str, pct: f64, resets_at: Option<String>| UsageBar {
        label: label.to_string(),
        pct,
        resets_at,
        used: None,
        total: None,
        inference_quota: false,
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("zai"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: vec![crate::providers::StatRow {
                label: "total".to_string(),
                value: "1117.10 CNY".to_string(),
                kind: crate::providers::StatRowKind::Body,
                raw: None,
            }],
            bars: vec![
                bar("5h", 100.0, Some(stamp(-3600))),
                bar("7d", 30.0, Some(stamp(3600))),
            ],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new("zai".to_string(), None, None)),
        RosterRank::Window(70.0),
        "a lapsed 5h bar at 100% ranks on the live 7d beside it, not as 0% free and not on the wallet",
    );

    // Every bar lapsed: nothing a window could say, so the wallet arm takes
    // over exactly as it does for a provider that never published bars.
    write_profile_cache(
        &crate::profile::ProfileName::from("zai"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: vec![crate::providers::StatRow {
                label: "total".to_string(),
                value: "1117.10 CNY".to_string(),
                kind: crate::providers::StatRowKind::Body,
                raw: None,
            }],
            bars: vec![bar("5h", 100.0, Some(stamp(-3600)))],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new("zai".to_string(), None, None)),
        RosterRank::Balance {
            currency: "CNY".to_string(),
            amount: 1117.10,
        },
        "with no live bar the wallet arm takes over, the same rank a barless provider gets",
    );
}

/// A monthly-only provider (Alibaba's marked `30d` bar, no 5h/7d) ranks on its
/// monthly quota — the live long window — exactly as a 7d account ranks on its
/// week, so a monthly-only account never sorts as `Unknown` while `clauth list`
/// shows its `30d` figure.
#[test]
fn roster_rank_ranks_a_monthly_only_account_on_its_monthly_quota() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, write_profile_cache};
    use crate::providers::{ThirdPartyStats, UsageBar};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["qwen"]);
    let stamp = |offset_secs: i64| {
        crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + offset_secs)
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("qwen"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![UsageBar {
                label: "30d".to_string(),
                pct: 20.0,
                resets_at: Some(stamp(30 * 86_400)),
                used: None,
                total: None,
                inference_quota: true,
            }],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "qwen".to_string(),
            None,
            None
        )),
        RosterRank::Window(80.0),
        "a monthly-only account ranks on its live monthly quota"
    );
}

/// A best-effort (generic-scanner) account ranks on its live 5h bar: the rank
/// reads the ungated bar→window mapping, not [`ThirdPartyStats::to_usage_info`]'s
/// best-effort refusal, so `Window(80.0)` (100 − 5h 20%) is what base
/// `c6be6ecb` returned.
#[test]
fn roster_rank_ranks_a_best_effort_account_on_its_live_5h_bar() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, write_profile_cache};
    use crate::providers::{ThirdPartyStats, UsageBar};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["gen"]);
    write_profile_cache(
        &crate::profile::ProfileName::from("gen"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![
                UsageBar {
                    label: "5h".to_string(),
                    pct: 20.0,
                    resets_at: None,
                    used: None,
                    total: None,
                    inference_quota: false,
                },
                UsageBar {
                    label: "7d".to_string(),
                    pct: 30.0,
                    resets_at: None,
                    used: None,
                    total: None,
                    inference_quota: false,
                },
            ],
            plan: None,
            endpoint: None,
            best_effort: true,
        },
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new("gen".to_string(), None, None)),
        RosterRank::Window(80.0),
        "a best-effort account ranks on its live 5h bar"
    );
}

/// A duplicate label resolves to its live bar: with a lapsed `5h` bar ahead of
/// a live one, the rank takes the live `5h` bar (base `c6be6ecb` read the
/// first live `5h` bar the same way), never the lapsed head nor a fall-through
/// to the `7d` bar.
#[test]
fn roster_rank_takes_the_first_live_5h_bar_when_a_label_occurs_twice() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, write_profile_cache};
    use crate::providers::{ThirdPartyStats, UsageBar};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["gen"]);
    let live = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + 30 * 86_400);
    let lapsed = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() - 3600);
    write_profile_cache(
        &crate::profile::ProfileName::from("gen"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![
                UsageBar {
                    label: "5h".to_string(),
                    pct: 100.0,
                    resets_at: Some(lapsed),
                    used: None,
                    total: None,
                    inference_quota: false,
                },
                UsageBar {
                    label: "5h".to_string(),
                    pct: 20.0,
                    resets_at: Some(live.clone()),
                    used: None,
                    total: None,
                    inference_quota: false,
                },
                UsageBar {
                    label: "7d".to_string(),
                    pct: 30.0,
                    resets_at: Some(live),
                    used: None,
                    total: None,
                    inference_quota: false,
                },
            ],
            plan: None,
            endpoint: None,
            best_effort: true,
        },
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new("gen".to_string(), None, None)),
        RosterRank::Window(80.0),
        "a best-effort account ranks on the first live 5h bar, not the lapsed head nor the 7d"
    );
}

/// A retyped profile — an endpoint account that used to be OAuth — keeps its
/// old `usage_cache.json` from that earlier life. The leftover is not headroom:
/// the shared cache selector says the account's figures live in the
/// third-party cache, so the rank falls through to that arm exactly as
/// `published_windows_with_label` drops the leftover, never sorting the account on a
/// stale Anthropic window its own published `windows[]` carries none of (#74).
#[test]
fn roster_rank_ignores_a_retyped_profiles_leftover_oauth_cache() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, write_profile_cache};
    use crate::providers::{ThirdPartyStats, UsageBar};
    use crate::usage::{UsageInfo, UsageWindow};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["retyped", "oauth"]);
    let retyped = crate::profile::Profile::new(
        "retyped".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("k".to_string()),
    );
    crate::profile::save_profile(&retyped).expect("save the retyped profile");
    let stamp = |offset_secs: i64| {
        crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + offset_secs)
    };
    let leftover = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 40.0,
            resets_at: Some(stamp(3600)),
        }),
        ..Default::default()
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("retyped"),
        USAGE_CACHE_FILE,
        &leftover,
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "retyped".to_string(),
            None,
            None
        )),
        RosterRank::Unknown,
        "a retyped profile's leftover OAuth cache is not headroom it ranks on",
    );

    // The fall-through lands on the provider's own figures when they exist.
    write_profile_cache(
        &crate::profile::ProfileName::from("retyped"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![UsageBar {
                label: "5h".to_string(),
                pct: 20.0,
                resets_at: Some(stamp(3600)),
                used: None,
                total: None,
                inference_quota: false,
            }],
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "retyped".to_string(),
            None,
            None
        )),
        RosterRank::Window(80.0),
        "the retyped profile ranks on its own live provider bar",
    );

    // Control: the same cache on an OAuth profile still ranks.
    write_profile_cache(
        &crate::profile::ProfileName::from("oauth"),
        USAGE_CACHE_FILE,
        &leftover,
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "oauth".to_string(),
            None,
            None
        )),
        RosterRank::Window(60.0),
        "an OAuth profile's own cache still ranks",
    );
}

/// A 19h-lapsed 5h at the 100% cap still published `5h_used_pct: 100.0` beside
/// the already-filtered `windows[]` (#74): one reply saying two things about one
/// window. A lapsed share reads `null` — the same unknown the dropped row
/// renders — while a live window beside it keeps its number, and an unstamped
/// window stays: no stamp is missing data, not a lapsed window.
#[test]
fn a_folded_live_usage_clause_gates_the_pct_fields_on_window_liveness() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    let stamp = |offset_secs: i64| {
        crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + offset_secs)
    };
    let cache_path = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("work"),
        USAGE_CACHE_FILE,
    )
    .expect("cache path");
    let seeded = |five: Option<crate::usage::UsageWindow>,
                  seven: Option<crate::usage::UsageWindow>| {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from("work"),
            USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                five_hour: five,
                seven_day: seven,
                ..Default::default()
            },
        );
        crate::testutil::set_mtime(
            &cache_path,
            std::time::SystemTime::now() - Duration::from_secs(240),
        );
        fold_delegate_live_usage(
            serde_json::json!({"is_error": false, "result": "ok"}),
            &crate::profile::ProfileName::from("work"),
            delegate_call_endpoint("work", &HashMap::new()),
            None,
            0,
            DigestMode::Skip,
        )
    };

    let live = seeded(
        Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: Some(stamp(3600)),
        }),
        None,
    );
    assert_eq!(live["live_usage"]["5h_used_pct"], 42.0);

    let lapsed = seeded(
        Some(crate::usage::UsageWindow {
            utilization: 100.0,
            resets_at: Some(stamp(-3600)),
        }),
        Some(crate::usage::UsageWindow {
            utilization: 25.0,
            resets_at: Some(stamp(3600)),
        }),
    );
    assert_eq!(
        lapsed["live_usage"]["5h_used_pct"],
        serde_json::Value::Null,
        "a lapsed 5h publishes no share: the row dropped, so the figure beside it is not a reading",
    );
    assert_eq!(
        lapsed["live_usage"]["7d_used_pct"], 25.0,
        "the live 7d beside it keeps its number",
    );

    let unstamped = seeded(
        Some(crate::usage::UsageWindow {
            utilization: 30.0,
            resets_at: None,
        }),
        None,
    );
    assert_eq!(
        unstamped["live_usage"]["5h_used_pct"], 30.0,
        "no stamp is missing data, not a lapsed window: the row stays, the share stays",
    );
}

/// An api-key account whose disk still holds a stale OAuth `usage_cache.json`
/// from an earlier OAuth life ranks off its own provider bars, never the
/// stale Anthropic window — the same stale-leftover read
/// `profile_json::published_windows_with_label` guards against, and the reason
/// `load_usage` answers nothing for an api-key account, dropping the rank
/// onto the provider's own live bars.
#[test]
fn roster_rank_ignores_a_stale_oauth_cache_on_an_api_key_account() {
    use crate::profile::{Profile, save_profile};
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, write_profile_cache};
    use crate::usage::{UsageInfo, UsageWindow};

    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("zai-x");
    save_profile(&Profile::new(
        "zai-x".to_string(),
        Some("https://api.z.ai/api/anthropic".to_string()),
        Some("k".to_string()),
    ))
    .expect("save the profile");
    crate::testutil::register_names(&["zai-x"]);

    // A leftover OAuth cache claiming a nearly-spent 5h window would rank the
    // account Window(5.0) — the stale Anthropic figure, not this account's.
    write_profile_cache(
        &name,
        USAGE_CACHE_FILE,
        &UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 95.0,
                resets_at: None,
            }),
            ..Default::default()
        },
    );
    write_profile_cache(
        &name,
        THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 40.0)]),
    );

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            name.as_ref().to_string(),
            None,
            None
        )),
        RosterRank::Window(60.0),
        "the provider bar answers, the stale OAuth window never reaches the rank",
    );
}

/// The two-wallet ruling (owner 2026-08-28): a profile whose cached rows carry
/// the empty USD wallet BEFORE the funded CNY one ranks on the funded wallet —
/// zero-amount wallets drop, the first funded one is the pick. Driven from the
/// captured cache bytes through the production cache writer, never a
/// hand-built `ThirdPartyStats`.
#[test]
fn a_two_wallet_profile_ranks_on_its_funded_wallet() {
    use crate::testutil::{
        CAPTURED_ONE_WALLET_DS_CACHE, CAPTURED_TWO_WALLET_DS_CACHE,
        write_captured_third_party_cache,
    };

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["two-wallet", "one-wallet"]);
    write_captured_third_party_cache("two-wallet", CAPTURED_TWO_WALLET_DS_CACHE);
    write_captured_third_party_cache("one-wallet", CAPTURED_ONE_WALLET_DS_CACHE);

    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "two-wallet".to_string(),
            None,
            None
        )),
        RosterRank::Balance {
            currency: "CNY".to_string(),
            amount: 498.18,
        },
        "0.00 USD sits first in the cache; the rank must drop it and keep the funded wallet",
    );
    // One-wallet control: nothing to drop, the rank is the wallet as cached.
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "one-wallet".to_string(),
            None,
            None
        )),
        RosterRank::Balance {
            currency: "CNY".to_string(),
            amount: 3640.55,
        },
        "a single-wallet profile ranks exactly as it did before the ruling",
    );
}

/// A profile holding two FUNDED wallets joins exactly one currency group: the
/// first funded one its provider lists. Appearing in both would double a name
/// in the roster, and picking the larger would be the cross-currency compare
/// this whole design refuses to make — so row order, never amount, breaks the
/// tie, and dropping zero-amount wallets (the ruling above) changes nothing
/// here.
#[test]
fn a_two_wallet_profile_ranks_on_the_first_currency_listed() {
    use crate::profile_cache::{THIRD_PARTY_CACHE_FILE, write_profile_cache};
    use crate::providers::{DEEPSEEK_BALANCE_ROW_LABEL, StatRow, StatRowKind, ThirdPartyStats};

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["both-wallets"]);
    let row = |label: &str, value: &str| StatRow {
        label: label.to_string(),
        value: value.to_string(),
        kind: StatRowKind::Body,
        raw: None,
    };
    // DeepSeek's real shape for a dual-wallet account: USD block, then CNY.
    write_profile_cache(
        &crate::profile::ProfileName::from("both-wallets"),
        THIRD_PARTY_CACHE_FILE,
        &ThirdPartyStats {
            is_available: true,
            rows: vec![
                row("USD balance", ""),
                row(DEEPSEEK_BALANCE_ROW_LABEL, "1.19 USD"),
                row("granted", "0.00 USD"),
                row("CNY balance", ""),
                row(DEEPSEEK_BALANCE_ROW_LABEL, "1117.65 CNY"),
            ],
            bars: Vec::new(),
            plan: None,
            endpoint: None,
            best_effort: false,
        },
    );
    assert_eq!(
        roster_rank_for(&crate::profile::Profile::new(
            "both-wallets".to_string(),
            None,
            None
        )),
        RosterRank::Balance {
            currency: "USD".to_string(),
            amount: 1.19,
        },
        "the first balance row wins, not the larger amount",
    );
}

// ---- slice 5: salvage on every lossy exit, and cancel ----

/// Finding 18: a run that never captured a session id used to append nothing at
/// all, so the envelope read as silence against a description that promises a
/// resume handle. Both arms say where they stand.
#[test]
fn a_run_with_no_session_id_says_why_there_is_no_handle() {
    let envelope = super::cancelled_envelope(
        "work",
        "delegate cancelled after 1s".to_string(),
        Duration::from_secs(1),
        &super::StreamCapture::default(),
        None,
    );
    assert!(
        envelope.get("session_id").is_none(),
        "there was no id to hand back"
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("no resume handle"),
        "the silent arm names its own absence: {reason}"
    );
}

/// `cancel` orders a set of jobs, so it is meaningless in the listing mode —
/// refused by name at the boundary (placement rule 4).
#[test]
fn monitor_refuses_cancel_without_job_ids() {
    let _home = HomeSandbox::new();
    let result = call_monitor_args(MonitorArgs {
        job_ids: None,
        cancel: Some(true),
    });
    assert_eq!(result.is_error, Some(true), "a cross-mode call is refused");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("refusal text");
    assert!(
        text.contains("`cancel`") && text.contains("`job_ids`"),
        "the refusal names both halves of the seam: {text}",
    );
}

/// A streaming run that wrote token deltas and nothing else: no `assistant`
/// event completed a block and no terminal `result` line ever landed, so its
/// stdout is unparseable as an envelope. Real events all carry `session_id`,
/// deltas included, which is where the resume handle comes from here.
#[cfg(unix)]
const DELTA_ONLY_STREAM: &str = concat!(
    r#"{"type":"stream_event","session_id":"s9","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"half an "}}}"#,
    "\n",
    r#"{"type":"stream_event","session_id":"s9","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"answer"}}}"#,
    "\n",
);

fn capture_of(stream: &str, lines: usize) -> super::StreamCapture {
    let mut capture = super::StreamCapture::default();
    for line in stream.lines().take(lines) {
        capture.push_line(line);
    }
    capture
}

/// Row 3's demanded shape: a mid-run 402 is the provider's word at ONE instant
/// — a transient pool exhaustion and a topped-up balance both read 402 — so
/// the failure path re-checks the freshest cached balance before naming the
/// balance gone, and the lane stays resumable. With a funded cache, the
/// failure must say the balance may be intact, never the bare provider words
/// as the account's final state.
#[cfg(unix)]
#[test]
fn a_mid_run_402_rechecks_the_balance_before_naming_it_gone() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"402 Insufficient Balance\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-1",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("a non-zero exit classifies as an exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("cached balance reads")
            && reason.contains("api balance")
            && reason.contains("31.45 CNY"),
        "the failure re-checks the balance and reports what it found: {reason}"
    );
    assert!(
        reason.contains("may be intact"),
        "a funded re-check must not name the balance gone: {reason}"
    );
    assert_eq!(
        envelope["session_id"], "sess-402-1",
        "the lane stays resumable through the pinned handle: {envelope}"
    );
}

/// The other arm: when the re-checked cache CONFIRMS the account cannot fund a
/// run, the failure names the balance gone — backed by the fresh verdict, not
/// the provider's bare words.
#[cfg(unix)]
#[test]
fn a_mid_run_402_with_a_confirmed_unfunded_cache_names_the_balance_gone() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_UNFUNDED_CACHE_BYTES,
    );
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"402 Insufficient Balance\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-2",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("confirms the account cannot fund a run")
            && reason.contains("balance too low"),
        "a confirmed unfunded cache names the balance gone: {reason}"
    );
    assert_eq!(
        envelope["session_id"], "sess-402-2",
        "even a dead balance leaves the lane resumable: {envelope}"
    );
}

/// No cached balance is no verdict: the failure says the re-check found
/// nothing, so nothing here declares the account dead.
#[cfg(unix)]
#[test]
fn a_mid_run_402_without_a_cached_balance_says_the_recheck_found_nothing() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"402 Insufficient Balance\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-3",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("holds no cached balance to re-check"),
        "an absent cache is stated, never a guessed balance: {reason}"
    );
    assert!(
        !reason.contains("balance too low") && !reason.contains("intact"),
        "nothing is declared either way without a figure: {reason}"
    );
}

/// The arm is scoped to a 402 refusal: a failure that is not a payment refusal
/// keeps the existing reason shape, byte for byte past the exit clause.
#[cfg(unix)]
#[test]
fn a_non_402_failure_keeps_the_existing_reason() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"auth failed\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-4",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        !reason.contains("402") && !reason.contains("cached balance"),
        "a non-payment failure gains no balance clause: {reason}"
    );
}

/// A clean exit whose stdout was never an envelope can still carry the
/// provider's 402 words — the unparseable reason quotes that stdout raw — so
/// the re-check runs there too, or the provider's words ride the reply as
/// final.
#[cfg(unix)]
#[test]
fn an_unparseable_402_exit_rechecks_the_balance_too() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &super::StreamCapture::from_raw(b"402 Insufficient Balance\n"),
        "work",
        "sess-402-5",
        None,
    );
    let super::RunOutcome::Unparseable(envelope, _) = outcome else {
        panic!("unreadable output classifies as unparseable");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("cached balance reads") && reason.contains("may be intact"),
        "the unparseable arm re-checks the balance before the raw stdout's words \
         stand as final: {reason}"
    );
    assert_eq!(
        envelope["session_id"], "sess-402-5",
        "the lane stays resumable: {envelope}"
    );
}

/// The refusal stems: HTTP's own status text and a quota phrasing are 402
/// refusals; a bare `fund` substring is NOT — "funding canceled" beside an
/// unrelated 402 is not a balance verdict, and a timestamp carrying `402` is
/// not a status at all.
#[cfg(unix)]
#[test]
fn the_402_stems_cover_payment_and_quota_but_not_funding_or_timestamps() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["work"]);
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );

    let payment = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"402 Payment Required\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-6",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = payment else {
        panic!("exit");
    };
    assert!(
        envelope["result"]
            .as_str()
            .expect("reason")
            .contains("cached balance reads"),
        "HTTP's own 402 status text is a refusal: {envelope}"
    );

    let quota = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"402: quota exceeded\n",
        &super::StreamCapture::default(),
        "work",
        "sess-402-7",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = quota else {
        panic!("exit");
    };
    assert!(
        envelope["result"]
            .as_str()
            .expect("reason")
            .contains("cached balance reads"),
        "a quota-exceeded 402 is a refusal: {envelope}"
    );

    for unrelated in [
        "request 402 failed: funding canceled\n".as_bytes(),
        b"logged at 09:28:57.402Z: balance pending\n",
    ] {
        let outcome = super::classify_run(
            std::process::ExitStatus::from_raw(1 << 8),
            unrelated,
            &super::StreamCapture::default(),
            "work",
            "sess-402-8",
            None,
        );
        let super::RunOutcome::Exited { envelope, .. } = outcome else {
            panic!("exit");
        };
        assert!(
            !envelope["result"]
                .as_str()
                .expect("reason")
                .contains("cached balance"),
            "a funding word beside an unrelated 402, and a timestamp token, are \
             not refusals: {envelope}"
        );
    }
}

/// The 401 stems: a 401 naming the api key invalid is the provider's terminal
/// verdict on the KEY. The refusal word must be one a provider actually
/// writes for a dead key, and the status must stand as its own token, so a
/// payment 402, a bare "invalid" beside no 401, and a timestamp's `.401Z`
/// match nothing.
#[test]
fn the_401_stems_cover_a_dead_key_but_not_payment_or_timestamps() {
    for yes in [
        "401 Authentication Fails, Your api_key is invalid",
        "401: invalid api key",
        "401 Unauthorized",
        "401 denied",
    ] {
        assert!(
            super::is_401_invalid(yes),
            "a provider's dead-key refusal is one: {yes:?}"
        );
    }
    for no in [
        "402 Insufficient Balance",
        "401",
        "invalid",
        "logged at 09:28:57.401Z: balance pending",
        "401 Payment Required",
    ] {
        assert!(!super::is_401_invalid(no), "not a dead-key refusal: {no:?}");
    }
}

/// Row 2's demanded shape: a 401 that names the api key invalid is the
/// provider's terminal verdict on the KEY — unlike a 402, nothing re-checks —
/// so the failure names the key dead and the fix, and the lane stays
/// resumable through the pinned handle.
#[cfg(unix)]
#[test]
fn a_mid_run_401_invalid_names_the_key_dead_and_the_fix() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"401 Authentication Fails, Your api_key is invalid\n",
        &super::StreamCapture::default(),
        "work",
        "sess-401-1",
        Some(42),
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("a non-zero exit classifies as an exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("naming the api key invalid")
            && reason.contains("dropped this account's cached balance")
            && reason.contains("clauth login work --api-key"),
        "the failure names the key dead, the invalidation, and the fix: {reason}"
    );
    assert!(
        !reason.contains("cached balance reads"),
        "a 401 is a terminal key verdict, never the 402 re-check: {reason}"
    );
    assert_eq!(
        envelope["session_id"], "sess-401-1",
        "the lane stays resumable through the pinned handle: {envelope}"
    );
}

/// The whole failure reply after a 401 invalid key, byte for byte, on an
/// account with no proxy claim: its fix is the api-key re-capture.
#[cfg(unix)]
#[test]
fn a_mid_run_401_reply_on_a_non_proxy_account_is_pinned_by_equality() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"401 Authentication Fails, Your api_key is invalid\n",
        &super::StreamCapture::default(),
        "work",
        "sess-401-4",
        Some(42),
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("a non-zero exit classifies as an exit");
    };
    assert_eq!(
        envelope["result"].as_str(),
        Some(
            "claude exited with 1: 401 Authentication Fails, Your api_key is invalid. the \
             provider refused this run (401) naming the api key invalid; clauth dropped this \
             account's cached balance — `profiles` shows no figure for 'work' until the key is \
             re-captured (`clauth login work --api-key`). pick the run back up with \
             `session_id: \"<session_id>\"`"
        )
    );
}

/// A proxy account's key is the proxy's to mint, so the same 401 reply on one
/// names the re-capture through its proxy, the one login clauth takes for it;
/// the rest of the reply is the non-proxy one's.
#[cfg(unix)]
#[test]
fn a_mid_run_401_reply_on_a_proxy_account_names_the_login_through_its_proxy() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let service = crate::proxy::Service::parse("stub").unwrap();
    let outcome = super::classify_run_with(
        super::Isolation::Shared,
        None,
        std::process::ExitStatus::from_raw(1 << 8),
        b"401 Authentication Fails, Your api_key is invalid\n",
        &super::StreamCapture::default(),
        "px",
        "sess-401-5",
        Some(42),
        Some(&service),
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("a non-zero exit classifies as an exit");
    };
    assert_eq!(
        envelope["result"].as_str(),
        Some(
            "claude exited with 1: 401 Authentication Fails, Your api_key is invalid. the \
             provider refused this run (401) naming the api key invalid; clauth dropped this \
             account's cached balance — `profiles` shows no figure for 'px' until the key is \
             re-captured (`clauth login px --proxy stub`). pick the run back up with \
             `session_id: \"<session_id>\"`"
        )
    );
}

/// The arm is scoped to a profile the third-party fetch leg credentials with a
/// key at all: an OAuth profile's 401 is a different disease with its own
/// arms, so no fingerprint means no clause and no invalidation.
#[cfg(unix)]
#[test]
fn a_mid_run_401_without_a_fetch_fingerprint_keeps_the_plain_reason() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"401 Authentication Fails, Your api_key is invalid\n",
        &super::StreamCapture::default(),
        "work",
        "sess-401-2",
        None,
    );
    let super::RunOutcome::Exited { envelope, .. } = outcome else {
        panic!("exit");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        !reason.contains("naming the api key invalid") && !reason.contains("cached balance"),
        "without a fetch credential the reason stays byte-for-byte plain: {reason}"
    );
}

/// A clean exit whose stdout was never an envelope can still carry the 401
/// words — the unparseable reason quotes that stdout raw — so the dead-key
/// verdict rides that arm too.
#[cfg(unix)]
#[test]
fn an_unparseable_401_exit_names_the_key_dead_too() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &super::StreamCapture::from_raw(b"401 invalid api key\n"),
        "work",
        "sess-401-3",
        Some(7),
    );
    let super::RunOutcome::Unparseable(envelope, _) = outcome else {
        panic!("unreadable output classifies as unparseable");
    };
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("naming the api key invalid"),
        "the unparseable arm names the dead key too: {reason}"
    );
}

/// The write half: a proven dead key drops the balance marker `profiles`
/// reads (the third-party cache) and records the fingerprint-bound verdict
/// the daemon feed and the refusal splitter demote the row with. The verdict
/// binds to one fingerprint, so a re-login stops it applying on its own.
#[test]
fn record_dead_key_drops_the_balance_cache_and_records_the_fingerprint_verdict() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("work");
    crate::testutil::register_names(&["work"]);
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );
    let cache = crate::profile_cache::profile_cache_path(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("cache path");
    assert!(cache.exists(), "the precondition: a cached balance exists");

    super::record_dead_key(&name, 42, None);

    assert!(
        !cache.exists(),
        "the balance marker profiles reads is gone: {cache:?}"
    );
    assert!(
        crate::profile_cache::auth_expired_matches(&name, 42),
        "the verdict matches the fingerprint that produced the 401"
    );
    assert!(
        !crate::profile_cache::auth_expired_matches(&name, 43),
        "a verdict for any other credential is inert"
    );
}

/// F8/M4: the dead-key gate drops a NEW key's cache only when the delegate was
/// launched under that key — a dead key fired for K1 after an edit to K2 keeps
/// K2's balance cache.
#[test]
fn record_dead_key_keeps_a_newer_keys_cache() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("work");
    crate::testutil::register_names(&["work"]);
    let k1 = crate::profile::Profile::new(
        "work".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("k1".to_string()),
    );
    crate::profile::save_profile(&k1).expect("save k1");
    let spawn_third_party = crate::usage::third_party_identity(
        k1.provider,
        k1.api_key.as_deref(),
        k1.console.as_ref(),
        k1.base_url.as_deref(),
    );
    // Another process edits the key to K2 before the delegate finishes.
    let k2 = crate::profile::Profile::new(
        "work".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("k2".to_string()),
    );
    crate::profile::save_profile(&k2).expect("save k2");
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );
    let cache = crate::profile_cache::profile_cache_path(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("cache path");

    super::record_dead_key(&name, 42, spawn_third_party);

    assert!(
        cache.exists(),
        "the newer key's balance cache must survive a stale dead-key drop"
    );
}

/// A run launched with no third-party identity cannot speak for the account
/// the disk now holds one for: its 401 records nothing and drops nothing.
#[test]
fn record_dead_key_from_a_run_with_no_identity_writes_nothing() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("work");
    crate::testutil::register_names(&["work"]);
    let profile = crate::profile::Profile::new(
        "work".to_string(),
        Some("https://api.deepseek.com".to_string()),
        Some("k1".to_string()),
    );
    crate::profile::save_profile(&profile).expect("save profile");
    crate::testutil::write_captured_third_party_cache(
        "work",
        crate::testutil::DEEPSEEK_CACHE_BYTES,
    );
    let cache = crate::profile_cache::profile_cache_path(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("cache path");
    let fp = crate::usage::profile_credential_fingerprint(&profile)
        .expect("a keyed third-party profile has a credential fingerprint");
    let key = crate::usage::profile_key_fingerprint(&profile).expect("a key fingerprint");

    super::record_dead_key(&name, fp, None);

    assert!(cache.exists(), "the balance cache must survive");
    assert!(
        !crate::profile_cache::dead_key_matches(&name, key),
        "no dead-key record may be written"
    );
    assert!(
        !crate::profile_cache::auth_expired_matches(&name, fp),
        "no usage-credential verdict may be written"
    );
}

/// An Alibaba delegate's 401 kills the api key, not the console session its
/// usage fetch reads: the account reads key-rejected while the status feed
/// publishes no dead usage credential for it.
#[test]
fn record_dead_key_on_alibaba_marks_the_key_and_leaves_the_usage_credential_live() {
    let _home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ali-key".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-ali-key".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    let name = crate::profile::ProfileName::from("ali-key");
    let mut profile = crate::profile::load_profile(&name).expect("load profile");
    profile.console = Some(crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    crate::profile::save_profile(&profile).expect("save console login");
    let profile = crate::profile::load_profile(&name).expect("load profile");
    let fp = crate::usage::profile_credential_fingerprint(&profile).expect("credentialed");
    let spawn_third_party = crate::usage::third_party_identity(
        profile.provider,
        profile.api_key.as_deref(),
        profile.console.as_ref(),
        profile.base_url.as_deref(),
    );

    super::record_dead_key(&name, fp, spawn_third_party);

    assert!(
        crate::fallback::third_party_key_rejected(&profile, &name),
        "the 401 marks the key rejected"
    );
    let config = crate::profile::load_config().expect("load config");
    let entries = crate::daemon::build_profile_entries(
        &config,
        300_000,
        None,
        false,
        &crate::claude_jobs::job_trees(),
    );
    let entry = entries
        .iter()
        .find(|e| e.name == "ali-key")
        .expect("the account has a status entry");
    assert_eq!(
        entry.fetch_status, None,
        "a dead key on a live console is no dead usage credential"
    );
}

/// Finding 13, the non-zero-exit half. The account's window is spent whether or
/// not clauth keeps the output, so a crash after six kilobytes of answer must
/// not hand back a bare stderr string with the text and the resume handle
/// sitting in locals two lines away.
///
/// Driven through the classifier rather than a hand-built envelope: a fake
/// `claude` asserts nothing about the real envelope contract, so the salvage is
/// pinned on a real `ExitStatus` instead. `#[cfg(unix)]` because
/// `ExitStatusExt::from_raw` is the only constructor for one, and its wait-status
/// encoding is a unix thing.
#[cfg(unix)]
#[test]
fn a_non_zero_exit_still_hands_back_what_the_run_produced() {
    use std::os::unix::process::ExitStatusExt;

    let capture = capture_of(STREAM, 4);
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"boom: auth failed\n",
        &capture,
        "work",
        "sess-pinned-ctl",
        None,
    );
    let super::RunOutcome::Exited {
        envelope,
        throttle_scan,
    } = outcome
    else {
        panic!("a non-zero exit classifies as an exit");
    };
    assert_eq!(envelope["is_error"], true);
    assert_eq!(
        envelope["partial_result"], "alpha",
        "the text the run had written survives the crash"
    );
    assert_eq!(
        envelope["session_id"], "s1",
        "the handle that finishes the work without paying for it twice"
    );
    assert!(
        envelope.get("timed_out").is_none(),
        "no deadline fired: {envelope}"
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.starts_with("claude exited with 1: boom: auth failed"),
        "the existing reason text is kept, with the salvage clauses after it: {reason}"
    );
    assert!(
        reason.contains("`partial_result`") && reason.contains("session_id"),
        "the reason names both salvage clauses: {reason}"
    );
    assert!(
        throttle_scan.contains("boom: auth failed"),
        "the rate-limit scan text comes back for the caller to record: {throttle_scan}"
    );
}

/// An isolated delegate's failure helper: a real spawn (`FakeClaude` printing
/// the named stderr and exiting 1) of an agent run on the admitted fixture, so
/// the clause the classifier keys on is the run's own isolation and agent
/// spelling, never a classifier argument a hand-built call could spoof.
#[cfg(unix)]
fn scripted_agent_failure_reason(
    isolation: Isolation,
    subagent_type: Option<&str>,
    stderr: &str,
) -> String {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    // `ProfileRuntime::acquire` refuses a start when `~/.claude` is absent.
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    seed_credit_spend_target(&home, None, false, true);
    let mut fake = FakeClaude::new(&home);
    fake.set_scripted_failure(stderr, "1");
    let envelope = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type,
        allowed_tools: None,
        permission_mode: None,
        isolation,
        depth: 0,
        handoff: None,
    })
    .expect("a non-zero exit is an envelope, never a transport error");
    envelope["result"].as_str().expect("reason").to_owned()
}

/// The startup-failure hint: a `subagent_type` spelled from the roster the
/// caller sees in its own shared session dies as Claude Code's
/// `--agent '<name>' not found` startup line on an isolated run — and the
/// failure must say so, keyed on the run's own isolation flag and the agent
/// spelling the spawn carried, never on a roster or built-in list (those
/// differ per box). Pinned by equality against the composed fixture: the
/// child's stderr is scripted, so every interpolated value is fixed.
#[cfg(unix)]
#[test]
fn an_isolated_agents_startup_failure_hints_at_dropping_isolated() {
    let reason = scripted_agent_failure_reason(
        Isolation::Isolated,
        Some("agents:code-explorer"),
        "--agent 'agents:code-explorer' not found. Available agents: claude, Explore, \
         general-purpose, Plan, statusline-setup.",
    );
    assert_eq!(
        reason,
        "claude exited with 1: --agent 'agents:code-explorer' not found. Available agents: \
         claude, Explore, general-purpose, Plan, statusline-setup. an `isolated: true` \
         delegate loads no plugin or user agents: drop `isolated` to run \
         `agents:code-explorer`. pick the run back up with `session_id: \"<session_id>\"`",
        "the hint rides the reason whole, after the child's own words: {reason}"
    );
}

/// The clause is scoped to isolated runs: the same startup failure on a shared
/// delegate is the caller's own spelling problem — the shared run loads the
/// agents the roster named — so the reason is the bare classifier text.
#[cfg(unix)]
#[test]
fn a_shared_agents_startup_failure_carries_no_isolated_hint() {
    let reason = scripted_agent_failure_reason(
        Isolation::Shared,
        Some("agents:code-explorer"),
        "--agent 'agents:code-explorer' not found. Available agents: claude, Explore, \
         general-purpose, Plan, statusline-setup.",
    );
    assert_eq!(
        reason,
        "claude exited with 1: --agent 'agents:code-explorer' not found. Available agents: \
         claude, Explore, general-purpose, Plan, statusline-setup.. pick the run back up with \
         `session_id: \"<session_id>\"`",
        "a shared run's failure is the bare reason, no hint: {reason}"
    );
}

/// No `subagent_type`, no hint: an isolated run whose `--agent` (or anything
/// else) died at startup names its own failure, never an `isolated` flag the
/// call never set.
#[cfg(unix)]
#[test]
fn an_isolated_run_without_an_agent_failure_names_no_agent_hint() {
    let reason = scripted_agent_failure_reason(
        Isolation::Isolated,
        None,
        "--agent 'agents:code-explorer' not found. Available agents: claude, Explore, \
         general-purpose, Plan, statusline-setup.",
    );
    assert_eq!(
        reason,
        "claude exited with 1: --agent 'agents:code-explorer' not found. Available agents: \
         claude, Explore, general-purpose, Plan, statusline-setup.. pick the run back up with \
         `session_id: \"<session_id>\"`",
        "an agentless isolated run's failure is the bare reason: {reason}"
    );
}

/// Any other failure on an isolated agent run keeps the bare reason: the hint
/// keys on Claude Code's `--agent '<name>' not found` startup line, so an
/// unrelated stderr never suggests dropping `isolated`.
#[cfg(unix)]
#[test]
fn an_isolated_agent_runs_other_failure_keeps_the_bare_reason() {
    let reason = scripted_agent_failure_reason(
        Isolation::Isolated,
        Some("agents:code-explorer"),
        "boom: something else entirely",
    );
    assert_eq!(
        reason,
        "claude exited with 1: boom: something else entirely. pick the run back up with \
         `session_id: \"<session_id>\"`",
        "an unrelated failure is the bare reason, no hint: {reason}"
    );
}

/// A grandchild that inherits the child's stderr keeps the stderr reader parked
/// past the child's exit, so the take must proceed on its bounded grace rather
/// than wedge the run — and its liveness record — on the grandchild's pipe. The
/// shim exits at once while a grandchild subshell holds stderr for 30 s, far
/// past the bound asserted here, and the run still returns in time with
/// whatever the pipe carried (nothing: the child printed no stderr).
#[cfg(unix)]
#[test]
fn a_grandchild_holding_stderr_past_the_exit_does_not_wedge_the_run() {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    // `ProfileRuntime::acquire` refuses a start when `~/.claude` is absent.
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    seed_credit_spend_target(&home, None, false, true);
    let mut fake = FakeClaude::new(&home);
    fake.set_grandchild_hold("30");
    let started = std::time::Instant::now();
    let envelope = run_delegate(DelegateOpts {
        profile: "capped",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect("the run returns on the child's exit, not on the grandchild's");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the run finalizes on the child's exit, well under the grandchild's 30 s \
         hold: {elapsed:?}"
    );
    assert!(
        envelope.get("result").is_some(),
        "the failure envelope still hands back a reason: {envelope}"
    );
}

/// Finding 13, the unparseable half: a clean exit whose stdout was never an
/// envelope loses exactly as much, and for the same reason. `#[cfg(unix)]` for
/// the same reason as the arm above.
#[cfg(unix)]
#[test]
fn an_unparseable_envelope_still_hands_back_what_the_run_produced() {
    use std::os::unix::process::ExitStatusExt;

    let capture = capture_of(DELTA_ONLY_STREAM, 2);
    assert!(
        super::parse_delegate_envelope(capture.envelope_src().trim()).is_err(),
        "the precondition: this run's stdout is not an envelope"
    );
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &capture,
        "work",
        "sess-pinned-ctl",
        None,
    );
    let super::RunOutcome::Unparseable(envelope, _) = outcome else {
        panic!("a clean exit with unreadable output classifies as unparseable");
    };
    assert_eq!(envelope["is_error"], true);
    assert_eq!(envelope["partial_result"], "half an answer");
    assert_eq!(envelope["session_id"], "s9");
    assert!(
        envelope.get("timed_out").is_none(),
        "no deadline fired: {envelope}"
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.starts_with("failed to parse claude output"),
        "the existing reason text is kept: {reason}"
    );
}

/// Row 2's demanded shape: every completion arm carries the session id clauth
/// PINNED at the spawn — the child runs under it by `--session-id`/`--resume`,
/// so it is the run's own id, never a guess — even when no streamed event ever
/// named one (a pinned-format run, a run dead before its first event, an
/// envelope the child wrote without the key). A captured id, when one exists,
/// wins: it is the same run's own.
#[cfg(unix)]
#[test]
fn every_completion_arm_stamps_the_pinned_session_id() {
    use std::os::unix::process::ExitStatusExt;

    // Envelope arm: a clean exit whose terminal result carries no session_id.
    let mut bare_result = super::StreamCapture::default();
    bare_result.push_line(r#"{"type":"result","result":"done"}"#);
    let super::RunOutcome::Envelope { envelope, .. } = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &bare_result,
        "work",
        "sess-pinned-1",
        None,
    ) else {
        panic!("a clean parsed envelope classifies as one");
    };
    assert_eq!(
        envelope["session_id"], "sess-pinned-1",
        "the pinned id rides a bare envelope: {envelope}"
    );

    // Exited arm: a non-zero exit whose capture never saw an id. The pinned id
    // rides the salvage, and the reason must not claim no handle exists.
    let super::RunOutcome::Exited { envelope, .. } = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"boom\n",
        &super::StreamCapture::default(),
        "work",
        "sess-pinned-1",
        None,
    ) else {
        panic!("a non-zero exit classifies as an exit");
    };
    assert_eq!(
        envelope["session_id"], "sess-pinned-1",
        "the pinned id rides the exit salvage: {envelope}"
    );
    assert!(
        !envelope["result"]
            .as_str()
            .expect("reason")
            .contains("no session id ever reached clauth"),
        "the reason never denies a handle the stamp just attached: {envelope}"
    );

    // Unparseable arm: a clean exit whose output was no envelope, no id.
    let super::RunOutcome::Unparseable(envelope, _) = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &super::StreamCapture::default(),
        "work",
        "sess-pinned-1",
        None,
    ) else {
        panic!("unreadable output classifies as unparseable");
    };
    assert_eq!(
        envelope["session_id"], "sess-pinned-1",
        "the pinned id rides the unparseable salvage: {envelope}"
    );

    // A captured id wins: the stream named the session itself.
    let capture = capture_of(STREAM, 4);
    let super::RunOutcome::Exited { envelope, .. } = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"boom\n",
        &capture,
        "work",
        "sess-pinned-1",
        None,
    ) else {
        panic!("exit");
    };
    assert_eq!(
        envelope["session_id"], "s1",
        "a captured id is the run's own and is kept: {envelope}"
    );
}

/// 660's demanded shape: an in-band error envelope — a clean exit whose
/// terminal result carries `is_error` (the shape the rate-limit recording
/// documents for a caller-pinned `--output-format json`) — must hand the scan
/// to the recording site, or a 401 that rides the envelope leaves the healthy
/// balance listed and the next lane briefed onto the dead key. The envelope
/// itself stays verbatim: the arm stamps the id and nothing else, so the
/// dead-key clause rides the failure arms alone.
#[cfg(unix)]
#[test]
fn an_in_band_error_envelope_carries_the_scan_to_the_recording_site() {
    use std::os::unix::process::ExitStatusExt;

    let _home = HomeSandbox::new();
    let mut capture = super::StreamCapture::default();
    capture.push_line(r#"{"type":"result","is_error":true,"result":"401 invalid api key"}"#);
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &capture,
        "work",
        "sess-401-4",
        Some(42),
    );
    let super::RunOutcome::Envelope {
        envelope,
        throttle_scan,
    } = outcome
    else {
        panic!("a clean parsed envelope classifies as one");
    };
    assert!(
        throttle_scan.contains("401 invalid api key"),
        "the in-band envelope's words reach the recording site's scan: {throttle_scan}"
    );
    assert_eq!(
        envelope["session_id"], "sess-401-4",
        "the pinned id rides it: {envelope}"
    );
    assert_eq!(
        envelope["result"], "401 invalid api key",
        "the envelope is the child's self-report, verbatim — no clause is injected: {envelope}"
    );
}

/// The listing is where a caller finds a completed job's id, and the resume
/// sentence is what makes the pair-loop possible: a DONE row's session is no
/// longer held, so its id is a handle now, exactly like an orphaned row's.
#[test]
fn a_done_jobs_listing_renders_the_resume_sentence() {
    let _home = HomeSandbox::new();
    let id = "d-779700-0";
    jobs::write_done_parts(
        id,
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({
            "profile": "work",
            "is_error": false,
            "result": "ok",
            "session_id": "sess-done-1",
        }),
    )
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: None,
        cancel: None,
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains(&format!("job `{id}` done"))
            && text.contains("resume with session id `sess-done-1`"),
        "a done row names the id a resume takes, so a collected completion is \
         resumable from the listing alone: {text}"
    );
}

/// The verify line's pair-loop: the delivered id is the transcript's own, so a
/// resume with it resolves the workspace instead of refusing "no transcript
/// for it". Driven against a fixture transcript in the sandbox's global store,
/// the same store `resolve_resume_workspace` walks.
#[test]
fn a_resume_with_the_delivered_id_resolves_the_transcript() {
    let _home = HomeSandbox::new();
    let id = "d-779800-0";
    jobs::write_done_parts(
        id,
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({
            "profile": "work",
            "is_error": false,
            "result": "ok",
            "session_id": "sess-r2-1",
        }),
    )
    .unwrap();
    let projects = crate::profile::claude_dir()
        .expect("claude dir")
        .join("projects");
    let slug = projects.join("-w-r2");
    std::fs::create_dir_all(&slug).expect("projects dir");
    // The workspace the transcript records must exist on disk — a resume
    // resolves into it, and a missing dir is its own named refusal.
    let workspace = _home.home().join("w-r2");
    std::fs::create_dir_all(&workspace).expect("workspace dir");
    std::fs::write(
        slug.join("sess-r2-1.jsonl"),
        format!(
            "{{\"type\":\"user\",\"cwd\":{},\"message\":{{\"content\":\"hi\"}}}}\n",
            serde_json::Value::String(workspace.to_string_lossy().into_owned())
        ),
    )
    .expect("transcript fixture");

    // The collect hands the id back inside the envelope...
    let result = call_monitor(id);
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains("sess-r2-1"),
        "the collected completion carries the resumable session id: {text}"
    );
    // ...and the resume with that exact id resolves the transcript's workspace.
    let (resolved, agent) =
        super::resolve_resume_workspace("sess-r2-1").expect("the transcript resolves");
    assert_eq!(
        resolved, workspace,
        "resume with the delivered id replays the transcript, not a refusal"
    );
    assert_eq!(
        agent, None,
        "the fixture transcript records no agent-setting"
    );
    // Control: a guessed id keeps the honest refusal, named.
    let err = super::resolve_resume_workspace("sess-guessed").expect_err("no such transcript");
    assert!(
        err.contains("no transcript for it"),
        "a guessed id keeps the named refusal: {err}"
    );
}

/// The registry is a direct handle rather than a flag in the job file: the
/// detached task runs in this same process. An entry lives exactly as long as
/// the run does, so a stale id can never stop a later job that reuses it.
///
/// The flag is the CALLER's, which is the half a run handed off mid-flight
/// depends on: it is already reading its own, so an entry minted around a fresh
/// one would leave its id cancellable in name only.
#[test]
fn the_cancel_registry_holds_a_flag_only_while_the_run_is_registered() {
    let id = "d-777000-0";
    assert!(!super::cancel_job(id), "nothing is registered under it yet");
    let flag = std::sync::Arc::new(super::StopFlag::default());
    let guard = super::CancelGuard::register(id, std::sync::Arc::clone(&flag));
    let read = || flag.cancel.load(std::sync::atomic::Ordering::Relaxed);
    assert!(!read(), "registering does not cancel");
    assert!(super::cancel_job(id), "a registered id is held");
    assert!(
        read(),
        "the flag the supervision loop reads is the one `cancel_job` set"
    );
    drop(guard);
    assert!(
        !super::cancel_job(id),
        "a deregistered id can no longer be cancelled"
    );
}

/// `cancel: true` marks the named jobs and then runs the ordinary collect, so
/// the caller receives what they produced in the same call. The job here is
/// already finalized: the grace exists for a real run's teardown, and this test
/// is about the cancel rather than the wait. A death that predates the ask
/// earns no verdict — the file's mtime dates the finalize before the call — so
/// the note is the ask alone and the row below reports the outcome.
#[test]
fn cancelling_a_live_job_flips_its_flag_and_the_reply_says_so() {
    let _home = HomeSandbox::new();
    let id = "d-778000-0";
    jobs::write_done_parts(
        id,
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": true, "result": "half an answer"}),
    )
    .unwrap();
    let flag = std::sync::Arc::new(super::StopFlag::default());
    let _guard = super::CancelGuard::register(id, std::sync::Arc::clone(&flag));
    // Past any clock-sampling noise, so the file's mtime sits strictly before
    // the ask inside the call — without this the wall age can floor to 0 ms
    // and the no-verdict expectation flakes.
    std::thread::sleep(std::time::Duration::from_millis(100));

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    assert!(
        flag.cancel.load(std::sync::atomic::Ordering::Relaxed),
        "the running loop's own flag is what `cancel: true` sets"
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert!(
        text.contains(&format!("asked `{id}` to stop")),
        "the reply names the job it asked to stop: {text}"
    );
    assert!(
        text.contains("half an answer"),
        "and hands back what that job produced, in the same call: {text}"
    );
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("asked `{id}` to stop; each hands back whatever it had produced."),
        "a death that predates the ask renders no verdict: {text}"
    );
    assert_eq!(
        result.content.len(),
        1,
        "the cancel report rides the reply's own single block"
    );
}

/// A named id this server holds no run for is NAMED with the fact the store
/// holds about it, never the old hedge that named nothing actionable. A record
/// that is already DONE says so — the ask has nothing left to stop, and the row
/// below hands the result back.
#[test]
fn cancelling_a_finished_job_this_server_does_not_hold_says_it_finished() {
    let _home = HomeSandbox::new();
    let id = "d-779000-0";
    jobs::write_done_parts(
        id,
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "landed first"}),
    )
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("already finished: `{id}`."),
        "a done record is named as finished, not hedged: {text}"
    );
    assert!(
        text.contains("landed first"),
        "the row below still hands the result back: {text}"
    );
    assert_eq!(
        result.content.len(),
        1,
        "one content block per reply, cancel report included"
    );
}

/// A running record owned by THIS server with no registry entry is the
/// finalize window: the entry drops only after the result is on disk, so an
/// unheld id over a live self-owned record means the finish is already landing.
#[test]
fn cancelling_an_unheld_self_owned_running_record_says_it_is_finishing() {
    let _home = HomeSandbox::new();
    let id = "d-779100-0";
    let _marker = jobs::hold_server_marker().expect("hold the server marker");
    jobs::write_running(&jobs::RunningSpec {
        owner_pid: std::process::id(),
        owner_started_at: jobs::server_started_at(),
        ..running_spec(id, "work", crate::usage::now_ms())
    })
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("already finishing: `{id}`."),
        "an unheld self-owned running record is the finalize window: {text}"
    );
}

/// The row's demanded shape: cancel on a job whose server is GONE ends the row.
/// The note names the gone server; the collect below converts the record to a
/// stopped tombstone, answers the stop copy with the surviving handle, and
/// consumes it.
#[test]
fn cancelling_a_job_whose_server_is_gone_removes_its_row_and_says_so() {
    let _home = HomeSandbox::new();
    let id = "d-779200-0";
    jobs::write_heartbeat_with_session(
        &jobs::RunningSpec {
            owner_pid: 42_424,
            ..running_spec(id, "work", crate::usage::now_ms())
        },
        0,
        "",
        Some("sess-gone-1"),
    )
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("`{id}` was started by a server that is gone."),
        "the old 'earlier server process' hedge is gone; the note names the fact: {text}"
    );
    assert!(
        text.contains("was stopped when its session exited") && text.contains("sess-gone-1"),
        "the row below renders the stop copy with the handle: {text}"
    );
    assert!(
        jobs::read(id).is_none(),
        "the cancel ended the dead job's row"
    );
}

/// The pid-reuse corner: a record minted by a DEAD server whose pid this
/// process now holds must not read as this server's. The owner start stamp is
/// what tells the two epochs apart — the pid is ours, the stamp is not, so the
/// cancel names the gone server instead of the false "already finishing".
#[test]
fn cancelling_a_record_from_a_dead_epoch_of_this_pid_names_the_gone_server() {
    let _home = HomeSandbox::new();
    let id = "d-779150-0";
    let _marker = jobs::hold_server_marker().expect("hold the server marker");
    jobs::write_running(&jobs::RunningSpec {
        owner_pid: std::process::id(),
        owner_started_at: 1,
        ..running_spec(id, "work", crate::usage::now_ms())
    })
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("`{id}` was started by a server that is gone."),
        "a dead epoch of this pid is a gone server, never a self-owned run: {text}"
    );
    assert!(
        jobs::read(id).is_none(),
        "the collect below reaped the dead epoch's row"
    );
}

/// A job owned by ANOTHER live server cannot be stopped from here — its flag
/// lives in that server's process — so the note names the owning server: pid,
/// age, account and the run's own session id when the record carries one.
/// The row is left alone.
#[test]
fn cancelling_a_job_owned_by_a_live_foreign_server_names_that_server() {
    let _home = HomeSandbox::new();
    let id = "d-779300-0";
    let _marker = jobs::hold_foreign_server_marker_for_test(999_999);
    jobs::write_heartbeat_with_session(
        &jobs::RunningSpec {
            owner_pid: 999_999,
            owner_started_at: 1_700_000_000_000,
            ..running_spec(id, "work", crate::usage::now_ms())
        },
        0,
        "",
        Some("sess-foreign-1"),
    )
    .unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert!(
        note.starts_with(&format!("`{id}` is owned by a live server on `work` (pid")),
        "the owning server is named with its account: {text}"
    );
    assert!(
        note.contains("session sess-foreign-1"),
        "the run's own session id rides the clause when the record carries one: {text}"
    );
    assert!(
        note.contains("cancel it from that server's session"),
        "the fix clause names the only surface that can stop it: {text}"
    );
    assert!(
        jobs::read(id).is_some(),
        "a live owner's row is not touched by a foreign cancel"
    );
}

/// An ownerless running record — one an older server wrote — keeps the hedge:
/// nothing on disk says whose it was, and the silence window is the only judge.
#[test]
fn cancelling_an_ownerless_running_record_keeps_the_hedge() {
    let _home = HomeSandbox::new();
    let id = "d-779400-0";
    jobs::write_running(&running_spec(id, "work", crate::usage::now_ms())).unwrap();

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!(
            "no running delegate here for `{id}`: it may already be finishing, or it may have been started by an earlier server process."
        ),
        "a record nothing can attribute keeps the hedged sentence: {text}"
    );
}

/// The sweep's tombstone — a stopped blocking run's converted record — is the
/// dead arm of the cancel's derivation: its owner is gone, so the note names
/// the gone server and the row renders the stop copy, never "already
/// finished" (the tombstone carries no result).
#[test]
fn cancelling_a_tombstone_names_the_gone_server_and_renders_the_stop_copy() {
    let _home = HomeSandbox::new();
    let id = "d-779450-0";
    jobs::write_heartbeat_with_session(
        &jobs::RunningSpec {
            kind: jobs::RecordKind::Liveness,
            owner_pid: 42_424,
            ..running_spec(id, "work", crate::usage::now_ms())
        },
        0,
        "",
        Some("sess-tomb-2"),
    )
    .unwrap();
    jobs::gc_running_corpses(crate::usage::now_ms());

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![id.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("`{id}` was started by a server that is gone."),
        "a tombstone is the gone-server bucket, never a finished job: {text}"
    );
    assert!(
        text.contains("was stopped when its session exited") && text.contains("sess-tomb-2"),
        "the row below renders the stop copy with the handle: {text}"
    );
    assert!(
        jobs::read(id).is_none(),
        "the collect removed the tombstone it answered"
    );
}

/// A cancelled run finalizes like every other outcome. A file left `running`
/// would poll forever.
#[test]
fn a_cancelled_run_finalizes_as_a_done_error_rather_than_stranding() {
    let _home = HomeSandbox::new();
    let capture = capture_of(STREAM, 4);
    let envelope = super::cancelled_envelope(
        "work",
        "delegate cancelled after 42s".to_string(),
        Duration::from_secs(42),
        &capture,
        None,
    );
    assert_eq!(envelope["is_error"], true);
    assert_eq!(envelope["cancelled"], true);
    assert!(
        envelope.get("timed_out").is_none(),
        "a cancel is a decision, not a deadline: {envelope}"
    );
    assert_eq!(envelope["partial_result"], "alpha");
    assert_eq!(envelope["session_id"], "s1");

    // The finalize `launch_background_delegate` runs on every outcome.
    let id = "d-780000-0";
    jobs::write_done_parts(id, "work", 1, None, None, false, envelope).unwrap();
    let record = jobs::read(id).expect("the job file is finalized");
    assert_eq!(
        record.state,
        jobs::JobState::Done,
        "never stranded `running`"
    );
    assert_eq!(
        record.envelope.expect("envelope")["is_error"],
        true,
        "and finalized as an error, so a client branching on it reads the stop"
    );
}

// ---- slice 5 fix round ----

/// Structural validation THEN the destructive op, in that order. Partitioning
/// the ids through `cancel_job` first killed the live runs in a list the very
/// next check refuses, which is a spend with no undo made on the way to
/// answering "no".
#[test]
fn a_refused_job_ids_list_cancels_nothing() {
    let _home = HomeSandbox::new();
    let live = "d-781000-0";
    let flag = std::sync::Arc::new(super::StopFlag::default());
    let _guard = super::CancelGuard::register(live, std::sync::Arc::clone(&flag));
    let mut ids: Vec<String> = (0..256).map(|i| format!("d-{i}-0")).collect();
    ids.push(live.to_string());

    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(ids),
        cancel: Some(true),
    });
    assert_eq!(result.is_error, Some(true));
    // The pin holds the whole sentence, fix clause included, for the same
    // placement rule 4's corollary reason as the batch cap test: the refusal is the whole
    // reply here, so nothing else carries the lesson.
    assert_eq!(
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("refusal text"),
        "error: `job_ids` capped at 256 ids; got 257 — split the ids across calls of 256 or fewer",
        "the refusal is the whole reply: nothing was cancelled to report"
    );
    assert!(
        !flag.cancel.load(std::sync::atomic::Ordering::Relaxed),
        "a list the server refuses must not have stopped a run on its way to being refused"
    );
}

/// An id that could never name a job file is not an unheld job. It used to get
/// the two-cause hedge prepended to its own structural refusal, which reads as
/// though clauth went looking for it.
#[test]
fn cancelling_an_unsafe_job_id_refuses_it_rather_than_hedging_it() {
    let _home = HomeSandbox::new();
    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec!["../etc".to_string()]),
        cancel: Some(true),
    });
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("refusal text"),
        "error: invalid job_id",
        "the structural refusal is the whole reply"
    );

    // Several ids do not refuse over one unsafe member — it resolves to
    // `unknown` in its own slot — so the note is what has to leave it alone. A
    // done record for the safe id makes a note clause exist, so the pin reads
    // the NOTE itself rather than the batch's own first row.
    jobs::write_done_parts(
        "d-1-0",
        "work",
        1,
        None,
        None,
        false,
        serde_json::json!({"profile": "work", "is_error": false, "result": "ok"}),
    )
    .unwrap();
    let mixed = call_monitor_args(MonitorArgs {
        job_ids: Some(vec!["d-1-0".to_string(), "../etc".to_string()]),
        cancel: Some(true),
    });
    let text = mixed
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert!(
        note.starts_with("already finished: "),
        "the line under test is the cancel note, not the batch's own first row: {note}"
    );
    assert!(
        note.contains("`d-1-0`") && !note.contains("../etc"),
        "the cancel report covers the ids that could name a job, and no others: {note}"
    );
}

/// Registration rides the MINT, not the spawn. The id is in the caller's hands
/// the moment `reserve_background_job` returns, and a cancel landing before the
/// blocking pool picks the task up used to be a silent no-op.
#[test]
fn a_reserved_job_is_cancellable_before_its_task_starts() {
    let _home = HomeSandbox::new();
    let reserved = reserve_background_job(
        "work",
        None,
        None,
        Isolation::Shared,
        super::DelegateOrigin::default(),
    )
    .expect("reserve");
    let job_id = reserved.spec.job_id.clone();
    assert!(
        super::cancel_job(&job_id),
        "the reserve registers, so the id the caller holds is already cancellable"
    );
    drop(reserved);
    assert!(
        !super::cancel_job(&job_id),
        "and the entry goes with the reservation"
    );
}

/// A run with no id used to land in the isolated-transcript arm and be told its
/// transcript was lost to auto-rescue — two things clauth did not observe. The
/// id is the whole question now, and the answer to "no id" is still its own
/// absence rather than a claim about a transcript nobody saw.
#[test]
fn a_run_with_no_session_never_claims_a_lost_transcript() {
    let envelope = super::salvage_envelope(
        "work",
        "claude exited with 1: boom".to_string(),
        &super::StreamCapture::default(),
        None,
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        !reason.contains("auto-rescue") && !reason.contains("isolated runtime"),
        "clauth saw no transcript and no session, so it asserts neither: {reason}"
    );
    assert!(
        reason.contains("no resume handle"),
        "it answers the question the caller actually has: {reason}"
    );
}

/// Where the pre-spawn check sits, which is the half its behavioural twin
/// (`a_run_cancelled_before_it_spawns_says_the_window_was_not_spent`) cannot
/// see: that one proves the arm returns the right envelope, and infers "no
/// child" only from a reason string the other arm happens not to use.
///
/// It observes the source text and nothing else — it cannot tell whether the
/// expression is ever true, which is exactly why the behavioural test carries
/// the weight. So it pins the guard WHOLE rather than merely mentioning it:
/// `if false &&`, a negation, or a swap for a constant all keep the literal
/// `CancelGuard::is_cancelled` and would slip past a `contains` of it. This
/// repo has already paid for that lesson once, on the reader-window guard
/// below, which missed `?` and `return;` until it was widened.
#[test]
fn run_delegate_reads_the_cancel_flag_between_the_acquire_and_the_spawn() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn run_delegate(")
        .expect("run_delegate is defined")
        .1;
    let acquire = body
        .find("let runtime = ProfileRuntime::acquire(")
        .expect("the runtime is acquired");
    let spawn = body
        .find("let mut child = command")
        .expect("the child is spawned");
    assert!(acquire < spawn, "the spawn follows the acquire");
    let window = &body[acquire..spawn];
    assert!(
        window.contains("\n    if handoff.as_ref().is_some_and(|h| h.is_cancelled()) {\n"),
        "the cancel guard between the acquire and the spawn must be the whole \
         condition, unqualified: {window}"
    );
}

/// 659's pin, the pre-spawn half: `cancelled_envelope`'s handle forward is
/// `None` there — no child ever existed, so there is no transcript and nothing
/// to promise. The BEHAVIORAL twin
/// (`a_run_cancelled_before_it_spawns_says_the_window_was_not_spent`) proves
/// the arm returns the right envelope; this source scan pins the forward the
/// envelope is built from, which a flip to `Some` would break on a site no test
/// can drive. Same shape as `run_delegate_reads_the_cancel_flag_between_the_
/// acquire_and_the_spawn`: the call's tail is pinned WHOLE, dense — a swap that
/// keeps the literal `None` nearby (an extra argument, a reorder) would still
/// red.
#[test]
fn the_prespawn_cancel_promises_no_session_handle() {
    let src = include_str!("../../src/mcp/mod.rs");
    let tail = src
        .rsplit_once("&StreamCapture::default()")
        .expect("the pre-spawn arm builds an empty capture")
        .1
        .split_once("));")
        .expect("the call closes")
        .0;
    let dense: String = tail
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        dense, ",None,",
        "the pre-spawn cancel forwards no handle, and nothing may sit between \
         the capture and the None: {dense}"
    );
}

/// 659's pin, the supervision half: a cancel caught by the supervision loop
/// hands the PINNED id — a child exists, its transcript is real, and the id is
/// the handle. This arm sits past the spawn, where a cancelled run reaches it;
/// the source scan pins the forward's value and its position in the call
/// together.
#[test]
fn the_supervision_cancel_forwards_the_pinned_session_id() {
    let src = include_str!("../../src/mcp/mod.rs");
    let arm = src
        .split_once("Err(WaitEnd::Cancelled) => {")
        .expect("run_delegate answers a supervision cancel")
        .1
        // Bounded at the next statement, never at a brace: the arm's format
        // string carries `{}s` of its own.
        .split_once("let now = now_epoch_secs();")
        .expect("the outcome is classified after the arms")
        .0;
    let tail = arm
        .rsplit_once("&capture,")
        .expect("the arm hands the capture")
        .1
        .split_once("));")
        .expect("the call closes")
        .0;
    let dense: String = tail
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        dense, "Some(&session_id),",
        "the supervision cancel forwards the pinned id, and nothing may sit \
         between the capture and the Some: {dense}"
    );
}

/// 660's pin: the three recording forwards in `run_delegate` are behaviorally
/// unpinned — deleting one ships green with the marker surviving, the row's
/// exact defect — so the source scan pins each forward's whole body, dense,
/// and the count. Same mechanism as the 659 pins: the anchor fails loudly if
/// it drifts, and a deletion, an extra argument, or a reorder all red the
/// dense equality or the three-site count.
#[test]
fn the_dead_key_recording_forward_survives_each_completion_arm() {
    let src = include_str!("../../src/mcp/mod.rs");
    let mut rest = src;
    let mut sites = 0;
    while let Some((_, after)) =
        rest.split_once("dead_key_fingerprint(&throttle_scan, dead_key_fp) {")
    {
        let body = after.split_once('}').expect("the gate closes").0;
        let dense: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(
            dense, "record_dead_key(&profile_name,fp,spawn_third_party);",
            "each gate's whole body is the recording forward, nothing else: {dense}"
        );
        sites += 1;
        rest = after;
    }
    assert_eq!(
        sites, 3,
        "one recording forward per completion arm — Exited, Unparseable, in-band Envelope"
    );
}

/// The delegate's own half of the isolated rescue, pinned the same way and for
/// the same reason as its `start.rs` twin
/// (`the_start_teardown_tail_is_the_rescue_leg_gated_on_isolation_alone`, which
/// carries the full argument for the equality and for what a window pin cannot
/// see above its own window). A delegate that stopped rescuing would strand
/// every isolated run's transcript in a tree `drop(runtime)` deletes, and the
/// reply would still carry a resume handle.
#[test]
fn the_delegate_teardown_tail_is_the_rescue_leg_gated_on_isolation_alone() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn run_delegate(")
        .expect("run_delegate is defined")
        .1;
    // Bounded at the outcome match, i.e. the end of the teardown legs.
    let legs = body
        .split_once("let status = match outcome {")
        .expect("the run's outcome is read after the teardown legs")
        .0;
    let dense: String = legs
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let tail = dense
        .rsplit_once("run_start);}")
        .expect("the stamp leg precedes the rescue leg")
        .1;
    assert_eq!(
        tail,
        "lettranscript_rescued=ifisolated&&letOk(claude_home)=crate::profile::claude_dir(){\
         let(transcripts,_sidecars)=crate::start::rescue_teardown(runtime.config_dir(),\
         runtime.sessions_dir(),&claude_home,);transcripts>0}else{false};",
        "between the stamp leg and the end of the teardown region there must be \
         the rescue leg — its moved-count verdict bound — and nothing else, \
         gated on the isolation alone"
    );
}

/// What the extraction MOVED: a throttle hint can hide in the child's stderr,
/// in its stdout, or in a `rate_limit_event` line that never reached either, so
/// all three reach the scan.
///
/// The `record_rate_limit` call the scan feeds is NOT pinned here. It writes to
/// the throughput store as a side effect of a real spawn, and this crate does
/// not fake a `claude` on PATH; keeping the composition pure is what let the
/// half that can be checked be checked.
#[cfg(unix)]
#[test]
fn the_throttle_scan_carries_every_source_a_rate_limit_hides_in() {
    use std::os::unix::process::ExitStatusExt;

    let mut capture = super::StreamCapture::default();
    capture.push_line(r#"{"type":"system","subtype":"init","session_id":"stdout-marker"}"#);
    capture.push_line(r#"{"type":"rate_limit_event","note":"ratelimit-marker"}"#);
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(1 << 8),
        b"stderr-marker",
        &capture,
        "work",
        "sess-pinned-ctl",
        None,
    );
    let super::RunOutcome::Exited { throttle_scan, .. } = outcome else {
        panic!("a non-zero exit classifies as an exit");
    };
    for marker in ["stderr-marker", "stdout-marker", "ratelimit-marker"] {
        assert!(
            throttle_scan.contains(marker),
            "{marker} must reach the scan: {throttle_scan}"
        );
    }
}

/// The pre-spawn arm, driven for real. A cancel that lands while
/// `ProfileRuntime::acquire` blocks must end the run THERE, and the standing
/// no-fake-`claude` decision does not reach this arm: its whole point is that it
/// returns before any child exists, so there is nothing to fake.
///
/// It is the one arm where a source-scan pin would be the weaker check, and the
/// only `run_delegate` test in this file that drives the real acquire — every
/// other one is refused at or before the cwd check.
#[test]
fn a_run_cancelled_before_it_spawns_says_the_window_was_not_spent() {
    let home = HomeSandbox::new();
    // The acquire refuses outright without it ("~/.claude not found; install
    // Claude Code first"), which would pass this test's `Ok` check for the
    // wrong reason if it were ever relaxed to one.
    std::fs::create_dir_all(home.home().join(".claude")).expect("stage ~/.claude");
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "work".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // The real abandonment path, not a hand-built flag: a caller walking away
    // from a run with no child yet gets it STOPPED, and `Kept` is that decision.
    let handoff = super::Handoff::blocking(mint_spec("work"));
    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "fixture control: nothing spawned, so nothing is handed off"
    );

    let envelope = run_delegate(DelegateOpts {
        profile: "work",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Isolated,
        depth: 0,
        handoff: Some(std::sync::Arc::clone(&handoff)),
    })
    .expect("a cancel is an envelope, never a transport error");

    assert_eq!(envelope["cancelled"], true);
    assert_eq!(envelope["is_error"], true);
    assert!(
        envelope.get("timed_out").is_none(),
        "a cancel is not a deadline: {envelope}"
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("before it spawned") && reason.contains("was not spent"),
        "the fact the caller acts on is that nothing was billed: {reason}"
    );
    assert!(
        envelope.get("partial_result").is_none() && envelope.get("session_id").is_none(),
        "no child ran, so there is nothing to salvage: {envelope}"
    );
    // Belt and braces on "no child": a spawned delegate stamps its transcripts
    // into the runtime's own `projects/` on the way out, and this run must not
    // have reached that teardown either.
    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("work")
            .join("runtime-isolated")
            .exists(),
        "the isolated runtime is torn down with the guard, not left behind"
    );
    // And the other half of the same decision: a run stopped before it spent
    // anything leaves no job file for anyone to collect.
    assert!(
        job_files().is_empty(),
        "a pre-spawn cancel mints nothing: {:?}",
        job_files()
    );
}

// ---- an abandoned blocking delegate becomes a background job ----

/// The mint a blocking `delegate` hands its run, in the shape the handler builds
/// one: streaming, so no wall clock, and a `started_at` from a minute ago —
/// which is the only way a mint that re-read the clock instead of carrying the
/// run's own start could be caught.
fn mint_spec(profile: &str) -> super::MintSpec {
    super::MintSpec {
        profile: profile.to_string(),
        started_at: now_ms().saturating_sub(60_000),
        endpoint: None,
        provider: None,
        isolation: Isolation::Shared,
        origin: super::DelegateOrigin::default(),
    }
}

/// Every file in the sandboxed job store, so a test can say "nothing was
/// minted" without knowing what an id would have been.
fn job_files() -> Vec<String> {
    let Ok(dir) = jobs::jobs_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// The conversion itself: a caller who walks away from a run whose child is
/// already spending gets that run a job file, and the envelope it eventually
/// produces lands there instead of dying with the request. Until this existed
/// the same abandonment left the child running to its idle guard with nobody to
/// receive a word of what it wrote.
///
/// `mark_spawned` IS "the child exists" — `run_delegate` sets it on the line
/// after `command.spawn()` returns — so staging the cancel after it stages it
/// after the child, with no child at all.
#[test]
fn an_abandoned_run_with_a_live_child_hands_off_to_a_job_file() {
    let _home = HomeSandbox::new();
    let mint = mint_spec("work");
    let handoff = super::Handoff::blocking(mint.clone());
    assert!(
        handoff.spec().is_none(),
        "a blocking run owns no record until it is handed one"
    );
    handoff.mark_spawned();

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off, never dropped");
    };

    let record = jobs::read(&job_id).expect("the hand-off minted a running record");
    assert_eq!(record.state, jobs::JobState::Running);
    assert_eq!(record.profile, "work");
    assert_eq!(
        record.started_at, mint.started_at,
        "the record carries the RUN's start: a fresh stamp reports a long run as \
         brand new on every check and resets its retention anchor with it",
    );
    assert_eq!(
        handoff.spec().map(|s| s.job_id),
        Some(job_id.clone()),
        "and the run heartbeats into that record from here",
    );

    // The entry minted beside the id reaches THIS run's own flag; a fresh `Arc`
    // would leave the id cancellable in name only.
    assert!(super::cancel_job(&job_id), "the new id is held");
    assert!(
        handoff.is_cancelled(),
        "and what it set is the flag the supervision loop reads",
    );

    let envelope = serde_json::json!({
        "profile": "work",
        "is_error": false,
        "result": "the answer nobody waited for",
    });
    handoff.finalize(&envelope);
    let record = jobs::read(&job_id).expect("the record survives the finalize");
    assert_eq!(
        record.state,
        jobs::JobState::Done,
        "never stranded `running`"
    );
    assert_eq!(
        record.envelope.as_ref(),
        Some(&envelope),
        "and the done envelope IS what the run produced",
    );

    // The whole point of minting it: the id resolves through `monitor`, which is
    // the only path a spent window's result is ever collected on.
    let text = monitor_text(&job_id);
    assert!(
        text.contains("the answer nobody waited for"),
        "the handed-off run's result collects like any other job's: {text}",
    );
}

/// A blocking run's id is stoppable from the moment its liveness record exists,
/// and the registry entry travels with the record across the crossing: taken,
/// never re-registered, and released only when the finalize lands.
///
/// The `cancel_job` true after the hand-off is what pins the take against the
/// register-a-second shape: two guards sharing one flag `Arc` each remove the
/// other's entry on drop, so a hand-off that registered instead of taking would
/// lose the entry the moment the crossed `AttachedRun` dropped — and this read
/// would answer false for a run that is still live.
#[test]
fn a_blocking_run_is_cancellable_from_its_spawn_and_the_entry_travels_with_the_crossing() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;

    assert!(
        super::cancel_job(&id),
        "the spawn registers: the id the record shows is held from the same instant"
    );
    assert!(
        handoff.is_cancelled(),
        "and the entry sets the flag the run's supervision loop reads"
    );

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    assert_eq!(job_id, id, "one id across the crossing");
    assert!(
        super::cancel_job(&id),
        "the entry is TAKEN with the record, so the handed-off run stays stoppable"
    );

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "done"}));
    assert!(
        !super::cancel_job(&id),
        "the entry goes with the finalize, so a later job reusing the id cannot \
         be stopped by a stale cancel"
    );
}

/// The attached half of the same lifecycle: a blocking run whose caller is
/// still waiting settles its liveness record and retires the registry entry
/// together at the finalize, so the id stops reading held the moment the
/// record stops reading live.
#[test]
fn a_blocking_run_finished_with_its_caller_waiting_releases_the_entry_with_the_record() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;
    assert!(super::cancel_job(&id), "the spawn registered the id");

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "the caller got this"}));
    assert!(
        !super::cancel_job(&id),
        "the entry retires with the liveness record it guarded"
    );
    assert_eq!(
        job_files(),
        vec![format!("{id}.live.json")],
        "the record stays under its liveness spelling only, settled"
    );
    assert!(
        jobs::read(&id).is_none(),
        "and nothing under the id is collectable"
    );
}

/// An attached run's finish leaves its outcome on the liveness record it
/// already owns, and never its result: the caller took that through the join.
#[test]
fn an_attached_finish_leaves_its_outcome_on_its_liveness_record() {
    for (envelope, failed) in [
        (
            serde_json::json!({"profile": "work", "result": "the caller got this"}),
            false,
        ),
        (
            serde_json::json!({"profile": "work", "is_error": true, "result": "refused"}),
            true,
        ),
    ] {
        let _home = HomeSandbox::new();
        let handoff = super::Handoff::blocking(mint_spec("work"));
        handoff.mark_spawned();
        let id = handoff.spec().expect("liveness record").job_id;
        handoff.finalize(&envelope);

        let listed = jobs::list_banded_readable(crate::usage::now_ms()).expect("a readable store");
        let job = listed
            .iter()
            .find(|job| job.record.job_id == id)
            .unwrap_or_else(|| panic!("the finished run is still listed: {envelope}"));
        assert_eq!(job.kind, jobs::RecordKind::Liveness, "{envelope}");
        assert!(
            matches!(job.liveness, jobs::JobLiveness::Done),
            "the record reads done: {envelope}"
        );
        assert_eq!(
            job.phase(),
            jobs::JobPhase::Done,
            "a settled record reads done, never stopped: {envelope}"
        );
        assert!(
            job.record.envelope.is_none() || job.record.envelope == Some(serde_json::Value::Null),
            "no result rides the settled record: {envelope}"
        );
        assert_eq!(super::done_job_failed(&job.record), failed, "{envelope}");
    }
}

/// The settled record keeps the session id the run's envelope names, as a
/// background finish's done record does, so its row keeps the handle.
#[test]
fn an_attached_finish_keeps_its_session_id_on_the_settled_record() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;
    handoff.finalize(&serde_json::json!({
        "profile": "work",
        "session_id": "5e55-0",
        "result": "the caller got this",
    }));

    let listed = jobs::list_banded_readable(crate::usage::now_ms()).expect("a readable store");
    let job = listed
        .iter()
        .find(|job| job.record.job_id == id)
        .expect("the finished run is still listed");
    assert_eq!(job.record.session_id.as_deref(), Some("5e55-0"));
}

/// `monitor` asked for an attached run that already finished says so, rather
/// than calling it still running or unknown.
#[test]
fn monitor_on_a_finished_attached_run_says_its_result_went_back_through_the_call() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;
    handoff.finalize(&serde_json::json!({"profile": "work", "result": "the caller got this"}));

    assert_eq!(
        unknown_job_reason(&id, crate::usage::now_ms()),
        format!(
            "job_id {id}: the run finished, its result went back through the call that started it"
        ),
    );
}

/// The observable half of the one-hold install: the entry is in the registry
/// before the record's first write lands, so no reader can see a liveness
/// record whose id `cancel_job` does not already hold. Pinned structurally
/// rather than timed — the window between two statements in one function is
/// not a thing a clock can race — and the same-hold half is what the
/// `debug_assert!` in `hand_off`'s unreachable fallback checks in debug.
#[test]
fn mark_spawned_registers_the_entry_before_it_writes_the_record() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn mark_spawned(")
        .expect("mark_spawned is defined")
        .1;
    let register = body
        .find("CancelGuard::register(")
        .expect("mark_spawned registers the guard");
    let write = body
        .find("jobs::write_running(&spec)")
        .expect("mark_spawned writes the liveness record");
    assert!(
        register < write,
        "the registry entry lands before the record's first write, so the \
         record is never observable unheld"
    );
}

/// The entry lives from spawn to finalize on the FAILED hand-off too: a
/// promote that loses both its rename and its write fallback keeps the run
/// attached with its liveness record standing, and the record's id must stay
/// held — the R1 contract is "from `mark_spawned` until `finalize`", and
/// without the reinstall a cancel-mode `monitor` would hold the grace on a
/// record whose id nothing holds, answering "still stopping" beside the
/// unheld hedge.
#[test]
fn a_failed_hand_off_keeps_the_entry_with_the_live_run() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;
    assert!(super::cancel_job(&id), "the spawn registered the id");

    // Break the store: the jobs path becomes a FILE, so both `promote`'s
    // rename and its `write_running` fallback fail.
    let jobs = jobs::jobs_dir().expect("jobs dir");
    std::fs::remove_dir_all(&jobs).unwrap();
    std::fs::write(&jobs, b"not a dir").unwrap();

    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "a promote that loses both its writes reports nothing to collect"
    );
    assert!(
        super::cancel_job(&id),
        "the failed crossing returns the entry to the still-live run, so the \
         id stays stoppable until its finalize"
    );
}

/// The boundary the conversion turns on, from the handler's side. Before a child
/// exists nothing has been billed, so there is no result to preserve and a job
/// file would only promise one that is never coming: the run is STOPPED instead,
/// through the same flag its pre-spawn arm reads.
///
/// Its twin `a_run_cancelled_before_it_spawns_says_the_window_was_not_spent`
/// carries the other half — that `run_delegate` acts on the flag this sets.
#[test]
fn an_abandoned_run_with_no_child_yet_mints_nothing_and_stops_instead() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));

    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "with nothing spent there is nothing to hand off",
    );
    assert!(
        job_files().is_empty(),
        "and no job file is minted for a window nobody paid: {:?}",
        job_files(),
    );
    assert!(
        handoff.is_cancelled(),
        "what happens instead is the run being stopped",
    );
}

/// A run that lands before its abandoning caller reaches the mint keeps its
/// envelope on the join, and the reservation minted for it in that window is
/// given up rather than left behind as a `running` record nothing will ever
/// finalize. The mint sits outside the state lock (so both leaves stay leaves),
/// which is exactly what makes this window exist.
#[test]
fn a_run_that_finishes_first_keeps_its_envelope_and_leaves_nothing_collectable() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "landed first"}));
    assert_eq!(
        job_files(),
        vec![format!("{id}.live.json")],
        "a run still attached to its caller leaves only its settled liveness record"
    );
    assert!(
        jobs::read(&id).is_none(),
        "and nothing under the id is collectable"
    );

    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "and a hand-off reaching a finished run reports nothing to collect",
    );
    assert_eq!(
        job_files(),
        vec![format!("{id}.live.json")],
        "leaving no collectable orphan behind either"
    );

    // The true race — the run landing while its reservation is being minted —
    // is only reachable at `install`, since `hand_off` re-reads the state before
    // it mints. What the arm costs is exactly this: a `running` record for a run
    // that will never finalize.
    let reserved = reserve_job(
        &mint_spec("work"),
        std::sync::Arc::new(super::StopFlag::default()),
    )
    .expect("mint the reservation the race would strand");
    let stranded = reserved.spec.job_id.clone();
    assert!(
        jobs::read(&stranded).is_some(),
        "fixture control: the mint wrote its running record",
    );
    assert!(
        matches!(handoff.install(reserved), super::Abandoned::Kept),
        "a reservation minted for a run that already landed is not installed",
    );
    assert!(
        jobs::read(&stranded).is_none(),
        "and it is given up rather than left polling `running` until GC",
    );
    assert!(
        !super::cancel_job(&stranded),
        "its registry entry goes with it",
    );
}

/// The structural guarantee at the reader that matters: `monitor` cannot collect
/// a blocking run's record, whichever id it is asked for.
///
/// Two ids reach the same file on disk and neither works — the run's own, which
/// resolves to the collectable spelling that does not exist, and the string that
/// would spell the liveness path, which the id gate refuses BY NAME before any
/// path is joined. No arm of `monitor` says "liveness", which is the point: the
/// refusal is the charset plus the join, not a rule someone has to remember.
#[test]
fn monitor_cannot_collect_a_blocking_run_under_either_spelling() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;
    jobs::write_heartbeat(
        &handoff.spec().expect("spec"),
        now_ms(),
        "words only the operator sees",
    )
    .unwrap();

    let own = monitor_text(&id);
    assert!(
        own.contains(&format!("job_id {id} names a blocking `delegate`")),
        "the run's own id collects nothing, and is told why in terms that are \
         TRUE of it: {own}",
    );
    for false_clause in [
        "already collected",
        "dropped once the store passed",
        "may never have minted it",
    ] {
        assert!(
            !own.contains(false_clause),
            "`{false_clause}` is false for an id clauth is holding a live run \
             under: {own}",
        );
    }
    assert!(
        !own.contains("words only the operator sees"),
        "and nothing leaks the record's contents through it: {own}",
    );

    let spelled = format!("{id}.live");
    let named = monitor_text(&spelled);
    assert!(
        named.contains("invalid job_id") || named.contains(&format!("unknown job_id: {spelled}")),
        "and the string that would spell its path is refused before any read: {named}",
    );
    assert!(
        !named.contains("words only the operator sees"),
        "with nothing of the record in the reply either: {named}",
    );
}

/// M9's half of the seam: a blocking run gets a LIVENESS record at its spawn, so
/// an operator can watch a delegate whose caller is still holding the line — and
/// when that caller takes the envelope the record settles as done without it,
/// under the spelling no `monitor` id reaches, so it promises no second result.
///
/// The mint sits at the spawn rather than at construction because that is the
/// boundary a child exists at; the pre-spawn arm below is what that buys.
#[test]
fn a_blocking_run_is_visible_from_its_spawn_and_leaves_nothing_collectable_when_it_finishes() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    assert!(
        job_files().is_empty(),
        "nothing exists before a child does: {:?}",
        job_files(),
    );

    handoff.mark_spawned();
    let spec = handoff
        .spec()
        .expect("a spawned blocking run heartbeats into a record");
    assert_eq!(
        spec.kind,
        jobs::RecordKind::Liveness,
        "and that record is the liveness spelling, never a collectable one",
    );
    assert_eq!(
        job_files(),
        vec![format!("{}.live.json", spec.job_id)],
        "exactly one file, under the name no `monitor` id can reach",
    );
    assert!(
        jobs::read(&spec.job_id).is_none(),
        "so the id it carries collects nothing while its caller is still waiting",
    );

    // The heartbeat path is the same one a background run takes, and it lands in
    // the liveness file because the spec says so.
    jobs::write_heartbeat(&spec, crate::usage::now_ms(), "thinking").unwrap();
    let listed = jobs::list(crate::usage::now_ms());
    assert_eq!(
        listed.len(),
        1,
        "the operator's listing sees it: {listed:?}"
    );
    assert_eq!(listed[0].record.tail, "thinking");
    assert_eq!(listed[0].kind, jobs::RecordKind::Liveness);

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "the caller got this"}));
    assert_eq!(
        job_files(),
        vec![format!("{}.live.json", spec.job_id)],
        "the caller took the envelope from the join, so the record settles under \
         its liveness spelling rather than offering a second delivery"
    );
    assert!(
        jobs::read(&spec.job_id).is_none(),
        "and the id still collects nothing"
    );
}

/// The crossing, from M9's side: a run handed off mid-flight ends with exactly
/// ONE record, under the id its own heartbeats were already carrying. Minting a
/// fresh one there would leave a second identity for one run and an orphaned
/// liveness file to sweep.
#[test]
fn a_blocking_run_handed_off_keeps_one_id_and_leaves_one_collectable_record() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let live_id = handoff.spec().expect("liveness record").job_id;

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    assert_eq!(
        job_id, live_id,
        "one run, one identity: the id handed back is the id it was already \
         heartbeating under",
    );
    assert_eq!(
        job_files(),
        vec![format!("{job_id}.json")],
        "and one record, in the collectable spelling: {:?}",
        job_files(),
    );
    assert_eq!(
        handoff.spec().map(|s| s.kind),
        Some(jobs::RecordKind::Collectable),
        "every later heartbeat goes to the collectable file too",
    );
    assert!(
        jobs::read(&job_id).is_some(),
        "which is what makes the result collectable at all",
    );

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "collected later"}));
    assert_eq!(
        job_files(),
        vec![format!("{job_id}.json")],
        "the finalize writes into that same one file: {:?}",
        job_files(),
    );
    let record = jobs::read(&job_id).expect("the done record");
    assert_eq!(record.state, jobs::JobState::Done);
}

/// A heartbeat that resolved its destination BEFORE the crossing lands after it,
/// recreating the liveness spelling the rename just retired. The stdout reader
/// resolves `handoff.spec()` and only then does its IO, so this interleave is a
/// plain thread race, reconstructed here in order rather than timed.
///
/// Left alone it strands a phantom `blocking` row beside the run's own `done`
/// row for `RUNNING_TTL_MS`, in the very pane this task adds.
#[test]
fn a_heartbeat_that_raced_the_crossing_cannot_outlive_it() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    // What a beat already in flight is holding: the liveness spec.
    let in_flight = handoff.spec().expect("liveness spec");

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    // The beat lands now, writing where it resolved.
    jobs::write_heartbeat(&in_flight, now_ms(), "late beat").unwrap();

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "done"}));
    assert_eq!(
        job_files(),
        vec![format!("{job_id}.json")],
        "one run leaves one record: the raced beat's file is an orphan the \
         finalize is positioned to clear, since `Finished` is set before its \
         writes and the in-flight drain has landed every beat that resolved \
         earlier",
    );
    let listed = jobs::list(now_ms());
    assert_eq!(
        listed.len(),
        1,
        "so the pane cannot draw the same run as live and finished at once: {listed:?}",
    );
}

/// The observable contract the counter-based finalize stands on: a beat that
/// resolves its destination after `Finished` writes nothing, and one that
/// resolved before it has landed by the time the finalize's own writes run —
/// so the collectable stays `Done` with its envelope and no liveness file is
/// ever recreated, however late a reader thread calls in. The in-flight drain
/// itself (the yield-spin) is not driven here — no hook exists to hold a beat
/// mid-write — and is documented at `Handoff::finalize`; this pins what the
/// drain must deliver.
#[test]
fn a_heartbeat_after_finalize_writes_nothing() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    let envelope = serde_json::json!({"profile": "work", "result": "done"});
    handoff.finalize(&envelope);

    // The reader thread can stay parked past the finalize (a grandchild
    // holding the child's stdout pipe); this is its beat landing late.
    handoff.heartbeat(now_ms(), "late beat", Some("s-late"));
    assert_eq!(
        job_files(),
        vec![format!("{job_id}.json")],
        "no liveness file is recreated by a beat that resolved its \
         destination after the finalize: {:?}",
        job_files(),
    );
    let record = jobs::read(&job_id).expect("the done record");
    assert_eq!(
        record.state,
        jobs::JobState::Done,
        "and the collectable stays Done — a beat cannot resurrect `running`"
    );
    assert_eq!(
        record.envelope.as_ref(),
        Some(&envelope),
        "with the finalize's own envelope untouched"
    );
}

/// The structural half of the drain the behaviour test above cannot hold up:
/// the counter drain itself cannot be driven deterministically (no hook holds
/// a beat mid-write), so the ORDER is pinned over the source — `finalize`
/// drains the in-flight counter after setting `Finished` and BEFORE any of
/// its file IO, since a finalize whose first write ran ahead of the drain is
/// exactly the beat-races-the-write bug the counter exists to close. The
/// counter's correctness (increment under the same hold as the resolve,
/// decrement after the write) is the safety sentence the reviewer opens on,
/// never this scan.
#[test]
fn finalize_drains_in_flight_beats_before_any_of_its_io() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn finalize(")
        .expect("finalize is defined")
        .1
        .split("fn launch_background_delegate")
        .next()
        .expect("finalize ends where the next item begins");
    let drain = body
        .find("while self.in_flight.load")
        .expect("finalize drains the in-flight counter");
    let first_io = ["jobs::remove_liveness", "jobs::write_done"]
        .into_iter()
        .filter_map(|needle| body.find(needle))
        .min()
        .expect("finalize writes files");
    assert!(
        drain < first_io,
        "the drain sits between `Finished` and the first file write: a beat \
         that resolved before `Finished` lands before the remove/write_done, \
         and one resolving after writes nothing"
    );
}

/// The beat writer the restructure moved the production sink onto: it resolves
/// the record under the state lock, writes through the session-carrying
/// writer, and lands in whichever spelling the run currently owns — liveness
/// while attached, collectable after the crossing.
#[test]
fn the_heartbeat_method_writes_the_running_record_with_the_session_id() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let id = handoff.spec().expect("liveness record").job_id;

    handoff.heartbeat(now_ms(), "thinking", Some("s1"));
    let listed = jobs::list(now_ms());
    assert_eq!(
        listed.len(),
        1,
        "the attached beat lands in the liveness record: {listed:?}"
    );
    assert_eq!(listed[0].record.tail, "thinking");
    assert_eq!(listed[0].record.session_id.as_deref(), Some("s1"));

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };
    assert_eq!(job_id, id, "one id across the crossing");
    handoff.heartbeat(now_ms(), "still thinking", Some("s1"));
    let record = jobs::read(&job_id).expect("collectable record");
    assert_eq!(
        record.session_id.as_deref(),
        Some("s1"),
        "the collectable beat carries the session id, which is what a crashed \
         run's resume handle survives on"
    );
    assert_eq!(record.tail, "still thinking");
}

/// The same class through the other window: `mark_spawned` installs the spec
/// under the state lock and writes the file OUTSIDE it, so a hand-off crossing
/// in between finds `run.live` set and no file. `promote`'s rename then fails,
/// its fallback writes the collectable record, and the spawn's own write lands
/// afterwards under the liveness spelling.
///
/// Staged in order rather than timed: the delete is what a not-yet-landed write
/// looks like to the reader.
#[test]
fn a_spawn_write_that_lost_the_race_to_the_crossing_is_cleared_too() {
    let _home = HomeSandbox::new();
    let handoff = super::Handoff::blocking(mint_spec("work"));
    handoff.mark_spawned();
    let live = handoff.spec().expect("liveness spec");
    let dir = jobs::jobs_dir().unwrap();
    std::fs::remove_file(dir.join(format!("{}.live.json", live.job_id))).unwrap();

    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a spawned run is handed off even when its record has not landed");
    };
    assert!(
        jobs::read(&job_id).is_some(),
        "promote's fallback still leaves the run collectable",
    );
    // The spawn's own write, landing late.
    jobs::write_running(&live).unwrap();

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "done"}));
    assert_eq!(
        job_files(),
        vec![format!("{job_id}.json")],
        "one run, one record, whichever of the two writers lost the race",
    );
}

/// A background run is on the far side of the same seam from its first line: it
/// heartbeats into the file its reserve already minted, finalizes into it, and
/// nothing about the hand-off can move it. One `Handoff` for both shapes is only
/// safe while that holds.
#[test]
fn a_reserved_run_is_already_across_the_seam_and_a_hand_off_cannot_move_it() {
    let _home = HomeSandbox::new();
    let reserved = reserve_background_job(
        "work",
        None,
        None,
        Isolation::Shared,
        super::DelegateOrigin::default(),
    )
    .expect("reserve");
    let job_id = reserved.spec.job_id.clone();
    let handoff = super::Handoff::reserved(reserved);

    assert_eq!(
        handoff.spec().map(|s| s.job_id),
        Some(job_id.clone()),
        "it heartbeats into its own record from the start",
    );
    handoff.mark_spawned();
    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "and an abandoned caller mints it nothing second",
    );
    assert_eq!(
        job_files().len(),
        1,
        "exactly one record for one run: {:?}",
        job_files(),
    );
    assert!(
        super::cancel_job(&job_id),
        "its one registry entry is still the reserve's",
    );
    assert!(handoff.is_cancelled(), "and the run reads that flag");

    handoff.finalize(&serde_json::json!({"profile": "work", "result": "done"}));
    let record = jobs::read(&job_id).expect("finalized");
    assert_eq!(record.state, jobs::JobState::Done);
    assert!(
        !super::cancel_job(&job_id),
        "the entry is released with the finalize, so a later job reusing the id \
         cannot be stopped by a stale cancel",
    );
}

/// F1: the record a hand-off mints must survive the very `monitor` that comes to
/// read it.
///
/// `monitor` sweeps running corpses before every collect, and a `Running`
/// record's retention is silence measured from an anchor. Anchor that on the
/// RUN's birth and a delegate handed off past `RUNNING_TTL_MS` — a day and its
/// 600 s grace — is minted already expired: the next collect deletes the file
/// and answers `unknown job_id` for a run whose child is still spending — the
/// M1 defect walking back in through the hand-off door, on exactly the long
/// runs M3 exists to rescue.
/// A pinned-`--output-format` run never heartbeats at all, so for that shape
/// EVERY collect would reap it until the finalize wrote the done record back.
///
/// The fix is the record's own `recorded_at` mint stamp. Stamping `last_output_at`
/// instead would hold the file alive by claiming output that never arrived —
/// `idle_kill_in_secs` counts from that field, so a run 280 s into a 300 s idle
/// guard would report a full window of headroom moments before it was killed.
#[test]
fn a_handed_off_run_is_not_reaped_by_the_monitor_that_comes_to_read_it() {
    let _home = HomeSandbox::new();
    // Older than the corpse window, which M1 made an ordinary age: a streaming
    // delegate has no wall clock, so nothing bounds how long one may run.
    let mut mint = mint_spec("work");
    mint.started_at = now_ms().saturating_sub(jobs::RUNNING_TTL_MS + 5 * 60 * 1000);
    let handoff = super::Handoff::blocking(mint);
    handoff.mark_spawned();
    let super::Abandoned::HandedOff(job_id) = handoff.hand_off() else {
        panic!("a run with a live child is handed off");
    };

    let result = call_monitor(&job_id);
    assert!(
        jobs::read(&job_id).is_some(),
        "the collect's corpse sweep must not delete a record it just came to read",
    );
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("status text");
    assert_ne!(
        result.is_error,
        Some(true),
        "a live handed-off run is not an error: {text}",
    );
    assert!(
        text.starts_with(&format!("job `{job_id}` running on `work`, elapsed ")),
        "it reports as running, never `unknown job_id`: {text}",
    );

    // And the fix does not buy that with a false liveness claim: nothing has
    // been written to stdout, so the check must not report output or a refreshed
    // idle countdown.
    let record = jobs::read(&job_id).expect("record");
    assert_eq!(
        record.last_output_at, 0,
        "no line has arrived, and the mint must not pretend one did",
    );
    assert!(
        !text.contains("last output"),
        "so the check reports no last-output age: {text}",
    );
}

/// F6: the fact the whole seam turns on — a child EXISTS — must be recorded only
/// where one does.
///
/// `Handoff::hand_off` reads `spawned` to choose between minting a job file and
/// stopping the run, so a `mark_spawned` that runs on a path with no child
/// inverts contract 3 silently: a caller abandoning during a two-minute
/// `ProfileRuntime::acquire` would get a record minted for a run that never
/// spawns, and `finalize` would write the pre-spawn refusal into it as though a
/// window had been spent.
///
/// This drives the real `run_delegate` to a refusal that returns before the
/// acquire, so it reds for any `mark_spawned` hoisted anywhere above it. The
/// narrower window — between the acquire and the spawn — has no child to
/// observe, and a spawn that fails after the acquire could show a hoist there
/// at runtime instead; the scan below carries that ordering structurally.
#[test]
fn a_run_that_refused_before_spawning_leaves_the_seam_unarmed() {
    let home = HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "work".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
    let handoff = super::Handoff::blocking(mint_spec("work"));

    // The cwd gate refuses ahead of the acquire and ahead of any spawn.
    let missing = home.home().join("no-such-dir");
    let err = run_delegate(DelegateOpts {
        profile: "work",
        prompt: "hello",
        model: None,
        cwd: Some(&missing.to_string_lossy()),
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: Some(std::sync::Arc::clone(&handoff)),
    })
    .expect_err("the cwd gate refuses this run");
    assert!(err.contains("cwd does not exist"), "fixture control: {err}");

    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "no child ever existed, so an abandoned caller stops the run rather than \
         minting a job file to collect a window nobody paid for",
    );
    assert!(
        job_files().is_empty(),
        "and nothing is minted: {:?}",
        job_files(),
    );
}

/// The half the test above cannot reach: `mark_spawned` sits AFTER the spawn and
/// nowhere earlier. A spawn that fails after the acquire could show a hoist at
/// runtime; the ordering is pinned structurally instead — but by POSITION
/// rather than by spelling, so a renamed method or a reflowed call still passes
/// while any hoist reds.
///
/// Position is the whole argument: `command.spawn()` ends in `?`, so everything
/// below it runs only on a successful spawn. Exactly one call site, because a
/// second one anywhere is a second answer to "does a child exist".
#[test]
fn run_delegate_records_the_spawn_only_after_the_child_exists() {
    let src = include_str!("../../src/mcp/mod.rs");
    assert_eq!(
        src.matches(".mark_spawned()").count(),
        1,
        "exactly one call site decides whether a child exists",
    );
    let body = src
        .split_once("fn run_delegate(")
        .expect("run_delegate is defined")
        .1;
    let spawn = body
        .find("let mut child = command")
        .expect("the child is spawned");
    let reader = body
        .find("let stdout_reader_eof = child.stdout.take()")
        .expect("the reader thread is spawned");
    let marked = body
        .find(".mark_spawned()")
        .expect("the spawn is recorded on the seam");
    assert!(
        spawn < marked && marked < reader,
        "`mark_spawned` must follow the `?`-terminated spawn and precede the \
         reader: hoisting it above the spawn arms the seam for a run that may \
         never have a child (spawn @{spawn}, mark @{marked}, reader @{reader})",
    );
}

/// The wiring between two behaviourally-pinned halves: `join_ticking` carries
/// the abandoned bit (`a_cancelled_blocking_delegate_with_nothing_to_hand_off…`)
/// and `delegate_digest_mode` acts on it
/// (`an_abandoned_blocking_delegate_reply_never_consumes_the_digest`), but
/// nothing reds if the handler between them passes a literal instead.
///
/// A whole cancelled delegate run reaches that wiring at runtime; it is pinned
/// over the source instead — rejecting the two shapes that lose the bit rather
/// than blessing one spelling: a literal argument, and a return to the
/// unconditional `DigestMode::Report` this replaced. What it cannot decide,
/// stated because a scan reads stronger than it is: whether `abandoned` is ever
/// TRUE at that point. The `join_ticking` test above owns that half.
#[test]
fn the_blocking_delegate_folds_its_digest_on_the_abandoned_bit() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("async fn delegate_with(")
        .expect("delegate_with is defined")
        .1;
    let joined = body
        .find("match joined {")
        .expect("the wait's outcome is read");
    // Bounded at the NEXT tool's attribute, i.e. the end of this handler: run to
    // the end of the file and `monitor`'s own perfectly correct
    // `DigestMode::Report` trips the refusals below.
    let end = joined
        + body[joined..]
            .find("#[tool(")
            .expect("another tool follows the delegate handler");
    let tail: String = body[joined..end]
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        tail.contains("delegate_digest_mode(&self.digest,abandoned)"),
        "the reply's digest mode must be chosen from the wait's own bit: {tail}",
    );
    for literal in [
        "delegate_digest_mode(&self.digest,true)",
        "delegate_digest_mode(&self.digest,false)",
        "DigestMode::Report(",
    ] {
        assert!(
            !tail.contains(literal),
            "a blocking reply that always reports ({literal:?}) spends the delta \
             into a response rmcp drops for a cancelled request: {tail}",
        );
    }
}

/// The warning shrinks to the fact: no `throughput:` prefix, and no `default`
/// model name when the delegate named none. A named model stays.
#[test]
fn throughput_note_drops_the_prefix_and_the_default_placeholder() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["defaulted", "blank", "spacey", "padded", "named"]);
    crate::throughput::record_rate_limit(
        &crate::profile::ProfileName::from("defaulted"),
        Some("default"),
        Some(10),
        1_000,
        None,
    );
    assert_eq!(
        throughput_note("defaulted", 1_000),
        Some("⚠ rate-limited (retry ~10s)".to_string())
    );

    // An empty or whitespace-only model is the same non-name as `default`, so
    // neither renders and no double space leaks into the warning.
    crate::throughput::record_rate_limit(
        &crate::profile::ProfileName::from("blank"),
        Some(""),
        Some(10),
        1_000,
        None,
    );
    assert_eq!(
        throughput_note("blank", 1_000),
        Some("⚠ rate-limited (retry ~10s)".to_string())
    );
    crate::throughput::record_rate_limit(
        &crate::profile::ProfileName::from("spacey"),
        Some("   "),
        Some(10),
        1_000,
        None,
    );
    assert_eq!(
        throughput_note("spacey", 1_000),
        Some("⚠ rate-limited (retry ~10s)".to_string())
    );

    // A whitespace-padded model is still a real name: it renders trimmed,
    // with no double space.
    crate::throughput::record_rate_limit(
        &crate::profile::ProfileName::from("padded"),
        Some("  claude-opus-4  "),
        Some(10),
        1_000,
        None,
    );
    assert_eq!(
        throughput_note("padded", 1_000),
        Some("⚠ claude-opus-4 rate-limited (retry ~10s)".to_string())
    );

    // An old fast sample sets the best; two recent slow ones pull the
    // recency-weighted pace below half of it, so the row reads degraded.
    crate::throughput::record_success(
        &crate::profile::ProfileName::from("named"),
        Some("deepseek-chat"),
        100,
        1_000,
        1_000,
        None,
    );
    crate::throughput::record_success(
        &crate::profile::ProfileName::from("named"),
        Some("deepseek-chat"),
        10,
        1_000,
        1_000,
        None,
    );
    crate::throughput::record_success(
        &crate::profile::ProfileName::from("named"),
        Some("deepseek-chat"),
        10,
        1_000,
        1_000,
        None,
    );
    assert_eq!(
        throughput_note("named", 1_000),
        Some("⚠ deepseek-chat slow (~25 tok/s)".to_string())
    );
}

/// The roster row applies the same placeholder rule the warning does: a
/// `default`, empty, or whitespace-only store key carries no `model` field at
/// all, and a padded real name renders trimmed.
#[test]
fn throughput_row_omits_the_placeholder_non_name_and_keeps_real_names() {
    let row = |model: &str| {
        throughput_row(crate::throughput::ModelSummary {
            model: model.to_string(),
            tok_s: 12.3,
            samples: 3,
            degraded: true,
            rate_limited_recent: false,
            retry_after_s: None,
        })
    };
    for placeholder in ["default", "", "   "] {
        let out = row(placeholder);
        assert!(
            out.get("model").is_none(),
            "the placeholder {placeholder:?} renders no model name: {out}",
        );
        assert_eq!(out["tok_s"], serde_json::json!(12.3), "{out}");
    }
    let named = row("  deepseek-chat  ");
    assert_eq!(
        named.get("model").and_then(serde_json::Value::as_str),
        Some("deepseek-chat"),
        "{named}",
    );
}

// ---- the state mode's listing (M10) ----

/// Drive `monitor`'s listing mode — no `job_ids` — and return its prose.
fn monitor_state_text() -> String {
    call_monitor_args(MonitorArgs {
        job_ids: None,
        cancel: None,
    })
    .content
    .first()
    .and_then(|c| c.as_text())
    .map(|t| t.text.clone())
    .expect("listing reply text")
}

/// Every job id a listing named, in the order it named them. Read off the
/// ``job `<id>` `` opener each row carries rather than off a line index, so a
/// reordered or reworded reply cannot silently satisfy an ordering assertion.
fn listed_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("job `")?;
            Some(rest.split('`').next()?.to_string())
        })
        .collect()
}

/// Seed a `done` file with an explicit `done_at`. `jobs::write_done` stamps the
/// real clock, and every band and age question below is about a stamp the test
/// has to choose.
fn seed_done_at(job_id: &str, profile: &str, started_at: u64, done_at: u64, tail: &str) {
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&serde_json::json!({
            "job_id": job_id,
            "profile": profile,
            "state": "done",
            "started_at": started_at,
            "done_at": done_at,
            "tail": tail,
            "envelope": { "result": "ok" },
        }))
        .unwrap(),
    )
    .unwrap();
}

/// **A store's retention order is not a display order.**
///
/// `jobs::list` dates a `done` record by its FINISH, so ten delegates that
/// landed seconds ago outrank one that has been running quietly for ten minutes.
/// A listing that capped over that raw order dropped the live run — the exact
/// row this mode exists to name, and the row the description promises.
///
/// Both surfaces are asserted from ONE fixture, because they have to agree, and
/// the fixture is cross-band on purpose: `the_state_mode_listing_is_bounded_and_newest_first`
/// seeds twelve records that are all `running`, so the band question is
/// invisible to it and extending it would have proved nothing.
#[test]
fn a_live_delegate_is_never_evicted_by_a_burst_of_finished_ones() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    // The run the mode exists for: ten minutes in, last spoke five minutes ago.
    // Both stamps put it far below every `done` record on anchor order.
    jobs::write_heartbeat(
        &running_spec("d-handedoff-0", "acct", now - 600_000),
        now - 300_000,
        "still working",
    )
    .unwrap();
    // A second live run, anchored NEWER than every finished one. Without it the
    // live row is also the OLDEST record here, and a mutant that merely reverses
    // the anchor order lands it first by accident — non-equivalent, and the
    // fixture could not tell. Interleaved, no monotone reordering of the anchor
    // produces the banded answer.
    jobs::write_heartbeat(
        &running_spec("d-fresh-0", "acct", now - 60_000),
        now - 500,
        "just spoke",
    )
    .unwrap();
    // Ten finished jobs, anchored between the two live ones.
    for i in 1..=10u64 {
        seed_done_at(
            &format!("d-fin{i}-0"),
            "acct",
            now - 900_000,
            now - i * 1_000,
            "",
        );
    }

    let text = monitor_state_text();
    let listed = listed_ids(&text);

    // Fixture control FIRST: unless something is actually being dropped, the
    // eviction assertion below is vacuous.
    assert!(
        text.contains("older not listed"),
        "the fixture must overflow the bound or this proves nothing: {text}"
    );
    assert_eq!(
        &listed[..2],
        ["d-fresh-0".to_string(), "d-handedoff-0".to_string()],
        "the live band leads WHOLE, whatever the finished ones' clocks say, and \
         each band is still newest-mattering first: {text}"
    );
    assert_eq!(listed.len(), LISTING_MAX, "still bounded: {text}");
    // And the ones dropped are finished ones, newest-finished kept.
    assert!(
        listed[2..].iter().all(|id| id.starts_with("d-fin")),
        "the rest of the listing is the finished rows: {listed:?}"
    );

    // The operator's table bands identically, or the two surfaces disagree
    // about one store.
    let cli: Vec<String> = crate::jobs_cli::rows(now_ms())
        .iter()
        .map(|r| r.job_id.clone())
        .collect();
    assert_eq!(
        &cli[..2],
        ["d-fresh-0".to_string(), "d-handedoff-0".to_string()],
        "`clauth jobs` bands the same way: {cli:?}"
    );
    assert_eq!(cli.len(), 12, "and caps nothing: {cli:?}");
}

/// Every state reaches the listing through `listing_row`'s own arm, dated by the
/// stamp that state makes worth reading.
///
/// Its own test because every other handler fixture was all-live: with none of
/// them seeding a `done` or a corpse, replacing the finished arm's whole age
/// figure with a constant left the suite green, which is a REACH hole rather
/// than a weak assertion. It is also why the `finished now ago` wording shipped
/// — nothing rendered a real finished row.
///
/// The BLOCKING row is here for the same reason one layer down: its age key is
/// `elapsed_secs`, and without a handler fixture driving one, that arm was
/// carried by the `is_live` predicate rather than by any assertion.
#[test]
fn the_listing_dates_every_state_by_the_stamp_that_state_makes_worth_reading() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    jobs::write_heartbeat(
        &jobs::RunningSpec {
            kind: jobs::RecordKind::Liveness,
            ..running_spec("d-blk-0", "acct", now - 125_500)
        },
        now - 4_000,
        "mid-run",
    )
    .unwrap();
    seed_done_at("d-fin-0", "acct", now - 900_000, now - 90_500, "");
    // Silent past the corpse window, which is what makes a record an orphan.
    // Heartbeat spelling, because a session id rides the heartbeat alone.
    let orphan_spec = running_spec("d-dead-0", "acct", now - jobs::RUNNING_TTL_MS - 200_500);
    jobs::write_heartbeat_with_session(
        &orphan_spec,
        now - jobs::RUNNING_TTL_MS - 200_500,
        "",
        Some("6cc9c767-1cc3-4e77-a787-a7f8a6d41515"),
    )
    .unwrap();

    let text = monitor_state_text();
    let line = |id: &str| -> String {
        text.lines()
            .find(|l| l.contains(id))
            .unwrap_or_else(|| panic!("no row for {id}:\n{text}"))
            .to_string()
    };

    // A live run is dated by how long it has been GOING; a finished one by how
    // long its result has been sitting there; an orphan by when anything last
    // wrote to it. Each line is pinned to its state's age-clause opener — the
    // whole-second figure is floored between one real clock read and another,
    // so the figures themselves are pinned at the producer below, where the
    // clock is the seed's own `now`.
    assert!(
        line("d-blk-0").trim().starts_with(
            "job `d-blk-0` blocking on `acct` (its own caller takes the result), elapsed "
        ),
        "{}",
        line("d-blk-0")
    );
    assert!(
        line("d-fin-0")
            .trim()
            .starts_with("job `d-fin-0` done on `acct`, finished "),
        "{}",
        line("d-fin-0")
    );
    assert!(
        line("d-dead-0").trim().starts_with(
            "job `d-dead-0` orphaned on `acct`; resume with session id `6cc9c767-1cc3-4e77-a787-a7f8a6d41515`, last seen "
        ),
        "{}",
        line("d-dead-0")
    );
    // And the two dead ones carry no elapsed figure — asserted per LINE, so the
    // live row's own `elapsed` cannot satisfy it.
    for id in ["d-fin-0", "d-dead-0"] {
        assert!(!line(id).contains("elapsed"), "{}", line(id));
    }
    // The JSON row carries the resume handle the orphaned prose renders —
    // pinned here at the producer, while the renderer test pins the prose.
    // The seed uses the heartbeat spelling because that is the only writer
    // a running record's `session_id` has.
    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let rows = payload["jobs"].as_array().unwrap();
    let dead = rows
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-dead-0"))
        .unwrap();
    assert_eq!(
        dead["session_id"].as_str(),
        Some("6cc9c767-1cc3-4e77-a787-a7f8a6d41515"),
        "the handle lives on the JSON row the orphaned prose renders from"
    );
    for id in ["d-blk-0", "d-fin-0"] {
        let row = rows
            .iter()
            .find(|r| r["job_id"].as_str() == Some(id))
            .unwrap();
        assert!(
            row.get("session_id").is_none(),
            "seeds that carry no session id keep the key absent"
        );
    }
    // The figures the prose can only pin as a range: exact here, at the
    // seed's own `now`.
    for (id, key, want) in [
        ("d-blk-0", "elapsed_secs", 125_u64),
        ("d-fin-0", "since_secs", 90_u64),
        ("d-dead-0", "since_secs", jobs::RUNNING_TTL_MS / 1000 + 200),
    ] {
        let row = rows
            .iter()
            .find(|r| r["job_id"].as_str() == Some(id))
            .unwrap();
        assert_eq!(row[key], serde_json::json!(want), "{id} {key}: {payload}");
    }
}

/// An orphaned row offers its session id as a resume handle only where
/// `delegate` accepts it: an isolated run's transcript left with its throwaway
/// tree, so its row names no resume, while a shared one beside it still does.
#[test]
fn the_listing_offers_no_resume_on_an_isolated_orphan() {
    let _home = HomeSandbox::new();
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    // A record whose dead owner left a session id reads `stopped`, so the
    // orphaned shapes here are the ownerless ones: silence alone classifies
    // them, and their isolated transcript is as gone as a dead owner's.
    let started = now_ms() - jobs::RUNNING_TTL_MS - 60_000;
    for (id, isolated) in [("d-iso-0", true), ("d-shared-0", false)] {
        let record = serde_json::json!({
            "job_id": id,
            "profile": "acct",
            "state": "running",
            "started_at": started,
            "owner_pid": 0,
            "session_id": format!("{id}-sid"),
            "isolated": isolated,
        });
        std::fs::write(
            dir.join(format!("{id}.json")),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }

    let text = monitor_state_text();
    let line = |id: &str| -> String {
        text.lines()
            .find(|l| l.contains(id))
            .unwrap_or_else(|| panic!("no row for {id}:\n{text}"))
            .trim()
            .to_string()
    };

    assert!(
        line("d-iso-0").starts_with("job `d-iso-0` orphaned on `acct`, last seen "),
        "{}",
        line("d-iso-0")
    );
    assert!(
        line("d-shared-0").starts_with(
            "job `d-shared-0` orphaned on `acct`; resume with session id `d-shared-0-sid`, last seen "
        ),
        "{}",
        line("d-shared-0")
    );
}

/// A store at or under the bound says nothing about what it left out.
///
/// The `jobs` key carries its only-when-true rule at two layers and both are
/// pinned; its sibling `jobs_not_listed` had neither, so dropping the producer's
/// `rest > 0` guard rendered `+0 older not listed` with the whole suite green.
#[test]
fn a_store_inside_the_bound_names_no_overflow() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    for i in 0..LISTING_MAX as u64 {
        seed_running(&format!("d-at{i}-0"), "acct", now - (i + 1) * 1_000);
    }

    let text = monitor_state_text();

    assert_eq!(listed_ids(&text).len(), LISTING_MAX, "{text}");
    assert!(
        !text.contains("older not listed"),
        "exactly at the bound is not an overflow: {text}"
    );
    // Pinned at the payload too, where the producer's guard lives.
    let mut payload = serde_json::json!({ "status": "armed" });
    fold_jobs_listing(&mut payload, now_ms());
    assert!(
        payload.get("jobs_not_listed").is_none(),
        "no zero-valued overflow key either: {payload}"
    );
}

/// The one thing the job mode structurally cannot do: name an id the caller
/// does not have. A blocking `delegate` the caller interrupted keeps running as
/// an ordinary background job whose id reached nobody, and this is where the
/// model finds it.
#[test]
fn the_state_mode_lists_a_handed_off_jobs_id() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    // A hand-off promotes the run's liveness record to the collectable spelling
    // keeping its id, so what it leaves behind is an ordinary running record.
    jobs::write_heartbeat(
        &jobs::RunningSpec {
            // The crossing is what separates these two on a handed-off record.
            recorded_at: now - 30_000,
            ..running_spec("d-handedoff-0", "acct", now - 250_500)
        },
        now - 4_000,
        "still working",
    )
    .unwrap();

    let text = monitor_state_text();

    assert!(
        text.contains("delegates clauth holds:"),
        "the listing labels itself: {text}"
    );
    assert_eq!(
        listed_ids(&text),
        vec!["d-handedoff-0"],
        "the abandoned run's id is what the caller came for: {text}"
    );
    assert!(
        text.contains("running on `acct`, elapsed "),
        "with the account it is spending, dated as the running row it is: {text}"
    );
    // The figure is pinned at the producer, where the clock is the seed's own
    // `now`: the prose's whole-second render is floored between one real clock
    // read and another, so over there it can only be pinned as a range.
    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let row = payload["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-handedoff-0"))
        .unwrap();
    assert_eq!(
        row["elapsed_secs"],
        serde_json::json!(250),
        "4m 10s off the run's birth: {payload}"
    );
}

/// An empty store names itself with one line, and adds no listing.
#[test]
fn an_empty_store_adds_no_listing_to_the_state_reply() {
    let _home = HomeSandbox::new();

    let text = monitor_state_text();

    assert_eq!(text, "no delegate jobs", "the empty listing names itself");
    assert!(!text.contains("job `"), "and has no rows");

    // Pinned at the payload as well as at the prose, because the rule is
    // carried at both layers: without this the payload's guard is an equivalent
    // mutant.
    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now_ms());
    assert!(
        payload.get("jobs").is_none(),
        "no `jobs` key on an empty store, not an empty array: {payload}"
    );
    assert!(payload.get("jobs_not_listed").is_none(), "{payload}");
}

/// The listing is bounded and newest-mattering first, and says how many it did
/// not name.
///
/// The anchors are INTERLEAVED rather than seeded in order: a sort over an input
/// that is already grouped can short-circuit, so a fixture in anchor order
/// cannot tell a real ordering from none at all.
///
/// What this fixture CANNOT see, stated rather than left for someone to assume:
/// every record here is `running`, so they are all one band and banding is a
/// no-op across it. This pins the bound, the overflow count, and the
/// within-band order. The band itself is
/// `a_live_delegate_is_never_evicted_by_a_burst_of_finished_ones`.
#[test]
fn the_state_mode_listing_is_bounded_and_newest_first() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    // Twelve jobs, two past the bound. Ages in seconds, deliberately out of
    // order and all well inside the corpse window.
    let ages: [u64; 12] = [700, 100, 1300, 400, 50, 1900, 250, 900, 10, 1600, 550, 1100];
    for age in ages {
        seed_running(&format!("d-age{age}-0"), "acct", now - age * 1000);
    }

    let text = monitor_state_text();
    let listed = listed_ids(&text);

    let mut expected: Vec<u64> = ages.to_vec();
    expected.sort_unstable();
    let expected: Vec<String> = expected
        .iter()
        .take(LISTING_MAX)
        .map(|age| format!("d-age{age}-0"))
        .collect();
    assert_eq!(listed, expected, "the ten freshest, freshest first: {text}");
    assert!(
        text.contains("+2 older not listed"),
        "and it says what it dropped: {text}"
    );
}

/// **The listing enumerates; it never resolves a caller's id.**
///
/// `jobs::list` returns a blocking run's content — the listing draws that
/// record's row — and that is safe for exactly one reason: it takes no id, so
/// nothing a caller spells selects a file. The shape this pins against is an
/// id-keyed wrapper over `list`, which reads correct and hands a caller's string
/// a `Liveness` record's content.
///
/// **The property is asserted as a SHAPE, not as a list of leaks someone thought
/// of.** An earlier version named three needles (the tail, `elapsed`) and killed
/// a wrapper leaking `tail` while a wrapper leaking `profile` shipped green — the
/// same class as a source scan asserting that a literal appears. So the reply is
/// pinned BYTE-EXACT: no field of that record can appear in it without changing
/// the bytes, whichever field it is and whether or not anyone predicted it. The
/// sentinel sweep underneath is diagnosis, not the property — it names which
/// field leaked when the equality fails.
#[test]
fn an_id_keyed_monitor_call_cannot_reach_what_the_listing_shows() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    // Every field carries its own sentinel, so nothing in this record is a value
    // that could plausibly arrive from anywhere else.
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "job_id": "d-attached-0",
        "profile": "ZQXPROFILESENTINEL",
        "state": "running",
        "started_at": now - 91_500,
        "recorded_at": now - 90_500,
        "last_output_at": now - 3_500,
        "timeout_secs": 4242,
        "idle_secs": 3131,
        "tail": "ZQXTAILSENTINEL",
    });
    std::fs::write(
        dir.join("d-attached-0.live.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    // Direction one: the enumeration DOES see it. Without this the test could
    // pass against a listing that had simply stopped working.
    let listing = monitor_state_text();
    assert_eq!(
        listed_ids(&listing),
        vec!["d-attached-0"],
        "the enumeration sees it: {listing}"
    );
    assert!(
        listing.contains("blocking on `ZQXPROFILESENTINEL`"),
        "and says its caller is still on the line: {listing}"
    );

    // Direction two: the id-keyed path handed that same id answers with the
    // refusal and NOTHING else. Byte-exact, so this cannot be satisfied by a
    // leak nobody enumerated.
    let keyed = call_monitor("d-attached-0")
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("keyed reply text");
    assert_eq!(
        keyed,
        "error: job_id d-attached-0 names a blocking `delegate` that is still \
         running: its result goes back through the call that started it, so there is nothing \
         here for `monitor` to collect",
        "the refusal is the WHOLE reply"
    );

    // Diagnosis only: names the field when the equality above fails.
    for (field, value) in record.as_object().expect("record object") {
        // `job_id` is the string the caller supplied. `state` is a closed
        // two-word vocabulary the refusal's own prose shares ("still running"),
        // so it carries no record identity and would false-positive here. Both
        // stay covered by the byte-exact equality above, which is the property;
        // this loop only has to name the field when that fails.
        if field == "job_id" || field == "state" {
            continue;
        }
        let spelled = match value {
            serde_json::Value::String(v) => v.clone(),
            other => other.to_string(),
        };
        assert!(
            !keyed.contains(&spelled),
            "`{field}` ({spelled}) of a liveness record reached an id-keyed reply: {keyed}"
        );
    }
}

/// `clauth jobs` and `monitor`'s listing report ONE store, in one order.
///
/// Both read it through `jobs::list_banded` and classify with
/// `StoredJob::phase`, so the only way they can disagree about a record is if
/// one grows a second parser or a sort of its own — which is exactly what this
/// reds on.
///
/// **The fixture is CROSS-BAND on purpose, and it was not always.** With three
/// live records and nothing finished, banding is a no-op across the whole
/// fixture: pointing ONE of the two surfaces back at raw `jobs::list` made them
/// genuinely disagree about order and this test stayed green — the one test
/// whose job is cross-surface order agreement could not see cross-surface order
/// disagreement. The `done` row is anchored NEWER than every live one, so the
/// two orders differ unless both surfaces band.
///
/// What it does NOT claim is that the two always see the same SET of files.
/// `serve()` sweeps orphaned `running` records at startup, so a long-dead one an
/// operator still sees in `clauth jobs` — a fresh process that sweeps nothing —
/// can already be gone by the time a model asks the server. That is the sweep's
/// doing, not a second reader's, and this test drives `monitor_with` directly,
/// which runs no sweep at all.
#[test]
fn the_cli_listing_and_the_state_mode_listing_report_the_same_store() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    seed_running("d-one-0", "alpha", now - 30_000);
    jobs::write_heartbeat(
        &jobs::RunningSpec {
            kind: jobs::RecordKind::Liveness,
            ..running_spec("d-two-0", "beta", now - 200_000)
        },
        now - 90_000,
        "mid-run",
    )
    .unwrap();
    seed_running("d-three-0", "gamma", now - 600_000);
    // Finished ten seconds ago — the FRESHEST anchor in the store, so on raw
    // retention order it leads and on banded order it comes last.
    seed_done_at("d-done-0", "delta", now - 900_000, now - 10_000, "");

    let cli: Vec<String> = crate::jobs_cli::rows(now_ms())
        .iter()
        .map(|r| format!("{} {}", r.job_id, r.phase.label()))
        .collect();
    let mcp = monitor_state_text();

    assert_eq!(
        cli,
        vec![
            "d-one-0 running".to_string(),
            "d-two-0 blocking".to_string(),
            "d-three-0 running".to_string(),
            "d-done-0 done".to_string(),
        ],
        "the operator's rows: live band whole and first, each band \
         newest-mattering first",
    );
    assert_eq!(
        listed_ids(&mcp),
        vec!["d-one-0", "d-two-0", "d-three-0", "d-done-0"],
        "and the model's, same store, same order: {mcp}"
    );
    // The state word is shared too, not merely the id set.
    assert!(mcp.contains("job `d-two-0` blocking"), "{mcp}");
    assert!(mcp.contains("job `d-three-0` running"), "{mcp}");
}

/// `monitor`'s entry has to teach the listing, because a caller cannot be
/// refused into discovering a mode that exists to answer "what ids are there".
///
/// The interrupted-delegate sentence is the load-bearing half: without it a
/// model that just lost a blocking call has no reason to believe the run is
/// still going, so it re-runs the prompt and spends the window twice.
#[test]
fn the_monitor_entry_names_the_listing_and_the_interrupted_delegate() {
    let text = tool_entry_text("monitor");
    let text = text.as_str();

    for phrase in [
        "Without `job_ids`",
        // The object, not the verb. M12 rewrote `list the delegates clauth
        // holds` as `lists ...` and this pin redded over the `s`; what the pin
        // exists for is WHICH set gets listed, so it holds the noun phrase and
        // leaves the sentence free. Same lesson as `ignored` -> `dropped` on
        // `delegate`. The leading `the ` went the same way 2026-08-20, over
        // `lists at most 10 delegates clauth holds` — third reword, same pin,
        // so the needle now holds only the words that name the set.
        "delegates clauth holds",
        // What it puts FIRST, which is what a caller hunting an id needs and
        // what the rows actually do since they band.
        "live runs first",
        "An interrupted blocking `delegate`",
        "background job",
        "where you find its id",
    ] {
        assert!(
            text.contains(phrase),
            "`monitor` entry dropped {phrase:?}: {text}"
        );
    }
    // The bound, DERIVED rather than spelled: the copy states the cap as a
    // number, so the two sides live in different files and a `LISTING_MAX`
    // change would otherwise leave the description quietly false. Asserting the
    // literal `10` here would pass while the copy said 20. The ban below is the
    // other half — this catches a stale figure, that catches no figure at all.
    assert!(
        text.contains(&format!("at most {LISTING_MAX}")),
        "`monitor` entry must state its listing cap as `at most {LISTING_MAX}`: {text}"
    );
    // It lists at most `LISTING_MAX`, so it must not claim completeness. A pin
    // that only asserted the presence of a phrase locked the overclaim in once
    // already. Swept over the whole entry rather than the description alone:
    // the listing is a description-owned fact today, and running the ban wider
    // than its owner is what stops a later move from smuggling it into an
    // argument doc.
    //
    // Lowercased first: a case-sensitive ban passed a mutant that appended
    // "Every delegate is listed." to the description, and sentence-initial is
    // exactly where this shape lands — `profiles`' own description opens "Every
    // clauth account" one screen up.
    //
    // The limit, recorded rather than papered over: a ban list transfers only
    // to the tokens it names, so `each delegate`, `the full set` and `nothing
    // left out` all pass. Read a pass as "these three spellings have not
    // returned", never as "no completeness claim can ship".
    let lowered = text.to_lowercase();
    for overclaim in ["every delegate", "all delegates", "every job"] {
        assert!(
            !lowered.contains(overclaim),
            "`monitor` entry claims completeness it does not deliver \
             ({overclaim:?}, bounded at {LISTING_MAX}): {text}"
        );
    }
}

/// `switch_profile`'s `case-insensitive` pin was dropped because the owner
/// ruled it inferrable at the call site: the handler still resolves through
/// `config.canonical_name`, so a wrong-case spelling still works, and nothing in
/// the entry says so.
///
/// What survives here is the pre-commit pointer. `mcp_switch_tool.rs` pins that
/// the REPLY carries the session-effect note; this pins the one call that
/// answers the same question BEFORE the credentials move, which is the half a
/// caller can still act on.
///
/// The unknown-name refusal is deliberately NOT pinned: the handler refuses it
/// by name before any mutation, and a rule the boundary refuses does not need
/// teaching up front.
///
/// Rule 4's corollary still binds the refusal itself: it names the fix. Every
/// site composes the sentence through the shared `profile_not_found` builder in
/// `src/mcp/mod.rs`, so a site that re-inlines its own spelling splits the
/// refusal vocabulary the builder exists to hold together.
#[test]
fn the_switch_profile_entry_points_at_the_pre_commit_check() {
    let text = tool_entry_text("switch_profile");
    let text = text.as_str();

    assert!(
        text.contains("profiles({scope:\"session\"})"),
        "`switch_profile` entry dropped its pre-commit pointer: {text}"
    );
}

/// One builder composes every `profile not found` refusal, fix clause included.
/// Both clauses live HERE, at the builder level: the source scan below catches
/// a site that re-inlines its own sentence, and each site's tool pin carries
/// the clause that site's reply must keep.
#[test]
fn the_profile_not_found_builder_names_the_fix() {
    assert_eq!(
        profile_not_found("ghost", ProfileNotFoundFix::CallProfiles),
        "profile not found: ghost; call `profiles` for valid names"
    );
    assert_eq!(
        profile_not_found("ghost", ProfileNotFoundFix::OmitFilter),
        "profile not found: ghost; omit `names` for every account"
    );
}

/// The sentence is composed in ONE place: the builder. Scanning the source
/// keeps a site that re-inlines its own spelling red — the defensive re-finds
/// (`run_delegate` and `resolve_fanout`'s pre-flight) fire only on a re-find
/// A codex name resolves to nothing in the MCP surface and to a real account
/// everywhere else, so the refusal must say WHICH it hit: "not found" and "not
/// managed here" are different facts, and only one of them is the caller's
/// mistake.
#[test]
fn the_refusal_tells_a_codex_name_apart_from_an_unknown_one() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);

    let real = profile_not_found_cross_harness("cx", ProfileNotFoundFix::CallProfiles);
    assert!(real.contains("CODEX account"), "{real}");
    assert!(
        real.contains("Switch it with `clauth switch <name>`"),
        "the fix names the surface that CAN: {real}"
    );

    let unknown = profile_not_found_cross_harness("ghost", ProfileNotFoundFix::CallProfiles);
    assert!(
        unknown.contains("call `profiles` for valid names"),
        "an actually-unknown name keeps the ordinary clause: {unknown}"
    );
    assert!(!unknown.contains("CODEX"), "{unknown}");
}

/// race no tool-level pin can drive, so without the scan a dropped pointer
/// there reds nothing. Comment lines are out: the scanned contract is about
/// code, and the docs around the builder name the refusal in prose.
#[test]
fn the_profile_not_found_sentence_is_composed_in_one_place() {
    let src = include_str!("../../src/mcp/mod.rs");
    let code = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let hits = code.matches("profile not found").count();
    assert_eq!(
        hits, 1,
        "the builder must be the one site composing the sentence: {hits} spellings in src/mcp/mod.rs"
    );
}

/// `switch_profile` on a codex name answers the codex clause, never a bare "not
/// found": the name is a real account on the harness this tool does not reach,
/// and the refusal names the verb that can switch it. The caller's casing
/// resolves the way the claude side did, and the clause names the roster's
/// spelling.
#[test]
fn switch_profile_refuses_a_codex_name_as_a_codex_account() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);

    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let first_line = |name: &str| -> String {
        let result = rt
            .block_on(server.switch_profile(Parameters(SwitchArgs {
                name: name.to_string(),
            })))
            .expect("switch_profile returns a tool result, never a transport error");
        assert_eq!(result.is_error, Some(true));
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .expect("first content block is text");
        text.lines().next().expect("a first line").to_string()
    };
    assert_eq!(
        first_line("cx"),
        "switch failed: profile not found: cx; cx names a CODEX account, which these tools \
         do not manage — they are Claude Code only. Switch it with `clauth switch <name>`; \
         active profile none"
    );
    assert_eq!(
        first_line("CX"),
        "switch failed: profile not found: CX; cx names a CODEX account, which these tools \
         do not manage — they are Claude Code only. Switch it with `clauth switch <name>`; \
         active profile none"
    );
}

/// The fan-out sibling of the single-name `delegate` refusal: a codex member in
/// a two-plus `profiles` list is refused as what it is, never as an unknown
/// name — the spec's copy fix ("a codex profile reaching delegate gets the
/// corrected message") covers the fan-out arm too.
#[test]
fn resolve_fanout_refuses_a_codex_member_as_a_codex_account() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "cl1".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    let raw: Vec<String> = ["cl1", "cx"].iter().map(|n| (*n).to_string()).collect();
    let err = resolve_fanout(
        &config,
        &raw,
        None,
        None,
        Isolation::Shared,
        &[],
        &[],
        &[],
        &HashMap::new(),
        None,
    )
    .expect_err("a codex member refuses the fan-out");
    assert_eq!(
        err,
        "profile not found: cx; cx names a CODEX account, which these tools do not manage — \
         they are Claude Code only. Switch it with `clauth switch <name>`"
    );
}

/// The origin stamps the conversation that spawned the delegate from the
/// server's own `CLAUDE_CODE_SESSION_ID` where no session record answers for
/// its host (none does in the sandbox), and its host process from the
/// server's parent; an empty or absent variable (a server launched outside
/// Claude Code) stamps no session id rather than a blank one every such server
/// would share.
#[test]
fn the_delegate_origin_stamps_the_host_session_off_the_server_env() {
    let home = HomeSandbox::new();
    let config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    let host = |value: Option<&str>| {
        let _pin = crate::testutil::EnvPin::new(
            &home,
            &[("CLAUDE_CODE_SESSION_ID", value.map(std::ffi::OsStr::new))],
        );
        DelegateOrigin::resolve(&config, None, None).host_session
    };
    #[cfg(unix)]
    assert_eq!(
        DelegateOrigin::resolve(&config, None, None).host_pid,
        std::os::unix::process::parent_id(),
        "the host process is this server's parent"
    );
    assert_eq!(host(Some("sess-host-1")), Some("sess-host-1".to_string()));
    assert_eq!(host(Some("")), None, "an empty id stamps nothing");
    assert_eq!(host(None), None, "no id stamps nothing");
}

/// A `/clear` moves the host's session record to a new id while the server's
/// `CLAUDE_CODE_SESSION_ID` keeps the startup one, so the stamp reads the
/// record the host pid names and keeps the env id only where no record answers.
#[test]
fn the_host_session_follows_the_hosts_session_record_past_a_clear() {
    let home = HomeSandbox::new();
    let config = home.home().join("runtime-x");
    let sessions = config.join("sessions");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    std::fs::write(
        sessions.join("4242.json"),
        r#"{"pid":4242,"sessionId":"sess-after-clear","name":"repo-q"}"#,
    )
    .expect("write host record");
    std::fs::write(
        sessions.join("5151.json"),
        r#"{"pid":6060,"sessionId":"sess-misfiled","name":"repo-p"}"#,
    )
    .expect("write misfiled record");
    std::fs::write(
        sessions.join("7070.json"),
        r#"{"pid":7070,"sessionId":"","name":"repo-e"}"#,
    )
    .expect("write empty record");
    let _dir = crate::testutil::ConfigDirSandbox::new(&home, &config);
    let _sid = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-at-start")),
        )],
    );
    assert_eq!(host_session(4242).as_deref(), Some("sess-after-clear"));
    assert_eq!(
        host_session(9999).as_deref(),
        Some("sess-at-start"),
        "no record for the pid: the env id"
    );
    assert_eq!(
        host_session(0).as_deref(),
        Some("sess-at-start"),
        "an unknown host pid: the env id"
    );
    assert_eq!(
        host_session(5151).as_deref(),
        Some("sess-at-start"),
        "a record naming another pid: the env id"
    );
    assert_eq!(
        host_session(7070).as_deref(),
        Some("sess-at-start"),
        "an empty record id: the env id"
    );
    drop(_sid);
    let _sid = crate::testutil::EnvPin::new(&home, &[("CLAUDE_CODE_SESSION_ID", None)]);
    assert_eq!(
        host_session(4242),
        None,
        "a server launched outside Claude Code stamps nothing"
    );
}

/// Off unix the host pid comes from Claude Code's session records: the
/// `<pid>.json` whose `sessionId` names the server's session. A record for
/// another session, a non-record file and an absent dir name no host.
#[test]
fn the_session_record_naming_the_session_gives_the_host_pid() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("4242.json"),
        r#"{"pid":4242,"sessionId":"sess-host","name":"repo-q"}"#,
    )
    .expect("write host record");
    std::fs::write(
        dir.path().join("5151.json"),
        r#"{"pid":5151,"sessionId":"sess-peer","name":"repo-p"}"#,
    )
    .expect("write peer record");
    std::fs::write(dir.path().join("4242.abc.key"), "not json").expect("write key");
    assert_eq!(session_record_pid(dir.path(), "sess-host"), Some(4242));
    assert_eq!(session_record_pid(dir.path(), "sess-none"), None);
    assert_eq!(
        session_record_pid(&dir.path().join("absent"), "sess-host"),
        None
    );
    // A dead record left behind, or a second process resumed on the same id:
    // ambiguous, so no host rather than a wrong one.
    std::fs::write(
        dir.path().join("6060.json"),
        r#"{"pid":6060,"sessionId":"sess-host","name":"repo-q"}"#,
    )
    .expect("write duplicate record");
    assert_eq!(session_record_pid(dir.path(), "sess-host"), None);
}

/// The off-unix host lookup reads the server's `CLAUDE_CODE_SESSION_ID` and the
/// session's config dir (`CLAUDE_CONFIG_DIR`, else `~/.claude`).
#[test]
fn the_session_host_pid_reads_the_server_env_and_config_dir() {
    let home = HomeSandbox::new();
    let config = home.home().join("runtime-x");
    std::fs::create_dir_all(config.join("sessions")).expect("sessions dir");
    std::fs::write(
        config.join("sessions").join("4242.json"),
        r#"{"pid":4242,"sessionId":"sess-host","name":"repo-q"}"#,
    )
    .expect("write record");
    assert_eq!(session_host_pid(), None, "no session id, no host");
    let global = home.home().join(".claude").join("sessions");
    std::fs::create_dir_all(&global).expect("global sessions dir");
    std::fs::write(
        global.join("5151.json"),
        r#"{"pid":5151,"sessionId":"sess-host","name":"repo-g"}"#,
    )
    .expect("write global record");
    let _sid = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "CLAUDE_CODE_SESSION_ID",
                Some(std::ffi::OsStr::new("sess-host")),
            ),
            ("CLAUDE_CONFIG_DIR", Some(std::ffi::OsStr::new(""))),
        ],
    );
    assert_eq!(
        session_host_pid(),
        Some(5151),
        "an empty CLAUDE_CONFIG_DIR falls back to ~/.claude"
    );
    drop(_sid);
    let _dir = crate::testutil::ConfigDirSandbox::new(&home, &config);
    let _sid = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-host")),
        )],
    );
    assert_eq!(session_host_pid(), Some(4242));
}

/// The delegate spawn path writes the mark at registration, before the row can
/// first be tallied: a reader thread on the registry dir must see a marked row
/// and must never read the delegate row unmarked. Drives the real
/// `run_delegate` under `SlowClaude` — the narrowest seam that still runs the
/// spawn path.
#[cfg(unix)]
#[test]
fn the_delegate_row_is_marked_from_its_first_sight() {
    let sb = HomeSandbox::new();
    std::fs::create_dir_all(sb.home().join(".claude")).expect("~/.claude");
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "ds-key".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-test".to_string()),
        Default::default(),
        None,
    )
    .expect("create profile");
    let dir = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("live_sessions");
    let me = std::process::id();
    let shim = crate::testutil::SlowClaude::new(&sb);
    let observer = std::thread::spawn(move || {
        crate::testutil::live_session_rows_until(
            &dir,
            |row| row.is_delegate,
            std::time::Duration::from_secs(20),
        )
    });
    let _ = run_delegate(DelegateOpts {
        profile: "ds-key",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    let seen = observer.join().expect("observer");
    drop(shim);
    let first = seen.first().map(|row| (row.pid == me, row.is_delegate));
    assert!(
        seen.iter().any(|row| row.is_delegate),
        "a marked delegate row must be observed (first sight: {first:?})"
    );
    let unmarked = seen.iter().filter(|row| !row.is_delegate).count();
    let unmarked_mcp_pid = seen
        .iter()
        .filter(|row| !row.is_delegate && row.pid == me)
        .count();
    assert_eq!(
        unmarked, 0,
        "no observation may read the delegate row unmarked \
         ({unmarked_mcp_pid} with the mcp's pid before the mark landed)"
    );
}

/// A target whose setup token the usage probe found refused is refused before
/// any spend, naming the token state and the re-mint, never the api-key fix:
/// the account holds no key.
#[test]
fn run_delegate_refuses_a_refused_setup_token_target_before_acquiring_a_runtime() {
    let home = HomeSandbox::new();
    let mut tok = crate::profile::Profile::new("tok".to_string(), None, None);
    crate::testutil::refuse_setup_token(&mut tok);
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["tok".into()],
        ..Default::default()
    })
    .expect("save state");

    let err = run_delegate(DelegateOpts {
        profile: "tok",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    })
    .expect_err("a refused setup-token target must be refused");
    assert_eq!(
        err,
        "setup token rejected: tok (run `clauth login tok --setup-token`)"
    );
    assert!(
        !home
            .home()
            .join(".clauth")
            .join("profiles")
            .join("tok")
            .join("runtime")
            .exists(),
        "the refusal must happen before any runtime is acquired"
    );
}

// ── refusal split at the finalize seam ──────────────────────────────────────

/// One transcript `tool_result` line: the user message carrying the child's
/// `PreToolUse` refusal for `tool_use_id`.
#[cfg(unix)]
fn split_transcript_line(tool_use_id: &str) -> String {
    serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "is_error": true,
                "content": "PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call.",
            }]
        }
    })
    .to_string()
}

#[cfg(unix)]
fn write_split_transcript(session_id: &str, projects: &std::path::Path, lines: &[String]) {
    std::fs::create_dir_all(projects).unwrap();
    let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(projects.join(format!("{session_id}.jsonl")), body).unwrap();
}

#[cfg(unix)]
fn split_denials() -> serde_json::Value {
    serde_json::json!([
        {"tool_name": "Edit", "tool_use_id": "call_hook_1", "tool_input": {}},
        {"tool_name": "Grep", "tool_use_id": "call_deny_1", "tool_input": {}},
    ])
}

/// The finalize seam classifies: a clean run's envelope is split by the time
/// `run_delegate` hands it back, so the receipt carries the split to the job
/// record and every later render.
#[cfg(unix)]
#[test]
fn a_clean_envelope_splits_hook_refusals_at_the_finalize_seam() {
    use std::os::unix::process::ExitStatusExt;

    let home = HomeSandbox::new();
    let sid = "seam-session";
    write_split_transcript(
        sid,
        &home.home().join(".claude/projects/-w-seam"),
        &[split_transcript_line("call_hook_1")],
    );
    let envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": split_denials(),
    });
    let capture = super::StreamCapture::from_raw(envelope.to_string().as_bytes());
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &capture,
        "work",
        sid,
        None,
    );
    let super::RunOutcome::Envelope { envelope, .. } = outcome else {
        panic!("a clean exit carrying an envelope classifies as one");
    };
    assert_eq!(
        render::envelope_prose(&envelope),
        "finished: ok; resume with session id `seam-session`; hook refusals: Edit; permission \
         denials: Grep"
    );
}

/// An isolated run's transcript is rescued into the global store before the run
/// finalizes, so its receipt gets the same split as a shared run's.
///
/// Residual: no test seam reaches `run_delegate`, so this drives the rescue and
/// the classification in the same order by hand. The order they run in inside
/// `run_delegate` is unpinned here; only the comment at the rescue call site
/// states it.
#[cfg(unix)]
#[test]
fn an_isolated_run_splits_its_receipt_after_the_rescue() {
    use std::os::unix::process::ExitStatusExt;

    let home = HomeSandbox::new();
    let sid = "isolated-session";
    // The isolated runtime tree at teardown: the run's transcript is still in
    // its own store, and a rescue is what moves it global.
    let iso_root = home.home().join(".clauth/runtime/isolated-test");
    write_split_transcript(
        sid,
        &iso_root.join("projects/-w-isolated"),
        &[split_transcript_line("call_hook_1")],
    );
    let claude_home = home.home().join(".claude");
    // No marker: the teardown's liveness gate sees no live sibling.
    let sessions = home.home().join(".clauth/sessions");
    let (moved, _) = crate::start::rescue_teardown(&iso_root, &sessions, &claude_home);
    assert_eq!(
        moved, 1,
        "the isolated run's transcript is rescued before it finalizes"
    );
    let envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": split_denials(),
    });
    let capture = super::StreamCapture::from_raw(envelope.to_string().as_bytes());
    let outcome = super::classify_run(
        std::process::ExitStatus::from_raw(0),
        b"",
        &capture,
        "work",
        sid,
        None,
    );
    let super::RunOutcome::Envelope { envelope, .. } = outcome else {
        panic!("a clean exit carrying an envelope classifies as one");
    };
    assert_eq!(
        render::envelope_prose(&envelope),
        "finished: ok; resume with session id `isolated-session`; hook refusals: Edit; \
         permission denials: Grep"
    );
}

// ── the delegate strip lists read the account a peer's switch made active ──

/// The capped target's refusal of a run naming no model: what its demand
/// reads once the env a peer's switch stamped live is stripped.
const REFUSES_NO_MODEL: &str = "credit cap spent: capped names no model to run, and its default \
    may bill usage credits; name another account or a model";

/// `work` active and linked beside the capped target, and `peer`, whose
/// `[env]` routes Claude Code to fable.
fn seed_work_and_a_fable_routing_peer() {
    let pair = |name: &str| crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(format!("rt-{name}")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut work = crate::profile::Profile::new("work".to_string(), None, None);
    work.credentials = Some(pair("work"));
    let mut peer = crate::profile::Profile::new("peer".to_string(), None, None);
    peer.credentials = Some(pair("peer"));
    peer.env
        .insert("ANTHROPIC_MODEL".to_string(), "fable".to_string());
    crate::profile::save_profile(&work).expect("save work");
    crate::profile::save_profile(&peer).expect("save peer");
    crate::testutil::register_names(&["work", "peer"]);
    crate::profile::update_app_state(|s, held| s.set_active(Some("work".into()), held))
        .expect("work active");
    crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link work");
}

/// Arm a peer's switch to `peer` right after the next delegate config load:
/// the delegate's copy names `work`, while the live settings carry `peer`'s
/// fable routing.
fn peer_switch_after_the_next_config_load(home: &HomeSandbox) {
    after_next_delegate_config_load(home, || {
        let mut peer = crate::profile::load_config().expect("peer read");
        assert!(
            crate::actions::switch_profile_locked(&mut peer, &ProfileName::from("peer"))
                .expect("peer switch"),
            "fixture: the peer switched"
        );
    });
}

/// The hook ran: disk names `peer` and the live settings carry its routing.
fn assert_the_peer_switched() {
    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("peer")),
        "fixture: the peer's switch landed"
    );
    assert!(
        crate::claude::claude_settings_env_keys()
            .expect("live settings")
            .contains(&"ANTHROPIC_MODEL".to_string()),
        "fixture: the peer's switch stamped its routing live"
    );
}

/// `delegate` through the tool handler at depth 0, `cwd` pointing at nothing
/// so an admitted run stops at the cwd gate before any spawn.
fn delegate_through_the_handler(
    home: &HomeSandbox,
    profiles: &[&str],
    background: bool,
) -> CallToolResult {
    let saved = std::env::var(MCP_DEPTH_ENV).ok();
    // SAFETY: test-only, serialized by the caller's `HomeSandbox` lock, and
    // the prior value is restored below.
    unsafe { std::env::set_var(MCP_DEPTH_ENV, "0") };
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let result = rt.block_on(
        server.delegate_with(
            DelegateArgs {
                profiles: Some(profiles.iter().map(|p| (*p).to_string()).collect()),
                prompt: Some("hello".to_string()),
                model: None,
                cwd: Some(
                    home.home()
                        .join("does-not-exist")
                        .to_string_lossy()
                        .into_owned(),
                ),
                env: None,
                args: None,
                session_id: None,
                subagent_type: None,
                allowed_tools: None,
                permission_mode: None,
                result: None,
                isolated: None,
                background: Some(background),
            },
            ProgressSink::none(),
        ),
    );
    // SAFETY: same as above — restore the prior value.
    unsafe {
        match &saved {
            Some(v) => std::env::set_var(MCP_DEPTH_ENV, v),
            None => std::env::remove_var(MCP_DEPTH_ENV),
        }
    }
    result.expect("delegate returns a tool result, never a transport error")
}

/// The refusal the handler returns for `reason`.
fn handler_refusal_text(reason: &str) -> String {
    render::delegate_refusal_prose(&serde_json::json!({ "is_error": true, "result": reason }))
}

fn result_text(result: &CallToolResult) -> String {
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("payload text")
}

/// A peer's switch between `run_delegate`'s config read and its strip list:
/// the strip list reads the account disk names active, so the fable routing
/// its switch stamped live never becomes the capped target's demand.
#[test]
fn a_delegate_strips_the_routing_a_peer_switch_stamped_after_its_config_read() {
    let home = HomeSandbox::new();
    let cwd = seed_credit_spend_target(&home, None, true, true);
    seed_work_and_a_fable_routing_peer();
    peer_switch_after_the_next_config_load(&home);
    let err = delegate_to_capped(None, &cwd).expect_err("the capped target refuses");
    assert_the_peer_switched();
    assert_eq!(err, REFUSES_NO_MODEL);
}

/// `work` credit-capped with no default model like `capped`, so a fan-out
/// member the pre-flight admits still refuses before any spawn.
fn cap_the_work_member() {
    let work = ProfileName::from("work");
    crate::profile::update_profile_config(&work, |p| {
        p.check_credit_cap = true;
        p.models.default = None;
        Ok(())
    })
    .expect("cap work")
    .expect("work on the roster");
    let usage = crate::usage::UsageInfo {
        spend: Some(crate::usage::SpendInfo {
            enabled: true,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    assert!(usage.credit_capped(), "fixture control: work reads capped");
    crate::profile_cache::write_profile_cache(
        &work,
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );
}

/// The fan-out pre-flight's twin: one strip list for every member, read off
/// the account disk names active after the handler's config read.
#[test]
fn a_fanout_preflight_strips_the_routing_a_peer_switch_stamped_after_its_config_read() {
    let home = HomeSandbox::new();
    let _cwd = seed_credit_spend_target(&home, None, true, true);
    seed_work_and_a_fable_routing_peer();
    cap_the_work_member();
    peer_switch_after_the_next_config_load(&home);
    let result = delegate_through_the_handler(&home, &["capped", "work"], false);
    assert_the_peer_switched();
    assert_eq!(result.is_error, Some(true));
    assert_eq!(result_text(&result), handler_refusal_text(REFUSES_NO_MODEL));
}

/// The single background target's pre-flight twin.
#[test]
fn a_background_preflight_strips_the_routing_a_peer_switch_stamped_after_its_config_read() {
    let home = HomeSandbox::new();
    let _cwd = seed_credit_spend_target(&home, None, true, true);
    seed_work_and_a_fable_routing_peer();
    peer_switch_after_the_next_config_load(&home);
    let result = delegate_through_the_handler(&home, &["capped"], true);
    assert_the_peer_switched();
    assert_eq!(result.is_error, Some(true));
    assert_eq!(result_text(&result), handler_refusal_text(REFUSES_NO_MODEL));
}

/// The proxy account `px` (proxy `stub`) for the two tests below, created the
/// way `clauth login px --proxy stub` creates it.
#[cfg(unix)]
fn create_px_proxy_account() {
    let mut config = crate::profile::load_config().expect("config");
    crate::actions::create_proxy_profile(
        &mut config,
        "px".to_string(),
        crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-1".to_string(),
        },
        "http://127.0.0.1:9141".to_string(),
        "clp_px-key".to_string(),
        Some("opus".to_string()),
    )
    .expect("create the proxy account");
}

/// A delegate run on proxy account `px` that dies on a 401 invalid key,
/// through the real spawn path (`run_delegate` + `FakeClaude`'s scripted
/// failure), names the login through its proxy.
#[cfg(unix)]
#[test]
fn a_delegates_401_on_a_proxy_account_names_the_login_through_its_proxy() {
    use crate::testutil::FakeClaude;

    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    create_px_proxy_account();
    let mut fake = FakeClaude::new(&home);
    fake.set_scripted_failure("401 Authentication Fails, Your api_key is invalid", "1");
    let result = run_delegate(DelegateOpts {
        profile: "px",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    let reason = match &result {
        Ok(envelope) => envelope["result"]
            .as_str()
            .unwrap_or("<no result>")
            .to_owned(),
        Err(e) => format!("<refused> {e}"),
    };
    assert_eq!(
        reason,
        "claude exited with 1: 401 Authentication Fails, Your api_key is invalid. the \
         provider refused this run (401) naming the api key invalid; clauth dropped this \
         account's cached balance — `profiles` shows no figure for 'px' until the key is \
         re-captured (`clauth login px --proxy stub`). pick the run back up with \
         `session_id: \"<session_id>\"`"
    );
}

/// The next delegate to proxy account `px` after a 401 proved its key dead
/// is refused before the spawn, naming the login through its proxy.
#[cfg(unix)]
#[test]
fn the_preflight_refusal_on_a_dead_keyed_proxy_account_names_the_login_through_its_proxy() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    create_px_proxy_account();
    let name = crate::profile::ProfileName::from("px");
    let profile = crate::profile::load_profile(&name).expect("load");
    assert!(
        profile.proxy.is_some(),
        "fixture control: the runtime proxy claim"
    );
    crate::profile_cache::write_dead_key(
        &name,
        crate::usage::profile_key_fingerprint(&profile).expect("a keyed profile"),
    );
    // An admitted run (a regression) spawns this stub, never the box's `claude`.
    let _fake = crate::testutil::FakeClaude::new(&home);
    let result = run_delegate(DelegateOpts {
        profile: "px",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    assert_eq!(
        result.map(|_| "<admitted>".to_string()),
        Err("api key rejected: px (run `clauth login px --proxy stub`)".to_string())
    );
}

/// A delegate to a keyless proxy account the pre-flight's keyless arm reads
/// (a recognised provider's endpoint) is refused before the spawn, naming the
/// login through its proxy.
#[cfg(unix)]
#[test]
fn the_preflight_refusal_on_a_keyless_proxy_account_names_the_login_through_its_proxy() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let mut config = crate::profile::load_config().expect("config");
    crate::actions::create_proxy_profile(
        &mut config,
        "pk".to_string(),
        crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-2".to_string(),
        },
        "https://api.deepseek.com/anthropic".to_string(),
        String::new(),
        Some("opus".to_string()),
    )
    .expect("create the proxy account");
    let profile =
        crate::profile::load_profile(&crate::profile::ProfileName::from("pk")).expect("load");
    assert_eq!(
        (
            profile.proxy.is_some(),
            profile.is_third_party(),
            crate::claude::has_inference_auth(&profile),
        ),
        (true, true, false),
        "fixture control: (the runtime proxy claim, a recognised provider, an auth source)"
    );
    // An admitted run (a regression) spawns this stub, never the box's `claude`.
    let _fake = crate::testutil::FakeClaude::new(&home);
    let result = run_delegate(DelegateOpts {
        profile: "pk",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    assert_eq!(
        result.map(|_| "<admitted>".to_string()),
        Err("profile has no api key: pk (run `clauth login pk --proxy stub`)".to_string())
    );
}

/// A delegate to a keyless proxy account on its proxy's loopback bind (the
/// shape `clauth login <name> --proxy <service>` creates, its key cleared
/// since) is refused before the spawn, naming the login through its proxy:
/// it cannot pay, so it never spawns a run that dies on auth.
#[cfg(unix)]
#[test]
fn a_delegate_to_a_keyless_proxy_account_on_its_bind_is_refused_before_the_spawn() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let mut config = crate::profile::load_config().expect("config");
    crate::actions::create_proxy_profile(
        &mut config,
        "pb".to_string(),
        crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-3".to_string(),
        },
        "http://127.0.0.1:9141".to_string(),
        String::new(),
        Some("opus".to_string()),
    )
    .expect("create the proxy account");
    let profile =
        crate::profile::load_profile(&crate::profile::ProfileName::from("pb")).expect("load");
    assert_eq!(
        (
            profile.proxy.is_some(),
            crate::claude::has_inference_auth(&profile),
        ),
        (true, false),
        "fixture control: (the runtime proxy claim, an auth source)"
    );
    // An admitted run (the defect) spawns this stub, never the box's `claude`.
    let _fake = crate::testutil::FakeClaude::new(&home);
    let result = run_delegate(DelegateOpts {
        profile: "pb",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    assert_eq!(
        result.map(|_| "<admitted>".to_string()),
        Err("profile has no api key: pb (run `clauth login pb --proxy stub`)".to_string())
    );
}

/// A keyless proxy account holding a stored OAuth pair loads as that OAuth
/// login (the load boundary drops its bind), so a delegate to it runs on the
/// login and is never refused for the key it does not need.
#[cfg(unix)]
#[test]
fn a_delegate_to_a_keyless_proxy_account_the_load_reads_as_oauth_is_not_refused_for_a_key() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("~/.claude");
    let mut config = crate::profile::load_config().expect("config");
    crate::actions::create_proxy_profile(
        &mut config,
        "po".to_string(),
        crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").expect("service"),
            account: "acct-4".to_string(),
        },
        "http://127.0.0.1:9141".to_string(),
        String::new(),
        Some("opus".to_string()),
    )
    .expect("create the proxy account");
    let name = crate::profile::ProfileName::from("po");
    let mut stored = crate::profile::load_profile(&name).expect("load");
    stored.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-po".to_string(),
            refresh_token: Some("rt-po".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&stored).expect("save the pair");
    let profile = crate::profile::load_profile(&name).expect("reload");
    assert_eq!(
        (
            profile.proxy.is_some(),
            profile.base_url.clone(),
            crate::claude::has_inference_auth(&profile),
            profile.refresh_token().is_some(),
        ),
        (true, None, false, true),
        "fixture control: (the runtime proxy claim, the bind, an auth source, a stored pair)"
    );
    // An admitted run spawns this stub, never the box's `claude`.
    let _fake = crate::testutil::FakeClaude::new(&home);
    let result = run_delegate(DelegateOpts {
        profile: "po",
        prompt: "hello",
        model: Some("opus"),
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Shared,
        depth: 0,
        handoff: None,
    });
    assert_eq!(
        result.map(|_| "<admitted>".to_string()),
        Ok("<admitted>".to_string())
    );
}

// ── exit stop ───────────────────────────────────────────────────────────────

/// A pid no live server holds a marker for, so a record it owns reads as
/// owned by a server that died: the shape `/exit` leaves when Claude Code
/// kills `clauth mcp` before it stopped its delegates.
const DEAD_SERVER_PID: u32 = 999_999_937;

/// Register a bare profile in the sandbox so the real spawn path can run
/// against the FakeClaude shim: `run_delegate`'s pre-flight passes a plain
/// non-third-party profile, and nothing reaches a network.
#[cfg(unix)]
fn register_delegate_profile(name: &str) {
    // `ProfileRuntime::acquire` requires the mirror root to exist, the same
    // fixture the runtime tests build.
    std::fs::create_dir_all(crate::profile::claude_dir().expect("claude dir"))
        .expect("mkdir ~/.claude");
    let profile = crate::profile::Profile::new(name.to_string(), None, None);
    crate::profile::save_profile(&profile).expect("save profile");
    let mut state = crate::profile::load_config().expect("load config").state;
    if !state.profiles.iter().any(|n| n == &profile.name) {
        state.profiles.push(profile.name.as_str().into());
    }
    crate::profile::save_app_state(&state).expect("save app state");
}

/// Launch one background delegate through the real spawn path, against a
/// runtime the caller keeps alive for the whole test (a dropped current-thread
/// runtime waits on the detached task, which runs until the test stops it).
#[cfg(unix)]
fn launch_held_delegate(
    rt: &tokio::runtime::Runtime,
    profile: &str,
    isolation: Isolation,
    extra_args: Vec<String>,
    origin: super::DelegateOrigin,
) -> String {
    launch_held_delegate_with(
        rt,
        profile,
        isolation,
        extra_args,
        origin,
        HashMap::new(),
        None,
    )
}

/// [`launch_held_delegate`] with a caller `env` and a delegate `cwd`.
#[cfg(unix)]
fn launch_held_delegate_with(
    rt: &tokio::runtime::Runtime,
    profile: &str,
    isolation: Isolation,
    extra_args: Vec<String>,
    origin: super::DelegateOrigin,
    env: HashMap<String, String>,
    cwd: Option<String>,
) -> String {
    let reserved = reserve_background_job(profile, None, None, isolation, origin)
        .expect("reserve background job");
    let job_id = reserved.spec.job_id.clone();
    rt.block_on(async {
        launch_background_delegate(
            profile.to_string(),
            BackgroundOpts {
                prompt: std::sync::Arc::from("hello"),
                model: None,
                cwd,
                env,
                extra_args,
                resume: None,
                subagent_type: None,
                allowed_tools: None,
                permission_mode: None,
                result_file: false,
                isolation,
                depth: 0,
            },
            reserved,
            None,
        );
    });
    job_id
}

/// Wait until the shim recorded its own pid and its grandchild's pid, one
/// line each; fails naming the file's contents on the bound.
#[cfg(unix)]
fn wait_for_hold(path: &std::path::Path) -> (u32, u32) {
    for _ in 0..100 {
        let lines = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.parse::<u32>().ok())
            .collect::<Vec<_>>();
        if lines.len() >= 2 {
            return (lines[0], lines[1]);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "the shim never recorded its pids: {}; store: {:?}",
        std::fs::read_to_string(path).unwrap_or_default(),
        jobs::list(now_ms())
    );
}

/// Poll the running record until the spawn's facts (the pinned session id and
/// the child pid) are stamped, failing by name past the bound — the stamp is a
/// second write after the spawn, so a single immediate read races it.
#[cfg(unix)]
fn wait_for_stamped_record(job_id: &str) -> jobs::JobRecord {
    for _ in 0..50 {
        if let Some(record) = jobs::read(job_id)
            && record.session_id.is_some()
            && record.child_pid != 0
        {
            return record;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "the spawn never stamped the running record: {:?}",
        jobs::read(job_id)
    );
}

/// Poll until the stop's `done` record lands, failing by name past 10 s: the
/// record is the stop's own finalize, so this waits on the record rather than
/// on the drain's bound, and the bound covers a supervision-loop tick starved
/// by box load (measured once at 1.4 s while five concurrent builds ran).
#[cfg(unix)]
fn wait_for_stopped_record(job_id: &str) -> jobs::JobRecord {
    let bound = Duration::from_secs(10);
    let started = std::time::Instant::now();
    loop {
        if let Some(record) = jobs::read(job_id)
            && record.state == jobs::JobState::Done
        {
            return record;
        }
        assert!(
            started.elapsed() < bound,
            "the stopped record never landed inside {}ms; store: {:?}",
            bound.as_millis(),
            jobs::list(now_ms())
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The provenance of the record an exit stop landed: the in-process finalize
/// writes the run's own envelope (`jobs::write_done`), while the sweep's
/// backstop tombstone writes `envelope: None` with `crashed: true`
/// (`jobs::sweep`). So the envelope is what separates a stop this process
/// finalized from a later server's conversion, and asserting it keeps a green
/// stop tied to the finalize even where the drain itself cannot be asserted.
#[cfg(unix)]
fn assert_finalized_not_swept(record: &jobs::JobRecord) {
    assert!(
        record.envelope.is_some() && !record.crashed,
        "the record is the in-process finalize's own write, never the sweep backstop's tombstone: {record:?}"
    );
}

/// Whether `pid` still names a live process; a zombie reads dead here, the
/// same answer the sweep's own start-token predicate gives.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    crate::daemon::gateway::process_start_time(pid).is_some()
}

/// Poll until `pid` is gone, failing by name past the bound.
#[cfg(unix)]
fn assert_process_gone(pid: u32) {
    let mut gone = false;
    for _ in 0..100 {
        if !process_alive(pid) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(gone, "the child process {pid} is still alive");
}

/// A copy of `sleep` under the sandbox, the binary the escaped-process
/// fixtures run: the real Bash tool refuses a bare `sleep`, and a copy the
/// test owns names the escaped process exactly. Linux-only: on macOS a
/// copied `/bin/sleep` keeps its Apple platform signature and the sweep
/// cannot read its environment, so the macOS fixtures re-enter the test
/// binary instead (`crate::testutil::spawn_tagged_park`).
#[cfg(target_os = "linux")]
fn copied_sleep(home: &std::path::Path) -> std::path::PathBuf {
    let sleep = home.join("sleep");
    if !sleep.exists() {
        std::fs::copy("/bin/sleep", &sleep).expect("copy /bin/sleep");
    }
    sleep
}

/// Spawn the copied sleep tagged with a `CLAUTH_DELEGATE_JOB_ID` the caller
/// picks, a sibling the sweep's exact match must leave alone; the test kills
/// it itself. Linux-only, like its one binary ([`copied_sleep`]).
#[cfg(target_os = "linux")]
fn spawn_tagged_sleep(bin: &std::path::Path, tag: &str) -> std::process::Child {
    std::process::Command::new(bin)
        .arg("600")
        .env("CLAUTH_DELEGATE_JOB_ID", tag)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn tagged sleep")
}

/// Wait until the shim recorded a spawned process's pid (one line), failing by
/// name past the bound.
#[cfg(target_os = "linux")]
pub(super) fn wait_for_recorded_pid(path: &std::path::Path) -> u32 {
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(pid) = text.lines().next().and_then(|l| l.parse::<u32>().ok())
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "the shim never recorded its escaped process: {}",
        std::fs::read_to_string(path).unwrap_or_default()
    );
}

/// The exit stop's two bounds rest on measurements and must nest: the group
/// grace has to end before the drain's own bound, and the drain has to fit
/// inside the host's ~500 ms SIGKILL window after its SIGINT.
#[cfg(unix)]
#[test]
fn the_exit_stop_bounds_nest_inside_the_host_kill_window() {
    assert!(
        jobs::GROUP_STOP_GRACE < super::EXIT_STOP_WAIT,
        "the group grace ends inside the drain's wait: {:?} < {:?}",
        jobs::GROUP_STOP_GRACE,
        super::EXIT_STOP_WAIT
    );
    assert!(
        super::EXIT_STOP_WAIT <= Duration::from_millis(450),
        "the drain fits inside the host's ~500 ms SIGKILL window: {:?}",
        super::EXIT_STOP_WAIT
    );
    assert!(
        jobs::GROUP_STOP_GRACE >= Duration::from_millis(185),
        "the group grace covers the measured worst SIGTERM-to-exit of a real `claude -p` (184.8 ms, measured 2026-11-07): {:?}",
        jobs::GROUP_STOP_GRACE
    );
    assert!(
        jobs::GROUP_STOP_GRACE + Duration::from_millis(100) <= super::EXIT_STOP_WAIT,
        "the stop's own worst case — the grace plus the loop's 50 ms notice, a 30 ms process walk and a 20 ms poll overshoot — ends inside the drain: {:?} + 100 ms",
        jobs::GROUP_STOP_GRACE
    );
    // The values themselves, not only their nesting: an edit that keeps every
    // inequality can still move either one.
    assert_eq!(
        (jobs::GROUP_STOP_GRACE, super::EXIT_STOP_WAIT),
        (Duration::from_millis(300), Duration::from_millis(450)),
        "the grace is 1.6x the measured 184.8 ms worst SIGTERM-to-exit of a real `claude -p` (measured 2026-11-07), and the drain sits 50 ms under the host's ~500 ms SIGKILL"
    );
}

/// The in-process stop: driving the exit handler's entry point SIGTERMs the
/// delegate's whole process group — the child records the TERM, its
/// grandchild dies with it — and lands a `stopped` record carrying the pinned
/// handle. The stop returns inside its own bound plus scheduling slack; the
/// record's envelope pins it to this process's finalize, never the sweep's.
#[cfg(unix)]
#[test]
fn the_exit_stop_signals_the_delegates_group_and_lands_a_stopped_record() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("stop-probe-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("stop-hold.log");
    fake.set_signal_hold(&hold);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    // The running record carries the pinned handle from the spawn on; polled,
    // never assumed, since the stamp is a second write after the spawn.
    let before = wait_for_stamped_record(&job_id);
    let pinned = before
        .session_id
        .clone()
        .expect("the spawn pinned a session id");

    // The stop is bounded by construction: its loop ends at `EXIT_STOP_WAIT`
    // whether or not the registry emptied. A loaded box can starve a run's
    // finalize past that bound, which the record wait below covers; 2 s is
    // scheduling slack on the loop's last iteration, not a widened contract.
    let started = std::time::Instant::now();
    let _drained = stop_all_at_exit();
    assert!(
        started.elapsed() <= super::EXIT_STOP_WAIT + Duration::from_secs(2),
        "the stop returned after {:?}, past its own bound plus 2 s of scheduling slack",
        started.elapsed()
    );
    let after = wait_for_stopped_record(&job_id);
    assert_eq!(after.state, jobs::JobState::Done);
    assert!(
        after.stopped,
        "the record reads stopped, never done-with-cancelled"
    );
    assert_eq!(
        after.session_id.as_deref(),
        Some(pinned.as_str()),
        "the resume handle is the pinned one"
    );
    assert_eq!(
        after
            .envelope
            .as_ref()
            .and_then(|e| e.get("stopped").and_then(|v| v.as_str())),
        Some("host_exit"),
        "the envelope marks the stop"
    );

    // The child recorded the group SIGTERM (a SIGKILL cannot be trapped), and
    // the grandchild died with the group signal.
    let log = std::fs::read_to_string(&hold).unwrap_or_default();
    assert!(
        log.lines().any(|l| l == "TERM"),
        "the child got the group SIGTERM: {log}"
    );
    assert_process_gone(grandchild_pid);
}

/// The exit stop's escaped-process sweep: a delegate whose shim backgrounds a
/// process into its own session — a Bash call's `&` child shape, outside the
/// delegate's process group — leaves nothing of it after `stop_all_at_exit`.
/// A process carrying ANOTHER job id's tag, and one whose tag has this run's
/// id as a prefix, survive untouched.
#[cfg(target_os = "linux")]
#[test]
fn the_exit_stop_sweeps_a_process_the_run_escaped_outside_its_group() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("escape-exit-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("escape-exit-hold.log");
    fake.set_signal_hold(&hold);
    let escaped_record = _home.home().join("escape-exit-escaped.log");
    let sleep = copied_sleep(_home.home());
    fake.set_escaped_hold(&sleep, &escaped_record);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, _grandchild_pid) = wait_for_hold(&hold);
    let escaped_pid = wait_for_recorded_pid(&escaped_record);

    let mut sibling_other = spawn_tagged_sleep(&sleep, "d-other-escape-exit");
    let mut sibling_prefix = spawn_tagged_sleep(&sleep, &format!("{job_id}0"));

    // The drain is NOT asserted here: the loop's own stop spends the grace on
    // the surviving tagged set before the finalize, which can outrun the
    // stop's wait under a full-suite load — the sweep this test
    // pins still lands, and the record it lands is the finalize's own write.
    stop_all_at_exit();
    let after = wait_for_stopped_record(&job_id);
    assert_finalized_not_swept(&after);

    // The verdicts, then the cleanup, then the asserts: a red must not leak
    // this test's 600 s sleeps.
    let escaped_gone = !process_alive(escaped_pid);
    jobs::signal_group(escaped_pid, libc::SIGKILL);
    let other_alive = process_alive(sibling_other.id());
    let _ = sibling_other.kill();
    let _ = sibling_other.wait();
    let prefix_alive = process_alive(sibling_prefix.id());
    let _ = sibling_prefix.kill();
    let _ = sibling_prefix.wait();
    assert!(escaped_gone, "the escaped process is stopped with the run");
    assert!(
        other_alive,
        "a process carrying another job id's tag is left alone"
    );
    assert!(
        prefix_alive,
        "a process whose tag has the job id as a prefix is left alone"
    );
}

/// A process outside both stops — its own session, a scrubbed environment —
/// that holds the run's stdout open spends the whole post-exit pipe wait. The
/// exit drain waits for the stopped record that wait delays, and a record that
/// lands after `EXIT_STOP_WAIT` is what the host's SIGKILL loses to the next
/// server's sweep, so the host-exit path's wait has to fit the drain. The shim
/// exits 200 ms after its TERM, the measured worst SIGTERM-to-exit of a real
/// `claude -p` (184.8 ms, measured 2026-11-07).
#[cfg(target_os = "linux")]
#[test]
fn the_host_exit_stop_lands_its_record_inside_the_drain_when_a_pipe_holder_survives() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("exit-drain-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("exit-drain-hold.log");
    fake.set_signal_hold(&hold);
    fake.set_term_delay("0.2");
    let unseen_record = _home.home().join("exit-drain-unseen.pid");
    let sleep = copied_sleep(_home.home());
    fake.set_unseen_hold(&sleep, &unseen_record);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    // Armed before the waits below: a red in either must not leak the holder.
    let _holder = crate::testutil::KillOnDrop::for_record(&unseen_record);
    wait_for_hold(&hold);
    let _unseen_pid = wait_for_recorded_pid(&unseen_record);

    // The drain's fit is bound through the mechanism, not the drain's own
    // bool: the host-exit path must take the short pipe-EOF grace — the term
    // that keeps the stopped record's write inside the drain — and the
    // counter pins the SELECTION. The selection precedes the record's write
    // on the same thread, so the delta is read exactly once the record lands
    // and not a tick earlier: a starved supervision-loop thread would leave
    // an earlier read at 0.
    let took_before = super::HOST_EXIT_EOF_GRACE_TAKEN.load(std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    stop_all_at_exit();
    assert!(
        started.elapsed() <= super::EXIT_STOP_WAIT + Duration::from_secs(2),
        "the stop returned after {:?}, past its own bound plus 2 s of scheduling slack",
        started.elapsed()
    );
    let after = wait_for_stopped_record(&job_id);
    assert_eq!(
        super::HOST_EXIT_EOF_GRACE_TAKEN.load(std::sync::atomic::Ordering::Relaxed),
        took_before + 1,
        "the host-exit path took the short pipe-EOF grace; the full grace would push the stopped record's write past the drain"
    );
    assert_eq!(after.state, jobs::JobState::Done);
    assert!(after.stopped, "the record reads stopped");
    assert_eq!(
        after
            .envelope
            .as_ref()
            .and_then(|e| e.get("stopped").and_then(|v| v.as_str())),
        Some("host_exit"),
        "the envelope marks the host exit"
    );
}

/// A stop's tag walk failure must not change what the run reads: the record
/// still lands stopped with its host-exit envelope, and the tag's name parks
/// in the pending marker beside it, so the next startup sweep stops the
/// escaped processes the failed walk missed.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_whose_tag_walk_fails_lands_the_record_and_parks_the_tag() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("stop-walk-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("stop-walk-hold.log");
    fake.set_signal_hold(&hold);
    let escaped_record = _home.home().join("stop-walk-escaped.pid");
    let sleep = copied_sleep(_home.home());
    fake.set_escaped_hold(&sleep, &escaped_record);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let escaped_guard = crate::testutil::KillOnDrop::for_record(&escaped_record);
    let (_shim_pid, _grandchild_pid) = wait_for_hold(&hold);
    let escaped_pid = wait_for_recorded_pid(&escaped_record);

    let started = std::time::Instant::now();
    let after = {
        // The seam stays armed until the record lands: the loop's own walk
        // runs on its own thread, and a tick starved past the drain's wait
        // would otherwise complete it with the enumeration working again.
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        stop_all_at_exit();
        assert!(
            started.elapsed() <= super::EXIT_STOP_WAIT + Duration::from_secs(2),
            "the stop returned after {:?}, past its own bound plus 2 s of scheduling slack",
            started.elapsed()
        );
        wait_for_stopped_record(&job_id)
    };
    assert_eq!(after.state, jobs::JobState::Done);
    assert!(
        after.stopped,
        "the record reads stopped as if the walk had completed"
    );
    assert_eq!(
        after
            .envelope
            .as_ref()
            .and_then(|e| e.get("stopped").and_then(|v| v.as_str())),
        Some("host_exit"),
        "the envelope marks the host exit"
    );
    assert!(
        process_alive(escaped_pid),
        "the failed walk signalled nothing: the escaped process still runs"
    );
    let marker = jobs::jobs_dir().unwrap().join(format!("{job_id}.pending"));
    assert!(
        marker.exists(),
        "the failed walk parks the tag's name in the pending marker"
    );

    // The retry the marker exists for: once the enumeration works, the next
    // startup sweep stops the escaped process and removes the marker.
    jobs::gc(now_ms());
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped_pid);
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped_pid);
    }
    assert!(escaped_gone, "the startup sweep stops the escaped process");
    // The sweep killed the holder and the kernel reaped it; signaling that pid
    // now could hit an unrelated process that reused it.
    std::mem::forget(escaped_guard);
    assert!(!marker.exists(), "a completed walk removes the marker");
}

/// The pinned session id rides the running record from the spawn on, so a
/// kill at any instant leaves the handle — a pinned `--output-format` run
/// included, whose beats never fire at all.
#[cfg(unix)]
#[test]
fn a_running_record_carries_the_pinned_session_id_from_the_spawn() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("pin-probe-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("pin-hold.log");
    fake.set_signal_hold(&hold);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        vec!["--output-format".to_string(), "json".to_string()],
        super::DelegateOrigin::default(),
    );
    wait_for_hold(&hold);

    let mut running = None;
    for _ in 0..50 {
        if let Some(record) = jobs::read(&job_id)
            && record.session_id.is_some()
            && record.child_pid != 0
        {
            running = Some(record);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let running = running.expect("the running record carries the spawn facts");
    assert_eq!(running.last_output_at, 0, "the pinned format never beats");

    assert!(cancel_job(&job_id), "the id is held");
    let mut done = None;
    for _ in 0..50 {
        if let Some(record) = jobs::read(&job_id)
            && record.state == jobs::JobState::Done
        {
            done = Some(record);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let done = done.expect("the cancel finalizes the record");
    assert!(!done.stopped, "a cancel keeps the cancelled shape");
    assert_eq!(
        done.session_id, running.session_id,
        "the done record's handle is the pinned id the running record already carried"
    );
}

/// Every delegate spawn exports `CLAUTH_DELEGATE_JOB_ID` as the run's own job
/// id, and a caller-set value for the key is replaced by clauth's own: the
/// escaped-process sweep keys on that exact tag, so a caller value that
/// survived would point the stop at another run's processes.
#[cfg(unix)]
#[test]
fn a_delegate_spawn_exports_its_job_id_in_the_childs_env_and_overrides_a_callers_value() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("env-tag-{}", std::process::id());
    register_delegate_profile(&profile);
    let dump = _home.home().join("env-dump.txt");
    fake.set_env_dump(&dump);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate_with(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
        HashMap::from([(
            "CLAUTH_DELEGATE_JOB_ID".to_string(),
            "caller-set".to_string(),
        )]),
        None,
    );

    // The dump lands early in the shim's life; poll for it, then read it once.
    let mut env_dump = String::new();
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&dump)
            && text.contains("CLAUTH_DELEGATE_JOB_ID=")
        {
            env_dump = text;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The run finishes on its own (the shim exits at once); join it before the
    // sandbox drops.
    for _ in 0..50 {
        if jobs::read(&job_id).is_some_and(|r| r.state == jobs::JobState::Done) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        env_dump
            .lines()
            .any(|l| l == format!("CLAUTH_DELEGATE_JOB_ID={job_id}")),
        "the child's env carries the run's own job id: {env_dump}"
    );
    assert!(
        !env_dump
            .lines()
            .any(|l| l == "CLAUTH_DELEGATE_JOB_ID=caller-set"),
        "a caller-set value is replaced by clauth's own: {env_dump}"
    );
}

/// A BLOCKING delegate's spawn carries the same `CLAUTH_DELEGATE_JOB_ID` tag a
/// background one does: the exit stop and the cancel sweep find a run's
/// escaped processes by that tag, so a shape that dropped it would leave them
/// all running.
#[cfg(unix)]
#[test]
fn a_blocking_delegate_spawn_exports_its_job_id() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("env-tag-block-{}", std::process::id());
    register_delegate_profile(&profile);
    let dump = _home.home().join("env-dump-block.txt");
    fake.set_env_dump(&dump);
    let hold = _home.home().join("env-tag-block-hold.log");
    fake.set_signal_hold(&hold);
    let BlockingRun { caller, job_id, .. } = launch_blocking_run(&profile, None);
    let (_shim_pid, _grandchild_pid) = wait_for_hold(&hold);
    // The shim writes its env dump before it parks on the hold file, so a
    // recorded park proves the dump has landed.
    let env_dump = std::fs::read_to_string(&dump).unwrap_or_default();
    let tagged = env_dump
        .lines()
        .any(|l| l == format!("CLAUTH_DELEGATE_JOB_ID={job_id}"));
    // The verdict, then the cleanup, then the asserts: a red must not leak the
    // held shim, which parks until it is stopped.
    let held = cancel_job(&job_id);
    let joined = caller.join().is_ok();
    assert!(held, "the id is held");
    assert!(joined, "the caller's join resolves");
    assert!(
        tagged,
        "the blocking child's env carries the run's own job id: {env_dump}"
    );
}

/// `monitor({cancel: true})` stops the delegate's whole group: a delegate
/// that backgrounded a long sleep leaves nothing of it behind.
#[cfg(unix)]
#[test]
fn a_cancel_stops_the_delegates_whole_group() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("cancel-group-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("cancel-hold.log");
    fake.set_signal_hold(&hold);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    assert!(cancel_job(&job_id), "the id is held");

    let mut done = None;
    for _ in 0..50 {
        if let Some(record) = jobs::read(&job_id)
            && record.state == jobs::JobState::Done
        {
            done = Some(record);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let done = done.expect("the cancel finalizes the record");
    assert!(!done.stopped, "a cancel keeps the cancelled shape");
    assert_eq!(
        done.envelope.as_ref().and_then(|e| e.get("cancelled")),
        Some(&serde_json::json!(true))
    );

    let log = std::fs::read_to_string(&hold).unwrap_or_default();
    assert!(
        log.lines().any(|l| l == "TERM"),
        "the group got the SIGTERM, not a bare kill: {log}"
    );
    assert_process_gone(grandchild_pid);
}

/// A cancel sweeps the run's escaped processes the same way the exit stop
/// does: after `cancel_job`, a process the run backgrounded into its own
/// session is gone, and a process carrying another job id's tag — or one
/// whose tag has this run's id as a prefix — is left alone.
#[cfg(target_os = "linux")]
#[test]
fn a_cancel_also_sweeps_a_process_the_run_escaped_outside_its_group() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("escape-cancel-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("escape-cancel-hold.log");
    fake.set_signal_hold(&hold);
    let escaped_record = _home.home().join("escape-cancel-escaped.log");
    let sleep = copied_sleep(_home.home());
    fake.set_escaped_hold(&sleep, &escaped_record);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, _grandchild_pid) = wait_for_hold(&hold);
    let escaped_pid = wait_for_recorded_pid(&escaped_record);

    let mut sibling_other = spawn_tagged_sleep(&sleep, "d-other-escape-cancel");
    let mut sibling_prefix = spawn_tagged_sleep(&sleep, &format!("{job_id}0"));

    assert!(cancel_job(&job_id), "the id is held");
    let mut done = None;
    for _ in 0..50 {
        if let Some(record) = jobs::read(&job_id)
            && record.state == jobs::JobState::Done
        {
            done = Some(record);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done.expect("the cancel finalizes the record");

    // The verdicts, then the cleanup, then the asserts: a red must not leak
    // this test's 600 s sleeps.
    let escaped_gone = !process_alive(escaped_pid);
    jobs::signal_group(escaped_pid, libc::SIGKILL);
    let other_alive = process_alive(sibling_other.id());
    let _ = sibling_other.kill();
    let _ = sibling_other.wait();
    let prefix_alive = process_alive(sibling_prefix.id());
    let _ = sibling_prefix.kill();
    let _ = sibling_prefix.wait();
    assert!(escaped_gone, "the escaped process is stopped with the run");
    assert!(
        other_alive,
        "a process carrying another job id's tag is left alone"
    );
    assert!(
        prefix_alive,
        "a process whose tag has the job id as a prefix is left alone"
    );
}

/// A cancel whose tag walk fails lands the cancelled record as before, and
/// the tag's name parks in the pending marker: the cancel arm stamps the walk
/// failure the same way the host-exit arm does, so the marker outlives the
/// record's collect or Done TTL.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_cancel_whose_tag_walk_fails_lands_the_record_and_parks_the_tag() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("cancel-walk-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("cancel-walk-hold.log");
    fake.set_signal_hold(&hold);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, _grandchild_pid) = wait_for_hold(&hold);

    // The seam is armed before the cancel and held until the record lands:
    // the loop's walk runs on its own thread, so only that ordering proves
    // the walk raced the failure.
    let done = {
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        assert!(cancel_job(&job_id), "the id is held");
        wait_for_stopped_record(&job_id)
    };
    assert!(!done.stopped, "a cancel keeps the cancelled shape");
    assert_eq!(
        done.envelope.as_ref().and_then(|e| e.get("cancelled")),
        Some(&serde_json::json!(true))
    );
    let marker = jobs::jobs_dir().unwrap().join(format!("{job_id}.pending"));
    assert!(
        marker.exists(),
        "the failed walk parks the tag's name in the pending marker"
    );
}

/// The auto-delivery hook leaves a stopped record alone: a claim would evict
/// the one handle the resumed session's note names.
#[test]
fn the_await_hook_never_claims_a_stopped_record() {
    let _home = HomeSandbox::new();
    let id = jobs::new_job_id(now_ms() - 5_000);
    jobs::write_done_parts(
        &id,
        "work",
        now_ms() - 5_000,
        None,
        None,
        false,
        serde_json::json!({
            "profile": "work",
            "result": "stopped mid-run",
            "stopped": "host_exit",
            "session_id": "sess-await-stop",
        }),
    )
    .unwrap();
    assert!(
        jobs::read(&id).expect("record").stopped,
        "the producer derived the record flag"
    );

    let watch = AwaitWatch {
        held: vec![id.clone()],
        adopted: Vec::new(),
        lease: None,
        session: None,
    };
    let outcome = await_job_outcomes(&watch, &AWAIT_LIMITS, &|| true, &|_| false);
    assert!(outcome.delivered.is_empty(), "nothing is delivered");
    assert!(
        outcome.pending.is_empty(),
        "the id is dropped, not named as still running"
    );
    assert!(
        outcome.dead.is_empty(),
        "the watcher stays silent: the stopped record is the resume note's to name"
    );
    assert!(jobs::read(&id).is_some(), "the record is NOT claimed");
}

/// The await hook's other stopped shape: a corpse the reader sweep left
/// `running` on disk (its tag lives) already reads `stopped`, so the hook drops
/// it instead of naming it as still running — and never claims the record the
/// resume note names.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_await_hook_never_claims_a_stopped_phase_corpse() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let id = format!("d-await-corpse-{}", std::process::id());
    seed_dead_child_corpse(&id, "sess-await-corpse", false, now);

    let watch = AwaitWatch {
        held: vec![id.clone()],
        adopted: Vec::new(),
        lease: None,
        session: None,
    };
    let outcome = await_job_outcomes(&watch, &AWAIT_LIMITS, &|| true, &|_| false);
    assert!(outcome.delivered.is_empty(), "nothing is delivered");
    assert!(
        outcome.pending.is_empty(),
        "a stopped-phase corpse is dropped, not named as still running: {:?}",
        outcome.pending
    );
    assert!(
        outcome.dead.is_empty(),
        "the watcher stays silent: the stopped record is the resume note's to name"
    );
    assert!(
        jobs::read(&id).is_some_and(|r| r.state == jobs::JobState::Running),
        "the record is NOT claimed, so the resume note and a later sweep still see it"
    );
}

/// The sweep's backstop: a dead server's record whose recorded child is still
/// alive gets that child's group stopped by the sweep, and a recorded pid now
/// naming a DIFFERENT process (start-token mismatch) is left alone.
#[cfg(unix)]
#[test]
fn the_sweep_backstop_kills_the_recorded_child_and_spares_a_reused_pid() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    // A real live child in its own process group, the shape the product
    // spawns.
    let mut child = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn sleep");
    let token = crate::daemon::gateway::process_start_time(child.id()).expect("start token");

    let record = serde_json::json!({
        "job_id": "d-backstop-0",
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-backstop-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": child.id(),
        "child_start_token": token,
    });
    std::fs::write(
        dir.join("d-backstop-0.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc(now);

    assert_process_gone(child.id());
    let _ = child.wait();

    // A recorded pid now naming a DIFFERENT process is left alone.
    let mut other = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn second sleep");
    let record = serde_json::json!({
        "job_id": "d-backstop-1",
        "profile": "work",
        "state": "running",
        "started_at": now - 59_000,
        "recorded_at": now - 59_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-backstop-1",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": other.id(),
        "child_start_token": "not-this-process",
    });
    std::fs::write(
        dir.join("d-backstop-1.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc(now);

    assert!(
        process_alive(other.id()),
        "a pid the OS reused is left alone"
    );
    other.kill().expect("kill the test's own child");
    let _ = other.wait();
}

/// The backstop's group KILL after the grace: a recorded child whose group
/// ignores SIGTERM survives the TERM alone, so only the `group_alive` KILL
/// clears it.
#[cfg(unix)]
#[test]
fn the_sweep_backstop_kills_a_term_surviving_group_member() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    // Leader and member ignore TERM (SIG_IGN survives the exec), so the
    // sweep's SIGTERM alone leaves the group alive. The ready file closes the
    // install race: the record exists only once the trap is in place.
    let ready = _home.home().join("backstop-term-ready");
    let mut leader = std::process::Command::new("sh")
        .args([
            "-c",
            "trap '' TERM; : > \"$1\"; sleep 600",
            "sh",
            ready.to_str().expect("ready path"),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn TERM-ignoring leader");
    for _ in 0..200 {
        if ready.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "the leader installed its TERM trap");
    let token = crate::daemon::gateway::process_start_time(leader.id()).expect("start token");

    let record = serde_json::json!({
        "job_id": "d-backstop-term-0",
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-backstop-term-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": leader.id(),
        "child_start_token": token,
    });
    std::fs::write(
        dir.join("d-backstop-term-0.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc(now);

    // Poll briefly for the KILL to land, then clear whatever the sweep left:
    // the red arm must not leak this test's own 600 s sleep.
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut alive = process_alive(leader.id());
    while alive && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        alive = process_alive(leader.id());
    }
    jobs::signal_group(leader.id(), libc::SIGKILL);
    let _ = leader.wait();
    assert!(
        !alive,
        "the sweep's group KILL clears a group that ignored the SIGTERM"
    );
}

/// The startup sweep's backstop also sweeps the dead run's tag: a corpse
/// whose recorded child still lives, plus a process the run escaped outside
/// its group (tagged with the corpse's job id), both stop under `jobs::gc`.
/// The escaped fixture re-enters the test binary: the sweep reads its
/// environment, and macOS withholds a platform binary's env.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_sweep_backstop_stops_a_dead_runs_escaped_process() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    // A real live recorded child in its own process group, the shape the
    // product spawns; the ready file closes the spawn race.
    let ready = _home.home().join("backstop-escape-ready");
    let mut leader = std::process::Command::new("sh")
        .args([
            "-c",
            ": > \"$1\"; sleep 600",
            "sh",
            ready.to_str().expect("ready path"),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn leader");
    for _ in 0..200 {
        if ready.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "the leader exists");
    let token = crate::daemon::gateway::process_start_time(leader.id()).expect("start token");

    // The run's escaped process: the test's own child, outside the leader's
    // group, carrying the corpse's exact job id tag. The id carries the test
    // process's pid: the sweep is box-wide, and a fixed literal would let two
    // concurrent gates stop each other's escaped process.
    let job_id = format!("d-backstop-escape-{}-0", std::process::id());
    let escaped_ready = _home.home().join("backstop-escaped-park-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &escaped_ready);
    wait_for_parked(&escaped_ready);

    let record = serde_json::json!({
        "job_id": job_id,
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-backstop-escape-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": leader.id(),
        "child_start_token": token,
    });
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc(now);

    // Poll briefly for the stop to land, then clear whatever the sweep left:
    // the red arm must not leak this test's 600 s sleeps.
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.id());
    }
    let leader_gone = !process_alive(leader.id());
    let _ = escaped.kill();
    let _ = escaped.wait();
    jobs::signal_group(leader.id(), libc::SIGKILL);
    let _ = leader.wait();
    assert!(
        leader_gone,
        "the backstop still stops the recorded child's group"
    );
    assert!(
        escaped_gone,
        "the backstop stops the run's escaped process too"
    );
}

/// The startup sweep's backstop sweeps a dead run's tag even after the
/// recorded child is gone: a delegate that finished (or died) on its own
/// after its server died still left the processes it backgrounded outside
/// its group running, and no later sweep targets that job id. The escaped
/// fixture re-enters the test binary: the sweep reads its environment, and
/// macOS withholds a platform binary's env.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_sweep_backstop_sweeps_a_dead_runs_escaped_process_when_the_recorded_child_is_gone() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    // The run's escaped process: the test's own child, outside any recorded
    // group, carrying the corpse's exact job id tag. The id carries the test
    // process's pid: the sweep is box-wide, and a fixed literal would let two
    // concurrent gates stop each other's escaped process.
    let job_id = format!("d-backstop-escape-dead-child-{}-0", std::process::id());
    let escaped_ready = _home.home().join("backstop-dead-child-park-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &escaped_ready);
    wait_for_parked(&escaped_ready);

    // The delegate child already exited (`0` reads the same way), so the
    // liveness gate on the recorded child cannot carry the sweep.
    let record = serde_json::json!({
        "job_id": job_id,
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-backstop-escape-dead-child-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": 0,
    });
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    jobs::gc(now);

    // Poll briefly for the stop to land, then clear whatever the sweep left:
    // the red arm must not leak this test's own 600 s sleep.
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.id());
    }
    let _ = escaped.kill();
    let _ = escaped.wait();
    assert!(
        escaped_gone,
        "the backstop sweeps the escaped process even when the recorded child is gone"
    );
}

/// Wait until the re-entered tagged process parked (wrote its ready file).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wait_for_parked(ready: &std::path::Path) {
    for _ in 0..200 {
        if ready.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "the tagged process never parked: {}",
        std::fs::read_to_string(ready).unwrap_or_default()
    );
}

/// Seed a dead-owner corpse with a pinned session id and a gone recorded
/// child (`child_pid: 0`), the bytes a server killed mid-run leaves: phase
/// reads `Stopped` while the disk state stays `running` until a sweep
/// converts.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn seed_dead_child_corpse(job_id: &str, sid: &str, isolated: bool, now: u64) {
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "job_id": job_id,
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": sid,
        "isolated": isolated,
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": 0,
    });
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
}

/// The reader sweep a `monitor` call runs leaves a dead-owner corpse whose
/// recorded child is gone for the STARTUP sweep while a live process carries
/// the run's tag: converting it here would retire the only record that names
/// the tag, and the escaped process would never be stopped. The reader's tag
/// probe is read-only — no signal, no sleep — so the escaped process is
/// still alive after the reader, gone after `jobs::gc`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_reader_sweep_leaves_a_tagged_corpse_for_the_startup_sweep() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let job_id = format!("d-reader-tag-{}", std::process::id());
    let ready = _home.home().join("reader-tag-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &ready);
    wait_for_parked(&ready);
    seed_dead_child_corpse(&job_id, "sess-reader-tag", true, now);

    jobs::gc_running_corpses(now);
    let after_reader = jobs::read(&job_id).expect("the corpse is still on disk");
    assert_eq!(
        after_reader.state,
        jobs::JobState::Running,
        "the reader sweep leaves the corpse for the startup sweep while its tag lives: {after_reader:?}"
    );
    assert!(
        process_alive(escaped.id()),
        "the reader sweep signals nothing: the escaped process still runs"
    );

    jobs::gc(now);
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.id());
    }
    let _ = escaped.kill();
    let _ = escaped.wait();
    assert!(escaped_gone, "the startup sweep stops the escaped process");

    let converted = jobs::read(&job_id).expect("the startup sweep converts the corpse");
    assert_eq!(
        converted.state,
        jobs::JobState::Done,
        "the tombstone is done"
    );
    assert!(converted.stopped, "the tombstone reads stopped");
    assert_eq!(
        converted.session_id.as_deref(),
        Some("sess-reader-tag"),
        "the conversion keeps the resume handle"
    );
}

/// A failed process enumeration is not an empty one: the reader sweep leaves
/// the corpse for a later startup sweep, because converting it would retire
/// the tag's only record on a transient read failure.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_reader_sweep_leaves_a_corpse_when_the_enumeration_fails() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let job_id = format!("d-enum-fail-{}", std::process::id());
    seed_dead_child_corpse(&job_id, "sess-enum-fail", false, now);

    let state_after_reader = {
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        jobs::gc_running_corpses(now);
        jobs::read(&job_id)
            .expect("the corpse is still on disk")
            .state
    };
    assert_eq!(
        state_after_reader,
        jobs::JobState::Running,
        "a failed enumeration leaves the corpse for a later sweep"
    );

    // The retry the leave exists for: once the enumeration works, the startup
    // sweep converts the corpse and keeps the handle.
    jobs::gc(now);
    let converted = jobs::read(&job_id).expect("the startup sweep converts the corpse");
    assert_eq!(
        converted.state,
        jobs::JobState::Done,
        "the tombstone is done"
    );
    assert!(converted.stopped, "the tombstone reads stopped");
    assert_eq!(
        converted.session_id.as_deref(),
        Some("sess-enum-fail"),
        "the conversion keeps the resume handle"
    );
}

/// The startup sweep is a corpse's LAST chance to have its tag stopped: no
/// later sweep targets a converted record, so a failed process walk must leave
/// the record Running for the next server's startup sweep instead of retiring
/// it. Both conversion branches take that leave — the dead owner's
/// session-carrying corpse the stop walks, and the ownerless liveness corpse
/// with no stop of its own.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_startup_sweep_leaves_a_corpse_when_the_enumeration_fails() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let ancient = now - 10 * jobs::RUNNING_TTL_MS;

    let stopped_id = format!("d-startup-enum-{}", std::process::id());
    let stopped_spec = dead_owner_spec(&stopped_id, "work", ancient, jobs::RecordKind::Collectable);
    jobs::write_heartbeat_with_spawn_facts(
        &stopped_spec,
        now - 5_000,
        "",
        Some("sess-startup-enum"),
        0,
        None,
    )
    .expect("write the dead owner's corpse");

    let crashed_id = format!("d-startup-enum-live-{}", std::process::id());
    let crashed_spec = jobs::RunningSpec {
        kind: jobs::RecordKind::Liveness,
        ..running_spec(&crashed_id, "work", ancient)
    };
    jobs::write_heartbeat_with_spawn_facts(
        &crashed_spec,
        ancient,
        "",
        Some("sess-startup-enum-live"),
        0,
        None,
    )
    .expect("write the ownerless liveness corpse");

    {
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        jobs::gc(now);
    }
    assert_eq!(
        jobs::read(&stopped_id)
            .expect("the corpse is still on disk")
            .state,
        jobs::JobState::Running,
        "a failed walk leaves the stopped corpse for a later startup sweep"
    );
    assert_eq!(
        jobs::read_liveness(&crashed_id)
            .expect("the liveness corpse is still on disk")
            .state,
        jobs::JobState::Running,
        "a failed walk leaves the ownerless corpse for a later startup sweep"
    );

    // The retry the leave exists for: once the enumeration works, the next
    // startup sweep converts both and keeps their handles.
    jobs::gc(now);
    let converted = jobs::read(&stopped_id).expect("the next startup sweep converts the corpse");
    assert_eq!(converted.state, jobs::JobState::Done);
    assert!(converted.stopped, "the tombstone reads stopped");
    assert_eq!(
        converted.session_id.as_deref(),
        Some("sess-startup-enum"),
        "the conversion keeps the resume handle"
    );
    let converted_live =
        jobs::read(&crashed_id).expect("the next startup sweep converts the liveness corpse");
    assert_eq!(converted_live.state, jobs::JobState::Done);
    assert!(
        converted_live.crashed && !converted_live.stopped,
        "the liveness conversion is the crash tombstone, not a stop"
    );
    assert_eq!(
        converted_live.session_id.as_deref(),
        Some("sess-startup-enum-live"),
        "the conversion keeps the resume handle"
    );
}

/// The startup sweep's reap of an expired Running COLLECTABLE record retires
/// the tag's only name, so the reap walks the tag first: a failed walk parks
/// the tag's name in the pending marker — invisible to every reader — and
/// the record still goes, as today. The next startup sweep then stops the
/// escaped process the failed walk missed and removes the marker.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_reap_of_an_expired_running_record_parks_the_tag_on_a_failed_walk() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let ancient = now - 10 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-reap-tag-{}", std::process::id());
    let ready = _home.home().join("reap-tag-ready");
    let escaped = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    jobs::write_heartbeat_with_spawn_facts(
        &running_spec(&job_id, "work", ancient),
        ancient,
        "",
        None,
        0,
        None,
    )
    .expect("seed the ownerless silent record");

    {
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        jobs::gc(now);
    }
    assert!(
        jobs::read(&job_id).is_none(),
        "the reap still runs: the record is gone as today"
    );
    assert!(
        process_alive(escaped.0.id()),
        "the failed walk signalled nothing: the escaped process still runs"
    );
    let marker = jobs::jobs_dir().unwrap().join(format!("{job_id}.pending"));
    assert!(
        marker.exists(),
        "the failed walk parks the tag's name in the pending marker"
    );

    // The retry the marker exists for: once the enumeration works, the next
    // startup sweep stops the escaped process and removes the marker.
    jobs::gc(now);
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.0.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.0.id());
    }
    assert!(escaped_gone, "the startup sweep stops the escaped process");
    assert!(!marker.exists(), "a completed walk removes the marker");
}

/// A record's internal id reaches the marker writer straight off the parsed
/// JSON, so the writer refuses an unsafe one the way the marker's reader
/// does: nothing lands outside the store. The reap and the resume removal
/// read the refusal as "keep the record"; the finalize writes its record
/// either way.
#[cfg(unix)]
#[test]
fn the_pending_marker_writer_refuses_an_unsafe_job_id() {
    let _home = HomeSandbox::new();
    assert!(
        jobs::write_pending_marker("../x").is_err(),
        "an unsafe job id is refused"
    );
    let outside = jobs::jobs_dir().unwrap().join("../x.pending");
    assert!(
        !outside.exists(),
        "nothing lands outside the jobs dir: {}",
        outside.display()
    );
}

/// The reader arm of the second conversion branch: an ownerless liveness
/// corpse beside a live process carrying its tag stays `running` after the
/// reader sweep — the reader cannot prove the tag gone — and converts once a
/// completed walk on the startup sweep finds no tagged process left.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_reader_leaves_an_ownerless_corpse_while_its_tag_lives() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let ancient = now - 10 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-reader-ownerless-{}", std::process::id());
    let ready = _home.home().join("reader-ownerless-ready");
    let mut escaped = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    let spec = jobs::RunningSpec {
        kind: jobs::RecordKind::Liveness,
        ..running_spec(&job_id, "work", ancient)
    };
    jobs::write_heartbeat_with_spawn_facts(&spec, ancient, "", None, 0, None)
        .expect("seed the ownerless liveness corpse");

    jobs::gc_running_corpses(now);
    let after_reader = jobs::read_liveness(&job_id).expect("the corpse is still on disk");
    assert_eq!(
        after_reader.state,
        jobs::JobState::Running,
        "the reader leaves the corpse while its tag lives: {after_reader:?}"
    );
    assert!(
        process_alive(escaped.0.id()),
        "the reader sweep signals nothing: the escaped process still runs"
    );

    let _ = escaped.0.kill();
    let _ = escaped.0.wait();
    jobs::gc(now);
    assert!(
        jobs::read_liveness(&job_id).is_none(),
        "the conversion drops the liveness spelling"
    );
    let converted = jobs::read(&job_id).expect("the startup sweep converts the corpse");
    assert_eq!(
        converted.state,
        jobs::JobState::Done,
        "the tombstone is done"
    );
    assert!(
        converted.crashed && !converted.stopped,
        "the liveness conversion is the crash tombstone, not a stop"
    );
}

/// The reader arm of the reap: an expired collectable record whose owner and
/// session were never pinned may still have escaped processes carrying its
/// tag, and retiring it would retire the tag's only name. The reader is
/// read-only — no signal, no marker — so it reaps only once a completed walk
/// finds no tagged process.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_reader_leaves_an_expired_collectable_record_while_its_tag_lives() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let ancient = now - 10 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-reader-reap-{}", std::process::id());
    let ready = _home.home().join("reader-reap-ready");
    let mut escaped = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    jobs::write_heartbeat_with_spawn_facts(
        &running_spec(&job_id, "work", ancient),
        ancient,
        "",
        None,
        0,
        None,
    )
    .expect("seed the ownerless silent record");

    jobs::gc_running_corpses(now);
    let after_reader = jobs::read(&job_id).expect("the record is still on disk");
    assert_eq!(
        after_reader.state,
        jobs::JobState::Running,
        "the reader leaves the record while its tag lives: {after_reader:?}"
    );
    assert!(
        process_alive(escaped.0.id()),
        "the reader sweep signals nothing: the escaped process still runs"
    );
    let marker = jobs::jobs_dir().unwrap().join(format!("{job_id}.pending"));
    assert!(
        !marker.exists(),
        "the reader sweep writes no pending marker: it retires nothing, so it owes no retry"
    );

    let _ = escaped.0.kill();
    let _ = escaped.0.wait();
    jobs::gc_running_corpses(now);
    assert!(
        jobs::read(&job_id).is_none(),
        "the reader reaps the record once a completed walk finds the tag gone"
    );
}

/// A collectable record the reader sweep left on disk for its live tag is a
/// corpse: `clauth jobs` reads it `orphaned`, so `monitor` answers the crash
/// copy — never a live run's payload — and the record stays for the startup
/// sweep whose stop the tag still needs named.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_left_collectable_corpse_answers_the_crash_copy() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let ancient = now - 2 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-left-corpse-{}", std::process::id());
    let sid = format!("sess-left-corpse-{}", std::process::id());
    let ready = _home.home().join("left-corpse-ready");
    let mut parked = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    jobs::write_heartbeat_with_spawn_facts(
        &running_spec(&job_id, "work", ancient),
        ancient,
        "",
        Some(&sid),
        0,
        None,
    )
    .expect("seed the ownerless silent record");
    let expected = format!(
        "job {job_id} died without finishing and left no result. \
         it's still resumable from its session id: {sid}"
    );

    let one = call_monitor(&job_id);
    assert_eq!(monitor_reply_text(&one), expected);
    assert_eq!(one.is_error, Some(true), "the crash copy is an error");
    let batch = call_monitor_batch(vec![job_id.as_str()]);
    assert_eq!(monitor_reply_text(&batch), expected);
    // A one-id list answers through the one-id path; two ids reach the batch.
    let pair = call_monitor_batch(vec![job_id.as_str(), "d-left-absent-0"]);
    assert_eq!(
        monitor_reply_text(&pair).lines().next(),
        Some(expected.as_str()),
        "the batch answers the left corpse with the crash copy"
    );
    assert_eq!(pair.is_error, Some(true));
    assert_eq!(
        jobs::list(now_ms())
            .into_iter()
            .find(|job| job.record.job_id == job_id)
            .map(|job| job.phase()),
        Some(jobs::JobPhase::Orphaned),
        "`clauth jobs` reads the left corpse as orphaned"
    );
    assert_eq!(
        jobs::read(&job_id).map(|record| record.state),
        Some(jobs::JobState::Running),
        "the record stays on disk for the startup sweep"
    );

    let _ = parked.0.kill();
    let _ = parked.0.wait();
}

/// The crash copy's handleless arm, as ruled: a corpse the reader sweep left
/// for its live tag whose session id was never recorded says so, and the run
/// cannot be resumed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_left_handleless_corpse_answers_the_ruled_copy() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let ancient = now - 2 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-left-nosid-{}", std::process::id());
    let ready = _home.home().join("left-nosid-ready");
    let mut parked = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    jobs::write_heartbeat_with_spawn_facts(
        &running_spec(&job_id, "work", ancient),
        ancient,
        "",
        None,
        0,
        None,
    )
    .expect("seed the ownerless silent handleless corpse");
    let expected = format!(
        "job {job_id} died without finishing and left no result; \
         its session id was never recorded, so the run cannot be resumed."
    );

    let one = call_monitor(&job_id);
    assert_eq!(monitor_reply_text(&one), expected);
    assert_eq!(one.is_error, Some(true), "the crash copy is an error");
    let batch = call_monitor_batch(vec![job_id.as_str()]);
    assert_eq!(monitor_reply_text(&batch), expected);
    // A one-id list answers through the one-id path; two ids reach the batch.
    let pair = call_monitor_batch(vec![job_id.as_str(), "d-left-absent-0"]);
    assert_eq!(
        monitor_reply_text(&pair).lines().next(),
        Some(expected.as_str()),
        "the batch answers the left corpse with the ruled copy"
    );
    assert_eq!(pair.is_error, Some(true));
    assert_eq!(
        jobs::list(now_ms())
            .into_iter()
            .find(|job| job.record.job_id == job_id)
            .map(|job| job.phase()),
        Some(jobs::JobPhase::Orphaned),
        "`clauth jobs` reads the left corpse as orphaned"
    );
    assert_eq!(
        jobs::read(&job_id).map(|record| record.state),
        Some(jobs::JobState::Running),
        "the record stays on disk for the startup sweep"
    );

    let _ = parked.0.kill();
    let _ = parked.0.wait();
}

/// The liveness spelling of a left corpse answers the same crash copy: the
/// reader sweep kept a blocking run's record for its live tag, so a listing
/// reads it `orphaned` and `monitor` names the dead run rather than a blocking
/// delegate that is still going.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_left_blocking_corpse_answers_the_crash_copy() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let ancient = now - 2 * jobs::RUNNING_TTL_MS;
    let job_id = format!("d-left-blocking-{}", std::process::id());
    let sid = format!("sess-left-blocking-{}", std::process::id());
    let ready = _home.home().join("left-blocking-ready");
    let mut parked = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    let spec = jobs::RunningSpec {
        kind: jobs::RecordKind::Liveness,
        ..running_spec(&job_id, "work", ancient)
    };
    jobs::write_heartbeat_with_spawn_facts(&spec, ancient, "", Some(&sid), 0, None)
        .expect("seed the ownerless liveness corpse");
    let expected = format!(
        "job {job_id} died without finishing and left no result. \
         it's still resumable from its session id: {sid}"
    );

    let one = call_monitor(&job_id);
    assert_eq!(monitor_reply_text(&one), expected);
    assert_eq!(one.is_error, Some(true), "the crash copy is an error");
    let batch = call_monitor_batch(vec![job_id.as_str()]);
    assert_eq!(monitor_reply_text(&batch), expected);
    // A one-id list answers through the one-id path; two ids reach the batch.
    let pair = call_monitor_batch(vec![job_id.as_str(), "d-left-absent-0"]);
    assert_eq!(
        monitor_reply_text(&pair).lines().next(),
        Some(expected.as_str()),
        "the batch answers the left corpse with the crash copy"
    );
    assert_eq!(pair.is_error, Some(true));
    assert_eq!(
        jobs::list(now_ms())
            .into_iter()
            .find(|job| job.record.job_id == job_id)
            .map(|job| job.phase()),
        Some(jobs::JobPhase::Orphaned),
        "`clauth jobs` reads the left corpse as orphaned"
    );
    assert!(
        jobs::read_liveness(&job_id).is_some(),
        "the record stays on disk for the startup sweep"
    );

    let _ = parked.0.kill();
    let _ = parked.0.wait();
}

/// A left corpse whose recorded child still runs keeps the running payload:
/// the run is live, so naming it dead would bury a delegate that is still
/// working. The tag rides that same child, so the reader sweep leaves the
/// record here.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_left_corpse_with_a_live_recorded_child_keeps_the_running_payload() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let job_id = format!("d-left-child-{}", std::process::id());
    let ready = _home.home().join("left-child-ready");
    let mut parked = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    let pid = parked.0.id();
    let token = crate::daemon::gateway::process_start_time(pid).expect("the child's start token");
    let spec = dead_owner_spec(&job_id, "work", now - 60_000, jobs::RecordKind::Collectable);
    jobs::write_heartbeat_with_spawn_facts(
        &spec,
        now - 5_000,
        "",
        Some("sess-left-child"),
        pid,
        Some(&token),
    )
    .expect("seed the corpse whose recorded child lives");

    let text = monitor_text(&job_id);
    assert!(
        text.starts_with(&format!("job `{job_id}` running on `work`, elapsed ")),
        "a live recorded child keeps the running payload: {text}"
    );

    let _ = parked.0.kill();
    let _ = parked.0.wait();
}

/// A running corpse tied to ANOTHER session whose recorded child still runs
/// answers the running payload, never the crash copy: the child is writing
/// the transcript, so no surface may call its result lost or offer the
/// resume. Once the child dies, the crash copy answers once.
#[cfg(unix)]
#[test]
fn a_foreign_corpse_with_a_live_recorded_child_answers_the_running_payload() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-peer")),
        )],
    );
    let now = now_ms();
    let job_id = format!("d-foreign-child-{}", std::process::id());
    let sid = format!("d-foreign-child-sid-{}", std::process::id());
    let mut child = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the live child");
    let token =
        crate::daemon::gateway::process_start_time(child.id()).expect("the child's start token");
    let spec = jobs::RunningSpec {
        host_session: Some("sess-owner".to_string()),
        ..dead_owner_spec(&job_id, "work", now - 60_000, jobs::RecordKind::Collectable)
    };
    jobs::write_heartbeat_with_spawn_facts(
        &spec,
        now - 5_000,
        "",
        Some(&sid),
        child.id(),
        Some(&token),
    )
    .expect("seed the foreign corpse whose recorded child lives");

    let result = call_monitor(&job_id);
    assert_eq!(
        result.is_error,
        Some(false),
        "a live child's corpse is a running check, not a crash error"
    );
    let text = monitor_reply_text(&result);
    assert!(
        text.starts_with(&format!("job `{job_id}` running on `work`, elapsed ")),
        "a live recorded child keeps the running payload for a foreign corpse: {text}"
    );
    assert!(
        jobs::read(&job_id).is_some_and(|r| r.state == jobs::JobState::Running),
        "the record stays on disk for the owner's wake"
    );

    let _ = child.kill();
    let _ = child.wait();
    let text = monitor_text(&job_id);
    assert_eq!(
        text,
        format!(
            "error: job {job_id} died without finishing and left no result. \
             it's still resumable from its session id: {sid}"
        ),
        "the dead child's corpse answers the crash copy once: {text}"
    );
    assert!(
        jobs::read(&job_id).is_some(),
        "the record stays on disk for its owner's wake"
    );
}

/// A crashed tombstone tied to the asking session whose recorded child still
/// runs is a live run: the by-id collect answers the running payload and
/// leaves the record, never the crash copy's "result is lost" and its resume
/// offer. Once the child dies the collect claims the tombstone, and the crash
/// copy is the one telling.
#[cfg(unix)]
#[test]
fn an_owned_crashed_tombstone_with_a_live_recorded_child_answers_the_running_payload() {
    let home = HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[(
            "CLAUDE_CODE_SESSION_ID",
            Some(std::ffi::OsStr::new("sess-owner")),
        )],
    );
    let now = now_ms();
    let job_id = format!("d-tomb-child-{}", std::process::id());
    let sid = format!("d-tomb-child-sid-{}", std::process::id());
    let mut child = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the live child");
    let token =
        crate::daemon::gateway::process_start_time(child.id()).expect("the child's start token");
    let dir = jobs::jobs_dir().unwrap();
    crate::profile::mkdir_700(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{job_id}.json")),
        serde_json::to_vec(&serde_json::json!({
            "job_id": job_id,
            "profile": "work",
            "state": "done",
            "started_at": now - 60_000,
            "done_at": now - 5_000,
            "crashed": true,
            "host_session": "sess-owner",
            "session_id": sid,
            "owner_pid": 4242,
            "owner_started_at": 1,
            "child_pid": child.id(),
            "child_start_token": token,
        }))
        .unwrap(),
    )
    .unwrap();

    let result = call_monitor(&job_id);
    assert_eq!(
        result.is_error,
        Some(false),
        "a live child's tombstone is a running check, not a crash error"
    );
    let text = monitor_reply_text(&result);
    assert!(
        text.starts_with(&format!("job `{job_id}` running on `work`, elapsed ")),
        "a live recorded child keeps the running payload for the tombstone: {text}"
    );
    assert!(
        jobs::read(&job_id).is_some(),
        "the collect leaves the tombstone while the child lives"
    );

    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        monitor_reply(&job_id),
        format!(
            "job {job_id} died without finishing and left no result. \
             it's still resumable from its session id: {sid}"
        )
    );
    assert!(
        jobs::read(&job_id).is_none(),
        "the owner's collect of the dead child's tombstone claims it"
    );
}

/// The collect's consume gate keys on the recorded child itself, not only on
/// the tag: a corpse whose recorded child still runs but carries NO tag (an
/// `env -i` child) is a live delegate — the collect answers the running
/// payload and leaves the record for the startup sweep's stop.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_collect_of_a_corpse_with_a_live_untagged_child_keeps_the_running_payload() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let job_id = format!("d-left-untagged-{}", std::process::id());
    let mut child = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the untagged child");
    let pid = child.id();
    let token = crate::daemon::gateway::process_start_time(pid).expect("the child's start token");
    let spec = dead_owner_spec(&job_id, "work", now - 60_000, jobs::RecordKind::Collectable);
    jobs::write_heartbeat_with_spawn_facts(
        &spec,
        now - 5_000,
        "",
        Some("sess-left-untagged"),
        pid,
        Some(&token),
    )
    .expect("seed the corpse whose recorded child lives untagged");

    let text = monitor_text(&job_id);
    assert!(
        text.starts_with(&format!("job `{job_id}` running on `work`, elapsed ")),
        "a live untagged recorded child keeps the running payload: {text}"
    );
    assert!(
        jobs::read(&job_id).is_some_and(|r| r.state == jobs::JobState::Running),
        "the collect leaves the record for the startup sweep's stop"
    );

    let _ = child.kill();
    let _ = child.wait();
}

/// A resume that takes a stopped record sweeps the run's tag before removing
/// the record: the record still `running` on disk is a corpse no sweep has
/// converted yet, and once the resume removes it no later sweep targets that
/// job id — the run's escaped processes would never be stopped.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_resume_removal_sweeps_the_corpses_tag_before_removing_the_record() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let job_id = format!("d-resume-tag-{}", std::process::id());
    let ready = _home.home().join("resume-tag-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &ready);
    wait_for_parked(&ready);
    seed_dead_child_corpse(&job_id, "sess-resume-tag", true, now);

    jobs::remove_stopped_with_session("sess-resume-tag", now, now);

    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.id());
    }
    let _ = escaped.kill();
    let _ = escaped.wait();
    assert!(
        escaped_gone,
        "the resume removal sweeps the run's tag: the escaped process is stopped"
    );
    assert!(
        !jobs::list(now).iter().any(|j| j.record.job_id == job_id),
        "the resume removes the stopped record"
    );
}

/// A resume whose removal's tag sweep fails still removes the stopped record
/// — the resumed session must not be re-named by the stopped note on the
/// next compaction — and the tag's name parks in the pending marker, where
/// the next startup sweep stops the escaped process the failed walk missed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_resume_removal_parks_the_tag_when_its_sweep_fails() {
    let _home = HomeSandbox::new();
    // The note reads its expiry off the real clock (`hook_jobs::note` ->
    // `now_ms`), so the seed stamps ride that clock: a 1970 stamp would read
    // expired and the note would skip the record this fixture needs named.
    let now = crate::usage::now_ms();
    let job_id = format!("d-resume-park-{}", std::process::id());
    let sid = format!("sess-resume-park-{}", std::process::id());
    let host_session = format!("park-host-{}", std::process::id());
    let ready = _home.home().join("resume-park-ready");
    let escaped = crate::testutil::Owned(crate::testutil::spawn_tagged_park(&job_id, &ready));
    wait_for_parked(&ready);
    let spec = jobs::RunningSpec {
        host_session: Some(host_session.clone()),
        ..dead_owner_spec(&job_id, "work", now - 60_000, jobs::RecordKind::Collectable)
    };
    jobs::write_heartbeat_with_spawn_facts(&spec, now - 5_000, "", Some(&sid), 0, None)
        .expect("seed the stopped corpse through the real writer");

    let before = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session.clone(),
        agent_id: None,
        tool_name: None,
        source: Some("compact".to_string()),
        transcript: None,
    });
    assert!(
        before.as_deref().is_some_and(|note| note.contains(&job_id)),
        "fixture control: the note names the stopped record before the resume: {before:?}"
    );

    {
        let _fails = crate::runtime::FailLiveProcessEnumeration::new(&_home);
        jobs::remove_stopped_with_session(&sid, now, now);
    }
    assert!(
        jobs::read(&job_id).is_none(),
        "the removal still runs: the record is gone"
    );
    assert!(
        process_alive(escaped.0.id()),
        "the failed walk signalled nothing: the escaped process still runs"
    );
    let marker = jobs::jobs_dir().unwrap().join(format!("{job_id}.pending"));
    assert!(
        marker.exists(),
        "the failed walk parks the tag's name in the pending marker"
    );
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("compact".to_string()),
        transcript: None,
    });
    assert!(
        note.is_none(),
        "the resumed session is not re-named by the stopped note: {note:?}"
    );

    // The retry the marker exists for: once the enumeration works, the next
    // startup sweep stops the escaped process and removes the marker.
    jobs::gc(now);
    let deadline = std::time::Instant::now() + jobs::GROUP_STOP_GRACE * 10;
    let mut escaped_gone = !process_alive(escaped.0.id());
    while !escaped_gone && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        escaped_gone = !process_alive(escaped.0.id());
    }
    assert!(escaped_gone, "the startup sweep stops the escaped process");
    assert!(!marker.exists(), "a completed walk removes the marker");
}

/// A collect of a record whose phase reads `Stopped` while its disk state is
/// still `running` (a corpse the reader sweep left for the startup sweep)
/// answers the stopped copy, never the running payload — and leaves the
/// record on disk, so the startup sweep still stops the tag.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_collect_of_a_stopped_phase_running_corpse_answers_the_stopped_copy() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let job_id = format!("d-collect-stopped-{}", std::process::id());
    let ready = _home.home().join("collect-stopped-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &ready);
    wait_for_parked(&ready);
    seed_dead_child_corpse(&job_id, "sess-collect-stopped", true, now);

    let result = call_monitor(&job_id);
    assert_eq!(result.is_error, Some(true), "a stopped run is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let copy = format!(
        "job {job_id} was stopped when its session exited and left no result; \
         its transcript lived in an isolated store and left with it, so the run cannot be resumed."
    );
    assert_eq!(
        text, copy,
        "the one-id collect answers the stopped copy, never the running payload: {text}"
    );
    assert!(
        jobs::read(&job_id).is_some_and(|r| r.state == jobs::JobState::Running),
        "the collect leaves the record for the startup sweep's tag stop"
    );

    // A one-element `job_ids` routes to the one-id spelling, so the batch arm
    // needs a second id: an unminted one renders the unknown row beside the
    // stopped one.
    let other = format!("d-collect-other-{}", std::process::id());
    let batch = call_monitor_batch(vec![&job_id, &other]);
    assert_eq!(
        batch.is_error,
        Some(true),
        "a stopped row flags the batch error"
    );
    let btext = batch
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        btext.lines().next().unwrap_or_default(),
        format!("job `{job_id}` failed: {copy}"),
        "the batch row answers the stopped copy: {btext}"
    );
    assert!(
        !btext.contains("running"),
        "the batch never answers the running payload for a stopped record: {btext}"
    );
    let _ = escaped.kill();
    let _ = escaped.wait();
}

/// The liveness-spelling twin of the collect test: a stopped-phase blocking
/// run's record the reader sweep left on disk (its tag lives) answers
/// `monitor` with the stopped copy and its handle, never the still-running
/// line a live blocking run gets — and the record stays for the startup
/// sweep's tag stop.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_monitor_of_a_stopped_phase_liveness_corpse_answers_the_stopped_copy() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let job_id = format!("d-liveness-stopped-{}", std::process::id());
    let ready = _home.home().join("liveness-stopped-ready");
    let mut escaped = crate::testutil::spawn_tagged_park(&job_id, &ready);
    wait_for_parked(&ready);
    jobs::write_heartbeat_with_session(
        &dead_owner_spec(&job_id, "work", now - 60_000, jobs::RecordKind::Liveness),
        now - 5_000,
        "half",
        Some("sess-liveness-stopped"),
    )
    .unwrap();
    let live_path = jobs::jobs_dir()
        .unwrap()
        .join(format!("{job_id}.live.json"));
    assert!(
        live_path.exists(),
        "fixture: the corpse is in the liveness spelling"
    );

    let result = call_monitor(&job_id);
    // A one-element batch routes to the one-id spelling, so the batch arm
    // needs a second id: an unminted one renders the unknown row beside the
    // stopped one.
    let other = format!("d-liveness-other-{}", std::process::id());
    let batch = call_monitor_batch(vec![&job_id, &other]);
    // The verdicts, then the cleanup, then the asserts: a red must not leak
    // the parked fixture.
    let live_survives = live_path.exists();
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let btext = batch
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("batch text");
    jobs::gc(now);
    let _ = escaped.kill();
    let _ = escaped.wait();

    let copy = format!(
        "job {job_id} was stopped when its session exited and left no result. \
         it's still resumable from its session id: sess-liveness-stopped"
    );
    assert_eq!(result.is_error, Some(true), "a stopped run is a tool error");
    assert_eq!(
        text, copy,
        "the one-id monitor answers the stopped copy with its handle: {text}"
    );
    assert!(
        live_survives,
        "the monitor leaves the record for the startup sweep's tag stop"
    );
    assert_eq!(
        batch.is_error,
        Some(true),
        "a stopped row flags the batch error"
    );
    assert_eq!(
        btext.lines().next().unwrap_or_default(),
        format!("job `{job_id}` failed: {copy}"),
        "the batch row answers the stopped copy: {btext}"
    );
    assert!(
        !btext.contains("running"),
        "the batch never answers the running payload for a stopped record: {btext}"
    );
}

/// An isolated run stopped in-process rescued its transcript first: the
/// record keeps its salvage envelope (the resume note's resumable shape) and
/// the transcript landed in the global store, so the pinned id is a real
/// handle. The envelope's rescue verdict says so, and the note's resumable
/// split reads that verdict — the positive direction the skipped-rescue twin
/// cannot bind. Only the backstop yields the not-resumable shape.
#[cfg(unix)]
#[test]
fn an_isolated_stop_rescues_the_transcript_and_the_record_is_resumable() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("iso-stop-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("iso-hold.log");
    fake.set_signal_hold(&hold);
    fake.set_transcript();
    let host_session = format!("rescue-host-{}", std::process::id());
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Isolated,
        Vec::new(),
        super::DelegateOrigin {
            host_session: Some(host_session.clone()),
            ..super::DelegateOrigin::default()
        },
    );
    wait_for_hold(&hold);

    let before = wait_for_stamped_record(&job_id);
    let pinned = before.session_id.clone().expect("pinned handle");

    // The drain is NOT asserted here: the rescue teardown can outrun the
    // stop's wait under a full-suite load, and the record still
    // lands — the stop's own contract says whatever misses the bound falls
    // to the sweep backstop.
    stop_all_at_exit();

    let after = wait_for_stopped_record(&job_id);
    assert_eq!(after.state, jobs::JobState::Done);
    assert!(after.stopped, "the record reads stopped");
    assert_finalized_not_swept(&after);
    assert!(after.isolated, "the isolation flag survives");
    assert!(
        after.envelope.is_some(),
        "the salvage envelope rides the record: the stop rescued the transcript"
    );
    assert_eq!(
        after
            .envelope
            .as_ref()
            .and_then(|e| e.get("transcript_rescued"))
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "the stop's own verdict says the transcript reached the global store"
    );
    assert_eq!(after.session_id.as_deref(), Some(pinned.as_str()));

    // The note's positive direction: a rescued isolated stop is named
    // resumable with its session id, so a flipped or dropped verdict cannot
    // ship green.
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegate");
    assert_eq!(
        note,
        format!(
            "clauth note: a delegate this session started was stopped when the session exited: `{job_id}` on `{profile}`. `delegate` with `session_id: \"{pinned}\"` and `profiles: [\"{profile}\"]` resumes it."
        )
    );
    let rescued = crate::profile::claude_dir()
        .expect("global claude dir")
        .join("projects")
        .join("-fake-cwd")
        .join(format!("{pinned}.jsonl"));
    assert!(
        rescued.exists(),
        "the transcript was rescued to {}",
        rescued.display()
    );
}

/// The listing names a stopped record by its own word, with the handle and
/// the stop's own age clause — one exact row in both the JSON row and the
/// prose line.
#[test]
fn the_listing_renders_a_stopped_record_exactly() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("d-stop.json"),
        serde_json::to_vec(&serde_json::json!({
            "job_id": "d-stop",
            "profile": "D1",
            "state": "done",
            "started_at": now - 65_000,
            "done_at": now - 5_000,
            "stopped": true,
            "session_id": "sid-listed",
        }))
        .unwrap(),
    )
    .unwrap();

    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let rows = payload["jobs"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-stop"))
        .expect("the stopped row is listed");
    assert_eq!(
        row,
        &serde_json::json!({
            "job_id": "d-stop",
            "profile": "D1",
            "state": "stopped",
            "since_secs": 5,
            "session_id": "sid-listed",
            "resumable": true,
        })
    );
    assert_eq!(
        render::monitor_state_prose(&payload),
        "delegates clauth holds:\n  job `d-stop` stopped on `D1`; resume with session id `sid-listed`, stopped 5s ago"
    );
}

/// The signal thread drives the one stop entry point, over the three signals
/// the host sends: a handler that forgot the call would leave the delegates
/// running to the SIGKILL. Pinned over the source, since the real signal
/// cannot be posed in-process.
#[test]
fn the_exit_handler_signals_drive_the_stop_entry_point() {
    let src = include_str!("../../src/mcp/mod.rs");
    let body = src
        .split_once("fn install_exit_stop(")
        .expect("the handler is installed")
        .1;
    let signals = body
        .split_once("Signals::new([")
        .expect("the signal list")
        .1
        .split_once("])")
        .expect("the list closes")
        .0;
    assert_eq!(
        signals, "SIGINT, SIGTERM, SIGHUP",
        "all three host signals drive the stop"
    );
    let stop = body
        .split_once("for _signal in signals.forever() {")
        .expect("the watcher loop")
        .1
        .split_once('}')
        .expect("the loop closes")
        .0;
    let dense: String = stop
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        dense, "run_exit_stop();",
        "each signal runs the stop and nothing else: {dense}"
    );

    // `run_exit_stop`'s own body: the bounded stop, then the process ends
    // without dropping the runtime.
    let wrapper = src
        .split_once("fn run_exit_stop() {")
        .expect("the exit stop wrapper exists")
        .1
        .split_once("ONCE.call_once(|| {")
        .expect("the stop runs once")
        .1
        .split_once("});")
        .expect("the once body closes")
        .0;
    let dense: String = wrapper
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        dense, "stop_all_at_exit();std::process::exit(0);",
        "the exit stop runs the bounded stop then ends the process: {dense}"
    );

    // The serve path installs the handler; a serve that never did would
    // leave every delegate to the host's SIGKILL.
    src.split_once("if let Err(e) = install_exit_stop() {")
        .expect("the serve path installs the exit stop");
}

// ── exit stop: fast TERM, blocking stop, cap ────────────────────────────────

/// The fast TERM is the exit handler's, not the supervision loop's: the loop's
/// tick is parked on the test hold, so it cannot check the flag, and a TERM
/// that still lands in the shim's log can only be the handler's own. The stop
/// waits out the handler's bound with the loop parked, then the release lets
/// the loop land the record.
#[cfg(unix)]
#[test]
fn the_exit_stops_fast_term_is_not_the_loops() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("fast-term-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("fast-term-hold.log");
    fake.set_signal_hold(&hold);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    // Park the loop's next tick and wait on its ack, never on a guessed
    // schedule: once the ack lands the loop can no longer check the
    // host-exit flag, so whatever TERM still lands is the handler's fast
    // TERM. A starved loop thread on a loaded box must not slip a stop past
    // the hold.
    let (release, parked) = super::arm_tick_hold();
    parked
        .recv_timeout(Duration::from_secs(5))
        .expect("the loop parked on the hold");
    stop_all_at_exit();
    // The shim's TERM trap writes asynchronously; poll for the line while the
    // loop stays parked, bounded from the handler's own wait, so a delayed
    // write on a loaded box never reds a correct build.
    let deadline = std::time::Instant::now() + super::EXIT_STOP_WAIT * 8;
    let log = loop {
        let log = std::fs::read_to_string(&hold).unwrap_or_default();
        if log.lines().any(|l| l == "TERM") || std::time::Instant::now() >= deadline {
            break log;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let fast_term = log.lines().any(|l| l == "TERM");
    drop(release);

    // The resumed loop lands the record, polled the way the stop tests poll.
    let after = wait_for_stopped_record(&job_id);
    assert!(after.stopped, "the record reads stopped");
    assert!(
        fast_term,
        "a TERM arrived while the loop was parked; only the handler could have sent it: {log}"
    );
    assert_process_gone(grandchild_pid);
}

/// A blocking delegate in flight through the real spawn path: the caller's
/// join thread (its own runtime, so the join still waits while a test drives
/// the stop), the job id its mint resolved, and the pinned handle the spawn
/// stamped. Polled, never assumed: the record is a second write after the
/// spawn.
#[cfg(unix)]
struct BlockingRun {
    caller: std::thread::JoinHandle<serde_json::Value>,
    job_id: String,
    pinned: String,
}

#[cfg(unix)]
fn launch_blocking_run(profile: &str, host_session: Option<String>) -> BlockingRun {
    let mint = super::MintSpec {
        origin: super::DelegateOrigin {
            host_session,
            ..super::DelegateOrigin::default()
        },
        ..mint_spec(profile)
    };
    let handoff = super::Handoff::blocking(mint);
    let caller = std::thread::spawn({
        let handoff = std::sync::Arc::clone(&handoff);
        let profile = profile.to_string();
        move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("caller runtime");
            rt.block_on(async move {
                let handle = super::spawn_delegate(
                    profile,
                    super::BackgroundOpts {
                        prompt: std::sync::Arc::from("hello"),
                        model: None,
                        cwd: None,
                        env: HashMap::new(),
                        extra_args: Vec::new(),
                        resume: None,
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result_file: false,
                        isolation: Isolation::Shared,
                        depth: 0,
                    },
                    handoff,
                    None,
                );
                handle.await.expect("the task's join resolves")
            })
        }
    });
    for _ in 0..50 {
        let spec = handoff.spec();
        let record = spec.as_ref().and_then(|spec| {
            jobs::list(now_ms())
                .into_iter()
                .find(|j| j.record.job_id == spec.job_id)
                .map(|j| j.record)
        });
        if let (Some(spec), Some(record)) = (spec, record)
            && let Some(pinned) = record.session_id.clone()
        {
            return BlockingRun {
                caller,
                job_id: spec.job_id,
                pinned,
            };
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the blocking run never minted a live record with the pinned handle");
}

/// A BLOCKING delegate stopped at `/exit` leaves a `stopped` record with the
/// pinned session id — the caller holding the join dies with the process, so
/// the envelope must land on disk, never vanish with the liveness record —
/// and the resumed session's note names it.
#[cfg(unix)]
#[test]
fn a_blocking_run_stopped_at_exit_lands_a_stopped_record() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("block-stop-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("block-stop-hold.log");
    fake.set_signal_hold(&hold);
    let host_session = format!("b1-host-{}", std::process::id());
    let BlockingRun {
        caller,
        job_id,
        pinned,
    } = launch_blocking_run(&profile, Some(host_session.clone()));
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    stop_all_at_exit();

    // Polled like every sibling: the stop returns on its bound as well as on
    // the finalize, so a single read races the record write on a loaded box.
    let after = wait_for_stopped_record(&job_id);
    assert_eq!(after.state, jobs::JobState::Done);
    assert!(after.stopped, "the record reads stopped");
    assert_finalized_not_swept(&after);
    assert_eq!(
        after.session_id.as_deref(),
        Some(pinned.as_str()),
        "the resume handle is the pinned one"
    );

    // The resumed session's note names it, exactly like a background one.
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegate");
    assert_eq!(
        note,
        format!(
            "clauth note: a delegate this session started was stopped when the session exited: `{job_id}` on `{profile}`. `delegate` with `session_id: \"{pinned}\"` and `profiles: [\"{profile}\"]` resumes it."
        )
    );

    // The awaiting caller still received its envelope through the join.
    let envelope = caller.join().expect("the caller's join resolves");
    assert_eq!(
        envelope.get("stopped").and_then(serde_json::Value::as_str),
        Some("host_exit"),
        "the join carries the stopped envelope: {envelope}"
    );

    let log = std::fs::read_to_string(&hold).unwrap_or_default();
    assert!(
        log.lines().any(|l| l == "TERM"),
        "the group got the SIGTERM: {log}"
    );
    assert_process_gone(grandchild_pid);
}

/// A promote whose liveness source is already gone (a racing hand-off renamed
/// it first) keeps the collectable record on disk rather than minting a fresh
/// one without the session id the sweep needs to convert it.
#[test]
fn a_promote_with_no_liveness_source_keeps_the_collectable_record() {
    let _home = HomeSandbox::new();
    let started_at = now_ms().saturating_sub(60_000);
    let job_id = jobs::new_job_id(started_at);
    let spec = dead_owner_spec(&job_id, "work", started_at, jobs::RecordKind::Collectable);
    jobs::write_heartbeat_with_session(&spec, started_at, "half", Some("sid-kept")).unwrap();

    jobs::promote(&spec).unwrap();

    assert_eq!(
        jobs::read(&job_id).and_then(|record| record.session_id),
        Some("sid-kept".to_string()),
        "the promote overwrote the collectable record and dropped its session id"
    );
}

/// A process death between the blocking stop's record rename and its done
/// write leaves a record the next server's sweep converts: the arm PROMOTES
/// the liveness record (the atomic rename `hand_off` crosses on) before
/// writing the done one, so neither side of the window is an id with nothing
/// on disk — the failure mode a remove followed by a write has.
#[cfg(unix)]
#[test]
fn a_blocking_stop_interrupted_after_promote_leaves_a_sweep_convertible_record() {
    /// Disarms the seam even on a panicking leg, so a red can never leave
    /// another run's finalize eating this test's armed flag.
    struct DisarmAfterPromote;
    impl Drop for DisarmAfterPromote {
        fn drop(&mut self) {
            super::DIE_AFTER_PROMOTE.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("block-crash-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("block-crash-hold.log");
    fake.set_signal_hold(&hold);
    let BlockingRun {
        caller,
        job_id,
        pinned,
    } = launch_blocking_run(&profile, None);
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    super::DIE_AFTER_PROMOTE.store(true, std::sync::atomic::Ordering::SeqCst);
    let _disarm = DisarmAfterPromote;
    stop_all_at_exit();

    // The stop returns because the finalize's guard left the registry, which
    // happens after the promote and before the done write: what is on disk
    // here is exactly a death in that window.
    // `stop_all_at_exit` also returns on its own bound, possibly before the
    // finalize reached the promote, so the record is polled for.
    let bound = super::EXIT_STOP_WAIT * 16;
    let started = std::time::Instant::now();
    let left = loop {
        if let Some(record) = jobs::read(&job_id) {
            break record;
        }
        assert!(
            started.elapsed() < bound,
            "the interrupted stop left no record inside {}ms",
            bound.as_millis()
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        left.state,
        jobs::JobState::Running,
        "the done write never ran"
    );
    assert!(left.envelope.is_none(), "no envelope landed");
    assert_eq!(
        left.session_id.as_deref(),
        Some(pinned.as_str()),
        "the resume handle survives the window"
    );

    // Pose the process death the seam stands in for, then run the sweep the
    // next server would: the collectable running record converts to the
    // stopped tombstone, it is never reaped.
    let now = now_ms();
    let path = jobs::jobs_dir().unwrap().join(format!("{job_id}.json"));
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("the promoted record")).unwrap();
    record["owner_pid"] = serde_json::json!(DEAD_SERVER_PID);
    record["owner_started_at"] = serde_json::json!(1);
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    jobs::gc(now);

    let converted = jobs::read(&job_id).expect("the sweep converts, never reaps");
    assert_eq!(converted.state, jobs::JobState::Done);
    assert!(converted.stopped, "the tombstone reads stopped");
    assert_eq!(
        converted.session_id.as_deref(),
        Some(pinned.as_str()),
        "the conversion keeps the resume handle"
    );

    // The test's caller does not die with a process; the seam only stopped
    // the finalize's disk side, so the join still resolves.
    let _ = caller.join().expect("the caller's join resolves");
    assert_process_gone(grandchild_pid);
}

/// A descendant that ignores the SIGTERM (a backgrounded shell job's shape)
/// survives it, so the group SIGKILL after the grace must fire whether or not
/// the leader already exited — after a cancel and after an exit stop alike.
#[cfg(unix)]
#[test]
fn a_term_ignoring_grandchild_is_killed_after_a_cancel_and_an_exit_stop() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("term-ignore-{}", std::process::id());
    register_delegate_profile(&profile);
    fake.set_term_ignoring_grandchild();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");

    let cancel_hold = _home.home().join("ti-cancel-hold.log");
    fake.set_signal_hold(&cancel_hold);
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, grandchild_c) = wait_for_hold(&cancel_hold);
    assert!(cancel_job(&job_id), "the id is held");
    assert_process_gone(grandchild_c);

    let exit_hold = _home.home().join("ti-exit-hold.log");
    fake.set_signal_hold(&exit_hold);
    let exit_job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin::default(),
    );
    let (_shim_pid, grandchild_e) = wait_for_hold(&exit_hold);
    // The drain is NOT asserted here: the loop's own stop spends the whole
    // group grace on the TERM-ignoring member before the finalize, which can
    // outrun the stop's wait under a full-suite load — the kill
    // this test pins still lands, and the record it lands is the finalize's
    // own write.
    stop_all_at_exit();
    assert_process_gone(grandchild_e);
    let after = wait_for_stopped_record(&exit_job_id);
    assert_finalized_not_swept(&after);
}

/// The exit stop's fast TERM verifies the recorded pid before signalling: a
/// registered pid whose start token does not match names a different process
/// (the reap-to-finalize reuse window) and must survive the stop untouched.
#[cfg(unix)]
#[test]
fn the_exit_stop_spares_a_registered_pid_whose_start_token_mismatches() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let mut other = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn unrelated sleep");
    let flag = std::sync::Arc::new(super::StopFlag {
        child_pid: std::sync::atomic::AtomicU32::new(other.id()),
        child_start_token: std::sync::OnceLock::from("not-this-process".to_string()),
        ..super::StopFlag::default()
    });
    let _guard = super::CancelGuard::register("d-unrelated-0", flag);

    stop_all_at_exit();

    // The verdict, then the cleanup, then the assert: a red must not leak the
    // 600 s sleep this test spawned.
    let alive = process_alive(other.id());
    let _ = other.kill();
    let _ = other.wait();
    assert!(
        alive,
        "a registered pid that does not name the spawned child is left alone"
    );
}

/// The owner-gone twin of `the_conversion_never_overwrites_a_finished_result`:
/// the NEW conversion arm's guard (a dead owner's stale liveness leftover must
/// not overwrite a finished collectable result) is what this drives, where the
/// frozen test's ownerless seed only reaches the old branch.
#[test]
fn the_owner_gone_conversion_never_overwrites_a_finished_result() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let ancient = now - 10 * jobs::RUNNING_TTL_MS;
    let id = jobs::new_job_id(ancient);
    jobs::write_heartbeat_with_session(
        &dead_owner_spec(&id, "work", ancient, jobs::RecordKind::Liveness),
        now - 5_000,
        "half",
        Some("sess-stale-owner"),
    )
    .unwrap();
    jobs::write_done_parts(
        &id,
        "work",
        ancient,
        None,
        None,
        false,
        serde_json::json!({"result": "kept"}),
    )
    .unwrap();

    jobs::gc_running_corpses(now);

    let kept = jobs::read(&id).expect("the finished result survives the sweep");
    assert_eq!(
        kept.envelope,
        Some(serde_json::json!({"result": "kept"})),
        "the envelope is not overwritten"
    );
    assert!(
        !kept.crashed && !kept.stopped,
        "the conversion did not clobber the finish"
    );
    assert!(
        !jobs::jobs_dir()
            .unwrap()
            .join(format!("{id}.live.json"))
            .exists(),
        "the stale liveness spelling is dropped",
    );
}

/// A `RunningSpec` owned by a dead server (a marker pid nothing holds), the
/// shape a session's `/exit` leaves when Claude Code kills `clauth mcp`.
fn dead_owner_spec(
    job_id: &str,
    profile: &str,
    started_at: u64,
    kind: jobs::RecordKind,
) -> jobs::RunningSpec {
    jobs::RunningSpec {
        job_id: job_id.to_string(),
        profile: profile.to_string(),
        started_at,
        recorded_at: started_at,
        timeout_secs: 0,
        idle_secs: Some(300),
        endpoint: None,
        provider: None,
        isolated: false,
        cwd: None,
        spawned_by: None,
        host_session: None,
        host_pid: 0,
        kind,
        owner_pid: DEAD_SERVER_PID,
        owner_started_at: 1,
    }
}

/// An isolated in-process stop whose rescue was SKIPPED (another live isolated
/// session holds a marker) is named not-resumable: the envelope still rides
/// the record, but the rescue moved nothing, so the pinned id names a
/// transcript that never reached the global store.
#[cfg(unix)]
#[test]
fn an_isolated_stop_whose_rescue_is_skipped_is_named_not_resumable() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("iso-skip-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("iso-skip-hold.log");
    fake.set_signal_hold(&hold);
    fake.set_transcript();
    let host_session = format!("m4-host-{}", std::process::id());
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Isolated,
        Vec::new(),
        super::DelegateOrigin {
            host_session: Some(host_session.clone()),
            ..super::DelegateOrigin::default()
        },
    );
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    // Pose another live isolated session: a flock-held marker beside the
    // run's own, which is exactly what makes `rescue_teardown` skip.
    let sessions = isolate_sessions_dir(&profile);
    let marker = std::fs::File::create(sessions.join("peer-marker")).expect("peer marker");
    marker.try_lock().expect("the peer holds its marker");

    let before = wait_for_stamped_record(&job_id);
    let pinned = before.session_id.clone().expect("pinned handle");

    stop_all_at_exit();

    let after = wait_for_stopped_record(&job_id);
    assert!(after.stopped, "the record reads stopped");
    assert!(after.isolated, "the isolation flag survives");
    assert!(
        after.envelope.is_some(),
        "the salvage envelope rides the record"
    );

    // The note names the run not-resumable: the envelope's presence is not
    // the rescue's verdict.
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegate");
    assert_eq!(
        note,
        format!(
            "clauth note: an isolated delegate this session started was stopped when the session exited and cannot be resumed: `{job_id}` on `{profile}`. `monitor` with its job_id shows what it wrote before it stopped."
        )
    );

    // And the transcript never reached the global store.
    let rescued = crate::profile::claude_dir()
        .expect("global claude dir")
        .join("projects")
        .join("-fake-cwd")
        .join(format!("{pinned}.jsonl"));
    assert!(
        !rescued.exists(),
        "the rescue was skipped, the transcript stayed in the throwaway tree"
    );
    assert_process_gone(grandchild_pid);
}

/// The isolated run's live-sessions dir, found by scan: the pair keyed
/// `sessions-isolated-<sid>` under the profile, whose own marker is flock-held
/// by the live run.
#[cfg(unix)]
fn isolate_sessions_dir(profile: &str) -> std::path::PathBuf {
    let dir = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("profiles")
        .join(profile);
    let found = std::fs::read_dir(&dir)
        .expect("profile dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("sessions-isolated"))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        found.len(),
        1,
        "exactly one isolated sessions dir: {found:?}"
    );
    found.into_iter().next().expect("the isolated sessions dir")
}

/// The stdin-EOF exit path runs the same bounded stop the signal path runs:
/// `run_server`'s transport wait returning without a signal is the one trigger
/// the handler cannot cover, and skipping it would drop the runtime onto the
/// detached blocking tasks with no caller left. The wait's RESULT is bound, not
/// `?`-ed: on unix the stop runs and ends the process before the error is ever
/// read, and windows runs no stop. Pinned over the source, since the stdio
/// transport cannot be driven in-process.
#[test]
fn the_stdin_eof_path_runs_the_same_bounded_stop() {
    let src = include_str!("../../src/mcp/mod.rs");
    let tail = src
        .split_once("let waited = service.waiting().await;")
        .expect("the serve loop waits on the transport")
        .1
        .split_once("Ok(())")
        .expect("run_server's tail closes")
        .0;
    let dense: String = tail
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(
        dense,
        "#[cfg(unix)]{ifletErr(e)=&waited{logline!(\"clauth:theMCPtransportfailed:{e}\");}run_exit_stop();}waited?;",
        "EOF after the transport ends logs a failed transport, runs the exit stop, and never propagates: {dense}"
    );
}

/// The stopped note names at most ten delegates and counts the rest with the
/// result note's own clause, placed before the closing sentence. The isolated
/// not-resumable sentences count toward the same cap.
#[test]
fn past_ten_stopped_delegates_the_rest_are_counted() {
    let _home = HomeSandbox::new();
    let session = format!("c1-host-{}", std::process::id());
    let now = now_ms();
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..11u64 {
        let record = serde_json::json!({
            "job_id": format!("d-stop-{i:02}"),
            "profile": "D1",
            "state": "done",
            "started_at": now - 60_000 - i,
            "done_at": now - 1_000 - i,
            "stopped": true,
            "session_id": format!("sid-{i:02}"),
            "host_session": session,
        });
        std::fs::write(
            dir.join(format!("d-stop-{i:02}.json")),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }

    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegates");
    assert_eq!(
        note,
        "clauth note: delegates this session started were stopped when the session exited: `d-stop-00` on `D1` (`session_id: \"sid-00\"`), `d-stop-01` on `D1` (`session_id: \"sid-01\"`), `d-stop-02` on `D1` (`session_id: \"sid-02\"`), `d-stop-03` on `D1` (`session_id: \"sid-03\"`), `d-stop-04` on `D1` (`session_id: \"sid-04\"`), `d-stop-05` on `D1` (`session_id: \"sid-05\"`), `d-stop-06` on `D1` (`session_id: \"sid-06\"`), `d-stop-07` on `D1` (`session_id: \"sid-07\"`), `d-stop-08` on `D1` (`session_id: \"sid-08\"`), `d-stop-09` on `D1` (`session_id: \"sid-09\"`), and 1 more (`clauth jobs` lists them). `delegate` with a `session_id` and its `profiles` resumes one."
    );
}

/// One `stopped` record the stopped note names: done on disk with the stop's
/// flag, its host session, and a session id (the note skips a record without
/// one). An isolated leg carries no envelope — the sweep tombstone's shape, so
/// its rescue verdict reads false.
fn seed_named_stop(now: u64, host_session: &str, index: u64, isolated: bool) {
    let dir = jobs::jobs_dir().expect("jobs dir");
    std::fs::create_dir_all(&dir).expect("jobs dir");
    let record = serde_json::json!({
        "job_id": format!("d-cap-{index:02}"),
        "profile": "D1",
        "state": "done",
        "started_at": now - 60_000 - index,
        "done_at": now - 1_000 - index,
        "stopped": true,
        "isolated": isolated,
        "session_id": format!("sid-{index:02}"),
        "host_session": host_session,
    });
    std::fs::write(
        dir.join(format!("d-cap-{index:02}.json")),
        serde_json::to_vec(&record).expect("serialize record"),
    )
    .expect("write record");
}

/// The cap's isolated half: a fan-out mixing resumable and isolated legs names
/// ten across both shapes and counts the rest on the LAST named sentence — the
/// last isolated one here, per the result note's placement.
#[test]
fn a_mixed_stopped_note_caps_the_isolated_legs_too() {
    let _home = HomeSandbox::new();
    let session = format!("cap-mix-{}", std::process::id());
    let now = now_ms();
    for index in 0..7u64 {
        seed_named_stop(now, &session, index, false);
    }
    for index in 7..12u64 {
        seed_named_stop(now, &session, index, true);
    }

    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegates");
    assert_eq!(
        note,
        "clauth note: delegates this session started were stopped when the session exited: `d-cap-00` on `D1` (`session_id: \"sid-00\"`), `d-cap-01` on `D1` (`session_id: \"sid-01\"`), `d-cap-02` on `D1` (`session_id: \"sid-02\"`), `d-cap-03` on `D1` (`session_id: \"sid-03\"`), `d-cap-04` on `D1` (`session_id: \"sid-04\"`), `d-cap-05` on `D1` (`session_id: \"sid-05\"`), `d-cap-06` on `D1` (`session_id: \"sid-06\"`). `delegate` with a `session_id` and its `profiles` resumes one.\n\nclauth note: an isolated delegate this session started was stopped when the session exited and cannot be resumed: `d-cap-07` on `D1`. `monitor` with its job_id shows what it wrote before it stopped.\n\nclauth note: an isolated delegate this session started was stopped when the session exited and cannot be resumed: `d-cap-08` on `D1`. `monitor` with its job_id shows what it wrote before it stopped.\n\nclauth note: an isolated delegate this session started was stopped when the session exited and cannot be resumed: `d-cap-09` on `D1`, and 2 more (`clauth jobs` lists them). `monitor` with its job_id shows what it wrote before it stopped."
    );
}

/// Eleven isolated, unrescued delegates: ten are named, the eleventh is
/// counted on the tenth isolated sentence.
#[test]
fn eleven_isolated_stopped_delegates_cap_at_ten() {
    let _home = HomeSandbox::new();
    let session = format!("cap-iso-{}", std::process::id());
    let now = now_ms();
    for index in 0..11u64 {
        seed_named_stop(now, &session, index, true);
    }

    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the note names the stopped delegates");
    let mut expected = String::new();
    for index in 0..10u64 {
        if index > 0 {
            expected.push_str("\n\n");
        }
        let clause = if index == 9 {
            ", and 1 more (`clauth jobs` lists them)"
        } else {
            ""
        };
        expected.push_str(&format!(
            "clauth note: an isolated delegate this session started was stopped when the session exited and cannot be resumed: `d-cap-{index:02}` on `D1`{clause}. `monitor` with its job_id shows what it wrote before it stopped."
        ));
    }
    assert_eq!(note, expected);
}

/// The isolated arm of the stopped collect copy: a collected stopped tombstone
/// of an isolated run answers the cannot-be-resumed copy and never names the
/// handle, exactly like the crashed tombstone's split.
#[test]
fn a_collected_stopped_tombstone_renders_the_isolated_copy() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let id = jobs::new_job_id(now - 60_000);
    // The conversion itself is the seed's writer: a stopped tombstone for an
    // ISOLATED run, the bytes the sweep really produces.
    let spec = jobs::RunningSpec {
        isolated: true,
        ..dead_owner_spec(&id, "work", now - 60_000, jobs::RecordKind::Collectable)
    };
    jobs::write_heartbeat_with_session(&spec, now - 5_000, "half", Some("sess-stop-iso-9"))
        .unwrap();
    jobs::gc_running_corpses(now);

    let result = call_monitor(&id);
    assert_eq!(result.is_error, Some(true), "a stopped run is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} was stopped when its session exited and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ),
        "the isolated stopped copy ships, raw: {text}"
    );
    assert!(
        !text.contains("resumable from its session id"),
        "the resumable promise is the shared arm's alone: {text}"
    );
}

/// An isolated stop whose rescue was skipped renders no resume offer in the
/// listing: the row carries `resumable: false` and the prose line names
/// nothing to resume, so the listing and the hook note cannot disagree about
/// one record.
#[test]
fn the_listing_names_an_unrescued_isolated_stop_not_resumable() {
    let _home = HomeSandbox::new();
    let now = now_ms();
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("d-unrescued.json"),
        serde_json::to_vec(&serde_json::json!({
            "job_id": "d-unrescued",
            "profile": "D1",
            "state": "done",
            "started_at": now - 65_000,
            "done_at": now - 5_000,
            "stopped": true,
            "isolated": true,
            "session_id": "sid-iso-unrescued",
            "envelope": {
                "profile": "D1",
                "is_error": true,
                "result": "delegate stopped when the session exited, after 0s",
                "stopped": "host_exit",
                "transcript_rescued": false,
                "session_id": "sid-iso-unrescued",
            },
        }))
        .unwrap(),
    )
    .unwrap();

    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let row = payload["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-unrescued"))
        .expect("the stopped row is listed");
    assert_eq!(
        row["resumable"],
        serde_json::json!(false),
        "the row's resume verdict is the record's own: {row}"
    );
    assert_eq!(
        render::monitor_state_prose(&payload),
        "delegates clauth holds:\n  job `d-unrescued` stopped on `D1`, stopped 5s ago",
        "an unrescued isolated stop is never offered a resume"
    );
}

/// The collect copy reads the same resume verdict: an in-process isolated
/// stop whose rescue was skipped (the salvage envelope still rides the
/// record, text included) answers the cannot-be-resumed copy instead of the
/// envelope's "pick the run back up", which would promise a resume the
/// transcript cannot honour. The text the run had written survives.
#[test]
fn a_collected_unrescued_isolated_stop_renders_no_resume_offer() {
    let _home = HomeSandbox::new();
    let now = 10_000_000_000u64;
    let id = jobs::new_job_id(now - 60_000);
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec(&serde_json::json!({
            "job_id": id,
            "profile": "work",
            "state": "done",
            "started_at": now - 60_000,
            "done_at": now - 5_000,
            "stopped": true,
            "isolated": true,
            "session_id": "sess-iso-unrescued",
            "envelope": {
                "profile": "work",
                "is_error": true,
                "result": "delegate stopped when the session exited, after 0s. the text it had written is in `partial_result`. pick the run back up with `session_id: \"<session_id>\"`",
                "partial_result": "half a thought",
                "stopped": "host_exit",
                "transcript_rescued": false,
                "session_id": "sess-iso-unrescued",
            },
        }))
        .unwrap(),
    )
    .unwrap();

    // The fold's payload: the stop copy replaces the false resume promise,
    // and the text the run had written still rides the payload for the paths
    // that deliver it (the batch's result file).
    let record = jobs::read(&id).expect("the record is on disk");
    let (payload, is_error) = fold_done_envelope(&record, DigestMode::Skip);
    assert!(is_error, "a stopped run is a tool error");
    assert_eq!(
        payload["result"],
        serde_json::json!(format!(
            "job {id} was stopped when its session exited and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        )),
        "the folded copy is the record's own verdict: {payload}"
    );
    assert_eq!(
        payload["partial_result"],
        serde_json::json!("half a thought"),
        "the partial text survives the stop copy: {payload}"
    );
    assert!(
        payload.get("session_id").is_none(),
        "no handle rides the refusal: {payload}"
    );

    let result = call_monitor(&id);
    assert_eq!(result.is_error, Some(true), "a stopped run is a tool error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    assert_eq!(
        text,
        format!(
            "job {id} was stopped when its session exited and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed.; \
             partial result: half a thought"
        ),
        "the collect copy is the record's own verdict, never the salvage promise, and the salvage text rides it: {text}"
    );
}

/// A dead server's corpse whose recorded child is still spending reads
/// `orphaned`, never `stopped`, until the child is gone: the resume note and
/// the listing both follow the one classification, so a live transcript is
/// never offered for a resume. Once the child dies, the same record reads
/// `stopped` with its handle.
#[cfg(unix)]
#[test]
fn a_dead_servers_corpse_with_a_live_child_reads_orphaned_until_the_child_dies() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let now = now_ms();
    let host_session = format!("f3-host-{}", std::process::id());
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    let mut child = std::process::Command::new("sleep")
        .args(["600"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn sleep");
    let token = crate::daemon::gateway::process_start_time(child.id()).expect("start token");
    let record = serde_json::json!({
        "job_id": "d-f3live-0",
        "profile": "D1",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "host_session": host_session,
        "session_id": "sess-f3-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": child.id(),
        "child_start_token": token,
    });
    std::fs::write(
        dir.join("d-f3live-0.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session.clone(),
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    });
    let named_while_alive = note.is_some();
    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let state_while_alive = payload["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-f3live-0"))
        .and_then(|r| r["state"].as_str())
        .map(str::to_string)
        .expect("the corpse is listed");
    let prose_while_alive = render::monitor_state_prose(&payload);
    // The verdicts, then the cleanup, then the assert: a red must not leak
    // this test's own 600 s sleep.
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        !named_while_alive,
        "a live child's corpse is not a stop to name: {note:?}"
    );
    assert_eq!(
        state_while_alive, "orphaned",
        "the listing reads orphaned while the child lives: {payload}"
    );
    assert_eq!(
        prose_while_alive,
        "delegates clauth holds:\n  job `d-f3live-0` orphaned on `D1`, last seen 5s ago",
        "an orphaned row whose child is still writing the transcript offers no resume: {prose_while_alive}"
    );

    // The child gone, the same bytes read `stopped` — no sweep needed, the
    // classification is the record's own.
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the corpse now reads stopped");
    assert_eq!(
        note,
        "clauth note: a delegate this session started was stopped when the session exited: `d-f3live-0` on `D1`. `delegate` with `session_id: \"sess-f3-0\"` and `profiles: [\"D1\"]` resumes it."
    );
    let mut payload = serde_json::json!({});
    fold_jobs_listing(&mut payload, now);
    let state = payload["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"].as_str() == Some("d-f3live-0"))
        .and_then(|r| r["state"].as_str())
        .expect("the corpse is still listed");
    assert_eq!(state, "stopped", "the listing follows the classification");
    assert_eq!(
        render::monitor_state_prose(&payload),
        "delegates clauth holds:\n  job `d-f3live-0` stopped on `D1`; resume with session id `sess-f3-0`, stopped 5s ago",
        "the stopped row's own verdict offers the handle: {payload}"
    );
}

/// The backstop's kill never blocks the stdio server's runtime: the reader
/// sweep a `monitor` call triggers sends no signal and spends no grace, so a
/// corpse whose recorded child still runs is left for the startup sweep (the
/// full scope, which runs on its own thread). Measured against a
/// TERM-ignoring leader: the old reader path slept the whole grace on it.
#[cfg(unix)]
#[test]
fn the_reader_sweep_never_blocks_on_the_backstop_kill() {
    use std::os::unix::process::CommandExt;

    let _home = HomeSandbox::new();
    let now = now_ms();
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    let ready = _home.home().join("f5-ready");
    let mut child = std::process::Command::new("sh")
        .args([
            "-c",
            "trap '' TERM; : > \"$1\"; sleep 600",
            "sh",
            ready.to_str().expect("ready path"),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn TERM-ignoring leader");
    for _ in 0..200 {
        if ready.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "the leader installed its TERM trap");
    let token = crate::daemon::gateway::process_start_time(child.id()).expect("start token");
    let record = serde_json::json!({
        "job_id": "d-f5live-0",
        "profile": "work",
        "state": "running",
        "started_at": now - 60_000,
        "recorded_at": now - 60_000,
        "last_output_at": now - 5_000,
        "session_id": "sess-f5-0",
        "owner_pid": DEAD_SERVER_PID,
        "owner_started_at": 1,
        "child_pid": child.id(),
        "child_start_token": token,
    });
    std::fs::write(
        dir.join("d-f5live-0.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let walks_before = jobs::tag_walk_count();
    let started = std::time::Instant::now();
    jobs::gc_running_corpses(now);
    let reader_took = started.elapsed();
    let walks_after = jobs::tag_walk_count();
    assert_eq!(
        walks_before, walks_after,
        "the child-alive arm short-circuits before the tag walk: the reader ran no process enumeration"
    );

    // The verdicts are captured before the startup sweep, which then owns the
    // kill: the verdict asserts below run after it, so a verdict red cannot
    // leave this test's own 600 s sleep behind, and the sweep's kill is pinned
    // here rather than performed by the test.
    let child_alive = process_alive(child.id());
    let still_running = jobs::read("d-f5live-0")
        .map(|r| r.state == jobs::JobState::Running)
        .unwrap_or(false);
    // The startup sweep (the full scope) stops the child and converts.
    jobs::gc(now);
    assert_process_gone(child.id());
    let _ = child.wait();
    assert!(
        reader_took < jobs::GROUP_STOP_GRACE,
        "the reader sweep must not spend the backstop's grace on the server's runtime: {reader_took:?}"
    );
    assert!(
        child_alive,
        "the reader sweep sends no signal: the startup sweep owns the kill"
    );
    assert!(
        still_running,
        "a corpse with a live child is left for the startup sweep, never converted while its transcript is being written"
    );

    let converted = jobs::read("d-f5live-0").expect("the startup sweep converts the corpse");
    assert_eq!(converted.state, jobs::JobState::Done);
    assert!(converted.stopped, "the tombstone reads stopped");
    assert_eq!(
        converted.session_id.as_deref(),
        Some("sess-f5-0"),
        "the conversion keeps the resume handle"
    );
}

/// A host exit that lands in the pre-spawn window stops the run, never
/// cancels it: the stop arm sits above the cancel guard (the same flag makes
/// `is_cancelled` true, and the cause must not read as the caller's cancel).
/// No child ever existed, so the envelope carries no handle.
#[test]
fn a_host_exit_before_the_spawn_reads_stopped_not_cancelled() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".claude")).expect("stage ~/.claude");
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "work".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // The real abandonment path, as the cancel twin: nothing spawned, so
    // nothing is handed off, and the host-exit cause rides the same flag the
    // stop's entry point sets.
    let handoff = super::Handoff::blocking(mint_spec("work"));
    assert!(
        matches!(handoff.hand_off(), super::Abandoned::Kept),
        "fixture control: nothing spawned, so nothing is handed off"
    );
    handoff
        .cancel
        .host_exit
        .store(true, std::sync::atomic::Ordering::Relaxed);

    let envelope = run_delegate(DelegateOpts {
        profile: "work",
        prompt: "hello",
        model: None,
        cwd: None,
        env: HashMap::new(),
        extra_args: Vec::new(),
        resume: None,
        subagent_type: None,
        allowed_tools: None,
        permission_mode: None,
        isolation: Isolation::Isolated,
        depth: 0,
        handoff: Some(std::sync::Arc::clone(&handoff)),
    })
    .expect("a stop is an envelope, never a transport error");

    assert_eq!(envelope["stopped"], serde_json::json!("host_exit"));
    assert!(
        envelope.get("cancelled").is_none(),
        "a host exit is not the caller's cancel: {envelope}"
    );
    assert_eq!(
        envelope["transcript_rescued"],
        serde_json::json!(false),
        "no child ran, so nothing was rescued: {envelope}"
    );
    let reason = envelope["result"].as_str().expect("reason");
    assert!(
        reason.contains("before it spawned") && reason.contains("was not spent"),
        "the fact the caller acts on is that nothing was billed: {reason}"
    );
    assert!(
        envelope.get("partial_result").is_none() && envelope.get("session_id").is_none(),
        "no child ran, so there is nothing to salvage: {envelope}"
    );
    assert!(
        job_files().is_empty(),
        "a pre-spawn stop mints nothing: {:?}",
        job_files()
    );
}

/// The exit generation: a run constructed BEFORE the exit stop — its flag
/// missed by the registry snapshot, or never registered at all — still reads
/// the host exit after `stop_all_at_exit`, and a run constructed AFTER reads
/// clean. A sticky bool would leak the exit into every later run in this
/// process (the threaded test fallback runs many tests in one); the
/// generation compared against the construction-time value keeps the exit to
/// the runs it stopped.
#[cfg(unix)]
#[test]
fn a_run_born_before_the_exit_reads_host_exit_and_one_born_after_reads_clean() {
    let _home = HomeSandbox::new();
    let before = super::Handoff::blocking(mint_spec("work"));
    assert!(!before.is_host_exit(), "fixture control: no exit yet");
    assert!(stop_all_at_exit(), "the registry drains");
    assert!(
        before.is_host_exit(),
        "a run the exit stop's snapshot missed reads the exit through the generation"
    );
    let after = super::Handoff::blocking(mint_spec("work"));
    assert!(
        !after.is_host_exit(),
        "a run born after the exit reads clean: the generation must not leak across tests"
    );
}

/// A `delegate` resume by a stopped record's session id takes the session:
/// the resume mint removes that stopped record, so a later compaction tells
/// only what is still unresumed, and a stopped record under another session
/// id stays.
#[cfg(unix)]
#[test]
fn a_resume_mint_removes_the_stopped_record_it_took() {
    let _home = HomeSandbox::new();
    let mut fake = crate::testutil::FakeClaude::new(&_home);
    let profile = format!("resume-mint-{}", std::process::id());
    register_delegate_profile(&profile);
    let hold = _home.home().join("f4-hold.log");
    fake.set_signal_hold(&hold);
    let host_session = format!("f4-host-{}", std::process::id());
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let job_id = launch_held_delegate(
        &rt,
        &profile,
        Isolation::Shared,
        Vec::new(),
        super::DelegateOrigin {
            host_session: Some(host_session.clone()),
            ..super::DelegateOrigin::default()
        },
    );
    let (_shim_pid, grandchild_pid) = wait_for_hold(&hold);

    let before = wait_for_stamped_record(&job_id);
    let pinned = before.session_id.clone().expect("pinned handle");
    // The stop is bounded by construction: its loop ends at `EXIT_STOP_WAIT`
    // whether or not the registry emptied. A loaded box can starve a run's
    // finalize past that bound, which the record wait below covers; 2 s is
    // scheduling slack on the loop's last iteration, not a widened contract.
    let started = std::time::Instant::now();
    let _drained = stop_all_at_exit();
    assert!(
        started.elapsed() <= super::EXIT_STOP_WAIT + Duration::from_secs(2),
        "the stop returned after {:?}, past its own bound plus 2 s of scheduling slack",
        started.elapsed()
    );
    let after = wait_for_stopped_record(&job_id);
    assert!(after.stopped, "the record reads stopped");

    // A stopped record can still sit in the liveness spelling until the next
    // sweep converts it; the note names it, so the resume mint must remove the
    // spelling the record holds, not only the collectable one.
    let dir = jobs::jobs_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let live_path = dir.join("d-f4-live-0.live.json");
    std::fs::write(
        &live_path,
        serde_json::to_vec(&serde_json::json!({
            "job_id": "d-f4-live-0",
            "profile": profile,
            "state": "done",
            "started_at": now_ms() - 60_000,
            "done_at": now_ms() - 5_000,
            "stopped": true,
            "host_session": host_session,
            "session_id": pinned,
        }))
        .unwrap(),
    )
    .unwrap();

    // A second stopped record under another session id, the same host
    // session: the note names it before AND after the resume.
    seed_named_stop(now_ms(), &host_session, 42, false);

    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session.clone(),
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("both stopped records are named");
    assert!(
        note.contains(&job_id) && note.contains("d-f4-live-0") && note.contains("d-cap-42"),
        "the note names every stop before the resume: {note}"
    );

    // The transcript the resume resolves: the pinned id under a workspace
    // slug in the sandbox's global store, the shape `resolve_resume_workspace`
    // walks.
    let workspace = _home.home().join("w-f4");
    std::fs::create_dir_all(&workspace).expect("workspace dir");
    let slug = crate::profile::claude_dir()
        .expect("claude dir")
        .join("projects")
        .join("-w-f4");
    std::fs::create_dir_all(&slug).expect("projects dir");
    std::fs::write(
        slug.join(format!("{pinned}.jsonl")),
        format!(
            "{{\"type\":\"user\",\"cwd\":{},\"message\":{{\"content\":\"hi\"}}}}\n",
            serde_json::Value::String(workspace.to_string_lossy().into_owned())
        ),
    )
    .expect("transcript fixture");

    // The resume mint: a real delegate spawn with the pinned id. The hold
    // pin is cleared for this run (the first run's stop was its one use),
    // so the default shim exits at once; the fake's drop restores it.
    unsafe { std::env::remove_var("CLAUDE_SHIM_SIGNAL_HOLD") };
    let mint = super::MintSpec {
        // The resume's own start is the call's own mint instant in production;
        // the fixture's minute-old default would place it BEFORE the run this
        // resume takes, which is no shape the product can reach.
        started_at: now_ms(),
        origin: super::DelegateOrigin::default(),
        ..mint_spec(&profile)
    };
    let handoff = super::Handoff::blocking(mint);
    let caller = std::thread::spawn({
        let handoff = std::sync::Arc::clone(&handoff);
        let profile = profile.clone();
        let pinned = pinned.clone();
        move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("caller runtime");
            rt.block_on(async move {
                let handle = super::spawn_delegate(
                    profile,
                    super::BackgroundOpts {
                        prompt: std::sync::Arc::from("hello"),
                        model: None,
                        cwd: None,
                        env: HashMap::new(),
                        extra_args: Vec::new(),
                        resume: Some(pinned.clone()),
                        subagent_type: None,
                        allowed_tools: None,
                        permission_mode: None,
                        result_file: false,
                        isolation: Isolation::Shared,
                        depth: 0,
                    },
                    handoff,
                    None,
                );
                handle.await.expect("the task's join resolves")
            })
        }
    });
    caller.join().expect("the resume caller joins");

    assert!(
        jobs::read(&job_id).is_none(),
        "the resume mint removed the stopped record it took"
    );
    assert!(
        !live_path.exists(),
        "the resume mint removed the liveness-spelling stopped record it took"
    );
    let note = crate::hook_jobs::note(&crate::hook_note::Payload {
        event: "SessionStart".to_string(),
        session_id: host_session,
        agent_id: None,
        tool_name: None,
        source: Some("resume".to_string()),
        transcript: None,
    })
    .expect("the other stopped record is still named");
    assert_eq!(
        note,
        "clauth note: a delegate this session started was stopped when the session exited: `d-cap-42` on `D1`. `delegate` with `session_id: \"sid-42\"` and `profiles: [\"D1\"]` resumes it."
    );
    assert_process_gone(grandchild_pid);
}

/// A cancel ask on a stopped record is gone-server news, never "already
/// finished", whichever writer left it: the in-process finalize zeroes the
/// owner stamp as the server exits, and the sweep's tombstone names a dead
/// owner. Both are final records whose server is gone, so the cancel copy
/// cannot disagree with the stop copy about one record.
#[test]
fn cancelling_a_stopped_record_names_the_gone_server_like_the_tombstone() {
    let _home = HomeSandbox::new();
    let now = crate::usage::now_ms();

    // The in-process stop's own shape: `write_done` keeps the salvage envelope
    // and zeroes the owner stamp as the server exits.
    let in_process = "d-f12-stop-0";
    jobs::write_done_parts(
        in_process,
        "work",
        now - 60_000,
        None,
        None,
        false,
        serde_json::json!({
            "profile": "work",
            "is_error": true,
            "result": "delegate stopped when the session exited, after 0s",
            "stopped": "host_exit",
            "transcript_rescued": false,
            "session_id": "sess-f12-0",
        }),
    )
    .unwrap();
    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![in_process.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("`{in_process}` was started by a server that is gone."),
        "an ownerless stopped record is gone-server news, not a hedge: {text}"
    );

    // The sweep's tombstone, through the conversion that writes it: a dead
    // owner, no envelope.
    let tombstone = "d-f12-stop-1";
    let spec = dead_owner_spec(
        tombstone,
        "work",
        now - 60_000,
        jobs::RecordKind::Collectable,
    );
    jobs::write_heartbeat_with_session(&spec, now - 5_000, "half", Some("sess-f12-1")).unwrap();
    jobs::gc_running_corpses(now);
    let result = call_monitor_args(MonitorArgs {
        job_ids: Some(vec![tombstone.to_string()]),
        cancel: Some(true),
    });
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("reply text");
    let (note, _) = text
        .split_once('\n')
        .expect("the cancel note leads the reply");
    assert_eq!(
        note,
        format!("`{tombstone}` was started by a server that is gone."),
        "a swept stopped record is gone-server news, not a hedge: {text}"
    );
}
