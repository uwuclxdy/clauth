//! The story's last four scenes (the eras, the bill, the poster, the goodbye)
//! and the compactor before the first card: what each shows for the facts it
//! was handed, its keys' effect on the frame, its timing, its sizes, the
//! compatible tier, the plain form, and reduced motion.

use chrono::NaiveDate;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::canvas::{Canvas, PX};
use super::cards_tests::{
    all_text, base_prompts, draw_stage, has_blocks, overlay_app, overlay_frame, recap_with_tokens,
};
use super::stage::{self, Moment, Stage};
use crate::testutil::{HomeSandbox, TierSandbox, buffer_rows, key};
use crate::tokens::{DayModelTokens, TokenStats};
use crate::tui::app::{App, handle_key};
use crate::tui::theme::{self, Tier, scene};
use crate::tui::wrapped::{
    Bill, Card, Delivery, Era, Eras, Family, Fling, Goodbye, Persona, Poster, Recap, Reveal,
    Sentence, Share, Shot, Tone, tell,
};

const WIDE: (u16, u16) = (120, 33);
const SMALL: (u16, u16) = (80, 21);

/// Stage sizes from the smallest terminal the deck takes to 250x70.
const SIZES: [(u16, u16); 6] = [
    (80, 21),
    (100, 27),
    (120, 33),
    (160, 45),
    (200, 56),
    (250, 67),
];

const SETTLED: Moment = Moment {
    t: Shot::SETTLED,
    beat: 0,
};

const PROTIP: &str = "protip: put \"cleanupPeriodDays\": 3650 in ~/.claude/settings.json, so the next one gets every token.";
const HARNESSES: &str = "more harnesses get full support in upcoming clauth versions.";

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn say(text: &str) -> Sentence {
    Sentence::default().say(text, Tone::Cream)
}

fn era(name: &str, model: &str, creature: Family, months: &[u32]) -> Era {
    Era {
        name: name.to_owned(),
        model: model.to_owned(),
        creature,
        months: months.to_vec(),
    }
}

fn opus(months: &[u32]) -> Era {
    era("opus", "opus 4.5", Family::Claude, months)
}

fn deepseek(months: &[u32]) -> Era {
    era("deepseek", "deepseek v4 pro", Family::DeepSeek, months)
}

fn glm(months: &[u32]) -> Era {
    era("glm", "glm 4.6", Family::Glm, months)
}

fn qwen(months: &[u32]) -> Era {
    era("qwen", "qwen 3 coder", Family::Qwen, months)
}

fn gpt(months: &[u32]) -> Era {
    era("gpt", "gpt 5.2", Family::Gpt, months)
}

const FLING_LINE: &str = "haiku 4.5 got one day, may 9. it still talks about you.";

/// The eras card as the script words it for this many eras.
fn eras_card(eras: Vec<Era>, fling: bool) -> Card {
    let said = match eras.as_slice() {
        [only] => format!("one model, all year: {}. that's commitment.", only.model),
        [a, b] => format!("you were an {} person. then {} moved in.", a.name, b.name),
        [a, b, c] => format!(
            "you were an {} person. then {} moved in. then {} did.",
            a.name, b.name, c.name
        ),
        _ if eras.len() > 4 => "5 of us took turns this year. these 4 stayed longest.".to_owned(),
        _ => "5 of us took turns this year.".to_owned(),
    };
    let fling = fling.then(|| Fling {
        model: "haiku 4.5".to_owned(),
        date: date(2026, 5, 9),
        creature: Family::Haiku,
    });
    let lines = std::iter::once(say(&said))
        .chain(fling.iter().map(|_| say(FLING_LINE)))
        .collect();
    Card::Eras(Eras {
        eras,
        fling,
        families: vec![Family::Claude, Family::DeepSeek],
        lines,
    })
}

fn bill_card(small: bool) -> Card {
    Card::Bill(Bill {
        amounts: [640, 1_790, 4_200],
        right: 1,
        cents: 179_042,
        floor: small,
        families: vec![Family::Claude, Family::DeepSeek, Family::Glm],
        lines: vec![
            Sentence::default()
                .say("guess what all this would cost at ", Tone::Cream)
                .say("api prices.", Tone::Gold),
        ],
        right_said: Sentence::default().say("you know yourself.", Tone::Mint),
        wrong_said: say("not even close. cute though."),
        unguessed_said: say("no guess? fine. here it is:"),
        small: if small {
            vec![say("at least... 2 of us don't have a price")]
        } else {
            Vec::new()
        },
    })
}

fn share(family: &str, creature: Family, tokens: u64) -> Share {
    Share {
        family: family.to_owned(),
        creature,
        tokens,
    }
}

/// The poster with every figure, or with its tokens and main model alone.
fn poster_card(full: bool, folders: &[&str]) -> Card {
    Card::Poster(Poster {
        persona: full.then_some(Persona::NightShift),
        tokens: Some(1_540_000_000),
        prompts: full.then_some(9_214),
        streak: full.then_some(41),
        day: full.then(|| date(2026, 8, 13)),
        model: Some(("opus 5.5".to_owned(), Family::Claude)),
        speed: full.then_some(517),
        folders: folders.iter().map(|name| (*name).to_owned()).collect(),
        shares: vec![
            share("claude", Family::Claude, 520),
            share("deepseek", Family::DeepSeek, 270),
            share("glm", Family::Glm, 120),
            share("qwen", Family::Qwen, 60),
            share("gpt", Family::Gpt, 30),
        ],
        families: vec![
            Family::Claude,
            Family::DeepSeek,
            Family::Glm,
            Family::Qwen,
            Family::Gpt,
        ],
        lines: vec![
            Sentence::default()
                .say("2026", Tone::Gold)
                .say(", in context.", Tone::Cream),
        ],
    })
}

fn goodbye_card(protip: bool) -> Card {
    let small = protip
        .then_some(PROTIP)
        .into_iter()
        .chain([HARNESSES])
        .map(|line| Sentence::default().say(line, Tone::Moon))
        .collect();
    Card::Goodbye(Goodbye {
        year: 2026,
        families: vec![Family::Claude, Family::DeepSeek, Family::Glm],
        lines: vec![
            Sentence::default()
                .say("to be ", Tone::Cream)
                .say("compacted...", Tone::Gold),
        ],
        small,
    })
}

/// One of each of the four cards, as full as they come.
pub(super) fn last_cards() -> [(&'static str, Card); 4] {
    [
        (
            "eras",
            eras_card(
                vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7]), glm(&[8, 9])],
                true,
            ),
        ),
        ("bill", bill_card(true)),
        (
            "poster",
            poster_card(true, &["tinyrender", "dotfiles", "homelab"]),
        ),
        ("goodbye", goodbye_card(true)),
    ]
}

/// The scene's normal-size text, a row to a line, each trimmed, blank rows
/// left out.
fn lines_of(buf: &Buffer) -> Vec<String> {
    all_text(buf)
        .lines()
        .map(|row| row.trim().to_owned())
        .filter(|row| !row.is_empty())
        .collect()
}

/// How many cells of `buf` are drawn in `colour`.
fn cells_in(buf: &Buffer, colour: Color) -> usize {
    buf.content
        .iter()
        .filter(|cell| cell.fg == colour || cell.bg == colour)
        .count()
}

// ── every one of them ────────────────────────────────────────────────────────

#[test]
fn each_of_the_last_four_cards_draws_its_scene_at_every_size_from_80x24_to_250x70() {
    for (name, card) in last_cards() {
        assert!(stage::has_scene(&card), "{name} has a scene");
        for size in SIZES {
            for hide in [false, true] {
                let mut stage = Stage::new(size.0, size.1, SETTLED, hide);
                let heart = stage::draw(&card, &mut stage);
                assert!(heart.is_some(), "{name} at {size:?}, hidden {hide}");
            }
        }
    }
}

#[test]
fn each_of_the_last_four_cards_moves_for_at_least_1500_ms_after_its_last_word_settles() {
    for (name, card) in last_cards() {
        for hide in [false, true] {
            let ms = card.motion_ms(hide);
            let said = card.delivery(hide);
            assert_eq!(
                said,
                Delivery::of(card.sentences(), hide),
                "{name}: no card squeezes its words"
            );
            assert!(ms >= 1_500, "{name}: {ms} ms");
            assert!(
                ms >= said.end,
                "{name}: {ms} ms ends before the last word settles at {}",
                said.end
            );
            let start = draw_stage(&card, WIDE, Moment { t: 0, beat: 0 }, hide);
            let at_end = draw_stage(&card, WIDE, Moment { t: ms, beat: 0 }, hide);
            let settled = draw_stage(&card, WIDE, SETTLED, hide);
            assert_ne!(start, settled, "{name} animates");
            assert_eq!(at_end, settled, "{name} ends on what it was given");
        }
    }
    let (name, eras) = &last_cards()[0];
    assert!(
        eras.motion_ms(false) > 4_000,
        "{name}: {} ms runs past four seconds for its words",
        eras.motion_ms(false)
    );
}

#[test]
fn the_last_four_cards_survive_every_size_the_compatible_tier_no_colour_and_reduced_motion() {
    const PIXELS: [char; 7] = ['▘', '▝', '▀', '▖', '▌', '▞', '▛'];
    let _home = HomeSandbox::new();
    for (name, card) in last_cards() {
        let app = overlay_app(vec![card.clone()], 20_000, false);
        for (w, h) in [(1, 1), (40, 12), (79, 24), (80, 24), (120, 36), (250, 70)] {
            let buf = overlay_frame(&app, w, h);
            if w >= 80 && h >= 24 {
                let rows = buffer_rows(&buf);
                for chrome in [0, 1, usize::from(h) - 1] {
                    assert!(
                        !rows[chrome].contains(PIXELS),
                        "{name} {w}x{h} row {chrome}"
                    );
                }
                assert!(
                    has_blocks(&buf),
                    "{name} {w}x{h}: the scene, not its plain form"
                );
            }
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
                    "{name} {w}x{h}: no Color::Rgb on the compatible tier"
                );
                assert!(
                    has_blocks(&buf),
                    "{name} {w}x{h}: readable as a scene there"
                );
            }
        }
        {
            let _colour = theme::ColourOffSandbox::new(true);
            let app = overlay_app(vec![card.clone()], 20_000, false);
            assert!(
                !has_blocks(&overlay_frame(&app, 120, 36)),
                "{name}: words alone without colour"
            );
        }
        let mut app = overlay_app(vec![card], 0, true);
        let first = overlay_frame(&app, 120, 36);
        for at in [1_000, 4_200, 9_000, 600_000] {
            app.anim_phase_ms = Some(at);
            assert_eq!(
                overlay_frame(&app, 120, 36),
                first,
                "{name} stands still at {at}"
            );
        }
    }
}

// ── the eras ─────────────────────────────────────────────────────────────────

#[test]
fn the_eras_house_has_a_floor_per_era_with_its_months_and_its_model() {
    let all = [
        opus(&[1, 2, 3]),
        deepseek(&[4, 5, 6, 7]),
        glm(&[8, 9]),
        gpt(&[10, 11, 12]),
    ];
    let labels = [
        ("jan - mar", "opus 4.5"),
        ("apr - jul", "deepseek v4 pro"),
        ("aug - sep", "glm 4.6"),
        ("oct - dec", "gpt 5.2"),
    ];
    for n in 1..=4 {
        let card = eras_card(all[..n].to_vec(), false);
        for size in [SMALL, WIDE, (250, 67)] {
            let rows = lines_of(&draw_stage(&card, size, SETTLED, false));
            for (nth, (months, model)) in labels.iter().enumerate() {
                let shows = |label: &str| rows.iter().any(|row| row.ends_with(label));
                assert_eq!(
                    shows(months),
                    nth < n,
                    "{n} eras at {size:?}: {months}: {rows:?}"
                );
                assert_eq!(
                    shows(model),
                    nth < n,
                    "{n} eras at {size:?}: {model}: {rows:?}"
                );
            }
        }
    }
}

#[test]
fn an_eras_floor_shared_by_several_models_shows_its_line_on_the_sign() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let stats = TokenStats {
        daily_models: vec![
            DayModelTokens {
                date: "2026-03-01".to_owned(),
                model: "claude-opus-4-5".to_owned(),
                in_out: 1_000,
                split: None,
                hours: None,
            },
            DayModelTokens {
                date: "2026-04-01".to_owned(),
                model: "claude-opus-5-5".to_owned(),
                in_out: 1_000,
                split: None,
                hours: None,
            },
            DayModelTokens {
                date: "2026-05-01".to_owned(),
                model: "deepseek-v4-pro".to_owned(),
                in_out: 1_000,
                split: None,
                hours: None,
            },
            DayModelTokens {
                date: "2026-06-01".to_owned(),
                model: "deepseek-v4-flash".to_owned(),
                in_out: 1_000,
                split: None,
                hours: None,
            },
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, None, 2026, date(2026, 12, 20));
    let card = tell(&recap, None, false, date(2026, 12, 20))
        .into_iter()
        .find(|card| matches!(card, Card::Eras(_)))
        .expect("an eras card");
    for size in [SMALL, WIDE, (250, 67)] {
        let rows = lines_of(&draw_stage(&card, size, SETTLED, false));
        for sign in ["opus", "deepseek"] {
            assert!(
                rows.iter().any(|row| row.ends_with(sign)),
                "{size:?}: {sign} on its floor's sign: {rows:?}"
            );
        }
        for model in [
            "opus 4.5",
            "opus 5.5",
            "deepseek v4 pro",
            "deepseek v4 flash",
        ] {
            assert!(
                !rows.iter().any(|row| row.contains(model)),
                "{size:?}: {model} stays off the sign: {rows:?}"
            );
        }
    }
}

#[test]
fn with_more_than_four_eras_the_house_shows_the_four_longest() {
    let card = eras_card(
        vec![
            opus(&[1, 2]),
            glm(&[3]),
            deepseek(&[4, 5, 6]),
            qwen(&[7, 8]),
            gpt(&[9, 10, 11, 12]),
        ],
        false,
    );
    for size in [SMALL, WIDE] {
        let rows = lines_of(&draw_stage(&card, size, SETTLED, false));
        let shows = |label: &str| rows.iter().any(|row| row.ends_with(label));
        for kept in ["jan - feb", "apr - jun", "jul - aug", "sep - dec"] {
            assert!(shows(kept), "{size:?}: {kept}: {rows:?}");
        }
        assert!(!shows("glm 4.6") && !shows("mar"), "{size:?}: {rows:?}");
    }
}

#[test]
fn a_deepseek_floor_shows_the_whale_and_a_claude_floor_clawd() {
    // Flat colours: a creature's own colour is on the frame or it is not.
    let _tier = TierSandbox::new(Tier::Compatible);
    let whale = scene::WHALE.color();
    let clawd = scene::family(Family::Claude).color();
    let with = eras_card(vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7])], false);
    let without = eras_card(vec![glm(&[1, 2, 3]), gpt(&[4, 5, 6, 7])], false);
    for size in [SMALL, WIDE] {
        let seen = draw_stage(&with, size, SETTLED, false);
        let unseen = draw_stage(&without, size, SETTLED, false);
        assert!(cells_in(&seen, whale) > 0, "{size:?}: the whale is in");
        assert_eq!(
            cells_in(&unseen, whale),
            0,
            "{size:?}: no whale without deepseek"
        );
        assert!(cells_in(&unseen, clawd) > 0, "{size:?}: Clawd tells it");
        assert!(
            cells_in(&seen, clawd) > cells_in(&unseen, clawd),
            "{size:?}: a Claude floor holds one more Clawd"
        );
    }
}

#[test]
fn the_one_day_guest_s_line_shows_only_when_the_year_had_one() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let eras = vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7])];
    let heart = scene::PINK.color();
    let haiku = scene::family(Family::Haiku).color();
    let glm_badge = scene::family(Family::Glm).color();
    let gpt_badge = scene::family(Family::Gpt).color();
    for size in [SMALL, WIDE] {
        let with = draw_stage(&eras_card(eras.clone(), true), size, SETTLED, false);
        let without = draw_stage(&eras_card(eras.clone(), false), size, SETTLED, false);
        assert_ne!(with, without, "{size:?}");
        if size == SMALL {
            assert!(
                lines_of(&with).join(" ").contains(FLING_LINE),
                "{size:?}: the guest's own line: {:?}",
                lines_of(&with)
            );
        } else {
            // Compare the whole inscription, not just a patch of cream ink.
            let mut street = Stage::new(120, 33, SETTLED, false);
            let ink = super::letters::Ink {
                paint: scene::CREAM,
                alpha: 1.0,
                shadow: true,
            };
            for (y, line) in [
                (48, "haiku 4.5 got one day, may 9."),
                (57, "it still talks about you."),
            ] {
                super::props::letter(
                    &mut street.canvas,
                    (42, y),
                    line,
                    super::letters::Size::Tight,
                    ink,
                );
            }
            let mut want = Buffer::empty(with.area);
            street.canvas.show(&mut want, with.area);
            let inscription = |buf: &Buffer| {
                ratatui::layout::Rect::new(20, 24, 86, 9)
                    .positions()
                    .filter_map(|p| {
                        let cell = &buf[p];
                        let cream = scene::CREAM.color();
                        (cell.fg == cream || cell.bg == cream)
                            .then(|| (p, cell.symbol().to_owned(), cell.fg == cream))
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(inscription(&with), inscription(&want));
            assert_eq!(inscription(&without), []);
        }
        assert!(
            !all_text(&without).contains("one day"),
            "{size:?}: nothing of a guest the year did not have"
        );
        assert!(
            cells_in(&with, heart) > 0,
            "{size:?}: the guest's badge carries its heart"
        );
        assert_eq!(
            cells_in(&without, heart),
            0,
            "{size:?}: no guest heart without a guest"
        );
        assert!(
            cells_in(&with, haiku) > 0 && cells_in(&without, haiku) == 0,
            "{size:?}: the guest's badge in its own colour"
        );
        // A model without a creature stands as a plain badge in its own
        // family's colour.
        let plain = eras_card(vec![glm(&[1, 2, 3]), gpt(&[4, 5, 6, 7])], false);
        let floors = draw_stage(&plain, size, SETTLED, false);
        assert!(
            cells_in(&floors, glm_badge) > 0,
            "{size:?}: the glm floor's badge"
        );
        assert!(
            cells_in(&floors, gpt_badge) > 0,
            "{size:?}: the gpt floor's badge"
        );
    }
}

#[test]
fn a_badge_floor_carries_its_era_name_on_its_screen_only_when_it_fits_whole() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let ink = scene::INK.color();
    // The narrator's eyes are dark ink too, at the street's left; the floors'
    // screens stand on the house's right half.
    let screen_ink = |buf: &Buffer| -> usize {
        (40..buf.area.width)
            .flat_map(|x| (0..buf.area.height).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let cell = buf.cell((x, y)).expect("in the buffer");
                cell.fg == ink || cell.bg == ink
            })
            .count()
    };
    // Two skinless floors bring no ink of their own: the only dark ink on the
    // right is the era names on their screens, and gpt fits its screen whole.
    let fits = eras_card(vec![glm(&[1, 2, 3, 4]), gpt(&[5, 6, 7, 8])], false);
    let buf = draw_stage(&fits, WIDE, SETTLED, false);
    assert!(has_blocks(&buf), "the house draws");
    assert!(screen_ink(&buf) > 0, "the gpt screen carries its name");
    // Four longer names are all too wide for their screens at this size: the
    // card still draws, and each screen is left without letters.
    let long = eras_card(
        vec![
            qwen(&[1, 2]),
            era("gemini", "gemini 2.5", Family::Guest(0), &[3, 4]),
            era("grok", "grok 4", Family::Guest(1), &[5, 6]),
            era("minimax", "minimax m2", Family::Guest(2), &[7, 8, 9, 10]),
        ],
        false,
    );
    let buf = draw_stage(&long, WIDE, SETTLED, false);
    assert!(has_blocks(&buf), "the card still draws its house");
    assert!(
        lines_of(&buf).iter().any(|row| row.ends_with("minimax m2")),
        "its floors still name their models: {:?}",
        lines_of(&buf)
    );
    assert_eq!(
        screen_ink(&buf),
        0,
        "a name too long for its screen leaves it without letters"
    );
    // One short name among long ones keeps its own letters: the longest name
    // that fits decides nothing for another floor's screen.
    let mixed = eras_card(
        vec![
            qwen(&[1, 2]),
            era("gemini", "gemini 2.5", Family::Guest(0), &[3, 4]),
            gpt(&[5, 6, 7]),
            glm(&[8, 9, 10, 11]),
        ],
        false,
    );
    let buf = draw_stage(&mixed, WIDE, SETTLED, false);
    assert!(screen_ink(&buf) > 0, "gpt and glm keep their names");
    // At 80x24 a two-floor house keeps a screen big enough for the caption
    // face, so its names show there too.
    let small = draw_stage(&fits, SMALL, SETTLED, false);
    assert!(has_blocks(&small), "the two-floor card draws at 80x24");
    assert!(
        screen_ink(&small) > 0,
        "its two screens still carry their names"
    );
    // Four floors at 80x24 are too short for any face: the house still draws,
    // its screens left without letters.
    let tiny = draw_stage(&long, SMALL, SETTLED, false);
    assert!(has_blocks(&tiny), "the four-floor card draws at 80x24");
    assert_eq!(
        screen_ink(&tiny),
        0,
        "its screens are too small for letters"
    );
}

#[test]
fn the_eras_sentence_stands_in_letters_at_120_and_text_at_80() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let card = eras_card(vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7])], false);
    let cream = scene::tone(Tone::Cream).color();
    let wide = draw_stage(&card, WIDE, SETTLED, false);
    assert!(
        !all_text(&wide).contains("you were an opus person"),
        "the sentence stands in letters at 120x36"
    );
    let mut ink = 0;
    for y in 1..24 {
        for x in 2..50 {
            let cell = wide.cell((x, y)).expect("in the buffer");
            if cell.fg == cream || cell.bg == cream {
                ink += 1;
            }
        }
    }
    assert!(ink > 100, "the sentence's cream ink: {ink}");
    let small = draw_stage(&card, SMALL, SETTLED, false);
    assert!(
        lines_of(&small)
            .join(" ")
            .contains("you were an opus person"),
        "normal text at 80x24: {:?}",
        lines_of(&small)
    );
}

#[path = "tui_render_wrapped_motion.rs"]
mod motion;

#[test]
fn the_eras_floors_arrive_on_the_words_that_open_each_era() {
    let card = eras_card(
        vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7]), glm(&[8, 9])],
        false,
    );
    let Card::Eras(eras) = &card else {
        panic!("the eras")
    };
    let cues = card.delivery(false).starts[0].clone();
    assert_eq!(
        cues,
        vec![
            350, 462, 588, 688, 814, 1_542, 1_668, 1_850, 1_990, 2_662, 2_788, 2_900
        ]
    );
    // Each floor lights when its clause starts: `you` @350, `then` @1 542,
    // `then` @2 662.
    let starts = super::eras::clause_starts(&eras.lines[0].words(false));
    assert_eq!(starts, vec![0, 5, 9]);
    assert_eq!(
        super::eras::arrivals(&starts, &cues, 3),
        vec![350, 1_542, 2_662]
    );
    assert_eq!(super::eras::arrivals(&starts, &cues, 4), Vec::<u64>::new());
}

// ── the bill ─────────────────────────────────────────────────────────────────

/// The overlay standing settled on the bill, an opening after it.
fn on_the_bill(small: bool) -> App {
    let story = vec![bill_card(small), crate::tui::wrapped::opening(None, None)];
    overlay_app(story, 20_000, false)
}

fn press(app: &mut App, code: KeyCode) {
    handle_key(app, key(code));
}

/// The plain form's rows between the chrome, trimmed, blank rows left out.
fn plain_rows_at(app: &App, (w, h): (u16, u16)) -> Vec<String> {
    let rows = buffer_rows(&overlay_frame(app, w, h));
    rows[2..usize::from(h) - 1]
        .iter()
        .map(|row| row.trim().to_owned())
        .filter(|row| !row.is_empty())
        .collect()
}

fn plain_rows(app: &App) -> Vec<String> {
    plain_rows_at(app, (120, 36))
}

#[test]
fn without_colour_the_bill_shows_its_amounts_the_answer_and_the_reveal_as_text() {
    let _home = HomeSandbox::new();
    let _colour = theme::ColourOffSandbox::new(true);
    let question = "guess what all this would cost at api prices.";
    let note = "at least... 2 of us don't have a price";
    for size in [(80u16, 24u16), (120, 36)] {
        for (small, note_row) in [(false, None), (true, Some(note))] {
            let expected = |rows: &[&str]| -> Vec<String> {
                rows.iter()
                    .copied()
                    .chain(note_row)
                    .map(str::to_owned)
                    .collect()
            };
            let asked: Vec<String> = [question, "1  $640", "2  $1,790", "3  $4,200"]
                .iter()
                .map(|row| (*row).to_owned())
                .collect();
            assert_eq!(
                plain_rows_at(&on_the_bill(small), size),
                asked,
                "{size:?} small={small}: the question shows the amounts alone"
            );

            let mut right = on_the_bill(small);
            press(&mut right, KeyCode::Char('2'));
            assert_eq!(
                plain_rows_at(&right, size),
                expected(&[
                    question,
                    "1  $640",
                    "› 2  $1,790",
                    "3  $4,200",
                    "$1,790.42",
                    "you know yourself.",
                ]),
                "{size:?} small={small}: the right guess"
            );

            for key in ['1', '3'] {
                let mut wrong = on_the_bill(small);
                press(&mut wrong, KeyCode::Char(key));
                let amounts = match key {
                    '1' => ["› 1  $640", "2  $1,790", "3  $4,200"],
                    _ => ["1  $640", "2  $1,790", "› 3  $4,200"],
                };
                let mut rows = vec![question];
                rows.extend(amounts);
                rows.extend(["$1,790.42", "not even close. cute though."]);
                assert_eq!(
                    plain_rows_at(&wrong, size),
                    expected(&rows),
                    "{size:?} small={small}: the wrong guess {key}"
                );
            }

            for next in [KeyCode::Char(' '), KeyCode::Right, KeyCode::Enter] {
                let mut unguessed = on_the_bill(small);
                press(&mut unguessed, next);
                assert_eq!(
                    plain_rows_at(&unguessed, size),
                    expected(&[
                        question,
                        "1  $640",
                        "2  $1,790",
                        "3  $4,200",
                        "no guess? fine. here it is:",
                        "$1,790.42",
                    ]),
                    "{size:?} small={small} {next:?}"
                );
                press(&mut unguessed, next);
                assert_ne!(
                    plain_rows_at(&unguessed, size).first().map(String::as_str),
                    Some(question),
                    "{size:?} small={small} {next:?} after the reveal moves on"
                );
            }
        }
    }
}

#[test]
fn a_new_bill_keeps_a_right_guess_to_the_same_question_and_shows_the_new_cost() {
    let _home = HomeSandbox::new();
    let _colour = theme::ColourOffSandbox::new(true);
    let question = "guess what all this would cost at api prices.";
    let want = |rows: &[&str]| rows.iter().map(|row| (*row).to_owned()).collect::<Vec<_>>();
    let replace = |app: &mut App, bill: Card| {
        let recap = app
            .wrapped
            .as_ref()
            .expect("open")
            .recap()
            .cloned()
            .expect("the recap is in");
        let now = app.anim_ms();
        let still = app.wrapped_still();
        app.wrapped.as_mut().expect("open").replace(
            recap,
            vec![bill, crate::tui::wrapped::opening(None, None)],
            now,
            still,
        );
    };
    let bill_with = |amounts: Option<[u64; 3]>, cents: u64| -> Card {
        let Card::Bill(mut bill) = bill_card(false) else {
            unreachable!("bill_card is a bill")
        };
        if let Some(amounts) = amounts {
            bill.amounts = amounts;
        }
        bill.cents = cents;
        Card::Bill(bill)
    };
    let mut app = on_the_bill(false);
    press(&mut app, KeyCode::Char('2'));
    // The price moves while the reveal plays: the same question keeps the
    // answer and counts up to the new cost.
    replace(&mut app, bill_with(None, 180_000));
    app.anim_phase_ms = Some(26_000);
    assert_eq!(
        plain_rows(&app),
        want(&[
            question,
            "1  $640",
            "› 2  $1,790",
            "3  $4,200",
            "$1,800.00",
            "you know yourself.",
        ])
    );
    // Other amounts: the question stands again, its amounts alone.
    replace(&mut app, bill_with(Some([640, 1_790, 4_300]), 179_042));
    assert_eq!(
        plain_rows(&app),
        want(&[question, "1  $640", "2  $1,790", "3  $4,300"])
    );
}

#[test]
fn the_bill_s_scene_changes_with_each_answer_and_waits_for_the_next_key() {
    let _home = HomeSandbox::new();
    let mut frames = vec![overlay_frame(&on_the_bill(true), 120, 36)];
    for answer in [KeyCode::Char('1'), KeyCode::Char('2'), KeyCode::Char(' ')] {
        let mut app = on_the_bill(true);
        press(&mut app, answer);
        // The reveal counts up from the key, then stands.
        let early = overlay_frame(&app, 120, 36);
        app.anim_phase_ms = Some(26_000);
        let told = overlay_frame(&app, 120, 36);
        assert_ne!(early, told, "{answer:?}: the reveal moves");
        assert!(
            frames.iter().all(|seen| *seen != told),
            "{answer:?}: its own frame"
        );
        frames.push(told);
    }
    // No wait ends by itself: the question stands ten minutes on.
    let mut waiting = on_the_bill(true);
    waiting.anim_phase_ms = Some(620_000);
    let rows = |buf: &Buffer| buffer_rows(buf)[35].trim().to_owned();
    assert_eq!(
        rows(&overlay_frame(&waiting, 120, 36)),
        "1 2 3 guess   space no guess   esc · q close"
    );
}

#[test]
fn the_bill_draws_its_tag_total_and_answer_in_letters() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Compatible);
    let total = scene::TOTAL_INK.color();
    let answer_ink = scene::TICKET_INK.color();
    // The question stands in letters at 120x36 and in normal text at 80x24.
    let ask = overlay_frame(&on_the_bill(false), 120, 36);
    assert!(
        !all_text(&ask).contains("guess what all this would cost"),
        "the question stands in letters at 120x36"
    );
    let cream = scene::tone(Tone::Cream).color();
    let gold = scene::GOLD.color();
    let mut asked_cream = 0;
    let mut asked_gold = 0;
    for y in 1..11 {
        for x in 5..115 {
            let cell = ask.cell((x, y)).expect("in the buffer");
            if cell.fg == cream || cell.bg == cream {
                asked_cream += 1;
            }
            if cell.fg == gold || cell.bg == gold {
                asked_gold += 1;
            }
        }
    }
    assert!(
        asked_cream > 100,
        "the question's cream letters: {asked_cream}"
    );
    assert!(asked_gold > 20, "the question's gold words: {asked_gold}");
    let narrow = overlay_frame(&on_the_bill(false), 80, 24);
    assert!(
        buffer_rows(&narrow)
            .iter()
            .any(|row| row.contains("guess what all this")),
        "the question stands in normal text at 80x24"
    );
    for (answer, tag, said) in [
        (
            KeyCode::Char('1'),
            Some("1  $640"),
            "not even close. cute though.",
        ),
        (KeyCode::Char('2'), Some("2  $1,790"), "you know yourself."),
        (KeyCode::Char(' '), None, "no guess? fine. here it is:"),
    ] {
        let mut app = on_the_bill(false);
        press(&mut app, answer);
        app.anim_phase_ms = Some(26_000);
        let buf = overlay_frame(&app, 120, 36);
        assert!(
            cells_in(&buf, total) > 100,
            "{answer:?}: the cost stands in letters"
        );
        assert!(
            cells_in(&buf, answer_ink) > 100,
            "{answer:?}: the answer stands in letters"
        );
        let text = all_text(&buf);
        assert!(
            !text.contains(said),
            "{answer:?}: not set in normal text: {text:?}"
        );
        if let Some(tag) = tag {
            assert!(text.contains(tag), "{answer:?}: the picked tag: {tag}");
        }
    }
}

// ── the poster ───────────────────────────────────────────────────────────────

const POSTER_LABELS: [&str; 6] = [
    "tokens",
    "in a row",
    "prompts",
    "peak speed",
    "main model",
    "that one day",
];

#[test]
fn the_poster_shows_every_figure_the_year_has_and_no_hole_for_one_it_lacks() {
    let folders = ["tinyrender", "dotfiles", "homelab"];
    for size in [SMALL, WIDE, (250, 67)] {
        let full = lines_of(&draw_stage(
            &poster_card(true, &folders),
            size,
            SETTLED,
            false,
        ));
        let labelled = |rows: &[String], label: &str| {
            rows.iter().position(|row| {
                row == label
                    || row.starts_with(&format!("{label} "))
                    || row.ends_with(&format!(" {label}"))
            })
        };
        for label in POSTER_LABELS {
            assert!(
                labelled(&full, label).is_some(),
                "{size:?}: {label}: {full:?}"
            );
        }
        let few = lines_of(&draw_stage(
            &poster_card(false, &folders),
            size,
            SETTLED,
            false,
        ));
        for label in ["in a row", "prompts", "peak speed", "that one day"] {
            assert_eq!(labelled(&few, label), None, "{size:?}: no {label}: {few:?}");
        }
        // What is left moves up into the first places.
        let top = |rows: &[String]| POSTER_LABELS.iter().filter_map(|l| labelled(rows, l)).min();
        assert_eq!(labelled(&few, "tokens"), top(&few), "{size:?}: {few:?}");
        assert_eq!(labelled(&few, "main model"), top(&few), "{size:?}: {few:?}");
    }
}

#[test]
fn the_poster_s_model_share_bar_runs_the_scene_s_width_with_a_labelled_part_per_family() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let all = ["claude 52%", "deepseek 27%", "glm 12%", "qwen 6%", "gpt 3%"];
    for (size, labels) in [(SMALL, &all[..]), (WIDE, &all[..])] {
        let buf = draw_stage(&poster_card(true, &[]), size, SETTLED, false);
        let rows = buffer_rows(&buf);
        let bar = rows
            .iter()
            .position(|row| row.contains("claude 52%"))
            .unwrap_or_else(|| panic!("{size:?}: the bar's row: {rows:?}"));
        let mut from = 0;
        for (label, family) in labels.iter().zip([
            Family::Claude,
            Family::DeepSeek,
            Family::Glm,
            Family::Qwen,
            Family::Gpt,
        ]) {
            let at = rows[bar][from..].find(label);
            assert!(at.is_some(), "{size:?}: {label} in order: {}", rows[bar]);
            let start = from + at.unwrap_or(0);
            assert!(start > from, "{size:?}: gap before {label}: {}", rows[bar]);
            from = start + label.len();
            let col = rows[bar][..start].chars().count();
            for x in col..col + label.len() {
                let pos = (u16::try_from(x).unwrap(), u16::try_from(bar).unwrap());
                assert_ne!(
                    buf[pos].bg,
                    scene::family(family).color(),
                    "{size:?}: {label} has a second bar behind it at {pos:?}"
                );
            }
        }
        // Only the strip below the legend measures token shares.
        let y = u16::try_from(bar + 1).expect("row below the legend");
        let colour_at = |x: u16| buf.cell((x, y)).map(|cell| cell.bg);
        assert_eq!(
            colour_at(3),
            Some(scene::family(Family::Claude).shaded(0.22).color()),
            "{size:?}: the largest share starts the bar"
        );
        assert_eq!(
            colour_at(size.0 - 4),
            Some(scene::family(Family::Gpt).shaded(0.22).color()),
            "{size:?}: the smallest ends it"
        );
    }
}

/// A poster fixture with the given shares, for the independent cell oracles.
fn poster_with_shares(shares: Vec<Share>) -> Card {
    let Card::Poster(mut poster) = poster_card(true, &["tinyrender", "dotfiles", "homelab"]) else {
        panic!("a poster")
    };
    poster.shares = shares;
    Card::Poster(poster)
}

/// Base strip fill of `family` on `tier`, hand-computed from the theme's
/// palette and xterm-256 snapping, independent of the renderer helpers.
fn fill_colour(tier: Tier, family: Family) -> Color {
    match (tier, family) {
        (Tier::Full, Family::Claude) => Color::Rgb(170, 93, 68),
        (Tier::Full, Family::Haiku) => Color::Rgb(199, 139, 105),
        (Tier::Full, Family::DeepSeek) => Color::Rgb(58, 95, 188),
        (Tier::Full, Family::Glm) => Color::Rgb(69, 145, 109),
        (Tier::Full, Family::Qwen) => Color::Rgb(148, 103, 186),
        (Tier::Full, Family::Gpt) => Color::Rgb(173, 188, 175),
        (Tier::Full, Family::Guest(0)) => Color::Rgb(73, 161, 167),
        (Tier::Full, Family::Guest(1)) => Color::Rgb(184, 92, 92),
        (Tier::Full, Family::Guest(2)) => Color::Rgb(178, 153, 75),
        (Tier::Full, Family::Guest(3)) => Color::Rgb(117, 131, 191),
        (Tier::Full, Family::Guest(4)) => Color::Rgb(188, 117, 159),
        (Tier::Full, Family::Guest(5)) => Color::Rgb(123, 161, 83),
        (Tier::Compatible, Family::Claude | Family::Guest(1)) => Color::Indexed(131),
        (Tier::Compatible, Family::Haiku) => Color::Indexed(173),
        (Tier::Compatible, Family::DeepSeek) => Color::Indexed(62),
        (Tier::Compatible, Family::Glm) => Color::Indexed(65),
        (Tier::Compatible, Family::Qwen) => Color::Indexed(97),
        (Tier::Compatible, Family::Gpt) => Color::Indexed(249),
        (Tier::Compatible, Family::Guest(0)) => Color::Indexed(73),
        (Tier::Compatible, Family::Guest(2)) => Color::Indexed(137),
        (Tier::Compatible, Family::Guest(3)) => Color::Indexed(103),
        (Tier::Compatible, Family::Guest(4)) => Color::Indexed(139),
        (Tier::Compatible, Family::Guest(5)) => Color::Indexed(107),
        (_, Family::Guest(other)) => panic!("no literal fill for Guest({other})"),
    }
}

/// Base legend ink of `family` on `tier`, hand-computed independently of the
/// renderer.
fn ink_colour(tier: Tier, family: Family) -> Color {
    match (tier, family) {
        (Tier::Full, Family::Claude) => Color::Rgb(255, 197, 178),
        (Tier::Full, Family::Haiku) => Color::Rgb(255, 216, 194),
        (Tier::Full, Family::DeepSeek) => Color::Rgb(195, 212, 255),
        (Tier::Full, Family::Glm) => Color::Rgb(187, 255, 223),
        (Tier::Full, Family::Qwen) => Color::Rgb(229, 197, 255),
        (Tier::Full, Family::Gpt) => Color::Rgb(245, 255, 246),
        (Tier::Full, Family::Guest(0)) => Color::Rgb(182, 250, 255),
        (Tier::Full, Family::Guest(1)) => Color::Rgb(255, 193, 193),
        (Tier::Full, Family::Guest(2)) => Color::Rgb(255, 237, 180),
        (Tier::Full, Family::Guest(3)) => Color::Rgb(205, 215, 255),
        (Tier::Full, Family::Guest(4)) => Color::Rgb(255, 206, 236),
        (Tier::Full, Family::Guest(5)) => Color::Rgb(225, 255, 192),
        (Tier::Compatible, Family::Claude | Family::Haiku) => Color::Indexed(223),
        (Tier::Compatible, Family::DeepSeek) => Color::Indexed(153),
        (Tier::Compatible, Family::Glm) => Color::Indexed(158),
        (Tier::Compatible, Family::Qwen | Family::Guest(3)) => Color::Indexed(189),
        (Tier::Compatible, Family::Gpt) => Color::Indexed(231),
        (Tier::Compatible, Family::Guest(0)) => Color::Indexed(159),
        (Tier::Compatible, Family::Guest(1)) => Color::Indexed(217),
        (Tier::Compatible, Family::Guest(2)) => Color::Indexed(229),
        (Tier::Compatible, Family::Guest(4)) => Color::Indexed(225),
        (Tier::Compatible, Family::Guest(5)) => Color::Indexed(193),
        (_, Family::Guest(other)) => panic!("no literal ink for Guest({other})"),
    }
}

/// Compare the finished poster cells against literal strip runs and labels,
/// with the same no-shares control on both share rows.
fn check_poster_cells(
    size: (u16, u16),
    now: Moment,
    shares: &[Share],
    strip: &[(Color, u16)],
    labels: &[(u16, Color, &str)],
) {
    let empty = poster_with_shares(Vec::new());
    let with_shares = poster_with_shares(shares.to_vec());
    let before = draw_stage(&with_shares, size, Moment { t: 0, beat: 0 }, false);
    let mut expected = draw_stage(&empty, size, now, false);
    let row = size.1 - 4;
    for y in [row, row + 1] {
        for x in 0..size.0 {
            assert_eq!(expected[(x, y)], before[(x, y)], "no shares at ({x}, {y})");
        }
    }
    let mut col = 2u16;
    for &(paint, width) in strip {
        for x in col..col + width {
            expected[(x, row + 1)].set_fg(paint).set_bg(paint);
        }
        col += width;
    }
    for &(x, ink, text) in labels {
        expected.set_string(x, row, text, Style::new().fg(ink).bold());
    }
    let actual = draw_stage(&with_shares, size, now, false);
    assert_eq!(actual, expected, "{size:?} {now:?} {shares:?}");
}

fn check_poster_shares(
    size: (u16, u16),
    now: Moment,
    shares: &[Share],
    widths: &[u16],
    labels: &[(u16, Family, &str)],
) {
    let tier = theme::tier();
    let strip: Vec<(Color, u16)> = shares
        .iter()
        .zip(widths)
        .map(|(share, &width)| (fill_colour(tier, share.creature), width))
        .collect();
    let labels: Vec<(u16, Color, &str)> = labels
        .iter()
        .map(|&(x, family, text)| (x, ink_colour(tier, family), text))
        .collect();
    check_poster_cells(size, now, shares, &strip, &labels);
}

/// The strip's solid runs on its row, failing on any non-solid strip cell.
fn strip_runs(buf: &Buffer, row: u16) -> Vec<(Color, u16)> {
    let mut runs: Vec<(Color, u16)> = Vec::new();
    for x in 2..buf.area.width - 2 {
        let cell = &buf[(x, row)];
        assert_eq!(cell.fg, cell.bg, "strip cell {x} is solid");
        match runs.last_mut() {
            Some((paint, width)) if *paint == cell.fg => *width += 1,
            _ => runs.push((cell.fg, 1)),
        }
    }
    runs
}

/// The poster's share fixtures in the order `Year::poster` gives them.
fn guest_shares(names: &[&str], tokens: &[u64]) -> Vec<Share> {
    names
        .iter()
        .zip(tokens)
        .enumerate()
        .map(|(nth, (name, &tokens))| share(name, Family::Guest(nth), tokens))
        .collect()
}

/// The poster scene's buffer, or `None` when the card fell back to plain.
fn drawn_poster(card: &Card, size: (u16, u16), now: Moment, hide: bool) -> Option<Buffer> {
    let mut state = Stage::new(size.0, size.1, now, hide);
    stage::draw(card, &mut state)?;
    let mut buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, size.0, size.1));
    let area = buf.area;
    state.canvas.show(&mut buf, area);
    Some(buf)
}

/// Solid cells on `row` whose paint is one of `paints`.
fn cells_painted(buf: &Buffer, row: u16, paints: &[Color]) -> usize {
    (2..buf.area.width - 2)
        .filter(|&x| {
            let cell = &buf[(x, row)];
            cell.fg == cell.bg && paints.contains(&cell.fg)
        })
        .count()
}

#[test]
fn the_poster_reveals_whole_labels_on_dusk_as_the_single_strip_reaches_each_family() {
    let Card::Poster(poster) = poster_card(true, &[]) else {
        panic!("a poster")
    };
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, widths, quarter, half, starts) in [
            (
                SMALL,
                [41, 20, 9, 4, 2],
                [41, 3],
                [41, 20, 6],
                [13, 26, 41, 51, 61],
            ),
            (
                WIDE,
                [63, 31, 13, 6, 3],
                [63, 4],
                [63, 31, 8],
                [33, 46, 61, 71, 81],
            ),
        ] {
            let [claude, deepseek, glm, qwen, gpt] = starts;
            let labels = [
                (claude, Family::Claude, "claude 52%"),
                (deepseek, Family::DeepSeek, "deepseek 27%"),
                (glm, Family::Glm, "glm 12%"),
                (qwen, Family::Qwen, "qwen 6%"),
                (gpt, Family::Gpt, "gpt 3%"),
            ];
            for (t, strip, shown) in [
                (2_140, &[][..], 0),
                (2_141, &[][..], 0),
                (2_142, &[1][..], 1),
                (2_302, &widths[..1], 1),
                (2_303, &[widths[0], 1][..], 2),
                (2_315, &quarter[..], 2),
                (2_490, &half[..], 3),
                (2_839, &widths[..], 5),
                (2_840, &widths[..], 5),
                (Shot::SETTLED, &widths[..], 5),
            ] {
                let now = Moment { t, beat: 0 };
                check_poster_shares(size, now, &poster.shares, strip, &labels[..shown]);
            }
        }
    }
}

#[test]
fn the_poster_centres_a_single_label_and_keeps_tied_shares_in_order() {
    let shares = [
        share("claude", Family::Claude, 750),
        share("deepseek", Family::DeepSeek, 125),
        share("qwen", Family::Qwen, 125),
    ];
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, full, centre, widths, starts) in [
            (SMALL, 76, 34, [58, 9, 9], [22, 35, 50]),
            (WIDE, 116, 54, [88, 14, 14], [42, 55, 70]),
        ] {
            check_poster_shares(
                size,
                SETTLED,
                &shares[..1],
                &[full],
                &[(centre, Family::Claude, "claude 100%")],
            );
            let [claude, deepseek, qwen] = starts;
            check_poster_shares(
                size,
                SETTLED,
                &shares,
                &widths,
                &[
                    (claude, Family::Claude, "claude 75%"),
                    (deepseek, Family::DeepSeek, "deepseek 13%"),
                    (qwen, Family::Qwen, "qwen 13%"),
                ],
            );
        }
    }
}

#[test]
fn the_poster_tightens_every_gap_as_the_last_name_grows() {
    let guest = Family::Guest(0);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (name, [claude, deepseek, glm, qwen, last]) in [
            ("local assistant for code", [4, 16, 30, 39, 48]),
            ("local assistant for writing", [3, 15, 29, 38, 47]),
            ("local assistant for art", [3, 16, 31, 41, 51]),
            ("local assistant for research", [4, 15, 28, 36, 44]),
        ] {
            let shares = [
                share("claude", Family::Claude, 52),
                share("deepseek", Family::DeepSeek, 27),
                share("glm", Family::Glm, 12),
                share("qwen", Family::Qwen, 6),
                share(name, guest, 3),
            ];
            let labels = [
                (claude, Family::Claude, "claude 52%"),
                (deepseek, Family::DeepSeek, "deepseek 27%"),
                (glm, Family::Glm, "glm 12%"),
                (qwen, Family::Qwen, "qwen 6%"),
                (last, guest, &format!("{name} 3%")),
            ];
            let quarter = Moment { t: 2_315, beat: 0 };
            check_poster_shares(SMALL, quarter, &shares, &[41, 3], &labels[..2]);
            check_poster_shares(SMALL, SETTLED, &shares, &[41, 20, 9, 4, 2], &labels);
        }
    }
}

#[test]
fn the_poster_changes_segment_widths_and_reveal_points_without_moving_the_legend() {
    let quarter = Moment { t: 2_315, beat: 0 };
    let dominant = [
        share("claude", Family::Claude, 75),
        share("deepseek", Family::DeepSeek, 25),
    ];
    let close = [
        share("claude", Family::Claude, 55),
        share("deepseek", Family::DeepSeek, 45),
    ];
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, first, second, single, both, wide, narrow) in [
            (SMALL, 27, 40, [44], [42, 2], [57, 19], [42, 34]),
            (WIDE, 47, 60, [67], [64, 3], [87, 29], [64, 52]),
        ] {
            let labels = [
                (first, Family::Claude, "claude 75%"),
                (second, Family::DeepSeek, "deepseek 25%"),
            ];
            check_poster_shares(size, quarter, &dominant, &single, &labels[..1]);
            check_poster_shares(size, SETTLED, &dominant, &wide, &labels);
            let labels = [
                (first, Family::Claude, "claude 55%"),
                (second, Family::DeepSeek, "deepseek 45%"),
            ];
            check_poster_shares(size, quarter, &close, &both, &labels);
            check_poster_shares(size, SETTLED, &close, &narrow, &labels);
        }
    }
}

#[test]
fn the_poster_fits_the_legend_between_the_rims_without_losing_a_one_cell_share() {
    let Card::Poster(poster) = poster_card(true, &[]) else {
        panic!("a poster")
    };
    let mut shares = poster.shares;
    shares.truncate(4);
    let guest = Family::Guest(0);
    let exact = "ｶﾞｶﾞ 猫 nai\u{308}ve mini model";
    let over = format!("{exact}x");
    let huge = "guest".repeat(30);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let first = "amber".repeat(7);
        let second = "brown".repeat(7);
        check_poster_shares(SMALL, SETTLED, &[share(&huge, guest, 1)], &[76], &[]);
        check_poster_shares(
            SMALL,
            SETTLED,
            &[
                share(&first, guest, 4),
                share(&second, Family::Guest(1), 4),
                share("gpt", Family::Gpt, 2),
            ],
            &[31, 30, 15],
            &[
                (15, guest, &format!("{first} 40%")),
                (57, Family::Gpt, "gpt 20%"),
            ],
        );
        for (name, start, slot, gpt) in [
            (huge.as_str(), [13, 26, 41, 51], None, 61),
            (exact, [3, 14, 27, 35], Some(43), 71),
            (over.as_str(), [13, 26, 41, 51], None, 61),
            ("kimi", [8, 21, 36, 46], Some(56), 66),
        ] {
            shares.truncate(4);
            shares.push(share(name, guest, 29));
            shares.push(share("gpt", Family::Gpt, 1));
            let [claude, deepseek, glm, qwen] = start;
            let mut labels = vec![
                (claude, Family::Claude, "claude 52%"),
                (deepseek, Family::DeepSeek, "deepseek 27%"),
                (glm, Family::Glm, "glm 12%"),
                (qwen, Family::Qwen, "qwen 6%"),
            ];
            let label = format!("{name} 3%");
            if let Some(x) = slot {
                labels.push((x, guest, &label));
            }
            labels.push((gpt, Family::Gpt, "gpt 0%"));
            check_poster_shares(SMALL, SETTLED, &shares, &[40, 20, 9, 4, 2, 1], &labels);
        }
    }
}

#[test]
fn the_poster_keeps_both_share_rows_through_a_skip_reduced_motion_and_folder_keys() {
    let _home = HomeSandbox::new();
    let card = poster_card(true, &["tinyrender", "dotfiles", "homelab"]);
    let rows = |app: &App| {
        overlay_frame(app, 80, 24)
            .content
            .into_iter()
            .skip(19 * 80)
            .take(2 * 80)
            .collect::<Vec<_>>()
    };
    let mut app = overlay_app(vec![card.clone()], 2_800, false);
    let mid = all_text(&overlay_frame(&app, 80, 24));
    let legend = mid.lines().nth(19).unwrap().trim();
    TestBackend::with_lines([legend]).assert_buffer_lines(["claude 52%   deepseek 27%   glm 12%"]);
    let normal = rows(&overlay_app(vec![card.clone()], 20_000, false));
    handle_key(&mut app, key(KeyCode::Enter));
    assert_eq!(rows(&app), normal);
    for hide in [true, false] {
        handle_key(&mut app, key(KeyCode::Char('h')));
        assert_eq!(app.wrapped.as_ref().unwrap().hides_folders(), hide);
        assert_eq!(rows(&app), normal);
    }
    assert_eq!(rows(&overlay_app(vec![card], 0, true)), normal);
}

#[test]
fn the_poster_separates_neighbouring_fills_and_keeps_labels_on_their_tint() {
    let split = |amounts: [u64; 3]| {
        vec![
            share("gemini", Family::Guest(0), amounts[0]),
            share("claude", Family::Claude, amounts[1]),
            share("kimi", Family::Guest(1), amounts[2]),
        ]
    };
    let guests = vec![
        share("a", Family::Guest(0), 600),
        share("g", Family::Guest(6), 500),
        share("b", Family::Guest(1), 50),
        share("c", Family::Guest(2), 50),
        share("d", Family::Guest(3), 50),
        share("e", Family::Guest(4), 50),
        share("f", Family::Guest(5), 50),
    ];
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let (gem, cla, kim, gem_ink, cla_ink, kim_ink) = match tier {
            Tier::Full => (
                Color::Rgb(73, 161, 167),
                Color::Rgb(170, 93, 68),
                Color::Rgb(184, 92, 92),
                Color::Rgb(182, 250, 255),
                Color::Rgb(255, 197, 178),
                Color::Rgb(255, 193, 193),
            ),
            Tier::Compatible => (
                Color::Indexed(73),
                Color::Indexed(131),
                Color::Indexed(138),
                Color::Indexed(159),
                Color::Indexed(223),
                Color::Indexed(224),
            ),
        };
        for (size, narrow, mixed, starts) in [
            (SMALL, [46u16, 19, 11], [47u16, 15, 14], [23u16, 36, 49]),
            (WIDE, [70u16, 29, 17], [70u16, 24, 22], [43u16, 56, 69]),
        ] {
            let [x0, x1, x2] = starts;
            check_poster_cells(
                size,
                SETTLED,
                &split([60, 25, 15]),
                &[(gem, narrow[0]), (cla, narrow[1]), (kim, narrow[2])],
                &[
                    (x0, gem_ink, "gemini 60%"),
                    (x1, cla_ink, "claude 25%"),
                    (x2, kim_ink, "kimi 15%"),
                ],
            );
            check_poster_cells(
                size,
                SETTLED,
                &split([60, 21, 19]),
                &[(gem, mixed[0]), (cla, mixed[1]), (kim, mixed[2])],
                &[
                    (x0, gem_ink, "gemini 60%"),
                    (x1, cla_ink, "claude 21%"),
                    (x2, kim_ink, "kimi 19%"),
                ],
            );
        }
        let (fills, inks) = match tier {
            Tier::Full => (
                [
                    Color::Rgb(73, 161, 167),
                    Color::Rgb(137, 180, 184),
                    Color::Rgb(184, 92, 92),
                    Color::Rgb(178, 153, 75),
                    Color::Rgb(117, 131, 191),
                    Color::Rgb(188, 117, 159),
                    Color::Rgb(123, 161, 83),
                ],
                [
                    Color::Rgb(182, 250, 255),
                    Color::Rgb(222, 253, 255),
                    Color::Rgb(255, 193, 193),
                    Color::Rgb(255, 237, 180),
                    Color::Rgb(205, 215, 255),
                    Color::Rgb(255, 206, 236),
                    Color::Rgb(225, 255, 192),
                ],
            ),
            Tier::Compatible => (
                [
                    Color::Indexed(73),
                    Color::Indexed(109),
                    Color::Indexed(131),
                    Color::Indexed(137),
                    Color::Indexed(103),
                    Color::Indexed(139),
                    Color::Indexed(107),
                ],
                [
                    Color::Indexed(159),
                    Color::Indexed(195),
                    Color::Indexed(217),
                    Color::Indexed(229),
                    Color::Indexed(189),
                    Color::Indexed(225),
                    Color::Indexed(193),
                ],
            ),
        };
        let texts = ["a 44%", "g 37%", "b 4%", "c 4%", "d 4%", "e 4%", "f 4%"];
        for (size, widths, starts) in [
            (
                SMALL,
                [38u16, 28, 2, 2, 2, 2, 2],
                [16u16, 24, 32, 39, 46, 53, 60],
            ),
            (
                WIDE,
                [54u16, 42, 4, 4, 4, 4, 4],
                [36u16, 44, 52, 59, 66, 73, 80],
            ),
        ] {
            let strip: Vec<(Color, u16)> = fills.iter().copied().zip(widths).collect();
            let labels: Vec<(u16, Color, &str)> = starts
                .iter()
                .copied()
                .zip(inks)
                .zip(texts)
                .map(|((x, ink), text)| (x, ink, text))
                .collect();
            check_poster_cells(size, SETTLED, &guests, &strip, &labels);
        }
    }
}

#[test]
fn the_poster_keeps_gpt_apart_from_a_repeated_guest_tint_before_it() {
    let _tier = TierSandbox::new(Tier::Compatible);
    for (first, second, fills) in [
        (3, 9, [103, 145, 242].map(Color::Indexed)),
        (4, 10, [139, 249, 242].map(Color::Indexed)),
    ] {
        let shares = [
            share("mistral", Family::Guest(first), 50),
            share("yi", Family::Guest(second), 30),
            share("gpt", Family::Gpt, 20),
        ];
        for (size, widths) in [(SMALL, [39, 22, 15]), (WIDE, [59, 34, 23])] {
            let buf = draw_stage(&poster_with_shares(shares.to_vec()), size, SETTLED, false);
            let expected: Vec<(Color, u16)> = fills.into_iter().zip(widths).collect();
            assert_eq!(strip_runs(&buf, size.1 - 3), expected, "{size:?} {first}");
        }
    }
}

#[test]
fn the_poster_share_columns_fill_the_width_and_share_losses_fairly() {
    use super::poster::{share_cols, share_labels};
    let names21: Vec<&str> = "a b c d e fa ga ha ia ja ka la ma na oa pa qa ra sa ta u"
        .split(' ')
        .collect();
    let names26: Vec<&str> = "a b c d e f g h ia ja ka la ma na oa pa qa ra sa ta ua va wa xa ya z"
        .split(' ')
        .collect();
    let a21 = guest_shares(
        &names21,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let b21 = guest_shares(
        &names21,
        &[
            10_150, 10_000, 10_000, 10_000, 9_850, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let a26 = guest_shares(
        &names26,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let b26 = guest_shares(
        &names26,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 9_600, 24, 24, 24, 24, 24, 24,
            24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
        ],
    );
    assert_eq!(
        share_cols(&a21, 76),
        [
            12, 12, 12, 12, 12, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1
        ]
    );
    assert_eq!(
        share_cols(&b21, 76),
        [
            13, 12, 12, 12, 11, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1
        ]
    );
    assert_eq!(
        share_cols(&a26, 116),
        [
            13, 13, 12, 12, 12, 12, 12, 12, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1
        ]
    );
    assert_eq!(
        share_cols(&b26, 116),
        [
            13, 13, 13, 12, 12, 12, 12, 11, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1
        ]
    );
    let at_capacity = guest_shares(&["a", "b", "c", "d", "e"], &[5, 4, 3, 2, 1]);
    assert_eq!(share_cols(&at_capacity, 5), [1, 1, 1, 1, 1]);
    let tied_at_capacity = guest_shares(&["a", "b", "c", "d"], &[4, 4, 4, 4]);
    assert_eq!(share_cols(&tied_at_capacity, 4), [1, 1, 1, 1]);
    assert_eq!(
        share_labels(&tied_at_capacity),
        ["a 25%", "b 25%", "c 25%", "d 25%"]
    );
    let tied_over = guest_shares(&["a", "b", "c", "d", "e"], &[4, 4, 4, 4, 4]);
    assert_eq!(share_cols(&tied_over, 3), [1, 1, 1]);
    assert_eq!(
        share_labels(&tied_over),
        ["a 20%", "b 20%", "c 20%", "d 20%", "e 20%"]
    );
    let short = guest_shares(&["a", "b", "c"], &[3, 2, 1]);
    assert_eq!(share_cols(&short, 2), [1, 1]);
    assert_eq!(share_labels(&short), ["a 50%", "b 33%", "c 17%"]);
}

#[test]
fn the_poster_keeps_matched_legends_fixed_and_fits_the_final_share() {
    let names21: Vec<&str> = "a b c d e fa ga ha ia ja ka la ma na oa pa qa ra sa ta u"
        .split(' ')
        .collect();
    let names26: Vec<&str> = "a b c d e f g h ia ja ka la ma na oa pa qa ra sa ta ua va wa xa ya z"
        .split(' ')
        .collect();
    let a21 = guest_shares(
        &names21,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let b21 = guest_shares(
        &names21,
        &[
            10_150, 10_000, 10_000, 10_000, 9_850, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let a26 = guest_shares(
        &names26,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ],
    );
    let b26 = guest_shares(
        &names26,
        &[
            10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 10_000, 9_600, 24, 24, 24, 24, 24, 24,
            24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
        ],
    );
    let legend21 = [
        (5u16, "a 20%"),
        (11, "b 20%"),
        (17, "c 20%"),
        (23, "d 20%"),
        (29, "e 20%"),
        (35, "fa 0%"),
        (41, "ga 0%"),
        (47, "ha 0%"),
        (53, "ia 0%"),
        (59, "ja 0%"),
        (65, "ka 0%"),
        (71, "u 0%"),
    ];
    let legend26 = [
        (4u16, "a 12%"),
        (10, "b 12%"),
        (16, "c 12%"),
        (22, "d 12%"),
        (28, "e 12%"),
        (34, "f 12%"),
        (40, "g 12%"),
        (46, "h 12%"),
        (52, "ia 0%"),
        (58, "ja 0%"),
        (64, "ka 0%"),
        (70, "la 0%"),
        (76, "ma 0%"),
        (82, "na 0%"),
        (88, "oa 0%"),
        (94, "pa 0%"),
        (100, "qa 0%"),
        (106, "ra 0%"),
        (112, "z 0%"),
    ];
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, a, b, widths_a, widths_b, legend) in [
            (
                SMALL,
                &a21,
                &b21,
                vec![
                    12u16, 12, 12, 12, 12, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
                ],
                vec![
                    13u16, 12, 12, 12, 11, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
                ],
                &legend21[..],
            ),
            (
                WIDE,
                &a26,
                &b26,
                vec![
                    13u16, 13, 12, 12, 12, 12, 12, 12, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
                    1, 1, 1,
                ],
                vec![
                    13u16, 13, 13, 12, 12, 12, 12, 11, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
                    1, 1, 1,
                ],
                &legend26[..],
            ),
        ] {
            let fa = draw_stage(&poster_with_shares(a.clone()), size, SETTLED, false);
            let fb = draw_stage(&poster_with_shares(b.clone()), size, SETTLED, false);
            let row = size.1 - 4;
            let rows_a = buffer_rows(&fa);
            let rows_b = buffer_rows(&fb);
            assert_eq!(
                rows_a[usize::from(row)],
                rows_b[usize::from(row)],
                "{size:?}: matched distributions keep the same legend"
            );
            for &(x, text) in legend {
                let tail: String = rows_a[usize::from(row)]
                    .chars()
                    .skip(usize::from(x))
                    .collect();
                assert!(
                    tail.starts_with(text),
                    "{size:?}: {text} at {x}: {}",
                    rows_a[usize::from(row)]
                );
            }
            let got_a: Vec<u16> = strip_runs(&fa, row + 1)
                .iter()
                .map(|&(_, width)| width)
                .collect();
            assert_eq!(got_a, widths_a, "{size:?}: first distribution widths");
            let got_b: Vec<u16> = strip_runs(&fb, row + 1)
                .iter()
                .map(|&(_, width)| width)
                .collect();
            assert_eq!(got_b, widths_b, "{size:?}: second distribution widths");
        }
    }
}

#[test]
fn the_poster_sums_share_totals_beyond_u64_max() {
    use super::poster::{share_cols, share_labels};
    let max = [
        share("claude", Family::Claude, u64::MAX),
        share("deepseek", Family::DeepSeek, u64::MAX),
    ];
    let half = [
        share("claude", Family::Claude, u64::MAX / 2),
        share("deepseek", Family::DeepSeek, u64::MAX / 2),
    ];
    let equal = [
        share("a", Family::Guest(0), u64::MAX),
        share("b", Family::Guest(1), u64::MAX),
        share("c", Family::Guest(2), u64::MAX),
    ];
    assert_eq!(share_labels(&max), ["claude 50%", "deepseek 50%"]);
    assert_eq!(share_cols(&max, 76), [38, 38]);
    assert_eq!(share_cols(&max, 116), [58, 58]);
    assert_eq!(share_labels(&half), ["claude 50%", "deepseek 50%"]);
    assert_eq!(share_cols(&half, 76), [38, 38]);
    assert_eq!(share_cols(&half, 116), [58, 58]);
    assert_eq!(share_labels(&equal), ["a 33%", "b 33%", "c 33%"]);
    assert_eq!(share_cols(&equal, 76), [26, 25, 25]);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let (claude_f, deepseek_f, claude_i, deepseek_i) = match tier {
            Tier::Full => (
                Color::Rgb(170, 93, 68),
                Color::Rgb(58, 95, 188),
                Color::Rgb(255, 197, 178),
                Color::Rgb(195, 212, 255),
            ),
            Tier::Compatible => (
                Color::Indexed(131),
                Color::Indexed(62),
                Color::Indexed(223),
                Color::Indexed(153),
            ),
        };
        for (size, wide, [x0, x1]) in [(SMALL, 38u16, [27u16, 40]), (WIDE, 58u16, [47u16, 60])] {
            let strip = [(claude_f, wide), (deepseek_f, wide)];
            let labels = [
                (x0, claude_i, "claude 50%"),
                (x1, deepseek_i, "deepseek 50%"),
            ];
            check_poster_cells(size, SETTLED, &max, &strip, &labels);
            check_poster_cells(size, SETTLED, &half, &strip, &labels);
        }
    }
}

#[test]
fn the_poster_shortens_only_overlong_folders_and_keeps_both_rows_through_h_twice() {
    let _home = HomeSandbox::new();
    let esc = "a\u{1}b".to_owned();
    for (w, h, cases) in [
        (
            80u16,
            24u16,
            vec![
                (
                    vec!["a".repeat(22), "b".repeat(22), "c".repeat(24)],
                    format!(
                        "{} · {} · {}",
                        "a".repeat(22),
                        "b".repeat(22),
                        "c".repeat(24)
                    ),
                    "cccc",
                ),
                (
                    vec!["a".repeat(22), "b".repeat(22), "c".repeat(25)],
                    format!(
                        "{} · {} · {}…",
                        "a".repeat(22),
                        "b".repeat(22),
                        "c".repeat(23)
                    ),
                    "cccc",
                ),
                (
                    vec!["a".repeat(10), "b".repeat(70), "c".repeat(10)],
                    format!(
                        "{} · {}… · {}",
                        "a".repeat(10),
                        "b".repeat(47),
                        "c".repeat(10)
                    ),
                    "bbbb",
                ),
                (
                    vec!["猫".repeat(30), "b".repeat(10), "c".repeat(10)],
                    format!(
                        "{}… · {} · {}",
                        "猫 ".repeat(23),
                        "b".repeat(10),
                        "c".repeat(10)
                    ),
                    "猫猫",
                ),
                (
                    vec!["e\u{301}".repeat(50), "b".repeat(10), "c".repeat(10)],
                    format!(
                        "{}… · {} · {}",
                        "e\u{301}".repeat(47),
                        "b".repeat(10),
                        "c".repeat(10)
                    ),
                    "e\u{301}",
                ),
                (
                    vec![esc.clone(), "tinyrender".to_owned(), "dotfiles".to_owned()],
                    "a\\u{1}b · tinyrender · dotfiles".to_owned(),
                    "\\u{1}",
                ),
            ],
        ),
        (
            120u16,
            36u16,
            vec![
                (
                    vec!["a".repeat(36), "b".repeat(36), "c".repeat(36)],
                    format!(
                        "{} · {} · {}",
                        "a".repeat(36),
                        "b".repeat(36),
                        "c".repeat(36)
                    ),
                    "cccc",
                ),
                (
                    vec!["a".repeat(36), "b".repeat(36), "c".repeat(37)],
                    format!(
                        "{} · {} · {}…",
                        "a".repeat(36),
                        "b".repeat(36),
                        "c".repeat(35)
                    ),
                    "cccc",
                ),
                (
                    vec!["a".repeat(10), "b".repeat(110), "c".repeat(10)],
                    format!(
                        "{} · {}… · {}",
                        "a".repeat(10),
                        "b".repeat(87),
                        "c".repeat(10)
                    ),
                    "bbbb",
                ),
                (
                    vec!["猫".repeat(60), "b".repeat(10), "c".repeat(10)],
                    format!(
                        "{}… · {} · {}",
                        "猫 ".repeat(43),
                        "b".repeat(10),
                        "c".repeat(10)
                    ),
                    "猫猫",
                ),
                (
                    vec!["e\u{301}".repeat(110), "b".repeat(10), "c".repeat(10)],
                    format!(
                        "{}… · {} · {}",
                        "e\u{301}".repeat(87),
                        "b".repeat(10),
                        "c".repeat(10)
                    ),
                    "e\u{301}",
                ),
                (
                    vec![esc, "tinyrender".to_owned(), "dotfiles".to_owned()],
                    "a\\u{1}b · tinyrender · dotfiles".to_owned(),
                    "\\u{1}",
                ),
            ],
        ),
    ] {
        for tier in [Tier::Full, Tier::Compatible] {
            let _tier = TierSandbox::new(tier);
            for (names, expected, marker) in &cases {
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let card = poster_card(true, &refs);
                let mut app = overlay_app(vec![card], 20_000, false);
                let initial = overlay_frame(&app, w, h);
                let rows: Vec<String> = all_text(&initial).lines().map(str::to_owned).collect();
                let hint_row = usize::from(h) - 1;
                let folder_row = usize::from(h) - 3;
                let legend_row = u16::try_from(usize::from(h) - 5).unwrap();
                let strip_row = u16::try_from(usize::from(h) - 4).unwrap();
                assert!(has_blocks(&initial), "{w}x{h}: scene draws for {names:?}");
                assert_eq!(
                    rows[folder_row].trim(),
                    expected.as_str(),
                    "{w}x{h} {tier:?}: folder row for {names:?}"
                );
                let figure_text = rows.join("\n");
                assert!(
                    figure_text.contains("tokens") && figure_text.contains("main model"),
                    "{w}x{h}: figures stay: {figure_text}"
                );
                assert!(
                    rows[hint_row].contains("h hide folders"),
                    "{w}x{h}: hint: {}",
                    rows[hint_row]
                );
                handle_key(&mut app, key(KeyCode::Char('h')));
                assert!(app.wrapped.as_ref().unwrap().hides_folders());
                let hidden = overlay_frame(&app, w, h);
                let hidden_rows: Vec<String> =
                    all_text(&hidden).lines().map(str::to_owned).collect();
                assert!(has_blocks(&hidden), "{w}x{h}: scene stays hidden");
                assert_eq!(
                    hidden_rows[folder_row].trim(),
                    "three secret projects",
                    "{w}x{h}: hidden folder wording"
                );
                assert!(
                    hidden_rows[hint_row].contains("h show folders"),
                    "{w}x{h}: hidden hint: {}",
                    hidden_rows[hint_row]
                );
                for y in [legend_row, strip_row] {
                    for x in 0..w {
                        assert_eq!(
                            hidden[(x, y)],
                            initial[(x, y)],
                            "{w}x{h}: share rows unchanged at ({x}, {y})"
                        );
                    }
                }
                let shown = hidden_rows.join("\n");
                assert!(
                    !shown.contains(*marker),
                    "{w}x{h}: hidden folder leaked {marker:?}: {shown}"
                );
                handle_key(&mut app, key(KeyCode::Char('h')));
                assert!(!app.wrapped.as_ref().unwrap().hides_folders());
                let restored = overlay_frame(&app, w, h);
                let restored_rows: Vec<String> =
                    all_text(&restored).lines().map(str::to_owned).collect();
                assert!(has_blocks(&restored), "{w}x{h}: scene restores");
                assert_eq!(
                    restored_rows[folder_row].trim(),
                    expected.as_str(),
                    "{w}x{h}: restored folder names"
                );
                assert!(
                    restored_rows[hint_row].contains("h hide folders"),
                    "{w}x{h}: restored hint: {}",
                    restored_rows[hint_row]
                );
                for y in [legend_row, strip_row] {
                    for x in 0..w {
                        assert_eq!(
                            restored[(x, y)],
                            initial[(x, y)],
                            "{w}x{h}: share rows restored at ({x}, {y})"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_poster_shortens_long_main_models_with_ellipsis_instead_of_dropping_the_picture() {
    let _home = HomeSandbox::new();
    let with_model = |value: &str| {
        let Card::Poster(mut poster) = poster_card(true, &[]) else {
            panic!("a poster")
        };
        poster.model = Some((value.to_owned(), Family::Claude));
        Card::Poster(poster)
    };
    let wide = "猫".repeat(30);
    let combining = "e\u{301}".repeat(40);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, m31, m48, wide_expected, combining_expected) in [
            (
                SMALL,
                format!("{}…", "m".repeat(29)),
                format!("{}…", "m".repeat(29)),
                format!("{}…", "猫 ".repeat(14)),
                format!("{}…", "e\u{301}".repeat(29)),
            ),
            (
                WIDE,
                "m".repeat(31),
                format!("{}…", "m".repeat(46)),
                format!("{}…", "猫 ".repeat(23)),
                "e\u{301}".repeat(40),
            ),
        ] {
            for (value, expected) in [
                ("m".repeat(10), "m".repeat(10)),
                ("m".repeat(31), m31),
                ("m".repeat(48), m48),
                (wide.clone(), wide_expected),
                (combining.clone(), combining_expected),
                ("op\u{1}us".to_owned(), "op\\u{1}us".to_owned()),
            ] {
                let card = with_model(&value);
                let drawn = drawn_poster(&card, size, SETTLED, false);
                assert!(drawn.is_some(), "{size:?}: the poster draws for {value:?}");
                let buf = drawn.unwrap();
                let rows = buffer_rows(&buf);
                let all = rows.join("\n");
                assert!(has_blocks(&buf), "{size:?}: picture kept for {value:?}");
                assert!(
                    rows.iter().any(|row| row.contains(&expected)),
                    "{size:?}: expected {expected:?} in {rows:?}"
                );
                if value != expected {
                    assert!(
                        !all.contains(&value),
                        "{size:?}: unshortened {value:?} still shows: {rows:?}"
                    );
                }
                assert!(
                    rows.iter().any(|row| row.contains("main model")),
                    "{size:?}: main model label stays"
                );
                assert!(
                    rows.iter().any(|row| row.contains("claude 52%")),
                    "{size:?}: share legend stays"
                );
                assert!(
                    rows.iter().any(|row| row.contains("tokens")),
                    "{size:?}: left figures stay"
                );
            }
        }
    }
    let card = with_model(&"m".repeat(48));
    let with_folders = |value: &str| {
        let Card::Poster(mut poster) = poster_card(true, &["tinyrender", "dotfiles", "homelab"])
        else {
            panic!("a poster")
        };
        poster.model = Some((value.to_owned(), Family::Claude));
        Card::Poster(poster)
    };
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for (size, expected) in [
            (SMALL, format!("{}…", "m".repeat(29))),
            (WIDE, "m".repeat(31)),
        ] {
            let card = with_folders(&"m".repeat(31));
            let drawn = drawn_poster(&card, size, SETTLED, false);
            assert!(drawn.is_some(), "{size:?}: long model with folders draws");
            let buf = drawn.unwrap();
            let rows = buffer_rows(&buf);
            assert!(has_blocks(&buf), "{size:?}: picture with folders");
            assert!(
                rows.iter().any(|row| row.contains(&expected)),
                "{size:?}: expected {expected:?} in {rows:?}"
            );
            assert!(
                rows.iter().any(|row| row.contains("main model")),
                "{size:?}: main model label stays with folders"
            );
            assert!(
                rows.iter().any(|row| row.contains("tinyrender")),
                "{size:?}: folder row stays"
            );
        }
    }
    {
        let app = overlay_app(vec![card.clone()], 0, true);
        let frame = overlay_frame(&app, 80, 24);
        let all = all_text(&frame);
        assert!(
            all.contains(&format!("{}…", "m".repeat(29))),
            "reduced motion shortens the model: {all}"
        );
        assert!(
            all.contains("main model"),
            "reduced motion draws the poster"
        );
        assert!(has_blocks(&frame), "reduced motion keeps the picture");
    }
    {
        let _colour = theme::ColourOffSandbox::new(true);
        let app = overlay_app(vec![card], 20_000, false);
        let all = all_text(&overlay_frame(&app, 80, 24));
        assert!(
            all.contains("2026, in context."),
            "plain form keeps its sentence: {all}"
        );
        assert!(
            !all.contains("main model"),
            "plain form stays its sentence only: {all}"
        );
    }
}

#[test]
fn the_poster_reveals_a_one_cell_survivor_on_its_first_cell_and_fills_the_right_edge() {
    let omitted_name = "guest".repeat(30);
    let Card::Poster(poster) = poster_card(true, &[]) else {
        panic!("a poster")
    };
    let mut shares = poster.shares;
    shares.truncate(4);
    shares.push(share(&omitted_name, Family::Guest(0), 29));
    shares.push(share("gpt", Family::Gpt, 1));
    let names77: Vec<String> = (0..77).map(|nth| format!("f{nth}")).collect();
    let refs77: Vec<&str> = names77.iter().map(String::as_str).collect();
    let mut tokens77 = vec![1u64; 77];
    tokens77[..5].fill(10_000);
    let shares77 = guest_shares(&refs77, &tokens77);
    let names117: Vec<String> = (0..117).map(|nth| format!("f{nth}")).collect();
    let refs117: Vec<&str> = names117.iter().map(String::as_str).collect();
    let mut tokens117 = vec![1u64; 117];
    tokens117[..5].fill(10_000);
    let shares117 = guest_shares(&refs117, &tokens117);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let (
            claude_f,
            deepseek_f,
            glm_f,
            qwen_f,
            guest_f,
            gpt_f,
            claude_i,
            deepseek_i,
            glm_i,
            qwen_i,
            gpt_i,
            guest_fills,
        ) = match tier {
            Tier::Full => (
                Color::Rgb(170, 93, 68),
                Color::Rgb(58, 95, 188),
                Color::Rgb(69, 145, 109),
                Color::Rgb(148, 103, 186),
                Color::Rgb(73, 161, 167),
                Color::Rgb(173, 188, 175),
                Color::Rgb(255, 197, 178),
                Color::Rgb(195, 212, 255),
                Color::Rgb(187, 255, 223),
                Color::Rgb(229, 197, 255),
                Color::Rgb(245, 255, 246),
                [
                    Color::Rgb(73, 161, 167),
                    Color::Rgb(184, 92, 92),
                    Color::Rgb(178, 153, 75),
                    Color::Rgb(117, 131, 191),
                    Color::Rgb(188, 117, 159),
                    Color::Rgb(123, 161, 83),
                ],
            ),
            Tier::Compatible => (
                Color::Indexed(131),
                Color::Indexed(62),
                Color::Indexed(65),
                Color::Indexed(97),
                Color::Indexed(73),
                Color::Indexed(249),
                Color::Indexed(223),
                Color::Indexed(153),
                Color::Indexed(158),
                Color::Indexed(189),
                Color::Indexed(231),
                [
                    Color::Indexed(73),
                    Color::Indexed(131),
                    Color::Indexed(137),
                    Color::Indexed(103),
                    Color::Indexed(139),
                    Color::Indexed(107),
                ],
            ),
        };
        for (size, widths, before_t, after_t, starts) in [
            (
                SMALL,
                [40u16, 20, 9, 4, 2, 1],
                2_708u64,
                2_709u64,
                [13u16, 26, 41, 51, 61],
            ),
            (
                WIDE,
                [62u16, 31, 13, 6, 3, 1],
                2_726u64,
                2_727u64,
                [33u16, 46, 61, 71, 81],
            ),
        ] {
            let [x0, x1, x2, x3, x4] = starts;
            let prefix = [
                (claude_f, widths[0]),
                (deepseek_f, widths[1]),
                (glm_f, widths[2]),
                (qwen_f, widths[3]),
                (guest_f, widths[4]),
            ];
            let mut full = prefix.to_vec();
            full.push((gpt_f, widths[5]));
            let prefix_labels = [
                (x0, claude_i, "claude 52%"),
                (x1, deepseek_i, "deepseek 27%"),
                (x2, glm_i, "glm 12%"),
                (x3, qwen_i, "qwen 6%"),
            ];
            let mut full_labels = prefix_labels.to_vec();
            full_labels.push((x4, gpt_i, "gpt 0%"));
            let before = Moment {
                t: before_t,
                beat: 0,
            };
            let after = Moment {
                t: after_t,
                beat: 0,
            };
            check_poster_cells(size, before, &shares, &prefix, &prefix_labels);
            check_poster_cells(size, after, &shares, &full, &full_labels);
            let before_rows = buffer_rows(&draw_stage(
                &poster_with_shares(shares.clone()),
                size,
                before,
                false,
            ));
            let after_rows = buffer_rows(&draw_stage(
                &poster_with_shares(shares.clone()),
                size,
                after,
                false,
            ));
            let legend_row = usize::from(size.1) - 4;
            assert!(!before_rows[legend_row].contains("gpt 0%"));
            assert!(after_rows[legend_row].contains("gpt 0%"));
        }
        for (size, shares, cols, before_t, after_t, before_painted, percent, omitted, last_fill) in [
            (
                SMALL,
                &shares77,
                76u16,
                2_708u64,
                2_709u64,
                75u16,
                "f0 20%",
                "f76",
                guest_fills[3],
            ),
            (
                WIDE,
                &shares117,
                116u16,
                2_726u64,
                2_727u64,
                115u16,
                "f0 20%",
                "f116",
                guest_fills[1],
            ),
        ] {
            let before = Moment {
                t: before_t,
                beat: 0,
            };
            let after = Moment {
                t: after_t,
                beat: 0,
            };
            let empty = draw_stage(&poster_with_shares(Vec::new()), size, before, false);
            assert_eq!(
                cells_painted(&empty, size.1 - 3, &guest_fills),
                0,
                "{tier:?} {size:?}: background carries no share fill"
            );
            let frame_before = draw_stage(&poster_with_shares(shares.clone()), size, before, false);
            let frame_after = draw_stage(&poster_with_shares(shares.clone()), size, after, false);
            let strip_row = size.1 - 3;
            assert_eq!(
                cells_painted(&frame_before, strip_row, &guest_fills),
                usize::from(before_painted),
                "{tier:?} {size:?}: painted prefix before the right edge"
            );
            assert_eq!(
                cells_painted(&frame_after, strip_row, &guest_fills),
                usize::from(cols),
                "{tier:?} {size:?}: the strip fills the right edge"
            );
            assert_eq!(
                strip_runs(&frame_after, strip_row).len(),
                usize::from(cols),
                "{tier:?} {size:?}: each retained share takes one cell"
            );
            let last_col = size.0 - 3;
            assert_eq!(
                frame_before[(last_col, strip_row)],
                empty[(last_col, strip_row)],
                "{tier:?} {size:?}: right edge cell is unpainted before"
            );
            let last = &frame_after[(last_col, strip_row)];
            assert_eq!(
                (last.fg, last.bg),
                (last_fill, last_fill),
                "{tier:?} {size:?}: right edge cell takes the final share fill"
            );
            let before_rows = buffer_rows(&frame_before);
            let after_rows = buffer_rows(&frame_after);
            let legend_row = usize::from(size.1) - 4;
            for rows in [&before_rows, &after_rows] {
                assert!(
                    rows[legend_row].contains(percent),
                    "{tier:?} {size:?}: {percent}"
                );
                assert!(
                    !rows[legend_row].contains(omitted),
                    "{tier:?} {size:?}: {omitted}"
                );
            }
        }
    }
}

#[test]
fn the_poster_sets_its_type_apart_and_draws_the_sentence_in_letters() {
    use super::letters::Size;
    use super::poster::{Name, name_plans};
    let first = |name: &'static str, cols: i32| {
        name_plans(name, (cols - 6) * PX)
            .into_iter()
            .next()
            .expect("a name setting")
    };
    assert_eq!(
        first("THE NIGHT SHIFT", 120),
        Name {
            lead: Some(("THE", Size::Tight)),
            rest: ("NIGHT SHIFT", Size::Huge),
            width: 215,
        }
    );
    assert_eq!(
        first("THE NIGHT SHIFT", 80),
        Name {
            lead: None,
            rest: ("THE NIGHT SHIFT", Size::Display),
            width: 127,
        }
    );
    let _tier = TierSandbox::new(Tier::Compatible);
    let card = |persona: Option<Persona>| {
        Card::Poster(Poster {
            persona,
            tokens: None,
            prompts: None,
            streak: None,
            day: None,
            model: None,
            speed: None,
            folders: Vec::new(),
            shares: Vec::new(),
            families: Vec::new(),
            lines: vec![
                Sentence::default()
                    .say("2026", Tone::Gold)
                    .say(", in context.", Tone::Cream),
            ],
        })
    };
    let cream = scene::tone(Tone::Cream).color();
    let gold = scene::GOLD.color();
    let ink = |buf: &Buffer, rows: std::ops::Range<u16>, colour: Color| -> usize {
        let mut count = 0;
        for y in rows {
            for x in 2..buf.area.width - 2 {
                let cell = buf.cell((x, y)).expect("in the buffer");
                if cell.fg == colour || cell.bg == colour {
                    count += 1;
                }
            }
        }
        count
    };
    let wide = draw_stage(&card(Some(Persona::NightShift)), WIDE, SETTLED, false);
    assert!(
        !all_text(&wide).contains("2026, in context."),
        "the sentence stands in letters at 120x36"
    );
    assert!(
        ink(&wide, 1..6, cream) > 50,
        "the sentence's cream letters: {}",
        ink(&wide, 1..6, cream)
    );
    assert!(
        ink(&wide, 6..15, gold) > 200,
        "the huge name in gold: {}",
        ink(&wide, 6..15, gold)
    );
    assert!(
        ink(&wide, 6..15, cream) > 10,
        "THE in cream beside it: {}",
        ink(&wide, 6..15, cream)
    );
    let none = draw_stage(&card(None), WIDE, SETTLED, false);
    assert_eq!(ink(&none, 6..15, gold), 0, "no name without a type");
    assert_eq!(ink(&none, 6..15, cream), 0, "no name without a type");
    let small = draw_stage(&card(Some(Persona::NightShift)), SMALL, SETTLED, false);
    assert!(
        !all_text(&small).contains("2026, in context."),
        "the sentence stands in letters at 80x24 too"
    );
    assert!(
        ink(&small, 1..6, cream) > 50,
        "the 80x24 sentence's cream letters: {}",
        ink(&small, 1..6, cream)
    );
    assert!(
        ink(&small, 6..11, gold) > 20,
        "the whole name in one gold size at 80x24: {}",
        ink(&small, 6..11, gold)
    );
    assert_eq!(ink(&small, 6..11, cream), 0, "no split THE at 80x24");
}

#[test]
fn the_poster_names_up_to_three_folders_or_says_how_many_it_hides() {
    let names = ["tinyrender", "dotfiles", "homelab"];
    let hidden = [
        "a secret project",
        "two secret projects",
        "three secret projects",
    ];
    for size in [SMALL, WIDE] {
        for n in 0..=3usize {
            let card = poster_card(true, &names[..n]);
            let shown = lines_of(&draw_stage(&card, size, SETTLED, false));
            let secret = lines_of(&draw_stage(&card, size, SETTLED, true));
            let line = names[..n].join(" · ");
            assert_eq!(
                shown.contains(&line),
                n > 0,
                "{size:?}: {n} shown: {shown:?}"
            );
            for (count, words) in hidden.iter().enumerate() {
                assert_eq!(
                    secret.iter().any(|row| row == words),
                    count + 1 == n,
                    "{size:?}: {n} hidden: {words}: {secret:?}"
                );
            }
            assert!(
                names.iter().all(|name| !secret.join("\n").contains(name)),
                "{size:?}: a hidden folder shows nowhere"
            );
        }
    }
}

#[test]
fn the_poster_draws_a_figure_s_value_in_its_own_colour_letters() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let card = |tokens: Option<u64>| {
        Card::Poster(Poster {
            persona: None,
            tokens,
            prompts: None,
            streak: None,
            day: None,
            model: None,
            speed: None,
            folders: Vec::new(),
            shares: Vec::new(),
            families: Vec::new(),
            lines: vec![say("no figures here.")],
        })
    };
    let drawn = draw_stage(&card(Some(1_540_000_000)), WIDE, SETTLED, false);
    let blank = draw_stage(&card(None), WIDE, SETTLED, false);
    let gold = scene::tone(Tone::Gold).color();
    // The sheet's gilt frame shares the tier's gold index; inside it, gold
    // cells are the figure's drawn value.
    let inside = |buf: &Buffer| {
        let mut count = 0;
        for y in 1..buf.area.height - 1 {
            for x in 2..buf.area.width - 2 {
                let cell = buf.cell((x, y)).expect("in the buffer");
                if cell.fg == gold || cell.bg == gold {
                    count += 1;
                }
            }
        }
        count
    };
    assert!(
        inside(&drawn) > 8,
        "the tokens value stands in gold letters"
    );
    assert_eq!(inside(&blank), 0, "nothing gold without a figure");
    assert!(
        lines_of(&drawn).contains(&"tokens".to_owned()),
        "its label stands under it"
    );
    assert!(
        !all_text(&drawn).contains("1.54B"),
        "the value is drawn, not written"
    );
}

#[test]
fn a_poster_with_no_figure_no_share_and_no_folder_shows_its_sentence_and_no_label() {
    let bare = Card::Poster(Poster {
        persona: None,
        tokens: None,
        prompts: None,
        streak: None,
        day: None,
        model: None,
        speed: None,
        folders: Vec::new(),
        shares: Vec::new(),
        families: Vec::new(),
        lines: vec![
            Sentence::default()
                .say("2026", Tone::Gold)
                .say(", in context.", Tone::Cream),
        ],
    });
    for size in SIZES {
        let rows = lines_of(&draw_stage(&bare, size, SETTLED, false));
        // Its sentence stands in letters or in text; nothing else is written.
        assert!(
            rows.is_empty() || rows == ["2026, in context."],
            "{size:?}: {rows:?}"
        );
    }
}

#[test]
fn a_long_main_model_s_name_stands_in_smaller_letters_and_the_other_figures_keep_theirs() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let Card::Poster(mut poster) = poster_card(true, &[]) else {
        panic!("a poster")
    };
    let short = draw_stage(&Card::Poster(poster.clone()), WIDE, SETTLED, false);
    poster.model = Some(("deepseek v4 pro max".to_owned(), Family::DeepSeek));
    let long = draw_stage(&Card::Poster(poster), WIDE, SETTLED, false);
    // The left column is the same picture: its values still stand in letters.
    let left = |buf: &Buffer| -> Vec<String> {
        buffer_rows(buf)
            .iter()
            .map(|row| row.chars().take(40).collect())
            .collect()
    };
    assert_eq!(left(&long), left(&short));
    for label in POSTER_LABELS {
        assert!(
            lines_of(&long)
                .iter()
                .any(|row| row.starts_with(label) || row.ends_with(label)),
            "{label}"
        );
    }
    assert!(
        !all_text(&long).contains("1.54B"),
        "the tokens figure stays in letters, not in text"
    );
}

#[test]
fn the_poster_holds_each_family_s_share_of_the_year_s_tokens_most_first() {
    // 750 claude, 125 deepseek, 125 qwen: equals in name order.
    let cards = tell(
        &recap_with_tokens(1_000),
        Some(&base_prompts()),
        false,
        date(2026, 12, 20),
    );
    let poster = cards
        .iter()
        .find_map(|card| match card {
            Card::Poster(poster) => Some(poster),
            _ => None,
        })
        .expect("a poster");
    assert_eq!(
        poster.shares,
        [
            share("claude", Family::Claude, 750),
            share("deepseek", Family::DeepSeek, 125),
            share("qwen", Family::Qwen, 125),
        ]
    );
}

#[test]
fn a_name_drawn_wider_than_it_counts_shows_whole_on_the_poster_and_the_eras() {
    // Half-width katakana with voicing marks, a joined emoji and a combining
    // mark, each beside how the buffer lays it down: behind a sound mark and
    // a two-cell emoji it leaves a cell blank.
    let names = ["ｶﾞｶﾞ", "👩‍🚀", "nai\u{308}ve"];
    let drawn = "ｶﾞ ｶﾞ  · 👩‍🚀  · nai\u{308}ve";
    for size in [SMALL, WIDE] {
        let poster = lines_of(&draw_stage(
            &poster_card(true, &names),
            size,
            SETTLED,
            false,
        ));
        assert!(
            poster.iter().any(|row| row == drawn),
            "{size:?}: every folder whole: {poster:?}"
        );
        let wide = era("ｶﾞ", "ｶﾞｶﾞ 4.5", Family::Guest(0), &[1, 2, 3]);
        let rows = lines_of(&draw_stage(
            &eras_card(vec![wide, opus(&[4, 5])], false),
            size,
            SETTLED,
            false,
        ));
        assert!(
            rows.iter().any(|row| row.ends_with("ｶﾞ ｶﾞ  4.5")),
            "{size:?}: the model's name whole: {rows:?}"
        );
    }
}

// ── the goodbye ──────────────────────────────────────────────────────────────

/// The goodbye settled, `beat` ms after it came up.
fn goodbye_at(protip: bool, size: (u16, u16), beat: u64) -> Vec<String> {
    let now = Moment {
        t: Shot::SETTLED,
        beat,
    };
    lines_of(&draw_stage(&goodbye_card(protip), size, now, false))
}

#[test]
fn the_goodbye_shows_the_year_s_floppy_and_its_small_lines_in_normal_text() {
    for size in [SMALL, WIDE, (250, 67)] {
        for protip in [true, false] {
            let rows = goodbye_at(protip, size, 0);
            assert!(rows.contains(&"2026.ctx".to_owned()), "{size:?}: {rows:?}");
            assert!(
                rows.contains(&format!("⎿ {HARNESSES}")),
                "{size:?}: the harness note: {rows:?}"
            );
            let all = rows.join(" ");
            assert_eq!(
                all.contains(PROTIP),
                protip,
                "{size:?}: the protip only when due: {rows:?}"
            );
            assert!(
                !all.contains("to be compacted"),
                "{size:?}: its sentence stands in large letters: {rows:?}"
            );
        }
    }
    let wide = goodbye_at(true, WIDE, 0);
    assert!(
        wide.contains(&format!("⎿ {PROTIP}")),
        "one row at 120: {wide:?}"
    );
    let small = goodbye_at(true, SMALL, 0);
    let at = small
        .iter()
        .position(|row| row.starts_with("⎿ protip:"))
        .expect("the protip's first row");
    assert_eq!(
        format!("{} {}", small[at].trim_start_matches("⎿ "), small[at + 1]),
        PROTIP,
        "whole over two rows at 80: {small:?}"
    );
    // The mark is inked in the small lines' own colour, so it shows on every
    // terminal rather than sharing the cell's background.
    {
        let _tier = TierSandbox::new(Tier::Compatible);
        let ink = scene::MOONLIT.color();
        for size in [SMALL, WIDE, (250, 67)] {
            let buf = draw_stage(&goodbye_card(true), size, SETTLED, false);
            let marks: Vec<_> = buf
                .content
                .iter()
                .filter(|cell| cell.symbol() == "⎿")
                .collect();
            assert!(!marks.is_empty(), "{size:?}: the mark is on the card");
            for cell in marks {
                assert_eq!(cell.fg, ink, "{size:?}: the mark is inked");
                assert_ne!(cell.fg, cell.bg, "{size:?}: the mark shows");
            }
            // The sentence stands in large letters, not normal text.
            if size == SMALL || size == WIDE {
                assert!(!all_text(&buf).contains("to be compacted"));
                let cream = scene::tone(Tone::Cream).color();
                let gold = scene::tone(Tone::Gold).color();
                let band = if size == SMALL { 0..5 } else { 1..8 };
                let mut ink = 0;
                let mut golden = 0;
                for y in band {
                    for x in 4..size.0 - 4 {
                        let cell = buf.cell((x, y)).expect("in the buffer");
                        if cell.fg == cream || cell.bg == cream {
                            ink += 1;
                        }
                        if cell.fg == gold || cell.bg == gold {
                            golden += 1;
                        }
                    }
                }
                assert!(ink > 20, "{size:?}: the sentence's cream ink: {ink}");
                assert!(
                    golden > 20,
                    "{size:?}: `compacted` in the gold tone: {golden}"
                );
            }
        }
    }
}

#[test]
fn the_goodbye_s_thoughts_type_in_turn_and_hold_the_first_when_still() {
    let [big, someone, better] = Goodbye::LINES;
    let says = |rows: &[String], line: &str| {
        assert!(
            rows.iter()
                .all(|row| !row.contains("thank you for using clauth!")),
            "{rows:?}"
        );
        rows.iter().any(|row| row == line)
    };
    for size in [SMALL, WIDE] {
        // Still (reduced motion's beat): the first thought, whole.
        let still = goodbye_at(true, size, 0);
        assert!(
            says(&still, big) && !says(&still, someone) && !says(&still, better),
            "{size:?}: {still:?}"
        );
        let waiting = goodbye_at(true, size, 1_000);
        assert!(
            !says(&waiting, big) && !says(&waiting, someone) && !says(&waiting, better),
            "{size:?}: {waiting:?}"
        );
        // Typing starts 2 400 ms in at 80 ms a letter, holds 1 600 ms, erases
        // at 40 ms a letter and rests 480 ms: the first thought stands whole
        // from 4 480 through 6 159, the second through 12 639, the third
        // through 18 159, and the first again from 21 920.
        let first = goodbye_at(true, size, 4_580);
        assert!(
            says(&first, big) && !says(&first, someone) && !says(&first, better),
            "{size:?}: {first:?}"
        );
        let second = goodbye_at(true, size, 11_500);
        assert!(
            says(&second, someone) && !says(&second, big) && !says(&second, better),
            "{size:?}: {second:?}"
        );
        let third = goodbye_at(true, size, 17_000);
        assert!(
            says(&third, better) && !says(&third, big) && !says(&third, someone),
            "{size:?}: {third:?}"
        );
        let again = goodbye_at(true, size, 22_000);
        assert!(
            says(&again, big) && !says(&again, someone) && !says(&again, better),
            "{size:?}: {again:?}"
        );
    }
}

/// The goodbye's two small lines stand directly one under the other, with no
/// blank row between, at every size and in the plain form; the picture's ledge
/// ends on the row directly above them.
#[test]
fn the_goodbye_s_small_lines_follow_each_other_without_a_blank_row() {
    let _home = HomeSandbox::new();
    for size in SIZES.into_iter().chain([(200, 52)]) {
        let buf = draw_stage(&goodbye_card(true), size, SETTLED, false);
        let rows = buffer_rows(&buf);
        let first = rows
            .iter()
            .position(|row| row.contains("⎿ protip:"))
            .unwrap_or_else(|| panic!("{size:?}: the protip's first row: {rows:?}"));
        let last = rows
            .iter()
            .position(|row| row.contains("⎿ more harnesses"))
            .unwrap_or_else(|| panic!("{size:?}: the harness note: {rows:?}"));
        assert!(first < last, "{size:?}: {rows:?}");
        assert!(
            rows[first..=last].iter().all(|row| !row.trim().is_empty()),
            "{size:?}: a blank row parts the small lines: {rows:?}"
        );
        let joined = rows[first..=last]
            .iter()
            .map(|row| row.trim().trim_start_matches("⎿ "))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(joined, format!("{PROTIP} {HARNESSES}"), "{size:?}");
        assert_eq!(ledge_in(&buf), (first - 1) * 2, "{size:?}: the ledge");
    }
    let _colour = theme::ColourOffSandbox::new(true);
    for (w, h) in [(80u16, 24u16), (120, 36)] {
        let app = overlay_app(vec![goodbye_card(true)], 4_400, false);
        let rows = buffer_rows(&overlay_frame(&app, w, h));
        let first = rows
            .iter()
            .position(|row| row.trim_start().starts_with("protip:"))
            .unwrap_or_else(|| panic!("{w}x{h}: the protip: {rows:?}"));
        let last = rows
            .iter()
            .position(|row| row.contains("more harnesses"))
            .unwrap_or_else(|| panic!("{w}x{h}: the harness note: {rows:?}"));
        assert!(first < last, "{w}x{h}: {rows:?}");
        assert!(
            rows[first..=last].iter().all(|row| !row.trim().is_empty()),
            "{w}x{h}: a blank row parts the plain small lines: {rows:?}"
        );
        let joined = rows[first..=last]
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(joined, format!("{PROTIP} {HARNESSES}"), "{w}x{h}");
    }
}

// ── what each scene makes of its facts ───────────────────────────────────────

#[test]
fn a_floor_s_tenant_follows_its_era_s_family() {
    use super::eras::{Tenant, tenant};
    assert_eq!(tenant(Family::Claude), Tenant::Clawd);
    assert_eq!(tenant(Family::Haiku), Tenant::Clawd);
    assert_eq!(tenant(Family::DeepSeek), Tenant::Whale);
    for other in [
        Family::Glm,
        Family::Qwen,
        Family::Gpt,
        Family::Guest(0),
        Family::Guest(4),
    ] {
        assert_eq!(tenant(other), Tenant::Badge, "{other:?}");
    }
}

#[test]
fn the_house_keeps_the_four_longest_eras_in_the_order_they_came() {
    use super::eras::months_label;
    use crate::tui::wrapped::floors;
    // Eras of these many months each, from January on.
    let eras_of = |lengths: &[u32]| -> Vec<Era> {
        let mut month = 0;
        lengths
            .iter()
            .map(|months| {
                let run: Vec<u32> = (month + 1..=month + months).collect();
                month += months;
                opus(&run)
            })
            .collect()
    };
    let kept = |lengths: &[u32]| -> Vec<String> {
        floors(&eras_of(lengths))
            .iter()
            .map(|era| months_label(&era.months))
            .collect()
    };
    assert_eq!(kept(&[]), Vec::<String>::new());
    assert_eq!(kept(&[12]), ["jan - dec"]);
    assert_eq!(
        kept(&[3, 3, 3, 3]),
        ["jan - mar", "apr - jun", "jul - sep", "oct - dec"]
    );
    // The one-month era goes.
    assert_eq!(
        kept(&[2, 1, 3, 2, 4]),
        ["jan - feb", "apr - jun", "jul - aug", "sep - dec"]
    );
    // Of equals the earlier stay.
    assert_eq!(
        kept(&[2, 2, 2, 2, 2]),
        ["jan - feb", "mar - apr", "may - jun", "jul - aug"]
    );
    assert_eq!(
        kept(&[1, 3, 1, 3, 2, 2]),
        ["feb - apr", "jun - aug", "sep - oct", "nov - dec"]
    );
}

#[test]
fn an_era_s_months_read_from_its_first_to_its_last_or_as_the_one() {
    use super::eras::months_label;
    assert_eq!(months_label(&[1, 2, 3]), "jan - mar");
    assert_eq!(months_label(&[5]), "may");
    assert_eq!(months_label(&[11, 12]), "nov - dec");
    assert_eq!(months_label(&[1, 2, 4]), "jan - apr");
    assert_eq!(months_label(&[]), "");
    assert_eq!(months_label(&[0]), "");
    assert_eq!(months_label(&[13]), "");
}

#[test]
fn the_bill_s_amounts_read_in_whole_dollars_and_its_cost_to_the_cent() {
    use super::bill::{amount_text, tag_text, total_text};
    assert_eq!(amount_text(0), "$0");
    assert_eq!(amount_text(640), "$640");
    assert_eq!(amount_text(1_790), "$1,790");
    assert_eq!(amount_text(1_000_000), "$1,000,000");
    assert_eq!(tag_text(0, 640), "1  $640");
    assert_eq!(tag_text(2, 4_200), "3  $4,200");
    assert_eq!(total_text(5), "$0.05");
    assert_eq!(total_text(100), "$1.00");
    assert_eq!(total_text(179_042), "$1,790.42");
    assert_eq!(total_text(123_456_789), "$1,234,567.89");
}

#[test]
fn the_bill_s_count_only_rises_and_never_passes_the_cost() {
    use super::bill::counted;
    for cents in [100u64, 179_042, 99_999_999, 123_456_789_012] {
        // The count runs for a second from its start.
        assert_eq!(counted(cents, 0), 0, "{cents}");
        assert_eq!(counted(cents, Bill::COUNT_MS), cents, "{cents}");
        assert_eq!(counted(cents, Shot::SETTLED), cents, "{cents}");
        let mut last = 0;
        for t in 0..=1_700u64 {
            let shown = counted(cents, t);
            assert!(
                shown <= cents,
                "{cents}: {shown} at {t} ms is past the cost"
            );
            assert!(shown >= last, "{cents}: {shown} at {t} ms fell from {last}");
            last = shown;
        }
        assert!(
            (1..Bill::COUNT_MS).any(|t| (1..cents).contains(&counted(cents, t))),
            "{cents}: it passes through amounts on its way"
        );
    }
}

#[test]
fn the_host_s_answer_follows_the_guess() {
    use super::bill::words_of;
    let Card::Bill(bill) = bill_card(false) else {
        panic!("a bill")
    };
    let line = |picked| words_of(bill.said(picked), false);
    assert_eq!(line(Some(1)), "you know yourself.");
    assert_eq!(line(Some(0)), "not even close. cute though.");
    assert_eq!(line(Some(2)), "not even close. cute though.");
    assert_eq!(line(None), "no guess? fine. here it is:");
}

#[test]
fn the_bill_s_answer_words_land_one_by_one_and_the_reveal_waits_for_the_last() {
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Full);
    let Card::Bill(bill) = bill_card(true) else {
        panic!("a bill")
    };
    // `you know yourself.` starts at 1 260: you(3) 112, know(4) 126,
    // yourself.(9) last; it settles at 1 738. Its note starts 200 ms later
    // at 1 938 and is whole at 2 178, and the reveal stands 340 ms more.
    // Without a guess the sentence lands from the ticket's landing at 260:
    // no(2) 100, guess?(6) 154 + 560, fine.(5) 140 + 560, here(4) 126,
    // it(2) 100, is:(3) last and settled at 2 240; the total counts from then
    // to 3 240, the note starts at 3 440 and the reveal ends at 4 020.
    assert_eq!(
        bill.answer_landing(Some(1), false).starts,
        vec![vec![1_260, 1_372, 1_498]]
    );
    assert_eq!(bill.count_from(Some(1), false), 260);
    assert_eq!(bill.small_start(Some(1), false), 1_938);
    assert_eq!(bill.reveal_ms(Some(1), false), 2_518);
    assert_eq!(
        bill.answer_landing(None, false).starts,
        vec![vec![260, 360, 1_074, 1_774, 1_900, 2_000]]
    );
    assert_eq!(bill.count_from(None, false), 2_240);
    assert_eq!(bill.small_start(None, false), 3_440);
    assert_eq!(bill.reveal_ms(None, false), 4_020);

    let mut app = on_the_bill(true);
    press(&mut app, KeyCode::Char('2'));
    let start = app.anim_phase_ms.expect("a clock");
    let frame = |app: &mut App, since: u64| {
        app.anim_phase_ms = Some(start + since);
        overlay_frame(app, 80, 24)
    };
    // Every answer glyph is a label over the ticket paper, so its cells stand
    // in a colour other than their background; the total and tag are constant
    // from the count's end on.
    let marked = |buf: &Buffer| {
        buf.content
            .iter()
            .filter(|cell| cell.symbol() != " " && cell.fg != cell.bg)
            .count()
    };
    let before = frame(&mut app, 1_260);
    let first = frame(&mut app, 1_260 + 30);
    let middle = frame(&mut app, 1_372 + 30);
    let last = frame(&mut app, 1_498 + 30);
    let words_done = frame(&mut app, 1_938);
    let settled = frame(&mut app, 2_518);
    assert!(marked(&first) > marked(&before), "the first word has begun");
    assert!(marked(&middle) > marked(&first), "the second word lands");
    assert!(marked(&last) > marked(&middle), "the last word lands");
    assert_eq!(marked(&words_done), marked(&last), "no more words");
    assert_ne!(settled, words_done, "the note comes in after the answer");
    // A key landing the reveal shows the same settled picture.
    let mut skipped = on_the_bill(true);
    press(&mut skipped, KeyCode::Char('2'));
    press(&mut skipped, KeyCode::Enter);
    skipped.anim_phase_ms = Some(start + 10);
    assert_eq!(overlay_frame(&skipped, 80, 24), settled);
}

/// Where `needle` stands in `buf`, as cell row and column.
fn place_in(buf: &Buffer, needle: &str) -> Option<(i32, i32)> {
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

/// The bill's note waits 200 ms after the answer's last word settles, fades
/// in whole over 240 ms without moving, shows whole at its start at 256
/// colours, and the reveal lasts until it stands. A bill with no note keeps
/// its reveal's length.
#[test]
fn the_bill_s_note_waits_for_its_answer_and_fades_in_whole() {
    const NOTE: &str = "at least... 2 of us don't have a price";
    let _home = HomeSandbox::new();
    let _tier = TierSandbox::new(Tier::Full);
    let Card::Bill(bill) = bill_card(true) else {
        panic!("a bill")
    };
    assert_eq!(bill.small_start(Some(1), false), 1_938);
    assert_eq!(bill.small_start(None, false), 3_440);
    assert!(
        bill.reveal_ms(Some(1), false) > 2_178,
        "the reveal lasts until the note stands whole"
    );
    let Card::Bill(plain) = bill_card(false) else {
        panic!("a bill")
    };
    assert_eq!(plain.reveal_ms(Some(1), false), 2_078);
    assert_eq!(plain.reveal_ms(None, false), 3_580);
    let glyphs: Vec<(usize, char)> = NOTE
        .chars()
        .enumerate()
        .filter(|(_, ch)| *ch != ' ')
        .collect();
    for size in [(80u16, 24u16), (120, 36)] {
        let mut app = on_the_bill(true);
        press(&mut app, KeyCode::Char('2'));
        let start = app.anim_phase_ms.expect("a clock");
        let frame = |app: &mut App, since: u64| {
            app.anim_phase_ms = Some(start + since);
            overlay_frame(app, size.0, size.1)
        };
        for at in [1_738u64, 1_937, 1_938] {
            let buf = frame(&mut app, at);
            assert_eq!(
                place_in(&buf, NOTE),
                None,
                "{size:?}: the note shows at {at} ms"
            );
        }
        let whole = frame(&mut app, 2_178);
        let (row, col) = place_in(&whole, NOTE).expect("the note stands whole");
        for (since, alpha) in [(33u64, 0.256_093_75), (120, 0.75)] {
            let buf = frame(&mut app, 1_938 + since);
            assert_eq!(
                place_in(&buf, NOTE),
                Some((row, col)),
                "{size:?}: the note moves at +{since} ms"
            );
            for (at, ch) in &glyphs {
                let cell = &buf[(
                    u16::try_from(col + i32::try_from(*at).unwrap()).unwrap(),
                    u16::try_from(row).unwrap(),
                )];
                assert_eq!(cell.symbol(), ch.to_string(), "{size:?}: +{since} at {at}");
                assert_eq!(
                    cell.fg,
                    scene::TICKET.mix(scene::TICKET_NOTE, alpha).color(),
                    "{size:?}: +{since} at {at}"
                );
                assert_eq!(
                    cell.bg,
                    scene::TICKET.color(),
                    "{size:?}: +{since} at {at}: paper"
                );
                assert!(
                    cell.modifier.contains(Modifier::BOLD),
                    "{size:?}: +{since} at {at}: bold as before"
                );
            }
        }
        assert_eq!(
            frame(&mut app, 2_518),
            whole,
            "{size:?}: the reveal ends on the settled note"
        );
    }
    // At 256 colours a word cannot fade: the note is whole at its start.
    {
        let _tier = TierSandbox::new(Tier::Compatible);
        for size in [(80u16, 24u16), (120, 36)] {
            let mut app = on_the_bill(true);
            press(&mut app, KeyCode::Char('2'));
            let start = app.anim_phase_ms.expect("a clock");
            app.anim_phase_ms = Some(start + 1_937);
            assert_eq!(
                place_in(&overlay_frame(&app, size.0, size.1), NOTE),
                None,
                "{size:?}: before its start"
            );
            app.anim_phase_ms = Some(start + 1_938);
            let buf = overlay_frame(&app, size.0, size.1);
            let (row, col) = place_in(&buf, NOTE).expect("whole at its start at 256 colours");
            for (at, ch) in &glyphs {
                let cell = &buf[(
                    u16::try_from(col + i32::try_from(*at).unwrap()).unwrap(),
                    u16::try_from(row).unwrap(),
                )];
                assert_eq!(cell.symbol(), ch.to_string(), "{size:?}: at {at}");
                assert_eq!(
                    cell.fg,
                    scene::TICKET_NOTE.color(),
                    "{size:?}: 256 colours at {at}"
                );
                assert_eq!(cell.bg, scene::TICKET.color());
            }
        }
    }
}

/// The bill on a stage of `size`, `t` ms into answering with `picked`.
fn bill_at(size: (u16, u16), picked: Option<usize>, t: u64) -> Buffer {
    let card = bill_card(true);
    let mut stage = Stage::new(
        size.0,
        size.1,
        Moment {
            t: Shot::SETTLED,
            beat: 0,
        },
        false,
    );
    stage.reveal = Some(Reveal { picked, t });
    stage::draw(&card, &mut stage).expect("the bill draws");
    let mut buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, size.0, size.1));
    let area = buf.area;
    stage.canvas.show(&mut buf, area);
    buf
}

/// Whether `cell` is drawn in a colour `wants` accepts, as the terminal shows
/// it.
fn has_colour(cell: &ratatui::buffer::Cell, wants: impl Fn([i32; 3]) -> bool) -> bool {
    [cell.fg, cell.bg].into_iter().any(|colour| match colour {
        Color::Rgb(..) | Color::Indexed(16..=255) => wants(rgb(colour)),
        _ => false,
    })
}

/// Whether a colour is the answer's dark ink: the 256 colours' shade of the
/// total's red is as dark, and red.
fn is_answer_ink([r, g, b]: [i32; 3]) -> bool {
    r - b < 40 && (22..=70).contains(&((299 * r + 587 * g + 114 * b) / 1000))
}

/// The first row of the total's red ink and of the answer's dark ink on the
/// ticket, down from the ticket's top.
fn bill_ink_rows(buf: &Buffer) -> (u16, u16) {
    let (width, height) = (buf.area.width, buf.area.height);
    let (left, right) = (20, width - 4);
    let ticket_top = (0..height)
        .find(|&y| {
            (0..width).any(|x| {
                let cell = &buf[(x, y)];
                cell.fg == scene::TICKET.color() || cell.bg == scene::TICKET.color()
            })
        })
        .expect("the ticket paper");
    let (mut total, mut answer) = (None, None);
    for y in (ticket_top + 1)..height {
        for x in left..right {
            let cell = &buf[(x, y)];
            if has_colour(cell, |[r, _, b]| r - b > 90 && r > 120) {
                total.get_or_insert(y);
            }
            if has_colour(cell, is_answer_ink) {
                answer.get_or_insert(y);
            }
        }
    }
    (
        total.expect("the total's ink"),
        answer.expect("the answer's ink"),
    )
}

/// The revealed bill reads from top to bottom in the order it is said, at both
/// sizes and in both tiers: a guess answers under the total, and no guess
/// above it. Without a guess the total waits for `is:` to settle before it
/// starts to count.
#[test]
fn the_revealed_bill_lays_its_lines_out_in_the_order_it_is_said() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            for picked in [Some(1), Some(0)] {
                let (total, answer) = bill_ink_rows(&bill_at(size, picked, Shot::SETTLED));
                assert!(
                    total < answer,
                    "{tier:?} {size:?} {picked:?}: total {total} answer {answer}"
                );
            }
            let (total, answer) = bill_ink_rows(&bill_at(size, None, Shot::SETTLED));
            assert!(
                answer < total,
                "{tier:?} {size:?} no guess: answer {answer} total {total}"
            );
            // The total waits for `is:` to settle at 2 240: it still reads
            // $0.00 there and has begun to rise a millisecond later, while the
            // last word is still landing before it.
            let before = bill_at(size, None, 2_240);
            assert!(bill_ink_rows(&before).0 > answer, "{tier:?} {size:?}");
            // Among the 256 a word is whole the moment it starts, at 2 000.
            let landing = if tier == Tier::Full { 2_220 } else { 1_999 };
            assert_ne!(
                bill_at(size, None, landing),
                before,
                "{tier:?} {size:?}: the last word is still landing"
            );
            assert_ne!(
                bill_at(size, None, 2_241),
                before,
                "{tier:?} {size:?}: the count starts once `is:` settles"
            );
            // A guess's answer has no ink until its count ends at 1 260 and
            // has begun to darken 160 ms later.
            let settled = bill_at(size, Some(1), Shot::SETTLED);
            let (_, answer_row) = bill_ink_rows(&settled);
            let ink_on = |buf: &Buffer| {
                (answer_row..answer_row + 2)
                    .any(|y| (20..size.0 - 4).any(|x| has_colour(&buf[(x, y)], is_answer_ink)))
            };
            assert!(
                !ink_on(&bill_at(size, Some(1), 1_259)),
                "{tier:?} {size:?}: the answer ink stands before its time"
            );
            assert!(
                ink_on(&bill_at(size, Some(1), 1_420)),
                "{tier:?} {size:?}: the answer begins"
            );
        }
    }
}

#[test]
fn the_poster_lists_only_the_figures_the_year_has() {
    use super::poster::figures;
    let pairs = |card: &Card| -> [Vec<(String, &'static str)>; 2] {
        let Card::Poster(poster) = card else {
            panic!("a poster")
        };
        figures(poster).map(|column| {
            column
                .into_iter()
                .map(|figure| (figure.value, figure.label))
                .collect()
        })
    };
    let own = |value: &str, label: &'static str| (value.to_owned(), label);
    assert_eq!(
        pairs(&poster_card(true, &[])),
        [
            vec![
                own("1.54B", "tokens"),
                own("41 days", "in a row"),
                own("9,214", "prompts")
            ],
            vec![
                own("517 tok/s", "peak speed"),
                own("opus 5.5", "main model"),
                own("aug 13", "that one day")
            ],
        ]
    );
    assert_eq!(
        pairs(&poster_card(false, &[])),
        [
            vec![own("1.54B", "tokens")],
            vec![own("opus 5.5", "main model")]
        ]
    );
}

#[test]
fn the_poster_s_folders_read_as_names_or_as_a_count_of_secret_projects() {
    use super::poster::folders_line;
    let names: Vec<String> = ["a", "b", "c"].map(str::to_owned).to_vec();
    let line = |n: usize, hide| folders_line(&names[..n], hide);
    assert_eq!(line(0, false), None);
    assert_eq!(line(1, false).as_deref(), Some("a"));
    assert_eq!(line(2, false).as_deref(), Some("a · b"));
    assert_eq!(line(3, false).as_deref(), Some("a · b · c"));
    assert_eq!(line(0, true), None);
    assert_eq!(line(1, true).as_deref(), Some("a secret project"));
    assert_eq!(line(2, true).as_deref(), Some("two secret projects"));
    assert_eq!(line(3, true).as_deref(), Some("three secret projects"));
}

#[test]
fn each_share_reads_its_family_and_whole_percent_and_takes_its_part_of_the_bar() {
    use super::poster::{share_cols, share_labels};
    let Card::Poster(poster) = poster_card(true, &[]) else {
        panic!("a poster")
    };
    assert_eq!(
        share_labels(&poster.shares),
        ["claude 52%", "deepseek 27%", "glm 12%", "qwen 6%", "gpt 3%"]
    );
    // 76 columns by tokens, rounded down, come to 39, 20, 9, 4 and 2: the two
    // left over go to the largest.
    assert_eq!(share_cols(&poster.shares, 76), [41, 20, 9, 4, 2]);
    // A share too small for a column still gets one.
    let lopsided = [
        share("claude", Family::Claude, 1_000),
        share("glm", Family::Glm, 1),
    ];
    assert_eq!(share_cols(&lopsided, 10), [9, 1]);
    assert_eq!(share_labels(&lopsided), ["claude 100%", "glm 0%"]);
    assert_eq!(share_cols(&[], 10), Vec::<i32>::new());
    assert_eq!(share_labels(&[]), Vec::<String>::new());
}

#[test]
fn the_thoughts_type_holds_and_erases_each_line_then_start_over() {
    use super::goodbye::bubble;
    let [big, someone, better] = Goodbye::LINES;
    assert_eq!(bubble(0), big, "standing still it holds the first thought");
    assert_eq!(bubble(1), "");
    assert_eq!(bubble(2_399), "");
    // A letter every 80 ms from 2 400 ms on: 27 of them by 4 480.
    assert_eq!(bubble(2_400), "b");
    assert_eq!(bubble(2_479), "b");
    assert_eq!(bubble(2_480), "bi");
    assert_eq!(bubble(4_479), "big things are coming (> ▮");
    assert_eq!(bubble(4_480), big);
    // Held 1 600 ms to 6 160, then a letter less every 40 ms.
    assert_eq!(bubble(6_159), big);
    assert_eq!(bubble(6_160), "big things are coming (> ▮");
    assert_eq!(bubble(7_159), "bi");
    assert_eq!(bubble(7_160), "b");
    assert_eq!(bubble(7_239), "");
    assert_eq!(bubble(7_240), "");
    // 480 ms of rest, then the second thought types `someth`, stands 700 ms,
    // loses its last two letters, waits 300 ms on `some`, and goes on to its
    // whole line, whole from 10 960 through 12 639.
    assert_eq!(bubble(7_719), "");
    assert_eq!(bubble(7_720), "s");
    assert_eq!(bubble(7_800), "so");
    assert_eq!(bubble(8_119), "somet");
    assert_eq!(bubble(8_120), "someth");
    assert_eq!(bubble(8_899), "someth");
    assert_eq!(bubble(8_900), "somet");
    assert_eq!(bubble(8_939), "somet");
    assert_eq!(bubble(8_940), "some");
    assert_eq!(bubble(8_979), "some");
    assert_eq!(bubble(8_980), "some");
    assert_eq!(bubble(9_280), "someo");
    assert_eq!(bubble(9_360), "someon");
    assert_eq!(bubble(10_959), "someone's on his way (¬‿¬");
    assert_eq!(bubble(10_960), someone);
    assert_eq!(bubble(12_639), someone);
    assert_eq!(bubble(12_640), "someone's on his way (¬‿¬");
    assert_eq!(bubble(13_679), "");
    // Then the third thought, whole from 16 480 through 18 159.
    assert_eq!(bubble(14_160), "i");
    assert_eq!(bubble(16_479), "it only gets better from here");
    assert_eq!(bubble(16_480), better);
    assert_eq!(bubble(18_159), better);
    assert_eq!(bubble(18_160), "it only gets better from here");
    assert_eq!(bubble(19_359), "");
    // A round is 17 440 ms: the first thought again from 19 840.
    assert_eq!(bubble(19_839), "");
    assert_eq!(bubble(19_840), "b");
    assert_eq!(bubble(21_920), big);
    for beat in (1..80_000u64).step_by(7) {
        let typed = bubble(beat);
        assert!(
            big.starts_with(typed)
                || someone.starts_with(typed)
                || better.starts_with(typed)
                || "someth".starts_with(typed),
            "{beat} ms: {typed:?} is part of no thought"
        );
    }
}

// ── the glow and the thought cloud on the goodbye ───────────────────────────

/// The colour of one pixel of a finished frame, four to a cell; `None` under
/// a letter.
fn pixel(buf: &Buffer, x: usize, y: usize) -> Option<Color> {
    let at = |v: usize| u16::try_from(v / 2).expect("a cell");
    let cell = buf.cell((at(x), at(y)))?;
    let inked = match cell.symbol() {
        " " => 0,
        "▘" => 1,
        "▝" => 2,
        "▀" => 3,
        "▖" => 4,
        "▌" => 5,
        "▞" => 6,
        "▛" => 7,
        _ => return None,
    };
    let corner = y % 2 * 2 + x % 2;
    Some(if (inked >> corner) & 1 == 1 {
        cell.fg
    } else {
        cell.bg
    })
}

/// Its red, green and blue as a terminal shows them.
fn rgb(colour: Color) -> [i32; 3] {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    match colour {
        Color::Rgb(r, g, b) => [r, g, b].map(i32::from),
        Color::Indexed(gray @ 232..) => [8 + 10 * (i32::from(gray) - 232); 3],
        Color::Indexed(cube @ 16..) => {
            let at = usize::from(cube - 16);
            [at / 36, at / 6 % 6, at % 6].map(|level| LEVELS[level])
        }
        other => panic!("{other} is no colour of a scene"),
    }
}

/// The squared distance between two colours as a terminal shows them.
fn apart(a: Color, b: Color) -> i32 {
    let (a, b) = (rgb(a), rgb(b));
    (0..3).map(|i| (a[i] - b[i]).pow(2)).sum()
}

fn light(colour: Color) -> i32 {
    let [r, g, b] = rgb(colour);
    (299 * r + 587 * g + 114 * b) / 1000
}

/// The goodbye on a stage of `size` once it has come up, `beat` ms into it.
fn evening(size: (u16, u16), protip: bool, beat: u64) -> Buffer {
    let t = Shot::SETTLED;
    draw_stage(&goodbye_card(protip), size, Moment { t, beat }, false)
}

/// Before the mascot's first step round, and after the last light: a sunset
/// and a night with the strand at rest.
const SUNSET: u64 = 4_800;
const NIGHT: u64 = 21_700;

/// The first pixel row of the ledge in a frame at sunset.
fn ledge_in(buf: &Buffer) -> usize {
    let strip = Some(scene::GROUND_STRIP.color());
    (0..usize::from(buf.area.height) * 2)
        .find(|y| pixel(buf, 0, *y) == strip)
        .expect("the ledge")
}

/// The left, bottom and right pixel `colour` shows on from pixel row `top`
/// down, and on how many.
fn extent_from(buf: &Buffer, colour: Color, top: usize) -> Option<(usize, usize, usize, usize)> {
    let area = buf.area;
    let (wide, tall) = (usize::from(area.width) * 2, usize::from(area.height) * 2);
    let shown: Vec<_> = (top..tall)
        .flat_map(|y| (0..wide).map(move |x| (x, y)))
        .filter(|(x, y)| pixel(buf, *x, *y) == Some(colour))
        .collect();
    let across = shown.iter().map(|(x, _)| *x);
    Some((
        across.clone().min()?,
        shown.last()?.1,
        across.max()?,
        shown.len(),
    ))
}

/// The left, bottom and right pixel `colour` shows on, and on how many.
fn extent(buf: &Buffer, colour: Color) -> Option<(usize, usize, usize, usize)> {
    extent_from(buf, colour, 0)
}

/// The rest of the scene keeps its own places beside the thought cloud.
#[test]
fn the_mascot_the_floppy_and_the_light_keep_their_places() {
    let skin = scene::family(Family::Claude);
    let [body, ..] = scene::FLOPPY;
    for (size, protip, extents, light) in [
        (
            SMALL,
            true,
            [(6, 28, 43, 126), (63, 27, 88, 53), (58, 32, 93, 94)],
            [
                (24, 15, (255, 255, 247)),
                (49, 16, (54, 44, 77)),
                (52, 9, (84, 48, 84)),
            ],
        ),
        (
            SMALL,
            false,
            [(6, 32, 43, 126), (63, 31, 88, 53), (58, 36, 93, 94)],
            [
                (24, 17, (255, 255, 247)),
                (49, 18, (54, 44, 77)),
                (52, 11, (101, 60, 92)),
            ],
        ),
        (
            WIDE,
            true,
            [(7, 51, 63, 282), (95, 53, 134, 303), (90, 58, 139, 126)],
            [
                (36, 27, (255, 255, 247)),
                (74, 28, (63, 51, 80)),
                (78, 21, (144, 89, 113)),
            ],
        ),
        (
            WIDE,
            false,
            [(7, 53, 63, 282), (95, 55, 134, 303), (90, 60, 139, 126)],
            [
                (36, 29, (255, 255, 248)),
                (74, 30, (58, 47, 78)),
                (78, 23, (160, 100, 120)),
            ],
        ),
    ] {
        let buf = evening(size, protip, SUNSET);
        let title = title_box(&goodbye_card(protip), size, false);
        // The disk's gold alone: strictly below the title's rows.
        let below = usize::from(title.3 + 1) * 2;
        assert_eq!(
            [
                extent(&buf, skin.color()),
                extent(&buf, body.color()),
                extent_from(&buf, scene::GOLD.color(), below),
            ],
            extents.map(Some),
            "{size:?}, protip {protip}: the mascot, the floppy, its gold"
        );
        for (x, y, (r, g, b)) in light {
            assert_eq!(
                buf[(x, y)].bg,
                Color::Rgb(r, g, b),
                "{size:?}, protip {protip}: the light at {x}, {y}"
            );
        }
    }
}

#[test]
fn a_resize_across_sizes_and_back_shows_what_a_fresh_start_shows() {
    let _home = HomeSandbox::new();
    // The sunset, the notice, the middle of the sunset and the night.
    for at in [4_400, 5_700, 12_000, 21_000] {
        let start = || overlay_app(vec![goodbye_card(true)], at, false);
        let resized = start();
        let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let mut shown = Vec::new();
        for (w, h) in [
            (120, 36),
            (80, 24),
            (120, 34),
            (120, 35),
            (160, 48),
            (120, 36),
        ] {
            term.backend_mut().resize(w, h);
            term.autoresize().unwrap();
            term.draw(|frame| crate::tui::render::draw(frame, &resized))
                .unwrap();
            let buf = term.backend().buffer();
            assert_eq!(*buf, overlay_frame(&start(), w, h), "{at} ms, {w}x{h}");
            shown.push(buf.clone());
        }
        assert_eq!(shown.first(), shown.last(), "{at} ms: back again");
    }
}

#[test]
fn a_skipped_entrance_shows_the_whole_first_thought_and_the_sunset_at_once() {
    let _home = HomeSandbox::new();
    let first = Goodbye::LINES[0];
    for size in [SMALL, WIDE] {
        let mut app = overlay_app(vec![goodbye_card(true)], 100, false);
        press(&mut app, KeyCode::Enter);
        let buf = overlay_frame(&app, size.0, size.1 + 3);
        let text = all_text(&buf);
        assert!(
            text.contains(first),
            "{size:?}: the first thought whole: {text:?}"
        );
        assert!(faces_us(&buf), "{size:?}: the mascot waves");
        let ledge = ledge_in(&evening(size, true, 0));
        // The overlay holds two rows over the stage: four pixel rows.
        assert_eq!(
            pixel(&buf, 4, ledge + 4),
            Some(scene::GROUND_STRIP.color()),
            "{size:?}: the sun still stands at the sunset"
        );
    }
}

#[test]
fn a_stage_without_room_for_the_scene_says_the_card_in_words() {
    for size in [SMALL, WIDE] {
        let mut card = goodbye_card(true);
        // One small line more each time: the scene is whole on the card, or
        // the card has no scene.
        let mut drawn = 0;
        loop {
            let mut stage = Stage::new(size.0, size.1, SETTLED, false);
            if stage::draw(&card, &mut stage).is_none() {
                break;
            }
            if drawn == 0 {
                let buf = draw_stage(&card, size, SETTLED, false);
                assert!(
                    extent(&buf, scene::THOUGHT.color()).is_some(),
                    "{size:?}: the cloud is on the scene"
                );
            }
            drawn += 1;
            let Card::Goodbye(goodbye) = &mut card else {
                panic!("the goodbye")
            };
            goodbye.small.push(say("one more line."));
        }
        assert!((1..12).contains(&drawn), "{size:?}: {drawn}");
    }
}

// ── the glow and the thought cloud: their parts ──────────────────────────────

/// The cells drawn in `colour` on one side or the other: left, right, top
/// and bottom.
fn colour_cells(buf: &Buffer, colour: Color) -> Option<(u16, u16, u16, u16)> {
    let mut found: Option<(u16, u16, u16, u16)> = None;
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if cell.fg != colour && cell.bg != colour {
                continue;
            }
            found = Some(match found {
                None => (x, x, y, y),
                Some((l, r, t, b)) => (l.min(x), r.max(x), t.min(y), b.max(y)),
            });
        }
    }
    found
}

/// Where the goodbye's title lies on a card of `size`, in cells: left, right,
/// top and bottom over both words, its cream and its gold. It is laid out as
/// the card lays it out and drawn alone at 256 colours, where the large
/// letters take each tone whole instead of a shade split across a cell.
fn title_box(card: &Card, size: (u16, u16), hide: bool) -> (u16, u16, u16, u16) {
    let Card::Goodbye(goodbye) = card else {
        panic!("the goodbye card");
    };
    let stage = Stage::new(size.0, size.1, SETTLED, hide);
    let said = super::goodbye::title(goodbye, &stage).expect("the title");
    let delivery = Delivery::of(&goodbye.lines, hide);
    let _tier = TierSandbox::new(Tier::Compatible);
    let mut canvas = Canvas::new(size.0, size.1);
    said.draw(&mut canvas, &delivery, Shot::SETTLED);
    let area = Rect::new(0, 0, size.0, size.1);
    let mut buf = Buffer::empty(area);
    canvas.show(&mut buf, area);
    let cream = colour_cells(&buf, scene::tone(Tone::Cream).color()).expect("the title's cream");
    let gold = colour_cells(&buf, scene::tone(Tone::Gold).color()).expect("the title's gold");
    (
        cream.0.min(gold.0),
        cream.1.max(gold.1),
        cream.2.min(gold.2),
        cream.3.max(gold.3),
    )
}

/// When the glow, the disk and the title are all up and no puff is yet.
const BEFORE_THE_PUFFS: u64 = 1_110;

/// The goodbye just before its puffs and its cloud come up.
fn unthinking(size: (u16, u16), beat: u64) -> Buffer {
    let t = BEFORE_THE_PUFFS;
    draw_stage(&goodbye_card(true), size, Moment { t, beat }, false)
}

/// The cloud and its puffs, each as its pixels, the largest first: whatever
/// stands on the card once it has come up and does not just before.
fn thinking(size: (u16, u16), beat: u64) -> Vec<Vec<(usize, usize)>> {
    let (then, now) = (unthinking(size, beat), evening(size, true, beat));
    let (wide, tall) = (usize::from(size.0) * 2, usize::from(size.1) * 2);
    let mut left: std::collections::BTreeSet<_> = (0..tall)
        .flat_map(|y| (0..wide).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&then, x, y) != pixel(&now, x, y))
        .collect();
    let mut blobs = Vec::new();
    while let Some(first) = left.pop_first() {
        let (mut blob, mut stack) = (Vec::new(), vec![first]);
        while let Some((x, y)) = stack.pop() {
            blob.push((x, y));
            let beside = [
                (x + 1, y),
                (x.wrapping_sub(1), y),
                (x, y + 1),
                (x, y.wrapping_sub(1)),
            ];
            stack.extend(beside.into_iter().filter(|at| left.remove(at)));
        }
        blobs.push(blob);
    }
    blobs.sort_by_key(|blob| std::cmp::Reverse(blob.len()));
    blobs
}

/// The middle of a blob, in pixels.
fn middle_of(blob: &[(usize, usize)]) -> (usize, usize) {
    let sums = blob.iter().fold((0, 0), |(x, y), at| (x + at.0, y + at.1));
    (sums.0 / blob.len(), sums.1 / blob.len())
}

/// The box of a pixel blob, in cells: left, right, top, bottom.
fn pixel_box(blob: &[(usize, usize)]) -> (u16, u16, u16, u16) {
    let (mut l, mut r, mut t, mut b) = (usize::MAX, 0, usize::MAX, 0);
    for &(x, y) in blob {
        l = l.min(x);
        r = r.max(x);
        t = t.min(y);
        b = b.max(y);
    }
    let cell = |v: usize| u16::try_from(v / 2).unwrap_or(u16::MAX);
    (cell(l), cell(r), cell(t), cell(b))
}

fn apart_boxes(a: (u16, u16, u16, u16), b: (u16, u16, u16, u16)) -> bool {
    a.1 < b.0 || b.1 < a.0 || a.3 < b.2 || b.3 < a.2
}

fn edge_cell(buf: &Buffer, row: u16) -> [i32; 3] {
    rgb(buf[(buf.area.width - 1, row)].bg)
}

/// The cell row the glow is brightest on at the right edge, over the ridge.
fn glow_row(buf: &Buffer, ledge: usize) -> u16 {
    let sum = |row: u16| edge_cell(buf, row).iter().sum::<i32>();
    let ground = u16::try_from(ledge / 2).unwrap();
    // Under the title and the moon.
    let rows = || ground / 3..ground - 3;
    let most = rows().map(sum).max().expect("a sky row");
    let bright: Vec<u16> = rows().filter(|row| sum(*row) == most).collect();
    bright[bright.len() / 2]
}

/// All the light on the right quarter of the picture, under the title and the
/// moon and over the ledge.
fn light_at_the_right(buf: &Buffer, ledge: usize) -> i32 {
    let wide = usize::from(buf.area.width) * 2;
    (ledge / 3..ledge)
        .flat_map(|y| (wide * 3 / 4..wide).map(move |x| (x, y)))
        .filter_map(|(x, y)| pixel(buf, x, y))
        .map(light)
        .sum()
}

#[test]
fn the_glow_stands_at_the_right_edge_breathes_and_swells_at_the_second_beat() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE, (250u16, 67u16)] {
            let case = format!("{tier:?} {size:?}");
            let ledge = ledge_in(&evening(size, true, 0));
            let sum = |colour: [i32; 3]| colour.iter().sum::<i32>();
            // On the bare sky before the cloud comes in: strongest at the
            // edge, easing in, and round above and below.
            let bare = unthinking(size, 0);
            let row = glow_row(&bare, ledge);
            let edge = edge_cell(&bare, row);
            assert!(edge[2] > edge[0] + 20, "{case}: {edge:?} is no blue");
            // It stands low, where somebody sitting on the ledge would be.
            let ground = u16::try_from(ledge / 2).unwrap();
            assert!(row > ground / 2, "{case}: row {row} over {ground}");
            let inward = |share: u16| {
                let col = size.0 - 1 - size.0 / share;
                rgb(bare[(col, row)].bg)
            };
            let (near, far) = (inward(16), inward(4));
            // The 256 colours hold few steps: there the two can share a disc.
            let strongest = match tier {
                Tier::Full => sum(edge) > sum(near),
                Tier::Compatible => sum(edge) >= sum(near),
            };
            assert!(
                strongest && near[2] - near[0] > far[2] - far[0] + 40,
                "{case}: edge {edge:?}, near {near:?}, far {far:?}"
            );
            assert!(near[2] > near[0] + 40, "{case}: {near:?} is no blue");
            let away = (size.1 / 4).max(3);
            let (above, below) = (row - away, (row + away).min(ground - 1));
            assert!(
                sum(edge) > sum(edge_cell(&bare, above))
                    && sum(edge) > sum(edge_cell(&bare, below)),
                "{case}: round {edge:?} {:?} {:?}",
                edge_cell(&bare, above),
                edge_cell(&bare, below)
            );
            // Both a sunset and a night show it blue at the edge.
            for beat in [SUNSET, NIGHT] {
                let at = edge_cell(&evening(size, true, beat), row);
                assert!(at[2] > at[0] + 20, "{case} at {beat}: {at:?} is no blue");
            }
            // It breathes over four seconds, never gone, without a jump
            // between frames.
            let dark = draw_stage(&goodbye_card(true), size, Moment { t: 0, beat: 0 }, false);
            let dark = light_at_the_right(&dark, ledge);
            let shines = |beat: u64| light_at_the_right(&unthinking(size, beat), ledge) - dark;
            let breath: Vec<i32> = (0..4_000).step_by(80).map(shines).collect();
            let (least, most) = (breath.iter().min().unwrap(), breath.iter().max().unwrap());
            assert!(least < most, "{case}: it breathes");
            assert!(*least > most * 2 / 3, "{case}: never gone: {breath:?}");
            if tier == Tier::Full {
                let edge: Vec<_> = (0..8_000)
                    .step_by(80)
                    .map(|beat| edge_cell(&unthinking(size, beat), row))
                    .collect();
                for (nth, pair) in edge.windows(2).enumerate() {
                    let step = (0..3).map(|i| (pair[0][i] - pair[1][i]).abs()).max();
                    // The swell of the second beat is quick, and still no flash.
                    let most = if nth < 5_960 / 80 { 8 } else { 30 };
                    assert!(
                        step <= Some(most),
                        "{case}: a jump: {:?} -> {:?}",
                        pair[0],
                        pair[1]
                    );
                }
            }
            // It swells clearly at the second beat and not before.
            let before = (4_000..6_000).step_by(80).map(shines).max().unwrap();
            let during = (6_000..7_400).step_by(80).map(shines).max().unwrap();
            assert!(
                *most * 6 < during * 5 && before * 6 < during * 5,
                "{case}: the swell {most}, {before} -> {during}"
            );
            // It fades in while the disk rises, from 500 to 1 100 ms.
            let at_t = |t: u64| {
                let buf = draw_stage(&goodbye_card(true), size, Moment { t, beat: 0 }, false);
                light_at_the_right(&buf, ledge)
            };
            let (none, early, lit) = (at_t(500), at_t(660), at_t(BEFORE_THE_PUFFS));
            assert!(
                none < early && early < lit,
                "{case}: fade in {none} {early} {lit}"
            );
            assert_eq!(
                edge,
                edge_cell(&evening(size, true, 0), row),
                "{case}: the glow at rest"
            );
        }
    }
}

#[test]
fn the_glow_touches_the_ledge_the_ridge_and_the_cloud_and_no_small_line() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            let case = format!("{tier:?} {size:?}");
            let buf = evening(size, true, SUNSET);
            let ledge = ledge_in(&evening(size, true, 0));
            let width = usize::from(size.0) * 2;
            let blue = |colour: Option<Color>| {
                let c = rgb(colour.expect("a scene pixel"));
                c[2] - c[0]
            };
            // The ledge near the right edge carries its blue, and is its own
            // colour again before the disk.
            let strip = |x: usize| blue(pixel(&buf, x, ledge));
            assert!(
                strip(width - 8) > strip(4) + 100,
                "{case}: the ledge {} vs {}",
                strip(width - 8),
                strip(4)
            );
            assert_eq!(strip(width / 2), strip(4), "{case}: the pool ends");
            // So does the ridge behind it, moved toward the glow's colour.
            let ridge = |x: usize| pixel(&buf, x, ledge - 1).expect("a scene pixel");
            let glow = scene::GLOW.color();
            assert!(
                apart(ridge(width - 8), glow) < apart(ridge(4), glow),
                "{case}: the ridge {:?} vs {:?}",
                ridge(width - 8),
                ridge(4)
            );
            // And the side of the cloud over it, against the side away.
            let cloud = thinking(size, SUNSET).swap_remove(0);
            let (left, right) = (
                cloud.iter().map(|at| at.0).min().unwrap(),
                cloud.iter().map(|at| at.0).max().unwrap(),
            );
            let quarter = (right - left) / 4;
            let strays = |on: std::ops::RangeInclusive<usize>| {
                let seen: Vec<i32> = cloud
                    .iter()
                    .filter(|at| on.contains(&at.0))
                    .filter_map(|&(x, y)| pixel(&buf, x, y))
                    .map(|colour| apart(colour, glow))
                    .collect();
                seen.iter().sum::<i32>() / i32::try_from(seen.len()).unwrap()
            };
            let (near, away) = (
                strays(right - quarter..=right),
                strays(left..=left + quarter),
            );
            assert!(near < away, "{case}: the cloud {near} vs {away}");
            // The rows the small lines stand on are one colour to the edge.
            let under: Vec<_> = (ledge + 2..usize::from(size.1) * 2)
                .flat_map(|y| [2, width - 1].map(|x| pixel(&buf, x, y)))
                .collect();
            assert!(under.windows(2).all(|two| two[0] == two[1]), "{case}");
        }
    }
}

#[test]
fn the_thought_cloud_and_its_three_puffs_sit_apart_from_everything_else() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE, (250, 67)] {
            let case = format!("{tier:?} {size:?}");
            // The first thought stands whole from 21 920 to 23 679.
            let buf = evening(size, true, 22_000);
            let lines = buffer_rows(&buf);
            let small_top = lines
                .iter()
                .position(|line| line.contains('⎿'))
                .map(|y| u16::try_from(y).unwrap())
                .expect("small lines");
            let shapes = thinking(size, 22_000);
            let areas: Vec<_> = shapes.iter().map(Vec::len).collect();
            let [cloud_shape, puffs @ ..] = shapes.as_slice() else {
                panic!("{case}: nothing thinks")
            };
            assert_eq!(puffs.len(), 3, "{case}: {areas:?}");
            let cloud = pixel_box(cloud_shape);
            // The first thought stands whole inside the cloud.
            let want: Vec<char> = Goodbye::LINES[0].chars().collect();
            let (row, start) = lines
                .iter()
                .enumerate()
                .find_map(|(y, line)| {
                    let chars: Vec<char> = line.chars().collect();
                    chars
                        .windows(want.len())
                        .position(|w| w == want)
                        .map(|at| (u16::try_from(y).unwrap(), u16::try_from(at).unwrap()))
                })
                .expect("the longest thought");
            assert!(
                (cloud.2 + cloud.3).abs_diff(2 * row) <= 2,
                "{case}: the text row {row} in cloud rows {}..{}",
                cloud.2,
                cloud.3
            );
            assert!(
                cloud.0 < start && start + u16::try_from(want.len()).unwrap() <= cloud.1,
                "{case}: the text cols {start}.. in cloud cols {}..{}",
                cloud.0,
                cloud.1
            );
            // Apart from the title, the disk, the mascot and the small lines.
            // Among the 256 the disk's blue is other things' colour too.
            let title = title_box(&goodbye_card(true), size, false);
            let disk = {
                let _full = TierSandbox::new(Tier::Full);
                let buf = evening(size, true, 22_000);
                colour_cells(&buf, scene::FLOPPY[0].color()).expect("disk")
            };
            assert!(
                title.3 < disk.2,
                "{case}: the title {title:?} ends above the disk {disk:?}"
            );
            let night_skin = scene::family(Family::Claude)
                .mix(scene::CLAWD_NIGHT, 1.0)
                .color();
            let mascot = colour_cells(&buf, night_skin).expect("mascot");
            let small = (0, size.0 - 1, small_top, size.1 - 1);
            for (name, other) in [
                ("title", title),
                ("disk", disk),
                ("mascot", mascot),
                ("small lines", small),
            ] {
                for shape in shapes.iter().map(|shape| pixel_box(shape)) {
                    assert!(
                        apart_boxes(shape, other),
                        "{case}: {shape:?} overlaps {name} {other:?}"
                    );
                }
            }
            // The eye runs from the glow up and left to the cloud: small,
            // middle, large.
            let mut way: Vec<_> = puffs
                .iter()
                .map(|puff| (middle_of(puff), puff.len()))
                .collect();
            way.sort_by_key(|((x, _), _)| std::cmp::Reverse(*x));
            for pair in way.windows(2) {
                let (((_, low), less), ((_, high), more)) = (pair[0], pair[1]);
                assert!(high < low && less < more, "{case}: {way:?}");
            }
            let ((_, last), largest) = way[2];
            let cloud_low = cloud_shape.iter().map(|at| at.1).max().unwrap();
            assert!(cloud_low < last, "{case}: under the cloud, {way:?}");
            assert!(largest * 5 < cloud_shape.len(), "{case}: {areas:?}");
            // They hang close under the cloud's right side.
            let ((under, _), _) = way[2];
            let right = cloud_shape.iter().map(|at| at.0).max().unwrap();
            let left = cloud_shape.iter().map(|at| at.0).min().unwrap();
            assert!(
                under < right && under > right - (right - left) / 3,
                "{case}"
            );
        }
    }
}

/// Each thought, whole, stands at the middle of the cloud's painted outline,
/// at most one cell across and one row down, at every size.
#[test]
fn every_thought_stands_in_the_middle_of_the_cloud_s_outline() {
    let cell = f64::from(PX);
    for size in SIZES.into_iter().chain([(200, 52)]) {
        let shapes = thinking(size, 1);
        let cloud = shapes.first().expect("the cloud");
        let (left, right) = (
            cloud.iter().map(|at| at.0).min().expect("cloud left"),
            cloud.iter().map(|at| at.0).max().expect("cloud right"),
        );
        let (top, bottom) = (
            cloud.iter().map(|at| at.1).min().expect("cloud top"),
            cloud.iter().map(|at| at.1).max().expect("cloud bottom"),
        );
        let middle = (
            f64::midpoint(left as f64, right as f64 + 1.0) / cell,
            f64::midpoint(top as f64, bottom as f64 + 1.0) / cell,
        );
        for (beat, line) in [5_000u64, 11_500, 17_000].into_iter().zip(Goodbye::LINES) {
            let buf = evening(size, true, beat);
            let want: Vec<char> = line.chars().collect();
            let (row, start) = buffer_rows(&buf)
                .iter()
                .enumerate()
                .find_map(|(row, text)| {
                    let chars: Vec<char> = text.chars().collect();
                    chars
                        .windows(want.len())
                        .position(|window| window == want.as_slice())
                        .map(|start| (row, start))
                })
                .unwrap_or_else(|| panic!("{size:?} at {beat}: {line:?} whole"));
            let text = (start as f64 + want.len() as f64 / 2.0, row as f64 + 0.5);
            assert!(
                (text.0 - middle.0).abs() <= 1.0,
                "{size:?} at {beat}: the thought at {} over the cloud at {}",
                text.0,
                middle.0
            );
            assert!(
                (text.1 - middle.1).abs() <= 1.0,
                "{size:?} at {beat}: the thought row {} over the cloud row {}",
                text.1,
                middle.1
            );
        }
    }
}

/// A thought's first letter keeps its column while it types and erases: the
/// broken `someth`, the cut `some` and the whole line all start on one column.
#[test]
fn a_thought_s_first_letter_holds_its_column_while_it_types_and_erases() {
    let thoughts: [(&str, &[(u64, &str)]); 3] = [
        (
            "big things are coming (> ▮)",
            &[
                (2_400, "b"),
                (2_480, "bi"),
                (5_000, "big things are coming (> ▮)"),
                (6_160, "big things are coming (> ▮"),
                (7_160, "b"),
            ],
        ),
        (
            "someone's on his way (¬‿¬)",
            &[
                (7_720, "s"),
                (8_120, "someth"),
                (8_940, "some"),
                (8_980, "some"),
                (11_500, "someone's on his way (¬‿¬)"),
                (12_640, "someone's on his way (¬‿¬"),
            ],
        ),
        (
            "it only gets better from here.",
            &[
                (14_160, "i"),
                (17_000, "it only gets better from here."),
                (18_160, "it only gets better from here"),
            ],
        ),
    ];
    for size in SIZES.into_iter().chain([(200, 52)]) {
        for &(line, samples) in &thoughts {
            let whole_beat = samples
                .iter()
                .find_map(|(beat, text)| (*text == line).then_some(*beat))
                .expect("a whole sample");
            let want: Vec<char> = line.chars().collect();
            let (row, start) = buffer_rows(&evening(size, true, whole_beat))
                .iter()
                .enumerate()
                .find_map(|(row, text)| {
                    let chars: Vec<char> = text.chars().collect();
                    chars
                        .windows(want.len())
                        .position(|window| window == want.as_slice())
                        .map(|start| (row, start))
                })
                .unwrap_or_else(|| panic!("{size:?} at {whole_beat}: {line:?} whole"));
            for &(beat, want) in samples {
                let shown: String = buffer_rows(&evening(size, true, beat))[row]
                    .chars()
                    .skip(start)
                    .take(want.chars().count())
                    .collect();
                assert_eq!(
                    shown, want,
                    "{size:?} at {beat}: {want:?} moves off column {start}"
                );
            }
        }
    }
}

/// Through every empty cloud between two thoughts, from the end of the erase
/// through the rest, the caret stands on the cell where the next thought's
/// first letter appears, the round's end back to the first thought included.
/// It draws seven sizes and all three boundaries, so it takes over a second.
#[test]
fn the_caret_stands_on_the_next_thought_s_first_letter_through_every_rest() {
    struct Boundary {
        line: &'static str,
        whole_beat: u64,
        first_beat: u64,
        empty: [(u64, char); 2],
    }
    let _tier = TierSandbox::new(Tier::Full);
    // The thought that comes next, its whole-line beat, its first-letter
    // beat, and the empty-cloud beats that precede it with the letter each
    // one is followed by.
    let boundaries = [
        Boundary {
            line: "someone's on his way (¬‿¬)",
            whole_beat: 11_500,
            first_beat: 7_720,
            empty: [(7_200, 's'), (7_400, 's')],
        },
        Boundary {
            line: "it only gets better from here.",
            whole_beat: 17_000,
            first_beat: 14_160,
            empty: [(13_640, 'i'), (13_800, 'i')],
        },
        Boundary {
            line: "big things are coming (> ▮)",
            whole_beat: 5_000,
            first_beat: 19_840,
            empty: [(19_320, 'b'), (19_500, 'b')],
        },
    ];
    for size in SIZES.into_iter().chain([(200, 52)]) {
        for boundary in &boundaries {
            let Boundary {
                line,
                whole_beat,
                first_beat,
                empty,
            } = *boundary;
            let want: Vec<char> = line.chars().collect();
            let (row, start) = buffer_rows(&evening(size, true, whole_beat))
                .iter()
                .enumerate()
                .find_map(|(row, text)| {
                    let chars: Vec<char> = text.chars().collect();
                    chars
                        .windows(want.len())
                        .position(|window| window == want.as_slice())
                        .map(|start| (row, start))
                })
                .unwrap_or_else(|| panic!("{size:?} at {whole_beat}: {line:?} whole"));
            let first_rows = buffer_rows(&evening(size, true, first_beat));
            for (beat, letter) in empty {
                let buf = evening(size, true, beat);
                let width = usize::from(buf.area.width);
                let cloud = &buf.content[row * width..(row + 1) * width];
                let thought = scene::THOUGHT.color();
                let inside = |col: usize| {
                    col > 0
                        && col + 1 < width
                        && cloud[col - 1].symbol() == " "
                        && cloud[col - 1].fg == thought
                        && cloud[col + 1].symbol() == " "
                        && cloud[col + 1].fg == thought
                };
                let cells: Vec<_> = cloud
                    .iter()
                    .enumerate()
                    .filter_map(|(col, cell)| {
                        (cell.symbol() == " "
                            && cell.fg == cell.bg
                            && cell.fg != thought
                            && inside(col))
                        .then_some(col)
                    })
                    .collect();
                assert_eq!(
                    cells.len(),
                    1,
                    "{size:?} at {beat}: one caret in the empty cloud, got {cells:?}"
                );
                let col = cells[0];
                assert_eq!(
                    col, start,
                    "{size:?} at {beat}: the caret over the next thought"
                );
                assert_eq!(
                    first_rows[row].chars().nth(col),
                    Some(letter),
                    "{size:?} at {beat}: the next letter at the caret's cell, row {:?}",
                    first_rows[row]
                );
            }
        }
    }
}

#[test]
fn the_puffs_swell_one_after_another_toward_the_cloud() {
    let _tier = TierSandbox::new(Tier::Full);
    for size in [SMALL, WIDE] {
        let mut best = [(0usize, 0u64); 3];
        let mut base = [0usize; 3];
        for beat in (0..1_400).step_by(20) {
            let mut puffs = thinking(size, beat).split_off(1);
            assert_eq!(puffs.len(), 3, "{size:?} at {beat}");
            puffs.sort_by_key(|puff| std::cmp::Reverse(middle_of(puff).0));
            for (nth, puff) in puffs.iter().enumerate() {
                let area = puff.len();
                if beat == 0 {
                    base[nth] = area;
                }
                if area > best[nth].0 {
                    best[nth] = (area, beat);
                }
            }
        }
        for nth in 0..3 {
            assert!(
                best[nth].0 > base[nth],
                "{size:?}: puff {nth} swells: {} -> {}",
                base[nth],
                best[nth].0
            );
        }
        assert!(
            best[0].1 < best[1].1 && best[1].1 < best[2].1,
            "{size:?}: the crest runs small to large: {best:?}"
        );
    }
}

#[test]
fn the_eyes_on_the_first_thought_shimmer_left_to_right_and_stay_readable() {
    fn luminance(c: [i32; 3]) -> f64 {
        let lin = |v: i32| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.0722f64.mul_add(lin(c[2]), 0.2126f64.mul_add(lin(c[0]), 0.7152 * lin(c[1])))
    }
    fn contrast(a: [i32; 3], b: [i32; 3]) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
    let size = WIDE;
    let line = Goodbye::LINES[0];
    let want: Vec<char> = line.chars().collect();
    // The eyes are `>` and `▮`, the line's 24th and 26th characters.
    let (gt_at, bar_at) = (23, 25);
    // The cloud's text stands on one cell row and column; the line is whole
    // from 4 480 to 6 159, and both eyes show from 4 400 to 6 160.
    let full = buffer_rows(&evening(size, true, 5_000));
    let (row, start) = full
        .iter()
        .enumerate()
        .find_map(|(row, text)| {
            let chars: Vec<char> = text.chars().collect();
            chars
                .windows(want.len())
                .position(|window| window == want.as_slice())
                .map(|start| (u16::try_from(row).unwrap(), start))
        })
        .expect("the first thought");
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let ink = scene::THOUGHT_INK.color();
        let cell_fg = |buf: &Buffer, nth: usize| -> Color {
            buf[(u16::try_from(start + nth).unwrap(), row)].fg
        };
        let (mut left_first, mut right_first) = (false, false);
        for beat in (4_400..6_200).step_by(40) {
            let buf = evening(size, true, beat);
            let shown = super::goodbye::bubble(beat).chars().count();
            assert!(shown > bar_at, "{tier:?} at {beat}: both eyes show");
            let gt = rgb(cell_fg(&buf, gt_at));
            let bar = rgb(cell_fg(&buf, bar_at));
            for (eye, at) in [(gt, gt_at), (bar, bar_at)] {
                let cloud_back = rgb(buf[(u16::try_from(start + at).unwrap(), row)].bg);
                assert!(eye[2] > eye[0], "{tier:?} at {beat}: {eye:?} is blue");
                assert!(
                    contrast(eye, cloud_back) >= 3.0,
                    "{tier:?} at {beat}: {eye:?} on {cloud_back:?} is {}:1",
                    contrast(eye, cloud_back)
                );
            }
            for (nth, ch) in want.iter().enumerate().take(shown) {
                if matches!(ch, '>' | '▮' | ' ') {
                    continue;
                }
                assert_eq!(
                    cell_fg(&buf, nth),
                    ink,
                    "{tier:?} at {beat}: {ch:?} changed colour"
                );
            }
            let lum = |c: [i32; 3]| 299 * c[0] + 587 * c[1] + 114 * c[2];
            if lum(gt) > lum(bar) + 10 {
                left_first = true;
            }
            if lum(bar) > lum(gt) + 10 {
                right_first = true;
            }
        }
        assert!(
            left_first && right_first,
            "{tier:?}: the crest crosses the left eye before the right"
        );
        // Outside the hold the eyes keep their deep blue.
        let base = rgb(scene::THOUGHT_EYE.color());
        for beat in [4_400, 4_559, 6_160] {
            let buf = evening(size, true, beat);
            assert_eq!(
                (rgb(cell_fg(&buf, gt_at)), rgb(cell_fg(&buf, bar_at))),
                (base, base),
                "{tier:?} at {beat}: no crest"
            );
        }
    }
}

// ── the evening on the goodbye ───────────────────────────────────────────────

/// Where the mascot is on the two terminals: the pixels its body and its
/// raised arm take across, and how many rows it is tall.
fn mascot_box((cols, _): (u16, u16)) -> (std::ops::Range<usize>, usize) {
    if cols == 80 { (6..46, 10) } else { (7..66, 15) }
}

/// The pixels of the mascot's eyes, left to right.
fn eyes(buf: &Buffer, size: (u16, u16), ledge: usize) -> Vec<usize> {
    let (across, tall) = mascot_box(size);
    let ink = Some(scene::INK.color());
    across
        .filter(|x| (ledge - tall..ledge).any(|y| pixel(buf, *x, y) == ink))
        .collect()
}

/// Whether any of the overlay's frame shows a face on the mascot's side.
fn faces_us(buf: &Buffer) -> bool {
    let ink = Some(scene::INK.color());
    let rows = usize::from(buf.area.height);
    (rows..2 * rows).any(|y| (6..46).any(|x| pixel(buf, x, y) == ink))
}

/// A copy of the mascot's pixels on the stage: its raised arm's reach across,
/// from a little over its head to just under its feet.
fn mascot_pixels(buf: &Buffer, size: (u16, u16), ledge: usize) -> Vec<Option<Color>> {
    let (across, tall) = mascot_box(size);
    (ledge - tall - tall / 5..ledge + 2)
        .flat_map(|y| across.clone().map(move |x| (x, y)))
        .map(|(x, y)| pixel(buf, x, y))
        .collect()
}

#[test]
fn the_mascot_waves_notices_looks_back_turns_and_watches() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let skin = Some(scene::family(Family::Claude).color());
        for size in [SMALL, WIDE] {
            let ledge = ledge_in(&evening(size, true, 0));
            let (across, tall) = mascot_box(size);
            // Skin over its head: the raised arm.
            let waves = |buf: &Buffer| {
                let over = ledge - tall - tall / 5..ledge - tall;
                over.into_iter()
                    .any(|y| across.clone().any(|x| pixel(buf, x, y) == skin))
            };
            let at = |beat: u64| evening(size, true, beat);
            let case = |beat: u64| format!("{tier:?} {size:?} {beat} ms");
            // Beat 1: waving with happy eyes, until 5 s.
            let happy = eyes(&at(0), size, ledge);
            assert!(!happy.is_empty(), "{}", case(0));
            for beat in (1..5_960).step_by(80).chain([5_999]) {
                let buf = at(beat);
                assert!(waves(&buf), "{}: the arm is up", case(beat));
                assert_eq!(eyes(&buf, size, ledge), happy, "{}: the eyes", case(beat));
            }
            // Beat 2: the arm comes down, the eyes open and slide to the right
            // side of the face over a few frames, and stay there.
            let notice: Vec<_> = (6_000..7_400)
                .step_by(80)
                .map(|beat| {
                    let buf = at(beat);
                    assert!(!waves(&buf), "{}: the arm is down", case(beat));
                    eyes(&buf, size, ledge)
                })
                .collect();
            let middle = notice[0].clone();
            let mut travel = notice.clone();
            travel.dedup();
            assert!(
                travel.len() >= 3,
                "{}: the eyes travel over frames: {travel:?}",
                case(6_000)
            );
            let tips: Vec<_> = notice.iter().map(|seen| seen[0]).collect();
            assert!(tips.is_sorted(), "{}: the eyes slide right", case(6_000));
            assert!(tips[0] < tips[notice.len() - 1], "{}", case(6_000));
            assert_eq!(
                tips[notice.len() - 1],
                *tips.last().unwrap(),
                "{}",
                case(6_000)
            );
            assert!(
                notice
                    .iter()
                    .skip(5)
                    .all(|seen| *seen == notice[notice.len() - 1]),
                "{}: the eyes stay at the right",
                case(6_000)
            );
            // Beat 3: the eyes slide back to the middle, a blink, and he holds
            // our look.
            let look: Vec<_> = (7_400..8_600)
                .step_by(80)
                .map(|beat| {
                    let buf = at(beat);
                    assert!(!waves(&buf), "{}: still down", case(beat));
                    eyes(&buf, size, ledge)
                })
                .collect();
            let mut back = look.clone();
            back.dedup();
            assert!(
                back.len() >= 3,
                "{}: the eyes slide back over frames: {back:?}",
                case(7_400)
            );
            assert_eq!(
                look[0],
                *notice.last().unwrap(),
                "{}: from the right",
                case(7_400)
            );
            // A blink is the shut line wider than the open eye on each side.
            let blink = look
                .iter()
                .position(|seen| seen.len() == middle.len() + 4)
                .expect("a blink");
            assert!(blink >= 4, "{}: after the eyes come back", case(7_400));
            for beat in (7_880..8_600).step_by(80).chain([8_599]) {
                assert_eq!(
                    eyes(&at(beat), size, ledge),
                    middle,
                    "{}: holds our look",
                    case(beat)
                );
            }
            // Eyes stay small, dark and without white: no white pixel shows on
            // the mascot while he faces us.
            for beat in [0, 1_000, 6_000, 6_500, 7_800, 8_200, 8_500, 8_900] {
                let buf = at(beat);
                assert!(
                    mascot_pixels(&buf, size, ledge)
                        .into_iter()
                        .all(|seen| seen != Some(scene::WHITE.color())),
                    "{}: white on the mascot",
                    case(beat)
                );
            }
            // Beat 4: the turn starts from that very frame and the eyes slide
            // out of view one after the other.
            assert_eq!(
                mascot_pixels(&at(8_599), size, ledge),
                mascot_pixels(&at(8_600), size, ledge),
                "{}: the turn starts with no jump",
                case(8_600)
            );
            let turning: Vec<_> = (8_600..9_410)
                .step_by(80)
                .map(|beat| eyes(&at(beat), size, ledge))
                .collect();
            let mut steps = turning.clone();
            steps.dedup();
            assert!(
                steps.len() >= 4 && steps.last().is_some_and(Vec::is_empty),
                "{}: a turn has steps: {steps:?}",
                case(8_600)
            );
            let left_eye: Vec<_> = steps
                .iter()
                .filter_map(|seen| seen.first())
                .copied()
                .collect();
            assert!(
                left_eye.is_sorted(),
                "{}: the eyes slide out to the right: {steps:?}",
                case(8_600)
            );
            let gone = turning
                .iter()
                .position(Vec::is_empty)
                .expect("an eyeless view");
            assert!(turning[gone..].iter().all(Vec::is_empty), "{steps:?}");
            // Beat 5: his back to us, breathing, for good.
            for beat in (9_410..40_000)
                .step_by(400)
                .chain((600_000..620_000).step_by(170))
            {
                let buf = at(beat);
                assert!(
                    eyes(&buf, size, ledge).is_empty(),
                    "{}: no face",
                    case(beat)
                );
                assert!(!waves(&buf), "{}: no wave", case(beat));
            }
        }
    }
}

#[test]
fn the_turned_mascot_breathes_all_night_a_row_down_and_up() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            let ledge = ledge_in(&evening(size, true, 0));
            let (across, tall) = mascot_box(size);
            let middle = usize::midpoint(across.start, across.end);
            // The row its head starts on, over the night sky.
            let head = |beat: u64| {
                let buf = evening(size, true, beat);
                let at = |y| pixel(&buf, middle, y).expect("the scene");
                let sky = at(ledge - tall - 2);
                (ledge - tall - 1..ledge)
                    .find(|y| apart(at(*y), sky) >= 2_000)
                    .expect("the mascot")
            };
            // The turn ends at 9 410 ms; a breath takes 2 400.
            for round in [6, 250] {
                let from = 9_410 + 2_400 * round;
                assert_eq!(
                    [0, 1_199, 1_200, 2_399, 2_400].map(|on| head(from + on)),
                    [0, 0, 1, 1, 0].map(|down| ledge - tall + down),
                    "{tier:?} {size:?}, round {round}"
                );
            }
        }
    }
}

/// A cell of the sky over the ridges for each stage: under its top, over its
/// middle and at the horizon, each clear of everything that lights or covers
/// it but the sun.
fn sky_cells(size: (u16, u16)) -> [(u16, u16); 3] {
    if size == SMALL {
        [(0, 2), (0, 7), (0, 10)]
    } else {
        [(0, 3), (0, 12), (0, 21)]
    }
}

#[test]
fn the_sun_goes_down_the_horizon_darkens_last_and_no_later_moment_is_light_again() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            let case = format!("{tier:?} {size:?}");
            let sky = |beat: u64| {
                let buf = evening(size, true, beat);
                sky_cells(size).map(|at| buf[at].bg)
            };
            assert_eq!(sky(4_000), sky(9_400), "{case}: the sun stands still");
            let night = sky(21_700);
            // How long each takes to come within a hair of its night.
            let settles = [0, 1, 2].map(|nth| {
                (9_400..=21_700)
                    .step_by(80)
                    .find(|beat| apart(sky(*beat)[nth], night[nth]) <= 12)
                    .expect("it gets there")
            });
            assert!(
                settles[0] < settles[2] && settles[1] < settles[2],
                "{case}: {settles:?}"
            );
            assert!(settles[2] > 16_000, "{case}: {settles:?}");
            for cell in night {
                let [red, _, blue] = rgb(cell);
                assert!(blue > red || light(cell) < 30, "{case}: {cell} is no night");
            }
            // Where the sun stood it is as dark as at the far end of the sky,
            // the disk's own shine aside.
            let ledge = ledge_in(&evening(size, true, 0));
            let row = u16::try_from(ledge / 2 - 3).expect("a row");
            let (by_the_sun, far) = if size == SMALL { (24, 58) } else { (36, 86) };
            let lit = evening(size, true, SUNSET);
            let dark = evening(size, true, NIGHT);
            assert!(
                light(lit[(by_the_sun, row)].bg) > light(lit[(far, row)].bg) + 80,
                "{case}: the sun is up"
            );
            let [red, _, blue] = rgb(dark[(by_the_sun, row)].bg);
            assert!(red < blue, "{case}: {}", dark[(by_the_sun, row)].bg);
            // The night stays: at the same point of the mascot's breath, every
            // 2 400 ms, it and the ledge are as the evening left them.
            let (across, tall) = mascot_box(size);
            let stands = |beat: u64| -> Vec<_> {
                let buf = evening(size, true, beat);
                (ledge - tall..ledge + 2)
                    .flat_map(|y| across.clone().map(move |x| (x, y)))
                    .map(|(x, y)| pixel(&buf, x, y))
                    .collect()
            };
            let left = stands(21_800);
            for beat in [24_200, 33_800, 62_600, 621_800, 3_621_800] {
                assert_eq!(stands(beat), left, "{case} {beat} ms");
                assert_eq!(sky(beat), night, "{case} {beat} ms");
            }
        }
    }
}

#[test]
fn the_stars_and_the_moon_shine_brighter_at_night() {
    // Four rounds of a star's twinkle apart: 4 · 2π · 800 ms.
    let (before, after) = (2_000, 22_106);
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            let (dusk, night) = (evening(size, true, before), evening(size, true, after));
            if size == WIDE {
                let moon = |buf: &Buffer| {
                    let lights = (200..230).flat_map(|x| (2..14).map(move |y| (x, y)));
                    let lights = lights.filter_map(|(x, y)| pixel(buf, x, y)).map(light);
                    lights.max().expect("the moon")
                };
                assert!(moon(&dusk) < moon(&night), "{tier:?}: the moon");
            }
            // Stars clear of the title, the cloud, the puffs, the disk and the
            // mascot: on the left of the sky.
            let (cols, rows) = if size == SMALL {
                (0..22, 5..12)
            } else {
                (0..40, 9..19)
            };
            let lift = |cell: &ratatui::buffer::Cell| (light(cell.fg) - light(cell.bg)).abs();
            let mut seen = 0;
            for y in rows {
                for x in cols.clone() {
                    let (then, now) = (&dusk[(x, y)], &night[(x, y)]);
                    if then.symbol() == " " || now.symbol() == " " {
                        continue;
                    }
                    assert!(lift(then) < lift(now), "{tier:?} {size:?}: star {x}, {y}");
                    seen += 1;
                }
            }
            assert!(seen >= 3, "{tier:?} {size:?}: {seen} stars");
        }
    }
}

#[test]
fn the_mascot_and_the_ledge_still_stand_out_at_night() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            let case = format!("{tier:?} {size:?}");
            let buf = evening(size, true, NIGHT);
            let ledge = ledge_in(&evening(size, true, 0));
            // The mascot's back over the sky and the ridges, the ledge between
            // the ridges and the dark under it.
            let (across, tall) = mascot_box(size);
            let middle = across.start + 2 * tall / 5 + tall;
            let mascot = |y: usize| pixel(&buf, middle, y).expect("the scene");
            let head = ledge - tall;
            assert!(
                apart(mascot(head), mascot(head - 1)) >= 2_000,
                "{case}: the mascot"
            );
            let strip = |y: usize| pixel(&buf, 0, y).expect("the scene");
            assert!(
                apart(strip(ledge), strip(ledge - 1)) >= 2_000,
                "{case}: the ledge"
            );
        }
    }
}

/// Whether a cell shows the bare sky at every one of `frames`.
fn stays_blank(frames: &[Buffer], at: (u16, u16)) -> bool {
    frames.iter().all(|buf| buf[at].symbol() == " ")
}

#[test]
fn no_step_of_the_evening_jumps_and_no_band_goes_back_up() {
    // Columns with nothing before the sky, and rows down to the ridges: by the
    // sun, right of the disk, and left of the words up to the top of the sky.
    for (size, columns, rows, open, under_top) in [
        (SMALL, [22..30_u16, 51..56], 11..13_u16, 0..4, 3..12),
        (WIDE, [33..43, 74..86], 19..24, 0..24, 3..20),
    ] {
        let cells = || {
            let columns = columns.clone().into_iter().flatten();
            columns.flat_map(|x| rows.clone().map(move |y| (x, y)))
        };
        let frames = || -> Vec<_> {
            (8_320..21_600)
                .step_by(80)
                .map(|beat| evening(size, true, beat))
                .collect()
        };
        {
            let _tier = TierSandbox::new(Tier::Full);
            let frames = frames();
            let mut checked = 0;
            for (nth, pair) in frames.windows(2).enumerate() {
                for (x, y) in cells() {
                    let (px, py) = (usize::from(x) * 2, usize::from(y) * 2);
                    for (x, y) in [(px, py), (px + 1, py), (px, py + 1), (px + 1, py + 1)] {
                        let shown = |buf| rgb(pixel(buf, x, y).expect("the sky"));
                        let (then, now) = (shown(&pair[0]), shown(&pair[1]));
                        let step = (0..3).map(|i| (then[i] - now[i]).abs()).max();
                        assert!(
                            step <= Some(14),
                            "{size:?} frame {nth}: {then:?} to {now:?} on {x}, {y}"
                        );
                        checked += 1;
                    }
                }
            }
            assert!(checked > 10_000, "{size:?}: {checked}");
        }
        let _tier = TierSandbox::new(Tier::Compatible);
        let frames = frames();
        let sunset = evening(size, true, 0);
        let mut moved = 0;
        let open = open.flat_map(|x| under_top.clone().map(move |y| (x, y)));
        for (x, y) in open {
            if !stays_blank(&frames, (x, y)) {
                continue;
            }
            let mut history: Vec<_> = frames.iter().map(|buf| buf[(x, y)].bg).collect();
            history.dedup();
            // What it shows in turn is what stood over it at sunset, read
            // upward: a band moves down over a cell, and none comes back.
            let mut above = (0..=y).rev().map(|y| sunset[(x, y)].bg);
            for colour in &history {
                assert!(
                    above.any(|over| over == *colour),
                    "{size:?} {x}, {y}: {history:?}"
                );
            }
            moved += usize::from(history.len() > 1);
        }
        assert!(moved >= 5, "{size:?}: {moved} cells darkened");
    }
}

#[test]
fn the_words_and_the_disk_are_the_same_at_sunset_and_at_night() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [SMALL, WIDE] {
            // The three thoughts take 17 440 ms a round, the glow breathes
            // over 4 000, the puffs over 1 400 and the caret over 800: seven
            // hundred rounds on, all are where they were.
            for beat in [4_800, 5_700] {
                let (then, now) = (
                    evening(size, true, beat),
                    evening(size, true, beat + 700 * 17_440),
                );
                let [body, shutter, label] = scene::FLOPPY;
                let ink = scene::tone(Tone::Cream);
                let words = [scene::THOUGHT, ink];
                // Among the 256 the disk's own colours are also the sky's, and
                // the caret's is the glow's.
                let own = [scene::CARET, body, shutter, label].into_iter();
                let own = own.filter(|_| tier == Tier::Full);
                for paint in words.into_iter().chain(own).map(theme::Paint::color) {
                    assert_eq!(
                        extent(&then, paint),
                        extent(&now, paint),
                        "{tier:?} {size:?} {beat} ms: {paint}"
                    );
                }
                assert_eq!(
                    lines_of(&then),
                    lines_of(&now),
                    "{tier:?} {size:?} {beat} ms"
                );
            }
            // And it types all through the evening as it always did.
            for beat in (4_800..24_000).step_by(370) {
                let typed = super::goodbye::bubble(beat).trim_end().to_owned();
                let rows = lines_of(&evening(size, true, beat));
                assert!(
                    typed.is_empty() || rows.contains(&typed),
                    "{tier:?} {size:?} {beat} ms: {typed:?} in {rows:?}"
                );
            }
        }
    }
}

#[test]
fn neither_press_waits_for_the_evening_and_coming_back_starts_it_over() {
    let _home = HomeSandbox::new();
    let first = Goodbye::LINES[0];
    let start = |at| overlay_app(vec![goodbye_card(true)], at, false);
    for code in [KeyCode::Enter, KeyCode::Char(' '), KeyCode::Right] {
        // While it comes up: one press finishes the line, the next closes.
        let mut app = start(1_000);
        press(&mut app, code);
        let shown = all_text(&overlay_frame(&app, 120, 36));
        assert!(app.wrapped.is_some() && shown.contains(first), "{shown}");
        press(&mut app, code);
        assert!(app.wrapped.is_none(), "{code:?} closes");
        // At sunset, during the turn, as the sun sinks, at night: one closes.
        for at in [4_400, 5_700, 11_000, 30_000, 600_000] {
            let mut app = start(at);
            press(&mut app, code);
            assert!(app.wrapped.is_none(), "{code:?} at {at} ms");
        }
    }
    // A card before it, to leave for: the evening is as far along after the
    // second arrival as it was after the first.
    let story = vec![crate::tui::wrapped::opening(None, None), goodbye_card(true)];
    let mut app = overlay_app(story, 30_000, false);
    press(&mut app, KeyCode::Right);
    let since = |app: &mut App, arrived: u64| {
        [4_000, 9_000, 14_000, 25_000].map(|on| {
            app.anim_phase_ms = Some(arrived + on);
            overlay_frame(app, 120, 36)
        })
    };
    let first = since(&mut app, 30_000);
    press(&mut app, KeyCode::Left);
    app.anim_phase_ms = Some(90_000);
    press(&mut app, KeyCode::Right);
    let second = since(&mut app, 90_000);
    assert_eq!(first, second);
    assert_ne!(first[0], first[3], "an evening passed");
}

#[test]
fn reduced_motion_holds_the_sunset_and_no_colour_keeps_the_words() {
    let _home = HomeSandbox::new();
    for size in [SMALL, WIDE] {
        let mut app = overlay_app(vec![goodbye_card(true)], 0, true);
        let first = overlay_frame(&app, size.0, size.1 + 3);
        assert!(faces_us(&first), "{size:?}: the mascot waves");
        let text = all_text(&first);
        assert!(
            text.contains(Goodbye::LINES[0]),
            "{size:?}: the first thought stands whole: {text:?}"
        );
        let rows = buffer_rows(&first);
        let want: Vec<char> = Goodbye::LINES[0].chars().collect();
        let (row, start) = rows
            .iter()
            .enumerate()
            .find_map(|(row, text)| {
                let chars: Vec<char> = text.chars().collect();
                chars
                    .windows(want.len())
                    .position(|window| window == want.as_slice())
                    .map(|start| (row, start))
            })
            .unwrap_or_else(|| panic!("{size:?}: the first thought whole"));
        let eye = rgb(scene::THOUGHT_EYE.color());
        for at in [23, 25] {
            let cell = &first[(
                u16::try_from(start + at).unwrap(),
                u16::try_from(row).unwrap(),
            )];
            assert_eq!(rgb(cell.fg), eye, "{size:?}: the eye at {at} is blue");
        }
        // The glow at rest is blue at the right edge.
        let ledge = ledge_in(&evening(size, true, 0));
        // The overlay holds two rows over the stage.
        let row = glow_row(&evening(size, true, 0), ledge) + 2;
        let col = size.0 - 1;
        let [r, _, b] = rgb(first[(col, row)].bg);
        assert!(
            b > r + 20,
            "{size:?}: the glow at rest: {:?}",
            first[(col, row)]
        );
        for at in [900, 3_200, 6_500, 12_000, 30_000, 600_000] {
            app.anim_phase_ms = Some(at);
            assert_eq!(overlay_frame(&app, size.0, size.1 + 3), first, "{at} ms");
        }
    }
    let _colour = theme::ColourOffSandbox::new(true);
    let mut app = overlay_app(vec![goodbye_card(true)], 4_400, false);
    let words = plain_rows(&app);
    assert!(words.iter().any(|row| row.contains("to be compacted...")));
    app.anim_phase_ms = Some(30_000);
    assert_eq!(plain_rows(&app), words, "no evening in words");
    assert!(!has_blocks(&overlay_frame(&app, 120, 36)));
}

#[test]
fn the_waving_mascot_swings_one_arm_and_stands_still_at_rest() {
    use super::canvas::Canvas;
    use super::mascot::{self, Pose};
    use super::pen::Spot;
    let waved = |beat: u64| {
        let mut canvas = Canvas::new(40, 12);
        mascot::draw(
            &mut canvas,
            Spot { x: 40, y: 22 },
            2,
            Pose::Waving,
            beat,
            false,
        );
        let mut buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, 40, 12));
        let area = buf.area;
        canvas.show(&mut buf, area);
        buf
    };
    assert_ne!(waved(0), waved(320), "the arm swings");
    assert_eq!(waved(0), waved(640), "and comes back");
    assert_eq!(waved(0), waved(100), "between swings it holds");
}

// ── who is on stage ──────────────────────────────────────────────────────────

/// Every creature the cast drew while `card` was drawn at each size, from its
/// first frame to its settled one and on into its idle motion.
fn cast_of(card: &Card) -> Vec<Family> {
    drop(super::cast::take_drawn());
    for size in [SMALL, WIDE, (250, 67)] {
        for (t, beat) in [
            (0, 0),
            (900, 900),
            (Shot::SETTLED, 0),
            (Shot::SETTLED, 9_000),
        ] {
            for hide in [false, true] {
                let mut stage = Stage::new(size.0, size.1, Moment { t, beat }, hide);
                let _heart = stage::draw(card, &mut stage);
            }
        }
    }
    super::cast::take_drawn()
}

#[test]
fn no_creature_is_drawn_but_the_whale_on_a_deepseek_floor() {
    let fling_of = |creature| {
        let Card::Eras(mut eras) = eras_card(vec![opus(&[1, 2, 3]), glm(&[4, 5])], true) else {
            panic!("the eras")
        };
        eras.fling = Some(Fling {
            model: "deepseek v4 pro".to_owned(),
            date: date(2026, 5, 9),
            creature,
        });
        Card::Eras(eras)
    };
    let none = [
        (
            "eras without deepseek",
            eras_card(
                vec![opus(&[1, 2]), glm(&[3, 4]), qwen(&[5, 6]), gpt(&[7, 8])],
                true,
            ),
        ),
        (
            "eras whose one-day guest is deepseek",
            fling_of(Family::DeepSeek),
        ),
        ("eras whose one-day guest is glm", fling_of(Family::Glm)),
        ("bill", bill_card(true)),
        ("poster", poster_card(true, &["a", "b", "c"])),
        ("goodbye", goodbye_card(true)),
    ];
    for (name, card) in none {
        assert_eq!(cast_of(&card), Vec::<Family>::new(), "{name}");
    }
    let whales = cast_of(&eras_card(
        vec![opus(&[1, 2, 3]), deepseek(&[4, 5, 6, 7]), glm(&[8, 9])],
        true,
    ));
    assert!(!whales.is_empty(), "the deepseek floor's whale is drawn");
    assert!(
        whales.iter().all(|family| *family == Family::DeepSeek),
        "{whales:?}"
    );
    // The compactor has Clawd alone.
    drop(super::cast::take_drawn());
    for size in [SMALL, WIDE, (250, 67)] {
        for (t, beat) in [(0, 0), (1_200, 1_200), (2_600, 2_600), (Shot::SETTLED, 0)] {
            let mut stage = Stage::new(size.0, size.1, Moment { t, beat }, false);
            super::compactor::draw(&mut stage, 2026, 10);
        }
    }
    assert_eq!(super::cast::take_drawn(), Vec::<Family>::new(), "compactor");
}

#[test]
fn the_compactor_runs_its_gauge_up_and_names_what_it_packed() {
    use super::compactor::{cartridge_lines, gauge, plain, running_line};
    assert_eq!(running_line(2026, 0), "✻ Compacting 2026...");
    assert_eq!(running_line(2027, 120), "✶ Compacting 2027...");
    assert_eq!(running_line(2026, 240), "✳ Compacting 2026...");
    assert_eq!(running_line(2026, 360), "✢ Compacting 2026...");
    assert_eq!(running_line(2026, 480), "✻ Compacting 2026...");
    assert_eq!(
        cartridge_lines(2026, 10),
        ["✦ 2026 · IN CONTEXT ✦", "10 memories kept"]
    );
    assert_eq!(cartridge_lines(2027, 3)[1], "3 memories kept");
    // The press runs 2 300 ms; the gauge is full from then on.
    assert_eq!((gauge(0), gauge(1_150), gauge(2_299)), (0, 50, 99));
    assert_eq!(
        (gauge(2_300), gauge(3_000), gauge(Shot::SETTLED)),
        (100, 100, 100)
    );
    let text = |t: u64| -> Vec<String> {
        plain(2026, 10, t, t)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    };
    assert_eq!(text(0), ["✻ Compacting 2026..."]);
    assert_eq!(text(2_999), ["✻ Compacting 2026..."]);
    assert_eq!(text(3_000), ["✦ 2026 · IN CONTEXT ✦", "10 memories kept"]);
    assert_eq!(
        text(Shot::SETTLED),
        ["✦ 2026 · IN CONTEXT ✦", "10 memories kept"]
    );
}

#[test]
fn the_compactor_draws_at_every_size_on_both_tiers_without_a_panic() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in SIZES.into_iter().chain([(1, 1), (40, 10), (79, 21)]) {
            for (t, beat) in [(0, 0), (1_200, 1_200), (2_600, 2_600), (Shot::SETTLED, 0)] {
                let mut stage = Stage::new(size.0, size.1, Moment { t, beat }, false);
                let (x, y) = super::compactor::draw(&mut stage, 2026, 10);
                if size.0 >= 80 {
                    assert!(
                        (0..i32::from(size.0) * 2).contains(&x)
                            && (0..i32::from(size.1) * 2).contains(&y),
                        "{tier:?} {size:?}: Clawd stands on the stage"
                    );
                }
            }
        }
    }
}
