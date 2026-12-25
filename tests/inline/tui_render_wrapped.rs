//! The wrapped overlay's frame: the chrome at 120x36 and 80x24, the progress
//! line, the hint row's states, the states without a card (loading, failed, a
//! year with nothing to tell), the card in its scene and in plain text, the
//! change between two, the size floor, and its colours.

use super::{MIN_COLS, MIN_ROWS};
use crate::format::grapheme_cells;
use crate::profile::{AppConfig, AppState};
use crate::testutil::{HomeSandbox, TierSandbox, buffer_rows, key};
use crate::tokens::{DayModelTokens, TokenStats, TokensLoadError};
use crate::tui::app::{App, Tab, handle_key};
use crate::tui::theme::{self, scene};
use crate::tui::wrapped::{Card, Deck, opening};
use chrono::NaiveDate;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// One 2026 ledger day.
fn stats() -> TokenStats {
    TokenStats {
        daily_models: vec![DayModelTokens {
            date: "2026-08-13".to_owned(),
            model: "a".to_owned(),
            in_out: 234_567,
            split: None,
            hours: None,
        }],
        ..Default::default()
    }
}

/// The Tokens tab on 2026-12-20 with `stats`, the clock at 0, wrapped opened
/// by `w`.
fn opened(stats: Option<TokenStats>) -> App {
    opened_with(stats, AppState::default())
}

fn opened_with(stats: Option<TokenStats>, state: AppState) -> App {
    let has_stats = stats.is_some();
    let mut app = App::new(AppConfig {
        state,
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_stats = stats;
    app.local_today_override = NaiveDate::from_ymd_opt(2026, 12, 20);
    app.anim_phase_ms = Some(0);
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_some(), "w opens it");
    if has_stats {
        crate::tui::app::join_test_workers();
        crate::tui::app::refresh_wrapped(&mut app);
    }
    app
}

/// `n` cards naming `folder`.
fn cards(n: usize, folder: &str) -> Vec<Card> {
    vec![opening(Some("opus 4.5"), Some(folder)); n]
}

/// The overlay telling `cards` since 0 ms, the clock at `at`.
fn telling(cards: Vec<Card>, at: u64) -> App {
    tell(opened(Some(stats())), cards, at)
}

fn tell(mut app: App, cards: Vec<Card>, at: u64) -> App {
    let still = app.wrapped_still();
    let deck = app.wrapped.as_mut().expect("open");
    let recap = deck.recap().cloned().expect("the recap is in");
    deck.start(recap, cards, 0, still);
    // Past the compactor `w` opens on: a key lands it, the next leaves it.
    for _ in 0..2 {
        if deck.at().is_none() && deck.len() > 0 {
            deck.key(KeyCode::Enter, 0, still);
        }
    }
    app.anim_phase_ms = Some(at);
    app
}

/// The overlay on its compactor since 0 ms with `cards` packed, the clock at
/// `at`.
fn compacting(cards: Vec<Card>, at: u64) -> App {
    let mut app = opened(Some(stats()));
    let still = app.wrapped_still();
    let deck = app.wrapped.as_mut().expect("open");
    let recap = deck.recap().cloned().expect("the recap is in");
    deck.start(recap, cards, 0, still);
    app.anim_phase_ms = Some(at);
    app
}

/// Past the end of any card that came up at 0 ms.
const SETTLED: u64 = 20_000;

fn frame(app: &App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
    term.backend().buffer().clone()
}

fn rows(app: &App, w: u16, h: u16) -> Vec<String> {
    buffer_rows(&frame(app, w, h))
}

/// A `width`-cell row holding each `(column, text)` part.
fn row(width: usize, parts: &[(usize, &str)]) -> String {
    let mut cells = vec![" ".to_owned(); width];
    for (at, text) in parts {
        for (i, ch) in text.chars().enumerate() {
            cells[at + i] = ch.to_string();
        }
    }
    cells.concat()
}

/// A frame of `height` blank rows with the given rows filled in.
fn screen(width: usize, height: usize, filled: &[(usize, String)]) -> Vec<String> {
    let mut out = vec![" ".repeat(width); height];
    for (y, text) in filled {
        out[*y] = text.clone();
    }
    out
}

const TOP: &str = "✻ clauth · in context";

// ── chrome ───────────────────────────────────────────────────────────────────

#[test]
fn the_chrome_at_120x36_and_80x24_stands_round_the_scene() {
    let _home = HomeSandbox::new();
    let app = telling(cards(9, "dotfiles"), SETTLED);
    // Nine segments and eight gaps across 116 columns: twelve cells each.
    let heavy = "━".repeat(12);
    let ahead = format!(" {}", "╌".repeat(12)).repeat(8);
    let hints = "space next   h hide folders   esc · q close";
    // Card 1 of 9: one of the meter's nine cells is full, 11 % in context.
    let meter = "▰▱▱▱▱▱▱▱▱ 11% in context";
    let got = rows(&app, 120, 36);
    assert_eq!(got[0], row(120, &[(2, TOP), (56, "‹ 2026 ›"), (94, meter)]));
    assert_eq!(got[1], row(120, &[(2, &format!("{heavy}{ahead}"))]));
    assert_eq!(got[35], row(120, &[(39, hints)]));

    let got = rows(&app, 80, 24);
    assert_eq!(got[0], row(80, &[(2, TOP), (36, "‹ 2026 ›"), (54, meter)]));
    assert_eq!(got[23], row(80, &[(19, hints)]));
    // 68 cells among nine segments do not divide: each is 7 or 8 wide.
    let segments: Vec<usize> = got[1]
        .trim()
        .split(' ')
        .map(|s| s.chars().count())
        .collect();
    assert_eq!((segments.len(), segments.iter().sum::<usize>()), (9, 68));
    assert!(segments.iter().all(|n| matches!(n, 7 | 8)), "{segments:?}");
}

/// Each progress segment as its glyph and colour.
fn progress(app: &App) -> Vec<(String, Color)> {
    let buf = frame(app, 120, 36);
    let mut out: Vec<(String, Color)> = Vec::new();
    let mut open = false;
    for x in 0..120u16 {
        let cell = &buf[(x, 1)];
        if cell.symbol() == " " {
            open = false;
            continue;
        }
        let here = (cell.symbol().to_owned(), cell.fg);
        if open {
            assert_eq!(out.last(), Some(&here), "one look to a segment");
        } else {
            out.push(here);
        }
        open = true;
    }
    out
}

#[test]
fn the_progress_line_has_one_segment_per_card_behind_current_and_ahead() {
    let _home = HomeSandbox::new();
    let look = |glyph: &str, paint: theme::Paint| (glyph.to_owned(), paint.color());
    let done = look("─", scene::DONE);
    let current = look("━", scene::CURRENT);
    let ahead = look("╌", scene::AHEAD);
    for n in 1..=10usize {
        let mut app = telling(cards(n, "dotfiles"), SETTLED);
        for at in 0..n {
            let mut want = vec![done.clone(); at];
            want.push(current.clone());
            want.extend(vec![ahead.clone(); n - 1 - at]);
            assert_eq!(progress(&app), want, "card {} of {n}", at + 1);
            handle_key(&mut app, key(KeyCode::Right));
            handle_key(&mut app, key(KeyCode::Null));
        }
    }
    // Nothing fills as time passes.
    let mut app = telling(cards(3, "dotfiles"), SETTLED);
    let before = rows(&app, 120, 36)[1].clone();
    for at in [1_000, 25_000, 600_000] {
        app.anim_phase_ms = Some(at);
        assert_eq!(rows(&app, 120, 36)[1], before, "{at}");
    }
}

#[test]
fn the_hint_row_offers_h_only_where_a_folder_shows_and_done_on_the_last_card() {
    let _home = HomeSandbox::new();
    let story = vec![
        opening(Some("opus 4.5"), Some("dotfiles")),
        opening(Some("opus 4.5"), None),
    ];
    let mut app = telling(story, SETTLED);
    let hints = |app: &App| rows(app, 120, 36)[35].trim().to_owned();
    assert_eq!(
        hints(&app),
        "space next   h hide folders   esc · q close",
        "no back hint on the first card"
    );
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert_eq!(hints(&app), "space next   h show folders   esc · q close");
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(hints(&app), "space done   ← back   esc · q close");
}

/// The top row with `meter` at its right end.
fn top_row(width: usize, meter: &str) -> String {
    let middle = (width - 8) / 2;
    let right = width - 2 - meter.chars().count();
    row(width, &[(2, TOP), (middle, "‹ 2026 ›"), (right, meter)])
}

#[test]
fn the_meter_has_a_cell_per_card_and_reads_the_share_of_the_deck_behind_the_card_on_screen() {
    let _home = HomeSandbox::new();
    // round(100 * k / n) for card k of n, worked by hand.
    let decks: [&[u32]; 5] = [
        &[100],
        &[33, 67, 100],
        &[25, 50, 75, 100],
        &[14, 29, 43, 57, 71, 86, 100],
        &[10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
    ];
    for shares in decks {
        let n = shares.len();
        let mut app = telling(cards(n, "dotfiles"), SETTLED);
        for (k, share) in shares.iter().enumerate() {
            let meter = format!(
                "{}{} {share}% in context",
                "▰".repeat(k + 1),
                "▱".repeat(n - k - 1)
            );
            for (w, h) in [(120, 36), (80, 24)] {
                assert_eq!(
                    rows(&app, w, h)[0],
                    top_row(usize::from(w), &meter),
                    "card {} of {n} at {w}x{h}",
                    k + 1
                );
            }
            handle_key(&mut app, key(KeyCode::Right));
            handle_key(&mut app, key(KeyCode::Null));
        }
    }
}

#[test]
fn the_meter_reads_0_on_the_compactor_and_counts_no_card_it_does_not_know() {
    let _home = HomeSandbox::new();
    let app = compacting(cards(4, "dotfiles"), SETTLED);
    assert_eq!(rows(&app, 120, 36)[0], top_row(120, "▱▱▱▱ 0% in context"));
    assert_eq!(rows(&app, 80, 24)[0], top_row(80, "▱▱▱▱ 0% in context"));
    // Still loading: no card is known, so the meter has no cell to show.
    let loading = opened(None);
    assert_eq!(rows(&loading, 120, 36)[0], top_row(120, "0% in context"));
}

/// The frame's rows with every pixel glyph blanked, each trimmed.
fn words(app: &App, w: u16, h: u16) -> Vec<String> {
    const PIXELS: [char; 7] = ['▘', '▝', '▀', '▖', '▌', '▞', '▛'];
    rows(app, w, h)
        .iter()
        .map(|row| row.replace(PIXELS, " ").trim().to_owned())
        .collect()
}

#[test]
fn the_compactor_names_its_year_while_it_runs_and_its_count_once_the_cartridge_is_out() {
    let _home = HomeSandbox::new();
    for (w, h) in [(120, 36), (80, 24)] {
        let last = usize::from(h) - 1;
        let running = words(&compacting(cards(7, "dotfiles"), 1_000), w, h);
        assert!(
            running[2..last].contains(&"✻ Compacting 2026...".to_owned()),
            "{w}x{h}: {running:?}"
        );
        let all = running[2..last].join("\n");
        assert!(
            !all.contains("memories") && !all.contains("IN CONTEXT"),
            "{w}x{h}: no cartridge while it runs: {all}"
        );
        assert!(
            running[2..last].contains(&"43%".to_owned()),
            "{w}x{h}: the gauge names its reading: {running:?}"
        );
        assert_eq!(running[last], "space next   esc · q close", "{w}x{h}");

        let ready = words(&compacting(cards(7, "dotfiles"), SETTLED), w, h);
        let stage = &ready[2..last];
        let label = stage
            .iter()
            .position(|row| row == "✦ 2026 · IN CONTEXT ✦")
            .unwrap_or_else(|| panic!("{w}x{h}: the cartridge's label: {stage:?}"));
        assert_eq!(stage[label + 1], "7 memories kept", "{w}x{h}");
        assert!(
            !stage.join("\n").contains("Compacting"),
            "{w}x{h}: ready, it compacts no more"
        );
        assert!(
            stage.contains(&"100%".to_owned()),
            "{w}x{h}: the gauge reads full: {stage:?}"
        );
        assert_eq!(ready[last], "space next   esc · q close", "{w}x{h}");
    }
    // The count is the deck's own, whatever it holds.
    let three = words(&compacting(cards(3, "dotfiles"), SETTLED), 120, 36);
    assert!(three.contains(&"3 memories kept".to_owned()), "{three:?}");
}

/// Cells in `area` showing `paint` as their background or as a drawn foreground.
fn painted_in(buf: &Buffer, area: Rect, paint: theme::Paint) -> Vec<ratatui::layout::Position> {
    let colour = paint.color();
    area.positions()
        .filter(|&pos| {
            let cell = &buf[pos];
            cell.bg == colour || (cell.symbol() != " " && cell.fg == colour)
        })
        .collect()
}

/// Whether `cell` shows the compactor's blue gauge, flat on the compatible
/// tier or shaded and lit once the full tier's vignette is laid over it.
fn shows_gauge(cell: &ratatui::buffer::Cell) -> bool {
    let gauge = |colour: Color| match colour {
        Color::Rgb(r, g, b) => b >= 110 && b > r.saturating_add(60) && g > r,
        other => other == scene::GAUGE[1].color() || other == scene::GAUGE[0].color(),
    };
    gauge(cell.bg) || (cell.symbol() != " " && gauge(cell.fg))
}

#[test]
fn the_compactor_shows_falling_tokens_a_rising_gauge_clawd_and_the_ejecting_cartridge() {
    let _home = HomeSandbox::new();
    let skin = scene::family(crate::tui::wrapped::Family::Claude);
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let mut app = compacting(cards(7, "dotfiles"), 0);
        for (w, h) in [(120, 36), (250, 70), (80, 24), (90, 24)] {
            let mut tokens = Vec::new();
            let mut levels = Vec::new();
            let mut rims = Vec::new();
            for at in [0, 375, 850, 1_150, 1_900, 2_299, 2_325, 2_500, 2_900] {
                app.anim_phase_ms = Some(at);
                let buf = frame(&app, w, h);
                let worker = Rect::new(0, h / 2, w / 3, h / 2 - 1);
                assert!(
                    painted_in(&buf, worker, skin).len() >= 10,
                    "Clawd at {w}x{h} {tier:?}, {at}"
                );
                if at < 2_300 {
                    let hopper = Rect::new(w / 3, 4, w / 3, h / 3 - 4);
                    tokens.push(painted_in(&buf, hopper, scene::CODE[3]));
                    let tube = Rect::new(w * 3 / 5, h / 3, w / 5, h / 2);
                    levels.push(
                        tube.positions()
                            .filter(|&pos| shows_gauge(&buf[pos]))
                            .count(),
                    );
                } else {
                    let slot = Rect::new(w / 3, h * 2 / 3, w / 3, h / 3);
                    rims.push(
                        painted_in(&buf, slot, scene::BOOK_CLASP)
                            .iter()
                            .map(|pos| pos.y)
                            .max(),
                    );
                }
            }
            assert!(
                tokens.iter().any(|frame| !frame.is_empty()),
                "tokens at {w}x{h} {tier:?}"
            );
            assert!(
                tokens.windows(2).any(|pair| pair[0] != pair[1]),
                "fall at {w}x{h} {tier:?}"
            );
            assert!(
                levels[0] < levels[2] && levels[2] < levels[5],
                "{w}x{h} {tier:?}: {levels:?}"
            );
            assert!(
                rims[0].is_some() && rims[0] < rims[2],
                "{w}x{h} {tier:?}: {rims:?}"
            );
        }
    }
}

#[test]
fn the_token_detector_rejects_a_full_frame_with_its_hopper_obscured_and_leaves_compatible_intact() {
    let _home = HomeSandbox::new();
    let mut app = compacting(cards(7, "dotfiles"), 0);
    for (w, h) in [(120, 36), (250, 70), (80, 24)] {
        let hopper = Rect::new(w / 3, 4, w / 3, h / 3 - 4);
        let mut chosen = None;
        for at in [0, 375, 850, 1_150, 1_900, 2_299] {
            app.anim_phase_ms = Some(at);
            let full = {
                let _tier = TierSandbox::new(theme::Tier::Full);
                let buf = frame(&app, w, h);
                !painted_in(&buf, hopper, scene::CODE[3]).is_empty()
            };
            let compatible = {
                let _tier = TierSandbox::new(theme::Tier::Compatible);
                let buf = frame(&app, w, h);
                !painted_in(&buf, hopper, scene::CODE[3]).is_empty()
            };
            if full && compatible {
                chosen = Some(at);
                break;
            }
        }
        let at = chosen.unwrap_or_else(|| panic!("both tiers' tokens at {w}x{h}"));
        app.anim_phase_ms = Some(at);
        let obscured_empty = {
            let _tier = TierSandbox::new(theme::Tier::Full);
            let full = frame(&app, w, h);
            assert!(
                !painted_in(&full, hopper, scene::CODE[3]).is_empty(),
                "Full tokens at {w}x{h} {at}"
            );
            // Obscure the hopper in the Full frame; the same detector must
            // find nothing there.
            let mut obscured = full;
            for pos in hopper.positions() {
                let cell = &mut obscured[pos];
                cell.set_symbol(" ");
                cell.set_style(Style::new().fg(Color::Reset).bg(Color::Reset));
            }
            painted_in(&obscured, hopper, scene::CODE[3]).is_empty()
        };
        assert!(obscured_empty, "obscured Full hopper at {w}x{h} {at}");
        // Compatible, at the same moment, still falls undisturbed.
        let _tier = TierSandbox::new(theme::Tier::Compatible);
        let compatible = frame(&app, w, h);
        assert!(
            !painted_in(&compatible, hopper, scene::CODE[3]).is_empty(),
            "Compatible tokens at {w}x{h} {at}"
        );
    }
}

#[test]
fn the_compactor_stands_ready_at_once_under_reduced_motion_and_in_words_without_colour() {
    let _home = HomeSandbox::new();
    let state = AppState {
        reduce_motion: true,
        ..AppState::default()
    };
    let mut still = opened_with(Some(stats()), state);
    let deck = still.wrapped.as_mut().expect("open");
    let recap = deck.recap().cloned().expect("the recap is in");
    deck.start(recap, cards(5, "dotfiles"), 0, true);
    let first = frame(&still, 120, 36);
    assert!(
        words(&still, 120, 36).contains(&"5 memories kept".to_owned()),
        "ready on its first frame"
    );
    for at in [80, 1_000, 600_000] {
        still.anim_phase_ms = Some(at);
        assert_eq!(frame(&still, 120, 36), first, "nothing moves at {at} ms");
    }

    let _colour = theme::ColourOffSandbox::new(true);
    let plain = compacting(cards(5, "dotfiles"), 0);
    let mut want = screen(
        120,
        36,
        &[
            (0, top_row(120, "▱▱▱▱▱ 0% in context")),
            // Two rows of 21 cells, centred as the loading line is: the odd
            // cell and the odd row before them.
            (18, row(120, &[(50, "✦ 2026 · IN CONTEXT ✦")])),
            (19, row(120, &[(50, "5 memories kept")])),
        ],
    );
    want[35] = row(120, &[(47, "space next   esc · q close")]);
    assert_eq!(rows(&plain, 120, 36), want);
}

#[test]
fn the_bill_s_hints_name_its_answer_keys_until_it_is_answered() {
    let _home = HomeSandbox::new();
    let bill = full_story_cards()
        .into_iter()
        .find(|card| matches!(card, Card::Bill(_)))
        .expect("a bill");
    let hints = |app: &App| rows(app, 120, 36)[35].trim().to_owned();
    let asked = "1 2 3 guess   space no guess   ← back   esc · q close";
    let told = "space next   ← back   esc · q close";
    for answer in [KeyCode::Char('1'), KeyCode::Char('3'), KeyCode::Char(' ')] {
        let story = vec![opening(None, None), bill.clone(), opening(None, None)];
        let mut app = telling(story, SETTLED);
        handle_key(&mut app, key(KeyCode::Right));
        handle_key(&mut app, key(KeyCode::Null));
        assert_eq!(hints(&app), asked);
        handle_key(&mut app, key(answer));
        assert_eq!(hints(&app), told, "{answer:?}");
    }
}

#[test]
fn a_new_bill_with_other_amounts_takes_back_the_question_s_hints() {
    let _home = HomeSandbox::new();
    let bill = full_story_cards()
        .into_iter()
        .find(|card| matches!(card, Card::Bill(_)))
        .expect("a bill");
    let story = vec![opening(None, None), bill.clone(), opening(None, None)];
    let mut app = telling(story, SETTLED);
    let hints = |app: &App| rows(app, 120, 36)[35].trim().to_owned();
    handle_key(&mut app, key(KeyCode::Right));
    handle_key(&mut app, key(KeyCode::Null));
    handle_key(&mut app, key(KeyCode::Char('2')));
    assert_eq!(hints(&app), "space next   ← back   esc · q close");
    let Card::Bill(mut changed) = bill else {
        unreachable!("full_story_cards has a bill")
    };
    changed.amounts[0] += 100;
    let moved = vec![
        opening(None, None),
        Card::Bill(changed),
        opening(None, None),
    ];
    let recap = app
        .wrapped
        .as_ref()
        .expect("open")
        .recap()
        .cloned()
        .expect("the recap is in");
    let now = app.anim_ms();
    let still = app.wrapped_still();
    app.wrapped
        .as_mut()
        .expect("open")
        .replace(recap, moved, now, still);
    assert_eq!(
        hints(&app),
        "1 2 3 guess   space no guess   ← back   esc · q close",
        "the question's hints return"
    );
}

/// Scan ordinary literals across source lines. This is not a Rust parser:
/// nested block comments, quotes inside raw strings, encoded characters and
/// words assembled by macros are outside the scan.
fn says_wrapped(source: &str) -> Vec<String> {
    static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?s)//[^\n]*|/\*.*?\*/|#\[path\s*=\s*"[^"]*"\]|"#,
            r#"'(?:\\.|[^'\\])'|"((?:\\.|[^"\\])*)""#,
        ))
        .expect("source tokens")
    });
    static ESCAPE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\\(?:\r?\n\s*|(.))").expect("string escapes and continuations")
    });
    TOKEN
        .captures_iter(source)
        .filter_map(|token| {
            let text = ESCAPE.replace_all(token.get(1)?.as_str(), "$1");
            (text != "wrapped.json" && text.to_ascii_lowercase().contains("wrapped"))
                .then(|| text.into_owned())
        })
        .collect()
}

#[test]
fn no_string_the_tui_shows_says_wrapped() {
    // The matcher on lines it must flag and lines it must not.
    assert_eq!(
        says_wrapped(r#"    rows.push(("w", "open wrapped, the yearly recap"));"#),
        ["open wrapped, the yearly recap"]
    );
    assert_eq!(
        says_wrapped(r#"let m = format!("YOUR {year} WRAPPED IS READY!");"#),
        ["YOUR {year} WRAPPED IS READY!"]
    );
    assert_eq!(
        says_wrapped(r#"const P: &str = "put \"x\": 1, so next year's wrapped gets it.";"#),
        [r#"put "x": 1, so next year's wrapped gets it."#]
    );
    assert_eq!(
        says_wrapped("let s = \"open \\\n    wrapped\";"),
        ["open wrapped"]
    );
    assert_eq!(
        says_wrapped("let s = \"a // wr\\\n    apped\"; // \"wrapped\""),
        ["a // wrapped"]
    );
    for clean in [
        r#"let s = "wr"; // "wrapped""#,
        r#"#[path = "../../../tests/inline/tui_render_wrapped.rs"]"#,
        r#"const SEEN_FILE: &str = "wrapped.json";"#,
        r#"/// `"w wrapped"` only while the window is open"#,
        r#"let wrapped = app.wrapped_window().map(|_| ("w", "in context"));"#,
    ] {
        assert_eq!(says_wrapped(clean), Vec::<String>::new(), "{clean}");
    }

    let tui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tui");
    let scanned = crate::testutil::rs_files(&tui);
    assert!(
        scanned.len() > 20,
        "the scan found {} files under src/tui: it is not reading the tree",
        scanned.len()
    );
    let mut offenders = Vec::new();
    for file in scanned {
        let text = std::fs::read_to_string(&file).expect("a readable source file");
        for literal in says_wrapped(&text) {
            offenders.push(format!("{}: {literal:?}", file.display()));
        }
    }
    assert_eq!(offenders, Vec::<String>::new());
}

/// Real story cards covering Hours (small), Day (folder in small), Bill
/// (small), Kind (verdict), Poster (folders data only), and Goodbye (protip +
/// harness note), built through `wrapped::tell`.
fn full_story_cards() -> Vec<Card> {
    use crate::prompt_log::{
        AfterRun, BusiestEvening, FirstPrompt, FolderName, LatestNight, Run, Shares, Sources, Word,
        YearPrompts, year_prompts,
    };
    use crate::tokens::ModelTokens;
    use crate::tui::wrapped::{Recap, tell};
    use chrono::NaiveTime;
    use std::collections::BTreeMap;

    let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
    let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
    let folder = |name: &str| -> FolderName {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("history.jsonl");
        let root = if cfg!(windows) { "C:\\srv\\" } else { "/srv/" };
        let line = serde_json::json!({
            "display": "x",
            "timestamp": 1_780_000_000_000_i64,
            "project": format!("{root}{name}"),
            "sessionId": "s",
        });
        std::fs::write(&log, format!("{line}\n")).expect("log");
        let sources = Sources {
            claude_log: &log,
            codex_logs: &[],
            home: dir.path(),
        };
        year_prompts(&sources, 2026, &chrono::Utc, d(2026, 12, 20))
            .folders
            .into_iter()
            .next()
            .expect("folder")
            .0
    };
    let tiny = folder("tinyrender");
    let dot = folder("dotfiles");
    let stats = TokenStats {
        daily_models: vec![
            DayModelTokens {
                date: "2026-01-03".to_owned(),
                model: "claude-opus-4-5".to_owned(),
                in_out: 1_000_000,
                split: Some(ModelTokens {
                    model: "claude-opus-4-5".to_owned(),
                    input: 500_000,
                    output: 500_000,
                    ..Default::default()
                }),
                hours: None,
            },
            DayModelTokens {
                date: "2026-05-09".to_owned(),
                model: "mystery-model".to_owned(),
                in_out: 100_000,
                split: Some(ModelTokens {
                    model: "mystery-model".to_owned(),
                    input: 50_000,
                    output: 50_000,
                    ..Default::default()
                }),
                hours: None,
            },
        ],
        ..Default::default()
    };
    let prices = crate::pricing::PriceTable::capture(
        vec![crate::pricing::PricedModel {
            id: "claude-opus-4-5".to_owned(),
            prices: vec![crate::pricing::PriceEntry {
                input: 5e-6,
                output: 25e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: None,
                mode: None,
                window_only: false,
            }],
            effective_at: None,
        }],
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    );
    let recap = Recap::build(&stats, None, Some(&prices), 2026, d(2026, 12, 20));
    let mut by_hour = [0u64; 24];
    by_hour[14] = 200;
    let prompts = YearPrompts {
        total: 20_511,
        by_hour,
        by_day: BTreeMap::from([(d(2026, 7, 1), 10)]),
        longest_run: Some(Run {
            days: 94,
            first: d(2026, 7, 1),
            last: d(2026, 10, 2),
            then: AfterRun::Silence { days: 1 },
        }),
        busiest_evening: Some(BusiestEvening {
            date: d(2026, 8, 13),
            prompts: 187,
            first: t(10, 4),
            last: t(2, 31),
            by_hour: vec![(10, 187)],
            folder: Some(tiny.clone()),
        }),
        latest_night: Some(LatestNight {
            evening: d(2026, 10, 30),
            time: t(4, 59),
        }),
        first: Some(FirstPrompt {
            date: d(2026, 1, 3),
            time: t(1, 12),
            folder: Some(dot.clone()),
        }),
        logs_start_earlier: true,
        shares: Some(Shares {
            night: 0.1,
            early: 0.05,
            weekend: 0.2,
        }),
        median_gap: Some(std::time::Duration::from_secs(120)),
        words: [
            (Word::Please, 178),
            (Word::Thanks, 10),
            (Word::Continue, 526),
            (Word::Hi, 5),
            (Word::Wtf, 0),
        ],
        folders: vec![(tiny, 100), (dot, 50)],
        unreadable: Vec::new(),
    };
    tell(&recap, Some(&prompts), true, d(2026, 12, 20))
}

#[test]
fn the_plain_form_shows_sentences_small_lines_and_the_type_cards_words() {
    let _home = HomeSandbox::new();
    let _colour = theme::ColourOffSandbox::new(true);
    let story = full_story_cards();
    let text_of = |card: Card, hide: bool, w: u16, h: u16| -> String {
        let mut app = telling(vec![card], SETTLED);
        if hide {
            handle_key(&mut app, key(KeyCode::Char('h')));
        }
        rows(&app, w, h)[2..usize::from(h) - 1]
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };

    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let hours = story
            .iter()
            .find(|c| matches!(c, Card::Hours(_)))
            .unwrap()
            .clone();
        let rendered = text_of(hours, false, w, h);
        assert!(
            rendered.contains("up latest on oct 30: still going at 4:59am"),
            "{w}x{h} hours small line missing: {rendered:?}"
        );

        let day = story
            .iter()
            .find(|c| matches!(c, Card::Day(_)))
            .unwrap()
            .clone();
        let shown = text_of(day.clone(), false, w, h);
        assert!(
            shown.contains("it was tinyrender, wasn't it"),
            "{w}x{h} day small line missing: {shown:?}"
        );
        let hidden = text_of(day, true, w, h);
        assert!(
            hidden.contains("it was a secret project, wasn't it") && !hidden.contains("tinyrender"),
            "{w}x{h} day small line must hide folder: {hidden:?}"
        );

        let bill = story
            .iter()
            .find(|c| matches!(c, Card::Bill(_)))
            .unwrap()
            .clone();
        // The bill's note waits for its answer: the question shows none, and
        // a pass shows it under the answered ticket.
        let rendered = text_of(bill.clone(), false, w, h);
        assert!(
            !rendered.contains("at least... 1 of us doesn't have a price"),
            "{w}x{h} bill small line before its answer: {rendered:?}"
        );
        let mut answered = telling(vec![bill], SETTLED);
        handle_key(&mut answered, key(KeyCode::Char(' ')));
        let rendered = rows(&answered, w, h)[2..usize::from(h) - 1]
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains("at least... 1 of us doesn't have a price"),
            "{w}x{h} bill small line missing after its answer: {rendered:?}"
        );

        let kind = story
            .iter()
            .find(|c| matches!(c, Card::Kind(_)))
            .unwrap()
            .clone();
        let rendered = text_of(kind, false, w, h);
        assert_eq!(
            rendered,
            [
                "so. we figured you out.",
                "THE MARATHONER",
                "in it for the long run, loyal, almost never says please",
                "94 days in a row",
                "catchphrase: continue, 526 times",
                "said please 178 times in 20,511 prompts",
            ]
            .join("\n"),
            "{w}x{h} type card plain form"
        );

        let goodbye = story
            .iter()
            .find(|c| matches!(c, Card::Goodbye(_)))
            .unwrap()
            .clone();
        let rendered = text_of(goodbye, false, w, h);
        assert!(
            rendered.contains("to be compacted...")
                && rendered.contains("cleanupPeriodDays")
                && rendered
                    .contains("more harnesses get full support in upcoming clauth versions."),
            "{w}x{h} goodbye small lines missing: {rendered:?}"
        );
    }
}

#[test]
fn the_h_hint_shows_only_when_the_form_on_screen_names_a_folder() {
    let _home = HomeSandbox::new();
    let story = full_story_cards();
    let hints = |card: Card| -> String {
        let app = telling(vec![card], SETTLED);
        rows(&app, 120, 36)[35].trim().to_owned()
    };

    // Opening with folder shows `h hide folders` in scene and under NO_COLOR.
    let open = story
        .iter()
        .find(|c| matches!(c, Card::Opening(_)))
        .unwrap()
        .clone();
    assert!(hints(open.clone()).contains("h hide folders"));
    {
        let _colour = theme::ColourOffSandbox::new(true);
        assert!(hints(open).contains("h hide folders"));
    }

    // Opening whose folder is ONLY on the monitor (not in its sentences) shows
    // `h hide folders` in its scene, NOT under NO_COLOR (where plain form
    // shows no monitor).
    let monitor_only = Card::Opening(crate::tui::wrapped::Opening {
        when: NaiveDate::from_ymd_opt(2026, 1, 3)
            .unwrap()
            .and_hms_opt(1, 12, 0)
            .unwrap(),
        model: None,
        folder: Some("dotfiles".to_owned()),
        lines: crate::tui::wrapped::opening_lines("1:12", "morning", None, None),
    });
    assert!(hints(monitor_only.clone()).contains("h hide folders"));
    {
        let _colour = theme::ColourOffSandbox::new(true);
        assert!(
            !hints(monitor_only).contains("hide folders"),
            "plain form of monitor-only opening shows no folder"
        );
    }

    // Day with folder in small shows `h hide folders` in its colour scene AND
    // in plain form under NO_COLOR.
    let day = story
        .iter()
        .find(|c| matches!(c, Card::Day(_)))
        .unwrap()
        .clone();
    assert!(
        hints(day.clone()).contains("h hide folders"),
        "day scene shows folder in its small line"
    );
    {
        let _colour = theme::ColourOffSandbox::new(true);
        assert!(
            hints(day).contains("h hide folders"),
            "day plain form shows folder in its small line"
        );
    }

    // The poster names its folders in its scene alone: `h` there, and none
    // under NO_COLOR, where its plain form holds its sentence and no folder.
    let poster = story
        .iter()
        .find(|c| matches!(c, Card::Poster(_)))
        .unwrap()
        .clone();
    assert!(
        hints(poster.clone()).contains("h hide folders"),
        "the poster's scene names its folders"
    );
    {
        let _colour = theme::ColourOffSandbox::new(true);
        assert!(
            !hints(poster).contains("hide folders"),
            "poster plain form shows no folder name on screen"
        );
    }

    // Cards without folders: no `h` hint.
    for card in story.into_iter().filter(|c| {
        matches!(
            c,
            Card::Size(_)
                | Card::Hours(_)
                | Card::Streak(_)
                | Card::Eras(_)
                | Card::Bill(_)
                | Card::Kind(_)
                | Card::Goodbye(_)
        )
    }) {
        assert!(
            !hints(card.clone()).contains("hide folders"),
            "no folder on {card:?}"
        );
    }
}

#[test]
fn the_switcher_arrows_light_only_where_a_year_lies_that_way() {
    let _home = HomeSandbox::new();
    let arrows = |app: &App| {
        let buf = frame(app, 120, 36);
        let fg = |x: u16| buf.cell((x, 0)).map(|c| (c.symbol().to_owned(), c.fg));
        (fg(56), fg(63))
    };
    let one_year = opened(Some(stats()));
    let faint = theme::text_faint_color();
    assert_eq!(
        arrows(&one_year),
        (Some(("‹".to_owned(), faint)), Some(("›".to_owned(), faint))),
        "both dim with one year"
    );

    let mut two_years = opened(Some(stats()));
    two_years.local_today_override = NaiveDate::from_ymd_opt(2027, 12, 20);
    handle_key(&mut two_years, key(KeyCode::Esc));
    handle_key(&mut two_years, key(KeyCode::Char('w')));
    assert_eq!(
        arrows(&two_years),
        (
            Some(("‹".to_owned(), theme::accent_color())),
            Some(("›".to_owned(), faint))
        ),
        "2026 lies back, nothing past 2027"
    );
    assert_eq!(
        rows(&two_years, 120, 36)[35].trim(),
        "[ ] year   esc · q close"
    );
}

// ── without a card ───────────────────────────────────────────────────────────

/// The frame with no card: its chrome, and `body` in the scene's place.
fn without_a_card(body: &[(usize, String)]) -> Vec<String> {
    let mut filled = vec![
        // No card is known: the meter has no cell, and reads 0%.
        (0, top_row(120, "0% in context")),
        (35, row(120, &[(54, "esc · q close")])),
    ];
    filled.extend_from_slice(body);
    screen(120, 36, &filled)
}

#[test]
fn while_the_stats_load_a_loading_line_shows_and_no_card() {
    let _home = HomeSandbox::new();
    let app = opened(None);
    let line = row(120, &[(47, "loading your token history…")]);
    assert_eq!(rows(&app, 120, 36), without_a_card(&[(18, line)]));
}

#[test]
fn a_failed_load_shows_the_tokens_tab_failure_and_no_card() {
    let _home = HomeSandbox::new();
    let mut app = opened(None);
    app.tokens_failed = true;
    app.tokens_failed_cause = Some(TokensLoadError::PermissionDenied);
    let pill = row(120, &[(41, "~/.claude/stats-cache.json  [ failed ]")]);
    let cause = row(120, &[(41, " └ permission denied")]);
    assert_eq!(
        rows(&app, 120, 36),
        without_a_card(&[(18, pill), (19, cause)])
    );
}

#[test]
fn a_year_with_nothing_to_tell_says_why() {
    let _home = HomeSandbox::new();
    let app = opened(Some(TokenStats::default()));
    let line = row(120, &[(45, "no tokens were recorded in 2026")]);
    assert_eq!(rows(&app, 120, 36), without_a_card(&[(18, line.clone())]));
    // Any year whose deck has no cards shows the same line, never the old
    // placeholder.
    let app = tell(opened(Some(stats())), Vec::new(), 0);
    assert_eq!(rows(&app, 120, 36), without_a_card(&[(18, line)]));
}

// ── the card ─────────────────────────────────────────────────────────────────

/// The glyphs a picture is drawn in.
const BLOCKS: [char; 7] = ['▘', '▝', '▀', '▖', '▌', '▞', '▛'];

#[test]
fn h_swaps_the_folders_name_everywhere_on_the_card_and_back() {
    let _home = HomeSandbox::new();
    let mut app = telling(cards(1, "dotfiles"), SETTLED);
    let count = |app: &App, text: &str| {
        let rows = rows(app, 80, 24);
        rows.iter().map(|r| r.matches(text).count()).sum::<usize>()
    };
    let secret = "a secret project";
    assert_eq!((count(&app, "dotfiles"), count(&app, secret)), (2, 0));
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert_eq!((count(&app, "dotfiles"), count(&app, secret)), (0, 2));
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert_eq!((count(&app, "dotfiles"), count(&app, secret)), (2, 0));
}

#[test]
fn without_colour_the_card_is_its_sentences_in_normal_text() {
    let _home = HomeSandbox::new();
    let _colour = theme::ColourOffSandbox::new(true);
    let mut app = telling(cards(2, "проект"), 0);
    let body = |app: &App| rows(app, 120, 36)[2..35].to_vec();
    let first = "it started on jan 3, at 1:12 in the morning.";
    let want = |second: &str, at: usize| {
        screen(
            120,
            33,
            &[
                (15, row(120, &[(at, first)])),
                (17, row(120, &[(at, second)])),
            ],
        )
    };
    let shown = "you, opus 4.5, and a folder called проект.";
    let hidden = "you, opus 4.5, and a secret project.";
    assert_eq!(body(&app), want(shown, 38), "whole, at once");
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert_eq!(body(&app), want(hidden, 38));
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(app.wrapped.as_ref().and_then(Deck::at), Some(1));
    assert_eq!(body(&app), want(hidden, 38), "no change between");
}

#[test]
fn a_folder_name_no_scene_can_hold_leaves_the_card_to_its_sentences() {
    let _home = HomeSandbox::new();
    let name = "\u{1}".repeat(255);
    let app = telling(cards(1, &name), SETTLED);
    let rows = rows(&app, 80, 24);
    // A row ends wherever it is full, inside an escape too.
    let body: String = rows[2..23].iter().map(|row| row.trim()).collect();
    assert!(!body.contains(BLOCKS), "no picture");
    assert_eq!(body.matches("\\u{1}").count(), 255, "every character of it");
}

/// The buffer lays some names down wider than the whole string measures: the
/// measure the overlay takes must be those cells, and each name must show
/// whole, everything after it included, in its sentence, on the monitor and as
/// plain text.
#[test]
fn a_name_drawn_wider_than_its_string_measures_shows_whole() {
    let _home = HomeSandbox::new();
    // Arabic lam-alef, half-width katakana with voicing marks, a joined emoji
    // and combining marks; behind a half-width sound mark and a two-cell emoji
    // the buffer leaves their cell blank.
    for (name, drawn) in [
        ("سلام", "سلام"),
        ("ｶﾞｶﾞ", "ｶﾞ ｶﾞ "),
        ("👩‍🚀", "👩‍🚀 "),
        ("nai\u{308}ve", "nai\u{308}ve"),
    ] {
        let mut probe = Buffer::empty(Rect::new(0, 0, 40, 1));
        let (cells, _) = probe.set_stringn(0, 0, name, usize::MAX, Style::new());
        assert_eq!(
            usize::from(cells),
            grapheme_cells(name),
            "{name}: its measure"
        );
        let count = |scene: &[String], text: &str| -> usize {
            scene.iter().map(|row| row.matches(text).count()).sum()
        };
        let said = format!(" you, opus 4.5, and a folder called {drawn}. ");
        for (w, h) in [(120, 36), (80, 24)] {
            let scene = rows(&telling(cards(1, name), SETTLED), w, h);
            assert_eq!(count(&scene, &said), 1, "{w}x{h}: {name} in its sentence");
            assert_eq!(
                count(&scene, drawn.trim_end()),
                2,
                "{w}x{h}: {name} on the monitor"
            );
        }
        // Long enough to be the wider of the two lines: the block is only as
        // wide as the name's own measure makes it.
        let _colour = theme::ColourOffSandbox::new(true);
        let long = format!("{name}-project");
        let plain = rows(&telling(cards(1, &long), SETTLED), 80, 24);
        let said = format!("you, opus 4.5, and a folder called {drawn}-project.");
        assert!(
            plain.iter().any(|row| row.contains(&said)),
            "{name}: {plain:?}"
        );
    }
}

/// A name wider than a row goes on over the next one, cut where the buffer's
/// own cells fill it: between two letters, or inside one letter that its
/// voicing marks alone make wider than a row.
#[test]
fn a_name_wider_than_a_row_keeps_every_mark_and_its_full_stop() {
    let _home = HomeSandbox::new();
    let body = |name: &str| -> String {
        rows(&telling(cards(1, name), SETTLED), 80, 24)[2..23]
            .iter()
            .flat_map(|row| row.chars())
            .filter(|c| *c != ' ' && !BLOCKS.contains(c))
            .collect()
    };
    let one_letter = format!("ｶ{}", "ﾞ".repeat(84));
    let said = format!("andafoldercalled{one_letter}.");
    assert!(body(&one_letter).contains(&said), "in the scene");
    let _colour = theme::ColourOffSandbox::new(true);
    for name in ["ｶﾞ".repeat(40), one_letter] {
        let plain = body(&name);
        let said = format!("andafoldercalled{name}.");
        assert!(plain.ends_with(&said), "{name}: {plain}");
    }
}

#[test]
fn under_reduced_motion_the_card_stands_at_its_final_frame_and_nothing_moves() {
    let _home = HomeSandbox::new();
    let state = AppState {
        reduce_motion: true,
        ..AppState::default()
    };
    let mut app = tell(opened_with(Some(stats()), state), cards(2, "dotfiles"), 0);
    let first = frame(&app, 120, 36);
    for at in [4_200, 9_000, 600_000] {
        app.anim_phase_ms = Some(at);
        assert_eq!(frame(&app, 120, 36), first, "{at}: not even a blink");
    }
    // The words are the ones a card with motion ends on.
    let moving = telling(cards(2, "dotfiles"), SETTLED);
    let words = |buf: &Buffer| -> Vec<String> {
        buffer_rows(buf)
            .iter()
            .map(|r| r.replace(BLOCKS, " "))
            .collect()
    };
    assert_eq!(words(&first), words(&frame(&moving, 120, 36)));
    // The next card shows at once too, with no scene closing before it.
    handle_key(&mut app, key(KeyCode::Right));
    let next = frame(&app, 120, 36);
    assert_eq!(next[(60, 20)], first[(60, 20)]);
    assert_eq!(buffer_rows(&next)[2..35], buffer_rows(&first)[2..35]);
}

#[test]
fn the_change_goes_dark_on_the_mascot_and_the_chrome_stays() {
    let _home = HomeSandbox::new();
    let mut app = telling(cards(2, "dotfiles"), SETTLED);
    let before = rows(&app, 120, 36);
    assert_eq!(before[0], top_row(120, "▰▱ 50% in context"));
    handle_key(&mut app, key(KeyCode::Right));
    let house = scene::HOUSE.color();
    // The top row through the change: as it stood, but for the meter, which
    // is on the second card from the key on.
    let top = top_row(120, "▰▰ 100% in context");
    // How many cells of the scene are dark, at a time after the key.
    let mut dark = |after: u64| {
        app.anim_phase_ms = Some(SETTLED + after);
        let buf = frame(&app, 120, 36);
        assert_eq!(buffer_rows(&buf)[0], top);
        (2..35u16)
            .flat_map(|y| (0..120u16).map(move |x| (x, y)))
            .filter(|at| buf[*at].bg == house && buf[*at].symbol() == " ")
            .count()
    };
    let (open, closing, shut) = (dark(0), dark(150), dark(250));
    assert_eq!(shut, 120 * 33, "closed");
    assert!(open < closing && closing < shut, "{open} {closing} {shut}");
    let opening = dark(400);
    assert!(open < opening && opening < shut, "{opening}");
    assert!(dark(560) <= open, "wide open by 0.6 s");
}

#[test]
fn every_word_typed_round_the_picture_copies_as_it_reads() {
    let _home = HomeSandbox::new();
    for (w, h) in [(120, 36), (80, 24)] {
        let app = telling(cards(9, "dotfiles"), SETTLED);
        let rows = rows(&app, w, h);
        for chrome in [0, 1, usize::from(h) - 1] {
            assert!(!rows[chrome].contains(BLOCKS), "row {chrome}");
        }
        let around = rows
            .iter()
            .filter(|row| row.contains("dotfiles"))
            .all(|row| row.contains(" dotfiles ") || row.contains(" dotfiles. "));
        assert!(around, "{w}x{h}: plain cells round each name");
    }
    let small = rows(&telling(cards(1, "dotfiles"), SETTLED), 80, 24);
    assert!(
        small
            .iter()
            .any(|row| row.contains(" you, opus 4.5, and a folder called dotfiles. "))
    );
}

#[test]
fn the_headers_mascot_neither_moves_nor_changes_for_the_overlay() {
    let _home = HomeSandbox::new();
    let mut with = telling(cards(2, "dotfiles"), 0);
    let mut without = opened(Some(stats()));
    handle_key(&mut without, key(KeyCode::Esc));
    for at in (0..20_000).step_by(400) {
        for app in [&mut with, &mut without] {
            app.anim_phase_ms = Some(at);
        }
        frame(&with, 120, 36);
        if at == 10_000 {
            handle_key(&mut with, key(KeyCode::Right));
        }
        assert_eq!(with.mascot.draw(at), without.mascot.draw(at), "{at}");
    }
    with.wrapped = None;
    assert_eq!(rows(&with, 120, 36)[..4], rows(&without, 120, 36)[..4]);
}

// ── size and colour ──────────────────────────────────────────────────────────

#[test]
fn below_80x24_the_overlay_shows_the_size_note_and_the_close_hint() {
    let _home = HomeSandbox::new();
    let app = telling(cards(1, "dotfiles"), SETTLED);
    assert_eq!((MIN_COLS, MIN_ROWS), (80, 24));
    let note = "make the terminal at least 80x24";
    for (w, h) in [(79u16, 24u16), (80, 23), (40, 10)] {
        let got = rows(&app, w, h);
        // The 32-cell, 2-row block centred, an odd spare cell or row before it.
        let top = usize::from(h.saturating_sub(1) / 2);
        let left = (usize::from(w) - 31) / 2;
        let want = screen(
            w.into(),
            h.into(),
            &[
                (top, row(w.into(), &[(left, note)])),
                (top + 1, row(w.into(), &[(left, "esc · q close")])),
            ],
        );
        assert_eq!(got, want, "{w}x{h}");
    }
}

#[test]
fn no_size_from_1x1_up_panics_and_a_resize_mid_animation_redraws() {
    let _home = HomeSandbox::new();
    let mut app = telling(cards(9, "dotfiles"), 1_500);
    for w in 1..=81u16 {
        for h in (1..=25u16).step_by(2) {
            frame(&app, w, h);
        }
    }
    for (w, h) in [(250, 24), (80, 70), (250, 70), (300, 100), (131, 37)] {
        frame(&app, w, h);
    }
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    handle_key(&mut app, key(KeyCode::Null));
    handle_key(&mut app, key(KeyCode::Right));
    for (w, h, at) in [
        (120, 36, 1_600),
        (30, 8, 1_700),
        (80, 24, 1_900),
        (1, 1, 2_500),
        (250, 70, 3_000),
        (120, 36, 3_500),
    ] {
        term.backend_mut().resize(w, h);
        term.autoresize().unwrap();
        app.anim_phase_ms = Some(at);
        term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
    }
    assert_eq!(
        term.backend().buffer(),
        &frame(&app, 120, 36),
        "nothing of another size is left"
    );
}

/// Every colour a cell of `buf` carries.
fn colours(buf: &Buffer) -> Vec<Color> {
    buf.content
        .iter()
        .flat_map(|c| [c.fg, c.bg, c.underline_color])
        .collect()
}

#[test]
fn on_the_compatible_tier_every_overlay_colour_resolves_through_the_theme() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(theme::Tier::Compatible);
    let mut frames = vec![
        frame(&opened(None), 120, 36),
        frame(&opened(Some(stats())), 120, 36),
    ];
    let mut app = telling(cards(2, "dotfiles"), 0);
    for at in [100, 2_000, SETTLED] {
        app.anim_phase_ms = Some(at);
        frames.push(frame(&app, 120, 36));
        frames.push(frame(&app, 80, 24));
    }
    handle_key(&mut app, key(KeyCode::Right));
    app.anim_phase_ms = Some(SETTLED + 100);
    frames.push(frame(&app, 120, 36));
    frames.push(frame(&app, 60, 20));
    for buf in &frames {
        let rgb: Vec<Color> = colours(buf)
            .into_iter()
            .filter(|c| matches!(c, Color::Rgb(..)))
            .collect();
        assert_eq!(rgb, Vec::<Color>::new());
    }
}

/// The first `⌃c` only arms the quit; its prompt must stay visible over the
/// overlay, which hides the footer, so the alert takes the hint row.
#[test]
fn the_ctrl_c_arm_prompt_shows_over_the_overlay() {
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};
    let _home = HomeSandbox::new();
    let mut app = telling(cards(1, "dotfiles"), SETTLED);
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    );
    assert!(app.wrapped.is_some(), "one ctrl+c only arms");
    let rows = rows(&app, 120, 36);
    assert!(
        rows[35].contains("press ⌃c again to quit"),
        "the arm's prompt is visible: {:?}",
        rows[35]
    );
}

/// Below the deck's minimum size the size note gives its last row to the
/// alert, so the prompt stays visible there too; a one-row terminal shows the
/// alert alone and nothing panics.
#[test]
fn the_ctrl_c_arm_prompt_shows_under_the_size_note() {
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};
    let _home = HomeSandbox::new();
    let mut app = telling(cards(1, "dotfiles"), SETTLED);
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    );
    let rows = rows(&app, 60, 20);
    assert!(
        rows[19].contains("press ⌃c again to quit"),
        "the arm's prompt is visible under the size note: {:?}",
        rows[19]
    );
    assert!(
        rows.iter()
            .any(|r| r.contains("make the terminal at least 80x24")),
        "the size note still shows"
    );
    for (w, h) in [(1, 1), (60, 1), (60, 2)] {
        drop(frame(&app, w, h));
    }
}

// ── run by hand ──────────────────────────────────────────────────────────────

/// An opening told off a file of story values (`opening`: `date`, `time`,
/// `model`, `project`).
fn opening_off(path: &std::path::Path) -> Card {
    use crate::tui::wrapped::{Family, Opening, opening_lines};
    let text = std::fs::read_to_string(path).expect("the story file");
    let story: serde_json::Value = serde_json::from_str(&text).expect("json");
    let value = |name: &str| story["opening"][name].as_str().map(str::to_owned);
    let when = format!(
        "{} {}",
        value("date").expect("a date"),
        value("time").expect("a time")
    );
    let when = chrono::NaiveDateTime::parse_from_str(&when, "%Y-%m-%d %H:%M").expect("a moment");
    let (model, folder) = (value("model"), value("project"));
    Card::Opening(Opening {
        when,
        model: model.clone().map(|model| (model, Family::Claude)),
        folder: folder.clone(),
        lines: opening_lines("1:12", "morning", model.as_deref(), folder.as_deref()),
    })
}

/// Writes the opening's frames as terminal codes, each with the moment it is
/// drawn at, for a recorder to replay at their own pace: one JSON line
/// `[ms, "codes"]` per frame, every 33 ms while the card moves and every 80
/// once it has settled, then the change to a second card.
#[test]
#[ignore = "writes a reel; set CLAUTH_WRAPPED_STORY (a story file) and CLAUTH_WRAPPED_REEL (a directory)"]
fn write_the_openings_reel() {
    use ratatui::{TerminalOptions, Viewport, backend::CrosstermBackend, layout::Rect};
    let path = |name: &str| {
        std::path::PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
    };
    let story = opening_off(&path("CLAUTH_WRAPPED_STORY"));
    let dir = path("CLAUTH_WRAPPED_REEL");
    let _home = HomeSandbox::new();
    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let mut app = telling(vec![story.clone(); 9], 0);
        let mut bytes = Vec::new();
        let mut reel = String::new();
        let mut at = 0;
        let mut stepped = false;
        while at < 9_800 {
            app.anim_phase_ms = Some(at);
            if at >= 8_000 && !stepped {
                handle_key(&mut app, key(KeyCode::Char(' ')));
                stepped = true;
            }
            let mut term = Terminal::with_options(
                CrosstermBackend::new(&mut bytes),
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, w, h)),
                },
            )
            .unwrap();
            term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
            drop(term);
            let codes = String::from_utf8(std::mem::take(&mut bytes)).expect("codes are text");
            reel.push_str(&serde_json::json!([at, codes]).to_string());
            reel.push('\n');
            at += app.fast_frame().map_or(80, |every| {
                u64::try_from(every.as_millis()).expect("a frame")
            });
        }
        std::fs::write(dir.join(format!("{w}x{h}.reel")), reel).expect("the reel");
    }
}

/// Times 200 whole draws of the opening at 250x70, every cell sent to the
/// terminal each time, across its animation.
#[test]
#[ignore = "times the release build; run with --release --nocapture"]
fn time_the_openings_draw() {
    use ratatui::{TerminalOptions, Viewport, backend::CrosstermBackend, layout::Rect};
    let _home = HomeSandbox::new();
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let mut app = telling(cards(9, "dotfiles"), 0);
        // In milliseconds.
        let mut times: Vec<f64> = (0..200u64)
            .map(|nth| {
                app.anim_phase_ms = Some(nth * 40);
                let mut codes = Vec::with_capacity(1 << 20);
                let mut term = Terminal::with_options(
                    CrosstermBackend::new(&mut codes),
                    TerminalOptions {
                        viewport: Viewport::Fixed(Rect::new(0, 0, 250, 70)),
                    },
                )
                .unwrap();
                let start = std::time::Instant::now();
                term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_unstable_by(f64::total_cmp);
        let tier = match tier {
            theme::Tier::Full => "full tier",
            theme::Tier::Compatible => "compatible tier",
        };
        println!(
            "{tier}: fastest {:.2}, median {:.2}, 95th {:.2}, worst {:.2} ms of {} draws",
            times[0],
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            times[times.len() - 1],
            times.len()
        );
    }
}
