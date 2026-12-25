//! The two letter faces: every character they promise, that no two can be
//! taken for each other, the doubled sizes, and how a word is inked.

use std::collections::BTreeSet;

use super::{
    CAPTION, CAPTION_SHEET, DISPLAY, DISPLAY_SHEET, Face, Ink, SMALL, SMALL_SHEET, Size, draw,
    width,
};
use crate::tui::render::wrapped::canvas::Canvas;
use crate::tui::theme::scene;

/// Every character a sentence may be set in large.
const PROMISED: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\
                        .,:;'\"!?$+-%/()&_#";

/// `glyph`'s rows, `#` for an inked pixel, trimmed to its own box.
fn rows(face: &Face, c: char) -> Vec<String> {
    let glyph = face.glyphs.get(&c).expect("a glyph");
    (0..face.cap + face.tail)
        .map(|y| {
            (0..glyph.width)
                .map(|x| {
                    if glyph.ink.contains(&(x, y)) {
                        '#'
                    } else {
                        '.'
                    }
                })
                .collect()
        })
        .collect()
}

#[test]
fn both_faces_hold_exactly_the_promised_characters() {
    let promised: BTreeSet<char> = PROMISED.chars().collect();
    assert_eq!(promised.len(), 26 * 2 + 10 + 18);
    for face in [&*DISPLAY, &*SMALL] {
        let held: BTreeSet<char> = face.glyphs.keys().copied().collect();
        assert_eq!(held, promised);
        for (c, glyph) in &face.glyphs {
            assert!(!glyph.ink.is_empty(), "{c:?} is blank");
        }
    }
}

/// A sheet one pixel out of true would read as another letter.
#[test]
fn every_row_of_a_sheet_lines_up_under_its_letters() {
    for (sheet, height) in [(DISPLAY_SHEET, 9), (SMALL_SHEET, 8), (CAPTION_SHEET, 6)] {
        let lines: Vec<&str> = sheet.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines.len() % (height + 1), 0, "whole bands");
        for band in lines.chunks(height + 1) {
            let [names, rows @ ..] = band else {
                unreachable!("a band has a line of names")
            };
            let widths =
                |row: &str| -> Vec<usize> { row.split_whitespace().map(str::len).collect() };
            let want = widths(rows[0]);
            assert_eq!(names.split_whitespace().count(), want.len(), "{names}");
            for row in rows {
                assert_eq!(widths(row), want, "{names}: {row}");
                assert!(row.chars().all(|c| matches!(c, '#' | '.' | ' ')), "{row}");
            }
        }
    }
}

/// The pairs a reader mixes up stand at least three pixels apart, however the
/// two are lined up.
#[test]
fn no_two_characters_can_be_taken_for_each_other() {
    let apart = |a: &[String], b: &[String], shift: usize| -> usize {
        let at = |rows: &[String], x: Option<usize>, y: usize| {
            x.and_then(|x| rows[y].as_bytes().get(x)) == Some(&b'#')
        };
        (0..a.len())
            .flat_map(|y| (0..14usize).map(move |x| (x, y)))
            .filter(|(x, y)| at(a, Some(*x), *y) != at(b, x.checked_sub(shift), *y))
            .count()
    };
    for (name, face) in [("display", &*DISPLAY), ("small", &*SMALL)] {
        let chars: Vec<char> = PROMISED.chars().collect();
        for (i, a) in chars.iter().enumerate() {
            for b in &chars[i + 1..] {
                let (ra, rb) = (rows(face, *a), rows(face, *b));
                let closest = (0..3)
                    .flat_map(|shift| [apart(&ra, &rb, shift), apart(&rb, &ra, shift)])
                    .min()
                    .expect("a distance");
                // A comma is a point with a tail, a semicolon a colon with one.
                let least = match (a, b) {
                    ('.', ',' | '\'') | (',' | '\'' | '.', _) | (':', ';') => 1,
                    _ => 3,
                };
                assert!(closest >= least, "{name}: {a} and {b} are {closest} apart");
            }
        }
    }
}

#[test]
fn the_caption_face_holds_its_marks_and_stands_them_on_one_baseline() {
    let held: BTreeSet<char> = CAPTION.glyphs.keys().copied().collect();
    let wanted: BTreeSet<char> = "abcdefghijklmnopqrstuvwxyz0123456789.,:'".chars().collect();
    assert_eq!(held, wanted);
    let inked = |c: char, y: usize| {
        rows(&CAPTION, c)
            .get(y)
            .is_some_and(|row| row.contains('#'))
    };
    for c in "acemnorsuvwxz".chars() {
        assert!(inked(c, 1), "{c:?}: x-height starts on row 1");
        assert!(inked(c, 4), "{c:?}: stands on the baseline");
        assert!(!inked(c, 0), "{c:?}: no ascender");
        assert!(!inked(c, 5), "{c:?}: no descender");
    }
    for c in "bdfhklt".chars() {
        assert!(inked(c, 0), "{c:?}: ascender reaches row 0");
        assert!(inked(c, 4), "{c:?}: stands on the baseline");
        assert!(!inked(c, 5), "{c:?}: no descender");
    }
    for c in "gjpqy".chars() {
        assert!(inked(c, 4), "{c:?}: bowl stands on the baseline");
        assert!(inked(c, 5), "{c:?}: descender reaches row 5");
    }
    for c in "0123456789".chars() {
        assert!(inked(c, 0) && inked(c, 4), "{c:?}: full height");
    }
}

#[test]
fn caption_look_alikes_differ_by_at_least_three_pixels() {
    let apart = |a: &[String], b: &[String], shift: usize| -> usize {
        let at = |rows: &[String], x: Option<usize>, y: usize| {
            x.and_then(|x| rows[y].as_bytes().get(x)) == Some(&b'#')
        };
        (0..a.len())
            .flat_map(|y| (0..10usize).map(move |x| (x, y)))
            .filter(|(x, y)| at(a, Some(*x), *y) != at(b, x.checked_sub(shift), *y))
            .count()
    };
    for (a, b) in [
        ('a', 'e'),
        ('a', 'o'),
        ('e', 'o'),
        ('c', 'e'),
        ('c', 'o'),
        ('r', 'n'),
        ('s', 'e'),
        ('y', 'g'),
        ('b', 'h'),
        ('i', 'l'),
        ('u', 'v'),
        ('v', 'w'),
    ] {
        let (ra, rb) = (rows(&CAPTION, a), rows(&CAPTION, b));
        let closest = (0..3)
            .flat_map(|shift| [apart(&ra, &rb, shift), apart(&rb, &ra, shift)])
            .min()
            .expect("a distance");
        assert!(closest >= 3, "caption: {a} and {b} are {closest} apart");
    }
}

/// The marks that tell the notorious ones apart, by hand.
#[test]
fn the_look_alikes_carry_the_mark_that_parts_them() {
    for (face, dot) in [(&*DISPLAY, 3), (&*SMALL, 2)] {
        let row = |c: char, y: usize| rows(face, c)[y].clone();
        let foot = usize::try_from(face.cap - 1).expect("a cap height");
        assert_eq!(row('T', foot), "...##...", "a T has no foot");
        assert_eq!(row('1', foot), "######", "a 1 stands on one");
        assert_eq!(row('1', 0), "..##..", "and has no bar over it");
        assert_eq!(row('I', 0), "######", "an I has both");
        assert!(row('l', foot).starts_with(".#"), "an l turns at its foot");
        assert_eq!(row('0', dot), "##.#.##", "a 0 has a dot");
        assert_eq!(row('O', 2), "##....##", "an O is hollow");
        assert!(row('5', 0).starts_with("##"), "a 5 has a square corner");
        assert!(row('S', 0).starts_with(".#"), "an S a round one");
        assert!(row('S', 1).ends_with("##"), "an S hooks back at its top");
        assert!(row('5', 1).ends_with('.'), "where a 5 is flat");
        assert!(row('Z', dot).contains("####"), "a Z is barred");
        assert!(!row('2', dot).contains("####"), "a 2 is not");
        assert!(row('B', 0).starts_with("##"), "a B has a straight back");
        assert!(row('B', 1).ends_with("#."), "its top bowl stops short");
        assert!(row('8', 0).starts_with(".#"), "an 8 a round one");
        assert_eq!(row('$', 0), "...##...", "a dollar's stem runs out on top");
        assert_eq!(row('$', 6), "...##...", "and below");
        assert!(row('M', 0).len() > row('N', 0).len(), "an M is the wider");
    }
}

#[test]
fn a_words_width_counts_its_letters_and_the_gaps_between_them() {
    // `i` 2, `t` 5, a gap of 2.
    assert_eq!(width("it", Size::Display), Some(9));
    assert_eq!(width("it", Size::Small), Some(9));
    assert_eq!(width("it", Size::Tight), Some(8), "a gap of 1");
    assert_eq!(width("it", Size::Huge), Some(18));
    assert_eq!(width("it", Size::Large), Some(18));
    assert_eq!(width("", Size::Display), Some(0));
    for lacking in ["проект", "猫", "🦀", "a b", "é", "a~"] {
        for size in Size::ALL {
            assert_eq!(width(lacking, size), None, "{lacking} in {size:?}");
        }
    }
}

#[test]
fn sizes_run_from_the_tallest_down() {
    let caps = Size::ALL.map(Size::cap);
    assert_eq!(caps, [14, 12, 7, 6, 6]);
}

/// The pixels `text` changes at `size`, put one in and one down: rows of `#`,
/// `s` for its shadow and `.`, `cols` wide.
fn inked(text: &str, size: Size, cols: i32) -> Vec<String> {
    let mut canvas = Canvas::new(20, 12);
    let ink = Ink {
        paint: scene::CREAM,
        alpha: 1.0,
        shadow: true,
    };
    draw(&mut canvas, (1, 1), text, size, ink);
    let shadow = scene::HOUSE.mix(scene::SHADOW, 0.85);
    (0..canvas.height())
        .map(|y| {
            (0..cols)
                .map(|x| match canvas.painted(x, y) {
                    paint if paint == scene::HOUSE => '.',
                    paint if paint == shadow => 's',
                    _ => '#',
                })
                .collect::<String>()
        })
        .collect()
}

#[test]
fn a_letter_lands_where_it_is_put_and_its_shadow_falls_one_pixel_off() {
    let drawn = inked("j", Size::Small, 7);
    assert_eq!(
        drawn[..11],
        [
            ".......", //
            "...##..", "....ss.", "...##..", "...##s.", "...##s.", "...##s.", "...##s.", ".###ss.",
            "..sss..", ".......",
        ]
    );
    assert!(drawn[11..].iter().all(|row| row == "......."));
}

#[test]
fn a_doubled_letter_keeps_its_square_ends_and_steps_its_slopes_finer() {
    assert_eq!(width("/", Size::Huge), Some(12));
    let huge = inked("/", Size::Huge, 13);
    // `....##` twice, then `...##.` and `..##..`: the end is square, the
    // straight part doubles, and where the stroke slants the lower half of a
    // row steps on toward the next, where its upper half still leans back.
    let ink = |row: usize| huge[row].replace('s', ".");
    assert_eq!(ink(0), ".............");
    assert_eq!(ink(1), ".........####");
    assert_eq!(ink(2), ".........####");
    assert_eq!(ink(3), ".........####");
    assert_eq!(ink(4), "........####.");
    assert_eq!(ink(5), "........####.");
    assert_eq!(ink(6), "......####...");
    let point = inked(".", Size::Large, 8);
    assert_eq!(
        point[10..16],
        [
            "........", //
            ".####...", ".####...", "...ssss.", "...ssss.", "........",
        ]
    );
}
