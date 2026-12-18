#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `fixed_split` truncation contract: content + pad always total `width`, and
//! ANY dropped character is signalled with a trailing `…` — including the
//! boundary case where the value is exactly one char over the window, which
//! the old `for`-loop consumed and mistook for end-of-string.

use super::*;

fn joined(value: &str, width: usize) -> String {
    let (content, pad) = fixed_split(value, width);
    format!("{content}{pad}")
}

#[test]
fn fits_exactly_no_ellipsis() {
    assert_eq!(fixed_split("Max 20", 6), ("Max 20".into(), "".into()));
}

#[test]
fn shorter_pads_to_width() {
    assert_eq!(fixed_split("ok", 5), ("ok".into(), "   ".into()));
}

/// The off-by-one: one char over the window must still truncate visibly.
#[test]
fn one_char_over_truncates_with_ellipsis() {
    assert_eq!(fixed_split("Max 20x", 6).0, "Max 2…");
    assert_eq!(fixed_split("x@computelabs.ai", 15).0, "x@computelabs.…");
}

#[test]
fn far_over_truncates_with_ellipsis() {
    assert_eq!(fixed_split("a-long-account-name", 8).0, "a-long-…");
}

#[test]
fn width_zero_yields_nothing() {
    assert_eq!(fixed_split("anything", 0), (String::new(), String::new()));
}

/// Invariant across the boundary: rendered cell is always exactly `width`
/// chars for any non-empty value.
#[test]
fn cell_is_always_exactly_width() {
    for len in 0..12usize {
        let value: String = "abcdefghijkl".chars().take(len).collect();
        for width in 1..10usize {
            assert_eq!(
                joined(&value, width).chars().count(),
                width,
                "value len {len}, width {width}"
            );
        }
    }
}

// ── display-cell budgeting ─────────────────────────────────────────────────
//
// A wide glyph occupies two cells but one `char`/grapheme; the helpers budget
// cells so a CJK or emoji value keeps its `…` inside the column instead of
// overrunning the pane edge.

/// CJK is two cells per char: a 5-cell column holds two glyphs plus `…`.
#[test]
fn fixed_split_budgets_grapheme_cells_for_cjk() {
    assert_eq!(fixed_split("日本語", 5), ("日本…".into(), "".into()));
    assert_eq!(fixed_split("日本語", 6).0, "日本語");
}

/// An emoji (`🧭`, one two-cell glyph) never splits and the `…` stays inside
/// an odd budget.
#[test]
fn fixed_split_keeps_a_wide_glyph_whole_at_an_odd_budget() {
    assert_eq!(fixed_split("🧭🧭", 3), ("🧭…".into(), "".into()));
    assert_eq!(fixed_split("🧭🧭", 4).0, "🧭🧭");
}

/// `truncate` shares the cell budget: the content is `fixed_split`'s.
#[test]
fn truncate_budgets_grapheme_cells() {
    assert_eq!(truncate("日本語", 5), "日本…");
    assert_eq!(truncate("日本語", 6), "日本語");
    assert_eq!(truncate("🧭🧭", 3), "🧭…");
    assert_eq!(truncate("abc", 5), "abc");
    assert_eq!(truncate("abc", 0), "");
}

/// Middle ellipsis budgets both halves by cells, so a CJK path's head and tail
/// stay inside the column instead of the tail being silently dropped.
#[test]
fn middle_truncate_budgets_grapheme_cells_for_cjk() {
    assert_eq!(middle_truncate("日本語/アカウント", 12), "日本語…ント");
    assert_eq!(middle_truncate("🧭🧭🧭🧭", 5), "🧭…🧭");
    // ASCII stays byte-identical to the old char budget.
    assert_eq!(
        middle_truncate("~/repos/rs/src/tui/theme.rs", 20),
        "~/repos/rs…/theme.rs"
    );
}

// ── trailing-ellipsis grapheme trim ──────────────────────────────────────

/// `trim_trailing_ellipsis_graphemes` re-concatenates the graphemes the render
/// walk keeps, so a control grapheme the walk drops never shifts a byte cut:
/// `"a\u{1}b…"` keeps `b`, `"\u{1}é…"` keeps `é`, and a plain name only loses
/// its trailing `…`.
#[test]
fn trim_trailing_ellipsis_keeps_control_free_graphemes_whole() {
    assert_eq!(trim_trailing_ellipsis_graphemes("a\u{1}b…"), "ab");
    assert_eq!(trim_trailing_ellipsis_graphemes("\u{1}é…"), "é");
    assert_eq!(trim_trailing_ellipsis_graphemes("abc…"), "abc");
}

/// A 2-cell glyph that does not fit the content budget leaves the `…` inside
/// the column and the pad absorbs the straddle, so `fixed` renders exactly
/// `width` cells.
#[test]
fn fixed_split_pads_the_straddled_wide_glyph() {
    assert_eq!(fixed_split("日本語", 4), ("日…".into(), " ".into()));
}

/// Multi-codepoint graphemes stay whole: `⚠️` (base + VS16) and a ZWJ family
/// are one grapheme each, never split.
#[test]
fn helpers_keep_a_multicodepoint_grapheme_whole() {
    assert_eq!(fixed_split("⚠️⚠️", 3), ("⚠️…".into(), "".into()));
    assert_eq!(truncate("⚠️⚠️", 3), "⚠️…");
    assert_eq!(fixed_split("👨‍👩‍👧👨‍👩‍👧", 3), ("👨‍👩‍👧…".into(), "".into()));
    assert_eq!(truncate("👨‍👩‍👧👨‍👩‍👧", 3), "👨‍👩‍👧…");
}

/// Arabic lam-alef renders per grapheme as two cells though the whole-string
/// width folds it to one; every helper measures per grapheme, so it never
/// overruns its budget.
#[test]
fn helpers_budget_lam_alef_per_grapheme() {
    assert_eq!(truncate("لالالا", 3), "لا…");
    assert_eq!(fixed_split("لالالا", 3), ("لا…".into(), "".into()));
    assert_eq!(middle_truncate("لالالا", 5), "لا…لا");
    assert_eq!(fixed("لا", 2), "لا");
    assert_eq!(fixed("لا", 3), "لا ");
}

/// A halfwidth katakana sound mark (U+FF9E) draws its own cell though
/// `unicode-width` reports it zero (`Grapheme_Extend`), and the buffer
/// advances each grapheme by `CellWidth::cell_width` — `unicode-width` plus
/// one cell per mark. `ｶﾞｶﾞ` is two clusters drawing 2 cells each, so 4 drawn
/// where a per-grapheme `Span::width` sum reads 2: `grapheme_cells` counts 4
/// and `prefix_in_cells` keeps one cluster of a 3-cell budget (the next would
/// draw 4).
#[test]
fn helpers_budget_katakana_sound_marks_by_cell_width() {
    assert_eq!(grapheme_cells("ｶﾞｶﾞ"), 4);
    assert_eq!(grapheme_cells("ｶﾞ"), 2);
    assert_eq!(prefix_in_cells("ｶﾞｶﾞ", 3), ("ｶﾞ".into(), 2));
    assert_eq!(prefix_in_cells("ｶﾞｶﾞ", 4), ("ｶﾞｶﾞ".into(), 4));
}

// ── fetch-state cue ──────────────────────────────────────────────────────
//
// `fetch_cue_color`: amber = serving last-known numbers, red = failed or
// refused, none = live. The overview countdown carries this cue; brackets stay plain dim.

fn cue_profile(status: Option<FetchStatus>) -> (Profile, Option<FetchStatus>) {
    (
        Profile {
            model_picker: None,
            name: "p".into(),
            base_url: None,
            api_key: None,
            auto_start: false,
            usage_probe: false,
            usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
            env: std::collections::BTreeMap::new(),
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
        status,
    )
}

fn cue_window(util: f64) -> UsageWindow {
    UsageWindow {
        utilization: util,
        resets_at: None,
    }
}

#[test]
fn cue_amber_on_cached_and_rate_limited() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (p, s) = cue_profile(Some(FetchStatus::Cached));
    assert_eq!(fetch_cue_color(&p, s), Some(theme::warning_color()));
    let (p, s) = cue_profile(Some(FetchStatus::RateLimited));
    assert_eq!(fetch_cue_color(&p, s), Some(theme::warning_color()));
}

#[test]
fn cue_red_on_failed() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (p, s) = cue_profile(Some(FetchStatus::Failed));
    assert_eq!(fetch_cue_color(&p, s), Some(theme::danger_color()));
}

/// A refused setup token freezes the figures as a failed fetch does, so the
/// row says so the same way.
#[test]
fn cue_red_on_a_refused_setup_token() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (p, s) = cue_profile(Some(FetchStatus::AuthExpired));
    assert_eq!(fetch_cue_color(&p, s), Some(theme::danger_color()));
}

#[test]
fn cue_absent_when_live_or_never_fetched() {
    let (p, s) = cue_profile(Some(FetchStatus::Fresh));
    assert_eq!(fetch_cue_color(&p, s), None);
    let (p, s) = cue_profile(None);
    assert_eq!(fetch_cue_color(&p, s), None);
}

/// API-key/provider rows have no oauth fetch leg — a stray status must not
/// paint their brackets.
#[test]
fn cue_absent_for_api_key_profiles() {
    let (mut p, s) = cue_profile(Some(FetchStatus::Failed));
    p.base_url = Some("https://api.example.com".into());
    assert_eq!(fetch_cue_color(&p, s), None);
}

#[test]
fn brackets_stay_dim_regardless_of_fetch_state() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = cue_window(50.0);
    let spans = window_summary_spans_bracketed(
        Some(&w),
        17,
        0,
        true,
        None,
        ResetFmt::default(),
        false,
        0,
        0,
        false,
    );
    assert_eq!(spans[0].content, "[");
    assert_eq!(spans[0].style.fg, theme::dim().fg);
    assert_eq!(spans[2].content, "]");
    assert_eq!(spans[2].style.fg, theme::dim().fg);
}

/// A failed fetch with nothing cached renders only `—`, styled faint like any
/// other no-data cell — the cue lives on the overview countdown instead.
#[test]
fn no_data_dash_stays_faint() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let spans = window_summary_spans_bracketed(
        None,
        17,
        0,
        true,
        None,
        ResetFmt::default(),
        false,
        0,
        0,
        false,
    );
    // 17 wide: the 10-cell bar + 2 brackets + 1 gap leave the 13-cell dash span.
    assert_eq!(spans[0].content, "            —");
    assert_eq!(spans[0].style.fg, theme::faint().fg);
}

// ── Overview tier chip ──────────────────────────────────────────────────────

/// The Overview kind column takes the same `—` every other no-data cell uses
/// once no tier is known. The bare "Claude" it used to print sat in a column
/// read side by side against real tiers, so it scanned as a plan of its own.
///
/// Asserted against `NO_DATA`, not a second copy of the literal, because
/// `overview.rs` decides whether to animate the cell by comparing this return
/// value to that const. A glyph change that moved only one of the two would stop
/// the no-animation branch firing with nothing else red.
#[test]
fn account_type_label_dashes_an_unfetched_plan() {
    assert_eq!(NO_DATA, "—", "the house no-data glyph");

    let unfetched = crate::testutil::blank_profile(&crate::profile::ProfileName::from("a"));
    assert_eq!(account_type_label(&unfetched, None), NO_DATA);

    let mut unclassified = crate::testutil::blank_profile(&crate::profile::ProfileName::from("b"));
    unclassified.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: None,
            scopes: None,
            subscription_type: Some("something_new".into()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    assert_eq!(account_type_label(&unclassified, None), NO_DATA);
}

/// A server plan name is an answer on its own: an unclassified tier beside it
/// still shows the name, never the no-data dash.
#[test]
fn account_type_label_shows_the_server_name_of_an_unclassified_tier() {
    let profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from("u"));
    let mut usage = serde_json::to_value(crate::usage::UsageInfo::default()).expect("serializes");
    usage["plan"] = serde_json::json!({"tier": "Unknown", "plan_display_name": "Ultra Lite"});
    let usage: crate::usage::UsageInfo = serde_json::from_value(usage).expect("reads");
    assert_eq!(account_type_label(&profile, Some(&usage)), "Ultra Lite");
}

/// The other direction: a fetched tier still loses only its `Claude ` prefix,
/// `Free` is untouched, and an api-key profile still reads `API`.
#[test]
fn account_type_label_keeps_every_known_tier() {
    let plan = |tier| crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            tier,
            plan_display_name: None,
            subscription_status: None,
            codex_plan: None,
            email: None,
        }),
        ..Default::default()
    };

    let max = crate::testutil::blank_profile(&crate::profile::ProfileName::from("a"));
    let max_usage = plan(crate::usage::PlanTier::Max(Some(20)));
    assert_eq!(account_type_label(&max, Some(&max_usage)), "Ultra");

    let named = crate::testutil::blank_profile(&crate::profile::ProfileName::from("n"));
    let mut named_usage =
        serde_json::to_value(plan(crate::usage::PlanTier::Max(Some(5)))).expect("serializes");
    named_usage["plan"]["plan_display_name"] = serde_json::json!("Ultra Lite");
    let named_usage: crate::usage::UsageInfo =
        serde_json::from_value(named_usage).expect("reads back");
    assert_eq!(
        account_type_label(&named, Some(&named_usage)),
        "Ultra Lite",
        "the server's plan name outranks the local map"
    );

    let free = crate::testutil::blank_profile(&crate::profile::ProfileName::from("b"));
    let free_usage = plan(crate::usage::PlanTier::Free);
    assert_eq!(account_type_label(&free, Some(&free_usage)), "Free");

    let mut api = crate::testutil::blank_profile(&crate::profile::ProfileName::from("c"));
    api.base_url = Some("https://api.deepseek.com/anthropic".into());
    assert_eq!(account_type_label(&api, None), "API");
}

// ── Reset display (issue #39) ───────────────────────────────────────────────
//
// `clock_text` and the three compositions are pure, so these pin exact strings
// without depending on the box's timezone. The zone lookup itself
// (`local_clock`) is a single chrono call over them.

use chrono::NaiveDate;

fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d)
        .expect("valid date")
        .and_hms_opt(h, min, 0)
        .expect("valid time")
}

#[test]
fn clock_text_drops_the_day_on_todays_date() {
    let now = at(2026, 6, 21, 8, 5);
    assert_eq!(
        clock_text(at(2026, 6, 21, 21, 20), now, ClockFormat::H24, Day::Qualify),
        "21:20"
    );
    assert_eq!(
        clock_text(at(2026, 6, 21, 21, 20), now, ClockFormat::H12, Day::Qualify),
        "9:20pm"
    );
}

/// 12-hour notation has no zero hour and no 0 o'clock: midnight and noon both
/// read `12`, and the meridiem is what separates them.
#[test]
fn clock_text_h12_handles_midnight_and_noon() {
    let now = at(2026, 6, 21, 8, 5);
    assert_eq!(
        clock_text(at(2026, 6, 21, 0, 5), now, ClockFormat::H12, Day::Qualify),
        "12:05am"
    );
    assert_eq!(
        clock_text(at(2026, 6, 21, 12, 5), now, ClockFormat::H12, Day::Qualify),
        "12:05pm"
    );
    // The same two instants stay unambiguous in 24-hour, zero-padded.
    assert_eq!(
        clock_text(at(2026, 6, 21, 0, 5), now, ClockFormat::H24, Day::Qualify),
        "00:05"
    );
    assert_eq!(
        clock_text(at(2026, 6, 21, 12, 5), now, ClockFormat::H24, Day::Qualify),
        "12:05"
    );
}

/// The day qualifier is what makes a 7d window's reset readable. A weekday
/// alone only works while it can't wrap onto today's own name, so day 7 and
/// beyond takes the date instead.
#[test]
fn clock_text_qualifies_the_day_by_distance() {
    let now = at(2026, 6, 21, 8, 5); // a sunday
    assert_eq!(
        clock_text(at(2026, 6, 22, 21, 20), now, ClockFormat::H24, Day::Qualify),
        "mon 21:20"
    );
    assert_eq!(
        clock_text(at(2026, 6, 27, 21, 20), now, ClockFormat::H24, Day::Qualify),
        "sat 21:20"
    );
    assert_eq!(
        clock_text(at(2026, 6, 28, 21, 20), now, ClockFormat::H24, Day::Qualify),
        "jun 28, 21:20"
    );
    // An instant already past never borrows a weekday it would share with today.
    assert_eq!(
        clock_text(at(2026, 6, 19, 21, 20), now, ClockFormat::H24, Day::Qualify),
        "jun 19, 21:20"
    );
}

/// The countdown never disappears: an unresolvable stamp (or the setting off)
/// falls back to it on every surface, in every mode.
#[test]
fn every_surface_falls_back_to_the_countdown_without_a_clock() {
    for display in [
        ResetDisplay::Relative,
        ResetDisplay::Clock,
        ResetDisplay::Both,
    ] {
        assert_eq!(phrase_text("40m", None, display), "resets in 40m");
        assert_eq!(pill_text("40m", None, display), "40m");
        assert_eq!(column_text("40m", None, display), "40m");
    }
}

#[test]
fn each_surface_words_the_clock_its_own_way() {
    let at = Some("21:20");
    assert_eq!(
        phrase_text("40m", at, ResetDisplay::Clock),
        "resets at 21:20"
    );
    assert_eq!(
        phrase_text("40m", at, ResetDisplay::Both),
        "resets in 40m (21:20)"
    );
    // The pill's `until` keeps a bare stamp from reading as when the block began.
    assert_eq!(pill_text("40m", at, ResetDisplay::Clock), "until 21:20");
    assert_eq!(pill_text("40m", at, ResetDisplay::Both), "40m (21:20)");
    // The overview wraps its own parens, so `both` joins on `·`, not a nested pair.
    assert_eq!(column_text("40m", at, ResetDisplay::Clock), "21:20");
    assert_eq!(column_text("40m", at, ResetDisplay::Both), "40m · 21:20");
}

/// The stock relative form is never fit-checked, so the overview column renders
/// exactly what it did before the setting existed — including the countdowns
/// that already ran a cell over the 26-wide column.
#[test]
fn relative_reset_suffix_ignores_the_column_width() {
    let fmt = ResetFmt::default();
    for width in [0, 17, 26, 120] {
        assert_eq!(reset_suffix(2400, fmt, width, false), " (40m)");
    }
    assert_eq!(reset_suffix(6 * 86400 + 82800, fmt, 26, false), " (6d 23h)");
}

/// A stamp that doesn't fit the column degrades to the bare countdown rather
/// than overflowing the row.
#[test]
fn clock_reset_suffix_degrades_when_the_column_is_too_narrow() {
    let fmt = ResetFmt {
        display: ResetDisplay::Both,
        clock: ClockFormat::H24,
    };
    let roomy = reset_suffix(2400, fmt, 120, false);
    assert!(
        roomy.starts_with(" (40m · ") && roomy.ends_with(')'),
        "a wide column carries both halves, got {roomy}"
    );
    assert_eq!(
        reset_suffix(2400, fmt, 9, false),
        " (40m)",
        "the 9 cells a 26-wide column leaves its bar block can't fit a stamp: \
         fall back to the countdown"
    );
}

/// An overdue reset must not be dressed up as a future time. `/usage` data
/// outlives its window whenever a fetch fails, and `resets at 17:42` at 19:42 is
/// a wrong claim rather than a cosmetic one — every surface drops back to the
/// countdown, which already reads `now` there.
#[test]
fn an_overdue_reset_never_renders_a_clock() {
    for display in [ResetDisplay::Clock, ResetDisplay::Both] {
        let fmt = ResetFmt {
            display,
            clock: ClockFormat::H24,
        };
        for overdue in [0, -60, -3 * 86400] {
            assert_eq!(
                reset_phrase(overdue, fmt),
                "resets in now",
                "{display:?} at {overdue}s must not promise a past instant"
            );
            assert_eq!(reset_pill(overdue, fmt), "now");
            assert_eq!(reset_column(overdue, fmt), "now");
            assert_eq!(reset_resume(overdue, fmt), "in ~now");
        }
    }
}

/// The all-exhausted caption reads `resumes: kerry <tail>`. Its `~` rides the
/// countdown alone — the stamp comes from a stored `resets_at`, not an estimate.
#[test]
fn the_resume_caption_keeps_its_tilde_on_the_countdown() {
    let at = Some("21:20");
    assert_eq!(resume_text("4h 0m", None, ResetDisplay::Both), "in ~4h 0m");
    assert_eq!(resume_text("4h 0m", at, ResetDisplay::Clock), "at 21:20");
    assert_eq!(
        resume_text("4h 0m", at, ResetDisplay::Both),
        "in ~4h 0m (21:20)"
    );
}

/// The overview column is the tightest surface on screen, so the stamp has to
/// fit the WORST product of a countdown and a clock, not the friendliest one:
/// a 7d window resetting days out, in 12-hour notation, past midnight. Pins the
/// budget `OverviewWidths` sizes its wide tier from.
#[test]
fn the_widest_column_text_still_fits_the_wide_overview_tier() {
    // `36` wide tier − 17 bar block − 3 for the wrapping ` (…)`.
    const BUDGET: usize = 36 - 17 - 3;
    let worst_both = column_text("6d 23h", Some("12:05am"), ResetDisplay::Both);
    assert_eq!(worst_both, "6d 23h · 12:05am");
    assert!(
        worst_both.chars().count() <= BUDGET,
        "the widest `both` column must fit: {worst_both}"
    );
    // Clock-only has no countdown to carry the day, so it keeps the qualifier —
    // and the date form is the widest thing it can produce.
    let worst_clock = column_text("6d 23h", Some("jul 26, 12:05am"), ResetDisplay::Clock);
    assert!(
        worst_clock.chars().count() <= BUDGET,
        "the widest `clock` column must fit: {worst_clock}"
    );
}

/// The fill's stamp room is a constant per display mode, notation and window:
/// the widest suffix `reset_suffix` can draw, hand-built from `clock_text`'s
/// longest time (`12:59pm`, `21:59`), its longest day qualifier (the date
/// form `sep 30, `, reached by a 7d window seven days out) and
/// `humanize_duration`'s longest forms (`4h 59m`, `23h 59m`), plus the ` (`
/// and `)` wrapper and `both`'s ` · ` join.
#[test]
fn the_worst_suffix_is_the_widest_stamp_each_window_draws() {
    let cases = [
        (ResetDisplay::Relative, ClockFormat::H24, (9, 10)),
        // A 5h reset crosses at most one local midnight, so its stamp carries
        // a weekday at most: `wed 21:59`, `wed 12:59pm`.
        (ResetDisplay::Clock, ClockFormat::H24, (12, 16)),
        (ResetDisplay::Clock, ClockFormat::H12, (14, 18)),
        (ResetDisplay::Both, ClockFormat::H24, (17, 18)),
        (ResetDisplay::Both, ClockFormat::H12, (19, 20)),
    ];
    for (display, clock, want) in cases {
        let fmt = ResetFmt { display, clock };
        assert_eq!(
            reset_suffix_worst(fmt),
            want,
            "{display:?} in {clock:?}: the widest suffix each window draws"
        );
        // The constant also covers every suffix the formatter actually draws
        // inside each window, whatever hour the run lands on.
        let sweep = [
            1i64,
            299,
            300,
            3_599,
            4 * 3_600 + 59 * 60,
            10 * 3_600 + 20 * 60,
            23 * 3_600 + 59 * 60,
            6 * 86_400 + 23 * 3_600,
            7 * 86_400,
        ];
        for (window, worst) in [(5 * 3_600, want.0), (7 * 86_400, want.1)] {
            for secs in sweep.into_iter().filter(|&secs| secs <= window) {
                let drawn = grapheme_cells(&reset_suffix(secs, fmt, usize::MAX, false));
                assert!(
                    drawn <= worst,
                    "{display:?} in {clock:?} at {secs}s: {drawn} cells over the {worst}-cell room"
                );
            }
        }
    }
}

/// The `·` joining a countdown to its stamp in the overview column stays neutral
/// (inherits the paragraph's base style). A drain-colored reset then reads as a
/// styled run broken by a plain separator instead of a solid colored bar, and
/// the drain hue stays on the numbers it signals. Only `both` mode produces one.
#[test]
fn overview_reset_middle_dot_stays_uncolored_in_both_mode() {
    use ratatui::style::Color;
    // One pinned clock feeds both the fixture and the render, so the span
    // assertions below can never race a wall-clock tick (the old fixture and
    // `reset_in_secs` each read `now_epoch_secs()` independently, and a second
    // landing between them pushed the countdown to `39m` under load).
    let now = crate::usage::now_epoch_secs();
    let w = UsageWindow {
        utilization: 40.0,
        resets_at: Some(crate::usage::epoch_secs_to_iso(now + 40 * 60)),
    };
    let fmt = ResetFmt {
        display: ResetDisplay::Both,
        clock: ClockFormat::H24,
    };
    let drain = Color::Yellow;
    let spans = window_summary_spans_bracketed_at(
        Some(&w),
        160,
        true,
        Some(Style::default().fg(drain)),
        fmt,
        false,
        now,
    );
    let dot = spans
        .iter()
        .find(|s| s.content == " · ")
        .expect("`both` joins the countdown and stamp on a raw separator");
    assert!(
        dot.style.fg.is_none(),
        "the middle dot carries no color, got {:?}",
        dot.style.fg
    );
    assert!(
        spans
            .iter()
            .find(|s| s.content.contains("40m"))
            .is_some_and(|s| s.style.fg == Some(drain)),
        "the countdown keeps the drain color"
    );
    assert!(
        spans
            .iter()
            .any(|s| s.style.fg == Some(drain) && s.content.contains(':')),
        "the stamp keeps the drain color"
    );

    // No other mode emits a separator span, so the suffix lands as one span.
    for no_dot in [
        ResetFmt {
            display: ResetDisplay::Relative,
            clock: ClockFormat::H24,
        },
        ResetFmt {
            display: ResetDisplay::Clock,
            clock: ClockFormat::H24,
        },
    ] {
        let single = window_summary_spans_bracketed(
            Some(&w),
            160,
            0,
            true,
            None,
            no_dot,
            false,
            0,
            0,
            false,
        );
        assert!(
            !single.iter().any(|s| s.content == " · "),
            "no separator without a countdown+stamp pair"
        );
    }
}

// ── stale (past-reset) predicate ────────────────────────────────────────
//
// `is_past_reset`: true once the window's stored reset instant has passed,
// so its utilization is a frozen pre-reset reading awaiting the next fetch.

fn reset_window(offset_secs: i64) -> UsageWindow {
    UsageWindow {
        utilization: 50.0,
        resets_at: Some(crate::usage::epoch_secs_to_iso(
            crate::usage::now_epoch_secs() + offset_secs,
        )),
    }
}

#[test]
fn is_past_reset_true_once_the_stamp_has_passed() {
    assert!(is_past_reset(&reset_window(-60)));
}

#[test]
fn is_past_reset_false_while_the_stamp_is_future() {
    assert!(!is_past_reset(&reset_window(60)));
}

#[test]
fn is_past_reset_false_with_no_reset_stamp() {
    let w = UsageWindow {
        utilization: 50.0,
        resets_at: None,
    };
    assert!(!is_past_reset(&w));
}

/// The exact boundary: a reset instant equal to `now` counts as past
/// (`secs <= 0`), not future.
#[test]
fn is_past_reset_true_at_the_exact_boundary() {
    assert!(is_past_reset(&reset_window(0)));
}

/// `stale` fades only the fill + `%` spans to `theme::faint()`; the brackets
/// and the reset suffix keep their own styling either way. Fixture holds real
/// (non-zero) fill so a color swap is observable — a mutation dropping the
/// fade must red this.
#[test]
fn stale_window_fades_only_fill_and_percent() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let w = reset_window(-60);
    // A non-faint reset_style so the "reset suffix unchanged" assertion below can
    // actually red: with `None` the suffix defaults to faint on both calls, hiding
    // a mutation that leaked `stale` into the reset color.
    let reset = Some(theme::warning());
    let live = window_summary_spans_bracketed(
        Some(&w),
        26,
        0,
        true,
        reset,
        ResetFmt::default(),
        false,
        0,
        0,
        false,
    );
    let stale = window_summary_spans_bracketed(
        Some(&w),
        26,
        0,
        true,
        reset,
        ResetFmt::default(),
        true,
        0,
        0,
        false,
    );

    // spans[0] = `[`, [1] = fill, [2] = `]`, [3] = ` XX%`, [4..] = reset suffix.
    assert_eq!(live[1].content, "█████░░░░░");
    assert_ne!(
        live[1].style.fg,
        theme::faint().fg,
        "the live fixture must carry a real util color, not already-faint"
    );
    assert_eq!(stale[1].content, live[1].content, "fill glyphs unchanged");
    assert_eq!(stale[1].style.fg, theme::faint().fg, "fill fades stale");
    assert_eq!(stale[3].style.fg, theme::faint().fg, "% fades stale");

    // Brackets and the reset suffix are untouched by staleness.
    assert_eq!(stale[0].style.fg, live[0].style.fg, "`[` unchanged");
    assert_eq!(stale[2].style.fg, live[2].style.fg, "`]` unchanged");
    assert_eq!(
        stale[4..].iter().map(|s| s.style.fg).collect::<Vec<_>>(),
        live[4..].iter().map(|s| s.style.fg).collect::<Vec<_>>(),
        "reset suffix unchanged"
    );
}

/// The 30-day arm edge of `relative_age`, which the ladder pin in
/// `tui_render_chain.rs` walks straight past: it steps 30s / 5m30 / 2h30 /
/// 3d12h / 12d and then jumps to a fixed 2023 epoch, so nothing sits near the
/// cutover and `days < 30` is free to become `days < 31`.
///
/// Both fixtures sit HALF A DAY off the boundary, so the wall clock cannot walk
/// either across it between building the fixture and rendering it. The date
/// arm renders the contract's absolute ISO date (`YYYY-MM-DD`, no time) in the
/// local wall clock; the expected string derives through chrono's own `format`
/// rather than the crate's formatter, so the pin is a second derivation of the
/// same claim, not a copy of the code's arithmetic — it holds in any zone, UTC
/// included (local equals UTC there, and the contract is satisfied by either).
/// The literal date is also pinned against a fixed epoch through the chain
/// surface by `the_last_swap_age_renders_one_unit_and_a_date_past_thirty_days`;
/// what this owns is the branch.
///
/// `relative_age` also feeds the status tab's incident ages (the list row and
/// the detail header), so the arm protects three surfaces, not one.
#[test]
fn relative_age_switches_to_an_iso_date_at_thirty_days() {
    const DAY_MS: u64 = 86_400_000;
    const HALF_DAY_MS: u64 = 43_200_000;
    let ago = |ms: u64| crate::usage::now_ms().saturating_sub(ms);

    // 29d12h — the last age still inside the relative arm, floored to 4 weeks.
    assert_eq!(relative_age(ago(29 * DAY_MS + HALF_DAY_MS)), "4w ago");

    // 30d12h — the first age past it. `days < 31` renders `4w ago` here.
    let at_ms = ago(30 * DAY_MS + HALF_DAY_MS);
    let dated = relative_age(at_ms);
    let local = chrono::DateTime::from_timestamp((at_ms / 1000) as i64, 0)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(dated, local, "30d12h must take the ISO date arm");

    // Where the fixture instant's local date differs from its UTC one, the UTC
    // date must NOT be the answer: a date that regressed to UTC digits would
    // still equal the local one on a UTC box, and where the two spellings
    // coincide there is no second spelling to ban. The condition compares
    // spellings, never the run-instant offset: a DST zone can read +00 at the
    // fixture instant and nonzero now (the trap `sessions_cli`'s stamp pin
    // records), and the offset read would fire the guard over two identical
    // spellings.
    let utc = chrono::DateTime::from_timestamp((at_ms / 1000) as i64, 0)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    if local != utc {
        assert_ne!(
            dated, utc,
            "the arm rendered the UTC date, not local wall clock: {dated:?}"
        );
    }
}

/// P1: the bracketed window bar labels its reading with at most two
/// nearest-rounded decimals at every width branch: 73.42 never prints a
/// fabricated `73%`, float residue never leaks, 99.999 rounds to `100%`.
#[test]
fn the_bracketed_bar_label_keeps_two_rounded_decimals() {
    let cases = [
        (73.42, "73.42%"),
        (1.000_000_000_000_000_9, "1%"),
        (99.999, "100%"),
    ];
    for width in [30, 20, 14, 8] {
        for (utilization, want) in cases {
            let window = UsageWindow {
                utilization,
                resets_at: None,
            };
            let spans = window_summary_spans_bracketed_at(
                Some(&window),
                width,
                true,
                None,
                ResetFmt::default(),
                false,
                0,
            );
            let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(
                text.split_whitespace().last(),
                Some(want),
                "{utilization} at width {width}: {text:?}"
            );
        }
    }
}

/// The Usage tab's plan-end phrase: the day it falls on and how many days
/// away, `today` for one due today, the bare day for one already past, and
/// the year for a day more than half a year out.
#[test]
fn plan_end_text_names_the_day_and_the_days_left() {
    let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let today = day(2026, 11, 4);
    assert_eq!(
        plan_end_text(PlanEnd::Ends(day(2026, 11, 20)), today),
        "ends nov 20 (16d)"
    );
    assert_eq!(plan_end_text(PlanEnd::Ends(today), today), "ends today");
    assert_eq!(
        plan_end_text(PlanEnd::Ends(day(2026, 11, 2)), today),
        "ended nov 2"
    );
    assert_eq!(
        plan_end_text(PlanEnd::Ends(day(2027, 8, 1)), today),
        "ends aug 1, 2027 (270d)"
    );
    assert_eq!(
        plan_end_text(PlanEnd::Renews(day(2026, 12, 15)), today),
        "renews dec 15 (41d)"
    );
}
