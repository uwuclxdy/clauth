//! The picture a story card is painted on: four pixels to a terminal cell, two
//! across and two down, drawn as quadrant blocks, with normal text laid over
//! it. ratatui's `Canvas` plots points and lines in one colour per cell, so it
//! can neither fill, light nor fade a scene.
//!
//! A cell whose four pixels agree is a space on that colour, never a block
//! glyph, so a copied or read-aloud screen holds words and blanks. Whatever
//! only lights a scene (a sky, a glow, a shade) therefore works a whole cell
//! at a time.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::super::super::theme::{self, Paint, scene};
use super::super::format::grapheme_cell_width;
use super::super::panes::line_cells;

/// Pixels across and down one cell.
pub(super) const PX: i32 = 2;

/// How much wider than it is tall a pixel would have to be to be square:
/// distances across count for this much of one down.
pub(super) const ASPECT: f64 = 0.45;

/// The quadrant glyph whose inked corners are the index's bits: top left 1,
/// top right 2, bottom left 4. The bottom right is never inked: such a split
/// is the same cell with its two colours swapped.
const QUADRANTS: [&str; 8] = [" ", "▘", "▝", "▀", "▖", "▌", "▞", "▛"];

/// A lens closing on a point of the picture: everything outside it is dark.
#[derive(Debug, Clone, Copy)]
struct Iris {
    x: f64,
    y: f64,
    radius: f64,
}

impl Iris {
    fn holds(self, x: f64, y: f64) -> bool {
        self.radius > 0.0 && squared(x - self.x, y - self.y) <= self.radius.powi(2)
    }
}

/// The square of how far `dx` columns and `dy` rows of pixels reach: what a
/// whole picture's pixels are each held against, so no root is taken of it.
pub(super) fn squared(dx: f64, dy: f64) -> f64 {
    squares(dx * ASPECT, dy)
}

#[expect(
    clippy::suboptimal_flops,
    reason = "run per cell per light; `mul_add` is a library call where the target has no FMA"
)]
fn squares(a: f64, b: f64) -> f64 {
    a * a + b * b
}

/// `share` of the way, slow at either end.
pub(super) fn smooth(share: f64) -> f64 {
    let share = share.clamp(0.0, 1.0);
    share * share * 2.0f64.mul_add(-share, 3.0)
}

/// One layer of [`Canvas::aura`]. The shares are of the light's reach.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layer {
    pub(super) paint: Paint,
    /// How much of the paint lies where the layer is whole.
    pub(super) alpha: f64,
    /// How far out it is still whole, and how far out it is gone.
    pub(super) fades: (f64, f64),
    /// How far out its flat disc goes.
    pub(super) disc: f64,
}

#[derive(Debug)]
struct Label {
    at: Position,
    line: Line<'static>,
    cells: u16,
}

#[derive(Debug)]
pub(super) struct Canvas {
    cols: u16,
    rows: u16,
    pixels: Vec<Paint>,
    labels: Vec<Label>,
    iris: Option<Iris>,
    shades: bool,
}

impl Canvas {
    pub(super) fn new(cols: u16, rows: u16) -> Self {
        let cells = usize::from(cols) * usize::from(rows);
        Self {
            cols,
            rows,
            shades: theme::tier() == theme::Tier::Full,
            pixels: vec![scene::HOUSE; cells * 4],
            labels: Vec::new(),
            iris: None,
        }
    }

    /// Whether the terminal has the colours for soft light and shade. The 256
    /// of the compatible tier would break every one into bands of another hue,
    /// so a scene is flat there.
    pub(super) fn shades(&self) -> bool {
        self.shades
    }

    /// Pixels across.
    pub(super) fn width(&self) -> i32 {
        i32::from(self.cols) * PX
    }

    /// Pixels down.
    pub(super) fn height(&self) -> i32 {
        i32::from(self.rows) * PX
    }

    fn pixel_mut(&mut self, x: i32, y: i32) -> Option<&mut Paint> {
        let width = self.width();
        if !(0..width).contains(&x) || !(0..self.height()).contains(&y) {
            return None;
        }
        self.pixels.get_mut(usize::try_from(y * width + x).ok()?)
    }

    /// What one pixel was painted, before its cell is drawn in two colours.
    #[cfg(test)]
    pub(super) fn painted(&self, x: i32, y: i32) -> Paint {
        let at = usize::try_from(y * self.width() + x).expect("a pixel");
        self.pixels[at]
    }

    /// The four pixels of the cell at `col`, `row`, left to right, then down.
    fn cell(&self, col: u16, row: u16) -> [Paint; 4] {
        let width = usize::from(self.cols) * 2;
        let at = usize::from(row) * 2 * width + usize::from(col) * 2;
        [at, at + 1, at + width, at + width + 1]
            .map(|i| self.pixels.get(i).copied().unwrap_or(scene::HOUSE))
    }

    /// Lays `paint` on one pixel at `alpha`.
    pub(super) fn blend(&mut self, x: i32, y: i32, paint: Paint, alpha: f64) {
        if let Some(pixel) = self.pixel_mut(x, y) {
            *pixel = pixel.mix(paint, alpha);
        }
    }

    /// Lays every pixel of `picture` over this one's, its top left on pixel
    /// `x`, `y`: whatever it drew outside its own bounds never shows.
    pub(super) fn paste(&mut self, picture: &Self, (x, y): (i32, i32)) {
        let width = picture.width().max(1);
        for (paint, at) in picture.pixels.iter().zip(0..) {
            self.blend(x + at % width, y + at / width, *paint, 1.0);
        }
    }

    /// Fills the pixels from `x0`, `y0` up to `x1`, `y1`.
    pub(super) fn fill(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), paint: Paint) {
        self.veil((x0, y0), (x1, y1), paint, 1.0);
    }

    /// [`Canvas::fill`] at `alpha`: the pixels under it show through.
    pub(super) fn veil(
        &mut self,
        (x0, y0): (i32, i32),
        (x1, y1): (i32, i32),
        paint: Paint,
        alpha: f64,
    ) {
        for y in y0.max(0)..y1.min(self.height()) {
            for x in x0.max(0)..x1.min(self.width()) {
                self.blend(x, y, paint, alpha);
            }
        }
    }

    /// Repaints every cell of the rows from pixel row `y0` up to `y1`, one
    /// colour to a cell: `paint` gets the cell's column and its middle's
    /// pixel row.
    pub(super) fn backdrop(&mut self, y0: i32, y1: i32, paint: impl Fn(i32, f64) -> Paint) {
        let rows = y0.max(0)..y1.min(self.height());
        for col in 0..i32::from(self.cols) {
            for y in rows.clone() {
                let middle = f64::from(y.div_euclid(PX) * PX) + 1.0;
                let paint = paint(col, middle);
                self.blend(col * PX, y, paint, 1.0);
                self.blend(col * PX + 1, y, paint, 1.0);
            }
        }
    }

    /// Changes every pixel, a cell at a time: `change` gets a pixel and a
    /// weight, `weight` of the cell's middle. A weight of zero changes nothing.
    fn wash(&mut self, weight: impl Fn(f64, f64) -> f64, change: impl Fn(Paint, f64) -> Paint) {
        for row in 0..i32::from(self.rows) {
            for col in 0..i32::from(self.cols) {
                let (x, y) = (col * PX, row * PX);
                let weight = weight(f64::from(x) + 1.0, f64::from(y) + 1.0);
                if weight <= 0.0 {
                    continue;
                }
                // Most cells hold one colour: what it becomes, they all do.
                let mut last = None;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let Some(pixel) = self.pixel_mut(x + dx, y + dy) else {
                        continue;
                    };
                    let changed = match last {
                        Some((from, to)) if from == *pixel => to,
                        _ => change(*pixel, weight),
                    };
                    last = Some((*pixel, changed));
                    *pixel = changed;
                }
            }
        }
    }

    /// A soft light at pixel `x`, `y` reaching `reach` pixel rows, strongest at
    /// its middle and easing to nothing with no edge.
    pub(super) fn glow(&mut self, (x, y): (f64, f64), reach: f64, light: Paint, strength: f64) {
        if reach <= 0.0 || !self.shades {
            return;
        }
        let reach = reach.powi(2);
        self.wash(
            |px, py| {
                let left = 1.0 - squared(px - x, py - y) / reach;
                if left <= 0.0 {
                    return 0.0;
                }
                left * left * strength
            },
            |pixel, weight| pixel.lit(light, weight),
        );
    }

    /// A round light with a body of its own, laid over what is there rather
    /// than added to it, so it keeps its hue on a bright sky: `layers`, the
    /// widest first, round pixel `x`, `y` and gone `reach` pixel rows from it.
    /// The 256 colours lack the steps of a fade: there each layer is one flat
    /// disc, its size full from half the strength on.
    pub(super) fn aura(&mut self, (x, y): (f64, f64), reach: f64, layers: &[Layer], strength: f64) {
        if reach <= 0.0 || strength <= 0.0 {
            return;
        }
        if self.shades {
            self.wash(
                |px, py| 1.0 - squared(px - x, py - y).sqrt() / reach,
                |pixel, left| {
                    layers.iter().fold(pixel, |pixel, layer| {
                        let (whole, gone) = layer.fades;
                        let share = smooth((gone - 1.0 + left) / (gone - whole));
                        pixel.mix(layer.paint, share * layer.alpha * strength)
                    })
                },
            );
            return;
        }
        let grown = (2.0 * strength).min(1.0);
        let across = reach / ASPECT;
        for py in (y - reach) as i32..=(y + reach) as i32 {
            for px in (x - across) as i32..=(x + across) as i32 {
                let far = squared(f64::from(px) + 0.5 - x, f64::from(py) + 0.5 - y);
                let disc = |layer: &&Layer| far <= (reach * layer.disc * grown).powi(2);
                if let Some(layer) = layers.iter().rev().find(disc) {
                    self.blend(px, py, layer.paint, 1.0);
                }
            }
        }
    }

    /// Darkens the picture toward its edges, by `by` in its corners.
    pub(super) fn vignette(&mut self, by: f64) {
        if !self.shades {
            return;
        }
        let (w, h) = (f64::from(self.width()), f64::from(self.height()));
        self.wash(
            |x, y| {
                let (dx, dy) = (2.0 * x / w - 1.0, 2.0 * y / h - 1.0);
                let off = squares(dx, dy) / 2.0;
                off * off * by
            },
            Paint::shaded,
        );
    }

    /// Lays normal text at a cell, over the picture: its cells, and one to
    /// each side, take one plain colour each, so its spaces stay spaces.
    pub(super) fn label(&mut self, col: i32, row: i32, line: Line<'static>) {
        let (Ok(x), Ok(y)) = (u16::try_from(col), u16::try_from(row)) else {
            return;
        };
        if x >= self.cols || y >= self.rows {
            return;
        }
        let cells = u16::try_from(line_cells(&line))
            .unwrap_or(u16::MAX)
            .min(self.cols - x);
        self.labels.push(Label {
            at: Position::new(x, y),
            line,
            cells,
        });
    }

    /// The mean colour of the cell at `col`, `row`, the house colour off the
    /// canvas: what text laid on it fades into.
    pub(super) fn under(&self, col: i32, row: i32) -> Paint {
        let (Ok(x), Ok(y)) = (u16::try_from(col), u16::try_from(row)) else {
            return scene::HOUSE;
        };
        if x < self.cols && y < self.rows {
            Paint::mean(&self.cell(x, y))
        } else {
            scene::HOUSE
        }
    }

    /// [`Canvas::label`] for one run of `text` in `paint`, faded by `alpha`
    /// into the cells it stands on.
    pub(super) fn words(&mut self, col: i32, row: i32, runs: &[(String, Paint)], alpha: f64) {
        let under = self.under(col, row);
        let spans = runs.iter().map(|(text, paint)| {
            let ink = under.mix(*paint, alpha).color();
            Span::styled(text.clone(), Style::new().fg(ink).bold())
        });
        self.label(col, row, spans.collect());
    }

    /// Closes a lens on pixel `x`, `y`: `open` of it is left, from `0.0`
    /// (everything dark) to `1.0` (everything shows).
    pub(super) fn close_on(&mut self, (x, y): (i32, i32), open: f64) {
        let (x, y) = (f64::from(x), f64::from(y));
        let (w, h) = (f64::from(self.width()), f64::from(self.height()));
        let farthest = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
            .iter()
            .map(|(cx, cy)| squared(cx - x, cy - y))
            .fold(0.0, f64::max)
            .sqrt();
        self.iris = (open < 1.0).then_some(Iris {
            x,
            y,
            radius: farthest * open.max(0.0),
        });
    }

    /// Copies the picture into `buf` at `area`'s corner.
    pub(super) fn show(mut self, buf: &mut Buffer, area: Rect) {
        if let Some(iris) = self.iris {
            let width = self.width().max(1);
            for (pixel, at) in self.pixels.iter_mut().zip(0..) {
                let (x, y) = (f64::from(at % width), f64::from(at / width));
                if !iris.holds(x + 0.5, y + 0.5) {
                    *pixel = scene::HOUSE;
                }
            }
        }
        if self.iris.is_none() {
            let labels = std::mem::take(&mut self.labels);
            for label in &labels {
                let x = label.at.x;
                let y = label.at.y;
                let end = x
                    .saturating_add(label.cells)
                    .saturating_add(1)
                    .min(self.cols);
                for col in x.saturating_sub(1)..end {
                    let plain = Paint::mean(&self.cell(col, y));
                    let (px, py) = (i32::from(col) * PX, i32::from(y) * PX);
                    self.fill((px, py), (px + PX, py + PX), plain);
                }
            }
            self.labels = labels;
        }
        for row in 0..self.rows.min(area.height) {
            for col in 0..self.cols.min(area.width) {
                let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) else {
                    continue;
                };
                let (symbol, fg, bg) = split(self.cell(col, row));
                cell.set_symbol(symbol);
                cell.set_style(Style::new().fg(fg).bg(bg));
            }
        }
        for label in &self.labels {
            let (x, y) = (area.x + label.at.x, area.y + label.at.y);
            let room = area.right().saturating_sub(x).min(label.cells);
            if y >= area.bottom() || room == 0 {
                continue;
            }
            // A terminal cannot clip a glyph. Composite only whole graphemes,
            // leaving the already masked quadrants intact at either cut.
            let plain = |col: u16, buf: &mut Buffer| {
                if let Some(cell) = buf.cell_mut((col, y)) {
                    let paint = Paint::mean(&self.cell(col - area.x, label.at.y)).color();
                    cell.set_symbol(" ").set_fg(paint).set_bg(paint);
                }
            };
            let Some(iris) = self.iris else {
                buf.set_line(x, y, &label.line, room);
                continue;
            };
            let middle = |cell: u16| f64::from(i32::from(cell) * PX + 1);
            let mut col = x;
            'label: for span in &label.line.spans {
                for g in span.styled_graphemes(Style::new()) {
                    let width = u16::try_from(grapheme_cell_width(g.symbol)).unwrap_or(u16::MAX);
                    if width == 0 {
                        continue;
                    }
                    let Some(end) = col.checked_add(width).filter(|end| *end <= x + room) else {
                        break 'label;
                    };
                    if (col..end).all(|c| iris.holds(middle(c - area.x), middle(label.at.y))) {
                        plain(col, buf);
                        buf.set_stringn(col, y, g.symbol, usize::from(width), g.style);
                    }
                    col = end;
                }
            }
        }
    }
}

/// How one cell shows its four pixels: a glyph, its colour and the colour
/// behind it. A cell holds two colours, so more are drawn as the split into
/// two that strays least, each half at its average.
fn split(pixels: [Paint; 4]) -> (&'static str, Color, Color) {
    let [first, .., last] = pixels;
    let mut others = pixels.iter().filter(|pixel| **pixel != last);
    let Some(other) = others.next() else {
        let plain = first.color();
        return (" ", plain, plain);
    };
    if others.all(|pixel| pixel == other) {
        let inked = (0..).zip(pixels).filter(|(_, pixel)| *pixel != last);
        return drawn(inked.map(|(i, _)| 1 << i).sum(), *other, last);
    }
    let sides = |mask: usize| {
        let mut inked = [first; 4];
        let mut bare = [first; 4];
        let (mut n, mut m) = (0, 0);
        for (i, pixel) in pixels.into_iter().enumerate() {
            if mask & (1 << i) == 0 {
                bare[m] = pixel;
                m += 1;
            } else {
                inked[n] = pixel;
                n += 1;
            }
        }
        (Paint::mean(&inked[..n]), Paint::mean(&bare[..m]))
    };
    let strays = |mask: usize, (inked, bare): (Paint, Paint)| -> u32 {
        pixels
            .iter()
            .enumerate()
            .map(|(i, pixel)| pixel.distance(if mask & (1 << i) == 0 { bare } else { inked }))
            .sum()
    };
    let (mask, (inked, bare)) = (1..QUADRANTS.len())
        .map(|mask| (mask, sides(mask)))
        .min_by_key(|(mask, colours)| strays(*mask, *colours))
        .unwrap_or((0, (first, first)));
    drawn(mask, inked, bare)
}

/// The quadrant glyph of `mask` in this tier's colours, or a space where they
/// are one.
fn drawn(mask: usize, inked: Paint, bare: Paint) -> (&'static str, Color, Color) {
    let (ink, behind) = (inked.color(), bare.color());
    let symbol = QUADRANTS.get(mask).filter(|_| ink != behind);
    match symbol {
        Some(symbol) => (symbol, ink, behind),
        None => (" ", behind, behind),
    }
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_canvas.rs"]
mod tests;
