//! Small things more than one scene draws: a glint, a framed plate, a line of
//! normal text centred or set against an edge, and the hash that scatters
//! what a scene strews about.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::panes::line_cells;
use super::canvas::Canvas;
use super::letters::{self, Ink, Size};

/// A share of one, the same for a `seed` on every frame.
pub(super) fn scatter(seed: u32) -> f64 {
    let h = seed.wrapping_mul(0x9E37_79B1);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    f64::from((h ^ (h >> 15)) >> 8) / f64::from(1u32 << 24)
}

/// Enamel shade above a widening pool of light. The bulb lights the wall
/// first, not the face and words that will stand in front of it.
pub(super) fn pendant(canvas: &mut Canvas, (x, rim): (i32, i32), s: i32, top: i32, shade: Paint) {
    let depth = (rim - top).max(1);
    let point = (f64::from(x), f64::from(rim + 1));
    canvas.glow(point, f64::from(7 * s), scene::LAMP, 0.38);
    canvas.glow(point, f64::from(3 * s), scene::LAMP_RIM, 0.88);
    for y in top..rim {
        let along = f64::from(y - top) / f64::from(depth);
        let half = s * 2 + 4 * s * (y - top) / depth;
        for dx in -half..half {
            let off = f64::from(dx) / f64::from(half);
            let centre = (-off).mul_add(off, 1.0);
            let enamel = shade
                .shaded((1.0 - centre) * 0.32)
                .lit(scene::MINT, centre * along * 0.5);
            canvas.blend(x + dx, y, enamel, 1.0);
        }
    }
    canvas.fill((x - 6 * s, rim - 1), (x + 6 * s, rim), shade);
    canvas.fill((x - 5 * s, rim), (x + 5 * s, rim + 1), scene::SHADE_RIM);
    canvas.fill((x - 2 * s, rim), (x + 2 * s, rim + 1), scene::WHITE);
}

/// A four-armed glint on pixel `x`, `y`, its arms `arm` pixels long.
pub(super) fn glint(canvas: &mut Canvas, (x, y): (i32, i32), arm: i32, paint: Paint, alpha: f64) {
    canvas.blend(x, y, paint, alpha);
    for reach in 1..=arm {
        let fade = alpha * (1.0 - f64::from(reach) / f64::from(arm + 1));
        for (dx, dy) in [(reach, 0), (-reach, 0), (0, reach), (0, -reach)] {
            canvas.blend(x + dx, y + dy, paint, fade);
        }
    }
}

/// A plate from `x0`, `y0` up to `x1`, `y1`: `face` inside a `rim` this many
/// pixels thick.
pub(super) fn plate(
    canvas: &mut Canvas,
    (x0, y0): (i32, i32),
    (x1, y1): (i32, i32),
    thick: i32,
    face: Paint,
    rim: Paint,
) {
    canvas.fill((x0, y0), (x1, y1), rim);
    canvas.fill((x0 + thick, y0 + thick), (x1 - thick, y1 - thick), face);
}

/// Pixel columns `words` take in `size` letters, a space of that size between
/// two; `None` when the letters lack one of their characters.
pub(super) fn lettered(words: &str, size: Size) -> Option<i32> {
    let mut columns = 0;
    for (nth, word) in words.split(' ').enumerate() {
        if nth > 0 {
            columns += size.space();
        }
        columns += letters::width(word, size)?;
    }
    Some(columns)
}

/// Draws `words` in `size` letters from pixel `x`, their capitals' tops on
/// pixel row `y`, as [`lettered`] measures them.
pub(super) fn letter(canvas: &mut Canvas, (x, y): (i32, i32), words: &str, size: Size, ink: Ink) {
    let mut at = x;
    for word in words.split(' ') {
        letters::draw(canvas, (at, y), word, size, ink);
        at += letters::width(word, size).unwrap_or(0) + size.space();
    }
}

/// One run of normal text in `paint`, bold.
pub(super) fn text(words: &str, paint: Paint) -> Line<'static> {
    Line::from(Span::styled(
        words.to_owned(),
        Style::new().fg(paint.color()).bold(),
    ))
}

/// How many cells `line` takes.
pub(super) fn cells(line: &Line<'_>) -> i32 {
    i32::try_from(line_cells(line)).unwrap_or(i32::MAX)
}

/// Lays `line` on `row`, centred between the columns `from` and `to`.
pub(super) fn centred(canvas: &mut Canvas, (from, to): (i32, i32), row: i32, line: Line<'static>) {
    let col = from + (to - from - cells(&line)).max(0) / 2;
    canvas.label(col, row, line);
}

/// Lays `line` on `row`, its last cell on column `end`.
pub(super) fn flush_right(canvas: &mut Canvas, end: i32, row: i32, line: Line<'static>) {
    let col = (end + 1 - cells(&line)).max(0);
    canvas.label(col, row, line);
}
