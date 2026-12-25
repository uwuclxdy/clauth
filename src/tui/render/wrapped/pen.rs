//! Draws a creature's blocks in the units of its own grid, at any size: every
//! edge lands on a whole pixel, so a creature grows into bigger blocks, never
//! into a blur.

use super::super::super::theme::{Paint, scene};
use super::canvas::Canvas;

/// The pixel a creature stands on: the middle between its feet, and the first
/// pixel row under them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Spot {
    pub(super) x: i32,
    pub(super) y: i32,
}

/// How a pair of eyes looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Eye {
    /// Open, with the glint the creatures of the cast share.
    Open,
    Shut,
    /// Closed upward, the way a smile closes them.
    Glad,
    /// The mascot's open eye: a plain bar, without the glint.
    Bar,
    Arched,
    Tall,
    PinchLeft,
    PinchRight,
}

/// A creature's own grid on the picture: units across and down from its top
/// left corner.
#[derive(Debug)]
pub(super) struct Pen<'c> {
    canvas: &'c mut Canvas,
    x: f64,
    y: f64,
    /// Pixels to one unit across, and down.
    unit: (f64, f64),
    /// Units from its top to its feet: the light on it falls off over them.
    tall: f64,
}

impl<'c> Pen<'c> {
    /// A grid `wide` by `tall` units, standing on `spot`.
    pub(super) fn stand(
        canvas: &'c mut Canvas,
        spot: Spot,
        (wide, tall): (f64, f64),
        unit: (f64, f64),
    ) -> Self {
        // From a whole pixel, so a block and its mirror come out alike.
        Self {
            x: (wide / 2.0).mul_add(-unit.0, f64::from(spot.x)).round(),
            y: tall.mul_add(-unit.1, f64::from(spot.y)).round(),
            unit,
            tall,
            canvas,
        }
    }

    /// The same grid moved by `dy` pixel rows.
    pub(super) fn lowered(self, dy: i32) -> Self {
        Self {
            canvas: self.canvas,
            x: self.x,
            y: self.y + f64::from(dy),
            unit: self.unit,
            tall: self.tall,
        }
    }

    /// The pixel edges of a block, at least one pixel apart.
    fn edges(&self, from: (f64, f64), to: (f64, f64)) -> ((i32, i32), (i32, i32)) {
        let px = |origin: f64, unit: f64, at: f64| unit.mul_add(at, origin).round() as i32;
        let (x0, y0) = (
            px(self.x, self.unit.0, from.0),
            px(self.y, self.unit.1, from.1),
        );
        let (x1, y1) = (px(self.x, self.unit.0, to.0), px(self.y, self.unit.1, to.1));
        ((x0, y0), (x1.max(x0 + 1), y1.max(y0 + 1)))
    }

    /// Fills the block between two corners, one flat colour.
    pub(super) fn block(&mut self, from: (f64, f64), to: (f64, f64), paint: Paint) {
        let (from, to) = self.edges(from, to);
        self.canvas.fill(from, to, paint);
    }

    /// Fills the block between two corners as part of a body, lit from above:
    /// `paint` itself down to its middle, then darker toward the feet.
    pub(super) fn body(&mut self, from: (f64, f64), to: (f64, f64), paint: Paint) {
        let ((x0, y0), (x1, y1)) = self.edges(from, to);
        if !self.canvas.shades() {
            self.canvas.fill((x0, y0), (x1, y1), paint);
            return;
        }
        let height = self.tall * self.unit.1;
        for y in y0..y1 {
            let depth = (f64::from(y) - self.y) / height;
            let shade = 0.4 * (depth - 0.45).clamp(0.0, 0.5);
            self.canvas.fill((x0, y), (x1, y + 1), paint.shaded(shade));
        }
    }

    /// Draws an eye on the block between two corners in the given look.
    pub(super) fn eye(&mut self, from: (f64, f64), to: (f64, f64), look: Eye) {
        // As big as the block alone makes it, wherever its edges round to: a
        // pair of eyes never comes out one wider than the other.
        let ((x0, y0), _) = self.edges(from, to);
        let long = |from: f64, to: f64, unit: f64| (((to - from) * unit).round() as i32).max(1);
        let width = long(from.0, to.0, self.unit.0);
        let height = long(from.1, to.1, self.unit.1);
        let (x1, y1) = (x0 + width, y0 + height);
        let canvas = &mut *self.canvas;
        // One stroke's thickness, across and down, at this size.
        let thin = (width / 3).max(1);
        match look {
            Eye::Open => {
                canvas.fill((x0, y0), (x1, y1), scene::INK);
                if x1 - x0 > 2 {
                    canvas.fill((x1 - thin, y0), (x1, y0 + thin), scene::WHITE);
                }
            }
            Eye::Bar => {
                canvas.fill((x0, y0), (x1, y1), scene::INK);
            }
            Eye::Shut => {
                canvas.fill((x0 - thin, y1 - thin), (x1 + thin, y1), scene::INK);
            }
            Eye::Glad => {
                let (x0, x1) = (x0 - thin, x1 + thin);
                canvas.fill((x0, y0), (x1, y0 + thin), scene::INK);
                // One pixel tall, its arms would sit in the bar's own row and
                // the eye would read as the shut one: they hang a row below.
                let (top, foot) = if y1 - y0 > thin {
                    (y0, y1)
                } else {
                    (y0 + thin, y1 + thin)
                };
                canvas.fill((x0, top), (x0 + thin, foot), scene::INK);
                canvas.fill((x1 - thin, top), (x1, foot), scene::INK);
            }
            Eye::Arched => {
                // At least two strokes tall, or it has no arms.
                let cells = (height / thin).max(2);
                let (steps, rise) = (cells - 1, (cells + 1) / 2);
                for row in 0..cells {
                    let out = (row * rise + steps / 2) / steps;
                    let inset = (steps / 2 - out) * thin;
                    let y = y0 + row * thin;
                    for x in [x0 + inset, x1 - thin - inset] {
                        canvas.fill((x, y), (x + thin, y + thin), scene::INK);
                    }
                }
            }
            Eye::Tall => {
                canvas.fill((x0, y0 - thin), (x1, y1), scene::INK);
            }
            Eye::PinchLeft | Eye::PinchRight => {
                let (rows, cols) = (height / thin, width / thin);
                // Drawn pointing right, mirrored to point left.
                let mut stroke = |col: i32, row: i32| {
                    let x = if look == Eye::PinchLeft {
                        x1 - (col + 1) * thin
                    } else {
                        x0 + col * thin
                    };
                    let y = y0 + row * thin;
                    canvas.fill((x, y), (x + thin, y + thin), scene::INK);
                };
                if rows < 2 || cols < 2 {
                    for (col, row) in [(0, -1), (1, 0), (0, 1)] {
                        stroke(col, row);
                    }
                } else {
                    let middle = rows / 2;
                    for row in 0..=2 * middle {
                        let start = middle - (row - middle).abs();
                        for col in start..(2 * start + 1).min(cols) {
                            stroke(col, row);
                        }
                    }
                }
            }
        }
    }
}
