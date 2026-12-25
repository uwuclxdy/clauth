//! How sentences are set: the letters they take, the fall to normal text,
//! where they break, that no word leaves its room or stands on another, and
//! how they land.

use super::super::canvas::{Canvas, PX};
use super::super::letters::Size;
use super::{Align, Form, Placed, Room, Speech, plain};
use crate::testutil::{TierSandbox, buffer_rows};
use crate::tui::theme::{Tier, scene};
use crate::tui::wrapped::{Delivery, Family, Sentence, Tone, opening_lines};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;

fn room(cols: i32, rows: i32) -> Room {
    Room {
        col: 2,
        row: 1,
        cols,
        rows,
    }
}

fn say(text: &str) -> Sentence {
    Sentence::default().say(text, Tone::Cream)
}

fn fit(sentences: &[Sentence], cols: i32, rows: i32) -> Option<Speech> {
    Speech::fit(sentences, false, room(cols, rows), Align::Centre)
}

/// The speech's lines, top to bottom: each its form and its words, joined by
/// their own spaces.
fn lines(speech: &Speech, sentences: &[Sentence]) -> Vec<(Form, String)> {
    let mut out: Vec<(i32, Form, String)> = Vec::new();
    for word in &speech.words {
        let (sentence, nth) = word.said;
        let gap = sentences[sentence].words(false)[nth].gap;
        let text: String = word.runs.iter().map(|run| run.text.as_str()).collect();
        match out.last_mut() {
            Some((y, _, line)) if *y == word.y => {
                line.push_str(&" ".repeat(gap));
                line.push_str(&text);
            }
            _ => out.push((word.y, word.form, text)),
        }
    }
    out.into_iter()
        .map(|(_, form, line)| (form, line))
        .collect()
}

fn opening(folder: &str) -> Vec<Sentence> {
    opening_lines("1:12", "morning", Some("opus 4.5"), Some(folder))
}

/// The opening when the history starts inside the year.
fn first_memory(folder: &str) -> Vec<Sentence> {
    vec![
        Sentence::default()
            .say("the first thing i remember is jan 3, ", Tone::Cream)
            .say("12:09", Tone::Gold)
            .say(" in the morning.", Tone::Cream),
        Sentence::default()
            .say("you, ", Tone::Moon)
            .say("opus 4.5,", Tone::Family(Family::Claude))
            .say(" and a folder called ", Tone::Moon)
            .folder(folder, Tone::Gold)
            .say(".", Tone::Gold),
    ]
}

/// The night Hours card's setup and personal count.
fn night_hours() -> Vec<Sentence> {
    vec![
        Sentence::default()
            .say("most people are asleep at ", Tone::Moon)
            .say("3am", Tone::Gold)
            .say(".", Tone::Moon),
        Sentence::default()
            .say("you typed ", Tone::Cream)
            .say("952", Tone::Gold)
            .say(" prompts.", Tone::Cream),
    ]
}

/// The distinct pixel rows `speech`'s words in `form` start on, top first.
fn line_tops(speech: &Speech, form: Form) -> Vec<i32> {
    let mut tops: Vec<i32> = speech
        .words
        .iter()
        .filter(|word| word.form == form)
        .map(|word| word.y)
        .collect();
    tops.sort_unstable();
    tops.dedup();
    tops
}

const DISPLAY: Form = Form::Large(Size::Display);
const SMALL: Form = Form::Large(Size::Small);
const TIGHT: Form = Form::Large(Size::Tight);

#[test]
fn the_first_sentence_takes_the_tallest_letters_that_leave_the_second_readable() {
    let said = opening("dotfiles");
    let line = |form, text: &str| (form, text.to_owned());
    // The opening's window at 120x36, then at 80x24.
    assert_eq!(
        lines(&fit(&said, 108, 21).expect("fits"), &said),
        vec![
            line(DISPLAY, "it started on jan 3,"),
            line(DISPLAY, "at 1:12 in the morning."),
            line(SMALL, "you, opus 4.5, and"),
            line(SMALL, "a folder called dotfiles."),
        ]
    );
    assert_eq!(
        lines(&fit(&said, 78, 11).expect("fits"), &said),
        vec![
            line(SMALL, "it started on jan 3,"),
            line(SMALL, "at 1:12 in the morning."),
            line(Form::Text, "you, opus 4.5, and a folder called dotfiles."),
        ]
    );
    let huge = fit(&said, 214, 42).expect("fits");
    assert_eq!(huge.words[0].form, Form::Large(Size::Huge));
    // Letters pushed together before normal text, where only they fit.
    let late = [say("it started on nov 28, at 12:58 in the afternoon.")];
    let set = fit(&late, 78, 9).expect("fits");
    assert_eq!(
        lines(&set, &late),
        vec![
            line(TIGHT, "it started on nov 28,"),
            line(TIGHT, "at 12:58 in the afternoon."),
        ]
    );
}

#[test]
fn the_longer_opening_keeps_its_lettered_lines_apart_at_80x24() {
    let said = first_memory("tinyrender");
    let speech = Speech::opening(&said, false, room(78, 11)).expect("fits");
    let listed = lines(&speech, &said);
    assert_eq!(listed[0].0, Form::Large(Size::Caption), "{listed:?}");
    assert_eq!(listed[1].0, Form::Large(Size::Caption), "{listed:?}");
    assert_eq!(
        listed[2],
        (
            Form::Text,
            "you, opus 4.5, and a folder called tinyrender.".to_owned()
        )
    );
    let tops = line_tops(&speech, Form::Large(Size::Caption));
    assert_eq!(tops.len(), 2, "{tops:?}");
    assert!(
        tops.windows(2).all(|pair| pair[1] - pair[0] >= 7),
        "caption lines stand apart: {tops:?}"
    );
    let figure = speech
        .words
        .iter()
        .find(|word| word.runs.iter().any(|run| run.text.contains("12:09")))
        .expect("the clock figure");
    assert_eq!(figure.form, Form::Large(Size::Caption));
    assert!(
        figure
            .runs
            .iter()
            .any(|run| run.tone == Tone::Gold && run.text.contains("12:09")),
        "the clock keeps its gold emphasis"
    );
}

#[test]
fn the_hours_headline_keeps_the_personal_line_larger_than_the_setup_at_80x24() {
    let said = night_hours();
    let speech = Speech::headline(&said, false, room(53, 15)).expect("fits");
    let listed = lines(&speech, &said);
    assert_eq!(listed[0].0, Form::Large(Size::Caption), "{listed:?}");
    assert_eq!(listed[1].0, Form::Large(Size::Caption), "{listed:?}");
    for word in speech.words.iter().filter(|word| word.said.0 == 1) {
        match word.form {
            Form::Large(size) => assert!(
                size.cap() > Size::Caption.cap(),
                "the count stays a headline: {listed:?}"
            ),
            Form::Text => panic!("the count stays a headline: {listed:?}"),
        }
    }
    let caption_tops = line_tops(&speech, Form::Large(Size::Caption));
    assert_eq!(caption_tops.len(), 2, "{caption_tops:?}");
    assert!(
        caption_tops.windows(2).all(|pair| pair[1] - pair[0] >= 7),
        "caption lines stand apart: {caption_tops:?}"
    );
    let count_top = speech
        .words
        .iter()
        .filter(|word| word.said.0 == 1)
        .map(|word| word.y)
        .min()
        .expect("the count");
    let setup_last = *caption_tops.last().expect("two lines");
    assert!(
        count_top - setup_last >= 7,
        "a blank row parts the setup from the count: {setup_last} -> {count_top}"
    );
}

#[test]
fn a_sentence_with_a_character_the_letters_lack_shows_whole_in_normal_text() {
    for name in ["проект", "猫", "🦀", "👩‍🚀-notes", "naïve", "a~b"] {
        let said = opening(name);
        let speech = fit(&said, 108, 21).expect("fits");
        let lines = lines(&speech, &said);
        assert_eq!(lines[0].0, DISPLAY, "the other sentence keeps its letters");
        assert_eq!(
            lines.last().expect("lines"),
            &(
                Form::Text,
                format!("you, opus 4.5, and a folder called {name}.")
            )
        );
    }
}

#[test]
fn a_word_wider_than_a_line_of_letters_shows_the_whole_sentence_in_normal_text() {
    let name = "a-folder-name-longer-than-any-line-of-letters-holds-it";
    let said = opening(name);
    let speech = fit(&said, 108, 21).expect("fits");
    assert_eq!(
        lines(&speech, &said).last().expect("lines"),
        &(
            Form::Text,
            format!("you, opus 4.5, and a folder called {name}.")
        )
    );
}

#[test]
fn a_normal_text_word_wider_than_its_room_goes_on_over_more_lines_whole() {
    // Wide characters two cells each, which 21 columns cannot halve.
    let name = "猫".repeat(30);
    let said = [say("so."), say(&name)];
    let speech = fit(&said, 21, 20).expect("fits");
    let cut: Vec<String> = speech
        .words
        .iter()
        .filter(|word| word.said.0 == 1)
        .map(|word| word.runs[0].text.clone())
        .collect();
    assert_eq!(cut, ["猫".repeat(10), "猫".repeat(10), "猫".repeat(10)]);
    assert!(speech.words.iter().all(|word| word.width <= 21 * PX));
    // A joined emoji is one character, never cut in two.
    let crew = "👩‍🚀".repeat(3);
    let speech = fit(&[say(&crew)], 4, 4).expect("fits");
    let cut: Vec<&str> = speech
        .words
        .iter()
        .map(|word| word.runs[0].text.as_str())
        .collect();
    assert_eq!(cut, ["👩‍🚀👩‍🚀", "👩‍🚀"]);
}

#[test]
fn more_than_a_room_holds_fits_nowhere() {
    let long = say(&"word ".repeat(200));
    assert!(fit(std::slice::from_ref(&long), 40, 5).is_none());
    assert!(fit(&[long], 80, 40).is_some());
    assert!(fit(&[say("hi")], 0, 0).is_none());
}

#[test]
fn lines_are_few_and_even_and_break_at_a_comma_before_a_small_word() {
    let text = |said: &str, cols| -> Vec<String> {
        // Forced into normal text, where a column is a cell.
        let said = [say(said)];
        let speech = Speech::set(
            &[said[0].words(false)],
            (Form::Text, Form::Text),
            room(cols, 9),
            Align::Left,
        );
        lines(&speech.expect("fits"), &said)
            .into_iter()
            .map(|(_, line)| line)
            .collect()
    };
    let long = "one two, three four five six";
    assert_eq!(text(long, 40), [long]);
    // Two lines hold it: 14 and 13 cells, not 8 and 19.
    assert_eq!(text(long, 19), ["one two, three", "four five six"]);
    // `c` would leave 7 and 6 cells, the comma 5 and 8: the comma is worth it.
    assert_eq!(text("aa b, c ddd ee", 9), ["aa b,", "c ddd ee"]);
    assert_eq!(text("we kept a folder", 12), ["we kept", "a folder"]);
}

/// `word`'s pixels: its columns and, tails and shadow included, its rows.
fn reach(word: &Placed) -> ((i32, i32), (i32, i32)) {
    (
        (word.x, word.x + word.width),
        (word.y, word.y + word.form.height(1)),
    )
}

#[test]
fn at_every_size_each_word_stands_in_its_room_on_no_other_and_none_is_lost() {
    let stories = [
        opening("dotfiles"),
        opening("проект"),
        opening("an-unreasonably-long-folder-name-somebody-really-has"),
        opening_lines("12:58", "afternoon", Some("deepseek v4 pro"), Some("猫")),
        opening_lines("12:58", "evening", None, None),
    ];
    for said in &stories {
        let want: Vec<String> = said
            .iter()
            .flat_map(|s| s.words(false))
            .map(|word| word.text())
            .collect();
        for cols in (76..=246).step_by(17) {
            for rows in (11..=51).step_by(8) {
                for align in [Align::Left, Align::Centre] {
                    let speech = Speech::fit(said, false, room(cols, rows), align);
                    let speech = speech.unwrap_or_else(|| panic!("{cols}x{rows}: {want:?}"));
                    let got: Vec<String> = speech
                        .words
                        .iter()
                        .map(|w| w.runs.iter().map(|r| r.text.as_str()).collect())
                        .collect();
                    assert_eq!(got, want, "{cols}x{rows}");
                    let boxes: Vec<_> = speech.words.iter().map(reach).collect();
                    for ((x0, x1), (y0, y1)) in &boxes {
                        assert!(
                            *x0 >= 2 * PX
                                && *x1 <= (2 + cols) * PX
                                && *y0 >= PX
                                && *y1 <= (1 + rows) * PX,
                            "{cols}x{rows}: {:?} leaves its room",
                            ((x0, x1), (y0, y1))
                        );
                    }
                    for (i, (xa, ya)) in boxes.iter().enumerate() {
                        for (xb, yb) in &boxes[i + 1..] {
                            let meet = xa.0 < xb.1 && xb.0 < xa.1 && ya.0 < yb.1 && yb.0 < ya.1;
                            assert!(!meet, "{cols}x{rows}: {:?} on {:?}", (xa, ya), (xb, yb));
                        }
                    }
                    for word in speech.words.iter().filter(|w| w.form == Form::Text) {
                        assert_eq!((word.x % PX, word.y % PX), (0, 0), "on whole cells");
                    }
                }
            }
        }
    }
}

#[test]
fn covers_answers_for_the_pixels_a_word_stands_on_and_one_cell_round_it() {
    let speech = fit(&[say("hi")], 20, 5).expect("fits");
    let ((x0, x1), (y0, y1)) = reach(&speech.words[0]);
    assert!(speech.covers((x0, y0), (x1, y1)));
    assert!(speech.covers((x0 - PX - 1, y0), (x0 - PX + 1, y1)));
    assert!(!speech.covers((x0 - 9, y0), (x0 - PX, y1)));
    assert!(!speech.covers((x1 + PX, y0), (x1 + 9, y1)));
    assert!(!speech.covers((x0, y1), (x1, y1 + 9)));
}

fn drawn(speech: &Speech, delivery: &Delivery, t: u64) -> Buffer {
    let mut canvas = Canvas::new(60, 6);
    canvas.fill((0, 0), (120, 12), scene::NIGHT[0]);
    speech.draw(&mut canvas, delivery, t);
    let mut buf = Buffer::empty(Rect::new(0, 0, 60, 6));
    let area = buf.area;
    canvas.show(&mut buf, area);
    buf
}

#[test]
fn words_land_one_after_another_and_the_last_frame_holds_exactly_the_sentence() {
    let said = [Sentence::default()
        .say("a  folder called ", Tone::Moon)
        .folder("проект", Tone::Gold)
        .say(".", Tone::Moon)];
    let speech = fit(&said, 50, 2).expect("fits");
    let delivery = Delivery::of(&said, false);
    // a(1) 100; folder(6) 154; called(6) 154; проект.(7) last.
    assert_eq!(delivery.starts, vec![vec![350, 450, 604, 758]]);
    assert_eq!(delivery.end, 998);
    let text = |t: u64| {
        let rows = buffer_rows(&drawn(&speech, &delivery, t));
        rows.iter().map(|r| r.trim()).collect::<String>()
    };
    assert_eq!(text(349), "");
    assert_eq!(text(350), "", "invisible on its start instant");
    assert_eq!(text(351), "a");
    assert_eq!(text(449), "a");
    assert_eq!(text(450), "a", "the next word has not shown yet");
    assert_eq!(text(451), "a  folder");
    assert_eq!(text(603), "a  folder");
    assert_eq!(text(604), "a  folder", "not yet the third word");
    assert_eq!(text(605), "a  folder called");
    assert_eq!(text(758), "a  folder called", "not yet the last word");
    assert_eq!(text(759), "a  folder called проект.");
    for t in [998, 9_999, u64::MAX] {
        assert_eq!(text(t), "a  folder called проект.");
    }

    // A landing word fades in from nothing; a landed one wears its own tone.
    let colour = |t: u64| {
        let buf = drawn(&speech, &delivery, t);
        let cell = buf.content.iter().find(|c| c.symbol() == "п").expect("п");
        (cell.fg, cell.modifier)
    };
    let under = scene::NIGHT[0];
    let gold = scene::GOLD;
    assert_eq!(
        colour(758 + 60),
        (under.mix(gold, 0.4375).color(), Modifier::BOLD)
    );
    assert_eq!(
        colour(758 + 120),
        (under.mix(gold, 0.75).color(), Modifier::BOLD)
    );
    assert_eq!(colour(998), (gold.color(), Modifier::BOLD));
    let buf = drawn(&speech, &delivery, u64::MAX);
    let stop = buf.content.iter().find(|c| c.symbol() == ".").expect(".");
    assert_eq!(stop.fg, scene::MOONLIT.color(), "each run in its own tone");
}

/// Hand-computed ease-out quadratics at 33 ms frames: `1 - (1 - t/240)^2`.
#[test]
fn a_landing_word_fades_from_invisible_over_240_ms_without_a_jump() {
    let said = [say("проект")];
    let speech = fit(&said, 50, 2).expect("fits");
    let delivery = Delivery::of(&said, false);
    let expect = [
        (33u64, 0.256_093_75),
        (66, 0.474_375),
        (99, 0.654_843_75),
        (132, 0.797_5),
        (165, 0.902_343_75),
        (198, 0.969_375),
        (231, 0.998_593_75),
        (240, 1.0),
    ];
    let under = scene::NIGHT[0];
    let cream = scene::tone(Tone::Cream);
    // At its start instant the word has not shown yet, and its first 33 ms
    // frame is faint rather than a 30 % pop.
    let at_start = drawn(&speech, &delivery, 350);
    assert!(
        at_start.content.iter().all(|c| c.symbol() != "п"),
        "invisible at 350"
    );
    let mut previous = 0.0_f64;
    for (since, landed) in expect {
        let buf = drawn(&speech, &delivery, 350 + since);
        let cell = buf.content.iter().find(|c| c.symbol() == "п").expect("п");
        assert_eq!(cell.fg, under.mix(cream, landed).color(), "+{since} ms");
        assert!(
            landed > previous && landed - previous <= 0.26,
            "+{since} ms: landed {landed} after {previous}"
        );
        previous = landed;
    }
    assert!(expect[0].1 < 0.3, "the first visible frame is faint");
    assert_eq!(previous, 1.0, "at rest at 240 ms");
}

/// Half way in, a faded word can snap to the very index of the sky under it,
/// so on the compatible tier a word lands in its own colour from the start.
#[test]
fn a_landing_word_wears_its_own_colour_at_once_on_the_compatible_tier() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let said = [say("проект")];
    let speech = fit(&said, 50, 2).expect("fits");
    let delivery = Delivery::of(&said, false);
    for t in [350, 410, 470, 589] {
        let buf = drawn(&speech, &delivery, t);
        let cell = buf.content.iter().find(|c| c.symbol() == "п").expect("п");
        assert_eq!(cell.fg, scene::CREAM.color(), "{t}");
    }
}

/// On the compatible tier a large word cannot fade, so it keeps its colour
/// and its two dropped rows until eased into place over 240 ms.
#[test]
fn a_large_word_on_the_compatible_tier_falls_into_place_without_fading() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let said = [say("hi")];
    let speech = fit(&said, 40, 5).expect("fits");
    let delivery = Delivery::of(&said, false);
    let inked = |t: u64| -> (i32, usize) {
        let mut canvas = Canvas::new(60, 6);
        canvas.fill((0, 0), (120, 12), scene::NIGHT[0]);
        speech.draw(&mut canvas, &delivery, t);
        let paint = scene::tone(Tone::Cream);
        let mut top = i32::MAX;
        let mut count = 0;
        for y in 0..canvas.height() {
            for x in 0..canvas.width() {
                if canvas.painted(x, y) == paint {
                    top = top.min(y);
                    count += 1;
                }
            }
        }
        (top, count)
    };
    let (rest, rest_count) = inked(350 + 240);
    assert!(rest_count > 20, "the word is inked");
    let (first, first_count) = inked(350);
    assert_eq!(first_count, rest_count, "full colour from its first frame");
    assert_eq!(first, rest + super::DROP, "dropped two rows at its start");
    let (middle, _) = inked(350 + 120);
    assert!(middle > rest && middle < first, "falls between: {middle}");
}

#[test]
fn a_large_word_wears_its_tone_and_the_words_round_it_theirs() {
    let claude = Tone::Family(Family::Claude);
    let said = [Sentence::default()
        .say("i ", Tone::Cream)
        .say("i", claude)
        .say("i", Tone::Gold)];
    let speech = fit(&said, 40, 5).expect("fits");
    assert_eq!(speech.words[0].form, DISPLAY);
    let buf = drawn(&speech, &Delivery::of(&said, false), u64::MAX);
    for tone in [Tone::Cream, claude, Tone::Gold] {
        // The letter's top pixel row, before it darkens toward its foot.
        let paint = scene::tone(tone).color();
        assert!(
            buf.content.iter().any(|c| c.fg == paint || c.bg == paint),
            "{tone:?}"
        );
    }
}

#[test]
fn plain_sentences_wrap_whole_with_a_blank_row_between_two() {
    let said = opening("проект");
    let rows = |width: u16| -> Vec<String> {
        plain(&said, false, width)
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(
        rows(72),
        [
            "it started on jan 3, at 1:12 in the morning.",
            "",
            "you, opus 4.5, and a folder called проект.",
        ]
    );
    assert_eq!(
        rows(30),
        [
            "it started on jan 3,",
            "at 1:12 in the morning.",
            "",
            "you, opus 4.5, and",
            "a folder called проект.",
        ]
    );
    assert_eq!(
        plain(&said, true, 72)[2].to_string(),
        "you, opus 4.5, and a secret project."
    );
}
