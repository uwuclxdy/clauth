#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The Setup-tab `model` row is a segmented alias cycle sharing the Config-tab
//! contract: bare labels when blurred, the active option bracketed only on focus
//! (the row widens by 2 on focus — the bracket pair is the only width change).
//! Plus the pane's action rows, which take the `+ new`-row focus promotion.

use super::*;
use ratatui::style::Modifier;

fn line_text(line: &Line<'static>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// Wide enough that no row wraps: these pins are about one line's geometry.
const WIDE: usize = 200;

/// [`detail_row`] in a pane wide enough that the row is one line.
fn one_row(
    row: ConfigRow,
    selected: bool,
    editing: bool,
    armed_action: Option<ConfigRow>,
    snap: &Snap,
    input: &InputState,
) -> Line<'static> {
    let mut lines = detail_row(row, selected, editing, armed_action, snap, input, WIDE);
    assert_eq!(lines.len(), 1, "a wide pane holds the row on one line");
    lines.remove(0)
}

/// [`model_cycle_lines`] in a pane wide enough that the row is one line.
fn model_line(arrow: Span<'static>, current: &str, selected: bool) -> Line<'static> {
    let mut lines = model_cycle_lines(arrow, current, selected, WIDE);
    assert_eq!(lines.len(), 1, "a wide pane holds the row on one line");
    lines.remove(0)
}

/// [`effort_cycle_lines`] in a pane wide enough that the row is one line.
fn effort_line(arrow: Span<'static>, current: &str, selected: bool) -> Line<'static> {
    let mut lines = effort_cycle_lines(arrow, current, selected, WIDE, false);
    assert_eq!(lines.len(), 1, "a wide pane holds the row on one line");
    lines.remove(0)
}

// Blurred: bare labels, no brackets anywhere. Focused: the active preset wraps
// in `[]` and that bracket pair is the only width change (the old shape padded
// the blurred active option to ` label `, so blurred==focused in width — this
// delta is the contract).
#[test]
fn model_cycle_brackets_the_active_option_only_on_focus() {
    let arrow = Span::raw("  ");
    let blurred = line_text(&model_line(arrow.clone(), "sonnet", false));
    let focused = line_text(&model_line(arrow, "sonnet", true));

    assert!(
        blurred.contains("sonnet"),
        "active preset renders when blurred: {blurred}"
    );
    assert!(!blurred.contains('['), "blurred stays bare: {blurred}");
    assert!(
        focused.contains("[sonnet]"),
        "focused brackets the active preset: {focused}"
    );
    assert_eq!(
        focused.chars().count(),
        blurred.chars().count() + 2,
        "the bracket pair is the only width change on focus"
    );
}

/// While the `model` row names one model the effort row edits that model's
/// level, which Claude Code keeps only as low, medium, high or xhigh: the
/// cycle drops `max`, and an account-wide `max` left on the scalar shows as
/// the custom value it now is.
#[test]
fn a_models_own_effort_cycle_has_no_max() {
    let per_model = |current| {
        let mut lines = effort_cycle_lines(Span::raw("  "), current, false, WIDE, true);
        assert_eq!(lines.len(), 1, "a wide pane holds the row on one line");
        line_text(&lines.remove(0))
    };
    let options: Vec<String> = per_model("high")
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    assert_eq!(options, ["unset", "low", "medium", "high", "xhigh"]);
    assert!(per_model("max").contains("max"), "{}", per_model("max"));
    assert!(
        line_text(&effort_line(Span::raw("  "), "", false)).contains("max"),
        "the account-wide cycle keeps max"
    );
}

#[test]
fn model_cycle_lists_fable_first_after_default() {
    let line = line_text(&model_line(Span::raw("  "), "", false));
    let options = line
        .trim_start()
        .strip_prefix("model")
        .expect("the row opens on its key");
    assert_eq!(
        options.split_whitespace().collect::<Vec<_>>(),
        ["default", "fable", "opus", "sonnet", "haiku", "opusplan"]
    );
}

#[test]
fn effort_cycle_lists_the_presets_after_unset() {
    let line = line_text(&effort_line(Span::raw("  "), "", false));
    let options = line
        .trim_start()
        .strip_prefix("effort")
        .expect("the row opens on its key");
    assert_eq!(
        options.split_whitespace().collect::<Vec<_>>(),
        ["unset", "low", "medium", "high", "xhigh", "max"]
    );
}

#[test]
fn effort_cycle_brackets_the_active_preset_only_on_focus() {
    let arrow = Span::raw("  ");
    let blurred = line_text(&effort_line(arrow.clone(), "high", false));
    let focused = line_text(&effort_line(arrow, "high", true));

    assert!(
        blurred.contains("high"),
        "active preset renders when blurred: {blurred}"
    );
    assert!(!blurred.contains('['), "blurred stays bare: {blurred}");
    assert!(
        focused.contains("[high]"),
        "focused brackets the active preset: {focused}"
    );
    assert_eq!(
        focused.chars().count(),
        blurred.chars().count() + 2,
        "the bracket pair is the only width change on focus"
    );
}

#[test]
fn effort_cycle_trails_a_custom_value_outside_the_presets() {
    let line = line_text(&effort_line(Span::raw("  "), "ultracode", false));
    let options = line
        .trim_start()
        .strip_prefix("effort")
        .expect("the row opens on its key");
    assert_eq!(
        options.split_whitespace().collect::<Vec<_>>(),
        [
            "unset",
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultracode"
        ]
    );
}

// A custom id (no preset match) appends in ACCENT instead of mis-bracketing the
// nearest alias — and stays bracket-free when blurred.
#[test]
fn model_cycle_appends_a_custom_id_without_brackets() {
    let arrow = Span::raw("  ");
    let blurred = line_text(&model_line(arrow.clone(), "claude-fable-5", false));
    let focused = line_text(&model_line(arrow, "claude-fable-5", true));

    assert!(
        blurred.contains("claude-fable-5"),
        "custom id renders: {blurred}"
    );
    assert!(
        !blurred.contains('['),
        "no brackets on a custom id when blurred: {blurred}"
    );
    assert!(
        !focused.contains("[claude-fable-5]"),
        "a custom id is appended, not bracketed: {focused}"
    );
}

// The edit-mode `✎` glyph pairs `ACCENT + bold`, matching the canonical
// pairing shared with the selection caret `❯` — this card rendered
// it accent-only (class bug, fixed at all four edit-glyph render sites).
#[test]
fn edit_glyph_is_bold_like_the_selection_caret() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let snap = Snap::blank("acct");
    let input = InputState::new("x");
    let editing = one_row(ConfigRow::Name, true, true, None, &snap, &input);
    let glyph = &editing.spans[0];
    assert!(
        glyph.style.add_modifier.contains(Modifier::BOLD),
        "edit glyph must be bold: {glyph:?}"
    );
    assert_eq!(
        glyph.style.fg,
        theme::accent().fg,
        "edit glyph stays accent"
    );
}

// The selection caret pairs ACCENT + bold in every other card (chain.rs,
// overview.rs, panes.rs) — this card rendered it accent-only.
#[test]
fn selection_caret_is_bold_like_every_other_card() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let snap = Snap::blank("acct");
    let input = InputState::new("x");
    let line = one_row(ConfigRow::Name, true, false, None, &snap, &input);
    let caret = &line.spans[0];
    assert!(
        caret.style.add_modifier.contains(Modifier::BOLD),
        "selection caret must be bold: {caret:?}"
    );
    assert_eq!(
        caret.style.fg,
        theme::accent().fg,
        "selection caret stays accent"
    );
}

/// The pane's color-identity action rows take the `+ new`-row promotion: bold
/// when the cursor is on it, and the accent (or success) color held throughout,
/// since the color is the row's identity and never promotes to `TEXT`. Before
/// this they were bare labels that looked identical focused and blurred, leaving
/// only the row tint to carry focus. `delete account` / `log out` are NOT in
/// this set: their always-bold `DANGER` is a fixed destructive cue that must
/// persist whether or not the row is focused.
#[test]
fn action_rows_bold_on_select_and_keep_their_color() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut snap = Snap::blank("+ new account");
    let input = InputState::new("");
    // (row, the style the label holds in both states)
    let cases: [(ConfigRow, Style); 4] = [
        (ConfigRow::EnvAdd, theme::accent()),
        (ConfigRow::ModelOverrideAdd, theme::accent()),
        (ConfigRow::Create, theme::accent()),
        (ConfigRow::Login, theme::accent()),
    ];
    for (row, want) in cases {
        let blurred = one_row(row, false, false, None, &snap, &input);
        let focused = one_row(row, true, false, None, &snap, &input);
        let (b, f) = (&blurred.spans[1], &focused.spans[1]);
        assert_eq!(
            b.content, f.content,
            "{row:?}: focus must not change the label text"
        );
        assert!(
            !b.style.add_modifier.contains(Modifier::BOLD),
            "{row:?}: a blurred action row must not be bold"
        );
        assert!(
            f.style.add_modifier.contains(Modifier::BOLD),
            "{row:?}: a selected action row promotes to bold"
        );
        assert_eq!(b.style.fg, want.fg, "{row:?}: blurred keeps its color");
        assert_eq!(
            f.style.fg, want.fg,
            "{row:?}: the color is the row's identity, so focus never recolors it"
        );
    }

    // The `✓ logged in` state is the same row in SUCCESS — same promotion rule.
    snap.captured = true;
    let blurred = one_row(ConfigRow::Login, false, false, None, &snap, &input);
    let focused = one_row(ConfigRow::Login, true, false, None, &snap, &input);
    assert!(line_text(&focused).contains("✓ logged in"));
    assert!(!blurred.spans[1].style.add_modifier.contains(Modifier::BOLD));
    assert!(focused.spans[1].style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(focused.spans[1].style.fg, theme::success().fg);
}

/// Setup hints follow their row's current value — auto-start flips on/off, the
/// base-url hint flips between the claude.ai and custom-endpoint phrasings.
#[test]
fn setup_hints_follow_the_row_value() {
    let mut snap = Snap::blank("a");

    snap.auto_start = true;
    let on = row_hint(ConfigRow::AutoStart, &snap, "").unwrap();
    assert_eq!(
        on,
        "sends a 1-token request to Haiku at every 5h usage reset"
    );
    snap.auto_start = false;
    let off = row_hint(ConfigRow::AutoStart, &snap, "").unwrap();
    assert_eq!(off, "5h usage window stays closed after reset");

    // A plan with no 5h limit: both auto-start states say nothing is sent, and
    // the probe hints stop naming a window the plan does not have.
    snap.no_five_hour_limit = true;
    for auto_start in [true, false] {
        snap.auto_start = auto_start;
        assert_eq!(
            row_hint(ConfigRow::AutoStart, &snap, "").unwrap(),
            "this plan has no 5h limit, so nothing is sent",
            "marked, auto-start {auto_start}"
        );
    }
    snap.auto_start = false;
    snap.usage_probe = true;
    assert_eq!(
        row_hint(ConfigRow::UsageProbe, &snap, "").unwrap(),
        "a 1-token request to Haiku reads usage",
        "marked, probe on"
    );
    snap.usage_probe = false;
    assert_eq!(
        row_hint(ConfigRow::UsageProbe, &snap, "").unwrap(),
        "usage goes unread; a probe is a 1-token request to Haiku",
        "marked, probe off"
    );
    snap.no_five_hour_limit = false;

    snap.base_url = String::new();
    let empty = row_hint(ConfigRow::BaseUrl, &snap, "").unwrap();
    assert_eq!(
        empty,
        "leave empty for a Claude account, or set an API endpoint"
    );
    snap.base_url = "https://api.example.com".into();
    let set = row_hint(ConfigRow::BaseUrl, &snap, "").unwrap();
    assert_eq!(
        set,
        "the API endpoint this account calls instead of claude.ai"
    );
}

/// The plan verdict the hints read comes from the unpicked OAuth store alone:
/// a picked reading saying otherwise (a hybrid's provider side) moves nothing.
#[test]
fn the_no_five_hour_verdict_reads_the_oauth_store_not_the_picked_reading() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState, ProfileName};
    use crate::usage::UsageInfo;

    let name = ProfileName::from("acct");
    let app = App::new(AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            preset_binds_offered: Some(crate::presets::builtin_binds_digest()),
            ..AppState::default()
        },
        profiles: vec![crate::testutil::blank_profile(&name)],
    });
    let marked = UsageInfo {
        no_five_hour_limit: true,
        ..Default::default()
    };
    let readings = |oauth: bool, picked: bool| {
        let mut r = ReadingsSnapshot::default();
        let pick = |on: bool| {
            if on {
                marked.clone()
            } else {
                UsageInfo::default()
            }
        };
        r.oauth.insert(name.to_string(), pick(oauth));
        r.usage.insert(name.to_string(), pick(picked));
        r
    };
    for (oauth, picked) in [(true, false), (false, true), (true, true), (false, false)] {
        let snap = build_snap(&app, &readings(oauth, picked), true);
        assert_eq!(snap.title, "acct", "the snap is the account's own");
        assert_eq!(
            snap.no_five_hour_limit, oauth,
            "oauth marked {oauth}, picked marked {picked}"
        );
    }
}

/// `build_snap` derives `auth_broken` from `AppState::auth_broken` (the
/// renderer's dim for a quarantined login), driven through a real `App`,
/// never a hand-set `Snap`.
#[test]
fn an_auth_broken_quarantine_dims_the_rolling_row_through_the_app() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState, ProfileName};

    let name = ProfileName::from("acct");
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            auth_broken: vec![name.clone()],
            preset_binds_offered: Some(crate::presets::builtin_binds_digest()),
            ..AppState::default()
        },
        profiles: vec![crate::testutil::blank_profile(&name)],
    });
    app.profile_cursor.set(0);
    let snap = build_snap(&app, &app.readings_snapshot(), true);
    assert!(snap.auth_broken, "the quarantine reached the snap");
    assert!(
        snap.rolling_switch_gated(),
        "a quarantined login dims the rolling switch row"
    );
    assert_eq!(
        row_hint(ConfigRow::RollingTokenSwitch, &snap, "").as_deref(),
        Some("cannot switch: this login is dead · log in again first"),
        "the gate line names the dead login"
    );
}

/// A saved base URL an OAuth account does not use (no api key, no env token)
/// shows on the row with a dim inline note, blurred and focused alike, and its
/// help line names where requests really go. A used URL keeps the plain row.
#[test]
fn an_unused_saved_base_url_says_so_on_its_row() {
    let input = InputState::new("");
    let mut snap = Snap::blank("a");
    snap.base_url = "https://y.example".into();
    snap.base_url_unused = true;
    for selected in [false, true] {
        let line = one_row(ConfigRow::BaseUrl, selected, false, None, &snap, &input);
        let text = line_text(&line);
        assert!(
            text.trim_end()
                .ends_with("https://y.example  · unused until an api key is set"),
            "selected={selected}: {text:?}"
        );
        let note = line
            .spans
            .iter()
            .find(|s| s.content.contains("unused until an api key is set"))
            .expect("the note is its own span");
        assert_eq!(note.style.fg, theme::dim().fg, "selected={selected}");
    }
    assert_eq!(
        row_hint(ConfigRow::BaseUrl, &snap, "").as_deref(),
        Some("this account calls claude.ai until it has an api key")
    );

    snap.base_url_unused = false;
    let used = line_text(&one_row(
        ConfigRow::BaseUrl,
        false,
        false,
        None,
        &snap,
        &input,
    ));
    assert!(
        used.trim_end().ends_with("https://y.example"),
        "a used URL carries no note: {used:?}"
    );
    assert_eq!(
        row_hint(ConfigRow::BaseUrl, &snap, "").as_deref(),
        Some("the API endpoint this account calls instead of claude.ai")
    );
}

/// After a keyless base-url commit on an OAuth account the type line still
/// reads `oauth`: the reseeded draft carries the saved URL without routing to
/// it, so it must not flip the endpoint-shaped rows to api.
#[test]
fn a_reseeded_unused_url_draft_keeps_the_oauth_type() {
    use crate::profile::{AppConfig, AppState, ProfileName};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let _home = crate::testutil::HomeSandbox::new();

    let mut profile = crate::profile::Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(oauth_login());
    profile.replace_base_url(Some("https://y.example".to_string()));
    profile.rederive_base_url();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("acct")],
            ..AppState::default()
        },
        profiles: vec![profile],
    });
    app.profile_cursor.set(0);
    // The reseeded draft a commit or ⎋ revert leaves: the saved URL in the
    // buffer, no active field.
    let mut draft = crate::tui::app::build_draft_new();
    draft.base_url = InputState::new("https://y.example");
    app.config_draft = Some(draft);

    let snap = build_snap(&app, &app.readings_snapshot(), false);
    let mut term = Terminal::new(TestBackend::new(200, 20)).unwrap();
    term.draw(|f| {
        draw_settings_rows(
            f,
            f.area(),
            &app,
            &[ConfigRow::Name, ConfigRow::BaseUrl],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: false,
                toast_rects: &[],
            },
        );
    })
    .unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let type_line = rows
        .iter()
        .find(|r| r.starts_with("type"))
        .unwrap_or_else(|| panic!("type row renders:\n{}", rows.join("\n")));
    assert!(
        type_line.trim_end().ends_with("oauth"),
        "the reseeded unused URL keeps the oauth type: {type_line:?}"
    );
}

/// Field rows whose labels self-describe carry no hint (a hint restating the
/// label reads as noise); the siblings that keep one are pinned whole.
#[test]
fn self_describing_rows_have_no_hint_and_sibling_hints_are_pinned() {
    let mut snap = Snap::blank("a");
    for row in [
        ConfigRow::Model,
        ConfigRow::OpusModel,
        ConfigRow::SonnetModel,
        ConfigRow::HaikuModel,
        ConfigRow::FableModel,
        ConfigRow::EnvEntry(0),
        ConfigRow::EnvAdd,
    ] {
        assert_eq!(row_hint(row, &snap, ""), None, "{row:?} carries no hint");
    }
    assert_eq!(
        row_hint(ConfigRow::SubagentModel, &snap, "").as_deref(),
        Some("default subagent model in this account"),
    );
    assert_eq!(
        row_hint(ConfigRow::AdvisorModel, &snap, "").as_deref(),
        Some("server-side advisor model in this account"),
    );
    assert_eq!(
        row_hint(ConfigRow::ModelOverrideAdd, &snap, "").as_deref(),
        Some("set custom model names on this account"),
    );
    assert_eq!(
        row_hint(ConfigRow::ApiKey, &snap, "").as_deref(),
        Some("provided to Claude Code via \"apiKeyHelper\" field"),
    );
    snap.console_login = true;
    assert_eq!(
        row_hint(ConfigRow::Login, &snap, "").as_deref(),
        Some("log into alibaba console to see this account's usage"),
    );
}

/// The effort hint says whether the account holds an effort, since a held one
/// outranks `/effort` in the session. Byte-exact copy.
#[test]
fn the_effort_hint_says_whether_the_account_holds_an_effort() {
    let mut snap = Snap::blank("a");
    snap.effort = "max".into();
    let set = "reasoning effort for this account; /effort can't change it while set";
    for value in ["low", "medium", "high", "xhigh", "max", "ultracode"] {
        assert_eq!(
            row_hint(ConfigRow::Effort, &snap, value).as_deref(),
            Some(set),
            "{value:?}"
        );
    }
    // The trim matches the commit's: a blank buffer commits to unset.
    for value in ["", "  "] {
        assert_eq!(
            row_hint(ConfigRow::Effort, &snap, value).as_deref(),
            Some("no effort set: /effort and Claude Code's default apply"),
            "{value:?}"
        );
    }
}

#[test]
fn the_effort_hint_names_the_table_or_env_override() {
    let mut snap = Snap::blank("acct");
    snap.has_model_effort = true;
    assert_eq!(
        row_hint(ConfigRow::Effort, &snap, "").as_deref(),
        Some("[model_effort] supplies levels for its configured models")
    );
    snap.per_model_effort = true;
    snap.env
        .push(("CLAUDE_CODE_EFFORT_LEVEL".into(), "max".into()));
    assert_eq!(
        row_hint(ConfigRow::Effort, &snap, "high").as_deref(),
        Some("CLAUDE_CODE_EFFORT_LEVEL in [env] overrides the account's effort levels")
    );
}

/// With profiles.toml's `start_effort` set, the hint on an account that sets
/// no effort names the level clauth starts its sessions at (a typed `claude`
/// gets no `--effort`), the same test `model_effort::launch_effort` makes: a
/// blank row (a selected model's included), no `[model_effort]` table, no
/// non-empty `[env]` carrier. Every other row keeps its hint, and with the key
/// unset the blank row keeps today's. Byte-exact copy, one truth-table row per
/// case.
#[test]
fn the_effort_hint_names_the_start_effort_on_an_account_that_sets_none() {
    let starts = "no effort set: clauth starts sessions at max; /effort changes it";
    let account = "reasoning effort for this account; /effort can't change it while set";
    let model = "reasoning effort for this model in this account";
    let no_model_level = "no level for this model: /effort and Claude Code's default apply";
    let table = "[model_effort] supplies levels for its configured models";
    let env = "CLAUDE_CODE_EFFORT_LEVEL in [env] overrides the account's effort levels";
    let unset = "no effort set: /effort and Claude Code's default apply";
    // (start effort, per-model row, [model_effort] set, [env] carrier, row value, hint)
    let cases = [
        (Some("max"), false, false, None, "", starts),
        (Some("max"), false, false, None, "  ", starts),
        (Some("max"), true, false, None, "", starts),
        (Some("max"), false, false, Some(""), "", starts),
        (
            Some("low"),
            false,
            false,
            None,
            "",
            "no effort set: clauth starts sessions at low; /effort changes it",
        ),
        (Some("max"), false, false, None, "high", account),
        (Some("max"), true, false, None, "high", model),
        (Some("max"), false, true, None, "", table),
        (Some("max"), true, true, None, "", no_model_level),
        (Some("max"), false, false, Some("high"), "", env),
        (None, false, false, None, "", unset),
        (None, true, false, None, "", no_model_level),
    ];
    for (start_effort, per_model, has_table, carrier, value, expected) in cases {
        let mut snap = Snap::blank("acct");
        snap.start_effort = start_effort;
        snap.per_model_effort = per_model;
        snap.has_model_effort = has_table;
        if let Some(carrier) = carrier {
            snap.env
                .push(("CLAUDE_CODE_EFFORT_LEVEL".into(), carrier.into()));
        }
        assert_eq!(
            row_hint(ConfigRow::Effort, &snap, value).as_deref(),
            Some(expected),
            "start {start_effort:?}, per-model {per_model}, table {has_table}, \
             [env] {carrier:?}, value {value:?}"
        );
    }
}

/// `build_snap` reads profiles.toml's start effort through
/// `AppState::start_effort` on a saved account and on the `+ new` form alike,
/// trimmed to the level, driven through a real `App`; with the key unset both
/// read `None`.
#[test]
fn the_start_effort_reaches_the_snap_on_both_forms() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState, ProfileName};

    for (start_effort, expected) in [(Some(" max "), Some("max")), (None, None)] {
        let name = ProfileName::from("acct");
        let mut app = App::new(AppConfig {
            state: AppState {
                profiles: vec![name.clone()],
                preset_binds_offered: Some(crate::presets::builtin_binds_digest()),
                start_effort: start_effort.map(str::to_string),
                ..AppState::default()
            },
            profiles: vec![crate::testutil::blank_profile(&name)],
        });
        for (cursor, title) in [(0, "acct"), (1, "+ new account")] {
            app.profile_cursor.set(cursor);
            let snap = build_snap(&app, &app.readings_snapshot(), true);
            assert_eq!(snap.title, title, "cursor {cursor}");
            assert_eq!(snap.start_effort, expected, "{start_effort:?}: {title}");
        }
    }
}

#[test]
fn invalid_model_effort_renders_a_red_value_and_an_inline_reason() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = App::new(crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    });
    let mut snap = Snap::blank("acct");
    snap.per_model_effort = true;
    snap.invalid_effort_entry = true;
    snap.effort = "max".into();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 8)).unwrap();
    term.draw(|frame| {
        draw_settings_rows(
            frame,
            Rect::new(0, 0, 80, 8),
            &app,
            &[ConfigRow::Effort],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: true,
                toast_rects: &[],
            },
        )
    })
    .unwrap();
    let buffer = term.backend().buffer();
    let rows = crate::testutil::buffer_rows(buffer);
    let (y, x) = rows
        .iter()
        .enumerate()
        .find_map(|(y, row)| row.find("max").map(|x| (y, row[..x].chars().count())))
        .unwrap();
    assert_eq!(Some(buffer[(x as u16, y as u16)].fg), theme::danger().fg);
    assert_eq!(rows[y + 1].trim(), "└ low, medium, high or xhigh");
}

/// The set-effort hint at an 80-column terminal: the detail pane is narrower
/// than the copy, so the hint word-wraps onto a second line — every word stays
/// whole and in order, nothing clips.
#[test]
fn the_effort_hint_wraps_not_clips_at_an_80_column_terminal() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut snap = Snap::blank("acct");
    snap.effort = "max".into();
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });

    // The pane the hint wraps to, at a full 80-column frame: the master-detail
    // split gives the detail side 80 - selector_width(80) cells, and the
    // section box trims its border.
    let (_, settings) = master_detail(Rect::new(0, 0, 80, 24), app.setup_items().len() + 1);
    let inner = section_box("acct", true, false, settings.width).inner(settings);
    assert_eq!(
        settings.width,
        80 - 24,
        "selector_width(80) = 24: the detail pane is 56 cells wide"
    );
    let copy = "reasoning effort for this account; /effort can't change it while set";
    assert!(
        copy.chars().count() > inner.width as usize,
        "the copy is wider than the pane ({} cells), so the wrap is real",
        inner.width
    );

    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| {
        draw_settings_rows(
            f,
            inner,
            &app,
            &[ConfigRow::Effort],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: true,
                toast_rects: &[],
            },
        )
    })
    .unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());

    let start = rows
        .iter()
        .position(|r| r.contains("reasoning effort for this account;"))
        .expect("the effort hint renders");
    let words = rows[start..]
        .iter()
        .flat_map(|r| r.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        words.contains(copy),
        "every word of the copy renders in order — a clip would drop one: {words}"
    );
    assert!(
        rows[start + 1].contains("while set"),
        "the tail wraps whole onto the next line: {}",
        rows[start + 1]
    );
}

/// The capture + log-out hints state the act alone, nothing else.
#[test]
fn capture_and_logout_hints_state_the_act_alone() {
    let mut snap = Snap::blank("a");
    assert_eq!(
        row_hint(ConfigRow::CaptureLogin, &snap, "").as_deref(),
        Some("save the current global credentials into a new account"),
    );
    assert_eq!(
        row_hint(ConfigRow::DeleteCreds, &snap, "").as_deref(),
        Some("clears the stored OAuth login"),
    );
    // `api_login` flips on `!login_is_oauth`, mirroring row_hint's own guard.
    snap.login_is_oauth = false;
    assert_eq!(
        row_hint(ConfigRow::DeleteCreds, &snap, "").as_deref(),
        Some("clears the stored API key"),
    );
}

/// Over an unreadable `credentials.json`, an api-key account's log-out hint
/// names the file it clears; the api key, when present, is still named too.
/// Guard pin: the copy is the whole disclosure, so the strings are pinned whole.
#[test]
fn logout_hint_over_a_torn_store_names_the_file() {
    let mut snap = Snap::blank("a");
    snap.login_is_oauth = false;
    snap.has_unreadable_store = true;
    snap.has_api_key = true;
    assert_eq!(
        row_hint(ConfigRow::DeleteCreds, &snap, "").as_deref(),
        Some("clears the stored API key and the unreadable credentials.json"),
    );
    snap.has_api_key = false;
    assert_eq!(
        row_hint(ConfigRow::DeleteCreds, &snap, "").as_deref(),
        Some("clears the unreadable credentials.json"),
    );
}

/// A proxy account's log out blanks its key and nothing else, so the hint says
/// that over a stored chain and over a torn store, its `[proxy]` table readable
/// or not. The snapshot takes the claim off the loaded profile: the
/// `config.toml` is gone when it reads.
#[test]
fn a_proxy_accounts_log_out_hint_names_the_key_over_whatever_it_stores() {
    use crate::profile::{AppConfig, AppState, Profile, ProfileName, ProxyAccount};
    let hint = |chain: bool, readable_record: bool| {
        let _home = crate::testutil::HomeSandbox::new();
        let name = ProfileName::from("px");
        let mut px = Profile::new(
            "px".to_string(),
            Some("http://127.0.0.1:9141".to_string()),
            Some("clp_key".to_string()),
        );
        px.credentials = chain.then(|| crate::testutil::oauth_pair("at-px"));
        crate::profile::save_profile(&px).unwrap();
        if !chain {
            let store = crate::profile::profile_subpath(&name, "credentials.json").unwrap();
            std::fs::write(store, "{ torn").unwrap();
        }
        crate::profile::write_proxy_record(
            &name,
            &ProxyAccount {
                service: crate::proxy::Service::parse("stub").unwrap(),
                account: "acct-1".to_string(),
            },
        )
        .unwrap();
        if !readable_record {
            crate::claude::tests::break_proxy_record("px");
        }
        let loaded = crate::profile::load_profile(&name).unwrap();
        let shape = (
            loaded.credentials.is_some(),
            loaded.unreadable_credentials_store.is_some(),
            loaded.proxy.is_some(),
            loaded.has_unreadable_proxy_record,
        );
        let mut app = App::new(AppConfig {
            state: AppState {
                profiles: vec![name.clone()],
                ..AppState::default()
            },
            profiles: vec![loaded],
        });
        app.profile_cursor.set(0);
        std::fs::remove_file(crate::profile::profile_subpath(&name, "config.toml").unwrap())
            .unwrap();
        (
            shape,
            row_hint(
                ConfigRow::DeleteCreds,
                &build_snap(&app, &app.readings_snapshot(), true),
                "",
            ),
        )
    };

    let key = || Some("clears the stored API key".to_string());
    assert_eq!(
        [
            hint(true, true),
            hint(false, true),
            hint(true, false),
            hint(false, false),
        ],
        [
            ((true, false, true, false), key()),
            ((false, true, true, false), key()),
            ((true, false, false, true), key()),
            ((false, true, false, true), key()),
        ],
        "((chain, torn store, record, unreadable table), hint) per shape"
    );
}

/// The log-out hint renders only on the focused row, and focus seeds a draft
/// that blanks the snap's text fields: the key's presence must survive it.
#[test]
fn torn_store_logout_hint_survives_an_open_draft() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState, Profile, UnreadableStoreReason};
    for (key, want) in [
        (
            Some("sk-secret"),
            "clears the stored API key and the unreadable credentials.json",
        ),
        (None, "clears the unreadable credentials.json"),
    ] {
        let mut p = Profile::new(
            "api-torn".to_string(),
            Some("https://api.example.com".to_string()),
            key.map(str::to_string),
        );
        p.unreadable_credentials_store = Some(UnreadableStoreReason::Parse);
        let mut app = App::new(AppConfig {
            state: AppState {
                profiles: vec!["api-torn".into()],
                ..AppState::default()
            },
            profiles: vec![p],
        });
        app.profile_cursor.set(0);
        for with_text in [true, false] {
            assert_eq!(
                row_hint(
                    ConfigRow::DeleteCreds,
                    &build_snap(&app, &app.readings_snapshot(), with_text),
                    "",
                )
                .as_deref(),
                Some(want),
                "key={key:?}, with_text={with_text}"
            );
        }
    }
}

// ── `disabled` row (account-action button, same class as `Delete`) ─────────

/// Disabling is the real-impact direction: it renders in the exact same
/// button class as `Delete` — a single label span, DANGER + bold
/// unconditionally (not just when focused), and the label flips to the
/// "press again" copy once `armed_action` names this row. Mirrors
/// `ConfigRow::Delete`'s own rendering one-for-one so a reviewer can diff the
/// two match arms directly.
#[test]
fn disable_button_is_delete_class_danger_and_arms_on_second_press() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let snap = Snap::blank("a"); // disabled: false → the disable direction
    let input = InputState::new("");

    for selected in [false, true] {
        let arrow = if selected { "❯ " } else { "  " };
        let unarmed = one_row(ConfigRow::Disabled, selected, false, None, &snap, &input);
        assert_eq!(
            line_text(&unarmed),
            format!("{arrow}disable account"),
            "unarmed label reads 'disable account' regardless of focus (selected={selected})"
        );
        assert_eq!(
            unarmed.spans[1].style.fg,
            theme::danger().fg,
            "unarmed disable renders DANGER"
        );
        assert!(
            unarmed.spans[1].style.add_modifier.contains(Modifier::BOLD),
            "disable is always bold, unlike the accent bold-on-select class (selected={selected})"
        );

        let armed = one_row(
            ConfigRow::Disabled,
            selected,
            false,
            Some(ConfigRow::Disabled),
            &snap,
            &input,
        );
        assert_eq!(
            line_text(&armed),
            format!("{arrow}press again to disable"),
            "arming (this row named in armed_action) swaps to the confirm copy"
        );
        assert_eq!(armed.spans[1].style.fg, theme::danger().fg);
        assert!(armed.spans[1].style.add_modifier.contains(Modifier::BOLD));
    }

    // `armed_action` naming a DIFFERENT row (e.g. `Delete`) must not bleed
    // into this row's confirm copy — only its own row name arms it.
    let cross_armed = one_row(
        ConfigRow::Disabled,
        true,
        false,
        Some(ConfigRow::Delete),
        &snap,
        &input,
    );
    assert_eq!(line_text(&cross_armed), "❯ disable account");
}

/// Enabling is harmless — it takes the accent, bold-only-when-selected class
/// shared with `Login`/`Create`/`+ add env` instead of Delete's always-bold
/// DANGER, and it never shows a "press again" confirm copy (immediate, never
/// armed).
#[test]
fn enable_button_is_accent_class_bold_only_on_select() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut snap = Snap::blank("a");
    snap.disabled = true; // currently disabled → the enable direction
    let input = InputState::new("");

    let blurred = one_row(ConfigRow::Disabled, false, false, None, &snap, &input);
    let focused = one_row(ConfigRow::Disabled, true, false, None, &snap, &input);
    assert_eq!(line_text(&blurred), "  enable account");
    assert_eq!(line_text(&focused), "❯ enable account");
    assert_eq!(blurred.spans[1].style.fg, theme::accent().fg);
    assert_eq!(focused.spans[1].style.fg, theme::accent().fg);
    assert!(
        !blurred.spans[1].style.add_modifier.contains(Modifier::BOLD),
        "blurred enable is not bold"
    );
    assert!(
        focused.spans[1].style.add_modifier.contains(Modifier::BOLD),
        "selected enable promotes to bold"
    );

    // An armed_action left over from the disable direction must not surface
    // a "press again" copy once the account is actually disabled — enabling
    // never arms, so it has nothing to confirm.
    let stale_armed = one_row(
        ConfigRow::Disabled,
        true,
        false,
        Some(ConfigRow::Disabled),
        &snap,
        &input,
    );
    assert_eq!(line_text(&stale_armed), "❯ enable account");
}

/// Dimmed/inert while gated (active account or a live session), matching the
/// Fallback tab's `max spend` treatment: the whole row — arrow and label —
/// renders faint, the label falls back to the plain (non-armed) copy even if
/// `armed_action` names this row, and the gate wins over both directions.
/// The differential half: a gated row's color must not match a normal,
/// ungated action row's (`Login`) — proving the dim is a real style change,
/// not just a coincidental faint that also happens to be accent/danger.
#[test]
fn disable_button_dims_while_gated_and_ignores_a_stale_arm() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut snap = Snap::blank("a");
    let input = InputState::new("");

    snap.is_active = true;
    let gated_active = one_row(
        ConfigRow::Disabled,
        true,
        false,
        Some(ConfigRow::Disabled),
        &snap,
        &input,
    );
    assert_eq!(
        line_text(&gated_active),
        "❯ disable account",
        "gated ignores the stale arm, showing the plain label"
    );
    assert_eq!(gated_active.spans[1].style.fg, theme::faint().fg);
    assert_eq!(
        gated_active.spans[0].style.fg,
        theme::faint().fg,
        "the arrow dims too while gated and selected"
    );

    snap.is_active = false;
    snap.has_live_session = true;
    let gated_session = one_row(ConfigRow::Disabled, true, false, None, &snap, &input);
    assert_eq!(gated_session.spans[1].style.fg, theme::faint().fg);

    // Gated while already disabled reads "enable account", still faint.
    snap.disabled = true;
    let gated_enable = one_row(ConfigRow::Disabled, true, false, None, &snap, &input);
    assert_eq!(line_text(&gated_enable), "❯ enable account");
    assert_eq!(gated_enable.spans[1].style.fg, theme::faint().fg);

    // Differential: the gated row's color must differ from a normal,
    // ungated action row's — proves the dim is a real style branch, not an
    // accident of the two colors overlapping.
    let normal_snap = Snap::blank("a");
    let normal_action = one_row(ConfigRow::Login, true, false, None, &normal_snap, &input);
    assert_ne!(
        gated_session.spans[1].style.fg, normal_action.spans[1].style.fg,
        "a gated account-action row must render distinctly from a normal one"
    );
}

/// The `disabled` hint is value-aware: each gate names its own CLI-parity fix
/// first (checked ahead of the plain on/off state, since a gate can only ever
/// bite the not-yet-disabled state), then the on/off state describes what the
/// toggle does from here.
///
/// Every arm is pinned WHOLE, not by a fragment. A `.contains` here let the
/// active-account gate carry an em-dash — the one separator shipped prose bans,
/// already swept out of it here — and stay green through the fix and past a
/// revert of it. The house separator (`·` or a comma) and the app-wide
/// `live session` noun both live in these four strings.
#[test]
fn disabled_hint_follows_the_gate_then_the_value() {
    let mut snap = Snap::blank("a");

    assert_eq!(
        row_hint(ConfigRow::Disabled, &snap, "").as_deref(),
        Some("excludes this account from auto-switch, usage polling, and status until re-enabled"),
    );

    snap.disabled = true;
    assert_eq!(
        row_hint(ConfigRow::Disabled, &snap, "").as_deref(),
        Some("excluded from auto-switch, usage polling, and status until re-enabled"),
    );

    snap.disabled = false;
    snap.has_live_session = true;
    assert_eq!(
        row_hint(ConfigRow::Disabled, &snap, "").as_deref(),
        Some("cannot disable an account with a live session"),
    );

    // The active-account gate outranks the live-session gate.
    snap.is_active = true;
    assert_eq!(
        row_hint(ConfigRow::Disabled, &snap, "").as_deref(),
        Some("cannot disable the global active account"),
    );
}

/// A disabled account's row in the Setup account list carries the dim name and
/// nothing else — the label itself lives on the Setup header's own `status`
/// row, not on every list that happens to print the name. Driven through
/// `draw_selector` rather than `picker_row`, so it pins the CALL SITE's style
/// choice; handing `picker_row` a style would only re-assert the argument.
#[test]
fn disabled_account_only_dims_its_name_in_the_setup_list() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::profile::{AppConfig, AppState, ProfileName};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut disabled = crate::testutil::blank_profile(&crate::profile::ProfileName::from("xqzoff"));
    disabled.disabled = true;
    let enabled = crate::testutil::blank_profile(&crate::profile::ProfileName::from("xqzon"));
    let names: Vec<ProfileName> = vec!["xqzoff".into(), "xqzon".into()];
    let app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            ..AppState::default()
        },
        profiles: vec![disabled, enabled],
    });

    let (w, h) = (40u16, 10u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw_selector(f, f.area(), &app, true))
        .unwrap();
    let buf = term.backend().buffer();
    let rows = crate::testutil::buffer_rows(buf);

    let cell_fg = |needle: &str| -> Option<ratatui::style::Color> {
        let row_idx = rows
            .iter()
            .position(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle} renders:\n{}", rows.join("\n")));
        let byte = rows[row_idx].find(needle).unwrap();
        let col = rows[row_idx][..byte].chars().count();
        Some(buf.content[row_idx * w as usize + col].fg)
    };

    assert_eq!(
        cell_fg("xqzoff"),
        theme::dim().fg,
        "the disabled account's name renders dim"
    );
    assert_ne!(
        cell_fg("xqzon"),
        theme::dim().fg,
        "an enabled sibling keeps its ordinary name color"
    );
    assert!(
        !rows.iter().any(|r| r.contains("disabled")),
        "no inline chip anywhere in the list:\n{}",
        rows.join("\n")
    );
}

/// The Setup header's `status` row: the one Setup-tab surface naming the
/// disabled state, sitting ABOVE `type`. Status purity — an enabled account
/// renders no row at all rather than a `[ enabled ]` non-status.
#[test]
fn setup_status_row_renders_only_while_disabled() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let rows_for = |disabled: bool| -> Vec<String> {
        let mut snap = Snap::blank("acct");
        snap.disabled = disabled;
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        let app = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        term.draw(|f| {
            draw_settings_rows(
                f,
                f.area(),
                &app,
                &[],
                0,
                &snap,
                SettingsRowsTail {
                    actions_focused: false,
                    toast_rects: &[],
                },
            );
        })
        .unwrap();
        crate::testutil::buffer_rows(term.backend().buffer())
    };

    let off = rows_for(false);
    assert!(
        !off.iter().any(|r| r.contains("status")),
        "an enabled account has no status row:\n{}",
        off.join("\n")
    );

    let on = rows_for(true);
    let status_idx = on
        .iter()
        .position(|r| r.contains("status"))
        .unwrap_or_else(|| panic!("status row renders while disabled:\n{}", on.join("\n")));
    assert!(
        on[status_idx].contains("[ disabled ]"),
        "the status value is the shared pill: {}",
        on[status_idx]
    );
    let type_idx = on
        .iter()
        .position(|r| r.contains("type"))
        .expect("type row renders");
    assert!(
        status_idx < type_idx,
        "status sits ABOVE type (status at {status_idx}, type at {type_idx})"
    );
}

/// Render the Setup header for a blank snapshot carrying `email`, `base_url`
/// and a long-lived `token` state, at `width` cells.
fn email_header(
    email: Option<&str>,
    base_url: &str,
    token: Option<crate::claude::SessionTokenStatus>,
    width: u16,
) -> (Vec<String>, ratatui::buffer::Buffer) {
    use crate::profile::{AppConfig, AppState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut snap = Snap::blank("acct");
    snap.email = email.map(str::to_string);
    snap.base_url = base_url.to_string();
    snap.base_url_derived = base_url.to_string();
    snap.session_token = token;
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    let mut term = Terminal::new(TestBackend::new(width, 20)).unwrap();
    term.draw(|f| {
        draw_settings_rows(
            f,
            f.area(),
            &app,
            &[],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: false,
                toast_rects: &[],
            },
        )
    })
    .unwrap();
    let buf = term.backend().buffer().clone();
    (crate::testutil::buffer_rows(&buf), buf)
}

/// The Setup header's `email` line: the account's address right under `type`, the key in the static-label style and the value in
/// accent like `type`'s own, exactly once.
#[test]
fn setup_email_row_sits_under_type_in_accent() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let (rows, buf) = email_header(Some("cloudy@example.com"), "", None, 60);
    assert_eq!(
        rows.iter()
            .filter(|r| r.contains("cloudy@example.com"))
            .count(),
        1,
        "the address renders exactly once:\n{}",
        rows.join("\n")
    );
    let type_idx = rows
        .iter()
        .position(|r| r.starts_with("type"))
        .unwrap_or_else(|| panic!("type row renders:\n{}", rows.join("\n")));
    assert_eq!(
        rows[type_idx + 1].trim_end(),
        "email           cloudy@example.com",
        "the email line sits right under type:\n{}",
        rows.join("\n")
    );
    let cell = |x: usize| &buf.content[(type_idx + 1) * 60 + x];
    assert_eq!(
        cell(0).style().fg,
        theme::label().fg,
        "the key takes the static label color"
    );
    assert!(
        cell(0).style().add_modifier.contains(Modifier::BOLD),
        "the key takes the static label bold"
    );
    assert_eq!(
        cell(16).style().fg,
        theme::accent().fg,
        "the address takes the accent value color"
    );
}

/// No address, no line: an account `/profile` never reported one for (or an
/// unfetched one), and an api-typed account, whose draft base url hides the
/// line with the `oauth` type it belongs to.
#[test]
fn setup_email_row_renders_only_for_a_known_oauth_address() {
    let _home = crate::testutil::HomeSandbox::new();
    let (rows, _) = email_header(None, "", None, 60);
    assert!(
        !rows.iter().any(|r| r.starts_with("email")),
        "no cached address renders no line:\n{}",
        rows.join("\n")
    );
    let (rows, _) = email_header(
        Some("cloudy@example.com"),
        "https://api.example.com",
        None,
        60,
    );
    assert!(
        !rows.iter().any(|r| r.contains("cloudy@example.com")),
        "an api-typed account renders no address:\n{}",
        rows.join("\n")
    );
}

/// An address wider than the pane keeps both ends around a middle ellipsis,
/// the shared truncation for identifiers, instead of clipping at the border:
/// 30 cells less the 16-cell key leave 14, so 7 head + `…` + 6 tail.
#[test]
fn a_long_setup_email_keeps_both_ends() {
    let _home = crate::testutil::HomeSandbox::new();
    let (rows, _) = email_header(Some("averyveryverylongname@example.com"), "", None, 30);
    assert!(
        rows.iter().any(|r| r == "email           averyve…le.com"),
        "the address middle-truncates to the pane:\n{}",
        rows.join("\n")
    );
}

/// On a long-lived-token account the address keeps its place under `type`,
/// with the `token` row after it, the order the ruling's preview shows.
#[test]
fn setup_email_row_sits_between_type_and_token() {
    let _home = crate::testutil::HomeSandbox::new();
    let (rows, _) = email_header(
        Some("cloudy@example.com"),
        "",
        Some(crate::claude::SessionTokenStatus::LongLived(None)),
        60,
    );
    let type_idx = rows
        .iter()
        .position(|r| r.starts_with("type"))
        .unwrap_or_else(|| panic!("type row renders:\n{}", rows.join("\n")));
    assert!(
        rows[type_idx + 1].starts_with("email ") && rows[type_idx + 2].starts_with("token "),
        "type, then email, then token:\n{}",
        rows.join("\n")
    );
}

/// A stored credentials file holding an OAuth pair.
fn oauth_login() -> crate::profile::ClaudeCredentials {
    crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc".to_string(),
            refresh_token: Some("ref".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// `build_snap`'s `email` for one account whose plan carries an address read
/// for account `u-1`, holding `credentials`, anchored to `anchor`, its
/// `/profile` stamped, then marked stale by a copy-back when `copied_back`.
fn snap_email(
    credentials: Option<crate::profile::ClaudeCredentials>,
    anchor: Option<&str>,
    copied_back: bool,
) -> Option<String> {
    use crate::profile::{AccountId, AppConfig, AppState, ProfileName};
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = credentials;
    crate::profile::save_profile(&profile).expect("save the profile");
    crate::profile::save_app_state(&AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    })
    .expect("save the roster");
    if let Some(anchor) = anchor {
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            &AccountId::from(anchor),
        );
    }
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
        &1_u64,
    );
    if copied_back {
        let store = crate::profile::profile_dir(&name)
            .expect("profile dir")
            .join(".credentials.json");
        crate::usage::mark_profile_read_stale(&store);
    }
    let email_usage = crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            email: Some(crate::usage::AccountEmail {
                address: "cloudy\u{1b}[2J@example.com".to_string(),
                account: AccountId::from("u-1"),
            }),
            ..crate::usage::PlanInfo::default()
        }),
        ..crate::usage::UsageInfo::default()
    };
    let app = App::new(AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    });
    // The email line's plan read comes from the per-frame snapshot, so seed
    // the OAuth store (its source).
    app.usage_store
        .lock()
        .unwrap()
        .insert(name.to_string(), email_usage);
    build_snap(&app, &app.readings_snapshot(), true).email
}

/// The login's own address reaches the snapshot, its control characters
/// escaped: it is upstream text bound for the terminal.
#[test]
fn snap_email_names_the_logins_own_address_escaped() {
    assert_eq!(
        snap_email(Some(oauth_login()), Some("u-1"), false).as_deref(),
        Some("cloudy\\u{1b}[2J@example.com")
    );
}

/// A plan carried over from an earlier login keeps that login's pair, and the
/// anchor names the login held now: the address names no one.
#[test]
fn snap_email_names_no_one_for_another_logins_address() {
    assert_eq!(snap_email(Some(oauth_login()), Some("u-2"), false), None);
}

/// No anchor, nothing to tie the address to.
#[test]
fn snap_email_names_no_one_without_an_anchor() {
    assert_eq!(snap_email(Some(oauth_login()), None, false), None);
}

/// A logged-out account names no one, whatever its cached plan says.
#[test]
fn snap_email_names_no_one_on_a_logged_out_account() {
    assert_eq!(snap_email(None, Some("u-1"), false), None);
}

/// A copy-back can install another account's login under the same anchor;
/// its stale mark hides the address until the next `/profile` read.
#[test]
fn snap_email_names_no_one_after_a_copy_back() {
    assert_eq!(snap_email(Some(oauth_login()), Some("u-1"), true), None);
}

/// The seeded arm of A17: a login whose install seeded the plan (address paired
/// with the matching anchor) wrote no `/profile` stamp, so the email line stays
/// hidden until the next successful `/profile` stamps the plan.
#[test]
fn snap_email_stays_hidden_after_a_seeded_login_until_the_stamp() {
    use crate::profile::{AccountId, AppConfig, AppState, ProfileName};
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(oauth_login());
    crate::profile::save_profile(&profile).expect("save the profile");
    crate::profile::save_app_state(&AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    })
    .expect("save the roster");
    // The seed's disk state: the plan (address paired with the login's uuid) and
    // the matching anchor, but NO `/profile` stamp.
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        &AccountId::from("u-1"),
    );
    let seeded_usage = crate::usage::UsageInfo {
        plan: Some(crate::usage::PlanInfo {
            email: Some(crate::usage::AccountEmail {
                address: "cloudy@example.com".to_string(),
                account: AccountId::from("u-1"),
            }),
            ..crate::usage::PlanInfo::default()
        }),
        ..crate::usage::UsageInfo::default()
    };
    let app = App::new(AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![profile],
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert(name.to_string(), seeded_usage);

    assert_eq!(
        build_snap(&app, &app.readings_snapshot(), true).email,
        None,
        "the seeded plan has no stamp, so the email line stays hidden"
    );

    // The next successful `/profile` writes the stamp; the seeded address shows.
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
        &1_u64,
    );
    assert_eq!(
        build_snap(&app, &app.readings_snapshot(), true).email,
        Some("cloudy@example.com".to_string()),
        "once the stamp lands, the seeded address names the login"
    );
}

/// A credentials file without an OAuth pair holds no login to name.
#[test]
fn snap_email_names_no_one_without_an_oauth_pair() {
    let empty = crate::profile::ClaudeCredentials {
        claude_ai_oauth: None,
    };
    assert_eq!(snap_email(Some(empty), Some("u-1"), false), None);
}

/// A job naming a tree under `work/` makes `work`'s Setup snapshot read live
/// while `home` stays idle: the snapshot derives `has_live_session` from the
/// per-tick job snapshot, not from the marker alone.
#[test]
fn a_job_under_one_profile_reads_live_only_that_profiles_snapshot() {
    use crate::profile::{AppConfig, AppState, Profile, ProfileName};
    let home = crate::testutil::HomeSandbox::new();
    let work_dir = crate::profile::profile_dir(&ProfileName::from("work")).expect("work dir");
    let runtime = work_dir.join("runtime-4242-0");
    std::fs::create_dir_all(&runtime).expect("mkdir runtime tree");
    crate::testutil::write_claude_job(home.home(), "37560ded", &runtime);

    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec!["work".into(), "home".into()],
            ..AppState::default()
        },
        profiles: vec![
            Profile::new("work".to_string(), None, None),
            Profile::new("home".to_string(), None, None),
        ],
    });
    // Refresh the per-tick job snapshot the way poll_live_sessions does.
    app.job_trees = crate::claude_jobs::job_trees();
    app.handed_off = crate::runtime::handed_off_live_members(&app.job_trees);

    app.profile_cursor.set(0);
    assert!(
        build_snap(&app, &app.readings_snapshot(), true).has_live_session,
        "a job under work/ is a live work session"
    );
    app.profile_cursor.set(1);
    assert!(
        !build_snap(&app, &app.readings_snapshot(), true).has_live_session,
        "a job under work/ is nobody's home session"
    );
}

// ── CLA-SPLIT: the `token` long-lived-login status row ──────────────────────
// A comfortable horizon is a plain accent value; the last 30 days warn as a
// pill; expired and mis-filled escalate to a DANGER pill plus a `└` fix line
// (the operator thinks the split is armed and it isn't). Unstamped says so.
#[test]
fn long_lived_token_row_counts_down_and_escalates() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::claude::SessionTokenStatus as S;
    let day = 86_400_000_i64;
    let now = 1_700_000_000_000_i64;
    let w = 60usize;
    let text = |ls: &[Line<'static>]| -> String {
        ls.iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect()
    };
    // Match on fg only, so the pill label's added BOLD doesn't defeat the check.
    let has_color = |ls: &[Line<'static>], st: Style| {
        ls.iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.style.fg == st.fg)
    };

    // Comfortable horizon: a plain accent value, no pill, one line.
    let comfy = session_token_lines(
        &S::LongLived(Some(now + 340 * day)),
        false,
        false,
        "acct",
        now,
        w,
    );
    assert_eq!(comfy.len(), 1);
    let comfy_t = text(&comfy);
    assert!(comfy_t.contains("token"), "{comfy_t}");
    assert!(comfy_t.contains("long-lived · ~340d left"), "{comfy_t}");
    assert!(
        !comfy_t.contains('['),
        "comfortable is a value, not a pill: {comfy_t}"
    );
    assert!(has_color(&comfy, theme::accent()));

    // Last 30 days: a WARNING pill, still one line, no fix.
    let soon = session_token_lines(
        &S::LongLived(Some(now + 12 * day)),
        false,
        false,
        "acct",
        now,
        w,
    );
    assert_eq!(soon.len(), 1);
    assert!(
        text(&soon).contains("[ expires in ~12d ]"),
        "{}",
        text(&soon)
    );
    assert!(has_color(&soon, theme::warning()), "last 30 days warn");

    // Expired: DANGER pill + a `└` re-mint fix line.
    let dead = session_token_lines(&S::LongLived(Some(now - day)), false, false, "acct", now, w);
    assert_eq!(dead.len(), 2, "expired = pill + fix line");
    let dead_t = text(&dead);
    assert!(dead_t.contains("[ expired ]"), "{dead_t}");
    assert!(
        dead_t.contains("re-mint with clauth login acct --setup-token"),
        "{dead_t}"
    );
    assert!(has_color(&dead, theme::danger()), "expired is DANGER");

    // Expired within the last 24h: truncating division gives 0 days; it must
    // read as expired, not "~0d / warning".
    let just_dead = session_token_lines(
        &S::LongLived(Some(now - day / 2)),
        false,
        false,
        "acct",
        now,
        w,
    );
    let just_dead_t = text(&just_dead);
    assert!(
        just_dead_t.contains("[ expired ]"),
        "a token expired <24h ago is expired, not ~0d: {just_dead_t}"
    );
    assert!(
        has_color(&just_dead, theme::danger()),
        "sub-day-expired is DANGER"
    );

    // Unstamped long-lived: a plain accent value.
    let unstamped = session_token_lines(&S::LongLived(None), false, false, "acct", now, w);
    assert_eq!(unstamped.len(), 1);
    assert!(
        text(&unstamped).contains("no recorded expiry"),
        "{}",
        text(&unstamped)
    );

    // Mis-filled (rotating pair): DANGER pill + fix, split disengaged.
    let misfilled = session_token_lines(&S::NotLongLived, false, false, "acct", now, w);
    assert_eq!(misfilled.len(), 2, "mis-filled = pill + fix line");
    let mis_t = text(&misfilled);
    assert!(mis_t.contains("[ mis-filled ]"), "{mis_t}");
    assert!(
        mis_t.contains("sidecar has a refresh token, split is off"),
        "{mis_t}"
    );
    assert!(
        has_color(&misfilled, theme::danger()),
        "a disengaged sidecar is DANGER"
    );
}

/// A refused setup token reads `[ token rejected ]` in DANGER with the re-mint
/// fix the cards show, ahead of every other state: a comfortable horizon, an
/// expired token and a mis-filled sidecar all read it. The control: the same
/// comfortable row unrefused counts down.
#[test]
fn a_refused_setup_token_row_reads_token_rejected_with_its_re_mint_fix() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::claude::SessionTokenStatus as S;
    let day = 86_400_000_i64;
    let now = 1_700_000_000_000_i64;
    let w = 60usize;
    let text = |ls: &[Line<'static>]| -> String {
        ls.iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect()
    };
    let comfy = S::LongLived(Some(now + 340 * day));
    let unrefused = text(&session_token_lines(&comfy, false, false, "acct", now, w));
    assert!(
        unrefused.contains("long-lived · ~340d left"),
        "control: {unrefused}"
    );
    for status in [comfy, S::LongLived(Some(now - day)), S::NotLongLived] {
        let refused = session_token_lines(&status, false, true, "acct", now, w);
        assert_eq!(refused.len(), 2, "pill + fix line");
        let refused_t = text(&refused);
        assert!(refused_t.contains("[ token rejected ]"), "{refused_t}");
        assert!(
            refused_t.contains("re-mint with clauth login acct --setup-token"),
            "{refused_t}"
        );
        assert!(
            refused
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.style.fg == theme::danger().fg),
            "a refused token is DANGER"
        );
    }
}

/// The action next to that status row. Same button class as `Delete` /
/// `Disabled`: one label span, DANGER + bold whether or not the row is focused,
/// flipping to the `press again to <verb>` copy once `armed_action` names it —
/// clearing changes what EVERY future switch installs and can move a running
/// session's credentials, so it is never a one-press action.
#[test]
fn clear_session_token_button_is_delete_class_and_arms_on_second_press() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut snap = Snap::blank("a");
    snap.has_other_login = true; // ungated: the profile has an OAuth login too
    let input = InputState::new("");

    for selected in [false, true] {
        let arrow = if selected { "❯ " } else { "  " };
        let unarmed = one_row(
            ConfigRow::ClearSessionToken,
            selected,
            false,
            None,
            &snap,
            &input,
        );
        assert_eq!(
            line_text(&unarmed),
            format!("{arrow}clear long-lived token"),
            "unarmed label is fixed regardless of focus (selected={selected})"
        );
        assert_eq!(unarmed.spans[1].style.fg, theme::danger().fg);
        assert!(
            unarmed.spans[1].style.add_modifier.contains(Modifier::BOLD),
            "always bold, like `delete account` (selected={selected})"
        );

        let armed = one_row(
            ConfigRow::ClearSessionToken,
            selected,
            false,
            Some(ConfigRow::ClearSessionToken),
            &snap,
            &input,
        );
        assert_eq!(
            line_text(&armed),
            format!("{arrow}press again to clear"),
            "arming swaps to the confirm copy"
        );
        assert_eq!(armed.spans[1].style.fg, theme::danger().fg);
        assert!(armed.spans[1].style.add_modifier.contains(Modifier::BOLD));
    }

    // Another row's arm must not bleed into this row's confirm copy.
    let cross_armed = one_row(
        ConfigRow::ClearSessionToken,
        true,
        false,
        Some(ConfigRow::Delete),
        &snap,
        &input,
    );
    assert_eq!(line_text(&cross_armed), "❯ clear long-lived token");
}

/// Dimmed + inert when the profile stores no other login — clearing there
/// would strip its only credential, so the row takes the same faint treatment
/// as a gated `disabled` row (arrow included) and ignores a stale arm. The
/// differential leg proves the faint is a real style branch rather than a
/// coincidence with an ungated row's color.
#[test]
fn clear_session_token_button_dims_without_another_stored_login() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let snap = Snap::blank("a"); // has_other_login: false
    let input = InputState::new("");

    let gated = one_row(
        ConfigRow::ClearSessionToken,
        true,
        false,
        Some(ConfigRow::ClearSessionToken),
        &snap,
        &input,
    );
    assert_eq!(
        line_text(&gated),
        "❯ clear long-lived token",
        "gated ignores the stale arm, showing the plain label"
    );
    assert_eq!(gated.spans[1].style.fg, theme::faint().fg);
    assert_eq!(
        gated.spans[0].style.fg,
        theme::faint().fg,
        "the arrow dims too while gated and selected"
    );

    let mut ungated_snap = Snap::blank("a");
    ungated_snap.has_other_login = true;
    let ungated = one_row(
        ConfigRow::ClearSessionToken,
        true,
        false,
        None,
        &ungated_snap,
        &input,
    );
    assert_ne!(
        gated.spans[1].style.fg, ungated.spans[1].style.fg,
        "a gated row must render distinctly from the same row ungated"
    );

    // The FLAG-ONLY state is never gated, even with no other login: the press
    // disarms without touching a credential (`run_config_row`'s widened gate),
    // and a row that dims while its press acts would be the renderer's own
    // lie. `Snap::clear_gated` is the one spelling all three surfaces share.
    let mut flag_only = Snap::blank("a");
    flag_only.rolling_armed = true;
    let acting = one_row(
        ConfigRow::ClearSessionToken,
        true,
        false,
        None,
        &flag_only,
        &input,
    );
    assert_eq!(
        acting.spans[1].style.fg,
        theme::danger().fg,
        "a flag-only account renders the acting button, not the dim"
    );
    let armed = one_row(
        ConfigRow::ClearSessionToken,
        true,
        false,
        Some(ConfigRow::ClearSessionToken),
        &flag_only,
        &input,
    );
    assert_eq!(
        line_text(&armed),
        "❯ press again to clear",
        "the first press arms VISIBLY on a flag-only account"
    );
}

/// The `└` hint is value-aware like every other Setup hint: the gate's reason
/// first, then what the clear actually does — and the ACTIVE account's wording
/// names the relink, since that is the half a running session feels.
///
/// Both halves split again on what the clear falls back TO. The gate passes on
/// EITHER credential, so an api-key account with a sidecar clears fine onto an
/// absent install source and is signed out rather than relinked; the hint
/// promised a relink in both states until 2026-08-12. The two api-key legs are
/// what make `clear_falls_back_to_oauth` load-bearing rather than a restatement
/// of `has_other_login`.
#[test]
fn clear_session_token_hint_names_the_gate_then_what_the_clear_falls_back_to() {
    let mut snap = Snap::blank("a");

    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("cannot clear with no other login stored"),
    );

    // An api key alone opens the gate, and there is no login behind it.
    snap.has_other_login = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("the next switch runs this account on its API key"),
    );

    snap.is_active = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("signs Claude Code out now · this account runs on its API key"),
    );

    // A stored OAuth pair is what the clear actually falls back to.
    snap.clear_falls_back_to_oauth = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("relinks this account's own login now · running sessions follow"),
    );

    snap.is_active = false;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("the next switch installs this account's own login again"),
    );

    snap.is_active = true;
    // The full-scope disclosure: this hint is the TUI's ONLY statement that a
    // clear on a rolling profile stops the re-stamping and destroys the
    // preserved mint — the CLI prints two explicit lines for the same act,
    // and a two-press arm is not a disclosure. (The gate-vs-flag-only split
    // has its own test below.)
    snap.rolling_armed = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("relinks this account's own login now · running sessions follow · re-stamping stops"),
    );
    snap.has_static_backup = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some(
            "relinks this account's own login now · running sessions follow · re-stamping \
             stops · the preserved mint goes too"
        ),
    );
    // The disarm half also fires off the sidecar CONTENT alone (a rolling
    // bearer with the flag raced off), so neither signal can silently stop
    // carrying the disclosure.
    snap.rolling_armed = false;
    snap.rolling_token = true;
    snap.has_static_backup = false;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("relinks this account's own login now · running sessions follow · re-stamping stops"),
    );
}

/// The gate arm reads the SAME condition as `run_config_row`'s refusal
/// (`Snap::clear_gated`): a flag-only account (armed, nothing stamped, no
/// preserved mint) disarms without stripping a credential, so its hint must
/// describe the act — with its OWN copy, since the 4-way base's api-key arms
/// would promise a credential this account does not hold. The moment a stored
/// piece exists, the gate line is back — clearing THAT would strip the last
/// credential.
#[test]
fn clear_session_token_hint_lets_a_flag_only_account_past_the_gate() {
    let mut snap = Snap::blank("a");
    snap.rolling_armed = true;

    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("stops the daemon re-stamping this account · nothing else is stored"),
    );

    // Active, the relink onto an absent install source signs Claude Code out,
    // and the hint says so instead of hiding it behind the disarm.
    snap.is_active = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some(
            "stops the daemon re-stamping this account · signs Claude Code out · nothing is \
             stored behind it"
        ),
    );
    snap.is_active = false;

    snap.session_token = Some(crate::claude::SessionTokenStatus::LongLived(None));
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("cannot clear with no other login stored"),
    );

    snap.session_token = None;
    snap.has_static_backup = true;
    assert_eq!(
        row_hint(ConfigRow::ClearSessionToken, &snap, "").as_deref(),
        Some("cannot clear with no other login stored"),
    );
}

/// `build_snap` derives the token row from what the sidecar HOLDS, never from
/// the config flag. The two part ways exactly when honesty matters: a dead
/// chain degrades the sidecar onto its static mint while the flag stays on,
/// and a flag-driven row would promise a re-stamp in ~8760h for a mint nobody
/// is going to re-stamp — the same comfortable-looking lie the honest
/// countdown exists to prevent, from the other direction.
#[test]
fn snap_rolling_token_is_the_sidecar_content_not_the_config_flag() {
    use crate::profile::{AppConfig, AppState, ClaudeCredentials, OAuthToken};
    let _home = crate::testutil::HomeSandbox::new();
    let name = "cfg-snap-roll";
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let app_with_flag = |rolling_token: bool| {
        let mut p = crate::profile::Profile::new(name.to_string(), None, None);
        p.rolling_token = rolling_token;
        App::new(AppConfig {
            state: AppState {
                profiles: vec![p.name.clone()],
                ..AppState::default()
            },
            profiles: vec![p],
        })
    };
    let sidecar = |scopes: Vec<&str>, plan: Option<&str>| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "sk-ant-oat01-snap-fixture".to_string(),
            refresh_token: None,
            expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
            scopes: Some(scopes.into_iter().map(String::from).collect()),
            subscription_type: plan.map(String::from),
            ..crate::profile::OAuthToken::default_extra()
        }),
    };

    // Flag ON, sidecar degraded onto the mint: the row must say mint.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&sidecar(
            vec!["user:inference", "user:sessions:claude_code"],
            None,
        ))
        .expect("ser"),
    )
    .expect("write mint");
    assert!(
        !{
            let app = app_with_flag(true);
            build_snap(&app, &app.readings_snapshot(), true).rolling_token
        },
        "a degraded profile must render the mint it is actually on"
    );

    // Flag OFF, sidecar holding a rolling bearer (`clauth static-token` flips
    // the flag before the restore lands): the row must say rolling.
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec_pretty(&sidecar(
            vec!["user:inference", "user:profile"],
            Some("max"),
        ))
        .expect("ser"),
    )
    .expect("write rolling");
    assert!(
        {
            let app = app_with_flag(false);
            build_snap(&app, &app.readings_snapshot(), true).rolling_token
        },
        "what sessions actually hold outranks the flag in both directions"
    );
}

/// `build_snap` marks the token row of an account whose setup token the server
/// refused, so the row names the refusal rather than count the token down.
/// The control: the same account with no refusal on record.
#[test]
fn snap_marks_a_refused_setup_tokens_row() {
    use crate::profile::{AppConfig, AppState};
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["tok"]);
    let mut tok = crate::testutil::blank_profile(&crate::profile::ProfileName::from("tok"));
    crate::testutil::make_probed_account(&mut tok);
    let fp = crate::usage::dead_login_fingerprint(&tok).expect("the setup token's fingerprint");
    let app = App::new(AppConfig {
        state: AppState {
            profiles: vec![tok.name.clone()],
            ..AppState::default()
        },
        profiles: vec![tok],
    });
    assert!(
        !build_snap(&app, &app.readings_snapshot(), true).token_rejected,
        "control: with no refusal on record the row counts down"
    );
    app.third_party_broken
        .lock()
        .expect("broken store unpoisoned")
        .insert("tok".to_string(), fp);
    assert!(build_snap(&app, &app.readings_snapshot(), true).token_rejected);
}

/// A setup token refused beside a stored pair is as dead on the token row: a
/// switch installs the token ahead of the pair. The control: the same account
/// with the pair and no refusal on record.
#[test]
fn snap_marks_a_setup_token_refused_beside_a_pair() {
    use crate::profile::{AppConfig, AppState};
    let _home = crate::testutil::HomeSandbox::new();
    let app_of = |tok: crate::profile::Profile| {
        App::new(AppConfig {
            state: AppState {
                profiles: vec![tok.name.clone()],
                ..AppState::default()
            },
            profiles: vec![tok],
        })
    };
    crate::testutil::register_names(&["tok"]);
    let mut tok = crate::testutil::blank_profile(&crate::profile::ProfileName::from("tok"));
    tok.credentials = Some(crate::testutil::oauth_pair("tok"));
    tok.has_long_lived_sidecar = true;
    crate::profile::save_profile(&tok).expect("save the profile");
    crate::testutil::write_long_lived_sidecar(&tok.name);
    let app = app_of(tok.clone());
    assert!(
        !build_snap(&app, &app.readings_snapshot(), true).token_rejected,
        "control: with no refusal on record the row counts down"
    );
    crate::testutil::refuse_setup_token(&mut tok);
    let app = app_of(tok);
    assert!(build_snap(&app, &app.readings_snapshot(), true).token_rejected);
}

/// The ROLLING half of the token row, previously untested end to end: the
/// countdown counts to the RE-STAMP (expiry minus `ROLLING_RESTAMP_HORIZON_MS`),
/// never to the expiry — the leg renews 2h ahead, so an expiry-based label
/// read 2h high everywhere except zero — and the stalled state names the
/// re-arm command with the live profile name, house `·` form.
#[test]
fn rolling_token_row_counts_to_the_restamp_and_escalates() {
    use crate::claude::SessionTokenStatus as S;
    let now = crate::usage::now_ms() as i64;
    let hour = 3_600_000i64;
    let w = 60usize;
    let text = |ls: &[Line<'static>]| -> String {
        ls.iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect()
    };

    // 5h of bearer life = 3h until the 2h-ahead re-stamp fires.
    let fresh = session_token_lines(
        &S::LongLived(Some(now + 5 * hour)),
        true,
        false,
        "acct",
        now,
        w,
    );
    assert_eq!(fresh.len(), 1);
    assert!(
        text(&fresh).contains("rolling · re-stamps in ~3h"),
        "{}",
        text(&fresh)
    );

    // Inside the horizon: the re-stamp is due NOW, and saying "~0h" would
    // read as a countdown that stopped.
    let due = session_token_lines(&S::LongLived(Some(now + hour)), true, false, "acct", now, w);
    assert!(
        text(&due).contains("rolling · re-stamp due"),
        "{}",
        text(&due)
    );

    // 2.5h of life = 30 minutes until the re-stamp: STRICTLY inside the
    // sub-hour band, not on its zero boundary. The boundary cases alone let
    // the band predicate collapse to `== 0` unnoticed — measured — and this
    // fixture is what a collapsed predicate renders as a stopped-looking
    // "~0h" countdown.
    let inside = session_token_lines(
        &S::LongLived(Some(now + 2 * hour + hour / 2)),
        true,
        false,
        "acct",
        now,
        w,
    );
    assert!(
        text(&inside).contains("rolling · re-stamp due"),
        "{}",
        text(&inside)
    );

    // Expired: the stalled DANGER state, with the fix line naming the live
    // profile and the re-arm verb.
    let stalled = session_token_lines(&S::LongLived(Some(now - hour)), true, false, "acct", now, w);
    // Whitespace-normalized: the tooltip wraps, padding line breaks with
    // spaces mid-sentence.
    let stalled_t = text(&stalled)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(stalled_t.contains("rolling token stalled"), "{stalled_t}");
    assert!(
        stalled_t.contains("clauth rolling-token acct"),
        "the fix line interpolates the profile, never a <p> placeholder: {stalled_t}"
    );

    // No recorded expiry: named as rolling, not as the mint.
    let unstamped = session_token_lines(&S::LongLived(None), true, false, "acct", now, w);
    assert!(
        text(&unstamped).contains("rolling · no recorded expiry"),
        "{}",
        text(&unstamped)
    );
}

/// The stalled-rolling fix line interpolates `snap.title`, never `snap.name`:
/// `build_snap(app, draft.is_none())` blanks `name` whenever a draft is open,
/// so a name-fed line renders `clauth rolling-token  re-arms` — a fix command
/// with a hole where the profile belongs — exactly while the operator is
/// editing the profile it names. Driven through `draw_settings_rows` with the
/// draft-open Snap shape (`title` carries the profile, `name` blank), which is
/// the shape the direct `session_token_lines` tests above never exercise.
#[test]
fn stalled_rolling_fix_line_uses_the_title_that_survives_a_draft() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut snap = Snap::blank("acct");
    snap.rolling_token = true;
    snap.session_token = Some(crate::claude::SessionTokenStatus::LongLived(Some(
        crate::usage::now_ms() as i64 - 3_600_000,
    )));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    term.draw(|f| {
        draw_settings_rows(
            f,
            f.area(),
            &app,
            &[],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: false,
                toast_rects: &[],
            },
        )
    })
    .unwrap();
    let joined = crate::testutil::buffer_rows(term.backend().buffer())
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        joined.contains("clauth rolling-token acct re-arms"),
        "the fix line reads the title, which a draft never blanks: {joined}"
    );
}

/// One login row, one pair of labels: `+ login` until a credential exists,
/// `re-login` after, whichever of its three flows the account routes to.
#[test]
fn login_labels_read_the_same_for_every_flow() {
    let input = InputState::new("");
    let text = |snap: &Snap, row: ConfigRow| {
        line_text(&one_row(row, false, false, None, snap, &input))
            .trim()
            .to_string()
    };
    let mut snap = Snap::blank("a");
    assert_eq!(text(&snap, ConfigRow::Login), "+ login");
    snap.logged_in = true;
    assert_eq!(text(&snap, ConfigRow::Login), "re-login");

    // An api-key account: the row re-enters the key.
    snap.login_is_oauth = false;
    assert_eq!(text(&snap, ConfigRow::Login), "re-login");
    snap.logged_in = false;
    assert_eq!(text(&snap, ConfigRow::Login), "+ login");

    // A Model Studio account is api-typed too, and its row opens the console.
    snap.login_is_oauth = true;
    snap.console_login = true;
    assert_eq!(text(&snap, ConfigRow::Login), "+ login");
    snap.logged_in = true;
    assert_eq!(text(&snap, ConfigRow::Login), "re-login");
}

/// Keys and commands inside prose on the token row: both fix
/// lines' commands render ACCENT, never bold.
#[test]
fn session_token_fix_lines_style_their_commands() {
    use crate::claude::SessionTokenStatus as S;
    use crate::testutil::{assert_prose_part, lines_buffer};
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let now = 1_700_000_000_000_i64;
    let hour = 3_600_000_i64;
    let w = 100;

    let dead = session_token_lines(
        &S::LongLived(Some(now - hour)),
        false,
        false,
        "acct",
        now,
        w,
    );
    assert_prose_part(
        &lines_buffer(dead, 100),
        "re-mint with clauth login acct --setup-token",
        "clauth login acct --setup-token",
        false,
        crate::tui::theme::faint(),
    );
    let stalled = session_token_lines(&S::LongLived(Some(now - hour)), true, false, "acct", now, w);
    assert_prose_part(
        &lines_buffer(stalled, 100),
        "· clauth rolling-token acct re-arms",
        "clauth rolling-token acct",
        false,
        crate::tui::theme::faint(),
    );
}

/// The `alert at` row at rest shows the SAVED value (the snapshot), never a
/// stale draft buffer: the percent in the accent while set, a faint `off`
/// while not; the editor shows the raw buffer; the hint names each state.
#[test]
fn the_alert_row_shows_its_percent_or_off_and_hints_each_state() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut snap = Snap::blank("a");
    let stale_draft = InputState::new("40");

    snap.bell_threshold = "90".into();
    let set = one_row(
        ConfigRow::BellThreshold,
        true,
        false,
        None,
        &snap,
        &stale_draft,
    );
    assert_eq!(set.spans[1].content.trim_end(), "alert at");
    assert_eq!(set.spans[2].content, "90%");
    assert_eq!(set.spans[2].style.fg, theme::accent().fg);
    assert_eq!(
        row_hint(ConfigRow::BellThreshold, &snap, "").unwrap(),
        "alerts once when 5h usage reaches this, again after it drops below"
    );

    snap.bell_threshold = "97.5".into();
    let fraction = one_row(
        ConfigRow::BellThreshold,
        false,
        false,
        None,
        &snap,
        &stale_draft,
    );
    assert_eq!(fraction.spans[2].content, "97.5%");

    snap.bell_threshold = String::new();
    let off = one_row(
        ConfigRow::BellThreshold,
        false,
        false,
        None,
        &snap,
        &stale_draft,
    );
    assert_eq!(off.spans[2].content, "off");
    assert_eq!(off.spans[2].style.fg, theme::faint().fg);
    assert_eq!(
        row_hint(ConfigRow::BellThreshold, &snap, "").unwrap(),
        concat!(
            "no alert when 5h usage climbs; ",
            key_lit!("↵"),
            " or ",
            key_lit!("+"),
            " to set one"
        )
    );

    let editing = one_row(
        ConfigRow::BellThreshold,
        true,
        true,
        None,
        &snap,
        &InputState::new("8"),
    );
    assert_eq!(editing.spans[1].content.trim_end(), "alert at");
    assert_eq!(
        editing.spans[2].content, "8",
        "the editor shows the raw buffer"
    );
    assert_eq!(editing.spans[2].style.fg, theme::body().fg);
    assert_eq!(editing.spans[3].content, " %");
    assert_eq!(editing.spans[3].style.fg, theme::faint().fg);

    let refused = one_row(
        ConfigRow::BellThreshold,
        true,
        true,
        None,
        &snap,
        &InputState::new("101"),
    );
    assert_eq!(refused.spans[2].content, "101");
    assert_eq!(refused.spans[2].style.fg, theme::danger().fg);
    assert_eq!(refused.spans[3].style.fg, theme::danger().fg);
}

/// While typing, the `alert at` field carries its accepted range under it,
/// faint while the buffer would save and DANGER while it would be refused.
#[test]
fn the_alert_editor_names_its_range_and_turns_danger_on_a_refused_buffer() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    for (raw, refused) in [
        ("90", false),
        ("", false),
        ("0", false),
        ("100", false),
        ("101", true),
        ("abc", true),
        ("-1", true),
    ] {
        let lines = alert_range_tooltip(&InputState::new(raw), WIDE);
        assert_eq!(lines.len(), 1, "{raw:?}");
        assert_eq!(
            line_text(&lines[0]),
            " └ 0-100 % · empty turns it off",
            "{raw:?}"
        );
        let want = if refused {
            theme::danger().fg
        } else {
            theme::faint().fg
        };
        assert_eq!(lines[0].spans[1].style.fg, want, "{raw:?}");
    }
}

/// While typing, the `probe every` field carries its band under it, faint
/// while the buffer would save and DANGER while it would be refused, as the
/// `alert at` twin does.
#[test]
fn the_probe_editor_names_its_band_and_turns_danger_on_a_refused_buffer() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    for (raw, refused) in [
        ("90", false),
        ("90s", false),
        ("60", false),
        ("450", false),
        ("59", true),
        ("451", true),
        ("", true),
        ("abc", true),
    ] {
        let lines = probe_range_tooltip(&InputState::new(raw), WIDE);
        assert_eq!(lines.len(), 1, "{raw:?}");
        assert_eq!(line_text(&lines[0]), " └ 60s-450s", "{raw:?}");
        let want = if refused {
            theme::danger().fg
        } else {
            theme::faint().fg
        };
        assert_eq!(lines[0].spans[1].style.fg, want, "{raw:?}");
    }
}

/// A control character in an edited value renders escaped in the Setup editor
/// body, and the shared caret-column count matches that escaped body, so the
/// native cursor never drifts right of the caret.
#[test]
fn a_control_character_value_renders_escaped_in_the_setup_editor() {
    let input = InputState::new("x\ty");
    let spans = value_spans(&input, true, false, 80);
    let body: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(
        body, "x\\ty",
        "the editor body escapes the control character"
    );
    assert_eq!(
        head_cols(&input),
        body.chars().count(),
        "the caret column counts the escaped body"
    );
}

/// A non-editing form value clamps to the value column by cells: a CJK name
/// that would overrun ends in `…` inside the pane.
#[test]
fn the_name_value_clamps_to_the_value_column_by_cells() {
    let input = InputState::new("cjk-日本語アカウント");
    let lines = kv_field(
        ratatui::text::Span::raw("  "),
        "name",
        &input,
        false,
        false,
        false,
        false,
        24,
    );
    let text = line_text(&lines[0]);
    assert_eq!(text, "  name            cjk-…");
    assert_eq!(
        ratatui::text::Span::raw(&text).width(),
        23,
        "the whole line stays inside the pane, measured in cells: {text}"
    );
}

/// A long env-key label widens the key cell past DETAIL_KEY_W, so the value
/// column opens after the RENDERED key — a value clamped against the constant
/// overruns the pane. The whole line stays inside the pane by cells, pinned
/// whole-row at every width.
#[test]
fn a_long_env_key_measures_the_rendered_lead_not_the_constant() {
    let input = InputState::new("claude-haiku-4-5-20251001-fast");
    let want: &[(usize, &[&str])] = &[
        (
            27,
            &["  ANTHROPIC_DEFAULT_HAIK…  ", "  claude-haiku-4-5-2025100…"],
        ),
        (
            28,
            &[
                "  ANTHROPIC_DEFAULT_HAIKU…  ",
                "  claude-haiku-4-5-20251001…",
            ],
        ),
        (
            34,
            &[
                "  ANTHROPIC_DEFAULT_HAIKU_MODEL  ",
                "  claude-haiku-4-5-20251001-fast",
            ],
        ),
        (45, &["  ANTHROPIC_DEFAULT_HAIKU_MODEL  claude-haik…"]),
    ];
    for (w, expected) in want {
        let lines = kv_field(
            ratatui::text::Span::raw("  "),
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            &input,
            false,
            false,
            false,
            false,
            *w,
        );
        let got: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(got, *expected, "env-key row at {w} cols");
    }
}

/// A `base url` value middle-ellipsizes, so both the scheme head and the path
/// tail survive around the `…` — a CJK host in the middle is what used to push
/// the tail past the value column.
#[test]
fn a_base_url_value_middle_ellipsizes_with_both_ends_surviving() {
    let input = InputState::new("https://api.日本語アカウント.example.com/v1/chat");
    let want: &[(usize, &[&str])] = &[
        (27, &["  base url        http…chat"]),
        (28, &["  base url        https…chat"]),
        (34, &["  base url        https://…v1/chat"]),
        (45, &["  base url        https://api.…e.com/v1/chat"]),
    ];
    for (w, expected) in want {
        let lines = kv_field(
            ratatui::text::Span::raw("  "),
            "base url",
            &input,
            false,
            false,
            false,
            true,
            *w,
        );
        let got: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(got, *expected, "base-url row at {w} cols");
    }
}

/// Desktop pin: the env-key lead opens after the rendered key, so the value
/// renders whole at 80/160 — byte-identical to the pre-S9 render.
#[test]
fn a_long_env_key_desktop_row_matches_the_pre_s9_render() {
    let input = InputState::new("claude-haiku-4-5-20251001-fast");
    for w in [80usize, 160] {
        let lines = kv_field(
            ratatui::text::Span::raw("  "),
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            &input,
            false,
            false,
            false,
            false,
            w,
        );
        let got: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(
            got,
            vec!["  ANTHROPIC_DEFAULT_HAIKU_MODEL  claude-haiku-4-5-20251001-fast"],
            "env-key row at {w} cols"
        );
    }
}

/// Desktop pin: the `base url` value renders whole at 80/160 — byte-identical to
/// the pre-S9 render.
#[test]
fn a_base_url_value_desktop_row_matches_the_pre_s9_render() {
    let input = InputState::new("https://api.日本語アカウント.example.com/v1/chat");
    for w in [80usize, 160] {
        let lines = kv_field(
            ratatui::text::Span::raw("  "),
            "base url",
            &input,
            false,
            false,
            false,
            true,
            w,
        );
        let got: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(
            got,
            vec!["  base url        https://api.日本語アカウント.example.com/v1/chat"],
            "base-url row at {w} cols"
        );
    }
}

/// A `+ new account` form seeded by the `+ new profile` picker: the base url
/// names the adopted gateway's bind, so the api key row renders the read-only
/// `minted on save` state (the same draft the Services flow builds).
fn mint_armed_app(home: &crate::testutil::HomeSandbox) -> App {
    use crate::profile::{AppConfig, AppState};
    use crate::tui::app::Tab;
    let config = home.home().join("shunt.toml");
    std::fs::write(&config, "[server]\nbind = \"127.0.0.1:3001\"\n").unwrap();
    let record = crate::gateway::GatewayRecord::new(config).unwrap();
    let bind = crate::gateway::resolve_bind("[server]\nbind = \"127.0.0.1:3001\"\n", None).unwrap();
    let url = format!("http://{}", bind.probe);
    let mut draft = crate::tui::app::build_draft_new();
    draft.base_url = InputState::new(&url);
    draft.mint_for = Some(crate::tui::app::TokenMint {
        record,
        bind,
        require: false,
    });
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![],
            ..AppState::default()
        },
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(app.profile_count());
    app.config_draft = Some(draft);
    app.config_focus = ConfigFocus::Actions;
    app
}

/// The mint-armed api key row(s) in the frame, whole, at `w` cols.
fn mint_key_rows(app: &App, w: u16) -> Vec<String> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 40)).unwrap();
    term.draw(|fr| crate::tui::render::draw(fr, app)).unwrap();
    crate::testutil::buffer_rows(term.backend().buffer())
        .into_iter()
        .map(|r| r.trim_end().to_string())
        .filter(|r| r.contains("api key") || r.contains("minted on save"))
        .collect()
}

/// The mint-seeded key row keeps its label inline while it fits and drops the
/// label to its own line under the key once it would clip — `minted on save`
/// reads whole at every width from the floor up instead of cutting to
/// `minted on sa`. Pinned whole-row at 27/28/34/45.
#[test]
fn the_mint_armed_key_row_drops_its_label_below_the_floor() {
    let home = crate::testutil::HomeSandbox::new();
    let app = mint_armed_app(&home);
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &["│   api key               │", "│   minted on save        │"],
        ),
        (
            28,
            &[
                "│   api key                │",
                "│   minted on save         │",
            ],
        ),
        (
            34,
            &[
                "│   api key                      │",
                "│   minted on save               │",
            ],
        ),
        (45, &["│   api key         minted on save          │"]),
    ];
    for (w, expected) in want {
        let got = mint_key_rows(&app, *w);
        assert_eq!(got, *expected, "mint key row at {w} cols");
    }
}

/// Desktop pin: the mint-seeded key row renders byte-identical to the pre-S9
/// render at 80/160 (it always fit on one line there).
#[test]
fn the_mint_armed_key_row_desktop_rows_match_the_pre_s9_render() {
    let home = crate::testutil::HomeSandbox::new();
    let app = mint_armed_app(&home);
    let want: &[(u16, &[&str])] = &[
        (
            80,
            &["│                      ││   api key         minted on save                     │"],
        ),
        (
            160,
            &[
                "│                                      ││   api key         minted on save                                                                                     │",
            ],
        ),
    ];
    for (w, expected) in want {
        let got = mint_key_rows(&app, *w);
        assert_eq!(got, *expected, "mint key row at {w} cols");
    }
}

/// S10: entering and leaving edit on a hint-bearing Setup field moves no
/// other row. The selected `base url` row keeps its hint line while editing,
/// so every frame row but the field's own and the footer's matches the
/// resting frame, and leaving edit restores the resting frame whole.
#[test]
fn a_setup_field_keeps_its_hint_line_through_edit_entry_and_exit() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{AppConfig, AppState};
    use crate::tui::app::Tab;
    let mut draft = crate::tui::app::build_draft_new();
    draft.base_url = InputState::new("https://api.example.com");
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(app.profile_count());
    app.config_draft = Some(draft);
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = crate::tui::app::config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::BaseUrl)
        .expect("the new-account form lists base url");

    let (w, h) = (100u16, 30u16);
    let frame = |app: &App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|fr| crate::tui::render::draw(fr, app)).unwrap();
        crate::testutil::buffer_rows(term.backend().buffer())
    };
    let set_active = |app: &mut App, row: Option<ConfigRow>| {
        app.config_draft.as_mut().expect("a draft is open").active = row;
    };

    let resting = frame(&app);
    let field_row = resting
        .iter()
        .position(|r| r.contains("base url"))
        .unwrap_or_else(|| panic!("base url renders:\n{}", resting.join("\n")));
    assert!(
        resting[field_row + 1].contains("└ "),
        "the selected field's hint sits under it:\n{}",
        resting.join("\n")
    );

    set_active(&mut app, Some(ConfigRow::BaseUrl));
    let editing = frame(&app);
    let footer = h as usize - 1;
    for (i, (rest, edit)) in resting.iter().zip(&editing).enumerate() {
        if i == field_row || i == footer {
            continue;
        }
        assert_eq!(
            edit,
            rest,
            "row {i} holds still on edit entry\nresting:\n{}\nediting:\n{}",
            resting.join("\n"),
            editing.join("\n")
        );
    }

    set_active(&mut app, None);
    assert_eq!(
        frame(&app),
        resting,
        "leaving edit restores the resting frame"
    );
}

/// The `+ new` form with `base url` holding `value`, focused and editing.
fn editing_base_url(value: &str) -> App {
    use crate::profile::{AppConfig, AppState};
    let mut draft = crate::tui::app::build_draft_new();
    draft.base_url = InputState::new(value);
    draft.active = Some(ConfigRow::BaseUrl);
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = crate::tui::app::Tab::Setup;
    app.profile_cursor.set(app.profile_count());
    app.config_draft = Some(draft);
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = crate::tui::app::config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::BaseUrl)
        .expect("the new-account form lists base url");
    app
}

/// S10: an over-wide `base url` scrolls inside its row. At End the caret sits
/// inside the pane with the last grapheme (a two-cell rocket) whole before it,
/// down to 20 columns where the key cell clamps; one ← (the real key) lands on
/// the rocket and moves no drawn cell of the row (the window follows the
/// caret, never pins it); Home shows the value's start again.
#[test]
fn an_over_wide_setup_field_scrolls_inside_its_row() {
    use crate::testutil::{draw_caret, key, right_border, symbol_at};
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let value = format!("https://api.example.com/{}🚀", "v1/".repeat(30));
    for w in [20u16, 22, 24, 25, 28, 45, 80] {
        let mut app = editing_base_url(&value);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 30)).unwrap();
        let draw = |f: &mut ratatui::Frame<'_>, app: &App| crate::tui::render::draw(f, app);

        let (end, buf) = draw_caret(&mut term, |f| draw(f, &app));
        let border = right_border(&buf, end.y);
        assert!(
            end.x + 2 <= border,
            "[{w}] End stays inside the field ({end:?}, border {border})"
        );
        assert_eq!(
            symbol_at(&buf, end.x - 2, end.y),
            "🚀",
            "[{w}] the rocket draws whole before End"
        );
        let end_row = crate::testutil::buffer_rows(&buf)[end.y as usize].clone();

        crate::tui::app::handle_key(&mut app, key(KeyCode::Left));
        let (left, buf) = draw_caret(&mut term, |f| draw(f, &app));
        assert_eq!(
            left,
            ratatui::layout::Position::new(end.x - 2, end.y),
            "[{w}] one left steps over the rocket's two cells"
        );
        assert_eq!(
            symbol_at(&buf, left.x, left.y),
            "🚀",
            "[{w}] the caret sits on it"
        );
        assert_eq!(
            crate::testutil::buffer_rows(&buf)[left.y as usize],
            end_row,
            "[{w}] a move inside the window leaves the row alone"
        );

        crate::tui::app::handle_key(&mut app, key(KeyCode::Home));
        let (home, buf) = draw_caret(&mut term, |f| draw(f, &app));
        assert_eq!(home.y, end.y, "[{w}] Home stays on the field row");
        assert_eq!(
            symbol_at(&buf, home.x, home.y),
            "h",
            "[{w}] Home sits on `h`"
        );
        assert!(
            home.x + 2 <= right_border(&buf, home.y),
            "[{w}] Home stays inside the field"
        );
    }
}

/// S10 (cloudy's range rule, 2026-10-14): typing in `alert at` swaps the
/// row's hint for its range tooltip, and the rows below move by exactly the
/// height difference (the alert-off hint takes 3 / 2 / 1 lines, the range
/// 2 / 1 / 1 at 28 / 45 / 80 columns); leaving edit restores the resting
/// frame.
#[test]
fn the_alert_editor_swaps_its_hint_for_its_range_while_typing() {
    use crate::profile::{AppConfig, AppState};
    use crate::testutil::key;
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let cases: [(u16, isize, &[&str]); 3] = [
        (28, -1, &[" └ 0-100 % · empty turns", "   it off"]),
        (45, -1, &[" └ 0-100 % · empty turns it off"]),
        (80, 0, &[" └ 0-100 % · empty turns it off"]),
    ];
    for (w, delta, range) in cases {
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: vec![crate::profile::Profile::new("a".to_string(), None, None)],
        });
        app.tab = crate::tui::app::Tab::Setup;
        app.profile_cursor.set(0);
        crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
        assert!(
            app.config_draft.is_some(),
            "↵ descends into the account card"
        );
        app.config_action_cursor = crate::tui::app::config_rows(&app)
            .iter()
            .position(|r| *r == ConfigRow::BellThreshold)
            .expect("the alert row is listed");
        let frame = |app: &App| {
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 60)).unwrap();
            term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
            crate::testutil::buffer_rows(term.backend().buffer())
        };
        let at = |rows: &[String], label: &str| {
            rows.iter()
                .position(|r| r.contains(label))
                .unwrap_or_else(|| panic!("[{w}] {label} renders:\n{}", rows.join("\n")))
        };

        let resting = frame(&app);
        let field = at(&resting, "alert at");
        crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
        let editing = frame(&app);
        crate::testutil::assert_rows_below_shift(
            &resting,
            &editing,
            field,
            at(&resting, "base url"),
            delta,
            4,
            &w.to_string(),
        );
        // The range lines from the column before the `└` leader to the pane's
        // right border.
        let lead = editing[field + 1]
            .chars()
            .position(|c| c == '└')
            .unwrap_or_else(|| {
                panic!("[{w}] the range line leads with └:\n{}", editing.join("\n"))
            });
        for (k, want) in range.iter().enumerate() {
            let cells: Vec<char> = editing[field + 1 + k].chars().collect();
            let text: String = cells[lead - 1..cells.len() - 1].iter().collect();
            assert_eq!(
                text.trim_end(),
                *want,
                "[{w}] range line {k} under the field"
            );
        }
        crate::tui::app::handle_key(&mut app, key(KeyCode::Esc));
        assert_eq!(
            frame(&app),
            resting,
            "[{w}] leaving edit restores the resting frame"
        );
    }
}

/// S10: the `alert at` editor keeps its typed value and caret inside the
/// field on a narrow pane: its key cell clamps like the other Setup fields',
/// leaving room for `95` and the ` %` unit.
#[test]
fn the_alert_editor_caret_stays_inside_the_field_on_a_narrow_pane() {
    use crate::profile::{AppConfig, AppState};
    use crate::testutil::{draw_caret, key, right_border, symbol_at};
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    for w in [20u16, 22, 24, 25, 28] {
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: vec![crate::profile::Profile::new("a".to_string(), None, None)],
        });
        app.tab = crate::tui::app::Tab::Setup;
        app.profile_cursor.set(0);
        crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
        app.config_action_cursor = crate::tui::app::config_rows(&app)
            .iter()
            .position(|r| *r == ConfigRow::BellThreshold)
            .expect("the alert row is listed");
        for code in [KeyCode::Enter, KeyCode::Char('9'), KeyCode::Char('5')] {
            crate::tui::app::handle_key(&mut app, key(code));
        }
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 60)).unwrap();
        let (end, buf) = draw_caret(&mut term, |f| crate::tui::render::draw(f, &app));
        let border = right_border(&buf, end.y);
        assert!(
            end.x + 2 <= border,
            "[{w}] End stays inside the field ({end:?}, border {border})"
        );
        assert_eq!(
            symbol_at(&buf, end.x - 1, end.y),
            "5",
            "[{w}] End follows `95`"
        );
        assert_eq!(
            symbol_at(&buf, end.x + 1, end.y),
            "%",
            "[{w}] the unit trails the caret"
        );
    }
}

/// A Setup form field's caret that lands inside a drawn toast hides the native
/// cursor this frame, and it hides under an open modal too. Three stacked
/// DANGER toasts cover the `base url` field's caret column at 45x14.
#[test]
fn a_toast_over_a_setup_field_caret_hides_the_native_cursor() {
    use crate::profile::{AppConfig, AppState};
    use crate::tui::app::{
        Dirty, LossWarningButton, LossWarningDrop, LossWarningState, LossWarningTarget, Modal, Tab,
        ToastKind,
    };
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Compatible);

    let mut draft = crate::tui::app::build_draft_new();
    draft.base_url = InputState::new("https://api.example.com");
    draft.active = Some(ConfigRow::BaseUrl);
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(app.profile_count());
    app.config_draft = Some(draft);
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::BaseUrl)
        .expect("the new-account form lists base url");

    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    assert!(
        term.backend().cursor_visible(),
        "the setup caret shows with no toasts"
    );

    let wide = "x".repeat(53);
    for name in ["one", "two", "three"] {
        app.toast(ToastKind::Danger, format!("{name}\n{wide}\n{name} tail"));
    }

    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(45, 14)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    assert!(
        !term.backend().cursor_visible(),
        "[45x14] the setup caret hides under a toast"
    );

    // While a modal is open the whole frame is the blocker, so the body caret
    // must hide too instead of blinking on the modal; the blocker ignores
    // which modal is open.
    app.toasts.clear();
    app.open_modal(Modal::LossWarning(LossWarningState {
        focus: LossWarningButton::Save,
        target: LossWarningTarget::Switch(Tab::Fallback),
        drop: LossWarningDrop {
            dirty: vec![Dirty::NewAccountForm],
        },
    }));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    assert!(
        !term.backend().cursor_visible(),
        "the setup caret hides under an open modal"
    );
}

#[test]
fn the_auto_start_toggle_paints_its_parts_in_split_colours() {
    for tier in [
        crate::tui::theme::Tier::Full,
        crate::tui::theme::Tier::Compatible,
    ] {
        let _tier = crate::testutil::TierSandbox::new(tier);
        let mut snap = Snap::blank("a");
        for on in [true, false] {
            snap.auto_start = on;
            let line = one_row(
                ConfigRow::AutoStart,
                false,
                false,
                None,
                &snap,
                &InputState::new(""),
            );
            crate::testutil::assert_split_toggle(&line, on);
        }
    }
}

/// An editing field sits on its row's selection tint: no sunken buffer fill.
#[test]
fn an_editing_setup_field_paints_no_sunken_fill() {
    let snap = Snap::blank("a");
    let input = InputState::new("alpha");
    let line = one_row(ConfigRow::Name, true, true, None, &snap, &input);
    let text = line_text(&line);
    assert!(text.contains("alpha"), "the edit buffer renders: {text}");
    assert!(
        line.spans
            .iter()
            .all(|s| s.style.bg != Some(crate::tui::theme::bg_sunken())),
        "no span of an editing row paints BG_SUNKEN: {:?}",
        line.spans
    );
}

// ── blurred detail rows, band headings and selector icons ────────────────────

/// One claude account (`xqz1`), one codex account (`cx1`, quarantined when
/// `broken`) and one pool account (`alpha`) on the Setup tab, so every band
/// and every detail renderer is one selector step apart.
fn three_band_setup_app(broken: bool) -> App {
    use crate::gateway_admin::{PoolAccount, PoolAuth, PoolProvider};
    use crate::profile::{AppConfig, AppState, ProfileName};
    use crate::tui::app::{CodexRow, ShuntPool, Tab};
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("xqz1")],
            ..AppState::default()
        },
        profiles: vec![crate::testutil::blank_profile(&ProfileName::from("xqz1"))],
    });
    app.tab = Tab::Setup;
    app.codex_rows = vec![CodexRow {
        name: ProfileName::from("cx1"),
        active: false,
        broken,
        plan: Some("pro".to_string()),
        five_hour: None,
        seven_day: None,
        resets: None,
        fetched_at: None,
    }];
    app.shunt_pool = ShuntPool::Read(vec![PoolProvider {
        name: "claude-main".to_string(),
        auth: PoolAuth::Claude,
        accounts: vec![PoolAccount {
            name: "alpha".to_string(),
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
        }],
    }]);
    app
}

fn press(app: &mut App, code: ratatui::crossterm::event::KeyCode) {
    crate::tui::app::handle_key(app, crate::testutil::key(code));
}

fn setup_frame(app: &App) -> ratatui::buffer::Buffer {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
    term.backend().buffer().clone()
}

/// Select the `steps`-th selector row below the first, descend into its
/// detail, then ascend back to the selector with the real keys.
fn descend_and_ascend(app: &mut App, steps: usize) {
    use ratatui::crossterm::event::KeyCode;
    for _ in 0..steps {
        press(app, KeyCode::Down);
    }
    press(app, KeyCode::Enter);
    assert_eq!(app.config_focus, ConfigFocus::Actions, "enter descends");
    press(app, KeyCode::Esc);
    assert_eq!(app.config_focus, ConfigFocus::Profiles, "esc ascends");
}

/// The blurred-pane selection: the row holding `label` inside a bordered pane
/// keeps the `BG_HOVER` tint across its content width (padding columns
/// excluded), shows no caret, and its label is `label_fg` without bold.
fn assert_blurred_selection(
    buf: &ratatui::buffer::Buffer,
    label: &str,
    label_fg: ratatui::style::Color,
) {
    let rows = crate::testutil::buffer_rows(buf);
    let (y, col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            let b = r.find(label)?;
            r[..b].contains('│').then(|| (y, r[..b].chars().count()))
        })
        .unwrap_or_else(|| panic!("{label} renders in a pane:\n{}", rows.join("\n")));
    let cells: Vec<char> = rows[y].chars().collect();
    let left = (0..col).rev().find(|&x| cells[x] == '│').unwrap();
    let right = (col..cells.len()).find(|&x| cells[x] == '│').unwrap();
    let cell = |x: usize| buf.cell((x as u16, y as u16)).unwrap();
    let untinted: Vec<usize> = (left + 2..=right - 2)
        .filter(|&x| cell(x).bg != theme::bg_hover())
        .collect();
    assert_eq!(
        untinted,
        Vec::<usize>::new(),
        "the blurred pane keeps its last row's tint edge to edge: {:?}",
        rows[y]
    );
    assert_eq!(
        cell(left + 2).symbol(),
        " ",
        "a blurred pane draws no caret: {:?}",
        rows[y]
    );
    for x in col..col + label.chars().count() {
        assert_eq!(cell(x).fg, label_fg, "{label} keeps its blurred color");
        assert!(
            !cell(x).modifier.contains(Modifier::BOLD),
            "{label} drops the bold on a blurred pane"
        );
    }
}

/// Ascending from a claude account's detail keeps the row the cursor left
/// marked, so the next descend's landing row stays visible.
#[test]
fn a_blurred_claude_detail_keeps_its_last_rows_tint() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    descend_and_ascend(&mut app, 0);
    assert_eq!(
        config_rows(&app).get(app.config_action_cursor),
        Some(&ConfigRow::Name),
        "the cursor rests on the name row"
    );
    assert_blurred_selection(&setup_frame(&app), "name", theme::text_dim_color());
}

/// Ascending from a codex account's detail keeps its last action row marked.
#[test]
fn a_blurred_codex_detail_keeps_its_last_rows_tint() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    descend_and_ascend(&mut app, 1);
    assert_blurred_selection(&setup_frame(&app), "re-login", theme::accent_color());
}

/// Ascending from a pool account's detail keeps its last action row marked.
#[test]
fn a_blurred_pool_detail_keeps_its_last_rows_tint() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    descend_and_ascend(&mut app, 2);
    assert_blurred_selection(&setup_frame(&app), "refresh", theme::accent_color());
}

/// A band heading is the current-section cue, so it lifts only while the
/// selector itself holds focus on a row under it.
#[test]
fn a_band_heading_lifts_only_while_the_selector_holds_focus() {
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    press(&mut app, KeyCode::Down);
    let heading = |buf: &ratatui::buffer::Buffer| -> Vec<(ratatui::style::Color, bool)> {
        let rows = crate::testutil::buffer_rows(buf);
        let y = rows
            .iter()
            .position(|r| r.starts_with("│   codex "))
            .unwrap_or_else(|| panic!("the codex heading renders:\n{}", rows.join("\n")));
        (4..9)
            .map(|x| {
                let c = buf.cell((x, y as u16)).unwrap();
                (c.fg, c.modifier.contains(Modifier::BOLD))
            })
            .collect()
    };
    assert_eq!(
        heading(&setup_frame(&app)),
        vec![(theme::text_color(), true); 5],
        "the selector holds focus on a codex row: the heading reads TEXT + bold"
    );
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.config_focus, ConfigFocus::Actions, "enter descends");
    assert_eq!(
        heading(&setup_frame(&app)),
        vec![(theme::text_dim_color(), true); 5],
        "focus sits in the detail pane: the heading drops to TEXT_DIM + bold"
    );
}

/// Selection promotes the name alone: the dead-credential `×` before it is
/// an icon and keeps its own color and weight.
#[test]
fn the_dead_credential_glyph_keeps_its_style_on_a_selected_row() {
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(true);
    let needle = format!("{} cx1", theme::dead_credential_glyph());
    let styles = |buf: &ratatui::buffer::Buffer| {
        let rows = crate::testutil::buffer_rows(buf);
        let (y, col) = rows
            .iter()
            .enumerate()
            .find_map(|(y, r)| r.find(&needle).map(|b| (y, r[..b].chars().count())))
            .unwrap_or_else(|| panic!("{needle} renders:\n{}", rows.join("\n")));
        let cell = |x: usize| buf.cell((x as u16, y as u16)).unwrap().clone();
        let (mark, name) = (cell(col), cell(col + 2));
        (
            (mark.fg, mark.modifier.contains(Modifier::BOLD)),
            name.modifier.contains(Modifier::BOLD),
        )
    };
    let (rest_mark, rest_name_bold) = styles(&setup_frame(&app));
    assert!(!rest_name_bold, "an unselected name is not bold");
    press(&mut app, KeyCode::Down);
    let (sel_mark, sel_name_bold) = styles(&setup_frame(&app));
    assert!(sel_name_bold, "the selected, focused name promotes to bold");
    assert_eq!(
        sel_mark, rest_mark,
        "the glyph keeps its unselected color and weight (fg, bold)"
    );
}

// ── never-entered detail shading ─────────────────────────────────────────────

/// The cells inside the detail pane (right of the `││` master-detail
/// separator) that carry `BG_HOVER`.
fn detail_tinted_cells(buf: &ratatui::buffer::Buffer) -> Vec<(u16, u16)> {
    let rows = crate::testutil::buffer_rows(buf);
    let mut tinted = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        let Some(sep) = row.find("││") else {
            continue;
        };
        let cells: Vec<char> = row.chars().collect();
        let from = row[..sep].chars().count() + 1;
        for x in from..cells.len() {
            if buf.cell((x as u16, y as u16)).unwrap().bg == theme::bg_hover() {
                tinted.push((x as u16, y as u16));
            }
        }
    }
    tinted
}

/// A detail the user never opened shades no row: its cursor is a default,
/// not a memory, so the blurred claude detail stays untinted.
#[test]
fn a_never_entered_setup_detail_shades_no_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let app = three_band_setup_app(false);
    let buf = setup_frame(&app);
    assert_eq!(
        detail_tinted_cells(&buf),
        Vec::new(),
        "the never-entered detail shades nothing:\n{}",
        crate::testutil::buffer_rows(&buf).join("\n")
    );
}

/// Entering the detail once earns its remembered-row tint: walking to the
/// `auto-start` row and ascending keeps that whole row tinted.
#[test]
fn an_entered_setup_detail_keeps_the_walked_rows_tint_after_ascending() {
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.config_focus, ConfigFocus::Actions, "enter descends");
    press(&mut app, KeyCode::Down);
    assert_eq!(
        app.config_action_cursor, 1,
        "the walk lands on the auto-start row"
    );
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.config_focus, ConfigFocus::Profiles, "esc ascends");
    assert_blurred_selection(&setup_frame(&app), "auto-start", theme::text_dim_color());
}

/// Moving the selector to another account makes that account's detail a new
/// subject: the previous account's tint does not return with it.
#[test]
fn moving_the_selector_to_another_account_clears_the_detail_tint() {
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = three_band_setup_app(false);
    descend_and_ascend(&mut app, 0);
    assert_blurred_selection(&setup_frame(&app), "name", theme::text_dim_color());
    press(&mut app, KeyCode::Down);
    assert_eq!(
        detail_tinted_cells(&setup_frame(&app)),
        Vec::new(),
        "the codex detail nobody entered shades nothing"
    );
    press(&mut app, KeyCode::Up);
    assert_eq!(
        detail_tinted_cells(&setup_frame(&app)),
        Vec::new(),
        "the claude detail is never-entered again"
    );
}

// ── `switch to a rolling token` row ─────────────────────────────────────────

/// The row's copy, arm-on-first-press like `clear long-lived token`: the
/// unarmed label is fixed whatever the focus, the armed one swaps to the
/// confirm, and another row's arm never bleeds into it.
#[test]
fn rolling_switch_button_reads_its_unarmed_and_armed_labels() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let snap = Snap::blank("a");
    let input = InputState::new("");

    for selected in [false, true] {
        let arrow = if selected { "❯ " } else { "  " };
        let unarmed = one_row(
            ConfigRow::RollingTokenSwitch,
            selected,
            false,
            None,
            &snap,
            &input,
        );
        assert_eq!(
            line_text(&unarmed),
            format!("{arrow}switch to a rolling token"),
            "unarmed label (selected={selected})"
        );
        assert_ne!(
            unarmed.spans[1].style.fg,
            theme::faint().fg,
            "an ungated row is not dim (selected={selected})"
        );
        let armed = one_row(
            ConfigRow::RollingTokenSwitch,
            selected,
            false,
            Some(ConfigRow::RollingTokenSwitch),
            &snap,
            &input,
        );
        assert_eq!(
            line_text(&armed),
            format!("{arrow}press again to switch"),
            "arming swaps to the confirm copy (selected={selected})"
        );
    }
    let cross_armed = one_row(
        ConfigRow::RollingTokenSwitch,
        true,
        false,
        Some(ConfigRow::ClearSessionToken),
        &snap,
        &input,
    );
    assert_eq!(line_text(&cross_armed), "❯ switch to a rolling token");
}

/// Dim + inert where `clauth rolling-token` refuses: a disabled account and a
/// quarantined (dead) login. The arrow dims too, a stale arm shows the plain
/// label, and the hint names the reason; an ungated row carries its
/// disclosure.
#[test]
fn rolling_switch_button_dims_on_a_disabled_account_or_a_dead_login() {
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let input = InputState::new("");

    let open = Snap::blank("a");
    assert_eq!(
        row_hint(ConfigRow::RollingTokenSwitch, &open, "").as_deref(),
        Some(
            "sessions get this login's full-scope token, re-stamped by the daemon · \
             wider than a setup token · no refresh token"
        ),
    );
    let ungated = one_row(
        ConfigRow::RollingTokenSwitch,
        true,
        false,
        None,
        &open,
        &input,
    );

    let mut disabled = Snap::blank("a");
    disabled.disabled = true;
    let mut dead = Snap::blank("a");
    dead.auth_broken = true;
    for (snap, hint) in [
        (&disabled, "cannot switch a disabled account"),
        (
            &dead,
            "cannot switch: this login is dead · log in again first",
        ),
    ] {
        assert_eq!(
            row_hint(ConfigRow::RollingTokenSwitch, snap, "").as_deref(),
            Some(hint)
        );
        let gated = one_row(
            ConfigRow::RollingTokenSwitch,
            true,
            false,
            Some(ConfigRow::RollingTokenSwitch),
            snap,
            &input,
        );
        assert_eq!(
            line_text(&gated),
            "❯ switch to a rolling token",
            "a gated row ignores a stale arm ({hint})"
        );
        assert_eq!(gated.spans[1].style.fg, theme::faint().fg, "{hint}");
        assert_eq!(
            gated.spans[0].style.fg,
            theme::faint().fg,
            "the arrow dims too ({hint})"
        );
        assert_ne!(
            gated.spans[1].style.fg, ungated.spans[1].style.fg,
            "gated renders distinctly from ungated ({hint})"
        );
    }
}

/// The Setup header rendered through `build_snap` for a saved account
/// holding `picker`, at 60 cells.
fn picker_header(picker: Option<crate::profile::ModelPicker>) -> Vec<String> {
    picker_header_and_rows(picker).0
}

/// `picker_header`, plus the editable `config_rows` the same app exposes, so a
/// test can show the read-only picker line adds no row or focus stop.
fn picker_header_and_rows(
    picker: Option<crate::profile::ModelPicker>,
) -> (Vec<String>, Vec<ConfigRow>) {
    use crate::profile::{AppConfig, AppState, ProfileName};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.model_picker = picker;
    crate::profile::save_profile(&profile).expect("save the profile");
    let state = AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save the roster");
    let app = App::new(AppConfig {
        state,
        profiles: vec![profile],
    });
    let snap = build_snap(&app, &app.readings_snapshot(), true);
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    term.draw(|f| {
        draw_settings_rows(
            f,
            f.area(),
            &app,
            &[],
            0,
            &snap,
            SettingsRowsTail {
                actions_focused: false,
                toast_rects: &[],
            },
        )
    })
    .unwrap();
    (
        crate::testutil::buffer_rows(term.backend().buffer()),
        crate::tui::app::config_rows(&app),
    )
}

fn picker_row(model: &str) -> crate::profile::ModelPickerOption {
    crate::profile::ModelPickerOption {
        model: model.to_string(),
        ..Default::default()
    }
}

// picker_summary returns `none` for no table or no live row, `N option` for
// one, `N options` for more, and the replaces suffix only for Some(true).
#[test]
fn picker_summary_counts_live_rows_and_names_the_replace_flag() {
    use crate::profile::ModelPicker;
    assert_eq!(picker_summary(None), "none");
    let empty = ModelPicker::default();
    assert_eq!(picker_summary(Some(&empty)), "none");
    let blank_only = ModelPicker {
        replace_built_in: Some(true),
        options: vec![picker_row(""), picker_row("   ")],
    };
    assert_eq!(picker_summary(Some(&blank_only)), "none");
    let one = ModelPicker {
        replace_built_in: None,
        options: vec![picker_row("a"), picker_row(" ")],
    };
    assert_eq!(picker_summary(Some(&one)), "1 option");
    let two = ModelPicker {
        replace_built_in: Some(false),
        options: vec![picker_row("a"), picker_row("b")],
    };
    assert_eq!(picker_summary(Some(&two)), "2 options");
    let two_replace = ModelPicker {
        replace_built_in: Some(true),
        options: vec![picker_row("a"), picker_row("b")],
    };
    assert_eq!(
        picker_summary(Some(&two_replace)),
        "2 options (replaces built-in)"
    );
    let one_replace = ModelPicker {
        replace_built_in: Some(true),
        options: vec![picker_row("a")],
    };
    assert_eq!(
        picker_summary(Some(&one_replace)),
        "1 option (replaces built-in)"
    );
    let five_replace = ModelPicker {
        replace_built_in: Some(true),
        options: ["a", "b", "c", "d", "e"].map(picker_row).to_vec(),
    };
    assert_eq!(
        picker_summary(Some(&five_replace)),
        "5 options (replaces built-in)"
    );
}

// The picker line is read-only: not an editable row or focus stop. The
// editable rows are identical with a five-row picker and with none, and the
// header still carries the line.
#[test]
fn the_picker_line_is_not_an_editable_row_or_focus_stop() {
    let five = crate::profile::ModelPicker {
        replace_built_in: Some(true),
        options: ["a", "b", "c", "d", "e"].map(picker_row).to_vec(),
    };
    let (rows_with, editable_with) = picker_header_and_rows(Some(five));
    let (_, editable_without) = picker_header_and_rows(None);
    assert!(
        rows_with
            .iter()
            .any(|r| r.trim_end() == "picker          5 options (replaces built-in)"),
        "the header carries the five-row picker line:\n{}",
        rows_with.join("\n")
    );
    assert_eq!(
        editable_with, editable_without,
        "a picker adds no editable row or focus stop"
    );
}

// Two live rows and replace_built_in = Some(true) render the picker line, key
// padded to the 16-cell key cell, then the summary.
#[test]
fn the_setup_header_shows_the_picker_count_and_replace_flag() {
    let rows = picker_header(Some(crate::profile::ModelPicker {
        replace_built_in: Some(true),
        options: vec![picker_row("glm-5.3"), picker_row("kimi-k3")],
    }));
    assert!(
        rows.iter()
            .any(|r| r.trim_end() == "picker          2 options (replaces built-in)"),
        "the header carries the picker line:\n{}",
        rows.join("\n")
    );
}

// No [model_picker] renders `picker` followed by `none`.
#[test]
fn the_setup_header_shows_none_without_a_picker() {
    let rows = picker_header(None);
    assert!(
        rows.iter().any(|r| r.trim_end() == "picker          none"),
        "the header carries the picker line reading none:\n{}",
        rows.join("\n")
    );
}

/// The whole frame at `w`x`h` on the Setup tab, a saved account holding
/// `picker` selected.
fn picker_frame(picker: Option<crate::profile::ModelPicker>, w: u16, h: u16) -> Vec<String> {
    use crate::profile::{AppConfig, AppState, ProfileName};
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("acct");
    let mut profile = crate::testutil::blank_profile(&name);
    profile.model_picker = picker;
    crate::profile::save_profile(&profile).expect("save the profile");
    let state = AppState {
        profiles: vec![name],
        ..AppState::default()
    };
    crate::profile::save_app_state(&state).expect("save the roster");
    let mut app = App::new(AppConfig {
        state,
        profiles: vec![profile],
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(0);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    crate::testutil::buffer_rows(term.backend().buffer())
}

/// The frame row's text from its first word on, the border and padding cut.
fn row_from_first_word(row: &str) -> &str {
    row.trim_matches(|c: char| c == ' ' || c == '│')
}

// At a width where the whole value does not fit, the picker value sheds
// ` (replaces built-in)` and ends in `…`; narrower, the count itself ends in
// `…`. It never stops mid-word with no mark.
#[test]
fn a_short_picker_value_ends_in_an_ellipsis() {
    let five = crate::profile::ModelPicker {
        replace_built_in: Some(true),
        options: ["a", "b", "c", "d", "e"].map(picker_row).to_vec(),
    };
    // The detail's value column is the width less 4 cells of border and
    // padding and the 16-cell key: 29 cells at 49 columns.
    for (w, want) in [
        (49, "picker          5 options (replaces built-in)"),
        (48, "picker          5 options…"),
        (29, "picker          5 option…"),
        (28, "picker          5 optio…"),
    ] {
        let rows = picker_frame(Some(five.clone()), w, 40);
        let line = rows
            .iter()
            .map(|r| row_from_first_word(r))
            .find(|r| r.starts_with("picker "))
            .unwrap_or_else(|| panic!("[{w} cols] no picker line:\n{}", rows.join("\n")));
        assert_eq!(line, want, "[{w} cols]\n{}", rows.join("\n"));
    }
}

// At every width a cut value ends in `…`, so one that shed ` (replaces
// built-in)` never reads as a picker that keeps the built-in lineup; the
// width where the bare count fits exactly cuts the count too.
#[test]
fn a_cut_picker_value_ends_in_an_ellipsis_at_every_width() {
    const FIVE: &str = "5 options (replaces built-in)";
    for width in 0..=30 {
        let fit = fit_picker_summary(FIVE, width);
        assert!(grapheme_cells(&fit) <= width, "[{width}] {fit:?}");
        assert!(
            fit == FIVE || fit.ends_with('…') || (width == 0 && fit.is_empty()),
            "[{width}] a cut value ends in the mark: {fit:?}"
        );
    }
    for (summary, width, want) in [
        (FIVE, 29, FIVE),
        (FIVE, 28, "5 options…"),
        (FIVE, 10, "5 options…"),
        (FIVE, 9, "5 option…"),
        (FIVE, 8, "5 optio…"),
        (FIVE, 1, "…"),
        (FIVE, 0, ""),
        ("2 options", 9, "2 options"),
        ("2 options", 5, "2 op…"),
    ] {
        assert_eq!(
            fit_picker_summary(summary, width),
            want,
            "[{width}] {summary}"
        );
    }
}

// The `+ new` form shows no `picker` line.
#[test]
fn the_new_account_form_shows_no_picker_line() {
    use crate::profile::{AppConfig, AppState};
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(app.profile_count());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    // Desktop width: the selector shares each row with the detail, so a word
    // is looked for anywhere in the row.
    let has_word = |word: &str| {
        rows.iter()
            .any(|r| r.split([' ', '│']).any(|token| token == word))
    };
    assert!(
        has_word("type"),
        "control: the form is drawn:\n{}",
        rows.join("\n")
    );
    assert!(
        !has_word("picker"),
        "the new-account form has no picker line:\n{}",
        rows.join("\n")
    );
}
