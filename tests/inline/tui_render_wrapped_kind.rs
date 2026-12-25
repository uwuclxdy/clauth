//! The type card: Clawd deals at the green table, the card turns over to its
//! `CLAUDE.md` face (the type's own picture, its name in large letters, its
//! traits and its facts whole), and a quiet year's card stays face down; its
//! timing, sizes, tiers, NO_COLOR and reduced motion.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate, Weekday};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::Line;

use super::super::super::panes::line_cells;
use super::super::canvas::{Canvas, PX};
use super::super::cards_tests::{overlay_app, overlay_frame};
use super::super::speech;
use super::super::stage::{self, Moment, Stage};
use super::{Corners, FLIP_MS, Facing, Picture, Plan, Size, Spot, ground, plan, shown};
use crate::prompt_log::{AfterRun, Run, Word, YearPrompts};
use crate::testutil::{HomeSandbox, TierSandbox, buffer_rows};
use crate::tokens::{DayModelTokens, TokenStats};
use crate::tui::theme::{self, Tier, scene};
use crate::tui::wrapped::{Card, Delivery, Family, LAND_MS, Persona, Recap, Shot, tell};

/// The stage at 80x24, 120x36 and 250x70: the terminal less its top,
/// progress and hint rows.
const SIZES: [(u16, u16); 3] = [(80, 21), (120, 33), (250, 67)];
const SMALL: (u16, u16) = SIZES[0];
const WIDE: (u16, u16) = SIZES[1];
const HUGE: (u16, u16) = SIZES[2];

const SETTLED: Moment = Moment {
    t: Shot::SETTLED,
    beat: 0,
};

const BLOCKS: [char; 7] = ['▘', '▝', '▀', '▖', '▌', '▞', '▛'];

/// Each made-up year whose type the story tells, and the name it gets.
const TYPES: [(&str, &str); 8] = [
    ("night", "THE NIGHT SHIFT"),
    ("early", "THE EARLY BIRD"),
    ("marathon", "THE MARATHONER"),
    ("weekend", "THE WEEKENDER"),
    ("collector", "THE COLLECTOR"),
    ("loyal", "THE LOYALIST"),
    ("speed", "THE SPEEDRUNNER"),
    ("regular", "THE REGULAR"),
];

/// Each persona the story hands the scene, in `TYPES`' order, and the picture
/// the card draws for it.
const PICTURES: [(Persona, Picture); 8] = [
    (Persona::NightShift, Picture::Night),
    (Persona::EarlyBird, Picture::Dawn),
    (Persona::Marathoner, Picture::Race),
    (Persona::Weekender, Picture::Beach),
    (Persona::Collector, Picture::Gems),
    (Persona::Loyalist, Picture::Heart),
    (Persona::Speedrunner, Picture::Speed),
    (Persona::Regular, Picture::Cafe),
];

/// Every case the card draws: the eight types and a year too quiet to tell.
pub(in super::super) const CASES: [&str; 9] = [
    "night",
    "early",
    "marathon",
    "weekend",
    "collector",
    "loyal",
    "speed",
    "regular",
    "quiet",
];

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn recap(models: &[(&str, u64)]) -> Recap {
    let stats = TokenStats {
        daily_models: models
            .iter()
            .zip(1..)
            .map(|((model, tokens), month)| DayModelTokens {
                date: format!("2026-{month:02}-10"),
                model: (*model).to_owned(),
                in_out: *tokens,
                split: None,
                hours: None,
            })
            .collect(),
        ..Default::default()
    };
    Recap::build(&stats, None, None, 2026, date(2026, 12, 20))
}

/// A busy year typed in the afternoons on weekdays, a few models sharing it:
/// THE REGULAR, until a case changes one habit.
fn year(case: &str) -> (Recap, YearPrompts) {
    const M: u64 = 1_000_000;
    let mut models = vec![
        ("claude-opus-4-5", 600 * M),
        ("deepseek-v4-pro", 250 * M),
        ("qwen-3-coder", 150 * M),
    ];
    let mut by_hour = [0u64; 24];
    by_hour[14] = 1_000;
    let weekdays = (0..120u64)
        .map(|d| date(2026, 2, 2) + chrono::Days::new(d))
        .filter(|day| !matches!(day.weekday(), Weekday::Sat | Weekday::Sun));
    let mut by_day: BTreeMap<NaiveDate, u64> = weekdays.take(50).map(|day| (day, 20)).collect();
    let mut longest_run = Some(Run {
        days: 5,
        first: date(2026, 2, 2),
        last: date(2026, 2, 6),
        then: AfterRun::Silence { days: 2 },
    });
    let mut median_gap = Some(std::time::Duration::from_secs(120));
    let mut total = 1_000;
    match case {
        "night" => {
            by_hour[14] = 600;
            by_hour[23] = 400;
        }
        "early" => {
            by_hour[14] = 700;
            by_hour[6] = 300;
        }
        "marathon" => {
            longest_run = Some(Run {
                days: 41,
                first: date(2026, 7, 1),
                last: date(2026, 8, 10),
                then: AfterRun::Silence { days: 6 },
            });
        }
        "weekend" => {
            by_day = (0..120u64)
                .map(|d| date(2026, 2, 2) + chrono::Days::new(d))
                .filter(|day| matches!(day.weekday(), Weekday::Sat | Weekday::Sun))
                .take(30)
                .map(|day| (day, 20))
                .chain(by_day.into_iter().take(20))
                .collect();
        }
        "collector" => {
            models = vec![
                ("claude-opus-4-5", 400 * M),
                ("claude-sonnet-4-5", 200 * M),
                ("deepseek-v4-pro", 100 * M),
                ("qwen-3-coder", 100 * M),
                ("glm-4.6", 80 * M),
                ("gpt-5", 70 * M),
                ("kimi-k2", 50 * M),
            ];
        }
        "loyal" => models = vec![("claude-opus-4-5", 900 * M), ("deepseek-v4-pro", 100 * M)],
        "speed" => median_gap = Some(std::time::Duration::from_secs(30)),
        "quiet" => total = 20,
        _ => {}
    }
    let prompts = YearPrompts {
        total,
        by_hour,
        by_day,
        longest_run,
        busiest_evening: None,
        latest_night: None,
        first: None,
        logs_start_earlier: false,
        shares: None,
        median_gap,
        words: [
            (Word::Please, 30),
            (Word::Thanks, 5),
            (Word::Continue, 120),
            (Word::Hi, 2),
            (Word::Wtf, 0),
        ],
        folders: Vec::new(),
        unreadable: Vec::new(),
    };
    (recap(&models), prompts)
}

fn told(recap: &Recap, prompts: &YearPrompts) -> Card {
    tell(recap, Some(prompts), false, date(2026, 12, 20))
        .into_iter()
        .find(|card| matches!(card, Card::Kind(_)))
        .expect("a type card")
}

/// The type card the story tells for the made-up year `case` names.
pub(in super::super) fn kind_card(case: &str) -> Card {
    let (recap, prompts) = year(case);
    told(&recap, &prompts)
}

/// Draws the scene through the stage and answers the picture with the plan it
/// was drawn from.
fn scene_of(card: &Card, (cols, rows): (u16, u16), now: Moment) -> (Stage, Plan) {
    let mut stage = Stage::new(cols, rows, now, false);
    let heart = stage::draw(card, &mut stage).expect("scene draws");
    assert!(
        (0..i32::from(cols) * PX).contains(&heart.0)
            && (0..i32::from(rows) * PX).contains(&heart.1),
        "heart {heart:?} inside {cols}x{rows}"
    );
    let plan = plan(card, &stage).expect("the scene's plan");
    (stage, plan)
}

fn shown_buffer(stage: Stage) -> Buffer {
    let (cols, rows) = (
        u16::try_from(stage.cols).expect("cols"),
        u16::try_from(stage.rows).expect("rows"),
    );
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    stage.canvas.show(&mut buf, area);
    buf
}

fn settled(card: &Card, size: (u16, u16)) -> (Buffer, Plan) {
    let (stage, plan) = scene_of(card, size, SETTLED);
    (shown_buffer(stage), plan)
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// The traits, then each fact, as one string each: what the card hands over.
fn said_notes(card: &Card) -> Vec<String> {
    let Card::Kind(kind) = card else {
        panic!("not a type card: {card:?}");
    };
    let verdict = kind.verdict.as_ref().expect("a verdict");
    std::iter::once(&verdict.traits)
        .chain(&verdict.facts)
        .map(|sentence| {
            speech::plain(std::slice::from_ref(sentence), false, 500)
                .iter()
                .map(line_text)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|note| !note.is_empty())
        .collect()
}

/// The notes as the buffer shows them, read from the rows the plan puts them
/// on and joined where one wraps.
fn shown_notes(buf: &Buffer, plan: &Plan) -> Vec<String> {
    let face = plan.set.face.as_ref().expect("a face");
    let rows = buffer_rows(buf);
    let (col, first) = face.notes_at;
    let mut notes: Vec<String> = Vec::new();
    for (nth, line) in face.notes.iter().enumerate() {
        let row = usize::try_from(first).expect("row") + nth;
        let cells = line_cells(line);
        let text: String = rows[row]
            .chars()
            .skip(usize::try_from(col).expect("col"))
            .take(cells)
            .collect();
        match text.strip_prefix("- ") {
            Some(note) => notes.push(note.to_owned()),
            None => {
                let rest = text.strip_prefix("  ").expect("a wrapped note's indent");
                let last = notes.last_mut().expect("a note before its wrap");
                last.push(' ');
                last.push_str(rest);
            }
        }
    }
    notes
}

fn name_words(plan: &Plan) -> String {
    let face = plan.set.face.as_ref().expect("a face");
    face.name
        .lines
        .iter()
        .flatten()
        .filter(|word| **word != "#")
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

fn painted_in(stage: &Stage, at: Corners, paint: theme::Paint) -> usize {
    inked_in(stage, at, |painted| painted == paint)
}

fn inked_in(stage: &Stage, at: Corners, ink: impl Fn(theme::Paint) -> bool) -> usize {
    (at.y0..at.y1)
        .flat_map(|y| (at.x0..at.x1).map(move |x| (x, y)))
        .filter(|(x, y)| ink(stage.canvas.painted(*x, *y)))
        .count()
}

/// Clawd's skin, lit or shaded: red well over green, green over blue.
fn orange(paint: theme::Paint) -> bool {
    let Color::Rgb(r, g, b) = paint.color() else {
        panic!("the full tier paints in rgb");
    };
    r > 150 && r > g + 50 && g > b
}

/// The large letters' gold, down to the shade at their foot.
fn golden(paint: theme::Paint) -> bool {
    let Color::Rgb(r, g, b) = paint.color() else {
        panic!("the full tier paints in rgb");
    };
    r > 190 && g > 150 && b < 120
}

// The face.

#[test]
fn each_type_turns_over_to_its_name_traits_and_facts_whole_at_every_size() {
    for (case, name) in TYPES {
        let card = kind_card(case);
        assert!(stage::has_scene(&card), "{case} has a scene");
        for size in SIZES {
            let (buf, plan) = settled(&card, size);
            assert_eq!(name_words(&plan), name, "{case} {size:?} name");
            assert_eq!(
                shown_notes(&buf, &plan),
                said_notes(&card),
                "{case} {size:?} traits and facts"
            );
            let face = plan.set.face.as_ref().expect("a face");
            let tab_row = usize::try_from(plan.set.card.y0 / PX).expect("row");
            assert!(
                buffer_rows(&buf)[tab_row].contains(" CLAUDE.md "),
                "{case} {size:?} tab: {:?}",
                buffer_rows(&buf)[tab_row]
            );
            let last = face.notes_at.1 + i32::try_from(face.notes.len()).expect("rows");
            assert!(
                last < plan.set.card.y1 / PX,
                "{case} {size:?} notes end inside the frame"
            );
        }
    }
}

#[test]
fn the_first_type_cards_notes_read_as_the_story_said_them() {
    let (buf, plan) = settled(&kind_card("night"), WIDE);
    assert_eq!(
        shown_notes(&buf, &plan),
        [
            "sleeps later, loyal, brings friends",
            "40% of prompts after sunset",
            "catchphrase: continue, 120 times",
            "said please 30 times in 1,000 prompts",
        ]
    );
}

#[test]
fn the_name_takes_the_tallest_letters_that_fit_with_its_heading_mark_where_clean() {
    let night = kind_card("night");
    let regular = kind_card("regular");
    let cases = [
        (
            &night,
            HUGE,
            Size::Huge,
            vec![vec!["#", "THE", "NIGHT", "SHIFT"]],
        ),
        (
            &night,
            WIDE,
            Size::Display,
            vec![vec!["#", "THE", "NIGHT", "SHIFT"]],
        ),
        (
            &night,
            (80, 25),
            Size::Small,
            vec![vec!["#", "THE"], vec!["NIGHT", "SHIFT"]],
        ),
        (
            &night,
            SMALL,
            Size::Tight,
            vec![vec!["THE", "NIGHT", "SHIFT"]],
        ),
        (
            &regular,
            SMALL,
            Size::Display,
            vec![vec!["#", "THE", "REGULAR"]],
        ),
    ];
    for (card, size, letters, lines) in cases {
        let (stage, plan) = scene_of(card, size, SETTLED);
        let face = plan.set.face.as_ref().expect("a face");
        assert_eq!(face.name.size, letters, "{size:?}");
        assert_eq!(face.name.lines, lines, "{size:?}");
        let band = Corners {
            x0: plan.set.card.x0,
            y0: face.name_y,
            x1: plan.set.card.x1,
            y1: face.name_y + face.name.height(),
        };
        assert!(
            painted_in(&stage, band, scene::GOLD) >= 20,
            "{size:?} the name is inked in gold"
        );
    }
}

// The eight pictures.

#[test]
fn each_persona_picks_its_own_picture() {
    for (persona, picture) in PICTURES {
        assert_eq!(Picture::of(persona), picture, "the persona's picture");
    }
    for size in SIZES {
        for ((case, _), (_, picture)) in TYPES.iter().zip(PICTURES) {
            let (_, plan) = scene_of(&kind_card(case), size, SETTLED);
            assert_eq!(plan.picture, Some(picture), "{case} {size:?}");
        }
    }
}

#[test]
fn eight_types_draw_eight_different_pictures() {
    let pictures: Vec<Picture> = PICTURES
        .iter()
        .map(|(persona, picture)| {
            assert_eq!(Picture::of(*persona), *picture);
            *picture
        })
        .collect();
    for (i, a) in pictures.iter().enumerate() {
        for b in &pictures[i + 1..] {
            assert_ne!(a, b, "two types share a picture");
        }
    }
    for size in SIZES {
        let drawn: Vec<(Stage, Plan)> = TYPES
            .iter()
            .map(|(case, _)| scene_of(&kind_card(case), size, SETTLED))
            .collect();
        for (i, (a, plan_a)) in drawn.iter().enumerate() {
            for (j, (b, plan_b)) in drawn.iter().enumerate().skip(i + 1) {
                let art_a = plan_a.set.face.as_ref().expect("a face").art;
                let art_b = plan_b.set.face.as_ref().expect("a face").art;
                let (w, h) = (
                    art_a.width().min(art_b.width()),
                    art_a.height().min(art_b.height()),
                );
                let differ = (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .filter(|(x, y)| {
                        a.canvas.painted(art_a.x0 + x, art_a.y0 + y)
                            != b.canvas.painted(art_b.x0 + x, art_b.y0 + y)
                    })
                    .count();
                let all = usize::try_from(w * h).expect("pixels");
                assert!(
                    differ * 2 > all,
                    "{size:?} {} and {} share {} of {all} pixels",
                    TYPES[i].0,
                    TYPES[j].0,
                    all - differ
                );
            }
        }
    }
}

/// No creature but Clawd is on a type card: the cast's `draw` is the only
/// route to any other creature, and every family it is asked for on this
/// thread is recorded whatever colours it paints in; the exact paints then
/// cover the rest. What this guard cannot see: an animal the pictures draw by
/// hand in their own paints, which no call to the cast marks.
#[test]
fn no_creature_but_clawd_is_on_any_type_card() {
    let creatures = [
        scene::OWL.color(),
        scene::OWL_WING.color(),
        scene::RABBIT.color(),
        scene::JELLY.color(),
        scene::WHALE.color(),
        scene::HAIKU.color(),
    ];
    drop(super::super::cast::take_drawn());
    for case in CASES {
        let card = kind_card(case);
        for size in SIZES {
            for t in [0, 600, 2_000, Shot::SETTLED] {
                let (stage, plan) = scene_of(&card, size, Moment { t, beat: 0 });
                let drawn = super::super::cast::take_drawn();
                assert!(
                    drawn.iter().all(|family| *family == Family::Claude),
                    "{case} {size:?} at {t}: a cast creature was drawn: {drawn:?}"
                );
                let (x, y) = super::mascot::heart(plan.set.mascot, plan.set.size);
                assert!(
                    orange(stage.canvas.painted(x, y)),
                    "{case} {size:?} at {t}: Clawd deals"
                );
                let buf = shown_buffer(stage);
                assert!(
                    !buf.content
                        .iter()
                        .any(|cell| creatures.contains(&cell.fg) || creatures.contains(&cell.bg)),
                    "{case} {size:?} at {t}: a creature's colour"
                );
            }
        }
    }
}

// The deal.

#[test]
fn a_quiet_year_keeps_its_card_face_down_with_a_question_mark() {
    let card = kind_card("quiet");
    let Card::Kind(kind) = &card else {
        panic!("not a type card");
    };
    assert!(kind.verdict.is_none(), "the quiet year has no type");
    assert!(stage::has_scene(&card));
    for size in SIZES {
        let (stage, plan) = scene_of(&card, size, SETTLED);
        assert!(
            plan.set.face.is_none() && plan.picture.is_none(),
            "{size:?}"
        );
        let at = shown(&stage, &plan.set, plan.deal);
        assert_eq!(
            (at.at, at.facing, at.whole),
            (plan.set.card, Facing::Down, false),
            "{size:?} the card rests face down"
        );
        // Inside the gold frame only the `?` is gold.
        let lattice = plan.set.card.inset(2 * PX);
        assert!(
            inked_in(&stage, lattice, golden) >= 10,
            "{size:?} a `?` on its back"
        );
        let text = buffer_rows(&shown_buffer(stage)).join("\n");
        for word in ["CLAUDE.md", "THE ", "- "] {
            assert!(
                !text.contains(word),
                "{size:?} the face-down card shows {word:?}"
            );
        }
    }
}

#[test]
fn the_card_flies_from_clawds_hand_lands_face_down_and_turns_over() {
    let card = kind_card("night");
    let notes = said_notes(&card);
    let at = |t: u64| {
        let (stage, plan) = scene_of(&card, WIDE, Moment { t, beat: 0 });
        let shown = shown(&stage, &plan.set, plan.deal);
        let text = buffer_rows(&shown_buffer(stage)).join("\n");
        (shown, plan, text)
    };
    let (_, plan, _) = at(0);
    let (card_box, deal) = (plan.set.card, plan.deal);
    assert!(
        deal.flip_at > plan.delivery.end,
        "the card is turned after its line: flip {} line {}",
        deal.flip_at,
        plan.delivery.end
    );

    let (flying, ..) = at(0);
    assert_eq!(flying.facing, Facing::Down);
    assert!(
        flying.at.width() < card_box.width() / 2 && flying.at.x0 < card_box.x0,
        "in Clawd's hand at first: {flying:?}"
    );
    let (landed, _, text) = at(deal.flip_at - 1);
    assert_eq!((landed.at, landed.facing), (card_box, Facing::Down));
    assert!(!text.contains("CLAUDE.md"), "no face before it turns");
    let (going, ..) = at(deal.flip_at + FLIP_MS / 4);
    assert!(going.facing == Facing::Down && going.at.width() < card_box.width());
    let (coming, _, text) = at(deal.flip_at + FLIP_MS * 3 / 4);
    assert!(coming.facing == Facing::Up && !coming.whole && coming.at.width() < card_box.width());
    assert!(
        !text.contains("CLAUDE.md"),
        "a narrow face shows nothing yet"
    );
    let (turned, _, text) = at(deal.face_at);
    assert_eq!(
        (turned.at, turned.facing, turned.whole),
        (card_box, Facing::Up, true)
    );
    assert!(text.contains("CLAUDE.md"));
    assert!(!text.contains(&notes[0]), "the notes come after the name");
    let (_, _, text) = at(deal.end);
    for note in &notes {
        assert!(
            text.contains(&format!("- {note}")),
            "{note:?} shows by the end"
        );
    }
}

#[test]
fn every_type_card_animation_lasts_at_least_1500_ms_and_ends_after_its_last_word_settles() {
    for case in CASES {
        let card = kind_card(case);
        for hide in [false, true] {
            let ms = card.motion_ms(hide);
            let said = card.delivery(hide);
            assert_eq!(
                said,
                Delivery::of(card.sentences(), hide),
                "{case}: no card squeezes its words"
            );
            assert!(ms >= 1_500, "{case}: motion_ms={ms}");
            assert!(
                ms >= said.end,
                "{case}: motion_ms={ms} ends before the last word settles at {}",
                said.end
            );
            let frame = |t: u64| {
                let mut stage = Stage::new(WIDE.0, WIDE.1, Moment { t, beat: 0 }, hide);
                stage::draw(&card, &mut stage).expect("scene draws");
                shown_buffer(stage)
            };
            let settled = frame(Shot::SETTLED);
            assert_ne!(frame(0), settled, "{case} animates");
            assert_eq!(frame(ms), settled, "{case} ends on its settled frame");
        }
    }
}

// Sizes, tiers, NO_COLOR, reduced motion.

#[test]
fn every_stage_from_80x24_to_250x70_keeps_the_sentence_clear_and_the_card_whole() {
    for case in CASES {
        let card = kind_card(case);
        for cols in [80, 92, 104, 120, 150, 180, 220, 250] {
            for rows in [21, 25, 29, 33, 41, 50, 60, 67] {
                let (_, plan) = scene_of(&card, (cols, rows), SETTLED);
                let set = &plan.set;
                let (width, height) = (i32::from(cols) * PX, i32::from(rows) * PX);
                let at = format!("{case} {cols}x{rows}");
                assert!(
                    plan.speech.bottom_y() <= set.card.y0,
                    "{at}: sentence over card"
                );
                assert!(
                    set.card.x0 >= 0 && set.card.x1 <= width && set.card.y1 <= height,
                    "{at}: card {:?} off the stage",
                    set.card
                );
                let (_, (body_right, _)) = super::mascot::body(set.mascot, set.size);
                assert!(body_right <= set.card.x0, "{at}: Clawd under the card");
                let Some(face) = set.face.as_ref() else {
                    continue;
                };
                let room = usize::try_from(set.card.width() / PX - 4).expect("cols");
                for line in &face.notes {
                    assert!(line_cells(line) <= room, "{at}: a note past the panel");
                }
            }
        }
    }
}

#[test]
fn a_long_or_wide_model_name_shows_whole_or_the_card_turns_plain() {
    const M: u64 = 1_000_000;
    let _home = HomeSandbox::new();
    for model in [
        "claude-opus-4-5-with-a-name-far-too-long-for-any-card-panel-to-hold-on-one-row",
        "ﾓﾃﾞﾙ-ﾃﾞｨｰﾌﾟ-é\u{0301}-مرحبا-👩‍💻",
    ] {
        let (_, prompts) = year("loyal");
        let card = told(
            &recap(&[(model, 900 * M), ("deepseek-v4-pro", 100 * M)]),
            &prompts,
        );
        let notes = said_notes(&card);
        // At 120x36 the scene holds the name whole; at 80x24 it may turn plain.
        for (cols, rows) in [WIDE, SMALL] {
            let mut stage = Stage::new(cols, rows, SETTLED, false);
            let drawn = stage::draw(&card, &mut stage);
            if (cols, rows) == WIDE {
                assert!(drawn.is_some(), "{model}: the scene draws at 120x36");
            }
            if drawn.is_none() {
                continue;
            }
            let plan = plan(&card, &stage).expect("plan");
            let face = plan.set.face.as_ref().expect("a face");
            let room = usize::try_from(plan.set.card.width() / PX - 4).expect("cols");
            let mut joined: Vec<String> = Vec::new();
            for line in &face.notes {
                assert!(line_cells(line) <= room, "{model}: a note past the panel");
                let text = line_text(line);
                match text.strip_prefix("- ") {
                    Some(note) => joined.push(note.to_owned()),
                    None => {
                        let last = joined.last_mut().expect("a note");
                        last.push(' ');
                        last.push_str(text.trim_start());
                    }
                }
            }
            assert_eq!(joined, notes, "{model} {cols}x{rows}: every note whole");
        }
        let app = overlay_app(vec![card], 20_000, false);
        let rows = buffer_rows(&overlay_frame(&app, 80, 24));
        let screen: String = rows
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" ");
        let first = notes.get(1).expect("the loyalist's figure");
        let words: Vec<&str> = first.split(' ').collect();
        for word in words.iter().filter(|word| word.is_ascii()) {
            assert!(screen.contains(word), "{model}: {word:?} on screen");
        }
    }
}

#[test]
fn the_type_card_survives_every_size_the_compatible_tier_no_color_and_reduce_motion() {
    let _home = HomeSandbox::new();
    for case in CASES {
        let card = kind_card(case);

        let app = overlay_app(vec![card.clone()], 1_200, false);
        let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
        for (w, h) in [
            (1, 1),
            (40, 12),
            (79, 24),
            (80, 24),
            (120, 36),
            (250, 70),
            (97, 31),
        ] {
            overlay_frame(&app, w, h);
            term.backend_mut().resize(w, h);
            term.autoresize().unwrap();
            term.draw(|f| crate::tui::render::draw(f, &app)).unwrap();
        }

        {
            let _tier = TierSandbox::new(Tier::Compatible);
            let app = overlay_app(vec![card.clone()], 20_000, false);
            for (w, h) in [(120, 36), (80, 24)] {
                let buf = overlay_frame(&app, w, h);
                assert!(
                    !buf.content
                        .iter()
                        .any(|c| matches!(c.fg, Color::Rgb(..)) || matches!(c.bg, Color::Rgb(..))),
                    "{case} {w}x{h}: the compatible tier writes no Color::Rgb"
                );
            }
        }

        {
            let _colour = theme::ColourOffSandbox::new(true);
            let app = overlay_app(vec![card.clone()], 20_000, false);
            let rows = buffer_rows(&overlay_frame(&app, 120, 36));
            assert!(
                !rows.iter().any(|row| row.contains(BLOCKS)),
                "{case}: NO_COLOR draws no picture"
            );
            let text = rows.join("\n");
            if case != "quiet" {
                for note in said_notes(&card) {
                    assert!(text.contains(&note), "{case}: NO_COLOR shows {note:?}");
                }
            }
        }

        let mut app = overlay_app(vec![card.clone()], 0, true);
        let first = overlay_frame(&app, 120, 36);
        if case != "quiet" {
            let text = buffer_rows(&first).join("\n");
            for note in said_notes(&card) {
                assert!(
                    text.contains(&format!("- {note}")),
                    "{case}: reduced motion deals at once"
                );
            }
        }
        for at in [1_000, 4_200, 600_000] {
            app.anim_phase_ms = Some(at);
            assert_eq!(overlay_frame(&app, 120, 36), first, "{case}: still at {at}");
        }
    }
}

/// The picture's own pixel at `(x, y)` in its art box, as the card pasted it.
fn art_paint(stage: &Stage, art: Corners, x: i32, y: i32) -> theme::Paint {
    stage.canvas.painted(art.x0 + x, art.y0 + y)
}

#[test]
fn picture_strokes_keep_their_measured_geometry_at_the_three_sizes() {
    // Rows and columns are pixels of the picture's own art box at 80x21,
    // 120x33 and 250x67.
    let regular = kind_card("regular");
    for (size, chalk, tick_rows, tick_cols) in [
        (SMALL, vec![3], vec![2], vec![84, 93]),
        (WIDE, vec![5, 8, 10], vec![4, 8], vec![106, 115]),
        (
            HUGE,
            vec![16, 24, 32],
            vec![13, 21, 29],
            vec![231, 249, 267],
        ),
    ] {
        let (stage, plan) = scene_of(&regular, size, SETTLED);
        let art = plan.set.face.as_ref().expect("a face").art;
        let chalk_rows: Vec<i32> = (0..art.height())
            .filter(|&y| (0..art.width()).any(|x| art_paint(&stage, art, x, y) == scene::CHALK[1]))
            .collect();
        assert_eq!(chalk_rows, chalk, "{size:?}: chalk lines");
        let s = (art.height() / 30).max(1);
        let glyph = ["...#", "#.#.", ".#.."];
        let mut ticks = std::collections::BTreeSet::new();
        for &ty in &tick_rows {
            for &tx in &tick_cols {
                for (row, line) in glyph.iter().enumerate() {
                    for (col, ch) in line.chars().enumerate() {
                        if ch == '#' {
                            for dy in 0..s {
                                for dx in 0..2 * s {
                                    let px = tx + i32::try_from(col).expect("col") * 2 * s + dx;
                                    let py = ty + i32::try_from(row).expect("row") * s + dy;
                                    ticks.insert((px, py));
                                }
                            }
                        }
                    }
                }
            }
        }
        let drawn: std::collections::BTreeSet<(i32, i32)> = (0..art.height())
            .flat_map(|y| (0..art.width()).map(move |x| (x, y)))
            .filter(|&(x, y)| art_paint(&stage, art, x, y) == scene::TICK)
            .collect();
        assert_eq!(drawn, ticks, "{size:?}: calendar ticks");
    }

    let marathon = kind_card("marathon");
    for (size, rails) in [
        (SMALL, vec![7, 9]),
        (WIDE, vec![16, 19, 23]),
        (HUGE, vec![46, 58, 71]),
    ] {
        let (stage, plan) = scene_of(&marathon, size, SETTLED);
        let art = plan.set.face.as_ref().expect("a face").art;
        let rows: Vec<i32> = (0..art.height())
            .filter(|&y| art_paint(&stage, art, 0, y) == scene::IVORY)
            .collect();
        assert_eq!(rows, rails, "{size:?}: track rails");
    }

    let collector = kind_card("collector");
    let facet: Vec<theme::Paint> = scene::GEMS
        .iter()
        .map(|paint| paint.mix(scene::WHITE, 0.4))
        .collect();
    for (size, shelves, gem_tops, unit) in [
        (SMALL, 1, vec![3], 1),
        (WIDE, 3, vec![3, 9, 15], 2),
        (HUGE, 3, vec![11, 28, 45], 6),
    ] {
        let (stage, plan) = scene_of(&collector, size, SETTLED);
        let face = plan.set.face.as_ref().expect("a face");
        let (art, actual_unit) = (face.art, face.unit);
        assert_eq!(actual_unit, unit, "{size:?}: the picture's unit");
        let mut tops = Vec::new();
        let mut last = -2;
        for y in 0..art.height() {
            let hit = (art.width() / 2..art.width())
                .any(|x| facet.contains(&art_paint(&stage, art, x, y)));
            if hit && y != last + 1 {
                tops.push(y);
            }
            if hit {
                last = y;
            }
        }
        assert_eq!(tops, gem_tops, "{size:?}: cabinet gem tops");
        assert_eq!(tops.len(), shelves, "{size:?}: cabinet shelves");
        let mut held_top = None;
        let mut held_bottom = None;
        for y in 0..art.height() {
            for x in 0..art.width() / 2 {
                let paint = art_paint(&stage, art, x, y);
                if paint == facet[0] {
                    held_top.get_or_insert(y);
                }
                if paint == scene::GEMS[0] {
                    held_bottom = Some(y);
                }
            }
        }
        assert_eq!(held_top, Some(0), "{size:?}: the held gem's top facet");
        assert_eq!(
            held_bottom,
            Some(4 * unit - 1),
            "{size:?}: the held gem's foot"
        );
    }

    let speed = kind_card("speed");
    for (size, rows) in [
        (SMALL, vec![3, 5]),
        (WIDE, vec![10, 12, 14, 16]),
        (HUGE, vec![28, 34, 40, 46]),
    ] {
        let (stage, plan) = scene_of(&speed, size, SETTLED);
        let face = plan.set.face.as_ref().expect("a face");
        let (art, unit) = (face.art, face.unit);
        let own = Corners {
            x0: 0,
            y0: 0,
            x1: art.width(),
            y1: art.height(),
        };
        let spot = Spot {
            x: own.at(0.42, 0.0).0,
            y: ground(own),
        };
        let ((left, _), _) = super::mascot::body(spot, unit);
        let end = left - unit;
        let drawn: Vec<i32> = (0..art.height())
            .filter(|&y| (0..end).any(|x| art_paint(&stage, art, x, y) == scene::STREAK))
            .collect();
        assert_eq!(drawn, rows, "{size:?}: speed streak rows");
        assert!(
            (0..art.height())
                .all(|y| (end..art.width()).all(|x| art_paint(&stage, art, x, y) != scene::STREAK)),
            "{size:?}: a streak past the fill's end"
        );
    }
}

#[test]
fn the_held_gems_first_sparkle_lands_inside_a_short_picture() {
    // At 80x21 the held gem stands four pixels over the art's top: the
    // top-left sparkle would fall a row above it and vanish past the art.
    let (stage, plan) = scene_of(&kind_card("collector"), SMALL, SETTLED);
    let art = plan.set.face.as_ref().expect("a face").art;
    let sky = scene::VELVET[0].mix(scene::VELVET[1], 1.0 / f64::from(art.height()));
    assert_eq!(
        art_paint(&stage, art, 23, 0),
        sky.mix(scene::SPARKLE, 0.9),
        "the clamped sparkle shows on the art's top row"
    );
}

#[test]
fn a_name_too_long_for_the_scene_shows_the_plain_card_whole() {
    const M: u64 = 1_000_000;
    let _home = HomeSandbox::new();
    let (_, prompts) = year("loyal");
    let model = "claude-opus-4-5-with-a-name-far-too-long-for-any-card-panel-to-hold-on-one-row-even-wrapped";
    let card = told(
        &recap(&[(model, 900 * M), ("deepseek-v4-pro", 100 * M)]),
        &prompts,
    );
    let mut stage = Stage::new(SMALL.0, SMALL.1, SETTLED, false);
    assert!(
        plan(&card, &stage).is_none(),
        "the scene leaves no room at 80x24"
    );
    assert!(
        stage::draw(&card, &mut stage).is_none(),
        "the stage falls back to the plain card"
    );
    let app = overlay_app(vec![card.clone()], 20_000, false);
    let rows = buffer_rows(&overlay_frame(&app, 80, 24));
    let screen = rows
        .iter()
        .map(|row| row.trim())
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    for note in said_notes(&card) {
        assert!(screen.contains(&note), "{note:?} on the plain card");
    }
    assert!(screen.contains("THE LOYALIST"), "the type's name");
}

#[test]
fn blank_cells_round_every_note_are_spaces() {
    for (case, _) in TYPES {
        let card = kind_card(case);
        for size in SIZES {
            let (buf, plan) = settled(&card, size);
            let face = plan.set.face.as_ref().expect("a face");
            let rows = buffer_rows(&buf);
            let (col, first) = face.notes_at;
            let inner = (
                usize::try_from(plan.set.card.x0 / PX + 1).expect("col"),
                usize::try_from(plan.set.card.x1 / PX - 1).expect("col"),
            );
            let panel = |row: &str| -> String {
                row.chars().skip(inner.0).take(inner.1 - inner.0).collect()
            };
            let first = usize::try_from(first).expect("row");
            let under = first + face.notes.len();
            let before = usize::try_from(col - 1).expect("col");
            for (nth, row) in rows[first..under].iter().enumerate() {
                assert!(
                    !panel(row).contains(BLOCKS),
                    "{case} {size:?} note row {nth}: {:?}",
                    panel(row)
                );
                assert_eq!(row.chars().nth(before), Some(' '), "{case} {size:?}");
            }
            // The row under the notes is panel where the card has a gap there,
            // else the frame's bottom edge.
            if i32::try_from(under).expect("row") < plan.set.card.y1 / PX - 1 {
                assert!(
                    panel(&rows[under]).chars().all(|c| c == ' '),
                    "{case} {size:?}: the panel under the notes is blank: {:?}",
                    panel(&rows[under])
                );
            }
        }
    }
}

#[test]
fn every_sentence_keeps_clear_of_clawd_the_card_and_the_lamp_at_every_stage() {
    let cards: Vec<Card> = CASES.iter().map(|case| kind_card(case)).collect();
    for cols in 80..=250u16 {
        for rows in 21..=67u16 {
            let mut stage = Stage::new(cols, rows, SETTLED, false);
            for (case, card) in CASES.iter().zip(&cards) {
                let at = format!("{case} {cols}x{rows}");
                let Some(plan) = plan(card, &stage) else {
                    assert!(
                        stage::draw(card, &mut stage).is_none(),
                        "{at}: no room above the scene, so the card turns plain"
                    );
                    continue;
                };
                let set = &plan.set;
                let size = set.size;
                // Clawd the dealer in the poses the card gives him (Hosting,
                // and Speaking with the raised arm and its voice strokes), down
                // to the feet; the pictures' Clawd stands inside the card.
                let clawd = (
                    (set.mascot.x - 12 * size, set.mascot.y - 7 * size),
                    (set.mascot.x + 12 * size, set.mascot.y),
                );
                assert!(
                    !plan.speech.covers(clawd.0, clawd.1),
                    "{at}: the sentence covers Clawd"
                );
                let card_box = set.card;
                assert!(
                    !plan
                        .speech
                        .covers((card_box.x0, card_box.y0), (card_box.x1, card_box.y1)),
                    "{at}: the sentence covers the card"
                );
                let mut boxes = vec![
                    ("Clawd", (clawd.0.0, clawd.0.1), (clawd.1.0, clawd.1.1)),
                    (
                        "the card",
                        (card_box.x0, card_box.y0),
                        (card_box.x1, card_box.y1),
                    ),
                ];
                if let Some((x, rim)) = set.lamp {
                    let (top, half) = (rim - 3 * size, 6 * size);
                    assert!(
                        !plan.speech.covers((x - half, top), (x + half + 1, rim + 1)),
                        "{at}: the sentence covers the lamp's shade"
                    );
                    boxes.push(("the lamp's shade", (x - half, top), (x + half + 1, rim + 1)));
                }
                // A word lands from `speech::DROP` pixels under its placed row:
                // draw each word over its landing window and check the pixels
                // it inks against each region above. Only the landing word is
                // drawn at its own start and half way in; earlier words have
                // settled and sit under the placed-row check already, later
                // ones are not on screen yet.
                let live_bottom = plan.speech.bottom_y() + speech::DROP;
                let ink_rows =
                    u16::try_from(((live_bottom + PX - 1) / PX).clamp(1, i32::from(rows)))
                        .expect("rows");
                let (stage_width, ink_height) = (i32::from(cols) * PX, i32::from(ink_rows) * PX);
                let mut alone = plan.delivery.clone();
                for starts in &mut alone.starts {
                    starts.fill(u64::MAX);
                }
                let mut ink = Canvas::new(cols, ink_rows);
                for (sentence, starts) in plan.delivery.starts.iter().enumerate() {
                    for (nth, start) in starts.iter().copied().enumerate() {
                        alone.starts[sentence][nth] = start;
                        for t in [start, start + LAND_MS / 2] {
                            plan.speech.draw(&mut ink, &alone, t);
                            for (name, (x0, y0), (x1, y1)) in &boxes {
                                let (x0, x1) = ((*x0).max(0), (*x1).min(stage_width));
                                let (y0, y1) = ((*y0).max(0), (*y1).min(ink_height));
                                for y in y0..y1 {
                                    for x in x0..x1 {
                                        assert_eq!(
                                            ink.painted(x, y),
                                            scene::HOUSE,
                                            "{at} t={t}: the landing sentence paints ({x}, {y}) inside {name}"
                                        );
                                    }
                                }
                            }
                        }
                        alone.starts[sentence][nth] = u64::MAX;
                    }
                }
            }
        }
    }
}

#[test]
fn nothing_a_picture_draws_shows_past_the_card() {
    for size in SIZES {
        let mut frames = Vec::new();
        for (case, _) in TYPES {
            let card = kind_card(case);
            let (settled, plan) = scene_of(&card, size, SETTLED);
            let (before, _) = scene_of(
                &card,
                size,
                Moment {
                    t: plan.deal.face_at - 1,
                    beat: 0,
                },
            );
            let card_box = plan.set.card;
            // The pin the face puts on the frame's top edge stands one pixel
            // row above the box; the rest of the scene is the same a
            // millisecond before the face shows.
            let pin_x = (card_box.x0..card_box.x0 + PX, plan.set.size >= 3);
            for y in 0..i32::from(size.1) * PX {
                for x in 0..i32::from(size.0) * PX {
                    let inside_card = (card_box.x0..card_box.x1).contains(&x)
                        && (card_box.y0..card_box.y1).contains(&y);
                    let on_pin = pin_x.1 && pin_x.0.contains(&x) && y == card_box.y0 - 1;
                    if inside_card || on_pin {
                        continue;
                    }
                    assert_eq!(
                        settled.canvas.painted(x, y),
                        before.canvas.painted(x, y),
                        "{case} {size:?}: the turned face reaches past the card at ({x}, {y})"
                    );
                }
            }
            frames.push((case, settled, plan));
        }
        for (i, (case_a, a, plan_a)) in frames.iter().enumerate() {
            let card_box = plan_a.set.card;
            for (case_b, b, plan_b) in frames.iter().skip(i + 1) {
                assert_eq!(
                    plan_a.set.card, plan_b.set.card,
                    "{size:?}: the cards differ"
                );
                for y in 0..i32::from(size.1) * PX {
                    for x in 0..i32::from(size.0) * PX {
                        let inside_card = (card_box.x0..card_box.x1).contains(&x)
                            && (card_box.y0..card_box.y1).contains(&y);
                        if inside_card {
                            continue;
                        }
                        assert_eq!(
                            a.canvas.painted(x, y),
                            b.canvas.painted(x, y),
                            "{case_a} and {case_b} {size:?}: their faces differ past the card at ({x}, {y})"
                        );
                    }
                }
            }
        }
    }
}
