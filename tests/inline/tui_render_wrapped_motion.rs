//! Successive frames through the deck, including both sides of a scene change.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::canvas::Canvas;
use super::super::stage::{self, Moment, Stage};
use super::{
    SMALL, WIDE, base_prompts, bill_card, date, goodbye_card, lines_of, overlay_app, overlay_frame,
    poster_card, recap_with_tokens, tell,
};
use crate::prompt_log::AfterRun;
use crate::testutil::{HomeSandbox, TierSandbox};
use crate::tui::theme::{Paint, Tier, scene};
use crate::tui::wrapped::{Card, Deck, DeckKey, Delivery, Family, Reveal, Sentence, Shot, Tone};

const START: u64 = 20_000;

fn ready(cards: Vec<Card>) -> Deck {
    overlay_app(cards, START, false).wrapped.unwrap()
}

fn frame(deck: &Deck, now: u64, (cols, rows): (u16, u16)) -> Buffer {
    let rect = Rect::new(0, 0, cols, rows);
    let mut buf = Buffer::empty(rect);
    let shot = deck.shot(now, false).unwrap();
    assert!(super::super::draw_card(&mut buf, rect, shot, false));
    buf
}

#[test]
fn the_receipt_closes_on_the_answer_then_the_question_is_fresh_from_either_side() {
    let _home = HomeSandbox::new();
    let mut question = ready(vec![
        poster_card(false, &[]),
        bill_card(true),
        goodbye_card(false),
    ]);
    question.key(KeyCode::Right, START, false);
    question.key(KeyCode::Enter, START + 1, false);
    for (key, picked) in [('1', Some(0)), ('2', Some(1)), ('3', Some(2)), (' ', None)] {
        for (go, back) in [
            (KeyCode::Right, KeyCode::Left),
            (KeyCode::Left, KeyCode::Right),
        ] {
            for skip in [true, false] {
                let mut deck = question.clone();
                deck.key(KeyCode::Char(key), START + 2, false);
                if skip {
                    deck.key(KeyCode::Enter, START + 102, false);
                }
                let leave = START + if skip { 103 } else { 5_000 };
                let settled = deck.clone();
                deck.key(go, leave, false);
                for size in [SMALL, WIDE] {
                    for elapsed in [0, 35, 110, 249] {
                        let now = leave + elapsed;
                        let mut expected = settled.shot(now, false).unwrap();
                        assert_eq!(
                            expected.reveal,
                            Some(Reveal {
                                picked,
                                t: Shot::SETTLED
                            })
                        );
                        let actual = deck.shot(now, false).unwrap();
                        expected.open = actual.open;
                        let mut picture = Buffer::empty(Rect::new(0, 0, size.0, size.1));
                        let area = picture.area;
                        assert!(super::super::draw_card(&mut picture, area, expected, false));
                        assert_eq!(frame(&deck, now, size), picture, "{key} {go:?} +{elapsed}");
                        assert_eq!(actual.reveal, expected.reveal);
                    }
                }
                assert_eq!(deck.shot(leave + 250, false).unwrap().reveal, None);
                deck.key(KeyCode::Enter, leave + 251, false);
                let landed = deck.shot(leave + 252, false).unwrap();
                assert_eq!(
                    (landed.card, landed.t, landed.open, landed.reveal),
                    (deck.card().unwrap(), Shot::SETTLED, 1.0, None)
                );
                deck.key(back, leave + 253, false);
                deck.key(KeyCode::Enter, leave + 254, false);
                assert!(deck.asks());
                assert_eq!(deck.shot(leave + 255, false).unwrap().reveal, None);
            }
        }
    }
}

#[test]
fn replacing_the_bill_does_not_answer_the_card_that_inherits_its_place() {
    let _home = HomeSandbox::new();
    let mut deck = ready(vec![bill_card(true), goodbye_card(true)]);
    deck.key(KeyCode::Char('3'), START, false);
    for at in [START + 50, START + 3_000] {
        let mut incoming = deck.clone();
        incoming.replace(recap_with_tokens(90), vec![goodbye_card(false)], at, false);
        assert_eq!(incoming.shot(at, false).unwrap().reveal, None);
        incoming.replace(
            recap_with_tokens(200),
            vec![bill_card(false)],
            at + 10,
            false,
        );
        assert!(incoming.asks());
    }
    deck.key(KeyCode::Right, START + 3_000, false);
    deck.replace(
        recap_with_tokens(300),
        vec![goodbye_card(true)],
        START + 3_010,
        false,
    );
    let shot = deck.shot(START + 3_011, false).unwrap();
    assert_eq!((shot.card, shot.reveal), (&goodbye_card(true), None));
}

#[test]
fn the_iris_keeps_whole_styled_graphemes_or_the_masked_picture_beneath_them() {
    let style = Style::new()
        .fg(scene::INK.color())
        .bg(scene::THOUGHT.color())
        .bold();
    let show = |open, label| {
        let mut canvas = Canvas::new(13, 3);
        canvas.fill((0, 0), (26, 6), scene::CAP);
        if label {
            canvas.label(0, 1, Line::from(Span::styled("ab猫cdefg猫hi", style)));
        }
        canvas.close_on((13, 3), open);
        let mut buf = Buffer::empty(Rect::new(0, 0, 15, 5));
        canvas.show(&mut buf, Rect::new(1, 1, 13, 3));
        buf
    };
    for open in [1.0, 0.48, 0.0, 0.48, 1.0] {
        let mut expected = show(open, false);
        if open >= 1.0 {
            expected.set_string(1, 2, "ab猫cdefg猫hi", style);
        } else if open > 0.0 {
            // The circle spans columns 3..=9, clipping one half of each wide glyph.
            expected.set_string(5, 2, "cdefg", style);
        }
        assert_eq!(show(open, true), expected, "open {open}");
    }
}

const BIG: &str = "big things are coming (> ▮)";
const SOMEONE: &str = "someone's on his way (¬‿¬)";
const BETTER: &str = "it only gets better from here.";
const BROKEN: &str = "someth";

fn message(deck: &Deck, now: u64, size: (u16, u16)) -> String {
    lines_of(&frame(deck, now, size))
        .into_iter()
        .find(|text| {
            BIG.starts_with(text)
                || SOMEONE.starts_with(text)
                || BETTER.starts_with(text)
                || BROKEN.starts_with(text)
        })
        .unwrap_or_default()
}

fn entering(protip: bool) -> Deck {
    let mut deck = ready(vec![poster_card(false, &[]), goodbye_card(protip)]);
    deck.key(KeyCode::Right, START, false);
    deck
}

#[test]
fn the_first_closeable_frame_has_the_entire_first_thought() {
    let _home = HomeSandbox::new();
    for protip in [true, false] {
        let deck = entering(protip);
        let end = (START..=START + 4_600)
            .find(|&at| !deck.moving(at))
            .unwrap();
        for size in [SMALL, WIDE] {
            assert_eq!(message(&deck, end, size), BIG);
            assert_eq!(
                message(&deck, end - 1, size),
                BIG.strip_suffix(')').unwrap()
            );
            for key in [KeyCode::Char(' '), KeyCode::Enter, KeyCode::Right] {
                assert_eq!(deck.clone().key(key, end, false), DeckKey::Close);
                for at in [START + 20, START + 380, START + 1_500, end - 1] {
                    let mut skip = deck.clone();
                    assert_eq!(skip.key(key, at, false), DeckKey::Stay);
                    assert_eq!(message(&skip, at, size), BIG);
                    assert_eq!(message(&skip, at + 80, size), BIG);
                    assert_eq!(skip.key(key, at + 81, false), DeckKey::Close);
                }
            }
        }
    }
}

#[test]
fn idle_after_a_skip_or_natural_entry_holds_erases_and_repeats_without_navigating() {
    let _home = HomeSandbox::new();
    for skip in [true, false] {
        let mut deck = entering(true);
        if skip {
            deck.key(KeyCode::Enter, START + 50, false);
        }
        let end = (START..=START + 4_600)
            .find(|&at| !deck.moving(at))
            .unwrap();
        for size in [SMALL, WIDE] {
            for (elapsed, expected) in [
                (0, BIG),
                (1_500, BIG),
                (1_680, "big things are coming (> ▮"),
                (2_760, ""),
                (2_800, ""),
                (3_240, "s"),
                (3_560, "somet"),
                (3_640, "someth"),
                (4_220, "someth"),
                (4_420, "somet"),
                (4_460, "some"),
                (4_760, "some"),
                (4_800, "someo"),
                (4_880, "someon"),
                (4_960, "someone"),
                (6_479, "someone's on his way (¬‿¬"),
                (6_480, SOMEONE),
                (7_660, SOMEONE),
                (8_160, "someone's on his way (¬‿¬"),
                (9_200, ""),
                (9_520, ""),
                (9_680, "i"),
                (11_999, "it only gets better from here"),
                (12_000, BETTER),
                (13_680, "it only gets better from here"),
                (14_880, ""),
                (15_360, "b"),
                (15_520, "big"),
                (17_439, "big things are coming (> ▮"),
                (17_440, BIG),
                (20_000, "big"),
            ] {
                assert_eq!(message(&deck, end + elapsed, size), expected, "+{elapsed}");
                assert_eq!(
                    deck.clone().key(KeyCode::Right, end + elapsed, false),
                    DeckKey::Close
                );
            }
        }
        assert_eq!(deck.at(), Some(1));
        assert_eq!(
            deck.shot(end + 600_000, false).unwrap().card,
            &goodbye_card(true)
        );
    }
}

fn painted(stage: &Stage, paint: Paint) -> Vec<(i32, i32)> {
    let canvas = &stage.canvas;
    (0..canvas.height())
        .flat_map(|y| (0..canvas.width()).map(move |x| (x, y)))
        .filter(|&(x, y)| canvas.painted(x, y) == paint)
        .collect()
}

fn picture(card: &Card, size: (u16, u16), t: u64) -> Stage {
    let mut stage = Stage::new(size.0, size.1, Moment { t, beat: t }, false);
    stage::draw(card, &mut stage).unwrap();
    stage
}

#[test]
fn the_last_lamp_precedes_sleep_and_the_first_word_about_the_gap() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Compatible);
    for (days, gap, lights, dark) in [(3, 1, 3, 1), (41, 6, 41, 6), (150, 20, 100, 10)] {
        let mut prompts = base_prompts();
        let run = prompts.longest_run.as_mut().unwrap();
        run.days = days;
        run.then = AfterRun::Silence { days: gap };
        let mut card = tell(
            &recap_with_tokens(100),
            Some(&prompts),
            false,
            date(2026, 12, 20),
        )
        .into_iter()
        .find(|card| matches!(card, Card::Streak(_)))
        .unwrap();
        let Card::Streak(streak) = &mut card else {
            unreachable!()
        };
        let words = super::super::bill::words_of(&streak.lines[1], false);
        streak.lines[1] = Sentence::default().say(&words, Tone::Mint);
        for size in [SMALL, WIDE] {
            let mut saw_last = false;
            let mut saw_gap = false;
            for t in (0..=card.motion_ms(false)).step_by(40) {
                let stage = picture(&card, size, t);
                let asleep = !painted(&stage, scene::CAP).is_empty();
                let flame = painted(&stage, scene::LANTERN_CORE);
                let gap_visible = !painted(&stage, scene::MINT).is_empty() || {
                    let mut buf = Buffer::empty(Rect::new(0, 0, size.0, size.1));
                    let area = buf.area;
                    stage.canvas.show(&mut buf, area);
                    lines_of(&buf).iter().any(|line| line.starts_with("then"))
                };
                assert!(
                    !gap_visible || asleep,
                    "{size:?} {days} days: spoke mid-stride at {t}"
                );
                assert!(
                    !asleep || saw_last,
                    "{size:?} {days} days: skipped the last light at {t}"
                );
                saw_last |= !asleep && flame.len() > lights;
                saw_gap |= gap_visible;
            }
            assert!(saw_gap);
            let settled = picture(&card, size, 5_000);
            assert_eq!(painted(&settled, scene::LANTERN_CORE).len(), lights);
            assert_eq!(painted(&settled, scene::LANTERN_DARK).len(), dark);
        }
    }
}

#[test]
fn the_apartment_switches_from_eyes_to_a_start_then_to_typing_with_a_headline_count() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Compatible);
    let prompts = base_prompts();
    let card = tell(
        &recap_with_tokens(100),
        Some(&prompts),
        false,
        date(2026, 12, 20),
    )
    .into_iter()
    .find(|card| matches!(card, Card::Hours(_)))
    .unwrap();
    let cue = Delivery::of(card.sentences(), false).starts[1][0];
    for size in [SMALL, WIDE] {
        let before = picture(&card, size, cue - 1);
        let startled = picture(&card, size, cue + 80);
        let typing = picture(&card, size, cue + 750);
        let skin = scene::family(Family::Claude);
        for paint in [skin, scene::KEYS[1]] {
            assert_eq!(painted(&before, paint), []);
            assert_ne!(painted(&startled, paint), []);
            assert_ne!(painted(&typing, paint), []);
        }
        assert_ne!(painted(&startled, scene::VOICE), []);
        assert_eq!(painted(&typing, scene::VOICE), []);
        assert!(
            painted(&typing, scene::GOLD).len() > painted(&before, scene::GOLD).len() + 20,
            "{size:?}: large prompt count"
        );
    }
}

#[test]
fn falling_tokens_reach_the_hopper_as_the_worker_pulls_the_knob() {
    let _home = HomeSandbox::new();
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let mut app = overlay_app(Vec::new(), 0, false);
        let deck = app.wrapped.as_mut().unwrap();
        deck.start(recap_with_tokens(90), vec![goodbye_card(true); 5], 0, false);
        for (w, h) in [(80, 24), (120, 36), (250, 70)] {
            let mut drops = Vec::new();
            let mut knob = Vec::new();
            for at in [0, 180, 420, 800, 1_300, 1_900] {
                app.anim_phase_ms = Some(at);
                let buf = overlay_frame(&app, w, h);
                let positions = |area: Rect, paint: Paint| {
                    area.positions()
                        .filter(|&p| {
                            let cell = &buf[p];
                            cell.bg == paint.color()
                                || (cell.symbol() != " " && cell.fg == paint.color())
                        })
                        .collect::<Vec<_>>()
                };
                drops.push(positions(
                    Rect::new(w / 3, 4, w / 3, h / 3 - 4),
                    scene::CODE[3],
                ));
                knob.push(positions(
                    Rect::new(0, h / 3, w / 2, h / 2),
                    scene::LEVER_KNOB,
                ));
            }
            for (part, frames) in [("fall", drops), ("pull", knob)] {
                let ys: std::collections::BTreeSet<_> = frames
                    .iter()
                    .filter_map(|points| points.iter().map(|pos| pos.y).max())
                    .collect();
                assert!(ys.len() >= 2, "{part} at {w}x{h} {tier:?}: {ys:?}");
            }
        }
        app.anim_phase_ms = Some(600_000);
        assert!(
            lines_of(&overlay_frame(&app, 80, 24))
                .iter()
                .any(|row| row == "5 memories kept")
        );
    }
}
