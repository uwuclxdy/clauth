//! What a card draws its scene on: the canvas, how big its creatures stand,
//! and the two clocks it moves by.

use super::super::super::wrapped::{Card, Reveal};
use super::canvas::{Canvas, PX};
use super::{bill, day, eras, goodbye, hours, kind, opening, poster, size, streak};

/// The columns and pixel rows of scene one mascot block needs: a mascot of
/// size 2 stands in the smallest terminal the deck takes, 3 at 120x36.
const COLS_PER_SIZE: u16 = 40;
const ROWS_PER_SIZE: i32 = 21;

/// When a scene is seen: two clocks, in ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Moment {
    /// Into the card's one animation, past its end once the card has settled.
    pub(super) t: u64,
    /// Since the card came up, for what goes on after its animation: a blink,
    /// a twinkle, steam. Stands at 0 under reduced motion.
    pub(super) beat: u64,
}

#[derive(Debug)]
pub(super) struct Stage {
    pub(super) canvas: Canvas,
    pub(super) cols: i32,
    pub(super) rows: i32,
    /// Pixels to one block of the mascot.
    pub(super) size: i32,
    pub(super) now: Moment,
    pub(super) hide_folders: bool,
    /// The bill's reveal, once the bill is answered.
    pub(super) reveal: Option<Reveal>,
}

impl Stage {
    pub(super) fn new(cols: u16, rows: u16, now: Moment, hide_folders: bool) -> Self {
        let rows_px = i32::from(rows) * PX;
        Self {
            canvas: Canvas::new(cols, rows),
            cols: i32::from(cols),
            rows: i32::from(rows),
            size: i32::from(cols / COLS_PER_SIZE)
                .min(rows_px / ROWS_PER_SIZE)
                .max(1),
            now,
            hide_folders,
            reveal: None,
        }
    }

    /// How far along something that starts at `start` and takes `len` ms is:
    /// `0.0` to `1.0`, fast, then settling.
    pub(super) fn eased(&self, start: u64, len: u64) -> f64 {
        eased(self.now.t, start, len)
    }
}

/// [`Stage::eased`] on a clock of its own: `t` ms on it.
pub(super) fn eased(t: u64, start: u64, len: u64) -> f64 {
    let along = t.saturating_sub(start) as f64 / len.max(1) as f64;
    1.0 - (1.0 - along.min(1.0)).powi(3)
}

/// Whether `card` has a drawn scene implemented yet.
pub(super) fn has_scene(card: &Card) -> bool {
    match card {
        Card::Opening(_)
        | Card::Size(_)
        | Card::Hours(_)
        | Card::Streak(_)
        | Card::Day(_)
        | Card::Eras(_)
        | Card::Bill(_)
        | Card::Kind(_)
        | Card::Poster(_)
        | Card::Goodbye(_) => true,
    }
}

/// Paints `card`'s scene and answers the pixel its mascot's middle is on,
/// where the change to another scene closes and opens. `None` when the stage
/// has no room for all it says: the card then shows in its plain text form.
pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    match card {
        Card::Opening(opening) => opening::draw(opening, stage),
        Card::Size(_) => size::draw(card, stage),
        Card::Hours(_) => hours::draw(card, stage),
        Card::Streak(_) => streak::draw(card, stage),
        Card::Day(_) => day::draw(card, stage),
        Card::Eras(_) => eras::draw(card, stage),
        Card::Bill(_) => bill::draw(card, stage),
        Card::Kind(_) => kind::draw(card, stage),
        Card::Poster(_) => poster::draw(card, stage),
        Card::Goodbye(_) => goodbye::draw(card, stage),
    }
}
