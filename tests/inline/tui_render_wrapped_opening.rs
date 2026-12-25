//! The opening card's scene: its clock and its sky, what the monitor shows,
//! what a missing model or folder leaves, and that its words stand clear of
//! everything at every size.

use std::collections::BTreeSet;

use super::super::canvas::PX;
use super::super::pen::Spot;
use super::super::speech::{Align, Room, Speech, plain};
use super::super::stage::{Moment, Stage};
use super::{Set, Sky, draw, lamp_stem, window};
use crate::testutil::{TierSandbox, buffer_rows};
use crate::tui::theme::{Tier, scene};
use crate::tui::wrapped::{Family, Opening, Sentence, Shot, opening, opening_data, opening_lines};
use chrono::{NaiveDate, NaiveDateTime};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// The stage of a 120x36 terminal, and of an 80x24 one.
const WIDE: (u16, u16) = (120, 33);
const SMALL: (u16, u16) = (80, 21);

const SETTLED: Moment = Moment {
    t: Shot::SETTLED,
    beat: 0,
};

fn at(hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 1, 3)
        .and_then(|day| day.and_hms_opt(hour, minute, 0))
        .expect("a moment of 2026-01-03")
}

fn card(model: Option<&str>, folder: Option<&str>) -> Opening {
    opening_data(model, folder)
}

/// The opening at `when`, saying nothing of it, so only the picture differs.
fn at_hour(when: NaiveDateTime) -> Opening {
    Opening {
        when,
        ..card(None, None)
    }
}

fn shown(card: &Opening, (cols, rows): (u16, u16), now: Moment, hide: bool) -> Buffer {
    let mut stage = Stage::new(cols, rows, now, hide);
    draw(card, &mut stage).expect("room for the sentences");
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    stage.canvas.show(&mut buf, area);
    buf
}

/// The normal text in `buf`: every run of cells holding no block glyph.
fn typed(buf: &Buffer) -> Vec<String> {
    buffer_rows(buf)
        .iter()
        .flat_map(|row| {
            row.split(['▘', '▝', '▀', '▖', '▌', '▞', '▛'])
                .flat_map(|run| run.split("   "))
                .map(|run| run.trim().to_owned())
                .filter(|run| !run.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_clock_shows_the_hour_it_was_handed() {
    // On the compatible tier a colour is flat, so the digits' pixels count.
    let _tier = TierSandbox::new(Tier::Compatible);
    let led = scene::CLOCK_LED.color();
    let lit = |when: NaiveDateTime| -> usize {
        let buf = shown(&at_hour(when), WIDE, SETTLED, false);
        // The clock stands left of the mascot, under the window.
        (22..30)
            .flat_map(|y| (0..28).map(move |x| (x, y)))
            .map(|at| {
                let cell = &buf[at];
                let inked: usize = match cell.symbol() {
                    "▘" | "▝" | "▖" => 1,
                    "▀" | "▌" | "▞" => 2,
                    "▛" => 3,
                    _ => 0,
                };
                let of = |colour: Color, n: usize| if colour == led { n } else { 0 };
                of(cell.fg, inked) + of(cell.bg, 4 - inked)
            })
            .sum()
    };
    // Counted row by row on the sheet: `1` inks 2+4+2+2+2+2+6 pixels, `:` 4,
    // `2` 5+4+2+3+3+2+7, `0` 5+4+4+5+4+4+5 and `8` as many.
    assert_eq!(lit(at(1, 12)), 20 + 4 + 20 + 26);
    assert_eq!(lit(at(10, 8)), 20 + 31 + 4 + 31 + 31);
}

#[test]
fn the_small_stages_clock_tells_the_hour_in_text_as_the_sentence_does() {
    for (when, hour) in [
        (at(1, 12), "1:12"),
        (at(0, 7), "12:07"),
        (at(12, 58), "12:58"),
        (at(13, 5), "1:05"),
        (at(23, 59), "11:59"),
    ] {
        let buf = shown(&at_hour(when), SMALL, SETTLED, false);
        let clock = typed(&buf).into_iter().filter(|run| run.contains(':'));
        assert_eq!(clock.collect::<Vec<_>>(), [hour], "{when}");
    }
}

#[test]
fn the_sky_is_the_hours() {
    for (hour, minute, sky) in [
        (0, 0, Sky::Night),
        (4, 59, Sky::Night),
        (5, 0, Sky::Dawn),
        (7, 59, Sky::Dawn),
        (8, 0, Sky::Day),
        (16, 59, Sky::Day),
        (17, 0, Sky::Dusk),
        (19, 59, Sky::Dusk),
        (20, 0, Sky::Night),
        (23, 59, Sky::Night),
    ] {
        assert_eq!(Sky::at(hour), sky, "{hour}:{minute:02}");
        let buf = shown(&at_hour(at(hour, minute)), WIDE, SETTLED, false);
        // In the window's top left corner, under the same vignette each time.
        let bg = buf[(60, 0)].bg;
        let night = shown(&at_hour(at(1, 12)), WIDE, SETTLED, false)[(60, 0)].bg;
        assert_eq!(bg == night, sky == Sky::Night, "{hour}:{minute:02}");
    }
}

#[test]
fn the_monitor_names_the_folder_once_the_sentence_does_and_hides_it_with_it() {
    let opening = card(Some("opus 4.5"), Some("dotfiles"));
    let typed_at = |t: u64, hide: bool| {
        let now = Moment { t, beat: 0 };
        typed(&shown(&opening, WIDE, now, hide))
    };
    // Its word lands at 3 518 ms; the model heads the code until then.
    assert_eq!(typed_at(3_517, false), ["opus 4.5"]);
    assert_eq!(typed_at(3_700, false), ["dotfiles"]);
    assert_eq!(typed_at(Shot::SETTLED, false), ["dotfiles"]);
    assert_eq!(typed_at(Shot::SETTLED, true), ["a secret project"]);

    let small = |hide: bool| typed(&shown(&opening, SMALL, SETTLED, hide));
    assert_eq!(
        small(false),
        [
            "you, opus 4.5, and a folder called dotfiles.",
            "dotfiles",
            "1:12"
        ]
    );
    assert_eq!(
        small(true),
        [
            "you, opus 4.5, and a secret project.",
            "a secret project",
            "1:12"
        ]
    );
}

#[test]
fn a_name_that_could_reorder_the_monitor_shows_its_escape() {
    // A right-to-left override would reorder the cells after it, and a control
    // character would run the terminal's own commands.
    let name = "\u{202e}gpj.exe";
    let opening = card(Some(name), Some(name));
    let early = typed(&shown(&opening, WIDE, Moment { t: 2_000, beat: 0 }, false));
    assert_eq!(early, [r"\u{202e}gpj.exe"], "the model's name");
    let late = typed(&shown(&opening, WIDE, SETTLED, false));
    assert!(late.iter().any(|run| run == r"\u{202e}gpj.exe"), "{late:?}");
    assert!(
        !late.iter().any(|run| run.contains('\u{202e}')),
        "no cell holds the override: {late:?}"
    );
}

#[test]
fn a_missing_model_or_folder_leaves_no_word_and_no_blank_on_the_monitor() {
    let bare = card(None, None);
    for t in [0, 1_500, Shot::SETTLED] {
        let now = Moment { t, beat: 0 };
        let none: [&str; 0] = [];
        assert_eq!(typed(&shown(&bare, WIDE, now, false)), none, "{t}");
    }
    // The monitor still shows something: the code it was typing.
    let _tier = TierSandbox::new(Tier::Compatible);
    let code: BTreeSet<String> = scene::CODE.map(|p| format!("{:?}", p.color())).into();
    let buf = shown(&bare, WIDE, SETTLED, false);
    let drawn: BTreeSet<String> = (21..28)
        .flat_map(|y| (70..102).map(move |x| (x, y)))
        .flat_map(|at| [buf[at].fg, buf[at].bg])
        .map(|colour| format!("{colour:?}"))
        .collect();
    assert!(code.is_subset(&drawn), "all four lines: {drawn:?}");
    let empty = Opening {
        folder: Some("dotfiles".to_owned()),
        ..card(None, None)
    };
    assert_eq!(
        typed(&shown(&empty, WIDE, SETTLED, false)),
        ["dotfiles"],
        "a folder no sentence names still comes up"
    );
}

#[test]
fn a_name_longer_than_the_monitor_ends_in_an_ellipsis_inside_it() {
    let name = "an-unreasonably-long-folder-name-somebody-really-has";
    let buf = shown(&card(None, Some(name)), WIDE, SETTLED, false);
    let label: Vec<String> = typed(&buf)
        .into_iter()
        .filter(|run| run.ends_with('…'))
        .collect();
    assert_eq!(label, ["an-unreasonably-long…".to_owned()]);
}

#[test]
fn the_last_moving_frame_is_the_settled_one_and_only_idle_things_move_after_it() {
    let opening = opening(Some("opus 4.5"), Some("dotfiles"));
    let end = opening.motion_ms(false);
    let card = opening_data(Some("opus 4.5"), Some("dotfiles"));
    for size in [WIDE, SMALL] {
        let frame = |t: u64, beat: u64| shown(&card, size, Moment { t, beat }, false);
        assert_eq!(frame(end, 9_000), frame(Shot::SETTLED, 9_000));
        assert_ne!(
            frame(Shot::SETTLED, 0),
            frame(Shot::SETTLED, 4_200),
            "a blink"
        );
        let words = |buf: &Buffer| typed(buf);
        assert_eq!(
            words(&frame(Shot::SETTLED, 0)),
            words(&frame(Shot::SETTLED, 4_200))
        );
    }
}

#[test]
fn the_rows_under_the_desks_edge_are_blank() {
    let opening = card(Some("opus 4.5"), Some("dotfiles"));
    for (size, front) in [(WIDE, 31..33), (SMALL, 19..21)] {
        let rows = buffer_rows(&shown(&opening, size, SETTLED, false));
        for y in front {
            assert_eq!(rows[y], " ".repeat(size.0.into()), "row {y}");
        }
    }
}

/// Stories whose words need more room than the usual one, and one that lacks
/// what the letters need.
fn stories() -> Vec<Opening> {
    let late = |part: &str, model, folder| Opening {
        when: at(12, 58),
        model: None,
        folder: None,
        lines: opening_lines("12:58", part, model, folder),
    };
    vec![
        card(Some("opus 4.5"), Some("dotfiles")),
        card(None, None),
        late("afternoon", Some("deepseek v4 pro"), Some("проект")),
        late("evening", Some("opus 4.5"), Some(&"long-name-".repeat(25))),
    ]
}

#[test]
fn at_every_size_the_sentences_have_room_and_nothing_stands_where_they_do() {
    for card in stories() {
        for cols in [80, 87, 88, 119, 120, 160, 200, 250] {
            for rows in [21, 33, 45, 67] {
                for hide in [false, true] {
                    let mut stage = Stage::new(cols, rows, SETTLED, hide);
                    let set = Set::of(&stage);
                    let room = set.room(&stage);
                    let speech = Speech::fit(&card.lines, hide, room, Align::Centre)
                        .unwrap_or_else(|| panic!("{cols}x{rows} {card:?}"));
                    assert!(
                        set.monitor.0.1 >= room.rows * 2 && set.mascot.y - 5 * set.size >= 0,
                        "the furniture stands under the window"
                    );
                    let rim = lamp_stem(&mut stage, &set, &speech);
                    let half = 14 * set.grown;
                    let shade = (
                        (set.lamp - half, rim - 6 * set.grown),
                        (set.lamp + half, rim),
                    );
                    assert!(!speech.covers(shade.0, shade.1), "{cols}x{rows}: the lamp");

                    // Through the window itself: where a word will stand there
                    // is sky, no star, moon, sun or cloud.
                    for sky in [Sky::Night, Sky::Day, Sky::Dusk] {
                        let mut stage = Stage::new(cols, rows, SETTLED, hide);
                        window(&mut stage, &set, sky, &speech);
                        let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
                        let area = buf.area;
                        stage.canvas.show(&mut buf, area);
                        let (low, high) = if cols < 88 { (2, cols - 2) } else { (0, cols) };
                        for at in area.positions().filter(|p| (low..high).contains(&p.x)) {
                            let (x, y) = (i32::from(at.x) * 2, i32::from(at.y) * 2);
                            let under_a_word =
                                [(0, 0), (1, 0), (0, 1), (1, 1)].iter().all(|(dx, dy)| {
                                    let (x, y) = (x + dx, y + dy);
                                    y < set.sill && speech.covers((x, y), (x + 1, y + 1))
                                });
                            if !under_a_word {
                                continue;
                            }
                            let cell = &buf[at];
                            assert_eq!(cell.symbol(), " ", "{cols}x{rows} {sky:?} {at:?}");
                            let Color::Rgb(r, ..) = cell.bg else {
                                panic!("the full tier")
                            };
                            assert!(r < 170, "{cols}x{rows} {sky:?} {at:?}: {:?}", cell.bg);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn every_size_draws_whole_and_answers_where_the_mascot_stands() {
    for card in stories() {
        for cols in [80, 119, 120, 160, 250] {
            for rows in [21, 32, 43, 67] {
                let mut stage = Stage::new(cols, rows, SETTLED, false);
                let set = Set::of(&stage);
                let heart = draw(&card, &mut stage).expect("room");
                let Spot { x, y } = set.mascot;
                assert_eq!(heart, (x, y - 3 * set.size), "{cols}x{rows}");
                assert!(
                    (0..i32::from(cols) * 2).contains(&heart.0)
                        && (0..i32::from(rows) * 2).contains(&heart.1)
                );
            }
        }
    }
}

#[test]
fn a_sentence_no_window_can_hold_is_left_to_normal_text_alone() {
    let name = "\u{1}".repeat(255);
    let card = card(None, Some(&name));
    let mut stage = Stage::new(SMALL.0, SMALL.1, SETTLED, false);
    assert_eq!(draw(&card, &mut stage), None);
}

#[test]
fn a_bare_opening_places_its_sentence_as_a_single_sentence() {
    let bare = card(None, None);
    let with_empty_second = Opening {
        lines: vec![bare.lines[0].clone(), Sentence::default()],
        ..bare.clone()
    };

    // Drawn through `opening::draw` at both 120x36 (stage WIDE) and 80x24
    // (stage SMALL): the single sentence sits centred with no row or gap
    // reserved for a second sentence, whereas adding an empty second sentence
    // shifts the words up.
    for size in [WIDE, SMALL] {
        let bare_buf = shown(&bare, size, SETTLED, false);
        let shifted_buf = shown(&with_empty_second, size, SETTLED, false);
        assert_ne!(
            bare_buf, shifted_buf,
            "{size:?}: bare opening must not reserve a gap for a second sentence"
        );

        let stage = Stage::new(size.0, size.1, SETTLED, false);
        let room = Set::of(&stage).room(&stage);
        let speech = Speech::fit(&bare.lines, false, room, Align::Centre).expect("fits");
        let covered_rows: Vec<i32> = (0..room.rows * PX)
            .filter(|y| {
                (room.col * PX..(room.col + room.cols) * PX)
                    .any(|x| speech.covers((x, *y), (x + 1, *y + 1)))
            })
            .collect();
        let first_y = *covered_rows.first().expect("covered");
        let last_y = *covered_rows.last().expect("covered");
        let below = (room.rows * PX - 1) - last_y;
        assert!(
            (first_y - below).abs() <= PX,
            "{size:?}: single sentence centred in window (above={first_y}, below={below})"
        );
    }

    // In a room too short for letters, normal text also shifts if an empty
    // second sentence is present.
    let tight = Room {
        col: 2,
        row: 1,
        cols: 78,
        rows: 3,
    };
    let single = Speech::fit(&bare.lines, false, tight, Align::Centre).expect("fits");
    let double = Speech::fit(&with_empty_second.lines, false, tight, Align::Centre);
    assert!(
        double.is_none()
            || (tight.row * PX..(tight.row + tight.rows) * PX).any(|y| {
                (tight.col * PX..(tight.col + tight.cols) * PX).any(|x| {
                    single.covers((x, y), (x + 1, y + 1))
                        != double.as_ref().unwrap().covers((x, y), (x + 1, y + 1))
                })
            }),
        "tight room distinguishes one sentence from two"
    );

    // Plain text: the sentence alone, with no blank row under it.
    let rows: Vec<String> = plain(&bare.lines, false, 72)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(rows, ["it started on jan 3, at 1:12 in the morning."]);
}

#[test]
fn the_models_own_colour_heads_the_code_it_writes() {
    let mut opening = card(Some("deepseek v4 pro"), Some("dotfiles"));
    opening.model = Some(("deepseek v4 pro".to_owned(), Family::DeepSeek));
    let now = Moment { t: 2_000, beat: 0 };
    let buf = shown(&opening, WIDE, now, false);
    assert_eq!(typed(&buf), ["deepseek v4 pro"]);
}
