//! `fallback_flow_lines`'s all-exhausted "resumes: <name> in ~<eta>" caption
//! (issue #10 follow-up) — the sibling of the "switching to <name> in ~<eta>"
//! projection line, driven by `crate::fallback::soonest_resume`.
//! Plus the overview-row state cues: marker precedence + countdown fetch cue.

use super::*;
use chrono::TimeZone as _;
use ratatui::style::Modifier;

use crate::fallback::BlockedReason;
use crate::profile::{
    AppState, ClaudeCredentials, ClockFormat, OAuthToken, ProfileName, ResetDisplay,
};
use crate::testutil::{countdown_reset_in, reset_in};
use crate::usage::{FetchLeg, FetchStatus, UsageInfo};
use std::collections::{BTreeMap, HashSet};

/// Build a `ReadingsSnapshot` seed the render helpers read, keyed by name.
fn snap_with_usage(mut s: ReadingsSnapshot, name: &str, u: UsageInfo) -> ReadingsSnapshot {
    s.usage.insert(name.to_string(), u);
    s
}
fn snap_with_stats(
    mut s: ReadingsSnapshot,
    name: &str,
    st: crate::providers::ThirdPartyStats,
) -> ReadingsSnapshot {
    s.third_party.insert(name.to_string(), st);
    s
}

/// A slow burner whose reset lands well before it would top out reads as a
/// low-drain suffix: the plain `util_color` of the rate (dim), never the
/// runs-dry WARNING escalation.
#[test]
fn drain_reset_style_low_drain_is_dim_hue() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = crate::usage::UsageWindow {
        utilization: 50.0,
        resets_at: Some(reset_in(3_600)), // resets in 1h
    };
    // 1 %/h from 50% → ~50h to 100%, far past the 1h reset → not runs-dry.
    let style = drain_reset_style(Some(1.0), "h", &w).expect("a positive rate yields a style");
    assert_eq!(
        style.fg,
        Some(theme::util_color(1.0)),
        "a slow drain colors by util_color (dim), not warning",
    );
    assert_ne!(
        style.fg,
        theme::warning().fg,
        "a slow drain must not read as the runs-dry warning",
    );
}

/// A fast burner that will hit 100% before its reset flips the suffix to the
/// flat WARNING tint regardless of the rate's own `util_color` band.
#[test]
fn drain_reset_style_runs_dry_first_is_warning() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = crate::usage::UsageWindow {
        utilization: 50.0,
        resets_at: Some(reset_in(360_000)), // resets in 100h
    };
    // 50 %/h from 50% → ~1h to 100%, well before the 100h reset → runs dry.
    let style = drain_reset_style(Some(50.0), "h", &w).expect("a positive rate yields a style");
    assert_eq!(
        style.fg,
        theme::warning().fg,
        "running dry before the reset escalates to warning",
    );
    // Proves the escalation overrides the rate's own band (util_color(50) = dim).
    assert_ne!(style.fg, Some(theme::util_color(50.0)));
}

/// No positive burn rate (too little history, or a window too young for an avg
/// pace) yields no style, so the caller keeps the faint default.
#[test]
fn drain_reset_style_none_without_a_positive_rate() {
    let w = crate::usage::UsageWindow {
        utilization: 50.0,
        resets_at: Some(reset_in(3_600)),
    };
    assert!(
        drain_reset_style(None, "h", &w).is_none(),
        "no rate → no style"
    );
    assert!(
        drain_reset_style(Some(0.0), "h", &w).is_none(),
        "a flat rate → no style",
    );
}

/// A 7d rate arrives in %/d, so the runs-dry projection must divide by 24
/// rather than reading %/d as %/h — which would over-project the drain by 24x
/// and paint an idle weekly window amber.
#[test]
fn drain_reset_style_reads_a_7d_rate_as_per_day() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = crate::usage::UsageWindow {
        utilization: 50.0,
        resets_at: Some(reset_in(2 * 86_400)), // resets in 2d
    };
    // 10 %/d from 50% → 5d to 100%, past the 2d reset → not runs-dry.
    let style = drain_reset_style(Some(10.0), "d", &w).expect("a positive rate yields a style");
    assert_eq!(
        style.fg,
        Some(theme::util_color(10.0)),
        "a weekly window that outlasts its drain hues by util_color, not warning",
    );
    // The same figure misread as %/h → ~5h to 100% → runs dry → warning.
    assert_eq!(
        drain_reset_style(Some(10.0), "h", &w).map(|s| s.fg),
        Some(theme::warning().fg),
        "guards the unit: %/h from the same number does escalate",
    );
}

/// 40 %/d from 50% → ~1.25d to 100%, before the 2d reset → runs dry.
#[test]
fn drain_reset_style_7d_runs_dry_first_is_warning() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = crate::usage::UsageWindow {
        utilization: 50.0,
        resets_at: Some(reset_in(2 * 86_400)),
    };
    let style = drain_reset_style(Some(40.0), "d", &w).expect("a positive rate yields a style");
    assert_eq!(style.fg, theme::warning().fg);
}

/// `drain_rate` must source a rate for BOTH windows of an api-key/provider
/// profile. These have no `UsageInfo` and no burn history at all, so the
/// `active_burn_rate` path yields nothing — the window's own average pace is
/// the only source, and it needs only the window's utilization + `resets_at`.
#[test]
fn drain_rate_covers_third_party_windows_from_avg_pace() {
    let _home = crate::testutil::HomeSandbox::new();
    let (p, p_readings) = third_party_profile(60.0, 30.0);
    let (config, readings) = config_with(vec![(p, p_readings)], None, vec![]);
    let app = App::new(config);
    let profile = &app.config().profiles[0];
    let (five, seven) = overview_windows(profile, &readings);
    let five = five.expect("5h bar synthesizes a window");
    let seven = seven.expect("7d bar synthesizes a window").window;

    assert!(
        app.active_burn_rate(
            &crate::profile::ProfileName::from("tp"),
            &UsageInfo::default()
        )
        .is_none(),
        "no burn history exists for an api-key profile — avg pace is the only source",
    );
    let five_rate = drain_rate(
        &app,
        &crate::profile::ProfileName::from("tp"),
        profile,
        LABEL_5H,
        &five,
        &readings,
    )
    .expect("a half-elapsed 5h window yields an avg pace");
    let seven_rate = drain_rate(
        &app,
        &crate::profile::ProfileName::from("tp"),
        profile,
        LABEL_7D,
        &seven,
        &readings,
    )
    .expect("a half-elapsed 7d window yields an avg pace");
    assert!(five_rate > 0.0 && seven_rate > 0.0);

    // 60% over the 2.5h elapsed half of a 5h window is past its 50% ideal line,
    // so the cap applies: 70 / 3h = 23.3 %/h rather than the plain 24.
    assert!(
        (five_rate - 23.333).abs() < 0.1,
        "5h rate in %/h: {five_rate}"
    );
    // 30% at the 3.5d half of a 7d window is under the line, so it reads the
    // plain 30 / 3.5d ≈ 8.57 %/d untouched.
    assert!(
        (seven_rate - 30.0 / 3.5).abs() < 0.2,
        "7d rate in %/d: {seven_rate}",
    );
    assert!(
        drain_reset_style(Some(five_rate), window_rate_unit(LABEL_5H), &five).is_some(),
        "a third-party 5h countdown must drain-color",
    );
    assert!(
        drain_reset_style(Some(seven_rate), window_rate_unit(LABEL_7D), &seven).is_some(),
        "a third-party 7d countdown must drain-color",
    );
}

/// A SEEDED third-party 5h window — the picked reading filled by the mirror the
/// scheduler runs on provider-derived windows — must still rate from the
/// window's own average pace: no third-party leg ever appends
/// `usage_history.jsonl`, so the recency-weighted branch would resolve no rate
/// at all and the countdown would lose the drain hue the bar-synthesized form
/// carries. The guard is the cache-family predicate, not `usage.is_none()`.
#[test]
fn drain_rate_seeded_third_party_window_keeps_avg_pace() {
    let _home = crate::testutil::HomeSandbox::new();
    let (p, mut p_readings) = third_party_profile(60.0, 30.0);
    p_readings.usage.insert(
        "tp".to_string(),
        UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 60.0,
                resets_at: Some(reset_in(9_000)),
            }),
            seven_day: None,
            ..Default::default()
        },
    );
    let (config, readings) = config_with(vec![(p, p_readings)], None, vec![]);
    let app = App::new(config);
    let profile = &app.config().profiles[0];
    let w = readings.usage.get("tp").unwrap().five_hour.clone().unwrap();
    let rate = drain_rate(
        &app,
        &crate::profile::ProfileName::from("tp"),
        profile,
        LABEL_5H,
        &w,
        &readings,
    )
    .expect("the avg pace answers for a seeded third-party window");
    // 60% over the 2.5h elapsed half of a 5h window is past its 50% ideal
    // line, so the cap applies: 70 / 3h ≈ 23.3 %/h, never `None`.
    assert!((rate - 23.333).abs() < 0.1, "5h rate in %/h: {rate}");
}

/// An OAuth 5h window keeps the recency-weighted recent burn, not the avg pace:
/// with no history recorded, it stays uncolored rather than falling back.
#[test]
fn drain_rate_oauth_five_hour_uses_recent_burn() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 60.0, 9_000);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    let p = &app.config().profiles[0];
    let w = readings.usage.get("a").unwrap().five_hour.clone().unwrap();
    assert!(
        drain_rate(
            &app,
            &crate::profile::ProfileName::from("a"),
            p,
            LABEL_5H,
            &w,
            &readings
        )
        .is_none(),
        "no recorded history → no rate, rather than an avg-pace fallback",
    );
}

/// An api-key/provider profile: no `UsageInfo`, so its overview 5h/7d windows
/// are synthesized from the provider bars. Both bars sit exactly half-elapsed,
/// which is enough for `window_avg_pace_per_day` to have a pace to report.
fn third_party_profile(five_pct: f64, seven_pct: f64) -> (Profile, ReadingsSnapshot) {
    let bar = |label: &str, pct: f64, reset_secs: i64| crate::providers::UsageBar {
        label: label.to_string(),
        pct,
        resets_at: Some(reset_in(reset_secs)),
        used: None,
        total: None,
        inference_quota: false,
    };
    let stats = crate::providers::ThirdPartyStats {
        is_available: true,
        rows: Vec::new(),
        bars: vec![
            bar(LABEL_5H, five_pct, 5 * 3600 / 2),
            bar(LABEL_7D, seven_pct, 7 * 86_400 / 2),
        ],
        plan: None,
        endpoint: None,
        best_effort: false,
    };
    (
        Profile {
            model_picker: None,
            name: "tp".into(),
            base_url: Some("https://api.example.com".into()),
            api_key: Some("k".into()),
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
            directories: Vec::new(),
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
        },
        snap_with_stats(ReadingsSnapshot::default(), "tp", stats),
    )
}

/// A DeepSeek api-key profile with cached balance rows built from `totals`
/// (e.g. `["1.71 USD", "100.00 CNY"]`). Each total is preceded by a heading row
/// whose currency is extracted from the total value. An empty slice produces an
/// empty-rows snapshot, matching an account whose balance fetch has not landed.
fn deepseek_profile(name: &str, totals: &[&str]) -> (Profile, ReadingsSnapshot) {
    let mut rows = Vec::new();
    for t in totals {
        if let Some((_, currency)) = t.rsplit_once(' ') {
            rows.push(crate::providers::StatRow {
                label: format!("{currency} balance"),
                value: String::new(),
                kind: crate::providers::StatRowKind::Heading,
                raw: None,
            });
        }
        rows.push(crate::providers::StatRow {
            label: crate::providers::DEEPSEEK_BALANCE_ROW_LABEL.into(),
            value: (*t).to_string(),
            kind: crate::providers::StatRowKind::Body,
            raw: None,
        });
    }
    let stats = crate::providers::ThirdPartyStats {
        is_available: true,
        rows,
        bars: Vec::new(),
        plan: None,
        endpoint: None,
        best_effort: false,
    };
    (
        Profile {
            model_picker: None,
            name: name.into(),
            base_url: Some("https://api.deepseek.com/anthropic".into()),
            api_key: Some("k".into()),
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
            directories: Vec::new(),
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
            provider: Some(crate::providers::Provider::DeepSeek),
            typed_endpoint: Default::default(),
            proxy: None,
            has_unreadable_proxy_record: false,
        },
        snap_with_stats(ReadingsSnapshot::default(), name, stats),
    )
}

/// A DeepSeek profile whose cached rows come from a captured
/// `third_party_cache.json` (see the `CAPTURED_*_DS_CACHE` constants in
/// [`crate::testutil`]): the bytes go through the production cache writer and
/// reader into the field a live app's `apply_usage` fills, so the render path
/// is driven by captured bytes rather than a hand-built `ThirdPartyStats`.
fn deepseek_profile_from_cache(name: &str, captured: &str) -> (Profile, ReadingsSnapshot) {
    let (base, _) = deepseek_profile(name, &[]);
    // The cache writer skips names the on-disk record doesn't carry, so the
    // profile and the state list must exist before the captured bytes land.
    crate::profile::save_profile(&base).expect("save profile");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache(name, captured);
    let stats = crate::profile_cache::load_profile_cache::<crate::providers::ThirdPartyStats>(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("captured cache written and readable");
    (
        Profile {
            name: name.into(),
            base_url: Some("https://api.deepseek.com/anthropic".into()),
            api_key: Some("k".into()),
            provider: Some(crate::providers::Provider::DeepSeek),
            ..base
        },
        snap_with_stats(ReadingsSnapshot::default(), name, stats),
    )
}

/// A chain-eligible OAuth profile with a live 5h window at `util`%, resetting
/// in `reset_secs`.
fn profile(name: &str, threshold: f64, util: f64, reset_secs: i64) -> (Profile, ReadingsSnapshot) {
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: util,
            resets_at: Some(countdown_reset_in(reset_secs)),
        }),
        ..UsageInfo::default()
    };
    (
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
            fallback_threshold: Some(threshold),
            weekly_threshold: None,
            last_resort: false,
            preferred: false,
            preferred_days: Vec::new(),
            directories: Vec::new(),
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
        },
        snap_with_usage(ReadingsSnapshot::default(), name, usage),
    )
}

/// [`profile`] with a stored OAuth login — the chain/caption fixtures use it
/// so a login-less member stays the exception; the per-account row fixtures
/// leave [`profile`] credential-less on purpose.
fn polled(name: &str, threshold: f64, util: f64, reset_secs: i64) -> (Profile, ReadingsSnapshot) {
    let (mut p, r) = profile(name, threshold, util, reset_secs);
    p.credentials = Some(crate::testutil::oauth_pair(name));
    (p, r)
}

fn config_with(
    profiles: Vec<(Profile, ReadingsSnapshot)>,
    active: Option<&str>,
    chain: Vec<&str>,
) -> (AppConfig, ReadingsSnapshot) {
    let names: Vec<ProfileName> = profiles.iter().map(|(p, _)| p.name.clone()).collect();
    let mut readings = ReadingsSnapshot::default();
    for (_p, r) in &profiles {
        for (k, v) in &r.usage {
            readings.usage.insert(k.clone(), v.clone());
        }
        for (k, v) in &r.fetch_status {
            readings.fetch_status.insert(k.clone(), *v);
        }
        for (k, v) in &r.third_party {
            readings.third_party.insert(k.clone(), v.clone());
        }
    }
    let config = AppConfig {
        state: AppState {
            active_profile: active.map(Into::into),
            profiles: names,
            fallback_chain: chain.into_iter().map(Into::into).collect(),
            ..AppState::default()
        },
        profiles: profiles.into_iter().map(|(p, _)| p).collect(),
    };
    (config, readings)
}

/// Flattens a line's spans to plain text for substring assertions.
fn line_text(line: &Line<'static>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// [`OverviewWidths::new`] at the wall clock, the frame clock for fixtures
/// whose readings are stamped off it.
fn clock_widths(width: u16, app: &App, readings: &ReadingsSnapshot) -> OverviewWidths {
    clock_widths_at(now_epoch_secs(), width, app, readings)
}

/// [`OverviewWidths::new`] at one frame clock: a comparison building both
/// sides reads the clock once, so no second boundary can split them.
fn clock_widths_at(now: i64, width: u16, app: &App, readings: &ReadingsSnapshot) -> OverviewWidths {
    OverviewWidths::new(width, app, readings, &dead_logins(app), now)
}

/// The single row carrying the projected-switch `↲` hint, flattened to text.
/// Equality assertions pin the whole row (gauge, figures, eta), not just the
/// target name, so any hint-text or eta drift reds.
fn hinted_row_text(lines: &[Line<'static>]) -> String {
    let hinted: Vec<String> = lines
        .iter()
        .map(line_text)
        .filter(|t| t.contains('↲'))
        .collect();
    assert_eq!(
        hinted.len(),
        1,
        "exactly one row carries the projected-switch hint: {hinted:?}"
    );
    hinted.into_iter().next().expect("one hinted row")
}

fn resumes_line(lines: &[Line<'static>]) -> Option<String> {
    lines.iter().map(line_text).find(|t| t.contains("resumes:"))
}

// Wrap mode: the active profile itself is exhausted and stays put (no sink,
// the walk returns `None`) — previously silent. b resets sooner than a.
#[test]
fn all_exhausted_wrap_mode_shows_resumes_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("a", 95.0, 100.0, 3600);
    let (b, b_readings) = polled("b", 95.0, 100.0, 1800);
    let (config, readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("a"),
        vec!["a", "b"],
    );
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    let hint =
        resumes_line(&lines).expect("resumes hint must render when the whole chain is exhausted");
    assert!(
        hint.contains("resumes: b in ~"),
        "names the soonest-resuming member: {hint}"
    );
}

// Wrap-off: switch-off-all already cleared the active profile. The hint must
// not depend on an active profile being set at all.
#[test]
fn all_exhausted_wrap_off_active_cleared_shows_resumes_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("a", 95.0, 100.0, 900);
    let (b, b_readings) = polled("b", 95.0, 100.0, 3600);
    let (mut config, readings) =
        config_with(vec![(a, a_readings), (b, b_readings)], None, vec!["a", "b"]);
    config.state.switch_off_when_spent = true;
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    let hint = resumes_line(&lines)
        .expect("resumes hint must render even with no active profile (wrap-off cleared it)");
    assert!(hint.contains("resumes: a in ~"), "{hint}");
}

/// The all-spent caption takes the sibling 8-cell floor only when the pane
/// leaves no budget at all: at width 10 the 11-cell lead + chip already
/// overruns the pane, so every caption row is clipped whatever the wrap does
/// and the floor only bounds the row count (`chain_panel_height` reads it).
/// The band where the lead + chip fit never takes the floor — the probe below
/// pins that nothing is clipped there.
#[test]
fn the_all_spent_caption_tail_wraps_at_the_floor_when_the_chip_overruns() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("a", 95.0, 100.0, 3600);
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    config.state.switch_off_when_spent = true;
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 10, &readings).0;
    let texts: Vec<String> = lines.iter().map(line_text).collect();
    let at = texts
        .iter()
        .position(|t| t.contains("[ stop ]"))
        .expect("the all-spent caption renders");
    let caption: Vec<String> = texts[at..]
        .iter()
        .take_while(|t| !t.contains("resumes:"))
        .cloned()
        .collect();
    assert_eq!(
        caption,
        ["  [ stop ] when all", "  spent"],
        "a chip that alone overruns the pane still wraps its tail at the 8-cell floor"
    );
}

/// No caption row may wrap wider than the pane leaves after its lead and chip:
/// from width 11 up the 11-cell lead + chip fits, so the tail's real budget is
/// the rest of the row and the wrap must use it — a floor there overdraws the
/// pane and the `Paragraph` (no `Wrap`) cuts the tail with no mark. Only the
/// first row carries the chip: each continuation row wraps at its own budget
/// (the row less the 2-cell lead). Below 11 the lead and chip overrun the pane
/// and both wrap at the floor. At every width no tail word is ever split.
#[test]
fn the_all_spent_caption_tail_fits_every_pane_from_the_chip_and_lead_up() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("a", 95.0, 100.0, 3600);
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    config.state.switch_off_when_spent = true;
    let app = App::new(config);
    for width in 3..=24usize {
        let lines = fallback_flow_lines(&app, width, &readings).0;
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        let at = texts
            .iter()
            .position(|t| t.contains("[ stop ]"))
            .unwrap_or_else(|| panic!("the all-spent caption renders at width {width}"));
        let caption: Vec<String> = texts[at..]
            .iter()
            .take_while(|t| !t.contains("resumes:"))
            .cloned()
            .collect();
        assert!(!caption.is_empty(), "width {width}: no caption row");
        for row in caption.iter().filter(|_| width >= 11) {
            assert!(
                Span::raw(row.as_str()).width() <= width,
                "width {width}: caption row {row:?} overruns the pane"
            );
        }
        if width == 11 {
            assert_eq!(
                caption,
                ["  [ stop ] ", "  when all", "  spent"],
                "width 11: the lead and chip fill the first row, the tail wraps at 9"
            );
        }
        if width == 18 {
            assert_eq!(
                caption,
                ["  [ stop ] when", "  all spent"],
                "width 18: the first row's 7-cell budget takes `when`, the continuation \
                 row's own 16-cell budget takes `all spent`"
            );
        }
        // Every tail word stays whole: the first row's narrow budget never
        // splits a word that a continuation row, which carries only the
        // 2-cell lead, has room for.
        let words: Vec<String> = caption
            .iter()
            .flat_map(|row| {
                row.replace("[ stop ]", "")
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            words,
            ["when", "all", "spent"],
            "width {width}: a caption word was split: {caption:?}"
        );
    }
}

// b still has headroom — the chain is not all-exhausted, so the caption must
// stay hidden (recovery would relink b on the next tick regardless).
#[test]
fn partially_exhausted_chain_hides_resumes_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 100.0, 3600);
    let (b, b_readings) = profile("b", 95.0, 20.0, 3600);
    let (config, readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("a"),
        vec!["a", "b"],
    );
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    assert!(
        resumes_line(&lines).is_none(),
        "must not show when the chain isn't fully exhausted"
    );
}

/// A wallet-bearing active shows its runway beside the chain caption: the
/// funded balance, its burn rate, and however long the two hold — the wallet
/// sibling of the switch projection. No threshold, no warning hue; the
/// operator judges the figure.
#[test]
fn a_wallet_bearing_active_shows_its_drains_line() {
    let _home = crate::testutil::HomeSandbox::new();
    let (ds, ds_readings) = deepseek_profile("ds", &["63.34 CNY"]);
    let (config, readings) = config_with(vec![(ds, ds_readings)], Some("ds"), vec!["ds"]);
    let mut app = App::new(config);
    let now = crate::usage::now_ms();
    // A dense hourly series for the funded wallet, falling 4.5 CNY/h —
    // chronological, the order `load_wallet_history` hands the cache.
    app.wallet_cache.insert(
        "ds".to_string(),
        (1..=12u64)
            .rev()
            .map(|hours_ago| crate::usage::WalletSample {
                ts: now - hours_ago * 3_600_000,
                label: "api balance".to_string(),
                amount: 63.34 + 4.5 * hours_ago as f64,
                currency: "CNY".to_string(),
            })
            .collect(),
    );
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    let drains = lines
        .iter()
        .map(line_text)
        .find(|t| t.contains("drains in ~"))
        .expect("a wallet-bearing active shows its runway");
    assert!(
        drains.contains("api balance drains in ~"),
        "the line names the wallet it measures: {drains}"
    );
}

/// An active with no balance series shows no drains line — a cold series is
/// not a runway claim.
#[test]
fn a_wallet_bearing_active_without_a_series_shows_no_drains_line() {
    let _home = crate::testutil::HomeSandbox::new();
    let (ds, ds_readings) = deepseek_profile("ds", &["63.34 CNY"]);
    let (config, readings) = config_with(vec![(ds, ds_readings)], Some("ds"), vec!["ds"]);
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    assert!(
        !lines.iter().map(line_text).any(|t| t.contains("drains in")),
        "no series, no runway: {:?}",
        lines.iter().map(line_text).collect::<Vec<_>>()
    );
}

// Nobody near their threshold at all — the ordinary healthy-chain case.
#[test]
fn healthy_chain_hides_resumes_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (b, b_readings) = profile("b", 95.0, 5.0, 3600);
    let (config, readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("a"),
        vec!["a", "b"],
    );
    let app = App::new(config);
    let lines = fallback_flow_lines(&app, 60, &readings).0;
    assert!(resumes_line(&lines).is_none());
}

/// The Overview's chain rows carry the blocked-reason markers the Fallback rows
/// do, so a member clauth cannot measure reads `◆` here too. Without a render
/// pin the arm could be deleted and every test would stay green. The Overview's
/// ACCOUNT rows carry no blocked-reason mark at all, which is why the wiki names
/// the chain rows.
#[test]
fn an_unmeasured_chain_member_is_marked_on_the_overview_chain_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    // No reading for `blind`: nothing polls a member whose sessions run on a
    // long-lived token with no OAuth pair behind it.
    let rows = |armed: bool| {
        let (ok, ok_readings) = polled("ok", 95.0, 10.0, 3600);
        let (mut blind, _unpolled) = profile("blind", 95.0, 0.0, 3600);
        // The member the scenario describes holds a long-lived token with no
        // OAuth pair behind it: the app cache carries the sidecar fact the
        // render path reads, while the profile records the loaded sidecar so
        // `holds_login` reads it as a login. Without the sidecar the same
        // member is the logged-out shape instead.
        blind.has_long_lived_sidecar = armed;
        let (config, readings) = config_with(
            vec![(ok, ok_readings), (blind, ReadingsSnapshot::default())],
            Some("ok"),
            vec!["ok", "blind"],
        );
        let mut app = App::new(config);
        if armed {
            app.session_tokens.insert(
                "blind".into(),
                crate::claude::SessionTokenStatus::LongLived(None),
            );
        }
        fallback_flow_lines(&app, 60, &readings).0
    };

    let lines = rows(true);
    let row = lines
        .iter()
        .map(line_text)
        .find(|t| t.contains("blind"))
        .expect("the chain row for the unmeasured member");
    assert!(row.contains('◆'), "the row carries the marker: {row:?}");
    let marker = lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .find(|s| s.content == "◆")
        .expect("the marker span");
    assert_eq!(
        marker.style.fg,
        theme::warning().fg,
        "at the warning hue, not stale's faint"
    );
    let logged_out_row = rows(false)
        .iter()
        .map(line_text)
        .find(|t| t.contains("blind"))
        .expect("the chain row for the logged-out member");
    assert!(
        logged_out_row.contains('×'),
        "the same absent reading without a session token is the logged-out shape: {logged_out_row:?}"
    );
}

// ── overview row state cues ──────────────────────────────────────────────

/// A running delete's spinner takes the marker slot over every other mark on
/// that row, in the pool row's accent, and only on the account being deleted.
#[test]
fn a_running_delete_takes_the_marker_slot_on_its_own_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::usage::{PlanInfo, PlanTier};
    let (a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a_readings.usage.get_mut("a").unwrap().plan = Some(PlanInfo {
        tier: PlanTier::Free,
        plan_display_name: None,
        subscription_status: Some("canceled".to_string()),
        codex_plan: None,
        email: None,
    });
    let (b, b_readings) = profile("b", 10.0, 10.0, 3600);
    let (mut config, readings) =
        config_with(vec![(a, a_readings), (b, b_readings)], Some("a"), vec![]);
    config.state.auth_broken.push("a".into());
    let mut app = App::new(config);
    app.deleting = Some(crate::profile::ProfileName::from("a"));
    app.tick_count = 0;
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(
        text.split_whitespace().take(2).eq(["⠋", "a"]),
        "the spinner leads the name: {text:?}"
    );
    assert!(!text.contains('⊖'), "the top rung yields: {text:?}");
    assert!(!text.contains('×'), "the broken mark yields: {text:?}");
    let marker = line.spans.iter().find(|s| s.content == "⠋").unwrap();
    assert_eq!(marker.style.fg, theme::accent().fg);

    app.tick_count = 1;
    let next = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(
        next.split_whitespace().take(2).eq(["⠙", "a"]),
        "the spinner advances with the tick: {next:?}"
    );

    let other = line_text(&render_overview_row(
        &app, 1, &widths, false, false, &readings,
    ));
    assert!(
        other.split_whitespace().next() == Some("b"),
        "the account no delete runs on keeps its plain row: {other:?}"
    );
}

/// Marker column: a broken login (×) outranks both the bell (!) and the
/// active mark (✻) — usage alerts are moot until re-login.
#[test]
fn broken_login_marker_outranks_bell_and_active() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec![]);
    config.state.auth_broken.push("a".into());
    let mut app = App::new(config);
    app.bell_fired.observe("a", Some(50.0), Some(60.0), true);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(text.contains('×'), "broken login renders ×: {text}");
    assert!(!text.contains('!'), "bell yields to ×: {text}");
    assert!(!text.contains('✻'), "active mark yields to ×: {text}");
    let marker = line.spans.iter().find(|s| s.content == "×").unwrap();
    assert_eq!(marker.style.fg, theme::danger().fg);
}

#[test]
fn bell_marker_shows_when_login_is_fine() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let mut app = App::new(config);
    app.bell_fired.observe("a", Some(50.0), Some(60.0), true);
    let widths = clock_widths(80, &app, &readings);
    let text = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(text.contains('!'), "{text}");
    assert!(!text.contains('×'), "{text}");
}

/// A dead / mis-filled long-lived token (⊘) outranks bell (!) and active (✻):
/// the next switch would sign sessions out, so it beats a usage alert.
#[test]
fn token_danger_marker_outranks_bell_and_active() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec![]); // active
    let mut app = App::new(config);
    app.bell_fired.observe("a", Some(50.0), Some(60.0), true); // bell also fired
    app.session_tokens
        .insert("a".into(), crate::claude::SessionTokenStatus::NotLongLived);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(text.contains('⊘'), "mis-filled token renders ⊘: {text}");
    assert!(!text.contains('!'), "bell yields to ⊘: {text}");
    assert!(!text.contains('✻'), "active mark yields to ⊘: {text}");
    let marker = line.spans.iter().find(|s| s.content == "⊘").unwrap();
    assert_eq!(marker.style.fg, theme::danger().fg);
}

/// A canceled subscription (⊖) is dead-first: the org 403s every request, so it
/// outranks the broken-login ×, the token ⊘, the bell !, and the active ✻ all at
/// once (matching the Fallback ladder where `Canceled` beats `AuthBroken`). The
/// auth_broken + bell + active fixture proves the canceled arm fires FIRST — if it
/// yielded, the × would show instead. `⊖` is shared with `Disabled` and split on
/// hue, so the danger assertion below is what pins the canceled arm.
#[test]
fn canceled_marker_is_dead_first() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::usage::{PlanInfo, PlanTier};
    let (a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a_readings.usage.get_mut("a").unwrap().plan = Some(PlanInfo {
        tier: PlanTier::Free,
        plan_display_name: None,
        subscription_status: Some("canceled".to_string()),
        codex_plan: None,
        email: None,
    });
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec![]); // also active
    config.state.auth_broken.push("a".into()); // also auth-broken
    let mut app = App::new(config);
    app.bell_fired.observe("a", Some(50.0), Some(60.0), true); // bell also fired
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(text.contains('⊖'), "canceled renders ⊖: {text}");
    assert!(!text.contains('×'), "broken login yields to ⊖: {text}");
    assert!(!text.contains('!'), "bell yields to ⊖: {text}");
    assert!(!text.contains('✻'), "active mark yields to ⊖: {text}");
    let marker = line.spans.iter().find(|s| s.content == "⊖").unwrap();
    assert_eq!(marker.style.fg, theme::danger().fg);
}

/// But a broken login (×) still wins over a token-danger marker.
#[test]
fn broken_login_outranks_token_danger_marker() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec![]);
    config.state.auth_broken.push("a".into());
    let mut app = App::new(config);
    app.session_tokens
        .insert("a".into(), crate::claude::SessionTokenStatus::NotLongLived);
    let widths = clock_widths(80, &app, &readings);
    let text = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(text.contains('×'), "broken login wins: {text}");
    assert!(!text.contains('⊘'), "token marker yields to ×: {text}");
}

/// A live long-lived token raises no marker; an expired one raises the ⊘ danger marker.
#[test]
fn long_lived_token_expired_marks() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::claude::SessionTokenStatus as S;
    let day = 86_400_000_i64;
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let mut app = App::new(config);
    let widths = clock_widths(120, &app, &readings);

    app.session_tokens
        .insert("a".into(), S::LongLived(Some(now_ms() as i64 + 340 * day)));
    let live = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(
        !live.contains('⊘'),
        "a live token raises no danger marker: {live}"
    );

    app.session_tokens
        .insert("a".into(), S::LongLived(Some(now_ms() as i64 - day)));
    let dead = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(dead.contains('⊘'), "expired token raises ⊘: {dead}");
}

/// The stale-data cue lives on the refresh countdown now — an underlined name
/// would double-signal, and the bar brackets stay plain dim.
#[test]
fn cached_row_colors_countdown_amber_and_underlines_nothing() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    // A login puts the account on the OAuth leg's work list; a logged-out one
    // carries the not-current mark in this slot instead of a countdown.
    a.credentials = Some(oauth_creds());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Cached);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() + 30_000,
    );
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    assert!(
        line.spans
            .iter()
            .all(|s| !s.style.add_modifier.contains(Modifier::UNDERLINED)),
        "underline cue is retired"
    );
    let bracket = line
        .spans
        .iter()
        .find(|s| s.content == "[")
        .expect("bracketed 5h bar");
    assert_eq!(bracket.style.fg, theme::dim().fg, "brackets stay plain dim");
    let countdown = line
        .spans
        .iter()
        .find(|s| s.content.ends_with("s "))
        .expect("refresh countdown");
    assert_eq!(countdown.style.fg, Some(theme::warning_color()));
}

#[test]
fn failed_row_colors_countdown_red() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Failed);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() + 30_000,
    );
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let bracket = line
        .spans
        .iter()
        .find(|s| s.content == "[")
        .expect("bracketed 5h bar");
    assert_eq!(bracket.style.fg, theme::dim().fg, "brackets stay plain dim");
    let countdown = line
        .spans
        .iter()
        .find(|s| s.content.ends_with("s "))
        .expect("refresh countdown");
    assert_eq!(countdown.style.fg, Some(theme::danger_color()));
}

/// A failed account whose leg a left-running fetch worker holds has no deadline
/// published (nothing is coming to fetch it): the timer slot stays blank, never
/// the spinner a past deadline would draw on the instance that fetches.
#[test]
fn a_failed_row_with_no_deadline_draws_a_blank_timer_slot_not_a_spinner() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Failed);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    assert!(
        app.fetch_lease.fetches_here(),
        "the instance that fetches is the one a past deadline turns into a spinner"
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(
        crate::spinner::SPINNER_FRAMES
            .iter()
            .all(|frame| !text.contains(frame)),
        "no spinner frame on the row: {text:?}"
    );
    assert!(
        line.spans
            .iter()
            .any(|span| span.content == " ".repeat(TIMER_SLOT)),
        "the timer slot is blank: {text:?}"
    );
}

/// Stands `app` down from the usage-fetch lease, the state of an instance that
/// mirrors another's caches and runs no countdown of its own.
fn stand_down(app: &App) {
    app.fetch_lease
        .acquire_ticket()
        .expect("fixture: the sandbox lease is free");
    assert!(
        app.fetch_lease.release_if_stale(
            now_ms() + 2 * crate::daemon::LEASE_STALE_BOUND.as_millis() as u64,
            crate::daemon::LEASE_STALE_BOUND,
        ),
        "fixture: the watchdog step releases the lease"
    );
    assert!(!app.fetch_lease.fetches_here(), "fixture: stood down");
}

/// The timer span of a row: the one whose trimmed text is `want`.
fn timer_span(line: &Line<'static>, want: &str) -> Span<'static> {
    line.spans
        .iter()
        .find(|s| s.content.trim() == want)
        .cloned()
        .unwrap_or_else(|| panic!("no {want:?} timer cell on {:?}", line_text(line)))
}

/// A reading 4.5 minutes past its refresh on an instance that runs no
/// countdown shows how far past due it is, `+4m`, right-aligned in the 5-cell
/// slot, amber: never a `0s` that reads as a fetch about to start.
#[test]
fn an_overdue_row_on_a_stood_down_instance_shows_its_age_in_amber() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() - 270_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(!text.contains("0s"), "no clamped countdown: {text:?}");
    let cell = timer_span(&line, "+4m");
    assert_eq!(cell.content, " +4m ", "right-aligned in the 5-cell slot");
    assert_eq!(cell.style.fg, Some(theme::warning_color()));
}

/// The same overdue row reads red while the account's last fetch failed.
#[test]
fn an_overdue_row_whose_last_fetch_failed_shows_its_age_in_red() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Failed);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() - 270_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let cell = timer_span(&line, "+4m");
    assert_eq!(cell.content, " +4m ");
    assert_eq!(cell.style.fg, Some(theme::danger_color()));
}

/// A failed account a left-running fetch worker holds has no published
/// deadline. Its reading still dates when the refresh fell due (the reading's
/// own stamp plus the account's interval), so the slot shows that overdue age
/// in red instead of staying blank.
#[test]
fn a_late_workers_failed_row_shows_the_overdue_age_its_reading_dates() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let interval = crate::usage::usage_interval_ms(&a, AppState::default().refresh_interval_ms);
    a_readings
        .usage
        .get_mut("a")
        .expect("fixture reading")
        .fetched_at = Some(now_ms() - interval - 270_000);
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Failed);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    assert!(
        app.fetch_lease.fetches_here(),
        "a late worker belongs to the instance that fetches"
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let cell = timer_span(&line, "+4m");
    assert_eq!(cell.content, " +4m ");
    assert_eq!(cell.style.fg, Some(theme::danger_color()));
}

/// The scheduler deliberately publishes no countdown for a spent-skipped leg,
/// and the renderer reads that fact off the activity store: the row's past-due
/// reading clock must NOT date an overdue refresh over the deliberate blank.
#[test]
fn a_spent_skipped_row_with_no_deadline_keeps_the_blank_timer_slot() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let interval = crate::usage::usage_interval_ms(&a, AppState::default().refresh_interval_ms);
    a_readings
        .usage
        .get_mut("a")
        .expect("fixture reading")
        .fetched_at = Some(now_ms() - interval - 270_000);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    crate::usage::publish_blanked_countdowns(
        &app.activity,
        &HashSet::from([FetchLeg::OAuth.key(ProfileName::from("a"))]),
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(
        line.spans
            .iter()
            .any(|span| span.content == " ".repeat(TIMER_SLOT)),
        "the deliberately blanked slot stays blank: {text:?}"
    );
}

/// The same deliberate blank for a session-suppressed dead credential: the
/// row's AuthExpired state is not a failed fetch to date, so no age renders.
#[test]
fn an_auth_expired_suppressed_row_with_no_deadline_keeps_the_blank_timer_slot() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let interval = crate::usage::usage_interval_ms(&a, AppState::default().refresh_interval_ms);
    a_readings
        .usage
        .get_mut("a")
        .expect("fixture reading")
        .fetched_at = Some(now_ms() - interval - 270_000);
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::AuthExpired);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    crate::usage::publish_blanked_countdowns(
        &app.activity,
        &HashSet::from([FetchLeg::OAuth.key(ProfileName::from("a"))]),
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(
        line.spans
            .iter()
            .any(|span| span.content == " ".repeat(TIMER_SLOT)),
        "the suppressed row's slot stays blank: {text:?}"
    );
}

/// A stood-down mirror's published deadline reads overdue only past the tick's
/// fetch deadline (90 s): 89 s past due (one second inside the grace) still
/// draws the countdown form, 91 s (one second past it) the overdue age. The
/// fixtures sit one second either side of the grace boundary, the margin this
/// pin holds against the wall clock moving between stamp and render.
#[test]
fn a_mirror_reads_a_deadline_overdue_only_past_the_tick_deadline_grace() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    let key = FetchLeg::OAuth.key(ProfileName::from("a"));

    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .insert(key.clone(), now_ms() - 89_000);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let cell = timer_span(&line, "0s");
    assert_eq!(
        cell.content, "  0s ",
        "inside the grace the slot keeps the countdown form"
    );
    let text = line_text(&line);
    assert!(
        !text.split_whitespace().any(|w| w == "+1m"),
        "inside the grace the slot must not read overdue: {text:?}"
    );

    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .insert(key, now_ms() - 91_000);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let cell = timer_span(&line, "+1m");
    assert_eq!(
        cell.content, " +1m ",
        "past the grace the slot reads the overdue age"
    );
    assert_eq!(cell.style.fg, Some(theme::warning_color()));
}

/// On the instance that fetches, a reading dates its own refresh (no deadline
/// is published while a stuck worker holds the leg): one second past due
/// already reads the overdue age — the tick-deadline grace is a mirror's rule,
/// never the holder's. The `+1s` label holds for a second of wall-clock drift
/// before it renders `+2s`.
#[test]
fn a_holder_reads_a_reading_overdue_immediately_past_its_due_time() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let (config, mut readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    // The interval off the app's own config: the due-time arm reads
    // `cfg.state.refresh_interval_ms`, so the fixture must derive its
    // boundary from the same value or a custom-interval change silently
    // shifts it.
    let interval = {
        let cfg = app.config();
        crate::usage::usage_interval_ms(
            cfg.find(&ProfileName::from("a")).expect("fixture profile"),
            cfg.state.refresh_interval_ms,
        )
    };
    readings
        .usage
        .get_mut("a")
        .expect("fixture reading")
        .fetched_at = Some(now_ms() - interval - 1_000);
    assert!(
        app.fetch_lease.fetches_here(),
        "the stuck worker belongs to the instance that fetches"
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let cell = timer_span(&line, "+1s");
    assert_eq!(
        cell.content, " +1s ",
        "one second past due already reads the overdue age"
    );
}

/// The mirror twin of the suppressed-credential blank: a stood-down instance's
/// work list still holds the suppressed entry, so its derived countdown would
/// read overdue where the holder blanks the slot. The slot stays blank on a
/// mirror alike.
#[test]
fn an_auth_expired_suppressed_row_keeps_the_blank_timer_slot_on_a_mirror() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let interval = crate::usage::usage_interval_ms(&a, AppState::default().refresh_interval_ms);
    a_readings
        .usage
        .get_mut("a")
        .expect("fixture reading")
        .fetched_at = Some(now_ms() - interval - 270_000);
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::AuthExpired);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() - 270_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(
        line.spans
            .iter()
            .any(|span| span.content == " ".repeat(TIMER_SLOT)),
        "the suppressed row's slot stays blank on a mirror: {text:?}"
    );
    assert!(
        !text.split_whitespace().any(|w| w.starts_with('+')),
        "no overdue age renders on a mirror: {text:?}"
    );
}

/// A spent OAuth account that also has a third-party provider keeps the
/// third-party leg's published countdown: the deliberate blank covers the
/// OAuth leg alone, so the cell the selected (third-party) cache reads keeps
/// counting down. The reading clock sits past-due too — the blank must not
/// reach the countdown arm, and the no-deadline arm must not fire over it.
#[test]
fn a_spent_hybrid_row_keeps_its_third_party_countdown() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    a.provider = Some(Provider::DeepSeek);
    let interval = crate::usage::usage_interval_ms(&a, AppState::default().refresh_interval_ms);
    let (config, mut readings) = config_with(vec![(a, a_readings)], None, vec![]);
    readings
        .clock
        .insert("a".to_string(), now_ms() - interval - 270_000);
    let app = App::new(config);
    crate::usage::publish_blanked_countdowns(
        &app.activity,
        &HashSet::from([FetchLeg::OAuth.key(ProfileName::from("a"))]),
    );
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::ThirdParty.key(ProfileName::from("a")),
        now_ms() + 60_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    // The countdown reads whole seconds off the wall clock, so the pinned
    // shape is `Ns` (a positive integer) rather than an exact value: the
    // render stamps its own `now` after the fixture's, and a loaded leg can
    // cross a second boundary between the two.
    let countdown = line
        .spans
        .iter()
        .find(|span| {
            let text = span.content.trim();
            text.ends_with('s')
                && text[..text.len() - 1].parse::<u64>().is_ok()
                && !text.starts_with('+')
        })
        .expect("the third-party countdown survives the OAuth blank");
    assert_eq!(
        countdown.content,
        format!("{:>4} ", countdown.content.trim()),
        "the countdown keeps the slot's right-aligned shape",
    );
    assert!(
        !line
            .spans
            .iter()
            .any(|span| span.content.trim_start().starts_with('+')),
        "no overdue age replaces the countdown: {text:?}",
        text = line_text(&line)
    );
}

/// An AuthExpired endpoint account on a stood-down mirror: the holder
/// suppresses the dead credential and blanks its countdown, and the mirror's
/// work list still derives a stamp for it — which must not draw either. The
/// suppressed account has no next attempt to count down to, so the slot stays
/// blank on a mirror alike, never a red overdue age.
#[test]
fn an_auth_expired_suppressed_endpoint_row_keeps_the_blank_timer_slot_on_a_mirror() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.base_url = Some("https://api.deepseek.com".to_string());
    a.api_key = Some("sk-test".to_string());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::AuthExpired);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::ThirdParty.key(ProfileName::from("a")),
        now_ms() - 270_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let text = line_text(&line);
    assert!(
        line.spans
            .iter()
            .any(|span| span.content == " ".repeat(TIMER_SLOT)),
        "the suppressed endpoint's slot stays blank on a mirror: {text:?}"
    );
    assert!(
        !text.split_whitespace().any(|w| w.starts_with('+')),
        "no overdue age renders on a mirror: {text:?}"
    );
}

/// The slot reads red while the account's last fetch failed, with no
/// account-shape gate: an endpoint account's overdue age is danger too, where
/// the bars' OAuth-gated cue would drop it to amber.
#[test]
fn a_failed_endpoint_row_dates_its_age_in_red() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut a, mut a_readings) = profile("a", 95.0, 10.0, 3600);
    a.base_url = Some("https://api.deepseek.com".to_string());
    a.api_key = Some("sk-test".to_string());
    a_readings
        .fetch_status
        .insert("a".to_string(), FetchStatus::Failed);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::ThirdParty.key(ProfileName::from("a")),
        now_ms() - 270_000,
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let cell = timer_span(&line, "+4m");
    assert_eq!(cell.content, " +4m ");
    assert_eq!(cell.style.fg, Some(theme::danger_color()));
}

/// The overview row a stood-down instance renders for a deadline `age_ms` old.
fn overdue_row_for_age(age_ms: u64) -> Line<'static> {
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    stand_down(&app);
    app.next_refresh_per_profile.lock().unwrap().insert(
        FetchLeg::OAuth.key(ProfileName::from("a")),
        now_ms() - age_ms,
    );
    let widths = clock_widths(80, &app, &readings);
    render_overview_row(&app, 0, &widths, false, true, &readings)
}

/// The overdue label stays inside the slot's 4 inner cells at every scale:
/// days up to 99, then whole weeks, then whole years. Each age sits a margin
/// off the unit boundary (the rendered-duration rule — the label flips on
/// whole days/weeks, and the wall clock moves between the fixture's stamp and
/// the render): 99d+12h is 12h below the 100d flip to weeks; 101d is 1d above
/// it and 4d below the 15w flip; 696d+12h is 3.5d inside the 99w cell
/// (693..700d); 707d is 7d above the 100w flip to years and 21d below the 2y
/// flip at 104w.
#[test]
fn the_overdue_timer_label_fits_the_slot_past_days_and_weeks() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let day = 86_400_000u64;
    let hour = 3_600_000u64;

    let cell = timer_span(&overdue_row_for_age(99 * day + 12 * hour), "+99d");
    assert_eq!(cell.content, "+99d ");

    let cell = timer_span(&overdue_row_for_age(101 * day), "+14w");
    assert_eq!(cell.content, "+14w ");

    let cell = timer_span(&overdue_row_for_age(696 * day + 12 * hour), "+99w");
    assert_eq!(cell.content, "+99w ");

    let cell = timer_span(&overdue_row_for_age(707 * day), "+1y");
    assert_eq!(cell.content, " +1y ");
}

/// Every `(reset)` countdown suffix on a row, in column order.
fn reset_suffixes(line: &Line<'static>) -> Vec<Span<'static>> {
    line.spans
        .iter()
        .filter(|s| s.content.starts_with(" (") && s.content.ends_with(')'))
        .cloned()
        .collect()
}

/// The wiring, end to end. Both call sites used to pass a hardcoded `None` for
/// an api-key profile (no `UsageInfo` → no burn history → no rate), so a
/// third-party row's countdowns stayed faint however fast the window drained.
#[test]
fn third_party_row_drain_colors_both_countdowns() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![third_party_profile(60.0, 30.0)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(200, &app, &readings);
    assert!(
        widths.five_hour >= 26 && widths.seven_day >= 26,
        "test needs both columns wide enough to render a (reset) suffix",
    );
    let suffixes = reset_suffixes(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert_eq!(suffixes.len(), 2, "both windows render a (reset) suffix");
    for s in suffixes {
        assert_ne!(
            s.style.fg,
            theme::faint().fg,
            "a synthesized third-party window must still drain-color: {:?}",
            s.content,
        );
    }
}

/// The 7d half for an OAuth profile: its countdown drains off the window's own
/// average pace, so it colors even though the 5h burn history is empty.
#[test]
fn oauth_row_drain_colors_the_seven_day_countdown() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (a, mut a_readings) = profile("a", 95.0, 60.0, 9_000);
    a_readings.usage.get_mut("a").unwrap().seven_day = Some(UsageWindow {
        utilization: 30.0,
        resets_at: Some(reset_in(7 * 86_400 / 2)),
    });
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(200, &app, &readings);
    let suffixes = reset_suffixes(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert_eq!(suffixes.len(), 2);
    assert_eq!(
        suffixes[0].style.fg,
        theme::faint().fg,
        "5h keeps the recent-burn source, which has no history here",
    );
    assert_ne!(
        suffixes[1].style.fg,
        theme::faint().fg,
        "7d drains off its own avg pace",
    );
}

/// The accounts panel's inner cells, one per terminal row: `section_box`
/// borders (1) and pads (1) a cell each side, so a `width`-column pane leaves
/// `width - 4` inner cells.
fn accounts_rows(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
    })
    .expect("draw");
    crate::testutil::buffer_rows(term.backend().buffer())
}

/// The panel's inner cells of one rendered row (border and pad stripped).
fn panel_inner(line: &str) -> String {
    let cells: Vec<char> = line.chars().collect();
    cells[2..cells.len() - 2].iter().collect()
}

/// The cells between the first `[` and the `]` after it: the 5h bar's run.
fn first_bar_cells(row: &str) -> usize {
    let after = row.split_once('[').map_or("", |(_, rest)| rest);
    after
        .split_once(']')
        .map_or(0, |(bar, _)| bar.chars().count())
}

/// Past the 122-cell layout the Overview table spans the whole panel: the
/// slack splits one third to the 5h and 7d bars, shared equally, and two thirds
/// to the column gaps. The pin compares 160-, 200- and 260-column panes against
/// a pane exactly at the 122-cell layout (126 columns): no blank margin opens
/// on either side, the 5h bar grows by its sixth of the slack, and the name
/// cell keeps its width.
#[test]
fn the_overview_table_fills_the_panel_past_the_layout_width() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("ax-main-", 95.0, 10.0, 3600);
    let usage = a_readings.usage.clone();
    let (config, _readings) = config_with(vec![(a, a_readings)], Some("ax-main-"), vec![]);
    let app = App::new(config);
    for (name, info) in usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }

    let blanks = |line: &str| {
        let inner = panel_inner(line);
        let len = inner.chars().count();
        (
            len - inner.trim_start().chars().count(),
            len - inner.trim_end().chars().count(),
        )
    };
    // 126 columns = 122 inner cells: a pane exactly at the layout width.
    let capped = accounts_rows(&app, 126, 8);
    let (capped_lead, capped_trail) = blanks(&capped[1]);
    let (capped_row_lead, _) = blanks(&capped[2]);
    let capped_bar = first_bar_cells(&capped[2]);
    assert!(
        capped_bar > 0,
        "the 126-column row draws a 5h bar: {}",
        capped[2]
    );

    for w in [160u16, 200, 260] {
        let rows = accounts_rows(&app, w, 8);
        let (lead, trail) = blanks(&rows[1]);
        assert_eq!(
            lead, capped_lead,
            "no left margin opens at {w} columns: {}",
            rows[1]
        );
        assert!(
            trail <= capped_trail,
            "the header reaches the right edge at {w} columns: trail {trail} > {capped_trail}: {}",
            rows[1]
        );
        let (row_lead, _) = blanks(&rows[2]);
        assert_eq!(
            row_lead, capped_row_lead,
            "the account row starts where it does at the layout width ({w} columns)"
        );
        // The slack past the 122-cell layout; the bars take a third of it,
        // shared by two bars, so the 5h bar grows by a sixth (a cell either
        // way for rounding).
        // The fixture's row draws 118 cells at the layout width, inside a
        // list area of `w - 4` cells.
        let slack = usize::from(w) - 4 - 118;
        let grown = first_bar_cells(&rows[2]).saturating_sub(capped_bar);
        assert_eq!(
            grown,
            slack / 6,
            "the 5h bar grows by exactly its sixth of the {slack}-cell slack at {w} columns"
        );
    }
}

/// The fill fixture: an account with both a 5h and a 7d reading and a fresh
/// t/s figure, and a wide-glyph account with a 5h reading and no 7d reading,
/// so one row draws two bars and the other the 7d dash. Neither is active: an
/// active account spending tokens animates its mark every frame.
fn fill_app() -> App {
    fill_app_mode(None)
}

/// [`fill_app`] with the reset display set, so the fixture runs in clock and
/// both mode too.
fn fill_app_mode(display: Option<ResetDisplay>) -> App {
    let (a, mut a_readings) = profile("ax-main-", 95.0, 42.0, 3600);
    a_readings.usage.get_mut("ax-main-").unwrap().seven_day = Some(UsageWindow {
        utilization: 30.0,
        resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
    });
    let (b, b_readings) = profile("日本語-acct", 95.0, 10.0, 7200);
    let (mut config, readings) = config_with(vec![(a, a_readings), (b, b_readings)], None, vec![]);
    config.state.reset_display = display;
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store lock")
            .insert(name, info);
    }
    tps_fixture(&mut app, &["ax-main-"], 12.0);
    app
}

/// The fixture whose 122-cell layout draws the codex `↺ 12` chip whole on the
/// name's last cell: a 22-cell name, both windows reading without a reset (so
/// no wall-clock stamp claims room) and a fresh t/s figure. The chip's slot
/// (the laid-out gap 2 plus `↺ 12`) is paid by the name, which draws 21 of its
/// 22 cells; past the layout the fill restores that cell first.
fn laid_out_chip_app() -> App {
    let name = "abcdefghijklmnopqrstuv";
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: None,
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: None,
        }),
        ..UsageInfo::default()
    };
    let (config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store lock")
            .insert(name, info);
    }
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    tps_fixture(&mut app, &[name], 12.0);
    app
}

/// Past the layout width the fill fixture's table spans the panel. The rows are
/// hand-derived from the rule, never captured. The 122-cell layout (read off
/// the 126-column frame) is prefix 4, name 11 (the wide-glyph name's cells),
/// kind 16, timer slot 5, 5h 26, 7d 27, live 4, t/s 4, gaps 5 with the narrow
/// one at 1: a 118-cell row.
///
/// At 200 columns the list is 196 wide: slack 78, so the bars' collective
/// third is 26, each bar taking 13 (23-cell bars, 39- and 40-cell columns),
/// and the gaps take the other 52 = 5 x 10 + 2, the two leftmost gaps a cell
/// more: gaps 16, 12 (narrow), 15, 15, 15. At 204 the slack is 82, which
/// divides by neither 3 nor 6 nor the five gaps: the collective third is 27,
/// the 5h taking 13 (a 23-cell bar, a 39-cell column) and the 7d the odd
/// cell (14, a 24-cell bar, a 41-cell column), and the gaps take 55 =
/// 5 x 11: gaps 16, 12, 16, 16, 16. Fill is round-to-nearest (42% of 23 ->
/// 10, 30% of 23 -> 7, 10% of 23 -> 2; 42% of 24 -> 10, 30% of 24 -> 7);
/// the countdowns keep their laid-out room; the 7d dash right-aligns to the
/// rail `[` + the bar's cells + `]` + gap + the 3-cell `30%`, so it sits
/// under that `%`.
#[test]
fn the_fill_fixture_spans_the_panel_at_200_and_204_columns() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = fill_app();
    let at_200 = accounts_rows(&app, 200, 7);
    assert_eq!(
        at_200[1..4].to_vec(),
        vec![
            "│     account                    type                             5h                                                    7d                                                     live               t/s  │",
            "│ ❯   ax-main-                   —                              ⋯ [██████████░░░░░░░░░░░░░] 42% (1h 0m)                 [███████░░░░░░░░░░░░░░░░] 30% (3d 5h)                                       12 │",
            "│     日 本 語 -acct                —                              ⋯ [██░░░░░░░░░░░░░░░░░░░░░] 10% (2h 0m)                                             —                                                  │",
        ],
        "the 200-column table"
    );
    let at_204 = accounts_rows(&app, 204, 7);
    let expected_204 = vec![
        format!(
            "│     {}{:16}{}{:12}{:5}{}{:16}{}{:16}{}{:16}{} │",
            cell("account", 11),
            "",
            cell("type", 16),
            "",
            "",
            cell("5h", 39),
            "",
            cell("7d", 41),
            "",
            cell("live", 4),
            "",
            cell("t/s", 4),
        ),
        format!(
            "│ ❯   {}{:16}{}{:12}{}{}{:16}{}{:16}{:4}{:16}{} │",
            cell("ax-main-", 11),
            "",
            cell("—", 16),
            "",
            "   ⋯ ",
            cell("[██████████░░░░░░░░░░░░░] 42% (1h 0m)", 39),
            "",
            cell("[███████░░░░░░░░░░░░░░░░░] 30% (3d 5h)", 41),
            "",
            "",
            "",
            cell_right("12", 4),
        ),
        format!(
            "│     {}{:16}{}{:12}{}{}{:16}{}{:16}{:4}{:16}{:4} │",
            cell("日 本 語 -acct", 11),
            "",
            cell("—", 16),
            "",
            "   ⋯ ",
            cell("[██░░░░░░░░░░░░░░░░░░░░░] 10% (2h 0m)", 39),
            "",
            cell(&cell_right("—", 30), 41),
            "",
            "",
            "",
            "",
        ),
    ];
    assert_eq!(at_204[1..4].to_vec(), expected_204, "the 204-column table");
}

/// The fill fixture's frames at and below the 122-cell layout (126 columns
/// and under) are the base renderer's own frames for this exact fixture.
const FILL_FIXTURE_BASE_FRAMES: &[(u16, &[&str])] = &[
    (
        100,
        &[
            "╭─ ACCOUNTS ──────────────────────────────────────────────────────────────────────────── 2 claude ─╮",
            "│     account          type                   5h                              7d         live      │",
            "│ ❯   ax-main-         —                    ⋯ [████░░░░░░] 42% (1h 0m)        30%                  │",
            "│     日 本 語 -acct      —                    ⋯ [█░░░░░░░░░] 10% (2h 0m)          —                  │",
            "│                                                                                                  │",
            "│                                                                                                  │",
            "╰──────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
    ),
    (
        122,
        &[
            "╭─ ACCOUNTS ────────────────────────────────────────────────────────────────────────────────────────────────── 2 claude ─╮",
            "│     account        type                  5h                            7d                             live    t/s      │",
            "│ ❯   ax-main-       —                   ⋯ [████░░░░░░] 42% (1h 0m)      [███░░░░░░░] 30% (3d 5h)                 12     │",
            "│     日 本 語 -acct    —                   ⋯ [█░░░░░░░░░] 10% (2h 0m)                     —                                │",
            "│                                                                                                                        │",
            "│                                                                                                                        │",
            "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
    ),
    (
        126,
        &[
            "╭─ ACCOUNTS ────────────────────────────────────────────────────────────────────────────────────────────────────── 2 claude ─╮",
            "│     account         type                  5h                             7d                              live     t/s      │",
            "│ ❯   ax-main-        —                   ⋯ [████░░░░░░] 42% (1h 0m)       [███░░░░░░░] 30% (3d 5h)                   12     │",
            "│     日 本 語 -acct     —                   ⋯ [█░░░░░░░░░] 10% (2h 0m)                      —                                  │",
            "│                                                                                                                            │",
            "│                                                                                                                            │",
            "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
    ),
];

/// At and below the 122-cell layout nothing changes: the fill fixture's
/// frames at 100, 122 and 126 columns are byte-identical to the base
/// renderer's.
#[test]
fn the_fill_leaves_every_frame_at_or_below_the_layout_width_unchanged() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = fill_app();
    for (w, want) in FILL_FIXTURE_BASE_FRAMES {
        let rows = accounts_rows(&app, *w, 7);
        assert_eq!(
            rows.iter().map(String::as_str).collect::<Vec<_>>(),
            *want,
            "the {w}-column frame"
        );
    }
}

/// Every bracketed bar's interior cell count in a row, left to right.
fn bar_runs(row: &str) -> Vec<usize> {
    row.split('[')
        .skip(1)
        .filter_map(|rest| rest.split_once(']').map(|(bar, _)| bar.chars().count()))
        .collect()
}

/// The blank cells before and after a row's content inside the panel.
fn edge_blanks(row: &str) -> (usize, usize) {
    let inner = panel_inner(row);
    let len = inner.chars().count();
    (
        len - inner.trim_start().chars().count(),
        len - inner.trim_end().chars().count(),
    )
}

/// Across every width from one cell past the layout (127 columns) to 300, the
/// table starts where it does at the layout width, reaches the right edge
/// within the header's allowance there (its account row's t/s figure on the
/// last cell), the laid-out row plus its spread slack equals the list width
/// exactly, the 7d dash stays on the readings' rail, and no bar ever shrinks
/// as the panel widens.
#[test]
fn the_fill_spans_the_panel_monotonically_at_every_width_past_the_layout() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = fill_app();
    let readings = app.readings_snapshot();
    let capped = accounts_rows(&app, 126, 7);
    let (header_lead, header_trail) = edge_blanks(&capped[1]);
    let (row_lead, _) = edge_blanks(&capped[2]);
    let mut last_bars = bar_runs(&capped[2]);
    assert_eq!(last_bars, vec![10, 10], "two 10-cell bars at the layout");
    for w in 127u16..=300 {
        let rows = accounts_rows(&app, w, 7);
        let (lead, trail) = edge_blanks(&rows[1]);
        assert_eq!(lead, header_lead, "no left margin opens at {w} columns");
        assert!(
            trail <= header_trail,
            "the header reaches the right edge at {w} columns: trail {trail}"
        );
        let (lead, trail) = edge_blanks(&rows[2]);
        assert_eq!(lead, row_lead, "the account row starts in place at {w}");
        assert!(
            trail == 0 && rows[2].trim_end_matches(['│', ' ']).ends_with("12"),
            "the t/s figure draws whole on the last cell at {w}: {}",
            rows[2]
        );
        let widths = clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(usize::from(w) - 4);
        assert_eq!(
            widths.row_width() + widths.chip_w,
            usize::from(w) - 4,
            "the filled row spans the list exactly at {w}"
        );
        let pct_col = rows[2]
            .find("30%")
            .map(|b| rows[2][..b].chars().count() + 2);
        let dash_col = rows[3].rfind('—').map(|b| rows[3][..b].chars().count());
        assert_eq!(dash_col, pct_col, "the 7d dash sits on the rail at {w}");
        let bars = bar_runs(&rows[2]);
        assert_eq!(bars.len(), 2, "both bars draw at {w}: {}", rows[2]);
        assert!(
            bars[0].abs_diff(bars[1]) <= 1,
            "the bars share the collective third within a cell at {w}: {bars:?}"
        );
        assert!(
            bars[0] >= last_bars[0],
            "the bars never shrink as the panel widens: {} at {w} after {}",
            bars[0],
            last_bars[0]
        );
        last_bars = bars;
    }
}

/// A codex row's `↺ N` chip at a 21-cell claude name, where the 122-cell
/// layout fits the chip with not a cell to spare (row 116 + gap 2 + `↺ 12`):
/// under the layout (123 columns, where the name still pays for the chip), one
/// cell over it (127) and well past it, the chip draws whole. Past the layout
/// the claude name keeps its cells and the codex row starts in place, its
/// chip behind the 7d column and its blank live and t/s cells after it.
#[test]
fn a_codex_chip_at_its_tightest_fit_draws_whole_on_both_sides_of_the_layout() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "twenty-one-char-name-";
    assert_eq!(name.chars().count(), 21);
    let (p, r) = profile(name, 95.0, 42.0, 3600);
    let (config, _readings) = config_with(vec![(p, r)], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    // Past the layout, the codex row's blank live and t/s cells: the fill
    // widens their gaps with the panel.
    for (w, codex_tail) in [
        (123u16, None),
        (127, Some(12)),
        (160, Some(20)),
        (260, Some(48)),
    ] {
        let rows = accounts_rows(&app, w, 8);
        let chip_row = rows
            .iter()
            .find(|r| r.contains("cx1"))
            .expect("the codex row renders");
        assert!(
            chip_row.contains("↺ 12"),
            "the chip draws whole at {w}: {chip_row}"
        );
        if let Some(codex_tail) = codex_tail {
            assert!(
                rows.iter().any(|r| r.contains(name)),
                "the claude name draws whole at {w}: {rows:?}"
            );
            assert_eq!(
                edge_blanks(chip_row),
                (4, codex_tail),
                "the chip row starts in place and ends on its blank live and t/s cells at {w}: {chip_row}"
            );
        }
    }
}

/// The codex chip rides the laid-out row from the 126-column frame (its gap
/// shrinks to 2 and the name pays one cell, 21 of its uncharged 22), and
/// past the 122-cell layout the fill restores that name cell before it
/// splits anything. At 200 columns the list is 196 wide and the slack 74:
/// the name regains its cell, the bars take 73 / 6 = 12 cells each (22-cell
/// rails, 38- and 39-cell columns), and the other 49 spread over the five
/// gaps at 9 each, the leftmost four a cell more (gaps 12, 11, 12, 12, 11).
/// Fill is round-to-nearest over 22 cells: 42% -> 9, 30% -> 7. The expected
/// rows are hand-derived from that arithmetic.
#[test]
fn the_codex_chip_rides_the_laid_out_row_and_the_name_restores_first() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = laid_out_chip_app();
    let base = accounts_rows(&app, 126, 7);
    assert!(
        base.iter().any(|r| r.contains("↺ 12")),
        "the 126-column frame draws the chip whole: {base:?}"
    );
    let at_127 = accounts_rows(&app, 127, 7);
    let claude_127 = at_127
        .iter()
        .find(|r| r.contains("abcdefghijklmnopqrstuv"))
        .expect("the claude row renders");
    assert_eq!(
        bar_runs(claude_127),
        vec![10, 10],
        "the first slack cell restores the name, not a bar"
    );
    let rows = accounts_rows(&app, 200, 7);
    let expected_claude = vec![
        format!(
            "│     {}{:12}{}{:11}{:5}{}{:12}{}{:6}{:12}{}{:11}{} │",
            cell("account", 22),
            "",
            cell("type", 16),
            "",
            "",
            cell("5h", 38),
            "",
            cell("7d", 39),
            "",
            "",
            cell("live", 4),
            "",
            cell("t/s", 4),
        ),
        format!(
            "│ ❯   {}{:12}{}{:11}{}{}{:12}{}{:6}{:12}{:4}{:11}{} │",
            "abcdefghijklmnopqrstuv",
            "",
            cell("—", 16),
            "",
            "   ⋯ ",
            cell("[█████████░░░░░░░░░░░░░] 42%", 38),
            "",
            cell("[███████░░░░░░░░░░░░░░░] 30%", 39),
            "",
            "",
            "",
            "",
            cell_right("12", 4),
        ),
    ];
    assert_eq!(
        rows[1..3].to_vec(),
        expected_claude,
        "the header and claude row at 200 columns"
    );
    let expected_codex = format!(
        "│     {}{:12}{}{:11}{:5}{}{:12}{}{:2}{}{:12}{:4}{:11}{:4} │",
        cell("cx1", 22),
        "",
        cell("pro", 16),
        "",
        "",
        cell("—", 38),
        "",
        cell("—", 39),
        "",
        "↺ 12",
        "",
        "",
        "",
        "",
    );
    assert_eq!(
        rows[5], expected_codex,
        "the codex row keeps the chip whole at 200 columns"
    );
}

/// The chip the 126-column frame draws stays drawn at every wider width:
/// the codex row keeps its whole `↺ 12` behind the 7d column, its blank live
/// and t/s cells after it, and the claude row, which carries the same slot
/// blank, ends on the panel's last cell, at every width past the layout.
#[test]
fn the_chip_drawn_at_the_layout_stays_whole_at_every_wider_width() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = laid_out_chip_app();
    for (w, codex_tail) in [
        (127u16, 12),
        (132, 13),
        (139, 14),
        (160, 20),
        (200, 31),
        (300, 58),
    ] {
        let rows = accounts_rows(&app, w, 7);
        let codex = rows
            .iter()
            .find(|r| r.contains("cx1"))
            .expect("the codex row renders");
        assert!(
            codex.contains("↺ 12"),
            "the chip stays whole at {w} columns: {codex}"
        );
        assert_eq!(
            edge_blanks(codex),
            (4, codex_tail),
            "the codex row ends on its blank live and t/s cells at {w} columns: {codex}"
        );
        let claude = rows
            .iter()
            .find(|r| r.contains("abcdefghijklmnopqrstuv"))
            .expect("the claude row renders");
        assert_eq!(
            edge_blanks(claude).1,
            0,
            "the claude row ends on the panel's last cell at {w} columns: {claude}"
        );
    }
}

/// Past the layout every account row reaches the panel's right edge, whichever
/// of them carries a `↺ N` chip: three claude accounts, one holding two banked
/// resets, each with a fresh t/s figure, at 160 columns. Each row's t/s figure
/// ends on the panel's last content cell, so the chip's slot is paid on every
/// row and no row stops short of the border.
#[test]
fn every_account_row_reaches_the_right_edge_whichever_row_carries_a_chip() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    crate::testutil::write_claude_limit_resets("lr2c", 2, &["five_hour"], None, now);
    let names = ["lr2a", "lr2c", "lr2z"];
    let (config, readings) = config_with(
        names
            .iter()
            .map(|name| polled(name, 80.0, 40.0, 3600))
            .collect(),
        None,
        vec![],
    );
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store lock")
            .insert(name, info);
    }
    tps_fixture(&mut app, &names, 12.0);
    let rows = accounts_rows(&app, 160, 10);
    let row_of = |name: &str| -> &String {
        rows.iter()
            .find(|r| r.contains(name))
            .unwrap_or_else(|| panic!("a row for {name}: {rows:?}"))
    };
    assert!(
        row_of("lr2c").contains("↺ 2"),
        "the banked account draws its chip: {rows:?}"
    );
    for name in ["lr2a", "lr2z"] {
        assert!(
            !row_of(name).contains('↺'),
            "{name} draws no chip: {rows:?}"
        );
    }
    for name in names {
        assert_eq!(
            edge_blanks(row_of(name)).1,
            0,
            "{name} ends on the panel's last content cell at 160 columns: {rows:?}"
        );
    }
}

/// At 100 columns the table draws its 92 cells inside the 96-cell inner width
/// (the layout settles at name 8, kind 16, 5h 26, 7d 5, live 4, no t/s, gap 7),
/// so the pin is the whole frame.
#[test]
fn the_overview_table_at_100_columns_draws_92_cells_in_the_96_cell_inner_width() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("ax-main-", 95.0, 10.0, 3600);
    let usage = a_readings.usage.clone();
    let (config, _readings) = config_with(vec![(a, a_readings)], Some("ax-main-"), vec![]);
    let app = App::new(config);
    // The fixture's readings ride into the frame, so the pin covers a drawn
    // reading, not an all-dash row.
    for (name, info) in usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }

    let rows = accounts_rows(&app, 100, 8);
    assert_eq!(
        rows,
        vec![
            "╭─ ACCOUNTS ──────────────────────────────────────────────────────────────────────────── 1 claude ─╮",
            "│     account        type                    5h                               7d          live     │",
            "│ ❯ ✻ ax-main-       —                     ⋯ [█░░░░░░░░░] 10% (1h 0m)         —                    │",
            "│                                                                                                  │",
            "│                                                                                                  │",
            "│                                                                                                  │",
            "│                                                                                                  │",
            "╰──────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
        "the whole frame at 100 columns"
    );
}

/// Gap widening must work from the row's REAL width. `fixed_overview_width`
/// omits the TIMER_SLOT the row always renders, and widening gaps from that
/// undercounted figure overflows the row at narrow widths, clipping the tail
/// of the 5h column (observed at a 50-column pane: `[░░░░░]  0` with the `%`
/// pushed off-screen). Whenever the columns fit at all at minimum gaps, the
/// gap-widened layout must still fit.
#[test]
fn gap_widening_never_clips_the_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("ax-main", 95.0, 10.0, 3600);
    let (b, b_readings) = profile("ax-backup", 95.0, 20.0, 3600);
    let (config, readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("ax-main"),
        vec![],
    );
    let app = App::new(config);
    for width in 34u16..=200 {
        let w = clock_widths(width, &app, &readings);
        let min =
            fixed_overview_width(w.name, w.kind, w.five_hour, w.seven_day, w.live, 2) + TIMER_SLOT;
        if min > width as usize {
            // Below this the shrink loop has already bottomed out and the row
            // deliberately overflows-and-clips; gap widening isn't the cause.
            continue;
        }
        let used = fixed_overview_width(w.name, w.kind, w.five_hour, w.seven_day, w.live, w.gap)
            + TIMER_SLOT;
        assert!(
            used <= width as usize,
            "row overflows at width {width}: used {used} (gap {})",
            w.gap
        );
    }
}

/// A credentialed OAuth profile with no fetched `usage.plan` yet, so
/// `account_type_label` falls back to the token's `subscription_type` via
/// `PlanTier::from_subscription_type(..).display()`.
fn credentialed_profile(name: &str, subscription_type: &str) -> (Profile, ReadingsSnapshot) {
    (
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
            directories: Vec::new(),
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
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    scopes: None,
                    subscription_type: Some(subscription_type.into()),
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
        },
        ReadingsSnapshot::default(),
    )
}

/// The credentialed pulse arm must clamp the type-column label to
/// `widths.kind` exactly like the non-credentialed `fixed` arm does. A
/// long label ("Enterprise", 10 chars) must not overflow a narrow `kind`
/// column (6 chars) and bleed into the following gap/timer columns.
#[test]
fn credentialed_long_label_clamps_to_kind_width() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = credentialed_profile("acct", "enterprise");
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(60, &app, &readings);
    assert_eq!(
        widths.kind, 6,
        "test assumes a 6-wide kind column at this pane width"
    );

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let chars: Vec<char> = line_text(&line).chars().collect();

    // 2 = cursor slot, 2 = marker slot (both always exactly 2 chars).
    let start = 2 + 2 + widths.name + widths.gap;
    let kind_field: String = chars[start..start + widths.kind].iter().collect();
    assert_eq!(
        kind_field, "Enter…",
        "type column must truncate+pad to exactly `kind` width"
    );
    assert_eq!(
        chars[start + widths.kind],
        ' ',
        "type column must not bleed into the following gap/timer columns"
    );
}

// ── type cell: identity wave and no-data dash ─────────────────────────────

/// A credentialed OAuth profile, so the type cell takes the pulsing branch.
fn oauth_creds() -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "tok".into(),
            refresh_token: None,
            expires_at: None,
            scopes: None,
            subscription_type: Some("max".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// A row's identity wave runs, and under `reduce_motion` rests, at the row's
/// place in the drawn list, not its roster index: two disabled accounts above
/// `b` draw no row, so `b` draws first. Its sweep starts unstaggered (0ms flat,
/// 450ms the crest, 1444ms in its rest gap), and a still wave draws the plain
/// label, which a rest phase taken at roster index 2 would not: that phase
/// lands mid-sweep for the first drawn row.
#[test]
fn a_rows_wave_runs_and_rests_at_its_drawn_position() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let hidden = |name: &str| {
        let (mut p, r) = profile(name, 95.0, 10.0, 3600);
        p.disabled = true;
        (p, r)
    };
    let (mut b, b_readings) = profile("b", 95.0, 10.0, 3600);
    b.credentials = Some(oauth_creds());
    let (config, readings) = config_with(
        vec![hidden("x"), hidden("y"), (b, b_readings)],
        None,
        vec![],
    );
    let colors = |still: bool, elapsed_ms: u64| -> Vec<Option<ratatui::style::Color>> {
        let mut config = config.clone();
        config.state.reduce_motion = still;
        let mut app = App::new(config);
        app.anim_phase_ms = Some(elapsed_ms);
        let widths = clock_widths(110, &app, &readings);
        render_overview_row(&app, 2, &widths, false, true, &readings)
            .spans
            .iter()
            .map(|s| s.style.fg)
            .collect()
    };
    assert_ne!(
        colors(false, 0),
        colors(false, 450),
        "b, drawn first, starts its sweep unstaggered"
    );
    for elapsed_ms in [0, 450, 1444] {
        assert_eq!(
            colors(true, elapsed_ms),
            colors(false, 1444),
            "a still wave draws the plain label at {elapsed_ms}ms"
        );
    }
}

/// `reduce_motion` holds the provider wave still at every phase, while a
/// spinner on the same row keeps turning with the tick.
#[test]
fn reduce_motion_stills_the_provider_wave_but_not_the_spinner() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.credentials = Some(oauth_creds());
    let (mut b, b_readings) = profile("b", 95.0, 10.0, 3600);
    b.credentials = Some(oauth_creds());
    let (config, readings) = config_with(vec![(a, a_readings), (b, b_readings)], None, vec![]);

    let colors = |still: bool, elapsed_ms: u64| -> Vec<Option<ratatui::style::Color>> {
        let mut config = config.clone();
        config.state.reduce_motion = still;
        let mut app = App::new(config);
        app.anim_phase_ms = Some(elapsed_ms);
        let widths = clock_widths(110, &app, &readings);
        render_overview_row(&app, 1, &widths, false, true, &readings)
            .spans
            .iter()
            .map(|s| s.style.fg)
            .collect()
    };
    // Row 1's sweep: 994ms is its flat first frame, 1444ms its crest.
    assert_ne!(
        colors(false, 994),
        colors(false, 1444),
        "control: the row's type cell animates with motion on"
    );
    assert_eq!(
        colors(true, 994),
        colors(true, 1444),
        "the wave moved under reduce_motion"
    );
    // At 0ms row 1 sits in its rest gap: the plain, uncrested label.
    assert_eq!(
        colors(true, 1444),
        colors(false, 0),
        "a still wave draws the plain label"
    );

    let mut config = config.clone();
    config.state.reduce_motion = true;
    let mut app = App::new(config);
    app.deleting = Some(crate::profile::ProfileName::from("b"));
    let widths = clock_widths(110, &app, &readings);
    app.tick_count = 0;
    let first = line_text(&render_overview_row(
        &app, 1, &widths, false, true, &readings,
    ));
    app.tick_count = 1;
    let next = line_text(&render_overview_row(
        &app, 1, &widths, false, true, &readings,
    ));
    assert!(
        first.split_whitespace().take(2).eq(["⠋", "b"]),
        "the spinner leads the name: {first:?}"
    );
    assert!(
        next.split_whitespace().take(2).eq(["⠙", "b"]),
        "the spinner turns under reduce_motion: {next:?}"
    );
}

/// The type cell's index in a row's span list: cursor, marker, name, name pad,
/// gap, then the cell. Read positionally on purpose — identifying it by content
/// would collide with the 5h/7d cells, which render the same `—` whenever a
/// profile has no usage, which is exactly the fixture these tests use.
const KIND_SPAN: usize = 5;

/// A no-data dash is not a tier, so the identity wave must not carry it: a lone
/// glyph color-cycling next to the row's static faint dashes reads as live data.
/// Two frames at different phases compare equal, beside a control that animates
/// — without one, a harness that never animates anything passes this as "no
/// pulse".
#[test]
fn no_tier_type_cell_does_not_pulse() {
    let _home = crate::testutil::HomeSandbox::new();
    // The wave is Full-tier only; the test build defaults to `Full` and the
    // sandbox pins it explicitly.
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    // `something_new` is a claim clauth cannot classify, so the row has no tier
    // at all; `max` is the same row WITH one.
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a", "something_new"),
            credentialed_profile("b", "max"),
        ],
        None,
        vec![],
    );

    let snapshot = |idx: usize, phase_ms: u64| -> Vec<(String, Option<ratatui::style::Color>)> {
        let mut app = App::new(config.clone());
        app.anim_phase_ms = Some(phase_ms);
        let widths = clock_widths(110, &app, &readings);
        render_overview_row(&app, idx, &widths, false, true, &readings)
            .spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    };

    // NOT 450ms, the crest of the sweep. That phase is the
    // one value a ONE-CHARACTER label cannot express. `identity_wave_spans` weights
    // grapheme `i` by `crest = ((col − head).cos() · 0.5 + 0.5)²` — note the remap,
    // which is what turns the cosine's −1 into a 0 rather than a trough. A lone
    // grapheme sits at `col = 0`, and at progress 0.5 `head` is half a turn, so
    // `crest = ((−1) · 0.5 + 0.5)² = 0`: no tint, landing on the same base color
    // as the flat 0ms frame, whose `envelope = sin(0)` is 0 for its own reason.
    // A `—` cell would then compare equal at both phases whether or not it
    // pulsed, and the mutation deleting the guard stays green. 135ms is near the
    // peak `crest × envelope` for one grapheme, where the tint is observable.
    assert_eq!(
        snapshot(0, 0),
        snapshot(0, 135),
        "a no-tier row must render identically at two wave phases (no pulse)"
    );
    // Row 1 starts one stagger step into the cycle: 994ms is its sweep's flat
    // first frame.
    assert_ne!(
        snapshot(1, 994),
        snapshot(1, 994 + 135),
        "control: a row that HAS a tier really does animate, so the equality above is real"
    );
}

/// The dash joins the other no-data cells at `faint`, but only when it is the
/// whole cell: a row whose label is a REAL one keeps `dim` however it reached
/// the un-pulsed branch.
///
/// That leg is the one the `no_tier &&` conjunct exists for. An api-key row
/// on a generic host has a genuine `API` label and no recognized provider, so it
/// lands in the same un-pulsed branch a no-data dash does; without the conjunct
/// its label fades to `faint`, which reads as missing data.
#[test]
fn no_tier_type_cell_reads_faint_unless_something_real_shares_the_cell() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a", "something_new"),
            (
                Profile::new(
                    "d".to_string(),
                    Some("https://api.deepseek.com/anthropic".to_string()),
                    Some("sk-fixture".to_string()),
                ),
                ReadingsSnapshot::default(),
            ),
            (
                Profile::new("e".to_string(), None, None),
                ReadingsSnapshot::default(),
            ),
        ],
        None,
        vec![],
    );

    let cell = |idx: usize| -> (String, Option<ratatui::style::Color>) {
        let mut app = App::new(config.clone());
        app.anim_phase_ms = Some(0);
        let widths = clock_widths(110, &app, &readings);
        let span = render_overview_row(&app, idx, &widths, false, true, &readings).spans[KIND_SPAN]
            .clone();
        (span.content.to_string(), span.style.fg)
    };

    let (bare, bare_fg) = cell(0);
    assert_eq!(
        bare.trim_end(),
        "—",
        "fixture control: the cell is the dash"
    );
    assert_eq!(bare_fg, theme::faint().fg, "a bare dash is a no-data cell");

    let api_frames = claude_kind_frames(&mut App::new(config.clone()), 1, false, &readings);
    let api: String = api_frames[0]
        .iter()
        .map(|(text, _)| text.as_str())
        .collect();
    assert_eq!(
        api.trim_end(),
        "API",
        "fixture control: an api-key row carries a real label, not the dash"
    );
    let deepseek = theme::crest_rgb(theme::CrestProvider::DeepSeek);
    for hue in kind_cell_hues(&api_frames) {
        assert_ne!(
            Some(hue),
            theme::faint().fg,
            "a real label never fades, however it reached its branch"
        );
        assert!(
            on_segment(hue, TEXT_DIM_RGB, deepseek),
            "a DeepSeek label leans only toward its crest: {hue:?}"
        );
    }

    // An UNCREDENTIALED account reaches the same branch by a different route
    // (no credentials rather than no tier), and it fades too — the cell is empty
    // for the same reason, so it reads the same way. This one changed with the
    // no-data dash and had no leg of its own.
    let (uncredentialed, uncredentialed_fg) = cell(2);
    assert_eq!(
        uncredentialed.trim_end(),
        "—",
        "fixture control: an uncredentialed oauth row has no tier to show"
    );
    assert_eq!(
        uncredentialed_fg,
        theme::faint().fg,
        "a bare dash is a no-data cell whether or not credentials exist"
    );
}

// ── not-current mark: an unpolled row drawing a cached reading ────────────

/// The glyph an unpolled row that draws a cached reading carries in its
/// countdown slot.
const NOT_CURRENT_MARK: &str = "⋯";

/// The spans on a row whose trimmed content is the not-current mark.
fn mark_spans(line: &Line<'static>) -> Vec<Span<'static>> {
    line.spans
        .iter()
        .filter(|s| s.content.trim() == NOT_CURRENT_MARK)
        .cloned()
        .collect()
}

/// A refresh countdown matched by shape (a digit followed by `s`), never by its
/// exact value: the seconds figure truncates, so a literal `42s` flips to `41s`
/// the moment a millisecond passes between the insert and the render.
fn has_refresh_countdown(line: &Line<'static>) -> bool {
    line_text(line)
        .as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_digit() && w[1] == b's')
}

/// A Z.ai account with no api key and cached 5h/7d bars, named `tp`: no fetch
/// leg's work list holds a keyless provider account, so its bars are the last
/// reading clauth cached.
fn keyless_provider_profile() -> (Profile, ReadingsSnapshot) {
    let (mut p, readings) = third_party_profile(40.0, 20.0);
    p.base_url = Some("https://api.z.ai/api/anthropic".into());
    p.api_key = None;
    p.provider = Some(crate::providers::Provider::Zai);
    (p, readings)
}

/// Every way an account falls off both fetch legs' work lists while its row
/// still draws a reading: keyless provider (window bars, DeepSeek balance),
/// logged-out OAuth. Each carries one amber `⋯` where the countdown sits, at
/// both theme tiers, and keeps the row's width. A polled sibling with a
/// scheduled refresh keeps its countdown and gets no mark.
#[test]
fn an_unpolled_row_drawing_a_reading_carries_an_amber_not_current_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    // `profile` builds a credential-less OAuth account: logged out.
    let logged_out = profile("c", 95.0, 10.0, 3600);
    let (mut keyless_deepseek, keyless_deepseek_readings) = deepseek_profile("d", &["1.71 USD"]);
    keyless_deepseek.api_key = None;
    let (mut polled, polled_readings) = profile("p", 95.0, 10.0, 3600);
    polled.credentials = Some(oauth_creds());
    let (config, readings) = config_with(
        vec![
            keyless_provider_profile(),
            logged_out,
            (keyless_deepseek, keyless_deepseek_readings),
            (polled, polled_readings),
        ],
        None,
        vec![],
    );
    let unpolled = [
        (0, "keyless provider"),
        (1, "logged-out oauth"),
        (2, "keyless deepseek balance"),
    ];
    let polled_idx = 3;

    let mut mark_fg_per_tier = Vec::new();
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = crate::testutil::TierSandbox::new(tier);
        let app = App::new(config.clone());
        // Every row holds a scheduled refresh in the shared map, so only the
        // work-list rule can keep a countdown off the unpolled rows.
        if let Ok(mut m) = app.next_refresh_per_profile.lock() {
            for name in ["c", "p"] {
                m.insert(
                    FetchLeg::OAuth.key(ProfileName::from(name)),
                    now_ms() + 42_000,
                );
            }
            for name in ["tp", "d"] {
                m.insert(
                    FetchLeg::ThirdParty.key(ProfileName::from(name)),
                    now_ms() + 42_000,
                );
            }
        }
        let widths = clock_widths(110, &app, &readings);
        let row = |idx: usize| render_overview_row(&app, idx, &widths, false, true, &readings);

        let control = row(polled_idx);
        assert!(
            has_refresh_countdown(&control),
            "control ({tier:?}): the polled row shows its countdown: {}",
            line_text(&control)
        );
        assert!(
            mark_spans(&control).is_empty(),
            "a polled row carries no not-current mark ({tier:?}): {}",
            line_text(&control)
        );

        for (idx, what) in unpolled {
            let line = row(idx);
            let marks = mark_spans(&line);
            assert_eq!(
                marks.len(),
                1,
                "a {what} row drawing a reading carries one `⋯` ({tier:?}): {}",
                line_text(&line)
            );
            assert_eq!(
                marks[0].style.fg,
                Some(theme::warning_color()),
                "the {what} row's `⋯` is amber ({tier:?})"
            );
            assert!(
                !has_refresh_countdown(&line),
                "the {what} row claims no refresh ({tier:?}): {}",
                line_text(&line)
            );
            assert_eq!(
                line.width(),
                control.width(),
                "the {what} row's mark keeps the slot's width in cells ({tier:?})"
            );
        }
        mark_fg_per_tier.push(theme::warning_color());
    }
    assert_ne!(
        mark_fg_per_tier[0], mark_fg_per_tier[1],
        "control: the two tier pins resolve different colors, so both legs ran"
    );
}

/// A setup token the probe refused marks the account's name with `⊘`, as an
/// expired or mis-filled setup token does (the same credential, the same
/// re-mint), and its countdown slot stays blank: it rests, so no countdown
/// follows. A probed row whose token serves wears no mark, and neither does a
/// dead api key's row, whose fix is another.
#[test]
fn a_refused_setup_token_marks_its_name_and_leaves_the_countdown_blank() {
    let _home = crate::testutil::HomeSandbox::new();
    let probed = |name: &str, status: FetchStatus| {
        // 30s past the hour, so the row's `1h 0m` holds while the test runs.
        let (mut p, mut r) = profile(name, 95.0, 10.0, 3630);
        p.usage_probe = true;
        p.has_long_lived_sidecar = true;
        p.setup_token_digest = Some(7);
        r.fetch_status.insert(name.to_string(), status);
        (p, r)
    };
    let dead_key = {
        let (p, mut r) = third_party_profile(40.0, 20.0);
        r.fetch_status
            .insert(p.name.to_string(), FetchStatus::AuthExpired);
        (p, r)
    };
    let key_name = dead_key.0.name.clone();
    let key_fp = crate::usage::profile_credential_fingerprint(&dead_key.0).expect("a key");
    let (config, readings) = config_with(
        vec![
            probed("refused", FetchStatus::AuthExpired),
            probed("live", FetchStatus::Fresh),
            dead_key,
        ],
        None,
        vec![],
    );
    let app = App::new(config);
    if let Ok(mut m) = app.third_party_broken.lock() {
        m.insert("refused".to_string(), 7);
        m.insert(key_name.to_string(), key_fp);
    }
    // The tick that lands the refusal publishes a countdown before the verdict
    // lands, so the refused row's slot must stay blank with one in the map.
    if let Ok(mut m) = app.next_refresh_per_profile.lock() {
        m.insert(
            FetchLeg::OAuth.key(ProfileName::from("refused")),
            now_ms() + 42_000,
        );
    }
    let widths = clock_widths(110, &app, &readings);
    let row = |idx: usize| {
        line_text(&render_overview_row(
            &app, idx, &widths, false, true, &readings,
        ))
    };

    let refused = row(0);
    assert_eq!(
        refused,
        "  ⊘ refused    —                     [█░░░░░░░░░] 10% (1h 0m)                    —                         "
    );
    assert!(!refused.contains(NOT_CURRENT_MARK), "{refused}");
    assert!(!has_refresh_countdown(&render_overview_row(
        &app, 0, &widths, false, true, &readings
    )));

    let live = row(1);
    assert!(!live.contains('⊘'), "{live}");
    assert_eq!(
        live.chars().count(),
        refused.chars().count(),
        "the mark keeps the slot"
    );

    let dead_key = row(2);
    assert!(!dead_key.contains('⊘'), "{dead_key}");
}

/// The mark says the figures beside it are old; a row with nothing cached has
/// no figures, so its slot stays blank however unpolled the account is. A
/// polled account whose first refresh is not scheduled yet gets no mark either:
/// a leg will fetch it.
#[test]
fn a_row_with_no_reading_or_a_polled_account_gets_no_not_current_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (keyless_empty, _) = keyless_provider_profile();
    let (logged_out_empty, _) = profile("c", 95.0, 10.0, 3600);
    let (mut polled_unscheduled, polled_readings) = profile("p", 95.0, 10.0, 3600);
    polled_unscheduled.credentials = Some(oauth_creds());
    let (config, readings) = config_with(
        vec![
            (keyless_empty, ReadingsSnapshot::default()),
            (logged_out_empty, ReadingsSnapshot::default()),
            (polled_unscheduled, polled_readings),
        ],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    for (idx, what) in [
        (0, "keyless provider with nothing cached"),
        (1, "logged-out oauth with nothing cached"),
        (
            2,
            "polled oauth with a reading and no refresh scheduled yet",
        ),
    ] {
        let line = render_overview_row(&app, idx, &widths, false, true, &readings);
        assert!(
            mark_spans(&line).is_empty(),
            "a {what} row carries no `⋯`: {}",
            line_text(&line)
        );
    }
    // Fixture control: the polled row really draws its reading, so its missing
    // mark is the work-list rule and not an empty row.
    let polled_line = render_overview_row(&app, 2, &widths, false, true, &readings);
    assert!(
        line_text(&polled_line).contains("10%"),
        "control: the polled row draws its 5h reading: {}",
        line_text(&polled_line)
    );
}

/// "Draws a reading" means what the row draws at this width: a pane too narrow
/// for the 7d column hides a 7d-only reading, so that row is dashes and keeps a
/// blank slot; the same row at full width draws its 7d bar and carries the mark.
#[test]
fn a_narrow_pane_hiding_the_7d_column_leaves_a_7d_only_row_unmarked() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (logged_out, _) = profile("s7", 95.0, 10.0, 3600);
    let seven_only = UsageInfo {
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400)),
        }),
        ..UsageInfo::default()
    };
    let (config, readings) = config_with(
        vec![(
            logged_out,
            snap_with_usage(ReadingsSnapshot::default(), "s7", seven_only),
        )],
        None,
        vec![],
    );
    let app = App::new(config);

    let narrow = clock_widths(50, &app, &readings);
    assert_eq!(
        narrow.seven_day, 0,
        "fixture control: 50 cells drop the 7d column"
    );
    let narrow_line = render_overview_row(&app, 0, &narrow, false, true, &readings);
    assert!(
        mark_spans(&narrow_line).is_empty(),
        "a row whose only reading sits in a hidden column draws dashes, so no `⋯`: {}",
        line_text(&narrow_line)
    );

    let wide = clock_widths(110, &app, &readings);
    assert!(
        wide.seven_day > 0,
        "fixture control: 110 cells keep the 7d column"
    );
    let wide_line = render_overview_row(&app, 0, &wide, false, true, &readings);
    assert_eq!(
        mark_spans(&wide_line).len(),
        1,
        "control: the same row drawing its 7d bar carries the mark: {}",
        line_text(&wide_line)
    );

    // Every 7d tier the shrink loop can pick, the narrowest (`%` only) and the
    // bar without its reset included: whenever the column draws, its figure is
    // on the row and the mark is beside it; whenever it is gone, no mark.
    let mut tiers_seen = std::collections::BTreeSet::new();
    for width in 40..=120u16 {
        let widths = clock_widths(width, &app, &readings);
        let line = render_overview_row(&app, 0, &widths, false, true, &readings);
        let marks = mark_spans(&line).len();
        if widths.seven_day > 0 {
            tiers_seen.insert(widths.seven_day);
            assert!(
                line_text(&line).contains("30%"),
                "fixture control at {width} cells: the 7d column draws its figure: {}",
                line_text(&line)
            );
            assert_eq!(marks, 1, "{width} cells draw the 7d figure, so one `⋯`");
        } else {
            assert_eq!(marks, 0, "{width} cells hide the 7d column, so no `⋯`");
        }
    }
    assert!(
        tiers_seen.len() >= 2,
        "fixture control: the sweep crosses a narrow 7d tier and the full one: {tiers_seen:?}"
    );
}

/// A row's snapshot entry is not a drawn reading: an unpolled provider account
/// whose cached stats hold rows but no 5h/7d bars draws dashes (no `⋯`), and an
/// unpolled DeepSeek account whose stats hold no balance row draws `—` in its
/// balance cell (no `⋯`). Each sits beside its drawing twin as the control.
#[test]
fn an_unpolled_row_with_stats_but_nothing_drawn_gets_no_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (keyless, mut keyless_readings) = keyless_provider_profile();
    if let Some(stats) = keyless_readings.third_party.get_mut("tp") {
        stats.bars.clear();
        stats.rows.push(crate::providers::StatRow {
            label: "credits".into(),
            value: "12.00 USD".into(),
            kind: crate::providers::StatRowKind::Body,
            raw: None,
        });
    }
    let (mut ds_empty, ds_empty_readings) = deepseek_profile("d0", &[]);
    ds_empty.api_key = None;
    let (mut ds_balance, ds_balance_readings) = deepseek_profile("d1", &["1.71 USD"]);
    ds_balance.api_key = None;
    let (config, readings) = config_with(
        vec![
            (keyless, keyless_readings),
            (ds_empty, ds_empty_readings),
            (ds_balance, ds_balance_readings),
        ],
        None,
        vec![],
    );
    assert!(
        readings
            .third_party
            .get("tp")
            .is_some_and(|s| s.bars.is_empty()),
        "fixture control: the keyless row holds stats with no bars"
    );
    let app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    let row = |idx: usize| render_overview_row(&app, idx, &widths, false, true, &readings);

    for (idx, what) in [
        (0, "keyless provider with stats and no bars"),
        (1, "keyless deepseek with no balance row"),
    ] {
        let line = row(idx);
        assert!(
            mark_spans(&line).is_empty(),
            "a {what} draws no figure, so no `⋯`: {}",
            line_text(&line)
        );
    }
    assert_eq!(
        mark_spans(&row(2)).len(),
        1,
        "control: a keyless deepseek drawing its balance carries the mark: {}",
        line_text(&row(2))
    );
}

/// The third-party leg admits only a profile its entry constructor builds an
/// entry for: a plain api key with no endpoint and no provider is on neither
/// fetch leg, so a cached OAuth reading on its row (left from a login it no
/// longer holds) is marked. A key alone is not the leg's membership rule.
#[test]
fn a_key_with_no_endpoint_is_unpolled_and_its_cached_reading_is_marked() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (mut keyed, keyed_readings) = profile("k", 95.0, 10.0, 3600);
    keyed.api_key = Some("sk-fixture".into());
    let (mut polled, polled_readings) = profile("p", 95.0, 10.0, 3600);
    polled.credentials = Some(oauth_creds());
    let (config, readings) = config_with(
        vec![(keyed, keyed_readings), (polled, polled_readings)],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    let keyed_line = render_overview_row(&app, 0, &widths, false, true, &readings);
    assert_eq!(
        mark_spans(&keyed_line).len(),
        1,
        "a key with no endpoint fetches nothing, so its drawn reading is marked: {}",
        line_text(&keyed_line)
    );
    let polled_line = render_overview_row(&app, 1, &widths, false, true, &readings);
    assert!(
        mark_spans(&polled_line).is_empty(),
        "control: a logged-in sibling is polled: {}",
        line_text(&polled_line)
    );
}

// ── stale (past-reset) window fade ────────────────────────────────────────

/// Locates the 5h bracketed bar's `[`, fill, and `%` spans by content — the
/// row's only `[` (the 7d column has no synthesized window in the `profile()`
/// fixture, so it renders a bare `—`).
fn bar_fade_spans(line: &Line<'static>) -> (Style, Style, Style) {
    let idx = line
        .spans
        .iter()
        .position(|s| s.content == "[")
        .expect("the 5h bracket renders");
    (
        line.spans[idx].style,
        line.spans[idx + 1].style,
        line.spans[idx + 3].style,
    )
}

/// A past-reset 5h window is a frozen pre-reset reading: its bar fill and `%`
/// fade to `theme::faint()`. A sibling at the SAME utilization with a future
/// reset proves the difference is staleness, not the percentage — a mutation
/// dropping the fade entirely would still pass a same-value comparison, so the
/// control keeps a real (non-faint) util color to red against.
#[test]
fn stale_window_fades_bar_fill_and_percent() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (stale, stale_readings) = profile("a", 95.0, 73.0, -60); // reset 60s in the past
    let (live, live_readings) = profile("b", 95.0, 73.0, 3600); // reset in 1h
    let (config, readings) = config_with(
        vec![(stale, stale_readings), (live, live_readings)],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(110, &app, &readings);

    let stale_line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let live_line = render_overview_row(&app, 1, &widths, false, true, &readings);
    let (stale_bracket, stale_fill, stale_pct) = bar_fade_spans(&stale_line);
    let (live_bracket, live_fill, live_pct) = bar_fade_spans(&live_line);

    assert_ne!(
        live_fill.fg,
        theme::faint().fg,
        "control: a live window's fill keeps its real util color"
    );
    assert_ne!(
        live_pct.fg,
        theme::faint().fg,
        "control: a live window's % keeps its real util color"
    );
    assert_eq!(
        stale_fill.fg,
        theme::faint().fg,
        "a past-reset window's fill fades"
    );
    assert_eq!(
        stale_pct.fg,
        theme::faint().fg,
        "a past-reset window's % fades"
    );
    assert_eq!(
        stale_bracket.fg, live_bracket.fg,
        "brackets stay dim regardless of staleness"
    );
}

// ── fallback chain panel: auto-sizing + row trailers ─────────────────────

/// Content that fits gets exactly its own height (rows + 2 border), leaving the
/// rest to the accounts table.
#[test]
fn chain_panel_height_fits_its_content() {
    assert_eq!(chain_panel_height(6, 20), 8, "6 rows + 2 border");
}

/// A long chain is capped so the accounts table keeps its `ACCOUNTS_MIN` rows —
/// accounts wins the vertical budget.
#[test]
fn chain_panel_height_caps_so_accounts_keeps_minimum() {
    assert_eq!(chain_panel_height(30, 20), 20 - ACCOUNTS_MIN);
}

/// A terminal too short for both floors the chain at 3 and never panics on the
/// clamp (max_chain saturates to 0 below the accounts minimum).
#[test]
fn chain_panel_height_floors_at_three_without_panicking() {
    assert_eq!(chain_panel_height(5, 6), 3);
    assert_eq!(chain_panel_height(0, 0), 3);
}

/// The projected switch target carries the compact `↲ ~eta` hint on its OWN row
/// (not a trailing caption), parked at the shared trailer column just past the
/// content — NOT flung out to the panel's right edge.
#[test]
fn chain_row_switch_hint_rides_the_target_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    let app = App::new(config);
    let cfg = app.config();
    let row = chain_row(
        &cfg,
        &crate::profile::ProfileName::from("a"),
        ChainRowCtx {
            index: 0,
            last: 0,
            name_w: 8,
            gauge_w: GAUGE_W,
            reading_w: 3,
            thr_w: 3,
            figure_inline: true,
            reason: None,
            switch_eta: Some(7200),
            pct: Some(10.0),
        },
    );
    let base = row.base_width();
    let line = row.into_line(base + TRAILER_GAP, 60);
    let text = line_text(&line);
    assert!(text.contains("↲ ~"), "target row carries the hint: {text}");
    let hint_w = Span::raw(format!("↲ ~{}", humanize_duration(7200))).width();
    assert_eq!(
        line.width(),
        base + TRAILER_GAP + hint_w,
        "the hint sits at the trailer column, not the panel edge: {text}",
    );
    assert!(
        line.width() < 60,
        "a 60-wide panel must leave slack past the hint: {text}",
    );
}

/// Every projected hop carries the same `↲` glyph, the preferred (home) member
/// included — the destination never changes the marker, and neither the old
/// `↩` nor a `⌂` exists on this surface.
#[test]
fn chain_row_renders_every_projected_hop_with_the_return_glyph() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut home, home_readings) = profile("home", 95.0, 10.0, 3600);
    home.preferred = true;
    let (plain, plain_readings) = profile("plain", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(
        vec![(home, home_readings), (plain, plain_readings)],
        Some("plain"),
        vec!["home", "plain"],
    );
    let app = App::new(config);
    let cfg = app.config();

    let hint = |name: &str| {
        let row = chain_row(
            &cfg,
            &crate::profile::ProfileName::from(name),
            ChainRowCtx {
                index: 0,
                last: 0,
                name_w: 8,
                gauge_w: GAUGE_W,
                reading_w: 3,
                thr_w: 3,
                figure_inline: true,
                reason: None,
                switch_eta: Some(7200),
                pct: Some(10.0),
            },
        );
        let base = row.base_width();
        line_text(&row.into_line(base + TRAILER_GAP, 60))
    };

    let home_hint = hint("home");
    assert!(
        home_hint.contains('↲') && !home_hint.contains('↩') && !home_hint.contains('⌂'),
        "a switch onto the preferred member keeps the plain return glyph: {home_hint}",
    );
    let plain_hint = hint("plain");
    assert!(
        plain_hint.contains('↲') && !plain_hint.contains('↩') && !plain_hint.contains('⌂'),
        "a switch onto a non-preferred member keeps the plain glyph: {plain_hint}",
    );
}

/// Every trailer in the panel lands in ONE column, and that column tracks the
/// widest row's content rather than the panel width. The regression this pins:
/// padding each row out to `width` stranded the markers at the far right edge of
/// a wide panel, cells away from the data they mark.
#[test]
fn fallback_panel_parks_trailers_next_to_the_content() {
    let _home = crate::testutil::HomeSandbox::new();
    // `ghost` sits in the chain with no profile behind it, so its row renders
    // the short `missing` arm. Leading with it proves the column is measured off
    // the WIDEST row rather than whichever one happens to come first.
    let (short, short_readings) = polled("ab", 100.0, 10.0, 3600);
    let (long, long_readings) = polled("a-much-longer-name", 100.0, 10.0, 3600);
    let (mut config, readings) = config_with(
        vec![(short, short_readings), (long, long_readings)],
        Some("ab"),
        vec!["ghost", "ab", "a-much-longer-name"],
    );
    config.state.auth_broken.push("ab".into());
    let app = App::new(config);

    let wide = 120;
    let lines = fallback_flow_lines(&app, wide, &readings).0;
    let marked = lines
        .iter()
        .find(|l| line_text(l).contains('×'))
        .expect("the auth-broken member shows its marker");
    assert!(
        marked.width() < wide / 2,
        "the marker parks by the content, not the panel edge: {:?} in a {wide}-wide panel",
        line_text(marked),
    );
    // The marked row carries the SHORTER name, so its marker can only sit past
    // its own content if the column came from the longer row.
    let unmarked = lines
        .iter()
        .find(|l| line_text(l).contains("a-much-longer-name"))
        .expect("the longer member renders");
    let marker_w = reason_marker(&BlockedReason::AuthBroken).width();
    assert_eq!(
        marked.width(),
        unmarked.width() + TRAILER_GAP + marker_w,
        "the trailer column is measured off the WIDEST row's content:\n{:?}\n{:?}",
        line_text(marked),
        line_text(unmarked),
    );
}

/// Thresholds of differing digit counts left-pad so the `%` signs stack,
/// instead of leaving a ragged edge between a `95%` row and a `100%` row.
#[test]
fn chain_rows_align_the_threshold_percent_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let (ninety_five, ninety_five_readings) = profile("a", 95.0, 10.0, 3600);
    let (hundred, hundred_readings) = profile("b", 100.0, 10.0, 3600);
    let (config, readings) = config_with(
        vec![
            (ninety_five, ninety_five_readings),
            (hundred, hundred_readings),
        ],
        Some("a"),
        vec!["a", "b"],
    );
    let app = App::new(config);
    let texts: Vec<String> = fallback_flow_lines(&app, 60, &readings)
        .0
        .iter()
        .map(line_text)
        .collect();
    let a = texts.iter().find(|t| t.contains(" 95%")).expect("95% row");
    let b = texts.iter().find(|t| t.contains("100%")).expect("100% row");
    assert_eq!(
        a.find(" 95%").map(|i| i + 4),
        b.find("100%").map(|i| i + 4),
        "the two rows' `%` signs must land in the same column:\n{a}\n{b}",
    );
}

/// A row can be BOTH the projected switch target and blocked: the walk's
/// headroom pass only prefers a fresh candidate and falls through to a
/// stale-but-unexhausted one, so a
/// stale/soft-blocked member can still be `To`'s pick. With room for both, the
/// row shows the hint AND the marker rather than silently dropping the
/// imminent-switch projection.
#[test]
fn chain_row_shows_both_switch_hint_and_reason_marker_when_they_fit() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    let app = App::new(config);
    let cfg = app.config();
    let row = chain_row(
        &cfg,
        &crate::profile::ProfileName::from("a"),
        ChainRowCtx {
            index: 0,
            last: 0,
            name_w: 8,
            gauge_w: GAUGE_W,
            reading_w: 3,
            thr_w: 3,
            figure_inline: true,
            reason: Some(BlockedReason::AuthBroken),
            switch_eta: Some(7200),
            pct: Some(10.0),
        },
    );
    let col = row.base_width() + TRAILER_GAP;
    let text = line_text(&row.into_line(col, 60));
    assert!(text.contains('×'), "auth-broken shows the × marker: {text}");
    assert!(text.contains("↲ ~"), "and the switch hint: {text}");
}

/// Too narrow for the pair: the marker (the persistent block signal) survives
/// and the hint drops rather than the row overflowing or the marker vanishing.
/// Derives the width thresholds from the row's own natural content width
/// (`base_width`) instead of hand-counting cells, which is brittle against
/// gauge/figure formatting changes.
#[test]
fn chain_row_drops_switch_hint_before_reason_marker_when_narrow() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    let app = App::new(config);
    let cfg = app.config();

    let build = || {
        chain_row(
            &cfg,
            &crate::profile::ProfileName::from("a"),
            ChainRowCtx {
                index: 0,
                last: 0,
                name_w: 8,
                gauge_w: GAUGE_W,
                reading_w: 3,
                thr_w: 3,
                figure_inline: true,
                reason: Some(BlockedReason::AuthBroken),
                switch_eta: Some(7200),
                pct: Some(10.0),
            },
        )
    };
    let col = build().base_width() + TRAILER_GAP;
    let marker_w = reason_marker(&BlockedReason::AuthBroken).width();
    let hint_w = Span::raw(format!("↲ ~{}", humanize_duration(7200))).width();

    // Room for the marker alone at the trailer column, but not the hint (+1 sep)
    // beside it.
    let width = col + marker_w;
    assert!(
        width < col + hint_w + 1 + marker_w,
        "test width must sit strictly below the pair's requirement"
    );
    let text = line_text(&build().into_line(col, width));
    assert!(
        text.contains('×'),
        "marker survives at narrow width: {text}"
    );
    assert!(!text.contains('↲'), "hint drops first: {text}");
}

/// End to end: an auth-broken chain member surfaces its × marker in the overview
/// fallback panel — exercises the kick-lift read + `blocked_reason` wiring.
#[test]
fn fallback_panel_marks_a_blocked_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 95.0, 10.0, 3600);
    let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec!["a"]);
    config.state.auth_broken.push("a".into());
    let app = App::new(config);
    let joined = fallback_flow_lines(&app, 60, &readings)
        .0
        .iter()
        .map(line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains('×'),
        "blocked member shows × in the panel:\n{joined}"
    );
}

// ── live-session `active` column ─────────────────────────────────────────────

/// One live session's registry row. `start_profile` doubles as the account it is
/// on: a session that never swapped runs where it launched, and the swap
/// attribution itself is pinned in `live_sessions.rs`'s own tests.
fn live_row(
    session_id: &str,
    member: &str,
    follows_chain: bool,
) -> crate::live_sessions::LiveSession {
    crate::live_sessions::LiveSession {
        follows_chain,
        ..crate::testutil::live_row(session_id, member)
    }
}

/// The cell sitting under the `live` header on `row`, padding included, so the
/// pin is an exact value AND proves the cell is aligned under its own header.
fn live_cell_text(widths: &OverviewWidths, row: &Line<'static>) -> String {
    let header = line_text(&overview_header(widths, false));
    let col = header
        .find("live")
        .expect("the accounts table carries a `live` header");
    line_text(row).chars().skip(col).take(widths.live).collect()
}

/// The column answers "how many `clauth start` sessions are on this account",
/// with `⇄` marking that at least one of them can be moved by the chain. It is
/// DISTINCT from the leading active mark (✻), which names the one profile a bare
/// `claude` authenticates as — an account can carry either, both, or neither.
/// That split is why the header reads `live`: `active` is the mark's sense
/// app-wide.
#[test]
fn the_live_column_counts_live_sessions_and_marks_chain_followers() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            profile("main", 95.0, 10.0, 3600),
            profile("spare", 95.0, 20.0, 3600),
        ],
        Some("main"),
        vec![],
    );
    let mut app = App::new(config);
    app.live_sessions = crate::live_sessions::LiveTally::of([
        live_row("4242-0", "main", true),
        live_row("4242-1", "main", false),
        live_row("4242-2", "spare", false),
    ]);

    let widths = clock_widths(160, &app, &readings);
    let main = render_overview_row(&app, 0, &widths, false, false, &readings);
    let spare = render_overview_row(&app, 1, &widths, false, false, &readings);

    assert_eq!(
        live_cell_text(&widths, &main),
        "2  ⇄",
        "two sessions, one of them steerable"
    );
    assert_eq!(
        live_cell_text(&widths, &spare),
        "1   ",
        "a pinned session still holds the account and burns its window, but no `⇄`"
    );
}

/// `humanize_duration` goes 7 chars wide once the 7d reset lands in the 10h–23h
/// band with double-digit minutes (`10h 20m`), and the 26-cell 7d tier was sized
/// for the 6-char ceiling (`6d 23h`). The overflow leaks past the column's right
/// edge and shoves every column after it — including `live` — one cell right, so
/// the `live` header no longer lines up with its cell. Pinning the cell under the
/// header catches both the overflow and any future change to the budget.
#[test]
fn live_cell_stays_under_header_when_7d_reset_is_two_digit_hours() {
    let _home = crate::testutil::HomeSandbox::new();
    let (p, mut p_readings) = profile("main", 95.0, 10.0, 3600);
    if let Some(ref mut usage) = p_readings.usage.get_mut("main") {
        // 37200s = 10h 20m → `humanize_duration` emits the 7-char form.
        usage.seven_day = Some(UsageWindow {
            utilization: 95.0,
            resets_at: Some(countdown_reset_in(37_200)),
        });
    }
    let (config, readings) = config_with(vec![(p, p_readings)], Some("main"), vec![]);
    let mut app = App::new(config);
    app.live_sessions = crate::live_sessions::LiveTally::of([live_row("4242-0", "main", true)]);

    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);

    assert_eq!(
        live_cell_text(&widths, &row),
        "1  ⇄",
        "the 7d reset suffix must not push the live cell past its header"
    );
}

/// Zero renders as nothing — a zero count is hidden rather than printed, and a
/// table full of `0`s would drown the accounts that do host something.
#[test]
fn an_account_with_no_live_sessions_renders_a_blank_live_cell() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![profile("main", 95.0, 10.0, 3600)],
        Some("main"),
        vec![],
    );
    let mut app = App::new(config);
    app.live_sessions = crate::live_sessions::LiveTally::of([live_row("4242-0", "other", true)]);

    let widths = clock_widths(160, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);

    assert_eq!(live_cell_text(&widths, &row), "    ");
}

/// The column is budgeted on WIDTH alone. Were it budgeted on whether anything
/// is live, the whole table would reflow the moment someone ran `clauth start`
/// and reflow back when that session exited — so an empty fleet must lay the
/// table out exactly as a busy one does.
#[test]
fn the_live_column_holds_its_place_while_nothing_is_live() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![profile("main", 95.0, 10.0, 3600)],
        Some("main"),
        vec![],
    );
    let mut app = App::new(config);

    let idle_widths = clock_widths(160, &app, &readings);
    let idle_header = line_text(&overview_header(&idle_widths, false));
    let idle_row = line_text(&render_overview_row(
        &app,
        0,
        &idle_widths,
        false,
        false,
        &readings,
    ));

    app.live_sessions = crate::live_sessions::LiveTally::of([live_row("4242-0", "main", true)]);
    let busy_widths = clock_widths(160, &app, &readings);
    let busy_header = line_text(&overview_header(&busy_widths, false));
    let busy_row = line_text(&render_overview_row(
        &app,
        0,
        &busy_widths,
        false,
        false,
        &readings,
    ));

    assert_eq!(idle_header, busy_header, "the header must not move");
    let col = idle_header.find("live").expect("a `live` header");
    assert_eq!(
        idle_row.chars().take(col).collect::<String>(),
        busy_row.chars().take(col).collect::<String>(),
        "no column left of `live` may shift when a session appears"
    );
}

/// A column that overflows its row is not dropped, it is CLIPPED — and the
/// clipping is invisible from a bar/reset count, because the tail ratatui throws
/// away is this column itself. So the fit gate needs its own pin: below the
/// width that pays for it the column must be absent, and above it the assembled
/// row must still fit.
#[test]
fn the_live_column_is_dropped_rather_than_clipped_when_it_does_not_fit() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![profile("main", 95.0, 10.0, 3600)],
        Some("main"),
        vec![],
    );
    let mut app = App::new(config);
    app.live_sessions = crate::live_sessions::LiveTally::of([live_row("4242-0", "main", true)]);

    for width in 34u16..=200 {
        let widths = clock_widths(width, &app, &readings);
        let header = line_text(&overview_header(&widths, false));
        if widths.live == 0 {
            assert!(
                !header.contains("live"),
                "no column means no header at {width} cols: {header:?}"
            );
            continue;
        }
        let row = line_text(&render_overview_row(
            &app, 0, &widths, false, false, &readings,
        ));
        assert!(
            header.chars().count() <= width as usize,
            "the header overflows at {width} cols ({} cells): {header:?}",
            header.chars().count()
        );
        assert!(
            row.chars().count() <= width as usize,
            "the row overflows at {width} cols ({} cells): {row:?}",
            row.chars().count()
        );
    }
}

/// The live column must be monotone in the list-area inner width (`total`):
/// once it is present at some width it is present at every wider width, and it
/// never disappears as the terminal narrows. The tier ladders jump several
/// cells at a time, so the raw fit predicate alone would blink the column on
/// and off while resizing.
///
/// This inner width is 4 cells narrower than the terminal width the render
/// smoke test sweeps: the accounts panel takes 2 border cells + 2 horizontal
/// padding cells. Floors here therefore read 4 lower than that test's.
/// Swept at the stock label budget and at two-decimal readings, which widen
/// every usage tier.
#[test]
fn live_column_width_is_monotone_in_inner_width() {
    let decimals = LabelWidths { five: 6, seven: 6 };
    for labels in [LabelWidths::default(), decimals] {
        for max_name in 8..=22 {
            let mut prev = None;
            for total in 30..=200 {
                let width = live_column_width(max_name, total, labels);
                if let Some(prev_w) = prev
                    && width != prev_w
                {
                    assert_eq!(
                        (prev_w, width),
                        (0, LIVE_W),
                        "live column must only appear (0 -> LIVE_W), never drop or \
                         flip, at name {max_name}, total {total}, labels {labels:?} \
                         ({prev_w} -> {width})",
                    );
                }
                prev = Some(width);
            }
        }
    }
}

/// The speed column's width gate sweeps like the live column's: only
/// 0 -> TPS_W transitions as the inner width grows (never a drop), the column
/// never appears without the live column, and it never appears while the 7d
/// stamp is shed. Swept at the stock label budget and at two-decimal readings,
/// which widen every usage tier.
#[test]
fn tps_column_width_is_monotone_in_inner_width() {
    let decimals = LabelWidths { five: 6, seven: 6 };
    for labels in [LabelWidths::default(), decimals] {
        let (_, seven_excess) = labels.excess();
        for max_name in 8..=22 {
            let mut prev = None;
            for total in 30..=200 {
                let width = tps_column_width(max_name, total, labels);
                if let Some(prev_w) = prev
                    && width != prev_w
                {
                    assert_eq!(
                        (prev_w, width),
                        (0, TPS_W),
                        "tps column must only appear (0 -> TPS_W), never drop or \
                         flip, at name {max_name}, total {total}, labels {labels:?} \
                         ({prev_w} -> {width})",
                    );
                }
                prev = Some(width);
                if width > 0 {
                    assert!(
                        live_column_width(max_name, total, labels) > 0,
                        "tps on implies live on, at name {max_name}, total {total}, \
                         labels {labels:?}"
                    );
                    let (_, _, _, seven_day) = overview_tiers(max_name, total, labels);
                    assert_eq!(
                        seven_day,
                        SEVEN_DAY_MAX + seven_excess,
                        "tps on implies the 7d stamp is unshed, at name {max_name}, \
                         total {total}, labels {labels:?}"
                    );
                }
            }
        }
    }
}

// ── DeepSeek balance in the 5h column ──────────────────────────────────────

/// The cell sitting under the `5h` header on `row`, padding included. Finds the
/// column from its header so the pin proves alignment, not just presence.
fn five_hour_cell_text(widths: &OverviewWidths, deepseek: bool, row: &Line<'static>) -> String {
    let header = line_text(&overview_header(widths, deepseek));
    let col = header
        .find("5h")
        .expect("the accounts table carries a `5h` header");
    line_text(row)
        .chars()
        .skip(col)
        .take(widths.five_hour)
        .collect()
}

/// A DeepSeek balance never fabricates a figure and never closes a bracket
/// around a cut amount: the whole balance keeps its brackets while they fit,
/// sheds them before cutting, and only then ends in `…`. The `[11]` and
/// `[1132.60 CN]` shapes the char-take produced are the one outcome that must
/// never ship.
#[test]
fn deepseek_balance_sheds_brackets_before_it_ever_cuts() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) =
        config_with(vec![deepseek_profile("ds", &["1132.60 CNY"])], None, vec![]);
    let app = App::new(config);
    // `OverviewWidths` takes the accounts list's INNER width (terminal − 4).
    // Below 42 cols the 5h column is the 4-cell figure-only tier, so the whole
    // 11-cell balance must cut — with `…`, never a closed bracket around a cut
    // figure (`[11]`). At 42–60 the 12-cell column holds the whole balance,
    // brackets shed before any cut; at 80 the 17-cell column keeps its brackets.
    for (terminal, expected) in [
        (34u16, "113…"),
        (41u16, "113…"),
        (42u16, "1132.60 CNY "),
        (60u16, "1132.60 CNY "),
    ] {
        let widths = clock_widths(terminal.saturating_sub(4), &app, &readings);
        let row = render_overview_row(&app, 0, &widths, false, false, &readings);
        let cell = five_hour_cell_text(&widths, true, &row);
        assert_eq!(cell, expected, "balance cell at {terminal} cols");
    }
}

/// A long email-style chain name renders whole on desktop (no `…` with free
/// cells left) — the round-1 clamp to 18 cells was the regression.
#[test]
fn a_long_chain_name_renders_whole_on_desktop() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "abcdefghijklmnopqrstuvwxyz";
    let a = polled(name, 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![a], Some(name), vec![name]);
    let app = App::new(config);
    for w in [80usize, 160] {
        let lines = fallback_flow_lines(&app, w, &readings).0;
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        let row = texts
            .iter()
            .find(|t| t.contains(name))
            .expect("the member row renders");
        assert_eq!(
            row,
            " ╶ 1 abcdefghijklmnopqrstuvwxyz  ▰▱▱▱▱▱▱▱▱▱▱▱  10% / 95%"
        );
    }
}

/// The all-spent caption's first line carries the 2-cell lead AND the chip, so
/// its tail must wrap to `width - chip - 2`: a budget that subtracts only the
/// chip lets the first line overrun the pane by two cells.
#[test]
fn the_stay_caption_wraps_without_overrunning_the_first_line() {
    let _home = crate::testutil::HomeSandbox::new();
    let a = polled("a", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![a], Some("a"), vec!["a"]);
    let app = App::new(config);
    // Every caption line, chip included, stays within the pane. Only the first line
    // carries the chip, so each continuation line wraps at the pane less its
    // 2-cell lead. Pinned whole-row (inner = terminal − 4 chrome cells).
    for (w, caption_lines) in [
        (
            23usize,
            &["  [ stay ] on the", "  active account when", "  all spent"][..],
        ),
        (
            24usize,
            &["  [ stay ] on the active", "  account when all spent"][..],
        ),
        (
            30usize,
            &["  [ stay ] on the active", "  account when all spent"][..],
        ),
        (
            41usize,
            &["  [ stay ] on the active account when all", "  spent"][..],
        ),
    ] {
        let lines = fallback_flow_lines(&app, w, &readings).0;
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        let start = texts
            .iter()
            .position(|t| t.contains("[ stay ]"))
            .unwrap_or_else(|| panic!("stay caption missing at inner {w}: {texts:?}"));
        let got: Vec<String> = texts[start..].to_vec();
        assert_eq!(got, caption_lines, "stay caption at inner {w} cells");
    }
}

/// DeepSeek accounts carry a USD balance where OAuth profiles carry a 5h
/// utilization window. When one is on the overview the column header names
/// both roles so the balance cell below it does not read as a mislabeled `%`.
#[test]
fn header_reads_5h_balance_when_a_deepseek_profile_is_present() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            profile("main", 95.0, 10.0, 3600),
            deepseek_profile("ds", &["1.71 USD"]),
        ],
        Some("main"),
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let header = line_text(&overview_header(&widths, any_deepseek(&app)));
    assert!(
        header.contains("5h / balance"),
        "header should name both roles when a DeepSeek account is present: {header:?}"
    );
}

/// Without a DeepSeek account the column is a pure 5h window readout, so the
/// header keeps its original label and does not advertise a balance it has no
/// cell for.
#[test]
fn header_keeps_plain_5h_when_no_deepseek_profile_is_present() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![profile("main", 95.0, 10.0, 3600)],
        Some("main"),
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let header = line_text(&overview_header(&widths, any_deepseek(&app)));
    assert!(
        !header.contains("balance"),
        "no DeepSeek account means no balance in the header: {header:?}"
    );
    assert!(
        header.contains("5h"),
        "the 5h label is still there: {header:?}"
    );
}

/// A DeepSeek profile's total balance renders left-aligned and dim in the 5h
/// column, replacing the bracketed bar an OAuth profile would show there.
/// Pinned by header column so it also proves the cell sits under its header.
#[test]
fn deepseek_row_shows_total_balance_in_5h_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            profile("main", 95.0, 10.0, 3600),
            deepseek_profile("ds", &["1.71 USD"]),
        ],
        Some("main"),
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 1, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.starts_with("[1.71 USD"),
        "the balance is bracketed and left-aligned: {cell:?}"
    );
    assert_eq!(
        cell.chars().count(),
        widths.five_hour,
        "the cell is exactly the column width so the next column does not shift"
    );
}

/// The cache on disk outlives the label clauth writes into it. Every DeepSeek
/// account carries a `third_party_cache.json` an older binary wrote, `profile.rs`
/// seeds it into `third_party_usage` on every start, and two populations never
/// get a rewrite at all: a disabled profile is dropped by
/// `collect_third_party_entries`, and a failing fetch never reaches the arm that
/// writes. A cell keyed on the current label alone blanks those accounts
/// permanently, which is why this reads the CAPTURED legacy bytes through the
/// production reader rather than a row built in Rust.
#[test]
fn a_deepseek_cache_written_before_the_rename_still_shows_its_balance() {
    let _home = crate::testutil::HomeSandbox::new();
    let stats: crate::providers::ThirdPartyStats =
        serde_json::from_str(crate::testutil::THIRD_PARTY_CACHE_BYTES)
            .expect("the captured legacy cache parses");
    let (ds, mut ds_readings) = deepseek_profile("ds", &[]);
    ds_readings.third_party.insert("ds".to_string(), stats);
    let (config, readings) = config_with(vec![(ds, ds_readings)], Some("ds"), vec![]);
    let app = App::new(config);

    let widths = clock_widths(120, &app, &readings);
    assert_eq!(
        widths.deepseek_amount_w, 5,
        "the legacy row still sizes the amount column (from `31.45`), not 0",
    );
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.starts_with("[31.45 CNY"),
        "a cache written before the rename still renders its balance: {cell:?}"
    );
}

/// A DeepSeek profile whose balance fetch has not landed (empty rows) renders
/// the same no-data dash an OAuth profile with no window gets, so the column
/// reads as "no data yet" rather than a blank cell.
#[test]
fn deepseek_row_without_balance_shows_no_data_dash() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(vec![deepseek_profile("ds", &[])], Some("ds"), vec![]);
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert_eq!(
        cell.trim(),
        "—",
        "no cached balance renders the no-data dash"
    );
}

/// Currencies align across DeepSeek rows: amounts left-pad to the widest so
/// every currency starts at the same column, with exactly one space after the
/// longest amount. Without alignment a short amount would butt its currency
/// against the column's left edge while a long one trails it.
#[test]
fn deepseek_balance_currencies_align_across_rows() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            deepseek_profile("short", &["1.71 USD"]),
            deepseek_profile("long", &["197.50 CNY"]),
        ],
        Some("short"),
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let short_row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let long_row = render_overview_row(&app, 1, &widths, false, false, &readings);
    let short_cell = five_hour_cell_text(&widths, true, &short_row);
    let long_cell = five_hour_cell_text(&widths, true, &long_row);

    let usd = short_cell.find("USD").expect("USD currency present");
    let cny = long_cell.find("CNY").expect("CNY currency present");
    assert_eq!(
        usd, cny,
        "currencies start at the same column:\n  {short_cell:?}\n  {long_cell:?}"
    );
    // The longest amount ("197.50") has exactly one space before its currency.
    let before_cny = long_cell.chars().nth(cny.saturating_sub(1)).unwrap_or('!');
    assert_eq!(
        before_cny, ' ',
        "the widest amount gets exactly one space gap: {long_cell:?}"
    );
}

/// A DeepSeek profile with multiple currencies above 0 shows both in the 5h
/// column, comma-joined and sorted by amount descending (highest first).
#[test]
fn deepseek_multi_currency_shows_all_above_zero() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![deepseek_profile("ds", &["1.71 USD", "100.00 CNY"])],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.contains("USD") && cell.contains("CNY"),
        "both currencies render: {cell:?}"
    );
    // Higher amount first: 100.00 > 1.71, so CNY comes before USD.
    let cny = cell.find("CNY").expect("CNY present");
    let usd = cell.find("USD").expect("USD present");
    assert!(
        cny < usd,
        "higher balance (100.00 CNY) renders before 1.71 USD: {cell:?}"
    );
}

/// A DeepSeek balance right-aligns each amount to the widest amount (pad on the
/// LEFT), so the currency follows exactly one space after the widest amount and
/// a shorter amount is left-padded: `[  1.71 USD]` over `[197.50 CNY]`, never
/// `[1.71   USD]`.
#[test]
fn deepseek_balance_amounts_right_align_to_the_widest() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            deepseek_profile("short", &["1.71 USD"]),
            deepseek_profile("long", &["197.50 CNY"]),
        ],
        Some("short"),
        vec![],
    );
    let app = App::new(config);
    for terminal in [80u16, 120u16] {
        let widths = clock_widths(terminal.saturating_sub(4), &app, &readings);
        let short_row = render_overview_row(&app, 0, &widths, false, false, &readings);
        let long_row = render_overview_row(&app, 1, &widths, false, false, &readings);
        let short_cell = five_hour_cell_text(&widths, true, &short_row);
        let long_cell = five_hour_cell_text(&widths, true, &long_row);
        assert_eq!(
            short_cell.trim_end(),
            "[  1.71 USD]",
            "the short amount left-pads at {terminal} cols: {short_cell:?}"
        );
        assert_eq!(
            long_cell.trim_end(),
            "[197.50 CNY]",
            "the widest amount anchors the column at {terminal} cols: {long_cell:?}"
        );
    }
}

/// When only one currency is above 0, only that one shows — the zero-balance
/// currency is dropped.
#[test]
fn deepseek_multi_currency_only_shows_above_zero() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![deepseek_profile("ds", &["0.00 USD", "100.00 CNY"])],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.contains("CNY") && !cell.contains("USD"),
        "only the above-zero balance renders: {cell:?}"
    );
}

/// The two-wallet ruling (owner 2026-08-28) on the overview column: a profile
/// whose captured cache carries the empty USD wallet first renders the funded
/// CNY wallet only, through the same shared selector the MCP roster ranks on.
#[test]
fn deepseek_two_wallet_renders_only_the_funded_wallet() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![deepseek_profile_from_cache(
            "tw",
            crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE,
        )],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.contains("498.18 CNY"),
        "the funded wallet is the rendered figure: {cell:?}",
    );
    // The currency token, not the amount string: the cell's alignment pads the
    // amount, so an asserted `0.00 USD` substring is one the renderer can never
    // produce for a dropped wallet and the absence leg would pin nothing.
    assert!(
        !cell.contains("USD"),
        "the empty wallet must not render: {cell:?}",
    );
}

/// One-wallet control for the ruling: a profile whose captured cache carries a
/// single funded wallet renders exactly as it did before the rule.
#[test]
fn deepseek_single_wallet_renders_unchanged() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![deepseek_profile_from_cache(
            "one",
            crate::testutil::CAPTURED_ONE_WALLET_DS_CACHE,
        )],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        cell.contains("3640.55 CNY"),
        "the single wallet is the rendered figure, as before: {cell:?}",
    );
}

/// When every currency is 0, the highest one still renders — an account with
/// no funds is still a real account, and a blank cell would read as no-data.
#[test]
fn deepseek_all_zero_shows_the_highest() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![deepseek_profile("ds", &["0.00 USD", "0.00 CNY"])],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let cell = five_hour_cell_text(&widths, true, &row);
    assert!(
        !cell.contains('—'),
        "a zero balance still renders, not the no-data dash: {cell:?}"
    );
    assert!(
        cell.starts_with('['),
        "still rendered as a bracketed balance: {cell:?}"
    );
}

/// `deepseek_amount_w` accounts for all totals across all currencies, so the
/// widest amount from any currency sets the padding for every profile. The
/// first currency in each cell starts at the same column across profiles.
#[test]
fn deepseek_amount_w_spans_all_currencies() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(
        vec![
            deepseek_profile("multi", &["1.71 USD", "197.50 CNY"]),
            deepseek_profile("single", &["3.14 USD"]),
        ],
        None,
        vec![],
    );
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    assert_eq!(
        widths.deepseek_amount_w, 6,
        "amount_w must be 6 (from '197.50'), not capped at 4 or 5"
    );

    let multi_row = render_overview_row(&app, 0, &widths, false, false, &readings);
    let single_row = render_overview_row(&app, 1, &widths, false, false, &readings);
    let multi_cell = five_hour_cell_text(&widths, true, &multi_row);
    let single_cell = five_hour_cell_text(&widths, true, &single_row);

    // The first currency in both cells starts at the same column: position
    // 1 (bracket) + amount_w (6) + 1 (space) = 8.
    assert_eq!(
        multi_cell.find("CNY"),
        single_cell.find("USD"),
        "first currencies in both cells start at the same column:\n  {multi_cell:?}\n  {single_cell:?}"
    );
}

/// `c` cycles the Overview's harness filter, and `label_name` names the
/// harness the panel is showing for the left meta slot beside the bare
/// `ACCOUNTS` title. Nameless while every section shows, so the unfiltered
/// panel renders no left slot. Four states: all → claude → codex → shunt.
#[test]
fn the_harness_filter_cycles_and_names_itself() {
    use crate::tui::app::HarnessFilter;
    assert_eq!(HarnessFilter::default(), HarnessFilter::All);
    assert_eq!(
        HarnessFilter::All.label_name(),
        None,
        "the unfiltered label carries no harness name"
    );

    let claude = HarnessFilter::All.next();
    assert_eq!(claude, HarnessFilter::Claude);
    assert_eq!(claude.label_name(), Some("claude"));
    assert!(claude.shows_claude() && !claude.shows_codex());

    let codex = claude.next();
    assert_eq!(codex, HarnessFilter::Codex);
    assert_eq!(codex.label_name(), Some("codex"));
    assert!(codex.shows_codex() && !codex.shows_claude());

    let shunt = codex.next();
    assert_eq!(
        shunt.label_name(),
        Some("shunt"),
        "the fourth state names the shunt pool"
    );
    assert!(
        !shunt.shows_claude() && !shunt.shows_codex(),
        "the shunt filter hides the claude and codex rows"
    );
    assert_eq!(shunt.next(), HarnessFilter::All, "four states, then back");
    assert!(HarnessFilter::All.shows_claude() && HarnessFilter::All.shows_codex());
}

/// The accounts panel's top border row, which carries the panel title, its
/// left meta slot (the harness filter) and its title-right meta slot (the
/// counts).
fn accounts_title_row(app: &App, width: u16) -> String {
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 8)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
    })
    .expect("draw");
    crate::testutil::buffer_rows(term.backend().buffer())[0].clone()
}

/// The accounts panel's title row carries the harness filter: the bare
/// eyebrow unfiltered, the harness name under the filter as a left meta slot,
/// a title of its own one border cell after the eyebrow (`ACCOUNTS ─ claude`).
///
/// The panel's row is `╭─` + ` TITLE ` + `─` + ` left ` + rule + ` meta ` +
/// `─` + `╮` (the corner-adjacent dash is a border cell of the title line), so
/// the one-claude fixture's ` 1 claude ` slot (10 cells, ` meta ` plus its
/// closing dash) needs `width - 3 - 10 - 10 >= 3` unfiltered and
/// `width - 3 - 10 - 1 - left - 10 >= 3` filtered (`left` = the name plus its
/// two insets): the unfiltered slot holds at 26, and at width 25 the counts
/// slot sheds in all three rows and they read as the title, its left slot and
/// the rule alone.
#[test]
fn the_accounts_title_row_carries_the_harness_filter() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);

    assert_eq!(
        accounts_title_row(&app, 25),
        "╭─ ACCOUNTS ────────────╮",
        "unfiltered: the eyebrow and the border rule alone"
    );

    app.harness_filter = HarnessFilter::Claude;
    assert_eq!(
        accounts_title_row(&app, 25),
        "╭─ ACCOUNTS ─ claude ───╮",
        "the claude filter names the harness it shows"
    );

    app.harness_filter = HarnessFilter::Codex;
    assert_eq!(
        accounts_title_row(&app, 25),
        "╭─ ACCOUNTS ─ codex ────╮",
        "the codex filter names the harness it shows"
    );

    app.harness_filter = HarnessFilter::Codex.next();
    assert_eq!(
        accounts_title_row(&app, 25),
        "╭─ ACCOUNTS ─ shunt ────╮",
        "the shunt filter names the pool it shows"
    );
}

/// R1: the title opens with the corner-adjacent dash `╭─ ACCOUNTS` — a border
/// cell in the border token, never title styling — and the give-way arithmetic
/// counts it before the right slot keeps its ≥3 rule cells: the
/// `3 claude · 2 codex` meta holds at 46 and sheds at 45 under ` claude `, one
/// column past the pre-dash boundary.
#[test]
fn the_accounts_title_opens_with_the_corner_dash_and_the_counts_keep_their_gap() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let (config, _readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
            profile("cl3", 80.0, 30.0, 3_600),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);

    assert_eq!(
        accounts_title_row(&app, 25),
        "╭─ ACCOUNTS ────────────╮",
        "unfiltered: the corner-adjacent dash opens the border break"
    );

    app.harness_filter = HarnessFilter::Claude;
    assert_eq!(
        accounts_title_row(&app, 46),
        "╭─ ACCOUNTS ─ claude ─── 3 claude · 2 codex ─╮",
        "at 46 the counts keep their three rule cells behind the corner dash"
    );
    assert_eq!(
        accounts_title_row(&app, 45),
        "╭─ ACCOUNTS ─ claude ───────────────────────╮",
        "at 45 the counts shed, one column past the pre-dash boundary"
    );
}

/// Below the title line's own width ratatui clips the row from the right, the
/// left slot first; nothing sheds ahead of the clip. At 12 columns the eyebrow
/// loses its trailing inset behind the corner dash and at 13 the label fills
/// the border break, so every filter state reads the same there. From 14 the
/// slot shows as far as the row reaches: at 16 a filtered row still names its
/// harness by its first letter, and at 20 the clip takes the claude slot's
/// tail and the codex slot's closing inset. A slot that shed instead would
/// read as the unfiltered row at 16 under either filter; ` codex ` fills its
/// line whole at 21.
#[test]
fn a_title_row_narrower_than_the_eyebrow_and_its_slot_clips_the_slot() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);

    for (filter, at_16, at_20) in [
        (
            HarnessFilter::All,
            "╭─ ACCOUNTS ───╮",
            "╭─ ACCOUNTS ───────╮",
        ),
        (
            HarnessFilter::Claude,
            "╭─ ACCOUNTS ─ c╮",
            "╭─ ACCOUNTS ─ claud╮",
        ),
        (
            HarnessFilter::Codex,
            "╭─ ACCOUNTS ─ c╮",
            "╭─ ACCOUNTS ─ codex╮",
        ),
    ] {
        app.harness_filter = filter;
        assert_eq!(
            accounts_title_row(&app, 12),
            "╭─ ACCOUNTS╮",
            "{filter:?} at 12"
        );
        assert_eq!(
            accounts_title_row(&app, 13),
            "╭─ ACCOUNTS ╮",
            "{filter:?} at 13"
        );
        assert_eq!(accounts_title_row(&app, 16), at_16, "{filter:?} at 16");
        assert_eq!(accounts_title_row(&app, 20), at_20, "{filter:?} at 20");
    }
}

/// Every term of the meta slot's give-way arithmetic counts display cells,
/// never chars, each pinned at the width that holds the meta on its three rule
/// cells and one column narrower, where it sheds (`buffer_rows` reads each wide
/// glyph's continuation cell as a space). The insets count the corner-adjacent
/// dash too (3 = the two corners plus that dash):
/// - the meta: `界界` (4 cells) under the 10-cell title needs
///   `rule = width - 13 - 7 >= 3`, holding at 23; counting chars keeps it at 22.
/// - the left slot: `界界` beside a `1 x` meta needs
///   `rule = width - 13 - 1 - 6 - 6 >= 3`, holding at 29; counting chars keeps
///   it at 28.
/// - the title: `界ß` uppercases to ` 界SS ` (6 cells, 5 chars, 4 before
///   uppercasing) and needs `rule = width - 9 - 6 >= 3` beside `1 x`, holding
///   at 18; counting chars either way keeps it at 17.
#[test]
fn every_give_way_term_measures_wide_glyphs_in_grapheme_cells() {
    let row = |title: &str, left: Option<&str>, meta: &str, width: u16| {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 3)).expect("terminal");
        term.draw(|f| {
            f.render_widget(
                section_box_meta(title, left, meta, true, true, width),
                f.area(),
            );
        })
        .expect("draw");
        crate::testutil::buffer_rows(term.backend().buffer())[0].clone()
    };

    assert_eq!(
        row("accounts", None, "界界", 23),
        "╭─ ACCOUNTS ─── 界 界  ─╮",
        "a wide meta keeps its three rule cells at 23"
    );
    assert_eq!(
        row("accounts", None, "界界", 22),
        "╭─ ACCOUNTS ─────────╮",
        "a wide meta is gone at 22"
    );
    assert_eq!(
        row("accounts", Some("界界"), "1 x", 29),
        "╭─ ACCOUNTS ─ 界 界  ─── 1 x ─╮",
        "beside a wide left slot the meta keeps its three rule cells at 29"
    );
    assert_eq!(
        row("accounts", Some("界界"), "1 x", 28),
        "╭─ ACCOUNTS ─ 界 界  ────────╮",
        "beside a wide left slot the meta is gone at 28"
    );
    assert_eq!(
        row("界ß", None, "1 x", 18),
        "╭─ 界 SS ─── 1 x ─╮",
        "under a wide, lengthening title the meta keeps its three rule cells at 18"
    );
    assert_eq!(
        row("界ß", None, "1 x", 17),
        "╭─ 界 SS ────────╮",
        "under a wide, lengthening title the meta is gone at 17"
    );
}

/// The counts slot gives way before the filter slot: its give-way arithmetic
/// counts the filter's cells, so a filtered panel needs
/// `width - 3 - 10 - 1 - left - 21 >= 3` under the `3 claude · 2 codex`
/// meta (the corner-adjacent dash, the bare gap cell, then ` meta ─`), where
/// `left` is the name plus its two insets. That holds the counts at 46 under
/// ` claude ` and 45 under ` codex `; one column narrower the counts drop
/// whole and the filter stays, since a filtered list under a bare title would
/// misread it. The 37 and 36 rows are the unfiltered shed test's widths: the
/// unfiltered panel holds its counts at 37, and a filtered one has shed them
/// at both.
#[test]
fn the_counts_slot_sheds_before_the_filter_slot() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let (config, _readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
            profile("cl3", 80.0, 30.0, 3_600),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    assert_eq!(
        app.codex_rows.len(),
        2,
        "fixture control: the roster loaded"
    );

    app.harness_filter = HarnessFilter::Claude;
    assert_eq!(
        accounts_title_row(&app, 46),
        "╭─ ACCOUNTS ─ claude ─── 3 claude · 2 codex ─╮",
        "at 46 the counts keep their three rule cells after the claude slot"
    );
    assert_eq!(
        accounts_title_row(&app, 45),
        "╭─ ACCOUNTS ─ claude ───────────────────────╮",
        "one column narrower the counts are gone and the claude slot stays"
    );
    assert_eq!(
        accounts_title_row(&app, 36),
        "╭─ ACCOUNTS ─ claude ──────────────╮",
        "at 36 the claude slot stays without the counts"
    );
    assert_eq!(
        accounts_title_row(&app, 35),
        "╭─ ACCOUNTS ─ claude ─────────────╮",
        "at 35 the claude slot stays without the counts"
    );

    app.harness_filter = HarnessFilter::Codex;
    assert_eq!(
        accounts_title_row(&app, 45),
        "╭─ ACCOUNTS ─ codex ─── 3 claude · 2 codex ─╮",
        "at 45 the counts keep their three rule cells after the codex slot"
    );
    assert_eq!(
        accounts_title_row(&app, 44),
        "╭─ ACCOUNTS ─ codex ───────────────────────╮",
        "one column narrower the counts are gone and the codex slot stays"
    );
    assert_eq!(
        accounts_title_row(&app, 36),
        "╭─ ACCOUNTS ─ codex ───────────────╮",
        "at 36 the codex slot stays without the counts"
    );
    assert_eq!(
        accounts_title_row(&app, 35),
        "╭─ ACCOUNTS ─ codex ──────────────╮",
        "at 35 the codex slot stays without the counts"
    );
}

/// The filter slot is data, styled like the title-right slot: `TEXT_DIM`,
/// never bold, never italic. The eyebrow before it keeps the first panel's
/// title treatment (`ACCENT_2`, italic, bold while focused), and the dash
/// between them is the border's own cell in the border token, so the two read
/// as a title and a note about it rather than one run of title text.
#[test]
fn the_filter_slot_is_dim_data_and_the_eyebrow_keeps_its_title_style() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);

    for (filter, name) in [
        (HarnessFilter::Claude, "claude"),
        (HarnessFilter::Codex, "codex"),
    ] {
        app.harness_filter = filter;
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(50, 8)).expect("terminal");
        term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
            .expect("draw");
        let buf = term.backend().buffer();
        let row = crate::testutil::buffer_rows(buf)[0].clone();
        assert!(
            row.starts_with(&format!("╭─ ACCOUNTS ─ {name} ")),
            "{filter:?}: the filter slot follows the eyebrow: {row:?}"
        );
        let eyebrow = "╭─ ".chars().count();
        let gap = "╭─ ACCOUNTS ".chars().count();
        let start = "╭─ ACCOUNTS ─ ".chars().count();

        let dash = &buf.content[gap];
        assert_eq!(dash.symbol(), "─", "{filter:?}: the gap is a border cell");
        assert_eq!(
            dash.fg,
            theme::line_strong_color(),
            "{filter:?}: the gap dash carries the focused border token"
        );
        assert!(
            !dash.modifier.intersects(Modifier::BOLD | Modifier::ITALIC),
            "{filter:?}: the gap dash takes no title or slot styling"
        );

        for (x, cell) in (start..).zip(&buf.content[start..start + name.len()]) {
            assert_eq!(
                cell.fg,
                theme::text_dim_color(),
                "{filter:?}: filter cell {x} is TEXT_DIM in {row:?}"
            );
            assert!(
                !cell.modifier.contains(Modifier::BOLD),
                "{filter:?}: filter cell {x} is not bold in {row:?}"
            );
            assert!(
                !cell.modifier.contains(Modifier::ITALIC),
                "{filter:?}: filter cell {x} is not italic in {row:?}"
            );
        }

        for (x, cell) in (eyebrow..).zip(&buf.content[eyebrow..eyebrow + "ACCOUNTS".len()]) {
            assert_eq!(
                cell.fg,
                theme::accent_2_color(),
                "{filter:?}: eyebrow cell {x} keeps the first panel's title color"
            );
            assert!(
                cell.modifier.contains(Modifier::ITALIC | Modifier::BOLD),
                "{filter:?}: eyebrow cell {x} stays italic and bold while focused"
            );
        }
    }
}

/// The meta slot counts both harnesses whatever the filter shows — the counts
/// describe the rows the table lists, never the view the filter narrows — as
/// one term per harness joined by a middot.
#[test]
fn the_accounts_meta_slot_counts_both_harnesses_whatever_the_filter_shows() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let (config, _readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
            profile("cl3", 80.0, 30.0, 3_600),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    assert_eq!(
        app.codex_rows.len(),
        2,
        "fixture control: the roster loaded"
    );

    assert_eq!(
        accounts_title_row(&app, 50),
        "╭─ ACCOUNTS ──────────────── 3 claude · 2 codex ─╮",
        "unfiltered: both rosters, no filter slot leaving a longer rule"
    );

    app.harness_filter = HarnessFilter::Claude;
    assert_eq!(
        accounts_title_row(&app, 50),
        "╭─ ACCOUNTS ─ claude ─────── 3 claude · 2 codex ─╮",
        "the claude filter leaves the counts alone"
    );

    app.harness_filter = HarnessFilter::Codex;
    assert_eq!(
        accounts_title_row(&app, 50),
        "╭─ ACCOUNTS ─ codex ──────── 3 claude · 2 codex ─╮",
        "the codex filter leaves the counts alone"
    );
}

/// A roster with no accounts drops out of the words — the slot counts what the
/// panel lists — so a claude-only config reads `2 claude` and a codex-only one
/// `2 codex` rather than naming a harness at zero.
#[test]
fn the_accounts_meta_slot_omits_a_roster_with_no_accounts() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
        ],
        None,
        vec![],
    );
    let claude_only = App::new(config);
    assert_eq!(
        accounts_title_row(&claude_only, 50),
        "╭─ ACCOUNTS ────────────────────────── 2 claude ─╮"
    );

    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let (config, _readings) = config_with(Vec::new(), None, vec![]);
    let codex_only = App::new(config);
    assert_eq!(
        codex_only.codex_rows.len(),
        2,
        "fixture control: the roster loaded"
    );
    assert_eq!(
        accounts_title_row(&codex_only, 50),
        "╭─ ACCOUNTS ─────────────────────────── 2 codex ─╮"
    );
}

/// Both rosters empty is nothing to count: an empty meta renders the plain box,
/// the title's border rule running on to the corner.
#[test]
fn an_empty_roster_pair_renders_no_meta_slot() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(Vec::new(), None, vec![]);
    let app = App::new(config);
    assert_eq!(
        accounts_title_row(&app, 50),
        "╭─ ACCOUNTS ─────────────────────────────────────╮"
    );
}

/// An EMPTY title renders the full rule run: both the corner-adjacent dash and
/// the `title_label("")` two-space inset are skipped, so a never-titled box
/// (today only the two width-probe callers, which measure `.inner()`) cannot
/// punch a hole in the top border if it is ever rendered.
#[test]
fn an_empty_title_keeps_the_full_rule_run() {
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(12, 3)).expect("terminal");
    term.draw(|f| f.render_widget(section_box("", true, true, f.area().width), f.area()))
        .expect("draw");
    assert_eq!(
        crate::testutil::buffer_rows(term.backend().buffer())[0],
        "╭──────────╮",
        "no dash, no hole: the border rule runs corner to corner"
    );
}

/// The slot sheds whole rather than crowding the title: at a `3 claude ·
/// 2 codex` meta under an `ACCOUNTS` title it renders while
/// `rule = width - 3 - 10 - 21 >= 3` (10 = the title and its corner-adjacent
/// dash in display cells, 21 = the bare cell plus the meta text and its
/// closing dash), so 37 holds it at the three rule cells
/// `META_RULE_MIN` asks for and 36 drops it with the rule run whole.
#[test]
fn the_accounts_meta_slot_sheds_before_the_title_loses_its_rule() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let (config, _readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
            profile("cl3", 80.0, 30.0, 3_600),
        ],
        None,
        vec![],
    );
    let app = App::new(config);
    assert_eq!(
        app.codex_rows.len(),
        2,
        "fixture control: the roster loaded"
    );

    assert_eq!(
        accounts_title_row(&app, 37),
        "╭─ ACCOUNTS ─── 3 claude · 2 codex ─╮",
        "at 37 the slot keeps its three rule cells"
    );
    assert_eq!(
        accounts_title_row(&app, 36),
        "╭─ ACCOUNTS ───────────────────────╮",
        "one column narrower the slot is gone and the title keeps its rule"
    );
}

/// The codex rows the Overview draws come from the codex roster plus the same
/// per-profile usage cache the codex leg writes — never from a synthesized
/// `Profile`, which would put a credential-less record into every claude path
/// that walks `config.profiles`.
#[test]
fn codex_rows_read_the_roster_and_its_own_cache() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = home.home().join(".clauth");
    crate::profile::mkdir_700(&dir).expect("mkdir .clauth");
    std::fs::write(
        dir.join("codex-profiles.toml"),
        "active_profile = \"cx2\"\nprofiles = [\"cx1\", \"cx2\"]\n",
    )
    .expect("write codex state");

    let info = crate::usage::map_codex_usage(
        r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":42,"limit_window_seconds":18000,"reset_after_seconds":600}},"rate_limit_reset_credits":{"available_count":2}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cx1"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &info,
    );
    let spent = crate::usage::map_codex_usage(
        r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000,"reset_after_seconds":600}},"rate_limit_reset_credits":{"available_count":0}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cx2"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &spent,
    );

    let rows = crate::tui::app::codex_rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name.as_str(), "cx1");
    assert!(!rows[0].active, "the roster's active marker is cx2's");
    assert_eq!(rows[0].plan.as_deref(), Some("plus"));
    assert_eq!(
        rows[0].five_hour.as_ref().map(|w| w.utilization),
        Some(42.0),
        "the window comes from the codex leg's own cache"
    );
    assert_eq!(
        rows[0].resets,
        Some(2),
        "the banked count rides the same cache"
    );
    assert!(rows[1].active, "cx2 holds the codex active slot");
    assert_eq!(
        rows[1].resets, None,
        "a zero count is no chip: nothing to spend"
    );
    assert!(
        rows[1].plan.is_some() && rows[1].five_hour.is_some(),
        "the spent-cache account still shows its windows"
    );
}

/// A codex cache written before `fetched_at` existed still dates its windows:
/// the row's age falls back to the cache file's mtime, so the pane reads
/// `◌ read <age> ago` over cached bars instead of `◌ not read yet` (T6 docs
/// review F9). A stamped cache keeps its own stamp.
#[test]
fn codex_rows_date_an_unstamped_cache_by_its_mtime() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);
    let body = |used: u32| {
        crate::usage::map_codex_usage(
            &format!(
                r#"{{"plan_type":"plus","rate_limit":{{"primary_window":{{"used_percent":{used},"limit_window_seconds":18000,"reset_after_seconds":600}}}}}}"#
            ),
            crate::usage::now_epoch_secs(),
        )
        .expect("maps")
    };
    let unstamped = body(42);
    assert_eq!(unstamped.fetched_at, None, "the pre-T6 cache shape");
    let cx1 = crate::profile::ProfileName::from("cx1");
    crate::profile_cache::write_profile_cache(
        &cx1,
        crate::profile_cache::USAGE_CACHE_FILE,
        &unstamped,
    );
    let mtime_ms: u64 = 1_760_000_000_000;
    let path =
        crate::profile_cache::profile_cache_path(&cx1, crate::profile_cache::USAGE_CACHE_FILE)
            .expect("cache path");
    crate::testutil::set_mtime(
        &path,
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(mtime_ms),
    );
    let stamp_ms: u64 = 1_750_000_000_000;
    let mut stamped = body(7);
    stamped.fetched_at = Some(stamp_ms);
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cx2"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &stamped,
    );

    let rows = crate::tui::app::codex_rows();
    assert_eq!(
        rows.iter().map(|r| r.fetched_at).collect::<Vec<_>>(),
        vec![Some(mtime_ms), Some(stamp_ms)],
        "the unstamped cache reads its mtime; the stamped one its own stamp"
    );
}

/// A codex cache stamped past the clock dates its windows by the file's mtime,
/// the usage seeds' rule: a future stamp proves the clock moved, never that
/// the read is fresh (T6 residue review R4).
#[test]
fn codex_rows_date_a_future_stamped_cache_by_its_mtime() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1"]);
    let mut info = crate::usage::map_codex_usage(
        r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":42,"limit_window_seconds":18000,"reset_after_seconds":600}}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    let day_ms: u64 = 86_400_000;
    info.fetched_at = Some(crate::usage::now_ms() + day_ms);
    let cx1 = crate::profile::ProfileName::from("cx1");
    crate::profile_cache::write_profile_cache(&cx1, crate::profile_cache::USAGE_CACHE_FILE, &info);
    let mtime_ms: u64 = 1_760_000_000_000;
    let path =
        crate::profile_cache::profile_cache_path(&cx1, crate::profile_cache::USAGE_CACHE_FILE)
            .expect("cache path");
    crate::testutil::set_mtime(
        &path,
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(mtime_ms),
    );

    let rows = crate::tui::app::codex_rows();
    assert_eq!(
        rows.iter().map(|r| r.fetched_at).collect::<Vec<_>>(),
        vec![Some(mtime_ms)],
        "a stamp past the clock reads the file's mtime"
    );
}

/// The plan cell's fallback: a captured-but-never-polled account still shows
/// its tier off the store's id_token `chatgpt_plan_type` claim, and the cached
/// `wham/usage` plan wins the moment a poll has answered.
#[test]
fn codex_rows_plan_falls_back_to_the_id_token_claim() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2"]);

    let id_token = crate::testutil::codex_jwt(
        r#"{"https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}"#,
    );
    for name in ["cx1", "cx2"] {
        crate::testutil::write_codex_store(
            name,
            &format!(
                r#"{{"tokens":{{"id_token":"{id_token}","access_token":"a","refresh_token":"rt","account_id":"acc"}}}}"#
            ),
        );
    }

    let pro = crate::usage::map_codex_usage(
        r#"{"plan_type":"pro","rate_limit":{"primary_window":{"used_percent":42,"limit_window_seconds":18000,"reset_after_seconds":600}}}"#,
        crate::usage::now_epoch_secs(),
    )
    .expect("maps");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("cx2"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &pro,
    );

    let rows = crate::tui::app::codex_rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].plan.as_deref(),
        Some("plus"),
        "no cache: the id_token claim stands in"
    );
    assert_eq!(
        rows[1].plan.as_deref(),
        Some("pro"),
        "the cached plan wins over the id_token claim"
    );
}

/// A codex row's usage cells take the claude row's columns: the 5h value sits
/// under the `5h` header (the same lead-in as the claude bar), the 7d value
/// under `7d`, and when the width drops the 7d column the codex row renders no
/// 7d cell at all, so nothing lands under `live` for a row that has no live
/// sessions.
#[test]
fn a_codex_rows_usage_cells_sit_under_their_headers() {
    let _home = crate::testutil::HomeSandbox::new();
    let row = CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 42.0,
            resets_at: None,
        }),
        seven_day: None,
        resets: None,
        fetched_at: None,
    };
    let (config, readings) = config_with(vec![], None, vec![]);
    let app = App::new(config);

    let wide = clock_widths(80, &app, &readings);
    assert!(wide.seven_day > 0, "80 columns keep the 7d column");
    let line = render_codex_row(&row, 0, &wide, false, 0);
    assert_eq!(
        five_hour_cell_text(&wide, false, &line),
        fixed("42%", wide.five_hour),
        "the 5h value sits under the 5h header, left-aligned like the claude bar"
    );
    assert_eq!(
        seven_day_cell_text(&wide, &line),
        fixed("—", wide.seven_day),
        "a missing window is a dash under its own header"
    );

    let narrow = clock_widths(56, &app, &readings);
    assert_eq!(narrow.seven_day, 0, "56 columns drop the 7d column");
    let line = render_codex_row(&row, 0, &narrow, false, 0);
    assert_eq!(
        five_hour_cell_text(&narrow, false, &line),
        fixed("42%", narrow.five_hour)
    );
    assert_eq!(
        live_cell_text(&narrow, &line).trim_end(),
        "",
        "no 7d cell is rendered where the column is gone, so nothing sits under live"
    );
}

/// The banked-reset chip renders only while a reset is available, trailing the
/// usage cells: `↺ N` names what `clauth limit-reset` would spend.
#[test]
fn a_codex_row_shows_the_reset_chip_only_while_one_is_available() {
    let _home = crate::testutil::HomeSandbox::new();
    let row = |resets: Option<i64>| CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets,
        fetched_at: None,
    };
    let (config, readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    // The chip renders only while the widths charge its slot, which needs a
    // visible codex row carrying a reset.
    app.codex_rows = vec![row(Some(2))];
    let text = |line: ratatui::text::Line<'_>| -> String {
        line.spans.iter().map(|s| s.content.clone()).collect()
    };

    let wide = clock_widths(80, &app, &readings);
    assert!(
        text(render_codex_row(&row(Some(2)), 0, &wide, false, 0)).contains("↺ 2"),
        "two banked resets render the chip"
    );
    assert!(
        !text(render_codex_row(&row(None), 0, &wide, false, 0)).contains("↺"),
        "no available reset (the constructor floors zero to None): no chip"
    );
}

/// A claude row carries the banked-reset chip its codex twin does, read off
/// the account's own `limit_resets.json`: two usable draw `↺ 2`; zero usable
/// or no reading draws none.
#[test]
fn a_claude_row_shows_the_reset_chip_from_its_side_read() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    crate::testutil::write_claude_limit_resets("lr2c", 2, &["five_hour"], None, now);
    crate::testutil::write_claude_limit_resets("lr2z", 0, &["five_hour"], None, now);
    let (config, readings) = config_with(
        vec![
            polled("lr2c", 80.0, 40.0, 3600),
            polled("lr2z", 80.0, 40.0, 3600),
            polled("lr2n", 80.0, 40.0, 3600),
        ],
        None,
        vec![],
    );
    let app = App::new(config);
    let rows = band_rows(&app, &readings, 120, 12);
    let row_of = |name: &str| -> String {
        rows.iter()
            .find(|r| r.contains(name))
            .unwrap_or_else(|| panic!("a row for {name}: {rows:?}"))
            .clone()
    };
    assert!(
        row_of("lr2c").contains("↺ 2"),
        "two usable resets draw the chip: {rows:?}"
    );
    assert!(
        !row_of("lr2z").contains('↺'),
        "zero usable draws none: {rows:?}"
    );
    assert!(
        !row_of("lr2n").contains('↺'),
        "no reading draws none: {rows:?}"
    );
}

/// The cell sitting under the `t/s` header on `row`, padding included; empty
/// when the column is dropped. Mirrors `five_hour_cell_text` so the pin proves
/// the cell sits under its own header, not just that a blank exists somewhere.
fn tps_column_text(widths: &OverviewWidths, row: &Line<'static>) -> String {
    if widths.tps == 0 {
        return String::new();
    }
    let header = line_text(&overview_header(widths, false));
    let col = header
        .find("t/s")
        .expect("the accounts table carries a `t/s` header");
    line_text(row).chars().skip(col).take(widths.tps).collect()
}

/// The banked-reset chip sits right behind the 7d column, ahead of `live` and
/// `t/s`: it starts one gap past the 7d column, the header leaves its slot
/// blank, and the `live` header starts past the chip's end, so a dim `↺ N`
/// never lands under `live` or `t/s` and reads as a session count or a speed.
/// Pinned by column position on a codex and a claude row, at a width with the
/// t/s column on and one with it off.
#[test]
fn a_reset_chip_sits_right_behind_the_7d_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    crate::testutil::write_claude_limit_resets("lr2c", 2, &["five_hour"], None, now);
    let codex = CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(2),
        fetched_at: None,
    };
    let (config, readings) = config_with(vec![polled("lr2c", 80.0, 40.0, 3600)], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![codex];

    // Panel inner widths at or below the layout cap, so the drawn frame lays
    // out exactly as `OverviewWidths::new` does (no fill). The set must hold a
    // width with the t/s column on and one with it off. 104 is left out: the
    // t/s column comes back there and leaves the chip no room, so the chip
    // sheds whole.
    let inner_widths = [96u16, 100, 108, 112, 116, 120, 122];
    let tps_states: std::collections::HashSet<bool> = inner_widths
        .iter()
        .map(|w| clock_widths(*w, &app, &readings).tps > 0)
        .collect();
    assert_eq!(tps_states.len(), 2, "the widths cover t/s on and off");

    for width in inner_widths {
        let widths = clock_widths(width, &app, &readings);
        assert_eq!(widths.live, LIVE_W, "the live column draws at {width}");
        let header = line_text(&overview_header(&widths, false));
        let col_of = |label: &str| -> usize {
            let byte = header
                .find(label)
                .unwrap_or_else(|| panic!("a `{label}` header at {width}: {header:?}"));
            header[..byte].chars().count()
        };
        let seven_col = col_of("7d");
        let live_col = col_of("live");
        let chip_at = seven_col + widths.seven_day + widths.gap;

        // Both rows come off one drawn frame. The panel adds its border and a
        // padding cell before a row's first cell; strip them so a row indexes
        // like the header line.
        let frame = band_rows(&app, &readings, width + 4, 12);
        let row_of = |name: &str| -> String {
            frame
                .iter()
                .find(|r| r.contains(name))
                .unwrap_or_else(|| panic!("a {name} row at {width}: {frame:?}"))
                .chars()
                .skip(2)
                .collect()
        };
        for (kind, text) in [("codex", row_of("cx1")), ("claude", row_of("lr2c"))] {
            let chip_col = text
                .chars()
                .position(|c| c == '↺')
                .unwrap_or_else(|| panic!("two banked resets draw the {kind} chip at {width}"));
            assert_eq!(
                chip_col, chip_at,
                "the {kind} chip starts one gap past the 7d column at {width}: {text:?}"
            );
            assert!(
                chip_col + "↺ 2".chars().count() < live_col,
                "the {kind} chip ends before the `live` header at {width}: {text:?} / {header:?}"
            );
        }
        let slot: String = header.chars().skip(chip_at).take(3).collect();
        assert_eq!(
            slot, "   ",
            "the header leaves the chip slot blank at {width}"
        );
    }
}

/// The t/s cell under the `t/s` header stays blank on a codex row carrying a
/// banked reset: the chip slot sits ahead of `live`, so nothing of it reaches
/// the speed column.
#[test]
fn a_codex_reset_chip_never_sits_under_the_tps_header() {
    let _home = crate::testutil::HomeSandbox::new();
    let row = CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(2),
        fetched_at: None,
    };
    let (config, readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    // The chip renders only while the widths charge its slot.
    app.codex_rows = vec![row.clone()];

    let wide = clock_widths(200, &app, &readings);
    assert_eq!((wide.live, wide.tps), (LIVE_W, TPS_W));
    let line = render_codex_row(&row, 0, &wide, false, 0);
    assert!(
        line_text(&line).contains("↺ 2"),
        "two banked resets render the chip"
    );
    assert_eq!(
        tps_column_text(&wide, &line),
        " ".repeat(wide.tps),
        "the t/s cell stays blank under the t/s header"
    );
}

/// A pool row pads the shared `↺ N` chip slot exactly as the claude and codex
/// rows do, so its blank live cell stays under the `live` header whether or
/// not any row carries a chip. The blank cell's position is invisible in the
/// frame's characters, so the pin reads the pool row's own rendered line: it
/// must end at the same column as the claude row's `live` cell, which the
/// frame draws under the header. A pool row that skipped the slot would end
/// `chip_w` cells short of it.
#[test]
fn a_pool_row_pads_the_chip_slot_so_its_live_slot_stays_under_the_live_header() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    crate::testutil::write_claude_limit_resets("lr2c", 2, &["five_hour"], None, now);
    let (config, readings) = config_with(vec![polled("lr2c", 80.0, 40.0, 3600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = crate::tui::app::ShuntPool::Read(vec![crate::gateway_admin::PoolProvider {
        name: "claude-main".to_string(),
        auth: crate::gateway_admin::PoolAuth::Claude,
        accounts: vec![crate::gateway_admin::PoolAccount {
            utilization_5h: Some(0.40),
            reset_5h: Some(now_epoch() + 3 * 3600),
            ..pool_account("alpha")
        }],
    }]);
    app.live_sessions = crate::live_sessions::LiveTally::of([live_row("4242-0", "lr2c", true)]);

    // Inner 50 (panel 54): the 7d and t/s columns are dropped and the chip
    // slot is charged, so the drawn rows share one trailing column set.
    let rows = band_rows(&app, &readings, 54, 12);
    let inner = |needle: &str| -> String {
        panel_inner(
            rows.iter()
                .find(|row| row.contains(needle))
                .unwrap_or_else(|| panic!("the {needle} row draws: {rows:?}")),
        )
    };
    let header = inner("account");
    assert!(
        header.trim_end().ends_with("live"),
        "the pin's width drops the t/s column after `live`: {header:?}"
    );
    let live_at = header[..header.find("live").expect("a `live` header")]
        .chars()
        .count();
    let claude_live: String = inner("❯").chars().skip(live_at).take(LIVE_W).collect();
    assert_eq!(
        claude_live, "1  ⇄",
        "the claude row's live cell sits under the `live` header"
    );

    let widths = clock_widths(50, &app, &readings);
    let (account, auth) = app.shunt_pool_row(0, 0).expect("the pool row");
    let pool = render_pool_row(
        &app,
        auth.clone().family(),
        account,
        &widths,
        false,
        ResetFmt::from_state(&app.config().state),
    );
    let pool = line_text(&pool);
    assert_eq!(
        pool.chars().count(),
        live_at + LIVE_W,
        "the pool row's blank live slot ends where the claude row's live cell ends: {pool:?} / {header:?}"
    );
}

/// When the 7d column is dropped, the `↺ N` chip still sits one gap past the
/// last usage column drawn: behind the 5h cell, on a claude and a codex row.
/// A slot charged only inside `if widths.seven_day > 0` leaves no room for it
/// here and both chips vanish.
#[test]
fn a_chip_draws_behind_the_5h_column_when_the_7d_column_is_dropped() {
    let _home = crate::testutil::HomeSandbox::new();
    let now = crate::usage::now_ms();
    crate::testutil::write_claude_limit_resets("lr2c", 2, &["five_hour"], None, now);
    let (config, readings) = config_with(vec![polled("lr2c", 80.0, 40.0, 3600)], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(2),
        fetched_at: None,
    }];
    let widths = clock_widths(50, &app, &readings);
    assert_eq!(widths.seven_day, 0, "the pin's width drops the 7d column");
    assert!(widths.chip_w > 0, "the pin's width charges the chip slot");

    let rows = band_rows(&app, &readings, 54, 12);
    let header = panel_inner(
        rows.iter()
            .find(|row| row.contains("account"))
            .expect("the accounts header draws"),
    );
    assert!(
        !header.contains("7d"),
        "the pin's width draws no 7d column: {header:?}"
    );
    let five_at = header[..header.find("5h").expect("a `5h` header")]
        .chars()
        .count();
    let chip_at = five_at + widths.five_hour + widths.gap;
    for name in ["lr2c", "cx1"] {
        let row = rows
            .iter()
            .find(|row| row.contains(name))
            .unwrap_or_else(|| panic!("the {name} row draws: {rows:?}"));
        let text = panel_inner(row);
        let chip_col = text.chars().position(|c| c == '↺').unwrap_or_else(|| {
            panic!("the {name} chip draws one gap past the 5h column: {text:?} / {header:?}")
        });
        assert_eq!(
            chip_col, chip_at,
            "the {name} chip starts one gap past the 5h column: {text:?} / {header:?}"
        );
    }
}

/// The `↺ N` chip slot's charge comes off the gap first, then the name down
/// to its floor, and past that the chip sheds whole: the name column is
/// untouched at wide panes, and the row never exceeds the pane. Codex-only
/// roster, one- and two-digit counts.
#[test]
fn a_codex_reset_chip_charges_the_gap_then_the_name_then_sheds() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    let rows = || {
        vec![
            CodexRow {
                name: crate::profile::ProfileName::from("cx1"),
                active: false,
                broken: false,
                plan: Some("pro".to_string()),
                five_hour: None,
                seven_day: None,
                resets: Some(12),
                fetched_at: None,
            },
            CodexRow {
                name: crate::profile::ProfileName::from("cx2"),
                active: false,
                broken: false,
                plan: Some("plus".to_string()),
                five_hour: None,
                seven_day: None,
                resets: Some(2),
                fetched_at: None,
            },
        ]
    };
    app.codex_rows = rows();

    // The gap absorbs the chip charge first: at these panes the name column is
    // unchanged by a banked reset.
    for inner in [132, 137, 140] {
        let name_with = clock_widths(inner as u16, &app, &readings).name;
        for r in &mut app.codex_rows {
            r.resets = None;
        }
        let name_without = clock_widths(inner as u16, &app, &readings).name;
        assert_eq!(name_with, name_without, "no name loss at inner {inner}");
        app.codex_rows = rows();
    }

    // The base row fits at loop widths below the layout width; wherever the
    // chip is charged the whole row fits too. Past it the renderer lays out
    // at the layout width and fills the slack, which the laid-out model does
    // not cover — there the rendered frame is the only check.
    for w in 60u16..=220 {
        let inner = usize::from(w) - 4;
        let widths = clock_widths((w - 4).min(OVERVIEW_MAX_W), &app, &readings);
        let base = super::fixed_overview_width_cols(
            widths.name,
            widths.kind,
            widths.five_hour,
            widths.seven_day,
            widths.live,
            widths.tps,
            widths.gap,
        ) + super::TIMER_SLOT;
        if inner <= usize::from(OVERVIEW_MAX_W) {
            assert!(base <= inner, "the base row exceeds the pane at {w}");
        }
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 20)).expect("terminal");
        term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
            .expect("draw");
        let rows = crate::testutil::buffer_rows(term.backend().buffer());
        if rows.iter().any(|r| r.contains("↺")) {
            // "↺ 12" — the widest chip in the fixture — sits one gap past the
            // columns; a charged row renders its chip whole at every width.
            assert!(
                rows.iter().any(|r| r.contains("↺ 12")),
                "the charged row renders its chip whole at {w}: clipped by the pad"
            );
        }
    }

    // Below the name floor the chip sheds whole: inner 30 leaves no room even
    // with the gap at its floor and the name at `NAME_READING_FLOOR`.
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(34, 20)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        !rows.iter().any(|r| r.contains("↺")),
        "the chip sheds whole below the name floor: {rows:?}"
    );
}

/// Below the cap the chip charge comes off the gap first, then the name down
/// to its floor, so a banked reset still shows its chip beside a long claude
/// name at the widths where that charge binds. The expected frames hold this
/// exact fixture with the chip's slot right behind the 7d column; dropping the
/// name arm makes the chip vanish here.
const BELOW_CAP_CHIP_FRAMES: &[(u16, &[&str])] = &[
    (
        106,
        &[
            "╭─ ACCOUNTS ──────────────────────────────────────────────────────────────────────── 1 claude · 1 codex ─╮",
            "│     account  type                  5h                          7d                                 live │",
            "│ ❯ ✻ ax-mai…  —                                 —                           —                           │",
            "│                                                                                                        │",
            "│   codex                                                                                                │",
            "│     cx1      pro                   —                           —                            ↺ 12       │",
            "│                                                                                                        │",
            "│                                                                                                        │",
            "│                                                                                                        │",
            "│                                                                                                        │",
            "│                                                                                                        │",
            "╰────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
    ),
    (
        111,
        &[
            "╭─ ACCOUNTS ───────────────────────────────────────────────────────────────────────────── 1 claude · 1 codex ─╮",
            "│     accou…  type                  5h                          7d                                 live  t/s  │",
            "│ ❯ ✻ ax-ma…  —                                 —                           —                                 │",
            "│                                                                                                             │",
            "│   codex                                                                                                     │",
            "│     cx1     pro                   —                           —                            ↺ 12             │",
            "│                                                                                                             │",
            "│                                                                                                             │",
            "│                                                                                                             │",
            "│                                                                                                             │",
            "│                                                                                                             │",
            "╰─────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
    ),
];

/// The below-cap chip frames at the widths where the unbanded name charge
/// binds (name column 7/6): the chip shows whole because the name pays for it.
#[test]
fn the_below_cap_chip_still_shows_where_the_name_pays_for_it() {
    let _home = crate::testutil::HomeSandbox::new();
    let (p, readings) = profile("ax-main-long", 95.0, 42.0, 3600);
    let (config, _readings) = config_with(vec![(p, readings)], Some("ax-main-long"), vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    for (w, want) in BELOW_CAP_CHIP_FRAMES {
        let rows = accounts_rows(&app, *w, 12);
        assert_eq!(
            rows.iter().map(String::as_str).collect::<Vec<_>>(),
            *want,
            "the below-cap chip frame at {w} columns"
        );
    }
}

/// An absurd codex reading (`codex_label` prints utilization unclamped, so a
/// `used_percent` of 1e300 gives a ~300-cell label the tiers cannot fit) makes
/// the laid-out row wider than the panel: it draws flush left and clipped, and
/// the fill arithmetic, which has no slack to spread, must not underflow.
#[test]
fn an_absurd_codex_reading_draws_clipped_instead_of_panicking_the_band() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: None,
        five_hour: Some(UsageWindow {
            utilization: 1e300,
            resets_at: None,
        }),
        seven_day: None,
        resets: None,
        fetched_at: None,
    }];
    for w in [127u16, 130, 160, 200] {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 8)).expect("terminal");
        term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
            .expect("draw");
        let rows = crate::testutil::buffer_rows(term.backend().buffer());
        assert!(
            rows[1].starts_with("│     account"),
            "the {w}-column header must draw flush left (no left margin): {:?}",
            rows[1]
        );
    }
}

/// A banked codex reset's `↺ N` chip slot widens every row by its own width, so
/// the fill spreads only the slack left past the widest row the layout can draw
/// — the columns plus the chip slot. Panel widths just around the layout width
/// are the tight window: there the slack is a cell or none, and a fill sized
/// on the columns alone spreads the chip's own cells and clips its digits.
#[test]
fn a_banked_codex_chip_never_clips_just_above_the_cap() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    // The chip's clip window sits just above the cap, wherever the charged row
    // leaves less ride than half the leftover: sweep the whole window.
    for w in 123u16..=133 {
        let rows = accounts_rows(&app, w, 20);
        assert!(
            rows.iter().any(|r| r.contains("↺ 12")),
            "the banked reset chip renders whole at {w} columns: {rows:?}"
        );
    }
}

/// Seeds a fresh tps snapshot for the named claude accounts, so the table's
/// per-row t/s cells render their speed figures.
fn tps_fixture(app: &mut App, names: &[&str], speed: f64) {
    let figures = |speed: f64| crate::tps::Figures {
        live: crate::tps::Figure {
            rate: speed,
            speed: Some(speed),
        },
        ..crate::tps::Figures::default()
    };
    let stamp =
        chrono::DateTime::from_timestamp_millis(i64::try_from(crate::usage::now_ms()).unwrap_or(0))
            .unwrap_or_else(chrono::Utc::now)
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string();
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: stamp,
        ..crate::tps::Snapshot::default()
    };
    for name in names {
        snap.accounts.insert((*name).to_string(), figures(speed));
    }
    app.set_tps(Some(snap));
}

/// The clock-mode band fixture: one reading-carrying account, its reset stamp
/// mode, and a fresh tps figure. With `resets` the 5h/7d windows carry resets,
/// so the cells render countdowns and wall-clock stamps (read by substring
/// only); without, both windows are reset-free so the frames hold no
/// wall-clock text and stay byte-stable across runs. The account is not
/// active: an active account burning tps renders the animated active mark,
/// which re-times every frame.
fn clock_band_app(display: ResetDisplay, resets: bool) -> (App, ReadingsSnapshot) {
    let (p, mut r) = profile("ax-main-", 95.0, 42.0, 3600);
    if resets {
        r.usage.get_mut("ax-main-").unwrap().seven_day = Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        });
    } else {
        let five = r.usage.get_mut("ax-main-").unwrap();
        five.five_hour = Some(UsageWindow {
            utilization: 42.0,
            resets_at: None,
        });
    }
    let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
    config.state.reset_display = Some(display);
    let mut app = App::new(config);
    tps_fixture(&mut app, &["ax-main-"], 12.0);
    (app, readings)
}

/// Past the 122-cell layout the wall-clock stamps take back their room first
/// and the t/s column returns whole after them: in clock and both modes a wide
/// terminal keeps the t/s column — header and per-row cells alike — and the
/// 5h/7d cells keep their countdowns. Below the layout width nothing changes
/// (the byte pins cover 100..=126).
#[test]
fn the_band_keeps_the_speed_column_and_the_countdowns_in_clock_mode() {
    let _home = crate::testutil::HomeSandbox::new();
    for display in [ResetDisplay::Clock, ResetDisplay::Both] {
        let (app, readings) = clock_band_app(display, true);
        for w in [150u16, 160] {
            let rows = band_rows(&app, &readings, w, 12);
            let header = &rows[1];
            assert!(
                header.contains("t/s"),
                "{display:?} keeps the t/s header at {w} columns: {header}"
            );
            let account = rows
                .iter()
                .find(|r| r.contains("ax-main-"))
                .expect("the account row renders");
            // A char index, not the byte index `find` returns: the row's leading
            // border glyph is multibyte.
            let col = header
                .find("t/s")
                .map(|b| header[..b].chars().count())
                .expect("t/s header present");
            let cells: Vec<char> = account.chars().collect();
            assert_eq!(
                &cells[col..col + 4].iter().collect::<String>(),
                "  12",
                "{display:?} keeps the per-row t/s cell at {w} columns: header {header} / row {account}"
            );
            // A countdown exists only in both mode: in clock mode the user's own
            // setting renders the wall-clock stamp instead, and the reset part
            // the band may drop first is exactly what that mode renders. The
            // countdown rides inside the cell's reset parens, beside the stamp
            // when it fits.
            if display == ResetDisplay::Both {
                assert!(
                    account.contains("1h 0m"),
                    "{display:?} keeps the 5h countdown at {w} columns: {account}"
                );
                assert!(
                    account.contains("3d 5h"),
                    "{display:?} keeps the 7d countdown at {w} columns: {account}"
                );
            }
        }
    }

    // Past the 122-cell layout the stamps take their full room out of the slack
    // before the bars and gaps share it: in both mode each window's cell holds
    // its countdown AND its wall-clock stamp (`1h 0m · <time>`), so the row
    // carries two ` · ` joins. A 22-cell name fills the name column, the
    // tightest 122-cell layout, where t/s takes the stamps' room.
    let name = "abcdefghijklmnopqrstuv";
    let (p, mut r) = profile(name, 95.0, 42.0, 3600);
    r.usage.get_mut(name).unwrap().seven_day = Some(UsageWindow {
        utilization: 30.0,
        resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
    });
    let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
    config.state.reset_display = Some(ResetDisplay::Both);
    let mut app = App::new(config);
    tps_fixture(&mut app, &[name], 12.0);
    for w in [160u16, 200, 260] {
        let rows = band_rows(&app, &readings, w, 12);
        let account = rows
            .iter()
            .find(|r| r.contains(name))
            .expect("the account row renders");
        assert_eq!(
            account.matches(" · ").count(),
            2,
            "both windows carry their countdown and wall-clock stamp at {w} columns: {account}"
        );
    }
}

/// The flattened buffer cells of one `draw_overview_accounts` frame, drawn
/// with a caller-supplied readings snapshot rather than the app store's.
fn band_rows(app: &App, readings: &ReadingsSnapshot, w: u16, h: u16) -> Vec<String> {
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), app, readings, now_epoch_secs()))
        .expect("draw");
    crate::testutil::buffer_rows(term.backend().buffer())
}

/// SHA-256 over the frame's rows (newline-terminated), hex-encoded, so a
/// whole-frame byte pin stays a handful of hashes instead of hundreds of
/// strings.
fn frame_hash(rows: &[String]) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    for r in rows {
        h.update(r.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The codex `↺ N` chip never pays with a claude name: above the cap the name
/// column keeps its uncharged width (22 cells at the cap for these rosters),
/// so a 20- and a 22-cell name render whole. Past the 122-cell layout the
/// chip takes its room out of the slack before the bars and gaps share it, so
/// at 139 and 160 columns it draws in every mode and roster, a 22-cell name
/// column and both-mode wall-clock stamps included.
#[test]
fn the_chip_never_shrinks_a_claude_name_above_the_cap() {
    let _home = crate::testutil::HomeSandbox::new();
    let names = ["twenty-char-name-abc", "abcdefghijklmnopqrstuv"];
    let codex = || {
        vec![CodexRow {
            name: crate::profile::ProfileName::from("cx1"),
            active: false,
            broken: false,
            plan: Some("pro".to_string()),
            five_hour: None,
            seven_day: None,
            resets: Some(12),
            fetched_at: None,
        }]
    };
    for display in [None, Some(ResetDisplay::Both)] {
        let (mut config, readings) = config_with(
            names.iter().map(|n| profile(n, 95.0, 42.0, 3600)).collect(),
            Some("twenty-char-name-abc"),
            vec![],
        );
        config.state.reset_display = display;
        let mut app = App::new(config);
        app.codex_rows = codex();
        for w in [139u16, 160] {
            let rows = band_rows(&app, &readings, w, 12);
            for name in names {
                assert!(
                    rows.iter().any(|r| r.contains(name)),
                    "{display:?} keeps a {name} name whole at {w} columns: {rows:?}"
                );
            }
            assert!(
                rows.iter().any(|r| r.contains("↺ 12")),
                "{display:?} draws the chip whole past the layout width at {w}: {rows:?}"
            );
        }
    }

    // A short-name roster draws it too, in relative and in both mode (where
    // the wall-clock stamps fill the 122-cell layout exactly).
    for display in [None, Some(ResetDisplay::Both)] {
        let chip_shows = true;
        let (mut config, readings) =
            config_with(vec![profile("ax", 95.0, 42.0, 3600)], Some("ax"), vec![]);
        config.state.reset_display = display;
        let mut app = App::new(config);
        app.codex_rows = codex();
        for w in [139u16, 160] {
            let rows = band_rows(&app, &readings, w, 12);
            assert_eq!(
                rows.iter().any(|r| r.contains("↺ 12")),
                chip_shows,
                "{display:?} shows the chip exactly where room is left at {w} columns: {rows:?}"
            );
        }
    }
}

/// A heading is prose, not a table column: the `shunt — not read: <reason>`
/// line keeps the full inner width a too-long reason needs, never clipping
/// early at the panel border.
#[test]
fn an_unread_shunt_reason_keeps_its_tail_above_the_cap() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    let reason = "gateway refused the read and the retry ladder ran out before the probe window closed, leaving the pool unreadable for this session".to_string();
    assert_eq!(reason.chars().count(), 130);
    app.shunt_pool = crate::tui::app::ShuntPool::NotRead(reason.clone());
    let rows = accounts_rows(&app, 160, 12);
    assert!(
        rows.iter().any(|r| r.contains(reason.as_str())),
        "the not-read reason renders whole at 160 columns: {rows:?}"
    );
}

/// Per-frame FNV-1a of the clock/both band frames at 100..=126 columns,
/// captured off the pre-band renderer (d01f99cb) with this exact fixture.
/// The Clock and Both rows match at every width because the fixture's windows
/// are reset-free — the display mode touches no byte below the cap — so the
/// pin locks the column path, and the stamp-bearing cells below the cap are
/// covered by the reset-mode sweep and the speed-column test.
const CLOCK_BAND_FRAMES: &[(ResetDisplay, u16, &str)] = &[
    (
        ResetDisplay::Clock,
        100,
        "b2412ec01c5bbf6d2622ee96d9064419a99841602011499dd34f75f19546cc73",
    ),
    (
        ResetDisplay::Clock,
        101,
        "ebba2fdaf3c68ec5a9cf0e195deaac878f763e0b17078a4c1c443aac34d238c0",
    ),
    (
        ResetDisplay::Clock,
        102,
        "c10e5bca37fb85a72c0d4c00d80abccf490c70de5af0442f1968f93ee9f55812",
    ),
    (
        ResetDisplay::Clock,
        103,
        "f0e75e8b98348363b2e10eb6c531f470f200727c520ef5a1149c43518af9eaa0",
    ),
    (
        ResetDisplay::Clock,
        104,
        "165b38861e5bdca5ae061e28598ec737ba22ebef2148a21e77a0eb2c92804765",
    ),
    (
        ResetDisplay::Clock,
        105,
        "98fcdd54aa480eb0ea4c624049cc712dd5e95372d8ced561d046470cddebeb37",
    ),
    (
        ResetDisplay::Clock,
        106,
        "b3ad8fdc49f9e0054237e3803ff417c7353384b310003c24407dbdc0b0558c30",
    ),
    (
        ResetDisplay::Clock,
        107,
        "3b383677350987eb639c06553743dfad21a44df7e9ba14379cfe29db9be28acd",
    ),
    (
        ResetDisplay::Clock,
        108,
        "7705a7ef5de3ba2e196a7c97a33d670ec7b99dc94478d8a1cbb8dc22b9023051",
    ),
    (
        ResetDisplay::Clock,
        109,
        "74450f3711a518f592d553f6ea9445b653854292400cd3c7b6de0d116eefebfc",
    ),
    (
        ResetDisplay::Clock,
        110,
        "3b7e5f153f542e8e51f110099870239707434a965dadfdf634915f98292b6817",
    ),
    (
        ResetDisplay::Clock,
        111,
        "935b7c6723bf3da9750dca5b37a6b3782695c3b37645e38617f1dd8067e4044e",
    ),
    (
        ResetDisplay::Clock,
        112,
        "76b30956bbb5949b85dfb7b50c17482e9b55eeaf747dc925e09813a6717ca500",
    ),
    (
        ResetDisplay::Clock,
        113,
        "47a19cfc51568ec7f45021e7eec293b26f4063c6d7854431219f1f29d455562d",
    ),
    (
        ResetDisplay::Clock,
        114,
        "38ae7c533652e60265c7f2a235058d8751ee4d0f580c1abf63672d2daf2dcdf7",
    ),
    (
        ResetDisplay::Clock,
        115,
        "47cb08e45da45cfabdd7a2277ad161f7e3ff1f1ba4e666f391526f5cc3645fc6",
    ),
    (
        ResetDisplay::Clock,
        116,
        "411caacb4fc2e7a34e8b957df5e6640d5d76f412cb0af6364ebacfbdcb89a515",
    ),
    (
        ResetDisplay::Clock,
        117,
        "257dc858804cf7e9cb01fc4295f12fbc79167d57122e66154da242ad56f3e1c1",
    ),
    (
        ResetDisplay::Clock,
        118,
        "d003921cffb1b43139514e2c4c1d19913a945af41daa38f434496c89b2e13313",
    ),
    (
        ResetDisplay::Clock,
        119,
        "309b6df6149dc25cce5ce1efed9f991e0eae5105715c48b423c11ff6e600b2ca",
    ),
    (
        ResetDisplay::Clock,
        120,
        "4f3134fa91c652925f11be944bf3dc298120937a39253dbbd4622f0f30d2db3e",
    ),
    (
        ResetDisplay::Clock,
        121,
        "57299969cce4a2bc9961b00110a4e9bb0a5d0348b64db5030d7ca55366d5856a",
    ),
    (
        ResetDisplay::Clock,
        122,
        "4ccec46540ea24ce41f4d81645cf45f70f752ec9f8f5a64dd76438bb03b75337",
    ),
    (
        ResetDisplay::Clock,
        123,
        "ea8f41741645130eef66ecbc43e7211775898ffa114b5576fef8f107bef57c7d",
    ),
    (
        ResetDisplay::Clock,
        124,
        "d92b673f7405e7e84a54a013e61b99d7609444edc9f1c1141448e88b6ec422cf",
    ),
    (
        ResetDisplay::Clock,
        125,
        "399f74530ded36e25a5f9f125a125c1c63b22e4318d10e583585ed9b93dd20fc",
    ),
    (
        ResetDisplay::Clock,
        126,
        "60ef073e3e7142e814be399b3953d13cacabbbfbec15034942d383c67af4199b",
    ),
    (
        ResetDisplay::Both,
        100,
        "b2412ec01c5bbf6d2622ee96d9064419a99841602011499dd34f75f19546cc73",
    ),
    (
        ResetDisplay::Both,
        101,
        "ebba2fdaf3c68ec5a9cf0e195deaac878f763e0b17078a4c1c443aac34d238c0",
    ),
    (
        ResetDisplay::Both,
        102,
        "c10e5bca37fb85a72c0d4c00d80abccf490c70de5af0442f1968f93ee9f55812",
    ),
    (
        ResetDisplay::Both,
        103,
        "f0e75e8b98348363b2e10eb6c531f470f200727c520ef5a1149c43518af9eaa0",
    ),
    (
        ResetDisplay::Both,
        104,
        "165b38861e5bdca5ae061e28598ec737ba22ebef2148a21e77a0eb2c92804765",
    ),
    (
        ResetDisplay::Both,
        105,
        "98fcdd54aa480eb0ea4c624049cc712dd5e95372d8ced561d046470cddebeb37",
    ),
    (
        ResetDisplay::Both,
        106,
        "b3ad8fdc49f9e0054237e3803ff417c7353384b310003c24407dbdc0b0558c30",
    ),
    (
        ResetDisplay::Both,
        107,
        "3b383677350987eb639c06553743dfad21a44df7e9ba14379cfe29db9be28acd",
    ),
    (
        ResetDisplay::Both,
        108,
        "7705a7ef5de3ba2e196a7c97a33d670ec7b99dc94478d8a1cbb8dc22b9023051",
    ),
    (
        ResetDisplay::Both,
        109,
        "74450f3711a518f592d553f6ea9445b653854292400cd3c7b6de0d116eefebfc",
    ),
    (
        ResetDisplay::Both,
        110,
        "3b7e5f153f542e8e51f110099870239707434a965dadfdf634915f98292b6817",
    ),
    (
        ResetDisplay::Both,
        111,
        "935b7c6723bf3da9750dca5b37a6b3782695c3b37645e38617f1dd8067e4044e",
    ),
    (
        ResetDisplay::Both,
        112,
        "76b30956bbb5949b85dfb7b50c17482e9b55eeaf747dc925e09813a6717ca500",
    ),
    (
        ResetDisplay::Both,
        113,
        "47a19cfc51568ec7f45021e7eec293b26f4063c6d7854431219f1f29d455562d",
    ),
    (
        ResetDisplay::Both,
        114,
        "38ae7c533652e60265c7f2a235058d8751ee4d0f580c1abf63672d2daf2dcdf7",
    ),
    (
        ResetDisplay::Both,
        115,
        "47cb08e45da45cfabdd7a2277ad161f7e3ff1f1ba4e666f391526f5cc3645fc6",
    ),
    (
        ResetDisplay::Both,
        116,
        "411caacb4fc2e7a34e8b957df5e6640d5d76f412cb0af6364ebacfbdcb89a515",
    ),
    (
        ResetDisplay::Both,
        117,
        "257dc858804cf7e9cb01fc4295f12fbc79167d57122e66154da242ad56f3e1c1",
    ),
    (
        ResetDisplay::Both,
        118,
        "d003921cffb1b43139514e2c4c1d19913a945af41daa38f434496c89b2e13313",
    ),
    (
        ResetDisplay::Both,
        119,
        "309b6df6149dc25cce5ce1efed9f991e0eae5105715c48b423c11ff6e600b2ca",
    ),
    (
        ResetDisplay::Both,
        120,
        "4f3134fa91c652925f11be944bf3dc298120937a39253dbbd4622f0f30d2db3e",
    ),
    (
        ResetDisplay::Both,
        121,
        "57299969cce4a2bc9961b00110a4e9bb0a5d0348b64db5030d7ca55366d5856a",
    ),
    (
        ResetDisplay::Both,
        122,
        "4ccec46540ea24ce41f4d81645cf45f70f752ec9f8f5a64dd76438bb03b75337",
    ),
    (
        ResetDisplay::Both,
        123,
        "ea8f41741645130eef66ecbc43e7211775898ffa114b5576fef8f107bef57c7d",
    ),
    (
        ResetDisplay::Both,
        124,
        "d92b673f7405e7e84a54a013e61b99d7609444edc9f1c1141448e88b6ec422cf",
    ),
    (
        ResetDisplay::Both,
        125,
        "399f74530ded36e25a5f9f125a125c1c63b22e4318d10e583585ed9b93dd20fc",
    ),
    (
        ResetDisplay::Both,
        126,
        "60ef073e3e7142e814be399b3953d13cacabbbfbec15034942d383c67af4199b",
    ),
];

/// Below the cap the clock-mode band is untouched: at 100..=126 columns the
/// clock and both frames draw byte-identical to the pre-band renderer. The
/// fixture's windows carry no reset stamps, so the frames hold no wall-clock
/// text and the pin is stable across runs; the countdown-bearing cells are
/// pinned by the speed-column test above.
#[test]
fn the_clock_band_below_the_cap_is_byte_identical() {
    let _home = crate::testutil::HomeSandbox::new();
    for (display, w, want) in CLOCK_BAND_FRAMES {
        let (app, readings) = clock_band_app(*display, false);
        let rows = band_rows(&app, &readings, *w, 12);
        assert_eq!(
            frame_hash(&rows),
            *want,
            "the {display:?} frame at {w} columns must draw byte-identical below the cap"
        );
    }
}

/// A quarantined codex chain renders the same broken-login `×` the claude row
/// shows; a live chain keeps the blank marker cell. The quarantine read joins
/// the once-a-second `codex_rows` snapshot, never a per-frame renderer read.
#[test]
fn a_quarantined_codex_row_renders_the_broken_marker() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = home.home().join(".clauth");
    crate::profile::mkdir_700(&dir).expect("mkdir .clauth");
    std::fs::write(
        dir.join("codex-profiles.toml"),
        "active_profile = \"cx2\"\nprofiles = [\"cx1\", \"cx2\"]\n",
    )
    .expect("write codex state");

    crate::testutil::write_codex_store(
        "cx1",
        &crate::testutil::codex_auth_body("acc.1", "refresh.cx1"),
    );
    crate::testutil::write_codex_store(
        "cx2",
        &crate::testutil::codex_auth_body("acc.2", "refresh.cx2"),
    );
    crate::codex_auth::quarantine_for_test("cx1", "reused", "refresh.cx1");

    let rows = crate::tui::app::codex_rows();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].broken, "the snapshot carries the quarantine read");
    assert!(!rows[1].broken, "no record for cx2");

    let (config, readings) = config_with(vec![], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(80, &app, &readings);
    let broken = render_codex_row(&rows[0], 0, &widths, false, 0);
    let live = render_codex_row(&rows[1], 1, &widths, false, 0);

    // The codex row carries the list rows' slots (blank 2-cell cursor prefix,
    // marker cell, gap, name), so the glyph and the name sit in the claude
    // rows' columns: the name under the header's `account`, the marker two
    // cells before it.
    let header = line_text(&overview_header(&widths, false));
    let name_col = header
        .find("account")
        .expect("the accounts table carries an `account` header");
    let broken_text: Vec<char> = line_text(&broken).chars().collect();
    let live_text: Vec<char> = line_text(&live).chars().collect();
    assert_eq!(
        broken_text[..name_col + 3].iter().collect::<String>(),
        "  × cx1",
        "a quarantined chain shows the broken glyph in the marker cell"
    );
    assert_eq!(
        live_text[..name_col + 3].iter().collect::<String>(),
        "  ⏣ cx2",
        "the active account's codex mark takes the marker cell"
    );
    let glyph = broken
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "×")
        .expect("the broken glyph is its own span");
    assert_eq!(
        glyph.style.fg,
        theme::danger().fg,
        "the broken glyph carries the same danger hue as the claude marker"
    );

    // The dead credential outranks the active mark: an account that is both
    // active and quarantined keeps its `×`.
    let active_broken = render_codex_row(
        &CodexRow {
            active: true,
            ..rows[0].clone()
        },
        0,
        &widths,
        false,
        0,
    );
    let text = line_text(&active_broken);
    assert!(
        !text.contains('⏣'),
        "a quarantined chain hides the codex mark: {text}"
    );
    let glyph = active_broken
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "×")
        .expect("an active quarantined row keeps its broken glyph");
    assert_eq!(glyph.style.fg, theme::danger().fg);
}

/// The 7d cell text, padding included, under the `7d` header; empty when the
/// column is dropped. Mirrors `five_hour_cell_text` so the pin proves the cell
/// sits under its own header, not just that a stamp exists somewhere on the row.
fn seven_day_cell_text(widths: &OverviewWidths, row: &Line<'static>) -> String {
    if widths.seven_day == 0 {
        return String::new();
    }
    let header = line_text(&overview_header(widths, false));
    let col = header
        .find("7d")
        .expect("the accounts table carries a `7d` header");
    line_text(row)
        .chars()
        .skip(col)
        .take(widths.seven_day)
        .collect()
}

/// A 12-char account row under `reset_display = both` must never lose its 5h
/// wall-clock stamp (`· HH:MM`) while the 7d column still paints only the bare
/// `XX%`. The 7d tier at inner totals 93..101 reserved 17 cells for a bar but
/// painted 4 (the bar gate is `widths.seven_day >= 18`), so the 5h clock bonus
/// starved and the stamp dropped between 96 and 97 terminal cols with nothing
/// gained.
///
/// Sweeps TERMINAL widths 40..=170; each render runs in the list-area inner
/// width 4 cells narrower (the accounts panel's 2 border cells + 1 padding cell
/// per side, same offset the render smoke test pins). Asserts the 7d stamp map
/// stays monotone and every 5h-stamp loss is paid for by a newly appeared 7d
/// bar, then pins the 96/97 boundary in both directions.
#[test]
fn five_hour_stamp_never_lost_without_a_7d_bar_gain() {
    let _home = crate::testutil::HomeSandbox::new();
    let (p, mut p_readings) = profile("aaaaaaaaaaaa", 40.0, 60.0, 3 * 3600 + 1800);
    if let Some(ref mut usage) = p_readings.usage.get_mut("aaaaaaaaaaaa") {
        usage.seven_day = Some(UsageWindow {
            utilization: 60.0,
            resets_at: Some(reset_in(4 * 86400 + 43200)),
        });
    }
    let (mut config, readings) = config_with(vec![(p, p_readings)], None, vec![]);
    config.state.reset_display = Some(ResetDisplay::Both);
    let app = App::new(config);

    let mut five_stamp = Vec::with_capacity((170 - 40 + 1) as usize);
    let mut seven_stamp = Vec::with_capacity((170 - 40 + 1) as usize);
    let mut seven_bar = Vec::with_capacity((170 - 40 + 1) as usize);

    for terminal in 40u16..=170 {
        let widths = clock_widths(terminal - 4, &app, &readings);
        let row = render_overview_row(&app, 0, &widths, false, false, &readings);
        let five = five_hour_cell_text(&widths, false, &row);
        let seven = seven_day_cell_text(&widths, &row);
        five_stamp.push(five.contains('·'));
        seven_stamp.push(seven.contains('·'));
        seven_bar.push(seven.contains('['));
    }

    // The 7d stamp never blinks: once it appears at some width it stays at
    // every wider width, like the live column.
    for i in 1..seven_stamp.len() {
        assert!(
            !seven_stamp[i - 1] || seven_stamp[i],
            "7d stamp disappears at terminal width {}",
            40 + i
        );
    }

    // A width that drops the 5h stamp must newly show the 7d bar at that same
    // width, so the loss is a real trade, never a bare gutter.
    for i in 1..five_stamp.len() {
        if five_stamp[i - 1] && !five_stamp[i] {
            assert!(
                seven_bar[i] && !seven_bar[i - 1],
                "5h stamp lost with no new 7d bar at terminal width {}",
                40 + i
            );
        }
    }

    // The measured boundary, pinned in both directions: 96 and 97 cols both
    // keep the stamp. Before the fix 97 dropped it while 96 kept it.
    assert!(five_stamp[96 - 40], "5h stamp present at 96 cols");
    assert!(
        five_stamp[97 - 40],
        "5h stamp present at 97 cols (the defect width)"
    );
}

// ── peak-rate marker (▲) ─────────────────────────────────────────────────────

/// A table whose `deepseek` store key holds one model with a flat base plus a
/// `start`–`end` window: "00:00"–"24:00" covers every hour (peak whatever the
/// real clock says), "12:00"–"12:00" no hour (never peak) — the two
/// deterministic fixtures the marker tests need, time-independent by
/// construction. The store-key shape is the point: the indicator is
/// provider-bound, so the table must carry the provider's own store row.
fn windowed_table(start: &str, end: &str) -> crate::pricing::PriceTable {
    crate::pricing::PriceTable::store_key_table(
        "deepseek",
        crate::pricing::PricedModel {
            id: "deepseek-v4-pro".to_owned(),
            prices: vec![
                crate::pricing::PriceEntry {
                    input: 0.5,
                    output: 1.0,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    constraint: None,
                    mode: None,
                    window_only: false,
                },
                crate::pricing::PriceEntry {
                    input: 1.0,
                    output: 2.0,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    constraint: Some(crate::pricing::Constraint::TimeWindow {
                        start: start.to_owned(),
                        end: end.to_owned(),
                    }),
                    mode: None,
                    window_only: false,
                },
            ],
            effective_at: None,
        },
        "2026-01-01",
    )
}

/// A profile on the deepseek endpoint — the provider whose store rows the
/// fixture tables carry — over the shared `profile` fixture shape. The peak
/// marker is provider-bound: what the profile pins never feeds it.
fn peak_profile(name: &str) -> (Profile, ReadingsSnapshot) {
    let (mut p, p_readings) = profile(name, 40.0, 20.0, 3600);
    p.base_url = Some("https://api.deepseek.com/anthropic".into());
    p.provider = Some(crate::providers::Provider::DeepSeek);
    (p, p_readings)
}

/// An active profile on peak hours keeps its `✻` — the active mark outranks
/// the peak marker, so `▲` never takes its slot.
#[test]
fn active_mark_outranks_the_peak_marker() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![peak_profile("a")], Some("a"), vec![]);
    let mut app = App::new(config);
    app.price_table = Some(windowed_table("00:00", "24:00"));
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(text.contains('✻'), "active peak row keeps ✻: {text}");
    assert!(
        !text.contains('▲'),
        "the mark outranks the peak marker: {text}"
    );
    let marker = line.spans.iter().find(|s| s.content == "✻").unwrap();
    assert_eq!(marker.style.fg, Some(theme::accent_2_color()));
}

/// A non-active profile on peak hours shows `▲` — the marker names the
/// surcharged rate on every row the active dot doesn't already claim.
#[test]
fn peak_marker_renders_on_inactive_rows() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(
        vec![peak_profile("a"), peak_profile("b")],
        Some("a"),
        vec![],
    );
    let mut app = App::new(config);
    app.price_table = Some(windowed_table("00:00", "24:00"));
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 1, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(text.contains('▲'), "inactive peak row renders ▲: {text}");
    assert!(
        !text.contains('✻'),
        "no active mark on the inactive row: {text}"
    );
    let marker = line.spans.iter().find(|s| s.content == "▲").unwrap();
    assert_eq!(marker.style.fg, theme::warning().fg);
}

/// A profile whose window is never active (off-peak by fixture) keeps its
/// `✻` and renders no `▲` — off-peak is the resting state and stays clean.
#[test]
fn off_peak_row_keeps_the_active_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    // An empty window ("12:00"–"12:00") is active at no hour.
    let (config, readings) = config_with(vec![peak_profile("a")], Some("a"), vec![]);
    let mut app = App::new(config);
    app.price_table = Some(windowed_table("12:00", "12:00"));
    let widths = clock_widths(80, &app, &readings);
    let text = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(text.contains('✻'), "off-peak active row keeps ✻: {text}");
    assert!(!text.contains('▲'), "no peak marker off-peak: {text}");
}

/// A usage alert (`!`) outranks the peak marker, like every other marker.
#[test]
fn bell_outranks_the_peak_marker() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![peak_profile("a")], Some("a"), vec![]);
    let mut app = App::new(config);
    app.price_table = Some(windowed_table("00:00", "24:00"));
    app.bell_fired.observe("a", Some(50.0), Some(60.0), true);
    let widths = clock_widths(80, &app, &readings);
    let text = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(text.contains('!'), "{text}");
    assert!(
        !text.contains('▲'),
        "bell yields to nothing but ⊖×⊘: {text}"
    );
}

/// Without a price table (still loading, or a failed fetch) no row claims
/// peak — an element with no status shows nothing.
#[test]
fn no_table_no_peak_marker() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) = config_with(vec![peak_profile("a")], Some("a"), vec![]);
    let app = App::new(config);
    let widths = clock_widths(80, &app, &readings);
    let text = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(!text.contains('▲'), "no table, no marker: {text}");
    assert!(text.contains('✻'), "the active mark is untouched: {text}");
}

// ── the accounts scrollbar measures every row the panel renders ───────────────

/// The accounts panel's scrollbar column, one char per list row: the padding
/// cell right of the list (`section_box` borders + pads one cell each side, so
/// it sits at `width - 2`), from the row under the column header down to the
/// bottom border.
fn accounts_scrollbar_column(app: &App, width: u16, height: u16) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
    })
    .expect("draw");
    let buf = term.backend().buffer();
    (2..height - 1)
        .map(|y| buf.cell((width - 2, y)).expect("cell").symbol().to_string())
        .collect()
}

/// Two claude rows never overflow a 5-row list on their own; with a codex
/// section (a spacer, a header line, three rows) the same list holds seven
/// rows, and the scrollbar must say so: it measures every row pushed, never
/// the claude rows alone. Both controls render no track at all.
#[test]
fn the_accounts_scrollbar_counts_the_codex_rows() {
    let _home = crate::testutil::HomeSandbox::new();
    let claude = || {
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
        ]
    };

    let (config, _readings) = config_with(claude(), None, vec![]);
    let no_codex = App::new(config);
    assert_eq!(
        accounts_scrollbar_column(&no_codex, 80, 8),
        "     ",
        "two claude rows fit a 5-row list: no track"
    );

    crate::testutil::write_codex_roster(&["cx1", "cx2", "cx3"]);
    let (config, _readings) = config_with(claude(), None, vec![]);
    let with_codex = App::new(config);
    assert_eq!(
        with_codex.codex_rows.len(),
        3,
        "fixture control: the roster loaded"
    );

    assert_eq!(
        accounts_scrollbar_column(&with_codex, 80, 12),
        "         ",
        "seven rows fit a 9-row list: no track"
    );
    assert_eq!(
        accounts_scrollbar_column(&with_codex, 80, 8),
        "┃┃┃┊┊",
        "seven rows overflow a 5-row list: thumb 5*5/7 = 3 rows at offset 0, then track"
    );
}

#[test]
fn selecting_the_active_codex_row_keeps_its_active_name_color() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    crate::testutil::write_codex_roster(&["cx1"]);
    let (config, readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows[0].active = true;
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 8)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("draw");
    let buf = term.backend().buffer();
    let rows = crate::testutil::buffer_rows(buf);
    let x = rows[3].find("cx1").expect("active Codex row is selected") as u16;
    assert!(rows[3].contains("❯"), "selection is visible: {rows:?}");
    assert_eq!(
        buf.cell((x, 3)).expect("name cell").fg,
        theme::accent().fg.expect("accent color")
    );
}

#[test]
fn the_last_codex_row_and_thumb_follow_a_short_viewport() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1", "cx2", "cx3"]);
    let (config, readings) = config_with(
        vec![
            profile("cl1", 80.0, 10.0, 3_600),
            profile("cl2", 80.0, 20.0, 3_600),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    assert_eq!(app.codex_rows.len(), 3);
    app.overview_cursor = 4;
    assert_eq!(
        app.current_main_item().map(|item| format!("{item:?}")),
        Some("Codex(2)".to_string())
    );
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 8)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        rows[6].contains("❯") && rows[6].contains("cx3"),
        "last row: {rows:?}"
    );
    assert_eq!(accounts_scrollbar_column(&app, 80, 8), "┊┊┃┃┃");
    app.harness_filter = crate::tui::app::HarnessFilter::Codex;
    app.overview_cursor = 2;
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("codex-only draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        rows[5].contains("❯") && rows[5].contains("cx3"),
        "codex-only: {rows:?}"
    );
    assert_eq!(accounts_scrollbar_column(&app, 80, 8), "     ");
}

/// The accounts list's rows with the panel border and padding cut off and
/// trailing blanks trimmed, so a heading line reads as its own text.
fn accounts_list_lines(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
    })
    .expect("draw");
    crate::testutil::buffer_rows(term.backend().buffer())
        .iter()
        .map(|row| {
            row.trim_start_matches('│')
                .trim_end_matches('│')
                .trim()
                .to_string()
        })
        .collect()
}

/// The codex section's heading is the harness name alone (cloudy
/// 2026-10-14: the `— switch with clauth <name>` tail is gone).
#[test]
fn the_codex_heading_is_the_harness_name_alone() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1"]);
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let app = App::new(config);
    let lines = accounts_list_lines(&app, 100, 12);
    assert!(
        lines.iter().any(|line| line == "codex"),
        "a heading line reads `codex` alone: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("switch with")),
        "no switch hint on the heading: {lines:?}"
    );
}

// ── the shunt pool section (B2; design record "Pool rows") ─────────────────

/// A pool account with every flag clear and no readings: available, unpaused.
fn pool_account(name: &str) -> crate::gateway_admin::PoolAccount {
    crate::gateway_admin::PoolAccount {
        name: name.to_string(),
        available: true,
        near_quota: false,
        cooldown_secs_remaining: None,
        needs_relogin: false,
        paused: false,
        disabled: false,
        utilization_5h: None,
        reset_5h: None,
        utilization_7d: None,
        reset_7d: None,
        utilization_7d_oi: None,
        reset_7d_oi: None,
        plan: None,
        status: None,
        requests_attempted: None,
        requests_failed: None,
        requests_cancelled: None,
        mean_latency_ms: None,
    }
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_secs()
}

/// Three providers, five pool rows: `alpha` (readings, available), `beta`
/// (needs a re-login), `cx-work` (cooling down 240 s), `spare` (paused), `k1`
/// (kimi, no actions).
fn sample_pool() -> crate::tui::app::ShuntPool {
    use crate::gateway_admin::{PoolAccount, PoolAuth, PoolProvider};
    let now = now_epoch();
    crate::tui::app::ShuntPool::Read(vec![
        PoolProvider {
            name: "claude-main".to_string(),
            auth: PoolAuth::Claude,
            accounts: vec![
                PoolAccount {
                    plan: Some("max".to_string()),
                    utilization_5h: Some(0.12),
                    reset_5h: Some(now + 3 * 3600),
                    utilization_7d: Some(0.40),
                    reset_7d: Some(now + 5 * 86_400),
                    ..pool_account("alpha")
                },
                PoolAccount {
                    available: false,
                    needs_relogin: true,
                    plan: Some("max".to_string()),
                    ..pool_account("beta")
                },
            ],
        },
        PoolProvider {
            name: "codex".to_string(),
            auth: PoolAuth::Codex,
            accounts: vec![
                PoolAccount {
                    available: false,
                    cooldown_secs_remaining: Some(240),
                    plan: Some("plus".to_string()),
                    utilization_5h: Some(0.55),
                    reset_5h: Some(now + 3600),
                    ..pool_account("cx-work")
                },
                PoolAccount {
                    available: false,
                    paused: true,
                    ..pool_account("spare")
                },
            ],
        },
        PoolProvider {
            name: "kimi".to_string(),
            auth: PoolAuth::Kimi,
            accounts: vec![pool_account("k1")],
        },
    ])
}

/// One claude account plus [`sample_pool`], the pool read in.
fn pool_app() -> App {
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = sample_pool();
    app
}

/// Each provider in the listing gets one `shunt (<provider>)` section heading
/// after the claude (and codex) rows, its accounts under it in listing order,
/// and the title-right meta counts the pool rows.
#[test]
fn pool_rows_list_under_one_heading_per_provider() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = pool_app();
    let lines = accounts_list_lines(&app, 100, 20);
    let at = |pred: &dyn Fn(&str) -> bool, what: &str| {
        lines
            .iter()
            .position(|line| pred(line))
            .unwrap_or_else(|| panic!("{what} not drawn: {lines:?}"))
    };
    let order = [
        at(&|l| l.contains("cl1"), "the claude row"),
        at(&|l| l == "shunt (claude-main)", "the claude-main heading"),
        at(&|l| l.contains("alpha"), "alpha"),
        at(&|l| l.contains("beta"), "beta"),
        at(&|l| l == "shunt (codex)", "the codex provider heading"),
        at(&|l| l.contains("cx-work"), "cx-work"),
        at(&|l| l.contains("spare"), "spare"),
        at(&|l| l == "shunt (kimi)", "the kimi heading"),
        at(&|l| l.contains("k1"), "k1"),
    ];
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "claude rows, then each provider heading with its accounts: {lines:?}"
    );
    assert!(
        accounts_title_row(&app, 60).ends_with(" 1 claude · 5 shunt ─╮"),
        "the meta counts the five pool rows: {:?}",
        accounts_title_row(&app, 60)
    );
}

/// Past the 122-cell layout a section heading keeps the panel's whole width,
/// in the cells the buffer draws: a provider named with lam-alef pairs (each
/// pair one cell to a whole-string measure, two drawn) whose heading fits the
/// panel renders whole, never padded into a clipped tail.
#[test]
fn a_lam_alef_pool_heading_that_fits_the_panel_renders_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    // Past the 122-cell layout width.
    for width in (128u16..=160).step_by(4) {
        for pairs in 20..=78usize {
            let name = "لا".repeat(pairs);
            let heading = format!("shunt ({name})");
            // `  shunt (` + the drawn name + `)` inside the list's inner width
            // (the panel less its two border and two gutter cells).
            if 2 + 7 + 2 * pairs + 1 > usize::from(width) - 4 {
                continue;
            }
            let mut app = pool_app();
            app.shunt_pool =
                crate::tui::app::ShuntPool::Read(vec![crate::gateway_admin::PoolProvider {
                    name: name.clone(),
                    auth: crate::gateway_admin::PoolAuth::Kimi,
                    accounts: vec![pool_account("k1")],
                }]);
            let lines = accounts_list_lines(&app, width, 20);
            assert!(
                lines.iter().any(|line| line == &heading),
                "width {width}, {pairs} pairs: the heading is clipped: {lines:?}"
            );
        }
    }
}

/// The foreground and modifiers of the first cell of the accounts-list line
/// whose trimmed text is exactly `heading`, drawn with the Overview cursor on
/// flat row `cursor`.
fn heading_cell(
    app: &mut App,
    cursor: usize,
    heading: &str,
) -> (ratatui::style::Color, ratatui::style::Modifier) {
    app.overview_cursor = cursor;
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
    })
    .expect("draw");
    let buf = term.backend().buffer();
    let rows = crate::testutil::buffer_rows(buf);
    let (y, row) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.trim_start_matches('│').trim_end_matches('│').trim() == heading)
        .unwrap_or_else(|| panic!("heading {heading:?} not drawn: {rows:?}"));
    let x = row
        .chars()
        .position(|c| c != '│' && c != ' ')
        .expect("a heading has text");
    let cell = buf
        .cell((
            u16::try_from(x).expect("x fits"),
            u16::try_from(y).expect("y fits"),
        ))
        .expect("cell in the buffer");
    (cell.fg, cell.modifier)
}

/// The `codex` and every `shunt (<provider>)` heading render `TEXT_DIM + bold`
/// at rest and `TEXT + bold` while the cursor rests on a row under it, the
/// list section-header rule (cloudy 2026-10-15, over the mockup's plain dim);
/// only the heading
/// over the cursor lifts.
#[test]
fn a_section_heading_lifts_only_while_a_row_under_it_holds_the_cursor() {
    use crate::tui::theme;
    use ratatui::style::Modifier;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    crate::testutil::write_codex_roster(&["cx1"]);
    let mut app = pool_app();
    // flat rows: cl1 0 · cx1 1 · alpha 2, beta 3 (claude-main) ·
    // cx-work 4, spare 5 (codex) · k1 6 (kimi)
    assert_eq!(app.main_items().len(), 7, "the fixture's flat rows");
    let rest = (theme::text_dim_color(), Modifier::BOLD);
    let lifted = (theme::text_color(), Modifier::BOLD);
    let headings = [
        "codex",
        "shunt (claude-main)",
        "shunt (codex)",
        "shunt (kimi)",
    ];
    let cases: [(usize, Option<&str>); 6] = [
        (0, None),
        (1, Some("codex")),
        (2, Some("shunt (claude-main)")),
        (3, Some("shunt (claude-main)")),
        (4, Some("shunt (codex)")),
        (6, Some("shunt (kimi)")),
    ];
    for (cursor, lifted_heading) in cases {
        for heading in headings {
            let want = if Some(heading) == lifted_heading {
                lifted
            } else {
                rest
            };
            assert_eq!(
                heading_cell(&mut app, cursor, heading),
                want,
                "heading {heading:?} with the cursor on flat row {cursor}"
            );
        }
    }
}

/// An unread pool's one heading has no row under it, so it stays at rest,
/// `TEXT_DIM + bold`, wherever the cursor is.
#[test]
fn an_unread_pool_heading_rests_dim_and_bold() {
    use crate::tui::theme;
    use ratatui::style::Modifier;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = crate::tui::app::ShuntPool::NotRead("the gateway did not answer".to_string());
    assert_eq!(
        heading_cell(&mut app, 0, "shunt — not read: the gateway did not answer"),
        (theme::text_dim_color(), Modifier::BOLD)
    );
}

/// At narrow widths, under the shunt filter, the pool band alone sizes the
/// usage columns: a `73.42%` reading still renders whole and its `%` lines up
/// with a `5%` one, where a column sized for `100%` would cut it.
#[test]
fn a_narrow_shunt_view_sizes_its_columns_for_the_pool_band() {
    use crate::gateway_admin::{PoolAccount, PoolAuth, PoolProvider};
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 12.0, 30.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.harness_filter = crate::tui::app::HarnessFilter::Shunt;
    let now = now_epoch();
    app.shunt_pool = crate::tui::app::ShuntPool::Read(vec![PoolProvider {
        name: "p".to_string(),
        auth: PoolAuth::Claude,
        accounts: vec![
            PoolAccount {
                utilization_5h: Some(0.05),
                reset_5h: Some(now + 3 * 3600),
                utilization_7d: Some(0.05),
                reset_7d: Some(now + 5 * 86_400),
                ..pool_account("al")
            },
            PoolAccount {
                utilization_5h: Some(0.7342),
                reset_5h: Some(now + 3 * 3600),
                utilization_7d: Some(0.7342),
                reset_7d: Some(now + 5 * 86_400),
                ..pool_account("be")
            },
        ],
    }]);
    for width in [34_u16, 45] {
        // Untrimmed rows: the caret gutter keeps both rows' columns in step.
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 10))
            .expect("terminal");
        term.draw(|f| {
            draw_overview_accounts(
                f,
                f.area(),
                &app,
                &app.readings_snapshot(),
                now_epoch_secs(),
            )
        })
        .expect("draw");
        let lines = crate::testutil::buffer_rows(term.backend().buffer());
        let row = |name: &str| {
            lines
                .iter()
                .find(|line| {
                    line.trim_start_matches('│')
                        .trim_start_matches([' ', '❯'])
                        .starts_with(&format!("{name} "))
                })
                .unwrap_or_else(|| panic!("{name} not drawn at {width}: {lines:?}"))
                .clone()
        };
        let first_percent = |line: &str| line.chars().position(|c| c == '%');
        let (al, be) = (row("al"), row("be"));
        assert!(
            be.contains("73.42%"),
            "the wide reading renders whole at {width}: {be:?}"
        );
        assert_eq!(
            first_percent(&al),
            first_percent(&be),
            "the band's `%` signs align at {width}:\n{al:?}\n{be:?}"
        );
    }
}

/// The pool rows are a band of their own in the usage columns, like the codex
/// rows: each reading is left-padded to the band's widest, so a `5%` and a
/// `73.42%` pool reading end their `%` in the same column, in the 5h and the 7d
/// column alike, beside a claude row whose own readings stay short.
#[test]
fn pool_readings_align_their_percent_signs_within_their_band() {
    use crate::gateway_admin::{PoolAccount, PoolAuth, PoolProvider};
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 12.0, 30.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    let now = now_epoch();
    app.shunt_pool = crate::tui::app::ShuntPool::Read(vec![PoolProvider {
        name: "claude-main".to_string(),
        auth: PoolAuth::Claude,
        accounts: vec![
            PoolAccount {
                utilization_5h: Some(0.05),
                reset_5h: Some(now + 3 * 3600),
                utilization_7d: Some(0.05),
                reset_7d: Some(now + 5 * 86_400),
                ..pool_account("alpha")
            },
            PoolAccount {
                utilization_5h: Some(0.7342),
                reset_5h: Some(now + 3 * 3600),
                utilization_7d: Some(0.7342),
                reset_7d: Some(now + 5 * 86_400),
                ..pool_account("beta")
            },
        ],
    }]);
    let lines = accounts_list_lines(&app, 140, 12);
    let row = |name: &str| {
        lines
            .iter()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("{name} not drawn: {lines:?}"))
            .clone()
    };
    let percents = |line: &str| -> Vec<usize> {
        line.chars()
            .enumerate()
            .filter(|(_, c)| *c == '%')
            .map(|(i, _)| i)
            .collect()
    };
    let (alpha, beta) = (row("alpha"), row("beta"));
    assert!(
        beta.contains("73.42%"),
        "the wide reading renders whole: {beta:?}"
    );
    assert_eq!(percents(&alpha).len(), 2, "two readings on {alpha:?}");
    assert_eq!(
        percents(&alpha),
        percents(&beta),
        "the band's `%` signs align:\n{alpha:?}\n{beta:?}"
    );
}

/// A pool row carries its state only through cues the claude and codex rows
/// already use: the broken-login glyph in DANGER before a name that needs a
/// re-login, a whole row dimmed while paused, a cooldown's remaining time in
/// the timer slot in WARNING; no status word anywhere, the bars for readings.
#[test]
fn pool_row_status_rides_the_existing_row_cues() {
    use crate::tui::theme;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let app = pool_app();
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(
            f,
            f.area(),
            &app,
            &app.readings_snapshot(),
            now_epoch_secs(),
        )
    })
    .expect("draw");
    let buf = term.backend().buffer();
    let rows = crate::testutil::buffer_rows(buf);

    let relogin =
        crate::testutil::needle_cells(buf, &format!("{} beta", theme::dead_credential_glyph()))
            .unwrap_or_else(|| panic!("beta carries the broken-login glyph: {rows:?}"));
    assert_eq!(
        relogin[0].fg,
        theme::danger().fg.expect("danger color"),
        "the glyph is DANGER"
    );

    let spare = crate::testutil::needle_cells(buf, "spare").expect("spare drawn");
    assert!(
        spare
            .iter()
            .all(|cell| cell.fg == theme::dim().fg.expect("dim color")),
        "a paused account's name dims like a non-serving row"
    );

    let cx_row = rows
        .iter()
        .find(|row| row.contains("cx-work"))
        .expect("cx-work drawn");
    assert!(
        cx_row.contains(" 4m "),
        "the cooldown's 240 s reads `4m` in the timer slot: {cx_row:?}"
    );
    let cooldown = crate::testutil::needle_cells(buf, "4m").expect("cooldown drawn");
    assert!(
        cooldown
            .iter()
            .all(|cell| cell.fg == theme::warning().fg.expect("warning color")),
        "the cooldown is WARNING"
    );

    let alpha_row = rows
        .iter()
        .find(|row| row.contains("alpha"))
        .expect("alpha drawn");
    assert!(
        alpha_row.contains("12%") && alpha_row.contains("40%") && alpha_row.contains("max"),
        "alpha shows its plan and both readings as percentages: {alpha_row:?}"
    );

    for word in [
        "relogin",
        "cooling",
        "paused",
        "disabled",
        "quota",
        "available",
    ] {
        assert!(
            !rows.iter().any(|row| row.contains(word)),
            "no status word `{word}` on any row: {rows:?}"
        );
    }
}

/// A listing that cannot be read names no provider: one resting heading
/// carries the reason, no pool rows, and the meta counts no shunt term.
#[test]
fn an_unread_pool_is_one_heading_with_its_reason() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = crate::tui::app::ShuntPool::NotRead("the gateway is not running".to_string());
    let lines = accounts_list_lines(&app, 100, 12);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("shunt"))
            .collect::<Vec<_>>(),
        vec!["shunt — not read: the gateway is not running"],
        "one heading with the reason, no provider headings: {lines:?}"
    );
    assert!(
        accounts_title_row(&app, 60).ends_with(" 1 claude ─╮"),
        "no shunt term while the pool is not read: {:?}",
        accounts_title_row(&app, 60)
    );
}

/// Wire strings on a pool row (account name, plan, provider) reach the screen
/// escaped, as the heading, menu, confirm and toasts already escape them: no
/// bidi or control symbol lands in a cell.
#[test]
fn pool_names_off_the_wire_render_escaped() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = pool_app();
    if let crate::tui::app::ShuntPool::Read(providers) = &mut app.shunt_pool {
        providers[0].name = "pro\u{202e}vider".to_string();
        providers[0].accounts[0].name = "al\u{202e}pha".to_string();
        providers[0].accounts[0].plan = Some("m\u{202e}x".to_string());
    }
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(
            f,
            f.area(),
            &app,
            &app.readings_snapshot(),
            now_epoch_secs(),
        )
    })
    .expect("draw");
    let raw: Vec<String> = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol().to_string())
        .filter(|s| s.contains('\u{202e}'))
        .collect();
    assert!(
        raw.is_empty(),
        "a raw bidi symbol reached the buffer: {raw:?}"
    );
}

/// The running pool row shows the braille spinner in its marker slot.
#[test]
fn a_running_pool_row_shows_the_spinner() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = pool_app();
    app.pool_mutation_row = Some((
        crate::gateway_admin::PoolFamily::Claude,
        crate::gateway_admin::ShuntAccountName::new("alpha").expect("valid"),
    ));
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(
            f,
            f.area(),
            &app,
            &app.readings_snapshot(),
            now_epoch_secs(),
        )
    })
    .expect("draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let alpha_row = rows
        .iter()
        .find(|row| row.contains("alpha"))
        .expect("alpha drawn");
    assert!(
        alpha_row.contains("⠋"),
        "the running row shows the braille spinner: {alpha_row:?}"
    );
}

/// The spinner keys on the account's `(family, name)`, never the row index, so
/// a reorder under a running mutation cannot move it onto another account.
#[test]
fn the_spinner_follows_the_account_when_the_listing_reorders() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = pool_app();
    app.pool_mutation_row = Some((
        crate::gateway_admin::PoolFamily::Claude,
        crate::gateway_admin::ShuntAccountName::new("alpha").expect("valid"),
    ));
    if let crate::tui::app::ShuntPool::Read(providers) = &mut app.shunt_pool {
        providers[0].accounts.swap(0, 1);
    }
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(
            f,
            f.area(),
            &app,
            &app.readings_snapshot(),
            now_epoch_secs(),
        )
    })
    .expect("draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let alpha_row = rows
        .iter()
        .find(|row| row.contains("alpha"))
        .expect("alpha drawn");
    let beta_row = rows
        .iter()
        .find(|row| row.contains("beta"))
        .expect("beta drawn");
    assert!(
        alpha_row.contains("⠋"),
        "the spinner follows alpha across the reorder: {alpha_row:?}"
    );
    assert!(
        !beta_row.contains("⠋"),
        "the spinner does not land on beta (the old index): {beta_row:?}"
    );
}

/// A selected paused pool row keeps the current-row bold over its dim color,
/// the claude row's `bold_when` promotion.
#[test]
fn a_selected_paused_pool_row_keeps_the_current_row_bold() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = pool_app();
    app.overview_cursor = 4;
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
    term.draw(|f| {
        draw_overview_accounts(
            f,
            f.area(),
            &app,
            &app.readings_snapshot(),
            now_epoch_secs(),
        )
    })
    .expect("draw");
    let spare =
        crate::testutil::needle_cells(term.backend().buffer(), "spare").expect("spare drawn");
    assert!(
        spare
            .iter()
            .any(|cell| cell.modifier.contains(Modifier::BOLD)),
        "a selected paused row's label takes the current-row bold: {:?}",
        spare.iter().map(|cell| cell.modifier).collect::<Vec<_>>()
    );
}

/// A sub-minute cooldown reads its seconds, the arm the shared
/// `duration_label` gained when the pool's formatter and the status feed's
/// merged.
#[test]
fn a_sub_minute_cooldown_reads_seconds() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = pool_app();
    if let crate::tui::app::ShuntPool::Read(providers) = &mut app.shunt_pool {
        providers[0].accounts[0].cooldown_secs_remaining = Some(45);
    }
    let lines = accounts_list_lines(&app, 100, 20);
    assert!(
        lines.iter().any(|line| line.contains("45s")),
        "a 45 s cooldown reads `45s` in the timer slot: {lines:?}"
    );
}

/// No adopted gateway: no shunt section at all.
#[test]
fn no_adopted_gateway_draws_no_shunt_section() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, _readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = crate::tui::app::ShuntPool::Absent;
    let lines = accounts_list_lines(&app, 100, 12);
    assert!(
        !lines.iter().any(|line| line.contains("shunt")),
        "nothing names shunt: {lines:?}"
    );
}

/// The shunt filter shows the pool rows alone; the meta still counts every
/// section, as it does under the claude and codex filters.
#[test]
fn the_shunt_filter_shows_the_pool_rows_alone() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = pool_app();
    app.harness_filter = crate::tui::app::HarnessFilter::Codex.next();
    let lines = accounts_list_lines(&app, 100, 20);
    assert!(
        !lines.iter().any(|line| line.contains("cl1")),
        "no claude row under the shunt filter: {lines:?}"
    );
    for name in ["alpha", "beta", "cx-work", "spare", "k1"] {
        assert!(
            lines.iter().any(|line| line.contains(name)),
            "{name} drawn under the shunt filter: {lines:?}"
        );
    }
    assert!(
        accounts_title_row(&app, 60).ends_with(" 1 claude · 5 shunt ─╮"),
        "the meta counts every section: {:?}",
        accounts_title_row(&app, 60)
    );
}

/// The published cursor starts walk both bands: each pool row's rendered line
/// accounts for the codex spacer + heading AND the per-provider shunt headings,
/// so the page step (which reads these starts) can never land a selection off
/// its row, and the scrollbar's total counts every rendered line.
#[test]
fn the_page_step_and_scrollbar_walk_a_list_with_all_three_sections() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1"]);
    let (config, readings) = config_with(vec![profile("cl1", 80.0, 10.0, 3_600)], None, vec![]);
    let mut app = App::new(config);
    app.shunt_pool = sample_pool();

    // Full-height draw publishes the geometry the page step and scrollbar read.
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("draw");
    // items: cl1, cx1, alpha, beta, cx-work, spare, k1.
    assert_eq!(
        *app.overview_selector.starts.borrow(),
        vec![0, 3, 6, 7, 9, 10, 12],
        "each pool row's rendered line crosses both bands"
    );
    assert_eq!(
        app.overview_selector.total.get(),
        13,
        "the scrollbar counts every rendered line, headings included"
    );

    // A short viewport with the cursor on the last pool row keeps the caret on
    // that row.
    app.overview_cursor = 6;
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 8)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), &app, &readings, now_epoch_secs()))
        .expect("draw");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        rows[6].contains("❯") && rows[6].contains("k1"),
        "the last pool row follows: {rows:?}"
    );
    assert!(
        accounts_scrollbar_column(&app, 80, 8).contains('┃'),
        "the scrollbar thumb shows the overflow"
    );
}

// ── bounded Overview chain summary (tui-fix S3) ─────────────────────────────

/// A chain of live, unexhausted members — the only caption is the always-on
/// all-spent line, so the truncation arithmetic is pinned exactly.
fn chain_app(names: &[String]) -> App {
    let profiles: Vec<(Profile, ReadingsSnapshot)> =
        names.iter().map(|n| profile(n, 95.0, 20.0, 3600)).collect();
    let chain: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    App::new(config_with(profiles, None, chain).0)
}

#[test]
fn truncate_chain_keeps_captions_and_names_hidden_members() {
    let _home = crate::testutil::HomeSandbox::new();
    let names: Vec<String> = (0..28).map(|i| format!("a{i}")).collect();
    let app = chain_app(&names);
    let (full, member_count) = fallback_flow_lines(&app, 76, &app.readings_snapshot());
    assert_eq!(member_count, 28, "the builder returns its member count");
    assert_eq!(full.len(), 29, "28 members + the all-spent caption");
    // 11 inner rows: 9 members + the caption + the more-line.
    let cut = truncate_chain(full, member_count, 11);
    assert_eq!(cut.len(), 11);
    assert_eq!(
        line_text(cut.last().unwrap()),
        "  +19 more · → fallback tab",
        "the last row names the 19 hidden members"
    );
    assert!(
        line_text(&cut[8]).contains("a8"),
        "the ninth member still draws"
    );
    assert!(
        line_text(&cut[9]).contains("when all spent"),
        "the all-spent caption survives the cut"
    );
}

#[test]
fn truncate_chain_draws_every_member_that_fits_without_the_more_line() {
    let _home = crate::testutil::HomeSandbox::new();
    // 11 members = the panel's inner height at 80×24; the base drew all 11 and
    // the round-1 code hid two behind a `+2 more` line.
    let names: Vec<String> = (0..11).map(|i| format!("a{i}")).collect();
    let app = chain_app(&names);
    let (full, member_count) = fallback_flow_lines(&app, 76, &app.readings_snapshot());
    assert_eq!(full.len(), 12, "11 members + the all-spent caption");
    let cut = truncate_chain(full, member_count, 11);
    assert_eq!(cut.len(), 11, "every member fits, the caption drops");
    assert!(
        cut.iter().all(|l| !line_text(l).contains("more · ")),
        "no hidden-members line when every member fits"
    );
    assert!(
        line_text(&cut[10]).contains("a10"),
        "the eleventh member draws"
    );
}

#[test]
fn overview_chain_panel_names_hidden_members_on_a_short_terminal() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let _home = crate::testutil::HomeSandbox::new();
    let names: Vec<String> = (0..28).map(|i| format!("a{i}")).collect();
    let app = chain_app(&names);
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let more = rows
        .iter()
        .find(|r| r.contains("more · "))
        .unwrap_or_else(|| panic!("the hidden-members line renders: {rows:#?}"));
    let content = more
        .strip_prefix("│ ")
        .unwrap_or(more)
        .trim_end_matches([' ', '│']);
    assert_eq!(
        content, "  +19 more · → fallback tab",
        "the whole last content row names the hidden members, got {content:?}"
    );
}

#[test]
fn overview_chain_panel_omits_the_more_line_when_everyone_fits() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let _home = crate::testutil::HomeSandbox::new();
    let names: Vec<String> = (0..3).map(|i| format!("a{i}")).collect();
    let app = chain_app(&names);
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    let out = crate::testutil::buffer_rows(term.backend().buffer()).concat();
    assert!(
        !out.contains("more · "),
        "no hidden-members line when the chain fits"
    );
}

#[test]
fn overview_more_line_styles_the_arrow_as_a_key() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let names: Vec<String> = (0..28).map(|i| format!("a{i}")).collect();
    let app = chain_app(&names);
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    let buf = term.backend().buffer();
    crate::testutil::assert_prose_part(
        buf,
        "+19 more · → fallback tab",
        "→",
        true,
        crate::tui::theme::faint(),
    );
    // The words beside the arrow are the caption style, faint — pinned by
    // equality, not just "not accent".
    let faint = crate::tui::theme::text_faint_color();
    for word in ["+19 more", "fallback tab"] {
        let cells =
            crate::testutil::needle_cells(buf, word).unwrap_or_else(|| panic!("`{word}` missing"));
        for cell in cells {
            if cell.symbol() == " " {
                continue;
            }
            assert_eq!(cell.fg, faint, "`{word}` renders faint");
            assert!(
                !cell.modifier.contains(ratatui::style::Modifier::BOLD),
                "`{word}` is not bold"
            );
        }
    }
}

/// A hybrid's Overview bar text equals the
/// provider-derived percentage — `apply_usage` fills the snapshot from the
/// picker, so the Overview shows 10% (the provider bar), never the OAuth 100%.
#[test]
fn a_hybrids_overview_bar_shows_the_provider_percentage() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let name = ProfileName::from("h");
    let mut hybrid = crate::testutil::blank_profile(&name);
    hybrid.base_url = Some("https://example.com".to_string());
    hybrid.api_key = Some("key".to_string());
    hybrid.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    assert!(
        hybrid.usage_cache_is_third_party(),
        "fixture classifies third-party"
    );
    let (config, _readings) = config_with(
        vec![(hybrid, ReadingsSnapshot::default())],
        Some("h"),
        vec!["h"],
    );
    let mut app = App::new(config);
    app.usage_store
        .lock()
        .unwrap()
        .insert("h".into(), oauth_usage(100.0));
    app.third_party_usage_store
        .lock()
        .unwrap()
        .insert("h".into(), tp_bar(10.0));
    app.apply_usage();
    let readings = app.readings_snapshot();
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert_eq!(
        text, "  ✻ h             API                [█░░░░░░░░░] 10%       —              ",
        "the hybrid's Overview row renders the provider percentage"
    );
}

fn oauth_usage(pct: f64) -> crate::usage::UsageInfo {
    crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: pct,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        ..crate::usage::UsageInfo::default()
    }
}

fn tp_bar(pct: f64) -> crate::providers::ThirdPartyStats {
    crate::providers::ThirdPartyStats {
        is_available: true,
        rows: Vec::new(),
        bars: vec![crate::providers::UsageBar {
            label: "5h".to_string(),
            pct,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
            used: None,
            total: None,
            inference_quota: false,
        }],
        plan: None,
        endpoint: None,
        best_effort: false,
    }
}

/// A hybrid active has no projected-switch ETA: its provider window has no OAuth
/// burn history to pair with, so `projected_switch` renders nothing even when a
/// burn series exists under the name.
#[test]
fn a_hybrid_has_no_projected_switch_eta() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let name = ProfileName::from("h");
    let mut hybrid = crate::testutil::blank_profile(&name);
    hybrid.base_url = Some("https://example.com".to_string());
    hybrid.api_key = Some("key".to_string());
    hybrid.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    assert!(
        hybrid.usage_cache_is_third_party(),
        "fixture classifies third-party"
    );
    let (spare, spare_readings) = profile("spare", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(
        vec![
            (hybrid, ReadingsSnapshot::default()),
            (spare, spare_readings),
        ],
        Some("h"),
        vec!["h", "spare"],
    );
    let mut app = App::new(config);
    // The provider's live 5h bar at 92% — below the static threshold, but a
    // burn series would project it past.
    app.third_party_usage_store
        .lock()
        .unwrap()
        .insert("h".into(), tp_bar(92.0));
    app.apply_usage();
    let now = crate::usage::now_ms();
    app.history_cache.insert(
        "h".into(),
        vec![
            (now - 360_000, oauth_usage(32.0)),
            (now - 240_000, oauth_usage(52.0)),
            (now - 120_000, oauth_usage(72.0)),
        ],
    );
    assert_eq!(
        projected_switch(&app, &std::collections::HashSet::new()),
        None,
        "a hybrid active has no projected-switch ETA"
    );
}

/// Seed a live 5h window at `pct` into the OAuth usage store for `name`.
fn seed_5h(app: &mut App, name: &str, pct: f64) {
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    app.usage_store
        .lock()
        .unwrap()
        .insert(name.to_string(), oauth_usage(pct));
}

/// A switch-grade kick block lifted an hour out — the shape
/// `kick_rejected_names` counts as a rejected member.
fn kick_block(now: i64) -> crate::usage::KickBlock {
    crate::usage::KickBlock {
        streak: 2,
        rejected: true,
        until: Some(now + 3600),
        next_retry: now + 3600,
    }
}

/// Seed `name`'s in-memory burn history with a heavy climb so its rate projects
/// the active past the static threshold — the burn-aware projection the caption
/// reads its in-memory rate from.
fn seed_heavy_burn(app: &mut App, name: &str) {
    let now = crate::usage::now_ms();
    app.history_cache.insert(
        name.to_string(),
        vec![
            (now - 360_000, oauth_usage(36.0)),
            (now - 240_000, oauth_usage(56.0)),
            (now - 120_000, oauth_usage(76.0)),
        ],
    );
}

/// Seed a healthy two-member chain whose active `alpha` climbs 10 points every
/// 2 minutes (300 %/h) to 52.5% against a 95% threshold: 42.5 points at
/// 300 %/h is 510 s, so the hint reads `~8m`. The clock moving between the
/// fixture's stamps and the rate read only lowers the rate and raises the eta,
/// so the margin that matters is the 30 s up to 540 s (a fixture landing on
/// exactly 540 s rendered `8m` or `9m` by whether the clock moved a millisecond).
fn healthy_burning_alpha(bravo_pct: f64, switch_off_when_spent: bool) -> App {
    let (a, a_readings) = polled("alpha", 95.0, 52.5, 3600);
    let (b, b_readings) = polled("bravo", 95.0, bravo_pct, 3600);
    let (mut config, _readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("alpha"),
        vec!["alpha", "bravo"],
    );
    config.state.switch_off_when_spent = switch_off_when_spent;
    let mut app = App::new(config);
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    {
        let mut store = app.usage_store.lock().unwrap();
        store.insert("alpha".to_string(), oauth_usage(52.5));
        store.insert("bravo".to_string(), oauth_usage(bravo_pct));
        drop(store);
        let mut status = app.usage_status.lock().unwrap();
        status.insert("alpha".to_string(), crate::usage::FetchStatus::Fresh);
        status.insert("bravo".to_string(), crate::usage::FetchStatus::Fresh);
    }
    let now = crate::usage::now_ms();
    app.history_cache.insert(
        "alpha".to_string(),
        vec![
            (now - 360_000, oauth_usage(22.5)),
            (now - 240_000, oauth_usage(32.5)),
            (now - 120_000, oauth_usage(42.5)),
        ],
    );
    app
}

/// The DEFAULT config (burn-aware off) caption names the member the walk lands
/// on when a healthy active crosses its threshold. The whole target row is
/// pinned by equality.
#[test]
fn default_caption_names_the_next_member_for_a_healthy_burning_active() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = healthy_burning_alpha(10.0, false);
    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    assert_eq!(
        hinted_row_text(&lines),
        " ╰ 2 bravo   ▰▱▱▱▱▱▱▱▱▱▱▱    10% / 95%   ↲ ~8m",
        "the default-config caption names the member the walk lands on at the crossing"
    );
}

/// Wrap-off on and the only sibling spent: the walk signs everything out when
/// the healthy active crosses its threshold, so the DEFAULT config (burn-aware
/// off) warns with the `Off` caption ahead of it (cloudy, 2026-10-13: keep it).
#[test]
fn the_off_caption_warns_a_healthy_active_in_the_default_config() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = healthy_burning_alpha(100.0, true);
    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    let off: Vec<String> = lines
        .iter()
        .map(line_text)
        .filter(|t| t.contains("signs everything out"))
        .collect();
    assert_eq!(off, vec!["  signs everything out in ~8m".to_string()]);
}

/// K1: the projected-switch caption skips a switch-grade kick-rejected member
/// and names the clear one — the scheduler walk's `skip`, not the deleted UI
/// walk (which never skipped kick-rejected members). Default config; whole row
/// by equality.
#[test]
fn the_projected_switch_skips_a_kick_rejected_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("alpha", 95.0, 94.0, 3600);
    let (b, b_readings) = polled("bravo", 95.0, 10.0, 3600);
    let (c, c_readings) = polled("charlie", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(
        vec![(a, a_readings), (b, b_readings), (c, c_readings)],
        Some("alpha"),
        vec!["alpha", "bravo", "charlie"],
    );
    let mut app = App::new(config);
    seed_5h(&mut app, "alpha", 94.0);
    seed_5h(&mut app, "bravo", 10.0);
    seed_5h(&mut app, "charlie", 10.0);
    seed_heavy_burn(&mut app, "alpha");
    let now = crate::usage::now_epoch_secs();
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    {
        app.kick_blocks
            .lock()
            .unwrap()
            .insert("bravo".to_string(), kick_block(now));
        // Every member reads Fresh, so the fresh preference cannot discriminate:
        // only the walk's kick-rejected skip keeps bravo off the caption.
        app.usage_status
            .lock()
            .unwrap()
            .insert("alpha".to_string(), crate::usage::FetchStatus::Fresh);
        app.usage_status
            .lock()
            .unwrap()
            .insert("bravo".to_string(), crate::usage::FetchStatus::Fresh);
        app.usage_status
            .lock()
            .unwrap()
            .insert("charlie".to_string(), crate::usage::FetchStatus::Fresh);
    }

    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    assert_eq!(
        hinted_row_text(&lines),
        " ╰ 3 charlie  ▰▱▱▱▱▱▱▱▱▱▱▱  10% / 95%   ↲ ~6s",
        "the caption must name the clear member, not the kick-rejected one"
    );
}

/// K2: the projected-switch caption prefers a FRESH reading over a dead-reading
/// member (deep `RateLimited` streak, no window). A dead-reading CANDIDATE is
/// never skipped — it only loses the freshness preference (`snapshot.fresh`) —
/// exactly as the deleted UI walk treated a non-Fresh member. Default config;
/// whole row by equality.
#[test]
fn the_projected_switch_prefers_a_fresh_reading_over_a_dead_reading_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("alpha", 95.0, 94.0, 3600);
    let (b, b_readings) = polled("bravo", 95.0, 10.0, 3600);
    let (c, c_readings) = polled("charlie", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(
        vec![(a, a_readings), (b, b_readings), (c, c_readings)],
        Some("alpha"),
        vec!["alpha", "bravo", "charlie"],
    );
    let mut app = App::new(config);
    seed_5h(&mut app, "alpha", 94.0);
    // bravo: windowless + deep RateLimited streak — its reading channel is dead.
    seed_5h(&mut app, "charlie", 10.0);
    seed_heavy_burn(&mut app, "alpha");
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    {
        app.usage_status
            .lock()
            .unwrap()
            .insert("bravo".to_string(), crate::usage::FetchStatus::RateLimited);
        app.poll_streaks.lock().unwrap().insert(
            "bravo".to_string(),
            crate::usage::StreakCounts {
                rate_limit: crate::usage::ACTIVE_CAP_MAX_STREAK + 1,
                refresh_fail: 0,
                last_fetch_failed: false,
            },
        );
        app.usage_status
            .lock()
            .unwrap()
            .insert("alpha".to_string(), crate::usage::FetchStatus::Fresh);
        app.usage_status
            .lock()
            .unwrap()
            .insert("charlie".to_string(), crate::usage::FetchStatus::Fresh);
    }

    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    assert_eq!(
        hinted_row_text(&lines),
        " ╰ 3 charlie  ▰▱▱▱▱▱▱▱▱▱▱▱  10% / 95%   ↲ ~6s",
        "the caption must prefer the fresh member over the dead-reading one"
    );
}

/// The simulated crossing reading (the active's utilization set to its
/// threshold) reads exhausted under burn-aware ON with the DEFAULT floor (98,
/// above the threshold 95): `util >= threshold` is the static disjunct of
/// `is_exhausted_projected`, so the floor never blocks the crossing projection.
#[test]
fn the_projected_switch_names_the_next_member_under_burn_aware_default_floor() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("alpha", 95.0, 94.0, 3600);
    let (b, b_readings) = polled("bravo", 95.0, 10.0, 3600);
    let (mut config, _readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("alpha"),
        vec!["alpha", "bravo"],
    );
    config.state.burn_aware_switching = true;
    let mut app = App::new(config);
    seed_5h(&mut app, "alpha", 94.0);
    seed_5h(&mut app, "bravo", 10.0);
    seed_heavy_burn(&mut app, "alpha");
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    {
        app.usage_status
            .lock()
            .unwrap()
            .insert("alpha".to_string(), crate::usage::FetchStatus::Fresh);
        app.usage_status
            .lock()
            .unwrap()
            .insert("bravo".to_string(), crate::usage::FetchStatus::Fresh);
    }
    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    assert_eq!(
        hinted_row_text(&lines),
        " ╰ 2 bravo   ▰▱▱▱▱▱▱▱▱▱▱▱  10% / 95%   ↲ ~6s",
        "burn-aware with the default floor still projects the crossing"
    );
}

/// m1: the caption's live key-rejected fold — a live `third_party_broken`
/// (key-rejected) sibling is broken, so the walk skips it and the hint rides
/// the next clear member. Removing the fold lets the walk name the rejected
/// member. Whole row by equality.
#[test]
fn the_projected_switch_skips_a_live_key_rejected_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = polled("alpha", 95.0, 94.0, 3600);
    let (mut bravo, bravo_readings) = third_party_profile(10.0, 10.0);
    bravo.name = "bravo".into();
    let fp = crate::usage::profile_credential_fingerprint(&bravo).expect("fingerprint");
    let (c, c_readings) = polled("charlie", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(
        vec![(a, a_readings), (bravo, bravo_readings), (c, c_readings)],
        Some("alpha"),
        vec!["alpha", "bravo", "charlie"],
    );
    let mut app = App::new(config);
    seed_5h(&mut app, "alpha", 94.0);
    seed_5h(&mut app, "charlie", 10.0);
    seed_heavy_burn(&mut app, "alpha");
    #[allow(clippy::unwrap_used, reason = "test mutex poisoning is unrecoverable")]
    {
        // bravo's provider leg: a clear 5h bar + Fresh status, so removing the
        // key-rejected fold would make the walk pick it.
        app.third_party_usage_store
            .lock()
            .unwrap()
            .insert("bravo".to_string(), tp_bar(10.0));
        app.third_party_status
            .lock()
            .unwrap()
            .insert("bravo".to_string(), crate::usage::FetchStatus::Fresh);
        app.third_party_broken
            .lock()
            .unwrap()
            .insert("bravo".to_string(), fp);
        app.usage_status
            .lock()
            .unwrap()
            .insert("alpha".to_string(), crate::usage::FetchStatus::Fresh);
        app.usage_status
            .lock()
            .unwrap()
            .insert("charlie".to_string(), crate::usage::FetchStatus::Fresh);
    }
    let lines = fallback_flow_lines(&app, 120, &app.readings_snapshot()).0;
    assert_eq!(
        hinted_row_text(&lines),
        " ╰ 3 charlie  ▰▱▱▱▱▱▱▱▱▱▱▱  10% / 95%   ↲ ~6s",
        "the caption skips the live key-rejected sibling and names the clear one"
    );
}

/// Desktop pin: the DeepSeek balance cell renders byte-identical to the pre-S9
/// render at 80/160 (the balance fits whole with brackets, padded to the 5h
/// column).
#[test]
fn the_deepseek_balance_cell_desktop_matches_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let (config, readings) =
        config_with(vec![deepseek_profile("ds", &["1132.60 CNY"])], None, vec![]);
    let app = App::new(config);
    for (terminal, expected) in [
        (80u16, "[1132.60 CNY]    "),
        (160u16, "[1132.60 CNY]             "),
    ] {
        let widths = clock_widths(terminal.saturating_sub(4), &app, &readings);
        let row = render_overview_row(&app, 0, &widths, false, false, &readings);
        let cell = five_hour_cell_text(&widths, true, &row);
        assert_eq!(cell, expected, "balance cell at {terminal} cols");
    }
}

/// Desktop pin: the all-spent caption renders byte-identical to the pre-S9
/// render at the desktop inner widths (76/156).
#[test]
fn the_stay_caption_desktop_rows_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let a = polled("a", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![a], Some("a"), vec!["a"]);
    let app = App::new(config);
    for w in [76usize, 156] {
        let lines = fallback_flow_lines(&app, w, &readings).0;
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        let start = texts
            .iter()
            .position(|t| t.contains("[ stay ]"))
            .unwrap_or_else(|| panic!("stay caption missing at inner {w}: {texts:?}"));
        let got: Vec<String> = texts[start..].to_vec();
        assert_eq!(
            got,
            vec!["  [ stay ] on the active account when all spent"],
            "stay caption at inner {w} cells"
        );
    }
}

// ── tps: the overview `t/s` column ───────────────────────────────────────

/// A fresh snapshot giving `a` a live speed of 92.4 and `b` none.
fn tps_overview_snapshot(age_ms: u64) -> crate::tps::Snapshot {
    let stamp = chrono::DateTime::from_timestamp_millis(
        i64::try_from(crate::usage::now_ms() - age_ms).unwrap(),
    )
    .unwrap()
    .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
    .to_string();
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: stamp,
        ..crate::tps::Snapshot::default()
    };
    snap.accounts.insert(
        "a".into(),
        crate::tps::Figures {
            live: crate::tps::Figure {
                rate: 67.2,
                speed: Some(92.4),
            },
            ..Default::default()
        },
    );
    snap
}

/// The `t/s` column sits after `live`: a cell carries the account's live speed,
/// right-aligned, blank where absent, and the whole column drops before the
/// 7d reset stamp (and before the live column).
#[test]
fn the_overview_tps_column_renders_blank_when_absent_and_drops_first() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("a", 80.0, 42.0, 3600);
    let (b, b_readings) = profile("b", 80.0, 10.0, 3600);
    let (config, readings) = config_with(
        vec![(a, a_readings), (b, b_readings)],
        Some("a"),
        vec!["a", "b"],
    );
    let mut app = App::new(config);
    app.set_tps(Some(tps_overview_snapshot(1_000)));

    // Both columns fit at a wide width, with the full 7d stamp present; the
    // header closes with the speed column.
    let wide = clock_widths(200, &app, &readings);
    assert_eq!((wide.live, wide.tps), (LIVE_W, TPS_W));
    assert!(
        wide.seven_day >= 26,
        "the full 7d stamp holds: {}",
        wide.seven_day
    );
    assert!(
        line_text(&overview_header(&wide, false)).ends_with("t/s "),
        "the header closes with the speed column"
    );

    // `a` carries its speed right-aligned, `b` a blank cell — never a dash for
    // a figure the producer did not read.
    assert_eq!(
        line_text(&Line::from(super::tps_cell(&app, "a", TPS_W))),
        "  92"
    );
    assert_eq!(
        line_text(&Line::from(super::tps_cell(&app, "b", TPS_W))),
        "    "
    );

    // The column drops whole with the 7d stamp: at 103 the stamp and the
    // column hold; two columns narrower the stamp has shed and so has the t/s
    // column (the live column still fits).
    let stamped = clock_widths(103, &app, &readings);
    assert!(stamped.seven_day >= 26, "{}", stamped.seven_day);
    assert_eq!(stamped.tps, TPS_W);
    let shed = clock_widths(101, &app, &readings);
    assert!(shed.seven_day < 26, "{}", shed.seven_day);
    assert_eq!(shed.tps, 0, "the t/s column drops with the 7d stamp");
    assert_eq!(shed.live, LIVE_W, "the live column still holds");

    // The row renders the right-aligned speed under the t/s header, and a
    // blank cell for the account without one.
    let row_a = line_text(&render_overview_row(
        &app, 0, &wide, false, false, &readings,
    ));
    assert!(row_a.contains("  92"), "{row_a:?}");
}

/// The cell's figure abbreviates to a whole `k` once the formatted text would
/// exceed the 4-cell column, capped at `999k`, never truncated into `…`.
#[test]
fn the_tps_cell_abbreviates_with_k_and_never_truncates() {
    assert_eq!(crate::tps::format_figure_capped(9_999.4, TPS_W), "9999");
    assert_eq!(crate::tps::format_figure_capped(9_999.6, TPS_W), "10k");
    assert_eq!(crate::tps::format_figure_capped(12_800.0, TPS_W), "13k");
    assert_eq!(crate::tps::format_figure_capped(1_200_000.0, TPS_W), "999k");
}

/// The row never exceeds the pane in any reset mode: the wall-clock bonus
/// yields to the t/s column only when the post-bonus row still fits. Swept at
/// a whole reading and at a two-decimal one (which widens the 5h tier's
/// excess), so the saturation path above excess 0 is charged too. Past the
/// layout width the renderer lays out at `OVERVIEW_MAX_W` and fills the
/// list's slack, so the filled row is checked against the list there.
#[test]
fn the_overview_row_never_exceeds_the_pane_in_any_reset_mode() {
    let _home = crate::testutil::HomeSandbox::new();
    for mode in [
        ResetDisplay::Relative,
        ResetDisplay::Clock,
        ResetDisplay::Both,
    ] {
        for util in [42.0, 73.42] {
            let (a, a_readings) = profile("a", 80.0, util, 3600);
            let (mut config, readings) = config_with(vec![(a, a_readings)], Some("a"), vec![]);
            config.state.reset_display = Some(mode);
            let mut app = App::new(config);
            app.set_tps(Some(tps_overview_snapshot(1_000)));
            for w in 95..=140u16 {
                // Past the layout width the renderer lays out at
                // `OVERVIEW_MAX_W` and fills the list (`w - 4`); the model
                // follows it.
                let widths = if w > 126 {
                    clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(usize::from(w) - 4)
                } else {
                    clock_widths(w, &app, &readings)
                };
                let row_w = widths.row_width();
                // Below the layout width the row may fill the pane; past it,
                // the filled row may fill the list.
                let bound = if w > 126 {
                    usize::from(w) - 4
                } else {
                    w as usize
                };
                assert!(
                    row_w <= bound,
                    "{mode:?} at {w} (util {util}): {row_w} > {bound}"
                );
            }
        }
    }
}

// ── active-account marks ─────────────────────────────────────────────────────

/// A tps snapshot stamped now whose only account `name` consumes `rate`.
fn burning_snapshot(name: &str, rate: f64) -> crate::tps::Snapshot {
    let stamp =
        chrono::DateTime::from_timestamp_millis(i64::try_from(crate::usage::now_ms()).unwrap())
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string();
    let figures = crate::tps::Figures {
        live: crate::tps::Figure {
            rate,
            speed: Some(40.0),
        },
        ..crate::tps::Figures::default()
    };
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: stamp,
        total: figures,
        ..crate::tps::Snapshot::default()
    };
    snap.accounts.insert(name.into(), figures);
    snap
}

const CLAUDE_WORKING_FRAMES: [&str; 6] = ["·", "✢", "*", "✶", "✻", "✽"];

#[test]
fn the_active_claude_row_rests_on_the_claude_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(!text.contains('●'), "the active dot is gone: {text}");
    let mark = line
        .spans
        .iter()
        .find(|s| s.content == "✻")
        .unwrap_or_else(|| panic!("an idle active claude row carries `✻`: {text}"));
    assert_eq!(mark.style.fg, Some(theme::accent_2_color()));

    // Only a FRESH snapshot with a positive rate moves the mark. `0` at T=0
    // would draw the cycle's first frame, so a mutant keyed on the snapshot's
    // presence or on `speed` reds here instead of resting on `✻`.
    app.tps = Some(snapshot_stamped_at(0, "a", 0.0));
    app.tps_now_override = Some(0);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    assert!(
        line.spans.iter().any(|s| s.content == "✻"),
        "a fresh rate of 0 spends nothing: {}",
        line_text(&line)
    );

    // A stale snapshot cannot claim spending either; its T=30 s frame is `·`.
    app.tps = Some(snapshot_stamped_at(0, "a", 120.0));
    app.tps_now_override = Some(crate::tps::STALE_AFTER_MS + 1);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    assert!(
        line.spans.iter().any(|s| s.content == "✻"),
        "a stale snapshot rests on `✻`: {}",
        line_text(&line)
    );
}

#[test]
fn the_active_claude_row_animates_while_its_account_burns_tokens() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    app.tps = Some(snapshot_stamped_at(0, "a", 120.0));
    // 448 ms snaps to itself and lands on index 2 (`*`), two frames from the
    // rest glyph at index 4, so a mark that never moves reds here.
    app.tps_now_override = Some(448);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(!text.contains('●'), "the active dot is gone: {text}");
    let mark = line
        .spans
        .iter()
        .find(|s| CLAUDE_WORKING_FRAMES.contains(&s.content.as_ref()))
        .unwrap_or_else(|| panic!("a burning active claude row draws a working frame: {text}"));
    assert_ne!(
        mark.content.as_ref(),
        "✻",
        "a burning account's mark moves off the rest glyph: {text}"
    );
    assert_eq!(
        mark.content.as_ref(),
        "*",
        "448 ms into the cycle is its third frame: {text}"
    );
    assert_eq!(mark.style.fg, Some(theme::accent_2_color()));
}

#[test]
fn an_inactive_claude_row_draws_no_active_mark_while_its_account_burns() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(
        vec![
            profile("a", 80.0, 10.0, 3600),
            profile("b", 80.0, 10.0, 3600),
        ],
        Some("a"),
        vec![],
    );
    let mut app = App::new(config);
    app.tps = Some(burning_snapshot("b", 120.0));
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 1, &widths, false, true, &readings);
    let text = line_text(&line);
    assert!(
        !line
            .spans
            .iter()
            .any(|s| CLAUDE_WORKING_FRAMES.contains(&s.content.as_ref()) || s.content == "●"),
        "only the active account carries the mark: {text}"
    );
}

#[test]
fn the_active_codex_row_carries_the_codex_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let row = CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: true,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: None,
        fetched_at: None,
    };
    let (config, readings) = config_with(vec![], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(80, &app, &readings);
    let line = render_codex_row(&row, 0, &widths, false, 0);
    let text = line_text(&line);
    let mark = line
        .spans
        .iter()
        .find(|s| s.content == "⏣")
        .unwrap_or_else(|| panic!("the active codex row carries `⏣`: {text}"));
    assert_eq!(mark.style.fg, Some(theme::accent_2_color()));
    let inactive = render_codex_row(
        &CodexRow {
            active: false,
            ..row
        },
        0,
        &widths,
        false,
        0,
    );
    assert!(
        !line_text(&inactive).contains('⏣'),
        "an inactive codex row carries no mark: {}",
        line_text(&inactive)
    );
}

#[test]
fn a_switching_rows_spinner_turns_orange() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![polled("a", 80.0, 10.0, 3600)], None, vec![]);
    let app = App::new(config);
    crate::usage::mark_activity(
        &app.activity,
        &ProfileName::from("a"),
        crate::usage::ProfileActivity::Switching,
    );
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let spinner = line
        .spans
        .iter()
        .find(|s| {
            crate::spinner::SPINNER_FRAMES
                .iter()
                .any(|f| s.content.contains(f))
        })
        .unwrap_or_else(|| panic!("a switching row spins: {}", line_text(&line)));
    assert_eq!(spinner.style.fg, Some(theme::accent_2_color()));
}

/// A tps snapshot generated at an explicit epoch millisecond, so a test can
/// pin the shared tps clock and still have the snapshot read fresh.
fn snapshot_stamped_at(stamp_ms: i64, name: &str, rate: f64) -> crate::tps::Snapshot {
    let stamp = chrono::DateTime::from_timestamp_millis(stamp_ms)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
        .to_string();
    let figures = crate::tps::Figures {
        live: crate::tps::Figure {
            rate,
            speed: Some(40.0),
        },
        ..crate::tps::Figures::default()
    };
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: stamp,
        total: figures,
        ..crate::tps::Snapshot::default()
    };
    snap.accounts.insert(name.into(), figures);
    snap
}

#[test]
fn the_active_shunt_row_carries_the_gateway_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    app.shunt_mark.names = vec!["a".to_string()];
    // A burning shunt-backed account still shows the static mark: the
    // membership test outranks the working line.
    app.tps = Some(burning_snapshot("a", 120.0));
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    let mark = line
        .spans
        .iter()
        .find(|s| s.content == "⥋")
        .unwrap_or_else(|| panic!("an active shunt-backed row carries `⥋`: {text}"));
    assert_eq!(mark.style.fg, Some(theme::accent_2_color()));
    assert!(
        !line
            .spans
            .iter()
            .any(|s| CLAUDE_WORKING_FRAMES.contains(&s.content.as_ref())),
        "the shunt mark is static, never the working line: {text}"
    );
}

#[test]
fn the_working_line_takes_the_ghostty_frames_on_a_ghostty_terminal() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    app.tps_now_override = Some(448);
    app.tps = Some(snapshot_stamped_at(448, "a", 120.0));
    let frame = |app: &App| -> Option<String> {
        let widths = clock_widths(80, app, &readings);
        render_overview_row(app, 0, &widths, false, true, &readings)
            .spans
            .iter()
            .find(|s| CLAUDE_WORKING_FRAMES.contains(&s.content.as_ref()) || s.content == "✳")
            .map(|s| s.content.to_string())
    };
    assert_eq!(
        frame(&app).as_deref(),
        Some("*"),
        "448 ms into the cycle on a default terminal"
    );
    {
        let _ghostty = crate::testutil::GhosttySandbox::new(true);
        assert_eq!(
            frame(&app).as_deref(),
            Some("✳"),
            "the same moment on the ghostty set"
        );
    }
    assert_eq!(
        frame(&app).as_deref(),
        Some("*"),
        "the guard puts the default family back"
    );
}

/// The store is written by every mint, revoke and rename path (the Setup form,
/// the Services card, the CLI), so the mark follows the file itself: a write
/// made off the Services card shows on the next tick with no Services visit.
#[test]
fn the_shunt_mark_follows_the_token_store_on_the_next_tick() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    app.bootstrap_started = true;
    app.tab = crate::tui::app::Tab::Overview;
    let marked = |app: &App| {
        let widths = clock_widths(80, app, &readings);
        render_overview_row(app, 0, &widths, false, true, &readings)
            .spans
            .iter()
            .any(|s| s.content == "⥋")
    };
    assert!(!marked(&app), "no token held: no shunt mark");
    let store = crate::gateway_tokens::store_path().unwrap();
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    // Every write stamps an explicit instant, so no leg rests on the wall clock
    // or on the filesystem's mtime granule.
    let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::write(&store, "[tokens]\na = \"t\"\n").unwrap();
    crate::testutil::set_mtime(&store, base);
    crate::tui::app::on_tick(&mut app);
    assert!(
        marked(&app),
        "a token written off the Services card marks the row on the next tick"
    );
    std::fs::write(&store, "[tokens]\nb = \"t\"\n").unwrap();
    crate::testutil::set_mtime(&store, base + std::time::Duration::from_secs(5));
    crate::tui::app::on_tick(&mut app);
    assert!(
        !marked(&app),
        "a token renamed away from the account drops its mark on the next tick"
    );
    // A stamp that moved BACK still re-reads: a clock step back or an
    // mtime-preserving restore must not leave a stale mark.
    std::fs::write(&store, "[tokens]\na = \"t\"\n").unwrap();
    crate::testutil::set_mtime(&store, base);
    crate::tui::app::on_tick(&mut app);
    assert!(
        marked(&app),
        "an older store stamp still re-reads the names"
    );
    // A store that disappears drops the cached names.
    std::fs::remove_file(&store).unwrap();
    crate::tui::app::on_tick(&mut app);
    assert!(
        !marked(&app),
        "a deleted store drops the names on the next tick"
    );
    // The same mtime with contents of another length: the length moves the
    // stamp where the mtime cannot.
    std::fs::write(&store, "[tokens]\na = \"t\"\n").unwrap();
    crate::testutil::set_mtime(&store, base);
    crate::tui::app::on_tick(&mut app);
    assert!(marked(&app), "the restored store marks the row again");
    std::fs::write(&store, "[tokens]\nb = \"tok\"\n").unwrap();
    crate::testutil::set_mtime(&store, base);
    crate::tui::app::on_tick(&mut app);
    assert!(
        !marked(&app),
        "an equal-mtime write of another length re-reads the names"
    );
    // The store's own writer renames a fresh file onto the path: on unix that
    // new inode moves the stamp even at the same mtime and the same length.
    #[cfg(unix)]
    {
        let before = std::fs::metadata(&store).unwrap();
        let fresh = store.with_extension("tmp");
        std::fs::write(&fresh, "[tokens]\na = \"tok\"\n").unwrap();
        crate::testutil::set_mtime(&fresh, base);
        std::fs::rename(&fresh, &store).unwrap();
        let after = std::fs::metadata(&store).unwrap();
        assert_eq!(after.len(), before.len(), "precondition: the same length");
        assert_eq!(
            after.modified().unwrap(),
            before.modified().unwrap(),
            "precondition: the same mtime"
        );
        crate::tui::app::on_tick(&mut app);
        assert!(
            marked(&app),
            "a same-mtime same-length rename onto the store re-reads the names"
        );
    }
}

#[test]
fn a_burning_rows_mark_advances_with_the_working_clock() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let mut app = App::new(config);
    app.tps_now_override = Some(0);
    app.tps = Some(snapshot_stamped_at(0, "a", 120.0));
    let widths = clock_widths(80, &app, &readings);
    let frame_at = |app: &App| {
        let line = render_overview_row(app, 0, &widths, false, true, &readings);
        line.spans
            .iter()
            .find(|s| CLAUDE_WORKING_FRAMES.contains(&s.content.as_ref()))
            .map(|s| s.content.to_string())
    };
    assert_eq!(
        frame_at(&app).as_deref(),
        Some("·"),
        "the cycle starts on its first frame"
    );
    app.tps_now_override = Some(640);
    assert_eq!(
        frame_at(&app).as_deref(),
        Some("✻"),
        "640 ms into the cycle is its eased crest"
    );
}

/// A wide glyph (CJK, emoji) in an Overview cell must be measured in DISPLAY
/// CELLS — the per-grapheme unicode-width sum `format::grapheme_cells`
/// (East-Asian-Ambiguous = 1), what the buffer draws for the CJK/emoji/
/// lam-alef class (its one divergence: the buffer widens a halfwidth
/// dakuten/handakuten U+FF9E/U+FF9F where unicode-width reports 0), and the
/// measure the chain row's marker gate gates on — never in chars: a char count
/// pads a row holding one short, and every column after it shifts left. Pinned
/// as exact rows: a CJK-named account and an ASCII-named sibling at the same
/// pane width draw identical cells — lead, name slot, and every column after
/// the name byte-identical, the name slot holding the CJK name flush at its
/// full 8-cell width (4 chars, 2 cells each) against the ASCII sibling's
/// padded 8 cells.
#[test]
fn cjk_named_row_keeps_its_columns_aligned_with_an_ascii_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let seven = || UsageWindow {
        utilization: 20.0,
        resets_at: Some(countdown_reset_in(3 * 86_400)),
    };
    let (a, mut a_readings) = profile("測試帳號", 95.0, 10.0, 3600);
    a_readings
        .usage
        .get_mut("測試帳號")
        .expect("fixture usage")
        .seven_day = Some(seven());
    let (b, mut b_readings) = profile("ascii", 95.0, 10.0, 3600);
    b_readings
        .usage
        .get_mut("ascii")
        .expect("fixture usage")
        .seven_day = Some(seven());
    let (config, readings) = config_with(vec![(a, a_readings), (b, b_readings)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    let cjk = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    let ascii = line_text(&render_overview_row(
        &app, 1, &widths, false, true, &readings,
    ));

    // The row as one cell per slot, measured the way the terminal draws
    // (per-grapheme width, a wide grapheme repeated once per cell it fills) —
    // so a slice index IS a cell column. No boundary here splits a wide
    // grapheme: cells 4 and 4 + widths.name fall between the space-padded
    // slots, and the CJK name fills its slot exactly.
    let cells = |row: &str| -> Vec<String> {
        Span::raw(row)
            .styled_graphemes(Style::default())
            .flat_map(|g| {
                let symbol = g.symbol.to_string();
                std::iter::repeat_n(symbol.clone(), Span::raw(symbol).width())
            })
            .collect()
    };
    let cjk_cells = cells(&cjk);
    let ascii_cells = cells(&ascii);
    // Control on the measure: a wide glyph draws 2 cells where an ASCII twin
    // draws 1, so a misaligned row cannot hide from the pins below.
    assert_eq!(cells("  測a").len(), 5);
    assert_eq!(cells("   a").len(), 4);
    // The row as plain graphemes, for content pins inside a slot.
    let graphemes = |row: &str| -> Vec<String> {
        Span::raw(row)
            .styled_graphemes(Style::default())
            .map(|g| g.symbol.to_string())
            .collect()
    };
    assert_eq!(
        cjk_cells.len(),
        ascii_cells.len(),
        "both rows draw the same cell count: cjk={cjk:?} ascii={ascii:?}"
    );
    // Independent anchors, hand-computed off the fixture (never the code's own
    // measure): 測試帳號 = 4 graphemes x 2 cells = 8, plus 4 lead cells.
    assert_eq!(widths.name, 8, "CJK fixture: 4 wide graphemes = 8 cells");
    let name_slot = 12; // 2 cursor + 2 marker cells, then the 8-cell name
    assert_eq!(
        graphemes(&cjk)[4..8].join(""),
        "測試帳號",
        "the CJK name fills its slot flush, no pad: cjk={cjk:?}"
    );
    assert_eq!(
        cjk_cells[4..name_slot].len(),
        8,
        "the CJK name occupies exactly its slot's cells: cjk={cjk:?}"
    );
    assert_eq!(
        ascii_cells[4..name_slot].join(""),
        "ascii   ",
        "the ASCII sibling pads its name slot to the same width: ascii={ascii:?}"
    );
    assert_eq!(
        cjk_cells[..4],
        ascii_cells[..4],
        "the lead cells must be identical: cjk={cjk:?} ascii={ascii:?}"
    );
    assert_eq!(
        cjk_cells[name_slot..],
        ascii_cells[name_slot..],
        "every column after the name must be byte-identical: cjk={cjk:?} ascii={ascii:?}"
    );
}

/// The name column's budget must count the cells the buffer draws — the
/// per-grapheme sum `grapheme_cells`, not the whole-string `Span::width`
/// format.rs documents as folding an Arabic lam-alef ligature to one cell
/// while the buffer draws it per grapheme as two. A `لالالالالا` name (10
/// graphemes, 5 ligatures drawn 2 cells each) must budget 10 and render
/// whole; on the whole-string measure the budget under-counts and the row
/// cuts the name to `…` despite room.
#[test]
fn lam_alef_name_fitting_its_column_renders_whole_without_ellipsis() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("لالالالالا", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    // Hand-computed: 10 base-letter graphemes at 1 cell each (5 mandatory
    // lam-alef ligature pairs, each drawn as two grapheme cells by the
    // buffer).
    assert_eq!(
        widths.name, 10,
        "the name budget must count the buffer's cells: {}",
        widths.name
    );
    let row = line_text(&render_overview_row(
        &app, 0, &widths, false, true, &readings,
    ));
    assert!(
        row.contains("لالالالالا"),
        "a name that fits its budgeted column renders whole, never cut to `…`: {row:?}"
    );
}

/// The DeepSeek amount column's width budget (`deepseek_amount_w`) must
/// measure cells. A wide-glyph amount can only reach the measure, never the
/// rendered row: `parse_balance` (providers/mod.rs) filters the render path
/// to ASCII amounts, so this pins the measure at the widths level and cannot
/// red at row level.
#[test]
fn deepseek_amount_width_measures_cells_not_chars() {
    let _home = crate::testutil::HomeSandbox::new();
    // `🦀` = 1 char, 2 cells: chars().count() under-measures by exactly the
    // bug the class closes.
    let (a, a_readings) = deepseek_profile("ds", &["🦀 USD"]);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let app = App::new(config);
    let widths = clock_widths(120, &app, &readings);
    assert_eq!(
        widths.deepseek_amount_w, 2,
        "the amount budget must count display cells: {}",
        widths.deepseek_amount_w
    );
}

/// The chain panel's member name budget (`widest_name`) must measure the
/// buffer's cells, like the accounts row's: a `لالالالالا` member name (10
/// graphemes, 5 lam-alef ligatures drawn 2 cells each) fits its row at a wide
/// pane and must render whole, never cut to `…`. On the whole-string
/// `Span::width` measure the budget folds the ligatures to 5, clamps to the
/// 6-cell floor, and the row cuts the name despite room.
#[test]
fn lam_alef_chain_member_fitting_its_row_renders_whole_without_ellipsis() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = profile("لالالالالا", 95.0, 10.0, 3600);
    let (config, readings) = config_with(vec![(a, a_readings)], None, vec!["لالالالالا"]);
    let app = App::new(config);
    let (lines, member_count) = fallback_flow_lines(&app, 120, &readings);
    assert_eq!(member_count, 1, "fixture: one chain member");
    let row = line_text(&lines[0]);
    assert!(
        row.contains("لالالالالا"),
        "a chain member name that fits its row renders whole, never cut to `…`: {row:?}"
    );
}

/// The chain row's index must fill its budgeted slot: `idx_w` is sized for the
/// widest index (digits + 1), so with 11 members the `11` row draws 3 cells
/// where a 1-digit row draws 2 unless the index is aligned to the budget —
/// unaligned, every 1-digit row's gauge and figure shift one cell left
/// against the 2-digit row, breaking the shared columns the readings'
/// left-padding exists to keep. Pinned by the figure column (`/`) opening on
/// the same cell in every member row.
#[test]
fn chain_index_fills_its_slot_so_member_rows_stay_aligned() {
    let _home = crate::testutil::HomeSandbox::new();
    let names: Vec<String> = (0..11).map(|i| format!("m{i:02}")).collect();
    let members: Vec<(Profile, ReadingsSnapshot)> =
        names.iter().map(|n| profile(n, 95.0, 10.0, 3600)).collect();
    let chain: Vec<&str> = names.iter().map(String::as_str).collect();
    let (config, readings) = config_with(members, None, chain);
    let app = App::new(config);
    let (lines, member_count) = fallback_flow_lines(&app, 120, &readings);
    assert_eq!(member_count, 11, "fixture: eleven chain members");
    // The cell column each member row's figure separator opens on.
    let figure_col = |row: &str| -> usize {
        let mut col = 0usize;
        for g in Span::raw(row).styled_graphemes(Style::default()) {
            if g.symbol == "/" {
                return col;
            }
            col += Span::raw(g.symbol).width();
        }
        usize::MAX
    };
    let cols: Vec<usize> = lines[..11]
        .iter()
        .map(|l| figure_col(&line_text(l)))
        .collect();
    assert_eq!(
        cols,
        vec![cols[0]; 11],
        "every member row's figure column must sit on one cell: {cols:?}"
    );
}

/// The DeepSeek amount pad inside `deepseek_balance_cell` must left-pad each
/// amount to the shared amount budget in cells, one measure with the budget
/// itself (`deepseek_amount_w`): the widest amount gets exactly one space
/// before its currency, every narrower amount's currency starts on the same
/// column. Pinned at the unit level, exact output; the pad's wide-glyph path
/// cannot red at row level (`parse_balance` filters rendered amounts to
/// ASCII), so this locks the alignment contract the pad serves.
#[test]
fn deepseek_amount_pad_aligns_currencies_on_one_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, a_readings) = deepseek_profile("ds", &["1.71 USD", "197.50 CNY"]);
    let (_, readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let stats = readings.stats_of("ds").expect("fixture stats");
    // Hand-computed off the fixture: amounts "1.71" (4) and "197.50" (6),
    // amount_w = 6; sorted by amount descending; inner = 22 cells, +2
    // brackets = 24 in a 26-cell column → 2 trailing pad cells.
    let cell = deepseek_balance_cell(26, 6, Some(stats));
    let text: String = cell.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "[197.50 CNY,   1.71 USD]  ");
}

#[test]
fn the_active_shunt_mark_reads_the_client_token_store_at_startup() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let dir = crate::profile::clauth_dir().expect("the sandbox's clauth dir");
    std::fs::create_dir_all(&dir).expect("create the clauth dir");
    std::fs::write(
        dir.join("gateway-client-tokens.toml"),
        "[tokens]\na = \"tok\"\n",
    )
    .expect("seed the client-token store");
    let (config, readings) = config_with(vec![profile("a", 80.0, 10.0, 3600)], Some("a"), vec![]);
    let app = App::new(config);
    let widths = clock_widths(80, &app, &readings);
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let mark = line
        .spans
        .iter()
        .find(|s| s.content == "⥋")
        .unwrap_or_else(|| {
            panic!(
                "construction seeds the shunt mark from the store: {}",
                line_text(&line)
            )
        });
    assert_eq!(mark.style.fg, Some(theme::accent_2_color()));
}

/// The phases a wave test samples: two and a bit full sweeps at 20 ms, wide
/// enough that a per-row phase offset of up to a whole cycle still shows every
/// row's crest.
fn wave_phases() -> impl Iterator<Item = u64> {
    (0..=300).map(|i| i * 20)
}

const TEXT_DIM_RGB: (u8, u8, u8) = (166, 173, 200);

/// The type cell of a rendered row, one `(grapheme run, fg)` per span: the
/// spans from `KIND_SPAN` on until they fill `kind_w` cells. A claude row and a
/// codex row both open with cursor, marker, spacer or name, name, gap.
fn kind_cell(line: &Line<'static>, kind_w: usize) -> Vec<(String, Option<ratatui::style::Color>)> {
    let mut out = Vec::new();
    let mut cells = 0;
    for span in &line.spans[KIND_SPAN..] {
        if cells >= kind_w {
            break;
        }
        cells += grapheme_cells(&span.content);
        out.push((span.content.to_string(), span.style.fg));
    }
    out
}

/// Every foreground a type cell's visible graphemes take across the sampled
/// phases.
fn kind_cell_hues(
    frames: &[Vec<(String, Option<ratatui::style::Color>)>],
) -> Vec<ratatui::style::Color> {
    let mut hues = Vec::new();
    for frame in frames {
        for (text, fg) in frame {
            if text.trim().is_empty() {
                continue;
            }
            let fg = fg.unwrap_or_else(|| panic!("a type-cell grapheme `{text}` carries no fg"));
            if !hues.contains(&fg) {
                hues.push(fg);
            }
        }
    }
    hues
}

/// Whether `fg` is an RGB on the straight segment from `base` to `crest`
/// (within rounding): the blend the crest's soft edges walk.
fn on_segment(fg: ratatui::style::Color, base: (u8, u8, u8), crest: (u8, u8, u8)) -> bool {
    let ratatui::style::Color::Rgb(r, g, b) = fg else {
        return false;
    };
    let v = [f64::from(r), f64::from(g), f64::from(b)];
    let lo = [f64::from(base.0), f64::from(base.1), f64::from(base.2)];
    let hi = [f64::from(crest.0), f64::from(crest.1), f64::from(crest.2)];
    let axis = (0..3)
        .max_by(|&i, &j| (hi[i] - lo[i]).abs().total_cmp(&(hi[j] - lo[j]).abs()))
        .unwrap_or(0);
    let span = hi[axis] - lo[axis];
    if span == 0.0 {
        return v == lo;
    }
    let t = (v[axis] - lo[axis]) / span;
    (-0.02..=1.02).contains(&t)
        && (0..3).all(|i| (v[i] - (lo[i] + t * (hi[i] - lo[i]))).abs() <= 2.0)
}

/// A claude row's type-cell frames across [`wave_phases`].
fn claude_kind_frames(
    app: &mut App,
    idx: usize,
    selected: bool,
    readings: &ReadingsSnapshot,
) -> Vec<Vec<(String, Option<ratatui::style::Color>)>> {
    wave_phases()
        .map(|ms| {
            app.anim_phase_ms = Some(ms);
            let widths = clock_widths(110, app, readings);
            kind_cell(
                &render_overview_row(app, idx, &widths, selected, true, readings),
                widths.kind,
            )
        })
        .collect()
}

/// A codex row's type-cell frames across [`wave_phases`], drawn at list
/// position `position`.
fn codex_kind_frames(
    row: &CodexRow,
    position: usize,
    app: &App,
    readings: &ReadingsSnapshot,
) -> Vec<Vec<(String, Option<ratatui::style::Color>)>> {
    let widths = clock_widths(110, app, readings);
    wave_phases()
        .map(|ms| {
            kind_cell(
                &render_codex_row(row, position, &widths, false, ms),
                widths.kind,
            )
        })
        .collect()
}

/// An api-key account on `url`, typed as the provider that URL names.
fn provider_key_profile(name: &str, url: &str) -> (Profile, ReadingsSnapshot) {
    let mut p = Profile::new(
        name.to_string(),
        Some(url.to_string()),
        Some("sk-fixture".to_string()),
    );
    p.provider = crate::providers::Provider::from_base_url(url);
    assert!(
        p.provider.is_some(),
        "fixture control: {url} is a typed provider"
    );
    (p, ReadingsSnapshot::default())
}

fn codex_row(name: &str, plan: Option<&str>) -> CodexRow {
    CodexRow {
        name: ProfileName::from(name),
        active: false,
        broken: false,
        plan: plan.map(str::to_string),
        five_hour: None,
        seven_day: None,
        resets: None,
        fetched_at: None,
    }
}

/// Each provider clauth recognizes by type crests its type cell in its own
/// reviewed color: every hue the cell takes lies between `TEXT_DIM` and that
/// provider's crest, and at least one leaves `TEXT_DIM`.
#[test]
fn each_recognized_provider_crests_its_type_cell_in_its_own_color() {
    use crate::tui::theme::{CrestProvider, crest_rgb};
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a", "max"),
            provider_key_profile("ds", "https://api.deepseek.com/anthropic"),
            provider_key_profile("z", "https://api.z.ai/api/anthropic"),
            provider_key_profile(
                "al",
                "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic",
            ),
            provider_key_profile("or", "https://openrouter.ai/api"),
            provider_key_profile("mm", "https://api.minimax.io/anthropic"),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    let cases = [
        (0, CrestProvider::Anthropic),
        (1, CrestProvider::DeepSeek),
        (2, CrestProvider::Zai),
        (3, CrestProvider::Alibaba),
        (4, CrestProvider::OpenRouter),
        (5, CrestProvider::MiniMax),
    ];
    for (idx, provider) in cases {
        let hues = kind_cell_hues(&claude_kind_frames(&mut app, idx, false, &readings));
        let crest = crest_rgb(provider);
        assert!(
            hues.iter().any(|&h| h != theme::text_dim_color()),
            "{provider:?}'s type cell crests: {hues:?}"
        );
        assert!(
            hues.iter().all(|&h| on_segment(h, TEXT_DIM_RGB, crest)),
            "{provider:?}'s type cell leans only toward its crest {crest:?}: {hues:?}"
        );
    }
}

/// The selected row's label drops its own wave, but the provider crest rides
/// the type cell, which keeps moving.
#[test]
fn the_selected_rows_type_cell_keeps_its_crest() {
    use crate::tui::theme::{CrestProvider, crest_rgb};
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(
        vec![provider_key_profile(
            "ds",
            "https://api.deepseek.com/anthropic",
        )],
        None,
        vec![],
    );
    let mut app = App::new(config);
    let hues = kind_cell_hues(&claude_kind_frames(&mut app, 0, true, &readings));
    let crest = crest_rgb(CrestProvider::DeepSeek);
    assert!(
        hues.iter().any(|&h| h != theme::text_dim_color()),
        "the selected row's type cell still crests: {hues:?}"
    );
    assert!(
        hues.iter().all(|&h| on_segment(h, TEXT_DIM_RGB, crest)),
        "the selected row's crest is still DeepSeek's: {hues:?}"
    );
}

/// Rows of one provider share its color but never crest in unison: every pair
/// of its rows differs on some frame, not only neighbours (a phase keyed on
/// row parity keeps neighbours apart and puts rows 0 and 2 in step), and each
/// row really moves.
#[test]
fn rows_of_one_provider_crest_out_of_step() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a1", "max"),
            credentialed_profile("a2", "max"),
            provider_key_profile("ds1", "https://api.deepseek.com/anthropic"),
            provider_key_profile("ds2", "https://api.deepseek.com/anthropic"),
            provider_key_profile("ds3", "https://api.deepseek.com/anthropic"),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    let colors = |frames: &[Vec<(String, Option<ratatui::style::Color>)>]| -> Vec<Vec<Option<ratatui::style::Color>>> {
        frames.iter().map(|f| f.iter().map(|(_, fg)| *fg).collect()).collect()
    };
    let rows: Vec<_> = (0..5)
        .map(|idx| claude_kind_frames(&mut app, idx, false, &readings))
        .collect();
    for (idx, frames) in rows.iter().enumerate() {
        assert!(
            frames.iter().any(|f| f != &frames[0]),
            "fixture control: row {idx}'s type cell moves"
        );
    }
    for (first, second) in [(0, 1), (2, 3), (3, 4), (2, 4)] {
        assert_ne!(
            colors(&rows[first]),
            colors(&rows[second]),
            "rows {first} and {second} of one provider must not crest in unison"
        );
    }
}

/// An endpoint clauth does not recognize by type has no reviewed color, so its
/// type cell stays flat `TEXT_DIM`. A crested DeepSeek row in the same list is
/// the control.
#[test]
fn an_unrecognized_provider_row_stays_flat() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (generic, generic_readings) = third_party_profile(40.0, 20.0);
    let (config, readings) = config_with(
        vec![
            (generic, generic_readings),
            provider_key_profile("ds", "https://api.deepseek.com/anthropic"),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    assert_eq!(
        kind_cell_hues(&claude_kind_frames(&mut app, 0, false, &readings)),
        vec![theme::text_dim_color()],
        "an unrecognized endpoint's type cell is flat TEXT_DIM"
    );
    assert!(
        kind_cell_hues(&claude_kind_frames(&mut app, 1, false, &readings))
            .iter()
            .any(|&h| h != theme::text_dim_color()),
        "control: the recognized DeepSeek row in the same list crests"
    );
}

/// A codex row's plan cell crests a neutral `TEXT` glint, staggered by its
/// drawn list position; with no plan read it stays the faint no-data dash.
#[test]
fn a_codex_rows_plan_cell_crests_in_text() {
    use crate::tui::theme::{CrestProvider, crest_rgb};
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(vec![], None, vec![]);
    let app = App::new(config);
    let first = codex_kind_frames(&codex_row("cx1", Some("plus")), 0, &app, &readings);
    let hues = kind_cell_hues(&first);
    let crest = crest_rgb(CrestProvider::Codex);
    assert!(
        hues.iter().any(|&h| h != theme::text_dim_color()),
        "a codex plan cell crests: {hues:?}"
    );
    assert!(
        hues.iter().all(|&h| on_segment(h, TEXT_DIM_RGB, crest)),
        "a codex plan cell leans only toward {crest:?}: {hues:?}"
    );
    let second = codex_kind_frames(&codex_row("cx2", Some("plus")), 1, &app, &readings);
    let colors = |frames: &[Vec<(String, Option<ratatui::style::Color>)>]| -> Vec<Vec<Option<ratatui::style::Color>>> {
        frames.iter().map(|f| f.iter().map(|(_, fg)| *fg).collect()).collect()
    };
    assert_ne!(
        colors(&first),
        colors(&second),
        "two codex rows must not crest in unison"
    );
    assert_eq!(
        kind_cell_hues(&codex_kind_frames(
            &codex_row("cx3", None),
            2,
            &app,
            &readings
        )),
        vec![theme::faint().fg.expect("faint carries an fg")],
        "an unread plan stays the faint dash"
    );
}

/// The identity wave runs on the full tier only: on compatible every type
/// cell, claude and codex, renders one flat color across every phase.
#[test]
fn the_compatible_tier_runs_no_identity_wave() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Compatible);
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a", "max"),
            provider_key_profile("ds", "https://api.deepseek.com/anthropic"),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    for idx in [0, 1] {
        assert_eq!(
            kind_cell_hues(&claude_kind_frames(&mut app, idx, false, &readings)),
            vec![theme::text_dim_color()],
            "row {idx}'s type cell is flat on the compatible tier"
        );
    }
    assert_eq!(
        kind_cell_hues(&codex_kind_frames(
            &codex_row("cx", Some("plus")),
            2,
            &app,
            &readings
        )),
        vec![theme::text_dim_color()],
        "a codex plan cell is flat on the compatible tier"
    );
}

/// Every cresting row keeps its crest apart from every other however far down
/// the list it sits, whichever provider it belongs to: twenty DeepSeek rows
/// interleaved with twenty Anthropic rows, every pair of the forty starts its
/// crest at least 32 ms apart around the 2600 ms cycle. One golden-fraction
/// step per list row gives 34 ms at forty rows (offsets rounded to the
/// millisecond); the floor leaves one 2 ms sample of slack. A phase keyed on
/// the row's rank within its provider plus a per-provider seed puts a row and
/// the row three ranks down in the previous provider 8 ms apart.
#[test]
fn rows_of_one_provider_keep_their_crests_apart_down_a_long_list() {
    const STEP_MS: u64 = 2;
    const CYCLE_SAMPLES: u64 = 6000 / STEP_MS;
    const MIN_GAP_MS: u64 = 32;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let mut profiles = Vec::new();
    for i in 0..20 {
        profiles.push(provider_key_profile(
            &format!("ds{i:02}"),
            "https://api.deepseek.com/anthropic",
        ));
        profiles.push(credentialed_profile(&format!("a{i:02}"), "max"));
    }
    let (config, readings) = config_with(profiles, None, vec![]);
    let mut app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    let crested = |line: &Line<'static>| {
        kind_cell(line, widths.kind)
            .iter()
            .any(|(text, fg)| !text.trim().is_empty() && *fg != Some(theme::text_dim_color()))
    };
    // Each row's crest start: the first sample that crests after one that does
    // not. Every row runs the same wave shifted, so the starts carry the rows'
    // phase differences exactly, to the sample step.
    let starts: Vec<u64> = (0..40)
        .map(|idx| {
            let frames: Vec<bool> = (0..CYCLE_SAMPLES)
                .map(|s| {
                    app.anim_phase_ms = Some(s * STEP_MS);
                    crested(&render_overview_row(
                        &app, idx, &widths, false, true, &readings,
                    ))
                })
                .collect();
            let start = (1..frames.len())
                .find(|&s| frames[s] && !frames[s - 1])
                .unwrap_or_else(|| panic!("fixture control: row {idx} crests within the samples"));
            (start as u64 * STEP_MS) % 2600
        })
        .collect();
    let mut closest = (u64::MAX, 0, 0);
    for a in 0..starts.len() {
        for b in a + 1..starts.len() {
            let d = starts[a].abs_diff(starts[b]);
            let gap = d.min(2600 - d);
            if gap < closest.0 {
                closest = (gap, a, b);
            }
        }
    }
    let (gap, a, b) = closest;
    assert!(
        gap >= MIN_GAP_MS,
        "list rows {a} and {b} crest {gap} ms apart"
    );
}

/// The real draw loop hands every row its drawn list position, across the
/// claude and codex bands: four Anthropic and eight DeepSeek rows, then two
/// codex rows, drawn whole frame by frame; every pair of the fourteen starts
/// its crest at least 83 ms apart. One golden-fraction step per position gives
/// 90 ms over these fourteen; the floor leaves the onset skew between crest
/// colours plus one 2 ms sample. Residual: a key that also counts the heading
/// and spacer rows keeps distinct golden offsets and passes here. A codex row keyed on its rank among the codex rows instead
/// lands on an Anthropic row's offset.
#[test]
fn the_drawn_table_keeps_every_crest_apart_across_its_bands() {
    const STEP_MS: u64 = 2;
    const MIN_GAP_MS: u64 = 83;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let mut names: Vec<String> = Vec::new();
    let mut profiles = Vec::new();
    for i in 0..4 {
        names.push(format!("a{i}"));
        profiles.push(credentialed_profile(&format!("a{i}"), "max"));
    }
    for i in 0..8 {
        names.push(format!("ds{i}"));
        profiles.push(provider_key_profile(
            &format!("ds{i}"),
            "https://api.deepseek.com/anthropic",
        ));
    }
    let (config, _readings) = config_with(profiles, None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![
        codex_row("cx0", Some("plus")),
        codex_row("cx1", Some("pro")),
    ];
    names.push("cx0".into());
    names.push("cx1".into());

    // One frame per sample; each row's crest start is the first sample whose
    // type cell leaves `TEXT_DIM` after one that does not.
    let (width, height) = (110u16, 24u16);
    let frames: Vec<ratatui::buffer::Buffer> = (0..6000 / STEP_MS)
        .map(|s| {
            app.anim_phase_ms = Some(s * STEP_MS);
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                    .expect("terminal");
            term.draw(|f| {
                draw_overview_accounts(
                    f,
                    f.area(),
                    &app,
                    &app.readings_snapshot(),
                    now_epoch_secs(),
                )
            })
            .expect("draw");
            term.backend().buffer().clone()
        })
        .collect();
    let rows = crate::testutil::buffer_rows(&frames[0]);
    let type_x = rows[1]
        .chars()
        .collect::<Vec<_>>()
        .windows(4)
        .position(|w| w.iter().collect::<String>() == "type")
        .expect("fixture control: the header names the type column") as u16;
    let starts: Vec<u64> = names
        .iter()
        .map(|name| {
            let ys: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.contains(&format!(" {name} ")))
                .map(|(y, _)| y)
                .collect();
            assert_eq!(ys.len(), 1, "fixture control: `{name}` draws on one row");
            let y = ys[0] as u16;
            let crested: Vec<bool> = frames
                .iter()
                .map(|buf| {
                    (type_x..type_x + 6).any(|x| {
                        let cell = &buf[(x, y)];
                        !cell.symbol().trim().is_empty() && cell.fg != theme::text_dim_color()
                    })
                })
                .collect();
            let start = (1..crested.len())
                .find(|&s| crested[s] && !crested[s - 1])
                .unwrap_or_else(|| panic!("fixture control: `{name}` crests within the samples"));
            (start as u64 * STEP_MS) % 2600
        })
        .collect();
    for a in 0..starts.len() {
        for b in a + 1..starts.len() {
            let d = starts[a].abs_diff(starts[b]);
            let gap = d.min(2600 - d);
            assert!(
                gap >= MIN_GAP_MS,
                "`{}` and `{}` crest {gap} ms apart",
                names[a],
                names[b]
            );
        }
    }
}

/// The roster this box runs (four Anthropic logins, eight DeepSeek keys, two
/// z.ai keys, one Alibaba, one OpenRouter, listed in that order): every pair
/// of its sixteen rows starts its crest at least 83 ms apart. One
/// golden-fraction step per list row gives 89 ms here. The test reads the
/// first sample whose cell leaves `TEXT_DIM`, and a crest close to that base
/// (z.ai's dark sweep) shows a few ms later than a far one (86 ms measured);
/// the floor leaves that skew plus one 2 ms sample of slack. A
/// rank-within-provider phase with a per-provider seed puts four
/// Anthropic/DeepSeek pairs 8-10 ms apart on this roster.
#[test]
fn the_observed_roster_keeps_every_crest_apart() {
    const STEP_MS: u64 = 2;
    const MIN_GAP_MS: u64 = 83;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let mut profiles = Vec::new();
    for i in 0..4 {
        profiles.push(credentialed_profile(&format!("a{i}"), "max"));
    }
    for i in 0..8 {
        profiles.push(provider_key_profile(
            &format!("ds{i}"),
            "https://api.deepseek.com/anthropic",
        ));
    }
    for i in 0..2 {
        profiles.push(provider_key_profile(
            &format!("z{i}"),
            "https://api.z.ai/api/anthropic",
        ));
    }
    profiles.push(provider_key_profile(
        "al",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic",
    ));
    profiles.push(provider_key_profile("or", "https://openrouter.ai/api"));
    let (config, readings) = config_with(profiles, None, vec![]);
    let mut app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    let starts: Vec<u64> = (0..16)
        .map(|idx| {
            let frames: Vec<bool> = (0..6000 / STEP_MS)
                .map(|s| {
                    app.anim_phase_ms = Some(s * STEP_MS);
                    kind_cell(
                        &render_overview_row(&app, idx, &widths, false, true, &readings),
                        widths.kind,
                    )
                    .iter()
                    .any(|(text, fg)| {
                        !text.trim().is_empty() && *fg != Some(theme::text_dim_color())
                    })
                })
                .collect();
            let start = (1..frames.len())
                .find(|&s| frames[s] && !frames[s - 1])
                .unwrap_or_else(|| panic!("fixture control: row {idx} crests within the samples"));
            (start as u64 * STEP_MS) % 2600
        })
        .collect();
    for a in 0..starts.len() {
        for b in a + 1..starts.len() {
            let d = starts[a].abs_diff(starts[b]);
            let gap = d.min(2600 - d);
            assert!(
                gap >= MIN_GAP_MS,
                "list rows {a} and {b} crest {gap} ms apart"
            );
        }
    }
}

/// A quarantined row's type cell holds still: motion reads as live, and a
/// quarantined login is not. A claude row whose login is quarantined and a
/// codex row whose chain is quarantined each render one flat `TEXT_DIM` across
/// every phase, while a live row of the same provider beside each still
/// crests (the fixture's control).
#[test]
fn a_quarantined_row_does_not_crest() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (mut config, readings) = config_with(
        vec![
            credentialed_profile("a", "max"),
            credentialed_profile("live", "max"),
        ],
        None,
        vec![],
    );
    config.state.auth_broken.push("a".into());
    let mut app = App::new(config);
    assert_eq!(
        kind_cell_hues(&claude_kind_frames(&mut app, 0, false, &readings)),
        vec![theme::text_dim_color()],
        "a quarantined claude row's type cell is flat"
    );
    assert!(
        kind_cell_hues(&claude_kind_frames(&mut app, 1, false, &readings)).len() > 1,
        "fixture control: the live claude row beside it crests"
    );
    let mut broken = codex_row("cx", Some("plus"));
    broken.broken = true;
    assert_eq!(
        kind_cell_hues(&codex_kind_frames(&broken, 0, &app, &readings)),
        vec![theme::text_dim_color()],
        "a quarantined codex row's plan cell is flat"
    );
    assert!(
        kind_cell_hues(&codex_kind_frames(
            &codex_row("cx2", Some("plus")),
            1,
            &app,
            &readings
        ))
        .len()
            > 1,
        "fixture control: a live codex row crests"
    );

    // Selection does not wake a quarantined row: the cursor on it still draws
    // the cell flat, on both harnesses.
    assert_eq!(
        kind_cell_hues(&claude_kind_frames(&mut app, 0, true, &readings)),
        vec![theme::text_dim_color()],
        "a selected quarantined claude row's type cell is flat"
    );
    let widths = clock_widths(110, &app, &readings);
    let selected_codex: Vec<_> = wave_phases()
        .map(|ms| {
            kind_cell(
                &render_codex_row(&broken, 0, &widths, true, ms),
                widths.kind,
            )
        })
        .collect();
    assert_eq!(
        kind_cell_hues(&selected_codex),
        vec![theme::text_dim_color()],
        "a selected quarantined codex row's plan cell is flat"
    );
}

/// Rows of different providers never pulse as one band: each provider's
/// first row, one apiece, starts its crest at least 232 ms from every other
/// provider's. One golden-fraction step per list row gives 234 ms across six
/// rows; the floor leaves one 2 ms sample of slack. A phase keyed only on a
/// row's rank within its provider gives every provider's first row the same
/// phase.
#[test]
fn each_providers_first_row_crests_apart_from_the_others() {
    const STEP_MS: u64 = 2;
    const MIN_GAP_MS: u64 = 232;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, readings) = config_with(
        vec![
            credentialed_profile("a", "max"),
            provider_key_profile("ds", "https://api.deepseek.com/anthropic"),
            provider_key_profile("z", "https://api.z.ai/api/anthropic"),
            provider_key_profile(
                "al",
                "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic",
            ),
            provider_key_profile("or", "https://openrouter.ai/api"),
            provider_key_profile("mm", "https://api.minimax.io/anthropic"),
        ],
        None,
        vec![],
    );
    let mut app = App::new(config);
    let widths = clock_widths(110, &app, &readings);
    let starts: Vec<u64> = (0..6)
        .map(|idx| {
            let frames: Vec<bool> = (0..6000 / STEP_MS)
                .map(|s| {
                    app.anim_phase_ms = Some(s * STEP_MS);
                    kind_cell(
                        &render_overview_row(&app, idx, &widths, false, true, &readings),
                        widths.kind,
                    )
                    .iter()
                    .any(|(text, fg)| {
                        !text.trim().is_empty() && *fg != Some(theme::text_dim_color())
                    })
                })
                .collect();
            let start = (1..frames.len())
                .find(|&s| frames[s] && !frames[s - 1])
                .unwrap_or_else(|| panic!("fixture control: row {idx} crests within the samples"));
            (start as u64 * STEP_MS) % 2600
        })
        .collect();
    for a in 0..starts.len() {
        for b in a + 1..starts.len() {
            let d = starts[a].abs_diff(starts[b]);
            let gap = d.min(2600 - d);
            assert!(
                gap >= MIN_GAP_MS,
                "the first rows of providers {a} and {b} crest {gap} ms apart"
            );
        }
    }
}

/// A disabled account draws no Overview row and no count in the panel's
/// title: the table lists the accounts that can serve.
#[test]
fn a_disabled_account_has_no_overview_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let (a, ra) = polled("acct-a", 95.0, 10.0, 3600);
    let (mut b, rb) = polled("acct-b", 95.0, 10.0, 3600);
    b.disabled = true;
    let (c, rc) = polled("acct-c", 95.0, 10.0, 3600);
    let (config, _readings) = config_with(vec![(a, ra), (b, rb), (c, rc)], None, vec![]);
    let app = App::new(config);
    let rows = accounts_rows(&app, 110, 8);
    assert!(
        rows[0].contains("2 claude"),
        "the title counts the rows shown: {:?}",
        rows[0]
    );
    assert_eq!(
        rows[0],
        "╭─ ACCOUNTS ────────────────────────────────────────────────────────────────────────────────────── 2 claude ─╮",
        "the title counts the rows shown"
    );
    let table = rows.join("\n");
    assert!(
        table.contains("acct-a") && table.contains("acct-c"),
        "{table}"
    );
    assert!(
        !table.contains("acct-b"),
        "the disabled account has no row: {table}"
    );
}

/// A roster of disabled accounts alone says so, rather than reading as no
/// roster at all.
#[test]
fn every_account_disabled_reads_its_own_empty_state() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut a, ra) = polled("acct-a", 95.0, 10.0, 3600);
    a.disabled = true;
    let (config, _readings) = config_with(vec![(a, ra)], None, vec![]);
    let app = App::new(config);
    let rows = accounts_rows(&app, 110, 10);
    let table = rows.join("\n");
    assert!(
        table.contains("every claude account is disabled"),
        "{table}"
    );
    assert!(!table.contains("no accounts yet"), "{table}");
    assert_eq!(
        rows,
        [
            "╭─ ACCOUNTS ─────────────────────────────────────────────────────────────────────────────────────────────────╮",
            "│                                                                                                            │",
            "│                                                                                                            │",
            "│                                    ╭─────────────────────────────────╮                                     │",
            "│                                    │every claude account is disabled │                                     │",
            "│                                    │⌥4 to enable one on the setup tab│                                     │",
            "│                                    ╰─────────────────────────────────╯                                     │",
            "│                                                                                                            │",
            "│                                                                                                            │",
            "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ],
        "the empty state names the setup tab as where to enable one"
    );
}

/// A harness filter that hides every row draws the filter's own empty table,
/// as it does with no account disabled: disabling is not what emptied the view,
/// so the table does not say it was.
#[test]
fn a_filter_hiding_every_row_reads_its_own_empty_state_with_accounts_disabled() {
    use crate::tui::app::HarnessFilter;
    let _home = crate::testutil::HomeSandbox::new();
    let (mut a, ra) = polled("acct-a", 95.0, 10.0, 3600);
    a.disabled = true;
    let (config, _readings) = config_with(vec![(a, ra)], None, vec![]);
    let mut app = App::new(config);
    app.harness_filter = HarnessFilter::Codex;
    assert!(
        app.main_items().is_empty(),
        "fixture control: the codex filter shows no row"
    );
    assert_eq!(
        accounts_rows(&app, 110, 6),
        [
            "╭─ ACCOUNTS ─ codex ─────────────────────────────────────────────────────────────────────────────────────────╮",
            "│     account   type                  5h                          7d                           live  t/s     │",
            "│                                                                                                            │",
            "│                                                                                                            │",
            "│                                                                                                            │",
            "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
        ]
    );
}

/// The `5h / balance` header label turns on only for a DeepSeek row the table
/// draws: a disabled DeepSeek account alone, which has no row, leaves the
/// column headed `5h`; an enabled one beside the same roster turns it on.
#[test]
fn only_a_shown_deepseek_row_turns_on_the_balance_header() {
    let _home = crate::testutil::HomeSandbox::new();
    let header = |deepseek_disabled: bool| -> String {
        let (mut ds, rds) = deepseek_profile("ds", &["1.71 USD"]);
        ds.disabled = deepseek_disabled;
        let (config, _readings) = config_with(
            vec![polled("acct-a", 95.0, 10.0, 3600), (ds, rds)],
            None,
            vec![],
        );
        accounts_rows(&App::new(config), 110, 6)[1].clone()
    };
    assert_eq!(
        header(true),
        "│     account   type                  5h                          7d                           live  t/s     │",
        "a disabled DeepSeek account has no row"
    );
    assert_eq!(
        header(false),
        "│     account   type                  5h / balance                7d                           live  t/s     │",
        "control: a shown DeepSeek row"
    );
}

/// The columns are sized off the rows the table draws: a disabled account
/// sizes none of them. The shown row is a DeepSeek account with no balance
/// cached, so every column it leaves at its narrowest is one the disabled
/// accounts would widen: the name, both usage columns' readings, bars and
/// reset stamps, the `↺ N` chip slot and the DeepSeek amount.
#[test]
fn a_disabled_account_does_not_size_the_columns() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut long, mut rl) = polled("a-disabled-account-with-a-long-name", 95.0, 100.0, 3600);
    long.disabled = true;
    rl.usage
        .get_mut("a-disabled-account-with-a-long-name")
        .expect("polled seeds a reading")
        .seven_day = Some(UsageWindow {
        utilization: 100.0,
        resets_at: Some(countdown_reset_in(5 * 86_400)),
    });
    let (mut wallet, rw) = deepseek_profile("ds-off", &["123456.78 USD"]);
    wallet.disabled = true;
    let shown = || deepseek_profile("ds", &[]);
    let (alone, _) = config_with(vec![shown()], None, vec![]);
    let (with_disabled, readings) =
        config_with(vec![shown(), (long, rl), (wallet, rw)], None, vec![]);
    let alone = App::new(alone);
    let mut with_disabled = App::new(with_disabled);
    with_disabled.claude_resets.insert(
        "a-disabled-account-with-a-long-name".to_string(),
        crate::usage::LimitResets {
            usable: 12345,
            ..Default::default()
        },
    );
    // One frame clock for every comparison: each side carries `now`, so two
    // reads could straddle a second.
    let now = now_epoch_secs();
    assert_eq!(
        clock_widths_at(now, 110, &with_disabled, &readings).name,
        clock_widths_at(now, 110, &alone, &readings).name,
    );
    for display in [ResetDisplay::Relative, ResetDisplay::Clock] {
        for app in [&alone, &with_disabled] {
            app.config().state.reset_display = Some(display);
        }
        for width in [60, 110] {
            assert_eq!(
                format!(
                    "{:?}",
                    clock_widths_at(now, width, &with_disabled, &readings)
                ),
                format!("{:?}", clock_widths_at(now, width, &alone, &readings)),
                "{display:?} at {width} cells"
            );
        }
        assert_eq!(
            format!(
                "{:?}",
                clock_widths_at(now, OVERVIEW_MAX_W, &with_disabled, &readings).filled(200)
            ),
            format!(
                "{:?}",
                clock_widths_at(now, OVERVIEW_MAX_W, &alone, &readings).filled(200)
            ),
            "{display:?} past the layout width"
        );
    }
}

/// Three claude rows, each with a 35% 7d window: `ultra` on a plan with no 5h
/// limit (its reading carries the mark, plus a 40% 5h window when
/// `stored_five` is set), `max` with a 1% 5h bar, and `unread` with no 5h
/// reading.
fn no_five_hour_limit_app(stored_five: bool) -> (App, ReadingsSnapshot) {
    let row = |name: &str, five: Option<f64>, marked: bool| {
        let (p, mut r) = polled(name, 95.0, five.unwrap_or(0.0), 3 * 3600);
        let usage = r.usage.get_mut(name).expect("polled seeds a reading");
        if five.is_none() {
            usage.five_hour = None;
        }
        usage.seven_day = Some(UsageWindow {
            utilization: 35.0,
            resets_at: Some(countdown_reset_in(5 * 86_400)),
        });
        usage.no_five_hour_limit = marked;
        (p, r)
    };
    let (config, readings) = config_with(
        vec![
            row("ultra", stored_five.then_some(40.0), true),
            row("max", Some(1.0), false),
            row("unread", None, false),
        ],
        Some("ultra"),
        vec![],
    );
    (App::new(config), readings)
}

/// The panel's rows at `w` columns as the panel lays them out, keyed by
/// account name, with the 5h cell's char range.
fn no_five_hour_limit_rows(
    app: &App,
    readings: &ReadingsSnapshot,
    w: u16,
) -> (BTreeMap<&'static str, Vec<char>>, (usize, usize)) {
    let list = w - 4;
    let widths = if list > OVERVIEW_MAX_W {
        clock_widths(OVERVIEW_MAX_W, app, readings).filled(usize::from(list))
    } else {
        clock_widths(list, app, readings)
    };
    let rows = band_rows(app, readings, w, 7);
    let by_name = ["ultra", "max", "unread"]
        .into_iter()
        .map(|name| {
            let row = rows
                .iter()
                .find(|r| r.contains(&format!(" {name} ")))
                .unwrap_or_else(|| panic!("fixture control: {name} draws a row at {w}"));
            (name, row.chars().collect())
        })
        .collect();
    (by_name, cell_spans(&widths).0)
}

fn slice(row: &[char], (start, end): (usize, usize)) -> String {
    row[start..end].iter().collect()
}

fn bracket_cols(row: &[char]) -> Vec<usize> {
    row.iter()
        .enumerate()
        .filter_map(|(i, c)| (*c == '[').then_some(i))
        .collect()
}

/// The 5h cell's text for a row whose dash sits on the reading rail: the `%`
/// of `max`'s 5h reading, the first `%` in its row.
fn dash_on_rail(max: &[char], (start, end): (usize, usize)) -> String {
    let pct = max
        .iter()
        .position(|c| *c == '%')
        .expect("fixture control: max draws its 5h reading");
    cell(&format!("{NO_DATA:>w$}", w = pct + 1 - start), end - start)
}

/// A plan with no 5h limit reads `no limit` from the 5h cell's first column,
/// where another row's bar draws `[`, and the row pad fills the rest of the
/// cell, so the 7d bar starts where it does on a row with a 5h bar. An
/// account with no 5h reading keeps the dash on the reading rail. Pinned at
/// a laid-out width and a filled wide one.
#[test]
fn a_plan_with_no_five_hour_limit_reads_no_limit_in_the_five_hour_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let (app, readings) = no_five_hour_limit_app(false);
    for w in [124, 200] {
        let (rows, five) = no_five_hour_limit_rows(&app, &readings, w);
        let (ultra, max, unread) = (&rows["ultra"], &rows["max"], &rows["unread"]);
        assert_eq!(
            max[five.0], '[',
            "fixture control: the 5h cell opens where the bar draws at {w}"
        );
        assert_eq!(
            slice(ultra, five),
            cell("no limit", five.1 - five.0),
            "the note opens the 5h cell at {w}"
        );
        assert_eq!(
            bracket_cols(ultra),
            vec![bracket_cols(max)[1]],
            "the no-limit row's 7d bar starts where the bar row's does at {w}"
        );
        assert_eq!(
            slice(unread, five),
            dash_on_rail(max, five),
            "an unread 5h cell keeps its dash on the rail at {w}"
        );
        assert_eq!(
            bracket_cols(unread),
            vec![bracket_cols(max)[1]],
            "the unread row's 7d bar starts where the bar row's does at {w}"
        );
    }
}

/// A 5h cell under the note's 8 cells draws the no-data dash on the reading
/// rail for a no-limit plan, a stored 5h window under the mark included.
#[test]
fn a_no_limit_plan_in_a_narrow_five_hour_cell_draws_the_dash() {
    let _home = crate::testutil::HomeSandbox::new();
    for stored_five in [false, true] {
        let (app, readings) = no_five_hour_limit_app(stored_five);
        let w = 40;
        let (rows, five) = no_five_hour_limit_rows(&app, &readings, w);
        assert!(
            five.1 - five.0 < 8,
            "fixture control: a {w}-column pane's 5h cell is under 8 cells"
        );
        assert_eq!(
            slice(&rows["ultra"], five),
            dash_on_rail(&rows["max"], five),
            "a narrow no-limit cell draws the dash (stored 5h window: {stored_five})"
        );
    }
}

/// The mark alone decides the cell, as on the Usage tab: a reading holding
/// both a 5h window and the mark reads `no limit`, the hidden window moves no
/// other row's reading, and a reading without the mark keeps its bar.
#[test]
fn a_no_limit_mark_hides_a_stored_five_hour_window() {
    let _home = crate::testutil::HomeSandbox::new();
    let (plain_app, plain_readings) = no_five_hour_limit_app(false);
    let (app, readings) = no_five_hour_limit_app(true);
    for w in [124, 200] {
        let (rows, five) = no_five_hour_limit_rows(&app, &readings, w);
        let (plain_rows, plain_five) = no_five_hour_limit_rows(&plain_app, &plain_readings, w);
        assert_eq!(
            slice(&rows["ultra"], five),
            cell("no limit", five.1 - five.0),
            "the mark outranks a stored 5h window at {w}"
        );
        assert_eq!(
            slice(&rows["max"], five),
            slice(&plain_rows["max"], plain_five),
            "the hidden window leaves the bar row's 5h cell as it is at {w}"
        );
        assert_eq!(
            rows["max"][five.0], '[',
            "a reading without the mark keeps its bar at {w}"
        );
    }
}

/// A hybrid profile (a claude OAuth pair beside a provider endpoint) with a
/// reading shows the chip: the chip reads the same file the leg wrote, the
/// same predicate the pane now uses, never a profile-kind filter.
#[test]
fn a_hybrid_profile_with_a_reading_shows_the_reset_chip() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_claude_limit_resets(
        "hy1",
        2,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );
    let (mut p, r) = profile("hy1", 80.0, 40.0, 3600);
    p.base_url = Some("https://api.deepseek.com".to_string());
    p.api_key = Some("sk-hybrid".to_string());
    p.credentials = Some(crate::testutil::oauth_pair("hy1"));
    let (config, readings) = config_with(vec![(p, r)], Some("hy1"), vec![]);
    let app = App::new(config);
    let rows = band_rows(&app, &readings, 120, 12);
    assert!(
        rows.iter()
            .any(|row| row.contains("hy1") && row.contains("↺ 2")),
        "the hybrid's chip renders whole: {rows:?}"
    );
}

/// The claude chip rides the shared charge/shed slot: at the width where the
/// codex chip sheds whole (below the name floor) the claude chip sheds whole
/// too — the row carries no partial chip.
#[test]
fn a_claude_reset_chip_sheds_whole_where_the_codex_chip_sheds() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_claude_limit_resets(
        "lr3c",
        2,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );
    let (config, readings) =
        config_with(vec![polled("lr3c", 80.0, 40.0, 3600)], Some("lr3c"), vec![]);
    let app = App::new(config);

    // Wide: the chip renders whole.
    let rows = band_rows(&app, &readings, 120, 12);
    assert!(
        rows.iter()
            .any(|row| row.contains("lr3c") && row.contains("↺ 2")),
        "the chip renders whole at a wide pane: {rows:?}"
    );

    // Below the name floor (inner 30, the codex shed's width): the shared
    // slot is shed, so the row draws no chip at all — never a clipped one.
    let narrow = clock_widths(30, &app, &readings);
    assert_eq!(
        narrow.chip_w, 0,
        "the shared slot is shed below the name floor"
    );
    let line = render_overview_row(&app, 0, &narrow, false, false, &readings);
    assert!(
        !line_text(&line).contains('↺'),
        "no clipped chip on the row: {}",
        line_text(&line)
    );
}

// ── the restore + never-shrink fill past the layout width ─────────────────

/// Builds the 22-cell-name fixture in `display` mode: a 22-cell claude name,
/// a fresh t/s figure and both windows reset (the 5h one hour out, the 7d
/// three days five hours out). With `chip`, one codex row banks `↺ 12`.
fn both22_app(display: Option<ResetDisplay>, chip: bool) -> App {
    let name = "abcdefghijklmnopqrstuv";
    let (p, mut r) = profile(name, 95.0, 42.0, 3600);
    r.usage.get_mut(name).unwrap().seven_day = Some(UsageWindow {
        utilization: 30.0,
        resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
    });
    let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
    config.state.reset_display = display;
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    if chip {
        app.codex_rows = vec![CodexRow {
            name: crate::profile::ProfileName::from("cx1"),
            active: false,
            broken: false,
            plan: Some("pro".to_string()),
            five_hour: None,
            seven_day: None,
            resets: Some(12),
            fetched_at: None,
        }];
    }
    app
}

/// A fixture whose 7d column the 122-cell layout drops: a codex 7d reading
/// of 33 cells (a utilization of 1e32 printed whole) overflows the 7d
/// tiers, so the column sheds and the 5h bar draws alone.
fn dropped_seven_app(display: Option<ResetDisplay>) -> App {
    let name = "abcdefghijklmnopqrstuv";
    let (p, mut r) = profile(name, 95.0, 42.0, 3600);
    r.usage.get_mut(name).unwrap().seven_day = Some(UsageWindow {
        utilization: 30.0,
        resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
    });
    let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
    config.state.reset_display = display;
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app.codex_rows = vec![CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: Some(UsageWindow {
            utilization: 1e32,
            resets_at: None,
        }),
        resets: None,
        fetched_at: None,
    }];
    app
}

/// The charge-order fixture: the both-mode 22-cell-name shape with an
/// overdue 5h reset (its suffix reads the time-independent ` (now)`) and a
/// banked codex chip, so the 126-column frame keeps its stamps and its chip
/// while the run clock only moves the 7d suffix's digits.
fn chip_order_app() -> App {
    let name = "abcdefghijklmnopqrstuv";
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(reset_in(-3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Both);
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app.codex_rows = vec![CodexRow {
        name: crate::profile::ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    app
}

/// The blank runs between consecutive header labels (`account`, `type`,
/// `5h`, `7d`, `live`, `t/s`) the header draws: each label's column padding
/// plus the gap after it, so a run only grows or holds as the panel widens.
/// A dropped column's label is absent and skipped.
fn header_gap_runs(header: &str) -> Vec<usize> {
    let mut runs = Vec::new();
    let mut last_end = None;
    for label in ["account", "type", "5h", "7d", "live", "t/s"] {
        let Some(start) = header.find(label).map(|b| header[..b].chars().count()) else {
            continue;
        };
        if let Some(end) = last_end {
            runs.push(start - end);
        }
        last_end = Some(start + label.chars().count());
    }
    runs
}

/// The reset suffix the row draws in one usage cell, as a cell count: the
/// non-blank tail after the `%` label, bounded by the cell's model width.
fn suffix_cells(row: &str, cell_start: usize, cell_end: usize) -> usize {
    let region: Vec<char> = row
        .chars()
        .skip(cell_start)
        .take(cell_end - cell_start)
        .collect();
    let pct = region.iter().rposition(|&c| c == '%').unwrap_or(0) + 1;
    region[pct..]
        .iter()
        .collect::<String>()
        .trim_end()
        .chars()
        .count()
}

/// A column cell's content: `value` left-padded to `width` cells.
fn cell(value: &str, width: usize) -> String {
    format!("{value:<width$}")
}

/// A column cell's content right-aligned: `value` right-padded to `width`
/// cells.
fn cell_right(value: &str, width: usize) -> String {
    format!("{value:>width$}")
}

/// The char offsets of the two usage cells' content in a rendered row: the
/// 2-cell panel prefix plus the laid-out columns before each cell.
fn cell_spans(widths: &OverviewWidths) -> ((usize, usize), (usize, usize)) {
    let lead = 2
        + 4
        + widths.name
        + widths.gap_before(Gap::Kind)
        + widths.kind
        + widths.gap_before(Gap::Timer)
        + TIMER_SLOT;
    let five = (lead, lead + widths.five_hour);
    let seven = (
        five.1 + widths.gap_before(Gap::SevenDay),
        five.1 + widths.gap_before(Gap::SevenDay) + widths.seven_day,
    );
    (five, seven)
}

/// The row with clock text masked inside the given suffix regions: the
/// countdown keeps its own digits, and everything from the ` · ` separator
/// on (a both-mode suffix's clock half; with no separator the whole suffix
/// is the clock) masks digits to `#` and, when `letters` is set, letters to
/// `x` (the clock's day label). Everything outside the regions stays
/// byte-exact, so the pin covers the whole row except the wall-clock text.
fn mask_clock(row: &str, regions: &[(usize, usize)], letters: bool) -> String {
    let chars: Vec<char> = row.chars().collect();
    let mut out = String::with_capacity(row.len());
    for (i, c) in chars.iter().enumerate() {
        let clock_start = regions
            .iter()
            .filter(|&&(s, e)| (s..e).contains(&i))
            .map(|&(s, e)| {
                chars[s..e]
                    .windows(3)
                    .position(|w| w == [' ', '·', ' '])
                    .map_or(s, |p| s + p + 3)
            })
            .next();
        let masked = match c {
            '0'..='9' if clock_start.is_some_and(|cs| i >= cs) => '#',
            'a'..='z' if letters && clock_start.is_some() => 'x',
            _ => *c,
        };
        out.push(masked);
    }
    out
}

/// The reset-suffix sub-region of each usage cell: from the cell's `%` label
/// to the cell's end, so the mask leaves the label's own digits alone.
fn suffix_regions(row: &str, widths: &OverviewWidths) -> [(usize, usize); 2] {
    let ((_, five_end), (_, seven_end)) = cell_spans(widths);
    let suffix = |cell_end: usize| {
        let head: String = row.chars().take(cell_end).collect();
        let pct = head
            .rfind('%')
            .map(|b| head[..b].chars().count())
            .unwrap_or(cell_end.saturating_sub(1));
        (pct + 1, cell_end)
    };
    [suffix(five_end), suffix(seven_end)]
}

/// Past the 122-cell layout the fill never shrinks anything as the terminal
/// widens by one cell: across every width 127..=300 (127 compared against
/// the exact 126-column frame) the 5h/7d bars, the header's column gaps,
/// the reset-suffix cells and the codex chip never lose a cell, and the
/// live and t/s columns, once shown, stay shown — in relative, clock and
/// both mode. The row spans the list exactly, except while a whole-column
/// restore (the live or t/s column, or a deferred codex chip) waits for the
/// slack to cover its slot: then the split withholds and the row sits
/// short, never exceeding the list and never shrinking a cell. Fixtures:
/// the 22-cell-name fixture with both windows reset and a t/s figure, with
/// and without a banked codex chip; the 8-cell fill fixture; and a fixture
/// whose 7d column the layout drops (its live column drops with it), where
/// the lone 5h bar takes the whole bar third.
#[test]
fn the_fill_never_shrinks_a_bar_gap_stamp_or_chip_as_the_panel_widens() {
    let _home = crate::testutil::HomeSandbox::new();
    for display in [
        ResetDisplay::Relative,
        ResetDisplay::Clock,
        ResetDisplay::Both,
    ] {
        for (label, app) in [
            ("22-cell", both22_app(Some(display), false)),
            ("22-cell + chip", both22_app(Some(display), true)),
            ("8-cell fill", fill_app_mode(Some(display))),
            ("dropped 7d", dropped_seven_app(Some(display))),
        ] {
            let readings = app.readings_snapshot();
            let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
            let mut prev_bars: Option<Vec<usize>> = None;
            let mut prev_runs: Option<Vec<usize>> = None;
            let mut prev_labels: Option<Vec<&'static str>> = None;
            let mut prev_suffixes: Option<Vec<usize>> = None;
            let mut prev_chip = false;
            let mut prev_tps = false;
            let mut prev_live = false;
            for w in [126u16].into_iter().chain(127..=300) {
                let rows = band_rows(&app, &readings, w, 7);
                let widths = if w > 126 {
                    base.filled(usize::from(w) - 4)
                } else {
                    base
                };
                let row_w = widths.row_width() + widths.chip_w;
                if w > 126 {
                    assert!(
                        row_w <= usize::from(w) - 4,
                        "{label} {display:?} stays inside the list at {w}"
                    );
                    // A whole-slot charge waits in this order: live, then t/s,
                    // then the chip. While one is pending the split withholds,
                    // and the row spans once every slot that fits is charged.
                    let withheld = (widths.live_deferred > 0 && widths.live == 0)
                        || (widths.tps_deferred > 0 && widths.tps == 0)
                        || (widths.chip_deferred > 0 && widths.chip_w == 0);
                    assert!(
                        row_w == usize::from(w) - 4 || withheld,
                        "{label} {display:?} spans the list exactly at {w} unless a whole-column restore withholds"
                    );
                } else {
                    assert!(
                        row_w <= 122,
                        "{label} {display:?} stays inside the pane at 126"
                    );
                }
                let claude = rows
                    .iter()
                    .find(|r| r.contains('❯'))
                    .expect("the selected account row renders");
                let bars = bar_runs(claude);
                if let Some(prev) = &prev_bars {
                    assert_eq!(
                        bars.len(),
                        prev.len(),
                        "{label} {display:?} keeps its bars at {w}"
                    );
                    for (b, p) in bars.iter().zip(prev) {
                        assert!(
                            b >= p,
                            "{label} {display:?} bar {b} < {p} at {w} columns: {claude}"
                        );
                    }
                }
                prev_bars = Some(bars);
                let runs = header_gap_runs(&rows[1]);
                let labels: Vec<&str> = ["account", "type", "5h", "7d", "live", "t/s"]
                    .into_iter()
                    .filter(|l| rows[1].contains(l))
                    .collect();
                if let (Some(prev), Some(prev_runs)) = (&prev_labels, &prev_runs) {
                    if labels == *prev {
                        assert_eq!(
                            runs.len(),
                            prev_runs.len(),
                            "{label} {display:?} keeps its gaps at {w}"
                        );
                    } else {
                        // A whole column came back (live, then t/s): it joins
                        // at the row's end, so the gaps before it keep their
                        // slots and only grow; the new gap is appended.
                        assert!(
                            labels.len() > prev.len(),
                            "{label} {display:?} loses a column at {w}: {labels:?} after {prev:?}"
                        );
                        assert!(
                            labels.starts_with(prev.as_slice()),
                            "{label} {display:?} reorders its columns at {w}: {labels:?} after {prev:?}"
                        );
                    }
                    for (r, p) in runs.iter().take(prev_runs.len()).zip(prev_runs) {
                        assert!(
                            r >= p,
                            "{label} {display:?} gap run {r} < {p} at {w} columns: {}",
                            rows[1]
                        );
                    }
                }
                prev_labels = Some(labels);
                prev_runs = Some(runs);
                let tps = rows[1].contains("t/s");
                assert!(
                    !prev_tps || tps,
                    "{label} {display:?} loses the t/s column at {w}"
                );
                assert_eq!(
                    tps,
                    widths.tps > 0,
                    "{label} {display:?} renders the t/s column exactly when the fill restores it at {w}"
                );
                let live = rows[1].contains("live");
                assert!(
                    !prev_live || live,
                    "{label} {display:?} loses the live column at {w}"
                );
                assert_eq!(
                    live,
                    widths.live > 0,
                    "{label} {display:?} renders the live column exactly when the fill restores it at {w}"
                );
                prev_tps = tps;
                prev_live = live;
                let ((five_start, five_end), (seven_start, seven_end)) = cell_spans(&widths);
                let mut suffixes = vec![suffix_cells(claude, five_start, five_end)];
                if widths.seven_day > 0 {
                    suffixes.push(suffix_cells(claude, seven_start, seven_end));
                }
                if let Some(prev) = &prev_suffixes {
                    for (s, p) in suffixes.iter().zip(prev) {
                        assert!(
                            s >= p,
                            "{label} {display:?} stamp cells {s} < {p} at {w} columns: {claude}"
                        );
                    }
                }
                prev_suffixes = Some(suffixes);
                let chip = rows.iter().any(|r| r.contains("↺ 12"));
                assert!(
                    !prev_chip || chip,
                    "{label} {display:?} loses the chip at {w} columns"
                );
                prev_chip = chip;
            }
        }
    }
}

/// The restore order past the 122-cell layout: the first slack cells go to
/// the name the codex chip shrank at the base, only then to the wall-clock
/// stamps. The fixture's 122-cell layout shrinks the name to 16 cells (the
/// chip's gap 2 plus `↺ 12`) and leaves the 7d stamp a 12-cell room against
/// its 16-cell ` (3d 5h · HH:MM)`. At 133 columns the list is 129 wide and
/// the slack 7: name-first restores the name to its uncharged 22 and hands
/// the 7d stamp the one cell left (its room grows 12 -> 13, so the clipped
/// suffix shows one more clock digit); stamps-first would leave the name at
/// 19 and finish the 7d stamp. The whole rows are pinned with the clock
/// digits masked (`#`), the only run-time-dependent text.
#[test]
fn the_restored_cells_charge_the_name_before_the_stamps() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = chip_order_app();
    let readings = app.readings_snapshot();
    let w: u16 = 133;
    let widths = clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(usize::from(w) - 4);
    let rows = band_rows(&app, &readings, w, 7);
    let regions = suffix_regions(&rows[2], &widths);
    let expected_claude = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:14}{:2}{}{:12} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        "[████░░░░░░] 42% (now)",
        "",
        "",
        "[███░░░░░░░] 30% (3d 5h · ##:",
        "",
    );
    assert_eq!(
        mask_clock(&rows[2], &regions, false),
        expected_claude,
        "the claude row restores the name before the 7d stamp at {w} columns"
    );
    let expected_codex = format!(
        "│     {}{:2}{}{:1}{:5}{}{:2}{}{:2}{}{:2}{:4} │",
        cell("cx1", 22),
        "",
        cell("pro", 16),
        "",
        "",
        cell("—", 36),
        "",
        cell("—", 29),
        "",
        "↺ 12",
        "",
        "",
    );
    assert_eq!(
        rows[5], expected_codex,
        "the codex row keeps the chip whole at {w} columns"
    );
}

/// Clock mode restores each stamp's room to the widest suffix the mode can
/// draw before the split, even where the frame's own stamp already fits: at
/// 150 columns the 22-cell-name fixture's 5h column holds the mode's worst
/// 12 cells in 20 already, while the 7d column leaves 12 for a 16-cell worst
/// case, so the fill restores 4 there and then the t/s column the frame cut
/// (its slot: the laid-out gap 2 plus `TPS_W` 4), and the rest splits: slack
/// 24, the stamp 4, the slot 6, and of the 14 left the bars take a third,
/// 4 cells, 2 each (12-cell bars, 38- and 34-cell columns), gaps 10 over the
/// five present slots, two cells each (gaps 4, narrow 3, 4, 4, 4). The 5h
/// window is overdue so its suffix stays the time-independent ` (now)`; the
/// clock text is masked with digits as `#` and letters as `x`.
#[test]
fn clock_mode_restores_the_worst_stamp_before_the_split() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "abcdefghijklmnopqrstuv";
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(reset_in(-3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Clock);
    let mut app = App::new(config);
    for (name, info) in &readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name.clone(), info.clone());
    }
    tps_fixture(&mut app, &[name], 12.0);
    let w: u16 = 150;
    let widths = clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(usize::from(w) - 4);
    let rows = band_rows(&app, &readings, w, 7);
    let regions = suffix_regions(&rows[2], &widths);
    let expected = format!(
        "│ ❯   {}{:4}{}{:3}{}{}{:4}{}{:4}{}{:4}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[█████░░░░░░░] 42% (xxx)", 38),
        "",
        cell("[████░░░░░░░░] 30% (xxx ##:##)", 34),
        "",
        cell("", 4),
        "",
        "  12",
    );
    assert_eq!(
        mask_clock(&rows[2], &regions, true),
        expected,
        "the restored stamp takes its room before the split at {w} columns"
    );
}

/// With the 7d column dropped at the 122-cell layout (a codex 7d reading
/// too wide for the tiers sheds the column, and the live column drops with
/// it), the fill restores the dropped live column whole — its slot, the
/// laid-out gap 8 plus `LIVE_W` 4 — before the split, and the lone 5h bar
/// takes the whole bar third of what is left: at 200 columns the list is
/// 196 wide, the slack 74, the live slot charges 12 first, and the bar
/// grows by 62 / 3 = 20 cells to 30 while the gaps keep the other 42 — the
/// dropped column's bar share joins them. The 200-column frame is pinned
/// against the 126-column one by the bar run and the header's gap runs,
/// which only grow (the live column's gap joins them).
#[test]
fn a_lone_bar_takes_the_whole_third_past_the_layout() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = dropped_seven_app(None);
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.seven_day, 0, "the 122-cell layout drops the 7d column");
    assert_eq!(base.live, 0, "the 122-cell layout drops the live column");
    let base_rows = band_rows(&app, &readings, 126, 7);
    let base_claude = base_rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the selected account row renders");
    assert_eq!(
        bar_runs(base_claude),
        vec![10],
        "the base frame draws the lone 10-cell bar"
    );
    let rows = band_rows(&app, &readings, 200, 7);
    let claude = rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the selected account row renders");
    assert_eq!(
        bar_runs(claude),
        vec![30],
        "the lone 5h bar grows by the whole third of the 62-cell slack left after the live slot at 200 columns"
    );
    let widths = clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(200 - 4);
    assert_eq!(
        widths.row_width() + widths.chip_w,
        196,
        "the filled row still spans the list at 200 columns"
    );
    let base_runs = header_gap_runs(&base_rows[1]);
    let runs = header_gap_runs(&rows[1]);
    assert_eq!(
        runs.len(),
        base_runs.len() + 1,
        "the live column's gap joins the header at 200"
    );
    for (r, p) in runs.iter().take(base_runs.len()).zip(&base_runs) {
        assert!(
            r >= p,
            "the gaps only grow at 200: {runs:?} after {base_runs:?}"
        );
    }
}

/// Past the 122-cell layout the t/s column the 126-column frame cut for the
/// wall-clock stamps' room comes back whole at the first width the slack
/// covers its slot and the 7d stamp's fixed room, before the bars and gaps
/// share anything. The 22-cell-name clock fixture's frame is 122 cells
/// (prefix 4, name 22, kind 16, timer slot 5, 5h 36, 7d 28, live 4, gaps 2
/// with the narrow one at 1); the 5h column already holds the mode's widest
/// stamp (12 cells in 20 of room), while the 7d column leaves 12 for a
/// 16-cell worst case, so the fill restores 4 there first. At 136 columns
/// the list is 132 and the slack 10 — those 4 cells plus the slot's 6 (the
/// laid-out gap 2 and `TPS_W` 4) — so the fill charges both whole, and the
/// row is the 126-column frame with a 32-cell 7d column (4 blank cells after
/// its 12-cell stamp) and the t/s column and its gap: 10-cell bars,
/// laid-out gaps, nothing split. The 5h window is overdue so its suffix
/// stays the time-independent ` (now)`; the clock digits and the 7d day
/// label are masked (`#` / `x`), the only run-time-dependent text.
#[test]
fn the_speed_column_returns_whole_at_the_first_width_the_slack_covers_it() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "abcdefghijklmnopqrstuv";
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(reset_in(-3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Clock);
    let mut app = App::new(config);
    for (name, info) in &readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name.clone(), info.clone());
    }
    tps_fixture(&mut app, &[name], 12.0);
    let w: u16 = 136;
    let widths = clock_widths(OVERVIEW_MAX_W, &app, &readings).filled(usize::from(w) - 4);
    assert_eq!(
        widths.tps, 4,
        "the fill restores the whole t/s column at {w} columns"
    );
    assert_eq!(
        widths.five_bar_grow, 0,
        "the slot takes the whole slack, so no bar cell grows at {w}"
    );
    assert_eq!(widths.seven_bar_grow, 0, "no 7d bar cell grows at {w}");
    assert_eq!(
        widths.row_width() + widths.chip_w,
        usize::from(w) - 4,
        "the restored row spans the list at {w}"
    );
    let rows = band_rows(&app, &readings, w, 7);
    let expected_header = format!(
        "│     {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{} │",
        cell("account", 22),
        "",
        cell("type", 16),
        "",
        "     ",
        cell("5h", 36),
        "",
        cell("7d", 32),
        "",
        cell("live", 4),
        "",
        cell("t/s", 4),
    );
    assert_eq!(
        rows[1], expected_header,
        "the header gains the t/s column at {w} columns"
    );
    let regions = suffix_regions(&rows[2], &widths);
    let expected = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[████░░░░░░] 42% (xxx)", 36),
        "",
        cell("[███░░░░░░░] 30% (xxx ##:##)", 32),
        "",
        cell("", 4),
        "",
        cell("  12", 4),
    );
    assert_eq!(
        mask_clock(&rows[2], &regions, true),
        expected,
        "the account row gains the t/s cell whole at {w} columns"
    );
}

// ── the fill's restore order and bar gates ──────────────────────────────

/// The deferred-chip order fixture: the both-mode 22-cell-name shape with both
/// windows reset and a codex row banking a 19-digit reset, so the chip's slot
/// (the laid-out gap 2 plus 21 cells of `↺ N`) cannot fit the 122-cell frame
/// and waits.
fn chip19_app() -> App {
    let name = "abcdefghijklmnopqrstuv";
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Both);
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(1_000_000_000_000_000_000),
        fetched_at: None,
    }];
    app
}

/// Past the 122-cell layout the stamp rooms restore before the codex chip's
/// slot, so the chip is the last thing the slack buys: the 122-cell frame is
/// 122 cells (name 22, kind 16, 5h 36, 7d 28, live 4, t/s 0, gaps 2), with
/// 6 cells needed to finish the 7d stamp's fixed 18-cell room (12 at the
/// frame), then the t/s column's 6-cell slot (the laid-out gap 2 plus `TPS_W`
/// 4), then the chip's 23-cell slot (gap 2 plus the 19-digit `↺ N`). At 158
/// columns (list 154, slack 32) the stamp and t/s have taken 12 of it and
/// the chip still waits for 23, so the rows end 20 cells inside the border;
/// the chip draws from 161 columns, the first width the slack covers all 35
/// cells. The clock text is masked (`#`), the only run-time-dependent text.
#[test]
fn the_stamp_rooms_restore_before_the_deferred_chip() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = chip19_app();
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.row_width(), 122, "the 122-cell frame");
    assert_eq!(base.chip_deferred, 23, "the chip's 23-cell slot");
    assert_eq!(
        base.seven_restore, 6,
        "the mode's 18-cell worst suffix needs six past the frame's twelve"
    );
    assert_eq!(base.tps_deferred, 6, "the t/s column's slot");
    for w in 127u16..=160 {
        let rows = accounts_rows(&app, w, 7);
        assert!(
            !rows.iter().any(|r| r.contains('↺')),
            "the chip waits at {w} columns"
        );
    }
    let w: u16 = 158;
    let widths = base.filled(usize::from(w) - 4);
    assert_eq!(widths.chip_w, 0, "the chip takes nothing at {w}");
    assert_eq!(widths.seven_day, 34, "the 7d stamp takes its six at {w}");
    assert_eq!(widths.tps, 4, "the t/s column is back at {w}");
    assert_eq!(
        widths.row_width(),
        134,
        "the row ends the chip's slot short at {w}"
    );
    let rows = accounts_rows(&app, w, 7);
    let expected_header = format!(
        "│     {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{}{} │",
        cell("account", 22),
        "",
        cell("type", 16),
        "",
        "     ",
        cell("5h", 36),
        "",
        cell("7d", 34),
        "",
        cell("live", 4),
        "",
        cell("t/s", 4),
        " ".repeat(20),
    );
    assert_eq!(rows[1], expected_header, "the header at {w} columns");
    let regions = suffix_regions(&rows[2], &widths);
    let expected_claude = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[████░░░░░░] 42% (1h 0m · ##:##)", 36),
        "",
        cell("[███░░░░░░░] 30% (3d 5h · ##:##)", 34),
        "",
        cell("", 4),
        "",
        cell("  12", 4),
        " ".repeat(20),
    );
    assert_eq!(
        mask_clock(&rows[2], &regions, false),
        expected_claude,
        "the claude row at {w} columns"
    );
    let expected_codex = format!(
        "│     {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{}{} │",
        cell("cx1", 22),
        "",
        cell("pro", 16),
        "",
        "     ",
        cell("—", 36),
        "",
        cell("—", 34),
        "",
        cell("", 4),
        "",
        cell("", 4),
        " ".repeat(20),
    );
    assert_eq!(rows[5], expected_codex, "the codex row at {w} columns");
    let rows = accounts_rows(&app, 161, 7);
    let expected_codex = format!(
        "│     {}{:2}{}{:1}{}{}{:2}{}{:2}{}{:2}{}{:2}{} │",
        cell("cx1", 22),
        "",
        cell("pro", 16),
        "",
        "     ",
        cell("—", 36),
        "",
        cell("—", 34),
        "",
        "↺ 1000000000000000000",
        "",
        cell("", 4),
        "",
        cell("", 4),
    );
    assert_eq!(
        rows[5], expected_codex,
        "the codex row carries the chip at 161 columns"
    );
}

/// The live-before-t/s fixture: a clock-mode 22-cell name with both windows
/// reset days out (the 5h three days, the 7d three days five hours; a stamp
/// whose day label does not depend on the hour the test runs) and a codex row
/// whose readings size the stamp columns wide enough that the 122-cell frame
/// drops both the live and the t/s column (a 12-cell `12345678901%` label and
/// a 9-cell `12345678%`).
fn no_live_or_tps_app() -> App {
    let name = "abcdefghijklmnopqrstuv";
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3 * 86_400)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Clock);
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: None,
        five_hour: Some(UsageWindow {
            utilization: 12_345_678_901.0,
            resets_at: None,
        }),
        seven_day: Some(UsageWindow {
            utilization: 12_345_678.0,
            resets_at: None,
        }),
        resets: None,
        fetched_at: None,
    }];
    app
}

/// The live column the 122-cell frame dropped comes back before the t/s
/// column: at the frame both slots are 6 cells (the laid-out gap 2 plus
/// `LIVE_W` / `TPS_W` 4), so at 132 columns (list 128, slack 6) the live slot
/// takes the whole slack, the split withholds the 6 cells the t/s slot still
/// needs, and the header and every row end with the blank `live` cell; at 138
/// columns the slack covers both. The frame is 122 cells: name 22, kind 16,
/// 5h 38, 7d 32, live 0, t/s 0, gaps 2. The clock text is masked (digits to
/// `#`, day labels to `x`), the only run-time-dependent text.
#[test]
fn the_fill_restores_the_live_column_before_the_speed_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = no_live_or_tps_app();
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.row_width(), 122, "the 122-cell frame");
    assert_eq!(base.live, 0, "the frame drops the live column");
    assert_eq!(base.tps, 0, "the frame drops the t/s column");
    assert_eq!(
        (base.live_deferred, base.tps_deferred),
        (6, 6),
        "both slots are the laid-out gap 2 plus four cells"
    );
    let w: u16 = 132;
    let widths = base.filled(usize::from(w) - 4);
    assert_eq!(
        (widths.live, widths.tps),
        (4, 0),
        "the slack covers the live slot only at {w}"
    );
    assert_eq!(widths.row_width(), 128, "the row spans the list at {w}");
    let rows = accounts_rows(&app, w, 7);
    let expected_header = format!(
        "│     {}{:2}{}{:1}{}{}{:2}{}{:2}{} │",
        cell("account", 22),
        "",
        cell("type", 16),
        "",
        "     ",
        cell("5h", 38),
        "",
        cell("7d", 32),
        "",
        cell("live", 4),
    );
    assert_eq!(rows[1], expected_header, "the header at {w} columns");
    let regions = suffix_regions(&rows[2], &widths);
    let expected_claude = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:2}{}{:2}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[████░░░░░░] 42% (xxx ##:##)", 38),
        "",
        cell("[███░░░░░░░] 30% (xxx ##:##)", 32),
        "",
        cell("", 4),
    );
    assert_eq!(
        mask_clock(&rows[2], &regions, true),
        expected_claude,
        "the claude row at {w} columns"
    );
    for w in 133u16..=137 {
        let rows = accounts_rows(&app, w, 7);
        assert!(
            rows[1].contains("live") && !rows[1].contains("t/s"),
            "the t/s column waits at {w} columns"
        );
    }
    let widths = base.filled(134);
    assert_eq!(
        (widths.live, widths.tps),
        (4, 4),
        "both columns are back at 138 columns"
    );
}

/// The bare-7d-tier fixture: a clock-mode 22-cell name with a 5h reset three
/// days out (a stamp whose day label does not depend on the hour the test
/// runs), a passed 7d reset, and a codex 5h reading whose 24-cell label
/// widens the 5h column, so the tier ladder sheds the 7d column down to its
/// 18-cell bare bar tier.
fn bare_seven_tier_app() -> App {
    let name = "abcdefghijklmnopqrstuv";
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3 * 86_400)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(reset_in(-3600)),
        }),
        ..UsageInfo::default()
    };
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = Some(ResetDisplay::Clock);
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: None,
        five_hour: Some(UsageWindow {
            utilization: 1.2e22,
            resets_at: None,
        }),
        seven_day: None,
        resets: None,
        fetched_at: None,
    }];
    app
}

/// A passed reset's ` (now)` suffix draws as soon as the fill restores its
/// room, below the whole-countdown gate too: at the 122-cell layout the 7d
/// column's bare bar tier leaves 2 cells past its 13-cell bar block and
/// 3-cell `30%`, while the mode's widest stamp (a 16-cell date-qualified
/// clock) needs 14 more. At 130 columns (list 126, slack 4) four of them
/// land and the 6-cell ` (now)` is whole; the laid-out 126-column frame
/// draws none. The 5h clock text is masked (digits to `#`, its day label to
/// `x`), the only run-time-dependent text.
#[test]
fn a_passed_reset_draws_once_the_fill_restores_its_room() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = bare_seven_tier_app();
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.row_width(), 122, "the 122-cell frame");
    assert_eq!(base.seven_day, 18, "the 7d column's bare bar tier");
    assert_eq!(
        base.seven_restore, 14,
        "the mode's 16-cell worst stamp needs fourteen past the frame's two"
    );
    let base_rows = accounts_rows(&app, 126, 7);
    assert!(
        !base_rows[2].contains("(now)"),
        "the laid-out frame draws no suffix below the whole-countdown gate"
    );
    let w: u16 = 130;
    let widths = base.filled(usize::from(w) - 4);
    assert_eq!(
        widths.seven_day, 22,
        "the four slack cells reach the 7d column at {w}"
    );
    assert_eq!(widths.row_width(), 126, "the row spans the list at {w}");
    let rows = accounts_rows(&app, w, 7);
    let regions = suffix_regions(&rows[2], &widths);
    let expected_claude = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:2}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[████░░░░░░] 42% (xxx ##:##)", 52),
        "",
        cell("[███░░░░░░░] 30% (now)", 22),
    );
    assert_eq!(
        mask_clock(&rows[2], &[regions[0]], true),
        expected_claude,
        "the passed reset draws at {w} columns"
    );
}

/// A usage column whose widest reading leaves no room for the bar block
/// takes no share of the extra width past the 122-cell layout: with a codex
/// 5h reading of 1e88 the 5h column is 89 cells at the 122-cell frame (the
/// bare-reading tier sized for the 89-cell label) and the claude row keeps
/// the 10-cell bar it drew there; every slack cell goes to the column gaps.
/// At 200 columns the list is 196 wide and the slack past the frame's 118-cell
/// row 78: the live column the frame dropped takes its 9-cell slot (gap 5
/// plus `LIVE_W` 4) and the other 69 spread over the three present gaps, 23
/// each.
#[test]
fn a_usage_column_at_its_bare_reading_takes_no_bar_share() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "ax-main-";
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3600)),
        }),
        ..UsageInfo::default()
    };
    let (config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: None,
        five_hour: Some(UsageWindow {
            utilization: 1e88,
            resets_at: None,
        }),
        seven_day: None,
        resets: None,
        fetched_at: None,
    }];
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.row_width(), 118, "the frame's 118-cell row");
    let widest = base
        .claude_labels
        .five
        .max(base.codex_labels.five)
        .max(base.pool_labels.five);
    assert!(
        !bar_fits(base.five_hour, widest),
        "the 5h column cannot hold its bar beside the {widest}-cell reading"
    );
    assert!(
        !base.five_bar,
        "a column whose widest reading leaves no room for the bar block takes no share"
    );
    let filled = base.filled(196);
    assert_eq!(
        filled.five_bar_grow, 0,
        "no bar cell grows where the widest reading leaves no room for the bar block"
    );
    assert_eq!(
        filled.seven_bar_grow, 0,
        "the dropped 7d column takes no share"
    );
    assert_eq!(
        filled.row_width() + filled.chip_w,
        196,
        "the filled row spans the list"
    );
    assert_eq!(
        filled.gap_extra.iter().sum::<usize>(),
        69,
        "the whole slack past the live slot goes to the gaps"
    );
    let base_rows = accounts_rows(&app, 126, 7);
    let base_claude = base_rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the selected account row renders");
    assert_eq!(
        bar_runs(base_claude),
        vec![10],
        "the frame draws the claude row's 10-cell bar"
    );
    let rows = accounts_rows(&app, 200, 7);
    let claude = rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the selected account row renders");
    assert_eq!(
        bar_runs(claude),
        vec![10],
        "the bar keeps the cells the frame drew at 200 columns"
    );
}

// ── the claude chip rides the shared slot past the layout width ──────────

/// The 22-cell-name fixture in `display` mode whose only chip is a claude
/// row's banked `↺ 2`: both windows reset (the 5h one hour out, the 7d
/// three days five hours out) and a fresh t/s figure. No codex rows, so the
/// shared chip slot is charged, deferred and restored from the claude chip
/// alone.
fn claude_chip_app(display: Option<ResetDisplay>) -> App {
    let name = "abcdefghijklmnopqrstuv";
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = display;
    crate::testutil::write_claude_limit_resets(
        name,
        2,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app
}

/// [`claude_chip_app`] with the widest claude chip a `limit-reset` count can
/// bank (`↺ 4294967295`, the `u32` ceiling, 12 cells) and a codex row banking
/// `↺ 12` (4 cells): the shared slot takes the widest text across both kinds,
/// so both chips ride the one slot and neither can clip the other's row.
fn mixed_chip_app(display: Option<ResetDisplay>) -> App {
    let name = "abcdefghijklmnopqrstuv";
    let usage = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 42.0,
            resets_at: Some(countdown_reset_in(3600)),
        }),
        seven_day: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(3 * 86_400 + 5 * 3600)),
        }),
        ..UsageInfo::default()
    };
    let (profile, _) = profile(name, 95.0, 42.0, 3600);
    let (mut config, readings) = config_with(
        vec![(
            profile,
            snap_with_usage(ReadingsSnapshot::default(), name, usage),
        )],
        None,
        vec![],
    );
    config.state.reset_display = display;
    crate::testutil::write_claude_limit_resets(
        name,
        u32::MAX,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );
    let mut app = App::new(config);
    for (name, info) in readings.usage {
        app.usage_store
            .lock()
            .expect("usage store")
            .insert(name, info);
    }
    tps_fixture(&mut app, &[name], 12.0);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: Some(12),
        fetched_at: None,
    }];
    app
}

/// [`mixed_chip_app`] in both mode with the codex chip banking a 19-digit
/// count (21 cells), so the shared slot is the 23-cell shape the 122-cell
/// frame cannot fit: it sheds whole and the fill restores it, the claude
/// chip (12 cells) riding the slot the codex chip sizes.
fn deferred_claude_chip_app() -> App {
    let mut app = mixed_chip_app(Some(ResetDisplay::Both));
    app.codex_rows[0].resets = Some(1_000_000_000_000_000_000);
    app
}

/// A claude row's `↺ 2` chip draws whole at and below the layout width and
/// stays whole once the fill runs. At 123 columns (list 119) the laid-out
/// charge takes the chip's 5-cell slot (gap 2 + `↺ 2`) from the name
/// (22 -> 19); at 126 columns (list 122) the frame holds the chip's slot
/// whole (name 22, slot 5 = gap 2 + chip 3, row 122); at 127 columns (list
/// 123) the first slack cell widens the kind gap (2 -> 3) and the chip keeps
/// its place behind the 7d column; at 200 columns (list 196) the slack is
/// 74: the bars grow 12 cells each (their 10-cell rail to 22) and the five
/// gaps 10 each, and the chip still draws whole. The deferred shape (a
/// 23-cell shared slot the frame sheds) restores the claude chip from 161
/// columns, the first width the slack covers the slot after the 7d stamp's
/// fixed 6 cells and the t/s column's 6; the claude row's 12-cell chip then
/// rides the slot the 19-digit codex chip sizes, 9 cells of it blank.
#[test]
fn a_claude_chip_draws_whole_from_the_laid_out_width_through_the_fill() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = claude_chip_app(None);
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.chip_w, 5, "the laid-out slot: gap 2 plus `↺ 2`");
    assert_eq!(
        base.row_width() + base.chip_w,
        122,
        "the 122-cell frame holds the chip's slot"
    );
    for (
        w,
        name,
        kind_gap,
        timer_gap,
        five_w,
        five_cell,
        seven_gap,
        seven_w,
        seven_cell,
        live_gap,
        tps_gap,
    ) in [
        (
            123u16,
            "abcdefghijklmnopqr…",
            2,
            1,
            26,
            "[████░░░░░░] 42% (1h 0m)",
            2,
            27,
            "[███░░░░░░░] 30% (3d 5h)",
            2,
            2,
        ),
        (
            126,
            "abcdefghijklmnopqrstuv",
            2,
            1,
            26,
            "[████░░░░░░] 42% (1h 0m)",
            2,
            27,
            "[███░░░░░░░] 30% (3d 5h)",
            2,
            2,
        ),
        (
            127,
            "abcdefghijklmnopqrstuv",
            3,
            1,
            26,
            "[████░░░░░░] 42% (1h 0m)",
            2,
            27,
            "[███░░░░░░░] 30% (3d 5h)",
            2,
            2,
        ),
        (
            200,
            "abcdefghijklmnopqrstuv",
            12,
            11,
            38,
            "[█████████░░░░░░░░░░░░░] 42% (1h 0m)",
            12,
            39,
            "[███████░░░░░░░░░░░░░░░] 30% (3d 5h)",
            12,
            12,
        ),
    ] {
        let rows = band_rows(&app, &readings, w, 7);
        let claude = rows
            .iter()
            .find(|r| r.contains('❯'))
            .expect("the account row renders");
        let expected = format!(
            "│ ❯   {}{}{}{}{}{}{}{}{}{}{}{}{}{} │",
            name,
            " ".repeat(kind_gap),
            cell("—", 16),
            " ".repeat(timer_gap),
            "   ⋯ ",
            cell(five_cell, five_w),
            " ".repeat(seven_gap),
            cell(seven_cell, seven_w),
            "  ",
            "↺ 2",
            " ".repeat(live_gap),
            cell("", 4),
            " ".repeat(tps_gap),
            cell("  12", 4),
        );
        assert_eq!(claude, &expected, "the chip draws whole at {w} columns");
    }

    let app = deferred_claude_chip_app();
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.chip_w, 0, "the 23-cell slot sheds whole at the frame");
    assert_eq!(
        base.chip_deferred, 23,
        "the shared slot waits: gap 2 plus the 19-digit codex chip"
    );
    let rows = band_rows(&app, &readings, 161, 7);
    let claude = rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the account row renders");
    let widths = base.filled(usize::from(161u16) - 4);
    let regions = suffix_regions(claude, &widths);
    let expected = format!(
        "│ ❯   {}{:2}{}{:1}{}{}{:2}{}{:2}{}{}{:2}{}{:2}{} │",
        "abcdefghijklmnopqrstuv",
        "",
        cell("—", 16),
        "",
        "   ⋯ ",
        cell("[████░░░░░░] 42% (1h 0m · ##:##)", 36),
        "",
        cell("[███░░░░░░░] 30% (3d 5h · ##:##)", 34),
        "",
        "↺ 4294967295",
        " ".repeat(9),
        "",
        cell("", 4),
        "",
        cell("  12", 4),
    );
    assert_eq!(
        mask_clock(claude, &regions, false),
        expected,
        "the claude chip restores whole at 161 columns (its 12 cells ride the 23-cell slot, 9 cells of it blank)"
    );
    let rows = band_rows(&app, &readings, 200, 7);
    let claude = rows
        .iter()
        .find(|r| r.contains('❯'))
        .expect("the account row renders");
    assert!(
        claude.contains("↺ 4294967295 "),
        "the restored chip stays whole at 200 columns: {claude}"
    );
}

/// The never-shrink sweep over rosters whose chip sits on a claude row: the
/// claude-only fixture (`↺ 2`, a 5-cell slot) and the mixed fixture (a
/// 12-cell claude chip and a 4-cell codex chip sharing one slot). The shared
/// slot charges the widest text across both kinds, and as the panel widens
/// 127..=300 no bar, gap, stamp or chip ever shrinks, and every drawn chip
/// renders whole — never clipped by a slot sized for the other kind.
#[test]
fn the_fill_never_shrinks_a_claude_chip_or_the_shared_chip_slot_as_the_panel_widens() {
    let _home = crate::testutil::HomeSandbox::new();
    for display in [
        ResetDisplay::Relative,
        ResetDisplay::Clock,
        ResetDisplay::Both,
    ] {
        for (label, app, claude_chip, codex_chip, slot) in [
            (
                "claude chip",
                claude_chip_app(Some(display)),
                Some("↺ 2"),
                None,
                5,
            ),
            (
                "shared slot",
                mixed_chip_app(Some(display)),
                Some("↺ 4294967295"),
                Some("↺ 12"),
                14,
            ),
        ] {
            let readings = app.readings_snapshot();
            let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
            assert_eq!(
                base.chip_w, slot,
                "{label} {display:?} charges the widest chip text at the frame"
            );
            let mut prev_bars: Option<Vec<usize>> = None;
            let mut prev_runs: Option<Vec<usize>> = None;
            let mut prev_labels: Option<Vec<&'static str>> = None;
            let mut prev_suffixes: Option<Vec<usize>> = None;
            let mut prev_claude_chip = false;
            let mut prev_codex_chip = false;
            let mut prev_tps = false;
            let mut prev_live = false;
            for w in [126u16].into_iter().chain(127..=300) {
                let rows = band_rows(&app, &readings, w, 7);
                let widths = if w > 126 {
                    base.filled(usize::from(w) - 4)
                } else {
                    base
                };
                let row_w = widths.row_width() + widths.chip_w;
                if w > 126 {
                    assert!(
                        row_w <= usize::from(w) - 4,
                        "{label} {display:?} stays inside the list at {w}"
                    );
                    let withheld = (widths.live_deferred > 0 && widths.live == 0)
                        || (widths.tps_deferred > 0 && widths.tps == 0)
                        || (widths.chip_deferred > 0 && widths.chip_w == 0);
                    assert!(
                        row_w == usize::from(w) - 4 || withheld,
                        "{label} {display:?} spans the list exactly at {w} unless a whole-column restore withholds"
                    );
                } else {
                    assert!(
                        row_w <= 122,
                        "{label} {display:?} stays inside the pane at 126"
                    );
                }
                let claude = rows
                    .iter()
                    .find(|r| r.contains('❯'))
                    .expect("the selected account row renders");
                let bars = bar_runs(claude);
                if let Some(prev) = &prev_bars {
                    assert_eq!(
                        bars.len(),
                        prev.len(),
                        "{label} {display:?} keeps its bars at {w}"
                    );
                    for (b, p) in bars.iter().zip(prev) {
                        assert!(
                            b >= p,
                            "{label} {display:?} bar {b} < {p} at {w} columns: {claude}"
                        );
                    }
                }
                prev_bars = Some(bars);
                let runs = header_gap_runs(&rows[1]);
                let labels: Vec<&str> = ["account", "type", "5h", "7d", "live", "t/s"]
                    .into_iter()
                    .filter(|l| rows[1].contains(l))
                    .collect();
                if let (Some(prev), Some(prev_runs)) = (&prev_labels, &prev_runs) {
                    if labels == *prev {
                        assert_eq!(
                            runs.len(),
                            prev_runs.len(),
                            "{label} {display:?} keeps its gaps at {w}"
                        );
                    } else {
                        assert!(
                            labels.len() > prev.len(),
                            "{label} {display:?} loses a column at {w}: {labels:?} after {prev:?}"
                        );
                        assert!(
                            labels.starts_with(prev.as_slice()),
                            "{label} {display:?} reorders its columns at {w}: {labels:?} after {prev:?}"
                        );
                    }
                    for (r, p) in runs.iter().take(prev_runs.len()).zip(prev_runs) {
                        assert!(
                            r >= p,
                            "{label} {display:?} gap run {r} < {p} at {w} columns: {}",
                            rows[1]
                        );
                    }
                }
                prev_labels = Some(labels);
                prev_runs = Some(runs);
                let tps = rows[1].contains("t/s");
                assert!(
                    !prev_tps || tps,
                    "{label} {display:?} loses the t/s column at {w}"
                );
                assert_eq!(
                    tps,
                    widths.tps > 0,
                    "{label} {display:?} renders the t/s column exactly when the fill restores it at {w}"
                );
                let live = rows[1].contains("live");
                assert!(
                    !prev_live || live,
                    "{label} {display:?} loses the live column at {w}"
                );
                assert_eq!(
                    live,
                    widths.live > 0,
                    "{label} {display:?} renders the live column exactly when the fill restores it at {w}"
                );
                prev_tps = tps;
                prev_live = live;
                let ((five_start, five_end), (seven_start, seven_end)) = cell_spans(&widths);
                let mut suffixes = vec![suffix_cells(claude, five_start, five_end)];
                if widths.seven_day > 0 {
                    suffixes.push(suffix_cells(claude, seven_start, seven_end));
                }
                if let Some(prev) = &prev_suffixes {
                    for (s, p) in suffixes.iter().zip(prev) {
                        assert!(
                            s >= p,
                            "{label} {display:?} stamp cells {s} < {p} at {w} columns: {claude}"
                        );
                    }
                }
                prev_suffixes = Some(suffixes);
                let claude_chip_shown =
                    claude_chip.is_some_and(|chip| claude.contains(&format!("{chip} ")));
                assert!(
                    !prev_claude_chip || claude_chip_shown,
                    "{label} {display:?} loses the claude chip at {w} columns: {claude}"
                );
                assert_eq!(
                    claude_chip_shown,
                    widths.chip_w > 0,
                    "{label} {display:?} renders the claude chip whole exactly when the slot is charged at {w}"
                );
                prev_claude_chip = claude_chip_shown;
                if let Some(chip) = codex_chip {
                    let codex = rows
                        .iter()
                        .find(|r| r.contains("cx1"))
                        .expect("the codex row renders");
                    let codex_chip_shown = codex.contains(&format!("{chip} "));
                    assert!(
                        !prev_codex_chip || codex_chip_shown,
                        "{label} {display:?} loses the codex chip at {w} columns: {codex}"
                    );
                    assert_eq!(
                        codex_chip_shown,
                        widths.chip_w > 0,
                        "{label} {display:?} renders the codex chip whole exactly when the slot is charged at {w}"
                    );
                    prev_codex_chip = codex_chip_shown;
                }
            }
        }
    }
}

/// The restore order on a claude-chip fixture whose claude chip is the
/// widest text in the shared slot: the 122-cell frame already draws the
/// 14-cell slot whole (gap 2 plus the 12-cell `↺ 4294967295`), charging the
/// name down to 8, and past the layout the name regains its cells first,
/// then the wall-clock stamp's fixed room, then the t/s column's slot, and
/// only then does the split grow the bars and gaps — the chip stays whole
/// throughout. At 144 columns (list 140, slack 18) the name has its 14
/// cells back and four of the 7d stamp's six (the mode's worst 18-cell
/// suffix against the frame's 12-cell room), while the t/s column still
/// waits; at 151 columns (list 147, slack 25) the stamp's six are back and
/// the t/s slot still waits for its 6; at 152 (slack 26) the t/s column is
/// back, and at 153 the split begins (kind gap 2 -> 3). The clock text is
/// masked (`#`), the only run-time-dependent text.
#[test]
fn the_restore_order_keeps_a_claude_chip_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = mixed_chip_app(Some(ResetDisplay::Both));
    let readings = app.readings_snapshot();
    let base = clock_widths(OVERVIEW_MAX_W, &app, &readings);
    assert_eq!(base.chip_w, 14, "the frame draws the 14-cell shared slot");
    assert_eq!(base.name, 8, "the slot's charge shrinks the name to 8");
    for (
        w,
        name,
        kind_gap,
        timer_gap,
        seven_gap,
        seven_w,
        seven_cell,
        live_gap,
        tps_w,
        tps_gap,
        trailing,
    ) in [
        (
            126u16,
            cell("abcdefg…", 8),
            2,
            1,
            2,
            28,
            "[███░░░░░░░] 30% (#d #h)",
            2,
            0,
            0,
            0,
        ),
        (
            144,
            "abcdefghijklmnopqrstuv".to_string(),
            2,
            1,
            2,
            32,
            "[███░░░░░░░] 30% (3d 5h · ##:##)",
            2,
            0,
            0,
            0,
        ),
        (
            151,
            "abcdefghijklmnopqrstuv".to_string(),
            2,
            1,
            2,
            34,
            "[███░░░░░░░] 30% (3d 5h · ##:##)",
            2,
            0,
            0,
            5,
        ),
        (
            152,
            "abcdefghijklmnopqrstuv".to_string(),
            2,
            1,
            2,
            34,
            "[███░░░░░░░] 30% (3d 5h · ##:##)",
            2,
            4,
            2,
            0,
        ),
        (
            153,
            "abcdefghijklmnopqrstuv".to_string(),
            3,
            1,
            2,
            34,
            "[███░░░░░░░] 30% (3d 5h · ##:##)",
            2,
            4,
            2,
            0,
        ),
    ] {
        let rows = band_rows(&app, &readings, w, 7);
        let claude = rows
            .iter()
            .find(|r| r.contains('❯'))
            .expect("the account row renders");
        let widths = if w > 126 {
            base.filled(usize::from(w) - 4)
        } else {
            base
        };
        let regions = suffix_regions(claude, &widths);
        let expected = if tps_w > 0 {
            format!(
                "│ ❯   {}{}{}{}{}{}{}{}{}{}{}{}{}{}{} │",
                name,
                " ".repeat(kind_gap),
                cell("—", 16),
                " ".repeat(timer_gap),
                "   ⋯ ",
                cell("[████░░░░░░] 42% (1h 0m · ##:##)", 36),
                " ".repeat(seven_gap),
                cell(seven_cell, seven_w),
                "  ",
                "↺ 4294967295",
                " ".repeat(live_gap),
                cell("", 4),
                " ".repeat(tps_gap),
                cell("  12", tps_w),
                " ".repeat(trailing),
            )
        } else {
            format!(
                "│ ❯   {}{}{}{}{}{}{}{}{}{}{}{}{} │",
                name,
                " ".repeat(kind_gap),
                cell("—", 16),
                " ".repeat(timer_gap),
                "   ⋯ ",
                cell("[████░░░░░░] 42% (1h 0m · ##:##)", 36),
                " ".repeat(seven_gap),
                cell(seven_cell, seven_w),
                "  ",
                "↺ 4294967295",
                " ".repeat(live_gap),
                cell("", 4),
                " ".repeat(trailing),
            )
        };
        assert_eq!(
            mask_clock(claude, &regions, false),
            expected,
            "the claude row at {w} columns"
        );
    }
}

const FRAMES_100: &[&str] = &[
    "╭─ ACCOUNTS ──────────────────────────────────────────────────────────────────────────── 3 claude ─╮",
    "│     account      type                  5h / balance                   7d                live     │",
    "│ ❯   chip         —                     [████░░░░░░] 40% (1h 0m)       —         ↺ 2              │",
    "│   ⠋ del          —                     [████░░░░░░] 40% (1h 0m)       —                          │",
    "│     ds           API                   —                              —                          │",
    "│                                                                                                  │",
    "│                                                                                                  │",
    "│                                                                                                  │",
    "│                                                                                                  │",
    "╰──────────────────────────────────────────────────────────────────────────────────────────────────╯",
];

const FRAMES_122: &[&str] = &[
    "╭─ ACCOUNTS ────────────────────────────────────────────────────────────────────────────────────────────────── 3 claude ─╮",
    "│     account     type                  5h / balance                  7d                                    live    t/s  │",
    "│ ❯   chip        —                     [████░░░░░░] 40% (1h 0m)                  —                  ↺ 2                 │",
    "│   ⠋ del         —                     [████░░░░░░] 40% (1h 0m)                  —                                      │",
    "│     ds          API                   —                                         —                                      │",
    "│                                                                                                                        │",
    "│                                                                                                                        │",
    "│                                                                                                                        │",
    "│                                                                                                                        │",
    "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
];

const FRAMES_126: &[&str] = &[
    "╭─ ACCOUNTS ────────────────────────────────────────────────────────────────────────────────────────────────────── 3 claude ─╮",
    "│     account     type                  5h / balance                  7d                                    live    t/s      │",
    "│ ❯   chip        —                     [████░░░░░░] 40% (1h 0m)                  —                  ↺ 2                     │",
    "│   ⠋ del         —                     [████░░░░░░] 40% (1h 0m)                  —                                          │",
    "│     ds          API                   —                                         —                                          │",
    "│                                                                                                                            │",
    "│                                                                                                                            │",
    "│                                                                                                                            │",
    "│                                                                                                                            │",
    "╰────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
];

/// Pinned bytes at and below the layout width on a frame that carries all
/// three shapes at once: a claude row's banked `↺ 2` chip, a typed provider's
/// crest in the type cell, and a running delete's spinner in the marker
/// slot. The header leaves the chip's slot blank before `live`, and the chip
/// draws in it right behind the 7d column.
#[test]
fn the_claude_chip_crest_and_running_delete_frames_hold_their_pinned_bytes() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (chip, chip_readings) = polled("chip", 80.0, 40.0, 3600);
    crate::testutil::write_claude_limit_resets(
        "chip",
        2,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );
    let (del, del_readings) = polled("del", 80.0, 40.0, 3600);
    let (ds, ds_readings) = provider_key_profile("ds", "https://api.deepseek.com/anthropic");
    let (config, readings) = config_with(
        vec![
            (chip, chip_readings),
            (del, del_readings),
            (ds, ds_readings),
        ],
        Some("del"),
        vec![],
    );
    let mut app = App::new(config);
    app.deleting = Some(crate::profile::ProfileName::from("del"));
    app.tick_count = 0;
    app.anim_phase_ms = Some(0);
    for (w, want) in [(100u16, FRAMES_100), (122, FRAMES_122), (126, FRAMES_126)] {
        let rows = band_rows(&app, &readings, w, 10);
        assert_eq!(
            rows.iter().map(String::as_str).collect::<Vec<_>>(),
            want,
            "the frame at {w} columns holds its pinned bytes"
        );
    }
}

/// Clock mode lays out a 7d reset on today's local date and one on the next
/// date the same, in both clock formats: the second draws the day qualifier
/// the first has no room for, and the qualifier may not size a column. The
/// reset instants come off the local calendar, not off the distance from the
/// run's hour to them, so no hour of the day changes which stamp draws.
#[test]
fn the_clock_stamp_restore_ignores_the_day_qualifier() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "abcdefghijklmnopqrstuv";
    // One frame clock for the pair each comparison builds: the widths carry
    // `now`, so two reads could straddle a second and red correct code.
    let now = now_epoch_secs();
    let laid_out = |clock: ClockFormat, seven_at: i64, w: usize| {
        let (p, mut r) = profile(name, 95.0, 42.0, 3_600);
        r.usage.get_mut(name).unwrap().seven_day = Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(seven_at)),
        });
        let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
        config.state.reset_display = Some(ResetDisplay::Clock);
        config.state.clock_format = Some(clock);
        let mut app = App::new(config);
        tps_fixture(&mut app, &[name], 12.0);
        format!(
            "{:?}",
            clock_widths_at(now, OVERVIEW_MAX_W, &app, &readings).filled(w)
        )
    };
    let today = chrono::Local::now().date_naive();
    let at = |date: chrono::NaiveDate, hour: u32, minute: u32, second: u32| {
        let naive = date
            .and_hms_opt(hour, minute, second)
            .expect("a wall-clock time");
        chrono::Local
            .from_local_datetime(&naive)
            .earliest()
            .expect("a local instant")
            .timestamp()
    };
    // The last second of today's date, and noon on the next one: the first
    // stamp draws without a day qualifier (or not at all once its second has
    // passed), the second always draws the weekday.
    let later_today = at(today, 23, 59, 59);
    let tomorrow = at(today.succ_opt().expect("a next date"), 12, 0, 0);
    for clock in [ClockFormat::H24, ClockFormat::H12] {
        for w in [146usize, 196] {
            assert_eq!(
                laid_out(clock, later_today, w),
                laid_out(clock, tomorrow, w),
                "{clock:?} at {w} inner cells: the day qualifier moves nothing"
            );
        }
    }
}

/// Past the layout width the filled table moves only when the panel does: a
/// countdown ticking to a shorter or longer stamp (`3d 10h` to `3d 9h`, `5m` to
/// `4m 59s`) leaves every column width, bar growth and gap where it was, in
/// every display mode. A 22-cell name with t/s is the tightest layout, the one
/// whose 126-column frame cuts the stamps.
#[test]
fn the_filled_layout_holds_still_as_a_countdown_ticks() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = "abcdefghijklmnopqrstuv";
    // One frame clock for the pair each comparison builds: the widths carry
    // `now`, so two reads could straddle a second and red correct code.
    let now = now_epoch_secs();
    let laid_at = |display: Option<ResetDisplay>, five_secs: i64, seven_secs: i64, w: usize| {
        let (p, mut r) = profile(name, 95.0, 42.0, five_secs);
        r.usage.get_mut(name).unwrap().seven_day = Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some(countdown_reset_in(seven_secs)),
        });
        let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
        config.state.reset_display = display;
        let mut app = App::new(config);
        tps_fixture(&mut app, &[name], 12.0);
        format!(
            "{:?}",
            clock_widths_at(now, OVERVIEW_MAX_W, &app, &readings).filled(w)
        )
    };
    let day = 86_400;
    let hour = 3_600;
    for display in [None, Some(ResetDisplay::Clock), Some(ResetDisplay::Both)] {
        for w in [146usize, 196] {
            assert_eq!(
                laid_at(display, hour, 3 * day + 10 * hour + 60, w),
                laid_at(display, hour, 3 * day + 9 * hour + 59 * 60, w),
                "{display:?} at {w} inner cells: the 7d stamp shortening moves nothing"
            );
            assert_eq!(
                laid_at(display, 5 * 60 + 1, 3 * day + 5 * hour, w),
                laid_at(display, 5 * 60 - 1, 3 * day + 5 * hour, w),
                "{display:?} at {w} inner cells: the 5h stamp widening moves nothing"
            );
        }
    }
}

/// The codex plan cell samples the identity wave through the same
/// `reduce_motion` gate as the claude type cell: with the key on, two
/// animation phases render identical plain cells, and with it off the same
/// two phases differ because the crest reached the cell.
#[test]
fn the_codex_plan_cell_stills_under_reduce_motion() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(theme::Tier::Full);
    let (config, _readings) = config_with(vec![], None, vec![]);
    let mut app = App::new(config);
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken: false,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: None,
        fetched_at: None,
    }];
    let plan_cells = |app: &mut App, still: bool, phase_ms: u64| -> Vec<ratatui::style::Color> {
        app.config().state.reduce_motion = still;
        app.anim_phase_ms = Some(phase_ms);
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 24)).expect("terminal");
        term.draw(|f| {
            draw_overview_accounts(f, f.area(), app, &app.readings_snapshot(), now_epoch_secs())
        })
        .expect("draw");
        let buf = term.backend().buffer();
        let rows = crate::testutil::buffer_rows(buf);
        let y = rows
            .iter()
            .position(|row| row.contains("cx1"))
            .expect("the codex row draws") as u16;
        // `find` answers a byte offset; the border glyphs before the plan are
        // multi-byte, so map it onto the cell column the buffer indexes by.
        let byte = rows[y as usize].find("pro").expect("the plan draws");
        let x = rows[y as usize][..byte].chars().count() as u16;
        (x..x + 3)
            .map(|x| buf.cell((x, y)).expect("cell").fg)
            .collect()
    };
    assert_eq!(
        plan_cells(&mut app, true, 0),
        plan_cells(&mut app, true, 450),
        "the codex plan cell moved under reduce_motion"
    );
    assert_eq!(
        plan_cells(&mut app, true, 0),
        vec![theme::text_dim_color(); 3],
        "a still codex plan cell draws the plain dim label"
    );
    assert_ne!(
        plan_cells(&mut app, false, 0),
        plan_cells(&mut app, false, 450),
        "control: the codex plan cell crests with motion on"
    );
}

/// A third-party account's reading carries no `fetched_at` stamp — its clock
/// is its cache file's mtime, carried by the snapshot's per-tick clock map.
/// A late worker's third-party row (no published deadline) dates its own due
/// time off that clock, so the slot shows the overdue age instead of staying
/// blank: the same shape the failed OAuth row reads, on the third-party leg.
#[test]
fn a_third_party_late_workers_row_shows_the_overdue_age_its_cache_dates() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    crate::testutil::register_names(&["a"]);
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("a"),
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
    let interval = crate::usage::usage_interval_ms(
        &Profile {
            provider: Some(Provider::DeepSeek),
            ..crate::testutil::blank_profile(&ProfileName::from("a"))
        },
        AppState::default().refresh_interval_ms,
    );
    let path = crate::profile_cache::profile_cache_path(
        &ProfileName::from("a"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
    )
    .expect("the cache path resolves");
    crate::testutil::set_mtime(
        &path,
        std::time::SystemTime::now() - std::time::Duration::from_millis(interval + 270_000),
    );

    let (mut a, a_readings) = profile("a", 95.0, 10.0, 3600);
    a.provider = Some(Provider::DeepSeek);
    let (config, _readings) = config_with(vec![(a, a_readings)], None, vec![]);
    let mut app = App::new(config);
    app.apply_usage();
    let readings = app.readings_snapshot();
    let clock = readings
        .clock_of("a")
        .expect("the per-tick map dates the third-party cache by its mtime");
    assert!(
        clock < now_ms(),
        "the cache mtime back-dated by set_mtime is the reading's clock"
    );
    let widths = clock_widths(80, &app, &readings);

    let line = render_overview_row(&app, 0, &widths, false, true, &readings);

    let cell = timer_span(&line, "+4m");
    assert_eq!(cell.content, " +4m ");
    assert_eq!(cell.style.fg, Some(theme::warning_color()));
}

// ── the plan chip: a plan billing or ending before its week resets ───────

/// The epoch second `hour`:00 local falls on 2020-04-`d`, the plan-chip
/// fixtures' month, years before any real run.
fn april_at(d: u32, hour: u32) -> i64 {
    chrono::Local
        .with_ymd_and_hms(2020, 4, d, hour, 0, 0)
        .single()
        .expect("an hour no clock change skips or repeats")
        .timestamp()
}

/// The plan-chip fixtures' frame clock: noon local on 2020-04-06, so a chip
/// read off the wall clock reads another day. In the past, so the 7d
/// column, which counts its reset down off the wall clock, draws a past
/// window's short `(now)` rather than a countdown years long.
fn plan_now() -> i64 {
    april_at(6, 12)
}

/// Day `d` of 2020-`m`.
fn day_of(m: u32, d: u32) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::from_ymd_opt(2020, m, d)
}

/// The week the chip fixtures read: resetting 2020-04-11 at 18:00, five days
/// and six hours past [`plan_now`].
fn plan_week() -> i64 {
    april_at(11, 18)
}

/// A working claude account (an OAuth login, a live 5h window) whose 7d
/// window resets at `week_reset` (epoch seconds), `None` for no 7d reading.
fn plan_account(name: &str, week_reset: Option<i64>) -> (Profile, ReadingsSnapshot) {
    let (p, mut r) = polled(name, 95.0, 10.0, 3600);
    r.usage
        .get_mut(name)
        .expect("the fixture's reading")
        .seven_day = week_reset.map(|reset| UsageWindow {
        utilization: 30.0,
        resets_at: Some(crate::usage::epoch_secs_to_iso(reset)),
    });
    (p, r)
}

/// Every claude account's row in a `width`-cell table laid out at
/// [`plan_now`], beside the widths it lays out.
fn plan_rows(app: &App, readings: &ReadingsSnapshot, width: u16) -> (Vec<String>, OverviewWidths) {
    let widths = OverviewWidths::new(width, app, readings, &dead_logins(app), plan_now());
    let count = app.config().profiles.len();
    let rows = (0..count)
        .map(|idx| {
            line_text(&render_overview_row(
                app, idx, &widths, false, true, readings,
            ))
        })
        .collect();
    (rows, widths)
}

/// The accounts panel's cells drawn whole at [`plan_now`], one per terminal
/// row.
fn plan_frame(app: &App, readings: &ReadingsSnapshot, w: u16, h: u16) -> Vec<String> {
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("terminal");
    term.draw(|f| draw_overview_accounts(f, f.area(), app, readings, plan_now()))
        .expect("draw");
    crate::testutil::buffer_rows(term.backend().buffer())
}

/// A working claude account whose plan renews 3 days out (its billing day
/// carried forward from january) before its week resets 5 days out carries
/// `renews in 3d` in the warning color in the chip slot behind its 7d
/// column, the slot sized for it.
#[test]
fn plan_chip_renews_in_n_days_before_the_week_resets() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut p, r) = plan_account("billing", Some(plan_week()));
    p.plan_renews = day_of(1, 9);
    let (config, readings) = config_with(vec![(p, r)], None, vec![]);
    let app = App::new(config);
    let widths = OverviewWidths::new(120, &app, &readings, &dead_logins(&app), plan_now());
    let line = render_overview_row(&app, 0, &widths, false, true, &readings);
    let text = line_text(&line);
    let chip = line
        .spans
        .iter()
        .find(|s| s.content == "renews in 3d")
        .unwrap_or_else(|| panic!("the chip draws whole: {text}"));
    assert_eq!(
        chip.style.fg,
        theme::warning().fg,
        "the chip reads in the warning color"
    );
    assert!(
        text.find("30%")
            .is_some_and(|seven| text.find("renews in 3d").is_some_and(|at| seven < at)),
        "the chip sits behind the 7d column: {text}"
    );
    assert_eq!(
        widths.chip_w,
        widths.gap + 12,
        "the slot holds the 12-cell chip after its gap"
    );
}

/// A plan marked ending 4 days out, before its week resets, carries `ends in
/// 4d`; one ending today carries `ends today`.
#[test]
fn plan_chip_ends_in_n_days_or_today_before_the_week_resets() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut ending, ending_r) = plan_account("ending", Some(plan_week()));
    ending.plan_ends = day_of(4, 10);
    let (mut last, last_r) = plan_account("last", Some(plan_week()));
    last.plan_ends = day_of(4, 6);
    let (config, readings) = config_with(vec![(ending, ending_r), (last, last_r)], None, vec![]);
    let app = App::new(config);
    let (rows, _) = plan_rows(&app, &readings, 120);
    assert!(
        rows[0].contains("ends in 4d"),
        "an end 4 days out: {}",
        rows[0]
    );
    assert!(rows[1].contains("ends today"), "an end today: {}", rows[1]);
}

/// A renewal on the billing day itself carries `renews today`.
#[test]
fn plan_chip_renews_today_on_the_billing_day_itself() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut p, r) = plan_account("billing", Some(plan_week()));
    p.plan_renews = day_of(3, 6);
    let (config, readings) = config_with(vec![(p, r)], None, vec![]);
    let app = App::new(config);
    let (rows, _) = plan_rows(&app, &readings, 120);
    assert!(rows[0].contains("renews today"), "{}", rows[0]);
}

/// A plan day starting at or after the week's reset draws no chip, however
/// few days off: a week resetting tomorrow at 18:00, or at the renewal day's
/// own midnight, against a renewal 3 days out. The control, a week
/// resetting after the renewal day starts, draws it.
#[test]
fn plan_chip_hides_once_the_plan_day_starts_past_the_reset() {
    let _home = crate::testutil::HomeSandbox::new();
    let case = |reset: i64| {
        let (mut p, r) = plan_account("billing", Some(reset));
        p.plan_renews = day_of(4, 9);
        let (config, readings) = config_with(vec![(p, r)], None, vec![]);
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (rows[0].contains("renews in 3d"), widths.chip_w > 0)
    };
    assert_eq!(
        [
            case(april_at(9, 1)),
            case(april_at(7, 18)),
            case(april_at(9, 0))
        ],
        [(true, true), (false, false), (false, false)],
        "(a reset an hour into the renewal day, tomorrow at 18:00, at the renewal day's midnight): \
         (the chip draws, the slot is charged)"
    );
}

/// A week resetting at 18:00 on the plan day itself still draws the chip:
/// the day starts before the reset.
#[test]
fn plan_chip_shows_when_the_week_resets_later_on_the_plan_day() {
    let _home = crate::testutil::HomeSandbox::new();
    let (mut p, r) = plan_account("billing", Some(april_at(9, 18)));
    p.plan_renews = day_of(4, 9);
    let (config, readings) = config_with(vec![(p, r)], None, vec![]);
    let app = App::new(config);
    let (rows, _) = plan_rows(&app, &readings, 120);
    assert!(rows[0].contains("renews in 3d"), "{}", rows[0]);
}

/// No live 7d reading, no chip: an account with no 7d window, and one whose
/// 7d window resets at or before the frame's clock (the week it read is
/// over). The control, a week resetting 5 days out, draws the chip.
#[test]
fn plan_chip_needs_a_live_7d_reading() {
    let _home = crate::testutil::HomeSandbox::new();
    let case = |reset: Option<i64>, day: u32| {
        let (mut p, r) = plan_account("ending", reset);
        p.plan_ends = day_of(4, day);
        let (config, readings) = config_with(vec![(p, r)], None, vec![]);
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (rows[0].contains("ends "), widths.chip_w > 0)
    };
    // The reset the chip reads is the aggregate 7d window the 7d column
    // draws, never a per-model week: a live `weekly_scoped` entry alone
    // names no week the account's allowance rides.
    let scoped = || {
        let (mut p, mut r) = plan_account("ending", None);
        p.plan_ends = day_of(4, 10);
        r.usage
            .get_mut("ending")
            .expect("the reading")
            .weekly_scoped = vec![crate::usage::ScopedWindow {
            label: "weekly_scoped:opus".to_string(),
            window: crate::usage::UsageWindow {
                utilization: 30.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(plan_week())),
            },
        }];
        let (config, readings) = config_with(vec![(p, r)], None, vec![]);
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (rows[0].contains("ends "), widths.chip_w > 0)
    };
    assert_eq!(
        [
            case(Some(plan_week()), 10),
            case(None, 10),
            case(Some(plan_now()), 10),
            case(Some(plan_now() - 3600), 10),
            // The staleness guard's own class: the plan day is today, so its
            // midnight starts before every fixture reset; only the reset at or
            // before the frame's clock hides the chip.
            case(Some(plan_now()), 6),
            case(Some(plan_now() - 3600), 6),
            scoped(),
        ],
        [
            (true, true),
            (false, false),
            (false, false),
            (false, false),
            (false, false),
            (false, false),
            (false, false),
        ],
        "(a live week, no 7d window, a reset at now, a reset an hour past, then \
         the plan day today with a reset at now and one an hour past, then a \
         live per-model week alone): (the chip draws, the slot is charged)"
    );
}

/// A row whose marker column draws `⊖`, a canceled plan or an organization's
/// refusal, carries no plan chip however soon its plan ends; the same
/// account on an active plan carries one.
#[test]
fn plan_chip_never_sits_beside_a_refused_service_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let case = |status: &str| {
        let (mut p, mut r) = plan_account("ending", Some(plan_week()));
        p.plan_ends = day_of(4, 10);
        r.usage.get_mut("ending").expect("the reading").plan = Some(crate::usage::PlanInfo {
            tier: crate::usage::PlanTier::Max(Some(20)),
            subscription_status: Some(status.to_string()),
            ..Default::default()
        });
        let (config, readings) = config_with(vec![(p, r)], None, vec![]);
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (
            rows[0].contains('⊖'),
            rows[0].contains("ends in"),
            widths.chip_w > 0,
        )
    };
    assert_eq!(
        [
            case("active"),
            case("canceled"),
            case(crate::usage::ORG_REFUSED_STATUS),
        ],
        [
            (false, true, true),
            (true, false, false),
            (true, false, false)
        ],
        "(active, canceled, org refused): (⊖, the chip draws, the slot is charged)"
    );
}

/// A row whose marker column draws `×`, a broken login, carries no plan
/// chip; the same account with its login sound carries one.
#[test]
fn plan_chip_never_sits_beside_a_broken_login_mark() {
    let _home = crate::testutil::HomeSandbox::new();
    let case = |broken: bool| {
        let (mut p, r) = plan_account("ending", Some(plan_week()));
        p.plan_ends = day_of(4, 10);
        let (mut config, readings) = config_with(vec![(p, r)], None, vec![]);
        if broken {
            config.state.auth_broken.push("ending".into());
        }
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (
            rows[0].contains(theme::dead_credential_glyph()),
            rows[0].contains("ends in"),
            widths.chip_w > 0,
        )
    };
    assert_eq!(
        [case(false), case(true)],
        [(false, true, true), (true, false, false)],
        "(sound, broken): (×, the chip draws, the slot is charged)"
    );
}

/// A row whose marker column draws `⊘` carries no plan chip: a long-lived
/// token expired at the frame's clock, one mis-filled, and a setup token the
/// usage probe found refused. The same account with a token live at the
/// frame's clock carries one, though the wall clock reads it expired: the
/// marker and the chip read the frame's clock.
#[test]
fn plan_chip_never_sits_beside_a_token_danger_mark() {
    use crate::claude::SessionTokenStatus as S;
    let _home = crate::testutil::HomeSandbox::new();
    let day_ms = 86_400_000_i64;
    let case = |token: Option<S>, refused: bool| {
        let (mut p, r) = plan_account("ending", Some(plan_week()));
        p.plan_ends = day_of(4, 10);
        if refused {
            p.credentials = None;
            p.usage_probe = true;
            p.has_long_lived_sidecar = true;
            p.setup_token_digest = Some(7);
        }
        let (config, readings) = config_with(vec![(p, r)], None, vec![]);
        let mut app = App::new(config);
        if let Some(token) = token {
            app.session_tokens.insert("ending".into(), token);
        }
        if refused && let Ok(mut m) = app.third_party_broken.lock() {
            m.insert("ending".to_string(), 7);
        }
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (
            rows[0].contains('⊘'),
            rows[0].contains("ends in"),
            widths.chip_w > 0,
        )
    };
    let frame_ms = plan_now() * 1000;
    assert!(
        frame_ms + 340 * day_ms < now_ms() as i64,
        "precondition: the wall clock reads the live token expired"
    );
    assert_eq!(
        [
            case(Some(S::LongLived(Some(frame_ms + 340 * day_ms))), false),
            case(Some(S::LongLived(Some(frame_ms - day_ms))), false),
            case(Some(S::NotLongLived), false),
            case(None, true),
        ],
        [
            (false, true, true),
            (true, false, false),
            (true, false, false),
            (true, false, false),
        ],
        "(a live token, an expired one, a mis-filled one, a refused setup token): \
         (⊘, the chip draws, the slot is charged)"
    );
}

/// The row reads the dead-login snapshot the frame hands it, never the store
/// afresh: a refused setup-token verdict sitting in the store leaves the row
/// unmarked and its chip drawn when the row is handed an empty snapshot,
/// while the store's own snapshot draws `⊘` and hides the chip.
#[test]
fn plan_chip_reads_the_frames_dead_logins_snapshot() {
    use std::collections::HashMap;
    let _home = crate::testutil::HomeSandbox::new();
    let (mut p, r) = plan_account("ending", Some(plan_week()));
    p.plan_ends = day_of(4, 10);
    p.credentials = None;
    p.usage_probe = true;
    p.has_long_lived_sidecar = true;
    p.setup_token_digest = Some(7);
    let (config, readings) = config_with(vec![(p, r)], None, vec![]);
    let app = App::new(config);
    if let Ok(mut m) = app.third_party_broken.lock() {
        m.insert("ending".to_string(), 7);
    }
    let row = |snapshot: &HashMap<String, u64>| {
        let widths = OverviewWidths::new(120, &app, &readings, snapshot, plan_now());
        line_text(&render_overview_row_with(
            &app, 0, &widths, false, true, &readings, snapshot,
        ))
    };
    let from_empty = row(&HashMap::new());
    assert!(
        !from_empty.contains('⊘') && from_empty.contains("ends in 4d"),
        "an empty snapshot gates nothing: {from_empty}"
    );
    let from_store = row(&dead_logins(&app));
    assert!(
        from_store.contains('⊘') && !from_store.contains("ends in"),
        "the store's snapshot marks the row: {from_store}"
    );
}

/// A claude row holding banked resets and a plan chip draws `↺ 2`, one
/// layout gap, then `ends in 4d`, and the slot is sized for the widest such
/// text across the visible rows: a row with a plan chip alone and one with
/// `↺ N` alone ride the same slot, and every row ends at one width, so the
/// columns after the slot stay aligned.
#[test]
fn plan_chip_beside_banked_resets_draws_both_in_one_slot() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (mut both, both_r) = plan_account("both", Some(plan_week()));
    both.plan_ends = day_of(4, 10);
    let (mut plan, plan_r) = plan_account("plan", Some(plan_week()));
    plan.plan_renews = day_of(4, 9);
    let (resets, resets_r) = plan_account("resets", Some(plan_week()));
    let (config, readings) = config_with(
        vec![(both, both_r), (plan, plan_r), (resets, resets_r)],
        None,
        vec![],
    );
    crate::testutil::write_claude_limit_resets("both", 2, &["five_hour"], None, now_ms());
    crate::testutil::write_claude_limit_resets("resets", 12, &["five_hour"], None, now_ms());
    let app = App::new(config);
    let widths = OverviewWidths::new(120, &app, &readings, &dead_logins(&app), plan_now());
    let lines: Vec<Line<'static>> = (0..3)
        .map(|idx| render_overview_row(&app, idx, &widths, false, true, &readings))
        .collect();
    let rows: Vec<String> = lines.iter().map(line_text).collect();
    let gap = " ".repeat(widths.gap);
    assert!(
        rows[0].contains(&format!("{gap}↺ 2{gap}ends in 4d")),
        "`↺ 2`, one layout gap, then the plan chip: {}",
        rows[0]
    );
    assert!(
        rows[1].contains("renews in 3d") && !rows[1].contains('↺'),
        "the plan chip alone: {}",
        rows[1]
    );
    assert!(
        rows[2].contains("↺ 12") && !rows[2].contains("ends") && !rows[2].contains("renews"),
        "`↺ N` alone: {}",
        rows[2]
    );
    assert_eq!(
        widths.chip_w,
        widths.gap + 3 + widths.gap + 10,
        "the slot fits the widest text, `↺ 2`, a gap and `ends in 4d`"
    );
    let ends: Vec<usize> = rows.iter().map(|r| grapheme_cells(r)).collect();
    assert!(
        ends.windows(2).all(|w| w[0] == w[1]),
        "every row ends at one width: {ends:?}"
    );
    let style_of = |text: &str| {
        lines[0]
            .spans
            .iter()
            .find(|s| s.content == text)
            .map(|s| s.style.fg)
    };
    assert_eq!(
        (style_of("↺ 2"), style_of("ends in 4d")),
        (Some(theme::dim().fg), Some(theme::warning().fg)),
        "`↺ N` dim, the plan chip in the warning color"
    );
}

/// Two 22-cell claude names: `wide` banks `↺ 4294967295` (12 cells) beside a
/// plan ending 4 days out (`ends in 4d`, 10), `plain` renews 3 days out
/// (`renews in 3d`, 12), both weeks resetting 5 days out, in `display` mode.
/// The slot's widest text is the 24-cell pair plus its gap; the plan chips
/// alone take 12.
fn shedding_app(display: Option<ResetDisplay>) -> (App, ReadingsSnapshot) {
    let (mut wide, wide_r) = plan_account("abcdefghijklmnopqrstuv", Some(plan_week()));
    wide.plan_ends = day_of(4, 10);
    let (mut plain, plain_r) = plan_account("abcdefghijklmnopqrstuw", Some(plan_week()));
    plain.plan_renews = day_of(4, 9);
    let (mut config, readings) = config_with(vec![(wide, wide_r), (plain, plain_r)], None, vec![]);
    config.state.reset_display = display;
    crate::testutil::write_claude_limit_resets(
        "abcdefghijklmnopqrstuv",
        u32::MAX,
        &["five_hour"],
        None,
        now_ms(),
    );
    (App::new(config), readings)
}

/// Which of the slot's three shapes a row pair draws: `2` both rows' chips
/// with `↺ N`, `1` the plan chips alone, `0` nothing. Panics on a row that
/// draws a part of a chip, or a slot shape the rows disagree with.
fn slot_shape(rows: &[String], widths: &OverviewWidths) -> u8 {
    let resets = rows[0].contains("↺ 4294967295");
    let ends = rows[0].contains("ends in 4d");
    let renews = rows[1].contains("renews in 3d");
    for row in rows {
        assert!(
            !row.contains('↺') || row.contains("↺ 4294967295"),
            "the reset chip draws whole: {row}"
        );
        assert!(
            !row.contains("ends in") || ends,
            "the end chip draws whole: {row}"
        );
        assert!(
            !row.contains("renews in") || renews,
            "the renewal chip draws whole: {row}"
        );
    }
    let shape = match (resets, ends, renews) {
        (true, true, true) => 2,
        (false, true, true) => 1,
        (false, false, false) => 0,
        drawn => panic!("a mixed slot {drawn:?}: {rows:?}"),
    };
    assert_eq!(
        shape,
        match (widths.chip_w > 0, widths.chip_resets()) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        },
        "the rows draw the shape the widths charge: {rows:?}"
    );
    shape
}

/// Short of room the slot sheds every `↺ N` first and keeps every plan chip,
/// then sheds whole, never drawing part of a chip: across laid-out widths
/// 60 to 122 each width draws one of the three shapes, the plan chips alone
/// and the whole shed both occur, and once the plan chips draw a wider table
/// draws them too. This fixture's whole slot never fits the 122-cell frame,
/// so its `↺ N` never draws below the cap: it shows only where the whole slot
/// holds at every wider width, and [`plan_chip_beside_banked_resets_draws_both_in_one_slot`]
/// draws it below the cap on a table that fits.
#[test]
fn plan_chip_sheds_every_reset_count_first_then_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    let (app, readings) = shedding_app(None);
    let mut seen = Vec::new();
    for w in 60..=OVERVIEW_MAX_W {
        let (rows, widths) = plan_rows(&app, &readings, w);
        let shape = slot_shape(&rows, &widths);
        if let Some(&(prev_w, prev)) = seen.last() {
            assert!(
                shape > 0 || prev == 0,
                "the plan chips hide at {w} after shape {prev} at {prev_w}: {rows:?}"
            );
        }
        seen.push((w, shape));
    }
    for shape in [0, 1] {
        assert!(
            seen.iter().any(|&(_, s)| s == shape),
            "shape {shape} occurs: {seen:?}"
        );
    }
    assert!(
        seen.iter().all(|&(_, s)| s < 2),
        "the whole slot never fits below the cap here: {seen:?}"
    );
}

/// The fill restores the plan chips before any `↺ N`, and no bar or gap
/// shrinks for either. From the 122-cell frame [`shedding_app`] draws in
/// both mode (the plan chips alone, `↺ N` deferred), and from the frame it
/// lays out at 85 cells (the slot shed whole), every wider panel up to 300
/// draws a shape at least as large, so the plan chips whenever `↺ N`, the
/// slot and every bar and gap never shrinking, and the whole slot by 300.
#[test]
fn plan_chip_fill_restores_the_plan_chips_before_the_reset_counts() {
    let _home = crate::testutil::HomeSandbox::new();
    let (app, readings) = shedding_app(Some(ResetDisplay::Both));
    for (label, laid_out, frame_shape) in [
        ("the 122-cell frame", OVERVIEW_MAX_W, 1),
        ("a frame shed whole", 85, 0),
    ] {
        let (rows, base) = plan_rows(&app, &readings, laid_out);
        assert_eq!(slot_shape(&rows, &base), frame_shape, "{label}");
        assert!(
            base.chip_deferred + base.resets_deferred > 0,
            "{label}: the frame defers a slot"
        );
        let app = &app;
        let mut prev = base;
        let mut prev_shape = frame_shape;
        for total in usize::from(laid_out) + 1..=300 {
            let widths = base.filled(total);
            let rows: Vec<String> = (0..2)
                .map(|idx| {
                    line_text(&render_overview_row(
                        app, idx, &widths, false, true, &readings,
                    ))
                })
                .collect();
            let shape = slot_shape(&rows, &widths);
            assert!(
                shape >= prev_shape,
                "{label}: shape {shape} at {total} after {prev_shape}"
            );
            // The first slot the fill charges is the plan chips alone: the
            // `↺ N` upgrade comes after, never in the same step.
            if prev_shape == 0 && shape > 0 {
                assert_eq!(
                    shape, 1,
                    "{label}: the plan chips come back first, at {total}: {rows:?}"
                );
            }
            assert!(
                widths.chip_w >= prev.chip_w
                    && widths.five_hour >= prev.five_hour
                    && widths.seven_day >= prev.seven_day
                    && widths
                        .gap_extra
                        .iter()
                        .zip(prev.gap_extra)
                        .all(|(g, p)| *g >= p),
                "{label}: nothing shrinks at {total}: {widths:?} after {prev:?}"
            );
            prev = widths;
            prev_shape = shape;
        }
        assert_eq!(prev_shape, 2, "{label}: the whole slot draws by 300");
    }
}

/// [`shedding_app`] in both mode with or without plan dates: `wide` banks
/// `↺ 2` either way.
fn sweep_app(dated: bool) -> (App, ReadingsSnapshot) {
    let (mut wide, wide_r) = plan_account("abcdefghijklmnopqrstuv", Some(plan_week()));
    let (mut plain, plain_r) = plan_account("abcdefghijklmnopqrstuw", Some(plan_week()));
    if dated {
        wide.plan_ends = day_of(4, 10);
        plain.plan_renews = day_of(4, 9);
    }
    let (mut config, readings) = config_with(vec![(wide, wide_r), (plain, plain_r)], None, vec![]);
    config.state.reset_display = Some(ResetDisplay::Both);
    crate::testutil::write_claude_limit_resets(
        "abcdefghijklmnopqrstuv",
        2,
        &["five_hour"],
        None,
        now_ms(),
    );
    (App::new(config), readings)
}

/// No jump and no flicker: across every panel width from
/// 80 to 220, long names and wall-clock stamps (`both`), the table's left
/// edge is the same with and without a qualifying plan date, and once a
/// plan chip or the `↺ 2` beside it shows at some width it shows at every
/// wider one, whole.
#[test]
fn plan_chip_never_moves_the_table_or_flickers_across_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let (dated, dated_r) = sweep_app(true);
    let (bare, bare_r) = sweep_app(false);
    // The header's first label cell, whatever the name column clips it to.
    let left_edge = |rows: &[String]| {
        rows[1]
            .chars()
            .position(|c| c != '│' && c != ' ')
            .expect("the header row draws")
    };
    let mut shown_from: Option<u16> = None;
    let mut resets_from: Option<u16> = None;
    for w in 80..=220 {
        let rows = plan_frame(&dated, &dated_r, w, 8);
        assert_eq!(
            left_edge(&rows),
            left_edge(&plan_frame(&bare, &bare_r, w, 8)),
            "the left edge at {w}"
        );
        let chips =
            ["ends in 4d", "renews in 3d"].map(|chip| rows.iter().any(|r| r.contains(chip)));
        for row in &rows {
            assert!(
                (!row.contains("ends in") || row.contains("ends in 4d"))
                    && (!row.contains("renews in") || row.contains("renews in 3d")),
                "a chip draws whole at {w}: {row}"
            );
        }
        match (chips, shown_from) {
            ([true, true], None) => shown_from = Some(w),
            ([true, true], Some(_)) | ([false, false], None) => {}
            (drawn, from) => panic!("at {w}, {drawn:?} after showing from {from:?}: {rows:?}"),
        }
        let resets = rows.iter().any(|r| r.contains("↺ 2"));
        match (resets, resets_from) {
            (true, None) => resets_from = Some(w),
            (true, Some(_)) | (false, None) => {}
            (false, Some(from)) => {
                panic!("`↺ 2` hides at {w} after showing from {from}: {rows:?}")
            }
        }
    }
    assert!(shown_from.is_some(), "the chips show by 220");
    assert!(resets_from.is_some(), "`↺ 2` shows by 220");
}

/// A stats-only third-party account carries the chip off its `7d` stats bar
/// when it has no usage reading: the bar's reset gates the plan day exactly
/// as a usage reading's does, and a `5h` bar listed ahead of it never stands
/// in. A bar resetting before the plan day's midnight draws no chip, and so
/// does the same profile with no plan date.
#[test]
fn plan_chip_reads_the_seven_day_stats_bar_with_no_usage_reading() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let case = |reset: i64, renews: Option<chrono::NaiveDate>| {
        let mut p = crate::testutil::blank_profile(&ProfileName::from("tp"));
        p.base_url = Some("https://api.example.com".to_string());
        p.api_key = Some("k".to_string());
        p.plan_renews = renews;
        let stats = crate::providers::ThirdPartyStats {
            is_available: true,
            rows: Vec::new(),
            bars: vec![
                crate::providers::UsageBar {
                    label: LABEL_5H.to_string(),
                    pct: 10.0,
                    resets_at: Some(crate::usage::epoch_secs_to_iso(april_at(6, 17))),
                    used: None,
                    total: None,
                    inference_quota: false,
                },
                crate::providers::UsageBar {
                    label: LABEL_7D.to_string(),
                    pct: 30.0,
                    resets_at: Some(crate::usage::epoch_secs_to_iso(reset)),
                    used: None,
                    total: None,
                    inference_quota: false,
                },
            ],
            plan: None,
            endpoint: None,
            best_effort: false,
        };
        let readings = snap_with_stats(ReadingsSnapshot::default(), "tp", stats);
        let (config, readings) = config_with(vec![(p, readings)], None, vec![]);
        let app = App::new(config);
        let (rows, widths) = plan_rows(&app, &readings, 120);
        (rows[0].contains("renews in 3d"), widths.chip_w > 0)
    };
    assert_eq!(
        [
            case(plan_week(), day_of(4, 9)),
            case(april_at(7, 18), day_of(4, 9)),
            case(plan_week(), None),
        ],
        [(true, true), (false, false), (false, false)],
        "(a bar reset past the plan day, one before it, no plan date): (the chip draws, \
         the slot is charged)"
    );
}

/// A disabled account never carries the chip: the one predicate reads it
/// `None` with a qualifying plan date and a live week, and `Some` once the
/// account is enabled.
#[test]
fn plan_chip_never_flags_a_disabled_account() {
    let _home = crate::testutil::HomeSandbox::new();
    let case = |disabled: bool| {
        let (mut p, r) = plan_account("billing", Some(plan_week()));
        p.plan_renews = day_of(4, 9);
        p.disabled = disabled;
        plan_chip(&p, &r, false, plan_now())
    };
    assert_eq!(
        (case(true), case(false)),
        (None, Some("renews in 3d".to_string())),
        "a disabled account reads no chip; the same account enabled reads one"
    );
}

/// The chip reads the frame's clock that `OverviewWidths` carries, never the
/// wall clock: laid out at a fixed 2020 noon the row draws `renews in 3d`,
/// and so does the whole frame drawn at that clock, though the real date
/// differs; laid out at the wall clock the week has long reset and the slot
/// charges nothing.
#[test]
fn plan_chip_reads_the_frames_clock_not_the_wall_clock() {
    let _home = crate::testutil::HomeSandbox::new();
    assert!(
        chrono::Local::now().date_naive() > day_of(4, 30).expect("a day"),
        "precondition: the real date is not the fixture's week"
    );
    let (mut p, r) = plan_account("billing", Some(plan_week()));
    p.plan_renews = day_of(4, 9);
    let (config, readings) = config_with(vec![(p, r)], None, vec![]);
    let app = App::new(config);
    let (rows, widths) = plan_rows(&app, &readings, 120);
    assert!(rows[0].contains("renews in 3d"), "the row: {}", rows[0]);
    assert_eq!(
        widths.chip_w,
        widths.gap + 12,
        "the slot at the frame's clock"
    );
    let frame = plan_frame(&app, &readings, 124, 8);
    assert!(
        frame.iter().any(|r| r.contains("renews in 3d")),
        "the frame: {frame:?}"
    );
    assert_ne!(
        clock_widths(120, &app, &readings).chip_w,
        widths.chip_w,
        "control: the wall clock sizes another chip"
    );
}
