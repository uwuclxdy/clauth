//! Behavioural tests for cards 2 to 5 (Size, Hours, Streak, The Day):
//! scenes, variants, de-cluttering (no random animals), animation timing,
//! sizing, compatible tier, NO_COLOR plain form, and wide/combining folder
//! names; and the draw-time bench, which times the type card too.

use std::collections::BTreeMap;

use chrono::{NaiveDate, NaiveTime};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use super::stage::{self, Moment, Stage};
use super::streak;
use crate::profile::{AppConfig, AppState};
use crate::prompt_log::{
    AfterRun, BusiestEvening, FirstPrompt, FolderName, LatestNight, Run, Shares, Sources, Word,
    YearPrompts, year_prompts,
};
use crate::testutil::{HomeSandbox, TierSandbox, buffer_rows, key};
use crate::tokens::{DayModelTokens, TokenStats};
use crate::tui::app::{App, Tab, handle_key};
use crate::tui::theme::{self, Paint, Tier, scene};
use crate::tui::wrapped::{Card, Delivery, Family, LAND_MS, Recap, Shot, Tone, tell};

const WIDE: (u16, u16) = (120, 33);
const SMALL: (u16, u16) = (80, 21);

const SETTLED: Moment = Moment {
    t: Shot::SETTLED,
    beat: 0,
};

const BLOCKS: [char; 7] = ['▘', '▝', '▀', '▖', '▌', '▞', '▛'];

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn time(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).expect("valid time")
}

fn folder_name(name: &str) -> FolderName {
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
    year_prompts(&sources, 2026, &chrono::Utc, date(2026, 12, 20))
        .folders
        .into_iter()
        .next()
        .expect("folder")
        .0
}

pub(super) fn recap_with_tokens(tokens: u64) -> Recap {
    let stats = TokenStats {
        daily_models: vec![
            DayModelTokens {
                date: "2026-01-03".to_owned(),
                model: "claude-opus-4-5".to_owned(),
                in_out: tokens.saturating_mul(3) / 4,
                split: None,
                hours: None,
            },
            DayModelTokens {
                date: "2026-05-09".to_owned(),
                model: "deepseek-v4-pro".to_owned(),
                in_out: tokens / 8,
                split: None,
                hours: None,
            },
            DayModelTokens {
                date: "2026-06-10".to_owned(),
                model: "qwen-3-coder".to_owned(),
                in_out: tokens.saturating_sub(tokens.saturating_mul(3) / 4 + tokens / 8),
                split: None,
                hours: None,
            },
        ],
        ..Default::default()
    };
    Recap::build(&stats, None, None, 2026, date(2026, 12, 20))
}

pub(super) fn base_prompts() -> YearPrompts {
    let mut by_hour = [0u64; 24];
    by_hour[3] = 412;
    let mut by_day = BTreeMap::new();
    for d in 1..=41u32 {
        let day = date(2026, 7, 1) + chrono::Days::new(u64::from(d - 1));
        by_day.insert(day, 10);
    }
    let tiny = folder_name("tinyrender");
    YearPrompts {
        total: 1_200,
        by_hour,
        by_day,
        longest_run: Some(Run {
            days: 41,
            first: date(2026, 7, 1),
            last: date(2026, 8, 10),
            then: AfterRun::Silence { days: 6 },
        }),
        busiest_evening: Some(BusiestEvening {
            date: date(2026, 8, 13),
            prompts: 187,
            first: time(10, 4),
            last: time(2, 31),
            by_hour: vec![
                (10, 12),
                (11, 24),
                (12, 0),
                (13, 18),
                (14, 30),
                (15, 16),
                (16, 10),
                (17, 6),
                (18, 0),
                (19, 8),
                (20, 14),
                (21, 18),
                (22, 12),
                (23, 8),
                (0, 6),
                (1, 3),
                (2, 2),
            ],
            folder: Some(tiny.clone()),
        }),
        latest_night: Some(LatestNight {
            evening: date(2026, 11, 8),
            time: time(4, 47),
        }),
        first: Some(FirstPrompt {
            date: date(2026, 1, 3),
            time: time(1, 12),
            folder: Some(tiny.clone()),
        }),
        logs_start_earlier: true,
        shares: Some(Shares {
            night: 0.4,
            early: 0.05,
            weekend: 0.2,
        }),
        median_gap: Some(std::time::Duration::from_secs(120)),
        words: [
            (Word::Please, 3),
            (Word::Thanks, 2),
            (Word::Continue, 200),
            (Word::Hi, 1),
            (Word::Wtf, 0),
        ],
        folders: vec![(tiny, 500)],
        unreadable: Vec::new(),
    }
}

fn size_card(tokens: u64) -> Card {
    let recap = recap_with_tokens(tokens);
    let prompts = base_prompts();
    tell(&recap, Some(&prompts), false, date(2026, 12, 20))
        .into_iter()
        .find(|c| matches!(c, Card::Size(_)))
        .expect("size card")
}

fn size_card_no_opening(tokens: u64) -> Card {
    let recap = recap_with_tokens(tokens);
    tell(&recap, None, false, date(2026, 12, 20))
        .into_iter()
        .find(|c| matches!(c, Card::Size(_)))
        .expect("size card without opening")
}

fn hours_card(top_hour: u32, latest: Option<(NaiveDate, NaiveTime)>) -> Card {
    hours_card_with_count(top_hour, 412, latest)
}

fn hours_card_with_count(
    top_hour: u32,
    count: u64,
    latest: Option<(NaiveDate, NaiveTime)>,
) -> Card {
    let recap = recap_with_tokens(1_540_000_000);
    let mut prompts = base_prompts();
    prompts.by_hour = [0; 24];
    prompts.by_hour[usize::try_from(top_hour).expect("hour")] = count;
    prompts.total = prompts.total.max(count);
    prompts.latest_night = latest.map(|(evening, time)| LatestNight { evening, time });
    tell(&recap, Some(&prompts), false, date(2026, 12, 20))
        .into_iter()
        .find(|c| matches!(c, Card::Hours(_)))
        .expect("hours card")
}

fn streak_card(run: Option<Run>, active_days: u64) -> Card {
    let recap = recap_with_tokens(1_540_000_000);
    let mut prompts = base_prompts();
    prompts.longest_run = run;
    prompts.by_day.clear();
    for d in 0..active_days.min(365) {
        prompts
            .by_day
            .insert(date(2026, 1, 1) + chrono::Days::new(d), 1);
    }
    tell(&recap, Some(&prompts), false, date(2026, 12, 20))
        .into_iter()
        .find(|c| matches!(c, Card::Streak(_)))
        .expect("streak card")
}

fn day_card(
    first: NaiveTime,
    last: NaiveTime,
    by_hour: Vec<(u32, u64)>,
    folder: Option<&str>,
) -> Card {
    let recap = recap_with_tokens(1_540_000_000);
    let mut prompts = base_prompts();
    let total: u64 = by_hour.iter().map(|(_, c)| *c).sum::<u64>().max(10);
    prompts.busiest_evening = Some(BusiestEvening {
        date: date(2026, 8, 13),
        prompts: total,
        first,
        last,
        by_hour,
        folder: folder.map(folder_name),
    });
    tell(&recap, Some(&prompts), false, date(2026, 12, 20))
        .into_iter()
        .find(|c| matches!(c, Card::Day(_)))
        .expect("day card")
}

pub(super) fn draw_stage(card: &Card, (cols, rows): (u16, u16), now: Moment, hide: bool) -> Buffer {
    let mut stage = Stage::new(cols, rows, now, hide);
    let heart = stage::draw(card, &mut stage).expect("scene draws");
    assert!(
        (0..i32::from(cols) * 2).contains(&heart.0) && (0..i32::from(rows) * 2).contains(&heart.1),
        "heart {heart:?} inside {cols}x{rows}"
    );
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    stage.canvas.show(&mut buf, area);
    buf
}

pub(super) fn has_blocks(buf: &Buffer) -> bool {
    buffer_rows(buf).iter().any(|r| r.contains(BLOCKS))
}

pub(super) fn all_text(buf: &Buffer) -> String {
    buffer_rows(buf)
        .iter()
        .map(|r| r.replace(BLOCKS, " "))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn overlay_app(cards: Vec<Card>, at: u64, reduce_motion: bool) -> App {
    let stats = TokenStats {
        daily_models: vec![DayModelTokens {
            date: "2026-08-13".to_owned(),
            model: "a".to_owned(),
            in_out: 234_567,
            split: None,
            hours: None,
        }],
        ..Default::default()
    };
    let mut app = App::new(AppConfig {
        state: AppState {
            reduce_motion,
            ..AppState::default()
        },
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_stats = Some(stats);
    app.local_today_override = Some(date(2026, 12, 20));
    app.anim_phase_ms = Some(0);
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    crate::tui::app::refresh_wrapped(&mut app);
    let still = app.wrapped_still();
    let deck = app.wrapped.as_mut().expect("deck");
    let recap = deck.recap().cloned().expect("recap");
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

pub(super) fn overlay_frame(app: &App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
    term.backend().buffer().clone()
}

pub(super) fn animal_colors() -> [Color; 5] {
    [
        scene::OWL.color(),
        scene::OWL_WING.color(),
        scene::RABBIT.color(),
        scene::JELLY.color(),
        scene::WHALE.color(),
    ]
}

pub(super) fn has_any_color(buf: &Buffer, forbidden: &[Color]) -> bool {
    buf.content
        .iter()
        .any(|c| forbidden.contains(&c.fg) || forbidden.contains(&c.bg))
}

// ── Size ─────────────────────────────────────────────────────────────────────

#[test]
fn size_draws_scene_with_200k_badge_books_vs_pages_and_no_animals() {
    let tower = size_card(1_540_000_000);
    let one_book = size_card(641_000);
    let pages = size_card(10_000);

    for card in [&tower, &one_book, &pages] {
        assert!(stage::has_scene(card), "size card has a scene");
        for size in [WIDE, SMALL] {
            let buf = draw_stage(card, size, SETTLED, false);
            assert!(has_blocks(&buf), "{size:?}: scene draws pixel art");
            assert!(
                all_text(&buf).contains("200K"),
                "{size:?}: 200K context window badge visible"
            );
            assert!(
                !has_any_color(&buf, &animal_colors()),
                "{size:?}: no random animal colours on size card"
            );
        }
    }

    // The towering book stack (2,403 books) paints colorful book pixels higher
    // up the right side than the modest pages stack (25 pages).
    let highest_right_block_row = |card: &Card| -> u16 {
        let buf = draw_stage(card, WIDE, SETTLED, false);
        (0..WIDE.1)
            .find(|&y| {
                (70..WIDE.0).any(|x| {
                    let sym = buf[(x, y)].symbol();
                    BLOCKS.iter().any(|b| sym.contains(*b))
                })
            })
            .expect("right side has blocks")
    };
    let tower_top = highest_right_block_row(&tower);
    let pages_top = highest_right_block_row(&pages);
    assert!(
        tower_top + 4 <= pages_top,
        "tower ({tower_top}) must rise notably higher than modest pages stack ({pages_top})"
    );

    // Every word of both sentences fits inside the room at both 120x36 and 80x24:
    // the cream lead ("since then, you fed us") is visible in the top band and
    // the gold hero figure ("1.54B") is visible below it in the left column.
    for (w, h) in [WIDE, SMALL] {
        let _tier = TierSandbox::new(Tier::Compatible);
        let cream = scene::CREAM.color();
        let gold = scene::GOLD.color();
        let buf = draw_stage(&tower, (w, h), SETTLED, false);
        let top_cream = (0..h / 2)
            .flat_map(|y| (0..w / 2).map(move |x| (x, y)))
            .filter(|&at| buf[at].fg == cream || buf[at].bg == cream)
            .count();
        assert!(
            top_cream > 20,
            "{w}x{h}: cream opening words must sit cleanly in the top left (got {top_cream})"
        );
        let hero_gold = (0..h * 3 / 4)
            .flat_map(|y| (0..w / 2).map(move |x| (x, y)))
            .filter(|&at| buf[at].fg == gold || buf[at].bg == gold)
            .count();
        assert!(
            hero_gold > 10,
            "{w}x{h}: hero gold token figure must appear inside the left room (got {hero_gold})"
        );
    }
}

#[test]
fn size_hero_typography_and_clean_200k_border_across_variants_and_sizes() {
    let variants = [
        ("1.54B", size_card(1_540_000_000), true),
        ("641k", size_card(641_000), false),
        ("100T", size_card(100_000_000_000_000), true),
        ("250k", size_card(250_000), false),
        ("1 token", size_card(1), false),
        (
            "no-opening 1.54B",
            size_card_no_opening(1_540_000_000),
            true,
        ),
    ];
    let sizes = [SMALL, WIDE, (250, 67)];

    for (label, card, check_lotr_large) in &variants {
        for &(cols, rows) in &sizes {
            let _tier = TierSandbox::new(Tier::Compatible);
            let mut stage = Stage::new(cols, rows, SETTLED, false);
            assert!(
                stage::draw(card, &mut stage).is_some(),
                "{label} at {cols}x{rows}: size scene must draw"
            );

            // Hero gold figure must render strictly taller than Size::Small/Tight (5 px),
            // proving fit_hero succeeded (Display >= 7 px, Large >= 10 px, Huge >= 14 px).
            let split_px = i32::from(cols) * 2 * 56 / 100;
            let height_px = i32::from(rows) * 2;
            let mut min_y = i32::MAX;
            let mut max_y = i32::MIN;
            for y in 0..height_px {
                for x in 0..split_px {
                    if stage.canvas.painted(x, y) == scene::GOLD {
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            let gold_h = if max_y >= min_y { max_y - min_y + 1 } else { 0 };
            assert!(
                gold_h >= 7,
                "{label} at {cols}x{rows}: gold hero figure height must be >= 7 px (Display+), got {gold_h}"
            );

            // Snapshot left-top pixel of every cell before `show` consumes `canvas` to
            // verify the left cyan rail pixel beside `200K` was never smeared.
            let cell_top_left: Vec<Vec<theme::Paint>> = (0..rows)
                .map(|r| {
                    (0..cols)
                        .map(|c| stage.canvas.painted(i32::from(c) * 2, i32::from(r) * 2))
                        .collect()
                })
                .collect();

            // Check rendered buffer for sentence 2 large green letters and clean 200K rail.
            let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
            let area = buf.area;
            stage.canvas.show(&mut buf, area);
            let text = all_text(&buf);
            assert!(
                text.contains("200K"),
                "{label} at {cols}x{rows}: 200K badge must be visible"
            );
            if *check_lotr_large && cols >= WIDE.0 {
                assert!(
                    !text.contains("lord of the rings"),
                    "{label} at {cols}x{rows}: sentence 2 must render in large green letters, not tiny plain text"
                );
                let mint = scene::MINT.color();
                let mint_cells = (0..rows)
                    .flat_map(|y| (0..cols / 2).map(move |x| (x, y)))
                    .filter(|&at| buf[at].fg == mint || buf[at].bg == mint)
                    .count();
                assert!(
                    mint_cells > 20,
                    "{label} at {cols}x{rows}: sentence 2 must draw mint/green large-letter cells (got {mint_cells})"
                );
            }

            // The 200K badge must sit at least 2 cells inside the left cyan rail so
            // Canvas::label's 1-cell left padding never smears the vertical border.
            let rows_text = buffer_rows(&buf);
            let (badge_row, badge_col) = rows_text
                .iter()
                .enumerate()
                .find_map(|(r, line)| {
                    line.find("200K").map(|byte_idx| {
                        let col = line[..byte_idx].chars().count();
                        (u16::try_from(r).unwrap(), u16::try_from(col).unwrap())
                    })
                })
                .expect("200K badge location");
            assert!(badge_col >= 2 && badge_row >= 1);
            let rail_col = badge_col - 2;
            let at_badge = &buf[(rail_col, badge_row)];
            let above_badge = &buf[(rail_col, badge_row - 1)];
            assert_eq!(
                (at_badge.symbol(), at_badge.bg),
                (above_badge.symbol(), above_badge.bg),
                "{label} at {cols}x{rows}: left cyan frame rail at col {rail_col} must stay unsmeared beside 200K badge"
            );
            let dim_border = scene::CTX_FRAME.mix(scene::CTX_GLOW, 0.55);
            let rail_paint = cell_top_left[usize::from(badge_row)][usize::from(rail_col)];
            assert!(
                rail_paint == scene::CTX_FRAME || rail_paint == dim_border,
                "{label} at {cols}x{rows}: left rail pixel at ({rail_col},{badge_row}) was smeared to {rail_paint:?}"
            );
        }
    }
}

// ── Hours ────────────────────────────────────────────────────────────────────

#[test]
fn hours_draws_night_dawn_and_day_variants_with_no_animals() {
    let night = hours_card(3, Some((date(2026, 11, 8), time(4, 47))));
    let late_night = hours_card(22, None);
    let dawn = hours_card(6, Some((date(2026, 11, 8), time(4, 47))));
    let day = hours_card(14, None);

    for card in [&night, &late_night, &dawn, &day] {
        assert!(stage::has_scene(card), "hours card has a scene");
        for size in [WIDE, SMALL] {
            let buf = draw_stage(card, size, SETTLED, false);
            assert!(has_blocks(&buf), "{size:?}: hours draws pixel art");
            assert!(
                !has_any_color(&buf, &animal_colors()),
                "{size:?}: no random animals on hours card"
            );
        }
    }

    // Distinct sky backgrounds across night (22..=4), dawn (5..=8), day (9..=21).
    let sky_at = |hour: u32| -> Color {
        let card = hours_card(hour, None);
        draw_stage(&card, WIDE, SETTLED, false)[(60, 0)].bg
    };
    assert_eq!(sky_at(22), sky_at(3), "22 and 3 are both night");
    assert_eq!(sky_at(0), sky_at(4), "0 and 4 are both night");
    assert_eq!(sky_at(5), sky_at(8), "5 and 8 are both dawn");
    assert_eq!(sky_at(9), sky_at(21), "9 and 21 are both day");
    assert_ne!(sky_at(4), sky_at(5), "4 (night) vs 5 (dawn)");
    assert_ne!(sky_at(8), sky_at(9), "8 (dawn) vs 9 (day)");
    assert_ne!(sky_at(21), sky_at(22), "21 (day) vs 22 (night)");

    // Night apartment light switches on during the animation.
    let early = draw_stage(&night, WIDE, Moment { t: 400, beat: 0 }, false);
    let settled = draw_stage(&night, WIDE, SETTLED, false);
    assert_ne!(early, settled, "night scene animates light turning on");
}

#[test]
fn hours_shows_small_line_when_present_and_reclaims_space_when_empty() {
    let with_small = hours_card(3, Some((date(2026, 11, 8), time(4, 47))));
    let without_small = hours_card(3, None);
    for size in [WIDE, SMALL] {
        let with_buf = draw_stage(&with_small, size, SETTLED, false);
        let without_buf = draw_stage(&without_small, size, SETTLED, false);
        let with_text = all_text(&with_buf);
        let without_text = all_text(&without_buf);
        assert!(
            with_text.contains("up latest on nov 8: still going at 4:47am"),
            "{size:?}: small line shown: {with_text:?}"
        );
        assert!(
            !without_text.contains("up latest on"),
            "{size:?}: no small line when absent"
        );
        // Removing `small` reclaims vertical room so speech shifts lower (in pixels) or scales larger.
        let _tier = TierSandbox::new(Tier::Compatible);
        let speech_px_span = |card: &Card| -> (i32, i32) {
            let mut stage = Stage::new(size.0, size.1, SETTLED, false);
            stage::draw(card, &mut stage).expect("hours scene draws");
            let max_x = i32::from(size.0) * 2 * 3 / 5;
            let max_y = i32::from(size.1) * 2 * 3 / 4;
            let mut min_y = i32::MAX;
            let mut bot_y = i32::MIN;
            for py in 0..max_y {
                for px in 4..max_x {
                    let p = stage.canvas.painted(px, py);
                    if p == scene::CREAM || p == scene::GOLD {
                        min_y = min_y.min(py);
                        bot_y = bot_y.max(py);
                    }
                }
            }
            assert!(bot_y >= min_y, "{size:?}: speech pixels present");
            (min_y, bot_y)
        };
        let (with_top, with_bot) = speech_px_span(&with_small);
        let (without_top, without_bot) = speech_px_span(&without_small);
        assert!(
            without_bot > with_bot || (without_bot - without_top) > (with_bot - with_top),
            "{size:?}: empty small line must reclaim vertical space (with={with_top}..={with_bot}, without={without_top}..={without_bot})"
        );
    }
}

#[test]
fn hours_keeps_large_letters_at_80x24_for_all_hour_buckets_with_latest_night() {
    let latest = Some((date(2026, 11, 8), time(4, 47)));
    let buckets = [
        (3, "are asleep"),
        (7, "still in bed"),
        (10, "first coffee"),
        (14, "in a meeting"),
        (19, "done for the day"),
        (22, "getting sleepy"),
    ];
    for (hour, s0_phrase) in buckets {
        let card = hours_card(hour, latest);
        for size in [SMALL, WIDE] {
            let buf = draw_stage(&card, size, SETTLED, false);
            let text = all_text(&buf);
            assert!(
                !text.contains("most people") && !text.contains(s0_phrase),
                "hour {hour} at {size:?}: sentence 0 must render in large letters, not tiny plain text: {text:?}"
            );
            assert!(
                text.contains("up latest on nov 8: still going at 4:47am"),
                "hour {hour} at {size:?}: latest night small line must stay visible"
            );
        }
    }
}

#[test]
fn hours_keeps_its_count_in_headline_letters_for_every_bucket_and_three_or_four_digit_counts_at_80x24()
 {
    let latest = Some((date(2026, 11, 8), time(4, 47)));
    let _tier = TierSandbox::new(Tier::Compatible);
    for hour in [3, 7, 10, 14, 19, 22] {
        for count in [412_u64, 2_642] {
            let card = hours_card_with_count(hour, count, latest);
            let mut stage = Stage::new(SMALL.0, SMALL.1, SETTLED, false);
            stage::draw(&card, &mut stage).expect("hours scene draws");
            let max_x = i32::from(SMALL.0) * 2 * 3 / 5;
            let max_y = i32::from(SMALL.1) * 2 * 3 / 4;
            let mut longest = 0;
            let mut run = 0;
            for y in 0..max_y {
                let gold = (4..max_x).any(|x| stage.canvas.painted(x, y) == scene::GOLD);
                run = if gold { run + 1 } else { 0 };
                longest = longest.max(run);
            }
            assert!(
                longest >= 6,
                "hour {hour} count {count}: count gold digits take six rows (headline), longest gold run {longest}"
            );
            let mut buf = Buffer::empty(Rect::new(0, 0, SMALL.0, SMALL.1));
            let area = buf.area;
            stage.canvas.show(&mut buf, area);
            let text = all_text(&buf);
            assert!(
                !text.contains("most people") && !text.contains("you typed"),
                "hour {hour} count {count}: both sentences stay in letters: {text:?}"
            );
        }
    }
}

// ── Streak ───────────────────────────────────────────────────────────────────

#[test]
fn streak_draws_ended_running_and_quiet_variants_without_animals() {
    let ended = streak_card(
        Some(Run {
            days: 41,
            first: date(2026, 7, 1),
            last: date(2026, 8, 10),
            then: AfterRun::Silence { days: 6 },
        }),
        41,
    );
    let capped = streak_card(
        Some(Run {
            days: 150,
            first: date(2026, 1, 1),
            last: date(2026, 5, 30),
            then: AfterRun::Silence { days: 20 },
        }),
        150,
    );
    let running = streak_card(
        Some(Run {
            days: 12,
            first: date(2026, 12, 9),
            last: date(2026, 12, 20),
            then: AfterRun::StillRunning,
        }),
        12,
    );
    let into_next = streak_card(
        Some(Run {
            days: 10,
            first: date(2026, 12, 22),
            last: date(2026, 12, 31),
            then: AfterRun::IntoNextYear,
        }),
        10,
    );
    let quiet = streak_card(None, 8);

    for card in [&ended, &capped, &running, &into_next, &quiet] {
        assert!(stage::has_scene(card), "streak card has a scene");
        for size in [WIDE, SMALL] {
            let buf = draw_stage(card, size, SETTLED, false);
            assert!(has_blocks(&buf), "{size:?}: streak draws pixel art");
            assert!(
                !has_any_color(&buf, &animal_colors()),
                "{size:?}: no owl or other animal on streak card"
            );
        }
    }

    // Ended streak puts Clawd in a nightcap; running and quiet keep Clawd awake.
    assert_eq!(
        streak::lantern_counts(Some(&Run {
            days: 41,
            first: date(2026, 7, 1),
            last: date(2026, 8, 10),
            then: AfterRun::Silence { days: 6 },
        })),
        (41, 6)
    );
    assert_eq!(
        streak::lantern_counts(Some(&Run {
            days: 150,
            first: date(2026, 1, 1),
            last: date(2026, 5, 30),
            then: AfterRun::Silence { days: 20 },
        })),
        (100, 10),
        "lit capped at 100 and dark capped at 10"
    );
    assert_eq!(
        streak::lantern_counts(Some(&Run {
            days: 12,
            first: date(2026, 12, 9),
            last: date(2026, 12, 20),
            then: AfterRun::StillRunning,
        })),
        (12, 0)
    );
    assert_eq!(streak::lantern_counts(None), (0, 0));

    let has_cap = |card: &Card| {
        let _tier = TierSandbox::new(Tier::Compatible);
        let cap = scene::CAP.color();
        let buf = draw_stage(card, WIDE, SETTLED, false);
        buf.content.iter().any(|c| c.fg == cap || c.bg == cap)
    };
    assert!(has_cap(&ended), "ended streak shows sleeping nightcap");
    assert!(!has_cap(&running), "running streak has awake Clawd");
    assert!(
        !has_cap(&into_next),
        "into-next-year streak has awake Clawd"
    );
    assert!(!has_cap(&quiet), "quiet year has awake Clawd");

    // Ended streak draws dark unlit lanterns on the right ridge; running streaks draw none.
    let has_dark_lantern = |card: &Card| {
        let _tier = TierSandbox::new(Tier::Compatible);
        let dark = scene::LANTERN_DARK.color();
        let buf = draw_stage(card, WIDE, SETTLED, false);
        (14..22)
            .flat_map(|y| (98..WIDE.0).map(move |x| (x, y)))
            .any(|at| buf[at].fg == dark || buf[at].bg == dark)
    };
    assert!(
        has_dark_lantern(&ended),
        "ended streak renders dark unlit lanterns"
    );
    assert!(
        !has_dark_lantern(&running),
        "running streak renders zero dark lanterns"
    );
    assert!(
        !has_dark_lantern(&into_next),
        "into-next-year streak renders zero dark lanterns"
    );

    // A streak over 100 days (150) draws the same lantern path as 100 days.
    let hundred = streak_card(
        Some(Run {
            days: 100,
            first: date(2026, 4, 1),
            last: date(2026, 7, 9),
            then: AfterRun::Silence { days: 10 },
        }),
        100,
    );
    let bottom_band = |card: &Card| -> Vec<Color> {
        let buf = draw_stage(card, WIDE, SETTLED, false);
        let buf = &buf;
        (18..WIDE.1)
            .flat_map(|y| (0..WIDE.0).map(move |x| buf[(x, y)].fg))
            .collect()
    };
    assert_eq!(
        bottom_band(&capped),
        bottom_band(&hundred),
        "150-day streak caps lanterns at 100 and dark lanterns at 10"
    );

    // Quiet year has a distinct twilight sky from the midnight streak sky.
    let ended_sky = draw_stage(&ended, WIDE, SETTLED, false)[(90, 0)].bg;
    let quiet_sky = draw_stage(&quiet, WIDE, SETTLED, false)[(90, 0)].bg;
    assert_ne!(
        ended_sky, quiet_sky,
        "quiet year uses its calm twilight sky"
    );
}

#[test]
fn streak_quiet_uses_large_letters_at_80x24_and_t0_starts_at_trail_origin() {
    // Quiet year keeps large letters at 80x24 instead of collapsing to plain text.
    let quiet = streak_card(None, 6);
    let buf = draw_stage(&quiet, SMALL, SETTLED, false);
    let text = all_text(&buf);
    assert!(
        !text.contains("6 days this year"),
        "quiet streak at 80x24 must render in large letters, not tiny plain text: {text:?}"
    );
    assert!(
        (0..10)
            .flat_map(|y| (2..60).map(move |x| (x, y)))
            .any(|at| BLOCKS.iter().any(|b| buf[at].symbol().contains(*b))),
        "quiet streak at 80x24 must draw large-letter block glyphs in top sky band"
    );

    // Animated streak opens iris & draws Clawd at trail start at t = 0 (no teleport to bed).
    let ended = streak_card(
        Some(Run {
            days: 41,
            first: date(2026, 7, 1),
            last: date(2026, 8, 10),
            then: AfterRun::Silence { days: 6 },
        }),
        41,
    );
    let running = streak_card(
        Some(Run {
            days: 12,
            first: date(2026, 12, 9),
            last: date(2026, 12, 20),
            then: AfterRun::StillRunning,
        }),
        12,
    );
    for card in [&ended, &running] {
        for (cols, rows) in [WIDE, SMALL] {
            let mut s0 = Stage::new(cols, rows, Moment { t: 0, beat: 0 }, false);
            let h0 = stage::draw(card, &mut s0).expect("t=0 draws");
            let mut s50 = Stage::new(cols, rows, Moment { t: 50, beat: 0 }, false);
            let h50 = stage::draw(card, &mut s50).expect("t=50 draws");
            let mut ss = Stage::new(cols, rows, SETTLED, false);
            let hs = stage::draw(card, &mut ss).expect("settled draws");
            let width_px = i32::from(cols) * 2;
            let height_px = i32::from(rows) * 2;
            assert!(
                h0.0 < width_px / 3 && h0.1 > height_px / 2,
                "{cols}x{rows}: t=0 heart {h0:?} must start at bottom-left trail origin"
            );
            assert!(
                (h0.0 - h50.0).abs() <= 20 && (h0.1 - h50.1).abs() <= 10,
                "{cols}x{rows}: t=0 heart {h0:?} must be continuous with t=50 {h50:?} (settled={hs:?})"
            );
            assert_ne!(
                h0, hs,
                "{cols}x{rows}: t=0 must not teleport to settled bed spot"
            );
        }
    }

    // Ended streak speech must stay strictly left of Clawd's cozy bed and nightcap.
    let one_day_off = streak_card(
        Some(Run {
            days: 17,
            first: date(2026, 7, 1),
            last: date(2026, 7, 17),
            then: AfterRun::Silence { days: 1 },
        }),
        17,
    );
    for card in [&ended, &one_day_off] {
        for (cols, rows) in [WIDE, SMALL] {
            let _tier = TierSandbox::new(Tier::Compatible);
            let mut stage = Stage::new(cols, rows, SETTLED, false);
            stage::draw(card, &mut stage).expect("ended streak draws");
            let width_px = i32::from(cols) * 2;
            let height_px = i32::from(rows) * 2;
            let bed_x = (width_px * 72 / 100).clamp(width_px / 2 + 12, width_px - 12 * stage.size);
            let bed_left = bed_x - 8 * stage.size - (stage.size / 3).max(1);
            let hill_pct = if stage.size < 3 { 54 } else { 52 };
            let hill_top = (height_px * hill_pct / 100).clamp(20, height_px - 16);
            let cap_top = (hill_top - 6 * stage.size).max(0);
            let speech_ink = [scene::CREAM, scene::GOLD, scene::MINT];
            let overlap = (cap_top..hill_top).any(|y| {
                (bed_left..width_px).any(|x| speech_ink.contains(&stage.canvas.painted(x, y)))
            });
            assert!(
                !overlap,
                "{cols}x{rows}: ended streak speech must not overlap Clawd's bed/nightcap (x>={bed_left}, y={cap_top}..{hill_top})"
            );
        }
    }
}

/// The mascot's ink and voice pixels in one drawn frame.
struct FaceMarks {
    ink: Vec<(i32, i32)>,
    voice: Vec<(i32, i32)>,
}

/// The quiet year's mascot keeps the speaking face through the breath inside
/// its sentence, winks before the first word and once the last has settled,
/// and shows no voice marks in the breath.
#[test]
fn a_quiet_year_speaks_through_the_breath_and_winks_only_before_and_after() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Compatible);
    let card = streak_card(None, 212);
    let Card::Streak(streak) = &card else {
        panic!("a streak card");
    };
    let sentence = super::bill::words_of(&streak.lines[0], false);
    assert_eq!(sentence, "212 days this year. you came when it mattered.");
    let words: Vec<&str> = sentence.split(' ').collect();
    assert_eq!((words[3], words[4]), ("year.", "you"));
    let delivery = card.delivery(false);
    let starts = &delivery.starts[0];
    assert_eq!(starts.len(), words.len());
    let year = starts[3];
    let you = starts[4];
    // The breath after `year.` settled and before `you` lands.
    let breath = year + LAND_MS + 60;
    assert!(breath < you, "the breath before `you` at {you}");
    assert!(
        delivery.speaking(breath).is_none(),
        "no word lands at {breath}"
    );
    // A landing past its nod wears the speaking face: the last word, 150 ms in.
    let last = starts[starts.len() - 1];
    let speaking = last + 150;
    assert_eq!(delivery.speaking(speaking), Some(150));
    let faces = |(cols, rows): (u16, u16), t: u64| -> FaceMarks {
        let mut stage = Stage::new(cols, rows, Moment { t, beat: 0 }, false);
        stage::draw(&card, &mut stage).expect("the streak scene draws");
        let pixels = |paint: Paint| -> Vec<(i32, i32)> {
            let canvas = &stage.canvas;
            (0..canvas.height())
                .flat_map(|y| (0..canvas.width()).map(move |x| (x, y)))
                .filter(|&(x, y)| canvas.painted(x, y) == paint)
                .collect()
        };
        FaceMarks {
            ink: pixels(scene::INK),
            voice: pixels(scene::VOICE),
        }
    };
    for size in [WIDE, SMALL] {
        let winking = faces(size, 0);
        let speaking_face = faces(size, speaking);
        let breath_face = faces(size, breath);
        assert_eq!(
            breath_face.ink, speaking_face.ink,
            "{size:?}: the face and arm stay in the speaking pose through the breath"
        );
        assert!(
            breath_face.voice.is_empty(),
            "{size:?}: no voice marks show in the breath"
        );
        let before_end = faces(size, delivery.end - 1);
        let at_end = faces(size, delivery.end);
        assert_eq!(
            before_end.ink, speaking_face.ink,
            "{size:?}: still speaking as the last word settles"
        );
        assert_eq!(
            at_end.ink, winking.ink,
            "{size:?}: winks once the last word has settled, as before the first"
        );
        assert_ne!(
            at_end.ink, speaking_face.ink,
            "{size:?}: the wink differs from the speaking face"
        );
    }
}

// ── The Day ──────────────────────────────────────────────────────────────────

#[test]
fn day_draws_timelapse_sky_timeline_mugs_and_no_rabbit() {
    let day = day_card(
        time(10, 4),
        time(2, 31),
        vec![
            (10, 12),
            (11, 24),
            (12, 0),
            (13, 18),
            (14, 30),
            (19, 10),
            (22, 14),
            (2, 4),
        ],
        Some("tinyrender"),
    );
    assert!(stage::has_scene(&day));

    for size in [WIDE, SMALL] {
        let buf = draw_stage(&day, size, SETTLED, false);
        assert!(has_blocks(&buf), "{size:?}: day draws pixel art");
        assert!(
            !has_any_color(&buf, &animal_colors()),
            "{size:?}: no rabbit or other animal on day card"
        );
        let text = all_text(&buf);
        assert!(text.contains("10:04am"), "{size:?}: first time on timeline");
        assert!(text.contains("2:31am"), "{size:?}: last time on timeline");
        assert!(
            text.contains("it was tinyrender, wasn't it"),
            "{size:?}: folder note shown"
        );
    }

    // Continuous time-lapse sky transitions horizontally from morning to night.
    let buf = draw_stage(&day, WIDE, SETTLED, false);
    assert_ne!(
        buf[(10, 12)].bg,
        buf[(108, 12)].bg,
        "sky transitions horizontally across the day"
    );

    // 2-hour day and 24-hour day both draw cleanly.
    let two_hour = day_card(time(9, 0), time(10, 45), vec![(9, 5), (10, 8)], None);
    let twenty_four: Vec<(u32, u64)> = (0..24).map(|i| ((5 + i) % 24, u64::from(i + 1))).collect();
    let full_day = day_card(time(5, 0), time(4, 55), twenty_four, None);
    for card in [&two_hour, &full_day] {
        for size in [WIDE, SMALL] {
            let buf = draw_stage(card, size, SETTLED, false);
            assert!(has_blocks(&buf));
        }
    }

    // Zero-prompt hour draws no mug stack in its column while non-zero hours do.
    // Both cards have identical total prompts (60) and sentences so only the
    // middle-hour mug band distinguishes them.
    let with_gap = day_card(
        time(10, 0),
        time(12, 30),
        vec![(10, 30), (11, 0), (12, 30)],
        None,
    );
    let filled = day_card(
        time(10, 0),
        time(12, 30),
        vec![(10, 20), (11, 20), (12, 20)],
        None,
    );
    let has_mid_mug = |card: &Card| {
        let _tier = TierSandbox::new(Tier::Compatible);
        let mut stage = Stage::new(WIDE.0, WIDE.1, SETTLED, false);
        stage::draw(card, &mut stage).expect("day scene draws");
        (40..60)
            .flat_map(|y| (84..100).map(move |x| (x, y)))
            .any(|(x, y)| scene::MUG_PALETTE.contains(&stage.canvas.painted(x, y)))
    };
    assert!(
        !has_mid_mug(&with_gap),
        "empty middle hour must draw no mug stack"
    );
    assert!(
        has_mid_mug(&filled),
        "populated middle hour must draw a mug stack"
    );
}

#[test]
fn day_folder_note_respects_h_toggle_and_wide_combining_names() {
    let _home = HomeSandbox::new();
    let day = day_card(
        time(10, 4),
        time(2, 31),
        vec![(10, 12), (14, 24)],
        Some("tinyrender"),
    );
    let shown = all_text(&draw_stage(&day, WIDE, SETTLED, false));
    let hidden = all_text(&draw_stage(&day, WIDE, SETTLED, true));
    assert!(shown.contains("it was tinyrender, wasn't it"));
    assert!(hidden.contains("it was a secret project, wasn't it"));
    assert!(!hidden.contains("tinyrender"));

    // Wide and combining folder names stay whole with ", wasn't it" intact.
    for (name, drawn) in [
        ("سلام", "سلام"),
        ("ｶﾞｶﾞ", "ｶﾞ ｶﾞ "),
        ("👩‍🚀", "👩‍🚀 "),
        ("nai\u{308}ve", "nai\u{308}ve"),
    ] {
        let card = day_card(
            time(10, 4),
            time(2, 31),
            vec![(10, 12), (14, 24)],
            Some(name),
        );
        for size in [WIDE, SMALL] {
            let text = all_text(&draw_stage(&card, size, SETTLED, false));
            let expected = format!("it was {drawn}, wasn't it");
            assert!(
                text.contains(&expected),
                "{size:?} {name}: expected {expected:?} in {text:?}"
            );
        }
    }
}

#[test]
fn day_long_folder_names_never_overlap_speech_or_mugs_and_keep_clear_sky() {
    let _home = HomeSandbox::new();
    let folders = [
        "a-long-folder-name-thirty-six-charss",          // 36 chars
        "a-very-long-folder-name-that-is-forty-five-ch", // 45 chars
        "an-extremely-long-folder-name-that-will-definitely-need-many-lines-and-fallback-to-plain-text-cleanly-without-overlap",
    ];
    for folder in folders {
        let card = day_card(
            time(10, 4),
            time(2, 31),
            vec![(10, 12), (12, 24), (14, 30), (19, 18), (22, 12), (2, 4)],
            Some(folder),
        );
        for (w, h) in [(80, 24), (120, 36), (250, 70)] {
            let app = overlay_app(vec![card.clone()], 20_000, false);
            let buf = overlay_frame(&app, w, h);
            let text = all_text(&buf);
            // Full folder name and note phrasing must survive intact (either in scene or plain fallback).
            let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                collapsed.contains("it was") && collapsed.contains("wasn't it"),
                "{w}x{h} ({len} chars): folder note broken in {text:?}",
                len = folder.len()
            );
            // When rendered in colour scene, verify zero overlap between folder note rows and sentence 2 / mugs / Clawd.
            let stage_w = w;
            let stage_h = h - 3;
            let _tier = TierSandbox::new(Tier::Compatible);
            let mut stage = Stage::new(stage_w, stage_h, SETTLED, false);
            let drew = stage::draw(&card, &mut stage).is_some();
            if w == 80 && h == 24 && folder.len() >= 45 {
                assert!(
                    !drew,
                    "{w}x{h} ({len} chars): overflowing folder note must bail cleanly to plain form instead of overlapping Clawd",
                    len = folder.len()
                );
            }
            if drew {
                let mug_rows: Vec<bool> = (0..usize::from(stage_h))
                    .map(|row_idx| {
                        let y0 = i32::try_from(row_idx).unwrap() * 2;
                        (y0..y0 + 2).any(|py| {
                            (0..i32::from(stage_w) * 2).any(|px| {
                                scene::MUG_PALETTE.contains(&stage.canvas.painted(px, py))
                            })
                        })
                    })
                    .collect();
                let mascot_skin = scene::family(Family::Claude);
                let mascot_top = mascot_skin.mix(scene::WHITE, 0.2);
                let mascot_rows: Vec<bool> = (0..usize::from(stage_h))
                    .map(|row_idx| {
                        let y0 = i32::try_from(row_idx).unwrap() * 2;
                        (y0..y0 + 2).any(|py| {
                            (0..i32::from(stage_w) * 2).any(|px| {
                                let paint = stage.canvas.painted(px, py);
                                paint == mascot_skin || paint == mascot_top
                            })
                        })
                    })
                    .collect();
                let mut sbuf = Buffer::empty(Rect::new(0, 0, stage_w, stage_h));
                let area = sbuf.area;
                stage.canvas.show(&mut sbuf, area);
                let srows = buffer_rows(&sbuf);
                let note_rows: Vec<usize> = srows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.contains("it was") || r.contains("wasn't it"))
                    .map(|(i, _)| i)
                    .collect();
                assert!(
                    !note_rows.is_empty(),
                    "{w}x{h}: scene drew without visible folder note"
                );
                let first_note = *note_rows.first().unwrap();
                let last_note = *note_rows.last().unwrap();
                for r in first_note..=last_note {
                    assert!(
                        !srows[r].contains("what happened?"),
                        "{w}x{h}: folder note row {r} overlapped sentence 2: {:?}",
                        srows[r]
                    );
                    assert!(
                        !mug_rows[r],
                        "{w}x{h}: folder note row {r} overlapped mug stack pixels"
                    );
                    assert!(
                        !mascot_rows[r],
                        "{w}x{h}: folder note row {r} overlapped Clawd pixels"
                    );
                }
            }
        }
    }

    // Daytime sprint clouds must not veil the folder-note band above Clawd at 80x24.
    let daytime = day_card(
        time(9, 9),
        time(17, 49),
        vec![(9, 10), (11, 20), (14, 25), (17, 15)],
        Some("tinyrender"),
    );
    let buf = draw_stage(&daytime, SMALL, SETTLED, false);
    let rows = buffer_rows(&buf);
    let note_row = rows
        .iter()
        .position(|r| r.contains("it was tinyrender, wasn't it"))
        .expect("daytime folder note row");
    let note_col = rows[note_row]
        .find("it was tinyrender, wasn't it")
        .expect("daytime folder note col");
    let note_row_u16 = u16::try_from(note_row).unwrap();
    let note_col_u16 = u16::try_from(note_col).unwrap();
    // A cloud veil lifts every background channel together, past 140; a clear
    // sky keeps at least one channel darker than that.
    let washed_out = (note_col_u16..note_col_u16 + 28).any(|x| {
        if let Color::Rgb(r, g, b) = buf[(x, note_row_u16)].bg {
            r.min(g).min(b) > 140
        } else {
            false
        }
    });
    assert!(
        !washed_out,
        "daytime cloud must not wash out folder-note background on row {note_row}"
    );
}

// ── Timing ───────────────────────────────────────────────────────────────────

#[test]
fn every_story_card_animation_lasts_at_least_1500_ms_and_ends_after_its_last_word_settles() {
    let finished = streak_card(
        Some(Run {
            days: 41,
            first: date(2026, 7, 1),
            last: date(2026, 8, 10),
            then: AfterRun::Silence { days: 6 },
        }),
        41,
    );
    let cards = [
        size_card(1_540_000_000),
        size_card(10_000),
        hours_card(3, Some((date(2026, 11, 8), time(4, 47)))),
        hours_card(14, None),
        finished,
        streak_card(
            Some(Run {
                days: 12,
                first: date(2026, 12, 9),
                last: date(2026, 12, 20),
                then: AfterRun::StillRunning,
            }),
            12,
        ),
        streak_card(None, 8),
        day_card(
            time(10, 4),
            time(2, 31),
            vec![(10, 12), (14, 24), (2, 4)],
            Some("tinyrender"),
        ),
    ];

    for card in &cards {
        for hide in [false, true] {
            let ms = card.motion_ms(hide);
            let said = card.delivery(hide);
            if !matches!(card, Card::Streak(streak) if streak.run.is_some()) {
                assert_eq!(
                    said,
                    Delivery::of(card.sentences(), hide),
                    "no card squeezes its words for {card:?}"
                );
            }
            assert!(ms >= 1_500, "motion_ms={ms} below 1500 for {card:?}");
            assert!(
                ms >= said.end,
                "motion_ms={ms} ends before the last word settles at {} for {card:?}",
                said.end
            );
            let start = draw_stage(card, WIDE, Moment { t: 0, beat: 0 }, hide);
            let at_end = draw_stage(card, WIDE, Moment { t: ms, beat: 0 }, hide);
            let settled = draw_stage(card, WIDE, SETTLED, hide);
            assert_ne!(start, settled, "card animates from start to settled");
            assert_eq!(at_end, settled, "at motion_ms card matches settled frame");
        }
    }
    assert!(
        cards[4].motion_ms(false) > 4_000,
        "a card may run past four seconds for its words"
    );
}

/// Where `needle` stands in `buf`, as cell row and column: the first run of
/// cells whose symbols spell it one char to a cell.
fn place(buf: &Buffer, needle: &str) -> Option<(i32, i32)> {
    let needle: Vec<char> = needle.chars().collect();
    let width = usize::from(buf.area.width);
    let height = usize::from(buf.area.height);
    if width < needle.len() {
        return None;
    }
    for row in 0..height {
        for col in 0..=width - needle.len() {
            let here = needle.iter().enumerate().all(|(i, want)| {
                let mut chars = buf.content[row * width + col + i].symbol().chars();
                chars.next() == Some(*want) && chars.next().is_none()
            });
            if here {
                return Some((i32::try_from(row).unwrap(), i32::try_from(col).unwrap()));
            }
        }
    }
    None
}

/// Draws `card` at `t`, and the mean paint of the canvas under each cell of
/// `probe` before the frame is shown.
fn frame_and_under(
    card: &Card,
    (cols, rows): (u16, u16),
    t: u64,
    probe: &[(i32, i32)],
) -> (Buffer, Vec<theme::Paint>) {
    let mut stage = Stage::new(cols, rows, Moment { t, beat: 0 }, false);
    stage::draw(card, &mut stage).expect("scene draws");
    let under: Vec<theme::Paint> = probe
        .iter()
        .map(|&(col, row)| {
            let (x, y) = (col * 2, row * 2);
            theme::Paint::mean(&[
                stage.canvas.painted(x, y),
                stage.canvas.painted(x + 1, y),
                stage.canvas.painted(x, y + 1),
                stage.canvas.painted(x + 1, y + 1),
            ])
        })
        .collect();
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    stage.canvas.show(&mut buf, area);
    (buf, under)
}

/// Both small lines wait for the card's last word to settle, 200 ms, then
/// come in as one line over 240 ms without moving; the card's motion ends
/// after they stand whole. A key during the motion, reduced motion and no
/// colour show them as before.
#[test]
fn the_hours_and_day_small_lines_wait_for_the_last_word_and_fade_in_whole() {
    let _home = HomeSandbox::new();
    let day = day_card(
        time(10, 4),
        time(2, 31),
        vec![(10, 12), (14, 24), (2, 4)],
        Some("tinyrender"),
    );
    let hours = hours_card(3, Some((date(2026, 11, 8), time(4, 47))));
    let cases = [
        ("day", day, "it was tinyrender, wasn't it"),
        ("hours", hours, "up latest on nov 8: still going at 4:47am"),
    ];
    // Which tone each character of the line wears: the day's folder name is
    // gold, everything else moon.
    let tone_at = |name: &str, at: usize| match (name, at) {
        ("day", 7..=16) => Tone::Gold,
        _ => Tone::Moon,
    };
    for (name, card, note) in &cases {
        for hide in [false, true] {
            let delivery = card.delivery(hide);
            let start = delivery.small_start();
            assert_eq!(
                start,
                delivery.end + 200,
                "{name}: the small line starts 200 ms after the last word settled"
            );
            let motion = card.motion_ms(hide);
            assert!(
                motion > start + LAND_MS,
                "{name}: motion {motion} ends before the small line stands whole at {}",
                start + LAND_MS
            );
        }
        let delivery = card.delivery(false);
        let start = delivery.small_start();
        // Neither while the sentence is being said, nor at its last word's
        // settle, nor at the frames before the line comes in.
        for t in [0, delivery.end, start - 1, start] {
            let (buf, _) = frame_and_under(card, WIDE, t, &[]);
            assert_eq!(
                place(&buf, note),
                None,
                "{name}: the small line shows at {t} ms"
            );
        }
        let (settled, _) = frame_and_under(card, WIDE, Shot::SETTLED, &[]);
        let (row, col) = place(&settled, note).expect("settled note");
        let glyphs: Vec<(usize, char)> = note
            .chars()
            .enumerate()
            .filter(|(_, ch)| *ch != ' ')
            .collect();
        let probe: Vec<(i32, i32)> = glyphs
            .iter()
            .map(|(i, _)| (col + i32::try_from(*i).unwrap(), row))
            .collect();
        // Same 240 ms ease-out as a word: faint at 33 ms, half at 120 ms,
        // whole at 240 ms, every glyph at the same strength and on one row.
        for (since, alpha) in [(33u64, 0.256_093_75), (120, 0.75), (240, 1.0)] {
            let (buf, unders) = frame_and_under(card, WIDE, start + since, &probe);
            assert_eq!(
                place(&buf, note),
                Some((row, col)),
                "{name}: the small line moves at +{since} ms"
            );
            for (k, (at, ch)) in glyphs.iter().enumerate() {
                let cell = &buf[(
                    u16::try_from(col + i32::try_from(*at).unwrap()).unwrap(),
                    u16::try_from(row).unwrap(),
                )];
                let tone = tone_at(name, *at);
                assert_eq!(
                    cell.symbol(),
                    ch.to_string(),
                    "{name}: +{since} ms at {at}: {cell:?}"
                );
                assert_eq!(
                    cell.fg,
                    unders[k].mix(scene::tone(tone), alpha).color(),
                    "{name}: +{since} ms at {at}"
                );
                assert_eq!(
                    cell.bg,
                    unders[k].color(),
                    "{name}: +{since} ms at {at}: background"
                );
                assert!(
                    !cell.modifier.contains(Modifier::BOLD),
                    "{name}: +{since} ms at {at}: weight unchanged"
                );
            }
        }
        // At 256 colours a word cannot fade: the line is whole at its start.
        {
            let _tier = TierSandbox::new(Tier::Compatible);
            let (buf, _) = frame_and_under(card, WIDE, start - 1, &[]);
            assert_eq!(place(&buf, note), None, "{name}: before its start");
            let (buf, _) = frame_and_under(card, WIDE, start, &[]);
            let at_start = place(&buf, note).expect("whole at its start at 256 colours");
            assert_eq!(at_start, (row, col), "{name}: same place at 256 colours");
            for (at, ch) in &glyphs {
                let cell = &buf[(
                    u16::try_from(col + i32::try_from(*at).unwrap()).unwrap(),
                    u16::try_from(row).unwrap(),
                )];
                assert_eq!(cell.symbol(), ch.to_string(), "{name}: at {at}");
                assert_eq!(
                    cell.fg,
                    scene::tone(tone_at(name, *at)).color(),
                    "{name}: 256 colours at {at}"
                );
            }
        }
        // A key mid-motion and mid-fade shows the line whole where it stands,
        // in its own colours, as a landed card does; reduced motion holds it
        // from the first frame.
        let settled_app = overlay_app(vec![card.clone()], 20_000, false);
        let settled_frame = overlay_frame(&settled_app, 120, 36);
        let (settled_row, settled_col) =
            place(&settled_frame, note).expect("the settled overlay shows the line");
        let whole_note = |frame: &Buffer, label: &str| {
            let at = place(frame, note).unwrap_or_else(|| panic!("{name}: {label}: no line"));
            assert_eq!(at, (settled_row, settled_col), "{name}: {label}: place");
            for (i, ch) in note.chars().enumerate() {
                if ch != ' ' {
                    let cell = &frame[(
                        u16::try_from(settled_col + i32::try_from(i).unwrap()).unwrap(),
                        u16::try_from(settled_row).unwrap(),
                    )];
                    assert_eq!(cell.symbol(), ch.to_string(), "{name}: {label}: {ch}");
                    assert_eq!(
                        cell.fg,
                        scene::tone(tone_at(name, i)).color(),
                        "{name}: {label}: {ch} whole"
                    );
                    assert!(
                        !cell.modifier.contains(Modifier::BOLD),
                        "{name}: {label}: weight"
                    );
                }
            }
        };
        for (at, fading) in [(500u64, false), (310 + start + 60, true)] {
            let mut app = overlay_app(vec![card.clone()], at, false);
            let early = overlay_frame(&app, 120, 36);
            assert_ne!(early, settled_frame, "{name}: still moving at {at} ms");
            assert_eq!(
                place(&early, note).is_some(),
                fading,
                "{name}: the line at {at} ms before the key"
            );
            handle_key(&mut app, key(KeyCode::Char(' ')));
            whole_note(&overlay_frame(&app, 120, 36), &format!("key at {at} ms"));
        }
        let still = overlay_app(vec![card.clone()], 0, true);
        whole_note(&overlay_frame(&still, 120, 36), "reduced motion");
        {
            let _colour = theme::ColourOffSandbox::new(true);
            let app = overlay_app(vec![card.clone()], 20_000, false);
            assert!(
                place(&overlay_frame(&app, 120, 36), note).is_some(),
                "{name}: no colour shows the line"
            );
        }
    }
}

// ── Sizing, compatible tier, NO_COLOR, reduce motion ────────────────────────

#[test]
fn story_cards_survive_all_sizes_compatible_tier_no_color_and_reduce_motion() {
    let _home = HomeSandbox::new();
    let cards = vec![
        size_card(1_540_000_000),
        hours_card(3, Some((date(2026, 11, 8), time(4, 47)))),
        streak_card(
            Some(Run {
                days: 41,
                first: date(2026, 7, 1),
                last: date(2026, 8, 10),
                then: AfterRun::Silence { days: 6 },
            }),
            41,
        ),
        day_card(
            time(10, 4),
            time(2, 31),
            vec![(10, 12), (14, 24), (2, 4)],
            Some("tinyrender"),
        ),
    ];

    // Sizes from 1x1 up to 250x70 never panic, and chrome rows never carry blocks.
    for card in &cards {
        let app = overlay_app(vec![card.clone()], 20_000, false);
        for (w, h) in [(1, 1), (40, 12), (79, 24), (80, 24), (120, 36), (250, 70)] {
            let buf = overlay_frame(&app, w, h);
            if w >= 80 && h >= 24 {
                let rows = buffer_rows(&buf);
                for chrome in [0, 1, usize::from(h) - 1] {
                    assert!(!rows[chrome].contains(BLOCKS), "{w}x{h} chrome {chrome}");
                }
            }
        }
    }

    // Compatible tier: zero Color::Rgb cells.
    {
        let _tier = TierSandbox::new(Tier::Compatible);
        for card in &cards {
            let app = overlay_app(vec![card.clone()], 20_000, false);
            for (w, h) in [(120, 36), (80, 24)] {
                let buf = overlay_frame(&app, w, h);
                assert!(
                    !buf.content
                        .iter()
                        .any(|c| matches!(c.fg, Color::Rgb(..)) || matches!(c.bg, Color::Rgb(..))),
                    "{w}x{h} compatible tier must emit no Color::Rgb"
                );
            }
        }
    }

    // NO_COLOR: plain text form with zero block glyphs.
    {
        let _colour = theme::ColourOffSandbox::new(true);
        for card in &cards {
            let app = overlay_app(vec![card.clone()], 20_000, false);
            let buf = overlay_frame(&app, 120, 36);
            assert!(!has_blocks(&buf), "NO_COLOR must render plain text only");
        }
    }

    // Reduced motion: settled immediately and identical across ticks.
    for card in &cards {
        let mut app = overlay_app(vec![card.clone()], 0, true);
        let first = overlay_frame(&app, 120, 36);
        for at in [1_000, 4_200, 600_000] {
            app.anim_phase_ms = Some(at);
            assert_eq!(
                overlay_frame(&app, 120, 36),
                first,
                "reduce_motion must never move at {at}"
            );
        }
    }
}

/// Times 200 whole draws at 250x70 for each of cards 2 to 10 (the type card for
/// every type and a quiet year), the compactor and the goodbye's evening, on
/// Full and Compatible tiers.
#[test]
#[ignore = "times the release build; run with --release --nocapture"]
fn time_story_cards_draw() {
    use ratatui::{TerminalOptions, Viewport, backend::CrosstermBackend};
    let _home = HomeSandbox::new();
    let kinds = super::kind::tests::CASES.map(|case| {
        (
            format!("type {case}"),
            Some(super::kind::tests::kind_card(case)),
        )
    });
    let cases = [
        ("size", size_card(1_540_000_000)),
        (
            "hours",
            hours_card(3, Some((date(2026, 11, 8), time(4, 47)))),
        ),
        (
            "streak",
            streak_card(
                Some(Run {
                    days: 100,
                    first: date(2026, 4, 1),
                    last: date(2026, 7, 9),
                    then: AfterRun::Silence { days: 10 },
                }),
                100,
            ),
        ),
        (
            "day",
            day_card(
                time(10, 4),
                time(2, 31),
                (0..24)
                    .map(|i| ((5 + i) % 24, u64::from(i + 1) * 5))
                    .collect(),
                Some("tinyrender"),
            ),
        ),
    ];
    // The card alone in its deck; `None` for the compactor over ten cards.
    let cases = cases
        .into_iter()
        .chain(super::finale_tests::last_cards())
        .map(|(name, card)| (name.to_owned(), Some(card)))
        .chain(kinds)
        .chain([("compactor".to_owned(), None)])
        .map(|(name, card)| (name, card, 0));
    // The goodbye again, from later on.
    let [.., (_, goodbye)] = super::finale_tests::last_cards();
    let evening = [
        ("goodbye, turning", 5_000),
        ("goodbye, the sun sinking", 9_000),
        ("goodbye, the last light", 14_000),
        ("goodbye, the night", 30_000),
    ]
    .map(|(name, from)| (name.to_owned(), Some(goodbye.clone()), from));

    for (name, card, from) in cases.chain(evening) {
        for tier in [Tier::Full, Tier::Compatible] {
            let _tier = TierSandbox::new(tier);
            let mut app = match &card {
                Some(card) => overlay_app(vec![card.clone()], 0, false),
                None => {
                    // A deck with no story stays before its compactor, which
                    // the story then starts.
                    let mut app = overlay_app(Vec::new(), 0, false);
                    let deck = app.wrapped.as_mut().expect("deck");
                    let recap = deck.recap().cloned().expect("recap");
                    deck.start(recap, vec![size_card(10_000); 10], 0, false);
                    app
                }
            };
            let mut times: Vec<f64> = (0..200u64)
                .map(|nth| {
                    app.anim_phase_ms = Some(from + nth * 25);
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
            let tier_name = match tier {
                Tier::Full => "full",
                Tier::Compatible => "compatible",
            };
            println!(
                "{name} ({tier_name}): fastest {:.2}, median {:.2}, 95th {:.2}, worst {:.2} ms of {} draws",
                times[0],
                times[times.len() / 2],
                times[times.len() * 95 / 100],
                times[times.len() - 1],
                times.len()
            );
        }
    }
}
