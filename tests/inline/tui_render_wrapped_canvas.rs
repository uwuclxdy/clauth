//! The picture's canvas: how a cell shows its four pixels, what stays a
//! space, text laid over the picture, light, and the closing lens.

use super::{Canvas, PX};
use crate::testutil::{TierSandbox, buffer_rows};
use crate::tui::theme::{Paint, Tier, scene};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::Line;

const RED: Paint = scene::CLOCK_LED;
const PALE: Paint = scene::CREAM;
const DARK: Paint = scene::SHADOW;

fn shown(canvas: Canvas, cols: u16, rows: u16) -> Buffer {
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    canvas.show(&mut buf, area);
    buf
}

fn cell(buf: &Buffer, x: u16, y: u16) -> (String, Color, Color) {
    let cell = &buf[(x, y)];
    (cell.symbol().to_owned(), cell.fg, cell.bg)
}

/// Inks the pixels of one cell whose bits are set: top left 1, top right 2,
/// bottom left 4, bottom right 8.
fn ink(canvas: &mut Canvas, col: i32, bits: i32, paint: Paint) {
    for (bit, dx, dy) in [(1, 0, 0), (2, 1, 0), (4, 0, 1), (8, 1, 1)] {
        if bits & bit != 0 {
            canvas.blend(col * PX + dx, dy, paint, 1.0);
        }
    }
}

#[test]
fn a_cell_of_one_colour_is_a_space_and_two_make_the_quadrant_that_parts_them() {
    let mut canvas = Canvas::new(16, 1);
    canvas.fill((0, 0), (32, 2), DARK);
    for bits in 0..16 {
        ink(&mut canvas, bits, bits, RED);
    }
    let buf = shown(canvas, 16, 1);
    let (red, dark) = (RED.color(), DARK.color());
    let want = [
        (" ", dark, dark),
        ("▘", red, dark),
        ("▝", red, dark),
        ("▀", red, dark),
        ("▖", red, dark),
        ("▌", red, dark),
        ("▞", red, dark),
        ("▛", red, dark),
        // With the bottom right inked the other half is the glyph.
        ("▛", dark, red),
        ("▞", dark, red),
        ("▌", dark, red),
        ("▖", dark, red),
        ("▀", dark, red),
        ("▝", dark, red),
        ("▘", dark, red),
        (" ", red, red),
    ];
    for (x, (symbol, fg, bg)) in (0..).zip(want) {
        assert_eq!(cell(&buf, x, 0), (symbol.to_owned(), fg, bg), "bits {x}");
    }
}

#[test]
fn a_cell_of_three_colours_keeps_the_one_that_stands_out_and_averages_the_rest() {
    let mut canvas = Canvas::new(1, 1);
    let nearly_dark = scene::INK;
    canvas.fill((0, 0), (2, 2), DARK);
    ink(&mut canvas, 0, 1, PALE);
    ink(&mut canvas, 0, 2, nearly_dark);
    let buf = shown(canvas, 1, 1);
    let rest = Paint::mean(&[nearly_dark, DARK, DARK]);
    assert_eq!(
        cell(&buf, 0, 0),
        ("▘".to_owned(), PALE.color(), rest.color())
    );
}

#[test]
fn a_lit_backdrop_is_all_spaces_on_both_tiers() {
    for tier in [Tier::Full, Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let mut canvas = Canvas::new(40, 10);
        let [top, horizon] = scene::NIGHT;
        canvas.backdrop(0, 20, |_, y| top.mix(horizon, y / 20.0));
        canvas.glow((30.0, 9.0), 8.0, scene::LAMPLIGHT, 0.5);
        canvas.vignette(0.4);
        let buf = shown(canvas, 40, 10);
        assert_eq!(buffer_rows(&buf), vec![" ".repeat(40); 10], "{tier:?}");
        let colours: std::collections::HashSet<_> = buf.content.iter().map(|c| c.bg).collect();
        assert!(colours.len() > 1, "{tier:?}: and not one flat colour");
    }
}

#[test]
fn two_paints_the_compatible_tier_draws_alike_leave_a_space() {
    let _tier = TierSandbox::new(Tier::Compatible);
    let mut canvas = Canvas::new(1, 1);
    let near = DARK.mix(PALE, 0.01);
    assert_ne!(near, DARK);
    assert_eq!(near.color(), DARK.color());
    canvas.fill((0, 0), (2, 2), DARK);
    ink(&mut canvas, 0, 3, near);
    let buf = shown(canvas, 1, 1);
    assert_eq!(
        cell(&buf, 0, 0),
        (" ".to_owned(), DARK.color(), DARK.color())
    );
}

#[test]
fn text_over_a_picture_reads_as_typed_with_plain_cells_round_it() {
    let mut canvas = Canvas::new(14, 1);
    // Every cell half red, half dark.
    canvas.fill((0, 0), (28, 1), RED);
    canvas.fill((0, 1), (28, 2), DARK);
    canvas.label(2, 0, Line::from("space next"));
    let buf = shown(canvas, 14, 1);
    assert_eq!(buffer_rows(&buf), vec!["▀ space next ▀".to_owned()]);
    let between = Paint::mean(&[RED, RED, DARK, DARK]).color();
    for x in 1..13 {
        assert_eq!(buf[(x, 0)].bg, between, "cell {x}");
    }
    assert_eq!(buf[(0, 0)].bg, DARK.color());
}

#[test]
fn faded_words_stand_between_their_colour_and_what_is_under_them() {
    let mut canvas = Canvas::new(4, 1);
    canvas.fill((0, 0), (8, 2), DARK);
    let runs = [("a".to_owned(), PALE), ("b".to_owned(), RED)];
    canvas.words(1, 0, &runs, 0.5);
    let buf = shown(canvas, 4, 1);
    assert_eq!(buffer_rows(&buf), vec![" ab ".to_owned()]);
    assert_eq!(buf[(1, 0)].fg, DARK.mix(PALE, 0.5).color());
    assert_eq!(buf[(2, 0)].fg, DARK.mix(RED, 0.5).color());
}

#[test]
fn drawing_off_the_picture_draws_what_is_on_it_and_never_panics() {
    let mut canvas = Canvas::new(3, 2);
    canvas.fill((-50, -50), (50, 50), DARK);
    canvas.fill((4, 2), (900, 900), RED);
    canvas.fill((5, 3), (1, 1), PALE);
    canvas.blend(-1, 0, PALE, 1.0);
    canvas.blend(0, 4, PALE, 1.0);
    canvas.backdrop(90, 120, |_, _| PALE);
    canvas.glow((1.0, 1.0), 0.0, PALE, 1.0);
    canvas.label(-1, 0, Line::from("no"));
    canvas.label(0, 9, Line::from("no"));
    canvas.label(1, 1, Line::from("cut here"));
    let buf = shown(canvas, 3, 2);
    assert_eq!(buffer_rows(&buf), vec!["   ".to_owned(), " cu".to_owned()]);
    let empty = Canvas::new(0, 0);
    assert_eq!((empty.width(), empty.height()), (0, 0));
    assert_eq!(buffer_rows(&shown(empty, 2, 1)), vec!["  ".to_owned()]);
}

#[test]
fn the_picture_lands_at_its_areas_corner_and_stays_inside_it() {
    let mut canvas = Canvas::new(4, 3);
    canvas.fill((0, 0), (8, 6), RED);
    canvas.label(2, 2, Line::from("hi"));
    let mut buf = Buffer::filled(Rect::new(0, 0, 6, 4), ratatui::buffer::Cell::new("x"));
    canvas.show(&mut buf, Rect::new(1, 1, 3, 2));
    assert_eq!(buffer_rows(&buf), ["xxxxxx", "x   xx", "x   xx", "xxxxxx"]);
}

#[test]
fn the_lens_leaves_a_round_hole_and_hides_the_words_outside_it() {
    let scene = |open: f64| {
        let mut canvas = Canvas::new(21, 9);
        canvas.fill((0, 0), (42, 18), RED);
        canvas.label(0, 0, Line::from("far"));
        canvas.label(10, 4, Line::from("I"));
        canvas.close_on((21, 9), open);
        shown(canvas, 21, 9)
    };
    let house = scene::HOUSE.color();
    let shut = scene(0.0);
    assert_eq!(buffer_rows(&shut), vec![" ".repeat(21); 9]);
    assert!(shut.content.iter().all(|c| c.bg == house), "all dark");

    let half = scene(0.4);
    assert_eq!(half[(10, 4)].symbol(), "I", "what it closes on shows last");
    assert_eq!(
        buffer_rows(&half)[0].trim(),
        "",
        "a corner's words are gone"
    );
    let lit = |x: u16, y: u16| half[(x, y)].bg == RED.color();
    assert!(lit(8, 4) && lit(12, 4) && !lit(0, 4) && !lit(20, 4));

    let open = scene(1.0);
    assert!(open.content.iter().all(|c| c.bg == RED.color()));
    assert_eq!(buffer_rows(&open)[0].trim(), "far");
}
