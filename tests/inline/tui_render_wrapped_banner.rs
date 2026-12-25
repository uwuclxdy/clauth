//! The banner every tab shows and the rest of the recap's entry: the row,
//! where it sits and when it shows, its compacting phase and calm crests, the
//! `[w] open` keycap through every ready frame, the `w in context` hint, the
//! seen store's wiring, and the Tokens tab outside the window, byte for byte
//! as it drew before the recap had an entry.

use super::paint;
use crate::profile::{AppConfig, AppState};
use crate::testutil::{HomeSandbox, TierSandbox, buffer_rows, key};
use crate::tokens::{DayModelTokens, DayTokens, ModelTokens, TokenStats, with_today_pinned};
use crate::tui::app::{App, Tab, ToastKind, TokenView, handle_key};
use crate::tui::theme::{self, Tier};
use crate::tui::wrapped::{BANNER_CREST_MS, BANNER_FIRST_MS, Deck, Seen, Sweep, opening};
use chrono::NaiveDate;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Color;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn split(model: &str, input: u64, output: u64, cache_read: u64) -> ModelTokens {
    ModelTokens {
        model: model.to_owned(),
        input,
        output,
        cache_read,
        ..Default::default()
    }
}

/// Two late-2026 days of one model.
fn stats() -> TokenStats {
    let days = [("2026-11-30", 1_200_000), ("2026-12-01", 3_400_000)];
    TokenStats {
        models: vec![split("claude-opus-4-8", 1_000_000, 600_000, 3_000_000)],
        daily: days
            .iter()
            .map(|(date, tokens)| DayTokens {
                date: (*date).to_owned(),
                tokens: *tokens,
            })
            .collect(),
        daily_models: days
            .iter()
            .map(|(date, tokens)| DayModelTokens {
                date: (*date).to_owned(),
                model: "claude-opus-4-8".to_owned(),
                in_out: tokens / 2,
                split: Some(split("claude-opus-4-8", tokens / 4, tokens / 4, tokens / 2)),
                hours: None,
            })
            .collect(),
        total_input: 1_000_000,
        total_output: 600_000,
        total_cache_read: 3_000_000,
        ..Default::default()
    }
}

/// A fresh run's Tokens tab on the local date `today`, the clock at 0.
fn tokens_app(today: NaiveDate, view: TokenView) -> App {
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_view = view;
    app.token_stats = Some(stats());
    app.local_today_override = Some(today);
    app.anim_phase_ms = Some(0);
    app
}

fn frame(app: &App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
    term.backend().buffer().clone()
}

/// The frame's rows, the UTC "today" the dashboard reads pinned beside the
/// local date the app holds.
fn rows(app: &App, w: u16, h: u16) -> Vec<String> {
    with_today_pinned("2026-12-01", || buffer_rows(&frame(app, w, h)))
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

const MESSAGE: &str = "✦ 2026 IN CONTEXT IS READY!  [w] open";

/// What the row reads while it compacts, its star as it stands at 0 ms.
const COMPACTING: &str = "✻ Compacting 2026...";

/// The banner row: `message` centred on it.
fn banner_row(width: usize, message: &str) -> String {
    let start = (width - message.chars().count()) / 2;
    row(width, &[(start, message)])
}

/// Every tab's frame at 120x36, the clock where the app holds it.
fn tab_rows(app: &mut App, tab: Tab) -> Vec<String> {
    app.tab = tab;
    rows(app, 120, 36)
}

/// The header's three rows, then the banner: the row the body would start on.
const BANNER_Y: usize = 3;

fn painted(width: u16, sweep: Sweep) -> Buffer {
    let area = Rect::new(0, 0, width, 1);
    let mut buf = Buffer::empty(area);
    paint(&mut buf, area, 2026, sweep);
    buf
}

fn symbols(buf: &Buffer) -> String {
    buffer_rows(buf).concat()
}

fn fg(buf: &Buffer, x: u16) -> Option<Color> {
    buf.cell((x, 0)).map(|c| c.fg)
}

/// Whether two one-row paints hold the same symbols and styles in `cols`.
fn same_cells(a: &Buffer, b: &Buffer, cols: std::ops::Range<u16>) -> bool {
    cols.into_iter().all(|x| a.cell((x, 0)) == b.cell((x, 0)))
}

// ── where it shows ─────────────────────────────────────────────────────────

#[test]
fn the_banner_reads_its_year_on_one_row_between_the_header_and_the_tab() {
    let _home = HomeSandbox::new();
    for (view, w, h, border) in [
        (TokenView::Dashboard, 120, 36, DASHBOARD_120X36[2]),
        (TokenView::Dashboard, 80, 24, DASHBOARD_80X24[2]),
        (TokenView::Models, 80, 24, MODELS_80X24[2]),
    ] {
        let mut app = tokens_app(date(2026, 12, 20), view);
        drop(rows(&app, w, h));
        app.anim_phase_ms = Some(BANNER_FIRST_MS);
        let got = rows(&app, w, h);
        assert_eq!(
            got[BANNER_Y],
            banner_row(usize::from(w), MESSAGE),
            "{view:?} {w}x{h}"
        );
        assert_eq!(
            got[BANNER_Y + 1],
            border,
            "{view:?} {w}x{h}: the tab starts right under it"
        );
    }
}

#[test]
fn the_banner_names_the_window_s_default_year_in_january() {
    let _home = HomeSandbox::new();
    let app = tokens_app(date(2027, 1, 10), TokenView::Dashboard);
    app.config().state.reduce_motion = true;
    assert_eq!(
        rows(&app, 120, 36)[BANNER_Y],
        banner_row(120, "✦ 2026 IN CONTEXT IS READY!  [w] open")
    );
}

#[test]
fn every_tab_shows_the_banner_inside_the_window_and_none_outside_it_or_once_opened() {
    let home = HomeSandbox::new();
    let mut inside = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    inside.config().state.reduce_motion = true;
    let mut outside = tokens_app(date(2026, 12, 11), TokenView::Dashboard);
    for tab in Tab::ALL {
        let with = tab_rows(&mut inside, tab);
        let without = tab_rows(&mut outside, tab);
        assert_eq!(with[BANNER_Y], banner_row(120, MESSAGE), "{tab:?}");
        assert_ne!(without[BANNER_Y], with[BANNER_Y], "{tab:?} outside");
        assert_eq!(
            with[BANNER_Y + 1],
            without[BANNER_Y],
            "{tab:?}: the tab's body starts right under the banner"
        );
    }
    // From the run's first frame, on whichever tab that is.
    let mut first = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    assert_eq!(
        tab_rows(&mut first, Tab::Overview)[BANNER_Y],
        banner_row(120, COMPACTING)
    );

    Seen::default()
        .record(&home.home().join(".clauth"), 2026)
        .unwrap();
    let mut opened = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    for tab in Tab::ALL.into_iter().filter(|tab| *tab != Tab::Tokens) {
        assert_eq!(
            tab_rows(&mut opened, tab),
            tab_rows(&mut outside, tab),
            "{tab:?}: an opened year reserves no row"
        );
    }
}

#[test]
fn the_banner_paints_every_cell_of_its_row() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Full);
    let app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    app.config().state.reduce_motion = true;
    let buf = frame(&app, 120, 36);
    let unpainted: Vec<u16> = (0..120)
        .filter(|x| {
            buf.cell((*x, BANNER_Y as u16))
                .is_none_or(|c| c.bg == Color::Reset || c.bg == theme::bg())
        })
        .collect();
    assert_eq!(unpainted, Vec::<u16>::new());
}

#[test]
fn an_opened_year_or_a_date_outside_the_window_shows_no_banner_and_reserves_no_row() {
    let home = HomeSandbox::new();
    let clauth = home.home().join(".clauth");
    Seen::default().record(&clauth, 2026).unwrap();
    for today in [date(2026, 12, 20), date(2026, 12, 11), date(2027, 1, 11)] {
        let app = tokens_app(today, TokenView::Dashboard);
        let got = rows(&app, 120, 36);
        assert_eq!(
            got[1..35],
            DASHBOARD_120X36[..34],
            "{today}: every row but the footer as before"
        );
    }
}

#[test]
fn a_narrow_row_drops_the_keycap_then_the_mark_then_cuts_the_message() {
    let marked = "✦ 2026 IN CONTEXT IS READY!";
    let bare = "2026 IN CONTEXT IS READY!";
    let cases = [
        // The whole 37 cells fit from 37 on, the marked message's 27 from 27,
        // the bare one's 25 from 25.
        (38, row(38, &[(0, MESSAGE)])),
        (37, row(37, &[(0, MESSAGE)])),
        (36, row(36, &[(4, marked)])),
        (27, row(27, &[(0, marked)])),
        (26, row(26, &[(0, bare)])),
        (25, row(25, &[(0, bare)])),
        (20, row(20, &[(0, "2026 IN CONTEXT IS …")])),
        (1, "…".to_owned()),
    ];
    for (width, want) in cases {
        assert_eq!(
            symbols(&painted(width, Sweep::Still)),
            want,
            "{width} cells"
        );
    }
    // Compacting: its 20 cells from 20 on, cut without its star below.
    let cases = [
        (21, row(21, &[(0, COMPACTING)])),
        (20, row(20, &[(0, COMPACTING)])),
        (19, row(19, &[(0, "Compacting 2026...")])),
        (18, row(18, &[(0, "Compacting 2026...")])),
        (12, row(12, &[(0, "Compacting …")])),
        (1, "…".to_owned()),
    ];
    for (width, want) in cases {
        assert_eq!(
            symbols(&painted(width, Sweep::First(0))),
            want,
            "{width} cells, compacting"
        );
    }
    let mut empty = Buffer::empty(Rect::new(0, 0, 0, 1));
    paint(&mut empty, Rect::new(0, 0, 0, 1), 2026, Sweep::First(600));
    assert_eq!(empty.area.width, 0, "a zero-width row paints nothing");
}

#[test]
fn the_tab_draws_with_the_banner_down_to_1x1_through_its_first_sweep() {
    let _home = HomeSandbox::new();
    // Each side of the row's breaks (the keycap from 37, the mark from 27,
    // the cut below 25, the compacting text's own at 20) and the widths the
    // fill's leading edge is wider than (up to 3); the widths between are not
    // drawn.
    let widths = [
        1, 2, 3, 4, 5, 8, 10, 19, 20, 24, 25, 26, 27, 36, 37, 80, 120,
    ];
    let heights = (1..=12).chain([24, 36]);
    for h in heights {
        for w in widths {
            let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
            for t in [0, 300, BANNER_CREST_MS, BANNER_FIRST_MS] {
                app.anim_phase_ms = Some(t);
                drop(frame(&app, w, h));
            }
        }
    }
}

// ── its motion ─────────────────────────────────────────────────────────────

#[test]
fn the_sweep_runs_first_then_a_calm_crest_every_seven_seconds() {
    let at = Sweep::at;
    assert_eq!(at(0), Sweep::First(0));
    assert_eq!(at(BANNER_FIRST_MS - 1), Sweep::First(BANNER_FIRST_MS - 1));
    assert_eq!(at(2_400), Sweep::Still);
    assert_eq!(at(6_999), Sweep::Still);
    assert_eq!(at(7_000), Sweep::Calm(0));
    assert_eq!(at(8_599), Sweep::Calm(1_599));
    assert_eq!(at(8_600), Sweep::Still);
    assert_eq!(at(13_999), Sweep::Still);
    assert_eq!(at(14_000), Sweep::Calm(0));
    assert_eq!(at(70_800), Sweep::Calm(800));
}

#[test]
fn the_fill_lights_each_letter_as_it_passes() {
    let _tier = TierSandbox::new(Tier::Full);
    // 120 cells: the compacting text spans 50..=69, its letters 52..=69. The
    // fill's edge crosses the row's 120 cells in 2 s, 60 cells a second.
    let unlit = Some(theme::text_faint_color());
    let lit = Some(theme::warning_color());
    let start = painted(120, Sweep::First(0));
    assert_eq!(symbols(&start), banner_row(120, COMPACTING));
    for x in 50..=69 {
        assert_eq!(fg(&start, x), unlit, "column {x} before the fill");
    }
    let half = painted(120, Sweep::First(BANNER_CREST_MS / 2));
    for x in 52..=69 {
        let want = if x < 60 { lit } else { unlit };
        assert_eq!(fg(&half, x), want, "column {x} with the fill's edge on 60");
    }
    assert_eq!(
        fg(&half, 50),
        Some(theme::accent_2_color()),
        "the star in the warm accent once the fill has passed it"
    );
    let passed = painted(120, Sweep::First(BANNER_CREST_MS));
    for x in 52..=69 {
        assert_eq!(fg(&passed, x), lit, "column {x} once the fill crossed");
    }
    // The fill is a wash under the letters too: it paints the cells behind
    // its edge and leaves the ones ahead of it as they were.
    let bg = |buf: &Buffer, x: u16| buf.cell((x, 0)).map(|c| c.bg);
    assert_ne!(bg(&half, 10), bg(&start, 10), "filled behind the edge");
    assert_eq!(bg(&half, 100), bg(&start, 100), "unfilled ahead of it");
}

#[test]
fn the_star_turns_while_it_compacts_and_the_text_stays() {
    let star = |t: u64| symbols(&painted(120, Sweep::First(t))).chars().nth(50);
    let turns: Vec<Option<char>> = [0, 119, 120, 240, 360, 480].map(star).to_vec();
    assert_eq!(
        turns,
        [
            Some('✻'),
            Some('✻'),
            Some('✶'),
            Some('✳'),
            Some('✢'),
            Some('✻')
        ]
    );
    for t in (0..BANNER_FIRST_MS).step_by(37) {
        let row = symbols(&painted(120, Sweep::First(t)));
        assert_eq!(
            row.chars().skip(51).collect::<String>().trim_end(),
            " Compacting 2026...",
            "{t} ms in: the words stand still behind the star"
        );
        assert_eq!(row.chars().take(50).collect::<String>().trim(), "", "{t}");
    }
}

#[test]
fn the_compacting_phase_settles_into_the_ready_row_within_three_seconds() {
    let _tier = TierSandbox::new(Tier::Full);
    let still = painted(120, Sweep::Still);
    assert_eq!(symbols(&still), banner_row(120, MESSAGE));
    assert!(
        (0..BANNER_FIRST_MS).all(|t| painted(120, Sweep::First(t)) != still),
        "it compacts for the whole first phase"
    );
    for t in BANNER_FIRST_MS..3_000 {
        assert_eq!(painted(120, Sweep::at(t)), still, "{t} ms in");
    }
}

#[test]
fn a_calm_crest_tints_the_row_and_keeps_every_glyph() {
    let _tier = TierSandbox::new(Tier::Full);
    let still = painted(120, Sweep::Still);
    let calm = painted(120, Sweep::Calm(800));
    assert_eq!(symbols(&calm), symbols(&still));
    assert!(!same_cells(&calm, &still, 0..70), "the crest shows");
    // The ready row spans 41..=77: its mark on 41, its letters 43..=67.
    assert_eq!(fg(&calm, 41), Some(theme::accent_2_color()), "the mark");
    for x in 43..=67 {
        if symbols(&calm).chars().nth(usize::from(x)) != Some(' ') {
            assert_eq!(fg(&calm, x), Some(theme::warning_color()), "column {x} lit");
        }
    }
}

#[test]
fn the_keycap_reads_the_same_on_every_ready_frame() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        // `[w] open` stands in the row's last eight cells of its 37.
        for (width, keycap) in [(120u16, 70..78u16), (80, 50..58)] {
            let still = painted(width, Sweep::Still);
            let cap: String = keycap
                .clone()
                .filter_map(|x| still.cell((x, 0)).map(|c| c.symbol().to_owned()))
                .collect();
            assert_eq!(cap, "[w] open", "{tier:?} {width}");
            for t in (BANNER_FIRST_MS..20_000).step_by(11) {
                let frame = painted(width, Sweep::at(t));
                assert!(
                    same_cells(&frame, &still, keycap.clone()),
                    "{tier:?} {width}: {t} ms in"
                );
            }
        }
    }
}

/// On the compatible tier every cell of every sweep frame keeps an xterm
/// index: a raw RGB anywhere in the banner would leave a 24-bit cell.
#[test]
fn a_compatible_banner_keeps_xterm_indexes_through_every_sweep() {
    let _tier = TierSandbox::new(Tier::Compatible);
    for t in (0..20_000).step_by(50) {
        let buf = painted(120, Sweep::at(t));
        let rgb: Vec<u16> = (0..120)
            .filter(|x| {
                buf.cell((*x, 0)).is_some_and(|c| {
                    matches!(c.fg, Color::Rgb(..)) || matches!(c.bg, Color::Rgb(..))
                })
            })
            .collect();
        assert_eq!(rgb, Vec::<u16>::new(), "{t} ms in");
    }
}

#[test]
fn reduced_motion_draws_the_banner_settled_at_every_moment() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Full);
    let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    app.config().state.reduce_motion = true;
    let still = painted(120, Sweep::Still);
    for t in [0, 300, 600, 7_800] {
        app.anim_phase_ms = Some(t);
        let buf = frame(&app, 120, 36);
        let row = Rect::new(0, BANNER_Y as u16, 120, 1);
        let mut drawn = Buffer::empty(Rect::new(0, 0, 120, 1));
        for x in 0..120 {
            if let (Some(from), Some(to)) = (buf.cell((x, row.y)), drawn.cell_mut((x, 0))) {
                *to = from.clone();
            }
        }
        assert_eq!(drawn, still, "{t} ms");
    }
}

#[test]
fn the_sweep_starts_at_the_banner_s_first_draw_in_a_run() {
    let _home = HomeSandbox::new();
    // The run starts the day before the window opens: no banner to draw.
    let mut app = tokens_app(date(2026, 12, 11), TokenView::Dashboard);
    app.tab = Tab::Overview;
    app.anim_phase_ms = Some(30_000);
    drop(rows(&app, 120, 36));
    assert_eq!(
        app.wrapped_banner_since.get(),
        None,
        "no banner outside the window"
    );
    app.local_today_override = Some(date(2026, 12, 12));
    app.anim_phase_ms = Some(40_000);
    let first = rows(&app, 120, 36);
    assert_eq!(app.wrapped_banner_since.get(), Some(40_000));
    assert_eq!(
        first[BANNER_Y],
        banner_row(120, COMPACTING),
        "the first frame starts compacting, whatever the clock reads"
    );
    app.tab = Tab::Tokens;
    app.anim_phase_ms = Some(40_000 + 360);
    assert_eq!(
        rows(&app, 120, 36)[BANNER_Y],
        banner_row(120, "✢ Compacting 2026..."),
        "the star has turned three times, on another tab as well"
    );
    app.anim_phase_ms = Some(40_000 + BANNER_FIRST_MS);
    assert_eq!(rows(&app, 120, 36)[BANNER_Y], banner_row(120, MESSAGE));
}

// ── w, its hint and its help ───────────────────────────────────────────────

#[test]
fn the_footer_hints_w_in_context_inside_the_window_only() {
    let _home = HomeSandbox::new();
    let footer = |today, view, failed: bool, w: u16, h: u16| {
        let mut app = tokens_app(today, view);
        app.tokens_failed = failed;
        rows(&app, w, h).pop().unwrap()
    };
    let inside = date(2026, 12, 20);
    let pad = |s: &str, w: usize| format!("{s:<w$}");
    assert_eq!(
        footer(inside, TokenView::Dashboard, false, 120, 36),
        pad(
            " ←→ tabs   ↵ models   r reload   w in context   c count cache   t period   a actions   ? help   q quit",
            120
        )
    );
    assert_eq!(
        footer(inside, TokenView::Dashboard, false, 80, 24),
        pad(
            " ←→ tabs   ↵ models   r reload   w in context   c count cache   ? help   q quit",
            80
        )
    );
    assert_eq!(
        footer(inside, TokenView::Models, false, 120, 36),
        pad(
            " ←→ tabs   ↵ detail   w in context   c count cache   t period   a actions   ? help   q back",
            120
        )
    );
    assert_eq!(
        footer(inside, TokenView::Dashboard, true, 120, 36),
        pad(
            " ←→ tabs   ↵ cause   r reload   w in context   a actions   ? help   q quit",
            120
        )
    );
    for outside in [date(2026, 12, 11), date(2027, 1, 11)] {
        assert_eq!(
            footer(outside, TokenView::Dashboard, true, 120, 36),
            pad(
                " ←→ tabs   ↵ cause   r reload   a actions   ? help   q quit",
                120
            )
        );
    }
}

#[test]
fn the_help_lists_w_and_the_overlay_s_keys_inside_the_window() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    handle_key(&mut app, key(KeyCode::Char('?')));
    let got = rows(&app, 120, 36);
    // The modal's left border stands on column 24; its text runs to the
    // scrollbar.
    let body: Vec<String> = got
        .iter()
        .map(|r| {
            let inner: String = r
                .chars()
                .skip(25)
                .take_while(|c| !matches!(c, '┃' | '┊' | '│'))
                .collect();
            inner.trim_end().to_owned()
        })
        .filter(|inner| !inner.is_empty())
        .collect();
    let at = body
        .iter()
        .position(|r| r == "  TOKENS")
        .expect("the tokens section");
    assert_eq!(
        body[at..at + 16],
        [
            "  TOKENS",
            "    ↑ ↓                 move between cards",
            "    pgup/pgdn           move a page of cards",
            "    ↵                   open per-model breakdown",
            "    w                   open in context, the yearly recap",
            "    c                   count cache in token figures",
            "    t                   cycle period · lifetime / daily / weekly /",
            "  monthly",
            "    r                   reload on-disk stats",
            "  IN CONTEXT",
            "    → · space · ↵       next card (space and ↵ close the last)",
            "    ←                   previous card",
            "    h                   hide or show folder names",
            "    [ ]                 previous / next year",
            "    any key             skip a card's animation",
            "    esc · q             close in context",
        ]
    );
}

// ── the seen store ─────────────────────────────────────────────────────────

#[test]
fn opening_records_the_year_and_the_banner_stays_gone_this_run_and_the_next() {
    let home = HomeSandbox::new();
    let file = Seen::path(&home.home().join(".clauth"));
    let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    app.config().state.reduce_motion = true;
    assert_eq!(rows(&app, 120, 36)[BANNER_Y], banner_row(120, MESSAGE));
    assert!(!file.exists());

    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_some());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"opened":[2026]}"#
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(app.wrapped.is_none());
    assert_eq!(
        rows(&app, 120, 36)[BANNER_Y],
        DASHBOARD_120X36[2],
        "gone on close"
    );
    assert_eq!(app.toasts.len(), 0, "a landed record says nothing");

    for later in [date(2026, 12, 31), date(2027, 1, 10)] {
        let next_run = tokens_app(later, TokenView::Dashboard);
        assert_eq!(
            rows(&next_run, 120, 36)[BANNER_Y],
            DASHBOARD_120X36[2],
            "{later}: gone in a later run"
        );
    }
    let next_year = tokens_app(date(2027, 12, 12), TokenView::Dashboard);
    next_year.config().state.reduce_motion = true;
    assert_eq!(
        rows(&next_year, 120, 36)[BANNER_Y],
        banner_row(120, "✦ 2027 IN CONTEXT IS READY!  [w] open"),
        "the next year has its own banner"
    );
}

#[test]
fn opening_an_opened_year_writes_nothing() {
    let home = HomeSandbox::new();
    let clauth = home.home().join(".clauth");
    Seen::default().record(&clauth, 2026).unwrap();
    let file = Seen::path(&clauth);
    std::fs::write(&file, r#"{"opened":[2026],"kept":true}"#).unwrap();
    let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_some());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"opened":[2026],"kept":true}"#,
        "the file stays as it was"
    );
}

#[test]
fn a_failed_record_toasts_like_any_failed_save_keeps_the_overlay_and_the_banner_returns_next_run() {
    let home = HomeSandbox::new();
    let clauth = home.home().join(".clauth");
    let file = Seen::path(&clauth);
    std::fs::create_dir_all(&file).unwrap();
    let mut app = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    app.config().state.reduce_motion = true;

    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    crate::tui::app::on_tick(&mut app);
    let toast = app.toasts.back().expect("a danger toast");
    assert_eq!(
        toast.kind,
        ToastKind::Danger,
        "a failed save is a danger toast"
    );
    let tail = format!(" · failed to write {}", file.display());
    assert!(
        toast.body.starts_with("save failed\n") && toast.body.ends_with(&tail),
        "{:?}",
        toast.body
    );
    let deck = app.wrapped.as_mut().expect("the overlay stays open");
    let recap = deck.recap().cloned().expect("its recap is in");
    deck.start(recap, vec![opening(None, None); 2], 0, true);
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(
        app.wrapped.as_ref().and_then(Deck::at),
        Some(0),
        "past the compactor it opened on"
    );
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(
        app.wrapped.as_ref().and_then(Deck::at),
        Some(1),
        "and steps"
    );

    handle_key(&mut app, key(KeyCode::Esc));
    app.toasts.clear();
    assert_eq!(
        rows(&app, 120, 36)[BANNER_Y],
        DASHBOARD_120X36[2],
        "this run treats the year as opened"
    );
    let next_run = tokens_app(date(2026, 12, 20), TokenView::Dashboard);
    next_run.config().state.reduce_motion = true;
    assert_eq!(rows(&next_run, 120, 36)[BANNER_Y], banner_row(120, MESSAGE));
}

// ── the clock tests read ───────────────────────────────────────────────────

#[test]
fn a_test_that_pins_no_date_stands_outside_the_window() {
    let _home = HomeSandbox::new();
    let app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    assert_eq!(app.local_today(), date(2026, 6, 15));
    assert_eq!(app.wrapped_window(), None);
}

// ── outside the window, the tab as before ──────────────────────────────────

/// The Tokens tab on 2026-12-11 and 2027-01-11 equals what it drew before
/// wrapped had an entry: each `const` below is that frame, every row but the
/// first (the version the header names).
#[test]
fn outside_the_window_the_tokens_tab_draws_as_before() {
    let _home = HomeSandbox::new();
    for today in [date(2026, 12, 11), date(2027, 1, 11)] {
        for (view, w, h, want) in [
            (TokenView::Dashboard, 120, 36, &DASHBOARD_120X36[..]),
            (TokenView::Dashboard, 80, 24, &DASHBOARD_80X24[..]),
            (TokenView::Models, 80, 24, &MODELS_80X24[..]),
        ] {
            let app = tokens_app(today, view);
            assert_eq!(rows(&app, w, h)[1..], *want, "{today} {view:?} {w}x{h}");
        }
        for (view, want) in [
            (TokenView::Dashboard, &DASHBOARD_HELP_120X36[..]),
            (TokenView::Models, &MODELS_HELP_120X36[..]),
        ] {
            let mut app = tokens_app(today, view);
            handle_key(&mut app, key(KeyCode::Char('?')));
            assert_eq!(rows(&app, 120, 36)[1..], *want, "{today} {view:?} help");
        }
    }
}

const DASHBOARD_120X36: [&str; 35] = [
    "▝▜██████▀ [ 0 live ]  [ — tok/s ]                                                                     ● status.claude.ai",
    " ▝▝   ▝▝  overview   usage   tokens   setup   fallback   config   status   services                                     ",
    "╭─ TODAY ────────────────────────────────────────╮╭─ TOTAL ────────────────────────────────────────────────────────────╮",
    "│ idle so far today                              ││ tokens    1.60M                                      75% cache hit │",
    "│ speed     — now · — today                      ││ cost      —                                                        │",
    "│                                                ││ sessions  0                                                        │",
    "│                                                ││ msgs      0                                                        │",
    "│                                                ││                                                                    │",
    "╰────────────────────────────────────────────────╯╰────────────────────────────────────────────────────────────────────╯",
    "╭─ DAILY ──────────────────────────────────────────────────────────────────────────────────────────────────────────────╮",
    "│                                                           ████████                                                   │",
    "│                                                           ████████                                                   │",
    "│                                                  ▅▅▅▅▅▅▅▅ ████████                                                   │",
    "│                                                  ████████ ████████                                                   │",
    "│                                                  ████████ ████████                                                   │",
    "│                                                  ████████ ████████                                                   │",
    "│                                                  nov      dec                                                        │",
    "│                                                   peak 3.40M dec 1                                                   │",
    "╰──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────╯",
    "╭─ TOP MODELS ──────────────────────────────────────── lifetime ─╮╭─ COMPOSITION ─────────────────────────── lifetime ─╮",
    "│ opus 4.8 ██████████████████████████████ 1.60M                  ││ input       ██████░░░░░░░░░░░░░░░░░░░░░░    21.74% │",
    "│                                                                ││ output      ████░░░░░░░░░░░░░░░░░░░░░░░░    13.04% │",
    "│                                                                ││ cache write ░░░░░░░░░░░░░░░░░░░░░░░░░░░░        0% │",
    "│                                                                ││ cache read  ██████████████████░░░░░░░░░░    65.22% │",
    "│                                                                ││                                                    │",
    "╰────────────────────────────────────────────────────────────────╯╰────────────────────────────────────────────────────╯",
    "╭─ HOUR OF DAY ─ lifetime ─╮╭─ ACTIVITY ────────────────────────────────────────────────────────────────────── by day ─╮",
    "│                          ││ no activity data                                                                         │",
    "│                          ││                                                                                          │",
    "│                          ││                                                                                          │",
    "│ ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁ ││                                                                                          │",
    "│ 0     6     12    18     ││                                                                                          │",
    "│                          ││                                                                                          │",
    "╰──────────────────────────╯╰──────────────────────────────────────────────────────────────────────────────────────────╯",
    " ←→ tabs   ↵ models   r reload   c count cache   t period   a actions   ? help   q quit                                 ",
];

const DASHBOARD_80X24: [&str; 23] = [
    "▝▜██████▀ [ 0 live ]  [ — tok/s ]                             ● status.claude.ai",
    " ▝▝   ▝▝  ‹  tokens  ›                                                          ",
    "╭─ TODAY ───────────────────────╮╭─ TOTAL ────────────────────────────────────╮┃",
    "│ idle so far today             ││ tokens    1.60M              75% cache hit │┃",
    "│ speed     — now · — today     ││ cost      —                                │┃",
    "│                               ││ sessions  0                                │┃",
    "│                               ││ msgs      0                                │┃",
    "│                               ││                                            │┃",
    "╰───────────────────────────────╯╰────────────────────────────────────────────╯┃",
    "╭─ DAILY ─────────────────────────────────────────────────────────────────────╮┃",
    "│                              ▅▅▅▅▅▅▅▅ ████████                              │┃",
    "│                              peak 3.40M dec 1                               │┃",
    "╰─────────────────────────────────────────────────────────────────────────────╯┃",
    "╭─ TOP MODELS ───────────────── lifetime ─╮╭─ COMPOSITION ───────── lifetime ─╮┃",
    "│ opus 4.8 ████████████████████████ 1.60M ││ input       ███░░░░░░░░░  21.74% │┃",
    "│                                         ││ output      ██░░░░░░░░░░  13.04% │┃",
    "│                                         ││ cache write ░░░░░░░░░░░░      0% │┃",
    "│                                         ││ cache read  ████████░░░░  65.22% │┃",
    "│                                         ││                                  │┃",
    "╰─────────────────────────────────────────╯╰──────────────────────────────────╯┃",
    "                                                                               ┊",
    "                                                                               ┊",
    " ←→ tabs   ↵ models   r reload   c count cache   t period   ? help   q quit     ",
];

const MODELS_80X24: [&str; 23] = [
    "▝▜██████▀ [ 0 live ]  [ — tok/s ]                             ● status.claude.ai",
    " ▝▝   ▝▝  ‹  tokens  ›                                                          ",
    "╭─ MODELS  LIFETIME ───╮╭─ opus 4.8 ───────────────────────────────────────────╮",
    "│ ❯ opus 4.8           ││ input       1,000,000                                │",
    "│                      ││ output        600,000                                │",
    "│                      ││ cache read  3,000,000                                │",
    "│                      ││ cache write         0                                │",
    "│                      ││                                                      │",
    "│                      ││ total       4,600,000                                │",
    "│                      ││ in+out      1,600,000                                │",
    "│                      ││                                                      │",
    "│                      ││ COST · API-EQUIVALENT                                │",
    "│                      ││ rates loading                                        │",
    "│                      ││                                                      │",
    "│                      ││ SHARE OF ALL TOKENS                                  │",
    "│                      ││ ████████████████████████████████████ 100%            │",
    "│                      ││                                                      │",
    "│                      ││ CACHE HIT                                            │",
    "│                      ││ ███████████████████████████░░░░░░░░░  75%            │",
    "│                      ││                                                      │",
    "│                      ││                                                      │",
    "╰──────────────────────╯╰──────────────────────────────────────────────────────╯",
    " ←→ tabs   ↵ detail   c count cache   t period   a actions   ? help   q back    ",
];

const DASHBOARD_HELP_120X36: [&str; 35] = [
    "▝▜██████▀ [ 0 live ]  [ — tok/s ]                                                                     ● status.claude.ai",
    " ▝▝   ▝▝  overview   usa╭─ KEYS ───────────────────────────────────────────────────────────────╮                        ",
    "╭─ TODAY ───────────────│                                                                      │───────────────────────╮",
    "│ idle so far today     │  THIS MODAL                                                        ┃ │         75% cache hit │",
    "│ speed     — now · — to│                                                                    ┃ │                       │",
    "│                       │    ↑ ↓                 scroll                                      ┃ │                       │",
    "│                       │    esc · q · ?         close                                       ┃ │                       │",
    "│                       │                                                                    ┃ │                       │",
    "╰───────────────────────│  TOKENS                                                            ┃ │───────────────────────╯",
    "╭─ DAILY ───────────────│                                                                    ┃ │───────────────────────╮",
    "│                       │    ↑ ↓                 move between cards                          ┃ │                       │",
    "│                       │    pgup/pgdn           move a page of cards                        ┃ │                       │",
    "│                       │    ↵                   open per-model breakdown                    ┃ │                       │",
    "│                       │    c                   count cache in token figures                ┃ │                       │",
    "│                       │    t                   cycle period · lifetime / daily / weekly /  ┃ │                       │",
    "│                       │  monthly                                                           ┃ │                       │",
    "│                       │    r                   reload on-disk stats                        ┊ │                       │",
    "│                       │                                                                    ┊ │                       │",
    "╰───────────────────────│  GLOBAL                                                            ┊ │───────────────────────╯",
    "╭─ TOP MODELS ──────────│                                                                    ┊ │──────────── lifetime ─╮",
    "│ opus 4.8 █████████████│    n                   new account                                 ┊ │░░░░░░░░░░░░    21.74% │",
    "│                       │    d                   resolve credential divergence (when flagged)┊ │░░░░░░░░░░░░    13.04% │",
    "│                       │    ?                   toggle this help                            ┊ │░░░░░░░░░░░░        0% │",
    "│                       │    a                   actions                                     ┊ │██░░░░░░░░░░    65.22% │",
    "│                       │    x                   dismiss toast / alert                       ┊ │                       │",
    "╰───────────────────────│    q                   back / quit                                 ┊ │───────────────────────╯",
    "╭─ HOUR OF DAY ─ lifetim│    ← →                 switch screen                               ┊ │────────────── by day ─╮",
    "│                       │    tab                 next screen                                 ┊ │                       │",
    "│                       │    ⇧tab                previous screen                             ┊ │                       │",
    "│                       │    ⌥1-9                jump to tab                                 ┊ │                       │",
    "│ ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁│    esc                 back within a sub-view (no-op at the top    ┊ │                       │",
    "│ 0     6     12    18  │                                                                      │                       │",
    "│                       ╰──────────────────────────────────────────────────────────────────────╯                       │",
    "╰──────────────────────────╯╰──────────────────────────────────────────────────────────────────────────────────────────╯",
    " q back                                                                                                                 ",
];

const MODELS_HELP_120X36: [&str; 35] = [
    "▝▜██████▀ [ 0 live ]  [ — tok/s ]                                                                     ● status.claude.ai",
    " ▝▝   ▝▝  overview   usa╭─ KEYS ───────────────────────────────────────────────────────────────╮                        ",
    "╭─ MODELS  LIFETIME ────│                                                                      │───────────────────────╮",
    "│ ❯ opus 4.8            │  THIS MODAL                                                        ┃ │                       │",
    "│                       │                                                                    ┃ │                       │",
    "│                       │    ↑ ↓                 scroll                                      ┃ │                       │",
    "│                       │    esc · q · ?         close                                       ┃ │                       │",
    "│                       │                                                                    ┃ │                       │",
    "│                       │  TOKENS                                                            ┃ │                       │",
    "│                       │                                                                    ┃ │                       │",
    "│                       │    ↵                   open model detail                           ┃ │                       │",
    "│                       │    esc                 back to dashboard                           ┃ │                       │",
    "│                       │    c                   count cache in token figures                ┃ │                       │",
    "│                       │    t                   cycle period · lifetime / daily / weekly /  ┃ │                       │",
    "│                       │  monthly                                                           ┃ │                       │",
    "│                       │    r                   reload on-disk stats                        ┃ │                       │",
    "│                       │                                                                    ┃ │                       │",
    "│                       │  GLOBAL                                                            ┊ │                       │",
    "│                       │                                                                    ┊ │                       │",
    "│                       │    n                   new account                                 ┊ │                       │",
    "│                       │    d                   resolve credential divergence (when flagged)┊ │                       │",
    "│                       │    ?                   toggle this help                            ┊ │                       │",
    "│                       │    a                   actions                                     ┊ │                       │",
    "│                       │    x                   dismiss toast / alert                       ┊ │                       │",
    "│                       │    q                   back / quit                                 ┊ │                       │",
    "│                       │    ← →                 switch screen                               ┊ │                       │",
    "│                       │    tab                 next screen                                 ┊ │                       │",
    "│                       │    ⇧tab                previous screen                             ┊ │                       │",
    "│                       │    ⌥1-9                jump to tab                                 ┊ │                       │",
    "│                       │    ⌃c                  quit from anywhere                          ┊ │                       │",
    "│                       │                                                                    ┊ │                       │",
    "│                       │                                                                      │                       │",
    "│                       ╰──────────────────────────────────────────────────────────────────────╯                       │",
    "╰──────────────────────────────────╯╰──────────────────────────────────────────────────────────────────────────────────╯",
    " q back                                                                                                                 ",
];
