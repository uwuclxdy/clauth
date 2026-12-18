#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::profile::{AppConfig, AppState, Profile, ProfileName};
use crate::status::{Impact, Incident, IncidentUpdate, UpdatePhase};
use crate::tui::app::{App, ConfigFocus, StatusFocus};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;

fn oauth(name: &str, auto: bool) -> Profile {
    Profile {
        model_picker: None,
        name: name.into(),
        base_url: None,
        api_key: None,
        auto_start: auto,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: BTreeMap::new(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: Some(80.0),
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
        credentials: Some(crate::testutil::oauth_pair(name)),
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

/// A 5h and 7d OAuth reading with no reset stamp, seeded into the OAuth store
/// by the fixtures whose expected bytes carry those figures.
fn oauth_usage(five: f64, seven: f64) -> crate::usage::UsageInfo {
    use crate::usage::UsageWindow;
    crate::usage::UsageInfo {
        plan: None,
        five_hour: Some(UsageWindow {
            utilization: five,
            resets_at: None,
        }),
        seven_day: Some(UsageWindow {
            utilization: seven,
            resets_at: None,
        }),
        ..crate::usage::UsageInfo::default()
    }
}

fn hybrid_creds() -> crate::profile::ClaudeCredentials {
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

fn demo_incidents() -> Vec<Incident> {
    vec![
        Incident {
            id: "6ptd5skgmy3v".into(),
            title: "opus 4.8 degraded service".into(),
            link: "https://stspg.io/abc".into(),
            phase: UpdatePhase::Monitoring,
            impact: Impact::Minor,
            started_ms: 1_780_740_881_000,
            resolved_ms: None,
            components: vec![
                ("claude.ai".into(), "operational".into()),
                ("Claude Code".into(), "degraded_performance".into()),
                ("Claude API".into(), "major_outage".into()),
            ],
            updates: vec![
                IncidentUpdate {
                    phase: UpdatePhase::Monitoring,
                    at_ms: 1_780_741_000_000,
                    text: "a fix has been implemented and we are monitoring".into(),
                    transitions: vec![
                        (
                            "claude.ai".into(),
                            "degraded_performance".into(),
                            "operational".into(),
                        ),
                        (
                            "Claude Code".into(),
                            "major_outage".into(),
                            "degraded_performance".into(),
                        ),
                    ],
                },
                IncidentUpdate {
                    phase: UpdatePhase::Investigating,
                    at_ms: 1_780_740_881_000,
                    text: "we are currently investigating this issue.".into(),
                    transitions: Vec::new(),
                },
            ],
        },
        Incident {
            id: "fprlnsvdnr2k".into(),
            title: "elevated errors on many claude models".into(),
            link: "https://stspg.io/def".into(),
            phase: UpdatePhase::Resolved,
            impact: Impact::None,
            started_ms: 1_780_684_084_000,
            resolved_ms: Some(1_780_686_904_000),
            components: Vec::new(),
            updates: vec![IncidentUpdate {
                phase: UpdatePhase::Resolved,
                at_ms: 1_780_686_904_000,
                text: "this incident has been resolved.".into(),
                transitions: Vec::new(),
            }],
        },
    ]
}

fn dump(app: &App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, app)).unwrap();
    crate::testutil::buffer_rows(term.backend().buffer())
        .into_iter()
        .map(|r| r + "\n")
        .collect()
}

#[test]
fn overview_selection_moves_inside_a_persistent_viewport() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: (0..25)
            .map(|i| oauth(&format!("fixture-{i:02}"), false))
            .collect(),
    });
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    app.overview_cursor = 20;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let first = crate::testutil::buffer_rows(term.backend().buffer());
    let before = first
        .iter()
        .position(|line| line.contains("fixture-20"))
        .expect("selected account visible");
    app.overview_cursor = 18;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let second = crate::testutil::buffer_rows(term.backend().buffer());
    let after = second
        .iter()
        .position(|line| line.contains("fixture-18"))
        .expect("previous account visible");
    assert_eq!(after + 2, before, "the cursor moves within the viewport");
    assert!(
        second.iter().any(|line| line.contains("fixture-21")),
        "three later rows stay visible"
    );
}

#[test]
fn account_selectors_hold_separate_viewports_across_tabs_and_resize() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: (0..25)
            .map(|i| oauth(&format!("fixture-{i:02}"), false))
            .collect(),
    });
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    app.profile_cursor.set(20);
    app.overview_cursor = 20;
    term.draw(|f| super::draw(f, &app)).unwrap();
    app.tab = Tab::Setup;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let setup_offset = app.setup_selector.offset.get();
    assert!(setup_offset > 0, "setup scrolled to selected account");
    app.tab = Tab::Usage;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert!(
        app.usage_selector.offset.get() > 0,
        "usage has its own viewport"
    );
    app.profile_cursor.set(0);
    app.overview_cursor = 0;
    app.tab = Tab::Overview;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.overview_selector.offset.get(),
        0,
        "overview begins at its first row"
    );
    app.tab = Tab::Setup;
    term.backend_mut().resize(80, 14);
    term.autoresize().unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.setup_selector.offset.get(),
        0,
        "resize and selection clamp the old viewport"
    );
    assert_eq!(
        setup_offset,
        app.usage_selector.offset.get(),
        "inactive usage offset persists"
    );
}

/// The Status selector keeps two lines of context past its two-line cursor
/// row: walking down from the top, the offset holds at 0 until the incident's
/// block plus two lines would pass the even viewport, then follows it.
#[test]
fn the_incident_selector_scrolls_with_two_lines_of_context() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    let template = demo_incidents().remove(0);
    app.status.incidents = (0..12)
        .map(|i| {
            let mut incident = template.clone();
            incident.title = format!("incident-{i:02}");
            incident
        })
        .collect();
    app.tab = Tab::Status;
    let mut term = Terminal::new(TestBackend::new(80, 17)).unwrap();
    let mut offsets = Vec::new();
    for c in 0..12 {
        app.status.cursor = c;
        term.draw(|f| super::draw(f, &app)).unwrap();
        offsets.push(app.status.selector.offset.get());
    }
    let viewport = app.status.selector.viewport.get();
    assert_eq!(
        viewport, 10,
        "the 80x17 status selector shows five incidents"
    );
    // Incident c spans lines 2c..2c+2; two lines past it end at 2c+4. The last
    // offset that still fills the view is 24 - 10 = 14.
    let expected: Vec<usize> = (0..12_usize)
        .map(|c| (2 * c + 4).saturating_sub(10).min(14))
        .collect();
    assert_eq!(offsets, expected, "status offset per cursor incident");
}

#[test]
fn incident_selector_moves_by_two_rows_without_recentering() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    let template = demo_incidents().remove(0);
    app.status.incidents = (0..12)
        .map(|i| {
            let mut incident = template.clone();
            incident.title = format!("incident-{i:02}");
            incident
        })
        .collect();
    app.tab = Tab::Status;
    app.status.cursor = 11;
    let mut term = Terminal::new(TestBackend::new(80, 17)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let bottom = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        bottom.iter().any(|line| line.contains("❯ incident-11")),
        "last item is visible"
    );
    let bottom_bar: String = (5..14)
        .map(|y| {
            term.backend()
                .buffer()
                .cell((22, y))
                .unwrap()
                .symbol()
                .to_string()
        })
        .collect();
    assert!(
        bottom_bar.ends_with('┃'),
        "thumb reaches the bottom: {bottom_bar}"
    );
    app.status.cursor = 10;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let first = crate::testutil::buffer_rows(term.backend().buffer());
    let before = first
        .iter()
        .position(|line| line.contains("❯ incident-10"))
        .expect("selected incident visible");
    app.status.cursor = 9;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let second = crate::testutil::buffer_rows(term.backend().buffer());
    let after = second
        .iter()
        .position(|line| line.contains("❯ incident-09"))
        .expect("previous incident visible");
    assert_eq!(
        after + 2,
        before,
        "both rows move inside the persistent viewport"
    );
    app.status.cursor = 11;
    app.status.selector.offset.set(16);
    term.backend_mut().resize(80, 19);
    term.autoresize().unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.status.selector.offset.get(),
        12,
        "13-line viewport starts at a title, not an orphan phase"
    );
    let resized = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        resized[4].contains("incident-06"),
        "the first visible row is incident 06's title"
    );
    assert!(
        resized.iter().any(|line| line.contains("❯ incident-11")),
        "final incident remains reachable"
    );
    term.backend_mut().resize(80, 10);
    term.autoresize().unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let tiny = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        tiny.iter().any(|line| line.contains("❯ incident-11")),
        "one-line selector shows selected title"
    );
}

/// PageDown on the Overview selector moves the cursor one page (12 visible
/// rows at 80x24 → cursor 2 becomes 13) and keeps the selection at least two
/// rows off the list's bottom edge; both page keys stop at the ends.
#[test]
fn overview_selector_pages_the_cursor_and_stops_at_the_ends() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let profiles: Vec<Profile> = (0..25)
        .map(|i| crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}"))))
        .collect();
    let names = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            ..AppState::default()
        },
        profiles,
    });
    app.tab = Tab::Overview;
    app.overview_cursor = 2;
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.overview_selector.viewport.get(),
        12,
        "the 80x24 overview lists twelve rows"
    );
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(
        app.overview_cursor, 13,
        "cursor 2 pages to 13 (2 + viewport - 1)"
    );
    term.draw(|f| super::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let caret = rows
        .iter()
        .position(|r| r.contains('❯'))
        .expect("the selected row stays visible after paging");
    let list_bottom = rows[caret..]
        .iter()
        .position(|r| r.contains('╰'))
        .map(|i| caret + i - 1)
        .expect("the accounts pane's bottom border sits below the caret");
    assert_eq!(
        list_bottom - caret,
        2,
        "two context rows below the selection (caret {caret}, list bottom {list_bottom})"
    );
    app.overview_cursor = 24;
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.overview_cursor, 24, "PageDown stops at the last row");
    app.overview_cursor = 0;
    handle_key(&mut app, crate::testutil::key(KeyCode::PageUp));
    assert_eq!(app.overview_cursor, 0, "PageUp stops at the first row");
}

/// Config's rows wrap and carry band headers and blank spacers, so paging by
/// ROW count would skip lines. The cursor must land on the last row whose
/// published start line is within one page of lines, and the old last visible
/// line must stay visible after the page.
#[test]
fn config_page_down_steps_lines_and_skips_nothing() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    use ratatui::{Terminal, backend::TestBackend};
    let _home = crate::testutil::HomeSandbox::new();

    for (w, h) in [(40u16, 24u16), (50u16, 14u16)] {
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        app.tab = Tab::Config;
        app.global_config_cursor = 0;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        let viewport = app.global_config_viewport.get();
        assert!(viewport >= 4, "config publishes its viewport at {w}x{h}");
        let starts: Vec<usize> = app.global_config_row_starts.borrow().clone();
        assert_eq!(starts.len(), 22, "one start line per config row");
        handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
        let target = starts[0] + viewport - 1;
        let expected = (0..starts.len())
            .rev()
            .find(|&i| starts[i] <= target)
            .unwrap();
        assert_eq!(
            app.global_config_cursor, expected,
            "the cursor lands on the last row within one page of lines at {w}x{h}"
        );
        if (w, h) == (40, 24) {
            // The rows wrap at 40 cols, so a row-count page (viewport - 1 rows)
            // would land on row 17; paging by lines lands on row 7.
            assert_eq!(app.global_config_cursor, 7, "40x24 lands on row 7, not 17");
        }
        term.draw(|f| super::draw(f, &app)).unwrap();
        assert!(
            app.global_config_offset.get() <= viewport,
            "the view never jumps past the old bottom line (no content skipped) at {w}x{h}"
        );
    }
}

/// The single-line selectors page the cursor by viewport - 1 and stop at the
/// ends — one table-driven sweep over the surfaces the other tests don't reach.
#[test]
fn single_line_selectors_page_the_cursor_and_stop_at_the_ends() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    use ratatui::{Terminal, backend::TestBackend};
    let _home = crate::testutil::HomeSandbox::new();

    let profiles: Vec<Profile> = (0..25)
        .map(|i| crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}"))))
        .collect();
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();

    for (name, tab, last_row) in [("usage", Tab::Usage, 24usize), ("setup", Tab::Setup, 25)] {
        let mut app = App::new(AppConfig {
            state: AppState {
                profiles: names.clone(),
                ..AppState::default()
            },
            profiles: profiles.clone(),
        });
        app.tab = tab;
        app.profile_cursor.set(0);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        // 25 rows (Setup: 25 + `+ new`) at 80x24 leave an 18-row pane, so one
        // page = 17 rows.
        handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
        assert_eq!(
            app.profile_cursor.read(),
            17,
            "{name} pages the cursor by 17 rows"
        );
        // Land on the last row and PageDown: it stays.
        app.profile_cursor.set(last_row);
        handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
        assert_eq!(
            app.profile_cursor.read(),
            last_row,
            "{name} PageDown stays at the last row"
        );
    }
}

/// Status's two-line incident rows page by the rows that fit in viewport - 1
/// lines, never past the last incident.
#[test]
fn status_incident_list_pages_by_rows_that_fit_in_viewport_minus_one() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    let template = demo_incidents().remove(0);
    app.status.incidents = (0..40)
        .map(|i| {
            let mut incident = template.clone();
            incident.title = format!("incident-{i:02}");
            incident
        })
        .collect();
    app.tab = Tab::Status;
    app.status.cursor = 0;
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    // 40 two-line incidents at 80x24 draw 18 lines (9 incidents); one page is
    // 17 lines = 8 rows.
    assert_eq!(
        app.status.selector.viewport.get(),
        18,
        "the incident list draws 18 lines"
    );
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.status.cursor, 8, "two-line rows page by 8 rows");
    app.status.cursor = 39;
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.status.cursor, 39, "PageDown stops at the last incident");
    app.status.cursor = 0;
    handle_key(&mut app, crate::testutil::key(KeyCode::PageUp));
    assert_eq!(app.status.cursor, 0, "PageUp stops at the first incident");
}

#[test]
fn long_config_pane_follows_selection_without_repinning() {
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS.len() - 1;
    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert!(
        app.global_config_offset.get() > 0,
        "last config row needs an offset"
    );
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::SpendBudget)
        .unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let middle = app.global_config_offset.get();
    assert!(middle > 0, "middle selection keeps rows above it");
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let before = rows
        .iter()
        .position(|r| r.contains("allow extra usage"))
        .unwrap();
    app.global_config_cursor += 1;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let after = rows
        .iter()
        .position(|r| r.contains("allow extra usage"))
        .unwrap();
    assert_eq!(after, before, "nearby selection does not recenter the form");
    app.global_config_cursor = 0;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.global_config_offset.get(),
        0,
        "first row restores the top"
    );
}

/// A form whose view is derived from the frame alone (the smallest offset
/// showing the row, or a follow seeded at the bottom or at the row) puts a
/// mid-form row back at offset 1 after the pane grows, or loses the view after
/// a move or a resize; the saved viewport only clamps to the new maximum, and
/// an adjacent move or a resize that still fits leaves the row where it was
/// drawn, at the maximum and below it.
#[test]
fn a_grown_config_pane_clamps_its_saved_viewport_instead_of_recomputing_it() {
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS.len() - 1;
    let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.global_config_offset.get(),
        23,
        "the last row stops at the 80x14 pane's maximum, 31 - 8"
    );
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::AutoStartQueue)
        .unwrap();
    term.backend_mut().resize(80, 24);
    term.autoresize().unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    // At 80x24 the form draws 31 lines (22 rows, 4 band headers, 3 spacers,
    // the wrapped home-tab row's second line and the focused row's hint) in an
    // 18-row pane, so the saved offset from 80x14 clamps to 31 - 18; the row's
    // line 15 sits on 13 + 2, the band's edge, so the follow leaves it there.
    assert_eq!(
        app.global_config_offset.get(),
        13,
        "the saved viewport clamps to the grown pane's maximum"
    );
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    let before = rows
        .iter()
        .position(|row| row.contains("auto-start queue"))
        .unwrap();
    app.global_config_cursor += 1;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert_eq!(
        rows.iter().position(|row| row.contains("auto-start queue")),
        Some(before),
        "an adjacent move does not repin the grown pane"
    );
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::ContextNudge)
        .unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    // ContextNudge's line 14 falls inside the 13 + 2 band, so the follow lifts
    // the view to 14 - 2, below the maximum; a view seeded at the bottom on
    // every draw reads 12 here too, then drops back to 13 on the next move.
    assert_eq!(
        app.global_config_offset.get(),
        12,
        "an upward move follows the row"
    );
    app.global_config_cursor += 1;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.global_config_offset.get(),
        12,
        "an adjacent move keeps a viewport below the maximum"
    );
    // The row's lines 15-16 keep two lines either side inside an 8-row pane
    // at offset 12, and 12 stays under the 80x24 maximum of 13, so neither
    // resize moves the view; a view reseeded at the bottom or at the row on
    // a resize reads 13 in both.
    for (height, label) in [(14, "a shrunk pane"), (24, "a regrown pane")] {
        term.backend_mut().resize(80, height);
        term.autoresize().unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        assert_eq!(
            app.global_config_offset.get(),
            12,
            "{label} keeps a saved view that still fits"
        );
    }
    term.backend_mut().resize(70, 24);
    term.autoresize().unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    // At 70 columns one more line wraps below the row, so the form grows to
    // 32 lines and its maximum to 14 while the row keeps lines 15-16: the
    // saved 12 still fits and holds; a view reseeded on a width or length
    // change reads 13 from the bottom or the row and 1 from the top.
    assert_eq!(
        app.global_config_offset.get(),
        12,
        "a narrower pane keeps a saved view that still fits"
    );
    app.global_config_cursor = 0;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.global_config_offset.get(),
        0,
        "first row restores the top"
    );
}

#[test]
fn services_selector_keeps_adjacent_rows_visible_and_clamps_after_shrink() {
    use crate::tui::app::{Check, Health, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Services;
    let labels = ["shunt", "delegates", "plugin", "herdr"];
    app.services.checks = labels
        .iter()
        .map(|label| Check {
            label,
            health: Health::Warn,
            detail: vec!["service ready".into()],
            fix: None,
            problems: Vec::new(),
            shunt_focus: Vec::new(),
            shunt_action_start: None,
        })
        .collect();
    app.services.cursor = 3;
    let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let bottom = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(bottom[5].contains("herdr"), "last service is visible");
    assert_eq!(
        app.services.selector.offset.get(),
        1,
        "short list scrolls one row"
    );
    app.services.cursor = 2;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let adjacent = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        adjacent[4].contains("plugin"),
        "cursor moves inside the viewport"
    );
    assert!(
        adjacent[5].contains("herdr"),
        "lower context remains visible"
    );
    assert_eq!(
        app.services.selector.offset.get(),
        1,
        "adjacent selection keeps the viewport"
    );
    app.services.checks.truncate(1);
    app.services.cursor = 0;
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert_eq!(
        app.services.selector.offset.get(),
        0,
        "shorter list resets offset"
    );
}

#[test]
fn a_three_line_status_viewport_shows_only_whole_incidents() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    let template = demo_incidents().remove(0);
    app.status.incidents = (0..12)
        .map(|i| {
            let mut incident = template.clone();
            incident.title = format!("incident-{i:02}");
            incident
        })
        .collect();
    app.tab = Tab::Status;
    app.status.cursor = 11;
    let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(rows[3].contains("incident-11"), "selected title is visible");
    assert_eq!(
        rows[4].chars().take(22).collect::<String>(),
        "│        ● monitoring ",
        "selected phase line is visible"
    );
    assert!(!rows[5].contains("incident-"), "no orphan title at bottom");
    assert_eq!(app.status.selector.offset.get(), 22);
    assert_eq!(
        term.backend().buffer().cell((22, 5)).unwrap().symbol(),
        "┃",
        "thumb reaches the bottom of the full panel viewport"
    );
    assert_eq!(
        term.backend().buffer().cell((22, 4)).unwrap().symbol(),
        "┊",
        "track occupies the whole panel above the bottom thumb"
    );
    app.status.cursor = 0;
    term.draw(|f| super::draw(f, &app)).unwrap();
    let rows = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(rows[3].contains("incident-00"), "first title is reachable");
    assert_eq!(
        rows[4].chars().take(22).collect::<String>(),
        "│        ● monitoring ",
        "first phase line is visible"
    );
    assert!(
        !rows[5].contains("incident-"),
        "bottom stays whole at the top"
    );
    assert_eq!(
        term.backend().buffer().cell((22, 3)).unwrap().symbol(),
        "┃",
        "thumb reaches the top"
    );
}

#[test]
fn a_shrunk_selector_restores_its_first_row_and_removes_its_bar() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: (0..25)
            .map(|i| oauth(&format!("fixture-{i:02}"), false))
            .collect(),
    });
    app.tab = Tab::Usage;
    app.profile_cursor.set(24);
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    assert!(app.usage_selector.offset.get() > 0);
    app.config().profiles.truncate(5);
    app.profile_cursor.set(4);
    term.draw(|f| super::draw(f, &app)).unwrap();
    let lines = crate::testutil::buffer_rows(term.backend().buffer());
    assert!(
        lines.iter().any(|line| line.contains("fixture-00")),
        "first row returns"
    );
    assert_eq!(
        app.usage_selector.offset.get(),
        0,
        "fitting list has no offset"
    );
    let bar: String = (4..22)
        .map(|y| {
            term.backend()
                .buffer()
                .cell((23, y))
                .unwrap()
                .symbol()
                .to_string()
        })
        .collect();
    assert!(
        !bar.contains('┊') && !bar.contains('┃'),
        "fitting list has no scrollbar: {bar}"
    );
}

#[test]
fn hybrid_renders_the_activity_and_deadline_of_its_provider_cache() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::{ClaudeCredentials, OAuthToken};
    use crate::tui::app::Tab;
    use crate::usage::{FetchLeg, ProfileActivity, mark_activity, mark_fetch_activity};

    let mut hybrid = oauth("hybrid", false);
    hybrid.base_url = Some("https://api.deepseek.com".to_string());
    hybrid.api_key = Some("key".to_string());
    hybrid.provider = crate::providers::Provider::from_base_url("https://api.deepseek.com");
    hybrid.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "access".to_string(),
            refresh_token: Some("refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let name = hybrid.name.clone();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![name.clone()],
            ..AppState::default()
        },
        profiles: vec![hybrid],
    });
    let now = crate::usage::now_ms();
    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .insert(FetchLeg::OAuth.key(name.clone()), now + 11_000);
    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .insert(FetchLeg::ThirdParty.key(name.clone()), now + 222_000);

    mark_activity(&app.activity, &name, ProfileActivity::Fetching);
    app.tab = Tab::Usage;
    let oauth_only_usage = dump(&app, 100, 24);
    assert!(
        (oauth_only_usage.contains("refresh in 221s")
            || oauth_only_usage.contains("refresh in 222s"))
            && !oauth_only_usage.contains("refresh in 11s"),
        "provider figures keep their provider countdown while OAuth fetches:\n{oauth_only_usage}"
    );
    app.tab = Tab::Overview;
    let oauth_only_overview = dump(&app, 100, 24);
    assert!(
        oauth_only_overview.contains("221s") || oauth_only_overview.contains("222s"),
        "overview keeps the provider countdown while OAuth fetches:\n{oauth_only_overview}"
    );

    mark_fetch_activity(
        &app.activity,
        &FetchLeg::ThirdParty.key(name),
        ProfileActivity::Fetching,
    );
    for tab in [Tab::Usage, Tab::Overview] {
        app.tab = tab;
        let provider_fetch = dump(&app, 100, 24);
        assert!(
            provider_fetch.contains(crate::spinner::SPINNER_FRAMES[0]),
            "the provider fetch replaces its own countdown on {tab:?}:\n{provider_fetch}"
        );
    }
}

/// A logged-in oauth profile whose published OAuth deadline already passed and
/// which no fetch leg has marked: the state a row is in when it falls due while
/// the scheduler is still busy with an earlier fetch round.
fn app_with_a_passed_deadline(name: &str) -> App {
    use crate::profile::{ClaudeCredentials, OAuthToken};
    use crate::usage::FetchLeg;

    let mut due = oauth(name, false);
    due.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "access".to_string(),
            refresh_token: Some("refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let key = due.name.clone();
    let app = App::new(AppConfig {
        state: AppState {
            profiles: vec![key.clone()],
            ..AppState::default()
        },
        profiles: vec![due],
    });
    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .insert(FetchLeg::OAuth.key(key), crate::usage::now_ms() - 1_500);
    app
}

/// Cells of the first frame row holding `needle`, drawn at `w` x `h`.
fn cells_of_row_holding(app: &App, w: u16, h: u16, needle: &str) -> Vec<ratatui::buffer::Cell> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, app)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows = crate::testutil::buffer_rows(&buf);
    let y = rows
        .iter()
        .position(|r| r.contains(needle))
        .unwrap_or_else(|| panic!("no row holds {needle:?}:\n{}", rows.join("\n")));
    (0..w).map(|x| buf[(x, y as u16)].clone()).collect()
}

#[test]
fn an_overview_row_past_its_deadline_spins_queued_instead_of_reading_zero() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut app = app_with_a_passed_deadline("dueacct");
    app.tab = Tab::Overview;
    let cells = cells_of_row_holding(&app, 100, 24, "dueacct");
    let text: String = cells.iter().map(|c| c.symbol()).collect();
    assert!(
        !text.split_whitespace().any(|w| w == "0s"),
        "a passed deadline must not freeze the timer at `0s`:\n{text}"
    );
    let spinner: Vec<_> = cells
        .iter()
        .filter(|c| crate::spinner::SPINNER_FRAMES.contains(&c.symbol()))
        .collect();
    assert_eq!(
        spinner.len(),
        1,
        "the due row shows one queued spinner frame in its timer slot:\n{text}"
    );
    assert_eq!(
        spinner[0].fg,
        crate::tui::theme::text_faint_color(),
        "the queued spinner is the gray (TEXT_FAINT) one"
    );
}

#[test]
fn a_usage_status_row_past_its_deadline_reads_queued_instead_of_refresh_in_zero() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut app = app_with_a_passed_deadline("dueacct");
    app.tab = Tab::Usage;
    let usage = dump(&app, 100, 24);
    assert!(
        !usage.contains("refresh in 0s"),
        "a passed deadline must not read `refresh in 0s`:\n{usage}"
    );
    let queued = usage
        .lines()
        .find(|l| l.contains(" queued"))
        .unwrap_or_else(|| panic!("the due row's status line names `queued`:\n{usage}"));
    assert!(
        crate::spinner::SPINNER_FRAMES
            .iter()
            .any(|f| queued.contains(&format!("{f} queued"))),
        "`queued` follows its spinner frame:\n{queued}"
    );
}

/// A stood-down instance mirrors another process's disk and runs no fetch round
/// of its own, so a past published deadline is its own cache-mtime estimate, not
/// a due fetch. Both surfaces must render that row as overdue — the `+4m` age
/// under its amber staleness cue, the usage row's `refresh overdue` — never a
/// `queued` spinner promising work this process will not do, and never a
/// countdown frozen at `0s`.
#[test]
fn a_stood_down_row_past_its_deadline_shows_its_overdue_age_not_queued() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut app = app_with_a_passed_deadline("dueacct");
    // 4m30s past due: `+4m` holds 30 s from either minute boundary.
    app.next_refresh_per_profile.lock().unwrap().insert(
        crate::usage::FetchLeg::OAuth.key(ProfileName::from("dueacct")),
        crate::usage::now_ms() - 270_000,
    );
    // Another instance wins the usage-fetch lease first; its `File` must stay
    // alive so the flock stays held for the rest of the test.
    let other = crate::daemon::FetchLease::new();
    assert!(other.acquire(), "the competing instance wins the lease");
    assert!(
        !app.fetch_lease.acquire(),
        "this TUI stands down while another instance holds the lease"
    );

    // A cached reading is the staleness case: the timer keeps the amber cue a
    // `queued` spinner would replace.
    app.usage_status
        .lock()
        .unwrap()
        .insert("dueacct".to_string(), crate::usage::FetchStatus::Cached);

    app.tab = Tab::Overview;
    let cells = cells_of_row_holding(&app, 100, 24, "dueacct");
    let text: String = cells.iter().map(|c| c.symbol()).collect();
    assert!(
        !cells
            .iter()
            .any(|c| crate::spinner::SPINNER_FRAMES.contains(&c.symbol())),
        "a stood-down row must not claim a queued fetch:\n{text}"
    );
    assert!(
        !text.contains("0s"),
        "the mirror's past estimate must not floor at `0s`:\n{text}"
    );
    assert_eq!(
        text.split_whitespace().filter(|w| *w == "+4m").count(),
        1,
        "the mirror's past estimate reads its overdue age:\n{text}"
    );
    let plus = cells
        .iter()
        .position(|c| c.symbol() == "+")
        .unwrap_or_else(|| panic!("the timer slot holds no overdue age:\n{text}"));
    assert_eq!(
        cells[plus + 1].symbol(),
        "4",
        "the cell is the age:\n{text}"
    );
    assert_eq!(
        cells[plus + 2].symbol(),
        "m",
        "the cell is the age:\n{text}"
    );
    assert_eq!(
        cells[plus].fg,
        crate::tui::theme::warning_color(),
        "the stood-down overdue age keeps its amber staleness cue:\n{text}"
    );

    app.tab = Tab::Usage;
    let usage = dump(&app, 100, 24);
    assert!(
        !usage.lines().any(|l| l.contains(" queued")),
        "a stood-down status row names no queued fetch:\n{usage}"
    );
    assert!(
        usage.contains("refresh overdue"),
        "the mirror's past estimate reads overdue:\n{usage}"
    );
    assert!(
        !usage.contains("refresh in 0s"),
        "a passed deadline must not read `refresh in 0s`:\n{usage}"
    );
}

/// A stood-down instance never gets the probe's status, so a probed account
/// it holds no reading for says where the reading comes from, never `loading`
/// with no probe of its own coming.
#[test]
fn a_stood_down_probed_account_with_nothing_cached_says_who_reads_it() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut probed = oauth("probed", false);
    probed.credentials = None;
    probed.usage_probe = true;
    probed.has_long_lived_sidecar = true;
    let key = probed.name.clone();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![key],
            ..AppState::default()
        },
        profiles: vec![probed],
    });
    // Another instance wins the usage-fetch lease first; its `File` must stay
    // alive so the flock stays held for the rest of the test.
    let other = crate::daemon::FetchLease::new();
    assert!(other.acquire(), "the competing instance wins the lease");
    assert!(!app.fetch_lease.acquire(), "this TUI stands down");

    app.tab = Tab::Usage;
    let usage = dump(&app, 100, 40);
    let row = usage
        .lines()
        .find(|l| l.contains("no reading yet"))
        .unwrap_or_else(|| panic!("the Claude row says who reads it:\n{usage}"));
    assert_eq!(
        row,
        "│                            ││   no reading yet from the clauth process that fetches usage        │"
    );
    assert!(!usage.contains("loading"), "{usage}");
}

#[test]
fn a_two_line_toast_bolds_the_head_and_dims_the_detail() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;
    use ratatui::style::Modifier;

    // Centralized diagnostics render a `head\ndetail` body: head bold, detail
    // dim below it. No toast carried a detail line before, so this render path
    // (`toasts::draw`'s detail loop) was never exercised until now.
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.toast(ToastKind::Danger, "QHEAD\nQNOTE");

    let (w, h) = (80u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer().clone();
    let out = dump(&app, w, h);

    let modifier_at = |needle: &str| -> Modifier {
        let (row, line) = out
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(needle))
            .unwrap_or_else(|| panic!("`{needle}` missing from toast:\n{out}"));
        // The header's block glyphs are one cell but three bytes, so the
        // buffer's cell index counts characters, not the string's byte offset.
        let byte = line.find(needle).unwrap();
        let col = line[..byte].chars().count();
        buf.content[row * (w as usize) + col].modifier
    };

    assert!(
        modifier_at("QHEAD").contains(Modifier::BOLD),
        "toast head is bold:\n{out}"
    );
    assert!(
        !modifier_at("QNOTE").contains(Modifier::BOLD),
        "toast detail line is dim, not bold:\n{out}"
    );
}

/// The toast stack of an 80x24 frame: the column its bar sits in, and each
/// toast row read cell by cell up to the stack's right edge (2 cells in from
/// the frame's), the cell a wide glyph spills into skipped.
fn toast_rows(app: &App) -> (u16, Vec<String>) {
    let (w, h) = (80u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, app)).unwrap();
    let buf = term.backend().buffer();
    let bar_x = (0..w)
        .find(|&x| buf[(x, 2)].symbol() == "┃")
        .expect("a toast bar on row 2");
    let rows = (2..h)
        .take_while(|&y| buf[(bar_x, y)].symbol() == "┃")
        .map(|y| {
            let mut row = String::new();
            let mut x = bar_x;
            while x < w - 2 {
                let symbol = buf[(x, y)].symbol();
                row.push_str(symbol);
                x += ratatui::text::Span::raw(symbol).width().max(1) as u16;
            }
            row.trim_end().to_string()
        })
        .collect();
    (bar_x, rows)
}

fn toast_app(kind: crate::tui::app::ToastKind, body: String) -> App {
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.toast(kind, body);
    app
}

/// The longest refusal the create toast carries holds on a real 80-column
/// frame, whose budget is the 57 cells the wrap tests use.
#[test]
fn the_longest_first_account_refusal_fits_an_80_column_toast() {
    use crate::tui::app::ToastKind;
    let _home = crate::testutil::HomeSandbox::new();
    let app = toast_app(
        ToastKind::Danger,
        "create failed\nmove ~/.claude/.credentials.json away, then try again: it differs from \
         the macOS Keychain's login"
            .to_string(),
    );
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(57),
            vec![
                "┃ create failed".to_string(),
                "┃ move ~/.claude/.credentials.json away, then try again: it".to_string(),
                "┃ differs from the macOS Keychain's login".to_string(),
            ]
        )
    );
}

/// A toast detail naming a prose marker code point (a failure's escaped
/// error text) shows it escaped, and the text after it stays plain detail.
#[test]
fn a_toast_escapes_a_prose_marker_in_its_detail() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ToastKind, escape_control};
    let app = toast_app(
        ToastKind::Danger,
        format!("save failed\n{}", escape_control("x\u{E000}y z")),
    );
    let (_, rows) = toast_rows(&app);
    assert_eq!(
        rows,
        vec!["┃ save failed".to_string(), "┃ x\\u{e000}y z".to_string()],
        "the marker renders escaped"
    );
}

/// The column a toast whose widest shown row is `content` cells wide starts
/// at: the stack ends 2 cells in from the 80-cell frame, and the toast is
/// `┃ ` + content + 1 pad cell.
fn bar_column(content: u16) -> u16 {
    78 - (content + 3)
}

#[test]
fn a_toast_past_three_rows_keeps_three_and_ends_the_last_in_an_ellipsis() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;

    // Sixteen 9-char words at the 57-cell budget wrap five to a row: the head
    // plus four detail rows, five in all. The widest shown row is the third,
    // 49 cells + the ellipsis.
    let words: Vec<String> = (1..=16).map(|i| format!("word{i:05}")).collect();
    let app = toast_app(
        ToastKind::Danger,
        format!("move failed\n{}", words.join(" ")),
    );
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(50),
            vec![
                "┃ move failed".to_string(),
                "┃ word00001 word00002 word00003 word00004 word00005".to_string(),
                "┃ word00006 word00007 word00008 word00009 word00010…".to_string(),
            ]
        )
    );

    // A full-width third row has no cell for the ellipsis: it takes the last
    // character's.
    let app = toast_app(
        ToastKind::Danger,
        format!("move failed\n{}", "x".repeat(200)),
    );
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(57),
            vec![
                "┃ move failed".to_string(),
                format!("┃ {}", "x".repeat(57)),
                format!("┃ {}…", "x".repeat(56)),
            ]
        )
    );
}

#[test]
fn a_wide_glyph_toast_wraps_by_cells_and_keeps_its_ellipsis() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;

    // `漢` takes two cells: 28 fill 56 of the 57-cell budget, and the third row
    // has one cell left for the `…`.
    let app = toast_app(
        ToastKind::Danger,
        format!("save failed\n{}", "漢".repeat(200)),
    );
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(57),
            vec![
                "┃ save failed".to_string(),
                format!("┃ {}", "漢".repeat(28)),
                format!("┃ {}…", "漢".repeat(28)),
            ]
        )
    );
}

#[test]
fn an_emoji_toast_wraps_by_graphemes() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;

    // `⚠️` (U+26A0 + U+FE0F) takes two cells: 28 fill 56 of the budget.
    let w = "\u{26A0}\u{FE0F}";
    let app = toast_app(ToastKind::Danger, format!("h\n{}", w.repeat(60)));
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(57),
            vec![
                "┃ h".to_string(),
                format!("┃ {}", w.repeat(28)),
                format!("┃ {}…", w.repeat(28)),
            ]
        )
    );

    // A full third row (1 + 28·2 = 57 cells) gives its last grapheme, both
    // chars of it, to the `…`.
    let app = toast_app(ToastKind::Danger, format!("h\nA\nx{}", w.repeat(40)));
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(56),
            vec![
                "┃ h".to_string(),
                "┃ A".to_string(),
                format!("┃ x{}…", w.repeat(27)),
            ]
        )
    );
}

#[test]
fn a_cut_line_does_not_widen_its_toast() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;

    let app = toast_app(ToastKind::Danger, format!("a\nb\nc\n{}", "y".repeat(50)));
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(2),
            vec!["┃ a".to_string(), "┃ b".to_string(), "┃ c…".to_string()]
        )
    );
}

#[test]
fn a_toast_ellipsis_takes_its_row_style() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::tui::app::ToastKind;
    use ratatui::style::Modifier;

    // A head long enough to fill all three rows: the `…` sits on the third
    // row, a continuation, so it is TEXT without bold — only displayed row 1
    // of a toast is bold. A detail row's `…` is detail-styled.
    for (body, fg, bold) in [
        ("y".repeat(200), crate::tui::theme::text_color(), false),
        (
            format!("move failed\n{}", "x".repeat(200)),
            crate::tui::theme::text_dim_color(),
            false,
        ),
    ] {
        let app = toast_app(ToastKind::Danger, body.clone());
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        let cell = &term.backend().buffer()[(bar_column(57) + 2 + 56, 4)];
        assert_eq!(cell.symbol(), "…", "{body:?}");
        assert_eq!(cell.fg, fg, "{body:?}");
        assert_eq!(cell.modifier.contains(Modifier::BOLD), bold, "{body:?}");
    }
}

#[test]
fn a_three_row_toast_renders_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::ToastKind;

    let words: Vec<String> = (1..=10).map(|i| format!("word{i:05}")).collect();
    let app = toast_app(
        ToastKind::Danger,
        format!("move failed\n{}", words.join(" ")),
    );
    assert_eq!(
        toast_rows(&app),
        (
            bar_column(49),
            vec![
                "┃ move failed".to_string(),
                "┃ word00001 word00002 word00003 word00004 word00005".to_string(),
                "┃ word00006 word00007 word00008 word00009 word00010".to_string(),
            ]
        )
    );
}

/// The footer hint bar never paints over a toast's glass: in the base frame
/// order toasts draw after the footer, so at 60x11 three 3-row DANGER toasts
/// stack down to the footer row and the last row's toast cells keep the
/// toast's glyphs and glass background — never the hint text.
#[test]
fn the_footer_never_paints_over_a_toast() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{Tab, ToastKind};

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Overview;
    let wide = "x".repeat(53);
    for name in ["one", "two", "three"] {
        app.toast(ToastKind::Danger, format!("{name}\n{wide}\n{name} tail"));
    }

    let (w, h) = (60u16, 11u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer();

    let bar_x = (0..w)
        .find(|&x| buf[(x, 2)].symbol() == "┃")
        .expect("a toast bar on row 2");
    let last = h - 1;
    let glass = crate::tui::theme::blend_over(
        crate::tui::theme::bg(),
        crate::tui::theme::bg_sunken(),
        0.75,
    );

    // The third toast's last line lands on the footer row; its cells keep the
    // toast's glyphs and glass bg, never the hint text.
    let shown: String = (bar_x..bar_x + 56)
        .map(|x| buf[(x, last)].symbol().to_string())
        .collect();
    assert_eq!(
        shown,
        format!("┃ three tail{}", " ".repeat(44)),
        "the last row's toast cells show the toast, not the hint text"
    );
    assert_eq!(
        buf[(bar_x, last)].fg,
        crate::tui::theme::danger_color(),
        "the toast bar keeps its danger foreground"
    );
    assert_eq!(
        buf[(bar_x + 2, last)].fg,
        crate::tui::theme::text_dim_color(),
        "the toast detail keeps its dim foreground"
    );
    for x in bar_x..bar_x + 56 {
        assert_eq!(
            buf[(x, last)].style().bg,
            Some(glass),
            "toast cell {x} on the footer row keeps its glass background"
        );
    }
}

/// A toast draws over an open modal: toasts render last in the frame, so the
/// toast's cells under the modal show through and its glass covers the modal's
/// base background. Run once per tier with a hand-computed glass — full
/// `Rgb(20,20,32)` (0.75·(17,17,27) + 0.25·(30,30,46)), compatible
/// `Indexed(234)` (the same RGB snapped) — never the code under test.
#[test]
fn a_toast_draws_over_an_open_modal() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{Modal, Tab, ToastKind};
    use ratatui::style::Color;

    for tier in [
        crate::tui::theme::Tier::Full,
        crate::tui::theme::Tier::Compatible,
    ] {
        let _tier = crate::testutil::TierSandbox::new(tier);
        let glass = match tier {
            crate::tui::theme::Tier::Full => Color::Rgb(20, 20, 32),
            crate::tui::theme::Tier::Compatible => Color::Indexed(234),
        };

        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: vec![],
        });
        app.tab = Tab::Overview;
        // One 3-row toast, 53 cells wide → columns 22..77, rows 2..4 at 80 wide.
        let wide = "x".repeat(53);
        app.toast(ToastKind::Danger, format!("head\n{wide}\ntail"));
        // A check-output modal whose body is 30 lines, one 70 cells wide → the
        // modal is 76 cells wide and 20 rows tall, covering the whole toast stack.
        let mut lines: Vec<String> = vec!["m".repeat(70)];
        lines.extend((0..29).map(|i| format!("line {i}")));
        app.modals.push(Modal::CheckOutput(lines.join("\n")));

        let (w, h) = (80u16, 24u16);
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        let buf = term.backend().buffer();

        let bar_x = bar_column(53);

        // Row 4 is inside both the modal and the toast's tail row; the toast
        // draws last, so its bar, detail and glass win the cell over the modal.
        assert_eq!(
            buf[(bar_x, 4)].symbol(),
            "┃",
            "[{tier:?}] the toast bar draws over the modal body"
        );
        assert_eq!(
            buf[(bar_x + 2, 4)].symbol(),
            "t",
            "[{tier:?}] the toast detail draws over the modal body"
        );
        assert_eq!(
            buf[(bar_x, 4)].style().bg,
            Some(glass),
            "[{tier:?}] the toast's glass covers the modal's base background"
        );
    }
}

/// Render a two-row `head\ndetail` toast over a manually-painted beneath: the
/// toast's first row (row 2) sits on `BG_HOVER`, its second row stays
/// unpainted. Returns the bar column and the buffer.
fn glass_buffer(app: &App, w: u16, h: u16) -> (u16, ratatui::buffer::Buffer) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| {
        // The toast anchors top-right; its first row is row 2. Paint that row
        // BG_HOVER so the first toast row's beneath is a selected-row tint, and
        // leave row 3 unpainted.
        let buf = f.buffer_mut();
        for x in 0..w {
            if let Some(cell) = buf.cell_mut((x, 2)) {
                cell.set_bg(crate::tui::theme::bg_hover());
            }
        }
        super::toasts::draw(f, f.area(), app);
    })
    .unwrap();
    let buf = term.backend().buffer().clone();
    let bar_x = (0..w)
        .find(|&x| buf[(x, 2)].symbol() == "┃")
        .expect("a toast bar on row 2");
    (bar_x, buf)
}

#[test]
fn the_compatible_tier_glass_blends_and_snaps_to_the_nearest_xterm_index() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Compatible);
    use crate::tui::app::ToastKind;
    use ratatui::style::Color;

    let app = toast_app(ToastKind::Danger, "head\ndetail".to_string());
    let (bar_x, buf) = glass_buffer(&app, 30, 8);
    // Widest row "detail" = 6 cells, +3 chrome → the toast is 9 cells wide.
    for x in bar_x..bar_x + 9 {
        // BG_HOVER beneath: 0.75·(17,17,27) + 0.25·(40,40,56) = (23,23,34) → 234.
        assert_eq!(
            buf[(x, 2)].style().bg,
            Some(Color::Indexed(234)),
            "glass over a painted BG_HOVER cell at {x}"
        );
        // On the compatible tier an unpainted beneath counts as BG:
        // 0.75·(17,17,27) + 0.25·(30,30,46) = (20,20,32) → 234.
        assert_eq!(
            buf[(x, 3)].style().bg,
            Some(Color::Indexed(234)),
            "glass over an unpainted cell at {x}"
        );
    }
    // Two beneaths whose glass snaps away from 234, so a blend ignoring the
    // beneath would survive the checks above: a focused modal button
    // (text_color 189 → glass (64,66,81) → 238) and a focused border
    // (line_strong 240 → glass (30,31,43) → 235).
    let (w, h) = (30u16, 8u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| {
        let buf = f.buffer_mut();
        for x in 0..w {
            if let Some(cell) = buf.cell_mut((x, 2)) {
                cell.set_bg(crate::tui::theme::text_color());
            }
            if let Some(cell) = buf.cell_mut((x, 3)) {
                cell.set_bg(crate::tui::theme::line_strong_color());
            }
        }
        super::toasts::draw(f, f.area(), &app);
    })
    .unwrap();
    let buf = term.backend().buffer();
    for x in bar_x..bar_x + 9 {
        assert_eq!(
            buf[(x, 2)].style().bg,
            Some(Color::Indexed(238)),
            "glass over a focused-button cell at {x}"
        );
        assert_eq!(
            buf[(x, 3)].style().bg,
            Some(Color::Indexed(235)),
            "glass over a focused-border cell at {x}"
        );
    }
}

#[test]
fn the_full_tier_keeps_the_rgb_glass_blend() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::tui::app::ToastKind;
    use ratatui::style::Color;

    let app = toast_app(ToastKind::Danger, "head\ndetail".to_string());
    let (bar_x, buf) = glass_buffer(&app, 30, 8);
    for x in bar_x..bar_x + 9 {
        assert_eq!(
            buf[(x, 2)].style().bg,
            Some(Color::Rgb(23, 23, 34)),
            "glass over a painted BG_HOVER cell at {x}"
        );
        // A non-RGB beneath does not blend on the full tier: `over` survives.
        assert_eq!(
            buf[(x, 3)].style().bg,
            Some(Color::Rgb(17, 17, 27)),
            "flat bg_sunken over an unpainted cell at {x}"
        );
    }
}

#[test]
fn every_toast_cell_keeps_the_glass_and_never_flat_bg_sunken() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::tui::app::ToastKind;
    use ratatui::style::Color;

    // Both rows sit on a painted selected row, so every cell — bar, text and
    // pad — carries the cell-level glass blend. This pins the glass, not the
    // spans: the glass pass overwrites every cell's bg after the spans, so a
    // span bg is invisible here — that contract is pinned at span level in
    // tui_render_toasts.rs.
    let app = toast_app(ToastKind::Danger, "head\ndetail".to_string());
    let (w, h) = (30u16, 8u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| {
        let buf = f.buffer_mut();
        for x in 0..w {
            for y in 2..4 {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_bg(crate::tui::theme::bg_hover());
                }
            }
        }
        super::toasts::draw(f, f.area(), &app);
    })
    .unwrap();
    let buf = term.backend().buffer().clone();
    let bar_x = (0..w)
        .find(|&x| buf[(x, 2)].symbol() == "┃")
        .expect("a toast bar on row 2");
    for y in 2..4 {
        for x in bar_x..bar_x + 9 {
            assert_eq!(
                buf[(x, y)].style().bg,
                Some(Color::Rgb(23, 23, 34)),
                "toast cell ({x},{y}) keeps the glass"
            );
        }
    }
}

#[test]
fn only_the_first_displayed_row_of_a_toast_is_bold() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    use crate::tui::app::ToastKind;
    use ratatui::style::Modifier;

    // A title wrapping onto a second row: the continuation stays TEXT without
    // bold, the detail dims.
    let app = toast_app(ToastKind::Danger, format!("{}\ndetail", "y".repeat(60)));
    let (w, h) = (80u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer();

    // Budget 57: "y"*60 wraps as "y"*57 + "yyy", then the detail row.
    let bar_x = bar_column(57);
    let bold = |x: u16, y: u16| buf[(x, y)].modifier.contains(Modifier::BOLD);
    assert!(bold(bar_x + 2, 2), "displayed row 1 is bold");
    assert_eq!(buf[(bar_x + 2, 2)].fg, crate::tui::theme::text_color());
    assert!(
        !bold(bar_x + 2, 3),
        "the title continuation is TEXT, not bold"
    );
    assert_eq!(buf[(bar_x + 2, 3)].fg, crate::tui::theme::text_color());
    assert!(!bold(bar_x + 2, 4), "the detail row is dim, not bold");
    assert_eq!(buf[(bar_x + 2, 4)].fg, crate::tui::theme::text_dim_color());
}

/// An in-flight OAuth login at the waiting stage with its paste door open, plus
/// the receiver its worker would hold (dropping it would close the door). The
/// links are built by hand: nothing here needs a bound listener.
fn paste_session() -> (
    crate::tui::app::LoginSession,
    std::sync::mpsc::Receiver<crate::oauth_login::ManualCode>,
) {
    use crate::tui::app::{LoginMethod, LoginSession, LoginStage, PasteDoor};
    let (tx, rx) = std::sync::mpsc::channel();
    let session = LoginSession {
        name: "fresh".to_string(),
        account: None,
        generation: 1,
        url: Some("https://claude.com/cai/oauth/authorize?client_id=redacted".to_string()),
        stage: LoginStage::WaitingBrowser,
        method: LoginMethod::Browser,
        paste: Some(PasteDoor {
            links: crate::oauth_login::LoginLinks {
                browser_url: "https://claude.com/cai/oauth/authorize?client_id=redacted"
                    .to_string(),
                hosted_url: "https://claude.com/cai/oauth/authorize?redirect_uri=hosted"
                    .to_string(),
                state: "fixture-state".to_string(),
            },
            tx,
        }),
        paste_field: None,
    };
    (session, rx)
}

#[test]
fn login_modal_drops_the_url_and_offers_a_retry() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{Modal, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    app.modals.push(Modal::Login);

    let out = dump(&app, 80, 24);
    assert!(
        out.contains("open the browser again"),
        "the login modal offers a browser retry:\n{out}",
    );
    assert!(
        !out.contains("oauth/authorize"),
        "neither authorize URL is rendered inline:\n{out}",
    );
}

#[test]
fn all_tabs_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let profiles = vec![
        oauth("uwuclxdy", true),
        oauth("work", false),
        oauth("spare", false),
    ];
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let config = AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: names.clone(),
            fallback_chain: vec!["uwuclxdy".into(), "work".into()],
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.status.incidents = demo_incidents();
    for (tab, focus) in [
        (Tab::Overview, ConfigFocus::Profiles),
        (Tab::Usage, ConfigFocus::Profiles),
        (Tab::Setup, ConfigFocus::Profiles),
        (Tab::Setup, ConfigFocus::Actions),
        (Tab::Fallback, ConfigFocus::Profiles),
        (Tab::Config, ConfigFocus::Profiles),
        (Tab::Status, ConfigFocus::Profiles),
    ] {
        app.tab = tab;
        app.config_focus = focus;
        assert!(dump(&app, 90, 20).contains("clauth"));
    }

    app.tab = Tab::Status;
    app.status.focus = StatusFocus::Detail;
    let detail = dump(&app, 90, 20);
    assert!(detail.contains("clauth"));
    assert!(
        detail.contains("TIMELINE"),
        "detail timeline eyebrow renders"
    );
    assert!(detail.contains("components"), "components row renders");
    assert!(detail.contains('→'), "a transition arrow renders");
    app.status.focus = StatusFocus::List;
}

/// The status tab's incident stamps render LOCAL wall clock in the 2026-08-22
/// ruling's `YYYY-MM-DD HH:MM:SS` shape — the `started` row and every timeline
/// row. Both used to slice the UTC ISO (`jun 6, 10:14`), and a bare stamp in
/// prose reads as local, so the unmarked rows were false off UTC. The expected
/// strings derive through chrono's own `format` rather than the crate's
/// formatter, so the pin is a second derivation of the same claim, not a copy
/// of the code's arithmetic; it holds in any zone, UTC included (local equals
/// UTC there, and the contract is satisfied by either).
#[test]
fn status_tab_incident_stamps_render_local_wall_clock() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let incidents = demo_incidents();
    let started_ms = incidents[0].started_ms;
    let update_ms: Vec<u64> = incidents[0].updates.iter().map(|u| u.at_ms).collect();

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.status.incidents = incidents;
    app.tab = Tab::Status;
    app.status.focus = StatusFocus::Detail;
    let out = dump(&app, 90, 24);

    let local_shape = |epoch_ms: u64| {
        chrono::DateTime::from_timestamp((epoch_ms / 1000) as i64, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };

    let started = local_shape(started_ms);
    assert!(
        out.contains(&started),
        "started row renders the local stamp {started:?}:\n{out}"
    );
    for at_ms in update_ms {
        let row = local_shape(at_ms);
        assert!(
            out.contains(&row),
            "timeline row renders the local stamp {row:?}:\n{out}"
        );
    }
    assert!(
        !out.contains(" utc"),
        "no stamp carries a utc marker after the local conversion:\n{out}"
    );

    // Where the zone spells the fixture instant differently from UTC, the
    // UTC digits must be ABSENT: a stamp that regressed to UTC in the 19-char
    // shape would still satisfy a contains() on a UTC box. Compared
    // spelling-on-spelling, never via a run-instant offset read: a DST zone
    // whose offset differs between the fixture instant and the run instant
    // would fire the guard over two identical spellings. On a UTC runner the
    // two spellings coincide, so there is no second spelling to ban.
    let utc_started = chrono::DateTime::from_timestamp((started_ms / 1000) as i64, 0)
        .unwrap()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    if started != utc_started {
        assert!(
            !out.contains(&utc_started),
            "the started stamp renders UTC digits, not local wall clock:\n{out}"
        );
    }
}

#[test]
fn config_refresh_interval_custom_editor_renders() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, SeededInput, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::RefreshInterval)
        .unwrap();

    app.refresh_interval_draft = Some(SeededInput::new("45"));
    let valid = dump(&app, 90, 20);
    assert!(valid.contains("refresh"), "refresh row label renders");
    assert!(valid.contains("45"), "typed seconds render in the field");
    assert!(valid.contains("10-3600 s"), "valid-range tooltip renders");

    // An out-of-range buffer still renders (DANGER value) without panicking.
    app.refresh_interval_draft = Some(SeededInput::new("99999"));
    let invalid = dump(&app, 90, 20);
    assert!(invalid.contains("99999"));
    assert!(invalid.contains("10-3600 s"));

    // At rest, a custom (non-preset) interval shows the real value rather than
    // mis-bracketing the nearest preset chip.
    app.refresh_interval_draft = None;
    app.refresh_interval
        .store(200_000, std::sync::atomic::Ordering::Relaxed);
    let custom = dump(&app, 90, 20);
    assert!(
        custom.contains("200s"),
        "custom interval shows its real value"
    );
}

#[test]
fn config_context_nudge_custom_editor_renders() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, SeededInput, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::ContextNudge)
        .unwrap();

    app.context_nudge_draft = Some(SeededInput::new("600k"));
    let valid = dump(&app, 90, 20);
    assert!(valid.contains("context nudge"), "nudge row label renders");
    assert!(valid.contains("600k"), "typed tokens render in the field");
    assert!(
        valid.contains("50k-2M tokens"),
        "valid-range tooltip renders"
    );

    // An out-of-range buffer still renders (DANGER value) without panicking.
    app.context_nudge_draft = Some(SeededInput::new("49999"));
    let invalid = dump(&app, 90, 20);
    assert!(invalid.contains("49999"));
    assert!(invalid.contains("50k-2M tokens"));
}

#[test]
fn fallback_threshold_editor_shows_range_tooltip() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{CardEdit, FallbackFocus, InputState, MemberEdit, Tab};
    let profiles = vec![oauth("uwuclxdy", true)];
    let config = AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            fallback_chain: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.tab = Tab::Fallback;
    app.fallback_focus = FallbackFocus::Detail;
    app.chain_cursor = 0;
    app.fallback_detail_cursor = 0; // FALLBACK_ROWS[0] == `rotate at`

    // A valid in-range buffer shows the range tooltip (mirrors the refresh editor).
    app.fallback_edit = Some(MemberEdit {
        member: "uwuclxdy".into(),
        state: CardEdit::Threshold(InputState::new("70")),
        seed: Some("70".to_string()),
    });
    let valid = dump(&app, 90, 20);
    assert!(valid.contains("rotate at"), "threshold row label renders");
    assert!(
        valid.contains("70 %"),
        "typed value renders with the unit after the caret cell"
    );
    assert!(valid.contains("0-100 %"), "valid-range tooltip renders");

    // An out-of-range buffer still renders (DANGER) with the same range tooltip.
    app.fallback_edit = Some(MemberEdit {
        member: "uwuclxdy".into(),
        state: CardEdit::Threshold(InputState::new("150")),
        seed: Some("150".to_string()),
    });
    let invalid = dump(&app, 90, 20);
    assert!(invalid.contains("150"));
    assert!(invalid.contains("0-100 %"));
}

#[test]
fn setup_delete_row_hint_names_usage_history() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigRow, Tab, config_rows};
    let profiles = vec![oauth("uwuclxdy", true)];
    let config = AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::Delete)
        .unwrap();

    // Delete removes the whole profile dir, usage_history.jsonl included, so the
    // hint must not read as if history survives (unlike delete-credentials).
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("usage history included"),
        "delete-row hint names usage history:\n{out}",
    );
}

#[test]
fn setup_api_account_shows_relogin_and_logout_rows() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigRow, Tab, config_rows};
    let mut api = oauth("acme", false);
    api.base_url = Some("https://api.example.com".to_string());
    api.api_key = Some("sk-secret".to_string());
    api.credentials = None;
    let config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![api],
    };
    let mut app = App::new(config);
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    // Park the cursor on the login row so its API hint renders too.
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::Login)
        .expect("api account shows a login row");

    let out = dump(&app, 120, 30);
    assert!(
        out.contains("re-login"),
        "api account with a key shows a re-login row:\n{out}",
    );
    assert!(
        out.contains("log out"),
        "api account with a key shows a log-out row:\n{out}",
    );
    assert!(
        out.contains("re-enter the base URL"),
        "the login row's hint describes the API re-entry:\n{out}",
    );
}

/// The Setup picker ends in exactly one trailing row (`+ new`), and the
/// create form carries `+ capture current login` under `+ login` while the
/// live login is unowned — flipping to its ✓ done state once stashed, and
/// gone entirely when no live login is unsaved.
#[test]
fn new_form_renders_the_capture_row_and_its_done_state() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::actions::CaptureSnapshot;
    use crate::tui::app::{ConfigRow, DraftLogin, Tab, build_draft_new, config_rows};

    // A plain live credentials file, as `claude` itself leaves it.
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(
        &live,
        serde_json::to_vec(&crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "live-access".to_string(),
                refresh_token: Some("live-refresh".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        })
        .expect("serialize live login"),
    )
    .expect("write live login");

    let config = AppConfig {
        state: AppState::default(),
        profiles: vec![],
    };
    let mut app = App::new(config);
    app.refresh_unsaved_live_login();
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    app.profile_cursor.set(0); // the `+ new` form

    // Park the cursor on the capture row so its hint renders too.
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::CaptureLogin)
        .expect("the capture row renders for an unowned live login");

    let out = dump(&app, 120, 30);
    assert!(
        !out.contains("+ new from"),
        "the picker carries no second trailing row:\n{out}"
    );
    assert!(
        out.contains("+ capture current login"),
        "the form carries the capture row under `+ login`:\n{out}"
    );
    assert!(
        out.contains("save the current global credentials into a new account"),
        "the capture row's hint explains what ⏎ stashes:\n{out}"
    );

    // Stashed: the ✓ done state, same pattern as `✓ logged in`.
    let mut draft = build_draft_new();
    draft.captured_login = Some(DraftLogin::LiveLogin(Box::new(CaptureSnapshot {
        credentials: None,
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::Unproven,
        plan: None,
    })));
    app.config_draft = Some(draft);
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("✓ captured current login"),
        "a stashed snapshot renders the done state:\n{out}"
    );

    // No unsaved live login: no row at all.
    app.config_draft = None;
    app.unsaved_live_login = false;
    let out = dump(&app, 120, 30);
    assert!(
        !out.contains("capture current login"),
        "a saved or absent live login hides the row:\n{out}"
    );
}

/// A hybrid (stored OAuth pair + base url) with no api key: the login/log-out
/// rows must read off the credential that exists, or the tab reads "logged out"
/// over a live token.
#[test]
fn setup_hybrid_account_reads_logged_in_on_its_oauth_pair() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigRow, Tab, config_rows};
    let mut hybrid = oauth("acme", false);
    hybrid.base_url = Some("http://127.0.0.1:1234".to_string());
    hybrid.credentials = Some(hybrid_creds());
    let config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![hybrid],
    };
    let mut app = App::new(config);
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    // Park on the login row (always present) so its hint renders too.
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::Login)
        .expect("every account shows a login row");

    let out = dump(&app, 120, 30);
    assert!(
        out.contains("re-login"),
        "a stored OAuth pair reads as logged in:\n{out}",
    );
    assert!(
        out.contains("log out"),
        "a stored OAuth pair keeps the log-out row:\n{out}",
    );
    assert!(
        out.lines()
            .any(|l| l.trim_matches(|c| c == '│' || c == ' ') == "└ browser OAuth login"),
        "the login row's hint is the OAuth mint's three words, whole:\n{out}",
    );
}

/// A proxy account's login row names the one login clauth takes for it, whether
/// the account holds only its key or a stored OAuth pair beside it: every other
/// login is refused (`refuse_relogin_off_proxy`), so neither account-type hint
/// may stand.
#[test]
fn setup_login_hint_on_a_proxy_account_names_its_proxy_login() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigRow, Tab, config_rows};
    for stored_chain in [false, true] {
        let mut px = Profile::new(
            "px".to_string(),
            Some("http://127.0.0.1:9141".to_string()),
            Some("clp_stub-key-0".to_string()),
        );
        px.proxy = Some(crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").unwrap(),
            account: "acct-1".to_string(),
        });
        if stored_chain {
            px.credentials = Some(hybrid_creds());
        }
        let config = AppConfig {
            state: AppState {
                profiles: vec!["px".into()],
                ..AppState::default()
            },
            profiles: vec![px],
        };
        let mut app = App::new(config);
        app.tab = Tab::Setup;
        app.config_focus = ConfigFocus::Actions;
        app.config_action_cursor = config_rows(&app)
            .iter()
            .position(|r| *r == ConfigRow::Login)
            .expect("every account shows a login row");

        let out = dump(&app, 120, 30);
        assert!(
            out.lines().any(|l| l.trim_matches(|c| c == '│' || c == ' ')
                == "└ log in with `clauth login px --proxy stub`"),
            "stored_chain {stored_chain}: the hint names the proxy login, whole:\n{out}",
        );
    }
}

/// Same typing rule for the log-out row's own hint: a hybrid holding both an api
/// key and an OAuth pair logs out of the pair, and the copy must say so.
#[test]
fn setup_hybrid_logout_hint_names_the_oauth_login() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigRow, Tab, config_rows};
    let mut hybrid = oauth("acme", false);
    hybrid.base_url = Some("https://api.example.com".to_string());
    hybrid.api_key = Some("sk-secret".to_string());
    hybrid.credentials = Some(hybrid_creds());
    let config = AppConfig {
        state: AppState {
            profiles: vec!["acme".into()],
            ..AppState::default()
        },
        profiles: vec![hybrid],
    };
    let mut app = App::new(config);
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = config_rows(&app)
        .iter()
        .position(|r| *r == ConfigRow::DeleteCreds)
        .expect("an api key alone already shows the log-out row");

    let out = dump(&app, 120, 30);
    assert!(
        out.contains("clears the stored OAuth"),
        "the log-out hint names the OAuth login it clears:\n{out}",
    );
}

#[test]
fn capture_name_caret_follows_edit_position() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::actions::CaptureSnapshot;
    use crate::tui::app::{CaptureNameForm, InputState, Modal};

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });

    let mut input = InputState::new("alice");
    input.left();
    input.left(); // caret now sits before "ce", not at the end
    assert_ne!(input.cursor, input.value.len());

    app.modals.push(Modal::CaptureName(CaptureNameForm {
        snapshot: Box::new(CaptureSnapshot {
            credentials: None,
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        }),
        input,
        from_divergence: None,
    }));

    let (w, h) = (90u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let mid_caret = term.get_cursor_position().unwrap();

    // Move the caret to the end of the same text and re-render: the terminal
    // caret column must shift right, i.e. it tracks `InputState::cursor`
    // instead of always snapping to the end of the string.
    if let Some(Modal::CaptureName(form)) = app.modals.last_mut() {
        form.input.end();
    }
    term.draw(|f| super::draw(f, &app)).unwrap();
    let end_caret = term.get_cursor_position().unwrap();

    assert_eq!(mid_caret.y, end_caret.y, "caret stays on the input row");
    assert!(
        mid_caret.x < end_caret.x,
        "caret column must follow the edit position (mid={mid_caret:?}, end={end_caret:?})"
    );
}

/// An app holding one `CaptureName` modal whose field reads `value`.
fn capture_name_app(value: &str) -> App {
    use crate::actions::CaptureSnapshot;
    use crate::tui::app::{CaptureNameForm, InputState, Modal};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.modals.push(Modal::CaptureName(CaptureNameForm {
        snapshot: Box::new(CaptureSnapshot {
            credentials: None,
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        }),
        input: InputState::new(value),
        from_divergence: None,
    }));
    app
}

/// Runs `edit` on the open `CaptureName` field.
fn edit_capture_name(app: &mut App, edit: impl FnOnce(&mut crate::tui::app::InputState)) {
    match app.modals.last_mut() {
        Some(crate::tui::app::Modal::CaptureName(form)) => edit(&mut form.input),
        _ => panic!("a capture-name modal is open"),
    }
}

/// Draws `app`; returns the native caret and the buffer it sits in.
fn caret_frame(
    term: &mut Terminal<TestBackend>,
    app: &App,
) -> (ratatui::layout::Position, ratatui::buffer::Buffer) {
    term.draw(|f| super::draw(f, app)).unwrap();
    let caret = term.get_cursor_position().unwrap();
    (caret, term.backend().buffer().clone())
}

fn cell_at(buf: &ratatui::buffer::Buffer, x: u16, y: u16) -> String {
    buf[(x, y)].symbol().to_string()
}

fn row_cells(buf: &ratatui::buffer::Buffer, y: u16) -> Vec<String> {
    (0..buf.area.width).map(|x| cell_at(buf, x, y)).collect()
}

/// The modal's right border column on row `y`: the last `│` in the row.
fn modal_right_border(buf: &ratatui::buffer::Buffer, y: u16) -> u16 {
    (0..buf.area.width)
        .rev()
        .find(|&x| buf[(x, y)].symbol() == "│")
        .expect("the caret row is inside the modal")
}

/// S10: the caret column is measured in display cells over whole graphemes.
/// `a🚀b` draws `a` in one cell, the rocket in two, `b` in one, so the caret
/// before `b` sits on `b`'s cell and the caret at End one cell past it. A char
/// count puts both one cell early (on the rocket's trailing half, on `b`).
#[test]
fn a_capture_name_caret_lands_on_grapheme_cells() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = capture_name_app("a🚀b");
    let mut term = Terminal::new(TestBackend::new(90, 20)).unwrap();

    edit_capture_name(&mut app, |i| i.home());
    let (home, buf) = caret_frame(&mut term, &app);
    assert_eq!(cell_at(&buf, home.x, home.y), "a", "Home sits on `a`");

    edit_capture_name(&mut app, |i| i.right());
    let (one, buf) = caret_frame(&mut term, &app);
    assert_eq!(one.y, home.y, "the caret stays on the field row");
    assert_eq!(
        cell_at(&buf, one.x, one.y),
        "🚀",
        "one right sits on the rocket"
    );

    edit_capture_name(&mut app, |i| i.right());
    let (two, buf) = caret_frame(&mut term, &app);
    assert_eq!(two.x, home.x + 3, "the rocket is two cells wide");
    assert_eq!(cell_at(&buf, two.x, two.y), "b", "two rights sit on `b`");

    edit_capture_name(&mut app, |i| i.end());
    let (end, buf) = caret_frame(&mut term, &app);
    assert_eq!(end.x, home.x + 4, "End sits one cell past `b`");
    assert_eq!(cell_at(&buf, end.x - 1, end.y), "b", "End follows `b`");
}

/// S10: a value wider than its field scrolls horizontally: the caret stays on
/// the field row inside the modal, the grapheme it edits draws whole beside
/// it, and a caret move inside the visible window leaves the window alone.
#[test]
fn an_over_wide_capture_name_keeps_the_edited_grapheme_in_view() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = capture_name_app(&format!("A{}Z", "m".repeat(118)));
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();

    let (end, buf) = caret_frame(&mut term, &app);
    let border = modal_right_border(&buf, end.y);
    assert!(
        end.x < border,
        "End stays inside the modal ({end:?}, border {border})"
    );
    assert_eq!(
        cell_at(&buf, end.x - 1, end.y),
        "Z",
        "End sits right after `Z`"
    );
    let end_row = row_cells(&buf, end.y);

    edit_capture_name(&mut app, |i| i.left());
    let (left, buf) = caret_frame(&mut term, &app);
    assert_eq!(
        left,
        ratatui::layout::Position::new(end.x - 1, end.y),
        "one left moves one cell"
    );
    assert_eq!(cell_at(&buf, left.x, left.y), "Z", "the caret sits on `Z`");
    assert_eq!(
        row_cells(&buf, left.y),
        end_row,
        "a move inside the window leaves the window alone"
    );

    edit_capture_name(&mut app, |i| i.home());
    let (home, buf) = caret_frame(&mut term, &app);
    assert!(
        home.x < modal_right_border(&buf, home.y),
        "Home stays inside the modal"
    );
    assert_eq!(cell_at(&buf, home.x, home.y), "A", "Home sits on `A`");

    let app = capture_name_app(&format!("{}🚀", "m".repeat(119)));
    let (end, buf) = caret_frame(&mut term, &app);
    assert!(
        end.x < modal_right_border(&buf, end.y),
        "End stays inside the modal"
    );
    assert_eq!(
        cell_at(&buf, end.x - 2, end.y),
        "🚀",
        "the last grapheme draws whole"
    );
}

/// S10: at 45 cols the capture blurb wraps, so the name field is no longer
/// the modal's third line; the caret follows the row that draws the field.
#[test]
fn a_wrapped_capture_name_blurb_keeps_the_caret_on_the_name_row() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = capture_name_app("alice");
    let mut term = Terminal::new(TestBackend::new(45, 24)).unwrap();
    let (caret, buf) = caret_frame(&mut term, &app);
    let rows = crate::testutil::buffer_rows(&buf);
    let name_row = rows
        .iter()
        .position(|r| r.contains("name alice"))
        .unwrap_or_else(|| panic!("the field renders:\n{}", rows.join("\n")));
    assert_eq!(
        caret.y as usize,
        name_row,
        "the caret sits on the name row:\n{}",
        rows.join("\n")
    );
    assert_eq!(
        cell_at(&buf, caret.x - 1, caret.y),
        "e",
        "End sits right after `alice`"
    );
}

/// An app holding one Setup-menu name prompt whose field reads `value`.
fn name_prompt_app(value: &str) -> App {
    use crate::tui::app::{InputState, Modal, NamePromptAction, NamePromptForm};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.modals.push(Modal::NamePrompt(NamePromptForm {
        input: InputState::new(value),
        action: NamePromptAction::DuplicateProfile("src".to_string()),
    }));
    app
}

/// S10: the name prompt shares the capture prompt's field: its caret lands on
/// grapheme cells (`a🚀b`: `a` one cell, the rocket two, `b` one), and an
/// over-wide name scrolls inside the modal with End right after its last
/// letter.
#[test]
fn the_name_prompt_caret_lands_on_grapheme_cells_and_scrolls() {
    use crate::tui::app::{InputState, Modal};
    let _home = crate::testutil::HomeSandbox::new();
    let edit = |app: &mut App, step: fn(&mut InputState)| match app.modals.last_mut() {
        Some(Modal::NamePrompt(form)) => step(&mut form.input),
        _ => panic!("a name prompt is open"),
    };
    let mut app = name_prompt_app("a🚀b");
    let mut term = Terminal::new(TestBackend::new(90, 20)).unwrap();
    edit(&mut app, InputState::home);
    let (home, buf) = caret_frame(&mut term, &app);
    assert_eq!(cell_at(&buf, home.x, home.y), "a", "Home sits on `a`");
    edit(&mut app, InputState::end);
    let (end, buf) = caret_frame(&mut term, &app);
    assert_eq!(
        end,
        ratatui::layout::Position::new(home.x + 4, home.y),
        "End sits one cell past `b`"
    );
    assert_eq!(cell_at(&buf, end.x - 1, end.y), "b", "End follows `b`");

    let app = name_prompt_app(&format!("A{}Z", "m".repeat(118)));
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    let (end, buf) = caret_frame(&mut term, &app);
    let border = modal_right_border(&buf, end.y);
    assert!(
        end.x < border,
        "End stays inside the modal ({end:?}, border {border})"
    );
    assert_eq!(
        cell_at(&buf, end.x - 1, end.y),
        "Z",
        "End sits right after `Z`"
    );
}

/// S10: the login code field scrolls with its caret: End draws the tail's
/// two-cell rocket whole right before the caret, on the field row inside the
/// modal, and one ← lands on the rocket without moving a drawn cell of the row.
#[test]
fn the_login_code_field_scrolls_with_its_caret() {
    use crate::tui::app::{InputState, Modal, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    app.modals.push(Modal::Login);
    session_field(
        &mut app,
        Some(InputState::new(&format!("{}🚀", "X".repeat(90)))),
    );
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();

    let (end, buf) = caret_frame(&mut term, &app);
    let border = modal_right_border(&buf, end.y);
    assert!(
        end.x < border,
        "End stays inside the modal ({end:?}, border {border})"
    );
    assert_eq!(
        cell_at(&buf, end.x - 2, end.y),
        "🚀",
        "the rocket draws whole before End"
    );
    let end_row = row_cells(&buf, end.y);

    app.login
        .as_mut()
        .and_then(|s| s.paste_field.as_mut())
        .expect("the code field is open")
        .left();
    let (left, buf) = caret_frame(&mut term, &app);
    assert_eq!(
        left,
        ratatui::layout::Position::new(end.x - 2, end.y),
        "one left steps over the rocket's two cells"
    );
    assert_eq!(cell_at(&buf, left.x, left.y), "🚀", "the caret sits on it");
    assert_eq!(
        row_cells(&buf, left.y),
        end_row,
        "a move inside the window leaves the row alone"
    );
}

/// A short terminal keeps the login modal's paste-code field row in view: the
/// body scrolls so the typed code and its native caret draw inside the frame,
/// and none of the modal's copy is dropped or shrunk to make it fit.
#[test]
fn the_login_code_field_stays_in_view_on_a_short_terminal() {
    use crate::tui::app::{InputState, Modal, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    app.modals.push(Modal::Login);
    session_field(&mut app, Some(InputState::new("4242")));
    for (w, h) in [(45u16, 14u16), (60u16, 12u16)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let (caret, buf) = caret_frame(&mut term, &app);
        let row_text = |y: u16| row_cells(&buf, y).concat();
        let field_y = (0..h)
            .find(|&y| row_text(y).contains("4242"))
            .unwrap_or_else(|| panic!("{w}x{h}: the typed code draws inside the frame"));
        assert_eq!(
            caret.y, field_y,
            "{w}x{h}: the native caret sits on the field's row, inside the frame ({caret:?})"
        );
        assert!(caret.x < w, "{w}x{h}: the caret lands inside the frame");
    }
}

/// The same short-terminal contract as the login code field: the capture name
/// prompt's blurb wraps on a narrow terminal, and a terminal too short for the
/// wrapped body must scroll the `name` field row into view so the typed name
/// and its native caret draw inside the frame — no copy dropped to make it fit.
#[test]
fn the_name_field_stays_in_view_on_a_short_terminal() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = capture_name_app("alice");
    for (w, h) in [(45u16, 11u16), (45u16, 10u16)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let (caret, buf) = caret_frame(&mut term, &app);
        let row_text = |y: u16| row_cells(&buf, y).concat();
        let field_y = (0..h)
            .find(|&y| row_text(y).contains("name alice"))
            .unwrap_or_else(|| panic!("{w}x{h}: the typed name draws inside the frame"));
        assert_eq!(
            caret.y, field_y,
            "{w}x{h}: the native caret sits on the field's row, inside the frame ({caret:?})"
        );
        assert!(caret.x < w, "{w}x{h}: the caret lands inside the frame");
    }
}

/// The codex re-login modal carries the same key-hint tail as the login modal
/// (`r` re-open, `c` copy): a terminal one row short of the body keeps the
/// last hint row visible instead of clipping it under the border.
#[test]
fn the_codex_login_hints_stay_in_view_on_a_short_terminal() {
    use crate::tui::app::{CodexLoginSession, Modal, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.codex_login = Some(CodexLoginSession {
        name: "cdx-one".to_string(),
        generation: 1,
        url: Some("https://codex.example/oauth/authorize?client_id=redacted".to_string()),
        cancel: crate::codex_login::LoginCancel::new(),
        is_new: false,
    });
    app.modals.push(Modal::CodexLogin);
    for (w, h) in [(45u16, 13u16), (45u16, 12u16)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let (_, buf) = caret_frame(&mut term, &app);
        let rows = crate::testutil::buffer_rows(&buf);
        let frame_rows: Vec<_> = rows.iter().take(h as usize).collect();
        assert!(
            frame_rows
                .iter()
                .any(|r| r.contains("open the browser again")),
            "{w}x{h}: the `r` hint draws inside the frame:\n{}",
            rows.join("\n")
        );
        assert!(
            frame_rows.iter().any(|r| r.contains("copy link")),
            "{w}x{h}: the last key-hint row draws inside the frame:\n{}",
            rows.join("\n")
        );
    }
}

#[test]
fn status_selected_row_tint_spans_both_lines() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let mut app = App::new(config);
    app.status.incidents = demo_incidents();
    app.tab = Tab::Status;
    app.status.focus = StatusFocus::List;
    // The resolved incident's second line carries the relative age; the
    // ongoing one swaps that span for its phase word.
    app.status.cursor = 1;

    let (w, h) = (90u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer().clone();

    let hover = crate::tui::theme::bg_hover();
    let cell = |x: u16, y: u16| &buf.content[(y as usize) * (w as usize) + (x as usize)];

    let mut caret_y = None;
    for y in 0..h {
        for x in 0..w {
            if cell(x, y).symbol() == "❯" {
                caret_y = Some(y);
                break;
            }
        }
        if caret_y.is_some() {
            break;
        }
    }
    let caret_y = caret_y.expect("selected incident renders a caret");
    let caret_x = (0..w)
        .find(|&x| cell(x, caret_y).symbol() == "❯")
        .expect("the caret cell");
    // The list's content rect, measured off the pane's own right border rather
    // than the tint: the block's 1-cell right padding column (where an overflow
    // scrollbar draws) sits just inside that border, and the content's last
    // cell one cell further left. A band that stops short must not move the
    // edge it is checked against.
    let border_x = (caret_x..w)
        .find(|&x| cell(x, caret_y).symbol() == "│")
        .expect("the incident list draws a right border");
    let content_right = border_x - 2;
    assert!(
        content_right > caret_x,
        "the scanned band must reach past the caret"
    );

    // Any untinted cell left of the content's right edge is a hole in the
    // BG_HOVER band; the band has to reach that edge.
    let row_has_full_tint =
        |y: u16| (caret_x..=content_right).all(|x| cell(x, y).style().bg == Some(hover));

    assert!(
        row_has_full_tint(caret_y),
        "title row tint must span from the caret to the content edge"
    );
    assert!(
        row_has_full_tint(caret_y + 1),
        "age row tint must span from the caret to the content edge"
    );
}

// ── Narrow (phone-width) mode ────────────────────────────────────────────────
// A Moshi-class terminal is ~45 columns. These tests pin the two halves of the
// narrow contract: information survives at 45 cols (no truncation loss), and
// the narrow paths are width-gated (desktop renders keep their side-by-side
// shape). `╮╭` is the top-row junction two side-by-side boxes produce.

/// A loaded app for the narrow sweeps: profiles + chain + incidents + tokens.
fn narrow_app() -> App {
    use crate::tokens::{ModelTokens, TokenStats};

    let profiles = vec![oauth("uwuclxdy", true), oauth("work-account", false)];
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let config = AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: names,
            fallback_chain: vec!["uwuclxdy".into(), "work-account".into()],
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), oauth_usage(42.0, 18.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert("work-account".to_string(), oauth_usage(12.0, 3.0));
    app.status.incidents = demo_incidents();
    app.token_stats = Some(TokenStats {
        models: vec![
            ModelTokens {
                model: "claude-opus-4-8".to_string(),
                input: 10_000_000,
                output: 800_000,
                ..Default::default()
            },
            ModelTokens {
                model: "claude-sonnet-5".to_string(),
                input: 4_000_000,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    app
}

/// The usage tab's "weekly limit is spent" teach keys on the HARD cap, not
/// the member line: 7d at 95 over a `weekly at 90` override is a switch
/// trigger, not a spent week — teaching "spent" there claims a state the
/// account isn't in. The override is what makes this discriminate: with no
/// override the member line IS the cap, and a folding revision stays green.
#[test]
fn usage_weekly_teach_keys_on_the_hard_cap_not_the_member_line() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::usage::{FetchStatus, UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let mk_app = |seven_day: f64| {
        let p = crate::testutil::blank_profile(&crate::profile::ProfileName::from("a"));
        // 5h spent (past its rotate threshold, live reset) so the `spent`
        // pill — the teach's gate — renders at all. The reading seeds the
        // OAuth store, the per-frame snapshot's source.
        let info = UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 100.0,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3600)),
            }),
            seven_day: Some(UsageWindow {
                utilization: seven_day,
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 5 * 86_400)),
            }),
            ..UsageInfo::default()
        };
        let mut p_with_threshold = p;
        p_with_threshold.weekly_threshold = Some(90.0);
        let config = AppConfig {
            state: AppState {
                profiles: vec!["a".into()],
                ..AppState::default()
            },
            profiles: vec![p_with_threshold],
        };
        let mut app = App::new(config);
        app.usage_store
            .lock()
            .unwrap()
            .insert("a".to_string(), info);
        app.usage_status
            .lock()
            .unwrap()
            .insert("a".to_string(), FetchStatus::Fresh);
        app.tab = Tab::Usage;
        app
    };

    let over_line = dump(&mk_app(95.0), 100, 40);
    assert!(
        !over_line.contains("weekly limit is spent"),
        "95% over a 90 override still serves — no spent teach:\n{over_line}"
    );
    let at_cap = dump(&mk_app(100.0), 100, 40);
    assert!(
        at_cap.contains("weekly limit is spent"),
        "the literal cap earns the teach:\n{at_cap}"
    );
}

#[test]
fn narrow_master_detail_stacks_wide_stays_side_by_side() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    for tab in [
        Tab::Usage,
        Tab::Setup,
        Tab::Fallback,
        Tab::Status,
        Tab::Services,
        Tab::Tokens,
    ] {
        app.tab = tab;
        let narrow = dump(&app, 45, 38);
        assert!(
            !narrow.contains("╮╭"),
            "{tab:?} still renders side-by-side boxes at 45 cols:\n{narrow}"
        );
        let wide = dump(&app, 100, 30);
        assert!(
            wide.contains("╮╭"),
            "{tab:?} lost its desktop side-by-side layout at 100 cols:\n{wide}"
        );
    }
}

#[test]
fn narrow_tokens_dashboard_keeps_card_text_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    app.tab = Tab::Tokens;
    let out = dump(&app, 45, 44);
    for needle in [
        "idle so far today",
        "cache hit",
        "COMPOSITION",
        "cache read",
    ] {
        assert!(
            out.contains(needle),
            "`{needle}` truncated away at 45 cols:\n{out}"
        );
    }
}

#[test]
fn narrow_overview_chain_row_keeps_its_figures_on_one_line() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    app.tab = Tab::Overview;
    let out = dump(&app, 45, 38);
    let row = out
        .lines()
        .find(|l| l.contains("1 uwuclxdy"))
        .unwrap_or_else(|| panic!("chain row missing:\n{out}"));
    assert!(
        row.contains("42") && row.contains("/ 80%"),
        "chain figures wrapped off the row at 45 cols:\n{out}"
    );

    // Wide keeps the full 12-cell gauge; narrow shrinks it instead of wrapping.
    let gauge_cells = |line: &str| line.chars().filter(|c| *c == '▰' || *c == '▱').count();
    assert_eq!(
        gauge_cells(row),
        11,
        "narrow gauge sized from leftover width"
    );
    let wide = dump(&app, 90, 24);
    let wide_row = wide
        .lines()
        .find(|l| l.contains("1 uwuclxdy"))
        .unwrap_or_else(|| panic!("wide chain row missing:\n{wide}"));
    assert_eq!(gauge_cells(wide_row), 12, "desktop gauge untouched");

    // The 3-digit worst case (a 100% last-resort member) is exactly the row
    // the old figure(4) budget overflowed by one column.
    let mut maxed = narrow_app();
    {
        let mut cfg = maxed.config();
        for p in cfg.profiles.iter_mut() {
            p.fallback_threshold = Some(100.0);
        }
    }
    maxed.tab = Tab::Overview;
    let out = dump(&maxed, 45, 38);
    let row = out
        .lines()
        .find(|l| l.contains("1 uwuclxdy"))
        .unwrap_or_else(|| panic!("100%-threshold chain row missing:\n{out}"));
    assert!(
        row.contains("/ 100%"),
        "3-digit threshold wrapped off the row at 45 cols:\n{out}"
    );
}

/// The footer advertises `a` only where the menu has something in it. The
/// Setup tab's three actions all work on the focused account and the `+ new`
/// form carries only `apply preset` (no source account to duplicate or save),
/// each beside the daemon verb, so the hint stays up in both positions; the
/// one empty menu left, a tab with no action of its own while a daemon start
/// or stop holds that verb back, drops it.
#[test]
fn the_actions_hint_tracks_whether_the_menu_has_anything_in_it() {
    use crate::tui::app::handle_key;
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();

    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("acct")],
            ..AppState::default()
        },
        profiles: vec![crate::testutil::blank_profile(
            &crate::profile::ProfileName::from("acct"),
        )],
    });
    app.tab = Tab::Setup;
    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let menu = crate::tui::app::build_action_menu(&app);
    assert_eq!(menu.items.len(), 5);
    assert_eq!(
        menu.context.as_deref(),
        Some("acct"),
        "a scoped group names the account it scopes to"
    );
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("a actions"),
        "an account carries three whole-account actions no key reaches:\n{out}"
    );

    // The create form sits past the roster: only `apply preset` is offered
    // (no source account to duplicate or save), but that still means the menu
    // has an item, so the footer keeps advertising `a`.
    app.profile_cursor.set(app.profile_count());
    app.config_draft = None;
    let menu = crate::tui::app::build_action_menu(&app);
    assert_eq!(menu.items.len(), 3);
    assert_eq!(
        menu.context, None,
        "no draft is mounted yet, so the group title is bare"
    );
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("a actions"),
        "the create form's menu carries apply preset, so the key stays advertised:\n{out}"
    );

    // The one empty menu left: a stale daemon's `unobserved` gateway offers
    // no shunt verb, and a daemon control busy holds the daemon verb back.
    app.tab = Tab::Config;
    app.daemon_health = crate::daemon::DaemonHealth::Stale;
    app.gateway_state = crate::daemon::gateway::GatewayState::Unobserved;
    app.daemon_control_busy = true;
    assert!(crate::tui::app::build_action_menu(&app).items.is_empty());
    let out = dump(&app, 120, 30);
    assert!(
        !out.contains("a actions"),
        "an empty menu is never advertised:\n{out}"
    );
    app.daemon_control_busy = false;
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("a actions"),
        "the daemon verb alone keeps it advertised:\n{out}"
    );
    app.tab = Tab::Services;
    let out = dump(&app, 120, 30);
    assert!(
        out.contains("a actions"),
        "the Services tab's menu holds the daemon verb too:\n{out}"
    );
}

#[test]
fn narrow_footer_degrades_to_essential_hints() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    app.tab = Tab::Usage;
    let out = dump(&app, 45, 38);
    for needle in ["←→ tabs", "? help", "q quit"] {
        assert!(
            out.contains(needle),
            "essential hint `{needle}` missing at 45 cols:\n{out}"
        );
    }
    assert!(
        !out.contains("refresh account"),
        "non-essential hint should be dropped at 45 cols:\n{out}"
    );
    let wide = dump(&app, 120, 30);
    assert!(
        wide.contains("refresh account"),
        "desktop keeps the full hint set:\n{wide}"
    );
}

#[test]
fn narrow_status_detail_duration_drops_to_its_own_line() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    app.tab = Tab::Status;
    let out = dump(&app, 45, 38);
    // The duration must sit on its OWN line (bordered, otherwise empty), not
    // glued to the age at the end of the pill row.
    assert!(
        out.lines().any(|l| l.trim_matches([' ', '│']) == "ongoing"),
        "duration is not on its own line at 45 cols:\n{out}"
    );
}

#[test]
fn narrow_modal_body_wraps_instead_of_clipping() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfirmAction, ConfirmScroll, ConfirmState, Modal};
    let mut app = narrow_app();
    app.modals.push(Modal::Confirm(ConfirmState {
        message: "switch every profile to a freshly rotated credential set immediately".into(),
        detail: None,
        choice: false,
        scroll: ConfirmScroll::default(),
        on_confirm: ConfirmAction::RotateAll,
    }));
    let out = dump(&app, 45, 38);
    assert!(
        out.contains("immediately"),
        "modal body clipped its tail at 45 cols:\n{out}"
    );
}

#[test]
fn empty_state_renders() {
    let _home = crate::testutil::HomeSandbox::new();
    let config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    let mut app = App::new(config);
    for tab in Tab::ALL {
        app.tab = tab;
        assert!(dump(&app, 90, 20).contains("clauth"));
    }
}

#[test]
fn banner_renders() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{Banner, BannerSeverity};

    let profiles = vec![oauth("alpha", true)];
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let config = AppConfig {
        state: AppState {
            active_profile: None,
            profiles: names,
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.banner = Some(Banner {
        severity: BannerSeverity::Danger,
        message: "all accounts spent · switch to an account to resume".to_string(),
    });

    let screen = dump(&app, 90, 20);
    assert!(screen.contains("all accounts spent"), "banner text missing");
    assert!(
        screen.contains("clauth"),
        "header missing with banner active"
    );

    app.banner = None;
    let screen_no_banner = dump(&app, 90, 20);
    assert!(
        !screen_no_banner.contains("all accounts spent"),
        "banner text present when banner is None"
    );
}

// A filter that empties the grouped model list (set from the menu while on the
// Models view) must explain itself — not fall back to the shared account
// empty-state ("no accounts yet · n to create one").
#[test]
fn tokens_models_view_empty_filter_names_the_filter() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tokens::{ModelTokens, TokenStats};
    use crate::tui::app::{TokenFilter, TokenView};

    let profiles = vec![oauth("uwuclxdy", true)];
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let config = AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: names,
            ..AppState::default()
        },
        profiles,
    };
    let mut app = App::new(config);
    app.tab = Tab::Tokens;
    app.token_view = TokenView::Models;
    app.token_filter = TokenFilter::Others;
    app.token_stats = Some(TokenStats {
        models: vec![ModelTokens {
            model: "claude-opus-4-8".to_string(),
            input: 10_000_000,
            ..Default::default()
        }],
        ..Default::default()
    });

    let out = dump(&app, 140, 30);
    assert!(
        out.contains("no models match the filter"),
        "filtered-empty models view must name the filter:\n{out}"
    );
    assert!(
        !out.contains("no accounts yet"),
        "must not fall back to the accounts empty state:\n{out}"
    );
}

// ── Fallback tab blocked-reason chip (weekly-fallback §4) ────────────────────

/// Bare OAuth profile with no usage snapshot — `blocked_reason` then keys purely
/// off `auth_broken`, so the chip tests need no live windows.
fn bare(name: &str) -> Profile {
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
        fallback_threshold: Some(95.0),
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
        credentials: Some(crate::testutil::oauth_pair(name)),
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

fn fallback_config(auth_broken: &[&str]) -> AppConfig {
    let names: Vec<ProfileName> = ["a", "b"].iter().map(|n| (*n).into()).collect();
    AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: names.clone(),
            fallback_chain: names,
            auth_broken: auth_broken.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles: vec![bare("a"), bare("b")],
    }
}

// An auth-broken chain member carries its `×` marker in the selector list, so
// every ineligible member reads at a glance without opening its card. A chain
// with nothing blocked carries none.
#[test]
fn fallback_selector_marks_a_blocked_member() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut blocked = App::new(fallback_config(&["b"]));
    blocked.tab = Tab::Fallback;
    let out = dump(&blocked, 90, 20);
    assert!(
        out.contains('×'),
        "auth-broken b shows the × marker:\n{out}"
    );

    let mut healthy = App::new(fallback_config(&[]));
    healthy.tab = Tab::Fallback;
    let clean = dump(&healthy, 90, 20);
    assert!(
        !clean.contains('×'),
        "no marker when nothing is blocked:\n{clean}"
    );
}

// A typed threshold on a BLOCKED member must still place the native caret on the
// `rotate at` row: the blocked-reason pill block shifts every card row down and
// the cursor math has to follow. Asserted against the RENDERED row rather than a
// fixed delta — the block's height moved once already (it grew a fix line), and
// a delta test just re-derives the implementation's own arithmetic.
#[test]
fn fallback_edit_caret_follows_the_blocked_reason_pill() {
    let _home = crate::testutil::HomeSandbox::new();
    let check = |auth_broken: &[&str], label: &str| {
        let mut app = App::new(fallback_config(auth_broken));
        app.tab = Tab::Fallback;
        app.chain_cursor = 0; // member a
        app.fallback_focus = crate::tui::app::FallbackFocus::Detail;
        app.fallback_detail_cursor = 0; // FallbackRow::Threshold
        app.fallback_edit = Some(crate::tui::app::MemberEdit {
            member: "a".into(),
            state: crate::tui::app::CardEdit::Threshold(crate::tui::app::InputState::new("90")),
            seed: Some("90".to_string()),
        });
        let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
        term.draw(|f| super::draw(f, &app)).unwrap();
        let caret = term.get_cursor_position().unwrap();
        let rows = crate::testutil::buffer_rows(term.backend().buffer());
        let rendered_at = rows
            .iter()
            .position(|r| r.contains("rotate at"))
            .unwrap_or_else(|| panic!("[{label}] rotate at renders:\n{}", rows.join("\n")));
        assert_eq!(
            caret.y as usize, rendered_at,
            "[{label}] caret must sit on the rotate-at row (caret={}, row={rendered_at})",
            caret.y
        );
    };
    check(&[], "unblocked");
    check(&["a"], "blocked");
}

/// The Config and Setup panes rebuild their whole row list every frame into a
/// fixed-height `Paragraph`. Before they scrolled, anything past the viewport
/// vanished with no scrollbar and no clue — the last settings row and its hint
/// were simply absent at 24 rows. Both panes must keep the FOCUSED row (and its
/// tooltip) on screen at the smallest size the app renders at.
#[test]
fn form_panes_keep_the_focused_row_on_screen_when_they_overflow() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigFocus, GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;

    // Cursor on the last row: it and its two-line hint sit past an 18-line
    // viewport, so only a scroll can reveal them.
    app.global_config_cursor = GLOBAL_CONFIG_ROWS.len() - 1;
    let bottom = dump(&app, 90, 24);
    assert!(
        bottom.contains("extra usage spent"),
        "the focused last row must not clip:\n{bottom}"
    );
    assert!(
        bottom.contains("extra usage runs out"),
        "its hint tooltip must not clip either:\n{bottom}"
    );
    assert!(
        bottom.contains('\u{2503}'),
        "an overflowing pane shows its scrollbar thumb:\n{bottom}"
    );

    // The viewport follows this row without snapping back to the top.
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::DivergenceDefault)
        .unwrap();
    let top = dump(&app, 90, 24);
    assert!(
        top.contains("on mismatch"),
        "the focused row stays in view without jumping to the top:\n{top}"
    );
    assert!(
        !top.contains("extra usage spent"),
        "the offset really moved: the bottom row is off screen now:\n{top}"
    );

    // Setup's detail pane grows with a profile's env entries, so it overflows
    // the same way — its last row (`delete account`) must stay reachable.
    let mut p = oauth("uwuclxdy", false);
    for i in 0..8 {
        p.env.insert(format!("CUSTOM_VAR_{i}"), "value".into());
    }
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    });
    app.tab = Tab::Setup;
    app.config_focus = ConfigFocus::Actions;
    app.config_action_cursor = usize::MAX; // clamped to the last row by `draw_settings`
    let setup = dump(&app, 90, 24);
    assert!(
        setup.contains("delete account"),
        "Setup's focused last row must not clip:\n{setup}"
    );
}

/// Each concern band is separated from the previous one by a blank row, so the
/// groups read as sections instead of one 12-row wall. The FIRST band opens the
/// pane, so it must not carry a leading spacer.
#[test]
fn config_bands_are_separated_by_one_blank_row() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = 0;
    let screen = dump(&app, 90, 50);
    let lines: Vec<&str> = screen.lines().collect();
    let header = |label: &str| {
        lines
            .iter()
            .position(|l| l.contains(label))
            .unwrap_or_else(|| panic!("{label} renders:\n{screen}"))
    };

    for label in ["SCHEDULER", "AUTO-SWITCH", "EXTRA USAGE"] {
        let above = lines[header(label) - 1];
        assert!(
            !above.chars().any(char::is_alphanumeric),
            "{label} opens on a blank spacer row, got {above:?}:\n{screen}"
        );
    }
    let above_first = lines[header("APPEARANCE") - 1];
    assert!(
        above_first.contains("SETTINGS"),
        "the first band sits right under the panel title, no leading spacer: \
         {above_first:?}\n{screen}"
    );
}

/// A row's help tooltip wraps to the pane width, so a narrow pane turns a
/// one-line hint into four. Scrolling to the focused ROW is not enough — the
/// scroll has to clear the whole focused BLOCK, or the hint clips off the bottom
/// while the row it explains sits comfortably on screen.
#[test]
fn a_wrapped_hint_scrolls_into_view_with_its_row() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};

    let mut app = App::new(AppConfig {
        state: AppState {
            // `allow extra usage` = pay-as-you-go carries the long ON hint, so its
            // wrapped block overflows a narrow pane and discriminates block-scroll.
            spend_budget_switching: true,
            ..AppState::default()
        },
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    // `allow extra usage` carries a long hint and sits mid-pane, so the tail of
    // its wrapped block lands past the viewport without pulling the whole pane
    // to the end the way the last row would.
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::SpendBudget)
        .unwrap();

    // 26 cols is the widest terminal where this hint still wraps to a tail line
    // that lands past the viewport, so the assertion below keeps discriminating
    // block-scroll from row-scroll. `scroll_offset_keeps_the_whole_focused_block
    // _on_screen` pins the same rule off real copy.
    let screen = dump(&app, 26, 24);
    assert!(
        screen.contains("allow extra"),
        "the focused row renders:\n{screen}"
    );
    assert!(
        !screen.contains("APPEARANCE"),
        "the pane really scrolled: the first band is off the top:\n{screen}"
    );
    // The hint wraps to four lines ending in `its max spend`. That last line is
    // present only if the scroll cleared the block's tail, not just its row.
    assert!(
        screen
            .lines()
            .any(|l| l.trim_matches(['│', '┊', '┃', ' ']) == "its max spend"),
        "the hint's final wrapped line must not clip:\n{screen}"
    );
}

/// The `home tab` row is the Config tab's widest (eight chips, 87 cells
/// focused), so at a narrow pane the chip run breaks BETWEEN chips onto
/// continuation lines indented to the value column — the contract's
/// multi-select wrapping clause, extended to the cycle row. The selected value
/// must stay visible wherever it sits in the run.
#[test]
fn the_home_tab_row_wraps_between_chips_at_a_narrow_pane() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::HomeTab;
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};

    let mut app = App::new(AppConfig {
        state: AppState {
            home_tab: Some(HomeTab::Services),
            ..AppState::default()
        },
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::HomeTab)
        .expect("home tab row");

    // 60 cols: the first line holds the key cell plus four chips, the rest of
    // the run — including the selected `[services]` — continues below.
    let screen = dump(&app, 60, 24);
    assert!(
        screen.contains("home tab"),
        "the home tab row renders:\n{screen}"
    );
    assert!(
        screen.contains("[services]"),
        "the selected value must stay visible at a narrow pane:\n{screen}"
    );
    assert!(
        screen.lines().any(|l| {
            // The value column: `2 + KEY_W + KEY_GUTTER` (17 + 2), the
            // row's lead; the dump's border column adds one space.
            // Trimming the spaces here would let a column-0 continuation pass.
            let t = l.trim_start_matches(['│', '┊', '┃']);
            let t = t.strip_prefix(' ').unwrap_or(t);
            t.starts_with(&format!("{}fallback", " ".repeat(21)))
        }),
        "the chip run must continue between chips on a line indented to the value column:\n{screen}"
    );
}

/// At 80 columns the Setup pane holds 52 cells: the `model` cycle with `fable`
/// picked breaks before `haiku` onto a line indented to the value column
/// instead of cutting `haiku` mid-word.
#[test]
fn the_setup_model_row_wraps_between_options_at_80_columns() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::Tab;
    use ratatui::crossterm::event::KeyCode;
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Setup;
    for k in [
        KeyCode::Enter,
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char(' '),
    ] {
        crate::tui::app::handle_key(&mut app, key(k));
    }
    let out = dump(&app, 80, 32);
    assert_eq!(
        detail_block(&out, "model ", 2, 3),
        [
            "❯ model           default  [fable]  opus  sonnet",
            "                  haiku  opusplan",
            "  + model override",
        ],
        "{out}"
    );
}

/// A preset ladder with a custom value and its `default:` reminder wraps the
/// way the run does: the custom value stays on the run's line while it fits
/// whole, and the reminder opens its own line at the value column.
#[test]
fn a_config_ladder_row_wraps_its_custom_value_and_reminder() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, Tab};
    let mut app = App::new(AppConfig {
        state: AppState {
            refresh_interval_ms: 45_000,
            ..AppState::default()
        },
        profiles: Vec::new(),
    });
    app.tab = Tab::Config;
    app.global_config_cursor = GLOBAL_CONFIG_ROWS
        .iter()
        .position(|r| *r == GlobalConfigRow::RefreshInterval)
        .expect("refresh row");
    let out = dump(&app, 60, 40);
    assert_eq!(
        detail_block(&out, "refresh ", 2, 2),
        [
            "❯ refresh            15s  30s  60s  90s  120s  300s  45s",
            "                     default: 90s",
        ],
        "{out}"
    );
}

/// The fit counts the active option's bracket pair whether or not the row holds
/// the cursor, so focus never moves a break: at 17 cells the blurred run
/// `aa  bb  cc` would fit on one line, but the focused `aa  [bb]  cc` would
/// not, and both break before `cc`.
#[test]
fn a_cycle_row_breaks_at_the_same_option_focused_or_not() {
    use super::panes::cycle_row_lines;
    use ratatui::text::{Line, Span};
    let lead = || vec![Span::raw("  "), Span::raw("key  ")];
    let options = [("aa", false), ("bb", true), ("cc", false)];
    let text = |lines: Vec<Line<'static>>| -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    };
    assert_eq!(
        text(cycle_row_lines(lead(), &options, None, None, false, 17)),
        ["  key  aa  bb", "       cc"]
    );
    assert_eq!(
        text(cycle_row_lines(lead(), &options, None, None, true, 17)),
        ["  key  aa  [bb]", "       cc"]
    );
}

/// Fits count screen cells, not chars: `中中中` is 3 chars but 6 cells, so at
/// 14 cells it cannot join `aa` (9 + 2 + 6 = 17) and opens its own line.
#[test]
fn a_cycle_row_measures_wide_glyphs_in_cells() {
    use super::panes::cycle_row_lines;
    use ratatui::text::Span;
    let lines = cycle_row_lines(
        vec![Span::raw("  "), Span::raw("key  ")],
        &[("aa", false)],
        Some(("中中中", true)),
        None,
        false,
        14,
    );
    let text: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(text, ["  key  aa", "       中中中"]);

    // Each word of the value is measured too: `中中` is 4 cells, so the second
    // cannot join the first (7 + 4 + 1 + 4 = 16 > 14).
    let lines = cycle_row_lines(
        vec![Span::raw("  "), Span::raw("key  ")],
        &[("aa", false)],
        Some(("中中 中中", true)),
        None,
        false,
        14,
    );
    let text: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(text, ["  key  aa", "       中中", "       中中"]);
}

/// An appended value too wide for the value column drops alone to its own line
/// under the label; the options keep the value column. At 14 cells `key`'s
/// value column holds 7 cells, the 10-cell custom value cannot sit there, and
/// `aa  bb` still can.
#[test]
fn a_custom_value_too_wide_for_the_value_column_drops_alone() {
    use super::panes::cycle_row_lines;
    use ratatui::text::Span;
    let lines = cycle_row_lines(
        vec![Span::raw("  "), Span::raw("key  ")],
        &[("aa", false), ("bb", false)],
        Some(("abcdefghij", true)),
        None,
        false,
        14,
    );
    let text: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(text, ["  key  aa  bb", "  abcdefghij"]);

    // The boundary, in cells: a 7-cell value exactly fills the value column
    // (7 + 7 = 14) and stays there; `中中中中` is 4 chars but 8 cells and drops.
    for (value, want) in [
        ("abcdefg", ["  key  aa  bb", "       abcdefg"]),
        ("中中中中", ["  key  aa  bb", "  中中中中"]),
    ] {
        let lines = cycle_row_lines(
            vec![Span::raw("  "), Span::raw("key  ")],
            &[("aa", false), ("bb", false)],
            Some((value, true)),
            None,
            false,
            14,
        );
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text, want, "{value}");
    }
}

/// The Setup `model` row with a custom id wider than its value column: the
/// presets wrap at the value column and the id alone drops under the label.
#[test]
fn the_setup_model_row_drops_only_a_long_custom_id_under_its_label() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::Tab;
    use ratatui::crossterm::event::KeyCode;
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Setup;
    crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
    if let Some(d) = app.config_draft.as_mut() {
        d.model = crate::tui::app::InputState::new("us.anthropic.claude-opus-4-1-20250805-v1:0");
    }
    let out = dump(&app, 80, 32);
    assert_eq!(
        detail_block(&out, "model ", 2, 3),
        [
            "  model           default  fable  opus  sonnet",
            "                  haiku  opusplan",
            "  us.anthropic.claude-opus-4-1-20250805-v1:0",
        ],
        "{out}"
    );
}

/// The block-vs-row scroll rule, pinned off the pure function instead of live
/// hint copy: the screen test above only discriminates while some real hint
/// happens to wrap past the viewport, so rewording one silently retires it.
#[test]
fn scroll_offset_keeps_the_whole_focused_block_on_screen() {
    use super::panes::scroll_offset;

    // Block 18..22 in a 20-row viewport. Scrolling to the ROW alone yields 1
    // (19 + 2 pad - 20) and clips the block's tail at 21.
    assert_eq!(scroll_offset(30, 20, (18, 22)), 4);
    // A block taller than the viewport caps at its first line, so the row it
    // explains survives even though its hint cannot.
    assert_eq!(scroll_offset(40, 10, (5, 30)), 5);
    // Content that fits never scrolls, whatever the focus.
    assert_eq!(scroll_offset(12, 20, (8, 11)), 0);
    // A block already on screen without scrolling stays put.
    assert_eq!(scroll_offset(30, 20, (2, 5)), 0);
}

/// The Usage selector keeps two rows of context past the cursor: walking down
/// from the top, the view holds still until the cursor sits two rows above the
/// viewport's bottom edge, then scrolls one row per press.
#[test]
fn the_usage_selector_scrolls_with_two_rows_of_context() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let profiles: Vec<Profile> = (0..25)
        .map(|i| crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}"))))
        .collect();
    let names = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            ..AppState::default()
        },
        profiles,
    });
    app.tab = Tab::Usage;
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let viewport = app.usage_selector.viewport.get();
    assert_eq!(viewport, 18, "the 80x24 usage selector lists eighteen rows");
    let mut offsets = vec![app.usage_selector.offset.get()];
    for _ in 1..viewport {
        handle_key(&mut app, crate::testutil::key(KeyCode::Down));
        term.draw(|f| super::draw(f, &app)).unwrap();
        offsets.push(app.usage_selector.offset.get());
    }
    assert_eq!(
        app.profile_cursor.read(),
        viewport - 1,
        "each press moved one row"
    );
    // Row c keeps rows c+1 and c+2 on screen: the first visible row is at
    // least c + 3 - viewport.
    let expected: Vec<usize> = (0..viewport)
        .map(|c| (c + 3).saturating_sub(viewport))
        .collect();
    assert_eq!(
        offsets, expected,
        "offset per cursor row, viewport {viewport}"
    );
}

#[test]
fn form_scroll_follows_without_repinning_and_clamps_wrapped_blocks() {
    use super::panes::follow_scroll_offset;
    assert_eq!(follow_scroll_offset(30, 10, (15, 16), 10), 10);
    assert_eq!(follow_scroll_offset(30, 10, (16, 17), 10), 10);
    assert_eq!(follow_scroll_offset(30, 10, (7, 8), 10), 5);
    assert_eq!(follow_scroll_offset(30, 10, (18, 22), 10), 14);
    // Two rows of context below: row 7 of a fresh 10-row view keeps rows 8 and
    // 9 on screen without scrolling; row 8 scrolls one.
    assert_eq!(follow_scroll_offset(20, 10, (7, 8), 0), 0);
    assert_eq!(follow_scroll_offset(20, 10, (8, 9), 0), 1);
    assert_eq!(follow_scroll_offset(40, 10, (5, 30), 0), 5);
    assert_eq!(follow_scroll_offset(8, 10, (7, 8), 20), 0);
}

/// End-to-end wiring for the reset-display setting (issue #39). The formatters
/// are unit-tested pure; only a real frame proves the operator's choice reaches
/// the usage-tab bar line — a call site left on `ResetFmt::default()` would keep
/// every other test green. Asserts a SHAPE, never a literal clock, so the test
/// holds in any timezone.
#[test]
fn usage_tab_reset_follows_the_reset_display_setting() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::ResetDisplay;
    use crate::tui::app::Tab;

    let profile = oauth("a", false);
    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 40.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 40 * 60,
            )),
        }),
        ..Default::default()
    };
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![profile],
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert("a".to_string(), info);
    app.tab = Tab::Usage;

    // The stamp carries a `mon`-style day qualifier when the reset crosses
    // midnight (a 40m reset from late evening does), so accept both shapes.
    let stamped =
        regex::Regex::new(r"resets in \d+m \((?:[a-z]{3} )?\d\d:\d\d\)").expect("valid pattern");
    let countdown = regex::Regex::new(r"resets in \d+m").expect("valid pattern");
    // Pin both stamp shapes directly so the test holds at any wall clock, not
    // just when the fixture's 40m reset happens to stay same-day.
    assert!(stamped.is_match("resets in 9m (mon 00:09)"));
    assert!(stamped.is_match("resets in 9m (00:09)"));

    let relative = dump(&app, 100, 30);
    assert!(
        countdown.is_match(&relative),
        "the stock shape is a bare countdown:\n{relative}"
    );
    assert!(
        !stamped.is_match(&relative),
        "no clock renders until the operator asks for one:\n{relative}"
    );

    {
        let mut cfg = app.config();
        cfg.state.reset_display = Some(ResetDisplay::Both);
    }
    let both = dump(&app, 100, 30);
    assert!(
        stamped.is_match(&both),
        "`both` carries the countdown and a 24h stamp:\n{both}"
    );
}

/// The overview accounts table's width budget, pinned at the FRAME across every
/// tier boundary the column algorithm has. Every new column plays by the reset
/// column's rule — it may spend leftover slack and it may be dropped whole, but
/// it may never cost a bar or a reset at any width — and the only way to catch a
/// breach is to count what a real render puts on screen.
///
/// The expected counts are the behavior BEFORE the `live` column existed, so a
/// column that pays for itself out of a tier instead of out of slack reds here
/// rather than silently deleting a bar at some width nobody tests by hand (which
/// is exactly what the 2026-07-19 reset-column cut did).
#[test]
fn the_overview_column_budget_never_pays_for_a_new_column_with_an_old_one() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    // A bar is 10 interior cells in brackets, always trailed by its percentage —
    // specific enough that no pill or chip elsewhere in the frame can match it.
    // Past the 122-cell layout (126 columns) the bars take a share of the
    // panel's slack, so there a bar holds at least its 10 cells.
    let bar = regex::Regex::new(r"\[[^\[\]]{10}\] +\d+%").expect("valid pattern");
    let grown_bar = regex::Regex::new(r"\[[^\[\]]{10,}\] +\d+%").expect("valid pattern");
    let reset_cell = regex::Regex::new(r"% \([^)]+\)").expect("valid pattern");

    // Pre-column behavior as a function of TERMINAL width, per NAME LENGTH. The
    // name sweep is what makes this pin able to fail: `OverviewWidths` clamps
    // `max_name` to 8 at the low end, so a one-profile-named-"a" fixture never
    // enters the shrink loop's name arm and never reaches the width where the 7d
    // column is what gives way. 16 and 22 do both.
    //
    // Boundaries are terminal widths, not the tiers spelled in `OverviewWidths`
    // (the accounts area is narrower by the frame's own chrome). The 5h bar
    // arrives, then its reset, then the 7d column brings its own pair — one
    // column later for a 22-char name, which is the shrink loop trading.
    const BUDGET: &[(usize, u16, u16, u16, u16)] = &[
        // (name length, first bar, first reset, 7d bar, 7d reset)
        (8, 68, 85, 106, 106),
        (16, 68, 85, 106, 106),
        (22, 68, 85, 106, 108),
    ];

    for (name_len, first_bar, first_reset, seven_bar, seven_reset) in BUDGET {
        let name = "n".repeat(*name_len);
        let profile = oauth(&name, false);
        let now = crate::usage::now_epoch_secs();
        // Both resets sit MID-unit, deliberately. `humanize_duration` narrows
        // by a cell the moment a countdown crosses a unit boundary (`3h 0m` →
        // `2h 59m`, `4d 0h` → `3d 23h`), and `reset_suffix` fit-checks the
        // stamp — so a fixture pinned exactly ON a boundary decides a column
        // boundary by which second the render lands in. That shipped as a
        // 28%-flaky pin at the 22-char row's 107th column.
        let info = crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 40.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(now + 3 * 3600 + 1800)),
            }),
            seven_day: Some(crate::usage::UsageWindow {
                utilization: 60.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(now + 4 * 86400 + 43200)),
            }),
            ..Default::default()
        };
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: vec![profile],
        });
        app.usage_store.lock().unwrap().insert(name, info);
        app.tab = Tab::Overview;

        for width in 34u16..=200 {
            let frame = dump(&app, width, 20);
            let bars = usize::from(width >= *first_bar) + usize::from(width >= *seven_bar);
            let resets = usize::from(width >= *first_reset) + usize::from(width >= *seven_reset);
            let bar = if width > 126 { &grown_bar } else { &bar };
            assert_eq!(
                (
                    bar.find_iter(&frame).count(),
                    reset_cell.find_iter(&frame).count()
                ),
                (bars, resets),
                "a {name_len}-char name at {width} cols must still carry {bars} bars \
                 and {resets} resets:\n{frame}"
            );
        }
    }
}

/// Three-name fixture (ASCII + CJK + emoji) for the overview frame pins:
/// active CJK profile, ASCII first in cursor order, emoji third.
fn s9_overview_app() -> App {
    let names = [
        "cjk-日本語アカウント",
        "emoji-🧭⚠️-account",
        "abcdefghijklmnopqrstuvwxyz",
    ];
    // ASCII first so the cursor lands on it, CJK active, emoji third — the
    // same order the accounts table renders them in.
    let mut profiles = vec![
        oauth(names[2], false),
        oauth(names[0], true),
        oauth(names[1], false),
    ];
    // These rows pin a blank countdown slot, so the profiles must read as
    // POLLED: a credential-less OAuth row drawing a reading now carries the
    // amber not-current `⋯` mark in that slot instead.
    for p in &mut profiles {
        p.credentials = Some(hybrid_creds());
    }
    let profile_names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some(names[0].into()),
            profiles: profile_names,
            fallback_chain: names.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles,
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[2].to_string(), oauth_usage(12.0, 8.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[0].to_string(), oauth_usage(49.0, 30.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[1].to_string(), oauth_usage(63.0, 40.0));
    app.tab = Tab::Overview;
    app
}

/// Below the width where the bracketed bar fits, the overview 5h column sheds
/// the bar (brackets included) and keeps the `%` figure whole — never a
/// clipped `[██░` with the `]` and `%` gone off the pane edge. Below the width
/// floor the banner owns the "too small" signal; at and above it the `%` reads
/// whole.
#[test]
fn the_five_hour_bar_sheds_before_clipping_its_figure() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    // The 5h column sheds its bracketed bar below the width where it fits and
    // keeps the `%` figure whole — never a clipped `[██░` with `]` and `%` gone.
    // Pinned whole-row (ASCII + CJK + emoji names) at every width.
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│ ❯   abcdefg…  —         │",
                "│   ✻ cjk-日 …   —         │",
                "│     emoji-…   —         │",
            ],
        ),
        (
            28,
            &[
                "│ ❯   abcdefg…  —          │",
                "│   ✻ cjk-日 …   —          │",
                "│     emoji-…   —          │",
            ],
        ),
        (
            34,
            &[
                "│ ❯   abcdefg…  —           12%  │",
                "│   ✻ cjk-日 …   —           49%  │",
                "│     emoji-…   —           63%  │",
            ],
        ),
        (
            45,
            &[
                "│ ❯   abcdefghij…  —           [█░░░░░] 12% │",
                "│   ✻ cjk-日 本 語 …  —           [███░░░] 49% │",
                "│     emoji-🧭 ⚠️ …  —           [████░░] 63% │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
        let got: Vec<String> = rows
            .iter()
            .filter(|r| {
                r.starts_with("│ ❯") || r.starts_with("│   ✻") || r.starts_with("│     emoji")
            })
            .cloned()
            .collect();
        assert_eq!(got, *expected, "accounts rows at {w} cols");
    }
}

/// The chain threshold figure (`42% / 80%`) stays whole at every width: inline
/// when it fits, on its own line when it doesn't, never an orphan `42% /`.
#[test]
fn the_chain_threshold_figure_stays_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    // The chain threshold figure (`49% / 80%`) stays whole at every width:
    // inline when it fits, on its own line when it doesn't, never an orphan
    // `49% /`. Pinned whole-row (chain members + caption) at every width.
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│  ╭ 1 cjk-…   ▰▰▰▰▰▰▱▱▱▱ │",
                "│   49% / 80%             │",
                "│  │ 2 emoji…  ▰▰▰▰▰▰▰▰▱▱ │",
                "│   63% / 80%             │",
                "│  ╰ 3 abcde…  ▰▰▱▱▱▱▱▱▱▱ │",
                "│   12% / 80%             │",
                "│   [ stay ] on the       │",
                "│   active account when   │",
                "│   all spent             │",
            ],
        ),
        (
            28,
            &[
                "│  ╭ 1 cjk-…   ▰▰▰▰▰▰▰▱▱▱▱ │",
                "│   49% / 80%              │",
                "│  │ 2 emoji…  ▰▰▰▰▰▰▰▰▰▱▱ │",
                "│   63% / 80%              │",
                "│  ╰ 3 abcde…  ▰▰▱▱▱▱▱▱▱▱▱ │",
                "│   12% / 80%              │",
                "│   [ stay ] on the active │",
                "│   account when all spent │",
            ],
        ),
        (
            34,
            &[
                "│  ╭ 1 cjk-日 …   ▰▰▱▱  49% / 80% │",
                "│  │ 2 emoji-…   ▰▰▰▱  63% / 80% │",
                "│  ╰ 3 abcdefg…  ▰▱▱▱  12% / 80% │",
                "│   [ stay ] on the active       │",
                "│   account when all spent       │",
            ],
        ),
        (
            45,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン …  ▰▰▱▱  49% / 80% │",
                "│  │ 2 emoji-🧭 ⚠️ -account   ▰▰▰▱  63% / 80% │",
                "│  ╰ 3 abcdefghijklmnopqr…  ▰▱▱▱  12% / 80% │",
                "│   [ stay ] on the active account when all │",
                "│   spent                                   │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
        let start = rows
            .iter()
            .position(|r| r.contains("FALLBACK CHAIN"))
            .unwrap_or_else(|| panic!("fallback chain panel missing at {w} cols"));
        let end = rows[start + 1..]
            .iter()
            .position(|r| r.starts_with("╰─"))
            .map(|i| start + 1 + i)
            .unwrap_or_else(|| panic!("fallback chain panel bottom missing at {w} cols"));
        let got: Vec<String> = rows[start + 1..end]
            .iter()
            .filter(|r| !r.trim().is_empty())
            .cloned()
            .collect();
        assert_eq!(got, *expected, "chain rows at {w} cols");
    }
}

/// Desktop pin: past the 122-cell layout the name column stops absorbing the
/// panel's spare width — it keeps its laid-out 22 cells while the slack goes to
/// the bars and the gaps, so the 26-cell ASCII name clips to its column (`…`)
/// while the type cell stays on the same terminal cell as every other row.
///
/// The expected row is hand-derived. The layout at 122 is name 22, kind 16,
/// 5h 26, 7d 27, live 4, t/s 4, gap 3 (narrow 1), timer 5: a 121-cell row. At
/// 160 columns the list is 156 wide, so the slack is 35: the bars' collective
/// third is 11, the 5h taking 5 (a 15-cell bar, a 31-cell column) and the 7d
/// the odd cell (6, a 16-cell bar, a 33-cell column), and the other 24 spread
/// over the 5 gaps at 4 each with the leftmost four a cell more (gaps 8,
/// narrow 6). Fill is round-to-nearest: 12% of 15 -> 2, 8% of 16 -> 1.
#[test]
fn the_overview_name_column_clips_to_its_capped_column_at_160() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let wide = dump(&app, 160, 40);
    let rows: Vec<String> = wide.lines().map(|l| l.trim_end().to_string()).collect();
    // Select on the row content after the border's padding, never a fixed
    // left-flush prefix.
    let got: Vec<String> = rows
        .iter()
        .filter(|r| {
            r.contains("abcdefghijklmnopqrst")
                && r.strip_prefix("│")
                    .is_some_and(|c| c.trim_start().starts_with("❯ "))
        })
        .cloned()
        .collect();
    assert_eq!(
        got,
        vec![
            "│ ❯   abcdefghijklmnopqrstu…        —                          [██░░░░░░░░░░░░░] 12%                  [█░░░░░░░░░░░░░░░]  8%                                   │",
        ],
        "name column ascii row at 160 cols"
    );
}

/// Desktop pin: the CJK and emoji names render whole inside the 22-cell name
/// column, and the type cell lands on the same terminal cell in the CJK, emoji
/// and ASCII rows — one cell-measured column layout shared by every row, the
/// widened gaps included. The expected rows are hand-derived the way
/// [`the_overview_name_column_clips_to_its_capped_column_at_160`] derives its
/// own (15- and 16-cell bars, gaps 8, narrow 6): 49% of 15 -> 7, 30% of 16 ->
/// 5 (4.8 rounds up), 63% of 15 -> 9, 40% of 16 -> 6 filled cells.
#[test]
fn the_overview_name_column_desktop_rows_measure_by_cells() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let wide = dump(&app, 160, 40);
    let rows: Vec<String> = wide.lines().map(|l| l.trim_end().to_string()).collect();
    // Select on the row content after the border's padding, never a fixed
    // left-flush prefix.
    let got: Vec<String> = rows
        .iter()
        .filter(|r| {
            r.contains('[')
                && r.strip_prefix("│").is_some_and(|c| {
                    let content = c.trim_start();
                    content.starts_with("✻ ") || content.starts_with("emoji-")
                })
        })
        .cloned()
        .collect();
    assert_eq!(
        got,
        vec![
            "│   ✻ cjk-日 本 語 ア カ ウ ン ト           —                          [███████░░░░░░░░] 49%                  [█████░░░░░░░░░░░] 30%                                   │",
            "│     emoji-🧭 ⚠️ -account            —                          [█████████░░░░░░] 63%                  [██████░░░░░░░░░░] 40%                                   │",
        ],
        "name column wide rows at 160 cols"
    );
    // The type cell opens at the same terminal cell in every row. The measure
    // is buffer cells, not chars or grapheme widths: a flattened row spends
    // one char per cell except an emoji selector, which rides inside the glyph
    // cell it follows.
    let dash_cell = |row: &str| {
        row[..row.find('—').expect("type dash present")]
            .chars()
            .filter(|c| *c != '\u{fe0f}')
            .count()
    };
    let ascii_row = rows
        .iter()
        .find(|r| {
            r.contains("abcdefghijklmnopqrst")
                && r.strip_prefix("│")
                    .is_some_and(|c| c.trim_start().starts_with("❯ "))
        })
        .expect("ascii row present");
    assert_eq!(
        dash_cell(&got[0]),
        dash_cell(ascii_row),
        "cjk type cell aligns"
    );
    assert_eq!(
        dash_cell(&got[1]),
        dash_cell(ascii_row),
        "emoji type cell aligns"
    );
}

/// Desktop pin: the ASCII accounts row renders byte-identical to the pre-S9
/// render at 80 (no wide glyphs, so no char-count mis-sizing).
#[test]
fn the_overview_accounts_ascii_row_desktop_matches_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let out = dump(&app, 80, 40);
    let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
    let got: Vec<String> = rows
        .iter()
        .filter(|r| r.starts_with("│ ❯"))
        .cloned()
        .collect();
    assert_eq!(
        got,
        vec!["│ ❯   abcdefghijklmno…      —                  [█░░░░░░░░░] 12%        8%      │"],
        "ascii accounts row at 80 cols"
    );
}

/// Desktop pin: the wide CJK account name replaces the pre-S9 clip — the CJK
/// name pushed the 7d figure off the row.
#[test]
fn the_overview_accounts_wide_name_rows_desktop_replace_the_pre_s9_clip() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let out = dump(&app, 80, 40);
    let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
    let got: Vec<String> = rows
        .iter()
        .filter(|r| r.starts_with("│   ✻"))
        .cloned()
        .collect();
    assert_eq!(
        got,
        vec![
            "│   ✻ cjk-日 本 語 ア カ …       —                  [█████░░░░░] 49%       30%      │",
        ],
        "accounts cjk wide-name row at 80 cols"
    );
}

/// Desktop pin: the emoji account name column renders whole before and after —
/// pre-S9 sized it by char count, not cells. Whole before, re-measured by cells
/// now, not a clip replaced.
#[test]
fn the_overview_accounts_emoji_row_desktop_rows_measure_by_cells() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let out = dump(&app, 80, 40);
    let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
    let got: Vec<String> = rows
        .iter()
        .filter(|r| r.starts_with("│     emoji"))
        .cloned()
        .collect();
    assert_eq!(
        got,
        vec!["│     emoji-🧭 ⚠️ -acco…      —                  [██████░░░░] 63%       40%      │",],
        "accounts emoji wide-name row at 80 cols"
    );
}

/// Desktop pin: the chain member rows (CJK + ASCII names) and the `[ stay ]`
/// caption render byte-identical to the pre-S9 render at 80/160.
#[test]
fn the_fallback_chain_rows_desktop_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let want: &[(u16, &[&str])] = &[
        (
            80,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン ト         ▰▰▰▰▰▰▰▱▱▱▱▱  49% / 80%                     │",
                "│  ╰ 3 abcdefghijklmnopqrstuvwxyz  ▰▰▱▱▱▱▱▱▱▱▱▱  12% / 80%                     │",
                "│   [ stay ] on the active account when all spent                              │",
            ],
        ),
        (
            160,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン ト         ▰▰▰▰▰▰▰▱▱▱▱▱  49% / 80%                                                                                                     │",
                "│  ╰ 3 abcdefghijklmnopqrstuvwxyz  ▰▰▱▱▱▱▱▱▱▱▱▱  12% / 80%                                                                                                     │",
                "│   [ stay ] on the active account when all spent                                                                                                              │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
        let start = rows
            .iter()
            .position(|r| r.contains("FALLBACK CHAIN"))
            .unwrap_or_else(|| panic!("fallback chain panel missing at {w} cols"));
        let end = rows[start + 1..]
            .iter()
            .position(|r| r.starts_with("╰─"))
            .map(|i| start + 1 + i)
            .unwrap_or_else(|| panic!("fallback chain panel bottom missing at {w} cols"));
        let got: Vec<String> = rows[start + 1..end]
            .iter()
            .filter(|r| !r.trim().is_empty() && !r.contains("emoji-"))
            .cloned()
            .collect();
        assert_eq!(got, *expected, "chain match rows at {w} cols");
    }
}

/// Desktop pin: the emoji chain member row renders whole before and after —
/// pre-S9 sized its name column by char count, so the gauge and figure sat 7
/// cells left of where the cell-sized column now opens. Whole before,
/// re-measured by cells now, not a clip replaced.
#[test]
fn the_fallback_chain_emoji_row_desktop_rows_measure_by_cells() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = s9_overview_app();
    let want: &[(u16, &str)] = &[
        (
            80,
            "│  │ 2 emoji-🧭 ⚠️ -account          ▰▰▰▰▰▰▰▰▰▱▱▱  63% / 80%                     │",
        ),
        (
            160,
            "│  │ 2 emoji-🧭 ⚠️ -account          ▰▰▰▰▰▰▰▰▰▱▱▱  63% / 80%                                                                                                     │",
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
        let got = rows
            .iter()
            .find(|r| r.contains("2 emoji-🧭"))
            .expect("emoji chain row renders")
            .clone();
        assert_eq!(got, *expected, "chain emoji row at {w} cols");
    }
}
/// frame test covered it — which is how a first cut shipped that DELETED the
/// countdown (and the 7d bar with it) at widths between the old and new tiers.
/// Opting into a clock must never render less than `relative` did at the same
/// width: worst case the stamp is dropped, never the countdown.
#[test]
fn overview_reset_column_never_loses_ground_to_the_clock_setting() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::ResetDisplay;
    use crate::tui::app::Tab;

    let profile = oauth("a", false);
    let now = crate::usage::now_epoch_secs();
    let info = crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 40.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(now + 3 * 3600 + 1800)),
        }),
        seven_day: Some(crate::usage::UsageWindow {
            utilization: 60.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(now + 4 * 86400 + 43200)),
        }),
        ..Default::default()
    };
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![profile],
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert("a".to_string(), info);
    app.tab = Tab::Overview;

    // The reset cell is whatever sits in parens after a bar's `%`, so this counts
    // it in every shape — `(3h 30m)`, `(22:50)`, `(thu 19:50)`, `(3h 30m · 22:50)`.
    let reset_cell = regex::Regex::new(r"% \([^)]+\)").expect("valid pattern");
    let stamped = regex::Regex::new(r"· \d\d:\d\d\)").expect("valid pattern");

    // Widths spanning every tier boundary the setting touches, including the
    // 81-90 and 102-111 bands where moving a threshold used to drop a column.
    for width in [85, 91, 100, 110, 112, 130, 160] {
        let relative = dump(&app, width, 20);
        let base = reset_cell.find_iter(&relative).count();

        for display in [ResetDisplay::Clock, ResetDisplay::Both] {
            {
                let mut cfg = app.config();
                cfg.state.reset_display = Some(display);
            }
            let with_clock = dump(&app, width, 20);
            let kept = reset_cell.find_iter(&with_clock).count();
            assert!(
                kept >= base,
                "at {width} cols {display:?} shows {kept} resets where relative showed \
                 {base}:\nrelative:\n{relative}\n{display:?}:\n{with_clock}"
            );
        }
        {
            let mut cfg = app.config();
            cfg.state.reset_display = None;
        }
    }

    // And the wide tier genuinely carries a stamp on BOTH columns once the
    // terminal can pay for it — the point of the setting.
    {
        let mut cfg = app.config();
        cfg.state.reset_display = Some(ResetDisplay::Both);
    }
    let wide = dump(&app, 160, 20);
    assert_eq!(
        stamped.find_iter(&wide).count(),
        2,
        "a 160-col overview stamps both the 5h and 7d resets:\n{wide}"
    );
}

/// Whether a real frame carries the accounts table's live-session column, read
/// off the table's own HEADER ROW rather than the whole frame.
///
/// A frame-wide `.contains("live")` would be vacuous: `live` is a four-character
/// needle and the chain panel, the captions and the footer are all prose on the
/// same screen, so any of them saying "live" would report the column present at
/// every width, green. The header row is located by the two labels that always
/// precede this one (`account` and `type`, both of which survive the narrowest
/// tier), and a missing row PANICS rather than reading as absence — an absence
/// claim from a probe that never ran is worth nothing.
fn live_column_present(app: &App, width: u16) -> bool {
    let frame = dump(app, width, 20);
    let header = frame
        .lines()
        .find(|row| row.contains("account") && row.contains("type"))
        .unwrap_or_else(|| panic!("no accounts-table header at {width} cols:\n{frame}"));
    // Whole-token, so a column clipped mid-label ("liv") reads as absent — which
    // is the point: the tail ratatui discards IS this column. Tokenizing also
    // steps over the panel's own `│` border cells, which sit on the same row.
    header.split_whitespace().any(|cell| cell == "live")
}

/// Where the `live` column exists, exactly, as a function of name length and
/// terminal width. The column is monotone in width: once it is present at some
/// width it is present at every wider width, so each map is one `(floor, 200)`
/// range and the column never disappears as the terminal widens.
///
/// The fit gate's own comparison had no pin: `<= total` → `< total` shifts every
/// arrival by one column and the whole suite stayed green, because the only test
/// watching presence reads `widths.live` and then checks the render agrees with
/// it, which is true however the gate is written. This asserts the map instead,
/// so the boundary is a fact rather than a self-consistency check.
///
/// The column is decided before the wall-clock stamp bonus, so it outranks the
/// stamp's clock cells rather than the other way round: the map is identical
/// whether `reset_display` shows a clock or not, and only the stamp's wall-clock
/// half may lose cells to it.
///
/// The floors are TERMINAL widths. The width math itself runs in the list-area
/// inner width, 4 cells narrower — the accounts panel's rounded border plus a
/// 1-cell horizontal padding on each side — so the pure-function floors read
/// 4 lower than these.
#[test]
fn the_live_column_appears_monotonically_in_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    // (name length, terminal width at which the column first appears)
    const FLOORS: &[(usize, u16)] = &[(8, 48), (12, 52), (13, 71), (14, 107), (16, 109), (22, 115)];

    for (name_len, floor) in FLOORS {
        let name = "n".repeat(*name_len);
        for clock in [false, true] {
            let state = AppState {
                reset_display: if clock {
                    Some(crate::profile::ResetDisplay::Both)
                } else {
                    None
                },
                ..Default::default()
            };
            let mut app = App::new(AppConfig {
                state,
                profiles: vec![oauth(&name, false)],
            });
            app.tab = Tab::Overview;

            let present: Vec<u16> = (34u16..=200)
                .filter(|w| live_column_present(&app, *w))
                .collect();
            let expected: Vec<u16> = (*floor..=200).collect();
            assert_eq!(
                present, expected,
                "the {name_len}-char presence map moved (clock {clock})",
            );
        }
    }
}

// ── the login modal's two doors ──────────────────────────────────────────────

/// The row index of the first line containing `needle`, so row ORDER can be
/// asserted, not just presence.
fn row_of(out: &str, needle: &str) -> usize {
    out.lines()
        .position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("`{needle}` missing:\n{out}"))
}

/// The last frame row: the footer's login line.
fn footer_of(out: &str) -> &str {
    out.lines().last().unwrap_or("").trim()
}

/// While an OAuth login waits it offers both doors — the browser retry, the
/// link for another device, the paste row — in that order under the one
/// waiting text both flows share; no browser blurb, and the link itself is
/// never drawn. Once the paste door won (the worker's `ExchangingCode(Manual)`)
/// the rows go and the stage line says so, with no browser copy anywhere in the
/// frame. The footer carries the name and the key hint alone, in both states.
#[test]
fn login_modal_offers_both_doors_while_waiting_then_only_the_stage() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{LoginMethod, LoginStage, Modal, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    app.modals.push(Modal::Login);
    let footer = format!(
        "{} logging in 'fresh'   q back",
        super::format::spinner_frame(app.tick_count)
    );

    let out = dump(&app, 100, 30);
    let stage = row_of(&out, "continue in your browser");
    let r = row_of(&out, "r  open the browser again");
    let c = row_of(&out, "c  copy link");
    let p = row_of(&out, "p  paste code");
    assert!(
        stage < r && r + 1 == c && c + 1 == p,
        "rows in order:\n{out}"
    );
    assert!(
        !out.contains("complete the login"),
        "no browser blurb; the stage line is the whole waiting text:\n{out}"
    );
    assert!(
        !out.contains("oauth/authorize"),
        "no authorize URL is rendered:\n{out}"
    );
    assert_eq!(footer_of(&out), footer, "the footer: name + hint, no stage");

    let session = app.login.as_mut().expect("session");
    session.stage = LoginStage::ExchangingCode(LoginMethod::Manual);
    session.method = LoginMethod::Manual;
    let out = dump(&app, 100, 30);
    assert!(
        out.contains("logging in with the code"),
        "the stage line names the paste exchange:\n{out}"
    );
    for gone in [
        "open the browser again",
        "copy link",
        "paste code",
        "continue in your browser",
    ] {
        assert!(
            !out.contains(gone),
            "`{gone}` is gone once a door landed:\n{out}"
        );
    }
    assert!(
        !out.to_lowercase().contains("browser"),
        "no browser copy anywhere in the frame, footer included:\n{out}"
    );
    assert_eq!(
        footer_of(&out),
        footer,
        "the footer never carries the stage"
    );

    // The browser door's later stages keep their own two texts.
    let session = app.login.as_mut().expect("session");
    session.stage = LoginStage::ExchangingCode(LoginMethod::Browser);
    session.method = LoginMethod::Browser;
    let out = dump(&app, 100, 30);
    assert!(out.contains("exchanging the code for tokens"), "{out}");
    session_stage(&mut app, LoginStage::Verifying);
    let out = dump(&app, 100, 30);
    assert!(out.contains("verifying the minted token"), "{out}");
}

fn session_stage(app: &mut App, stage: crate::tui::app::LoginStage) {
    if let Some(s) = app.login.as_mut() {
        s.stage = stage;
    }
}

/// The console login has one door: `r` alone under the same waiting text, no
/// browser blurb, and a footer that offers no paste.
#[test]
fn the_console_login_modal_keeps_r_alone() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{LoginMethod, LoginSession, LoginStage, Modal, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    app.login = Some(LoginSession {
        name: "qwen".to_string(),
        account: Some(crate::profile::ProfileId::mint().expect("mint an id")),
        generation: 1,
        url: Some("https://account.alibabacloud.com/login".to_string()),
        stage: LoginStage::WaitingBrowser,
        method: LoginMethod::Browser,
        paste: None,
        paste_field: None,
    });
    app.modals.push(Modal::Login);

    let out = dump(&app, 100, 30);
    let stage = row_of(&out, "continue in your browser");
    let r = row_of(&out, "r  open the browser again");
    assert!(stage < r, "the stage line leads the row:\n{out}");
    for absent in ["complete the login", "copy link", "paste code"] {
        assert!(!out.contains(absent), "`{absent}` is not offered:\n{out}");
    }
    assert_eq!(
        footer_of(&out),
        format!(
            "{} logging in 'qwen'   q back",
            super::format::spinner_frame(app.tick_count)
        ),
        "the footer: name + hint, no stage"
    );
}

/// The code field stands in for the `p  paste code` row: the placeholder while
/// empty, the typed text verbatim once there is any (never a mask, never a
/// count), the stage line reading `pasting the code`, the native caret on the
/// value, and a footer of `↵ submit   esc back` with no parenthetical. A field
/// left set after the door closed renders neither the row nor its stage text.
#[test]
fn the_code_field_shows_the_typed_text_and_the_placeholder() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{InputState, LoginMethod, LoginStage, Modal, Tab};
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Setup;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    app.modals.push(Modal::Login);
    let footer = format!(
        "{} logging in 'fresh'   ↵ submit   esc back",
        super::format::spinner_frame(app.tick_count)
    );

    session_field(&mut app, Some(InputState::new("")));
    let out = dump(&app, 80, 24);
    let stage = row_of(&out, "pasting the code");
    let c = row_of(&out, "c  copy link");
    let field = row_of(&out, "✎ code (paste it here)");
    assert!(
        stage < c && c + 1 == field,
        "the field is the third row:\n{out}"
    );
    assert!(
        !out.contains("p  paste code"),
        "the row became the field:\n{out}"
    );
    assert!(!out.contains("PASTE CODE"), "no second modal:\n{out}");
    assert_eq!(footer_of(&out), footer);

    session_field(&mut app, Some(InputState::new("CANARYCODE#CANARYSTATE")));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let out: String = crate::testutil::buffer_rows(term.backend().buffer())
        .into_iter()
        .map(|r| r + "\n")
        .collect();
    let field = row_of(&out, "✎ code CANARYCODE#CANARYSTATE");
    assert!(
        !out.contains("(paste it here)") && !out.contains("•") && !out.contains("chars)"),
        "the typed text, not a placeholder, a mask or a count:\n{out}"
    );
    let caret = term.get_cursor_position().unwrap();
    let field_line = out.lines().nth(field).unwrap_or("");
    let value_col = field_line
        .find("CANARYCODE")
        .map(|i| field_line[..i].chars().count())
        .unwrap_or(usize::MAX);
    assert_eq!(
        (usize::from(caret.x), usize::from(caret.y)),
        (value_col + "CANARYCODE#CANARYSTATE".len(), field),
        "the native caret sits after the typed text on the field row:\n{out}"
    );
    assert_eq!(footer_of(&out), footer);

    // A real `code#state` is a few hundred bytes, wider than an 80-column
    // modal: the value scrolls inside its own row, the tail in view right
    // before the caret, never wrapping onto a row below.
    let long = format!("{}#TAIL", "X".repeat(90));
    session_field(&mut app, Some(InputState::new(&long)));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let out: String = crate::testutil::buffer_rows(term.backend().buffer())
        .into_iter()
        .map(|r| r + "\n")
        .collect();
    let tail_row = out
        .lines()
        .position(|l| l.contains("#TAIL"))
        .expect("the tail renders");
    let head_row = row_of(&out, "✎ code X");
    assert_eq!(
        tail_row, head_row,
        "the value scrolls inside its row:\n{out}"
    );
    let tail_line = out.lines().nth(tail_row).unwrap_or("");
    let tail_end = tail_line
        .find("#TAIL")
        .map(|i| tail_line[..i].chars().count() + "#TAIL".len())
        .unwrap_or(usize::MAX);
    let caret = term.get_cursor_position().unwrap();
    assert_eq!(
        (usize::from(caret.x), usize::from(caret.y)),
        (tail_end, tail_row),
        "the native caret sits on the field row, after the tail:\n{out}"
    );

    session_stage(&mut app, LoginStage::ExchangingCode(LoginMethod::Browser));
    let out = dump(&app, 80, 24);
    for gone in ["✎ code", "CANARY", "pasting the code"] {
        assert!(
            !out.contains(gone),
            "`{gone}` never renders past the door:\n{out}"
        );
    }
    assert!(out.contains("exchanging the code for tokens"), "{out}");
}

fn session_field(app: &mut App, field: Option<crate::tui::app::InputState>) {
    if let Some(s) = app.login.as_mut() {
        s.paste_field = field;
    }
}

// ── the Fallback card's `preferred days` row ─────────────────────────────────

/// The Fallback detail, cursor on the `preferred days` row, ready to dump.
fn preferred_days_app(config: AppConfig) -> App {
    use crate::tui::app::{FALLBACK_ROWS, FallbackFocus, FallbackRow, Tab};
    let mut app = App::new(config);
    app.tab = Tab::Fallback;
    app.fallback_focus = FallbackFocus::Detail;
    app.chain_cursor = 0;
    app.fallback_detail_cursor = FALLBACK_ROWS
        .iter()
        .position(|r| *r == FallbackRow::PreferredDays)
        .expect("the row exists");
    app
}

/// One chain member holding `days`, on the Fallback detail.
fn preferred_days_card(days: Vec<chrono::Weekday>) -> App {
    let mut p = oauth("uwuclxdy", true);
    p.preferred_days = days;
    let app = preferred_days_app(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            fallback_chain: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), oauth_usage(42.0, 18.0));
    app
}

/// Both hint arms, whole footer row: the row's own keys at rest, then the
/// picker's once ⏎ descends, where `←→` walk the chips (no `tabs` claim) and
/// `q` leaves (`q back`). The picker lets `?` through to the help modal, so
/// `? help` rides at every width, the doc floor included; its own groups stop
/// at three, `↵ done` left out since `q back` already names that exit. At
/// phone width the row sheds `↑↓ row` first, so `space toggle`, the one key
/// that picks, survives until the floor.
#[test]
fn fallback_preferred_days_footer_hints() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use ratatui::crossterm::event::KeyCode;
    let mut app = preferred_days_card(Vec::new());

    let out = dump(&app, 120, 30);
    assert_eq!(
        footer_of(&out),
        "← back   space preset   ↵ days   ↑↓ row   a actions   ? help   q back",
        "the row's hints"
    );
    let out = dump(&app, 45, 30);
    assert_eq!(
        footer_of(&out),
        "← back   space preset   ? help   q back",
        "at phone width `a actions` and `↑↓ row` shed before the row's own keys"
    );

    crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
    let footers: Vec<String> = [120, 45, 28]
        .into_iter()
        .map(|w| footer_of(&dump(&app, w, 30)).to_string())
        .collect();
    assert_eq!(
        footers,
        [
            "←→ day   space toggle   ↑↓ row   ? help   q back",
            "←→ day   space toggle   ? help   q back",
            "←→ day   ? help   q back",
        ],
        "the picker's hints at 120, 45 and 28 columns"
    );
}

/// Every editor that owns the keyboard owns `←→` with it, so while one is open
/// the hint bar carries exactly one arrow group, naming that editor's own use
/// of the arrows; the same screen a key before, at rest, carries `←→ tabs`.
/// Whole footer rows, every editor checked before any assertion fires.
#[test]
fn an_editor_owning_the_arrows_names_them_and_drops_the_tab_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::{
        FALLBACK_ROWS, FallbackRow, SeededInput, ServicesFocus, Tab, handle_key,
    };
    use ratatui::crossterm::event::KeyCode;
    const TYPED: &str = "↵ save   ←→ caret   esc revert";

    let card = |row: FallbackRow| {
        let mut app = preferred_days_card(Vec::new());
        app.config().state.spend_budget_switching = true;
        app.fallback_detail_cursor = FALLBACK_ROWS
            .iter()
            .position(|r| *r == row)
            .expect("the row exists");
        app
    };
    let on_tab = |tab: Tab| {
        let mut app = preferred_days_card(Vec::new());
        app.tab = tab;
        app
    };
    let setup = || {
        let mut app = setup_app();
        handle_key(&mut app, key(KeyCode::Enter));
        app
    };
    let press_enter = |app: &mut App| handle_key(app, key(KeyCode::Enter));
    let mut plugin = on_tab(Tab::Services);
    plugin.services.focus = ServicesFocus::Detail;

    type Open = Box<dyn Fn(&mut App)>;
    // A descended editable pane's rest hint is `← back` (its `←` ascends);
    // a top-level screen's is `←→ tabs`. Both carry exactly one arrow group.
    const NAV: &str = "←→ tabs";
    const BACK: &str = "← back";
    let cases: Vec<(&str, App, Open, &str, &str)> = vec![
        (
            "rotate at",
            card(FallbackRow::Threshold),
            Box::new(press_enter),
            BACK,
            TYPED,
        ),
        (
            "weekly at",
            card(FallbackRow::WeeklyAt),
            Box::new(press_enter),
            BACK,
            TYPED,
        ),
        (
            "max spend",
            card(FallbackRow::MaxSpend),
            Box::new(press_enter),
            BACK,
            TYPED,
        ),
        (
            "preferred days",
            card(FallbackRow::PreferredDays),
            Box::new(press_enter),
            BACK,
            "←→ day   space toggle   ↑↓ row   ? help   q back",
        ),
        (
            "refresh",
            on_tab(Tab::Config),
            Box::new(|app| app.refresh_interval_draft = Some(SeededInput::new("60"))),
            NAV,
            TYPED,
        ),
        (
            "context nudge",
            on_tab(Tab::Config),
            Box::new(|app| app.context_nudge_draft = Some(SeededInput::new("300k"))),
            NAV,
            TYPED,
        ),
        (
            "weekly limit",
            on_tab(Tab::Config),
            Box::new(|app| app.weekly_threshold_draft = Some(SeededInput::new("95"))),
            NAV,
            TYPED,
        ),
        (
            "herdr tag refresh",
            plugin,
            Box::new(|app| app.services.herdr_tag_draft = Some(SeededInput::new("5"))),
            BACK,
            TYPED,
        ),
        ("setup name", setup(), Box::new(press_enter), BACK, TYPED),
    ];

    let mut wrong = Vec::new();
    for (label, mut app, open, rest_want, want) in cases {
        let rest = footer_of(&dump(&app, 120, 30)).to_string();
        let nav_arrows = usize::from(rest_want == NAV);
        if !rest.starts_with(rest_want) || rest.matches("←→").count() != nav_arrows {
            wrong.push(format!("[{label}] at rest: {rest:?}"));
        }
        open(&mut app);
        let editing = footer_of(&dump(&app, 120, 30)).to_string();
        if editing != want {
            wrong.push(format!("[{label}] editing: {editing:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "footers:\n{}", wrong.join("\n"));
}

/// One account, `acct`, on the Setup tab's account list.
fn setup_app() -> App {
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("acct")],
            ..AppState::default()
        },
        profiles: vec![crate::testutil::blank_profile(&ProfileName::from("acct"))],
    });
    app.tab = crate::tui::app::Tab::Setup;
    app
}

/// A modal owns every key, so `←`/`→` never switch the tab under one and the
/// hint bar never reads `←→ tabs` while it is open: the help sheet, a confirm
/// (whose footer names `←→ pick` for its choice) and a name prompt (whose
/// footer names `←→ caret` for its text). Every modal checked before any
/// assertion fires.
#[test]
fn a_modal_owns_the_arrows_so_the_footer_drops_the_tab_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::{InputState, Modal, NamePromptAction, NamePromptForm, Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;

    type Open = Box<dyn Fn(&mut App)>;
    let cases: Vec<(&str, Open)> = vec![
        (
            "help",
            Box::new(|app| handle_key(app, key(KeyCode::Char('?')))),
        ),
        (
            "rotate-all confirm",
            Box::new(|app| handle_key(app, key(KeyCode::Char('t')))),
        ),
        (
            "name prompt",
            Box::new(|app| {
                app.modals.push(Modal::NamePrompt(NamePromptForm {
                    input: InputState::new("ab"),
                    action: NamePromptAction::DuplicateProfile("acct".into()),
                }))
            }),
        ),
    ];
    let mut wrong = Vec::new();
    for (label, open) in cases {
        let mut app = setup_app();
        let rest = footer_of(&dump(&app, 120, 30)).to_string();
        if !rest.starts_with("←→ tabs") {
            wrong.push(format!("[{label}] at rest: {rest:?}"));
        }
        open(&mut app);
        if app.modals.is_empty() {
            wrong.push(format!("[{label}] opened no modal"));
            continue;
        }
        let under = footer_of(&dump(&app, 120, 30)).to_string();
        if under.contains("←→ tabs") {
            wrong.push(format!("[{label}] under the modal: {under:?}"));
        }
        handle_key(&mut app, key(KeyCode::Right));
        if app.tab != Tab::Setup {
            wrong.push(format!("[{label}] → switched the tab to {:?}", app.tab));
        }
    }
    assert!(wrong.is_empty(), "footers:\n{}", wrong.join("\n"));
}

/// With a login in flight and an editor open, esc goes to the editor, so the
/// login line's trailing hint is the editor's own row, whose `esc revert` names
/// the field rather than the login, and esc leaves the login running; with no
/// editor the same line offers the login's `esc cancel` and the global `? help`
/// (`?` falls past the login to the help arm), and esc cancels it.
#[test]
fn the_login_line_names_the_keys_an_open_editor_takes_first() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::{SeededInput, Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Config;
    let (session, _rx) = paste_session();
    app.login = Some(session);
    let spinner = super::format::spinner_frame(app.tick_count);

    app.refresh_interval_draft = Some(SeededInput::new("60"));
    assert_eq!(
        footer_of(&dump(&app, 100, 30)),
        format!("{spinner} logging in 'fresh'   ↵ save   ←→ caret   esc revert"),
        "the field's own keys"
    );
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(
        app.refresh_interval_draft.is_none() && app.login.is_some(),
        "esc closed the field and left the login running"
    );

    assert_eq!(
        footer_of(&dump(&app, 100, 30)),
        format!("{spinner} logging in 'fresh'   esc cancel   ? help"),
        "no editor: the login's own cancel"
    );
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(app.login.is_none(), "esc cancelled the login");
}

/// Every login row shape keeps its exit key whole from 35 columns up, and at
/// every width 34..=52 the row renders inside the footer inset, a rendered `?`
/// is always the whole `? help` group, and the account name stays inside its
/// budget (the row width minus the inset, the `logging in ''` envelope and the
/// shape's root essentials). The byte rows below are hand-derived from those
/// rules and pinned at the width where each shape's kept set changes: the
/// width a shed pair (`↵ save`, 44) or `? help` (43-46, the pickers 49/51)
/// first fits. The residual the invariants allow: the two day-picker rows end
/// `q bac` at exactly 34 — envelope (15) + `←→ day` + `q back` (18) is 33
/// cells in a 32-cell footer row (1-cell inset each side), identical bytes
/// before the derived pair existed; closing it needs the envelope copy itself
/// to yield.
#[test]
fn the_login_rows_keep_their_exit_keys_from_35_up_and_the_picker_clip_at_34() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::Profile;
    use crate::testutil::key;
    use crate::tui::app::{
        CodexLoginSession, LoginMethod, LoginSession, LoginStage, SeededInput, Tab, handle_key,
    };
    use ratatui::crossterm::event::KeyCode;

    let deepseek = |login: Option<LoginSession>, codex: Option<CodexLoginSession>| -> App {
        let profiles = vec![
            Profile::new(
                "D1".to_string(),
                Some("https://api.deepseek.com/anthropic".to_string()),
                None,
            ),
            Profile::new(
                "D2".to_string(),
                Some("https://api.deepseek.com/anthropic".to_string()),
                None,
            ),
        ];
        let mut app = App::new(AppConfig {
            state: AppState {
                profiles: profiles.iter().map(|p| p.name.clone()).collect(),
                ..AppState::default()
            },
            profiles,
        });
        app.login = login;
        app.codex_login = codex;
        app
    };
    let claude = || {
        Some(LoginSession {
            name: "fresh".into(),
            account: Some(crate::profile::ProfileId::mint().expect("mint an id")),
            generation: 0,
            url: None,
            stage: LoginStage::WaitingBrowser,
            method: LoginMethod::Browser,
            paste: None,
            paste_field: None,
        })
    };
    let codex = || {
        Some(CodexLoginSession {
            name: "cdx-one".into(),
            generation: 0,
            url: None,
            cancel: crate::codex_login::LoginCancel::new(),
            is_new: false,
        })
    };
    let shapes: Vec<(&str, App)> = vec![
        ("claude field", {
            let mut app = App::new(AppConfig {
                state: AppState::default(),
                profiles: vec![],
            });
            app.tab = Tab::Config;
            app.login = claude();
            app.refresh_interval_draft = Some(SeededInput::new("60"));
            app
        }),
        ("claude picker", {
            let mut app = preferred_days_card(Vec::new());
            app.login = claude();
            handle_key(&mut app, key(KeyCode::Enter));
            app
        }),
        ("claude rebind", deepseek(claude(), None)),
        ("claude none", {
            let mut app = App::new(AppConfig {
                state: AppState::default(),
                profiles: vec![],
            });
            app.login = claude();
            app
        }),
        ("codex picker", {
            let mut app = preferred_days_card(Vec::new());
            app.codex_login = codex();
            handle_key(&mut app, key(KeyCode::Enter));
            app
        }),
        ("codex rebind", deepseek(None, codex())),
        ("codex none", {
            let mut app = App::new(AppConfig {
                state: AppState::default(),
                profiles: vec![],
            });
            app.codex_login = codex();
            app
        }),
    ];
    let row = |shapes: &[(&str, App)], label: &str, w: u16| -> String {
        let app = &shapes
            .iter()
            .find(|(name, _)| *name == label)
            .expect("shape exists")
            .1;
        footer_of(&dump(app, w, 30)).to_string()
    };
    // The invariants, swept at every width per shape. Nothing renders past the
    // footer inset, the exit pair renders whole (the two 34-column day-picker
    // rows excepted, the residual named above; the collapsed rows append
    // `? help` after it, so this is a whole-group check, not a tail check), a
    // rendered `?` is the whole `? help` group, and the name never exceeds its
    // budget — the constants (inset 2, envelope 18, the essentials below) are
    // the hand side of the hand-derived byte rows that follow.
    for (label, _) in &shapes {
        let (exit, essentials) = match *label {
            "claude field" => ("esc revert", 10),
            "claude rebind" | "codex rebind" => ("q not now", 9),
            "claude picker" | "codex picker" => ("q back", 15),
            _ => ("esc cancel", 10),
        };
        for w in 34u16..=52 {
            let rendered = row(&shapes, label, w);
            assert!(
                rendered.chars().count() <= (w - 2) as usize,
                "{label} at {w} renders {rendered:?} past the footer inset"
            );
            if !(w == 34 && label.contains("picker")) {
                assert!(
                    rendered.contains(exit),
                    "{label} at {w} loses its exit key: {rendered:?}"
                );
            }
            if rendered.contains('?') {
                assert!(
                    rendered.contains("? help"),
                    "{label} at {w} clips the help pair: {rendered:?}"
                );
            }
            let budget = (w as usize)
                .saturating_sub(2)
                .saturating_sub(18)
                .saturating_sub(essentials);
            let name = rendered
                .split("logging in '")
                .nth(1)
                .map(|rest| rest.split('\'').next().unwrap_or_default())
                .unwrap_or_default();
            assert!(
                name.chars().count() <= budget,
                "{label} at {w} renders the name {name:?} over its {budget}-cell budget"
            );
        }
    }

    // Hand-derived rows, each from the rules in the doc comment:
    //   claude field 34: name budget 32-18-10 = 4 -> 'fre…' (4 cells); the row
    //     is the 19-cell envelope + `esc revert` (13) = 32.
    //   claude picker 49: name 47-18-15 = 14 -> 'fresh'; the shed budget
    //     47-23 = 24 holds `←→ day   ? help   q back` (24) exactly.
    //   claude rebind 43: name 41-18-9 = 14 -> 'fresh'; the shed budget 18
    //     holds `? help   q not now` (18) exactly.
    //   codex none 46: name 44-18-10 = 16 -> 'cdx-one'; the shed budget 19
    //     holds `esc cancel   ? help` (19) exactly.
    //   picker 34 (both lines): name budget 32-18-15 -> 0; the shed budget 14
    //     sits one cell under the essentials' 15, so `q back` clips its tail.
    for (label, w, expected) in [
        ("claude field", 34, "⠋ logging in 'fre…'   esc revert"),
        (
            "claude field",
            44,
            "⠋ logging in 'fresh'   ↵ save   esc revert",
        ),
        ("claude picker", 34, "⠋ logging in ''   ←→ day   q bac"),
        ("claude picker", 35, "⠋ logging in ''   ←→ day   q back"),
        (
            "claude picker",
            40,
            "⠋ logging in 'fresh'   ←→ day   q back",
        ),
        (
            "claude picker",
            49,
            "⠋ logging in 'fresh'   ←→ day   ? help   q back",
        ),
        ("claude rebind", 34, "⠋ logging in 'fresh'   q not now"),
        (
            "claude rebind",
            43,
            "⠋ logging in 'fresh'   ? help   q not now",
        ),
        ("claude none", 34, "⠋ logging in 'fre…'   esc cancel"),
        (
            "claude none",
            44,
            "⠋ logging in 'fresh'   esc cancel   ? help",
        ),
        ("codex picker", 34, "⠋ logging in ''   ←→ day   q bac"),
        (
            "codex picker",
            45,
            "⠋ logging in 'cdx-one'   ←→ day   q back",
        ),
        (
            "codex picker",
            51,
            "⠋ logging in 'cdx-one'   ←→ day   ? help   q back",
        ),
        ("codex rebind", 34, "⠋ logging in 'cdx-…'   q not now"),
        (
            "codex rebind",
            45,
            "⠋ logging in 'cdx-one'   ? help   q not now",
        ),
        ("codex none", 34, "⠋ logging in 'cdx…'   esc cancel"),
        (
            "codex none",
            46,
            "⠋ logging in 'cdx-one'   esc cancel   ? help",
        ),
    ] {
        assert_eq!(row(&shapes, label, w), expected, "{label} at {w}");
    }
}

/// A narrow login line sheds an open editor's hints the way the plain footer
/// sheds its row, rightmost non-essential first, so the editor's exit hint
/// stays whole beside `logging in '<name>'` at 45 columns: a typed field sheds
/// its caret keys and keeps `↵ save`, the day picker keeps its `←→ day` and
/// `q back` while the derived `? help` retires — the row cannot hold it beside
/// the whole name, and the name yields to the root essentials, never to the
/// pair.
#[test]
fn a_narrow_login_line_keeps_the_open_editors_exit_hint() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::{SeededInput, Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;

    let mut field = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    field.tab = Tab::Config;
    let (session, _field_rx) = paste_session();
    field.login = Some(session);
    field.refresh_interval_draft = Some(SeededInput::new("60"));
    let spinner = super::format::spinner_frame(field.tick_count);

    let mut picker = preferred_days_card(Vec::new());
    let (session, _picker_rx) = paste_session();
    picker.login = Some(session);
    handle_key(&mut picker, key(KeyCode::Enter));

    assert_eq!(
        [
            footer_of(&dump(&field, 45, 30)).to_string(),
            footer_of(&dump(&picker, 45, 30)).to_string(),
        ],
        [
            format!("{spinner} logging in 'fresh'   ↵ save   esc revert"),
            format!("{spinner} logging in 'fresh'   ←→ day   q back"),
        ],
        "[typed field, day picker] at 45"
    );
}

/// Esc keeps a typed value on the `+ new` form, so its field's footer reads
/// `esc done`, and ⏎ there only ends the field (the form saves whole from its
/// `create account` row), so it reads `↵ done` too; an existing account's
/// field saves on ⏎ and reverts on esc: `↵ save`, `esc revert`. Both rows
/// whole, and the kept value checked.
#[test]
fn the_new_account_form_labels_esc_done_and_keeps_the_typed_value() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use crate::tui::app::handle_key;
    use ratatui::crossterm::event::KeyCode;
    let mut app = setup_app();

    handle_key(&mut app, key(KeyCode::Enter));
    handle_key(&mut app, key(KeyCode::Enter));
    assert_eq!(
        footer_of(&dump(&app, 120, 30)),
        "↵ save   ←→ caret   esc revert",
        "an existing account's `name` field"
    );
    handle_key(&mut app, key(KeyCode::Esc));

    handle_key(&mut app, key(KeyCode::Char('n')));
    handle_key(&mut app, key(KeyCode::Down)); // off the `type` row
    handle_key(&mut app, key(KeyCode::Enter));
    assert_eq!(
        footer_of(&dump(&app, 120, 30)),
        "↵ done   ←→ caret   esc done",
        "the `+ new` form's `name` field"
    );
    for c in ['a', 'b'] {
        handle_key(&mut app, key(KeyCode::Char(c)));
    }
    handle_key(&mut app, key(KeyCode::Esc));
    assert_eq!(
        app.config_draft.as_ref().map(|d| d.name.value.as_str()),
        Some("ab"),
        "esc kept the typed name"
    );
}

/// A hand-written list keeps its own spelling: rendering the card and moving the
/// cursor across the row (`↓` then `↑` through `handle_key`) must not settle the
/// file into canonical order.
#[test]
fn a_hand_written_day_list_renders_without_rewriting_its_file() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::profile::ProfileName;
    use crate::testutil::key;
    use ratatui::crossterm::event::KeyCode;
    let name = ProfileName::from("uwuclxdy");
    let path = crate::profile::profile_subpath(&name, "config.toml").expect("config path");

    // Seeded the way an operator would write it: the weekends the other way round.
    let mut seeded = oauth("uwuclxdy", true);
    seeded.preferred_days = vec![chrono::Weekday::Sun, chrono::Weekday::Sat];
    crate::profile::save_profile(&seeded).expect("seed the hand-written list");
    let before = std::fs::read(&path).expect("read the seeded file");
    assert!(
        String::from_utf8_lossy(&before).contains(r#"preferred_days = ["sun", "sat"]"#),
        "precondition: the file keeps the written order: {}",
        String::from_utf8_lossy(&before)
    );

    // Loaded back from that file, then rendered with the cursor on the row and
    // off it again.
    let loaded = crate::profile::load_profile(&name).expect("load the member");
    let mut app = preferred_days_app(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            fallback_chain: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![loaded],
    });
    assert_eq!(
        app.config()
            .find(&name)
            .expect("the member")
            .preferred_days
            .clone(),
        vec![chrono::Weekday::Sun, chrono::Weekday::Sat],
        "precondition: the loader kept the written order"
    );

    let row = app.fallback_detail_cursor;
    let on_row = dump(&app, 120, 30);
    assert!(
        on_row.contains("preferred days  never  weekdays  [weekends]  every day"),
        "the unordered list reads as the `weekends` rung:\n{on_row}"
    );
    crate::tui::app::handle_key(&mut app, key(KeyCode::Down));
    assert_eq!(app.fallback_detail_cursor, row + 1, "↓ left the row");
    let _ = dump(&app, 120, 30);
    crate::tui::app::handle_key(&mut app, key(KeyCode::Up));
    assert_eq!(app.fallback_detail_cursor, row, "↑ came back to it");
    let _ = dump(&app, 120, 30);

    assert_eq!(
        std::fs::read(&path).expect("read back"),
        before,
        "rendering the card and moving across the row wrote nothing"
    );
}

/// The first card row carrying `key` and the `n - 1` lines under it, cut to the
/// detail pane's inner columns (the row opens `lead` cells before its key; the
/// pane's right padding and border are the frame's last two columns), right
/// edge trimmed.
fn detail_block(out: &str, key: &str, lead: usize, n: usize) -> Vec<String> {
    let rows: Vec<Vec<char>> = out.lines().map(|l| l.chars().collect()).collect();
    let key: Vec<char> = key.chars().collect();
    let (at, col) = rows
        .iter()
        .enumerate()
        .find_map(|(i, r)| r.windows(key.len()).position(|w| w == key).map(|c| (i, c)))
        .expect("the key's row renders");
    let (start, end) = (col - lead, rows[at].len() - 2);
    rows[at..at + n]
        .iter()
        .map(|r| {
            r[start..end]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

/// A picker row that overruns its pane breaks BETWEEN chips onto continuation
/// lines whose marks line up under the first line's, so every day is on screen
/// exactly once at the side-by-side widths that used to clip it (60-68) and at
/// the stacked phone width (45).
#[test]
fn the_day_picker_wraps_between_chips_at_every_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use ratatui::crossterm::event::KeyCode;
    let two_a_line: &[&str] = &[
        "✎ preferred days ❯[ ]mon   [ ]tue",
        "                  [ ]wed   [ ]thu",
        "                  [ ]fri   [x]sat",
        "                  [x]sun",
    ];
    let three_a_line: &[&str] = &[
        "✎ preferred days ❯[ ]mon   [ ]tue   [ ]wed",
        "                  [ ]thu   [ ]fri   [x]sat",
        "                  [x]sun",
    ];
    // The last case is a pane only 12 rows tall: the card scrolls the picker's
    // continuation lines and its hint into view along with its first line.
    for (w, h, want) in [
        (60, 40, two_a_line),
        (64, 40, two_a_line),
        (68, 40, three_a_line),
        (45, 40, two_a_line),
        (60, 18, two_a_line),
    ] {
        let mut app = preferred_days_card(vec![chrono::Weekday::Sat, chrono::Weekday::Sun]);
        crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
        let block = detail_block(&dump(&app, w, h), "preferred days", 2, want.len() + 1);
        assert_eq!(block[..want.len()], want[..], "{w}x{h}");
        assert!(
            block[want.len()].starts_with(" └ "),
            "{w}x{h}: the picker's hint follows its last line, got {:?}",
            block[want.len()]
        );
        let chips = block[..want.len()].join("\n");
        for day in ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] {
            assert_eq!(chips.matches(day).count(), 1, "{w}x{h}: `{day}` once");
        }
    }
}

/// A picker taller than the pane keeps the caret's own line on screen: seeded
/// on Monday the label line shows, and walked to Sunday the last line does.
#[test]
fn a_picker_taller_than_the_pane_keeps_its_caret_in_view() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use ratatui::crossterm::event::KeyCode;
    for (w, h) in [(35, 18), (30, 16), (28, 12)] {
        let mut app = preferred_days_card(vec![chrono::Weekday::Sat, chrono::Weekday::Sun]);
        crate::tui::app::handle_key(&mut app, key(KeyCode::Enter));
        let out = dump(&app, w, h);
        assert_eq!(
            out.lines()
                .filter(|l| l.contains("✎ preferred days ❯[ ]mon"))
                .count(),
            1,
            "{w}x{h}: the caret's first line is on screen:\n{out}"
        );
        crate::tui::app::handle_key(&mut app, key(KeyCode::Left));
        let out = dump(&app, w, h);
        assert_eq!(
            out.lines().filter(|l| l.contains("❯[x]sun")).count(),
            1,
            "{w}x{h}: the caret on Sunday is on screen:\n{out}"
        );
    }
}

/// The screen column where `key`'s value opens, on the first row carrying
/// `key` followed by the key gutter.
fn value_column(out: &str, key: &str) -> usize {
    let key: Vec<char> = key.chars().collect();
    out.lines()
        .find_map(|l| {
            let row: Vec<char> = l.chars().collect();
            let after = row.windows(key.len()).position(|w| w == key)? + key.len();
            let gap = row[after..].iter().take_while(|c| **c == ' ').count();
            (gap >= 2).then_some(after + gap)
        })
        .expect("the key renders with its value")
}

/// The Setup account card and the Fallback member card open their value
/// columns at the same screen column, so the values hold still across a tab
/// switch.
#[test]
fn the_setup_and_fallback_cards_open_their_values_on_one_column() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = preferred_days_card(Vec::new());
    let fallback = value_column(&dump(&app, 120, 30), "rotate at");
    app.tab = crate::tui::app::Tab::Setup;
    let setup = value_column(&dump(&app, 120, 30), "name");
    assert_eq!(setup, fallback);
}

/// The `5h usage` row gives its gauge only what the key column and the figure
/// leave, so the figure reads whole at the narrow side-by-side width (60) and
/// the stacked phone width (45) as well as on a desktop pane.
#[test]
fn the_five_hour_gauge_shrinks_so_its_figure_reads_whole() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = preferred_days_card(Vec::new());
    for (w, gauge) in [
        (45, "██████░░░░░░│░░"),
        (60, "████░░░░│░"),
        (120, "█████████░░░░░░░░░│░░░"),
    ] {
        assert_eq!(
            detail_block(&dump(&app, w, 40), "5h usage", 0, 2),
            vec![
                format!("5h usage        {gauge}  42% used"),
                "                38% until rotate".to_string(),
            ],
            "width {w}"
        );
    }
}

/// A custom day list at rest trails the preset run, whole on the run's line
/// when it fits and on a fresh line when it does not, and breaks between days,
/// never inside one, only where a line cannot hold it; every line past the
/// first indents to the value column, the open picker's break rule. Every day
/// is on screen once at every width a side-by-side or stacked pane takes.
#[test]
fn a_custom_day_list_at_rest_wraps_between_days() {
    let _home = crate::testutil::HomeSandbox::new();
    use chrono::Weekday::*;
    let five = vec![Mon, Tue, Wed, Thu, Sat];
    let six = vec![Mon, Tue, Wed, Thu, Fri, Sat];
    let key = "❯ preferred days  ";
    let cont = " ".repeat(18);
    let cases: [(&Vec<chrono::Weekday>, u16, Vec<String>); 4] = [
        (
            &five,
            120,
            vec![format!(
                "{key}never  weekdays  weekends  every day  mon, tue, wed, thu, sat"
            )],
        ),
        (
            &six,
            120,
            vec![
                format!("{key}never  weekdays  weekends  every day"),
                format!("{cont}mon, tue, wed, thu, fri, sat"),
            ],
        ),
        (
            &six,
            60,
            vec![
                format!("{key}never  weekdays"),
                format!("{cont}weekends"),
                format!("{cont}every day"),
                format!("{cont}mon, tue, wed,"),
                format!("{cont}thu, fri, sat"),
            ],
        ),
        (
            &six,
            45,
            vec![
                format!("{key}never  weekdays"),
                format!("{cont}weekends  every day"),
                format!("{cont}mon, tue, wed, thu,"),
                format!("{cont}fri, sat"),
            ],
        ),
    ];
    for (days, w, want) in cases {
        let app = preferred_days_card(days.clone());
        let block = detail_block(&dump(&app, w, 40), "preferred days", 2, want.len() + 1);
        assert_eq!(block[..want.len()], want[..], "{} days at {w}", days.len());
        assert!(
            block[want.len()].starts_with(" └ "),
            "{} days at {w}: the row's hint follows its last line, got {:?}",
            days.len(),
            block[want.len()]
        );
        let row = block[..want.len()].join("\n");
        for day in ["mon", "tue", "wed", "thu", "sat"] {
            assert_eq!(
                row.matches(day).count(),
                1,
                "{} days at {w}: `{day}` once",
                days.len()
            );
        }
    }
}

/// The `preferred days` row at rest is the house cycle row: the whole preset
/// run, the held rung bracketed only while the row holds the cursor, a custom
/// list trailing the run. Pinned whole at a desktop width and at the 28-column
/// floor, where the value column cannot hold the widest chip, so the run drops
/// under its key instead of clipping a preset. At 31 and 32 columns the bare
/// `every day` fits the value column but its bracketed form does not: the
/// widest chip is measured with its brackets, so both rows stack alike,
/// focused or not, and `[every day]` reads whole. The line after each pin
/// shows the row ends where the pin does: its hint under a focused row, the
/// next row under a blurred one.
#[test]
fn the_preferred_days_row_at_rest_is_the_preset_run() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::FallbackFocus;
    use chrono::Weekday::*;
    let weekends = vec![Sat, Sun];
    let custom = vec![Mon, Wed, Fri];
    let every_day = crate::tui::app::WEEKDAYS_ALL.to_vec();
    let every_day_focused: &[&str] = &[
        "❯ preferred days",
        "  never  weekdays  weekends",
        "  [every day]",
    ];
    let every_day_blurred: &[&str] = &[
        "  preferred days",
        "  never  weekdays  weekends",
        "  every day",
    ];
    let cases: [(&Vec<chrono::Weekday>, u16, bool, &[&str]); 12] = [
        (&every_day, 31, true, every_day_focused),
        (&every_day, 31, false, every_day_blurred),
        (&every_day, 32, true, every_day_focused),
        (&every_day, 32, false, every_day_blurred),
        (
            &weekends,
            120,
            true,
            &["❯ preferred days  never  weekdays  [weekends]  every day"],
        ),
        (
            &weekends,
            120,
            false,
            &["  preferred days  never  weekdays  weekends  every day"],
        ),
        (
            &custom,
            120,
            true,
            &["❯ preferred days  never  weekdays  weekends  every day  mon, wed, fri"],
        ),
        (
            &custom,
            120,
            false,
            &["  preferred days  never  weekdays  weekends  every day  mon, wed, fri"],
        ),
        (
            &weekends,
            28,
            true,
            &[
                "❯ preferred days",
                "  never  weekdays",
                "  [weekends]  every day",
            ],
        ),
        (
            &weekends,
            28,
            false,
            &[
                "  preferred days",
                "  never  weekdays",
                "  weekends  every day",
            ],
        ),
        (
            &custom,
            28,
            true,
            &[
                "❯ preferred days",
                "  never  weekdays",
                "  weekends  every day",
                "  mon, wed, fri",
            ],
        ),
        (
            &custom,
            28,
            false,
            &[
                "  preferred days",
                "  never  weekdays",
                "  weekends  every day",
                "  mon, wed, fri",
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (days, w, focused, want) in cases {
        let mut app = preferred_days_card(days.clone());
        if !focused {
            app.fallback_focus = FallbackFocus::Chain;
        }
        let block = detail_block(&dump(&app, w, 40), "preferred days", 2, want.len() + 1);
        let next = if focused { " └ " } else { "  max spend" };
        if block[..want.len()] != want[..] || !block[want.len()].starts_with(next) {
            wrong.push(format!(
                "{days:?} at {w}, focused {focused}:\n{}",
                block.join("\n")
            ));
        }
    }
    assert!(wrong.is_empty(), "rows:\n{}", wrong.join("\n\n"));

    // At the floor every preset reads whole, whichever one the row holds.
    for (days, held) in [
        (Vec::new(), "[never]"),
        (vec![Mon, Tue, Wed, Thu, Fri], "[weekdays]"),
        (weekends.clone(), "[weekends]"),
        (crate::tui::app::WEEKDAYS_ALL.to_vec(), "[every day]"),
    ] {
        let app = preferred_days_card(days);
        let block = detail_block(&dump(&app, 28, 40), "preferred days", 2, 3).join("\n");
        for chip in [held, "never", "weekdays", "weekends", "every day"] {
            assert_eq!(
                block.matches(chip).count(),
                1,
                "`{chip}` reads whole once while the row holds {held}:\n{block}"
            );
        }
    }
}

/// Stepping past a custom list keeps it on the row while the card stays open:
/// the cycle comes back to it, so it stays in view after the run, in the
/// unselected options' TEXT_FAINT, while the rung it stepped onto takes the
/// ACCENT, `never` included.
#[test]
fn a_stepped_past_custom_list_stays_on_the_row_as_a_faint_stop() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::testutil::key;
    use chrono::Weekday::{Fri, Wed};
    use ratatui::crossterm::event::KeyCode;
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = preferred_days_card(vec![Wed, Fri]);
    // The row's save reads the member off disk and confirms its roster entry.
    let member = app.config().profiles[0].clone();
    crate::profile::save_profile(&member).expect("save the member");
    crate::testutil::register_names(&["uwuclxdy"]);
    crate::tui::app::handle_key(&mut app, key(KeyCode::Char(' ')));
    assert!(
        app.toasts.is_empty(),
        "precondition: the step saved, got {:?}",
        app.toasts.iter().map(|t| &t.body).collect::<Vec<_>>()
    );

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows = crate::testutil::buffer_rows(&buf);
    let out: String = rows.iter().map(|r| format!("{r}\n")).collect();
    assert_eq!(
        detail_block(&out, "preferred days", 2, 1),
        ["❯ preferred days  [never]  weekdays  weekends  every day  wed, fri"],
        "the stepped-past list stays on the row"
    );
    let y = rows
        .iter()
        .position(|r| r.contains("preferred days"))
        .expect("the row");
    let row: Vec<char> = rows[y].chars().collect();
    let x_of = |needle: &str| -> u16 {
        let needle: Vec<char> = needle.chars().collect();
        let x = row
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("the chip renders");
        u16::try_from(x).expect("fits the buffer")
    };
    let y = u16::try_from(y).expect("fits the buffer");
    let fg = |x: u16| buf[(x, y)].fg;
    assert_eq!(
        fg(x_of("never")),
        crate::tui::theme::accent_color(),
        "the held `never` is ACCENT"
    );
    for stop in ["wed,", "fri"] {
        assert_eq!(
            fg(x_of(stop)),
            crate::tui::theme::text_faint_color(),
            "the stepped-past `{stop}` is TEXT_FAINT"
        );
    }
}

/// The rows of the bordered box whose top border carries `title`, cut to the
/// box's inner columns (inside the border and its 1-cell padding), and each
/// row's right padding cell, where the overflow scrollbar lives.
fn boxed_rows(out: &str, title: &str) -> (Vec<String>, Vec<char>) {
    let rows: Vec<Vec<char>> = out.lines().map(|l| l.chars().collect()).collect();
    let (top, left) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            let text: String = r.iter().collect();
            let at = text[..text.find(title)?].chars().count();
            let x = r[..at].iter().rposition(|c| *c == '╭')?;
            Some((y, x))
        })
        .unwrap_or_else(|| panic!("the `{title}` box renders:\n{out}"));
    let right = rows[top][left..]
        .iter()
        .position(|c| *c == '╮')
        .map(|i| left + i)
        .expect("the box's top-right corner");
    let bottom = (top + 1..rows.len())
        .find(|y| rows[*y][left] == '╰')
        .expect("the box's bottom border");
    let inner = rows[top + 1..bottom]
        .iter()
        .map(|r| {
            r[left + 2..right - 1]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    let pad = rows[top + 1..bottom].iter().map(|r| r[right - 1]).collect();
    (inner, pad)
}

/// The `+ add` picker's view follows its cursor: with more candidates than the
/// pane holds, the one under the cursor and the day list it carries stay on
/// screen, and the overflow draws the scrollbar in the pane's right padding,
/// its thumb at the bottom of the track.
#[test]
fn the_add_picker_follows_its_cursor_and_draws_its_scrollbar() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{FallbackFocus, Tab};
    let mut profiles = vec![oauth("a", false)];
    for i in 1..=12 {
        profiles.push(oauth(&format!("c{i:02}"), false));
    }
    profiles[12].preferred_days = vec![chrono::Weekday::Sat, chrono::Weekday::Sun];
    let names = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: names,
            fallback_chain: vec!["a".into()],
            ..AppState::default()
        },
        profiles,
    });
    app.tab = Tab::Fallback;
    app.chain_cursor = 1;
    app.fallback_focus = FallbackFocus::Detail;
    app.fallback_detail_cursor = 11;

    let out = dump(&app, 80, 20);
    let (inner, pad) = boxed_rows(&out, "ADD TO CHAIN");
    assert_eq!(
        inner[inner.len() - 2..],
        ["❯ c12", " └ brings back its preferred days: weekends"],
        "the cursor's candidate and its note close the view:\n{out}"
    );
    assert!(
        pad.iter().all(|c| matches!(c, '┊' | '┃'))
            && pad.contains(&'┊')
            && pad.last() == Some(&'┃'),
        "the scrollbar fills the padding column, thumb at the bottom: {pad:?}\n{out}"
    );
}

/// The member card keeps its own scroll rule (the cursored row and its hint in
/// view) and shows its overflow like every other form pane: the scrollbar in
/// the right padding column.
#[test]
fn an_overflowing_member_card_draws_its_scrollbar() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = preferred_days_card(Vec::new());
    app.fallback_detail_cursor = crate::tui::app::FALLBACK_ROWS.len() - 1;

    let out = dump(&app, 45, 18);
    let (inner, pad) = boxed_rows(&out, "uwuclxdy ");
    assert!(
        inner.iter().any(|r| r.starts_with("❯ remove")),
        "the cursored row is in view:\n{out}"
    );
    assert!(
        pad.iter().all(|c| matches!(c, '┊' | '┃')) && pad.contains(&'┃'),
        "the card's overflow draws the scrollbar: {pad:?}\n{out}"
    );
}

/// The `└` hint that opens after the rows in `inner`, its wrapped lines joined
/// back into the one sentence it renders; `None` when no hint is on screen.
fn hint_on_screen(inner: &[String]) -> Option<String> {
    let mut hint = inner
        .iter()
        .skip_while(|r| !r.starts_with(" └ "))
        .take_while(|r| r.starts_with(" └ ") || r.starts_with("   "));
    let first = hint.next()?.strip_prefix(" └ ")?.to_string();
    Some(hint.fold(first, |acc, r| format!("{acc} {}", r.trim_start())))
}

/// Every at-rest arm of the `preferred days` hint ends on `↵ picks days one by
/// one`, the one place a narrow pane names the picker's key, so the card
/// scrolls the row's whole hint into view however far the pane wraps it: at
/// the 28-column floor and at phone width, on an ordinary 24-row terminal,
/// each arm reads whole, tail included.
#[test]
fn the_preferred_days_hint_reads_whole_on_a_narrow_card() {
    let _home = crate::testutil::HomeSandbox::new();
    use chrono::Weekday::{Fri, Sat, Sun};
    let member = |name: &str, days: Vec<chrono::Weekday>, disabled: bool| {
        let mut p = oauth(name, false);
        p.preferred_days = days;
        p.disabled = disabled;
        p
    };
    let card = |profiles: Vec<Profile>, active: Option<&str>| {
        let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
        preferred_days_app(AppConfig {
            state: AppState {
                active_profile: active.map(Into::into),
                profiles: names.clone(),
                fallback_chain: names,
                ..AppState::default()
            },
            profiles,
        })
    };
    const TAIL: &str = " · ↵ picks days one by one";
    let cases = [
        (
            "no list",
            card(
                vec![member("uwuclxdy", Vec::new(), false)],
                Some("uwuclxdy"),
            ),
            format!("work returns to this account on the days set here{TAIL}"),
        ),
        (
            "a day another list shares",
            card(
                vec![
                    member("uwuclxdy", vec![Sat, Sun], false),
                    member("b", vec![Fri, Sat], false),
                ],
                Some("uwuclxdy"),
            ),
            format!(
                "another list also names sat: work returns to whichever account reads clear \
                 first{TAIL}"
            ),
        ),
        (
            "a disabled account",
            card(vec![member("uwuclxdy", vec![Sat], true)], None),
            format!("a day list here would claim nothing: the account is disabled{TAIL}"),
        ),
    ];
    let mut wrong = Vec::new();
    for (arm, app, want) in &cases {
        for (w, h) in [(28, 24), (45, 24)] {
            let out = dump(app, w, h);
            let (inner, _) = boxed_rows(&out, "uwuclxdy ");
            let got = hint_on_screen(&inner);
            if got.as_deref() != Some(want.as_str()) {
                wrong.push(format!("[{arm}] at {w}x{h}: {got:?}\n{out}"));
            }
        }
    }
    assert!(wrong.is_empty(), "hints:\n{}", wrong.join("\n"));
}

/// A candidate mid-list keeps its whole note on screen, not only its own line:
/// the view holds the note as part of the cursor's block. At 28 columns the
/// blocker note wraps to four lines, past the two rows of context the scroll
/// keeps after a line, with more candidates below to scroll into.
#[test]
fn a_mid_list_add_candidate_keeps_its_whole_note_on_screen() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{FallbackFocus, Tab};
    let mut profiles = vec![oauth("a", false)];
    for i in 1..=12 {
        profiles.push(oauth(&format!("c{i:02}"), false));
    }
    profiles[8].preferred_days = vec![chrono::Weekday::Sat, chrono::Weekday::Sun];
    let names = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("a".into()),
            profiles: names,
            fallback_chain: vec!["a".into()],
            auth_broken: vec!["c08".into()],
            ..AppState::default()
        },
        profiles,
    });
    app.tab = Tab::Fallback;
    app.chain_cursor = 1;
    app.fallback_focus = FallbackFocus::Detail;
    app.fallback_detail_cursor = 7;

    let out = dump(&app, 28, 24);
    let (inner, _) = boxed_rows(&out, "ADD TO CHAIN");
    let at = inner
        .iter()
        .position(|r| r == "❯ c08")
        .unwrap_or_else(|| panic!("the cursor's candidate is on screen:\n{out}"));
    assert_eq!(
        hint_on_screen(&inner[at..]).as_deref(),
        Some("its day list (weekends) would claim nothing: its login is auth-broken"),
        "the whole note is on screen:\n{out}"
    );
    let note_lines = inner[at + 1..]
        .iter()
        .take_while(|r| r.starts_with(" └ ") || r.starts_with("   "))
        .count();
    assert!(
        note_lines > 2,
        "precondition: the note wraps past the scroll's 2-row pad:\n{out}"
    );
    assert!(
        inner[at + 1 + note_lines..]
            .iter()
            .any(|r| r.starts_with("  c")),
        "precondition: candidates follow the note, so the content end does not pin it:\n{out}"
    );
}

/// An empty state's hotkey is a key in prose: ACCENT + bold, its action dim.
#[test]
fn the_empty_state_hotkey_renders_as_a_key() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    crate::testutil::assert_prose_part(
        term.backend().buffer(),
        "n to create one",
        "n",
        true,
        crate::tui::theme::dim(),
    );
}

/// Hand-pinned page landings for the focus-following forms and the Overview
/// codex band: each literal is derived from the fixture at the drawn size.
#[test]
fn forms_and_overview_codex_page_by_hand_pinned_cursors() {
    use crate::tui::app::{Tab, handle_key};
    use ratatui::crossterm::event::KeyCode;
    use ratatui::{Terminal, backend::TestBackend};
    let _home = crate::testutil::HomeSandbox::new();
    let profiles: Vec<Profile> = (0..25)
        .map(|i| crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}"))))
        .collect();

    // Setup detail: the account's action rows at 60x12, page = 4.
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            ..AppState::default()
        },
        profiles: profiles.clone(),
    });
    app.tab = Tab::Setup;
    app.profile_cursor.set(0);
    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.config_action_cursor, 4, "setup detail page");

    // Fallback member card: FALLBACK_ROWS at 60x12, page = 2.
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            fallback_chain: profiles.iter().map(|p| p.name.clone()).collect(),
            ..AppState::default()
        },
        profiles: profiles.clone(),
    });
    app.tab = Tab::Fallback;
    app.chain_cursor = 0;
    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.fallback_detail_cursor, 3, "fallback card page");

    // Fallback `+ add` picker: 24 candidates at 80x24, page = 17.
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            fallback_chain: vec![profiles[0].name.clone()],
            ..AppState::default()
        },
        profiles: profiles.clone(),
    });
    app.tab = Tab::Fallback;
    app.chain_cursor = 1; // the `+ add` row
    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.fallback_detail_cursor, 17, "fallback add page");

    // Overview codex band: cursor 22 pages one page across the band to 31.
    crate::testutil::write_codex_roster(&["cx1", "cx2", "cx3", "cx4", "cx5", "cx6", "cx7", "cx8"]);
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            profiles: names,
            ..AppState::default()
        },
        profiles: profiles.clone(),
    });
    app.tab = Tab::Overview;
    app.overview_cursor = 22;
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    handle_key(&mut app, crate::testutil::key(KeyCode::PageDown));
    assert_eq!(app.overview_cursor, 31, "overview codex page");
}

/// Which pane to extract: the whole frame, or a pane located by its title
/// border (the detail pane below `NARROW_BODY_W` stacks vertically, so it must
/// be found by title, never by a left/right split).
#[derive(Clone, Copy)]
enum Pane {
    Full,
    Left,
    Titled(&'static str),
}

/// The rows of a pane's interior (border cells stripped), read off a rendered
/// buffer.
fn pane_rows(rows: &[String], pane: Pane) -> Vec<String> {
    let grid: Vec<Vec<char>> = rows.iter().map(|r| r.chars().collect()).collect();
    let (top, x0, x1) = match pane {
        Pane::Left => {
            let top = grid.iter().position(|r| r.contains(&'╭')).unwrap();
            let r = &grid[top];
            let firsts: Vec<usize> = (0..r.len()).filter(|&x| r[x] == '╭').collect();
            let ends: Vec<usize> = (0..r.len()).filter(|&x| r[x] == '╮').collect();
            (top, firsts[0], ends[0])
        }
        Pane::Titled(t) => {
            let top = grid
                .iter()
                .position(|r| r.iter().collect::<String>().contains(t))
                .unwrap();
            let s: String = grid[top].iter().collect();
            let tpos = s.find(t).unwrap();
            let tchar = s[..tpos].chars().count();
            let x0 = (0..tchar).rev().find(|&x| grid[top][x] == '╭').unwrap();
            let x1 = (tchar..grid[top].len())
                .find(|&x| grid[top][x] == '╮')
                .unwrap();
            (top, x0, x1)
        }
        Pane::Full => {
            let top = grid.iter().position(|r| r.contains(&'╭')).unwrap();
            let r = &grid[top];
            let firsts: Vec<usize> = (0..r.len()).filter(|&x| r[x] == '╭').collect();
            let ends: Vec<usize> = (0..r.len()).filter(|&x| r[x] == '╮').collect();
            (top, firsts[0], *ends.last().unwrap())
        }
    };
    let mut out = Vec::new();
    for row in grid.iter().skip(top + 1) {
        if row.get(x0) == Some(&'╰') {
            break;
        }
        out.push(row[x0 + 1..x1].iter().collect());
    }
    out
}

/// A pane row normalized for comparison: scrollbar, selection glyphs and the
/// focused `[value]` brackets stripped, whitespace collapsed.
fn normalize_row(s: &str) -> String {
    s.chars()
        .filter(|c| !"┃┊│❯▌[]".contains(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The geometry a render publishes: cursor, focused row, scroll offset,
/// viewport, and the per-row starts / focused ends / focused-tip heights plus
/// the total line count.
#[derive(Clone, Debug, PartialEq)]
struct Geo {
    cursor: usize,
    focused: Option<usize>,
    offset: usize,
    viewport: usize,
    starts: Vec<usize>,
    ends: Vec<usize>,
    tips: Vec<usize>,
    total: usize,
}

/// What a content line is, in the layout its geometry describes.
#[derive(Clone, Copy, Debug)]
enum LineKind {
    /// A band/eyebrow header above the first row.
    Header(usize),
    /// The `d`-th line of row `r`'s own body.
    Own(usize, usize),
    /// The `j`-th tooltip line of the focused row `r`.
    Tip(usize, usize),
    /// A trailing line after row `r`'s body (and tooltip).
    Trail(usize, usize),
}

fn line_kind(g: &Geo, l: usize) -> LineKind {
    if g.starts.is_empty() || l < g.starts[0] {
        return LineKind::Header(l);
    }
    let r = (0..g.starts.len())
        .rev()
        .find(|&r| g.starts[r] <= l)
        .unwrap();
    let d = l - g.starts[r];
    let own = g.ends[r]
        .saturating_sub(g.tips.get(r).copied().unwrap_or(0))
        .saturating_sub(g.starts[r]);
    let tip = if g.focused == Some(r) {
        g.tips.get(r).copied().unwrap_or(0)
    } else {
        0
    };
    if d < own {
        LineKind::Own(r, d)
    } else if d < own + tip {
        LineKind::Tip(r, d - own)
    } else {
        LineKind::Trail(r, d - own - tip)
    }
}

/// Map a line's kind from the old layout to its absolute line in the new
/// layout; `None` for a departing tooltip (the row is no longer focused).
fn map_line(y: &Geo, k: LineKind) -> Option<usize> {
    match k {
        LineKind::Header(l) => Some(l),
        LineKind::Own(r, d) => Some(y.starts[r] + d),
        LineKind::Tip(r, j) => {
            if y.focused == Some(r) {
                let own = y.ends[r]
                    .saturating_sub(y.tips.get(r).copied().unwrap_or(0))
                    .saturating_sub(y.starts[r]);
                Some(y.starts[r] + own + j)
            } else {
                None
            }
        }
        LineKind::Trail(r, t) => {
            let own = y.ends[r]
                .saturating_sub(y.tips.get(r).copied().unwrap_or(0))
                .saturating_sub(y.starts[r]);
            let tip = if y.focused == Some(r) {
                y.tips.get(r).copied().unwrap_or(0)
            } else {
                0
            };
            Some(y.starts[r] + own + tip + t)
        }
    }
}

fn is_alnum(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric())
}

/// One page case: reach start row `k` (drawing after each key so the view
/// follows), read the full content in both layouts, and return a failure
/// string if any content line between the two views is drawn in neither frame,
/// a row is skipped, or the cursor moves zero/backward.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn classify_case(
    label: &str,
    mk: &dyn Fn() -> App,
    w: u16,
    h: u16,
    n: usize,
    down: bool,
    k: usize,
    pane: Pane,
    geo: &dyn Fn(&App) -> Geo,
    set_off: &dyn Fn(&App, usize, usize),
    skip: usize,
    label0: &'static str,
) -> Option<String> {
    use crate::tui::app::handle_key;
    use ratatui::crossterm::event::KeyCode;
    let mut app = mk();
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let step = if down { KeyCode::Down } else { KeyCode::Up };
    let presses = if down {
        k
    } else if k == 0 {
        0
    } else {
        n - k
    };
    for _ in 0..presses {
        handle_key(&mut app, crate::testutil::key(step));
        term.draw(|f| super::draw(f, &app)).unwrap();
    }
    // The full content in a layout: render tall (offset 0, every line fits) and
    // read the pane's interior, restoring the real geometry afterwards.
    let full = |app: &App, g: &Geo| -> Vec<String> {
        set_off(app, 0, 1);
        let mut tall = Terminal::new(TestBackend::new(w, 300)).unwrap();
        tall.draw(|f| super::draw(f, app)).unwrap();
        let rows = pane_rows(&crate::testutil::buffer_rows(tall.backend().buffer()), pane);
        set_off(app, g.offset, g.viewport);
        rows.into_iter()
            .skip(skip)
            .take(g.total)
            .map(|r| normalize_row(&r))
            .collect()
    };
    let gb = geo(&app);
    let fb = full(&app, &gb);
    if !fb.get(gb.starts[0]).is_some_and(|l| l.contains(label0)) {
        return Some(format!(
            "{label} {w}x{h} align: fb[starts[0]]={:?} lacks {label0:?}",
            fb.get(gb.starts[0])
        ));
    }
    handle_key(
        &mut app,
        crate::testutil::key(if down {
            KeyCode::PageDown
        } else {
            KeyCode::PageUp
        }),
    );
    term.draw(|f| super::draw(f, &app)).unwrap();
    let ga = geo(&app);
    let fa = full(&app, &ga);
    let (o0, v0, o1, v1) = (gb.offset, gb.viewport, ga.offset, ga.viewport);
    let in_a = |l: usize| l >= o1 && l < o1 + v1;

    // A content line between the two views that is drawn in neither frame.
    let mut undrawn: Vec<String> = Vec::new();
    for (l, row) in fb.iter().enumerate() {
        let in_b = l >= o0 && l < o0 + v0;
        if in_b || !is_alnum(row) {
            continue;
        }
        let between = if down { l >= o0 + v0 } else { l < o0 };
        if !between {
            continue;
        }
        let kd = line_kind(&gb, l);
        let m = map_line(&ga, kd);
        let drawn_a = m.is_some_and(in_a);
        let is_between_a = match m {
            Some(x) => {
                if down {
                    x < o1
                } else {
                    x >= o1 + v1
                }
            }
            None => true,
        };
        if !drawn_a && is_between_a {
            undrawn.push(format!("{}[{kd:?}]", row));
        }
    }
    // A newly-focused row's tooltip line that the new frame does not draw.
    for (l, row) in fa.iter().enumerate() {
        if let LineKind::Tip(r, _) = line_kind(&ga, l)
            && gb.focused != Some(r)
            && !in_a(l)
            && is_alnum(row)
        {
            undrawn.push(format!("{}[new tip r{r}]", row));
        }
    }
    // Row-level skips (a row start drawn in neither frame) and wrong moves.
    let vis_b: Vec<usize> = (0..gb.starts.len())
        .filter(|&r| gb.starts[r] >= o0 && gb.starts[r] < o0 + v0)
        .collect();
    let vis_a: Vec<usize> = (0..ga.starts.len())
        .filter(|&r| ga.starts[r] >= o1 && ga.starts[r] < o1 + v1)
        .collect();
    let skipped: Vec<usize> = if down {
        let hi = vis_b.iter().max().copied().unwrap_or(0);
        let lo = vis_a.iter().min().copied().unwrap_or(usize::MAX);
        (0..ga.starts.len()).filter(|&r| r > hi && r < lo).collect()
    } else {
        let lo = vis_b.iter().min().copied().unwrap_or(0);
        let hi = vis_a.iter().max().copied().unwrap_or(0);
        (0..ga.starts.len()).filter(|&r| r < lo && r > hi).collect()
    };
    let last = gb.starts.len().saturating_sub(1);
    let wrong = if down {
        ga.cursor < gb.cursor || (gb.cursor < last && ga.cursor == gb.cursor)
    } else {
        ga.cursor > gb.cursor || (gb.cursor > 0 && ga.cursor == gb.cursor)
    };
    if undrawn.is_empty() && skipped.is_empty() && !wrong {
        return None;
    }
    let dir = if down { "PgDn" } else { "PgUp" };
    Some(format!(
        "{label} {w}x{h} {dir} start={k}: cursor {}->{} offset {o0}->{o1} v {v0} undrawn={undrawn:?} skipped={skipped:?} wrong={wrong}",
        gb.cursor, ga.cursor
    ))
}

/// The line-level ruling over the tooltip forms: every content line (a row's
/// own lines, a wrapped continuation, a tooltip) between the first and last
/// line drawn in either frame is drawn in the old or the new frame — nothing
/// skipped unseen. Every start row, both directions, at the sizes the
/// reviewers walked.
#[test]
fn page_never_skips_content() {
    use crate::tui::app::{FALLBACK_ROWS, FallbackFocus, Tab, config_rows};
    let _home = crate::testutil::HomeSandbox::new();
    let mut fails: Vec<String> = Vec::new();

    // Config.
    let mk = || {
        let mut a = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        a.tab = Tab::Config;
        a
    };
    let geo = |a: &App| Geo {
        cursor: a.global_config_cursor,
        focused: Some(a.global_config_cursor.min(19)),
        offset: a.global_config_offset.get(),
        viewport: a.global_config_viewport.get(),
        starts: a.global_config_row_starts.borrow().clone(),
        ends: a.global_config_block_ends.borrow().clone(),
        tips: a.global_config_tips.borrow().clone(),
        total: a.global_config_total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.global_config_offset.set(o);
        a.global_config_viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (40, 24), (50, 14), (80, 14)] {
        for down in [true, false] {
            for k in 0..20 {
                if let Some(s) = classify_case(
                    "config",
                    &mk,
                    w,
                    h,
                    20,
                    down,
                    k,
                    Pane::Full,
                    &geo,
                    &set,
                    0,
                    "theme",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Setup detail.
    let mk = || {
        let profiles = vec![oauth("uwuclxdy", true)];
        let mut a = App::new(AppConfig {
            state: AppState {
                active_profile: Some("uwuclxdy".into()),
                profiles: vec!["uwuclxdy".into()],
                ..AppState::default()
            },
            profiles,
        });
        a.tab = Tab::Setup;
        a.config_focus = ConfigFocus::Actions;
        a
    };
    let n = config_rows(&mk()).len();
    let geo = |a: &App| Geo {
        cursor: a.config_action_cursor,
        focused: Some(a.config_action_cursor),
        offset: a.setup_detail_offset.get(),
        viewport: a.setup_detail_viewport.get(),
        starts: a.setup_detail_row_starts.borrow().clone(),
        ends: a.setup_detail_block_ends.borrow().clone(),
        tips: a.setup_detail_tips.borrow().clone(),
        total: a.setup_detail_total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.setup_detail_offset.set(o);
        a.setup_detail_viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (60, 12), (60, 16), (40, 20)] {
        for down in [true, false] {
            for k in 0..n {
                if let Some(s) = classify_case(
                    "setup",
                    &mk,
                    w,
                    h,
                    n,
                    down,
                    k,
                    Pane::Titled("─ uwuclxdy "),
                    &geo,
                    &set,
                    0,
                    "name",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Fallback member card.
    let mk = || {
        let profiles = vec![oauth("uwuclxdy", true)];
        let mut a = App::new(AppConfig {
            state: AppState {
                active_profile: Some("uwuclxdy".into()),
                profiles: vec!["uwuclxdy".into()],
                fallback_chain: vec!["uwuclxdy".into()],
                ..AppState::default()
            },
            profiles,
        });
        a.tab = Tab::Fallback;
        a.fallback_focus = FallbackFocus::Detail;
        a
    };
    let geo = |a: &App| Geo {
        cursor: a.fallback_detail_cursor,
        focused: Some(a.fallback_detail_cursor),
        offset: a.fallback_detail_offset.get(),
        viewport: a.fallback_detail_viewport.get(),
        starts: a.fallback_detail_row_starts.borrow().clone(),
        ends: a.fallback_detail_block_ends.borrow().clone(),
        tips: a.fallback_detail_tips.borrow().clone(),
        total: a.fallback_detail_total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.fallback_detail_offset.set(o);
        a.fallback_detail_viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (40, 24), (60, 16), (60, 12)] {
        for down in [true, false] {
            for k in 0..FALLBACK_ROWS.len() {
                if let Some(s) = classify_case(
                    "fallback",
                    &mk,
                    w,
                    h,
                    FALLBACK_ROWS.len(),
                    down,
                    k,
                    Pane::Titled("─ uwuclxdy "),
                    &geo,
                    &set,
                    0,
                    "rotate at",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Fallback `+ add` picker with day-list candidates (even accounts keep a
    // preferred-days list, so they carry a focused tooltip).
    let mk = || {
        let profiles: Vec<Profile> = (0..30)
            .map(|i| {
                let mut p =
                    crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}")));
                p.credentials = Some(crate::testutil::oauth_pair(&format!("acct-{i:02}")));
                if i % 2 == 0 {
                    p.preferred_days = vec![chrono::Weekday::Mon, chrono::Weekday::Tue];
                }
                p
            })
            .collect();
        let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
        let mut a = App::new(AppConfig {
            state: AppState {
                profiles: names,
                ..AppState::default()
            },
            profiles,
        });
        a.tab = Tab::Fallback;
        a.fallback_focus = FallbackFocus::Detail;
        a.chain_cursor = 0; // the `+ add` row on an empty chain
        a
    };
    let geo = |a: &App| Geo {
        cursor: a.fallback_detail_cursor,
        focused: Some(a.fallback_detail_cursor),
        offset: a.fallback_detail_offset.get(),
        viewport: a.fallback_detail_viewport.get(),
        starts: a.fallback_detail_row_starts.borrow().clone(),
        ends: a.fallback_detail_block_ends.borrow().clone(),
        tips: a.fallback_detail_tips.borrow().clone(),
        total: a.fallback_detail_total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.fallback_detail_offset.set(o);
        a.fallback_detail_viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (60, 12), (40, 20)] {
        for down in [true, false] {
            for k in 0..30 {
                if let Some(s) = classify_case(
                    "add",
                    &mk,
                    w,
                    h,
                    30,
                    down,
                    k,
                    Pane::Titled("─ ADD TO CHAIN "),
                    &geo,
                    &set,
                    0,
                    "acct-00",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Status two-line incident list.
    let mk = || {
        let mut a = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        let template = demo_incidents().remove(0);
        a.status.incidents = (0..30)
            .map(|i| {
                let mut x = template.clone();
                x.title = format!("incident-{i:02}");
                x
            })
            .collect();
        a.tab = Tab::Status;
        a
    };
    let geo = |a: &App| Geo {
        cursor: a.status.cursor,
        focused: Some(a.status.cursor),
        offset: a.status.selector.offset.get(),
        viewport: a.status.selector.viewport.get(),
        starts: a.status.selector.starts.borrow().clone(),
        ends: a.status.selector.block_ends.borrow().clone(),
        tips: a.status.selector.tips.borrow().clone(),
        total: a.status.selector.total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.status.selector.offset.set(o);
        a.status.selector.viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (80, 15), (80, 18)] {
        for down in [true, false] {
            for k in 0..30 {
                if let Some(s) = classify_case(
                    "status",
                    &mk,
                    w,
                    h,
                    30,
                    down,
                    k,
                    Pane::Left,
                    &geo,
                    &set,
                    0,
                    "incident-00",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Overview with a codex band.
    let mk = || {
        let profiles: Vec<Profile> = (0..10)
            .map(|i| crate::testutil::blank_profile(&ProfileName::from(format!("acct-{i:02}"))))
            .collect();
        let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
        let mut a = App::new(AppConfig {
            state: AppState {
                profiles: names,
                ..AppState::default()
            },
            profiles,
        });
        a.codex_rows = (0..10)
            .map(|i| crate::tui::app::CodexRow {
                name: ProfileName::from(format!("cx-{i:02}")),
                active: false,
                broken: false,
                plan: None,
                five_hour: None,
                seven_day: None,
                resets: None,
                fetched_at: None,
            })
            .collect();
        a.tab = Tab::Overview;
        a
    };
    let geo = |a: &App| Geo {
        cursor: a.overview_cursor,
        focused: Some(a.overview_cursor),
        offset: a.overview_selector.offset.get(),
        viewport: a.overview_selector.viewport.get(),
        starts: a.overview_selector.starts.borrow().clone(),
        ends: a.overview_selector.block_ends.borrow().clone(),
        tips: a.overview_selector.tips.borrow().clone(),
        total: a.overview_selector.total.get(),
    };
    let set = |a: &App, o: usize, v: usize| {
        a.overview_selector.offset.set(o);
        a.overview_selector.viewport.set(v);
    };
    for (w, h) in [(80u16, 24u16), (80, 16)] {
        for down in [true, false] {
            for k in 0..20 {
                if let Some(s) = classify_case(
                    "overview",
                    &mk,
                    w,
                    h,
                    20,
                    down,
                    k,
                    Pane::Full,
                    &geo,
                    &set,
                    1,
                    "acct-00",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Divergence target picker with wrapped option names.
    let mk = || {
        let mut a = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        a.tab = Tab::Overview;
        a.modals.push(crate::tui::app::Modal::DivergenceTarget(
            crate::tui::app::DivergenceTargetForm {
                from: "x".into(),
                seen: None,
                targets: (0..30)
                    .map(|i| format!("a-rather-long-account-name-number-{i:02}"))
                    .collect(),
                cursor: 0,
                scroll: std::cell::Cell::new(0),
                viewport: std::cell::Cell::new(0),
                starts: std::cell::RefCell::new(Vec::new()),
                block_ends: std::cell::RefCell::new(Vec::new()),
                total: std::cell::Cell::new(0),
            },
        ));
        a
    };
    let geo = |a: &App| match a.modals.last() {
        Some(crate::tui::app::Modal::DivergenceTarget(f)) => Geo {
            cursor: f.cursor,
            focused: Some(f.cursor),
            offset: f.scroll.get(),
            viewport: f.viewport.get(),
            starts: f.starts.borrow().clone(),
            ends: f.block_ends.borrow().clone(),
            tips: Vec::new(),
            total: f.total.get(),
        },
        _ => panic!(),
    };
    let set = |a: &App, o: usize, v: usize| {
        if let Some(crate::tui::app::Modal::DivergenceTarget(f)) = a.modals.last() {
            f.scroll.set(o);
            f.viewport.set(v);
        }
    };
    for (w, h) in [(36u16, 20u16), (30, 16), (80, 14)] {
        for down in [true, false] {
            for k in 0..31 {
                if let Some(s) = classify_case(
                    "divtarget",
                    &mk,
                    w,
                    h,
                    31,
                    down,
                    k,
                    Pane::Titled("SAVE LOGIN"),
                    &geo,
                    &set,
                    1,
                    "new account",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Preset picker with wrapped option names.
    let mk = || {
        let mut a = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        a.tab = Tab::Overview;
        a.modals.push(crate::tui::app::Modal::PresetPicker(
            crate::tui::app::PresetPickerForm {
                target: "work".into(),
                presets: (0..24)
                    .map(|i| crate::presets::Preset {
                        name: format!("a-rather-long-preset-name-number-{i:02}"),
                        base_url: None,
                        models: Default::default(),
                        builtin: false,
                    })
                    .collect(),
                cursor: 0,
                scroll: std::cell::Cell::new(0),
                viewport: std::cell::Cell::new(0),
                starts: std::cell::RefCell::new(Vec::new()),
                block_ends: std::cell::RefCell::new(Vec::new()),
                total: std::cell::Cell::new(0),
            },
        ));
        a
    };
    let geo = |a: &App| match a.modals.last() {
        Some(crate::tui::app::Modal::PresetPicker(f)) => Geo {
            cursor: f.cursor,
            focused: Some(f.cursor),
            offset: f.scroll.get(),
            viewport: f.viewport.get(),
            starts: f.starts.borrow().clone(),
            ends: f.block_ends.borrow().clone(),
            tips: Vec::new(),
            total: f.total.get(),
        },
        _ => panic!(),
    };
    let set = |a: &App, o: usize, v: usize| {
        if let Some(crate::tui::app::Modal::PresetPicker(f)) = a.modals.last() {
            f.scroll.set(o);
            f.viewport.set(v);
        }
    };
    for (w, h) in [(60u16, 14u16), (60, 20)] {
        for down in [true, false] {
            for k in 0..24 {
                if let Some(s) = classify_case(
                    "preset",
                    &mk,
                    w,
                    h,
                    24,
                    down,
                    k,
                    Pane::Titled("PRESET"),
                    &geo,
                    &set,
                    1,
                    "preset-name-number-00",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    // Action menu with a group rule line.
    let mk = || {
        use crate::tui::app::{ActionItem, ActionMenuAction, ActionMenuState};
        let mut a = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        a.tab = Tab::Overview;
        a.modals
            .push(crate::tui::app::Modal::ActionMenu(ActionMenuState {
                items: (0..30)
                    .map(|_| ActionItem {
                        label: "reload stats",
                        hotkey: None,
                        action: ActionMenuAction::ReloadTokenStats,
                    })
                    .collect(),
                scoped_len: 12,
                context: None,
                row_identity: None,
                cursor: 0,
                scroll: std::cell::Cell::new(0),
                viewport: std::cell::Cell::new(0),
                starts: std::cell::RefCell::new(Vec::new()),
                block_ends: std::cell::RefCell::new(Vec::new()),
                total: std::cell::Cell::new(0),
            }));
        a
    };
    let geo = |a: &App| match a.modals.last() {
        Some(crate::tui::app::Modal::ActionMenu(f)) => Geo {
            cursor: f.cursor,
            focused: Some(f.cursor),
            offset: f.scroll.get(),
            viewport: f.viewport.get(),
            starts: f.starts.borrow().clone(),
            ends: f.block_ends.borrow().clone(),
            tips: Vec::new(),
            total: f.total.get(),
        },
        _ => panic!(),
    };
    let set = |a: &App, o: usize, v: usize| {
        if let Some(crate::tui::app::Modal::ActionMenu(f)) = a.modals.last() {
            f.scroll.set(o);
            f.viewport.set(v);
        }
    };
    for (w, h) in [(60u16, 20u16), (60, 14)] {
        for down in [true, false] {
            for k in 0..30 {
                if let Some(s) = classify_case(
                    "menu",
                    &mk,
                    w,
                    h,
                    30,
                    down,
                    k,
                    Pane::Titled("ACTIONS"),
                    &geo,
                    &set,
                    1,
                    "reload stats",
                ) {
                    fails.push(s);
                }
            }
        }
    }

    assert!(fails.is_empty(), "content skips:\n{}", fails.join("\n"));
}

/// At narrow widths the status timeline stacks its fixed columns: the
/// timestamp renders on its own lone line instead of clipping the body off the
/// pane edge.
#[test]
fn the_status_timeline_stacks_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = narrow_app();
    app.tab = Tab::Status;
    let stamp = crate::format::local_stamp(1_780_741_000)
        .expect("the demo stamp resolves to a local wall clock");
    for (w, expected) in [
        (27u16, format!("│ {stamp}     │")),
        (28u16, format!("│ {stamp}      │")),
    ] {
        let out = dump(&app, w, 60);
        let got: Vec<String> = out
            .lines()
            .filter(|l| l.contains(&stamp))
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(got, vec![expected], "timeline stacks a lone stamp at {w}");
    }
}

// ── narrow chain-name clamp: full width when the row has room ─────────────

/// Narrow chain rows clamp a member name only once the gauge floor + figure
/// need the room: at 58–60 cols every name that rendered whole pre-S9
/// renders whole again, and 45 still clamps because the row genuinely lacks
/// the space. Pinned whole-row at 45/58/59/60.
#[test]
fn narrow_chain_names_keep_their_full_width_when_the_row_has_room() {
    let _home = crate::testutil::HomeSandbox::new();
    let names = [
        "cjk-日本語アカウント",
        "emoji-🧭⚠️-account",
        "abcdefghijklmnopqrstuvwxyz",
    ];
    let profiles = vec![
        oauth(names[0], true),
        oauth(names[1], false),
        oauth(names[2], false),
    ];
    let profile_names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some(names[0].into()),
            profiles: profile_names,
            fallback_chain: names.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles,
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[0].to_string(), oauth_usage(49.0, 30.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[1].to_string(), oauth_usage(63.0, 40.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[2].to_string(), oauth_usage(12.0, 8.0));
    app.tab = Tab::Overview;
    for (w, members, caption) in [
        (
            45u16,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン …  ▰▰▱▱  49% / 80% │",
                "│  │ 2 emoji-🧭 ⚠️ -account   ▰▰▰▱  63% / 80% │",
                "│  ╰ 3 abcdefghijklmnopqr…  ▰▱▱▱  12% / 80% │",
            ],
            "│   [ stay ] on the active account when all │",
        ),
        (
            58u16,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン ト         ▰▰▰▰▰▰▱▱▱▱  49% / 80% │",
                "│  │ 2 emoji-🧭 ⚠️ -account          ▰▰▰▰▰▰▰▰▱▱  63% / 80% │",
                "│  ╰ 3 abcdefghijklmnopqrstuvwxyz  ▰▰▱▱▱▱▱▱▱▱  12% / 80% │",
            ],
            "│   [ stay ] on the active account when all spent        │",
        ),
        (
            59u16,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン ト         ▰▰▰▰▰▰▰▱▱▱▱  49% / 80% │",
                "│  │ 2 emoji-🧭 ⚠️ -account          ▰▰▰▰▰▰▰▰▰▱▱  63% / 80% │",
                "│  ╰ 3 abcdefghijklmnopqrstuvwxyz  ▰▰▱▱▱▱▱▱▱▱▱  12% / 80% │",
            ],
            "│   [ stay ] on the active account when all spent         │",
        ),
        (
            60u16,
            &[
                "│  ╭ 1 cjk-日 本 語 ア カ ウ ン ト         ▰▰▰▰▰▰▰▱▱▱▱▱  49% / 80% │",
                "│  │ 2 emoji-🧭 ⚠️ -account          ▰▰▰▰▰▰▰▰▰▱▱▱  63% / 80% │",
                "│  ╰ 3 abcdefghijklmnopqrstuvwxyz  ▰▰▱▱▱▱▱▱▱▱▱▱  12% / 80% │",
            ],
            "│   [ stay ] on the active account when all spent          │",
        ),
    ] {
        let out = dump(&app, w, 40);
        let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
        let got_members: Vec<&String> = rows
            .iter()
            .filter(|r| r.contains("╭ 1 ") || r.contains("│ 2 ") || r.contains("╰ 3 "))
            .collect();
        let got_caption = rows
            .iter()
            .find(|r| r.contains("[ stay ]"))
            .map(String::as_str)
            .unwrap_or_else(|| panic!("caption missing at {w} cols"));
        assert_eq!(
            got_members.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            members,
            "chain member rows at {w} cols"
        );
        assert_eq!(got_caption, caption, "stay caption at {w} cols");
    }
}

/// The full fixture app for the surface frame pins: ASCII + CJK + emoji
/// profiles, a fallback chain over them, and a CJK model in the token table.
fn s9_fixture_app() -> App {
    use crate::tokens::{ModelTokens, TokenStats};
    let names = [
        "cjk-日本語アカウント",
        "emoji-🧭⚠️-account",
        "abcdefghijklmnopqrstuvwxyz",
    ];
    let profiles = vec![
        oauth(names[2], false),
        oauth(names[0], true),
        oauth(names[1], false),
    ];
    let profile_names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some(names[0].into()),
            profiles: profile_names,
            fallback_chain: names.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles,
    });
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[2].to_string(), oauth_usage(12.0, 8.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[0].to_string(), oauth_usage(49.0, 30.0));
    app.usage_store
        .lock()
        .unwrap()
        .insert(names[1].to_string(), oauth_usage(63.0, 40.0));
    app.token_stats = Some(TokenStats {
        models: vec![
            ModelTokens {
                model: "claude-opus-4-8".to_string(),
                input: 10_000_000,
                output: 800_000,
                ..Default::default()
            },
            ModelTokens {
                model: "日本語モデル".to_string(),
                input: 4_000_000,
                output: 300_000,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    app
}

/// Rows of the current frame that match one of `needles` (substring OR).
fn rows_with(out: &str, needles: &[&str]) -> Vec<String> {
    out.lines()
        .filter(|l| needles.iter().any(|n| l.contains(n)))
        .map(|l| l.trim_end().to_string())
        .collect()
}

/// The Usage selector's profile rows, whole, at a stacked (narrow) width: the
/// ACCOUNTS panel body, blank rows dropped.
fn usage_accounts_rows(app: &App, w: u16) -> Vec<String> {
    let out = dump(app, w, 40);
    let rows: Vec<String> = out.lines().map(|l| l.trim_end().to_string()).collect();
    let start = rows
        .iter()
        .position(|r| r.contains("ACCOUNTS"))
        .unwrap_or_else(|| panic!("accounts panel missing at {w}"));
    let end = rows[start + 1..]
        .iter()
        .position(|r| r.starts_with("╰─"))
        .map(|i| start + 1 + i)
        .unwrap_or_else(|| panic!("accounts panel bottom missing at {w}"));
    rows[start + 1..end]
        .iter()
        .filter(|r| !r.trim_matches(['│', ' ']).is_empty())
        .cloned()
        .collect()
}

/// The Usage selector's profile rows, whole, at a side-by-side (desktop) width:
/// the selector column up to and including its right border.
fn usage_selector_cols(app: &App, w: u16) -> Vec<String> {
    let out = dump(app, w, 40);
    out.lines()
        .map(|l| l.trim_end().to_string())
        .filter(|r| r.contains("││"))
        .map(|r| {
            let (left, _) = r.split_once("││").unwrap();
            format!("{left}│")
        })
        .filter(|r| !r.trim_matches(['│', ' ']).is_empty())
        .collect()
}

/// The Usage profile selector clamps an over-long name with `…` instead of the
/// pre-S9 hard cut: a name longer than the selector keeps every cell that fits
/// and ends in `…`, a CJK/emoji name stays whole when it fits. Pinned
/// whole-row at 27/28/34/45.
#[test]
fn the_usage_selector_rows_render_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Usage;
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│ ❯ abcdefghijklmnopqrst… │",
                "│   cjk-日 本 語 ア カ ウ ン ト   │",
                "│   emoji-🧭 ⚠️ -account    │",
            ],
        ),
        (
            28,
            &[
                "│ ❯ abcdefghijklmnopqrstu… │",
                "│   cjk-日 本 語 ア カ ウ ン ト    │",
                "│   emoji-🧭 ⚠️ -account     │",
            ],
        ),
        (
            34,
            &[
                "│ ❯ abcdefghijklmnopqrstuvwxyz   │",
                "│   cjk-日 本 語 ア カ ウ ン ト          │",
                "│   emoji-🧭 ⚠️ -account           │",
            ],
        ),
        (
            45,
            &[
                "│ ❯ abcdefghijklmnopqrstuvwxyz              │",
                "│   cjk-日 本 語 ア カ ウ ン ト                     │",
                "│   emoji-🧭 ⚠️ -account                      │",
            ],
        ),
    ];
    for (w, expected) in want {
        let got = usage_accounts_rows(&app, *w);
        assert_eq!(got, *expected, "usage selector at {w} cols");
    }
}

/// Desktop pin: the Usage selector replaces the pre-S9 hard cut — a long ASCII
/// name and the CJK name were cut at the pane edge with no `…` at 80.
#[test]
fn the_usage_selector_rows_desktop_replace_the_pre_s9_clip() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Usage;
    let got = usage_selector_cols(&app, 80);
    assert_eq!(
        got[..2],
        ["│ ❯ abcdefghijklmnopq… │", "│   cjk-日 本 語 ア カ ウ …  │",],
        "usage selector ascii + cjk rows at 80 cols"
    );
}

/// Desktop pin: the Usage selector rows that fit before S9 render as they did.
#[test]
fn the_usage_selector_rows_desktop_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Usage;
    let at_80 = usage_selector_cols(&app, 80);
    assert_eq!(
        at_80[2], "│   emoji-🧭 ⚠️ -account │",
        "usage selector emoji row at 80 cols"
    );
    assert_eq!(
        usage_selector_cols(&app, 160),
        [
            "│ ❯ abcdefghijklmnopqrstuvwxyz         │",
            "│   cjk-日 本 語 ア カ ウ ン ト                │",
            "│   emoji-🧭 ⚠️ -account                 │",
        ],
        "usage selector at 160 cols"
    );
}

/// The tokens TOTAL cache-hit badge and the CJK TOP MODELS row keep their
/// figures whole at every width — the char-derived label column used to push
/// the bar/count/cost off the card even at 160. Pinned whole-row.
#[test]
fn the_tokens_total_badge_and_top_models_render_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Tokens;
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│   0% cache hit         │┃",
                "│ 日 本 語 … ███░░░░░ 4.30M │┃",
            ],
        ),
        (
            28,
            &[
                "│   0% cache hit          │┃",
                "│ 日 本 語 …  ███░░░░░ 4.30M │┃",
            ],
        ),
        (
            34,
            &[
                "│ tokens    0      0% cache hit │┃",
                "│ 日 本 語 モ デ ル  ████░░░░░░ 4.30M │┃",
            ],
        ),
        (
            45,
            &[
                "│ tokens    0                 0% cache hit │┃",
                "│ 日 本 語 モ デ ル  ████████░░░░░░░░░░░░░ 4.30M │┃",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(&out, &["cache hit", "4.30M"]);
        assert_eq!(got, *expected, "tokens badge + top models at {w} cols");
    }
}

/// The usage eyebrow figures (5h/7d) and the `notes` hint stay whole at every
/// width — a narrow pane drops the trailing figure to its own line rather than
/// clipping it. Pinned whole-row.
#[test]
fn the_usage_eyebrow_and_notes_render_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Usage;
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│ 5h                  12% │",
                "│ 7d                   8% │",
                "│ notes     press n to    │",
                "│           add notes     │",
            ],
        ),
        (
            28,
            &[
                "│ 5h                   12% │",
                "│ 7d                    8% │",
                "│ notes     press n to add │",
                "│           notes          │",
            ],
        ),
        (
            34,
            &[
                "│ 5h                         12% │",
                "│ 7d                          8% │",
                "│ notes     press n to add notes │",
            ],
        ),
        (
            45,
            &[
                "│ 5h                                    12% │",
                "│ 7d                                     8% │",
                "│ notes     press n to add notes            │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(&out, &["5h", "7d", "notes"]);
        assert_eq!(got, *expected, "usage eyebrow + notes at {w} cols");
    }
}

/// The config `clock` value chip stays whole at the narrow widths the floor
/// covers — `24h` renders whole from 28 cols up. Pinned whole-row.
#[test]
fn the_config_clock_chip_renders_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Config;
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &["│   relative  clock      ┃│", "│   clock                ┃│"],
        ),
        (
            28,
            &[
                "│   relative  clock       ┃│",
                "│   clock              24h┃│",
            ],
        ),
        (
            34,
            &[
                "│   relative  clock  both       ┃│",
                "│   clock              24h      ┃│",
            ],
        ),
        (45, &["│   clock              24h                 ┃│"]),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(&out, &["clock"])
            .into_iter()
            .filter(|r| !r.contains("reset display"))
            .collect::<Vec<_>>();
        assert_eq!(got, *expected, "config clock at {w} cols");
    }
}

/// The fallback card's `5h usage`, rotate and weekly reminder rows keep their
/// figures whole at every width — a reminder drops to its own line rather than
/// gluing onto the figure. Pinned whole-row.
#[test]
fn the_fallback_card_rows_render_whole_at_narrow_widths() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Fallback;
    let want: &[(u16, &[&str])] = &[
        (
            27,
            &[
                "│ 5h usage        ███░░░│ │",
                "│   rotate at       80%   │",
                "│   weekly at       98%   │",
            ],
        ),
        (
            28,
            &[
                "│ 5h usage        ████░░│░ │",
                "│                 49% used │",
                "│   rotate at       80%    │",
                "│   weekly at       98%    │",
            ],
        ),
        (
            34,
            &[
                "│ 5h usage        ██░│  49% used │",
                "│   rotate at       80%          │",
                "│                   default: 95% │",
                "│   weekly at       98%          │",
            ],
        ),
        (
            45,
            &[
                "│ 5h usage        ███████░░░░░│░░  49% used │",
                "│   rotate at       80%   default: 95%      │",
                "│   weekly at       98%                     │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(
            &out,
            &[
                "5h usage",
                "49% used",
                "rotate at",
                "weekly at",
                "default: 95%",
            ],
        );
        assert_eq!(got, *expected, "fallback card at {w} cols");
    }
}

/// Desktop pin: the TOP MODELS CJK row replaces the pre-S9 clip — the char-sized
/// label column pushed the bar/count/cost off the card at 80.
#[test]
fn the_tokens_total_badge_and_top_models_desktop_rows_replace_the_pre_s9_clip() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Tokens;
    let out = dump(&app, 80, 40);
    let got = rows_with(&out, &["cache hit", "4.30M"]);
    assert_eq!(
        got,
        vec![
            "│ idle so far today              ││ tokens    0                   0% cache hit │",
            "│ 日 本 語 モ デ ル  ████████░░░░░░░░░░░░░ 4.30M ││ output      ░░░░░░░░░░░░░░░░  0% │",
        ],
        "tokens badge + top models at 80 cols"
    );
}

/// Desktop pin: the TOP MODELS CJK row renders whole before and after at 160 —
/// pre-S9 mis-spaced its char-sized label column. Whole before, re-measured by
/// cells now, not a clip replaced.
#[test]
fn the_tokens_total_badge_and_top_models_desktop_rows_measure_by_cells() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Tokens;
    let out = dump(&app, 160, 40);
    let got = rows_with(&out, &["cache hit", "4.30M"]);
    assert_eq!(
        got,
        vec![
            "│ tokens    0                                 0% cache hit ││                                                                                                  │",
            "│ 日 本 語 モ デ ル  ████████████░░░░░░░░░░░░░░░░░░ 4.30M        ││                                                                                                  │",
        ],
        "tokens badge + top models at 160 cols"
    );
}

/// Desktop pin: the usage eyebrow figures and `notes` hint render byte-identical
/// to the pre-S9 render at 80/160.
#[test]
fn the_usage_eyebrow_and_notes_desktop_rows_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Usage;
    let want: &[(u16, &[&str])] = &[
        (
            80,
            &[
                "│                      ││ 5h                                               12% │",
                "│                      ││ 7d                                                8% │",
                "│                      ││ notes     press n to add notes                       │",
            ],
        ),
        (
            160,
            &[
                "│                                      ││ 5h                                                                                                               12% │",
                "│                                      ││ 7d                                                                                                                8% │",
                "│                                      ││ notes     press n to add notes                                                                                       │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(&out, &["5h", "7d", "notes"]);
        assert_eq!(got, *expected, "usage eyebrow + notes at {w} cols");
    }
}

/// Desktop pin: the config `clock` chip renders byte-identical to the pre-S9
/// render at 80/160.
#[test]
fn the_config_clock_chip_desktop_rows_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Config;
    let want: &[(u16, &[&str])] = &[
        (
            80,
            &["│   clock              24h                                                     │"],
        ),
        (
            160,
            &[
                "│   clock              24h                                                                                                                                     │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = rows_with(&out, &["clock"])
            .into_iter()
            .filter(|r| !r.contains("reset display"))
            .collect::<Vec<_>>();
        assert_eq!(got, *expected, "config clock at {w} cols");
    }
}

/// Desktop pin: the fallback card's rotate/weekly rows at 80 and every card row
/// at 160 render byte-identical to the pre-S9 render.
#[test]
fn the_fallback_card_rows_desktop_match_the_pre_s9_render() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Fallback;
    let want: &[(u16, &[&str])] = &[
        (
            80,
            &[
                "│                      ││   rotate at       80%   default: 95%                 │",
                "│                      ││   weekly at       98%                                │",
            ],
        ),
        (
            160,
            &[
                "│ ❯  #1 cjk-日 本 語 ア カ ウ ン ト            ││ 5h usage        ███████████░░░░░░░│░░░  49% used                                                                     │",
                "│                                      ││   rotate at       80%   default: 95%                                                                                 │",
                "│                                      ││   weekly at       98%                                                                                                │",
            ],
        ),
    ];
    for (w, expected) in want {
        let out = dump(&app, *w, 40);
        let got = if *w == 80 {
            rows_with(&out, &["rotate at", "weekly at"])
        } else {
            rows_with(
                &out,
                &["5h usage", "rotate at", "weekly at", "default: 95%"],
            )
        };
        assert_eq!(got, *expected, "fallback card match rows at {w} cols");
    }
}

/// Desktop pin: the fallback selector's CJK chain name replaces the pre-S9 clip
/// — the name hard-cut to `cjk-日 本 語 ア カ` with no `…` at 80.
#[test]
fn the_fallback_selector_row_desktop_replaces_the_pre_s9_clip() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = s9_fixture_app();
    app.tab = Tab::Fallback;
    let out = dump(&app, 80, 40);
    let got = rows_with(&out, &["5h usage"]);
    assert_eq!(
        got,
        vec![
            "│ ❯  #1 cjk-日 本 語 ア …  ││ 5h usage        ███████████░░░░░░░│░░░  49% used     │"
        ],
        "fallback selector + 5h usage row at 80 cols"
    );
}

/// Drive the real startup order the production `run_loop` uses — `load_config`
/// off the sandbox disk, `App::new`, then `reconcile_startup` (the seed runs
/// there on every arm that leaves the drain nothing to resolve: no active
/// profile, `Clean`, a banner-only divergence) — so a first-paint pin covers
/// the seed's real entry point, never a hand-built config the seed skips.
fn startup_app_from_disk() -> App {
    let mut config = crate::profile::load_config().expect("load config off disk");
    // The current binds count as offered unless the saved state says
    // otherwise, so the startup re-bind confirm stays closed.
    config
        .state
        .preset_binds_offered
        .get_or_insert_with(crate::presets::builtin_binds_digest);
    let mut app = App::new(config);
    crate::tui::app::reconcile_startup(&mut app);
    app
}

/// Write `p` plus `profiles.toml` to the sandbox disk and register its name, so
/// `load_config` (the real startup loader) reads it back.
fn save_profile_to_disk(p: &Profile) {
    save_startup_state(&[p], AppState::default());
}

/// Write each of `profiles` plus `state` (its profile list filled from them)
/// to the sandbox disk, so `load_config` reads back this exact startup.
fn save_startup_state(profiles: &[&Profile], state: AppState) {
    for p in profiles {
        crate::profile::save_profile(p).expect("save profile");
    }
    crate::profile::save_app_state(&AppState {
        profiles: profiles.iter().map(|p| p.name.clone()).collect(),
        ..state
    })
    .expect("save state");
}

/// A DeepSeek account: `keyed` gives it the api key the fetch leg needs,
/// `disabled` takes it off the work list. A keyless member still holds a login
/// through an `[env]` inference token, so the chain keeps it eligible.
fn deepseek(name: &str, keyed: bool, disabled: bool) -> Profile {
    let name = crate::profile::ProfileName::from(name);
    let mut p = crate::testutil::blank_profile(&name);
    p.base_url = Some("https://api.deepseek.com/anthropic".into());
    if keyed {
        p.api_key = Some("k".into());
    } else {
        p.env
            .insert("ANTHROPIC_AUTH_TOKEN".to_string(), "tok".to_string());
    }
    p.provider = Some(crate::providers::Provider::DeepSeek);
    p.disabled = disabled;
    p
}

/// Write `name`'s `third_party_cache.json` with 5h/7d bars, `age` old.
fn write_deepseek_cache(name: &str, five: f64, seven: f64, age: std::time::Duration) {
    let name = crate::profile::ProfileName::from(name);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![
            crate::testutil::bar("5h", five),
            crate::testutil::bar("7d", seven),
        ]),
    );
    let path = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join(crate::profile_cache::THIRD_PARTY_CACHE_FILE);
    crate::testutil::set_mtime(&path, std::time::SystemTime::now() - age);
}

/// C9: the first frame after the real startup path (load_config → construction
/// → reconcile → the seed → one draw) shows a third-party account's cached bars
/// with no fetch — never a blank first paint.
#[test]
fn first_paint_shows_a_third_party_accounts_cached_bars() {
    use crate::profile::ProfileName;
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("tp");
    let mut p = crate::testutil::blank_profile(&name);
    p.base_url = Some("https://api.deepseek.com/anthropic".into());
    p.api_key = Some("k".into());
    p.provider = Some(crate::providers::Provider::DeepSeek);
    save_profile_to_disk(&p);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![
            crate::testutil::bar("5h", 62.0),
            crate::testutil::bar("7d", 31.0),
        ]),
    );
    let mut app = startup_app_from_disk();
    app.tab = Tab::Usage;
    let out = dump(&app, 100, 24);
    assert_eq!(
        rows_with(&out, &["5h", "7d"]),
        vec![
            "│                            ││ 5h                                                             62% │",
            "│                            ││ 7d                                                             31% │",
        ],
        "the first frame shows the seeded 5h/7d bars"
    );
}

/// A DISABLED third-party account keeps its cached bars on the first frame:
/// the seed set is every `usage_cache_is_third_party` profile (the deleted
/// `load_profile` seed's predicate), disabled included — never the enabled-only
/// work list.
#[test]
fn first_paint_shows_a_disabled_third_party_accounts_cached_bars() {
    use crate::profile::ProfileName;
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("tp");
    let mut p = crate::testutil::blank_profile(&name);
    p.base_url = Some("https://api.deepseek.com/anthropic".into());
    p.api_key = Some("k".into());
    p.provider = Some(crate::providers::Provider::DeepSeek);
    p.disabled = true;
    save_profile_to_disk(&p);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![
            crate::testutil::bar("5h", 47.0),
            crate::testutil::bar("7d", 23.0),
        ]),
    );
    let mut app = startup_app_from_disk();
    app.tab = Tab::Usage;
    let out = dump(&app, 100, 24);
    assert_eq!(
        rows_with(&out, &["5h", "7d"]),
        vec![
            "│                            ││ 5h                                                             47% │",
            "│                            ││ 7d                                                             23% │",
        ],
        "a disabled account's cached bars render on the first frame"
    );
}

/// A KEYLESS third-party account (a provider profile whose api key was moved
/// out, cache still on disk) keeps its cached bars: `usage_cache_is_third_party`
/// is true for a typed provider even without a key, so the display superset
/// seeds it while the work list never could.
#[test]
fn first_paint_shows_a_keyless_third_party_accounts_cached_bars() {
    use crate::profile::ProfileName;
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("tp");
    let mut p = crate::testutil::blank_profile(&name);
    p.base_url = Some("https://api.deepseek.com/anthropic".into());
    p.provider = Some(crate::providers::Provider::DeepSeek);
    save_profile_to_disk(&p);
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &crate::testutil::stats_with_bars(vec![
            crate::testutil::bar("5h", 55.0),
            crate::testutil::bar("7d", 35.0),
        ]),
    );
    let mut app = startup_app_from_disk();
    app.tab = Tab::Usage;
    let out = dump(&app, 100, 24);
    assert_eq!(
        rows_with(&out, &["5h", "7d"]),
        vec![
            "│                            ││ 5h                                                             55% │",
            "│                            ││ 7d                                                             35% │",
        ],
        "a keyless account's cached bars render on the first frame"
    );
}

/// The first-paint startup the OAuth pins share: `oauth` (a stored login,
/// cache 42/18) active beside `tp` (a keyed DeepSeek, cache 62/31), then
/// `extra`, all on the sandbox disk under `state`'s knobs.
fn save_oauth_beside_provider(extra: &[&Profile], state: AppState) {
    let oauth_name = ProfileName::from("oauth");
    let mut oauth = crate::testutil::blank_profile(&oauth_name);
    oauth.credentials = Some(hybrid_creds());
    let tp = deepseek("tp", true, false);
    let mut profiles = vec![&oauth, &tp];
    profiles.extend_from_slice(extra);
    save_startup_state(
        &profiles,
        AppState {
            active_profile: Some(oauth_name.clone()),
            ..state
        },
    );
    crate::profile_cache::write_profile_cache(
        &oauth_name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: 42.0,
                resets_at: None,
            }),
            seven_day: Some(crate::usage::UsageWindow {
                utilization: 18.0,
                resets_at: None,
            }),
            fetched_at: Some(crate::usage::now_ms()),
            ..crate::usage::UsageInfo::default()
        },
    );
    write_deepseek_cache("tp", 62.0, 31.0, std::time::Duration::ZERO);
}

/// The Usage tab's 5h/7d rows for the account at `cursor` on `app`'s frame.
fn usage_bars_at(app: &mut App, cursor: usize) -> Vec<String> {
    app.tab = crate::tui::app::Tab::Usage;
    app.profile_cursor.set(cursor);
    rows_with(&dump(app, 100, 24), &["5h", "7d"])
}

/// The seed loads the OAuth store too, so an OAuth account's cached bars show
/// on the first frame beside a provider's — both halves seeded in one pass.
#[test]
fn first_paint_shows_an_oauth_accounts_cached_bars_beside_a_provider() {
    let _home = crate::testutil::HomeSandbox::new();
    save_oauth_beside_provider(&[], AppState::default());
    let mut app = startup_app_from_disk();
    assert_eq!(
        usage_bars_at(&mut app, 0),
        vec![
            "│                            ││ 5h                                                             42% │",
            "│                            ││ 7d                                                             18% │",
        ],
        "the OAuth account's cached bars render on the first frame"
    );
    assert_eq!(
        usage_selector_cols(&app, 100),
        vec![
            "│ ❯ oauth                    │",
            "│   tp                       │",
        ],
        "the provider account sits beside the OAuth one in the selector"
    );
}

/// The first frame after a startup whose verdict is not `Clean` but whose
/// resolution is the banner alone shows both halves' cached bars: the seed
/// runs in `reconcile_startup` there too, since the drain changes nothing it
/// reads. `arm` names the fixture's startup in each failure message.
fn assert_banner_arm_first_paint(mut app: App, arm: &str) {
    let signal = app.startup_results.try_recv();
    assert!(
        matches!(
            signal,
            Ok(crate::usage::StartupSignal::ReconcileNeedsPrompt { .. })
        ),
        "fixture: {arm} takes the non-Clean arm, got {signal:?}"
    );
    assert_eq!(
        usage_bars_at(&mut app, 0),
        vec![
            "│                            ││ 5h                                                             42% │",
            "│                            ││ 7d                                                             18% │",
        ],
        "{arm}: the OAuth account's cached bars render on the first frame"
    );
    assert_eq!(
        usage_bars_at(&mut app, 1),
        vec![
            "│                            ││ 5h                                                             62% │",
            "│                            ││ 7d                                                             31% │",
        ],
        "{arm}: the provider account's cached bars render on the first frame"
    );
}

/// A logged-out shell in the live slot with no `default_divergence`: the
/// drain only flags the banner, so the first frame carries the cached bars.
#[test]
fn first_paint_shows_cached_bars_over_a_logged_out_shell() {
    let _home = crate::testutil::HomeSandbox::new();
    save_oauth_beside_provider(&[], AppState::default());
    crate::testutil::write_live_creds(&crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: String::new(),
            refresh_token: None,
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    assert!(
        crate::claude::live_credentials_are_shell(),
        "fixture: a logged-out shell"
    );
    assert_banner_arm_first_paint(startup_app_from_disk(), "a logged-out shell");
}

/// The live login of an account clauth never stored, no `default_divergence`
/// configured: the startup resolution is the banner alone.
#[test]
fn first_paint_shows_cached_bars_beside_an_unsaved_live_login() {
    let _home = crate::testutil::HomeSandbox::new();
    save_oauth_beside_provider(&[], AppState::default());
    crate::testutil::write_live_creds(&crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-new".to_string(),
            refresh_token: Some("ref-new".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    assert_banner_arm_first_paint(startup_app_from_disk(), "an unsaved live login");
}

/// A configured `default_divergence` is owner-gated: when a sibling account
/// owns the live login the default never runs and the banner is the whole
/// resolution, so the first frame carries the cached bars.
#[test]
fn first_paint_shows_cached_bars_when_a_sibling_owns_the_live_login() {
    let _home = crate::testutil::HomeSandbox::new();
    let sibling_login = crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "acc-sib".to_string(),
            refresh_token: Some("ref-sib".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let mut sib = crate::testutil::blank_profile(&ProfileName::from("sib"));
    sib.credentials = Some(sibling_login.clone());
    save_oauth_beside_provider(
        &[&sib],
        AppState {
            default_divergence: Some(crate::profile::DivergenceChoice::Overwrite),
            ..AppState::default()
        },
    );
    crate::testutil::write_live_creds(&sibling_login);
    assert_banner_arm_first_paint(startup_app_from_disk(), "a sibling-owned live login");
}

/// The bell judges a polled reading. A disabled or keyless provider account's
/// cache is seeded for display only, with no `Fresh` status, so its young 47%
/// rings nothing past a 10% `bell_threshold`; the enabled, keyed twin holding
/// the same cache is polled and rings.
#[test]
fn a_display_only_provider_account_rings_no_bell_on_its_cached_reading() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut on = deepseek("on", true, false);
    let mut off = deepseek("off", true, true);
    let mut kl = deepseek("kl", false, false);
    for p in [&mut on, &mut off, &mut kl] {
        p.bell_threshold = Some(10.0);
    }
    save_startup_state(&[&on, &off, &kl], AppState::default());
    for name in ["on", "off", "kl"] {
        write_deepseek_cache(name, 47.0, 23.0, std::time::Duration::ZERO);
    }
    let mut app = startup_app_from_disk();
    app.apply_usage();
    let toasts: Vec<String> = app.toasts.iter().map(|t| t.body.to_string()).collect();
    assert_eq!(
        toasts,
        vec!["alert: on at 47%".to_string()],
        "only the polled account rings"
    );
}

/// The toasts one `apply_usage` tick raises for the proxy account `px`,
/// armed at 90%, whose copy holds its chain 5h window at 97% read `chain_age`
/// ago, the copy's mtime 3 h old (an offer figure beside the window, read
/// then): the copy as the leg writes it. `status` overrides the status the
/// startup seed took off the copy.
fn proxy_bell_toasts(
    chain_age: std::time::Duration,
    status: Option<crate::usage::FetchStatus>,
) -> Vec<String> {
    let written = std::time::SystemTime::now();
    proxy_bell_toasts_dated(
        written,
        written - chain_age,
        written - std::time::Duration::from_secs(3 * 3600),
        status,
    )
}

/// [`proxy_bell_toasts`] over a copy written at `written`, its chain 5h
/// window read at `chain` and its mtime `stalest`.
fn proxy_bell_toasts_dated(
    written: std::time::SystemTime,
    chain: std::time::SystemTime,
    stalest: std::time::SystemTime,
    status: Option<crate::usage::FetchStatus>,
) -> Vec<String> {
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("px");
    let port = 47_811;
    let registry = crate::proxy::registry_path().unwrap();
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    std::fs::write(registry, format!("[stub]\nport = {port}\nenabled = true\n")).unwrap();
    let mut p = crate::testutil::blank_profile(&name);
    p.base_url = Some(format!("http://127.0.0.1:{port}"));
    p.api_key = Some("clp_k".into());
    p.bell_threshold = Some(90.0);
    save_startup_state(&[&p], AppState::default());
    crate::profile::write_proxy_record(
        &name,
        &crate::profile::ProxyAccount {
            service: crate::proxy::Service::parse("stub").unwrap(),
            account: "acct-1".to_string(),
        },
    )
    .unwrap();
    let epoch_ms = |at: std::time::SystemTime| {
        at.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    };
    crate::profile_cache::write_third_party_copy(
        &name,
        &crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 97.0)]),
        Some(epoch_ms(chain)),
        epoch_ms(written),
        stalest,
    );
    let mut app = startup_app_from_disk();
    if let Some(status) = status {
        app.third_party_status
            .lock()
            .unwrap()
            .insert("px".to_string(), status);
    }
    app.apply_usage();
    app.toasts.iter().map(|t| t.body.to_string()).collect()
}

/// The TUI's 5h bell judges a proxy copy by its chain windows, as the
/// daemon's does: the chain window read now at 97% rings though an offer
/// figure beside it is 3 h old. The same account whose chain window itself is
/// 3 h old stays silent, under the status the seed took off it and under a
/// `Fresh` one alike.
#[test]
fn the_tui_bell_rings_for_a_proxy_account_whose_chain_window_is_fresh() {
    let three_hours = std::time::Duration::from_secs(3 * 3600);
    assert_eq!(
        proxy_bell_toasts(std::time::Duration::ZERO, None),
        vec!["alert: px at 97%".to_string()],
        "a fresh chain window rings"
    );
    assert_eq!(
        proxy_bell_toasts(three_hours, None),
        Vec::<String>::new(),
        "a stale chain window is silent"
    );
    assert_eq!(
        proxy_bell_toasts(three_hours, Some(crate::usage::FetchStatus::Fresh)),
        Vec::<String>::new(),
        "and silent on its own age, whatever the status"
    );
}

/// The TUI's 5h bell reads a chain date ahead of the clock (the clock stepped
/// back after the write) as undated, so stale, as the daemon's does: the
/// chain window at 97% dated 1 h ahead stays silent under a `Fresh` status,
/// though the copy's 60 s old mtime raises no stale cue.
#[test]
fn the_tui_bell_never_rings_on_a_chain_date_ahead_of_the_clock() {
    let written = std::time::SystemTime::now();
    assert_eq!(
        proxy_bell_toasts_dated(
            written,
            written + std::time::Duration::from_secs(3600),
            written - std::time::Duration::from_secs(60),
            Some(crate::usage::FetchStatus::Fresh),
        ),
        Vec::<String>::new(),
        "a chain window dated 1 h ahead is silent"
    );
}

/// A one-member chain holding `p`, its cache `age` old, through the real
/// startup and one `apply_usage` tick.
fn chain_member_after_one_tick(p: &Profile, age: std::time::Duration) -> App {
    save_startup_state(
        &[p],
        AppState {
            fallback_chain: vec![p.name.clone()],
            ..AppState::default()
        },
    );
    write_deepseek_cache(p.name.as_str(), 97.0, 23.0, age);
    let mut app = startup_app_from_disk();
    app.apply_usage();
    app
}

/// The Fallback card's rows from the selector's `#1` member down to its
/// `rotate at` row, exclusive: the head a status pill stacks into.
fn fallback_card_head(app: &mut App) -> Vec<String> {
    app.tab = crate::tui::app::Tab::Fallback;
    let rows: Vec<String> = dump(app, 100, 30)
        .lines()
        .map(|l| l.trim_end().to_string())
        .collect();
    let start = rows.iter().position(|r| r.contains("#1 ")).expect("#1 row");
    let end = rows
        .iter()
        .position(|r| r.contains("rotate at"))
        .expect("rotate at row");
    rows[start..end].to_vec()
}

/// The Overview fallback-chain row of the `#1` member.
fn overview_chain_row(app: &mut App) -> Vec<String> {
    app.tab = crate::tui::app::Tab::Overview;
    rows_with(&dump(app, 100, 30), &["╶ 1 "])
}

/// Behaviour change 5: every surface shows a disabled provider account's cached
/// reading. After one tick the Overview chain row and the Fallback card's
/// `5h usage` row carry the 97% figure, where `6836c1a6` dropped it to no data.
#[test]
fn a_disabled_provider_accounts_cached_reading_shows_after_one_tick() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app =
        chain_member_after_one_tick(&deepseek("tp", true, true), std::time::Duration::ZERO);
    assert_eq!(
        overview_chain_row(&mut app),
        vec![
            "│  ╶ 1 tp      ▰▰▰▰▰▰▰▰▰▰▰▰  97% / 95%   ⊖                                                         │"
        ],
        "the Overview chain row shows the cached 5h figure"
    );
    assert_eq!(
        fallback_card_head(&mut app),
        vec![
            "│ ❯  #1 tp                 ⊖ ││ status          [ disabled ]                                       │",
            "│                            ││ └ excluded from the walk, enable it on the setup tab               │",
            "│                            ││                                                                    │",
            "│                            ││ 5h usage        █████████████████████│  97% used                   │",
            "│                            ││                 0% until rotate                                    │",
            "│                            ││                                                                    │",
        ],
        "the Fallback card's 5h usage row shows the cached figure"
    );
}

/// Nothing polls a disabled provider account, so its aged cache claims no
/// failed check: the Fallback card stacks no `[ stale data ]` pill and no
/// "last usage check failed" line under `[ disabled ]`.
#[test]
fn a_disabled_provider_card_claims_no_failed_check_after_one_tick() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = chain_member_after_one_tick(
        &deepseek("tp", true, true),
        std::time::Duration::from_secs(6 * 3600),
    );
    assert_eq!(
        fallback_card_head(&mut app),
        vec![
            "│ ❯  #1 tp                 ⊖ ││ status          [ disabled ]                                       │",
            "│                            ││ └ excluded from the walk, enable it on the setup tab               │",
            "│                            ││                                                                    │",
            "│                            ││ 5h usage        █████████████████████│  97% used                   │",
            "│                            ││                 0% until rotate                                    │",
            "│                            ││                                                                    │",
        ],
        "the disabled card carries no stale-data pill or failed-check line"
    );
}

/// A keyless provider chain member is never polled either: its aged cache adds
/// no `[ stale data ]` status row to its card and no `⋯` to its chain rows.
#[test]
fn a_keyless_provider_member_claims_no_failed_check_after_one_tick() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = chain_member_after_one_tick(
        &deepseek("tp", false, false),
        std::time::Duration::from_secs(6 * 3600),
    );
    assert_eq!(
        overview_chain_row(&mut app),
        vec![
            "│  ╶ 1 tp      ▰▰▰▰▰▰▰▰▰▰▰▰  97% / 95%                                                             │"
        ],
        "the Overview chain row carries no `⋯`"
    );
    assert_eq!(
        fallback_card_head(&mut app),
        vec![
            "│ ❯  #1 tp                   ││ 5h usage        █████████████████████│  97% used                   │",
            "│                            ││                 0% until rotate                                    │",
            "│                            ││                                                                    │",
        ],
        "the keyless card opens on its reading, with no stale-data status row"
    );
}

/// The Usage tab's queue chip reads the canceled verdict off the raw OAuth
/// store, the source the scheduler's election reads: a hybrid whose OAuth plan
/// is canceled (its picked reading is the provider's, which carries no plan)
/// holds no queue slot, so `b` is the queue's only member and waits one full
/// one-member gap (5h less the 90 s interval tolerance = 17910 s = `4h 58m`)
/// rather than the two-member `2h 28m`.
#[test]
fn the_queue_chip_drops_a_hybrid_canceled_only_in_the_oauth_store() {
    use crate::tui::app::Tab;
    use crate::usage::{PlanInfo, UsageInfo};
    let _home = crate::testutil::HomeSandbox::new();
    let mut hy = oauth("hy", true);
    hy.credentials = Some(hybrid_creds());
    hy.base_url = Some("https://api.deepseek.com/anthropic".into());
    hy.api_key = Some("k".into());
    hy.provider = Some(crate::providers::Provider::DeepSeek);
    let mut b = oauth("b", true);
    b.credentials = Some(hybrid_creds());
    let config = AppConfig {
        state: AppState {
            fallback_chain: vec!["hy".into(), "b".into()],
            auto_start_queue: true,
            // `hy` sits on a built-in's endpoint: keep the re-bind confirm closed.
            preset_binds_offered: Some(crate::presets::builtin_binds_digest()),
            ..AppState::default()
        },
        profiles: vec![hy, b],
    };
    let mut app = App::new(config);
    app.usage_store.lock().unwrap().insert(
        "hy".to_string(),
        UsageInfo {
            plan: Some(PlanInfo {
                subscription_status: Some("canceled".to_string()),
                ..PlanInfo::default()
            }),
            ..UsageInfo::default()
        },
    );
    app.third_party_usage_store.lock().unwrap().insert(
        "hy".to_string(),
        crate::testutil::stats_with_bars(vec![crate::testutil::bar("5h", 40.0)]),
    );
    app.auto_start_queue.lock().unwrap().last_open_at = Some(crate::usage::now_epoch_secs());
    app.tab = Tab::Usage;
    let chip = |app: &mut App, cursor: usize| {
        app.profile_cursor.set(cursor);
        rows_with(&dump(app, 100, 24), &["usage auto-start"])
    };
    assert_eq!(
        chip(&mut app, 0),
        vec![
            "│ ❯ hy                       ││ plan      api                             usage auto-start due now │"
        ],
        "the canceled hybrid holds no slot: its kick waits on its own window alone"
    );
    assert_eq!(
        chip(&mut app, 1),
        vec![
            "│   hy                       ││ plan      —                             usage auto-start in 4h 58m │"
        ],
        "`b` is the one-member queue's only slot"
    );
}

/// The #74 `stale` pill end to end: an aged `usage_cache.json` on disk, one
/// `apply_usage` (the per-tick map), then a real draw whose per-frame snapshot
/// carries that map to the Usage tab's status block. The reading is past its
/// own cadence with no deadline published, so the dot arm reads the overdue
/// wording the pill prepends — the pill's threshold is what this pins.
#[test]
fn an_aged_cache_shows_the_stale_pill_after_one_tick() {
    use crate::tui::app::Tab;
    use crate::usage::{UsageInfo, UsageWindow};
    let _home = crate::testutil::HomeSandbox::new();
    let mut o = oauth("o", false);
    o.credentials = Some(hybrid_creds());
    let config = AppConfig {
        state: AppState {
            profiles: vec!["o".into()],
            ..AppState::default()
        },
        profiles: vec![o],
    };
    let interval = config.state.refresh_interval_ms;
    let reading = UsageInfo {
        five_hour: Some(UsageWindow {
            utilization: 30.0,
            resets_at: Some("2999-01-01T00:00:00+00:00".to_string()),
        }),
        fetched_at: Some(
            crate::usage::now_ms() - 2 * crate::profile_json::stale_after_ms(interval),
        ),
        ..UsageInfo::default()
    };
    let mut app = App::new(config);
    crate::testutil::register_names(&["o"]);
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("o"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &reading,
    );
    app.usage_store
        .lock()
        .unwrap()
        .insert("o".to_string(), reading);
    app.apply_usage();
    app.tab = Tab::Usage;
    assert_eq!(
        rows_with(&dump(&app, 100, 40), &["stale"]),
        vec![
            "│                            ││ status    [ stale ] ◌ refresh overdue · read 23m ago               │"
        ],
        "the aged cache's stale pill reaches the drawn status block"
    );
}

/// C3: a reading inserted into a store shows in the very next draw, with no
/// `apply_usage` / `on_tick` between — the Overview account row reads the
/// per-frame snapshot built fresh from the stores, not a copy a tick refreshes.
/// (The Overview tab draws no header gauge, so the row is the only `87%`.)
#[test]
fn a_reading_inserted_into_a_store_shows_in_the_next_draw() {
    use crate::usage::{FetchStatus, UsageInfo, UsageWindow, epoch_secs_to_iso, now_epoch_secs};
    let _home = crate::testutil::HomeSandbox::new();
    let mut p = crate::testutil::blank_profile(&crate::profile::ProfileName::from("o"));
    // A login pair puts `o` on the OAuth leg's work list, so its row pins a
    // blank countdown slot rather than the amber not-current `⋯` mark.
    p.credentials = Some(hybrid_creds());
    let config = AppConfig {
        state: AppState {
            active_profile: Some("o".into()),
            profiles: vec!["o".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    };
    let app = App::new(config);
    let before = dump(&app, 100, 24);
    assert_eq!(
        rows_with(&before, &["87%"]),
        Vec::<String>::new(),
        "no reading seeded, the first draw shows none"
    );
    app.usage_store.lock().unwrap().insert(
        "o".to_string(),
        UsageInfo {
            five_hour: Some(UsageWindow {
                utilization: 87.0,
                // 30 s past the hour, so a second ticking over before the draw
                // still reads `1h 0m`.
                resets_at: Some(epoch_secs_to_iso(now_epoch_secs() + 3630)),
            }),
            ..UsageInfo::default()
        },
    );
    app.usage_status
        .lock()
        .unwrap()
        .insert("o".to_string(), FetchStatus::Fresh);
    let after = dump(&app, 100, 24);
    assert_eq!(
        rows_with(&after, &["87%"]),
        vec![
            "│ ❯ ✻ o              —                       [█████████░] 87% (1h 0m)         —                    │"
        ],
        "the very next draw shows the store reading on the account row"
    );
}

/// The P1 readings: float residue that must print as a whole, two decimals
/// that must not round to a fabricated whole, and a reading that rounds up.
const P1_READINGS: [f64; 3] = [1.000_000_000_000_000_9, 73.42, 99.999];

/// One Claude account per [`P1_READINGS`] entry (5h and 7d alike), all in the
/// chain, `bravo` active, and a codex roster mirroring them, so every surface
/// renders all three readings and its column of them.
fn p1_readings_app() -> App {
    let names = ["alpha", "bravo", "charlie"];
    // Logged in, so each row counts down to a refresh instead of carrying the
    // not-current mark of a cached reading nothing polls.
    let profiles: Vec<Profile> = names
        .iter()
        .map(|n| {
            let mut p = oauth(n, false);
            p.credentials = Some(hybrid_creds());
            p
        })
        .collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("bravo".into()),
            profiles: names.iter().map(|n| (*n).into()).collect(),
            fallback_chain: names.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles,
    });
    for (n, r) in names.iter().zip(P1_READINGS) {
        app.usage_store
            .lock()
            .unwrap()
            .insert((*n).to_string(), oauth_usage(r, r));
    }
    app.codex_rows = names
        .iter()
        .zip(P1_READINGS)
        .map(|(n, r)| {
            let window = Some(crate::usage::UsageWindow {
                utilization: r,
                resets_at: None,
            });
            crate::tui::app::CodexRow {
                name: format!("cx-{n}").as_str().into(),
                active: false,
                broken: false,
                plan: Some("plus".into()),
                five_hour: window.clone(),
                seven_day: window,
                resets: None,
                fetched_at: None,
            }
        })
        .collect();
    app
}

/// Every frame row below the header that prints a percentage, trailing blanks
/// trimmed.
fn pct_rows(frame: &str) -> Vec<String> {
    frame
        .lines()
        .skip(3)
        .filter(|l| l.contains('%'))
        .map(|l| l.trim_end().to_string())
        .collect()
}

/// P1 verify matrix, Overview: the Claude rows' bars, the codex band and the
/// chain panel's figures print each reading with at most two rounded decimals,
/// left-padded to their column's widest so the `%` signs align. At 34 cols (the
/// width floor) the bar is gone and the name gives cells so the bare reading
/// reads whole; at 28 the accounts table is under the floor (the 5h column
/// drops whole, pinned by `the_five_hour_bar_sheds_before_clipping_its_figure`)
/// and only the chain panel's figures print.
#[test]
fn overview_readings_keep_two_rounded_decimals_at_every_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = p1_readings_app();
    app.tab = Tab::Overview;
    let want: &[(u16, &[&str])] = &[
        (
            28,
            &[
                "│       1% / 80%           │",
                "│   73.42% / 80%           │",
                "│     100% / 80%           │",
            ],
        ),
        (
            34,
            &[
                "│ ❯   alpha   —               1% │",
                "│   ✻ bravo   —           73.42% │",
                "│     charl…  —             100% │",
                "│     cx-al…  plus            1% │",
                "│     cx-br…  plus        73.42% │",
                "│     cx-ch…  plus          100% │",
                "│       1% / 80%                 │",
                "│   73.42% / 80%                 │",
                "│     100% / 80%                 │",
            ],
        ),
        (
            45,
            &[
                "│ ❯   alpha     —           [░░░░░]     1%  │",
                "│   ✻ bravo     —           [████░] 73.42%  │",
                "│     charlie   —           [█████]   100%  │",
                "│     cx-alpha  plus            1%          │",
                "│     cx-bravo  plus        73.42%          │",
                "│     cx-char…  plus          100%          │",
                "│  ╭ 1 alpha    ▱▱▱▱▱▱▱▱▱▱▱▱      1% / 80%  │",
                "│  │ 2 bravo    ▰▰▰▰▰▰▰▰▰▰▰▱  73.42% / 80%  │",
                "│  ╰ 3 charlie  ▰▰▰▰▰▰▰▰▰▰▰▰    100% / 80%  │",
            ],
        ),
        (
            80,
            &[
                "│ ❯   alpha       —                 [░░░░░░░░░░]     1%        1%              │",
                "│   ✻ bravo       —                 [███████░░░] 73.42%    73.42%              │",
                "│     charlie     —                 [██████████]   100%      100%              │",
                "│     cx-alpha    plus                  1%                     1%              │",
                "│     cx-bravo    plus              73.42%                 73.42%              │",
                "│     cx-char…    plus                100%                   100%              │",
                "│  ╭ 1 alpha    ▱▱▱▱▱▱▱▱▱▱▱▱      1% / 80%                                     │",
                "│  │ 2 bravo    ▰▰▰▰▰▰▰▰▰▰▰▱  73.42% / 80%                                     │",
                "│  ╰ 3 charlie  ▰▰▰▰▰▰▰▰▰▰▰▰    100% / 80%                                     │",
            ],
        ),
    ];
    for (w, rows) in want {
        assert_eq!(
            pct_rows(&dump(&app, *w, 40)),
            *rows,
            "overview readings {P1_READINGS:?} at {w} cols"
        );
    }
}

/// P1 verify matrix, Usage: each window's eyebrow prints its reading with at
/// most two rounded decimals, whole with its `%`, at every width.
#[test]
fn usage_bars_keep_two_rounded_decimals_at_every_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = p1_readings_app();
    app.tab = Tab::Usage;
    let want: &[(usize, u16, [&str; 2])] = &[
        (
            0,
            28,
            [
                "│ 5h                    1% │",
                "│ 7d                    1% │",
            ],
        ),
        (
            1,
            28,
            [
                "│ 5h                73.42% │",
                "│ 7d                73.42% │",
            ],
        ),
        (
            2,
            28,
            [
                "│ 5h                  100% │",
                "│ 7d                  100% │",
            ],
        ),
        (
            0,
            45,
            [
                "│ 5h                                     1% │",
                "│ 7d                                     1% │",
            ],
        ),
        (
            1,
            45,
            [
                "│ 5h                                 73.42% │",
                "│ 7d                                 73.42% │",
            ],
        ),
        (
            2,
            45,
            [
                "│ 5h                                   100% │",
                "│ 7d                                   100% │",
            ],
        ),
        (
            0,
            80,
            [
                "│   cx-bravo           ││ 5h                                                1% │",
                "│                      ││ 7d                                                1% │",
            ],
        ),
        (
            1,
            80,
            [
                "│   cx-bravo           ││ 5h                                            73.42% │",
                "│                      ││ 7d                                            73.42% │",
            ],
        ),
        (
            2,
            80,
            [
                "│   cx-bravo           ││ 5h                                              100% │",
                "│                      ││ 7d                                              100% │",
            ],
        ),
    ];
    for (cursor, w, rows) in want {
        app.profile_cursor.set(*cursor);
        assert_eq!(
            pct_rows(&dump(&app, *w, 40)),
            *rows,
            "usage reading {} at {w} cols",
            P1_READINGS[*cursor]
        );
    }
}

/// P1 verify matrix, header: the gauge prints the active account's reading
/// with at most two rounded decimals, and where the row cannot hold it the
/// gauge drops whole rather than cutting the figure.
#[test]
fn the_header_gauge_keeps_two_rounded_decimals_at_every_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = p1_readings_app();
    app.tab = Tab::Tokens;
    app.anim_phase_ms = Some(5_000);
    let want: &[(&str, u16, &str)] = &[
        ("alpha", 28, "1%        ● status.claude.ai"),
        ("bravo", 28, "73.42%    ● status.claude.ai"),
        ("charlie", 28, "100%      ● status.claude.ai"),
        ("alpha", 45, "▝▜██████▀ alpha 1%         ● status.claude.ai"),
        ("bravo", 45, "▝▜██████▀ bravo 73.42%     ● status.claude.ai"),
        (
            "charlie",
            45,
            "▝▜██████▀ charlie 100%     ● status.claude.ai",
        ),
        (
            "alpha",
            80,
            "▝▜██████▀ alpha 1% [░░░░░░░░░░]                               ● status.claude.ai",
        ),
        (
            "bravo",
            80,
            "▝▜██████▀ bravo 73.42% [███████░░░]                           ● status.claude.ai",
        ),
        (
            "charlie",
            80,
            "▝▜██████▀ charlie 100% [██████████]                           ● status.claude.ai",
        ),
    ];
    for (active, w, row) in want {
        app.config().state.active_profile = Some((*active).into());
        let frame = dump(&app, *w, 40);
        assert_eq!(
            frame.lines().nth(1).map(str::trim_end),
            Some(*row),
            "header gauge for {active} at {w} cols"
        );
    }
}

/// A fresh tps snapshot whose `name` account carries `speed`, so the header's
/// speed suffix and the tok/s chip read off it.
fn tps_snap(name: &str, rate: f64, speed: Option<f64>) -> crate::tps::Snapshot {
    let stamp =
        chrono::DateTime::from_timestamp_millis(i64::try_from(crate::usage::now_ms()).unwrap())
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.3f+00:00")
            .to_string();
    let figures = |rate: f64, speed: Option<f64>| crate::tps::Figures {
        live: crate::tps::Figure { rate, speed },
        ..crate::tps::Figures::default()
    };
    let mut snap = crate::tps::Snapshot {
        version: crate::tps::CACHE_VERSION,
        generated_at: stamp,
        total: figures(rate, speed),
        ..crate::tps::Snapshot::default()
    };
    snap.accounts.insert(name.into(), figures(rate, speed));
    snap
}

/// The chips' shed checks charge the widest the gauge and its suffix can ever
/// render, so a chip's presence depends on the terminal width and the active
/// account's name only — never on a reading (`1%`/`73.42%`/`100%`) or a speed
/// update. Pinned at 80 (shed) and 120 (fits), across the boundary.
#[test]
fn the_chip_shed_depends_only_on_width_and_name() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = p1_readings_app();
    app.tab = Tab::Tokens;

    // No speed yet (the tok/s chip reads `—`): every reading sheds the chip at
    // 80 and keeps it at 120.
    for (w, want_chip) in [(80u16, false), (120u16, true)] {
        for active in ["alpha", "bravo", "charlie"] {
            app.config().state.active_profile = Some(active.into());
            let row = dump(&app, w, 40)
                .lines()
                .nth(1)
                .map(str::trim_end)
                .unwrap_or_default()
                .to_string();
            assert_eq!(
                row.contains("[ — tok/s ]"),
                want_chip,
                "{active} at {w} (no speed): {row:?}"
            );
        }
    }

    // A fresh speed (suffix present) must not move the chip either.
    app.set_tps(Some(tps_snap("alpha", 5.0, Some(92.4))));
    for (w, want_chip) in [(80u16, false), (120u16, true)] {
        app.config().state.active_profile = Some("alpha".into());
        let row = dump(&app, w, 40)
            .lines()
            .nth(1)
            .map(str::trim_end)
            .unwrap_or_default()
            .to_string();
        assert_eq!(
            row.contains("[ 5.0 tok/s ]"),
            want_chip,
            "alpha at {w} (speed 92.4): {row:?}"
        );
    }

    // A provider gauge carries the suffix charge too: speed None vs 92.4 flips
    // neither the chips nor the indicator at the widths the reviewer probed.
    let mut provider = App::new(AppConfig {
        state: AppState {
            active_profile: Some("z.ai".into()),
            profiles: vec!["z.ai".into()],
            ..AppState::default()
        },
        profiles: vec![Profile {
            base_url: Some("https://api.example.com".to_string()),
            api_key: Some("key".to_string()),
            ..oauth("z.ai", false)
        }],
    });
    provider.tab = Tab::Tokens;
    for w in [49u16, 57, 64, 72] {
        provider.set_tps(Some(tps_snap("z.ai", 5.0, None)));
        let idle = dump(&provider, w, 40)
            .lines()
            .nth(1)
            .map(str::trim_end)
            .unwrap_or_default()
            .to_string();
        provider.set_tps(Some(tps_snap("z.ai", 5.0, Some(92.4))));
        let busy = dump(&provider, w, 40)
            .lines()
            .nth(1)
            .map(str::trim_end)
            .unwrap_or_default()
            .to_string();
        assert_eq!(
            idle.contains("● status.claude.ai"),
            busy.contains("● status.claude.ai"),
            "indicator unchanged for the provider at {w}: {idle:?} / {busy:?}"
        );
        assert_eq!(
            idle.contains(" tok/s ]"),
            busy.contains(" tok/s ]"),
            "tok/s chip unchanged for the provider at {w}"
        );
        assert_eq!(
            idle.contains(" live ]"),
            busy.contains(" live ]"),
            "live chip unchanged for the provider at {w}"
        );
    }
}

/// The shed checks charge each chip at its figure ceiling — `[ 9999 tok/s ]`
/// and `[ 999+999 live ]` — so a rate (none → 67.2 → 12345) or count (9 → 10)
/// update leaves presence unchanged; only a resize flips it.
#[test]
fn the_chip_shed_charges_the_figure_ceilings() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![oauth("uwuclxdy", false)],
    });
    app.tab = Tab::Tokens;
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), oauth_usage(42.0, 42.0));

    // 100..=104: the ceiling charges shed the tok/s chip and keep the live
    // chip, whatever the rate and count.
    for w in 100u16..=104 {
        for rate in [None, Some(67.2), Some(12_345.0)] {
            for live in [9usize, 10] {
                app.set_tps(rate.map(|r| tps_snap("uwuclxdy", r, None)));
                app.set_live_sessions(crate::live_sessions::LiveTally::of(
                    (0..live).map(|i| crate::testutil::live_row(&format!("4242-{i}"), "uwuclxdy")),
                ));
                let row = dump(&app, w, 40)
                    .lines()
                    .nth(1)
                    .map(str::trim_end)
                    .unwrap_or_default()
                    .to_string();
                assert!(
                    !row.contains(" tok/s ]"),
                    "tok/s chip sheds at {w} for rate {rate:?}, live {live}: {row:?}"
                );
                assert!(
                    row.contains(" live ]"),
                    "live chip holds at {w} for rate {rate:?}, live {live}: {row:?}"
                );
            }
        }
    }

    // A resize across the boundary flips the tok/s chip on.
    app.set_tps(Some(tps_snap("uwuclxdy", 67.2, None)));
    let row = dump(&app, 105, 40)
        .lines()
        .nth(1)
        .map(str::trim_end)
        .unwrap_or_default()
        .to_string();
    assert!(
        row.contains(" tok/s ]"),
        "the tok/s chip appears past the boundary at 105: {row:?}"
    );
}

/// One account with a 73.42% reading and one whose 5h window is absent but
/// 7d present, so the bare 5h column renders a reading beside a `—`.
fn p1_dash_app() -> App {
    let names = ["alpha", "bravo"];
    // Logged in, so neither row carries the not-current mark.
    let profiles: Vec<Profile> = names
        .iter()
        .map(|n| {
            let mut p = oauth(n, false);
            p.credentials = Some(hybrid_creds());
            p
        })
        .collect();
    let app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("bravo".into()),
            profiles: names.iter().map(|n| (*n).into()).collect(),
            fallback_chain: names.iter().map(|n| (*n).into()).collect(),
            ..AppState::default()
        },
        profiles,
    });
    app.usage_store.lock().unwrap().insert(
        "alpha".to_string(),
        crate::usage::UsageInfo {
            five_hour: None,
            seven_day: Some(crate::usage::UsageWindow {
                utilization: 10.0,
                resets_at: None,
            }),
            ..crate::usage::UsageInfo::default()
        },
    );
    app.usage_store
        .lock()
        .unwrap()
        .insert("bravo".to_string(), oauth_usage(73.42, 10.0));
    app
}

#[test]
fn the_bare_band_pads_the_no_data_dash_to_the_label_width() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;
    let mut app = p1_dash_app();
    app.tab = Tab::Overview;
    let want: &[(u16, [&str; 2])] = &[
        (
            34,
            [
                "│ ❯   alpha   —                — │",
                "│   ✻ bravo   —           73.42% │",
            ],
        ),
        (
            45,
            [
                "│ ❯   alpha     —                        —  │",
                "│   ✻ bravo     —           [████░] 73.42%  │",
            ],
        ),
        (
            64,
            [
                "│ ❯   alpha      —                        —   10%              │",
                "│   ✻ bravo      —           [████░] 73.42%   10%              │",
            ],
        ),
        (
            80,
            [
                "│ ❯   alpha        —                                   —     10%               │",
                "│   ✻ bravo        —                 [███████░░░] 73.42%     10%               │",
            ],
        ),
    ];
    for (w, rows) in want {
        let got: Vec<String> = dump(&app, *w, 40)
            .lines()
            .filter(|r| {
                (r.contains("alpha") || r.contains("bravo")) && !r.contains("╭") && !r.contains("╰")
            })
            .map(|r| r.trim_end().to_string())
            .collect();
        assert_eq!(
            got, *rows,
            "the no-window dash aligns with the reading at {w}"
        );
    }
}

/// The footer's first hint derives from the same pane predicate the keys use:
/// `←→ tabs` at rest, `← back` in every descended pane.
#[test]
fn the_footer_nav_hint_tracks_the_pane_state() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::{ConfigFocus, StatusFocus};
    let mut app = setup_app();
    assert!(
        footer_of(&dump(&app, 120, 30)).starts_with("←→ tabs"),
        "at rest the hint is the tab switch"
    );

    crate::tui::app::handle_key(
        &mut app,
        crate::testutil::key(ratatui::crossterm::event::KeyCode::Enter),
    );
    assert_eq!(
        app.config_focus,
        ConfigFocus::Actions,
        "descended into the editable pane"
    );
    assert!(
        footer_of(&dump(&app, 120, 30)).starts_with("← back"),
        "the descended editable pane shows the ascend hint"
    );

    // A descended read-only pane shows the same `← back`.
    app.tab = crate::tui::app::Tab::Status;
    app.status.focus = StatusFocus::Detail;
    assert!(
        footer_of(&dump(&app, 120, 30)).starts_with("← back"),
        "the descended read-only pane shows the ascend hint"
    );
}

/// The Config tab's typed editor keeps the selected row's `BG_HOVER` tint over
/// the same cells the row tints at rest, and paints no `BG_SUNKEN` buffer.
#[test]
fn an_editing_config_row_keeps_the_selection_tint() {
    use crate::tui::app::{GLOBAL_CONFIG_ROWS, GlobalConfigRow, SeededInput, Tab};
    let _home = crate::testutil::HomeSandbox::new();
    for tier in [
        crate::tui::theme::Tier::Full,
        crate::tui::theme::Tier::Compatible,
    ] {
        let _tier = crate::testutil::TierSandbox::new(tier);
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: Vec::new(),
        });
        app.tab = Tab::Config;
        app.global_config_cursor = GLOBAL_CONFIG_ROWS
            .iter()
            .position(|r| *r == GlobalConfigRow::RefreshInterval)
            .unwrap();
        let tinted = |app: &App| {
            let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
            term.draw(|f| super::draw(f, app)).unwrap();
            let buf = term.backend().buffer().clone();
            let rows = crate::testutil::buffer_rows(&buf);
            let y = rows
                .iter()
                .position(|r| r.contains("refresh") && !r.contains("refresh spent"))
                .unwrap_or_else(|| panic!("no refresh row:\n{}", rows.join("\n")));
            let hover: Vec<u16> = (0..100u16)
                .filter(|x| buf[(*x, y as u16)].bg == crate::tui::theme::bg_hover())
                .collect();
            let sunken: Vec<u16> = (0..100u16)
                .filter(|x| buf[(*x, y as u16)].bg == crate::tui::theme::bg_sunken())
                .collect();
            (hover, sunken)
        };
        let (rest_hover, _) = tinted(&app);
        assert!(
            !rest_hover.is_empty(),
            "the selected row is tinted at rest ({tier:?})"
        );
        app.refresh_interval_draft = Some(SeededInput::new("90"));
        let (edit_hover, edit_sunken) = tinted(&app);
        assert!(
            edit_sunken.is_empty(),
            "the editor paints no BG_SUNKEN cell ({tier:?})"
        );
        assert_eq!(
            edit_hover, rest_hover,
            "the editing row keeps the selection tint over the same cells ({tier:?})"
        );
    }
}

/// A box as (top, bottom, left, right) char indices into a frame's rows.
type CharBox = (usize, usize, usize, usize);

/// The empty-state frame inside the pane titled `title`: the frame's corners
/// plus the pane's content box, the pane's interior inside its one-cell
/// padding columns.
fn empty_frame_in_pane(rows: &[Vec<char>], title: &str) -> (CharBox, CharBox) {
    let title_row = rows
        .iter()
        .position(|r| r.iter().collect::<String>().contains(title))
        .unwrap_or_else(|| panic!("a pane titled {title:?}"));
    let title_at = rows[title_row]
        .iter()
        .collect::<String>()
        .find(title)
        .map(|byte| {
            rows[title_row].iter().collect::<String>()[..byte]
                .chars()
                .count()
        })
        .unwrap_or_default();
    let pane_left = (0..title_at)
        .rev()
        .find(|&c| rows[title_row][c] == '╭')
        .expect("the pane's top-left corner");
    let pane_right = (title_at..rows[title_row].len())
        .find(|&c| rows[title_row][c] == '╮')
        .expect("the pane's top-right corner");
    let pane_bottom = (title_row + 1..rows.len())
        .find(|&r| rows[r][pane_left] == '╰')
        .expect("the pane's bottom edge");
    let (top, left) = (title_row + 1..pane_bottom)
        .find_map(|r| {
            (pane_left + 1..pane_right)
                .find(|&c| rows[r][c] == '╭')
                .map(|c| (r, c))
        })
        .expect("an empty-state frame inside the pane");
    let right = (left + 1..pane_right)
        .find(|&c| rows[top][c] == '╮')
        .expect("the frame's top-right corner");
    let bottom = (top + 1..pane_bottom)
        .find(|&r| rows[r][left] == '╰')
        .expect("the frame's bottom edge");
    (
        (top, bottom, left, right),
        (
            title_row + 1,
            pane_bottom - 1,
            pane_left + 2,
            pane_right - 2,
        ),
    )
}

/// Assert the empty-state frame in pane `title` holds exactly `lines` and sits
/// centred in the pane, sized to its copy rather than filling the pane.
fn assert_centred_empty_state(app: &App, w: u16, h: u16, title: &str, lines: &[&str]) {
    let rows: Vec<Vec<char>> = dump(app, w, h)
        .lines()
        .map(|r| r.chars().collect())
        .collect();
    let ((top, bottom, left, right), (box_top, box_bottom, box_left, box_right)) =
        empty_frame_in_pane(&rows, title);
    let inside: Vec<String> = (top + 1..bottom)
        .map(|r| {
            rows[r][left + 1..right]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(inside, lines, "{title} at {w}x{h}");
    let widest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let span = right - left + 1;
    assert!(
        span <= widest + 8,
        "{title} at {w}x{h}: the frame spans {span} cells for {widest}-cell copy"
    );
    let (gap_l, gap_r) = (left - box_left, box_right - right);
    let (gap_t, gap_b) = (top - box_top, box_bottom - bottom);
    assert!(
        gap_l.abs_diff(gap_r) <= 1 && gap_t.abs_diff(gap_b) <= 1,
        "{title} at {w}x{h}: gaps left {gap_l} right {gap_r} top {gap_t} bottom {gap_b}"
    );
}

/// An empty accounts list draws its frame centred in the pane, sized to the
/// copy, at several terminal sizes.
#[test]
fn the_empty_accounts_frame_sits_centred_in_its_pane() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    for (w, h) in [(90, 20), (120, 30), (60, 24)] {
        assert_centred_empty_state(
            &app,
            w,
            h,
            "ACCOUNTS",
            &["no accounts yet", "n to create one"],
        );
    }
}

/// An empty Models list draws the framed empty state with the key that can
/// change what it shows: the period lens, or the action menu under a filter.
#[test]
fn an_empty_models_list_draws_a_centred_frame_with_a_working_key() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tokens::TokenStats;
    use crate::tui::app::{TokenFilter, TokenView};
    let profiles = vec![oauth("uwuclxdy", true)];
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: names,
            ..AppState::default()
        },
        profiles,
    });
    app.tab = Tab::Tokens;
    app.token_view = TokenView::Models;
    app.token_stats = Some(TokenStats::default());
    assert_centred_empty_state(
        &app,
        100,
        24,
        "MODELS",
        &["no model usage yet", "t to change the period"],
    );
    app.token_filter = TokenFilter::Claude;
    assert_centred_empty_state(
        &app,
        140,
        24,
        "MODELS",
        &["no models match the filter", "a to change the filter"],
    );
    // A selector too narrow for the copy keeps the frame inside the pane and
    // wraps the copy at its spaces inside the frame.
    assert_centred_empty_state(
        &app,
        100,
        24,
        "MODELS",
        &["no models match the", "filter", "a to change the filter"],
    );
}

/// An unreadable token cache renders as its path with a `[ failed ]` pill:
/// the path dim, the brackets dim, the word danger + bold.
#[test]
fn an_unreadable_token_cache_renders_a_failed_pill() {
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_stats = None;
    app.tokens_failed = true;
    let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows = crate::testutil::buffer_rows(&buf);
    let y = rows
        .iter()
        .position(|r| r.contains("stats-cache.json"))
        .expect("the cache row");
    let row: String = rows[y]
        .trim()
        .trim_start_matches('│')
        .trim_end_matches('│')
        .trim()
        .to_string();
    assert_eq!(row, "~/.claude/stats-cache.json  [ failed ]");
    let x_of = |needle: &str| -> u16 {
        let byte = rows[y].find(needle).expect("needle on the row");
        u16::try_from(rows[y][..byte].chars().count()).unwrap()
    };
    let cell = |x: u16| buf.cell((x, u16::try_from(y).unwrap())).unwrap().clone();
    let path = cell(x_of("~/.claude"));
    assert_eq!(path.fg, crate::tui::theme::text_dim_color(), "path");
    let open = cell(x_of("[ failed"));
    assert_eq!(open.fg, crate::tui::theme::text_dim_color(), "open bracket");
    let word = cell(x_of("failed"));
    assert_eq!(word.fg, crate::tui::theme::danger_color(), "pill word");
    assert!(
        word.modifier.contains(ratatui::style::Modifier::BOLD),
        "pill word bold"
    );
}

/// `↵` toggles the failed cache's cause line on and off, one line below the
/// pill; the cause reads ` └ <cause>` one cell right of the path, with the
/// `└ ` leader in `LINE` and the cause in `DANGER`.
#[test]
fn enter_toggles_the_failed_cache_cause_line() {
    use crate::tui::app::handle_key;
    use ratatui::crossterm::event::KeyCode;
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    app.tab = Tab::Tokens;
    app.token_stats = None;
    app.tokens_failed = true;
    app.tokens_failed_cause = Some(crate::tokens::TokensLoadError::Missing);

    let draw = |app: &App| -> (ratatui::buffer::Buffer, Vec<String>) {
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| super::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows = crate::testutil::buffer_rows(&buf);
        (buf, rows)
    };
    let cache_row = |rows: &[String]| {
        rows.iter()
            .position(|r| r.contains("stats-cache.json"))
            .expect("the cache row")
    };

    let (_, rows) = draw(&app);
    assert!(
        !rows[cache_row(&rows) + 1].contains("no such file"),
        "cause hidden before enter"
    );

    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let (buf, rows) = draw(&app);
    let cache_y = cache_row(&rows);
    let content_start = rows[cache_y].find('~').expect("the pill path");
    let cause_y = cache_y + 1;
    let cause = rows[cause_y][content_start..]
        .trim_end_matches([' ', '│'])
        .to_string();
    assert_eq!(cause, " └ no such file");
    let y = u16::try_from(cause_y).unwrap();
    let x_of = |needle: &str| -> u16 {
        let byte = rows[cause_y].find(needle).expect("needle on the cause row");
        u16::try_from(rows[cause_y][..byte].chars().count()).unwrap()
    };
    let leader = buf.cell((x_of("└"), y)).unwrap().clone();
    assert_eq!(leader.fg, crate::tui::theme::line_color(), "leader LINE");
    let word = buf.cell((x_of("no such file"), y)).unwrap().clone();
    assert_eq!(word.fg, crate::tui::theme::danger_color(), "cause DANGER");

    handle_key(&mut app, crate::testutil::key(KeyCode::Enter));
    let (_, rows) = draw(&app);
    assert!(
        !rows[cache_row(&rows) + 1].contains("no such file"),
        "cause hidden after the second enter"
    );
}

/// The empty-state frame is sized to its copy: an exact fit fills a 17x4 pane
/// corner to corner, a pane one cell wider and taller centres it, and a pane
/// one cell too narrow falls back to the bare centred copy with the action
/// line still showing.
#[test]
fn the_empty_state_frame_fits_exactly_and_clamps_on_a_small_pane() {
    let draw = |w: u16, h: u16| -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            super::panes::empty_state(f, f.area(), "no accounts yet", "n", "to create one")
        })
        .unwrap();
        crate::testutil::buffer_rows(term.backend().buffer())
    };

    let rows = draw(17, 4);
    assert_eq!(rows[0], "╭───────────────╮");
    assert_eq!(rows[1], "│no accounts yet│");
    assert_eq!(rows[2], "│n to create one│");
    assert_eq!(rows[3], "╰───────────────╯");

    let rows = draw(18, 5);
    assert_eq!(rows[0], "╭───────────────╮ ");
    assert_eq!(rows[1], "│no accounts yet│ ");
    assert_eq!(rows[2], "│n to create one│ ");
    assert_eq!(rows[3], "╰───────────────╯ ");
    assert_eq!(rows[4], " ".repeat(18));

    // Without a frame the copy re-wraps at the pane's own width: both lines
    // fit whole in 16 cells, so the bare copy takes 2 rows, centred (an odd
    // leftover cell sits on the left, as ratatui's centre alignment puts it).
    let rows = draw(16, 4);
    assert_eq!(rows[0], " ".repeat(16));
    assert_eq!(rows[1], " no accounts yet");
    assert_eq!(rows[2], " n to create one");
    assert_eq!(rows[3], " ".repeat(16));
}

/// A pane too small for the frame shows the bare copy wrapped at its own
/// width; when even that runs taller than the pane, the hint goes whole and the
/// action line keeps its key: the key line is the one that must never clip.
#[test]
fn the_bare_empty_state_keeps_the_action_line_before_the_hint() {
    let draw = |w: u16, h: u16| -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            super::panes::empty_state(f, f.area(), "no accounts yet", "n", "to create one")
        })
        .unwrap();
        crate::testutil::buffer_rows(term.backend().buffer())
    };

    // 16x3: both lines fit whole at width 16, so nothing drops.
    let rows = draw(16, 3);
    assert_eq!(
        rows,
        vec![
            " no accounts yet".to_string(),
            " n to create one".to_string(),
            " ".repeat(16),
        ]
    );

    // 16x1: one row holds only the action line.
    assert_eq!(draw(16, 1), vec![" n to create one".to_string()]);

    // 12x3: the hint wraps to 2 rows and the action to 2; the hint cannot fit
    // whole beside the action, so it drops whole, never cut to a fragment.
    assert_eq!(
        draw(12, 3),
        vec![
            " n to create".to_string(),
            "     one    ".to_string(),
            " ".repeat(12),
        ]
    );

    // 10x2: the action alone wraps to 2 rows and fills the pane.
    assert_eq!(
        draw(10, 2),
        vec!["   n to   ".to_string(), "create one".to_string()]
    );

    // 10x1: the action's first row, which carries the key.
    assert_eq!(draw(10, 1), vec!["   n to   ".to_string()]);
}

/// The interior rows of the first pane titled `title`, each trimmed, after
/// asserting every non-empty row sits centred between the side borders (left
/// and right gaps within one cell of each other).
fn pane_interior_rows(app: &App, w: u16, h: u16, title: &str) -> Vec<String> {
    pane_interior_raw(app, w, h, title)
        .into_iter()
        .map(|raw| {
            let text = raw.trim();
            if !text.is_empty() {
                let left = raw.chars().take_while(|c| *c == ' ').count();
                let right = raw.chars().rev().take_while(|c| *c == ' ').count();
                assert!(
                    left.abs_diff(right) <= 1,
                    "{title} at {w}x{h}: {raw:?} is not centred ({left} vs {right})"
                );
            }
            text.to_string()
        })
        .collect()
}

/// The raw interior rows of the first pane titled `title`: the text between
/// its side borders on every row below its top border, down to its bottom
/// border.
fn pane_interior_raw(app: &App, w: u16, h: u16, title: &str) -> Vec<String> {
    let screen = dump(app, w, h);
    let rows: Vec<&str> = screen.lines().collect();
    let head = format!("╭─ {title} ");
    let top = rows
        .iter()
        .position(|r| r.contains(&head))
        .unwrap_or_else(|| panic!("no {title} pane at {w}x{h}:\n{screen}"));
    let col = rows[top].chars().position(|c| c == '╭').unwrap();
    rows[top + 1..]
        .iter()
        .take_while(|r| r.chars().nth(col) != Some('╰'))
        .map(|r| {
            let cells: Vec<char> = r.chars().skip(col + 1).collect();
            let end = cells.iter().position(|&c| c == '│').unwrap_or(cells.len());
            cells[..end].iter().collect::<String>()
        })
        .collect()
}

/// On a 20-column terminal the accounts pane is too small for the frame: the
/// bare copy re-wraps at the pane's width and keeps the whole action line.
#[test]
fn a_20_column_terminal_keeps_the_whole_empty_action_line() {
    let _home = crate::testutil::HomeSandbox::new();
    for (tab, title) in [(Tab::Overview, "ACCOUNTS"), (Tab::Usage, "USAGE")] {
        let mut app = App::new(AppConfig {
            state: AppState::default(),
            profiles: vec![],
        });
        app.tab = tab;
        let shown: Vec<String> = pane_interior_rows(&app, 20, 8, title)
            .into_iter()
            .filter(|r| !r.is_empty())
            .collect();
        assert_eq!(shown, ["no accounts yet", "n to create one"], "{title}");
    }
}

/// A zero-width or zero-height pane draws nothing and does not panic.
#[test]
fn the_empty_state_draws_nothing_in_a_zero_sized_pane() {
    for (w, h) in [(0u16, 3u16), (5, 0), (0, 0)] {
        let mut term = Terminal::new(TestBackend::new(6, 4)).unwrap();
        term.draw(|f| {
            let area = ratatui::layout::Rect {
                x: 1,
                y: 1,
                width: w,
                height: h,
            };
            super::panes::empty_state(f, area, "no accounts yet", "n", "to create one")
        })
        .unwrap();
        let rows = crate::testutil::buffer_rows(term.backend().buffer());
        assert!(
            rows.iter().all(|r| r.trim().is_empty()),
            "{w}x{h} drew {rows:?}"
        );
    }
}

/// The Status, Services and Fallback framed empties sit centred in their
/// selector panes, the copy wrapping inside the frame where the pane is narrow;
/// the delegates empty's centred frame is pinned in the services render suite.
#[test]
fn the_framed_empty_states_sit_centred_in_their_panes() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut status = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    status.tab = Tab::Status;
    assert_centred_empty_state(
        &status,
        100,
        24,
        "INCIDENTS",
        &["no status data yet", "r to fetch"],
    );
    assert_centred_empty_state(
        &status,
        70,
        24,
        "INCIDENTS",
        &["no status data", "yet", "r to fetch"],
    );

    let mut services = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    services.tab = Tab::Services;
    assert_centred_empty_state(
        &services,
        100,
        24,
        "SERVICES",
        &["no services yet", "r to run"],
    );
    assert_centred_empty_state(
        &services,
        64,
        24,
        "SERVICES",
        &["no services", "yet", "r to run"],
    );

    let mut fallback = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    fallback.tab = Tab::Fallback;
    assert_centred_empty_state(
        &fallback,
        64,
        24,
        "CHAIN",
        &["no accounts", "yet", "n to create", "one"],
    );
}

/// On a phone-width stacked selector the pane is too short for its frame: the
/// copy renders bare and centred, and the action line still shows.
#[test]
fn the_empty_state_keeps_its_action_line_on_a_short_pane() {
    let _home = crate::testutil::HomeSandbox::new();
    let action_in =
        |app: &App, needle: &str| dump(app, 45, 20).lines().any(|row| row.contains(needle));

    let mut status = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    status.tab = Tab::Status;
    assert!(action_in(&status, "r to fetch"), "status action line");
    assert_eq!(
        pane_interior_rows(&status, 45, 20, "INCIDENTS"),
        ["no status data yet", "r to fetch", ""],
        "status rows"
    );

    let mut services = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![],
    });
    services.tab = Tab::Services;
    assert!(action_in(&services, "r to run"), "services action line");
    assert_eq!(
        pane_interior_rows(&services, 45, 20, "SERVICES"),
        ["no services yet", "r to run", ""],
        "services rows"
    );
}

fn header_app(tab: crate::tui::app::Tab) -> App {
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: vec![oauth("work", false)],
    });
    app.tab = tab;
    app
}

/// The cell column where `needle` starts on `row`, counted in cells.
fn cell_col(row: &str, needle: &str) -> Option<usize> {
    row.find(needle).map(|at| row[..at].chars().count())
}

/// Which service chips a no-art header shows depends on the terminal width
/// alone: switching tabs at a fixed width never shows or hides a chip.
#[test]
fn the_no_art_chips_hold_across_a_tab_switch() {
    use crate::tui::app::Tab;
    let _home = crate::testutil::HomeSandbox::new();
    let tabs = [
        Tab::Overview,
        Tab::Usage,
        Tab::Tokens,
        Tab::Setup,
        Tab::Fallback,
        Tab::Config,
        Tab::Status,
        Tab::Services,
    ];
    for width in 40..=70u16 {
        let chips: Vec<(bool, bool)> = tabs
            .iter()
            .map(|&tab| {
                let frame = dump(&header_app(tab), width, 13);
                let row0 = frame.lines().next().unwrap_or_default().to_string();
                (row0.contains("[ shunt ]"), row0.contains("[ daemon ]"))
            })
            .collect();
        assert!(
            chips.windows(2).all(|pair| pair[0] == pair[1]),
            "at {width} columns the chips change with the tab: {chips:?}"
        );
    }
}

/// The service chips outrank the full tab strip: at 80 columns the tab bar
/// collapses to its overflow form and both chips keep the right edge.
#[test]
fn the_no_art_header_keeps_both_chips_beside_a_collapsed_tab_bar() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);
    let frame = dump(&app, 80, 13);
    let rows: Vec<&str> = frame.lines().collect();
    let left = format!("clauth v{}  •  overview  ›", env!("CARGO_PKG_VERSION"));
    let chips = "[ shunt ]  [ daemon ]";
    let gap = 80 - left.chars().count() - chips.chars().count();
    assert_eq!(rows[0], format!("{left}{}{chips}", " ".repeat(gap)));
}

/// The two-row header at 80x13: brand and version at column 0, the no-logo
/// separator, the overflow tabs, both chips on the right edge, and the status
/// line below. Whole rows by equality.
#[test]
fn the_no_art_header_at_eighty_by_thirteen() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);
    let frame = dump(&app, 80, 13);
    let rows: Vec<&str> = frame.lines().collect();
    let left = format!("clauth v{}  •  overview  ›", env!("CARGO_PKG_VERSION"));
    let chips = "[ shunt ]  [ daemon ]";
    let gap = 80 - left.chars().count() - chips.chars().count();
    assert_eq!(rows[0], format!("{left}{}{chips}", " ".repeat(gap)));
    assert_eq!(
        rows[1],
        format!("{:<62}● status.claude.ai", "[ 0 live ]  [ — tok/s ]")
    );
}

/// The two-row header at 36x24 (under the art's fit width): same shape, the
/// status line left of the live/tok-s chips' budget. The row is 30 cells, so
/// neither chip fits and the overflow bar stands whole.
#[test]
fn the_no_art_header_at_thirty_six_by_twenty_four() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);
    let frame = dump(&app, 36, 24);
    let rows: Vec<&str> = frame.lines().collect();
    assert_eq!(
        rows[0],
        format!(
            "{:<36}",
            format!("clauth v{}  •  overview  ›", env!("CARGO_PKG_VERSION"))
        )
    );
    assert_eq!(rows[1], format!("{:<18}● status.claude.ai", ""));
}

/// The no-art row's shed ladder, each seam pinned on both sides by whole-row
/// equality: the `[ herdr ]` tag, then the tab bar's collapse to its overflow
/// form, then the shunt chip, then the daemon chip.
///
/// The spans: `clauth` (6) + ` v<version>` (8) = 14, the no-logo separator
/// `  •  ` (5), the full strip 73 (8 labels, seven 3-cell separators), the
/// widest overflow bar 14 (`‹  fallback  ›`, the middle tab), the tag
/// `  [ herdr ]` (11), the 3-cell gap before a chip set, both chips
/// `[ shunt ]` (9) + `  ` (2) + `[ daemon ]` (10) = 21, the daemon chip (10).
/// The collapse and the chip seams charge the widest bar over every tab, so a
/// tab switch never moves one.
#[test]
fn the_no_art_row_sheds_the_tag_then_collapses_then_the_chips() {
    let _home = crate::testutil::HomeSandbox::new();
    let version = env!("CARGO_PKG_VERSION");
    let strip = "overview   usage   tokens   setup   fallback   config   status   services";
    let bar = "overview  ›";
    let chips = "[ shunt ]  [ daemon ]";
    let daemon = "[ daemon ]";

    // 6 + 8 + 11 + 5 + 73 + 3 + 21 = 127: the tag rides only while the full
    // strip and both chips fit beside it.
    let herdr = header_app(crate::tui::app::Tab::Overview).with_herdr_mode(true);
    let at = dump(&herdr, 127, 13);
    let at: Vec<&str> = at.lines().collect();
    assert_eq!(
        at[0],
        format!(
            "clauth  [ herdr ] v{version}  •  {strip}{}{chips}",
            " ".repeat(3)
        )
    );
    // Without the tag the chips keep the right edge, 13 cells off the tabs.
    let off = dump(&herdr, 126, 13);
    let off: Vec<&str> = off.lines().collect();
    assert_eq!(
        off[0],
        format!("clauth v{version}  •  {strip}{}{chips}", " ".repeat(13))
    );

    // 6 + 8 + 5 + 73 + 3 + 21 = 116: the full strip with both chips. One
    // column narrower and the bar collapses to its widest overflow form,
    // 6 + 8 + 5 + 14 + 3 + 21 = 57, while both chips stay.
    let app = header_app(crate::tui::app::Tab::Overview);
    let both = dump(&app, 116, 13);
    let both: Vec<&str> = both.lines().collect();
    assert_eq!(
        both[0],
        format!("clauth v{version}  •  {strip}{}{chips}", " ".repeat(3))
    );
    let collapsed = dump(&app, 115, 13);
    let collapsed: Vec<&str> = collapsed.lines().collect();
    assert_eq!(
        collapsed[0],
        format!("clauth v{version}  •  {bar}{}{chips}", " ".repeat(64))
    );

    // At 57 the shunt chip is the next to go; one column narrower and only
    // the daemon chip rides the row (6 + 8 + 5 + 14 + 3 + 10 = 46), 16 cells
    // off the bar.
    let shunt_at = dump(&app, 57, 13);
    let shunt_at: Vec<&str> = shunt_at.lines().collect();
    assert_eq!(
        shunt_at[0],
        format!("clauth v{version}  •  {bar}{}{chips}", " ".repeat(6))
    );
    let shunt_gone = dump(&app, 56, 13);
    let shunt_gone: Vec<&str> = shunt_gone.lines().collect();
    assert_eq!(
        shunt_gone[0],
        format!("clauth v{version}  •  {bar}{}{daemon}", " ".repeat(16))
    );

    // At 46 the daemon chip is the last to fit; one column narrower sheds it
    // and the bar alone reads 6 + 8 + 5 + 14 = 33 cells.
    let daemon_at = dump(&app, 46, 13);
    let daemon_at: Vec<&str> = daemon_at.lines().collect();
    assert_eq!(
        daemon_at[0],
        format!("clauth v{version}  •  {bar}{}{daemon}", " ".repeat(6))
    );
    let no_chip = dump(&app, 45, 13);
    let no_chip: Vec<&str> = no_chip.lines().collect();
    assert_eq!(
        no_chip[0],
        format!("{:<45}", format!("clauth v{version}  •  {bar}"))
    );
    let bar_at = dump(&app, 33, 13);
    let bar_at: Vec<&str> = bar_at.lines().collect();
    assert_eq!(
        bar_at[0],
        format!("{:<33}", format!("clauth v{version}  •  {bar}"))
    );
}

/// Under the widest overflow bar's reserved slot (33 columns) the bar and its
/// separator drop whole rather than a label cut mid-word; brand and version
/// still hold the row.
#[test]
fn the_no_art_bar_drops_whole_below_its_reserved_width() {
    let _home = crate::testutil::HomeSandbox::new();
    let version = env!("CARGO_PKG_VERSION");
    let left = format!("clauth v{version}");
    for width in [20usize, 29, 32] {
        let app = header_app(crate::tui::app::Tab::Overview);
        let frame = dump(&app, width as u16, 13);
        let rows: Vec<&str> = frame.lines().collect();
        assert_eq!(rows[0], format!("{left:<width$}"), "{width} columns");
    }
}

/// The overflow bar's chevrons follow the active tab: none to the left at the
/// first tab, both around a middle one, none to the right at the last.
#[test]
fn the_no_art_overflow_bar_marks_the_active_tabs_edges() {
    let _home = crate::testutil::HomeSandbox::new();
    let version = env!("CARGO_PKG_VERSION");
    for (tab, bar) in [
        (crate::tui::app::Tab::Overview, "overview  ›"),
        (crate::tui::app::Tab::Tokens, "‹  tokens  ›"),
        (crate::tui::app::Tab::Services, "‹  services"),
    ] {
        let app = header_app(tab);
        let frame = dump(&app, 36, 24);
        let rows: Vec<&str> = frame.lines().collect();
        assert_eq!(
            rows[0],
            format!("{:<36}", format!("clauth v{version}  •  {bar}")),
            "{tab:?}"
        );
    }
}

/// The art header at 80x24 and at its exact fit width, 37x14
/// (10 logo + 6 brand + 8 version + 3 gap + 10 daemon chip): whole rows by
/// equality, so the three-row shape is pinned above its gate too.
#[test]
fn the_art_header_rows_at_twenty_four_rows_and_at_the_exact_fit() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);
    let version = env!("CARGO_PKG_VERSION");

    let wide = dump(&app, 80, 24);
    let wide: Vec<&str> = wide.lines().collect();
    // 10 logo + 14 brand+version + 35 gap + 21 chips = 80.
    assert_eq!(
        wide[0],
        format!(
            " ▐▛███▛█  clauth v{version}{}[ shunt ]  [ daemon ]",
            " ".repeat(35)
        )
    );
    assert_eq!(wide[2], format!("{:<80}", " ▝▝   ▝▝  overview  ›"));

    let fit = dump(&app, 37, 14);
    let fit: Vec<&str> = fit.lines().collect();
    assert_eq!(
        fit[0],
        format!(
            "{:<37}",
            format!(" ▐▛███▛█  clauth v{version}   [ daemon ]")
        )
    );
    assert_eq!(fit[2], format!("{:<37}", " ▝▝   ▝▝  overview  ›"));
}

/// The art header needs the art's rows plus a usable body: under 14 rows the
/// header drops the art and carries the tabs on its brand row.
#[test]
fn the_art_header_needs_fourteen_rows() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);

    let tall = dump(&app, 80, 14);
    let tall: Vec<&str> = tall.lines().collect();
    assert_eq!(
        cell_col(tall[0], "clauth"),
        Some(10),
        "at 14 rows the brand sits right of the art: {tall:?}"
    );
    assert!(
        !tall[0].contains("overview") && tall[2].contains("overview"),
        "at 14 rows the tabs keep their own row: {tall:?}"
    );

    let short = dump(&app, 80, 13);
    let short: Vec<&str> = short.lines().collect();
    assert!(
        cell_col(short[0], "clauth").is_some_and(|c| c < 10),
        "at 13 rows no art sits left of the brand: {short:?}"
    );
    assert!(
        short[0].contains("overview"),
        "at 13 rows the active tab rides the brand row: {short:?}"
    );
    assert!(
        short[1].contains("status.claude.ai"),
        "the status line keeps the second row: {short:?}"
    );
}

/// The art header needs width for the art plus brand, version and the daemon
/// chip with the content gap; one column less drops the art.
#[test]
fn the_art_header_needs_room_for_brand_version_and_the_daemon_chip() {
    let _home = crate::testutil::HomeSandbox::new();
    let app = header_app(crate::tui::app::Tab::Overview);
    let fit = 10
        + "clauth".len()
        + format!(" v{}", env!("CARGO_PKG_VERSION")).len()
        + 3
        + "[ daemon ]".len();
    let fit = u16::try_from(fit).expect("narrow");

    let wide = dump(&app, fit, 24);
    let wide: Vec<&str> = wide.lines().collect();
    assert_eq!(
        cell_col(wide[0], "clauth"),
        Some(10),
        "at {fit} columns the art fits: {wide:?}"
    );
    assert!(
        wide[0].contains("[ daemon ]"),
        "at {fit} columns the daemon chip fits beside the art: {wide:?}"
    );

    let narrow = dump(&app, fit - 1, 24);
    let narrow: Vec<&str> = narrow.lines().collect();
    assert!(
        cell_col(narrow[0], "clauth").is_some_and(|c| c < 10),
        "at {} columns the art drops: {narrow:?}",
        fit - 1
    );
    assert!(
        narrow[0].contains("overview"),
        "at {} columns the active tab rides the brand row: {narrow:?}",
        fit - 1
    );
    assert!(
        narrow[0].contains(&format!("v{}", env!("CARGO_PKG_VERSION"))),
        "brand and version never clip: {narrow:?}"
    );
}

/// The Tokens tab's loading panel is the screen's only panel, so it owns the
/// focus border.
#[test]
fn the_sole_tokens_loading_panel_takes_the_focused_border() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut app = header_app(crate::tui::app::Tab::Tokens);
    app.token_stats = None;
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| super::draw(f, &app)).unwrap();
    let buf = term.backend().buffer();
    let corner = (0..buf.area.height)
        .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
        .find(|&p| buf[p].symbol() == "╭")
        .expect("the loading panel draws a top-left corner");
    assert_eq!(
        buf[corner].style().fg,
        Some(crate::tui::theme::line_strong_color()),
        "the sole panel's border is the focused LINE_STRONG"
    );
}

fn surface_cells(app: &App, w: u16, h: u16) -> Vec<(u16, u16, ratatui::style::Color)> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| super::draw(f, app)).unwrap();
    let buf = term.backend().buffer();
    let mut cells = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if let Some(bg) = buf[(x, y)].style().bg {
                cells.push((x, y, bg));
            }
        }
    }
    cells
}

/// On the compatible tier the surfaces inherit the terminal's own background:
/// no cell carries the base or sunken fill, while the selected-row tint stays.
#[test]
fn the_compatible_tier_paints_no_surface_fill() {
    use crate::tui::app::Tab;
    use ratatui::style::Color;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Compatible);
    for tab in [
        Tab::Overview,
        Tab::Usage,
        Tab::Tokens,
        Tab::Setup,
        Tab::Fallback,
        Tab::Config,
        Tab::Status,
        Tab::Services,
    ] {
        let app = header_app(tab);
        let cells = surface_cells(&app, 100, 30);
        let painted: Vec<_> = cells
            .iter()
            .filter(|(_, _, bg)| matches!(bg, Color::Indexed(235) | Color::Indexed(233)))
            .collect();
        assert!(
            painted.is_empty(),
            "{tab:?} paints a surface fill on the compatible tier at {:?}",
            painted.iter().take(3).collect::<Vec<_>>()
        );
    }
    let app = header_app(Tab::Overview);
    assert!(
        surface_cells(&app, 100, 30)
            .iter()
            .any(|(_, _, bg)| *bg == Color::Indexed(236)),
        "the selected-row tint survives the compatible tier"
    );
}

/// The full tier keeps painting its base surface.
#[test]
fn the_full_tier_paints_the_base_surface() {
    use ratatui::style::Color;
    let _home = crate::testutil::HomeSandbox::new();
    let _tier = crate::testutil::TierSandbox::new(crate::tui::theme::Tier::Full);
    let app = header_app(crate::tui::app::Tab::Overview);
    assert!(
        surface_cells(&app, 100, 30)
            .iter()
            .any(|(_, _, bg)| *bg == Color::Rgb(30, 30, 46)),
        "the full tier paints BG"
    );
}

/// A stood-down overdue fixture for the Usage fetch row's width ladder:
/// `uwuclxdy`'s reading `read_ago_ms` old with fetch status `status`, the
/// `[ stale ]` cue armed when `stale`, its published deadline
/// `deadline_ago_ms` past.
fn overdue_width_app(
    read_ago_ms: u64,
    deadline_ago_ms: u64,
    status: crate::usage::FetchStatus,
    stale: bool,
) -> App {
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![oauth("uwuclxdy", false)],
    });
    let mut u = oauth_usage(42.0, 42.0);
    u.fetched_at = Some(crate::usage::now_ms() - read_ago_ms);
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), u);
    app.usage_status
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), status);
    if stale {
        app.stale_cues.insert("uwuclxdy".to_string(), true);
    }
    let other = crate::daemon::FetchLease::new();
    assert!(other.acquire(), "the competing instance wins the lease");
    assert!(!app.fetch_lease.acquire(), "this TUI stands down");
    app.next_refresh_per_profile.lock().unwrap().insert(
        crate::usage::FetchLeg::OAuth.key(ProfileName::from("uwuclxdy")),
        crate::usage::now_ms() - deadline_ago_ms,
    );
    app.tab = crate::tui::app::Tab::Usage;
    app
}

/// A due time passed under a second ago is already overdue: the overview
/// timer slot reads `+1s`, never `+0s`. The fixture dates the refresh off the
/// reading's own stamp on the instance that fetches (a stuck worker holds the
/// leg, so nothing published a deadline) — the one arm where a sub-second
/// overdue age can still render. The 300 ms age sits clear of both the due
/// boundary and the `+2s` flip.
#[test]
fn a_deadline_passed_under_a_second_ago_reads_plus_one_second() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let mut app = app_with_a_passed_deadline("dueacct");
    app.next_refresh_per_profile
        .lock()
        .unwrap()
        .remove(&crate::usage::FetchLeg::OAuth.key(ProfileName::from("dueacct")));
    let cfg = app.config();
    let interval = crate::usage::usage_interval_ms(
        cfg.find(&ProfileName::from("dueacct"))
            .expect("fixture profile"),
        cfg.state.refresh_interval_ms,
    );
    drop(cfg);
    let reading = crate::usage::UsageInfo {
        fetched_at: Some(crate::usage::now_ms() - interval - 300),
        ..crate::usage::UsageInfo::default()
    };
    app.usage_store
        .lock()
        .unwrap()
        .insert("dueacct".to_string(), reading);

    app.tab = Tab::Overview;
    let cells = cells_of_row_holding(&app, 100, 24, "dueacct");
    let text: String = cells.iter().map(|c| c.symbol()).collect();
    assert!(
        !text.split_whitespace().any(|w| w == "+0s"),
        "a passed due time must not read `+0s`:\n{text}"
    );
    assert_eq!(
        text.split_whitespace().filter(|w| *w == "+1s").count(),
        1,
        "the age reads one second, the overdue floor:\n{text}"
    );
}

/// A failed account whose leg a left-running fetch worker holds has no
/// published deadline, on the instance that fetches: the reading's own stamp
/// plus the account's interval dates when the refresh fell due, so the Usage
/// fetch row reads the overdue wording, never a bare `[ failed ]`.
#[test]
fn a_late_workers_failed_usage_row_reads_the_overdue_wording() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let p = oauth("uwuclxdy", false);
    let interval = crate::usage::usage_interval_ms(&p, AppState::default().refresh_interval_ms);
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    });
    // The 90 s interval + 4m30s lands the stamp exactly 6 m out, and
    // `spoken_age` floors, so `read 6m ago` holds from the stamp to the 7 m
    // boundary — a full minute of margin.
    let mut u = oauth_usage(42.0, 42.0);
    u.fetched_at = Some(crate::usage::now_ms() - interval - 270_000);
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), u);
    app.usage_status
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), crate::usage::FetchStatus::Failed);
    assert!(
        app.fetch_lease.fetches_here(),
        "a late worker belongs to the instance that fetches"
    );

    app.tab = Tab::Usage;
    let usage = dump(&app, 120, 30);
    let row = usage
        .lines()
        .find(|l| l.contains("[ failed ]"))
        .unwrap_or_else(|| panic!("the failed fetch row renders:\n{usage}"));
    let row = &row[row.find("status").expect("the key cell renders")..];
    assert_eq!(
        row.trim_end().trim_end_matches('│').trim_end(),
        "status    [ failed ]  retry overdue · read 6m ago",
        "the late worker's row reads the overdue wording:\n{usage}"
    );
}

/// A fresh reading with no published deadline is not overdue until its own
/// interval has run: the draw site hands the Usage row the account's real
/// interval, so a reading younger than it reads `up to date`. A draw site
/// passing a smaller interval would date this same reading overdue.
#[test]
fn a_fresh_usage_row_with_no_deadline_reads_up_to_date_inside_its_interval() {
    let _home = crate::testutil::HomeSandbox::new();
    use crate::tui::app::Tab;

    let p = oauth("uwuclxdy", false);
    let interval = crate::usage::usage_interval_ms(&p, AppState::default().refresh_interval_ms);
    let mut app = App::new(AppConfig {
        state: AppState {
            active_profile: Some("uwuclxdy".into()),
            profiles: vec!["uwuclxdy".into()],
            ..AppState::default()
        },
        profiles: vec![p],
    });
    // Two thirds of the interval old: a third of it (30 s at the default
    // 90 s) of margin before the refresh falls due.
    let mut u = oauth_usage(42.0, 42.0);
    u.fetched_at = Some(crate::usage::now_ms() - interval * 2 / 3);
    app.usage_store
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), u);
    app.usage_status
        .lock()
        .unwrap()
        .insert("uwuclxdy".to_string(), crate::usage::FetchStatus::Fresh);

    app.tab = Tab::Usage;
    let usage = dump(&app, 120, 30);
    let row = usage
        .lines()
        .find(|l| l.contains("status") && l.contains('◌'))
        .unwrap_or_else(|| panic!("the fetch row renders:\n{usage}"));
    let row = &row[row.find("status").expect("the key cell renders")..];
    assert_eq!(
        row.trim_end().trim_end_matches('│').trim_end(),
        "status    ◌ up to date",
        "a reading inside its interval is not overdue:\n{usage}"
    );
}

/// The overdue fetch row at desktop widths: when the pane cannot hold the
/// dated row, the ` · read Nm ago` half drops whole first — the drawn row
/// reads either the full string or the undated form, never a figure
/// cut mid-word. The 70-column pin drives the `[ cached ]` arm alone: the
/// `[ stale ] [ cached ]` row is 47 cells against the 45-cell pane at
/// that width, so even its undated form cannot fit and the pane's own cut
/// (the pre-existing clip) takes over.
#[test]
fn the_overdue_fetch_row_drops_its_reading_age_whole_before_clipping() {
    let _home = crate::testutil::HomeSandbox::new();
    let stale_app = overdue_width_app(
        13 * 60_000 + 30_000,
        270_000,
        crate::usage::FetchStatus::Cached,
        true,
    );
    let bare_app = overdue_width_app(
        13 * 60_000 + 30_000,
        270_000,
        crate::usage::FetchStatus::Cached,
        false,
    );
    let stale_full = "status    [ stale ] [ cached ]  refresh overdue · read 13m ago";
    let stale_undated = "status    [ stale ] [ cached ]  refresh overdue";
    let bare_full = "status    [ cached ]  refresh overdue · read 13m ago";
    let bare_undated = "status    [ cached ]  refresh overdue";
    for (w, app, full, undated) in [
        (120u16, &stale_app, stale_full, stale_undated),
        (90, &stale_app, stale_full, stale_undated),
        (80, &stale_app, stale_full, stale_undated),
        (70, &bare_app, bare_full, bare_undated),
    ] {
        let usage = dump(app, w, 30);
        let row = usage
            .lines()
            .find(|l| l.contains("[ cached ]") || l.contains("[ stale ]"))
            .unwrap_or_else(|| panic!("the fetch row renders at {w} columns:\n{usage}"));
        let row = &row[row.find("status").expect("the key cell renders")..];
        let row = row.trim_end().trim_end_matches('│').trim_end();
        if w == 120 {
            assert_eq!(row, full, "at 120 columns the row fits whole:\n{usage}");
        } else {
            assert!(
                row == full || row == undated,
                "at {w} columns the row is whole or sheds its reading age whole, never cut mid-word: {row:?}"
            );
        }
    }
}
