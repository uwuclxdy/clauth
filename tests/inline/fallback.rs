//! Behaviour tests for the fallback-chain target picker (`next_auto_switch_target`).
//!
//! Tests stay hermetic: no filesystem I/O, no `switch_profile`. All scenarios
//! construct an in-memory `AppConfig` and assert on the walk's return value.
//!
//! Issue #8 follow-up: `Profile::last_resort` replaced the old `threshold >=
//! 100.0` sentinel as the chain-walk terminal-stop marker. Several scenarios
//! below deliberately mark a member `last_resort` at a threshold OTHER than
//! 100 to prove the two are now independent.

use crate::lockorder::RankedMutex;
use std::collections::HashMap;
use std::sync::Arc;

use super::*;
use crate::profile::{AppConfig, AppState, Profile, ProfileName, WalkOrder};
use crate::runtime::{Isolation, LaunchTransport};
use crate::usage::{
    PlanInfo, PlanTier, SpendInfo, UsageInfo, UsageStore, UsageWindow, epoch_secs_to_iso,
    now_epoch_secs,
};
use chrono::Weekday;

/// ISO reset an hour ahead — a live 5h window.
fn live_reset() -> String {
    epoch_secs_to_iso(now_epoch_secs() + 3600)
}

/// ISO reset an hour ago — a lapsed 5h window.
fn expired_reset() -> String {
    epoch_secs_to_iso(now_epoch_secs() - 3600)
}

fn window(utilization: f64, resets_at: Option<String>) -> UsageWindow {
    UsageWindow {
        utilization,
        resets_at,
    }
}

fn usage_info(five_hour: Option<UsageWindow>) -> UsageInfo {
    UsageInfo {
        five_hour,
        ..UsageInfo::default()
    }
}

/// A canceled account: its `/profile` dropped to Free with a `canceled` status,
/// yet its cached 5h window still reads as idle headroom (5%) — the exact shape
/// that made a dead account look like a prime rotation target.
fn canceled_usage() -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(5.0, Some(live_reset()))),
        plan: Some(PlanInfo {
            tier: PlanTier::Free,
            plan_display_name: None,
            subscription_status: Some("canceled".to_string()),
            codex_plan: None,
            email: None,
        }),
        ..UsageInfo::default()
    }
}

/// The auto-decision gap handle disarms its slot on drop: arm, drop without
/// the actor firing, re-arm — the second arm works. A panicking test that
/// armed the gap must not strand the seam for the next one.
#[test]
fn a_dropped_unfired_gap_leaves_the_next_arm_working() {
    let _home = crate::testutil::HomeSandbox::new();
    {
        let _gap = crate::fallback::install_auto_decision_gap();
        // dropped here, before any decision actor reaches the gap
    }
    let _gap = crate::fallback::install_auto_decision_gap();
}

/// A scenario profile plus its readings, carried beside it.
struct Fixture {
    profile: Profile,
    usage: Option<UsageInfo>,
    fresh: bool,
    status: Option<FetchStatus>,
}

fn profile_with_usage(name: &str, threshold: Option<f64>, usage: Option<UsageInfo>) -> Fixture {
    use std::collections::BTreeMap;
    Fixture {
        profile: Profile {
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
            fallback_threshold: threshold,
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
            credentials: Some(crate::testutil::oauth_pair(name)),
            has_long_lived_sidecar: false,
            unreadable_credentials_store: None,
            setup_token_digest: None,
            provider: None,
            typed_endpoint: Default::default(),
            proxy: None,
            has_unreadable_proxy_record: false,
        },
        usage,
        fresh: false,
        status: None,
    }
}

/// Profile whose 5h window is live (future reset) at the given utilization —
/// the exhaustion predicates only trust a live window.
fn profile_with_util(name: &str, threshold: Option<f64>, utilization: Option<f64>) -> Fixture {
    profile_with_usage(
        name,
        threshold,
        utilization.map(|u| usage_info(Some(window(u, Some(live_reset()))))),
    )
}

/// Marks a profile as the chain's last resort (`Profile::last_resort = true`).
/// A separate wrapper — rather than threading a bool through every helper —
/// so call sites read as "this member is the sink" instead of inferring it
/// from an incidental threshold value.
fn mark_last_resort(mut f: Fixture) -> Fixture {
    f.profile.last_resort = true;
    f
}

/// Marks a profile user-disabled (`Profile::disabled = true`) — invisible to
/// the fallback-chain walk though it still sits in `fallback_chain` on disk.
fn mark_disabled(mut f: Fixture) -> Fixture {
    f.profile.disabled = true;
    f
}

/// Marks a profile's last usage read as live — the freshness input
/// [`walk_config`] folds into `ChainSnapshot::fresh` (the same fill the
/// scheduler's scan runs from the `StatusStore`).
fn mark_fresh(mut f: Fixture) -> Fixture {
    f.fresh = true;
    f
}

/// Marks a profile the chain's preferred (home) account (`Profile::preferred`).
/// The snapshot twin carries it on `ChainMember::preferred`, derived under the
/// config lock in `build_chain_snapshot`, so `snapshot_chain` alone suffices to
/// exercise the return-to-preferred pass.
fn mark_preferred(mut f: Fixture) -> Fixture {
    f.profile.preferred = true;
    f
}

/// Strips the fixture's default login so a walk test can build a member that
/// holds no login at all (no stored pair, sidecar, api key or env token).
fn no_login(mut f: Fixture) -> Fixture {
    f.profile.credentials = None;
    f
}

/// Marks a profile as holding a long-lived `session-token.json` sidecar with no
/// OAuth pair behind it — the shape whose sessions run on a setup token and
/// whose usage nothing polls, so `no_usage_source` holds and the `NoUsage` rung
/// fires instead of `LoggedOut`.
fn with_long_lived_sidecar(mut f: Fixture) -> Fixture {
    f.profile.credentials = None;
    f.profile.has_long_lived_sidecar = true;
    f
}

fn spend_block(enabled: bool, used: f64, limit: Option<f64>) -> SpendInfo {
    SpendInfo {
        enabled,
        used: Some(used),
        limit,
        percent: None,
        currency: None,
    }
}

/// A spent 5h window plus a pay-as-you-go block — the shape a member must have
/// before the spend pass can pick it (every earlier pass needs it exhausted).
fn usage_spent_with_spend(spend: SpendInfo) -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(100.0, Some(live_reset()))),
        spend: Some(spend),
        ..UsageInfo::default()
    }
}

/// Member whose windows are spent but whose account is billing, with `ceiling`
/// dollars allowed unattended.
fn spend_member(name: &str, ceiling: f64, used: f64, limit: Option<f64>) -> Fixture {
    let mut f = profile_with_usage(
        name,
        Some(95.0),
        Some(usage_spent_with_spend(spend_block(true, used, limit))),
    );
    f.profile.max_auto_spend = Some(ceiling);
    f
}

/// The per-scenario readings the config builder carries beside the profiles:
/// the per-name picked usage and the `mark_fresh` set.
#[derive(Default)]
struct TestReadings {
    usage: HashMap<String, UsageInfo>,
    fresh: Vec<ProfileName>,
    status: HashMap<String, FetchStatus>,
}

fn config_with_chain(fixtures: Vec<Fixture>, active: &str) -> (AppConfig, TestReadings) {
    let names: Vec<ProfileName> = fixtures.iter().map(|f| f.profile.name.clone()).collect();
    let mut readings = TestReadings::default();
    for f in &fixtures {
        if let Some(u) = &f.usage {
            readings.usage.insert(f.profile.name.to_string(), u.clone());
        }
        if f.fresh {
            readings.fresh.push(f.profile.name.clone());
        }
        if let Some(s) = &f.status {
            readings.status.insert(f.profile.name.to_string(), *s);
        }
    }
    let config = AppConfig {
        state: AppState {
            active_profile: Some(active.into()),
            profiles: names.clone(),
            fallback_chain: names,
            ..AppState::default()
        },
        profiles: fixtures.into_iter().map(|f| f.profile).collect(),
    };
    (config, readings)
}

// Both maxed and BOTH marked last_resort at a non-100 threshold: active is
// itself the sink, so it stays parked without the walk ever reaching B.
#[test]
fn all_maxed_sinks_no_switch() {
    let (config, readings) = config_with_chain(
        vec![
            mark_last_resort(profile_with_util("a", Some(90.0), Some(95.0))),
            mark_last_resort(profile_with_util("b", Some(90.0), Some(95.0))),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// Active (unmarked, threshold 95) at 100%; B is marked last_resort at an 80%
// threshold — not 100 — proving the migration follows the mark, not the
// threshold value. One migration allowed.
#[test]
fn non_sink_active_migrates_to_sink_once() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(profile_with_util("b", Some(80.0), Some(100.0))),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );
}

// B active and marked last_resort (80% threshold, not 100) — no further
// migration, exactly like the old threshold==100 sentinel parked.
#[test]
fn sink_active_maxed_stays_put() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(profile_with_util("b", Some(80.0), Some(100.0))),
        ],
        "b",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// Active marked last_resort (80% threshold, maxed), B has headroom (95% @
// 50%) — migrates to B. The headroom pass always wins before the
// last-resort loop guard is even consulted.
#[test]
fn sink_active_switches_to_member_with_headroom() {
    let (config, readings) = config_with_chain(
        vec![
            mark_last_resort(profile_with_util("a", Some(80.0), Some(100.0))),
            profile_with_util("b", Some(95.0), Some(50.0)),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );
}

// No member marked last_resort (both threshold 95 at 100%) — returns None.
#[test]
fn no_sink_available_returns_none() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// ── issue #8 follow-up: threshold no longer implies last_resort ─────────────

// A threshold of 100 alone must NOT act as a sink anymore. With switch_off_when_spent on
// and NEITHER member marked last_resort, switch-off-all still fires even
// though the active sits at an unmarked 100% threshold. The OLD
// `threshold >= 100.0` sentinel treated the active as a sink here and
// returned `None` (the walk stopped dead) — this assertion fails against it.
#[test]
fn unmarked_hundred_threshold_active_no_longer_acts_as_sink() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(100.0), Some(100.0)),
            profile_with_util("b", Some(100.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

// Same decoupling from the other direction: an unmarked 100%-threshold OTHER
// member (not the active) must not block switch-off-all either. The OLD
// sentinel would have accepted B as a last-resort switch target instead of
// firing Off; unmarked, B is just another exhausted, non-viable member.
#[test]
fn wrap_off_switches_off_when_unmarked_hundred_threshold_member_present() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(100.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

// ── next_auto_switch_target ───────────────────────────────────────────────────
//
// Same scenarios via the scheduler-side path: snapshot the chain from AppConfig,
// read utilization from UsageStore (not Profile.usage). The split avoids the
// config ↔ store lock inversion against App::apply_usage.

/// Store entries with live 5h windows (future reset) at the given utilizations.
fn store_with_utils(pairs: &[(&str, f64)]) -> UsageStore {
    store_with_infos(
        pairs
            .iter()
            .map(|(name, util)| (*name, usage_info(Some(window(*util, Some(live_reset()))))))
            .collect(),
    )
}

fn store_with_infos(entries: Vec<(&str, UsageInfo)>) -> UsageStore {
    let map: HashMap<String, UsageInfo> = entries
        .into_iter()
        .map(|(name, info)| (name.to_string(), info))
        .collect();
    Arc::new(RankedMutex::new(map))
}

/// Run the scheduler walk over the scenario's `TestReadings` (the usage map and
/// the `mark_fresh` set), the direct inputs `walk_config` takes. Unions the
/// key-rejected set into `broken` (the scan's fold, which `snapshot_chain`
/// alone leaves out).
fn walk_config(
    config: &AppConfig,
    key_rejected: &HashSet<ProfileName>,
    readings: &TestReadings,
) -> Option<SwitchAction> {
    let mut snap = snapshot_chain(config, key_rejected).expect("snapshot");
    snap.broken.extend(key_rejected.iter().cloned());
    snap.fresh = readings.fresh.clone();
    let store = Arc::new(RankedMutex::new(readings.usage.clone()));
    next_auto_switch_target(&snap, &store)
}

#[test]
fn snapshot_chain_captures_thresholds_and_active() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(50.0)),
            mark_last_resort(profile_with_util("b", Some(80.0), Some(20.0))),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(snap.active, "a");
    assert_eq!(snap.chain.len(), 2);
    assert_eq!(snap.chain[0].name, "a");
    assert!((snap.chain[0].threshold - 95.0).abs() < f64::EPSILON);
    assert!(!snap.chain[0].last_resort);
    assert_eq!(snap.chain[1].name, "b");
    assert!((snap.chain[1].threshold - 80.0).abs() < f64::EPSILON);
    assert!(
        snap.chain[1].last_resort,
        "last_resort is captured independent of threshold"
    );
}

#[test]
fn snapshot_chain_none_when_active_not_in_chain() {
    let (mut config, _readings) =
        config_with_chain(vec![profile_with_util("a", Some(95.0), Some(50.0))], "a");
    // active is set but absent from the chain
    config.state.fallback_chain = vec!["other".into()];
    assert!(snapshot_chain(&config, &HashSet::new()).is_none());
}

/// B1a. A session's decision cannot depend on the GLOBAL active: after a wrap-off
/// switch-off-all there is none, and that is exactly the state where a session
/// most needs to move. `snapshot_chain` returns `None` there, so the per-session
/// builder has to be the one that does not.
#[test]
fn a_session_snapshot_needs_no_global_active_profile() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    config.state.active_profile = None;
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);

    assert!(
        snapshot_chain(&config, &HashSet::new()).is_none(),
        "fixture: the global builder must be the one that gives up here"
    );
    let snap = snapshot_session_chain(
        &config,
        &crate::profile::ProfileName::from("a"),
        &launch,
        &HashSet::new(),
    )
    .expect("a session snapshot");
    assert_eq!(snap.active, "a", "the session's own member plays `active`");
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}

/// B1b. The disabled filter has to spare the SESSION's member, not the global
/// active: `next_auto_switch_target` locates the active by `position()` in this
/// vec, so dropping it returns `None` every tick and wedges the session on the one
/// member it must leave.
#[test]
fn a_session_snapshot_keeps_the_sessions_own_disabled_member_resolvable() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(50.0)),
            mark_disabled(profile_with_util("b", Some(95.0), Some(10.0))),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);

    let snap = snapshot_session_chain(
        &config,
        &crate::profile::ProfileName::from("b"),
        &launch,
        &HashSet::new(),
    )
    .expect("a session snapshot");
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b", "c"],
        "the session's disabled member must stay resolvable"
    );

    // …and a disabled member the session is NOT on is still dropped as a
    // candidate, exactly as the global builder drops it.
    let snap = snapshot_session_chain(
        &config,
        &crate::profile::ProfileName::from("a"),
        &launch,
        &HashSet::new(),
    )
    .expect("a session snapshot");
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "c"]
    );
}

/// B5. A candidate the executor refuses on CONFIG grounds WEDGES the walk: the
/// intent never changes, so the session never reaches the next viable member and
/// the chain's recovery half dies on any mixed chain. The eligibility skip is a
/// walk preference in the same sense `ChainSnapshot::fresh` is one.
#[test]
fn a_session_snapshot_drops_a_member_the_executor_would_refuse() {
    let mut endpoint = profile_with_util("b", Some(95.0), Some(10.0));
    endpoint.profile.base_url = Some("https://api.example/anthropic".into());
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            endpoint,
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    // A chain entry with no profile behind it — a hand-edited `state.json`, or one
    // whose profile failed to load. Same wedge, different cause: `precondition`'s
    // `load_profile` refuses it `ProfileUnreadable` every tick, so naming it stops
    // the session ever reaching the member past it.
    config.state.fallback_chain.push("ghost".into());
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);

    let snap = snapshot_session_chain(
        &config,
        &crate::profile::ProfileName::from("a"),
        &launch,
        &HashSet::new(),
    )
    .expect("a session snapshot");
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "c"],
        "a member carrying an endpoint, and one with no profile at all, are both \
         members the executor refuses"
    );
    // The global builder drops the unresolvable name (ghost) but keeps the
    // endpoint-refused member — the latter is a per-session skip only.
    let global = snapshot_chain(&config, &HashSet::new()).expect("global snapshot");
    assert_eq!(
        global
            .chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b", "c"]
    );
}

/// A member the session's own chain does not carry has no cursor to walk from, so
/// there is nothing to decide.
#[test]
fn a_session_snapshot_is_none_for_a_member_outside_the_chain() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    config.state.fallback_chain = vec!["b".into()];
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);

    assert!(
        snapshot_session_chain(
            &config,
            &crate::profile::ProfileName::from("a"),
            &launch,
            &HashSet::new()
        )
        .is_none()
    );
}

/// F4: a credit-leave `models_differ` list admits only members that hold a
/// login. A login-less member whose `[models]` differ would otherwise merge
/// into the leave walk, and the per-session leg would then ask
/// `swap_target_precondition` about it only for the login re-read to refuse —
/// a wasted disk re-check per tick, and a decision that lands right only when
/// the disk agrees with memory. Reading the list directly is the observable.
#[test]
fn a_credit_leave_models_differ_list_skips_a_member_holding_no_login() {
    let mut x = no_login(profile_with_util("x", Some(95.0), Some(10.0)));
    x.profile.models.default = Some("opus".to_string());
    let mut c = profile_with_util("c", Some(95.0), Some(10.0));
    c.profile.models.default = Some("opus".to_string());
    let (config, _readings) = config_with_chain(
        vec![profile_with_util("a", Some(95.0), Some(100.0)), x, c],
        "a",
    );
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);
    let snap = snapshot_session_chain(
        &config,
        &crate::profile::ProfileName::from("a"),
        &launch,
        &HashSet::new(),
    )
    .expect("a session snapshot");
    assert_eq!(
        snap.models_differ
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["c"],
        "a login-less member whose models differ is not a credit-leave target"
    );
}

#[test]
fn auto_switch_returns_none_when_active_below_threshold() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 90.0), ("b", 10.0)]); // active at 90% < 95% → no switch
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn auto_switch_picks_member_with_headroom() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 20.0)]); // active maxed, B has headroom
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
    );
}

// Both marked last_resort at a non-100 threshold (80%) — active is itself the
// sink; the loop guard holds and no migration to B forms.
#[test]
fn auto_switch_sink_loop_guard_holds() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_last_resort(profile_with_util("a", Some(80.0), None)),
            mark_last_resort(profile_with_util("b", Some(80.0), None)),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]); // both maxed sinks → no migration
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// Parity with the walk's decoupling on the snapshot path: an unmarked
// threshold-100 member is a late switch point, never a sink — with everyone
// exhausted and nothing marked, wrap-off switches off instead of parking.
#[test]
fn auto_switch_unmarked_hundred_threshold_member_is_not_a_sink() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(100.0), None),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::Off),
        "threshold 100 without the mark must not park the snapshot walk"
    );
}

// A (unmarked, threshold 95%) is not a sink; B is marked last_resort at an
// 80% threshold — one migration to B.
#[test]
fn auto_switch_non_sink_active_migrates_to_sink_once() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            mark_last_resort(profile_with_util("b", Some(80.0), None)),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]); // active not a sink, B is → one migration
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
    );
}

#[test]
fn auto_switch_missing_util_is_not_exhausted() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("b", 10.0)]); // active absent from store → not exhausted → no switch
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

/// An unresolvable name in the chain (no profile on disk, i.e. a hand-edited
/// `state.json` or a profile that failed to load) must not be a switch candidate
/// for the scheduler walk, which excludes it via `walk_excluded → p.is_none()`.
/// The unresolvable non-active entry is dropped
/// at snapshot build time, so it never reaches `next_auto_switch_target_with_usage`
/// where the absence of a usage-store entry would misleadingly read as infinite
/// headroom.
#[test]
fn auto_switch_skips_unresolvable_chain_entry() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    // Insert a ghost name between a and c — unresolvable, no profile on disk.
    config.state.fallback_chain.insert(1, "ghost".into());

    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    // The ghost is dropped at build time; the chain walk sees only resolvable members.
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "c"],
        "unresolvable non-active chain entry must not be in the snapshot"
    );

    let store = store_with_utils(&[("a", 100.0), ("c", 10.0)]);
    // a is exhausted → walk should pick c (the viable member past the ghost).
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "scheduler walk must pick the viable member, not the ghost"
    );
}

// ── wrap-off mode ───────────────────────────────────────────────────────────
//
// When no member is marked last_resort and the whole chain is exhausted,
// wrap-off turns off all accounts instead of staying put.

// walk: switch_off_when_spent on, no last_resort member, all exhausted → Off.
#[test]
fn wrap_off_switches_off_when_chain_spent() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

// walk: switch_off_when_spent on but a last_resort member exists (at an 80%
// threshold, not 100) → migrate there, not Off.
#[test]
fn wrap_off_prefers_sink_over_off() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(profile_with_util("b", Some(80.0), Some(100.0))),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );
}

// walk: switch_off_when_spent on but active still has headroom → no Off.
#[test]
fn wrap_off_skips_off_when_active_has_headroom() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(50.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    // a at 50% < 95% → not exhausted → stay
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// walk: same spent chain, switch_off_when_spent off → legacy None.
#[test]
fn wrap_off_disabled_stays_put() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// ── soonest_resume ───────────────────────────────────────────────────────────
//
// All-exhausted caption data source (issue #10 follow-up): names the chain
// member that resumes soonest, valid only when EVERY member is currently
// exhausted.

use crate::testutil::reset_in;

#[test]
fn soonest_resume_empty_chain_is_none() {
    let (config, readings) = config_with_chain(vec![], "a");
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None
    );
}

#[test]
fn soonest_resume_picks_the_soonest_reset() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(3600)))))),
            ),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(1800)))))),
            ),
        ],
        "a",
    );
    let (name, eta) =
        soonest_resume(&config, &HashSet::new(), &readings.usage).expect("all exhausted");
    assert_eq!(name, "b", "b resets sooner than a");
    assert!((1700..=1800).contains(&eta), "eta ~1800s, got {eta}");
}

// Ties on `resets_at` keep the earlier chain-order member.
#[test]
fn soonest_resume_ties_keep_earlier_chain_order() {
    let reset = reset_in(3600);
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset.clone()))))),
            ),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset))))),
            ),
        ],
        "a",
    );
    let (name, _) =
        soonest_resume(&config, &HashSet::new(), &readings.usage).expect("all exhausted");
    assert_eq!(name, "a", "a tie keeps the earlier chain-order member");
}

// b's utilization is below its own threshold — already recovered, so the
// all-exhausted premise doesn't hold; recovery would relink it next tick.
#[test]
fn soonest_resume_none_when_one_member_recovered() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(3600)))))),
            ),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None
    );
}

// b's 5h window already reset — headroom again whatever its stale util says
// (the same wall-clock rule `find_recovered_member` uses).
#[test]
fn soonest_resume_none_when_a_member_window_expired() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(3600)))))),
            ),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(expired_reset()))))),
            ),
        ],
        "a",
    );
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None
    );
}

// A chain member with no resolvable profile (deleted, still listed) can't be
// proven exhausted — bail rather than pick around it.
#[test]
fn soonest_resume_none_when_chain_member_missing_profile() {
    let (mut config, readings) = config_with_chain(
        vec![profile_with_usage(
            "a",
            Some(95.0),
            Some(usage_info(Some(window(100.0, Some(reset_in(3600)))))),
        )],
        "a",
    );
    config.state.fallback_chain.push("ghost".into());
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None
    );
}

// A disabled member is never a switch candidate, so its idle cached 5h
// window must not bail the whole caption to None: the reachable, genuinely
// hard-exhausted member still reports its reset.
#[test]
fn soonest_resume_skips_a_disabled_member_holding_an_idle_window() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "reachable",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(1800)))))),
            ),
            mark_disabled(profile_with_util("dead", Some(95.0), Some(5.0))),
        ],
        "reachable",
    );
    let (name, eta) = soonest_resume(&config, &HashSet::new(), &readings.usage)
        .expect("reachable member is hard-exhausted");
    assert_eq!(name, "reachable", "the disabled member must be skipped");
    assert!((1700..=1800).contains(&eta), "eta ~1800s, got {eta}");
}

// Same shape, auth-broken instead of disabled — the other `candidate_excluded`
// axis that isn't usage-derived.
#[test]
fn soonest_resume_skips_an_auth_broken_member_holding_an_idle_window() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "reachable",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(1800)))))),
            ),
            profile_with_util("dead", Some(95.0), Some(5.0)),
        ],
        "reachable",
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("dead"), true);
    let (name, eta) = soonest_resume(&config, &HashSet::new(), &readings.usage)
        .expect("reachable member is hard-exhausted");
    assert_eq!(name, "reachable", "the auth-broken member must be skipped");
    assert!((1700..=1800).contains(&eta), "eta ~1800s, got {eta}");
}

// Same shape, canceled instead of disabled — the exact regression fixture:
// a canceled account whose cached 5h window still reads idle headroom.
#[test]
fn soonest_resume_skips_a_canceled_member_holding_an_idle_window() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "reachable",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(reset_in(1800)))))),
            ),
            profile_with_usage("dead", Some(95.0), Some(canceled_usage())),
        ],
        "reachable",
    );
    let (name, eta) = soonest_resume(&config, &HashSet::new(), &readings.usage)
        .expect("reachable member is hard-exhausted");
    assert_eq!(name, "reachable", "the canceled member must be skipped");
    assert!((1700..=1800).contains(&eta), "eta ~1800s, got {eta}");
}

// Guard: a chain of just ONE dead member, sitting at/over its own
// threshold — it would read as hard-exhausted if the skip didn't apply, so
// an unfixed/reverted loop would happily report it as the soonest-resume
// answer. A disabled member is never a candidate at all, so the correct
// result is None (nothing left to report), not Some(dead, eta). This is the
// fixture that actually discriminates the fix from a revert: an EARLIER
// version of this guard put a real-headroom "reachable" member first in the
// chain, which returns None on its own (already pinned by
// `soonest_resume_none_when_one_member_recovered`) regardless of whether the
// dead-member skip exists at all.
#[test]
fn soonest_resume_none_when_the_only_chain_member_is_a_dead_one_over_threshold() {
    let (config, readings) = config_with_chain(
        vec![mark_disabled(profile_with_util(
            "dead",
            Some(95.0),
            Some(100.0),
        ))],
        "dead",
    );
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None
    );
}

// next_auto_switch_target: scheduler-side wrap-off → Off when chain spent.
#[test]
fn auto_switch_wrap_off_switches_off_when_chain_spent() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(snap.switch_off_when_spent);
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]); // both over 95% threshold, no sink → Off
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::Off),
    );
}

// ── walk order (issue #86): the per-accept-pass ordering mode ───────────────
//
// `AppState.walk_order` = `chain` (default, bit-identical to today's walk) |
// `soonest-weekly-reset` (each accept pass lands on the accepted member whose
// weekly window resets soonest; a member with no parseable weekly reset ranks
// last, ties on the parsed instant keep chain position). The ordering applies
// WITHIN each accept pass only: the pass ladder, the preferred
// short-circuits, exclusions and wrap-off stay byte-identical.

/// Fixture shared by the walk-order pins: chain [alpha (7d +3d, clear), beta
/// (7d +2h, clear)], active gamma 5h-exhausted. Chain order lands the walk on
/// alpha (the first slot after gamma); soonest-weekly-reset lands it on beta.
fn walk_order_config() -> (AppConfig, TestReadings) {
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    config_with_chain(
        vec![
            profile_with_usage("alpha", Some(95.0), Some(clear(reset_in(3 * 86_400)))),
            profile_with_usage("beta", Some(95.0), Some(clear(reset_in(2 * 3600)))),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    )
}

#[test]
fn walk_order_chain_default_picks_chain_position_and_soonest_picks_the_soonest_reset() {
    assert_eq!(
        {
            let (wc, r) = walk_order_config();
            walk_config(&wc, &HashSet::new(), &r)
        },
        Some(SwitchAction::To("alpha".to_string())),
        "default (unset) keeps today's chain-position walk byte-identical"
    );
    let (mut soonest, readings) = walk_order_config();
    soonest.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    assert_eq!(
        walk_config(&soonest, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "soonest-weekly-reset lands on the member whose 7d window resets first"
    );
}

// An unknown reset cannot be proven soon: a member with no parseable weekly
// reset ranks AFTER every member that has one, whatever its chain position.
#[test]
fn walk_order_soonest_ranks_a_member_with_no_weekly_reset_last() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "alpha",
                Some(95.0),
                Some(usage_info(Some(window(10.0, Some(live_reset()))))),
            ),
            profile_with_usage(
                "beta",
                Some(95.0),
                Some(usage_both(
                    Some(window(10.0, Some(live_reset()))),
                    Some(window(10.0, Some(reset_in(2 * 3600)))),
                )),
            ),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    );
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a cold member's unknown reset ranks last, not soonest"
    );
}

// Ties on the parsed instant keep chain position — the exact tie rule
// `soonest_resume` documents and pins.
#[test]
fn walk_order_soonest_ties_keep_chain_position() {
    let same = reset_in(2 * 3600);
    let clear = |seven_reset: &str| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset.to_string()))),
        )
    };
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage("alpha", Some(95.0), Some(clear(&same))),
            profile_with_usage("beta", Some(95.0), Some(clear(&same))),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    );
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("alpha".to_string())),
        "a tie on the parsed instant keeps the earlier chain-order member"
    );
}

// The ordering applies WITHIN each accept pass: alpha resets soonest but is
// spend-armed-ONLY (5h spent, billing room), beta is clear with a later
// weekly reset — the clear member must still win the headroom pass, never the
// sooner-resetting one from a lower pass.
#[test]
fn walk_order_soonest_never_reorders_across_the_accept_pass_ladder() {
    let mut alpha = profile_with_usage(
        "alpha",
        Some(95.0),
        Some(UsageInfo {
            five_hour: Some(window(100.0, Some(live_reset()))),
            seven_day: Some(window(10.0, Some(reset_in(2 * 3600)))),
            spend: Some(spend_block(true, 0.0, Some(50.0))),
            ..UsageInfo::default()
        }),
    );
    alpha.profile.max_auto_spend = Some(100.0);
    let (mut config, readings) = config_with_chain(
        vec![
            alpha,
            profile_with_usage(
                "beta",
                Some(95.0),
                Some(usage_both(
                    Some(window(10.0, Some(live_reset()))),
                    Some(window(10.0, Some(reset_in(3 * 86_400)))),
                )),
            ),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    );
    config.state.spend_budget_switching = true;
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a clear member wins over a sooner-resetting spend-armed-only one"
    );
}

#[test]
fn walk_order_soonest_recovery_orders_both_passes_unless_preferred_wins() {
    let member = |name: &str, preferred: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let recovered_usage = |seven_reset: String| {
        usage_both(
            Some(window(50.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    // Chain order takes b (first recovered); soonest-reset takes a (+2h
    // beats +3d). No preferred anywhere.
    let chain = vec![member("b", false), member("a", false)];
    let store = store_with_infos(vec![
        ("b", recovered_usage(reset_in(3 * 86_400))),
        ("a", recovered_usage(reset_in(2 * 3600))),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "chain mode keeps today's first-recovered-in-chain-order pick"
    );
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::SoonestWeeklyReset),
        Some("a".to_string()),
        "no preferred: the sooner-resetting recovered member wins"
    );
    // Preferred stays first whatever the mode: b preferred (+3d) beats the
    // sooner-resetting a (+2h) — the recovery short-circuit is never reordered.
    let pref_chain = vec![member("b", true), member("a", false)];
    assert_eq!(
        find_recovered_member_for_test(&pref_chain, &store, &[], WalkOrder::SoonestWeeklyReset),
        Some("b".to_string()),
        "the preferred short-circuit outranks the reset ordering"
    );
}

/// The snapshot walk's own walk-order pin: the same fixture as
/// [`walk_order_chain_default_picks_chain_position_and_soonest_picks_the_soonest_reset`]
/// driven through a frozen snapshot + usage map, so the daemon leg and the
/// config-side leg cannot drift on the mode.
#[test]
fn walk_order_snapshot_walk_matches_the_config_walk_in_both_directions() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder| ChainSnapshot {
        active: "gamma".into(),
        chain: vec![member("alpha"), member("beta"), member("gamma")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec![],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    let usage = HashMap::from([
        ("alpha".to_string(), clear(reset_in(3 * 86_400))),
        ("beta".to_string(), clear(reset_in(2 * 3600))),
        (
            "gamma".to_string(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::Chain), &usage),
        Some(SwitchAction::To("alpha".to_string())),
        "chain mode keeps today's scheduler-side pick"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset), &usage),
        Some(SwitchAction::To("beta".to_string())),
        "soonest-reset lands the snapshot walk on the soonest weekly reset"
    );
}

// The two axes are orthogonal halves: burn-aware decides WHEN to leave the
// active, walk order WHERE to land — and, under soonest-reset with no
// preferred, WHEN a healthy active walks home (the recomputed home). Flipping
// either leaves the other's verdict identical.
#[test]
fn walk_order_soonest_and_burn_aware_leave_each_other_identical() {
    let _home = crate::testutil::HomeSandbox::new();
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder, burn_aware: bool| ChainSnapshot {
        active: "gamma".into(),
        chain: vec![member("alpha"), member("beta"), member("gamma")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware,
        walk_order: order,
        interval_ms: 60_000,
        // Floor 90 (the config minimum) opens the projection band the stock
        // 98 clamps shut: `floor.min(threshold)` = 98.min(95) = 95 = the
        // static threshold, so with the stock floor a projection can never
        // fire where the static check does not. 92% ≥ 90 puts gamma inside
        // the band for the projection corners below.
        burn_floor_pct: 90.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec!["gamma".into(), "alpha".into(), "beta".into()],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    let usage = |gamma_five: f64| {
        HashMap::from([
            ("alpha".to_string(), clear(reset_in(3 * 86_400))),
            ("beta".to_string(), clear(reset_in(2 * 3600))),
            (
                "gamma".to_string(),
                usage_info(Some(window(gamma_five, Some(live_reset())))),
            ),
        ])
    };
    // Perfectly linear climb, 32 → 92 over 6 minutes = 600 %/h (the same
    // shape the projection pin `burn_aware_never_holds_the_active_where_static_switches_on_both_walks`
    // writes). Source the rate the same way the scheduler twin does, so the
    // projection corners below really run the burn-aware branch.
    let now = crate::usage::now_ms();
    write_history(
        "gamma",
        &[
            (
                now - 360_000,
                usage_info(Some(window(32.0, Some(live_reset())))),
            ),
            (
                now - 240_000,
                usage_info(Some(window(52.0, Some(live_reset())))),
            ),
            (
                now - 120_000,
                usage_info(Some(window(72.0, Some(live_reset())))),
            ),
        ],
    );
    let active_window = window(92.0, Some(live_reset()));
    let rate = burn_rate_for_profile(&crate::profile::ProfileName::from("gamma"), &active_window)
        .expect("rate computed from history");
    assert!((rate - 600.0).abs() < 1.0, "expected ~600 %/h, got {rate}");

    // Gamma 5h-exhausted: the target follows ONLY the walk-order mode. The
    // static 100% ≥ 95% check fires before the projection, so the
    // ACTIVE-side verdict is identical under both `burn_aware` values.
    let exhausted = usage(100.0);
    for burn_aware in [false, true] {
        assert_eq!(
            next_auto_switch_target_for_test(&snap(WalkOrder::Chain, burn_aware), &exhausted),
            Some(SwitchAction::To("alpha".to_string())),
            "burn_aware={burn_aware}: chain mode still lands on alpha"
        );
        assert_eq!(
            next_auto_switch_target_for_test(
                &snap(WalkOrder::SoonestWeeklyReset, burn_aware),
                &exhausted
            ),
            Some(SwitchAction::To("beta".to_string())),
            "burn_aware={burn_aware}: soonest-reset still lands on beta"
        );
    }
    // A healthy active, 50% (the floor guard alone already holds it under
    // any projection): chain mode has no home pass, so it stays put under
    // both burn values; soonest-reset walks it home to the soonest
    // clear+fresh member (beta) — the home pass fires on the healthy
    // branch whatever the burn projection says.
    let healthy = usage(50.0);
    for burn_aware in [false, true] {
        assert_eq!(
            next_auto_switch_target_for_test(&snap(WalkOrder::Chain, burn_aware), &healthy),
            None,
            "burn_aware={burn_aware}: chain mode has no home pass — a healthy active stays put"
        );
        assert_eq!(
            next_auto_switch_target_for_test(
                &snap(WalkOrder::SoonestWeeklyReset, burn_aware),
                &healthy
            ),
            Some(SwitchAction::To("beta".to_string())),
            "burn_aware={burn_aware}: the soonest-reset home pass walks the healthy active"
        );
    }
    // The axis split with a REAL projection: gamma at 92% with the 600 %/h
    // climb projects past 100 within the 60 s horizon (92 + 10) while the
    // static threshold still holds it — burn-aware alone decides the
    // exhaustion walk fires, walk order alone decides where it lands.
    let mid_band = usage(92.0);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::Chain, false), &mid_band),
        None,
        "static: 92% is under the 95% threshold, and chain mode has no home pass"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::Chain, true), &mid_band),
        Some(SwitchAction::To("alpha".to_string())),
        "burn-aware projects 92% past 100 and walks; chain order lands on alpha"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset, true), &mid_band),
        Some(SwitchAction::To("beta".to_string())),
        "burn-aware projects 92% past 100 and walks; soonest-reset lands on beta"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset, false), &mid_band),
        Some(SwitchAction::To("beta".to_string())),
        "static says stay, yet the soonest-reset home pass walks the healthy active"
    );
    // The composed corner with the projection ITSELF saying stay: overwrite
    // gamma's history with a 200 %/h climb (32 → 92 over 18 minutes), so
    // 92 + 200 × (60/3600) ≈ 95.3 < 100 — burn-aware evaluates the
    // projection, agrees with static, and the home pass still fires.
    write_history(
        "gamma",
        &[
            (
                now - 1_080_000,
                usage_info(Some(window(32.0, Some(live_reset())))),
            ),
            (
                now - 720_000,
                usage_info(Some(window(52.0, Some(live_reset())))),
            ),
            (
                now - 360_000,
                usage_info(Some(window(72.0, Some(live_reset())))),
            ),
        ],
    );
    let slow_rate =
        burn_rate_for_profile(&crate::profile::ProfileName::from("gamma"), &active_window)
            .expect("rate computed from history");
    assert!(
        (slow_rate - 200.0).abs() < 1.0,
        "expected ~200 %/h, got {slow_rate}"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::Chain, true), &mid_band),
        None,
        "the burn projection says stay, and chain mode has no home pass"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset, true), &mid_band),
        Some(SwitchAction::To("beta".to_string())),
        "the burn projection says stay, yet the soonest-reset home pass fires"
    );
}

// The recomputed home (issue #86, walk-order mode): with no `preferred`
// member anywhere, `soonest-weekly-reset` walks a HEALTHY active home to the
// soonest-reset clear+fresh member — the home recomputed as "where the quota
// expires first". `chain` (the default) keeps today's stay-put byte for byte,
// and a `preferred` member keeps its behavior exactly.
#[test]
fn walk_order_soonest_recomputed_home_walks_a_healthy_active_and_chain_stays_put() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder| ChainSnapshot {
        active: "gamma".into(),
        chain: vec![member("alpha"), member("beta"), member("gamma")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec!["gamma".into(), "alpha".into(), "beta".into()],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    let usage = HashMap::from([
        ("alpha".to_string(), clear(reset_in(3 * 86_400))),
        ("beta".to_string(), clear(reset_in(2 * 3600))),
        (
            "gamma".to_string(),
            usage_info(Some(window(50.0, Some(live_reset())))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::Chain), &usage),
        None,
        "chain mode has no home pass — a healthy active stays put, bit-identical to today"
    );
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset), &usage),
        Some(SwitchAction::To("beta".to_string())),
        "no preferred: the soonest-reset clear+fresh member (beta, +2h) is the home"
    );
}

#[test]
fn walk_order_soonest_recomputed_home_never_outranks_preferred() {
    let member = |name: &str, preferred: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder| ChainSnapshot {
        active: "gamma".into(),
        // beta is preferred (+3d) while alpha resets sooner (+2h): preferred
        // wins the return-to-preferred pass before the home pass is ever
        // consulted, under BOTH modes.
        chain: vec![
            member("alpha", false),
            member("beta", true),
            member("gamma", false),
        ],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec!["gamma".into(), "alpha".into(), "beta".into()],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    let usage = HashMap::from([
        ("alpha".to_string(), clear(reset_in(2 * 3600))),
        ("beta".to_string(), clear(reset_in(3 * 86_400))),
        (
            "gamma".to_string(),
            usage_info(Some(window(50.0, Some(live_reset())))),
        ),
    ]);
    for order in [WalkOrder::Chain, WalkOrder::SoonestWeeklyReset] {
        assert_eq!(
            next_auto_switch_target_for_test(&snap(order), &usage),
            Some(SwitchAction::To("beta".to_string())),
            "{order:?}: a clear+fresh preferred wins over the sooner-resetting alpha"
        );
    }
}

// The home pass inherits the return-to-preferred pass's hard freshness gates:
// a stale target is no home, and a stale active never moves.
#[test]
fn walk_order_soonest_recomputed_home_requires_clear_and_fresh_on_both_sides() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder, fresh: Vec<ProfileName>| ChainSnapshot {
        active: "gamma".into(),
        chain: vec![member("alpha"), member("beta"), member("gamma")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh,
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    let usage = HashMap::from([
        ("alpha".to_string(), clear(reset_in(3 * 86_400))),
        ("beta".to_string(), clear(reset_in(2 * 3600))),
        (
            "gamma".to_string(),
            usage_info(Some(window(50.0, Some(live_reset())))),
        ),
    ]);
    let all_fresh = vec!["gamma".into(), "alpha".into(), "beta".into()];
    // The soonest member (beta) reads NOT fresh: the next clear+fresh member
    // in reset order (alpha) is the home — an untrustworthy soonest reset is
    // no home.
    let beta_stale = vec!["gamma".into(), "alpha".into()];
    assert_eq!(
        next_auto_switch_target_for_test(
            &snap(WalkOrder::SoonestWeeklyReset, beta_stale.clone()),
            &usage
        ),
        Some(SwitchAction::To("alpha".to_string())),
        "a stale soonest member is skipped; the next clear+fresh member is the home"
    );
    // A stale ACTIVE never walks — the hard gate the return-to-preferred
    // pass applies on both sides.
    let active_stale = vec!["alpha".into(), "beta".into()];
    assert_eq!(
        next_auto_switch_target_for_test(
            &snap(WalkOrder::SoonestWeeklyReset, active_stale),
            &usage
        ),
        None,
        "a stale active stays put, home pass or not"
    );
    // All fresh: beta wins (the control for both skips above).
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset, all_fresh), &usage),
        Some(SwitchAction::To("beta".to_string())),
        "with every member fresh the soonest reset is the home"
    );
}

// The home is a PARK, not a per-tick re-fire: once the walk lands on the
// soonest clear+fresh member, that member IS the home and the next healthy
// tick must stay put — the `pref != active.profile.name` analog. Without the guard
// the active (skipped as a candidate) walks to the second-soonest member
// every tick, one credential relink per scheduler tick, forever.
#[test]
fn walk_order_soonest_recomputed_home_parks_once_landed_on_the_soonest_member() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = |order: WalkOrder| ChainSnapshot {
        active: "beta".into(),
        chain: vec![member("beta"), member("alpha")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec!["beta".into(), "alpha".into()],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let clear = |seven_reset: String| {
        usage_both(
            Some(window(50.0, Some(live_reset()))),
            Some(window(10.0, Some(seven_reset))),
        )
    };
    // The second tick after a home walk: beta (the soonest, +2h) is the
    // active. Its only candidate, alpha (+3d), resets LATER — beta is home,
    // so the walk must stay put instead of walking past the home.
    let usage = HashMap::from([
        ("beta".to_string(), clear(reset_in(2 * 3600))),
        ("alpha".to_string(), clear(reset_in(3 * 86_400))),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset), &usage),
        None,
        "the active is the soonest clear+fresh member — it is home, stay put"
    );
    // A tie with the active keeps the current position too: walking between
    // tied members buys nothing and oscillates the same way.
    let tied = HashMap::from([
        ("beta".to_string(), clear(reset_in(2 * 3600))),
        ("alpha".to_string(), clear(reset_in(2 * 3600))),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset), &tied),
        None,
        "a tied candidate is no sooner than the active — stay put"
    );
    // The first tick still fires toward a STRICTLY sooner member: beta active
    // (+3d) with alpha resetting sooner (+2h) walks to alpha.
    let beta_later = HashMap::from([
        ("beta".to_string(), clear(reset_in(3 * 86_400))),
        ("alpha".to_string(), clear(reset_in(2 * 3600))),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&snap(WalkOrder::SoonestWeeklyReset), &beta_later),
        Some(SwitchAction::To("alpha".to_string())),
        "a strictly sooner clear+fresh member still walks the active home"
    );
}

#[test]
fn start_walk_soonest_reset_picks_by_weekly_reset_with_the_freshness_pass_intact() {
    let _sb = start_walk_sandbox(&["beta", "alpha"]);
    let dated = |seven_reset: String| UsageInfo {
        five_hour: Some(window(80.0, Some(live_reset()))),
        seven_day: Some(window(10.0, Some(seven_reset))),
        fetched_at: Some(crate::usage::now_ms() - 240_000),
        ..Default::default()
    };
    start_walk_write_usage("beta", &dated(reset_in(3 * 86_400)));
    start_walk_write_usage("alpha", &dated(reset_in(2 * 3600)));
    let (mut config, _readings) = config_with_chain(
        vec![start_walk_profile("beta"), start_walk_profile("alpha")],
        "beta",
    );
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(0),
        "default: chain order takes beta, the first clear"
    );
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(1), "soonest-reset: alpha (+2h) beats beta (+3d)");
    assert_eq!(rows[0].block, None);
    assert_eq!(rows[1].block, None);
    // Freshness pass intact: alpha (the soonest) reads UNDATED — not fresh —
    // while beta stays dated-fresh, so pass one lands beta before the
    // any-freshness pass could take alpha.
    start_walk_write_usage(
        "alpha",
        &UsageInfo {
            five_hour: Some(window(80.0, Some(live_reset()))),
            seven_day: Some(window(10.0, Some(reset_in(2 * 3600)))),
            ..Default::default()
        },
    );
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(0),
        "the fresh pass prefers the dated-fresh beta over the soonest undated alpha"
    );
}

// ── walk order: most-weekly-headroom ─────────────────────────────────────────
//
// `most-weekly-headroom` lands each accept pass on the accepted member whose
// live 7d window is least used, the live 5h window breaking a weekly tie and
// chain position settling the rest. A lapsed window, a weekly window with no
// reset yet and an absent 5h window read as unused; a member with no weekly
// window to read (a 5h-only reading, or none at all) ranks after every member
// that has one. It orders hop targets only: there is no walk-home pass, so a
// healthy active never moves for it.

fn weekly_read(five: f64, seven: f64) -> UsageInfo {
    usage_both(
        Some(window(five, Some(live_reset()))),
        Some(window(seven, Some(reset_in(3 * 86_400)))),
    )
}

/// Chain [alpha, beta, gamma], active gamma 5h-spent; alpha and beta carry the
/// given readings.
fn headroom_config(alpha: UsageInfo, beta: UsageInfo) -> (AppConfig, TestReadings) {
    config_with_chain(
        vec![
            profile_with_usage("alpha", Some(95.0), Some(alpha)),
            profile_with_usage("beta", Some(95.0), Some(beta)),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    )
}

fn headroom_member(name: &str, preferred: bool) -> ChainMember {
    ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }
}

fn headroom_snapshot(order: WalkOrder, chain: &[&str], fresh: &[&str]) -> ChainSnapshot {
    ChainSnapshot {
        active: "gamma".into(),
        chain: chain.iter().map(|n| headroom_member(n, false)).collect(),
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: order,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: fresh.iter().map(|n| ProfileName::from(*n)).collect(),
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    }
}

#[test]
fn walk_order_most_headroom_picks_the_least_used_week_not_the_next_slot() {
    let (mut config, readings) = headroom_config(weekly_read(10.0, 80.0), weekly_read(10.0, 5.0));
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("alpha".to_string())),
        "chain mode takes the next slot"
    );
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "the least-used week wins over the next slot"
    );
}

#[test]
fn walk_order_most_headroom_breaks_a_weekly_tie_on_five_hour() {
    let (mut config, readings) = headroom_config(weekly_read(60.0, 20.0), weekly_read(5.0, 20.0));
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "the same week, so the emptier 5h window decides"
    );
    // beta's 5h reading says 90%, but that window reset a minute ago.
    let lapsed_five = usage_both(
        Some(window(90.0, Some(reset_in(-60)))),
        Some(window(20.0, Some(reset_in(3 * 86_400)))),
    );
    let (mut config, readings) = headroom_config(weekly_read(5.0, 20.0), lapsed_five);
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a 5h window that already reset reads as unused"
    );
}

#[test]
fn walk_order_most_headroom_ties_keep_chain_position() {
    let (mut config, readings) = headroom_config(weekly_read(10.0, 20.0), weekly_read(10.0, 20.0));
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("alpha".to_string())),
        "an all-equal pass keeps chain position"
    );
}

#[test]
fn walk_order_most_headroom_never_ranks_an_excluded_member_in() {
    let (mut config, readings) = headroom_config(weekly_read(10.0, 80.0), weekly_read(10.0, 1.0));
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    config.state.auth_broken = vec![ProfileName::from("beta")];
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("alpha".to_string())),
        "an auth-broken member stays out however empty its week reads"
    );
}

#[test]
fn walk_order_most_headroom_reads_a_lapsed_weekly_window_as_unused() {
    // beta's last 7d reading says 90%, but that window reset an hour ago.
    let lapsed = usage_both(
        Some(window(10.0, Some(live_reset()))),
        Some(window(90.0, Some(reset_in(-3600)))),
    );
    let (mut config, readings) = headroom_config(weekly_read(10.0, 30.0), lapsed);
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a week that already rolled over is an unused week"
    );
}

// Alibaba's `/usage` publishes the 7d pair only, so its 5h window is absent.
#[test]
fn walk_order_most_headroom_reads_an_absent_five_hour_window_as_unused() {
    let seven_only = usage_both(None, Some(window(20.0, Some(reset_in(3 * 86_400)))));
    let (mut config, readings) = headroom_config(weekly_read(60.0, 20.0), seven_only);
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "the same week, and a missing 5h window reads as unused, so beta wins the tie"
    );
    // Exactly unused: against a live 0% 5h at the same week it ties, and chain
    // position keeps the 7d-only alpha first.
    let seven_only = usage_both(None, Some(window(20.0, Some(reset_in(3 * 86_400)))));
    let (mut config, readings) = headroom_config(seven_only, weekly_read(0.0, 20.0));
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("alpha".to_string())),
        "a missing 5h window reads as exactly 0%, so the tie keeps chain position"
    );
}

// A weekly window at exactly 0% omits its reset (Alibaba, GLM): it is still a
// read week, and the emptiest one.
#[test]
fn walk_order_most_headroom_ranks_a_week_with_no_reset_yet_among_read_weeks() {
    let fresh_week = usage_both(
        Some(window(10.0, Some(live_reset()))),
        Some(window(0.0, None)),
    );
    let (mut config, readings) = headroom_config(weekly_read(10.0, 30.0), fresh_week);
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a 0% week with no reset yet outranks a 30% week"
    );
}

#[test]
fn walk_order_most_headroom_ranks_a_member_with_no_weekly_window_last() {
    // alpha reads a 5h window only: its week is unknown, never proven empty.
    // beta's week sits at 97%, just under the 98% weekly line, so no finite
    // stand-in for the unknown week below 97% can pass.
    let five_only = usage_info(Some(window(10.0, Some(live_reset()))));
    let (mut config, readings) = headroom_config(five_only, weekly_read(10.0, 97.0));
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a member with a read week outranks one with no weekly window"
    );
}

// The ordering applies WITHIN each accept pass: alpha owns the emptiest week
// but is spend-armed only (5h spent, billing room), beta is clear on a busier
// week — the clear member still wins the headroom pass.
#[test]
fn walk_order_most_headroom_never_reorders_across_the_accept_pass_ladder() {
    let mut alpha = profile_with_usage(
        "alpha",
        Some(95.0),
        Some(UsageInfo {
            five_hour: Some(window(100.0, Some(live_reset()))),
            seven_day: Some(window(1.0, Some(reset_in(3 * 86_400)))),
            spend: Some(spend_block(true, 0.0, Some(50.0))),
            ..UsageInfo::default()
        }),
    );
    alpha.profile.max_auto_spend = Some(100.0);
    let (mut config, readings) = config_with_chain(
        vec![
            alpha,
            profile_with_usage("beta", Some(95.0), Some(weekly_read(10.0, 70.0))),
            profile_with_util("gamma", Some(95.0), Some(100.0)),
        ],
        "gamma",
    );
    config.state.spend_budget_switching = true;
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("beta".to_string())),
        "a clear member wins over an emptier-week spend-armed-only one"
    );
}

// The scheduler twin: the same ranking off a frozen snapshot, an unread member
// (no usage entry) ranked last yet still reachable.
#[test]
fn walk_order_most_headroom_scheduler_twin_ranks_hops_and_reaches_an_unread_member() {
    let chain = ["alpha", "beta", "delta", "gamma"];
    let spent = || usage_info(Some(window(100.0, Some(live_reset()))));
    let usage = HashMap::from([
        ("alpha".to_string(), weekly_read(10.0, 80.0)),
        ("beta".to_string(), weekly_read(10.0, 60.0)),
        ("gamma".to_string(), spent()),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(&headroom_snapshot(WalkOrder::Chain, &chain, &[]), &usage),
        Some(SwitchAction::To("alpha".to_string())),
        "chain mode keeps today's scheduler-side pick"
    );
    assert_eq!(
        next_auto_switch_target_for_test(
            &headroom_snapshot(WalkOrder::MostWeeklyHeadroom, &chain, &[]),
            &usage
        ),
        Some(SwitchAction::To("beta".to_string())),
        "beta's 60% week beats alpha's 80%, and the unread delta ranks after both"
    );
    let only_active = HashMap::from([("gamma".to_string(), spent())]);
    assert_eq!(
        next_auto_switch_target_for_test(
            &headroom_snapshot(WalkOrder::MostWeeklyHeadroom, &chain, &[]),
            &only_active
        ),
        Some(SwitchAction::To("alpha".to_string())),
        "with nothing read, chain position picks among the unread members"
    );
}

#[test]
fn walk_order_most_headroom_scheduler_twin_ranks_an_unread_member_after_a_97_percent_week() {
    let chain = ["alpha", "beta", "gamma"];
    let usage = HashMap::from([
        ("beta".to_string(), weekly_read(10.0, 97.0)),
        (
            "gamma".to_string(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(
            &headroom_snapshot(WalkOrder::MostWeeklyHeadroom, &chain, &[]),
            &usage
        ),
        Some(SwitchAction::To("beta".to_string())),
        "the unread alpha ranks after beta's 97% week"
    );
}

// No walk-home pass: the fixture on which soonest-weekly-reset walks a healthy
// active home leaves it put under most-weekly-headroom, as under chain.
#[test]
fn walk_order_most_headroom_never_walks_a_healthy_active() {
    let chain = ["alpha", "beta", "gamma"];
    let fresh = ["gamma", "alpha", "beta"];
    let clear = |seven: f64, seven_reset: String| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(seven, Some(seven_reset))),
        )
    };
    let usage = HashMap::from([
        ("alpha".to_string(), clear(5.0, reset_in(3 * 86_400))),
        ("beta".to_string(), clear(5.0, reset_in(2 * 3600))),
        (
            "gamma".to_string(),
            usage_both(
                Some(window(50.0, Some(live_reset()))),
                Some(window(90.0, Some(reset_in(4 * 86_400)))),
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target_for_test(
            &headroom_snapshot(WalkOrder::SoonestWeeklyReset, &chain, &fresh),
            &usage
        ),
        Some(SwitchAction::To("beta".to_string())),
        "control: soonest-weekly-reset walks this healthy active home"
    );
    assert_eq!(
        next_auto_switch_target_for_test(
            &headroom_snapshot(WalkOrder::MostWeeklyHeadroom, &chain, &fresh),
            &usage
        ),
        None,
        "most-weekly-headroom leaves a healthy active put, however busy its week"
    );
}

#[test]
fn walk_order_most_headroom_orders_recovery_unless_preferred_wins() {
    let recovered = |seven: f64| {
        usage_both(
            Some(window(50.0, Some(live_reset()))),
            Some(window(seven, Some(reset_in(3 * 86_400)))),
        )
    };
    let store = store_with_infos(vec![("b", recovered(60.0)), ("a", recovered(10.0))]);
    let chain = vec![headroom_member("b", false), headroom_member("a", false)];
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "chain mode keeps the first recovered member in chain order"
    );
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::MostWeeklyHeadroom),
        Some("a".to_string()),
        "no preferred: the least-used recovered week wins"
    );
    let pref_chain = vec![headroom_member("b", true), headroom_member("a", false)];
    assert_eq!(
        find_recovered_member_for_test(&pref_chain, &store, &[], WalkOrder::MostWeeklyHeadroom),
        Some("b".to_string()),
        "the preferred short-circuit outranks the headroom ordering"
    );
}

#[test]
fn start_walk_most_headroom_picks_the_least_used_week_with_the_freshness_pass_intact() {
    let _sb = start_walk_sandbox(&["beta", "alpha"]);
    let dated = |seven: f64| UsageInfo {
        five_hour: Some(window(30.0, Some(live_reset()))),
        seven_day: Some(window(seven, Some(reset_in(3 * 86_400)))),
        fetched_at: Some(crate::usage::now_ms() - 240_000),
        ..Default::default()
    };
    start_walk_write_usage("beta", &dated(70.0));
    start_walk_write_usage("alpha", &dated(10.0));
    let (mut config, _readings) = config_with_chain(
        vec![start_walk_profile("beta"), start_walk_profile("alpha")],
        "beta",
    );
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(0),
        "default: chain order takes beta, the first clear"
    );
    config.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(1),
        "most-weekly-headroom: alpha's 10% week beats beta's 70%"
    );
    assert_eq!(rows[0].block, None);
    assert_eq!(rows[1].block, None);
    // Freshness pass intact: alpha (the emptier week) reads UNDATED, so pass
    // one lands the dated-fresh beta before the any-freshness pass could.
    start_walk_write_usage(
        "alpha",
        &UsageInfo {
            five_hour: Some(window(30.0, Some(live_reset()))),
            seven_day: Some(window(10.0, Some(reset_in(3 * 86_400)))),
            ..Default::default()
        },
    );
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(0),
        "the fresh pass prefers the dated-fresh beta over the undated emptier alpha"
    );
}

// ── walk order `soonest-weekly-reset`: a future `plan_ends` caps the key ─────
//
// A member loses what it leaves unspent when its week resets, and a canceled
// plan also loses it at its last day. So `soonest-weekly-reset` ranks each
// member by the earlier of its weekly reset and the start of its local
// `plan_ends` day while that day is today or later. A past `plan_ends` caps
// nothing, and `plan_renews` ranks nothing: a billing day loses no quota.

/// The local date `days` from today, the frame a plan date is read in.
fn local_day_in(days: i64) -> chrono::NaiveDate {
    let today = crate::format::local_day(now_epoch_secs()).expect("today resolves");
    today + chrono::Duration::days(days)
}

/// A clear member (10% of its 5h window and of its week), read fresh, whose
/// week resets `reset_secs` from now and whose plan is marked ending `plan_ends`.
fn weekly_member_resetting_in(
    name: &str,
    reset_secs: i64,
    plan_ends: Option<chrono::NaiveDate>,
) -> Fixture {
    let mut fixture = mark_fresh(profile_with_usage(
        name,
        Some(95.0),
        Some(usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(reset_in(reset_secs)))),
        )),
    ));
    fixture.profile.plan_ends = plan_ends;
    fixture
}

/// A clear member (10% of its 5h window and of its week), read fresh, whose
/// week resets `reset_days` from now and whose plan is marked ending `ends_in`
/// days from today.
fn weekly_member(name: &str, reset_days: i64, ends_in: Option<i64>) -> Fixture {
    weekly_member_resetting_in(name, reset_days * 86_400, ends_in.map(local_day_in))
}

/// A spent active: its live 5h window at 100%, no weekly window to rank by.
fn spent_active(name: &str) -> Fixture {
    profile_with_util(name, Some(95.0), Some(100.0))
}

/// One accept pass's `soonest-weekly-reset` visit order over `config`'s chain,
/// by name, as every walk sorts it.
fn soonest_order(config: &AppConfig, readings: &TestReadings) -> Vec<String> {
    let snap = snapshot_chain(config, &HashSet::new()).expect("snapshot");
    let active = snap
        .chain
        .iter()
        .position(|m| m.name == snap.active)
        .expect("the active is a chain member");
    ordered_walk(
        WalkOrder::SoonestWeeklyReset,
        active,
        snap.chain.len(),
        &|i| readings.usage.get(snap.chain[i].name.as_str()),
        &|i| snap.chain[i].plan_ends,
        crate::format::local_day(now_epoch_secs()),
    )
    .into_iter()
    .map(|i| snap.chain[i].name.to_string())
    .collect()
}

/// `config` under `soonest-weekly-reset` with `active` live: its visit order
/// and the walk's decision.
fn soonest_walk(
    mut config: AppConfig,
    readings: &TestReadings,
    active: &str,
) -> (Vec<String>, Option<SwitchAction>) {
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    config.state.active_profile = Some(active.into());
    (
        soonest_order(&config, readings),
        walk_config(&config, &HashSet::new(), readings),
    )
}

/// The [`soonest_walk`] answer that visits `order` and switches to `target`.
fn walked<const N: usize>(
    order: [&str; N],
    target: Option<&str>,
) -> (Vec<String>, Option<SwitchAction>) {
    (
        order.map(String::from).to_vec(),
        target.map(|name| SwitchAction::To(name.to_string())),
    )
}

/// A plan ending before its week resets loses its quota at the start of its
/// last day, so it ranks by that day: a (week +6d, plan ends +2d) walks ahead
/// of b (week +4d).
#[test]
fn walk_order_soonest_plan_ends_ranks_a_plan_ending_before_its_reset_by_that_day() {
    let (config, readings) = config_with_chain(
        vec![
            weekly_member("b", 4, None),
            weekly_member("a", 6, Some(2)),
            spent_active("gamma"),
        ],
        "gamma",
    );
    assert_eq!(
        soonest_walk(config, &readings, "gamma"),
        walked(["a", "b", "gamma"], Some("a")),
    );
}

/// The cap is the START of the last day, not its end: a's plan ends tomorrow
/// and n's week resets at local noon of that same day, so a ranks first by
/// midnight while a key at the day's end would put n first.
#[test]
fn walk_order_soonest_plan_ends_ranks_by_the_start_of_the_last_day_not_its_end() {
    crate::testutil::on_one_local_day(|today| {
        let last_day = today + chrono::Duration::days(1);
        let noon = last_day
            .and_hms_opt(12, 0, 0)
            .expect("noon is a valid time")
            .and_local_timezone(chrono::Local)
            .earliest()
            .expect("local noon resolves");
        let (config, readings) = config_with_chain(
            vec![
                weekly_member_resetting_in("n", noon.timestamp() - now_epoch_secs(), None),
                weekly_member_resetting_in("a", 6 * 86_400, Some(last_day)),
                spent_active("gamma"),
            ],
            "gamma",
        );
        assert_eq!(
            soonest_walk(config, &readings, "gamma"),
            walked(["a", "n", "gamma"], Some("a")),
            "a's last day starts before n's reset at noon of that same day"
        );
    });
}

/// A week resetting before the plan's last day ranks by the reset: a
/// (week +1d, plan ends +25d) walks ahead of c (+2d) and b (+3d), and moving
/// its end a day later changes nothing.
#[test]
fn walk_order_soonest_plan_ends_ranks_a_week_resetting_first_by_the_reset() {
    for ends_in in [25, 26] {
        let (config, readings) = config_with_chain(
            vec![
                weekly_member("b", 3, None),
                weekly_member("c", 2, None),
                weekly_member("a", 1, Some(ends_in)),
                spent_active("gamma"),
            ],
            "gamma",
        );
        assert_eq!(
            soonest_walk(config, &readings, "gamma"),
            walked(["a", "c", "b", "gamma"], Some("a")),
            "a's plan ends in {ends_in} days"
        );
    }
}

/// `plan_renews` ranks nothing. Two members billing a week apart keep
/// the visit order and the home of the same members with no plan dates on
/// every day across both billing days. A day passing is modelled by moving
/// both billing days one day earlier.
#[test]
fn walk_order_soonest_plan_ends_ranks_nothing_by_a_billing_day() {
    let chain = |renews: Option<i64>| {
        let mut a = weekly_member("a", 5, None);
        let mut b = weekly_member("b", 2, None);
        if let Some(day) = renews {
            a.profile.plan_renews = Some(local_day_in(day));
            b.profile.plan_renews = Some(local_day_in(day + 7));
        }
        config_with_chain(vec![a, b, weekly_member("c", 4, None)], "a")
    };
    let undated = |active: &str| {
        let (config, readings) = chain(None);
        soonest_walk(config, &readings, active)
    };
    let order = ["b", "c", "a"];
    assert_eq!(undated("a"), walked(order, Some("b")), "b resets first");
    assert_eq!(undated("c"), walked(order, Some("b")), "b resets first");
    assert_eq!(undated("b"), walked(order, None), "b is home and parks");
    for day in -12..=12 {
        for active in ["a", "b", "c"] {
            let (config, readings) = chain(Some(day));
            assert_eq!(
                soonest_walk(config, &readings, active),
                undated(active),
                "a bills in {day} days, b a week later, {active} active"
            );
        }
    }
}

/// A plan whose last day is past caps nothing: the member ranks by its
/// own reset exactly as with no `plan_ends`. A plan ending today is in its
/// last day and still caps.
#[test]
fn walk_order_soonest_plan_ends_reads_a_past_plan_end_as_no_cap() {
    crate::testutil::on_one_local_day(|today| {
        let walk = |ends: Option<chrono::NaiveDate>| {
            let mut a = weekly_member("a", 6, None);
            a.profile.plan_ends = ends;
            let (config, readings) = config_with_chain(
                vec![weekly_member("b", 4, None), a, spent_active("gamma")],
                "gamma",
            );
            soonest_walk(config, &readings, "gamma")
        };
        let by_reset = walked(["b", "a", "gamma"], Some("b"));
        assert_eq!(walk(None), by_reset, "no plan end: b resets first");
        assert_eq!(walk(today.pred_opt()), by_reset, "ended yesterday");
        assert_eq!(
            walk(Some(today)),
            walked(["a", "b", "gamma"], Some("a")),
            "today is the plan's last day"
        );
    });
}

/// The home walk reads the same capped key. With no `preferred`, a
/// canceled plan in its last week (it ends before every other member's reset)
/// becomes home and the walk parks there; a `preferred` member still wins.
#[test]
fn walk_order_soonest_plan_ends_walks_home_to_a_plan_in_its_last_week() {
    let walk = |active: &str, ends_in: Option<i64>, preferred: bool| {
        let y = weekly_member("y", 5, None);
        let y = if preferred { mark_preferred(y) } else { y };
        let (config, readings) = config_with_chain(
            vec![
                weekly_member("x", 3, None),
                y,
                weekly_member("c", 6, ends_in),
            ],
            active,
        );
        soonest_walk(config, &readings, active)
    };
    assert_eq!(
        walk("x", None, false),
        walked(["x", "y", "c"], None),
        "x resets first: it is home already"
    );
    assert_eq!(
        walk("x", Some(1), false),
        walked(["c", "x", "y"], Some("c")),
        "c's plan ends tomorrow, before every reset: it is home"
    );
    assert_eq!(
        walk("c", Some(1), false),
        walked(["c", "x", "y"], None),
        "landed on the ending plan, the walk parks"
    );
    assert_eq!(
        walk("x", Some(1), true),
        walked(["c", "x", "y"], Some("y")),
        "a preferred member still outranks the recomputed home"
    );
}

/// The cap orders only within one accept pass, never across the ladder: a spent
/// member whose plan ends tomorrow sorts first, yet is no headroom target.
#[test]
fn walk_order_soonest_plan_ends_never_reorders_across_the_accept_pass_ladder() {
    let mut spent = spent_active("spent");
    spent.profile.plan_ends = Some(local_day_in(1));
    let (config, readings) = config_with_chain(
        vec![
            spent,
            weekly_member("clear", 3, None),
            spent_active("gamma"),
        ],
        "gamma",
    );
    assert_eq!(
        soonest_walk(config, &readings, "gamma"),
        walked(["spent", "clear", "gamma"], Some("clear")),
    );
}

/// A clear chain member whose plan is marked ending on `plan_ends`.
fn plan_member(name: &str, plan_ends: Option<chrono::NaiveDate>) -> ChainMember {
    ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends,
    }
}

/// Recovery after a switch-off and `clauth start --auto` read the same
/// capped key. b's week resets in 3 days; a's in 6, but its plan ends in 2.
#[test]
fn walk_order_soonest_plan_ends_orders_recovery_and_the_start_walk() {
    let week = |reset_days: i64| {
        usage_both(
            Some(window(10.0, Some(live_reset()))),
            Some(window(10.0, Some(reset_in(reset_days * 86_400)))),
        )
    };
    let chain = vec![
        plan_member("b", None),
        plan_member("a", Some(local_day_in(2))),
    ];
    let store = store_with_infos(vec![("b", week(3)), ("a", week(6))]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "chain mode keeps the first recovered member in chain order"
    );
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::SoonestWeeklyReset),
        Some("a".to_string()),
        "a's plan ends before b's week resets"
    );

    let _sb = start_walk_sandbox(&["b", "a"]);
    let mut a = start_walk_profile("a");
    a.profile.plan_ends = Some(local_day_in(2));
    let (mut config, _readings) = config_with_chain(vec![start_walk_profile("b"), a], "b");
    let fetched = |reset_days: i64| UsageInfo {
        fetched_at: Some(crate::usage::now_ms() - 60_000),
        ..week(reset_days)
    };
    start_walk_write_usage("b", &fetched(3));
    start_walk_write_usage("a", &fetched(6));
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0), "chain order starts on b");
    config.state.walk_order = Some(WalkOrder::SoonestWeeklyReset);
    let (_rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(1), "a's plan ends before b's week resets");
}

// ── recovery_target ──────────────────────────────────────────────────────────
//
// After switch-off-all (no active profile), find a chain member whose
// utilization has dropped below its threshold.

#[test]
fn find_recovered_returns_first_member_below_threshold() {
    let members = vec![
        ChainMember {
            name: "a".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
        ChainMember {
            name: "b".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
    ];
    let store = store_with_utils(&[("a", 100.0), ("b", 40.0)]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
    );
    assert_eq!(
        find_recovered_member_for_test(
            &members,
            &store,
            &[ProfileName::from("b")],
            WalkOrder::Chain
        ),
        None,
        "a kick-rejected member's idle usage is not recovery — its account \
         still refuses inference"
    );
}

#[test]
fn find_recovered_skips_exhausted_members() {
    let members = vec![
        ChainMember {
            name: "a".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
        ChainMember {
            name: "b".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
    ];
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        None
    );
}

#[test]
fn find_recovered_returns_none_when_no_member_has_data() {
    let members = vec![
        ChainMember {
            name: "a".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
        ChainMember {
            name: "b".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
    ];
    let store = store_with_utils(&[]); // no usage data for any member
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        None
    );
}

#[test]
fn find_recovered_uses_threshold_per_member() {
    let members = vec![
        ChainMember {
            name: "a".into(),
            threshold: 90.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        }, // 95% util ≥ 90 → exhausted
        ChainMember {
            name: "b".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        }, // 94% util < 95 → recovered
    ];
    let store = store_with_utils(&[("a", 95.0), ("b", 94.0)]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
    );
}

// A member whose 5h window passed its reset has headroom again whatever its
// last-known utilization says — the wall clock recovered it (issue #2: a sole
// switched-off profile stayed "spent" forever on a stale 100% snapshot).
#[test]
fn find_recovered_recovers_when_window_expired() {
    let members = vec![ChainMember {
        name: "a".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }];
    let store = store_with_infos(vec![(
        "a",
        usage_info(Some(window(100.0, Some(expired_reset())))),
    )]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        Some("a".to_string()),
    );
}

// A fetched entry with no 5h window at all (idle account after a reset) is
// recovered; only an ABSENT store entry stays undecidable.
#[test]
fn find_recovered_recovers_when_windowless() {
    let members = vec![ChainMember {
        name: "a".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }];
    let store = store_with_infos(vec![("a", usage_info(None))]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        Some("a".to_string()),
    );
}

// No resets_at means the window can't be proven live, so it can't hold the
// member exhausted — same reading `five_hour_live` gives the auto-start leg.
#[test]
fn find_recovered_treats_missing_resets_at_as_lapsed() {
    let members = vec![ChainMember {
        name: "a".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }];
    let store = store_with_infos(vec![("a", usage_info(Some(window(100.0, None))))]);
    assert_eq!(
        find_recovered_member_for_test(&members, &store, &[], WalkOrder::Chain),
        Some("a".to_string()),
    );
}

// The scheduler-side gate must not switch away from an active whose spent
// window already reset — stale-high utilization, wall clock passed.
#[test]
fn auto_switch_ignores_expired_window_active() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(expired_reset()))))),
        ("b", usage_info(Some(window(50.0, Some(live_reset()))))),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// A chain member whose 100% window lapsed is a viable switch target again.
#[test]
fn walk_accepts_member_with_expired_window() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_info(Some(window(100.0, Some(expired_reset()))))),
            ),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".into()))
    );
}

// next_auto_switch_target: switch_off_when_spent off, spent chain → legacy None.
#[test]
fn auto_switch_wrap_off_disabled_stays_put() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 100.0)]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// ── AUTH-1: auth-broken members excluded from the chain walk ──────────────────
//
// A member whose OAuth refresh is revoked/invalid (`AppState::auth_broken`) must
// never be picked as a switch target — installing its dead token would log out
// every running claude (Incident C). Excluded in the headroom pass AND the sink
// pass, on both the config-side and scheduler-side walks.

// walk: broken member with headroom is skipped; the next viable one wins.
#[test]
fn walk_skips_broken_member_picks_next() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted
            profile_with_util("b", Some(95.0), Some(20.0)),  // headroom but broken
            profile_with_util("c", Some(95.0), Some(20.0)),  // headroom, viable
        ],
        "a",
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into()))
    );
}

// walk: the only non-active member is broken → nothing viable → None.
#[test]
fn walk_returns_none_when_only_alternative_is_broken() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted
            profile_with_util("b", Some(95.0), Some(20.0)),  // headroom but broken
        ],
        "a",
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// next_auto_switch_target: the scheduler-side walk skips broken members too
// (snapshot_chain carries `auth_broken` into ChainSnapshot.broken).
#[test]
fn auto_switch_skips_broken_member_picks_next() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(snap.broken.iter().any(|n| n == "b"));
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".into())),
    );
}

// A broken 100%-sink is excluded from the sink pass: with wrap-off on and no
// other viable member, the chain switches OFF rather than installing the dead
// sink's token.
#[test]
fn walk_broken_sink_wrap_off_switches_off() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted, not a sink
            profile_with_util("b", Some(100.0), Some(100.0)), // sink — but broken
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

// ── canceled subscription: excluded from selection, own blocked-reason chip ───
//
// A canceled account keeps a stale low-utilization 5h window (filip2 cached at 5h
// 5%), so by headroom it looks like a PRIME rotation target — yet every session
// started there 403s. Treated like `broken`: skipped as a candidate on both
// walks, and a canceled ACTIVE is itself a switch trigger.

// walk: a canceled member with idle-looking headroom is skipped; the
// next viable member wins.
#[test]
fn walk_skips_canceled_member_picks_next() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted
            profile_with_usage("b", Some(95.0), Some(canceled_usage())), // headroom but canceled
            profile_with_util("c", Some(95.0), Some(20.0)),  // headroom, viable
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into())),
    );
}

// walk: the only alternative is canceled → nothing viable → None.
#[test]
fn walk_returns_none_when_only_alternative_is_canceled() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_usage("b", Some(95.0), Some(canceled_usage())),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// next_auto_switch_target: the scheduler-side walk skips a canceled member too,
// reading the canceled state straight off the usage snapshot.
#[test]
fn auto_switch_skips_canceled_member_picks_next() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", canceled_usage()),
        ("c", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".into())),
    );
}

// ── disabled: USER CHOICE exclusion, broader than auth_broken ────────────────
//
// A disabled account stays in `fallback_chain` on disk (the TUI still lists
// it) but must never be picked as a switch source, target, or last_resort
// sink by either walk. Treated the same as `broken`/`canceled` by the walk,
// but never surfaced as a chip reason here (render-only, a later pair's job).

// walk: chain [a, b(disabled), c] — b has headroom but is disabled, so
// c (also headroom) is picked instead. Pins the exact spec scenario.
#[test]
fn walk_skips_disabled_member_picks_next() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted
            mark_disabled(profile_with_util("b", Some(95.0), Some(20.0))), // headroom but disabled
            profile_with_util("c", Some(95.0), Some(20.0)),  // headroom, viable
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into())),
    );
}

// walk: the only alternative is disabled → nothing viable → None.
#[test]
fn walk_returns_none_when_only_alternative_is_disabled() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_disabled(profile_with_util("b", Some(95.0), Some(20.0))),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// A disabled member marked `last_resort` must never serve as the chain's
// sink — active (not itself a sink) has nothing viable to migrate to, so the
// walk returns None instead of parking on the disabled sink.
#[test]
fn walk_disabled_last_resort_is_never_a_sink() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted, not a sink
            mark_disabled(mark_last_resort(profile_with_util(
                "b",
                Some(80.0),
                Some(100.0),
            ))),
        ],
        "a",
    );
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// next_auto_switch_target: the scheduler-side walk skips a disabled member too
// (snapshot_chain drops it out of ChainSnapshot.chain entirely).
#[test]
fn auto_switch_skips_disabled_member_picks_next() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            mark_disabled(profile_with_util("b", Some(95.0), None)),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(
        !snap.chain.iter().any(|m| m.name == "b"),
        "a disabled member must not enter the snapshot's chain at all"
    );
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".into())),
    );
}

// A disabled ACTIVE must never wedge the scheduler-side walk. Unlike a
// disabled non-active member (dropped from `.chain` above), the active slot
// has to stay RESOLVABLE: `next_auto_switch_target_with_usage` looks itself up
// via `snapshot.chain.iter().position(|m| m.name == snapshot.active)`, and a
// missing active means that `?` returns `None` every tick forever — no
// candidate ever gets evaluated again. `disabled` is a candidate-only
// exclusion (mirrors the walk's own skip closure, which never skips
// `chain[i] == active`), never a reason to drop the active itself.
#[test]
fn auto_switch_disabled_active_still_evaluates_instead_of_wedging() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_disabled(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new())
        .expect("snapshot must resolve even with a disabled active");
    assert!(
        snap.chain.iter().any(|m| m.name == "a"),
        "the active member must stay in the snapshot's chain even when disabled — \
         next_auto_switch_target_with_usage's position() lookup wedges forever otherwise"
    );
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
        "a disabled active must still be evaluated and walked away from, not stuck forever"
    );
}

// A canceled ACTIVE whose cached window reads as idle headroom still triggers
// the walk — every request 403s, so staying is fatal (mirrors AUTH-4).
#[test]
fn auto_switch_canceled_active_walks_away_despite_headroom() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", canceled_usage()), // active, canceled, 5% (idle headroom)
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
    );
}

// The render-only chip mirrors the walk: a canceled profile reports the
// dead-first `Canceled` reason, above every quota/limiter block.
#[test]
fn blocked_reason_reports_canceled_first() {
    let (config, readings) = config_with_chain(
        vec![profile_with_usage("a", Some(95.0), Some(canceled_usage()))],
        "a",
    );
    let profile = config
        .find(&crate::profile::ProfileName::from("a"))
        .expect("profile");
    assert_eq!(
        blocked_reason(
            &config,
            profile,
            None,
            &HashSet::new(),
            readings.usage.get(profile.name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::Canceled),
    );

    // A genuine free account (no canceled status) with headroom is NOT blocked.
    let (config, readings) =
        config_with_chain(vec![profile_with_util("a", Some(95.0), Some(20.0))], "a");
    let profile = config
        .find(&crate::profile::ProfileName::from("a"))
        .expect("profile");
    assert_eq!(
        blocked_reason(
            &config,
            profile,
            None,
            &HashSet::new(),
            readings.usage.get(profile.name.as_str()),
            None,
            false
        ),
        None
    );
}

// ── AUTH-4: an auth-broken ACTIVE is itself a switch trigger ──────────────────
//
// A dead login can never produce a fresh usage read again, so its store entry
// freezes at whatever it last held — typically a lapsed 5h window that reads
// as idle headroom. Gating the walk on the active's exhaustion therefore
// wedged the daemon on the dead account forever while a viable sibling idled
// (observed 2026-07-09: the active broke mid-window; the next member sat at
// 0%). The broken flag is terminal-confirmed (set only after a rejected
// refresh AND a failed live-mirror adopt), so walking away is the only move
// that keeps the machine serving.

// Broken active whose frozen last read is a lapsed window (reads as idle
// headroom, NOT exhausted) → the walk runs anyway and leaves for the sibling.
#[test]
fn auto_switch_broken_active_walks_away_despite_stale_headroom() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("a"), true);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        // The active's last-ever read: maxed on a window that has since
        // lapsed — the exact frozen shape the wedge held.
        ("a", usage_info(Some(window(100.0, Some(expired_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
    );
}

// Kick-rejected active (the messages limiter refusing its inference while
// `/usage` stays green): idle-looking usage must not hold the chain on it —
// the walk bypasses the exhaustion gate exactly like `broken` and leaves for
// the healthy sibling.
#[test]
fn auto_switch_kick_rejected_active_walks_away_despite_idle_usage() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.kick_rejected = vec![ProfileName::from("a")];
    let store = store_with_infos(vec![
        // The rejected active's live read: an idle, lapsed window — exactly the
        // shape the 2026-07-15 outage froze uwuclxdy in while healthy siblings
        // idled with live windows.
        ("a", usage_info(Some(window(2.0, Some(expired_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
    );
}

// A kick-rejected CANDIDATE is walked around in both passes — headroom and
// last-resort alike — because its account rejects inference no matter how idle
// its usage reads.
#[test]
fn auto_switch_never_targets_a_kick_rejected_member() {
    let mut profiles = vec![
        profile_with_util("a", Some(95.0), None),
        profile_with_util("b", Some(95.0), None),
        profile_with_util("c", Some(95.0), None),
    ];
    profiles[2].profile.last_resort = true;
    let (config, _readings) = config_with_chain(profiles, "a");
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.kick_rejected = vec![ProfileName::from("b")];
    let store = store_with_infos(vec![
        // Exhausted active, idle-but-rejected b → the walk must land on c.
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(5.0, Some(live_reset()))))),
        ("c", usage_info(Some(window(20.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".into())),
    );

    // Same chain with the rejection also covering the last resort: nothing
    // viable remains and the active stays put (no Off — switch_off_when_spent is unset).
    snap.kick_rejected = vec![ProfileName::from("b"), ProfileName::from("c")];
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// A dead-reading ACTIVE (issue #83: deep-stuck `RateLimited` with a windowless
// or absent store entry — the channel that would prove exhaustion can never
// answer): the walk bypasses the exhaustion gate exactly like
// `broken`/`kick_rejected`/`canceled` and leaves for the healthy sibling —
// windowless reads as never-exhausted, which held the chain on the member
// forever while the sibling idled.
#[test]
fn auto_switch_reading_dead_active_walks_away_despite_no_windows() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.reading_dead = vec![ProfileName::from("a")];
    // Issue #83's sibling was polled fine (clear and Fresh); fresh is the
    // walk's measure of a readable target.
    snap.fresh = vec![ProfileName::from("b")];
    let store = store_with_infos(vec![
        // The dead channel's frozen read: the plan-only cold fill, no windows.
        ("a", usage_info(None)),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
    );
}

// The bypass moves the chain OFF a dead-reading active but never signs it out:
// `Off` keys on REAL exhaustion, which a windowless entry cannot prove — same
// principle as AUTH-4's broken-but-unspent active. With the halt flag armed and
// no viable sibling, the walk stays put rather than going `Off`.
#[test]
fn a_reading_dead_active_is_never_switched_off() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.reading_dead = vec![ProfileName::from("a")];
    let store = store_with_infos(vec![
        ("a", usage_info(None)),
        ("b", usage_info(Some(window(100.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a dead-reading active is unknowable, not spent — no sign-out over a dead channel"
    );
}

// `reading_dead` is deliberately NOT a candidate-side exclusion, unlike
// `broken`/`kick_rejected`: a windowless member is the walk's only-safe
// headroom guess (it may never have been polled), and the dead channel says
// nothing about the account behind it. An exhausted active may still move
// ONTO one, as a target of last preference behind every readable clear member.
#[test]
fn a_reading_dead_member_remains_a_walk_target() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.reading_dead = vec![ProfileName::from("b")];
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(None)),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".into())),
    );
}

/// Walk from `active` over a frozen snapshot and usage map, with `fresh` and
/// `reading_dead` as the scenario sets them.
fn walk_as(
    snapshot: &ChainSnapshot,
    usage: &HashMap<String, UsageInfo>,
    fresh: &[ProfileName],
    reading_dead: &[&str],
    active: &str,
) -> Option<SwitchAction> {
    let mut snap = snapshot.clone();
    snap.active = ProfileName::from(active);
    snap.fresh = fresh.to_vec();
    snap.reading_dead = reading_dead
        .iter()
        .map(|name| ProfileName::from(*name))
        .collect();
    let store = Arc::new(RankedMutex::new(usage.clone()));
    next_auto_switch_target(&snap, &store)
}

/// Issue #192's first incident: two unreadable members and a third that
/// crosses its 5h line. The spent member may leave for one of the unreadable
/// ones, and the next walk must stay there instead of bouncing back and forth.
#[test]
fn issue_192_two_unreadable_members_do_not_bounce() {
    let (config, mut readings) = config_with_chain(
        vec![
            profile_with_usage("a", Some(95.0), Some(usage_info(None))),
            profile_with_usage("b", Some(95.0), Some(usage_info(None))),
            profile_with_util("c", Some(95.0), Some(94.0)),
        ],
        "c",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let dead = ["a", "b"];
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, "c"),
        None,
        "at 94 % the active is under its line and stays put"
    );
    readings.usage.insert(
        "c".to_string(),
        usage_info(Some(window(96.0, Some(live_reset())))),
    );
    let target = match walk_as(&snap, &readings.usage, &readings.fresh, &dead, "c") {
        Some(SwitchAction::To(name)) => name,
        other => panic!("expected a switch to an unreadable member, got {other:?}"),
    };
    assert!(
        dead.contains(&target.as_str()),
        "the switch target {target} must be one of the unreadable members"
    );
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, &target),
        None,
        "the walk from {target} must stay put instead of bouncing to the other unreadable member"
    );
}

/// Issue #192's second incident, on its real data: A sits at its `7d fable`
/// line; B's polls are refused with no 5h window and room (`7d` 2 %); C's
/// polls are refused with a lapsed 5h window and `7d fable` 92 %. C is not
/// `reading_dead` (it still holds a window) and neither B nor C is fresh, so
/// the walk takes the first clear member in chain order — B — and stays there.
#[test]
fn issue_192_second_incident_keeps_the_idle_unreadable_member() {
    let (config, readings) = config_with_chain(
        vec![
            mark_fresh(profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_with_scoped(
                    40.0,
                    60.0,
                    vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
                )),
            )),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            profile_with_usage(
                "c",
                Some(95.0),
                Some(UsageInfo {
                    five_hour: Some(window(40.0, Some(expired_reset()))),
                    seven_day: Some(window(2.0, Some(week_reset()))),
                    weekly_scoped: vec![scoped_window("7d fable", 92.0, Some(week_reset()))],
                    ..UsageInfo::default()
                }),
            ),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let dead = ["b"];
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, "a"),
        Some(SwitchAction::To("b".into())),
        "A leaves its scoped line for the idle unreadable B, not the stale C"
    );
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, "b"),
        None,
        "B is idle and unreadable: the walk must keep it rather than move to C"
    );
}

/// Once A reads fresh and clear again, the unreadable active leaves for A —
/// even with the stale C earlier in chain order — and A then stays put.
#[test]
fn issue_192_a_recovered_readable_member_is_preferred_over_a_stale_one() {
    let (config, readings) = config_with_chain(
        vec![
            mark_fresh(profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_with_scoped(
                    10.0,
                    20.0,
                    vec![scoped_window("7d fable", 10.0, Some(week_reset()))],
                )),
            )),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            profile_with_usage(
                "c",
                Some(95.0),
                Some(UsageInfo {
                    five_hour: Some(window(40.0, Some(expired_reset()))),
                    seven_day: Some(window(2.0, Some(week_reset()))),
                    weekly_scoped: vec![scoped_window("7d fable", 92.0, Some(week_reset()))],
                    ..UsageInfo::default()
                }),
            ),
        ],
        "b",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let dead = ["b"];
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, "b"),
        Some(SwitchAction::To("a".into())),
        "the fresh clear A must outrank the stale C earlier in chain order"
    );
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &dead, "a"),
        None,
        "A is readable and clear: the walk stays on it"
    );
}

/// The per-session walk and the global one move alike on the same facts: a
/// spent active reaches the idle unreadable member from both, and an unreadable
/// active stays put from both rather than moving to the stale sibling.
#[test]
fn issue_192_the_session_walk_and_the_global_walk_agree() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            profile_with_usage(
                "c",
                Some(95.0),
                Some(UsageInfo {
                    five_hour: Some(window(40.0, Some(expired_reset()))),
                    seven_day: Some(window(2.0, Some(week_reset()))),
                    weekly_scoped: vec![scoped_window("7d fable", 92.0, Some(week_reset()))],
                    ..UsageInfo::default()
                }),
            ),
        ],
        "a",
    );
    let global = snapshot_chain(&config, &HashSet::new()).expect("global snapshot");
    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);
    let session =
        snapshot_session_chain(&config, &ProfileName::from("b"), &launch, &HashSet::new())
            .expect("session snapshot");
    let dead = ["b"];
    for active in ["a", "b", "c"] {
        assert_eq!(
            walk_as(&session, &readings.usage, &readings.fresh, &dead, active),
            walk_as(&global, &readings.usage, &readings.fresh, &dead, active),
            "the session and global walks disagree starting from {active}"
        );
    }
    assert_eq!(
        walk_as(&session, &readings.usage, &readings.fresh, &dead, "a"),
        Some(SwitchAction::To("b".into())),
    );
    assert_eq!(
        walk_as(&session, &readings.usage, &readings.fresh, &dead, "b"),
        None,
    );
}

/// A fresh account with free quota that is on record as refusing a paid
/// request is still a leave target for an unreadable active, in the global walk
/// and in a session that needs no credits. A session with a credit demand
/// stays: the account would refuse it, and the refusal would send it back.
#[test]
fn issue_192_an_unreadable_active_leaves_for_a_fresh_credit_refused_account() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            mark_fresh(profile_with_util("b", Some(95.0), Some(10.0))),
        ],
        "a",
    );
    let mut global = snapshot_chain(&config, &HashSet::new()).expect("global snapshot");
    global.credit_skip = vec![ProfileName::from("b")];
    assert_eq!(
        walk_as(&global, &readings.usage, &readings.fresh, &["a"], "a"),
        Some(SwitchAction::To("b".into())),
        "the global walk leaves the unreadable active for the fresh refusing account"
    );

    let launch = LaunchTransport::of(&profile_with_util("a", None, None).profile);
    let mut session =
        snapshot_session_chain(&config, &ProfileName::from("a"), &launch, &HashSet::new())
            .expect("session snapshot");
    session.fresh = readings.fresh.clone();
    session.reading_dead = vec![ProfileName::from("a")];
    session.credit_refused = vec![ProfileName::from("b")];
    let nothing = HashSet::new();
    assert_eq!(
        next_auto_switch_target_with_usage(
            &session,
            &readings.usage,
            &nothing,
            ActiveBurnRate::FromDisk,
            false,
            true,
        ),
        None,
        "a session with a credit demand never hops onto an account that refuses it"
    );
    session.credit_refused.clear();
    assert_eq!(
        next_auto_switch_target_with_usage(
            &session,
            &readings.usage,
            &nothing,
            ActiveBurnRate::FromDisk,
            false,
            false,
        ),
        Some(SwitchAction::To("b".into())),
        "without a credit demand the session walk moves there as a plain fresh clear member"
    );
}

/// A fresh, clear member always outranks an unreadable one that sits earlier
/// in walk order, both on the hop off a spent account and on the hop off an
/// account at its per-model weekly line.
#[test]
fn a_fresh_clear_member_outranks_a_reading_dead_one() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            mark_fresh(profile_with_util("c", Some(95.0), Some(10.0))),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "a"),
        Some(SwitchAction::To("c".into())),
        "the spent active prefers the fresh clear C over the unreadable B"
    );

    let (config, readings) = config_with_chain(
        vec![
            mark_fresh(profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_with_scoped(
                    40.0,
                    60.0,
                    vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
                )),
            )),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
            mark_fresh(profile_with_util("c", Some(95.0), Some(10.0))),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "a"),
        Some(SwitchAction::To("c".into())),
        "the scoped-blocked active prefers the fresh clear C over the unreadable B"
    );
}

/// An unreadable active is never left for a sink past its weekly line, a spent
/// sink, an account that costs money, or another unreadable one: only a fresh
/// member with headroom moves it.
#[test]
fn a_reading_dead_active_is_not_left_for_a_sink_or_a_costed_account() {
    let dead_targets: [(&str, Fixture); 3] = [
        (
            "spend-armed",
            mark_fresh(spend_member("c", 20.0, 0.0, Some(50.0))),
        ),
        (
            "spent sink",
            mark_fresh(mark_last_resort(profile_with_util(
                "c",
                Some(95.0),
                Some(100.0),
            ))),
        ),
        (
            "serving sink",
            mark_fresh(mark_last_resort(profile_with_usage(
                "c",
                Some(95.0),
                Some(usage_both(
                    Some(window(10.0, Some(live_reset()))),
                    Some(window(99.0, Some(week_reset()))),
                )),
            ))),
        ),
    ];
    for (label, target) in dead_targets {
        let (mut config, readings) = config_with_chain(
            vec![
                profile_with_usage("b", Some(95.0), Some(usage_info(None))),
                target,
            ],
            "b",
        );
        config.state.spend_budget_switching = true;
        let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
        assert_eq!(
            walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
            None,
            "the unreadable active must stay put rather than move to the {label}"
        );
    }
}

/// A fresh sink with headroom is taken from an unreadable active only when no
/// other fresh member has headroom, wherever the sink sits in the chain.
#[test]
fn a_reading_dead_active_takes_a_sink_with_headroom_last() {
    for (third_util, expected) in [(10.0, "c"), (100.0, "sink")] {
        let (config, readings) = config_with_chain(
            vec![
                profile_with_usage("b", Some(95.0), Some(usage_info(None))),
                mark_fresh(mark_last_resort(profile_with_util(
                    "sink",
                    Some(95.0),
                    Some(10.0),
                ))),
                mark_fresh(profile_with_util("c", Some(95.0), Some(third_util))),
            ],
            "b",
        );
        let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
        assert_eq!(
            walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
            Some(SwitchAction::To(expected.into())),
            "c at 5h {third_util} %"
        );
    }
}

/// An unreadable active at its per-model weekly line still leaves for a stale
/// clear member when no fresh one has headroom: it refuses that model's
/// requests, and no walk returns to it.
#[test]
fn a_reading_dead_active_at_its_scoped_line_leaves_for_a_stale_member() {
    let (config, readings) = config_with_chain(
        vec![
            state_fixture("b", WalkAccountState::UnreadableScoped),
            state_fixture("c", WalkAccountState::StaleClear),
        ],
        "b",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
        Some(SwitchAction::To("c".into())),
    );
}

/// A forced leave still walks a reading-dead active through the full ladder,
/// exactly as it did before the last-preference rule.
#[test]
fn a_forced_leave_still_walks_a_reading_dead_active() {
    // Broken active: a spend-armed sibling is reachable only through the full
    // ladder, and the broken flag keeps it reachable.
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage("b", Some(95.0), Some(usage_info(None))),
            mark_fresh(spend_member("c", 20.0, 0.0, Some(50.0))),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    config.set_auth_broken(&ProfileName::from("b"), true);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
        Some(SwitchAction::To("c".into())),
        "a broken active still leaves for the spend-armed sibling"
    );

    // Kick-rejected active: the same full ladder.
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage("b", Some(95.0), Some(usage_info(None))),
            mark_fresh(spend_member("c", 20.0, 0.0, Some(50.0))),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.kick_rejected = vec![ProfileName::from("b")];
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
        Some(SwitchAction::To("c".into())),
        "a kick-rejected active still leaves for the spend-armed sibling"
    );

    // Canceled active: the windowless canceled reading is both reading-dead and
    // a service refusal, so the forced leave still reaches the sibling.
    let canceled_windowless = UsageInfo {
        plan: Some(PlanInfo {
            tier: PlanTier::Free,
            plan_display_name: None,
            subscription_status: Some("canceled".to_string()),
            codex_plan: None,
            email: None,
        }),
        ..UsageInfo::default()
    };
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage("b", Some(95.0), Some(canceled_windowless)),
            mark_fresh(spend_member("c", 20.0, 0.0, Some(50.0))),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["b"], "b"),
        Some(SwitchAction::To("c".into())),
        "a canceled active still leaves for the spend-armed sibling"
    );

    // A credit leave (must_leave): an unreadable sibling is reachable again.
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage("b", Some(95.0), Some(usage_info(None))),
            profile_with_usage(
                "c",
                Some(95.0),
                Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
            ),
        ],
        "b",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.active = ProfileName::from("b");
    snap.reading_dead = vec![ProfileName::from("b"), ProfileName::from("c")];
    let nothing = HashSet::new();
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &readings.usage,
            &nothing,
            ActiveBurnRate::FromDisk,
            true,
            true,
        ),
        Some(SwitchAction::To("c".into())),
        "a credit-forced leave still takes the unreadable clear sibling"
    );
}

/// An unreadable active whose last figures still prove it spent (a live 7d
/// window at 100 %) counts as spent: the whole ladder applies, wrap-off `Off`
/// included, exactly as at the base.
#[test]
fn issue_192_a_reading_dead_active_at_its_weekly_hard_cap_switches_off() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_both(None, Some(window(100.0, Some(week_reset()))))),
            ),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        walk_as(&snap, &readings.usage, &readings.fresh, &["a"], "a"),
        Some(SwitchAction::Off),
        "an unreadable active proving a hard-capped week still signs every session out"
    );
}

/// Two accounts that both claim today (the same preferred weekday) and both
/// read fresh and clear: the walk stays on whichever of them is active, and a
/// third account still walks to one of them.
#[test]
fn issue_192_two_home_accounts_do_not_swap() {
    use chrono::Datelike as _;
    let today = chrono::Local::now().weekday();
    let home = |name: &str| {
        let mut fixture = profile_with_util(name, Some(95.0), Some(10.0));
        fixture.profile.preferred_days = vec![today];
        mark_fresh(fixture)
    };
    let (config, readings) = config_with_chain(
        vec![
            home("a"),
            home("b"),
            mark_fresh(profile_with_util("c", Some(95.0), Some(10.0))),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    for active in ["a", "b"] {
        assert_eq!(
            walk_as(&snap, &readings.usage, &readings.fresh, &[], active),
            None,
            "an active home account must not leave for the other home account"
        );
    }
    let from_c = walk_as(&snap, &readings.usage, &readings.fresh, &[], "c");
    assert!(
        matches!(&from_c, Some(SwitchAction::To(name)) if name == "a" || name == "b"),
        "a third account still walks to one of the home accounts, got {from_c:?}"
    );
}

/// The reading shapes the walk-property enumeration draws from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkAccountState {
    Clear,
    StaleClear,
    Spent,
    Unreadable,
    UnreadableSpent,
    UnreadableScoped,
    SinkWithRoom,
    SinkPastSoftLine,
    SpentSink,
    SpendArmed,
    Preferred,
}

impl WalkAccountState {
    const ALL: [Self; 11] = [
        Self::Clear,
        Self::StaleClear,
        Self::Spent,
        Self::Unreadable,
        Self::UnreadableSpent,
        Self::UnreadableScoped,
        Self::SinkWithRoom,
        Self::SinkPastSoftLine,
        Self::SpentSink,
        Self::SpendArmed,
        Self::Preferred,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Clear => "fresh clear",
            Self::StaleClear => "stale clear",
            Self::Spent => "spent",
            Self::Unreadable => "unreadable",
            Self::UnreadableSpent => "unreadable and proven spent",
            Self::UnreadableScoped => "unreadable at its per-model line",
            Self::SinkWithRoom => "sink with room",
            Self::SinkPastSoftLine => "sink past its weekly line",
            Self::SpentSink => "spent sink",
            Self::SpendArmed => "spend-armed",
            Self::Preferred => "preferred",
        }
    }
}

fn state_fixture(name: &str, state: WalkAccountState) -> Fixture {
    match state {
        WalkAccountState::Clear => mark_fresh(profile_with_util(name, Some(95.0), Some(10.0))),
        WalkAccountState::StaleClear => profile_with_util(name, Some(95.0), Some(10.0)),
        WalkAccountState::Spent => mark_fresh(profile_with_util(name, Some(95.0), Some(100.0))),
        WalkAccountState::Unreadable => profile_with_usage(
            name,
            Some(95.0),
            Some(usage_both(None, Some(window(2.0, Some(week_reset()))))),
        ),
        WalkAccountState::UnreadableSpent => profile_with_usage(
            name,
            Some(95.0),
            Some(usage_both(None, Some(window(100.0, Some(week_reset()))))),
        ),
        WalkAccountState::UnreadableScoped => profile_with_usage(
            name,
            Some(95.0),
            Some(UsageInfo {
                weekly_scoped: vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
                ..usage_both(None, Some(window(20.0, Some(week_reset()))))
            }),
        ),
        WalkAccountState::SinkWithRoom => mark_fresh(mark_last_resort(profile_with_util(
            name,
            Some(95.0),
            Some(10.0),
        ))),
        WalkAccountState::SinkPastSoftLine => mark_fresh(mark_last_resort(profile_with_usage(
            name,
            Some(95.0),
            Some(usage_both(
                Some(window(10.0, Some(live_reset()))),
                Some(window(99.0, Some(week_reset()))),
            )),
        ))),
        WalkAccountState::SpentSink => mark_fresh(mark_last_resort(profile_with_util(
            name,
            Some(95.0),
            Some(100.0),
        ))),
        WalkAccountState::SpendArmed => mark_fresh(spend_member(name, 20.0, 0.0, Some(50.0))),
        WalkAccountState::Preferred => mark_fresh(mark_preferred(profile_with_util(
            name,
            Some(95.0),
            Some(10.0),
        ))),
    }
}

/// Over every chain of three accounts drawn from the reading shapes,
/// applying the walk again and again on unchanged facts with nothing forcing a
/// leave never returns to an account it has left. No chain is exempt.
#[test]
fn a_walk_never_returns_to_a_member_it_left() {
    let names = ["a", "b", "c"];
    let mut bounces = Vec::new();
    for first in WalkAccountState::ALL {
        for second in WalkAccountState::ALL {
            for third in WalkAccountState::ALL {
                let states = [first, second, third];
                let fixtures: Vec<Fixture> = names
                    .iter()
                    .zip(states)
                    .map(|(name, state)| state_fixture(name, state))
                    .collect();
                let (mut config, readings) = config_with_chain(fixtures, "a");
                config.state.spend_budget_switching = true;
                let mut snapshot = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
                snapshot.fresh = readings.fresh;
                snapshot.reading_dead = names
                    .iter()
                    .zip(states)
                    .filter(|(_, state)| {
                        matches!(
                            state,
                            WalkAccountState::Unreadable
                                | WalkAccountState::UnreadableSpent
                                | WalkAccountState::UnreadableScoped
                        )
                    })
                    .map(|(name, _)| ProfileName::from(*name))
                    .collect();
                let store = Arc::new(RankedMutex::new(readings.usage));
                for start in 0..names.len() {
                    let mut visited = vec![start];
                    let mut active = start;
                    loop {
                        let mut snap = snapshot.clone();
                        snap.active = ProfileName::from(names[active]);
                        let next = match next_auto_switch_target(&snap, &store) {
                            Some(SwitchAction::To(target)) => names
                                .iter()
                                .position(|name| *name == target.as_str())
                                .expect("the target is a chain member"),
                            _ => break,
                        };
                        if let Some(seen) = visited.iter().position(|&i| i == next) {
                            let labels: Vec<&str> =
                                states.iter().map(|state| state.label()).collect();
                            bounces.push(format!(
                                "{labels:?} start={} cycle={:?}",
                                names[start],
                                visited[seen..]
                                    .iter()
                                    .chain(std::iter::once(&next))
                                    .map(|&i| names[i])
                                    .collect::<Vec<_>>()
                            ));
                            break;
                        }
                        visited.push(next);
                        active = next;
                    }
                }
            }
        }
    }
    assert!(bounces.is_empty(), "bouncing chains: {bounces:?}");
}

// Fresh-PREFERENCE walk: `walk_config` folds the `mark_fresh` set into
// `ChainSnapshot::fresh` (the same fill the scheduler's scan runs from the
// `StatusStore` the ACTIVE gate consults), so the config-side scenarios drive
// the one shared walk with no drift.

// Two members have headroom and the one the walk reaches FIRST is stale: the
// fresh member wins anyway, since pass 1a outranks walk order.
#[test]
fn walk_prefers_fresh_member_over_earlier_stale_one() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(10.0)),
            mark_fresh(profile_with_util("c", Some(95.0), Some(20.0))),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string())),
        "b is reached first but its read is stale — the trusted c must win"
    );
}

#[test]
fn auto_switch_prefers_fresh_member_over_earlier_stale_one() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![ProfileName::from("c")];
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0), ("c", 20.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "b is reached first but is absent from `fresh` — the trusted c must win"
    );
}

// The not-a-gate guard: with the only headroom candidate stale, pass 1b still
// accepts it. Freshness may reorder the walk, never veto it — an exhausted
// active must keep its escape (2026-06-28 target asymmetry).
#[test]
fn walk_still_picks_a_stale_member_when_no_fresh_one_has_headroom() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string())),
        "freshness is a preference, not a gate: the stale escape must stay open"
    );
}

#[test]
fn auto_switch_still_picks_a_stale_member_when_no_fresh_one_has_headroom() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(
        snap.fresh.is_empty(),
        "snapshot_chain cannot know freshness"
    );
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "freshness is a preference, not a gate: the stale escape must stay open"
    );
}

// ── return-to-preferred ────────────────────────────────────────────────────
// A healthy active that is not the operator's preferred (home) account walks
// back the moment preferred reads clear AND fresh. 3-member chains throughout,
// so the pass is actually selecting a target rather than accepting the only
// candidate — a bug that returned "first clear member" instead of "preferred"
// would pass on a 2-member chain and fail here.

// The core: work has drifted to the tail while the head is the home account.
// Preferred is clear and fresh, the active is healthy and fresh → come home.
// The pick is "a" specifically, never merely "some clear member": "b" is
// reached first in chain order from the active yet must be passed over.
#[test]
fn return_to_preferred_walks_a_drifted_active_home() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "c",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![
        ProfileName::from("a"),
        ProfileName::from("b"),
        ProfileName::from("c"),
    ];
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("a".to_string())),
        "a healthy active that is not preferred returns to the clear, fresh home account"
    );
}

// Self-limiting, no dwell timer: once the active IS preferred there is nothing
// to return to, so the pass produces no move even with the whole chain clear
// and fresh. This is what makes the return one-shot — the instant it fires the
// active becomes preferred and this guard bars any re-fire, so it can never
// ping-pong.
#[test]
fn return_to_preferred_is_a_no_op_once_already_home() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![
        ProfileName::from("a"),
        ProfileName::from("b"),
        ProfileName::from("c"),
    ];
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "already on the preferred account, there is nothing to return to"
    );
}

// The other half of the self-limiting argument: when preferred is the SPENT
// member (the only way the exhaustion walk could ever have left it), the return
// pass does not fire — the exhausted preferred active drops out of the
// healthy-active branch entirely and the exhaustion walk owns the move, leaving
// for a clear sibling. Return only ever pulls work TOWARD a clear preferred,
// never keeps it pinned to a spent one.
#[test]
fn a_spent_preferred_active_is_left_not_kept() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![
        ProfileName::from("a"),
        ProfileName::from("b"),
        ProfileName::from("c"),
    ];
    // Preferred active spent; b and c clear.
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "a spent preferred active is left for a clear sibling, not held on numbers it can't serve"
    );
}

// Freshness is a HARD gate on the TARGET here, unlike the exhaustion walk where
// a stale member is still an accepted escape. Preferred is clear but its read is
// NOT fresh (a Cached window hydrated idle but possibly near-blocked). A healthy
// active has no forced escape to preserve, so the return must NOT fire — moving
// live work onto an untrusted account is worse than staying on a working one.
#[test]
fn return_to_preferred_gated_on_target_freshness() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "c",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    // Active is fresh; preferred "a" is deliberately absent from `fresh`.
    snap.fresh = vec![ProfileName::from("b"), ProfileName::from("c")];
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a clear but stale preferred must not pull a healthy active home on an untrusted read"
    );
}

// The `clear` guard on the preferred TARGET: a fresh but exhausted preferred
// (live 5h window at 100%) must NOT pull a healthy active home. Without this
// guard the return fires on any fresh preferred regardless of headroom,
// stranding the operator on an account that can't serve. 3-member chain so
// "a" is genuinely selected past the other guards, not the only candidate.
#[test]
fn return_to_preferred_gated_on_target_clearance() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "c",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![
        ProfileName::from("a"),
        ProfileName::from("b"),
        ProfileName::from("c"),
    ];
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "an exhausted preferred must not pull a healthy active onto an account that can't serve"
    );
}

// Freshness is also a hard gate on the ACTIVE. A stuck-RateLimited active is
// frozen at an idle-looking read and is therefore never in `fresh`; its headroom
// numbers are the ones the scheduler declared untrustworthy. Preferred is clear
// AND fresh, yet the return must NOT fire, because moving off the active would
// act on numbers the code refuses to trust (scheduler.rs stuck-RateLimited
// invariant: real headroom stays put).
#[test]
fn return_to_preferred_gated_on_active_freshness() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(profile_with_util("a", Some(95.0), None)),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "c",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    // Preferred "a" is fresh; the active "c" is deliberately NOT (stuck).
    snap.fresh = vec![ProfileName::from("a"), ProfileName::from("b")];
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a stuck (non-fresh) active must not be moved even toward a clear, fresh preferred"
    );
}

// A preferred that cannot actually serve is skipped, each exclusion in turn:
// broken (dead token), kick-rejected (limiter refusing inference), and canceled
// (subscription 403). Its idle-looking usage must never pull work home onto an
// account that would reject every request.
#[test]
fn return_to_preferred_skips_a_broken_kick_rejected_or_canceled_preferred() {
    let base = || {
        config_with_chain(
            vec![
                mark_preferred(profile_with_util("a", Some(95.0), None)),
                profile_with_util("b", Some(95.0), None),
                profile_with_util("c", Some(95.0), None),
            ],
            "c",
        )
    };
    let fresh_all = || {
        vec![
            ProfileName::from("a"),
            ProfileName::from("b"),
            ProfileName::from("c"),
        ]
    };

    // Broken preferred.
    let (config, _readings) = base();
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.broken = vec![ProfileName::from("a")];
    snap.fresh = fresh_all();
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a broken preferred is unusable — no return"
    );

    // Kick-rejected preferred.
    let (config, _readings) = base();
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.kick_rejected = vec![ProfileName::from("a")];
    snap.fresh = fresh_all();
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a kick-rejected preferred rejects inference — no return"
    );

    // Canceled preferred: sourced from usage, not a snapshot flag.
    let (config, _readings) = base();
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = fresh_all();
    let store_canceled = store_with_infos(vec![
        ("a", canceled_usage()),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
        ("c", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store_canceled),
        None,
        "a canceled preferred 403s every request — no return"
    );
}

// ── spend budget: the money math (`spend_room`) ────────────────────────────
// Pure, and shared by both twins, so the dollar rules are pinned once here and
// the walk tests below only cover ordering.

// The load-bearing one: `is_visible()` is TRUE for an account carrying a stale
// limit with billing switched OFF (kerry, observed live 2026-07-17). Arming on
// it would hop the chain into an account that refuses the request, with money
// attached. Both halves are asserted so the contrast can't rot: if a later
// change makes `is_visible` mean "will bill", this test says so out loud.
#[test]
fn spend_room_needs_billing_actually_on_not_merely_visible() {
    // kerry's live shape, verbatim: billing off, a $50 limit still on file,
    // $31.07 spent under it. The ceiling is deliberately $50 so that arming on
    // `is_visible` would find real room ($45 - $31.07) and hop — a fixture
    // whose spend already exceeded the room would pass for the wrong reason.
    let billing_off = spend_block(false, 31.07, Some(50.0));
    assert!(
        billing_off.is_visible(),
        "precondition: this shape renders a bar — that is exactly the trap"
    );
    assert_eq!(spend_room(&billing_off, 50.0), None);

    // Flip billing on and the very same numbers do arm, proving the refusal
    // above came from `enabled` alone and not from the dollar math.
    let billing_on = spend_block(true, 31.07, Some(50.0));
    assert!(spend_room(&billing_on, 50.0).is_some());
}

// A $0 ceiling can never be entered for spend reasons, whatever the account
// allows — the "both defaults off = today's behavior" guarantee.
#[test]
fn spend_room_zero_or_negative_ceiling_never_arms() {
    let billing_on = spend_block(true, 0.0, Some(500.0));
    assert_eq!(spend_room(&billing_on, 0.0), None);
    assert_eq!(spend_room(&billing_on, -5.0), None);
}

// A non-finite ceiling is refused rather than treated as "no limit". Both are
// valid TOML floats: `inf` with no account cap yields infinite room (unlimited
// unattended spending), and NaN slips every `<= 0.0` test while `f64::min`
// silently drops it, arming at the account's full limit.
#[test]
fn spend_room_non_finite_ceiling_never_arms() {
    let uncapped = spend_block(true, 0.0, None);
    assert_eq!(spend_room(&uncapped, f64::INFINITY), None);
    assert_eq!(spend_room(&uncapped, f64::NAN), None);

    let capped = spend_block(true, 0.0, Some(500.0));
    assert_eq!(spend_room(&capped, f64::INFINITY), None);
    assert_eq!(
        spend_room(&capped, f64::NAN),
        None,
        "f64::min(NAN, cap) is the cap — a NaN ceiling must never inherit it"
    );
}

// Whichever cap binds first wins: the account's own limit can be lower than the
// member's ceiling, and then it — not the ceiling — sets the room.
#[test]
fn spend_room_binds_on_the_lower_of_account_cap_and_ceiling() {
    // Account cap $10 under a $100 ceiling → 90% of $10, less $4 spent.
    assert_eq!(
        spend_room(&spend_block(true, 4.0, Some(10.0)), 100.0),
        Some(5.0)
    );
    // Ceiling $10 under a $100 account cap → same room, other side binding.
    assert_eq!(
        spend_room(&spend_block(true, 4.0, Some(100.0)), 10.0),
        Some(5.0)
    );
    // Billing on with no declared account cap → the ceiling alone bounds it.
    assert_eq!(spend_room(&spend_block(true, 4.0, None), 10.0), Some(5.0));
}

// The 10% margin is a hard stop, not a hint: at or past it the member is done.
// The exact leftover a cent under the line is float noise, so only its sign is
// asserted; the line itself lands exactly (`0.9 * 10.0 == 9.0` in f64), so the
// at-the-margin and past-it cases pin an exact `None`.
#[test]
fn spend_room_stops_at_the_ninety_percent_margin() {
    assert!(spend_room(&spend_block(true, 8.99, Some(10.0)), 10.0).is_some());
    assert_eq!(spend_room(&spend_block(true, 9.0, Some(10.0)), 10.0), None);
    assert_eq!(spend_room(&spend_block(true, 50.0, Some(10.0)), 10.0), None);
}

// Unknown spend must refuse, not read as $0 spent. `RawMoney::to_dollars`
// returns `None` whenever `amount_minor` is absent or renamed, and `used` is the
// only input that bounds spending — so a wire rename defaulting it to 0 would
// hand back the full cap on an account that may already be maxed.
#[test]
fn spend_room_refuses_when_used_is_unknown() {
    let unknown = SpendInfo {
        enabled: true,
        used: None,
        limit: Some(50.0),
        percent: None,
        currency: None,
    };
    assert_eq!(spend_room(&unknown, 20.0), None);
}

// Two members with budget must not ping-pong. Once the chain is paying on one,
// every free-quota member has already been passed over, so hopping to the other
// paying member buys nothing and relinks live credentials every tick. Same loop
// guard `last_resort` carries, for the same reason.
#[test]
fn walk_does_not_hop_between_two_spend_armed_members() {
    let (mut config, mut readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "b is paying and still within budget: hopping to c gains nothing"
    );

    // A member with FREE quota still wins, though — the guard must not strand
    // the chain on a paying account when someone can serve for nothing.
    config.profiles[2] = profile_with_util("c", Some(95.0), Some(10.0)).profile;
    readings.usage.insert(
        "c".to_string(),
        usage_info(Some(window(10.0, Some(live_reset())))),
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string())),
        "free quota always beats staying on a paying active"
    );
}

#[test]
fn auto_switch_does_not_hop_between_two_spend_armed_members() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 20.0, 0.0, Some(50.0)),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "the scheduler must hold the same loop guard"
    );
}

// ── spend budget: the ceiling is a CAP, not just an entry gate ──────────────

// The walk skips the ACTIVE member in every pass, so nothing re-checks a
// spend-armed member once the chain has landed on it. Without a budget-aware
// halt it settles there and bills to the ACCOUNT's cap — `max_auto_spend` would
// silently mean "may start paying below this" rather than the ceiling it is
// named for. Asserted at the steady state (the armed member IS active), which
// is the tick the entry-side tests never reach.
#[test]
fn walk_over_budget_active_switches_off_by_default() {
    let (mut config, mut readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            // $4.60 spent against a $5 ceiling: past 90% of it, so the budget is
            // gone even though the ACCOUNT would happily bill to $50.
            spend_member("b", 5.0, 4.6, Some(50.0)),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    assert!(
        config.state.switch_off_when_budget_spent,
        "a spent budget halts by default"
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off),
        "the ceiling must stop the spending, not merely gate entry to it"
    );

    // Still inside the budget → keeps working, which is the point of the knob.
    readings.usage.insert(
        "b".to_string(),
        usage_spent_with_spend(spend_block(true, 1.0, Some(50.0))),
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "under budget, stay and bill"
    );
}

// `switch_off_when_budget_spent` is its own decision, not `switch_off_when_spent`'s: staying costs
// nothing when free quota runs out and costs money when a budget does, so an
// operator may want stay-on-active for one and switch-off-all for the other.
#[test]
fn walk_over_budget_active_can_be_told_to_keep_billing() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 5.0, 4.6, Some(50.0)),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    config.state.switch_off_when_budget_spent = false;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "explicitly told to stay on a spent budget: keeps billing"
    );

    // ...and `switch_off_when_spent` must not answer for it in either direction: on, it
    // halts a chain out of QUOTA, and this chain is out of MONEY.
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "switch_off_when_spent must not halt an over-budget active that was told to stay"
    );
}

// A free parking spot beats halting: moving to the sink stops the billing
// without signing anyone out, so the halt is the last resort, not the first.
#[test]
fn walk_over_budget_active_parks_on_a_sink_before_halting() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 5.0, 4.6, Some(50.0)),
            mark_last_resort(profile_with_util("c", Some(95.0), Some(100.0))),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string())),
        "park on the sink to stop billing rather than halting outright"
    );
}

// The bit-identical guarantee at the halt gate: with the master toggle off, a
// billing account over any ceiling must read `switch_off_when_spent` exactly like before.
#[test]
fn walk_over_budget_halt_is_inert_with_the_toggle_off() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 5.0, 4.6, Some(50.0)),
        ],
        "b",
    );
    assert!(!config.state.spend_budget_switching, "default is off");
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "switch_off_when_spent off + toggle off → stay, exactly like before the budget existed"
    );

    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off),
        "switch_off_when_spent on → Off, decided by switch_off_when_spent alone"
    );
}

// A plain subscription active must never reach the budget halt: `budget_spent`
// is what separates "out of money" from "out of quota", and reading it wrong
// would halt ordinary accounts that were only ever told to stay on active.
#[test]
fn budget_spent_never_fires_on_a_subscription_account() {
    let plain = usage_info(Some(window(100.0, Some(live_reset()))));
    assert!(
        !budget_spent(Some(&plain), true, 5.0),
        "no spend block at all"
    );

    let billing_off = usage_spent_with_spend(spend_block(false, 99.0, Some(50.0)));
    assert!(
        !budget_spent(Some(&billing_off), true, 5.0),
        "billing switched off: spending is not what is happening here"
    );

    let no_ceiling = usage_spent_with_spend(spend_block(true, 99.0, Some(50.0)));
    assert!(
        !budget_spent(Some(&no_ceiling), true, 0.0),
        "a $0 ceiling never opted in, so it can never be over budget"
    );
    assert!(
        !budget_spent(Some(&no_ceiling), false, 5.0),
        "master toggle off: the whole feature is inert"
    );
}

// The uncapped-config predicate behind both the Fallback card's DANGER tooltip
// and the daemon's boot warning. "Uncapped" is precisely: armed to spend, told
// to stay once the budget runs out, and no sink to be parked on instead —
// remove any one of those and something stops the billing.
#[test]
fn spend_is_uncapped_only_when_nothing_can_stop_the_billing() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 5.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    config.state.switch_off_when_budget_spent = false;
    assert!(
        spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "armed + stay-on-active + no sink = the ceiling never stops anything"
    );

    // Each of the three, alone, caps it again.
    config.state.switch_off_when_budget_spent = true;
    assert!(
        !spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "halting stops the billing"
    );

    config.state.switch_off_when_budget_spent = false;
    config.profiles[0].last_resort = true;
    assert!(
        !spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "a sink to park on stops the billing without halting"
    );

    config.profiles[0].last_resort = false;
    config.state.spend_budget_switching = false;
    assert!(
        !spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "never armed at all"
    );

    config.state.spend_budget_switching = true;
    assert!(
        !spend_is_uncapped(&config, 0.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "a $0 ceiling never spends"
    );
}

// A parking spot the walk cannot reach is not a parking spot. The sink has to
// be a chain member the target walk would actually accept, so a scan of every
// profile on disk reads an unreachable sink as safety that isn't there and
// leaves the DANGER tooltip and the daemon boot warning silent while the chain
// bills.
#[test]
fn spend_is_uncapped_ignores_a_sink_the_walk_cannot_reach() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 5.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    config.state.switch_off_when_budget_spent = false;
    config.profiles[0].last_resort = true;
    assert!(
        !spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "a reachable sink stops the billing"
    );

    // Same sink, now auth-broken: the walk skips it, so it parks nothing.
    config.state.auth_broken = vec!["a".into()];
    assert!(
        spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "an auth-broken sink is not a parking spot"
    );

    // Same sink, off the chain entirely: unreachable for the same reason.
    config.state.auth_broken.clear();
    config.state.fallback_chain.retain(|n| n.as_str() != "a");
    assert!(
        spend_is_uncapped(&config, 5.0, &HashSet::new(), |n| {
            crate::fallback::is_canceled_from_usage(n, &readings.usage)
        }),
        "a sink outside the chain is not a parking spot"
    );
}

// `budget_spent_blocking` (the Usage-tab diagnostic's reader) gates a spent
// budget behind 5h-exhaustion exactly like `blocked_reason`: a billing member
// that maxed its money budget but still has free 5h quota serves for FREE and the
// walk prefers it, so the diagnostic must NOT claim it blocked. Only once the 5h
// window is also over threshold is the budget the thing stopping it. Guards the
// render-only invariant against a regression to a raw `budget_spent` read.
#[test]
fn budget_spent_blocking_needs_5h_exhaustion_too() {
    let cfg = |five_h: f64| {
        let mut p = profile_with_usage(
            "a",
            Some(95.0),
            Some(UsageInfo {
                five_hour: Some(window(five_h, Some(live_reset()))),
                spend: Some(spend_block(true, 99.0, Some(50.0))),
                ..UsageInfo::default()
            }),
        );
        p.profile.max_auto_spend = Some(5.0);
        let (mut c, readings) = config_with_chain(vec![p], "a");
        c.state.spend_budget_switching = true;
        (c, readings)
    };

    // 5h has headroom (50% < 95%): serves free, so a maxed money budget is moot.
    let (free, free_readings) = cfg(50.0);
    assert!(
        !budget_spent_blocking(&free, &free.profiles[0], free_readings.usage.get("a")),
        "free 5h quota → budget is not a block"
    );

    // 5h over threshold (100% >= 95%): nothing free left, so the budget blocks.
    let (spent, spent_readings) = cfg(100.0);
    assert!(
        budget_spent_blocking(&spent, &spent.profiles[0], spent_readings.usage.get("a")),
        "no free quota + budget maxed → really blocked"
    );
}

// ── spend budget: walk ordering ─────────────────────────────────────────────

// Everything is spent and one member is billing with room → the chain pays
// rather than parking.
#[test]
fn walk_picks_a_spend_armed_member_when_the_chain_is_spent() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );
}

// The bit-identical guard: the SAME fixture with the master toggle off must
// behave exactly like today — nothing viable, so the walk stays put.
#[test]
fn walk_spend_budget_off_never_spends() {
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    assert!(!config.state.spend_budget_switching, "default must be off");
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// Toggle on, ceiling $0 → identical to the toggle being off. Both halves of the
// opt-in are required before a cent is spent.
#[test]
fn walk_zero_ceiling_never_spends_even_with_the_toggle_on() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 0.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(walk_config(&config, &HashSet::new(), &readings), None);
}

// Free quota always beats paying, whatever the walk order says: c has headroom
// and is reached LAST, b is spend-armed and reached first.
#[test]
fn walk_subscription_headroom_beats_a_spend_armed_member() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string())),
        "a member with free quota must always win over one that costs money"
    );
}

// Pre-last-resort: paying to keep working outranks parking on a spent sink.
#[test]
fn walk_spend_armed_member_outranks_last_resort_parking() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(profile_with_util("b", Some(95.0), Some(100.0))),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string()))
    );

    // Same chain, toggle off → the sink parks it, exactly like today.
    config.state.spend_budget_switching = false;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );
}

// ...and outranks wrap-off's halt: an operator who set a ceiling asked to keep
// working, and Off stops every running claude.
#[test]
fn walk_spend_armed_member_outranks_wrap_off() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string()))
    );

    // Toggle off → wrap-off halts, exactly like today.
    config.state.spend_budget_switching = false;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

// ── finding (2026-07-17): a still-SERVING sink outranks spending real money ──
//
// The two `*_outranks_*` tests above use a 5h-MAXED sink (dead — it can't
// serve), which still ranks below spend. A sink only SOFT-blocked past the
// weekly line answers every request its live 5h window allows, for free, so it
// must win over paying. `weekly_soft_profile` is exactly that shape (7d 98.5%,
// 5h 40%): the soft-line headroom passes skip it, the serving-sink pass catches
// it before spend.

#[test]
fn walk_serving_last_resort_sink_outranks_a_spend_armed_member() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(weekly_soft_profile("b")),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string())),
        "a sink still serving for free must beat spending money"
    );
}

// The active-side facet: a serving-sink active is already parked free, so it
// stays put rather than hopping to a billing sibling.
#[test]
fn walk_serving_last_resort_active_stays_put_instead_of_paying() {
    let (mut config, readings) = config_with_chain(
        vec![
            mark_last_resort(weekly_soft_profile("a")),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "a serving-sink active never pays a sibling — it already serves free"
    );
}

// Store twin, lockstep: the sink's soft-blocked-but-serving reading rides the
// `UsageStore`, `ChainMember::last_resort` comes from the marked profile.
#[test]
fn auto_switch_serving_last_resort_sink_outranks_a_spend_armed_member() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            mark_last_resort(profile_with_util("b", Some(95.0), None)),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_both(
                Some(window(40.0, Some(live_reset()))),
                Some(window(98.5, Some(live_reset()))),
            ),
        ),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "the store twin must also park on a serving sink before paying"
    );
}

#[test]
fn auto_switch_serving_last_resort_active_stays_put_instead_of_paying() {
    let (mut config, _readings) = config_with_chain(
        vec![
            mark_last_resort(profile_with_util("a", Some(95.0), None)),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_both(
                Some(window(40.0, Some(live_reset()))),
                Some(window(98.5, Some(live_reset()))),
            ),
        ),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a serving-sink active stays parked free in the store twin too"
    );
}

// The store twin, in lockstep: same ordering, but the ceiling rides
// `ChainMember::max_spend` and the spend block rides the `UsageStore`.
#[test]
fn auto_switch_picks_a_spend_armed_member_when_the_chain_is_spent() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(snap.chain[1].max_spend, 20.0, "ceiling must reach the walk");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );

    // Toggle off → the same store is inert, exactly like today.
    config.state.spend_budget_switching = false;
    let snap_off = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(next_auto_switch_target(&snap_off, &store), None);
}

#[test]
fn auto_switch_subscription_headroom_beats_a_spend_armed_member() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 20.0, 0.0, Some(50.0)),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
        ("c", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "free quota must win over money on the store walk too"
    );
}

// The store walk's steady state: an over-budget
// active halts on `switch_off_when_budget_spent`, and `switch_off_when_spent` does not answer for it.
#[test]
fn auto_switch_over_budget_active_switches_off_by_default() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 5.0, 4.6, Some(50.0)),
        ],
        "b",
    );
    config.state.spend_budget_switching = true;
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 4.6, Some(50.0))),
        ),
    ]);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(
        snap.switch_off_when_budget_spent,
        "a spent budget halts by default"
    );
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::Off),
        "the scheduler must cap the spend at the ceiling"
    );

    // Told to stay → keeps billing, and `switch_off_when_spent` must not override that.
    config.state.switch_off_when_budget_spent = false;
    config.state.switch_off_when_spent = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "switch_off_when_spent must not halt an over-budget active that was told to stay"
    );
}

#[test]
fn auto_switch_zero_ceiling_never_spends_even_with_the_toggle_on() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 0.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_spent_with_spend(spend_block(true, 0.0, Some(50.0))),
        ),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// Broken active with NO viable member: stays put. Wrap-off in particular must
// not fire off the broken flag alone — the live session's own Keychain chain
// may still be healthy, and only real usage exhaustion may halt it.
#[test]
fn auto_switch_broken_active_without_viable_member_never_wraps_off() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.set_auth_broken(&crate::profile::ProfileName::from("a"), true);
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true); // the only sibling is dead too
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(expired_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

// Broken AND genuinely exhausted (live window over threshold): the Off leg
// keys on the real exhaustion, which broken must not suppress either.
#[test]
fn auto_switch_broken_and_exhausted_active_still_wraps_off() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.set_auth_broken(&crate::profile::ProfileName::from("a"), true);
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(100.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::Off),
    );
}

// The last-resort pass excludes a broken member too (not just the headroom
// pass): a `last_resort` sink whose token is dead must not be migrated to. The
// base case migrates a→b; quarantining b makes the last-resort walk find
// nothing.
#[test]
fn walk_skips_broken_last_resort_member() {
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)), // active, exhausted, not last_resort
            mark_last_resort(profile_with_util("b", Some(80.0), Some(100.0))), // last_resort sink
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".into())),
        "base case: the last-resort pass migrates to the sink"
    );
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "a broken last_resort sink is excluded from the last-resort pass"
    );
}

// ── burn-aware auto-switch (opt-in, default off) ────────────────────────────
//
// `is_exhausted_projected` and the ACTIVE-side check
// only ever change the ACTIVE profile's own exhaustion decision; candidate
// selection stays on the static store-side exhaustion check
// tested above (unchanged by this section).

#[test]
fn is_exhausted_projected_never_switches_later_than_static() {
    // Regression: burn-aware may only ever move the switch EARLIER than mode-off,
    // never later. 96% is over the 95% static threshold, so mode-off switches —
    // but with the default floor 98 above the threshold, the old predicate
    // required 96 ≥ 98 and held, running the window LONGER than static. The
    // static check now always fires here, whatever a slow burn projects.
    assert!(is_exhausted_projected(
        96.0,
        95.0,
        Some(4.0),
        90_000,
        98.0,
        60_000
    ));
}

#[test]
fn is_exhausted_projected_none_burn_falls_back_to_static_threshold() {
    assert!(
        is_exhausted_projected(96.0, 95.0, None, 90_000, 98.0, 60_000),
        "over threshold, no rate available → static check fires (floor/cap unused)"
    );
    assert!(
        !is_exhausted_projected(90.0, 95.0, None, 90_000, 98.0, 60_000),
        "under threshold, no rate available → static check doesn't fire"
    );
}

#[test]
fn is_exhausted_projected_heavy_burn_crosses_cap() {
    // Guards relaxed (floor 0, cap ≥ interval) and util below threshold so the
    // static check can't mask it — isolating the raw projection: a 1200 %/h burn
    // over a 90s poll projects 90 → 120, past the 100% cap.
    // (The floor's effect on the same burn is a separate test below.)
    assert!(is_exhausted_projected(
        90.0,
        95.0,
        Some(1200.0),
        90_000,
        0.0,
        90_000
    ));
}

#[test]
fn is_exhausted_projected_light_burn_stays_under_cap() {
    // Inside the sub-threshold early band (floor 90, threshold 98): 96% with a
    // light 4 %/h burn over a 90s poll barely moves, nowhere near the 100% cap,
    // so the projection holds. Kept below threshold so the static check can't
    // mask it — that isolates the hold to the burn being light.
    assert!(!is_exhausted_projected(
        96.0,
        98.0,
        Some(4.0),
        90_000,
        90.0,
        90_000
    ));
}

#[test]
fn is_exhausted_projected_floor_blocks_a_transient_burst() {
    // The Pro over-switch fix: a heavy burst (window-relative %/h reads high on a
    // small window) projects past 100, but the floor (90, below the 95 threshold)
    // refuses an early switch further from the cap than that — at 88% the window
    // is not spent yet, so it holds despite the burst.
    assert!(!is_exhausted_projected(
        88.0,
        95.0,
        Some(1200.0),
        90_000,
        90.0,
        90_000
    ));
    // Above the floor but still below threshold, the same burn switches early —
    // the floor is a lower bound on the switch point, not a veto on switching.
    assert!(is_exhausted_projected(
        93.0,
        95.0,
        Some(1200.0),
        90_000,
        90.0,
        90_000
    ));
}

#[test]
fn is_exhausted_projected_horizon_cap_tightens_the_margin() {
    // 98.5% + 80 %/h, inside the sub-threshold band (floor 98, threshold 99) so
    // the static check can't mask the difference. Over the full 90s interval the
    // projection reaches 100.5 and fires; capped to a 30s look-ahead it only
    // reaches ~99.2 and holds — so the cap reclaims the tail a long look-ahead
    // would switch away early.
    // Mutation-check: ignoring the cap (using the full interval) flips the
    // second assertion.
    assert!(is_exhausted_projected(
        98.5,
        99.0,
        Some(80.0),
        90_000,
        98.0,
        90_000
    ));
    assert!(!is_exhausted_projected(
        98.5,
        99.0,
        Some(80.0),
        90_000,
        98.0,
        30_000
    ));
}

// The deleted ACTIVE-check unit (mode-off == static, no-rate ==
// static) is covered on the surviving path by
// `is_exhausted_projected_none_burn_falls_back_to_static_threshold`,
// `walk_order_soonest_and_burn_aware_leave_each_other_identical` and
// `burn_aware_never_holds_the_active_where_static_switches_on_both_walks`.

// Same fallback, exercised through the full walk entry point (wrap-off
// path) rather than the active-check unit — pins that mode-on with no
// rate available agrees with mode-off all the way through the public walk.
#[test]
fn burn_aware_none_rate_falls_back_to_static_threshold_via_the_walk() {
    // The walk reads the burn rate from disk (no history here → no rate), so
    // it needs a sandboxed HOME for that read.
    let _home = crate::testutil::HomeSandbox::new();
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.state.burn_aware_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off),
        "no rate available → static 100% >= 95% threshold fires, same as mode off"
    );
}

/// Writes `entries` as `usage_history.jsonl` lines for `name` — the on-disk
/// shape `crate::profile::load_usage_history` parses.
fn write_history(name: &str, entries: &[(u64, UsageInfo)]) {
    let path = crate::profile::profile_history_path(&crate::profile::ProfileName::from(name))
        .expect("history path");
    std::fs::create_dir_all(path.parent().expect("parent dir")).expect("mkdir");
    let mut body = String::new();
    for (ts, usage) in entries {
        let line = serde_json::json!({ "ts": ts, "name": name, "usage": usage });
        body.push_str(&serde_json::to_string(&line).expect("serialize history line"));
        body.push('\n');
    }
    std::fs::write(&path, body).expect("write history");
}

// End-to-end proof that burn-aware never holds the active where static would
// switch (the burn-floor regression): a heavy burn climbs the active to 96%,
// over the 95% threshold, so static signs everything out. Burn-aware with the
// default floor 98 once HELD here (96 < 98), running the window longer than
// static; the static check now always applies, so burn-aware switches off too.
//
// `b` is pinned exhausted (100%, no `last_resort`) so the headroom-walk and
// last-resort-walk (unaffected by burn-aware mode by design) both come up empty
// either way; the only thing that can move the outcome is the ACTIVE-only Off
// decision.
#[test]
fn burn_aware_never_holds_the_active_where_static_switches_on_both_walks() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    // Perfectly linear climb, 36 → 96 over 6 minutes = 600 %/h.
    write_history(
        "a",
        &[
            (
                now - 360_000,
                usage_info(Some(window(36.0, Some(live_reset())))),
            ),
            (
                now - 240_000,
                usage_info(Some(window(56.0, Some(live_reset())))),
            ),
            (
                now - 120_000,
                usage_info(Some(window(76.0, Some(live_reset())))),
            ),
        ],
    );

    // Static (mode off): 96% is over the 95% threshold → active exhausted, and
    // with `b` spent too, wrap-off signs everything out.
    let (mut static_config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(96.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    static_config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&static_config, &HashSet::new(), &readings),
        Some(SwitchAction::Off),
        "static mode: 96% is over the 95% threshold → Off"
    );

    // Burn-aware: 96% is over the 95% threshold, so the static check inside the
    // projection fires and the active switches Off — same as mode-off. Before the
    // fix the default 98% floor held it here (96 < 98), running the window longer
    // than static.
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(96.0)),
            profile_with_util("b", Some(95.0), Some(100.0)),
        ],
        "a",
    );
    config.state.switch_off_when_spent = true;
    config.state.burn_aware_switching = true;
    config.state.refresh_interval_ms = 90_000;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off),
        "burn-aware agrees with static: 96% ≥ 95% threshold → Off"
    );

    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert!(snap.switch_off_when_spent);
    assert!(snap.burn_aware);
    assert_eq!(snap.interval_ms, 90_000);
    assert_eq!(snap.burn_floor_pct, 98.0);
    let store = store_with_utils(&[("a", 96.0), ("b", 100.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::Off),
        "scheduler-side walk agrees: burn-aware switches off at 96%, same as static"
    );
}

/// K9: the walk uses the caller-supplied in-memory burn rate, never the disk
/// history. The active sits at 94% (under the 95% threshold); a heavy supplied
/// rate projects past the cap and switches off, while the same snapshot over
/// the disk history's light climb stays put.
#[test]
fn the_walk_prefers_the_caller_supplied_burn_rate_over_disk_history() {
    let _home = crate::testutil::HomeSandbox::new();
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = ChainSnapshot {
        active: "a".into(),
        chain: vec![member("a"), member("b")],
        switch_off_when_spent: true,
        broken: vec![],
        burn_aware: true,
        walk_order: WalkOrder::Chain,
        interval_ms: 90_000,
        burn_floor_pct: 90.0,
        burn_horizon_cap_ms: 90_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec![],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let usage = HashMap::from([
        (
            "a".to_string(),
            usage_info(Some(window(94.0, Some(live_reset())))),
        ),
        (
            "b".to_string(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        ),
    ]);
    // A heavy supplied rate (1200 %/h) projects 94 → 124 over the 90s interval.
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &HashSet::new(),
            ActiveBurnRate::Supplied(Some(1200.0)),
            false,
            false,
        ),
        Some(SwitchAction::Off),
        "the in-memory rate must decide, not the disk history"
    );

    // The disk history carries only a light climb (~20 %/h): the FromDisk arm
    // reads it, the projection stays under the cap, and the active stays put.
    let now = crate::usage::now_ms();
    write_history(
        "a",
        &[
            (
                now - 360_000,
                usage_info(Some(window(92.0, Some(live_reset())))),
            ),
            (
                now - 240_000,
                usage_info(Some(window(93.0, Some(live_reset())))),
            ),
            (
                now - 120_000,
                usage_info(Some(window(94.0, Some(live_reset())))),
            ),
        ],
    );
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &HashSet::new(),
            ActiveBurnRate::FromDisk,
            false,
            false,
        ),
        None,
        "the disk history's light climb must not project past the cap"
    );
}

/// A probed active's next reading is its next probe, so the burn projection
/// looks that far ahead, capped as for any active: at 92 % and 100 %/h, the
/// 90 s poll projects 94.5 %, under the cap, where the 450 s probe projects
/// 104.5 % and switches.
#[test]
fn a_probed_active_projects_its_burn_up_to_its_next_probe() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut probed = profile_with_util("a", Some(95.0), Some(92.0));
    probed.profile.usage_probe = true;
    probed.profile.usage_probe_interval_ms = 450_000;
    probed.profile.credentials = None;
    probed.profile.has_long_lived_sidecar = true;
    let (mut config, readings) = config_with_chain(
        vec![
            mark_fresh(probed),
            mark_fresh(profile_with_util("b", Some(95.0), Some(10.0))),
        ],
        "a",
    );
    config.state.burn_aware_switching = true;
    config.state.refresh_interval_ms = 90_000;
    config.state.burn_switch_floor_pct = Some(90.0);
    config.state.burn_horizon_cap_ms = Some(600_000);
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = readings.fresh.clone();
    assert_eq!(snap.interval_ms, 450_000);
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &readings.usage,
            &HashSet::new(),
            ActiveBurnRate::Supplied(Some(100.0)),
            false,
            false,
        ),
        Some(SwitchAction::To("b".to_string())),
    );
}

/// K9: a third-party-classified active never projects its provider window from
/// the OAuth burn history — the static threshold decides even with a heavy
/// supplied rate.
#[test]
fn a_third_party_active_never_projects_its_burn() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = ChainSnapshot {
        active: "a".into(),
        chain: vec![member("a"), member("b")],
        switch_off_when_spent: true,
        broken: vec![],
        burn_aware: true,
        walk_order: WalkOrder::Chain,
        interval_ms: 90_000,
        burn_floor_pct: 90.0,
        burn_horizon_cap_ms: 90_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec![],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let usage = HashMap::from([
        (
            "a".to_string(),
            usage_info(Some(window(94.0, Some(live_reset())))),
        ),
        (
            "b".to_string(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        ),
    ]);
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("a")]);
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &third_party_names,
            ActiveBurnRate::Supplied(Some(1200.0)),
            false,
            false,
        ),
        None,
        "a third-party active's provider window must not pair with OAuth burn history"
    );
}

// ── weekly exhaustion (7d soft line, 98%) ─────────────────────────────────────
//
// A weekly-dead account's 5h window drains and then LAPSES (no live reset), so
// the 5h-only predicates read it as the freshest member in the chain — the
// observed 2026-07-08 bug: auto-fallback switched INTO a 7d=100 account, and
// recovery kept relinking it every time its 5h window rolled over. 2026-07-12
// lowered the line from the 100% hard cap to a 98% soft line: EITHER window
// crossing its line triggers the hop, while there is still room to land it.

/// UsageInfo with both windows populated explicitly.
fn usage_both(five_hour: Option<UsageWindow>, seven_day: Option<UsageWindow>) -> UsageInfo {
    UsageInfo {
        five_hour,
        seven_day,
        ..UsageInfo::default()
    }
}

/// A profile whose weekly window is spent to the cap and whose 5h window has
/// lapsed entirely — the live specimen's exact shape (5h resets_at: null).
fn weekly_dead_profile(name: &str) -> Fixture {
    profile_with_usage(
        name,
        Some(95.0),
        Some(usage_both(None, Some(window(100.0, Some(live_reset()))))),
    )
}

#[test]
fn weekly_dead_member_is_never_a_fallback_target() {
    // a (active, 5h exhausted) → b (7d=100, 5h lapsed) → c (fresh): the walk
    // must land on c. Before the weekly gate, b's lapsed 5h read as headroom.
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(97.0)),
            weekly_dead_profile("b"),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into()))
    );
}

// The deleted weekly-unit assertions (a weekly-dead
// active counts exhausted, the soft line gates at 98 with lapsed resets
// renewing) are covered on the surviving path by
// `weekly_dead_member_is_never_a_fallback_target`,
// `wrap_off_keys_on_the_hard_cap_in_the_store_walk_too` and
// `weekly_line_is_configurable_chain_wide`.

#[test]
fn weekly_soft_exhausted_active_triggers_a_switch_despite_5h_headroom() {
    // The user-reported gap (2026-07-12): active at 5h 40% / 7d 98.5% sat
    // unswitched until the weekly cap bricked it. EITHER window crossing its
    // line must trigger the hop.
    let active = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_both(
            Some(window(40.0, Some(live_reset()))),
            Some(window(98.5, Some(live_reset()))),
        )),
    );
    let (config, readings) = config_with_chain(
        vec![active, profile_with_util("b", Some(95.0), Some(10.0))],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".into()))
    );
}

#[test]
fn weekly_soft_member_is_not_a_target() {
    // Symmetric: hopping INTO a 98%+ weekly member just re-triggers next tick.
    let (config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(97.0)),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(
                    Some(window(10.0, Some(live_reset()))),
                    Some(window(98.5, Some(live_reset()))),
                )),
            ),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into()))
    );
}

#[test]
fn weekly_dead_member_is_skipped_by_the_store_walk_too() {
    // Scheduler-side twin: next_auto_switch_target reads the UsageStore.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let snapshot = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(97.0, Some(live_reset()))))),
        (
            "b",
            usage_both(None, Some(window(100.0, Some(live_reset())))),
        ),
        ("c", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snapshot, &store),
        Some(SwitchAction::To("c".into()))
    );
}

#[test]
fn weekly_dead_member_never_recovers() {
    // Recovery's "5h lapsed = idle headroom" rule is exactly how a weekly-dead
    // member kept getting relinked every 5h rollover. It must stay out until
    // the WEEKLY reset passes.
    let members = vec![ChainMember {
        name: "b".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }];
    let dead = store_with_infos(vec![(
        "b",
        usage_both(None, Some(window(100.0, Some(live_reset())))),
    )]);
    assert_eq!(
        find_recovered_member_for_test(&members, &dead, &[], WalkOrder::Chain),
        None
    );
    // Same member with the weekly reset in the past HAS recovered.
    let renewed = store_with_infos(vec![(
        "b",
        usage_both(None, Some(window(100.0, Some(expired_reset())))),
    )]);
    assert_eq!(
        find_recovered_member_for_test(&members, &renewed, &[], WalkOrder::Chain),
        Some("b".to_string())
    );
}

#[test]
fn soonest_resume_uses_the_weekly_reset_for_a_weekly_dead_member() {
    // The all-exhausted caption must not promise a 5h comeback for an account
    // that is blocked until its WEEKLY reset (nor bail to no caption at all
    // because the 5h window is absent).
    let weekly_reset = epoch_secs_to_iso(now_epoch_secs() + 48 * 3600);
    let five_hour_reset = epoch_secs_to_iso(now_epoch_secs() + 600);
    let (config, readings) = config_with_chain(
        vec![
            profile_with_usage(
                "a",
                Some(95.0),
                Some(usage_both(Some(window(97.0, Some(five_hour_reset))), None)),
            ),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(None, Some(window(100.0, Some(weekly_reset))))),
            ),
        ],
        "a",
    );
    let (name, secs) =
        soonest_resume(&config, &HashSet::new(), &readings.usage).expect("caption data");
    // a's 10-minute 5h reset beats b's 48h weekly reset.
    assert_eq!(name, "a");
    assert!((500..700).contains(&secs), "got {secs}");
}

#[test]
fn weekly_line_is_configurable_chain_wide() {
    // Same roster, two configured lines: at 90 a member riding 7d 92% is
    // exhausted (excluded as a target, triggers as active); back at the 98
    // default it has headroom again. The accessor also rejects out-of-band
    // hand-edits rather than silently disabling the weekly gate.
    let mk = || {
        vec![
            profile_with_util("a", Some(95.0), Some(97.0)),
            profile_with_usage(
                "b",
                Some(95.0),
                Some(usage_both(
                    Some(window(10.0, Some(live_reset()))),
                    Some(window(92.0, Some(live_reset()))),
                )),
            ),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ]
    };
    let (mut config, readings) = config_with_chain(mk(), "a");
    config.state.weekly_switch_threshold = Some(90.0);
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".into())),
        "at a 90 line, b's 7d 92% is exhausted — walk lands on c"
    );
    let (default_line, readings) = config_with_chain(mk(), "a");
    assert_eq!(
        walk_config(&default_line, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".into())),
        "at the 98 default, b's 7d 92% is headroom"
    );
    let (mut garbage, readings) = config_with_chain(mk(), "a");
    garbage.state.weekly_switch_threshold = Some(120.0);
    assert_eq!(garbage.state.weekly_switch_threshold_pct(), 98.0);
    assert_eq!(
        walk_config(&garbage, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".into())),
        "an out-of-band hand-edit falls back to the default line"
    );
}

/// A soft-blocked (7d >= line, < 100) profile with fresh 5h headroom.
fn weekly_soft_profile(name: &str) -> Fixture {
    profile_with_usage(
        name,
        Some(95.0),
        Some(usage_both(
            Some(window(40.0, Some(live_reset()))),
            Some(window(98.5, Some(live_reset()))),
        )),
    )
}

#[test]
fn wrap_off_keys_on_the_weekly_hard_cap_not_the_soft_line() {
    // Whole chain soft-blocked with fresh 5h headroom: switching is correctly
    // refused everywhere (the soft line's job), but wrap-off must NOT sign
    // everything out — the active still has real weekly room up to the API's
    // own cap, and Off would forfeit that tail for no gain.
    let (mut config, readings) = config_with_chain(
        vec![weekly_soft_profile("a"), weekly_soft_profile("b")],
        "a",
    );
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "a soft-blocked active with weekly room left must stay put"
    );

    // Same chain with the ACTIVE at the hard cap: Off fires.
    let dead = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_both(
            Some(window(40.0, Some(live_reset()))),
            Some(window(100.0, Some(live_reset()))),
        )),
    );
    let (mut config, readings) = config_with_chain(vec![dead, weekly_soft_profile("b")], "a");
    config.state.switch_off_when_spent = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::Off)
    );
}

#[test]
fn wrap_off_keys_on_the_hard_cap_in_the_store_walk_too() {
    // Scheduler-side twin of the test above.
    let mk = || {
        config_with_chain(
            vec![
                profile_with_util("a", Some(95.0), None),
                profile_with_util("b", Some(95.0), None),
            ],
            "a",
        )
    };
    let soft = || {
        usage_both(
            Some(window(40.0, Some(live_reset()))),
            Some(window(98.5, Some(live_reset()))),
        )
    };
    let (mut config, _readings) = mk();
    config.state.switch_off_when_spent = true;
    let snapshot = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![("a", soft()), ("b", soft())]);
    assert_eq!(
        next_auto_switch_target(&snapshot, &store),
        None,
        "the soft-line trigger walks, finds nothing, and must NOT fall to Off"
    );

    let hard = usage_both(
        Some(window(40.0, Some(live_reset()))),
        Some(window(100.0, Some(live_reset()))),
    );
    let store = store_with_infos(vec![("a", hard), ("b", soft())]);
    assert_eq!(
        next_auto_switch_target(&snapshot, &store),
        Some(SwitchAction::Off),
        "the hard-capped active turns the chain off"
    );
}

#[test]
fn soonest_resume_keys_on_the_weekly_hard_cap_not_the_soft_line() {
    // A member past the SOFT line but under the API's cap still SERVES every
    // request its fresh 5h window allows. Keying the all-exhausted premise on
    // the soft line read the chain as dead and captioned a days-out weekly
    // reset over an account that works right now (2026-07-10 triage).
    let (config, readings) = config_with_chain(vec![weekly_soft_profile("a")], "a");
    assert_eq!(
        soonest_resume(&config, &HashSet::new(), &readings.usage),
        None,
        "a soft-blocked member with fresh 5h headroom is not all-exhausted"
    );
}

#[test]
fn soonest_resume_all_exhausted_at_the_hard_cap_and_on_the_5h_line() {
    // The opposite direction, unmoved by the hard-cap fix: a weekly window AT
    // the cap is all-exhausted whatever its 5h window says (caption → the 7d
    // reset), and the 5h threshold leg still stands on its own.
    let capped = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_both(
            Some(window(40.0, Some(live_reset()))),
            Some(window(100.0, Some(reset_in(48 * 3600)))),
        )),
    );
    let (config, readings) = config_with_chain(vec![capped], "a");
    let (name, secs) = soonest_resume(&config, &HashSet::new(), &readings.usage)
        .expect("weekly cap is all-exhausted");
    assert_eq!(name, "a");
    assert!(
        (172_700..=172_800).contains(&secs),
        "the 7d reset drives the eta, got {secs}"
    );

    let (five_hour, readings) =
        config_with_chain(vec![profile_with_util("b", Some(95.0), Some(97.0))], "b");
    let (name, secs) = soonest_resume(&five_hour, &HashSet::new(), &readings.usage)
        .expect("5h past threshold is all-exhausted");
    assert_eq!(name, "b");
    assert!(
        (3500..=3600).contains(&secs),
        "the 5h reset drives the eta, got {secs}"
    );
}

#[test]
fn weekly_accessor_pins_the_band_and_resets_garbage_to_default() {
    let mut s = crate::profile::AppState {
        weekly_switch_threshold: Some(50.0),
        ..Default::default()
    };
    assert_eq!(s.weekly_switch_threshold_pct(), 50.0, "50.0 is in-band");
    s.weekly_switch_threshold = Some(100.0);
    assert_eq!(s.weekly_switch_threshold_pct(), 100.0, "100.0 is in-band");
    // Out-of-band RESETS to the default — never a clamp to the nearest bound.
    s.weekly_switch_threshold = Some(49.99);
    assert_eq!(s.weekly_switch_threshold_pct(), 98.0);
    s.weekly_switch_threshold = Some(f64::NAN);
    assert_eq!(s.weekly_switch_threshold_pct(), 98.0);
}

// ── blocked_reason: the Fallback tab's per-member chip (render-only) ──────────
//
// Dead-first precedence: auth broken › weekly hard (7d ≥ 100) › kick rejected ›
// budget spent › 5h over threshold › scoped spent (gated per-model week) ›
// weekly soft (soft ≤ 7d < 100) › stale. Each
// reason gets a positive test plus, where two can hold at once, a precedence test
// proving the worse one wins. Assertions match on the variant (not float `==`) so
// a wrong pct/countdown reds without tripping the float-cmp lint.

/// UsageInfo carrying only a live 7d window at `util`.
fn weekly_usage(util: f64) -> UsageInfo {
    UsageInfo {
        seven_day: Some(window(util, Some(live_reset()))),
        ..UsageInfo::default()
    }
}

/// UsageInfo with both a live 5h window at `five` and a live 7d at `seven`.
fn both_windows(five: f64, seven: f64) -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(five, Some(live_reset()))),
        seven_day: Some(window(seven, Some(live_reset()))),
        ..UsageInfo::default()
    }
}

/// UsageInfo carrying only a live provider-marked monthly window at `util` (no
/// 7d) — a monthly-only account, the shape the long-window accessor falls to.
fn monthly_usage(util: f64) -> UsageInfo {
    UsageInfo {
        monthly: Some(window(util, Some(live_reset()))),
        ..UsageInfo::default()
    }
}

// `candidate_excluded` (the dead-member predicate the reachability checks
// share) and `blocked_reason`'s dead-first rungs
// (`Disabled`/`Canceled`/`AuthBroken`) are two hand-written ladders over one
// policy. A member the walk refuses as a candidate is exactly one the chip
// marks dead-first; a member blocked only by usage stays a walk candidate and
// carries a non-dead-first chip. This pins the biconditional for each of the
// three current dead-first terms, so dropping or re-gating one on either side
// reds here rather than drifting the chip off the behaviour it describes. A
// brand-new exclusion class needs its own fixture added below to be covered.
//
// Holds only for a NON-active member: `blocked_reason`'s `Disabled` rung and
// the walk's `== active` skip both special-case the active slot, so a healthy
// `keep` stays active and `cand` is judged as the candidate.
#[test]
fn candidate_exclusion_and_dead_first_chip_stay_coupled() {
    fn dead_first_chip(config: &AppConfig, name: &str, readings: &TestReadings) -> bool {
        let cand = config
            .find(&crate::profile::ProfileName::from(name))
            .expect("candidate is resolvable");
        matches!(
            blocked_reason(
                config,
                cand,
                None,
                &HashSet::new(),
                readings.usage.get(cand.name.as_str()),
                None,
                false
            ),
            Some(BlockedReason::Disabled | BlockedReason::Canceled | BlockedReason::AuthBroken)
        )
    }
    // The invariant, checked on every case: the walk skip and the chip's
    // dead-first verdict must agree for a resolvable non-active candidate.
    let assert_coupled = |config: &AppConfig, name: &str, readings: &TestReadings| {
        assert_eq!(
            candidate_excluded(
                config,
                &crate::profile::ProfileName::from(name),
                &HashSet::new(),
                crate::fallback::is_canceled_from_usage(
                    &crate::profile::ProfileName::from(name),
                    &readings.usage
                ),
            ),
            dead_first_chip(config, name, readings),
            "walk skip and dead-first chip disagree for {name}: {:?}",
            blocked_reason(
                config,
                config
                    .find(&crate::profile::ProfileName::from(name))
                    .expect("resolvable"),
                None,
                &HashSet::new(),
                readings.usage.get(
                    config
                        .find(&crate::profile::ProfileName::from(name))
                        .expect("resolvable")
                        .name
                        .as_str()
                ),
                None,
                false
            )
        );
    };
    let keeper = || mark_fresh(profile_with_util("keep", Some(90.0), Some(10.0)));

    // disabled: the walk skips it, the chip is Disabled.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            mark_disabled(profile_with_util("cand", Some(90.0), Some(10.0))),
        ],
        "keep",
    );
    assert_coupled(&config, "cand", &readings);
    assert!(candidate_excluded(
        &config,
        &crate::profile::ProfileName::from("cand"),
        &HashSet::new(),
        crate::fallback::is_canceled_from_usage(
            &crate::profile::ProfileName::from("cand"),
            &readings.usage
        ),
    ));
    assert_eq!(
        blocked_reason(
            &config,
            config
                .find(&crate::profile::ProfileName::from("cand"))
                .expect("cand"),
            None,
            &HashSet::new(),
            readings.usage.get(
                config
                    .find(&crate::profile::ProfileName::from("cand"))
                    .expect("cand")
                    .name
                    .as_str()
            ),
            None,
            false
        ),
        Some(BlockedReason::Disabled)
    );

    // auth-broken: the walk skips it, the chip is AuthBroken.
    let (mut config, readings) = config_with_chain(
        vec![keeper(), profile_with_util("cand", Some(90.0), Some(10.0))],
        "keep",
    );
    config.state.auth_broken.push("cand".into());
    assert_coupled(&config, "cand", &readings);
    assert_eq!(
        blocked_reason(
            &config,
            config
                .find(&crate::profile::ProfileName::from("cand"))
                .expect("cand"),
            None,
            &HashSet::new(),
            readings.usage.get(
                config
                    .find(&crate::profile::ProfileName::from("cand"))
                    .expect("cand")
                    .name
                    .as_str()
            ),
            None,
            false
        ),
        Some(BlockedReason::AuthBroken)
    );

    // canceled: the walk skips it, the chip is Canceled.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(canceled_usage())),
        ],
        "keep",
    );
    assert_coupled(&config, "cand", &readings);
    assert_eq!(
        blocked_reason(
            &config,
            config
                .find(&crate::profile::ProfileName::from("cand"))
                .expect("cand"),
            None,
            &HashSet::new(),
            readings.usage.get(
                config
                    .find(&crate::profile::ProfileName::from("cand"))
                    .expect("cand")
                    .name
                    .as_str()
            ),
            None,
            false
        ),
        Some(BlockedReason::Canceled)
    );

    // live headroom: the walk keeps it, no chip at all.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            mark_fresh(profile_with_util("cand", Some(90.0), Some(10.0))),
        ],
        "keep",
    );
    assert_coupled(&config, "cand", &readings);
    assert!(!candidate_excluded(
        &config,
        &crate::profile::ProfileName::from("cand"),
        &HashSet::new(),
        crate::fallback::is_canceled_from_usage(
            &crate::profile::ProfileName::from("cand"),
            &readings.usage
        ),
    ));
    assert_eq!(
        blocked_reason(
            &config,
            config
                .find(&crate::profile::ProfileName::from("cand"))
                .expect("cand"),
            None,
            &HashSet::new(),
            readings.usage.get(
                config
                    .find(&crate::profile::ProfileName::from("cand"))
                    .expect("cand")
                    .name
                    .as_str()
            ),
            None,
            false
        ),
        None
    );

    // usage-only exhaustion: still a walk candidate (routed around by accept,
    // not skip), and the chip is present but NOT dead-first.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            mark_fresh(profile_with_util("cand", Some(90.0), Some(100.0))),
        ],
        "keep",
    );
    assert_coupled(&config, "cand", &readings);
    assert!(
        !candidate_excluded(
            &config,
            &crate::profile::ProfileName::from("cand"),
            &HashSet::new(),
            crate::fallback::is_canceled_from_usage(
                &crate::profile::ProfileName::from("cand"),
                &readings.usage
            )
        ),
        "a member blocked only by usage stays a walk candidate"
    );
    assert!(
        matches!(
            blocked_reason(
                &config,
                config
                    .find(&crate::profile::ProfileName::from("cand"))
                    .expect("cand"),
                None,
                &HashSet::new(),
                readings.usage.get(
                    config
                        .find(&crate::profile::ProfileName::from("cand"))
                        .expect("cand")
                        .name
                        .as_str()
                ),
                None,
                false
            ),
            Some(BlockedReason::FiveHour { .. })
        ),
        "usage exhaustion is a non-dead-first chip"
    );
}

// The test above admits its own gap: "a brand-new exclusion class needs its
// own fixture added below to be covered" — until then, a fourth dead-first
// variant can be added to `BlockedReason` and land Disabled/Canceled/AuthBroken
// classification without ever touching `candidate_excluded`, and nothing reds.
// `dead_first` below closes it structurally rather than by convention: it
// matches every current `BlockedReason` variant with NO wildcard arm, so
// adding a variant to the enum fails to compile here until a developer
// classifies it dead-first or not. Each arm then gets a fixture proving both
// which reason it triggers and whether the walk's skip agrees with that
// classification — so a future variant that ships dead-first without also
// widening `candidate_excluded`/`walk_excluded` reds the moment its fixture is
// added, instead of drifting silently like the three above already do today.
#[test]
fn every_blocked_reason_variant_stays_coupled_to_candidate_excluded() {
    fn dead_first(reason: &BlockedReason) -> bool {
        match reason {
            BlockedReason::Disabled
            | BlockedReason::Canceled
            | BlockedReason::OrgRefused
            | BlockedReason::AuthBroken => true,
            BlockedReason::KeyRejected | BlockedReason::TokenRejected => true,
            BlockedReason::LoggedOut => true,
            BlockedReason::WeeklySpent { .. }
            | BlockedReason::KickRejected { .. }
            | BlockedReason::BudgetSpent
            | BlockedReason::CreditCap
            | BlockedReason::FiveHour { .. }
            | BlockedReason::ScopedSpent { .. }
            | BlockedReason::WeeklySoft { .. }
            | BlockedReason::Stale
            | BlockedReason::NoUsage => false,
        }
    }

    // The sidecar half of the ladder's lowest rung. Each arm passes the token
    // fact its own member has: every member here is an OAuth one except the
    // LoggedOut arm's, which holds no login at all, so each passes `NO_TOKEN`,
    // and only the `NoUsage` arm builds a sidecar-only member
    // (`with_long_lived_sidecar`) and passes `TOKEN` to reach that rung.
    const TOKEN: bool = true;
    const NO_TOKEN: bool = false;

    // Confirms the fixture actually triggers `expected` AND that the walk's
    // skip agrees with `dead_first` on it, for the resolvable non-active
    // "cand" behind a healthy active "keep".
    let assert_variant = |config: &AppConfig,
                          kick_lift: Option<i64>,
                          session_token: bool,
                          expected: &dyn Fn(&BlockedReason) -> bool,
                          label: &str,
                          readings: &TestReadings| {
        let cand = config
            .find(&crate::profile::ProfileName::from("cand"))
            .expect("candidate is resolvable");
        let reason = blocked_reason(
            config,
            cand,
            kick_lift,
            &HashSet::new(),
            readings.usage.get(cand.name.as_str()),
            readings.status.get(cand.name.as_str()).copied(),
            session_token,
        )
        .unwrap_or_else(|| panic!("{label}: blocked_reason returned None"));
        assert!(expected(&reason), "{label}: got {reason:?}");
        assert_eq!(
            candidate_excluded(
                config,
                &crate::profile::ProfileName::from("cand"),
                &HashSet::new(),
                crate::fallback::refuses_service_from_usage(
                    &crate::profile::ProfileName::from("cand"),
                    &readings.usage
                )
            ),
            dead_first(&reason),
            "{label}: walk skip and dead-first chip disagree, got {reason:?}"
        );
    };

    let keeper = || mark_fresh(profile_with_util("keep", Some(90.0), Some(10.0)));

    // Disabled — dead-first.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            mark_disabled(profile_with_util("cand", Some(90.0), Some(10.0))),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::Disabled),
        "Disabled",
        &readings,
    );

    // Canceled — dead-first.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(canceled_usage())),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::Canceled),
        "Canceled",
        &readings,
    );

    // OrgRefused — dead-first, as Canceled.
    let mut refused = canceled_usage();
    if let Some(plan) = refused.plan.as_mut() {
        plan.subscription_status = Some(crate::usage::ORG_REFUSED_STATUS.to_string());
    }
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(refused)),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::OrgRefused),
        "OrgRefused",
        &readings,
    );

    // AuthBroken — dead-first.
    let (mut config, readings) = config_with_chain(
        vec![keeper(), profile_with_util("cand", Some(90.0), Some(10.0))],
        "keep",
    );
    config.state.auth_broken.push("cand".into());
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::AuthBroken),
        "AuthBroken",
        &readings,
    );

    // LoggedOut — holds no login at all: dead-first, the walk skips it.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            no_login(profile_with_util("cand", Some(90.0), Some(10.0))),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::LoggedOut),
        "LoggedOut",
        &readings,
    );

    // WeeklySpent — 7d at the hard cap: usage-only, stays a walk candidate.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(weekly_usage(100.0))),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::WeeklySpent { .. }),
        "WeeklySpent",
        &readings,
    );

    // KickRejected — the messages limiter refuses the auto-start kick despite
    // live headroom: usage/limiter-only, stays a walk candidate.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            mark_fresh(profile_with_util("cand", Some(90.0), Some(10.0))),
        ],
        "keep",
    );
    let until = now_epoch_secs() + 3600;
    assert_variant(
        &config,
        Some(until),
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::KickRejected { .. }),
        "KickRejected",
        &readings,
    );

    // BudgetSpent — 5h spent, billing, over its auto-spend ceiling: usage-only.
    let (mut config, readings) = config_with_chain(
        vec![keeper(), spend_member("cand", 10.0, 20.0, None)],
        "keep",
    );
    config.state.spend_budget_switching = true;
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::BudgetSpent),
        "BudgetSpent",
        &readings,
    );

    // FiveHour — over its own rotate threshold: usage-only.
    let (config, readings) = config_with_chain(
        vec![keeper(), profile_with_util("cand", Some(90.0), Some(97.0))],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::FiveHour { .. }),
        "FiveHour",
        &readings,
    );

    // ScopedSpent — a gated per-model weekly window over the line, aggregate
    // windows clear: usage-only.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage(
                "cand",
                Some(90.0),
                Some(usage_with_scoped(
                    10.0,
                    50.0,
                    vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
                )),
            ),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::ScopedSpent { .. }),
        "ScopedSpent",
        &readings,
    );

    // CreditCap — the gate on over a spent cap, every window clear: a
    // target-side skip, so the member stays a walk candidate.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(usage_credit_capped())),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::CreditCap),
        "CreditCap",
        &readings,
    );

    // WeeklySoft — 7d over the soft line, under the hard cap: usage-only.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            profile_with_usage("cand", Some(90.0), Some(both_windows(40.0, 99.0))),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::WeeklySoft { .. }),
        "WeeklySoft",
        &readings,
    );

    // Stale — the last read was cached, otherwise live and clear: usage-only.
    let (config, readings) = config_with_chain(
        vec![keeper(), {
            let mut p = profile_with_util("cand", Some(90.0), Some(40.0));
            p.status = Some(FetchStatus::Cached);
            p
        }],
        "keep",
    );
    assert_variant(
        &config,
        None,
        NO_TOKEN,
        &|r| matches!(r, BlockedReason::Stale),
        "Stale",
        &readings,
    );

    // NoUsage: a member clauth cannot measure, with no reading. Display-only.
    let (config, readings) = config_with_chain(
        vec![
            keeper(),
            with_long_lived_sidecar(profile_with_usage("cand", Some(90.0), None)),
        ],
        "keep",
    );
    assert_variant(
        &config,
        None,
        TOKEN,
        &|r| matches!(r, BlockedReason::NoUsage),
        "NoUsage",
        &readings,
    );
}

#[test]
fn blocked_reason_none_for_a_live_member_with_headroom() {
    let p = mark_fresh(profile_with_util("a", Some(95.0), Some(40.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        None
    );
}

#[test]
fn blocked_reason_auth_broken_outranks_every_other_block() {
    // 7d at the hard cap AND 5h over threshold — auth still wins.
    let p = profile_with_usage("a", Some(95.0), Some(both_windows(100.0, 100.0)));
    let (mut cfg, readings) = config_with_chain(vec![p], "a");
    cfg.state.auth_broken.push("a".into());
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::AuthBroken)
    );
}

#[test]
fn blocked_reason_weekly_hard_carries_the_7d_reset_countdown() {
    let p = profile_with_usage("a", Some(95.0), Some(weekly_usage(100.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(
        matches!(
            blocked_reason(&cfg, &cfg.profiles[0], None, &HashSet::new(), readings.usage.get(cfg.profiles[0].name.as_str()), None, false),
            Some(BlockedReason::WeeklySpent { resets_in: Some(secs), monthly: false })
                if (3500..=3600).contains(&secs)
        ),
        "got {:?}",
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        )
    );
}

#[test]
fn blocked_reason_weekly_hard_outranks_a_5h_block() {
    // 7d at the hard cap AND 5h over threshold — weekly (dead for days) wins.
    let p = profile_with_usage("a", Some(95.0), Some(both_windows(99.0, 100.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::WeeklySpent { .. })
    ));
}

/// A monthly-only member past the SOFT weekly line (99%) carries `monthly: true`
/// on its block — the producer that decides it, not the renderer, so every
/// surface downstream reads `30d 99%`, never "weekly 99%".
#[test]
fn a_monthly_only_member_past_the_soft_line_carries_the_monthly_label() {
    let p = profile_with_usage("a", Some(90.0), Some(monthly_usage(99.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::WeeklySoft {
            pct: 99.0,
            monthly: true
        })
    );
}

/// A monthly-only member at the HARD cap (100%) carries `monthly: true` on its
/// spent block — the producer that decides it, so the pill and fix read
/// `30d spent` / `monthly quota is spent`.
#[test]
fn a_monthly_only_member_at_the_hard_cap_carries_the_monthly_label() {
    let p = profile_with_usage("a", Some(90.0), Some(monthly_usage(100.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    let reason = blocked_reason(
        &cfg,
        &cfg.profiles[0],
        None,
        &HashSet::new(),
        readings.usage.get(cfg.profiles[0].name.as_str()),
        None,
        false,
    );
    assert_eq!(
        reason.as_ref().map(|r| match r {
            BlockedReason::WeeklySpent { monthly, resets_in } => (*monthly, resets_in.is_some()),
            _ => (false, false),
        }),
        Some((true, true)),
        "the hard-spent monthly member carries the monthly label and a live reset"
    );
}

#[test]
fn blocked_reason_budget_spent_when_billing_and_over_ceiling() {
    // spend_member is 5h-spent + billing; ceiling 10, used 20 → over. Budget is
    // checked before the 5h block, so this also proves budget › 5h.
    let p = spend_member("a", 10.0, 20.0, None);
    let (mut cfg, readings) = config_with_chain(vec![p], "a");
    cfg.state.spend_budget_switching = true;
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::BudgetSpent)
    );
}

#[test]
fn blocked_reason_budget_spent_is_moot_with_free_5h_quota() {
    // Billing budget spent but 5h has headroom → the member serves for free and
    // the walk PREFERS it (headroom pass). No chip may claim a block here — the
    // invariant this whole fn promises. Reds against an ungated budget arm.
    let mut p = spend_member("a", 10.0, 20.0, None); // over ceiling → budget spent
    if let Some(u) = p.usage.as_mut() {
        u.five_hour = Some(window(30.0, Some(live_reset()))); // free 5h quota
    }
    let (mut cfg, readings) = config_with_chain(vec![p], "a");
    cfg.state.spend_budget_switching = true;
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        None
    );
}

#[test]
fn blocked_reason_five_hour_reports_utilization_and_reset() {
    let p = profile_with_util("a", Some(95.0), Some(97.0));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(
        matches!(
            blocked_reason(&cfg, &cfg.profiles[0], None, &HashSet::new(), readings.usage.get(cfg.profiles[0].name.as_str()), None, false),
            Some(BlockedReason::FiveHour { pct, resets_in: Some(secs) })
                if (pct - 97.0).abs() < f64::EPSILON && (3500..=3600).contains(&secs)
        ),
        "got {:?}",
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        )
    );
}

#[test]
fn blocked_reason_weekly_soft_below_the_hard_cap_still_shows() {
    // 7d at 99 (≥ default soft 98, < 100) with 5h headroom → soft weekly block.
    let p = profile_with_usage("a", Some(95.0), Some(both_windows(40.0, 99.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(&cfg, &cfg.profiles[0], None, &HashSet::new(), readings.usage.get(cfg.profiles[0].name.as_str()), None, false),
        Some(BlockedReason::WeeklySoft { pct, monthly: false }) if (pct - 99.0).abs() < f64::EPSILON
    ));
}

#[test]
fn blocked_reason_five_hour_outranks_a_soft_weekly_block() {
    // Both hold: 5h fully stopped now beats the soft week (still serving).
    let p = profile_with_usage("a", Some(95.0), Some(both_windows(97.0, 99.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::FiveHour { .. })
    ));
}

#[test]
fn blocked_reason_scoped_spent_names_the_worst_gated_window() {
    // 5h + 7d headroom, but two per-model weeks over the line (gate on by
    // default): the chip names the worse one. Outranks the soft weekly band
    // (same still-serving band, but model-dead beats dispreferred).
    let p = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_with_scoped(
            10.0,
            99.0,
            vec![
                scoped_window("7d fable", 98.5, Some(week_reset())),
                scoped_window("7d opus", 100.0, Some(week_reset())),
            ],
        )),
    );
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(
        matches!(
            blocked_reason(&cfg, &cfg.profiles[0], None, &HashSet::new(), readings.usage.get(cfg.profiles[0].name.as_str()), None, false),
            Some(BlockedReason::ScopedSpent { label, pct })
                if label == "7d opus" && (pct - 100.0).abs() < f64::EPSILON
        ),
        "got {:?}",
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        )
    );
}

#[test]
fn blocked_reason_scoped_gate_off_never_claims_a_scoped_block() {
    // Same shape with the gate off: the walk keeps this member in rotation,
    // so the chip may not claim a scoped block — the soft week shows instead.
    let mut p = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_with_scoped(
            10.0,
            99.0,
            vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
        )),
    );
    p.profile.check_scoped = false;
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::WeeklySoft { .. })
    ));
}

#[test]
fn blocked_reason_weekly_gate_off_drops_the_soft_chip() {
    // 7d at 99 with `check_weekly` off: the walk keeps rotating here, so no
    // soft-weekly chip either — chip and walk must not drift.
    let mut p = mark_fresh(profile_with_usage(
        "a",
        Some(95.0),
        Some(both_windows(40.0, 99.0)),
    ));
    p.profile.check_weekly = false;
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        None
    );
}

#[test]
fn blocked_reason_stale_when_the_last_read_was_cached() {
    let mut p = profile_with_util("a", Some(95.0), Some(40.0));
    p.status = Some(FetchStatus::Cached);
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            readings.status.get(cfg.profiles[0].name.as_str()).copied(),
            false
        ),
        Some(BlockedReason::Stale)
    );
}

#[test]
fn blocked_reason_a_real_block_outranks_stale_data() {
    // 5h over threshold AND cached — the block wins, stale is only the fallback.
    let mut p = profile_with_util("a", Some(95.0), Some(97.0));
    p.status = Some(FetchStatus::Cached);
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            readings.status.get(cfg.profiles[0].name.as_str()).copied(),
            false
        ),
        Some(BlockedReason::FiveHour { .. })
    ));
}

#[test]
fn blocked_reason_failed_fetch_is_not_flagged_stale() {
    // `Failed` = no data at all (the card already says "no data"); only cached /
    // rate-limited numbers count as stale.
    let mut p = profile_with_util("a", Some(95.0), Some(40.0));
    p.status = Some(FetchStatus::Failed);
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            readings.status.get(cfg.profiles[0].name.as_str()).copied(),
            false
        ),
        None
    );
}

#[test]
fn blocked_reason_kick_rejected_when_switch_grade_with_headroom() {
    // Live member with 5h + 7d headroom — its ONLY block is the kick rejection
    // the walk routes around. `kick_lift` (Some(until)) carries the advertised
    // lift ceiling; the chip reports it as a countdown.
    let p = mark_fresh(profile_with_util("a", Some(95.0), Some(40.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    let until = now_epoch_secs() + 3600;
    assert!(
        matches!(
            blocked_reason(&cfg, &cfg.profiles[0], Some(until), &HashSet::new(), readings.usage.get(cfg.profiles[0].name.as_str()), None, false),
            Some(BlockedReason::KickRejected { lifts_in }) if (3500..=3600).contains(&lifts_in)
        ),
        "got {:?}",
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            Some(until),
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        )
    );
}

#[test]
fn blocked_reason_kick_rejected_outranks_a_5h_block() {
    // 5h over threshold AND kick-rejected: the limiter won't let clauth start the
    // member at all, so the kick block outranks the usage exhaustion. Reds if the
    // arm is placed below the 5h block.
    let p = profile_with_util("a", Some(95.0), Some(97.0));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    let until = now_epoch_secs() + 3600;
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            Some(until),
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::KickRejected { .. })
    ));
}

#[test]
fn blocked_reason_weekly_hard_outranks_a_kick_block() {
    // 7d at the hard cap (dead for days) beats a kick block that lifts in hours.
    let p = profile_with_usage("a", Some(95.0), Some(weekly_usage(100.0)));
    let (cfg, readings) = config_with_chain(vec![p], "a");
    let until = now_epoch_secs() + 3600;
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            Some(until),
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::WeeklySpent { .. })
    ));
}

// ── weekly fallback §5: spend pass lock consolidation ─────────────────────────
//
// `next_auto_switch_target` takes ONE usage-store snapshot per evaluation and
// drives every pass off it, so a fetch landing mid-evaluation (between the
// headroom pass and the spend-armed pass) cannot flip a free-sibling decision
// into a paid one. The pre-snapshot shape locked the store per predicate, so
// each pass could observe a different state.
//
// The tests below pin the new contract:
//   * exactly one store lock per evaluation (the snapshot);
//   * the snapshot's content alone drives the decision (mutation after the
//     snapshot is invisible);
//   * a real `UsageStore` mutated between simulated passes flips the per-pass
//     read, but not the snapshot read.

/// Chain: A active + exhausted (the switch trigger), B no fresh + free 5h
/// headroom (pass-2 candidate; pass 1 skips it for lack of freshness), C
/// spend-armed (pass-4 candidate). With B viable the walk returns To(B) FREE;
/// with B exhausted it falls through to To(C) PAID. Three members, no
/// `last_resort`, no broken, no kick-rejected.
fn snapshot_for_lock_consolidation(spend_budget: bool) -> ChainSnapshot {
    ChainSnapshot {
        active: "a".into(),
        chain: vec![
            ChainMember {
                name: "a".into(),
                threshold: 95.0,
                last_resort: false,
                preferred: false,
                max_spend: 0.0,
                weekly_line: 98.0,
                scoped_line: 98.0,
                check_scoped: true,
                check_credit_cap: true,
                own_inference: false,
                plan_ends: None,
            },
            ChainMember {
                name: "b".into(),
                threshold: 95.0,
                last_resort: false,
                preferred: false,
                max_spend: 0.0,
                weekly_line: 98.0,
                scoped_line: 98.0,
                check_scoped: true,
                check_credit_cap: true,
                own_inference: false,
                plan_ends: None,
            },
            ChainMember {
                name: "c".into(),
                threshold: 95.0,
                last_resort: false,
                preferred: false,
                max_spend: 100.0,
                weekly_line: 98.0,
                scoped_line: 98.0,
                check_scoped: true,
                check_credit_cap: true,
                own_inference: false,
                plan_ends: None,
            },
        ],
        switch_off_when_spent: true,
        broken: vec![],
        burn_aware: false,
        walk_order: WalkOrder::Chain,
        interval_ms: 60_000,
        burn_floor_pct: 80.0,
        burn_horizon_cap_ms: 3_600_000,
        spend_budget,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec![],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    }
}

/// Asserts [`next_auto_switch_target`] takes the `UsageStore` lock exactly once
/// per evaluation. The pre-snapshot shape took it per predicate (headroom walk
/// pass 1a + 1b, serving-sink active + sibling, spend-armed active + sibling,
/// budget-spent active, halt re-check) — six-plus lock windows an interleaved
/// `App::apply_usage` could mutate between. With the snapshot, the count is
/// exactly 1, which is the load-bearing guarantee: one lock window means no
/// mid-evaluation mutation can change the outcome.
///
/// This is the deterministic RED-against-old-shape test. Reverting the
/// snapshot refactor brings the count back above 1 and trips the assert.
#[test]
fn next_auto_switch_target_takes_store_lock_exactly_once() {
    super::NEXT_AUTO_SWITCH_TARGET_STORE_LOCKS.with(|c| c.set(0));
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0)]);
    let snapshot = snapshot_for_lock_consolidation(false);
    let _ = next_auto_switch_target(&snapshot, &store);
    let count = super::NEXT_AUTO_SWITCH_TARGET_STORE_LOCKS.with(|c| c.get());
    assert_eq!(
        count, 1,
        "snapshot mechanism must take the store lock exactly once per evaluation \
         (pre-snapshot shape locked per predicate — observed {count} > 1)"
    );
}

/// Real `UsageStore`, mutated between two simulated predicate reads, returns
/// different answers per read — reproducing the bug class the snapshot closes.
/// The snapshot read (a single clone at one instant) is invariant across the
/// same mutation. Uses the real predicates ([`is_exhausted_from_usage`]) and a
/// real `Arc<RankedMutex<HashMap<…>>>` store the test mutates by re-locking.
#[test]
fn snapshot_evaluation_isolates_predicate_reads_from_between_pass_mutation() {
    use super::is_exhausted_from_usage;

    // Pre-mutation store: B has live 5h headroom.
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 10.0, Some(100.0))),
        ),
    ]);

    let weekly_pct = 98.0;
    let member_b = ChainMember {
        name: "b".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };

    // Per-predicate-lock simulation (the pre-snapshot shape): each call
    // re-locks the store, so a mutation between two calls IS observable.
    let read_pre_mutation = {
        let snap = store.lock().unwrap().clone();
        !is_exhausted_from_usage(&member_b, &snap, weekly_pct)
    };
    // A fetch lands between predicate calls — B's window crosses the line.
    {
        let mut s = store.lock().unwrap();
        s.insert(
            "b".into(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        );
    }
    let read_post_mutation = {
        let snap = store.lock().unwrap().clone();
        !is_exhausted_from_usage(&member_b, &snap, weekly_pct)
    };
    assert!(
        read_pre_mutation && !read_post_mutation,
        "per-predicate reads must observe the mutation — pre={read_pre_mutation}, \
         post={read_post_mutation}. If both agree, the test never re-locked the store."
    );

    // Snapshot evaluation (the new shape): clone once, drive every read off
    // the same clone. The same mutation after the snapshot leaves the answer
    // unchanged.
    let store2 = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 10.0, Some(100.0))),
        ),
    ]);
    let snapshot = store2.lock().unwrap().clone();
    {
        let mut s = store2.lock().unwrap();
        s.insert(
            "b".into(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        );
    }
    let snapshot_read = !is_exhausted_from_usage(&member_b, &snapshot, weekly_pct);
    assert!(
        snapshot_read,
        "snapshot evaluation must ignore the between-pass mutation — \
         the decision is locked to the snapshot's content"
    );
}

/// End-to-end: a single call to [`next_auto_switch_target`] returns To(B) FREE
/// when B has headroom at snapshot time, and To(C) PAID when B is exhausted at
/// snapshot time. The store's content at the snapshot instant drives the
/// decision — the load-bearing semantic the lock-count test above relies on.
#[test]
fn next_auto_switch_target_snapshot_content_drives_the_decision() {
    let snapshot = snapshot_for_lock_consolidation(true);

    // Snapshot state X: B has headroom → To(B) FREE.
    let store_with_b_headroom = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 10.0, Some(100.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snapshot, &store_with_b_headroom),
        Some(SwitchAction::To("b".to_string())),
        "pass 2 must pick the free sibling when it has headroom at snapshot time"
    );

    // Snapshot state Y: B exhausted → To(C) PAID.
    let store_with_b_exhausted = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "c",
            usage_spent_with_spend(spend_block(true, 10.0, Some(100.0))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snapshot, &store_with_b_exhausted),
        Some(SwitchAction::To("c".to_string())),
        "pass 4 must pick the spend-armed sibling when the free one is exhausted \
         at snapshot time — the bug direction: a fetch landing between the \
         headroom pass and the spend-armed pass could have caused this flip in \
         the pre-snapshot shape"
    );
}

/// End-to-end bug repro: with the snapshot, a store mutation AFTER the snapshot
/// instant cannot flip the result. The test takes the snapshot against
/// state X (B headroom), mutates the live store to state Y (B exhausted + C
/// spend-armed — the bug-direction flip), and asserts the snapshot-driven
/// evaluation still returns To(B) FREE. Pre-snapshot, the next predicate
/// re-lock would observe Y and return To(C) PAID.
///
/// Two evaluations run here:
///   * one with a snapshot taken AFTER the mutation — proves the same store
///     now yields To(C), so the assertion against the pre-mutation snapshot is
///     meaningful (not a tautology);
///   * one with the pre-mutation snapshot — the bug-direction check.
#[test]
fn next_auto_switch_target_ignores_store_mutation_after_snapshot() {
    // State X: B has headroom, C inert.
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_info(Some(window(10.0, Some(live_reset()))))),
    ]);
    let snapshot = snapshot_for_lock_consolidation(true);

    // Pre-mutation snapshot (mimics what `next_auto_switch_target` clones as
    // its first and only store read).
    let pre_mutation: HashMap<String, UsageInfo> = store.lock().unwrap().clone();

    // The fetch lands: B crosses the line, C becomes spend-armed.
    {
        let mut s = store.lock().unwrap();
        s.insert(
            "b".into(),
            usage_info(Some(window(100.0, Some(live_reset())))),
        );
        s.insert(
            "c".into(),
            usage_spent_with_spend(spend_block(true, 10.0, Some(100.0))),
        );
    }

    // Snapshot evaluation against the PRE-mutation clone: To(B) FREE.
    let result_with_pre_snapshot = super::next_auto_switch_target_with_usage(
        &snapshot,
        &pre_mutation,
        &HashSet::new(),
        ActiveBurnRate::FromDisk,
        false,
        false,
    );
    assert_eq!(
        result_with_pre_snapshot,
        Some(SwitchAction::To("b".to_string())),
        "the snapshot is immutable — a post-snapshot mutation must not flip the \
         free-sibling decision into a paid one"
    );

    // Sanity: the live store HAS mutated, so a fresh snapshot returns To(C).
    // This proves the assertion above is not vacuous — the store genuinely
    // changed, the snapshot just refused to re-read it.
    assert_eq!(
        next_auto_switch_target(&snapshot, &store),
        Some(SwitchAction::To("c".to_string())),
        "a fresh snapshot taken AFTER the mutation must reflect it — To(C) PAID"
    );
}

// ---------------------------------------------------------------------------
// Per-model weekly windows ("7d fable") in the chain walk, gated by each
// member's `check_scoped` toggle (on by default).
// Live shape that motivated it (2026-07-18): a member at 7d 65% / 5h 0% but
// "7d fable" 100% — the aggregate-only walk called it the healthiest target
// and stranded every fable session landed on it.
// ---------------------------------------------------------------------------

/// A weekly reset days ahead — live for both 7d and per-model windows.
fn week_reset() -> String {
    epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)
}

fn scoped_window(
    label: &str,
    utilization: f64,
    resets_at: Option<String>,
) -> crate::usage::ScopedWindow {
    crate::usage::ScopedWindow {
        label: label.to_string(),
        window: window(utilization, resets_at),
    }
}

/// UsageInfo with a live 5h window, a live aggregate 7d window, and the given
/// per-model weekly windows.
fn usage_with_scoped(
    five_hour_pct: f64,
    seven_day_pct: f64,
    scoped: Vec<crate::usage::ScopedWindow>,
) -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(five_hour_pct, Some(live_reset()))),
        seven_day: Some(window(seven_day_pct, Some(week_reset()))),
        weekly_scoped: scoped,
        ..UsageInfo::default()
    }
}

#[test]
fn auto_switch_prefers_member_clear_of_every_weekly_window() {
    // Active maxed. B is the ax-cl shape (agg clear, fable 100). C is clear
    // everywhere. Chain order favors B — the tier-1 pass must still pick C.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_with_scoped(
                0.0,
                65.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        (
            "c",
            usage_with_scoped(
                10.0,
                18.0,
                vec![scoped_window("7d fable", 12.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "fully-clear member beats an earlier model-blocked one"
    );
}

#[test]
fn auto_switch_never_lands_on_a_gate_on_model_blocked_member() {
    // Only sibling is model-blocked with its `check_scoped` gate on (the
    // default): it is out of rotation, so a spent active stays put rather
    // than stranding the next session of the capped model there.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_with_scoped(
                0.0,
                65.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn auto_switch_scoped_gate_off_keeps_a_model_blocked_member_in_rotation() {
    // Same shape, but the operator flipped b's `check_scoped` gate off ("I
    // run other models on it") — b rotates normally despite its fable week.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].check_scoped = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_with_scoped(
                0.0,
                65.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

#[test]
fn auto_switch_weekly_gate_off_ignores_the_soft_line_but_not_the_hard_cap() {
    // b rides the soft weekly band (99% > the default 98 line) with its
    // `check_weekly` gate off: still a rotation target. At the 100% hard cap
    // the gate no longer helps — the account cannot serve at all.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].check_weekly = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_with_scoped(0.0, 99.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "gate off drops the soft weekly line"
    );

    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_with_scoped(0.0, 100.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "the 100% hard cap blocks regardless of the gate"
    );
}

#[test]
fn auto_switch_scoped_blocked_active_hops_to_fully_clear_member() {
    // Active is healthy by every aggregate gate but its fable window crossed
    // the line — with a fully-clear sibling, hop.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        (
            "b",
            usage_with_scoped(
                5.0,
                30.0,
                vec![scoped_window("7d fable", 10.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
    );
}

#[test]
fn auto_switch_scoped_blocked_active_stays_put_when_no_fully_clear_member() {
    // Every sibling is equally model-blocked: hopping buys nothing and would
    // ping-pong — stay put.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        (
            "b",
            usage_with_scoped(
                5.0,
                30.0,
                vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn scoped_active_trigger_stays_parked_on_a_pinned_sink() {
    // Active is a `last_resort` sink, healthy on every aggregate gate, fable
    // week spent, clear sibling waiting. A sink is parked ON PURPOSE ("serve
    // here for free until dead") — the scoped hop must not un-park it, or the
    // chain oscillates on the sibling's 5h period: hop off, sibling's 5h
    // spends, serving-sink pass returns, sibling resets, hop again.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[0].last_resort = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        ("b", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a pinned sink must stay parked through a scoped block"
    );
}

// ── weekly gate off × non-empty weekly_scoped: the override and the line ─────
//
// `member_scoped_line` must ride the `weekly gate` (the `weekly at` row
// renders dimmed and refuses its editor while the gate is off, so a stored
// override must not keep judging) — but scoped judgment itself stays on at
// the CHAIN line (`check_scoped` is its gate). Both directions pinned, so
// neither "the override always applies" nor "scoped_line == weekly_line"
// (which goes to the hard cap on gate-off) survives the suite.

#[test]
fn scoped_line_ignores_the_override_while_the_weekly_gate_is_off() {
    // b: override 60, weekly gate OFF, fable at 70. The override is inert —
    // b's fable window sits under the chain line (98), so b is fully clear
    // and the walk leaves a spent active for it.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].weekly_threshold = Some(60.0);
    config.profiles[1].check_weekly = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_with_scoped(
                0.0,
                30.0,
                vec![scoped_window("7d fable", 70.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "a gated-off override must not judge the scoped windows"
    );
}

#[test]
fn scoped_windows_judge_the_chain_line_while_the_weekly_gate_is_off() {
    // b: weekly gate OFF, no override, fable at 99 — still judged at the
    // CHAIN line (98), so b stays out of rotation. If gate-off routed the
    // scoped line to the hard cap the way it does the aggregate one, 99
    // would pass and this would hop.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].check_weekly = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        (
            "b",
            usage_with_scoped(
                0.0,
                30.0,
                vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
            ),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "gate-off scoped judgment stays on the chain line, not the hard cap"
    );
}

#[test]
fn blocked_reason_scoped_override_is_inert_while_weekly_gate_is_off() {
    // Chip mirror of the walk above: override 60 + gate off + fable at 70
    // → no chip (the walk keeps rotating here); fable at 99 → `ScopedSpent`
    // at the chain line (the walk skips it), even with the gate off.
    let mut under = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_with_scoped(
            10.0,
            30.0,
            vec![scoped_window("7d fable", 70.0, Some(week_reset()))],
        )),
    );
    under.profile.weekly_threshold = Some(60.0);
    under.profile.check_weekly = false;
    let (cfg, readings) = config_with_chain(vec![under], "a");
    assert_eq!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        None,
        "a gated-off override must not put the chip on the card"
    );

    let mut over = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_with_scoped(
            10.0,
            30.0,
            vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
        )),
    );
    over.profile.check_weekly = false;
    let (cfg, readings) = config_with_chain(vec![over], "a");
    assert!(
        matches!(
            blocked_reason(
                &cfg,
                &cfg.profiles[0],
                None,
                &HashSet::new(),
                readings.usage.get(cfg.profiles[0].name.as_str()),
                None,
                false
            ),
            Some(BlockedReason::ScopedSpent { .. })
        ),
        "gate-off scoped judgment holds the chain line on the chip too"
    );
}

#[test]
fn blocked_reason_five_hour_outranks_scoped_spent() {
    // Both blocks live at once: the 5h window over its rotate threshold AND a
    // spent fable week. 5h ranks worse — it blocks every model right now,
    // while scoped still serves the others.
    let p = profile_with_usage(
        "a",
        Some(95.0),
        Some(usage_with_scoped(
            100.0,
            30.0,
            vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
        )),
    );
    let (cfg, readings) = config_with_chain(vec![p], "a");
    assert!(matches!(
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::FiveHour { .. })
    ));
}

// ── the scoped trigger's target walk (deleted, now inline in the core) ──────
//
// Deleted with the walk it tested; the scoped trigger now lives inside
// `next_auto_switch_target_core` and is pinned by
// `auto_switch_scoped_blocked_active_hops_to_fully_clear_member`,
// `auto_switch_scoped_blocked_active_stays_put_when_no_fully_clear_member`,
// `scoped_active_trigger_stays_parked_on_a_pinned_sink`, and the
// `walk_order_soonest_*` ordering pins (the trigger's target walk uses the same
// `ordered_walk`).

#[test]
fn scoped_gate_off_active_never_fires_the_scoped_hop() {
    // Active is model-blocked but its own `check_scoped` gate is off: no
    // scoped trigger, even with a clear sibling waiting.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[0].check_scoped = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        ("b", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn lapsed_scoped_window_never_blocks() {
    // A fable window at 100 whose reset has PASSED is stale — no hop.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(expired_reset()))],
            ),
        ),
        ("b", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn walk_prefers_fully_clear_member() {
    // Walk-driven tier-1 preference: B model-blocked, C clear.
    let mk = |name: &str, info: UsageInfo| profile_with_usage(name, Some(95.0), Some(info));
    let (config, readings) = config_with_chain(
        vec![
            mk("a", usage_info(Some(window(100.0, Some(live_reset()))))),
            mk(
                "b",
                usage_with_scoped(
                    0.0,
                    65.0,
                    vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
                ),
            ),
            mk("c", usage_with_scoped(10.0, 18.0, vec![])),
        ],
        "a",
    );
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("c".to_string())),
    );
}

#[test]
fn find_recovered_prefers_member_clear_of_scoped_windows() {
    let chain = vec![
        ChainMember {
            name: "b".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
        ChainMember {
            name: "c".into(),
            threshold: 95.0,
            last_resort: false,
            preferred: false,
            max_spend: 0.0,
            weekly_line: 98.0,
            scoped_line: 98.0,
            check_scoped: true,
            check_credit_cap: true,
            own_inference: false,
            plan_ends: None,
        },
    ];
    let store = store_with_infos(vec![
        (
            "b",
            usage_with_scoped(
                0.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        ("c", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("c".to_string()),
        "recovery relinks the fully-clear member first"
    );
    // With ONLY the model-blocked member recovered, it is still taken.
    let store = store_with_infos(vec![(
        "b",
        usage_with_scoped(
            0.0,
            40.0,
            vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
        ),
    )]);
    let chain_b = vec![ChainMember {
        name: "b".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    }];
    assert_eq!(
        find_recovered_member_for_test(&chain_b, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
    );
}

// Preferred-wins recovery: the same scoped-blocked-head / fully-clear-tail
// shape as above, but with the head marked preferred (the home account). It is
// aggregate-recovered (its per-model window still gates it), so the scoped-clear
// pass would normally hand recovery to the fully-clear tail `c`. Preferred
// overrides that: relink home rather than to a lower-priority member that merely
// cleared its per-model windows first. The chain has 3 members so the pick is a
// genuine selection — `b` is chosen over BOTH `a` (not recovered) and `c`.
#[test]
fn find_recovered_prefers_the_preferred_member_over_a_scoped_clear_one() {
    let mkmember = |name: &str, preferred: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let chain = vec![
        mkmember("a", false),
        mkmember("b", true),
        mkmember("c", false),
    ];
    let store = store_with_infos(vec![
        // a: weekly-dead — never recovers.
        ("a", usage_with_scoped(0.0, 100.0, vec![])),
        // b (preferred): aggregate-clear but its 7d fable window still gates it.
        (
            "b",
            usage_with_scoped(
                0.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        // c: fully clear — the scoped-clear pass would take it absent preferred.
        ("c", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "an aggregate-recovered preferred wins over a lower-priority scoped-clear member"
    );
    // Guard: preferred wins only when it is ITSELF recovered. Drop b to
    // weekly-dead and recovery falls through to the fully-clear c.
    let store_b_dead = store_with_infos(vec![
        ("a", usage_with_scoped(0.0, 100.0, vec![])),
        ("b", usage_with_scoped(0.0, 100.0, vec![])),
        ("c", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store_b_dead, &[], WalkOrder::Chain),
        Some("c".to_string()),
        "a preferred that has not recovered does not block a clear member from relinking"
    );
}

#[test]
fn recovery_respects_each_members_gates() {
    // b is model-blocked but its scoped gate is off — it counts as clear in
    // the first recovery pass. c rides the soft weekly band with its weekly
    // gate off — clear too; chain order picks b.
    let member = |name: &str, check_weekly: bool, check_scoped: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        // Snapshot-folded shape: a gate-off weekly reads as the hard cap.
        weekly_line: if check_weekly { 98.0 } else { 100.0 },
        scoped_line: 98.0,
        check_scoped,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let chain = vec![member("b", true, false), member("c", false, true)];
    let store = store_with_infos(vec![
        (
            "b",
            usage_with_scoped(
                0.0,
                40.0,
                vec![scoped_window("7d fable", 100.0, Some(week_reset()))],
            ),
        ),
        ("c", usage_with_scoped(0.0, 99.0, vec![])),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
    );
    // c alone: its weekly-gate-off soft-band week recovers; at the hard cap
    // it never does.
    let chain_c = vec![member("c", false, true)];
    assert_eq!(
        find_recovered_member_for_test(&chain_c, &store, &[], WalkOrder::Chain),
        Some("c".to_string()),
    );
    let store = store_with_infos(vec![("c", usage_with_scoped(0.0, 100.0, vec![]))]);
    assert_eq!(
        find_recovered_member_for_test(&chain_c, &store, &[], WalkOrder::Chain),
        None
    );
}

#[test]
fn weekly_override_tightens_and_loosens_the_member_line() {
    // b overrides the chain-wide 98 line DOWN to 50: at weekly 60 it is out
    // of rotation even though the chain line would accept it.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].weekly_threshold = Some(50.0);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_with_scoped(0.0, 60.0, vec![])),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);

    // Overridden UP to 100: b at weekly 99 keeps rotating where the chain
    // line (98) would have blocked it.
    config.profiles[1].weekly_threshold = Some(100.0);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_with_scoped(0.0, 99.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

#[test]
fn weekly_override_governs_the_actives_scoped_windows_too() {
    // One per-account line for both judgments: active's fable week at 90 is
    // under the chain line (98) but over its own override (85) — the scoped
    // trigger fires and hops to the clear sibling.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[0].weekly_threshold = Some(85.0);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        (
            "a",
            usage_with_scoped(
                20.0,
                40.0,
                vec![scoped_window("7d fable", 90.0, Some(week_reset()))],
            ),
        ),
        ("b", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

#[test]
fn weekly_override_never_softens_the_hard_sink_and_halt_judgments() {
    // A last-resort sink whose week is at 99 with an override of 50: the
    // serving-sink pass keys on the HARD cap, so the sink still parks —
    // a member's soft-line taste must not bench a literally-usable account.
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].last_resort = true;
    config.profiles[1].weekly_threshold = Some(50.0);
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_with_scoped(0.0, 99.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string())),
        "the sink pass judges at the hard cap, not the member's soft line"
    );
}

#[test]
fn weekly_override_on_a_sink_never_makes_the_walk_pay() {
    // The config-side walk of the case above: a `last_resort` sink carrying a
    // weekly override of 50 with its week at 98.5 (soft-blocked at its own
    // line, hard-clear, 5h idle) still serves every request for free. The
    // serving-sink pass must park there instead of paying the spend-armed
    // sibling — judging the sink at its member-resolved soft line would make
    // the walk spend real money while it should park.
    let (mut config, readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            mark_last_resort(weekly_soft_profile("b")),
            spend_member("c", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.profiles[1].weekly_threshold = Some(50.0);
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        Some(SwitchAction::To("b".to_string())),
        "a hard-clear sink parks free regardless of its soft-line override"
    );
}

#[test]
fn weekly_override_on_a_sink_active_still_stays_put_over_paying() {
    // Active-side facet: the serving-sink ACTIVE carries the override. Its
    // own soft line says "exhausted", but it still answers for free — the
    // stay-put guard keys on the hard cap, so no switch (and no spend) fires.
    let (mut config, readings) = config_with_chain(
        vec![
            mark_last_resort(weekly_soft_profile("a")),
            spend_member("b", 20.0, 0.0, Some(50.0)),
        ],
        "a",
    );
    config.profiles[0].weekly_threshold = Some(50.0);
    config.state.spend_budget_switching = true;
    assert_eq!(
        walk_config(&config, &HashSet::new(), &readings),
        None,
        "a serving-sink active stays parked free regardless of its override"
    );
}

// ── the codex chain ─────────────────────────────────────────────────────────

/// The snapshot reads each member's quarantine record off disk, so every test
/// through it holds a sandbox — an empty one reads as "no verdict anywhere".
fn codex_state(
    active: &str,
    chain: &[&str],
    wrap_off: bool,
    weekly: Option<f64>,
) -> crate::codex_profiles::CodexState {
    let toml = format!(
        "active_profile = \"{active}\"\nprofiles = [{list}]\nfallback_chain = [{list}]\nwrap_off = {wrap_off}\n{weekly}",
        list = chain
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", "),
        weekly = weekly.map_or(String::new(), |w| format!(
            "weekly_switch_threshold = {w:?}\n"
        ))
    );
    toml::from_str(&toml).expect("codex state fixture")
}

/// The codex chain is built from `codex-profiles.toml` ALONE — its own active
/// slot, its own order, its own wrap-off (decision 4). Nothing claude-side
/// reaches it, which is what keeps the two harnesses' rotations independent.
#[test]
fn the_codex_chain_reads_only_the_codex_state() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = codex_state("cx1", &["cx1", "cx2"], true, Some(95.0));
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000)
        .expect("an active member of its own chain");
    assert_eq!(snap.active.as_str(), "cx1");
    assert_eq!(
        snap.chain
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        ["cx1", "cx2"]
    );
    assert!(
        snap.switch_off_when_spent,
        "the codex wrap-off, not claude's"
    );
    assert_eq!(
        snap.chain[0].weekly_line, 95.0,
        "the codex file's own weekly line, not the claude default"
    );
    assert!(snap.broken.is_empty() && snap.kick_rejected.is_empty());
}

/// `check_scoped` is DISARMED on every codex member: per-model weekly windows
/// are an anthropic `limits[]` concept and `wham/usage` has no equivalent, so
/// an armed gate would judge codex against windows that can never appear.
#[test]
fn codex_members_never_arm_the_scoped_gate() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = codex_state("cx1", &["cx1", "cx2"], false, None);
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert!(
        snap.chain.iter().all(|m| !m.check_scoped),
        "no codex member arms a gate its harness cannot answer"
    );
}

/// An active slot that is not a chain member yields no snapshot — the same
/// short-circuit the claude builder takes, so the caller skips evaluation
/// instead of walking a chain the active is not on.
#[test]
fn a_codex_active_outside_its_chain_yields_no_snapshot() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = codex_state("cx9", &["cx1", "cx2"], false, None);
    assert!(crate::fallback::snapshot_codex_chain(&state, 60_000).is_none());
    let empty = crate::codex_profiles::CodexState::default();
    assert!(crate::fallback::snapshot_codex_chain(&empty, 60_000).is_none());
}

/// The codex chain walks on the SAME predicates the claude one does, over the
/// same shared store — which is what makes a codex reading actionable at all.
/// A spent active moves to the next member; the reading comes straight from
/// the `wham/usage` mapping.
#[test]
fn a_spent_codex_active_moves_to_the_next_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = codex_state("cx1", &["cx1", "cx2"], false, None);
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    let spent = crate::usage::map_codex_usage(
        r#"{"rate_limit":{"limit_reached":true,"primary_window":{"used_percent":99,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    let idle = crate::usage::map_codex_usage(
        r#"{"rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    let store: std::collections::HashMap<String, crate::usage::UsageInfo> =
        [("cx1".to_string(), spent), ("cx2".to_string(), idle)]
            .into_iter()
            .collect();
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cx2".to_string()))
    );
}

const CODEX_SPENT_BODY: &str = r#"{"rate_limit":{"limit_reached":true,"primary_window":{"used_percent":99,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#;
const CODEX_IDLE_BODY: &str = r#"{"rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":18000,"reset_after_seconds":3600}}}"#;

/// The readings the walk judges, keyed by member and mapped the way the codex
/// leg maps a `wham/usage` body.
fn codex_readings(
    rows: &[(&str, &str)],
) -> std::collections::HashMap<String, crate::usage::UsageInfo> {
    rows.iter()
        .map(|(name, body)| {
            (
                (*name).to_string(),
                crate::usage::map_codex_usage(body, crate::usage::now_epoch_secs()).expect("maps"),
            )
        })
        .collect()
}

/// A chain the server declared dead is excluded from the codex walk: the
/// verdict lands as the quarantine record the standby pass writes (its real
/// writer, driven here with a `Reused` refresher), the next snapshot lists the
/// member in `broken`, and the walk never picks it — the spent active stays
/// put with no viable sibling rather than hopping onto a chain that cannot
/// authenticate. A tripped kick breaker lists a member in `kick_rejected` the
/// same way, and only a TRIPPED one: a kick the breaker still honors is a
/// forced attempt still owed, not a rejection.
#[test]
fn a_quarantined_codex_member_is_walked_around() {
    let _home = crate::testutil::HomeSandbox::new();
    let now_ms: i64 = 1_700_000_000_000;
    let state = codex_state("cx1", &["cx1", "cx2", "cx3"], false, None);
    let store = codex_readings(&[
        ("cx1", CODEX_SPENT_BODY),
        ("cx2", CODEX_IDLE_BODY),
        ("cx3", CODEX_IDLE_BODY),
    ]);

    // Control: every sibling idle, the walk hops to the next member.
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert!(snap.broken.is_empty());
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cx2".to_string()))
    );

    // cx2's chain dies on the wire: the pass records the verdict.
    crate::testutil::write_codex_store(
        "cx2",
        &crate::testutil::codex_auth_body(
            &crate::testutil::jwt_with_exp((now_ms / 1000) + 60),
            "rt.cx2",
        ),
    );
    let reused = |_t: &str| -> Result<
        crate::codex_auth::CodexTokenResponse,
        crate::codex_auth::CodexRefreshError,
    > { Err(crate::codex_auth::CodexRefreshError::Reused) };
    assert_eq!(
        crate::codex_auth::standby_pass(
            "cx2",
            now_ms,
            "2026-08-13T00:00:00Z".into(),
            &reused,
            &crate::testutil::fresh_activity(),
            &std::sync::atomic::AtomicBool::new(false)
        ),
        crate::codex_auth::StandbyOutcome::Failed
    );

    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert_eq!(snap.broken, [crate::profile::ProfileName::from("cx2")]);
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cx3".to_string())),
        "the walk steps over the dead chain to the next live member"
    );

    // Two 401 kicks on cx3, none healed: the second is still inside the
    // breaker (strikes = KICK_BREAKER), so a forced attempt is still owed and
    // the member is NOT kick-rejected.
    for _ in 0..2 {
        crate::codex_auth::kick_codex("cx3");
    }
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert!(
        snap.kick_rejected.is_empty(),
        "a kick the breaker still honors is not a rejection"
    );
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cx3".to_string()))
    );

    // The third trips it: kick-rejected, and with both siblings excluded the
    // spent active has nowhere to go.
    crate::codex_auth::kick_codex("cx3");
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert_eq!(
        snap.kick_rejected,
        [crate::profile::ProfileName::from("cx3")]
    );
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        None,
        "no viable member: the walk answers nothing rather than a dead chain"
    );
    crate::codex_auth::kick_reset("cx3");
    crate::codex_auth::clear_quarantine("cx2");
}

/// A rotation the wire accepted but the store could not keep is a terminal
/// verdict the pass already holds: the old token is spent server-side and the
/// new pair exists nowhere. The record is written against the old token —
/// what the store still holds — so the walk steps over the member; a fresh
/// chain landing by any path, a clear call or not, lifts it.
#[test]
fn a_rotation_the_store_could_not_keep_is_walked_around() {
    let _home = crate::testutil::HomeSandbox::new();
    let now_ms: i64 = 1_700_000_000_000;
    let state = codex_state("cxl1", &["cxl1", "cxl2", "cxl3"], false, None);
    let store = codex_readings(&[
        ("cxl1", CODEX_SPENT_BODY),
        ("cxl2", CODEX_IDLE_BODY),
        ("cxl3", CODEX_IDLE_BODY),
    ]);
    let auth = crate::profile::profile_dir(&crate::profile::ProfileName::from("cxl2"))
        .expect("dir")
        .join("auth.json");
    let old = crate::testutil::codex_auth_body(
        &crate::testutil::jwt_with_exp((now_ms / 1000) + 60),
        "rt.old",
    );
    crate::testutil::write_codex_store("cxl2", &old);

    // The wire accepts, then the store cannot take the pair: a directory sits
    // where the file was, so the atomic rename fails on every platform.
    let minted = |_t: &str| -> Result<
        crate::codex_auth::CodexTokenResponse,
        crate::codex_auth::CodexRefreshError,
    > {
        std::fs::remove_file(&auth).expect("drop the store");
        std::fs::create_dir(&auth).expect("occupy the store path");
        Ok(crate::codex_auth::CodexTokenResponse {
            id_token: None,
            access_token: crate::testutil::jwt_with_exp((now_ms / 1000) + 3600),
            refresh_token: "rt.new".into(),
        })
    };
    assert_eq!(
        crate::codex_auth::standby_pass(
            "cxl2",
            now_ms,
            "2026-08-13T00:00:00Z".into(),
            &minted,
            &crate::testutil::fresh_activity(),
            &std::sync::atomic::AtomicBool::new(false)
        ),
        crate::codex_auth::StandbyOutcome::Failed
    );
    // What the store still holds: the token the wire just spent.
    std::fs::remove_dir(&auth).expect("free the store path");
    crate::testutil::write_codex_store("cxl2", &old);
    assert_eq!(
        crate::codex_auth::read_quarantine("cxl2"),
        Some(crate::codex_auth::CodexQuarantine {
            kind: "lost".into(),
            at: "2026-08-13T00:00:00Z".into(),
            token_fingerprint: crate::codex_auth::token_fingerprint("rt.old"),
        })
    );

    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert_eq!(snap.broken, [crate::profile::ProfileName::from("cxl2")]);
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cxl3".to_string())),
        "the walk steps over the chain whose token the wire already spent"
    );

    // A fresh chain lands with no clear call: the verdict has no claim on it.
    crate::testutil::write_codex_store(
        "cxl2",
        &crate::testutil::codex_auth_body(
            &crate::testutil::jwt_with_exp((now_ms / 1000) + 3600),
            "rt.fresh",
        ),
    );
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert!(snap.broken.is_empty());
    assert_eq!(
        crate::fallback::next_auto_switch_target_for_test(&snap, &store),
        Some(crate::fallback::SwitchAction::To("cxl2".to_string())),
        "a fresh chain is back in the walk"
    );
}

// ── start_walk: the `--auto` selection walk over the on-disk caches ─────────
//
// `start_walk` reads usage off `profile_json::profile_windows` (the on-disk
// `usage_cache.json`), so these fixtures write the cache under a sandbox
// rather than an in-memory store the walk tests use.

fn start_walk_profile(name: &str) -> Fixture {
    let mut profile = Profile::new(name.to_string(), None, None);
    profile.credentials = Some(crate::testutil::oauth_pair(name));
    Fixture {
        profile,
        usage: None,
        fresh: false,
        status: None,
    }
}

fn start_walk_sandbox(names: &[&str]) -> crate::testutil::HomeSandbox {
    let sb = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(names);
    sb
}

fn start_walk_usage(age_secs: u64, five: f64, seven: f64) -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(five, Some(live_reset()))),
        seven_day: Some(window(seven, Some(live_reset()))),
        fetched_at: Some(crate::usage::now_ms() - age_secs * 1000),
        ..Default::default()
    }
}

fn start_walk_write_usage(name: &str, usage: &UsageInfo) {
    crate::profile_cache::write_profile_cache(
        &ProfileName::from(name),
        crate::profile_cache::USAGE_CACHE_FILE,
        usage,
    );
}

fn start_walk_write_kick(name: &str) {
    let far_ahead = now_epoch_secs() + 3600;
    crate::profile_cache::write_profile_cache(
        &ProfileName::from(name),
        crate::profile_cache::KICK_BLOCK_CACHE_FILE,
        &crate::usage::KickBlock {
            streak: 2,
            rejected: true,
            until: Some(far_ahead),
            next_retry: far_ahead,
        },
    );
}

#[test]
fn model_family_keeps_every_claude_family() {
    assert_eq!(
        model_family("claude-3-5-haiku-20241022").as_deref(),
        Some("haiku")
    );
    assert_eq!(model_family("claude-3-7-sonnet").as_deref(), Some("sonnet"));
    assert_eq!(
        model_family("claude-3-opus-20240229").as_deref(),
        Some("opus")
    );
    assert_eq!(model_family("claude-opus-4-8").as_deref(), Some("opus"));
    assert_eq!(
        model_family("claude-sonnet-4-5-20250929").as_deref(),
        Some("sonnet")
    );
    assert_eq!(model_family("claude-opus-4-1[1m]").as_deref(), Some("opus"));
    assert_eq!(
        model_family("claude-opus-4-6-thinking").as_deref(),
        Some("opus")
    );
    assert_eq!(model_family("opus").as_deref(), Some("opus"));
    assert_eq!(model_family("sonnet").as_deref(), Some("sonnet"));
    assert_eq!(model_family("haiku").as_deref(), Some("haiku"));
    assert_eq!(model_family("fable").as_deref(), Some("fable"));
    assert_eq!(model_family("opus[1m]").as_deref(), Some("opus"));
    assert_eq!(model_family("sonnet[1m]").as_deref(), Some("sonnet"));
    assert_eq!(model_family("Sonnet[1M]").as_deref(), Some("sonnet"));
    assert_eq!(model_family("fable[1m]").as_deref(), Some("fable"));
    assert_eq!(model_family("deepseek-v4-pro"), None);
    assert_eq!(model_family(""), None);
    assert_eq!(model_family("claude-2.1"), None);
}

#[test]
fn demand_from_expands_opusplan_and_dedupes() {
    assert_eq!(demand_from(["opusplan"]), vec!["opus", "sonnet"]);
    assert_eq!(demand_from(["best"]), vec!["fable", "opus"]);
    assert_eq!(demand_from(["best", "opus"]), vec!["fable", "opus"]);
    assert_eq!(demand_from(["opusplan[1m]"]), vec!["opus", "sonnet"]);
    assert_eq!(demand_from(["best[1m]"]), vec!["fable", "opus"]);
    assert_eq!(demand_from(["default"]).len(), 0);
    assert_eq!(
        demand_from(["claude-opus-5", "opus", "gpt-4o"]),
        vec!["opus"]
    );
    assert_eq!(demand_from(["claude-sonnet-4-5", "sonnet"]), vec!["sonnet"]);
}

#[test]
fn scoped_label_is_matches_any_word_of_the_label() {
    assert!(scoped_label_is("7d fable", "fable"));
    assert!(!scoped_label_is("7d fable", "opus"));
    assert!(!scoped_label_is("7d", "fable"));
    assert!(scoped_label_is("7d sonnet 4.5", "sonnet"));
    assert!(!scoped_label_is("7d sonnet 4.5", "opus"));
}

#[test]
fn worst_scoped_window_for_narrows_to_the_demanded_families() {
    let now = now_epoch_secs();
    let usage = UsageInfo {
        weekly_scoped: vec![crate::usage::ScopedWindow {
            label: "7d fable".to_owned(),
            window: window(100.0, Some(live_reset())),
        }],
        ..Default::default()
    };
    let opus = ["opus".to_owned()];
    assert!(
        worst_scoped_window_for(&usage, now, 98.0, Some(&opus)).is_none(),
        "a member capped on fable is clear for an opus launch"
    );
    let fable = ["fable".to_owned()];
    assert_eq!(
        worst_scoped_window_for(&usage, now, 98.0, Some(&fable)).map(|w| w.label.as_str()),
        Some("7d fable"),
        "the demanded family is the one capped"
    );
    let lapsed = UsageInfo {
        weekly_scoped: vec![crate::usage::ScopedWindow {
            label: "7d fable".to_owned(),
            window: window(100.0, Some(expired_reset())),
        }],
        ..Default::default()
    };
    assert!(
        worst_scoped_window_for(&lapsed, now, 98.0, Some(&fable)).is_none(),
        "a scoped window past its reset carries stale numbers and must not gate"
    );
}

#[test]
fn start_walk_takes_chain_order_over_headroom() {
    let _sb = start_walk_sandbox(&["a", "b"]);
    start_walk_write_usage("a", &start_walk_usage(240, 80.0, 10.0));
    start_walk_write_usage("b", &start_walk_usage(240, 5.0, 10.0));
    let (config, _readings) =
        config_with_chain(vec![start_walk_profile("a"), start_walk_profile("b")], "a");
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0), "chain order, not headroom, is the pick");
    assert_eq!(rows[0].block, None);
    assert_eq!(rows[1].block, None);
}

/// A refused setup token stays a dead login once an OAuth pair is stored beside
/// it, a `clauth login` on the `×`'s advice say: every switch still installs
/// the sidecar ahead of the pair, so a session landing there would run on the
/// refused token. `clauth start --auto` passes it over, the durable verdict
/// seeds it, and its row reads `token rejected`.
#[test]
fn a_refused_setup_token_stays_a_dead_login_beside_a_stored_pair() {
    let _sb = start_walk_sandbox(&["refused", "next"]);
    start_walk_write_usage("refused", &start_walk_usage(240, 10.0, 10.0));
    start_walk_write_usage("next", &start_walk_usage(240, 10.0, 10.0));
    let mut refused = start_walk_profile("refused");
    crate::testutil::make_probed_account(&mut refused.profile);
    let digest = refused
        .profile
        .setup_token_digest
        .expect("the setup token's digest");
    crate::profile_cache::write_auth_expired(&ProfileName::from("refused"), digest);
    refused.profile.credentials = Some(crate::testutil::oauth_pair("refused"));
    crate::profile::save_profile(&refused.profile).expect("store the pair");
    assert_eq!(
        crate::claude::install_source_path(&ProfileName::from("refused"))
            .expect("the install source")
            .file_name()
            .and_then(|n| n.to_str()),
        Some("session-token.json"),
        "fixture control: the sidecar outranks the pair at a switch"
    );
    assert!(
        crate::fallback::durable_key_rejected_seed([&refused.profile]).contains_key("refused"),
        "the verdict still binds to the installed token"
    );
    let (config, _readings) =
        config_with_chain(vec![refused, start_walk_profile("next")], "refused");
    let (rows, picked) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(picked, Some(1));
    assert_eq!(rows[0].block, Some(StartBlock::AuthBroken));
    let key_rejected: HashSet<ProfileName> = [ProfileName::from("refused")].into();
    assert_eq!(
        blocked_reason(
            &config,
            &config.profiles[0],
            None,
            &key_rejected,
            None,
            None,
            false
        ),
        Some(BlockedReason::TokenRejected)
    );
}

/// Whether `start_walk` picks the member on record as refusing a credit-billed
/// request, two hours ago, for a launch on `model` (none resolved for `None`),
/// and the verdict it gives that member. Its reading reads clear, and the
/// member after it would serve.
fn start_walk_on_a_member_with_a_credit_refusal(
    model: Option<&str>,
) -> (Option<usize>, Option<String>) {
    let _sb = start_walk_sandbox(&["refused", "next"]);
    start_walk_write_usage("refused", &start_walk_usage(240, 10.0, 10.0));
    start_walk_write_usage("next", &start_walk_usage(240, 10.0, 10.0));
    let mut refused = start_walk_profile("refused");
    refused.profile.models.default = model.map(str::to_owned);
    let mut next = start_walk_profile("next");
    next.profile.models.default = model.map(str::to_owned);
    let (config, _readings) = config_with_chain(vec![refused, next], "refused");
    crate::profile_cache::write_credit_refusal(
        &ProfileName::from("refused"),
        &crate::profile_cache::CreditRefusal {
            at_ms: crate::usage::now_ms() - 7_200_000,
            file: std::path::PathBuf::from("/home/u/.claude/projects/p/conv.jsonl"),
            uuid: None,
        },
    );
    let (rows, picked) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    (
        picked,
        rows[0].block.as_ref().map(crate::format::start_block_label),
    )
}

/// `clauth start --auto` reads a member's credit refusal on record as a block
/// for a launch that may need credits, and `--explain` says when it refused.
#[test]
fn start_walk_passes_over_a_member_with_a_credit_refusal_for_a_credit_billed_launch() {
    assert_eq!(
        start_walk_on_a_member_with_a_credit_refusal(Some("fable")),
        (Some(1), Some("credits refused 2h ago".to_string()))
    );
}

/// A launch with no model resolved may need credits, so `--auto` passes over
/// such a member for it too.
#[test]
fn start_walk_passes_over_a_member_with_a_credit_refusal_for_a_launch_with_no_model() {
    assert_eq!(
        start_walk_on_a_member_with_a_credit_refusal(None),
        (Some(1), Some("credits refused 2h ago".to_string()))
    );
}

/// A plan-covered launch still starts on it: the credits it refused are not
/// what that launch spends. The control: a launch naming no model passes over
/// it.
#[test]
fn start_walk_keeps_a_member_with_a_credit_refusal_for_a_plan_covered_launch() {
    assert_eq!(
        start_walk_on_a_member_with_a_credit_refusal(None).0,
        Some(1),
        "control: a launch naming no model passes over it"
    );
    assert_eq!(
        start_walk_on_a_member_with_a_credit_refusal(Some("opus")),
        (Some(0), None)
    );
}

/// A recent probe reading is as fresh as a measured one for any launch, a
/// credit-billed one included: what keeps such a launch off a member is a
/// refusal on record, never the probe. So the age cell names no probe; a stale
/// reading still says so, and one whose windows have all lapsed reads its age
/// alone.
#[test]
fn start_walk_takes_a_recent_probe_reading_as_fresh_for_any_launch() {
    for (model, probed_age, live, expected) in [
        (
            "fable",
            240,
            true,
            "* probed  ok   usage 4m ago\n  polled  ok   usage 4m ago",
        ),
        (
            "opus",
            240,
            true,
            "* probed  ok   usage 4m ago\n  polled  ok   usage 4m ago",
        ),
        (
            "fable",
            10_800,
            true,
            "  probed  ok   usage 3h ago (stale)\n* polled  ok   usage 4m ago",
        ),
        (
            "fable",
            10_800,
            false,
            "  probed  ok   usage 3h ago\n* polled  ok   usage 4m ago",
        ),
    ] {
        let _sb = start_walk_sandbox(&["probed", "polled"]);
        let mut reading = start_walk_usage(probed_age, 10.0, 10.0);
        if !live {
            reading.five_hour = Some(window(10.0, Some(expired_reset())));
            reading.seven_day = Some(window(10.0, Some(expired_reset())));
        }
        start_walk_write_usage("probed", &reading);
        start_walk_write_usage("polled", &start_walk_usage(240, 10.0, 10.0));
        let mut probed = start_walk_profile("probed");
        crate::testutil::make_probed_account(&mut probed.profile);
        probed.profile.models.default = Some(model.to_owned());
        let mut polled = start_walk_profile("polled");
        polled.profile.models.default = Some(model.to_owned());
        let (config, _readings) = config_with_chain(vec![probed, polled], "probed");
        let (rows, picked) = start_walk(
            &config,
            Isolation::Shared,
            &[],
            [None, None, None],
            false,
            None,
        );
        assert_eq!(
            crate::format::render_start_walk(&rows, picked),
            expected,
            "{model}, probe reading {probed_age}s old, live windows {live}"
        );
    }
}

/// The same for a launch the credit rung reads as billed because clauth cannot
/// tell its model: no model named, one it cannot place, an agent naming none,
/// or an unplaceable `--fallback-model` beside a headline it can place. The
/// probed member first in the chain is taken on its recent reading.
#[test]
fn start_walk_takes_a_probe_reading_as_fresh_when_the_model_is_unknown() {
    for args in [
        Vec::<String>::new(),
        vec!["--model".to_owned(), "mystery-model".to_owned()],
        vec!["--agent".to_owned(), "reviewer".to_owned()],
        vec![
            "--model".to_owned(),
            "opus".to_owned(),
            "--fallback-model".to_owned(),
            "glm-4.6".to_owned(),
        ],
    ] {
        let _sb = start_walk_sandbox(&["probed", "polled"]);
        start_walk_write_usage("probed", &start_walk_usage(240, 10.0, 10.0));
        start_walk_write_usage("polled", &start_walk_usage(240, 10.0, 10.0));
        let mut probed = start_walk_profile("probed");
        crate::testutil::make_probed_account(&mut probed.profile);
        let (config, _readings) =
            config_with_chain(vec![probed, start_walk_profile("polled")], "probed");
        let (rows, picked) = start_walk(
            &config,
            Isolation::Shared,
            &args,
            [None, None, None],
            false,
            None,
        );
        assert_eq!(picked, Some(0), "{args:?}");
        assert!(rows[0].fresh, "{args:?}");
    }
}

/// A member's row names the families its own session runs, the advisor's among
/// them: the member's `[models] advisor` row and the `--advisor` flag join the
/// demand beside the headline, and a truthy kill switch in the process-env
/// triple the walk was handed takes the advisor out again.
#[test]
fn start_walk_demand_lists_the_advisors_family() {
    let _sb = start_walk_sandbox(&["adv", "plain"]);
    start_walk_write_usage("adv", &start_walk_usage(240, 10.0, 10.0));
    start_walk_write_usage("plain", &start_walk_usage(240, 10.0, 10.0));
    let mut adv = start_walk_profile("adv");
    adv.profile.models.advisor = Some("fable".to_owned());
    let (config, _readings) = config_with_chain(vec![adv, start_walk_profile("plain")], "adv");
    let walk = |args: &[&str], env: [Option<String>; 3]| {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        start_walk(&config, Isolation::Shared, &args, env, false, None).0
    };

    let rows = walk(&["--model", "sonnet"], [None, None, None]);
    assert_eq!(rows[0].demand, ["sonnet", "fable"], "the member's own row");
    assert_eq!(
        rows[1].demand,
        ["sonnet"],
        "a member with no row names none"
    );

    let rows = walk(
        &["--model", "sonnet", "--advisor", "opus"],
        [None, None, None],
    );
    assert_eq!(
        rows[0].demand,
        ["sonnet", "opus"],
        "the flag outranks the row"
    );
    assert_eq!(
        rows[1].demand,
        ["sonnet", "opus"],
        "and reaches every member"
    );

    let rows = walk(
        &["--model", "sonnet", "--advisor", "opus"],
        [None, None, Some("1".to_owned())],
    );
    assert_eq!(rows[0].demand, ["sonnet"], "the kill switch turns it off");
    assert_eq!(rows[1].demand, ["sonnet"]);
}

/// A probe switched off leaves its last reading in `usage_cache.json`, and
/// nothing reads the account any more: that frozen reading, with no credit
/// figures, is no fresh one a credit-billed launch prefers, and the age cell
/// says clauth cannot read the account.
#[test]
fn start_walk_takes_no_reading_from_a_cache_a_switched_off_probe_left() {
    let _sb = start_walk_sandbox(&["lapsed", "polled"]);
    start_walk_write_usage("lapsed", &start_walk_usage(1800, 10.0, 10.0));
    start_walk_write_usage("polled", &start_walk_usage(240, 10.0, 10.0));
    let mut lapsed = start_walk_profile("lapsed");
    crate::testutil::make_probed_account(&mut lapsed.profile);
    lapsed.profile.usage_probe = false;
    lapsed.profile.models.default = Some("fable".to_owned());
    let mut polled = start_walk_profile("polled");
    polled.profile.models.default = Some("fable".to_owned());
    let (config, _readings) = config_with_chain(vec![lapsed, polled], "lapsed");
    let (rows, picked) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(picked, Some(1));
    assert_eq!(
        crate::format::render_start_walk(&rows, picked)
            .lines()
            .next(),
        Some("  lapsed  ok   can't read usage")
    );
}

#[test]
fn start_walk_skips_a_member_capped_on_a_demanded_family() {
    let _sb = start_walk_sandbox(&["capped"]);
    let mut usage = start_walk_usage(240, 5.0, 10.0);
    usage.weekly_scoped = vec![crate::usage::ScopedWindow {
        label: "7d opus".to_owned(),
        window: window(100.0, Some(live_reset())),
    }];
    start_walk_write_usage("capped", &usage);
    let mut capped = start_walk_profile("capped");
    capped.profile.models.default = Some("opus".to_owned());
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None);
    assert_eq!(
        rows[0].block,
        Some(StartBlock::ScopedSpent {
            label: "7d opus".to_owned(),
            pct: 100.0,
        })
    );
}

#[test]
fn start_walk_keeps_a_member_capped_on_another_family() {
    let _sb = start_walk_sandbox(&["capped"]);
    let mut usage = start_walk_usage(240, 5.0, 10.0);
    usage.weekly_scoped = vec![crate::usage::ScopedWindow {
        label: "7d opus".to_owned(),
        window: window(100.0, Some(live_reset())),
    }];
    start_walk_write_usage("capped", &usage);
    let mut capped = start_walk_profile("capped");
    capped.profile.models.default = Some("sonnet".to_owned());
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0));
    assert_eq!(rows[0].block, None);
}

/// A project `<cwd>/.claude/settings.json` `model` is the headline the spawn
/// runs, so it demands a family the capped member's spent cap refuses. The same
/// file at the real `$HOME` is the user-tier base the runtime overlay drops
/// (the member's opus default is the demand) and the project tier never reads
/// it there (`--setting-sources user`), so the member is picked with the opus
/// default — and a wrongly-read fable would refuse, keeping the skip bound.
#[test]
fn start_walk_reads_a_project_settings_model_and_skips_a_capped_member() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    capped.profile.models.default = Some("opus".to_owned());
    let (config, _readings) = config_with_chain(vec![capped], "capped");

    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick, None,
        "the project model is fable, which the cap refuses"
    );
    assert_eq!(rows[0].block, Some(StartBlock::CreditCap));

    // The same file at the real `$HOME` is not a project source.
    std::fs::create_dir_all(sb.home().join(".claude")).unwrap();
    std::fs::write(
        sb.home().join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(sb.home()),
    );
    assert_eq!(
        pick,
        Some(0),
        "the home settings are not project settings, so the opus default runs and the member is picked"
    );
    assert_eq!(rows[0].block, None);
}

/// An unplaceable named model is an unknown demand, judged credit-billed
/// whatever the gate says: with the gate off, `start --auto` refuses the same
/// member the delegate pre-flight refuses.
#[test]
fn start_refuses_an_unplaceable_model_with_the_gate_off() {
    let _sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let args = vec!["--model".to_owned(), "glm-4.6".to_owned()];
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &args,
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick, None,
        "an unknown demand refuses a capped member whatever the gate says"
    );
    assert_eq!(rows[0].block, Some(StartBlock::CreditCap));
}

/// A `--setting-sources` passthrough naming neither `project` nor `local`
/// makes Claude Code skip the project tiers, so a project `model: fable` is
/// ignored and the member's opus default runs: the member is picked; a wrongly
/// read fable would refuse it.
#[test]
fn start_ignores_a_project_model_under_a_setting_sources_user_flag() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    capped.profile.models.default = Some("opus".to_owned());
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();

    let args = vec!["--setting-sources".to_owned(), "user".to_owned()];
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &args,
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick,
        Some(0),
        "the project tier is skipped, so the opus default runs and the member is picked"
    );
    assert_eq!(rows[0].block, None);
}

/// A `--setting-sources` list names each project tier alone: `project` reads
/// `.claude/settings.json` (opus, headroom) and skips `settings.local.json`
/// (fable), `local` reads the local file alone and skips the project one.
#[test]
fn start_setting_sources_reads_only_the_named_project_tier() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"opus"}"#,
    )
    .unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.local.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();

    let project_args = vec!["--setting-sources".to_owned(), "user,project".to_owned()];
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &project_args,
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick,
        Some(0),
        "`user,project` reads only settings.json, whose opus has headroom"
    );
    assert_eq!(rows[0].block, None);

    let local_args = vec!["--setting-sources".to_owned(), "user,local".to_owned()];
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &local_args,
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick, None,
        "`user,local` reads only settings.local.json, whose fable is refused"
    );
    assert_eq!(rows[0].block, Some(StartBlock::CreditCap));
}

/// The LAST `--setting-sources` flag governs, whatever an earlier one named.
#[test]
fn start_the_last_setting_sources_flag_governs() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    let (config, _readings) = config_with_chain(vec![capped], "capped");
    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"opus"}"#,
    )
    .unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.local.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();

    let args = vec![
        "--setting-sources".to_owned(),
        "user,local".to_owned(),
        "--setting-sources".to_owned(),
        "user,project".to_owned(),
    ];
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &args,
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick,
        Some(0),
        "the last flag names project, so opus governs and the member is picked"
    );
    assert_eq!(rows[0].block, None);
}

/// A test build's only home is the sandbox: a project dir NOT under it is
/// never read (the test process cwd is the real checkout root on a dev box,
/// whose `.claude/settings*.json` must not steer the demand). The same file
/// under the sandbox home IS the project tier.
#[test]
fn start_walk_ignores_a_project_dir_outside_the_sandbox_home() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let mut capped = start_walk_profile("capped");
    capped.profile.check_credit_cap = false;
    capped.profile.models.default = Some("opus".to_owned());
    let (config, _readings) = config_with_chain(vec![capped], "capped");

    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(outside.path().join(".claude")).unwrap();
    std::fs::write(
        outside.path().join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(outside.path()),
    );
    assert_eq!(
        pick,
        Some(0),
        "a project dir outside the sandbox home is never read, so the opus default runs and the member is picked"
    );
    assert_eq!(rows[0].block, None);

    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(pick, None, "the sandbox project model is fable, refused");
    assert_eq!(rows[0].block, Some(StartBlock::CreditCap));
}
#[test]
fn start_walk_reads_a_project_local_settings_model_over_the_project_one() {
    let sb = start_walk_sandbox(&["capped"]);
    start_walk_write_usage("capped", &usage_credit_capped());
    let capped = start_walk_profile("capped");
    let (config, _readings) = config_with_chain(vec![capped], "capped");

    let cwd = sb.home().join("proj");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::write(
        cwd.join(".claude").join("settings.json"),
        r#"{"model":"opus"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick,
        Some(0),
        "the project model is opus, which has headroom"
    );
    assert_eq!(rows[0].block, None);

    std::fs::write(
        cwd.join(".claude").join("settings.local.json"),
        r#"{"model":"fable"}"#,
    )
    .unwrap();
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        Some(&cwd),
    );
    assert_eq!(
        pick, None,
        "the local model is fable, which the cap refuses"
    );
    assert_eq!(rows[0].block, Some(StartBlock::CreditCap));
}

#[test]
fn start_walk_with_no_demand_keeps_the_blanket_check_scoped_gate() {
    let _sb = start_walk_sandbox(&["capped"]);
    let mut usage = start_walk_usage(240, 5.0, 10.0);
    usage.weekly_scoped = vec![crate::usage::ScopedWindow {
        label: "7d fable".to_owned(),
        window: window(100.0, Some(live_reset())),
    }];
    start_walk_write_usage("capped", &usage);

    let mut gated = start_walk_profile("capped");
    gated.profile.check_scoped = true;
    let (gated_config, _readings) = config_with_chain(vec![gated], "capped");
    let (rows, pick) = start_walk(
        &gated_config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None, "no demand keeps the blanket check_scoped gate");
    assert!(matches!(
        rows[0].block,
        Some(StartBlock::ScopedSpent { .. })
    ));

    let mut ungated = start_walk_profile("capped");
    ungated.profile.check_scoped = false;
    let (ungated_config, _readings) = config_with_chain(vec![ungated], "capped");
    let (rows, pick) = start_walk(
        &ungated_config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0));
    assert_eq!(rows[0].block, None);
}

#[test]
fn start_walk_a_known_demand_overrides_check_scoped_off() {
    let _sb = start_walk_sandbox(&["capped"]);
    let mut usage = start_walk_usage(240, 5.0, 10.0);
    usage.weekly_scoped = vec![crate::usage::ScopedWindow {
        label: "7d opus".to_owned(),
        window: window(100.0, Some(live_reset())),
    }];
    start_walk_write_usage("capped", &usage);
    let mut profile = start_walk_profile("capped");
    profile.profile.check_scoped = false;
    profile.profile.models.default = Some("opus".to_owned());
    let (config, _readings) = config_with_chain(vec![profile], "capped");
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None, "a known demand supersedes the blanket gate");
    assert!(matches!(
        rows[0].block,
        Some(StartBlock::ScopedSpent { .. })
    ));
}

#[test]
fn start_walk_skips_what_the_switch_walk_skips() {
    let _sb = start_walk_sandbox(&[
        "disabled",
        "authbroken",
        "canceled",
        "kickrejected",
        "fivehour",
        "weeklyspent",
        "weeklysoft",
    ]);

    let mut disabled = start_walk_profile("disabled");
    disabled.profile.disabled = true;

    let mut canceled_usage = start_walk_usage(240, 5.0, 10.0);
    canceled_usage.plan = Some(PlanInfo {
        tier: PlanTier::Free,
        plan_display_name: None,
        subscription_status: Some("canceled".to_owned()),
        codex_plan: None,
        email: None,
    });
    start_walk_write_usage("canceled", &canceled_usage);

    start_walk_write_usage("fivehour", &start_walk_usage(240, 100.0, 10.0));
    start_walk_write_usage("weeklyspent", &start_walk_usage(240, 5.0, 100.0));
    let mut weeklysoft = start_walk_profile("weeklysoft");
    weeklysoft.profile.weekly_threshold = Some(98.0);
    start_walk_write_usage("weeklysoft", &start_walk_usage(240, 5.0, 99.0));

    start_walk_write_kick("kickrejected");

    let (mut config, _readings) = config_with_chain(
        vec![
            disabled,
            start_walk_profile("authbroken"),
            start_walk_profile("canceled"),
            start_walk_profile("kickrejected"),
            start_walk_profile("fivehour"),
            start_walk_profile("weeklyspent"),
            weeklysoft,
        ],
        "disabled",
    );
    config.state.auth_broken.push("authbroken".into());

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None);
    assert_eq!(rows[0].block, Some(StartBlock::Disabled));
    assert_eq!(rows[1].block, Some(StartBlock::AuthBroken));
    assert_eq!(rows[2].block, Some(StartBlock::Canceled));
    assert_eq!(rows[3].block, Some(StartBlock::KickRejected));
    assert_eq!(rows[4].block, Some(StartBlock::FiveHour { pct: 100.0 }));
    assert_eq!(
        rows[5].block,
        Some(StartBlock::WeeklySpent { monthly: false })
    );
    assert_eq!(
        rows[6].block,
        Some(StartBlock::WeeklySoft {
            pct: 99.0,
            monthly: false
        })
    );
}

/// An organization's refusal blocks a start as the dead state it is, named
/// apart from a canceled plan, and the walk takes neither. The control: the
/// canceled member beside it reads its own block.
#[test]
fn start_walk_blocks_an_organizations_refusal_apart_from_a_canceled_plan() {
    let _sb = start_walk_sandbox(&["refused", "canceled"]);
    for (name, status) in [
        ("refused", crate::usage::ORG_REFUSED_STATUS),
        ("canceled", "canceled"),
    ] {
        let mut usage = start_walk_usage(240, 5.0, 10.0);
        usage.plan = Some(PlanInfo {
            tier: PlanTier::Free,
            plan_display_name: None,
            subscription_status: Some(status.to_owned()),
            codex_plan: None,
            email: None,
        });
        start_walk_write_usage(name, &usage);
    }
    let (config, _readings) = config_with_chain(
        vec![
            start_walk_profile("refused"),
            start_walk_profile("canceled"),
        ],
        "refused",
    );
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None);
    assert_eq!(rows[0].block, Some(StartBlock::OrgRefused));
    assert_eq!(rows[1].block, Some(StartBlock::Canceled));
}

#[test]
fn start_walk_refuses_a_non_oauth_member_only_under_with_fallback() {
    let _sb = start_walk_sandbox(&["thirdparty"]);
    let mut third_party = start_walk_profile("thirdparty");
    third_party.profile.base_url = Some("https://api.example.com".to_owned());
    let (config, _readings) = config_with_chain(vec![third_party], "thirdparty");

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        true,
        None,
    );
    assert_eq!(pick, None, "--with-fallback refuses a non-OAuth member");
    assert_eq!(rows[0].block, Some(StartBlock::NotOauth));

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0));
    assert_eq!(rows[0].block, None);
}

#[test]
fn start_walk_prefers_a_fresh_reading_but_still_launches_on_a_stale_one() {
    let _sb = start_walk_sandbox(&["a", "b", "c", "d"]);
    start_walk_write_usage("a", &start_walk_usage(10_800, 5.0, 10.0));
    start_walk_write_usage("b", &start_walk_usage(240, 5.0, 10.0));
    start_walk_write_usage("c", &start_walk_usage(10_800, 5.0, 10.0));

    let (two, _readings) =
        config_with_chain(vec![start_walk_profile("a"), start_walk_profile("b")], "a");
    let (rows, pick) = start_walk(
        &two,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(1),
        "a stale first member loses to a fresh second"
    );
    assert!(rows[0].stale && !rows[1].stale);

    let (one, _readings) = config_with_chain(vec![start_walk_profile("c")], "c");
    let (rows, pick) = start_walk(
        &one,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0), "the only clear member still launches stale");
    assert!(rows[0].stale);

    // A never-fetched member is not fresh either, and a stale reading still
    // outranks no reading at all in the any-freshness pass.
    let stale_then_unread =
        config_with_chain(vec![start_walk_profile("a"), start_walk_profile("d")], "a");
    let (rows, pick) = start_walk(
        &stale_then_unread.0,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        pick,
        Some(0),
        "a stale reading outranks a member clauth knows nothing about"
    );
    assert!(rows[0].stale && !rows[0].fresh && !rows[1].fresh);

    let (only_unread, _readings) = config_with_chain(vec![start_walk_profile("d")], "d");
    let (rows, pick) = start_walk(
        &only_unread,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, Some(0), "the only member still launches unread");
    assert!(!rows[0].fresh);
}

#[test]
fn start_walk_with_nothing_startable_returns_no_pick_and_every_verdict() {
    let _sb = start_walk_sandbox(&["a", "b", "c"]);
    let mut a = start_walk_profile("a");
    a.profile.disabled = true;
    start_walk_write_usage("b", &start_walk_usage(240, 100.0, 10.0));
    start_walk_write_usage("c", &start_walk_usage(240, 5.0, 100.0));
    let (config, _readings) = config_with_chain(
        vec![a, start_walk_profile("b"), start_walk_profile("c")],
        "a",
    );
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None);
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter().all(|r| r.block.is_some()),
        "every member's verdict is rendered for the refusal"
    );
    assert_eq!(rows[0].block, Some(StartBlock::Disabled));
    assert_eq!(rows[1].block, Some(StartBlock::FiveHour { pct: 100.0 }));
    assert_eq!(
        rows[2].block,
        Some(StartBlock::WeeklySpent { monthly: false })
    );
}

/// The `--auto` arm's real call site: a two-member chain whose walk picks the
/// SECOND member (`a` default fable with its fable week spent, `b` default
/// opus clear), and `start_pick` returns `b`'s name and demand — never the
/// first member's. Pins the `rows[pick]` choice inside the function itself.
#[test]
fn start_pick_returns_the_picked_member_and_its_demand() {
    let _sb = start_walk_sandbox(&["a", "b"]);

    let mut a_usage = start_walk_usage(240, 5.0, 10.0);
    a_usage.weekly_scoped = vec![crate::usage::ScopedWindow {
        label: "7d fable".to_owned(),
        window: window(100.0, Some(live_reset())),
    }];
    start_walk_write_usage("a", &a_usage);
    let mut a = start_walk_profile("a");
    a.profile.models.default = Some("fable".to_owned());

    start_walk_write_usage("b", &start_walk_usage(240, 5.0, 10.0));
    let mut b = start_walk_profile("b");
    b.profile.models.default = Some("opus".to_owned());

    let (config, _readings) = config_with_chain(vec![a, b], "a");
    let (name, rows, pick, demand) = start_pick(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    )
    .expect("`b` is clear and is the walk's pick");

    assert_eq!(name, ProfileName::from("b"));
    assert_eq!(demand, vec!["opus".to_owned()], "b's demand, not a's fable");
    assert_eq!(pick, Some(1));
    assert!(rows[1].block.is_none());
}

/// A `--dir` start picks from its directory's chain alone: `a` is spent there,
/// `b` has room on the shared chain, and the start is refused naming the chain
/// rather than handed `b`.
#[test]
fn start_pick_on_a_directory_chain_never_leaves_its_members() {
    let _sb = start_walk_sandbox(&["a", "b"]);
    start_walk_write_usage("a", &start_walk_usage(240, 100.0, 10.0));
    start_walk_write_usage("b", &start_walk_usage(240, 5.0, 10.0));
    let (mut config, _readings) =
        config_with_chain(vec![start_walk_profile("a"), start_walk_profile("b")], "a");
    for (name, members) in [
        ("solo", &["a"][..]),
        ("reversed", &["b", "a"]),
        ("empty", &[]),
    ] {
        config.state.chains.insert(
            name.to_owned(),
            crate::profile::DirChain {
                directories: Vec::new(),
                members: members.iter().map(|n| ProfileName::from(*n)).collect(),
            },
        );
    }
    let pick = |chain: &str| {
        start_pick(
            &config.on_chain(chain).expect("the chain exists"),
            Isolation::Shared,
            &[],
            [None, None, None],
            false,
            None,
        )
    };

    assert_eq!(
        pick("reversed").expect("`b` is clear").0,
        ProfileName::from("b")
    );
    let refusal = |chain: &str| pick(chain).err().expect("no member can start").to_string();
    let spent = refusal("solo");
    assert!(
        spent.starts_with("chain 'solo' has no member with headroom"),
        "{spent}"
    );
    assert_eq!(
        refusal("empty"),
        "chain 'empty' lists no account; add `members` to it in profiles.toml"
    );
}

/// The refusal header names a family only when every judged member carries the
/// same set of families: order does not matter (`a` names opus-then-sonnet,
/// `b` sonnet-then-opus — the same launch either way), and the first member's
/// order is the one printed.
#[test]
fn shared_demand_shares_the_same_families_in_any_order() {
    let rows = vec![
        StartCandidate {
            name: ProfileName::from("a"),
            block: None,
            age: crate::profile_json::OauthAge::Absent,
            stale: false,
            fresh: false,
            demand: vec!["opus".to_owned(), "sonnet".to_owned()],
            now: 0,
            no_poll: None,
        },
        StartCandidate {
            name: ProfileName::from("b"),
            block: None,
            age: crate::profile_json::OauthAge::Absent,
            stale: false,
            fresh: false,
            demand: vec!["sonnet".to_owned(), "opus".to_owned()],
            now: 0,
            no_poll: None,
        },
    ];
    assert_eq!(
        shared_demand(&rows),
        Some(vec!["opus".to_owned(), "sonnet".to_owned()]),
        "the same families in a different order still share; the first member's order is kept"
    );
}

/// The scoped half of the start walk's accept, spelled from the walk's own
/// predicates so the equivalence pin below can't drift from the real judgment.
fn start_walk_scoped_clear(
    member: &ChainMember,
    usage: Option<&UsageInfo>,
    families: Option<&[String]>,
) -> bool {
    let now = now_epoch_secs();
    match families {
        Some(fams) => usage.is_none_or(|info| {
            worst_scoped_window_for(info, now, member.scoped_line, Some(fams)).is_none()
        }),
        None if member.check_scoped => usage.is_none_or(|info| {
            worst_scoped_window_for(info, now, member.scoped_line, None).is_none()
        }),
        None => true,
    }
}

// The chain is what the daemon switches on, so the day list has to reach it:
// resolving `preferred` at load would leave this member stale until the next
// config write. Every weekday is named so the assertion holds whatever day the
// suite runs on, and the flag is left off so only the list can be answering.
#[test]
fn a_day_list_reaches_the_chain_member_with_the_flag_off() {
    let mut listed = start_walk_profile("p");
    listed.profile.preferred = false;
    listed.profile.preferred_days = vec![
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
        Weekday::Sun,
    ];
    let (config, _readings) = config_with_chain(vec![listed], "p");
    let member = chain_member(
        &config,
        &ProfileName::from("p"),
        config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    assert!(
        member.preferred,
        "every day is named, so today is one of them"
    );
}

// The editor's saved-anyway warning copy, one branch at a time. Chain
// membership is checked before health because that is the order an operator
// fixes them in: a healthy account still off the chain claims nothing.
#[test]
fn a_day_list_blocker_names_the_first_thing_in_the_way() {
    let on_chain = start_walk_profile("work");
    let off_chain = start_walk_profile("spare");
    let mut disabled = start_walk_profile("old");
    disabled.profile.disabled = true;

    let (mut config, _readings) = config_with_chain(vec![on_chain, disabled], "work");
    config.state.profiles.push(ProfileName::from("spare"));
    config.profiles.push(off_chain.profile);

    assert_eq!(
        day_claim_blocker(&config, &ProfileName::from("work"), &HashSet::new()),
        None,
        "a healthy chain member can claim"
    );
    assert_eq!(
        day_claim_blocker(&config, &ProfileName::from("spare"), &HashSet::new()),
        Some("it is not on the fallback chain")
    );
    assert_eq!(
        day_claim_blocker(&config, &ProfileName::from("old"), &HashSet::new()),
        Some("the account is disabled")
    );
    assert_eq!(
        day_claim_blocker(&config, &ProfileName::from("gone"), &HashSet::new()),
        Some("no such account")
    );
}

// The blocker and the claim scan have to agree: every state the blocker names
// is a state `is_home_on` refuses to let claim, or the row would promise a
// home the chain never gives.
#[test]
fn every_named_blocker_is_a_state_the_claim_scan_also_refuses() {
    let mut listed = start_walk_profile("old");
    listed.profile.preferred_days = vec![Weekday::Sat];
    listed.profile.disabled = true;
    let (config, _readings) = config_with_chain(vec![start_walk_profile("work"), listed], "work");

    let old = ProfileName::from("old");
    assert!(day_claim_blocker(&config, &old, &HashSet::new()).is_some());
    assert!(
        !config.is_home_on(&old, Weekday::Sat, &HashSet::new()),
        "the blocker and the claim scan read the same account the same way"
    );
}

// The mirror: a list that names no day at all can never be today, so the
// member reads ordinary even with the flag on. Together the two pin the
// replacement in both directions at the chain boundary, not just on `Profile`.
#[test]
fn an_empty_day_list_leaves_the_flag_in_charge_at_the_chain() {
    let mut flagged = start_walk_profile("p");
    flagged.profile.preferred = true;
    let (config, _readings) = config_with_chain(vec![flagged], "p");
    let member = chain_member(
        &config,
        &ProfileName::from("p"),
        config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    assert!(member.preferred, "no list, so the flag decides");
}

/// A monthly-only member past the SOFT line gets the monthly start-block label:
/// `start_block` sets `monthly` from the long window, so `start_block_label`
/// reads `30d 99%`, never "weekly 99%".
#[test]
fn start_block_names_a_monthly_only_members_soft_block() {
    let (config, _readings) = config_with_chain(vec![start_walk_profile("p")], "p");
    let member = chain_member(
        &config,
        &ProfileName::from("p"),
        config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    let profile = config
        .find(&ProfileName::from("p"))
        .expect("fixture profile");
    let usage = monthly_usage(99.0);
    let block = start_block(
        &config,
        &member,
        profile,
        Some(&usage),
        false,
        false,
        None,
        false,
        &[],
    );
    assert_eq!(
        block,
        Some(StartBlock::WeeklySoft {
            pct: 99.0,
            monthly: true
        })
    );
    assert_eq!(
        crate::format::start_block_label(&block.expect("a block")),
        "30d 99%"
    );
}

#[test]
fn start_block_is_none_exactly_when_the_hand_computed_demand_is_clear() {
    let (on_config, _readings) = config_with_chain(vec![start_walk_profile("p")], "p");
    let on_member = chain_member(
        &on_config,
        &ProfileName::from("p"),
        on_config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    let on_profile = on_config
        .find(&ProfileName::from("p"))
        .expect("fixture profile");

    let mut off_profile = start_walk_profile("p");
    off_profile.profile.check_scoped = false;
    let (off_config, _readings) = config_with_chain(vec![off_profile], "p");
    let off_member = chain_member(
        &off_config,
        &ProfileName::from("p"),
        off_config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    let off_profile = off_config
        .find(&ProfileName::from("p"))
        .expect("fixture profile");

    let credit_billed = crate::claude_json::credit_billed_families_from(None);
    let check = |config: &AppConfig,
                 member: &ChainMember,
                 profile: &Profile,
                 usage: Option<UsageInfo>,
                 families: Option<&[String]>,
                 credit_blocked: bool| {
        // The credit rung's expectation is hand-written per row: a KNOWN demand
        // is blocked iff its families cross a credit-billed family, an UNKNOWN
        // demand on a capped member is blocked whatever the gate says. Never
        // recomputed from `start_block`'s own predicate.
        let expected =
            !is_exhausted_from_info(member, usage.as_ref(), member.weekly_line, now_epoch_secs())
                && start_walk_scoped_clear(member, usage.as_ref(), families)
                && !credit_blocked;
        assert_eq!(
            start_block(
                config,
                member,
                profile,
                usage.as_ref(),
                false,
                false,
                families,
                false,
                &credit_billed,
            )
            .is_none(),
            expected,
            "usage={usage:?} check_scoped={} check_credit_cap={} families={families:?}",
            member.check_scoped,
            member.check_credit_cap
        );
    };

    let live = Some(live_reset());
    let lapsed = Some(expired_reset());

    check(&on_config, &on_member, on_profile, None, None, false);

    // 5h at the threshold exactly, one below, 100 — each live and lapsed.
    for resets_at in [live.clone(), lapsed.clone()] {
        for five in [DEFAULT_THRESHOLD, DEFAULT_THRESHOLD - 1.0, 100.0] {
            check(
                &on_config,
                &on_member,
                on_profile,
                Some(UsageInfo {
                    five_hour: Some(window(five, resets_at.clone())),
                    seven_day: Some(window(0.0, live.clone())),
                    ..Default::default()
                }),
                None,
                false,
            );
        }
    }

    // 7d at the soft line exactly, one below, 100 — each live and lapsed.
    for resets_at in [live.clone(), lapsed.clone()] {
        for seven in [on_member.weekly_line, on_member.weekly_line - 1.0, 100.0] {
            check(
                &on_config,
                &on_member,
                on_profile,
                Some(UsageInfo {
                    five_hour: Some(window(0.0, live.clone())),
                    seven_day: Some(window(seven, resets_at.clone())),
                    ..Default::default()
                }),
                None,
                false,
            );
        }
    }

    // A scoped window at the scoped line exactly, over each family/check arm.
    let demanded = ["fable".to_owned()];
    let other = ["opus".to_owned()];
    for (config, member, profile, families, credit_blocked) in [
        (&on_config, &on_member, on_profile, None, false),
        (&off_config, &off_member, off_profile, None, false),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(demanded.as_slice()),
            false,
        ),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(other.as_slice()),
            false,
        ),
    ] {
        check(
            config,
            member,
            profile,
            Some(UsageInfo {
                five_hour: Some(window(0.0, live.clone())),
                seven_day: Some(window(0.0, live.clone())),
                weekly_scoped: vec![crate::usage::ScopedWindow {
                    label: "7d fable".to_owned(),
                    window: window(member.scoped_line, live.clone()),
                }],
                ..Default::default()
            }),
            families,
            credit_blocked,
        );
    }

    // A spent usage-credit cap, × credit gate on/off × families None /
    // ["fable"] / ["opus"] / mixed. Every row's expectation is hand-written:
    // an unknown demand (None) on a capped member is blocked whatever the gate
    // says, and a known family is blocked iff it crosses a credit-billed
    // family. The mixed rows are where `.any` and `.all` disagree, so a
    // literal bool pins the expectation rather than the code's own expression.
    let mut cap_off = start_walk_profile("p");
    cap_off.profile.check_credit_cap = false;
    let (cap_off_config, _readings) = config_with_chain(vec![cap_off], "p");
    let cap_off_member = chain_member(
        &cap_off_config,
        &ProfileName::from("p"),
        cap_off_config.state.weekly_switch_threshold_pct(),
        &HashSet::new(),
    );
    let cap_off_profile = cap_off_config
        .find(&ProfileName::from("p"))
        .expect("fixture profile");

    let capped = UsageInfo {
        spend: Some(SpendInfo {
            enabled: true,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    let fable = ["fable".to_owned()];
    let opus = ["opus".to_owned()];
    let fable_opus = ["opus".to_owned(), "fable".to_owned()];
    let opus_sonnet = ["opus".to_owned(), "sonnet".to_owned()];
    for (config, member, profile, families, credit_blocked) in [
        (&on_config, &on_member, on_profile, None, true),
        (
            &cap_off_config,
            &cap_off_member,
            cap_off_profile,
            None,
            true,
        ),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(fable.as_slice()),
            true,
        ),
        (
            &cap_off_config,
            &cap_off_member,
            cap_off_profile,
            Some(fable.as_slice()),
            true,
        ),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(opus.as_slice()),
            false,
        ),
        (
            &cap_off_config,
            &cap_off_member,
            cap_off_profile,
            Some(opus.as_slice()),
            false,
        ),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(fable_opus.as_slice()),
            true,
        ),
        (
            &cap_off_config,
            &cap_off_member,
            cap_off_profile,
            Some(fable_opus.as_slice()),
            true,
        ),
        (
            &on_config,
            &on_member,
            on_profile,
            Some(opus_sonnet.as_slice()),
            false,
        ),
        (
            &cap_off_config,
            &cap_off_member,
            cap_off_profile,
            Some(opus_sonnet.as_slice()),
            false,
        ),
    ] {
        check(
            config,
            member,
            profile,
            Some(capped.clone()),
            families,
            credit_blocked,
        );
    }

    // A billing-off account carrying a stale full limit is NOT capped: the rung
    // keys on `credit_capped()`, never a stale percent. A fable demand still
    // runs there.
    let stale_full_limit = UsageInfo {
        spend: Some(SpendInfo {
            enabled: false,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    check(
        &on_config,
        &on_member,
        on_profile,
        Some(stale_full_limit),
        Some(fable.as_slice()),
        false,
    );
}

/// Ruling 2: a third-party member whose api KEY the provider rejected reads
/// `StartBlock::AuthBroken` off the durable per-credential verdict — the same
/// rung an OAuth auth-broken member lands on, so `clauth start --auto` refuses
/// it. A lapsed Alibaba console session is NOT this (its api key still serves).
#[test]
fn start_block_treats_a_key_rejected_third_party_member_as_auth_broken() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["zai"]);
    let mut api = Profile::new("zai".to_string(), None, None);
    api.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    api.api_key = Some("k".to_string());
    api.provider = crate::providers::Provider::from_base_url(api.base_url.as_deref().unwrap());
    let member = ChainMember {
        name: "zai".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![api],
    };
    let profile = config.find(&ProfileName::from("zai")).unwrap();
    // The durable per-credential verdict, as the third-party leg writes it.
    let fp = crate::usage::profile_credential_fingerprint(profile).unwrap();
    crate::profile_cache::write_auth_expired(&ProfileName::from("zai"), fp);
    assert_eq!(
        start_block(
            &config,
            &member,
            profile,
            None,
            false,
            false,
            None,
            false,
            &[]
        ),
        Some(StartBlock::AuthBroken),
        "a key-rejected third-party member must read as auth-broken"
    );
}

/// Ruling 2, round 4: `walk_excluded` rejects a key-rejected third-party member
/// (dead api KEY) but keeps a console-lapsed Alibaba member pickable — the same
/// discriminator `start_block` uses, one predicate for both.
#[test]
fn walk_excluded_rejects_a_key_rejected_member_not_a_console_lapse() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["zai", "ali"]);

    let mut zai = profile_with_util("zai", None, Some(10.0));
    zai.profile.api_key = Some("k".to_string());
    zai.profile.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    zai.profile.provider =
        crate::providers::Provider::from_base_url(zai.profile.base_url.as_deref().unwrap());
    let zai_fp = crate::usage::profile_credential_fingerprint(&zai.profile).unwrap();
    crate::profile_cache::write_auth_expired(&zai.profile.name, zai_fp);

    let mut ali = profile_with_util("ali", None, Some(10.0));
    ali.profile.provider = Some(crate::providers::Provider::Alibaba);
    ali.profile.console = Some(crate::profile::ConsoleCredential {
        token: "t".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    let ali_fp = crate::usage::profile_credential_fingerprint(&ali.profile).unwrap();
    crate::profile_cache::write_auth_expired(&ali.profile.name, ali_fp);

    let (config, _readings) = config_with_chain(vec![zai, ali], "zai");
    // `walk_excluded` takes the pre-read set; the no-live-set form is the
    // durable verdict, which excludes the key-rejected member and keeps the
    // Alibaba one (its console lapse is usage-only).
    let key_rejected = crate::fallback::durable_key_rejected(&config);
    assert!(
        walk_excluded(&config, &ProfileName::from("zai"), &key_rejected),
        "a key-rejected member is excluded from the walk"
    );
    assert!(
        !walk_excluded(&config, &ProfileName::from("ali"), &key_rejected),
        "a console-lapsed Alibaba member stays pickable (its key still serves)"
    );
}

/// The startup one-shot and the Fallback-tab projection share the walk: an
/// exhausted active with a key-rejected headroom sibling must not switch onto
/// (or project) that sibling — the walk finds no target and holds the chain.
#[test]
fn the_walk_never_picks_a_key_rejected_member() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["b"]);
    let a = profile_with_util("a", None, Some(100.0));
    let mut b = profile_with_util("b", None, Some(10.0));
    b.profile.api_key = Some("k".to_string());
    b.profile.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    b.profile.provider =
        crate::providers::Provider::from_base_url(b.profile.base_url.as_deref().unwrap());
    let fp = crate::usage::profile_credential_fingerprint(&b.profile).unwrap();
    crate::profile_cache::write_auth_expired(&b.profile.name, fp);
    let (config, readings) = config_with_chain(vec![a, b], "a");
    let key_rejected = crate::fallback::durable_key_rejected(&config);
    assert_eq!(
        walk_config(&config, &key_rejected, &readings),
        None,
        "a key-rejected member must never be picked (or projected) as the switch target"
    );
}

/// The dead-key record is keyed on the api key alone: re-capturing an Alibaba
/// console session leaves a dead key rejected, and re-capturing the key
/// retires it.
#[test]
fn a_console_relogin_keeps_a_dead_key_rejected_and_a_key_recapture_retires_it() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["ali"]);
    let console = |token: &str| crate::profile::ConsoleCredential {
        token: token.to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };
    let mut p = Profile::new(
        "ali".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-dead".to_string()),
    );
    p.console = Some(console("console-old"));
    crate::profile::save_profile(&p).expect("save profile");
    let p = crate::profile::load_profile(&p.name).expect("load profile");
    assert_eq!(p.provider, Some(crate::providers::Provider::Alibaba));
    let key = crate::usage::profile_key_fingerprint(&p).expect("a keyed profile");
    crate::profile_cache::write_dead_key(&p.name, key);
    assert!(
        third_party_key_rejected(&p, &p.name),
        "fixture control: the dead key reads rejected"
    );

    let mut relogged = p.clone();
    relogged.console = Some(console("console-new"));
    crate::profile::save_profile(&relogged).expect("save the console re-login");
    let relogged = crate::profile::load_profile(&relogged.name).expect("load profile");
    assert!(
        third_party_key_rejected(&relogged, &relogged.name),
        "a console re-login leaves the same dead key rejected"
    );

    let mut rekeyed = relogged.clone();
    rekeyed.api_key = Some("sk-new".to_string());
    crate::profile::save_profile(&rekeyed).expect("save the key re-capture");
    let rekeyed = crate::profile::load_profile(&rekeyed.name).expect("load profile");
    assert!(
        !third_party_key_rejected(&rekeyed, &rekeyed.name),
        "a re-captured key retires the dead-key record"
    );
}

/// A usage-credential record written before the dead-key record existed is the
/// provider's refusal of the key on a console-less non-Alibaba profile (its
/// usage fetch sends the key), so it seeds the dead-key record, which then
/// outlives an endpoint edit that leaves the key alone. On Alibaba the same
/// record names the console, never the key, so it seeds nothing.
#[test]
fn a_usage_verdict_from_before_the_dead_key_record_seeds_it_on_a_key_provider_only() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["gen", "ali"]);
    let generic = Profile::new(
        "gen".to_string(),
        Some("https://llm.example.com".to_string()),
        Some("sk-gen".to_string()),
    );
    crate::profile::save_profile(&generic).expect("save generic");
    let fp = crate::usage::profile_credential_fingerprint(&generic).expect("credentialed");
    crate::profile_cache::write_auth_expired(&generic.name, fp);
    let record = crate::profile_cache::profile_cache_path(
        &generic.name,
        crate::profile_cache::DEAD_KEY_FILE,
    )
    .expect("record path");
    assert!(!record.exists(), "fixture control: no dead-key record yet");
    assert!(
        third_party_key_rejected(&generic, &generic.name),
        "the earlier record reads as a dead key"
    );
    assert!(
        record.exists(),
        "the earlier record seeds the dead-key record"
    );
    let mut moved = generic.clone();
    moved.base_url = Some("https://llm2.example.com".to_string());
    assert!(
        third_party_key_rejected(&moved, &moved.name),
        "the seeded record is keyed on the key alone, so an endpoint edit keeps it"
    );

    let mut ali = Profile::new(
        "ali".to_string(),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string()),
        Some("sk-ali".to_string()),
    );
    ali.console = Some(crate::profile::ConsoleCredential {
        token: "t".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    crate::profile::save_profile(&ali).expect("save alibaba");
    let ali_fp = crate::usage::profile_credential_fingerprint(&ali).expect("credentialed");
    crate::profile_cache::write_auth_expired(&ali.name, ali_fp);
    assert!(
        !third_party_key_rejected(&ali, &ali.name),
        "an Alibaba usage record names the console, never the key"
    );
}

/// F-B negative: a console-lapsed Alibaba member (usage-only credential) is NOT
/// excluded by `start_block` — its api key still serves, so `clauth start
/// --auto` keeps it pickable.
#[test]
fn start_block_leaves_a_console_lapsed_alibaba_member_pickable() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["ali"]);
    let mut ali = profile_with_util("ali", None, None);
    ali.profile.provider = Some(crate::providers::Provider::Alibaba);
    ali.profile.console = Some(crate::profile::ConsoleCredential {
        token: "t".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    let fp = crate::usage::profile_credential_fingerprint(&ali.profile).unwrap();
    crate::profile_cache::write_auth_expired(&ali.profile.name, fp);
    let member = ChainMember {
        name: "ali".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![ali.profile],
    };
    let profile = config.find(&ProfileName::from("ali")).unwrap();
    assert_eq!(
        start_block(
            &config,
            &member,
            profile,
            None,
            false,
            false,
            None,
            false,
            &[]
        ),
        None,
        "a console-lapsed Alibaba member stays pickable by the start walk"
    );
}

/// M1: the reason form of `walk_excluded` names a key-rejected member with the
/// same words the day-list editor and `+ add` picker use — not the OAuth
/// auth-broken reason (a re-login does not fix a rejected key).
#[test]
fn walk_blocker_reports_a_key_rejected_member() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["zai"]);
    let mut zai = profile_with_util("zai", None, Some(10.0));
    zai.profile.api_key = Some("k".to_string());
    zai.profile.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    zai.profile.provider =
        crate::providers::Provider::from_base_url(zai.profile.base_url.as_deref().unwrap());
    let (config, _readings) = config_with_chain(vec![zai], "zai");
    let key_rejected = HashSet::from([ProfileName::from("zai")]);
    assert_eq!(
        walk_blocker(&config, &ProfileName::from("zai"), &key_rejected),
        Some("its api key was rejected"),
        "a key-rejected member's day-list reason must name the key, not the login"
    );
}

/// M1: the Fallback chip's health ladder carries a `KeyRejected` rung beside
/// `AuthBroken`, so a key-rejected member renders the `key rejected` pill
/// (danger, same shape) and its own fix line instead of the OAuth re-login one.
#[test]
fn health_blocked_reason_reports_a_key_rejected_member() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["zai"]);
    let mut zai = profile_with_util("zai", None, Some(10.0));
    zai.profile.api_key = Some("k".to_string());
    zai.profile.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    zai.profile.provider =
        crate::providers::Provider::from_base_url(zai.profile.base_url.as_deref().unwrap());
    let (config, readings) = config_with_chain(vec![zai], "zai");
    let profile = config.find(&ProfileName::from("zai")).unwrap();
    let key_rejected = HashSet::from([ProfileName::from("zai")]);
    assert_eq!(
        health_blocked_reason(
            &config,
            profile,
            None,
            &key_rejected,
            readings.usage.get(profile.name.as_str()),
            None,
            false
        ),
        Some(BlockedReason::KeyRejected),
        "a key-rejected member's chip must carry the KeyRejected rung"
    );
}

/// A pairless account whose setup token the probe refused sits in the same
/// dead-login set as a rejected key, and its chip and day-list reason name the
/// token, whose fix is a re-mint.
#[test]
fn a_refused_setup_token_is_its_own_dead_login_rung() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["minted"]);
    let mut minted = with_long_lived_sidecar(profile_with_util("minted", None, Some(10.0)));
    minted.profile.usage_probe = true;
    let (config, readings) = config_with_chain(vec![minted], "minted");
    let profile = config.find(&ProfileName::from("minted")).unwrap();
    let key_rejected = HashSet::from([ProfileName::from("minted")]);
    assert_eq!(
        health_blocked_reason(
            &config,
            profile,
            None,
            &key_rejected,
            readings.usage.get(profile.name.as_str()),
            None,
            true
        ),
        Some(BlockedReason::TokenRejected)
    );
    assert_eq!(
        walk_blocker(&config, &ProfileName::from("minted"), &key_rejected),
        Some("its setup token was rejected")
    );
}

/// F-C: a key-rejected member with a `preferred_days` entry is home on NO day —
/// the same `serves_the_chain`/`walk_blocker` gate that keeps an OAuth
/// auth-broken member's list inert, so the recomputed-home pass and the editor
/// warning agree with the walk.
#[test]
fn a_key_rejected_members_day_list_claims_nothing() {
    use chrono::Weekday;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["zai"]);
    let mut zai = profile_with_util("zai", None, Some(10.0));
    zai.profile.api_key = Some("k".to_string());
    zai.profile.base_url = Some("https://api.z.ai/api/anthropic".to_string());
    zai.profile.provider =
        crate::providers::Provider::from_base_url(zai.profile.base_url.as_deref().unwrap());
    zai.profile.preferred = true;
    zai.profile.preferred_days = vec![Weekday::Sat];
    let (config, _readings) = config_with_chain(vec![zai], "zai");
    let key_rejected = HashSet::from([ProfileName::from("zai")]);
    assert!(
        !config.is_home_on(&ProfileName::from("zai"), Weekday::Sat, &key_rejected),
        "a key-rejected member is home on no day, list or flag"
    );
    assert!(
        crate::fallback::day_claim_blocker(&config, &ProfileName::from("zai"), &key_rejected)
            .is_some(),
        "the day-list editor names the key rejection instead of saving a dead list"
    );
}

/// m5 (P-prov): an Alibaba member with NO captured console and a durable
/// `AuthExpired` verdict written is NOT key-rejected — its api key still serves
/// (the verdict is the console lapse). The provider conjunct, not the
/// console-absence conjunct, is what keeps it pickable.
#[test]
fn an_alibaba_member_without_a_console_is_not_key_rejected() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["ali"]);
    let mut ali = profile_with_util("ali", None, None);
    ali.profile.provider = Some(crate::providers::Provider::Alibaba);
    ali.profile.console = None;
    // Alibaba's fetch writes the durable `AuthExpired` verdict for a missing
    // console session (usage-only).
    let fp = crate::usage::profile_credential_fingerprint(&ali.profile).unwrap();
    crate::profile_cache::write_auth_expired(&ali.profile.name, fp);
    let (config, _readings) = config_with_chain(vec![ali], "ali");

    assert!(
        crate::fallback::durable_key_rejected(&config).is_empty(),
        "an Alibaba member's console lapse must not enter the key-rejected set"
    );
    assert!(
        !walk_excluded(
            &config,
            &ProfileName::from("ali"),
            &crate::fallback::durable_key_rejected(&config)
        ),
        "a console-lapsed Alibaba member stays pickable by the walk"
    );
    let member = ChainMember {
        name: "ali".into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let profile = config.find(&ProfileName::from("ali")).unwrap();
    assert_eq!(
        start_block(
            &config,
            &member,
            profile,
            None,
            false,
            false,
            None,
            false,
            &[]
        ),
        None,
        "a console-lapsed Alibaba member is not refused by the start walk"
    );
}

/// A hybrid (an OAuth pair behind a `base_url` + key) for the picker tests: its
/// figures live in the third-party store per `usage_cache_is_third_party`.
fn hybrid_profile(name: &str, threshold: Option<f64>) -> Fixture {
    let mut f = profile_with_util(name, threshold, None);
    f.profile.base_url = Some("https://example.com".to_string());
    f.profile.api_key = Some("key".to_string());
    f.profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    f
}

/// A third-party store entry whose provider publishes one live 5h bar at `pct`.
fn tp_stats(pct: f64) -> crate::providers::ThirdPartyStats {
    use crate::providers::UsageBar;
    crate::providers::ThirdPartyStats {
        is_available: true,
        rows: Vec::new(),
        bars: vec![UsageBar {
            label: "5h".to_string(),
            pct,
            resets_at: Some(live_reset()),
            used: None,
            total: None,
            inference_quota: false,
        }],
        plan: None,
        endpoint: None,
        best_effort: false,
    }
}

/// The in-memory picker (`usage_snapshot_for_chain`) is the walk's twin of
/// `profile_json::windows_of`: a hybrid member's windows come from the provider
/// reading in the third-party store, never from the OAuth reading the merged
/// store holds — the fix for "whichever leg wrote last wins".
#[test]
fn the_picker_reads_a_hybrids_provider_windows_over_its_oauth_reading() {
    use crate::usage::ThirdPartyUsageStore;

    let store = store_with_utils(&[("hybrid", 100.0), ("b", 10.0)]);
    let tp_store: ThirdPartyUsageStore = Arc::new(RankedMutex::new(HashMap::from([(
        "hybrid".to_string(),
        tp_stats(10.0),
    )])));
    let members = vec![
        headroom_member("hybrid", false),
        headroom_member("b", false),
    ];
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("hybrid")]);

    let usage = usage_snapshot_for_chain(
        &store,
        &tp_store,
        &third_party_names,
        &third_party_names,
        &members,
    );
    assert_eq!(
        usage
            .get("hybrid")
            .and_then(|u| u.five_hour.as_ref())
            .map(|w| w.utilization),
        Some(10.0),
        "a hybrid's provider windows win over its OAuth reading in the merged store"
    );
    assert_eq!(
        usage
            .get("b")
            .and_then(|u| u.five_hour.as_ref())
            .map(|w| w.utilization),
        Some(10.0),
        "an OAuth sibling still reads the merged store"
    );
}

/// A pure third-party member's provider windows reach the walk through the
/// picker.
#[test]
fn the_picker_reads_a_pure_third_party_members_provider_windows() {
    use crate::usage::ThirdPartyUsageStore;

    let store = store_with_infos(Vec::new());
    let tp_store: ThirdPartyUsageStore = Arc::new(RankedMutex::new(HashMap::from([(
        "tp".to_string(),
        tp_stats(20.0),
    )])));
    let members = vec![headroom_member("tp", false)];
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("tp")]);

    let usage = usage_snapshot_for_chain(
        &store,
        &tp_store,
        &third_party_names,
        &third_party_names,
        &members,
    );
    assert_eq!(
        usage
            .get("tp")
            .and_then(|u| u.five_hour.as_ref())
            .map(|w| w.utilization),
        Some(20.0),
        "a pure third-party member's windows come from the provider store"
    );
}

/// A provider whose derivation declines (`best_effort` → `to_usage_info` → `None`) must not
/// keep answering the walk with a frozen figure.
#[test]
fn the_picker_removes_a_member_whose_provider_stopped_publishing() {
    use crate::usage::ThirdPartyUsageStore;

    let store = store_with_utils(&[("tp", 50.0)]);
    let mut stats = tp_stats(50.0);
    stats.best_effort = true;
    let tp_store: ThirdPartyUsageStore =
        Arc::new(RankedMutex::new(HashMap::from([("tp".to_string(), stats)])));
    let members = vec![headroom_member("tp", false)];
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("tp")]);

    let usage = usage_snapshot_for_chain(
        &store,
        &tp_store,
        &third_party_names,
        &third_party_names,
        &members,
    );
    assert!(
        !usage.contains_key("tp"),
        "a provider that stopped publishing windows has no walk entry"
    );
}

/// The walk/fallback decision drives the picker: a hybrid active whose OAuth
/// reading is exhausted but whose provider windows have headroom stays put:
/// the walk judges the provider side, never the OAuth reading.
#[test]
fn a_hybrid_active_walks_on_its_provider_windows() {
    use crate::usage::ThirdPartyUsageStore;

    let (config, _readings) = config_with_chain(
        vec![
            hybrid_profile("a", Some(95.0)),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("b", 10.0)]);
    let tp_store: ThirdPartyUsageStore = Arc::new(RankedMutex::new(HashMap::from([(
        "a".to_string(),
        tp_stats(10.0),
    )])));
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("a")]);

    let usage = usage_snapshot_for_chain(
        &store,
        &tp_store,
        &third_party_names,
        &third_party_names,
        &snap.chain,
    );
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &third_party_names,
            ActiveBurnRate::FromDisk,
            false,
            false,
        ),
        None,
        "a hybrid active with provider headroom must not switch on its stale OAuth reading"
    );
}

/// A third-party store entry whose provider publishes one live `30d` bar at
/// `pct`: the shape Alibaba's Qwen Cloud Token Plan reads as (a monthly quota,
/// no 5h or 7d window), the bar marked as the account's inference quota the way
/// the Alibaba arm writes it to the cache.
fn tp_monthly_stats(pct: f64) -> crate::providers::ThirdPartyStats {
    let mut v = serde_json::to_value(tp_stats(pct)).unwrap();
    v["bars"][0]["label"] = "30d".into();
    v["bars"][0]["inference_quota"] = true.into();
    serde_json::from_value(v).unwrap()
}

/// A monthly-only member's monthly quota meets the weekly line (98 by default)
/// when it has no 7d window: past the line the active walks off, under it it
/// stays. The OAuth arm is the control: the same 99% on a 7d window walks off
/// today, so the third-party arm differs only in the window's label.
#[test]
fn a_monthly_only_active_walks_off_past_the_weekly_line() {
    use crate::usage::ThirdPartyUsageStore;

    // Control: an OAuth active whose 7d window sits past the weekly line.
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let weekly_spent = UsageInfo {
        five_hour: Some(window(10.0, Some(live_reset()))),
        seven_day: Some(window(99.0, Some(live_reset()))),
        ..UsageInfo::default()
    };
    let usage: HashMap<String, UsageInfo> = HashMap::from([
        ("a".to_string(), weekly_spent),
        (
            "b".to_string(),
            usage_info(Some(window(10.0, Some(live_reset())))),
        ),
    ]);
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &HashSet::new(),
            ActiveBurnRate::FromDisk,
            false,
            false,
        ),
        Some(SwitchAction::To("b".to_string())),
        "control: a 7d window past the weekly line walks the active off"
    );

    for (pct, expected, why) in [
        (
            99.0,
            Some(SwitchAction::To("b".to_string())),
            "a monthly quota past the weekly line walks the active off",
        ),
        (
            50.0,
            None,
            "a monthly quota under the weekly line keeps the active",
        ),
    ] {
        let mut a = profile_with_util("a", Some(95.0), None);
        a.profile.base_url =
            Some("https://token-plan.maas.qwencloudapi.com/apps/anthropic".to_string());
        a.profile.api_key = Some("key".to_string());
        let (config, _readings) =
            config_with_chain(vec![a, profile_with_util("b", Some(95.0), Some(10.0))], "a");
        let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
        let store = store_with_utils(&[("b", 10.0)]);
        let tp_store: ThirdPartyUsageStore = Arc::new(RankedMutex::new(HashMap::from([(
            "a".to_string(),
            tp_monthly_stats(pct),
        )])));
        let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("a")]);

        let usage = usage_snapshot_for_chain(
            &store,
            &tp_store,
            &third_party_names,
            &third_party_names,
            &snap.chain,
        );
        assert_eq!(
            next_auto_switch_target_with_usage(
                &snap,
                &usage,
                &third_party_names,
                ActiveBurnRate::FromDisk,
                false,
                false,
            ),
            expected,
            "{why} (monthly at {pct}%)"
        );
    }
}

/// A hybrid active under burn-aware switching never pairs
/// its OAuth burn history with its provider window — the static threshold
/// decides. Gamma (third-party) at 92% with a 600 %/h OAuth
/// climb must NOT be walked off, where the burn branch would project past 100.
#[test]
fn burn_aware_never_projects_a_hybrids_provider_window_from_its_oauth_burn() {
    let _home = crate::testutil::HomeSandbox::new();
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let snap = ChainSnapshot {
        active: "gamma".into(),
        chain: vec![member("alpha"), member("beta"), member("gamma")],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: true,
        walk_order: WalkOrder::Chain,
        interval_ms: 60_000,
        burn_floor_pct: 90.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec!["gamma".into(), "alpha".into(), "beta".into()],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    // The OAuth leg's burn history: 32 → 92 over 6 minutes = 600 %/h.
    let now = crate::usage::now_ms();
    write_history(
        "gamma",
        &[
            (
                now - 360_000,
                usage_info(Some(window(32.0, Some(live_reset())))),
            ),
            (
                now - 240_000,
                usage_info(Some(window(52.0, Some(live_reset())))),
            ),
            (
                now - 120_000,
                usage_info(Some(window(72.0, Some(live_reset())))),
            ),
        ],
    );
    let clear = usage_both(
        Some(window(10.0, Some(live_reset()))),
        Some(window(10.0, Some(reset_in(3 * 86_400)))),
    );
    let usage = HashMap::from([
        ("alpha".to_string(), clear.clone()),
        ("beta".to_string(), clear),
        (
            "gamma".to_string(),
            usage_info(Some(window(92.0, Some(live_reset())))),
        ),
    ]);
    let third_party_names: HashSet<ProfileName> = HashSet::from([ProfileName::from("gamma")]);
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &third_party_names,
            ActiveBurnRate::FromDisk,
            false,
            false,
        ),
        None,
        "a hybrid's provider window never pairs its OAuth burn history"
    );
}

// ── the `credit gate` (`Profile::check_credit_cap`, #93) ─────────────────────
//
// A member whose usage-credit cap is spent refuses credit-billed models only,
// so the global walk (which knows no model) keeps it out of the TARGET passes
// while its gate is on; it never moves an account off the chain by itself.

/// Every window clear, the usage-credit cap spent (billing on, used == limit).
fn usage_credit_capped() -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(0.0, Some(live_reset()))),
        seven_day: Some(window(10.0, Some(week_reset()))),
        spend: Some(SpendInfo {
            enabled: true,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: None,
        }),
        ..UsageInfo::default()
    }
}

#[test]
fn auto_switch_skips_a_credit_capped_member_while_its_gate_is_on() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_credit_capped()),
        ("c", usage_with_scoped(10.0, 18.0, vec![])),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "the capped member is passed over for the next clear one"
    );

    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_credit_capped()),
        ("c", usage_info(Some(window(100.0, Some(live_reset()))))),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a capped member is never the target while its gate is on"
    );
}

/// An account serving inference from its own endpoint + token never spends
/// its OAuth usage credits, so its spent cap keeps it out of no pass, gate on.
#[test]
fn auto_switch_takes_a_credit_capped_member_on_its_own_endpoint() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let b = &mut config.profiles[1];
    assert!(b.check_credit_cap, "fixture control: the gate is on");
    b.env.insert(
        "ANTHROPIC_BASE_URL".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    );
    b.env
        .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
    assert!(
        crate::claude::has_own_inference_endpoint(b),
        "fixture control: b serves from its own endpoint"
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_credit_capped()),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

/// A credit-demand leave reads a target's cap off the RAW verdict (its gate
/// ignored), but an own-endpoint member never spends OAuth credits: it is clear
/// even while its cached cap reads spent, so the leave lands on it.
#[test]
fn a_credit_demand_leave_lands_on_an_own_endpoint_capped_member() {
    let member = |name: &str, own_inference: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference,
        plan_ends: None,
    };
    let snap = ChainSnapshot {
        active: "a".into(),
        chain: vec![member("a", false), member("b", true)],
        switch_off_when_spent: false,
        broken: vec![],
        burn_aware: false,
        walk_order: WalkOrder::Chain,
        interval_ms: 60_000,
        burn_floor_pct: 98.0,
        burn_horizon_cap_ms: 60_000,
        spend_budget: false,
        switch_off_when_budget_spent: false,
        kick_rejected: vec![],
        skipped_unreadable: vec![],
        reading_dead: vec![],
        fresh: vec![],
        models_differ: Vec::new(),
        credit_refused: Vec::new(),
        credit_skip: Vec::new(),
    };
    let usage = HashMap::from([
        ("a".to_string(), usage_credit_capped()),
        ("b".to_string(), usage_credit_capped()),
    ]);
    assert_eq!(
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &HashSet::new(),
            ActiveBurnRate::FromDisk,
            true,
            true,
        ),
        Some(SwitchAction::To("b".to_string())),
        "a capped own-endpoint member is a valid credit-leave target"
    );
}

/// Recovery (switch-off-all) reads a target's cap off the raw verdict in its
/// scoped-clear pass: an own-endpoint member's spent OAuth cap does not block
/// it, so it wins that pass over a plain capped member the pass skips. The
/// aggregate fallback picks the FIRST member, so the two-pick fixture is what
/// pins the own-endpoint exemption rather than the fallback.
#[test]
fn a_capped_own_endpoint_member_recovers() {
    let member = |name: &str, own_inference: bool| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference,
        plan_ends: None,
    };
    let chain = vec![member("a", false), member("b", true)];
    let store = store_with_infos(vec![
        ("a", usage_credit_capped()),
        ("b", usage_credit_capped()),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "the own-endpoint member recovers in the scoped-clear pass; the plain capped one does not"
    );
}

#[test]
fn auto_switch_takes_a_credit_capped_member_once_its_gate_is_off() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    config.profiles[1].check_credit_cap = false;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", usage_credit_capped()),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

#[test]
fn a_credit_capped_active_with_headroom_never_switches_away_by_itself() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_infos(vec![
        ("a", usage_credit_capped()),
        ("b", usage_with_scoped(10.0, 18.0, vec![])),
    ]);
    assert_eq!(next_auto_switch_target(&snap, &store), None);
}

#[test]
fn a_billing_off_stale_limit_never_trips_the_credit_gate() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            profile_with_util("b", Some(95.0), None),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let mut stale = usage_credit_capped();
    if let Some(s) = stale.spend.as_mut() {
        s.enabled = false;
    }
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", stale),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

/// Recovery mirrors the scoped gate (cloudy, 2026-10-19): an uncapped
/// recovered member is relinked first, and a capped one only when it is the
/// only member recovered (relinking beats leaving every session signed out).
#[test]
fn find_recovered_prefers_a_member_whose_credit_cap_is_not_spent() {
    let member = |name: &str| ChainMember {
        name: name.into(),
        threshold: 95.0,
        last_resort: false,
        preferred: false,
        max_spend: 0.0,
        weekly_line: 98.0,
        scoped_line: 98.0,
        check_scoped: true,
        check_credit_cap: true,
        own_inference: false,
        plan_ends: None,
    };
    let chain = vec![member("b"), member("c")];
    let store = store_with_infos(vec![
        ("b", usage_credit_capped()),
        ("c", usage_with_scoped(5.0, 30.0, vec![])),
    ]);
    assert_eq!(
        find_recovered_member_for_test(&chain, &store, &[], WalkOrder::Chain),
        Some("c".to_string()),
        "recovery relinks the uncapped member first"
    );
    let store = store_with_infos(vec![("b", usage_credit_capped())]);
    assert_eq!(
        find_recovered_member_for_test(&[member("b")], &store, &[], WalkOrder::Chain),
        Some("b".to_string()),
        "with only the capped member recovered, it is still taken"
    );
}

/// The pay-as-you-go pass never lands on a member `credit_capped()` calls
/// spent, even when its `spend` block alone still shows room.
#[test]
fn the_spend_pass_never_lands_on_a_credit_capped_member() {
    let (mut config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), None),
            spend_member("b", 10.0, 1.0, Some(50.0)),
        ],
        "a",
    );
    config.state.spend_budget_switching = true;
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let mut b = usage_spent_with_spend(spend_block(true, 1.0, Some(50.0)));
    b.extra_usage = Some(crate::usage::ExtraUsage {
        is_enabled: true,
        utilization: Some(100.0),
        ..Default::default()
    });
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", b.clone()),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "an extra_usage-capped member is no spend target"
    );

    // Control: the same member with its extra_usage block under the cap IS
    // the spend pass's target, so the assertion above binds the cap.
    b.extra_usage = Some(crate::usage::ExtraUsage {
        is_enabled: true,
        utilization: Some(12.0),
        ..Default::default()
    });
    let store = store_with_infos(vec![
        ("a", usage_info(Some(window(100.0, Some(live_reset()))))),
        ("b", b),
    ]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("b".to_string()))
    );
}

/// Codex has no spend reading (`wham/usage`), so no codex member arms the
/// credit gate.
#[test]
fn codex_members_never_arm_the_credit_gate() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = codex_state("cx1", &["cx1", "cx2"], false, None);
    let snap = crate::fallback::snapshot_codex_chain(&state, 60_000).expect("snapshot");
    assert!(snap.chain.iter().all(|m| !m.check_credit_cap));
}

/// A member that answered a session with a credit-required 429 is spent for a
/// credit demand whatever its reading says: the home pass leaves it alone while
/// its reading, no cap figures in it, reads clear. Without a credit demand the
/// refusal keeps it out of nothing.
#[test]
fn a_member_that_refused_credit_is_spent_only_for_a_credit_demand() {
    let mut home = profile_with_util("a", Some(95.0), Some(10.0));
    home.profile.preferred = true;
    let (config, _readings) = config_with_chain(
        vec![home, profile_with_util("b", Some(95.0), Some(10.0))],
        "b",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec!["a".into(), "b".into()];
    snap.credit_refused = vec!["a".into()];
    let usage = usage_snapshot(&store_with_utils(&[("a", 10.0), ("b", 10.0)]));
    let walk = |credit_demand| {
        next_auto_switch_target_with_usage(
            &snap,
            &usage,
            &HashSet::new(),
            ActiveBurnRate::FromDisk,
            false,
            credit_demand,
        )
    };
    assert_eq!(
        walk(true),
        None,
        "the refusal keeps a credit demand off its home"
    );
    assert_eq!(
        walk(false),
        Some(SwitchAction::To("a".to_string())),
        "without a demand the home pass brings the account back"
    );
}

// ── members clauth cannot measure (#110) ────────────────────────────────────
// A member whose sessions run on a long-lived `claude setup-token` mint with no
// OAuth pair beside it has no usage source: `/usage` needs that pair's scope.
// The Fallback marker names it; the walk is left exactly as it was.

/// `f` with an OAuth login, the one subscription shape `/usage` can poll.
/// A fixture marker in the `mark_fresh` family: the login sits on the profile
/// half, so it composes with the reading the fixture carries beside it.
fn with_oauth_login(mut f: Fixture) -> Fixture {
    f.profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    f
}

/// The predicate is a conjunction of the profile shape and the sidecar fact the
/// caller holds, so every shape is asked BOTH ways: a session token with no
/// OAuth pair IS this marker, and a member holding no login at all is NOT (it
/// serves nothing, and carries its own logged-out state).
#[test]
fn no_usage_source_is_a_session_token_without_an_oauth_pair() {
    // The predicate reads the profile alone (no reading, no store), so each
    // shape is taken off its fixture's profile half.
    let bare = |n: &str| no_login(profile_with_usage(n, None, None)).profile;
    assert!(
        no_usage_source(&bare("st"), true),
        "a long-lived token with no pair: the setup-token shape, nothing to poll"
    );
    assert!(
        !no_usage_source(&bare("out"), false),
        "no login at all is not this marker: nothing serves from it either"
    );
    let mut empty = bare("e");
    empty.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: None,
    });
    assert!(
        no_usage_source(&empty, true),
        "a credentials record without an OAuth login polls nothing either"
    );
    assert!(
        !no_usage_source(
            &with_oauth_login(profile_with_usage("o", None, None)).profile,
            true
        ),
        "the pair is what `/usage` polls, sidecar beside it or not"
    );
    let mut direct_key = bare("k");
    direct_key.api_key = Some("sk-test".into());
    assert!(
        !no_usage_source(&direct_key, true),
        "an api key without an endpoint is still an api-key account"
    );
    let mut endpoint = bare("p");
    endpoint.base_url = Some("https://api.example.test".into());
    endpoint.api_key = Some("sk-test".into());
    assert!(
        !no_usage_source(&endpoint, true),
        "a provider endpoint answers through its own leg"
    );
    let mut keyless = bare("c");
    keyless.base_url = Some("https://api.example.test".into());
    assert!(
        !no_usage_source(&keyless, true),
        "an endpoint without a key (a console-only Alibaba member) is no subscription"
    );
    // The `[env] ANTHROPIC_BASE_URL` half `is_oauth` cannot see: such a member
    // routes its requests to another pool, so the login this marker asks for
    // would feed the walk windows that pool never spends.
    let mut env_routed = bare("env");
    env_routed.env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.example.test".to_string(),
    );
    assert!(
        !no_usage_source(&env_routed, true),
        "an env-routed member is measured where its requests go, not here"
    );
    let mut blank_env = bare("blank");
    blank_env
        .env
        .insert("ANTHROPIC_BASE_URL".to_string(), "   ".to_string());
    assert!(
        no_usage_source(&blank_env, true),
        "an entry blank once trimmed is no override, as `routing_endpoint` reads it"
    );
    // The key half reads `claude::has_inference_auth` and not `api_key`, in
    // both directions. A key can ride the profile's own `[env]`, where the
    // managed field is None: such a member authenticates its own inference, so
    // it is no more measurable here than one with the managed field set, and
    // marking it would ask it for a login it does not need.
    let mut env_key = bare("ek");
    env_key
        .env
        .insert("ANTHROPIC_API_KEY".to_string(), "sk-test".to_string());
    assert!(
        !no_usage_source(&env_key, true),
        "an env-carried api key is inference auth of its own, like the managed field"
    );
    let mut env_auth = bare("ea");
    env_auth
        .env
        .insert("ANTHROPIC_AUTH_TOKEN".to_string(), "tok-test".to_string());
    assert!(
        !no_usage_source(&env_auth, true),
        "the auth-token entry is the other half of the same test"
    );
    // And the other direction: a key blank once trimmed authenticates nothing,
    // so it must not HIDE the marker on a member whose sessions really do run on
    // the sidecar alone.
    let mut blank_key = bare("bk");
    blank_key.api_key = Some("   ".into());
    assert!(
        no_usage_source(&blank_key, true),
        "a managed key blank once trimmed is no credential, and must not hide the marker"
    );
    let mut blank_env_key = bare("bek");
    blank_env_key
        .env
        .insert("ANTHROPIC_API_KEY".to_string(), "  ".to_string());
    assert!(
        no_usage_source(&blank_env_key, true),
        "an env entry blank once trimmed is no credential either"
    );
}

/// The gate is the shared membership rule, not the OAuth pair test alone, so a
/// member ANOTHER leg polls does not wear the marker beside the reading that leg
/// writes it.
///
/// The fixture is hand-built, and deliberately so: the shape it needs is a
/// third-party member with no endpoint, and PRODUCTION HAS NONE TODAY, because
/// every path that writes `provider` derives it from `base_url`
/// (`Profile::new`, the load boundary, `edit_profile_endpoint` and the capture
/// overwrite) and `Profile` has no `Deserialize` to carry one in from disk. So
/// a member the third-party leg polls always has an endpoint, and this
/// predicate's endpoint conjunct excludes it one line earlier. What this pins is
/// therefore the gate's STRUCTURE rather than a bug reachable now: the rule
/// reads every leg, so a leg whose membership implies no endpoint (the usage
/// probe's) moves the marker without a change here.
///
/// The Alibaba arm is what makes the fixture constructible at all: that quota
/// surface cannot read an api key, so the third-party leg schedules the member
/// keyless (`third_party_credentialed_fields`' Alibaba arm), which leaves the
/// endpoint and inference-auth halves of this predicate clear.
#[test]
fn no_usage_source_leaves_a_member_another_leg_polls_alone() {
    let bare = |n: &str| no_login(profile_with_usage(n, None, None)).profile;
    let mut console_only = bare("ali");
    console_only.provider = Some(crate::providers::Provider::Alibaba);
    console_only.console = Some(crate::profile::ConsoleCredential {
        token: "console-token".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    // Preconditions, so a later change to either fixture half cannot make this
    // pass for the wrong reason.
    assert!(
        console_only.routing_endpoint().is_none(),
        "fixture precondition: no endpoint, so the endpoint half cannot be what clears it"
    );
    assert!(
        !crate::claude::has_inference_auth(&console_only),
        "fixture precondition: keyless, so the inference-auth half cannot be it either"
    );
    assert!(
        crate::usage::usage_poll_pair(&console_only).is_none(),
        "fixture precondition: no OAuth pair, which is what the old gate asked about"
    );
    assert!(
        crate::usage::any_fetch_leg_admits(&console_only),
        "the third-party leg's rule admits it, which is what the marker reads"
    );
    assert!(
        crate::usage::any_fetch_leg_polls(&console_only),
        "and it is enabled, so that leg's work list holds it"
    );
    assert!(
        !no_usage_source(&console_only, true),
        "a member another leg polls is measured by that leg, not marked here"
    );
}

/// Disabled-ness is not this predicate's axis, and the split that keeps it out
/// is pinned in BOTH directions. The marker reads the gate's
/// membership half, which answers for the profile's shape, so a disabled member
/// holding a login is measurable the moment it is enabled and the `Disabled`
/// rung is what describes it meanwhile. The poll gate keeps disabled-ness,
/// because the work lists do.
///
/// The card is why the difference matters: it stacks the health ladder under
/// `[ disabled ]` rather than stopping at it, so while the marker read the whole
/// gate it told every disabled member with a login to log in again
/// (`tui_render_chain`'s
/// `a_disabled_member_with_a_login_is_not_called_unmeasurable`).
#[test]
fn no_usage_source_leaves_disabled_ness_to_the_disabled_rung() {
    let paired = || with_oauth_login(profile_with_usage("d", None, None)).profile;
    let enabled = paired();
    assert!(
        !no_usage_source(&enabled, true),
        "enabled and paired: the OAuth leg polls it"
    );
    let mut disabled = paired();
    disabled.disabled = true;
    assert!(
        !crate::usage::any_fetch_leg_polls(&disabled),
        "the POLL gate still filters it: a disabled profile is on neither work list"
    );
    assert!(
        crate::usage::any_fetch_leg_admits(&disabled),
        "its shape is admitted all the same — the stored pair is what the OAuth rule reads"
    );
    assert!(
        !no_usage_source(&disabled, true),
        "so the marker stays off it: the operator switched it off, nothing is unreadable"
    );
}

/// The rung fires on the SHAPE, not on the reading the caller happens to hold,
/// and every rung above it still outranks it.
#[test]
fn no_usage_marks_a_member_clauth_cannot_measure_whatever_reading_it_holds() {
    let keeper = || {
        mark_fresh(with_oauth_login(profile_with_util(
            "keep",
            Some(90.0),
            Some(10.0),
        )))
    };
    let reason = |cand: Fixture, session_token: bool| {
        let (config, readings) = config_with_chain(vec![keeper(), cand], "keep");
        let cand = config
            .find(&crate::profile::ProfileName::from("cand"))
            .expect("cand");
        blocked_reason(
            &config,
            cand,
            None,
            &HashSet::new(),
            readings.usage.get(cand.name.as_str()),
            readings.status.get(cand.name.as_str()).copied(),
            session_token,
        )
    };
    assert_eq!(
        reason(
            with_long_lived_sidecar(profile_with_usage("cand", Some(90.0), None)),
            true
        ),
        Some(BlockedReason::NoUsage),
    );
    assert_eq!(
        reason(
            no_login(profile_with_usage("cand", Some(90.0), None)),
            false
        ),
        Some(BlockedReason::LoggedOut),
        "without a session token it is the logged-out shape, which is not this rung"
    );
    // Why the rung reads no reading at all: whether anything polls this member
    // is a question of its shape, so a figure it carries is never a current
    // one, and a guard on `usage.is_none()` would ask what has been READ
    // instead — which let a leftover figure hide the marker while the hazard
    // stayed live.
    assert_eq!(
        reason(
            with_long_lived_sidecar(profile_with_util("cand", Some(90.0), Some(40.0))),
            true
        ),
        Some(BlockedReason::NoUsage),
        "a leftover reading from a login since removed does not retire it"
    );
    assert_eq!(
        reason(
            with_oauth_login(profile_with_usage("cand", Some(90.0), None)),
            true
        ),
        None,
        "an OAuth member not read yet is not marked: its first poll is coming"
    );
    // Lowest rung by design, and that is what keeps it honest: a leftover
    // reading over the line names the figure the walk is acting on too.
    assert!(
        matches!(
            reason(
                with_long_lived_sidecar(profile_with_util("cand", Some(90.0), Some(95.0))),
                true
            ),
            Some(BlockedReason::FiveHour { .. })
        ),
        "a reading past the line is what the walk reads, so it names the pill"
    );
    assert_eq!(
        reason(
            mark_disabled(with_long_lived_sidecar(profile_with_usage(
                "cand",
                Some(90.0),
                None
            ))),
            true
        ),
        Some(BlockedReason::Disabled),
        "lowest rung: every other reason outranks it"
    );
    // The three rungs below FiveHour that read a window: each must still
    // outrank NoUsage on the sidecar-only member NoUsage is about, or the card
    // would say "can't read usage" over a figure the walk is acting on.
    assert!(
        matches!(
            reason(
                with_long_lived_sidecar(profile_with_usage(
                    "cand",
                    Some(90.0),
                    Some(usage_credit_capped())
                )),
                true
            ),
            Some(BlockedReason::CreditCap)
        ),
        "a spent usage-credit cap outranks NoUsage on a sidecar-only member"
    );
    assert!(
        matches!(
            reason(
                with_long_lived_sidecar(profile_with_usage(
                    "cand",
                    Some(90.0),
                    Some(both_windows(40.0, 99.0))
                )),
                true
            ),
            Some(BlockedReason::WeeklySoft { .. })
        ),
        "a soft weekly line outranks NoUsage on a sidecar-only member"
    );
    assert!(
        matches!(
            reason(
                with_long_lived_sidecar(profile_with_usage(
                    "cand",
                    Some(90.0),
                    Some(usage_with_scoped(
                        10.0,
                        50.0,
                        vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
                    ))
                )),
                true
            ),
            Some(BlockedReason::ScopedSpent { .. })
        ),
        "a spent per-model window outranks NoUsage on a sidecar-only member"
    );
    let (config, readings) = {
        let (mut config, readings) = config_with_chain(
            vec![
                keeper(),
                with_long_lived_sidecar(profile_with_usage("cand", Some(90.0), None)),
            ],
            "keep",
        );
        config.state.auth_broken = vec![ProfileName::from("cand")];
        (config, readings)
    };
    assert_eq!(
        health_blocked_reason(
            &config,
            &config.profiles[1],
            None,
            &HashSet::new(),
            readings.usage.get("cand"),
            readings.status.get("cand").copied(),
            true,
        ),
        Some(BlockedReason::AuthBroken),
        "a health rung outranks it too"
    );
}

// The marker is display-only: the walk treats an unmeasured member like any
// member it holds no fresh reading for. `a` is spent, `blind` (unmeasured)
// sits before `c` (measured headroom). With nothing fresh, the walk lands on
// `blind` in chain order; once `c` reads fresh, its pass comes first. A walk
// that demoted members it cannot measure would land on `c` in the first case.
// One walk answers both surfaces: the scheduler's pass and the TUI's
// projection run `next_auto_switch_target_with_usage` over a snapshot.
//
// What the hazard copy promises about the ACTIVE member is pinned where it is
// decided, at the scheduler's `reading_is_actionable` gate
// (`scheduler::an_unmeasured_active_is_never_switched_away_from`), not here.
#[test]
fn the_walk_treats_an_unmeasured_member_like_any_member_without_a_fresh_reading() {
    let chain = |c: Fixture| {
        config_with_chain(
            vec![
                with_oauth_login(profile_with_util("a", Some(95.0), Some(100.0))),
                with_long_lived_sidecar(profile_with_usage("blind", Some(95.0), None)),
                c,
            ],
            "a",
        )
    };

    let (config, readings) = chain(with_oauth_login(profile_with_util(
        "c",
        Some(95.0),
        Some(10.0),
    )));
    let blind = config
        .find(&crate::profile::ProfileName::from("blind"))
        .expect("blind");
    assert_eq!(
        blocked_reason(
            &config,
            blind,
            None,
            &HashSet::new(),
            readings.usage.get(blind.name.as_str()),
            readings.status.get(blind.name.as_str()).copied(),
            true,
        ),
        Some(BlockedReason::NoUsage),
        "the fixture carries the marker the walk must ignore"
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    assert_eq!(
        next_auto_switch_target_for_test(&snap, &readings.usage),
        Some(SwitchAction::To("blind".into())),
        "the walk reaches the unmeasured member once nothing fresh has room"
    );

    let (config, readings) = chain(mark_fresh(with_oauth_login(profile_with_util(
        "c",
        Some(95.0),
        Some(10.0),
    ))));
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    // `snapshot_chain` leaves `fresh` empty by contract; the scan fills it from
    // the status store, the fixture from its `mark_fresh` set.
    snap.fresh = readings.fresh.clone();
    assert_eq!(
        next_auto_switch_target_for_test(&snap, &readings.usage),
        Some(SwitchAction::To("c".into())),
        "a freshly read member with room comes first"
    );
}

/// #93: the credit-cap rung describes exactly the member the walk skips as a
/// target — its `check_credit_cap` gate on over a spent cached cap — and never
/// one the gate is off for or one serving inference from its own endpoint.
/// `BudgetSpent`, the spent 5h window and a spent per-model week still outrank
/// it, and it sits above the merely-dispreferred weekly soft band.
#[test]
fn blocked_reason_says_credit_cap_only_where_the_walk_skips() {
    let capped = || UsageInfo {
        five_hour: Some(window(10.0, Some(live_reset()))),
        spend: Some(SpendInfo {
            enabled: true,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..UsageInfo::default()
    };
    assert!(
        capped().credit_capped(),
        "fixture control: the cap reads spent"
    );
    let reason = |mut f: Fixture, usage: UsageInfo, budget_on: bool| {
        f.usage = Some(usage);
        let (mut cfg, readings) = config_with_chain(vec![f], "a");
        cfg.state.spend_budget_switching = budget_on;
        blocked_reason(
            &cfg,
            &cfg.profiles[0],
            None,
            &HashSet::new(),
            readings.usage.get(cfg.profiles[0].name.as_str()),
            None,
            false,
        )
    };

    // The walk's own target-side credit skip for the same member, so each
    // chip verdict below is checked against the decision it describes.
    let walk_skips = |mut f: Fixture, usage: UsageInfo| {
        f.usage = Some(usage);
        let (cfg, readings) = config_with_chain(vec![f], "a");
        let snap = snapshot_chain(&cfg, &HashSet::new()).expect("snapshot");
        let member = snap
            .chain
            .iter()
            .find(|m| m.name.as_str() == "a")
            .expect("a is a chain member");
        credit_capped_from_usage(member, &readings.usage)
    };

    assert_eq!(
        reason(profile_with_usage("a", Some(95.0), None), capped(), false),
        Some(BlockedReason::CreditCap),
        "gate on and cap spent: the walk skips it, so the card says why"
    );
    assert!(
        walk_skips(profile_with_usage("a", Some(95.0), None), capped()),
        "the walk skips the member the chip names"
    );

    let off = || {
        let mut f = profile_with_usage("a", Some(95.0), None);
        f.profile.check_credit_cap = false;
        f
    };
    assert_eq!(
        reason(off(), capped(), false),
        None,
        "gate off: the walk takes it, so no chip claims a block"
    );
    assert!(!walk_skips(off(), capped()), "gate off: the walk takes it");

    let own = || {
        let mut f = profile_with_usage("a", Some(95.0), None);
        f.profile.base_url = Some("https://api.z.ai/api/anthropic".to_owned());
        f.profile.api_key = Some("k".to_owned());
        f
    };
    assert_eq!(
        reason(own(), capped(), false),
        None,
        "an own-endpoint account serves elsewhere: the credit gates do not apply"
    );
    assert!(
        !walk_skips(own(), capped()),
        "the walk takes an own-endpoint member too, so the chip hides no block"
    );

    // A spent billing budget keeps the rung it owns when both hold.
    let mut spent = profile_with_usage("a", Some(95.0), None);
    spent.profile.max_auto_spend = Some(10.0);
    let over_budget = UsageInfo {
        five_hour: Some(window(100.0, Some(live_reset()))),
        spend: Some(SpendInfo {
            enabled: true,
            used: Some(60.0),
            limit: Some(50.0),
            percent: Some(120.0),
            currency: Some("USD".to_owned()),
        }),
        ..UsageInfo::default()
    };
    assert_eq!(
        reason(spent, over_budget.clone(), true),
        Some(BlockedReason::BudgetSpent),
        "BudgetSpent outranks the credit cap when both hold"
    );

    // A spent per-model week outranks the whole-account cap, the order
    // `start_block` names in.
    let capped_and_scoped = UsageInfo {
        weekly_scoped: vec![scoped_window("7d fable", 99.0, Some(week_reset()))],
        ..capped()
    };
    let scoped = reason(
        profile_with_usage("a", Some(95.0), None),
        capped_and_scoped,
        false,
    );
    assert!(
        matches!(scoped, Some(BlockedReason::ScopedSpent { .. })),
        "the spent model's week outranks the credit cap: {scoped:?}"
    );

    let five_hour = reason(
        profile_with_usage("a", Some(95.0), None),
        over_budget,
        false,
    );
    assert!(
        matches!(five_hour, Some(BlockedReason::FiveHour { .. })),
        "the spent 5h window outranks the credit cap: {five_hour:?}"
    );
}

// ── logged-out members: no automatic walk lands on an account holding no login ──
//
// cloudy 2026-10-12: every automatic walk reads "holds a login" (a stored OAuth
// pair, a long-lived session-token sidecar, or an api key / env token); a
// member holding none is skipped, while sidecar-only and key-only members stay
// eligible. The walk fixtures above hold a login by default, so these tests
// strip it only from the member the walk must skip.

/// The shared core behind the daemon walk and the TUI one-shot: an exhausted
/// active walks past a login-less clear member to the next member that holds
/// a login. Linking `x` would install an empty login into the global slot.
#[test]
fn the_switch_walk_skips_a_member_holding_no_login() {
    let (config, _readings) = config_with_chain(
        vec![
            profile_with_util("a", Some(95.0), Some(100.0)),
            no_login(profile_with_util("x", Some(95.0), Some(10.0))),
            profile_with_util("c", Some(95.0), Some(10.0)),
        ],
        "a",
    );
    let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    let store = store_with_utils(&[("a", 100.0), ("x", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        Some(SwitchAction::To("c".to_string())),
        "the walk must pass over the member holding no login"
    );
}

/// The return-to-preferred pass never walks home onto a preferred member that
/// holds no login: with the active healthy and nothing else to return to, the
/// walk stays put.
#[test]
fn return_to_preferred_skips_a_home_member_holding_no_login() {
    let (config, _readings) = config_with_chain(
        vec![
            mark_preferred(no_login(profile_with_util("a", Some(95.0), None))),
            profile_with_util("b", Some(95.0), None),
            profile_with_util("c", Some(95.0), None),
        ],
        "c",
    );
    let mut snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
    snap.fresh = vec![
        ProfileName::from("a"),
        ProfileName::from("b"),
        ProfileName::from("c"),
    ];
    let store = store_with_utils(&[("a", 10.0), ("b", 10.0), ("c", 10.0)]);
    assert_eq!(
        next_auto_switch_target(&snap, &store),
        None,
        "a login-less preferred member is no home to return to"
    );
}

/// The reason form every non-switch surface reads (home-day eligibility, the
/// day-list editor hint, the `+ add` picker) names the missing login with the
/// ruled copy; a key-only member has nothing to name.
#[test]
fn walk_blocker_names_a_member_holding_no_login() {
    let mut key_only = no_login(profile_with_util("k", Some(95.0), None));
    key_only.profile.api_key = Some("sk-test".to_string());
    let (config, _readings) = config_with_chain(
        vec![no_login(profile_with_util("x", Some(95.0), None)), key_only],
        "x",
    );
    assert_eq!(
        walk_blocker(&config, &ProfileName::from("x"), &HashSet::new()),
        Some("it has no login or api key"),
    );
    assert_eq!(
        walk_blocker(&config, &ProfileName::from("k"), &HashSet::new()),
        None,
        "an api key alone is a login the walk can use"
    );
}

/// Sidecar-only and key-only members stay eligible, read the way every process
/// reads them: off the profiles a config load puts in memory.
#[test]
fn the_switch_walk_keeps_a_key_only_and_a_sidecar_only_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut active = crate::testutil::blank_profile(&ProfileName::from("a"));
    active.credentials = Some(crate::testutil::oauth_pair("a"));
    let mut key_only = crate::testutil::blank_profile(&ProfileName::from("k"));
    key_only.api_key = Some("sk-test".to_string());
    let sidecar_only = crate::testutil::blank_profile(&ProfileName::from("s"));
    for p in [&active, &key_only, &sidecar_only] {
        crate::profile::save_profile(p).expect("save profile");
    }
    crate::testutil::write_long_lived_sidecar(&ProfileName::from("s"));

    for target in ["k", "s"] {
        crate::profile::save_app_state(&AppState {
            active_profile: Some("a".into()),
            profiles: vec!["a".into(), "k".into(), "s".into()],
            fallback_chain: vec!["a".into(), target.into()],
            ..AppState::default()
        })
        .expect("save app state");
        let config = crate::profile::load_config().expect("load config");
        let snap = snapshot_chain(&config, &HashSet::new()).expect("snapshot");
        let store = store_with_utils(&[("a", 100.0), (target, 10.0)]);
        assert_eq!(
            next_auto_switch_target(&snap, &store),
            Some(SwitchAction::To(target.to_string())),
            "{target} holds a login the walk can install"
        );
        assert_eq!(
            walk_blocker(&config, &ProfileName::from(target), &HashSet::new()),
            None,
            "{target} serves the chain"
        );
    }
}

/// `start --auto` refuses a login-less member and starts on the next one; its
/// row carries the `logged out` rung so `--explain` says why.
#[test]
fn the_start_walk_skips_a_member_holding_no_login() {
    let _sb = start_walk_sandbox(&["x", "c"]);
    let c = start_walk_profile("c");
    let (config, _readings) = config_with_chain(vec![no_login(start_walk_profile("x")), c], "x");

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        rows[0].block,
        Some(StartBlock::LoggedOut),
        "the login-less member's row must carry the logged-out rung"
    );
    assert_eq!(
        pick,
        Some(1),
        "the start must land on the member holding a login"
    );
}

/// A member clauth cannot measure (a long-lived sidecar, no OAuth pair) holds a
/// login, so its `--explain` verdict stays `ok`; its age cell says clauth
/// cannot read its usage, never `no usage yet`, which promises a first poll
/// that never comes. The refusal renders the same rows, so it says it too —
/// reachable only once nothing is picked, here with the member disabled and the
/// other spent.
#[test]
fn the_start_walk_marks_a_member_clauth_cannot_measure() {
    let _sb = start_walk_sandbox(&["blind", "work"]);
    start_walk_write_usage("work", &start_walk_usage(240, 10.0, 10.0));
    let (config, _readings) = config_with_chain(
        vec![
            with_long_lived_sidecar(start_walk_profile("blind")),
            start_walk_profile("work"),
        ],
        "work",
    );

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        crate::format::render_start_walk(&rows, pick),
        "  blind  ok   can't read usage\n* work   ok   usage 4m ago",
    );

    // A real refusal renders only a no-pick walk: `blind` disabled, `work` spent.
    start_walk_write_usage("work", &start_walk_usage(240, 100.0, 10.0));
    let mut blind = with_long_lived_sidecar(start_walk_profile("blind"));
    blind.profile.disabled = true;
    let (config, _readings) = config_with_chain(vec![blind, start_walk_profile("work")], "work");
    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(pick, None);
    assert_eq!(
        crate::format::start_refusal(None, &[], &rows),
        "--auto found no chain member with headroom\n  blind  disabled   can't read usage\n  work   5h 100%    usage 4m ago",
    );
}

/// A member holding only an Anthropic api key sits in no fetch leg's work list
/// (no login pair, no provider endpoint), so no poll is ever coming: its age
/// cell says it has no usage windows, never `no usage yet`.
#[test]
fn the_start_walk_says_an_api_key_member_has_no_usage_windows() {
    let _sb = start_walk_sandbox(&["api", "work"]);
    start_walk_write_usage("work", &start_walk_usage(240, 10.0, 10.0));
    let mut api = start_walk_profile("api");
    api.profile.credentials = None;
    api.profile.api_key = Some("sk-ant-api-key".to_string());
    let (config, _readings) = config_with_chain(vec![api, start_walk_profile("work")], "work");

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        crate::format::render_start_walk(&rows, pick),
        "  api   ok   api key, no usage windows\n* work  ok   usage 4m ago",
    );
}

/// `api key, no usage windows` is a claim about an Anthropic key alone. A key
/// routed to another endpoint through `[env] ANTHROPIC_BASE_URL` talks to a
/// provider that may have windows, and a key beside a long-lived sidecar is the
/// sidecar's account too: neither gets that cell.
#[test]
fn the_api_key_cell_skips_a_routed_key_and_a_key_beside_a_sidecar() {
    let _sb = start_walk_sandbox(&["envkey", "keysc", "work"]);
    start_walk_write_usage("work", &start_walk_usage(240, 10.0, 10.0));
    let mut routed = start_walk_profile("envkey");
    routed.profile.credentials = None;
    routed.profile.api_key = Some("zai-key".to_string());
    routed.profile.env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "https://api.z.ai/api/anthropic".to_string(),
    );
    let mut beside = with_long_lived_sidecar(start_walk_profile("keysc"));
    beside.profile.api_key = Some("sk-ant-api-key".to_string());
    let (config, _readings) =
        config_with_chain(vec![routed, beside, start_walk_profile("work")], "work");

    let (rows, pick) = start_walk(
        &config,
        Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(
        crate::format::render_start_walk(&rows, pick),
        "  envkey  ok   no usage yet\n  keysc   ok   no usage yet\n* work    ok   usage 4m ago",
    );
}

/// The fix line's logins join with `and`, so the probe is its one `or`.
#[test]
fn the_fix_line_offers_the_logins_or_the_probe() {
    assert_eq!(
        no_usage_fix(&["a"]),
        "log in the same account with `clauth login a`, or turn on its usage probe, so \
         clauth can read its usage"
    );
    assert_eq!(
        no_usage_fix(&["a", "b", "c"]),
        "log in the same accounts with `clauth login a`, `clauth login b` and `clauth login \
         c`, or turn on their usage probes, so clauth can read their usage"
    );
}

/// A reading a credit refusal's reset clear judges, as of `now`: the 5h window
/// at `five`, with its reset `five_reset` seconds from `now` or none, and the 7d
/// window at `week`, resetting `week_reset` seconds from `now`.
fn reset_reading(
    now: i64,
    five: f64,
    five_reset: Option<i64>,
    week: f64,
    week_reset: i64,
) -> UsageInfo {
    UsageInfo {
        five_hour: Some(window(five, five_reset.map(|s| epoch_secs_to_iso(now + s)))),
        seven_day: Some(window(week, Some(epoch_secs_to_iso(now + week_reset)))),
        ..UsageInfo::default()
    }
}

/// A 5h window that opened after the refusal, with the member under its
/// threshold and weekly line, clears it at the window's start.
#[test]
fn a_window_opened_after_a_credit_refusal_clears_it_at_its_start() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    let info = reset_reading(now, 10.0, Some(3_600), 20.0, 3 * 86_400);
    let refused = (now - 6 * 3_600) as u64 * 1000;
    assert_eq!(
        credit_refusal_reset_at(&member, None, &info, refused, now),
        Some((now + 3_600 - 5 * 3_600) as u64 * 1000)
    );
}

/// A 5h reset counts for nothing while the 7d sits over the member's line. The
/// control: the same reset with the 7d under it clears.
#[test]
fn a_5h_reset_with_the_7d_over_its_line_clears_nothing() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    let refused = (now - 6 * 3_600) as u64 * 1000;
    let under = reset_reading(now, 10.0, Some(3_600), 20.0, 3 * 86_400);
    assert!(
        credit_refusal_reset_at(&member, None, &under, refused, now).is_some(),
        "control: with the 7d under its line the 5h reset clears"
    );
    let over = reset_reading(now, 10.0, Some(3_600), 99.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &over, refused, now),
        None
    );
}

/// Neither does a 7d reset while the 5h sits over the member's threshold. The
/// control: with the 5h under it, the earlier of the two resets is the floor.
#[test]
fn a_7d_reset_with_the_5h_over_its_threshold_clears_nothing() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    // The 7d opened four days ago, the 5h four hours ago, the refusal between.
    let refused = (now - 5 * 86_400) as u64 * 1000;
    let under = reset_reading(now, 10.0, Some(3_600), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &under, refused, now),
        Some((now + 3 * 86_400 - 7 * 86_400) as u64 * 1000),
        "control: the 7d reset is the earlier of the two and floors the clear"
    );
    let over = reset_reading(now, 96.0, Some(3_600), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &over, refused, now),
        None
    );
}

/// A refusal stamped after every reset, or at one, holds. The control: one
/// stamped a millisecond before the 5h opened clears at its start.
#[test]
fn a_credit_refusal_at_or_after_the_reset_holds() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    let info = reset_reading(now, 10.0, Some(3_600), 20.0, 3 * 86_400);
    let start = (now + 3_600 - 5 * 3_600) as u64 * 1000;
    assert_eq!(
        credit_refusal_reset_at(&member, None, &info, start - 1, now),
        Some(start),
        "control: a refusal before the 5h opened clears at its start"
    );
    assert_eq!(
        credit_refusal_reset_at(&member, None, &info, start, now),
        None
    );
    assert_eq!(
        credit_refusal_reset_at(&member, None, &info, start + 60_000, now),
        None
    );
}

/// An idle member's reading shows no live 5h window, so no window opened since
/// the refusal: the reset the last reading named and that has passed since is
/// the one seen, and it clears at that reset. The control: a reset the last
/// reading named before the refusal clears nothing.
#[test]
fn a_reset_the_last_reading_named_clears_a_credit_refusal_once_it_passed() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    let idle = reset_reading(now, 0.0, None, 20.0, 3 * 86_400);
    let refused = (now - 3 * 3_600) as u64 * 1000;
    let prev_after = reset_reading(now, 60.0, Some(-600), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, Some(&prev_after), &idle, refused, now),
        Some((now - 600) as u64 * 1000)
    );
    let prev_before = reset_reading(now, 60.0, Some(-4 * 3_600), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, Some(&prev_before), &idle, refused, now),
        None
    );
}

/// The reset clear judges the member at its own threshold and weekly line, not
/// the chain's defaults: a 5h at 70% is over a threshold of 50, and a 7d at 65%
/// over a line of 60. The control: under both, it clears.
#[test]
fn the_reset_clear_judges_the_members_own_threshold_and_weekly_line() {
    let now = now_epoch_secs();
    let mut member = headroom_member("a", true);
    member.threshold = 50.0;
    member.weekly_line = 60.0;
    let refused = (now - 6 * 3_600) as u64 * 1000;
    let under = reset_reading(now, 40.0, Some(3_600), 50.0, 3 * 86_400);
    assert!(
        credit_refusal_reset_at(&member, None, &under, refused, now).is_some(),
        "control: under its own threshold and line it clears"
    );
    let five_over = reset_reading(now, 70.0, Some(3_600), 50.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &five_over, refused, now),
        None
    );
    let week_over = reset_reading(now, 40.0, Some(3_600), 65.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &week_over, refused, now),
        None
    );
}

/// An idle 5h window reads 0% with its reset up to a full window ahead, a
/// placeholder that slides with the clock: no window opened there, so it clears
/// nothing, in the fresh reading or in the one before it. The control: a 5h
/// window in use that opened after the refusal clears at its start.
#[test]
fn an_idle_5h_placeholder_clears_no_credit_refusal() {
    let now = now_epoch_secs();
    let member = headroom_member("a", true);
    let refused = (now - 3_600) as u64 * 1000;
    let used = reset_reading(now, 10.0, Some(4 * 3_600 + 1_800), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &used, refused, now),
        Some((now - 1_800) as u64 * 1000),
        "control: a 5h window in use since after the refusal clears at its start"
    );
    let idle = reset_reading(now, 0.0, Some(5 * 3_600), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &idle, refused, now),
        None,
        "the fresh reading's placeholder opened nothing"
    );
    let lapsed = reset_reading(now, 0.0, Some(-60), 20.0, 3 * 86_400);
    assert_eq!(
        credit_refusal_reset_at(&member, Some(&lapsed), &idle, refused, now),
        None,
        "the last reading's placeholder named no reset"
    );
    // The weekly window keeps a fixed reset, so a 7d at 0% that opened after
    // the refusal is a real reset beside the 5h placeholder.
    let week_opened = reset_reading(now, 0.0, Some(5 * 3_600), 0.0, 7 * 86_400 - 1_800);
    assert_eq!(
        credit_refusal_reset_at(&member, None, &week_opened, refused, now),
        Some((now - 1_800) as u64 * 1000),
        "a 7d window at 0% that opened after the refusal clears at its start"
    );
}

/// Every configured profile has a member the reset clear judges, at the
/// threshold and weekly line the walks give it, in the fallback chain or not; a
/// name no profile holds has none.
#[test]
fn every_configured_profile_is_judged_for_a_reset_clear() {
    let mut a = Profile::new("a".to_string(), None, None);
    a.fallback_threshold = Some(50.0);
    let mut b = Profile::new("b".to_string(), None, None);
    b.fallback_threshold = Some(40.0);
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec![ProfileName::from("a")],
            ..AppState::default()
        },
        profiles: vec![a, b],
    };
    let member = reset_member_of(&config, &ProfileName::from("a")).expect("a is in the chain");
    assert_eq!(member.threshold, 50.0);
    let outside =
        reset_member_of(&config, &ProfileName::from("b")).expect("b is configured, off the chain");
    assert_eq!(outside.threshold, 40.0);
    assert!(reset_member_of(&config, &ProfileName::from("ghost")).is_none());
}

/// A setup token the probe found refused, on an account that also carries an
/// inference key in its env, is a dead login by its token alone: reading the
/// verdict writes no dead-key record, so a re-minted token clears the state.
#[test]
fn a_refused_setup_token_beside_an_env_key_clears_on_a_remint() {
    let _sb = start_walk_sandbox(&["tok"]);
    let mut p = Profile::new("tok".to_string(), None, None);
    p.env
        .insert("ANTHROPIC_AUTH_TOKEN".to_string(), "env-tok".to_string());
    crate::testutil::make_probed_account(&mut p);
    let digest = p
        .setup_token_digest
        .expect("the probed account's token digest");
    assert!(
        crate::usage::profile_key_fingerprint(&p).is_some(),
        "fixture control: the env token is an inference key"
    );
    crate::profile_cache::write_auth_expired(&p.name, digest);
    assert!(
        third_party_key_rejected(&p, &p.name),
        "the refused token reads as a dead login"
    );
    assert!(
        !crate::profile_cache::profile_cache_path(&p.name, crate::profile_cache::DEAD_KEY_FILE)
            .expect("the record's path")
            .exists(),
        "a setup-token verdict writes no dead-key record"
    );
    let mut reminted = p.clone();
    reminted.setup_token_digest = Some(digest ^ 1);
    assert!(
        !third_party_key_rejected(&reminted, &reminted.name),
        "a re-minted token clears the dead login"
    );
}

// ── auto-switch log line ─────────────────────────────────────────────────────

fn log_window(utilization: f64) -> UsageWindow {
    UsageWindow {
        utilization,
        resets_at: None,
    }
}

#[test]
fn auto_switch_log_line_names_both_accounts_and_the_reading_against_its_lines() {
    let mut work = Profile::new("work".to_string(), None, None);
    work.fallback_threshold = Some(90.0);
    let usage = UsageInfo {
        five_hour: Some(log_window(91.4)),
        seven_day: Some(log_window(70.0)),
        ..UsageInfo::default()
    };
    assert_eq!(
        auto_switch_log_line(
            "clauth",
            Some("work"),
            "perso",
            false,
            Some(&LeftAccount {
                profile: work,
                usage: Some(usage),
                age_secs: Some(240),
            }),
            98.0
        ),
        "clauth: auto-switched to 'perso' from 'work'; 'work' read 5h 91% (line 90%), 7d 70% (line 98%) 4m ago",
    );
}

/// The line reports the 5h and 7d figures, so it dates them by their own
/// read: a status line reading 10 minutes ago, not the poll 40 minutes ago
/// that last read the per-model cap. The date is read at one spelled instant,
/// so the age this test asserts cannot move with the wall clock.
#[test]
fn the_chain_move_line_dates_its_figures_by_their_own_read() {
    let now = crate::usage::now_ms();
    let usage: UsageInfo = serde_json::from_value(serde_json::json!({
        "five_hour": {"utilization": 91.0, "resets_at": "2100-01-01T05:00:00+00:00"},
        "seven_day": {"utilization": 70.0, "resets_at": "2100-01-01T00:00:00+00:00"},
        "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": "2100-01-01T00:00:00+00:00"}],
        "fetched_at": now - 40 * 60_000,
        "five_hour_read_at": now - 10 * 60_000,
        "seven_day_read_at": now - 10 * 60_000,
    }))
    .unwrap();
    let store: crate::usage::UsageStore = Arc::new(RankedMutex::new(HashMap::from([(
        "work".to_string(),
        usage,
    )])));
    let third_party: crate::usage::ThirdPartyUsageStore =
        Arc::new(RankedMutex::new(HashMap::new()));
    let work = Profile::new("work".to_string(), None, None);

    let (_, age_secs) = picked_reading_at(&work, &store, &third_party, now);
    assert_eq!(age_secs, Some(600));
}

#[test]
fn auto_switch_log_line_reads_the_member_weekly_override_and_default_threshold() {
    let mut work = Profile::new("work".to_string(), None, None);
    work.weekly_threshold = Some(85.0);
    let usage = UsageInfo {
        seven_day: Some(log_window(86.0)),
        ..UsageInfo::default()
    };
    assert_eq!(
        auto_switch_log_line(
            "clauth daemon",
            Some("work"),
            "perso",
            false,
            Some(&LeftAccount {
                profile: work,
                usage: Some(usage),
                age_secs: Some(240),
            }),
            98.0
        ),
        "clauth daemon: auto-switched to 'perso' from 'work'; 'work' read 7d 86% (line 85%) 4m ago",
    );
    let five = UsageInfo {
        five_hour: Some(log_window(96.0)),
        ..UsageInfo::default()
    };
    let plain = Profile::new("plain".to_string(), None, None);
    assert_eq!(
        auto_switch_log_line(
            "clauth",
            Some("plain"),
            "b",
            false,
            Some(&LeftAccount {
                profile: plain,
                usage: Some(five),
                age_secs: Some(30),
            }),
            98.0
        ),
        "clauth: auto-switched to 'b' from 'plain'; 'plain' read 5h 96% (line 95%) just now",
        "an account with no override is judged at the default 5h line",
    );
}

/// Figures with no fetch stamp behind them are a reading clauth cannot date:
/// the line says so instead of implying the reading is current.
#[test]
fn auto_switch_log_line_marks_an_undated_reading() {
    let mut work = Profile::new("work".to_string(), None, None);
    work.fallback_threshold = Some(90.0);
    let usage = UsageInfo {
        five_hour: Some(log_window(91.0)),
        ..UsageInfo::default()
    };
    assert_eq!(
        auto_switch_log_line(
            "clauth",
            Some("work"),
            "perso",
            false,
            Some(&LeftAccount {
                profile: work,
                usage: Some(usage),
                age_secs: None,
            }),
            98.0
        ),
        "clauth: auto-switched to 'perso' from 'work'; 'work' read 5h 91% (line 90%) at an unknown time",
    );
}

#[test]
fn auto_switch_log_line_names_a_return_home_and_missing_readings() {
    let perso = Profile::new("perso".to_string(), None, None);
    assert_eq!(
        auto_switch_log_line(
            "clauth",
            Some("perso"),
            "work",
            true,
            Some(&LeftAccount {
                profile: perso.clone(),
                usage: None,
                age_secs: None,
            }),
            98.0
        ),
        "clauth: returned to preferred account 'work' from 'perso'; 'perso' read nothing",
    );
    // A reading with no figure carries no age, whatever clock the caller holds.
    assert_eq!(
        auto_switch_log_line(
            "clauth",
            Some("perso"),
            "work",
            false,
            Some(&LeftAccount {
                profile: perso,
                usage: Some(UsageInfo::default()),
                age_secs: Some(240),
            }),
            98.0
        ),
        "clauth: auto-switched to 'work' from 'perso'; 'perso' read nothing",
    );
    assert_eq!(
        auto_switch_log_line("clauth", None, "work", true, None, 98.0),
        "clauth: returned to preferred account 'work'",
    );
    assert_eq!(
        auto_switch_log_line("clauth", None, "work", false, None, 98.0),
        "clauth: auto-switched to 'work'",
    );
}

/// The name a switch's own result reports rides the line even when no profile
/// loads: the profile only fills the figures, so an account clauth cannot load
/// reads `nothing` rather than dropping out of the line.
#[test]
fn auto_switch_log_line_keeps_the_left_name_without_a_profile() {
    assert_eq!(
        auto_switch_log_line("clauth", Some("delta"), "gamma", false, None, 98.0),
        "clauth: auto-switched to 'gamma' from 'delta'; 'delta' read nothing",
    );
    assert_eq!(
        switch_off_log_line("clauth", Some("delta"), None, 98.0),
        "clauth: switched off: all accounts spent; 'delta' read nothing",
    );
}

/// Both processes' wrap-off lines carry the reading and its age; a wrap-off
/// whose account no longer resolves keeps the bare line.
#[test]
fn switch_off_log_line_names_the_left_reading_and_its_age() {
    let work = Profile::new("work".to_string(), None, None);
    let usage = UsageInfo {
        five_hour: Some(log_window(100.0)),
        seven_day: Some(log_window(99.0)),
        ..UsageInfo::default()
    };
    let read = LeftAccount {
        profile: work,
        usage: Some(usage),
        age_secs: Some(120),
    };
    assert_eq!(
        switch_off_log_line("clauth", Some("work"), Some(&read), 98.0),
        "clauth: switched off: all accounts spent; 'work' read 5h 100% (line 95%), 7d 99% (line 98%) 2m ago",
    );
    assert_eq!(
        switch_off_log_line("clauth daemon", Some("work"), Some(&read), 98.0),
        "clauth daemon: switched off: all accounts spent; 'work' read 5h 100% (line 95%), 7d 99% (line 98%) 2m ago",
    );
    assert_eq!(
        switch_off_log_line(
            "clauth",
            Some("work"),
            Some(&LeftAccount {
                profile: read.profile.clone(),
                usage: read.usage.clone(),
                age_secs: None,
            }),
            98.0
        ),
        "clauth: switched off: all accounts spent; 'work' read 5h 100% (line 95%), 7d 99% (line 98%) at an unknown time",
    );
    assert_eq!(
        switch_off_log_line(
            "clauth",
            Some("work"),
            Some(&LeftAccount {
                profile: read.profile,
                usage: None,
                age_secs: None,
            }),
            98.0
        ),
        "clauth: switched off: all accounts spent; 'work' read nothing",
    );
    assert_eq!(
        switch_off_log_line("clauth", None, None, 98.0),
        "clauth: switched off: all accounts spent",
    );
}
