//! The one-row banner every tab shows above its body while the window's year
//! waits to be opened. On its first appearance in a run it compacts: `✻
//! Compacting <year>...` behind a turning star, a warm fill crossing the row
//! and lighting each letter as it passes. Then it reads `✦ <year> IN CONTEXT
//! IS READY!  [w] open` over a warm wash, and a calm crest crosses it now and
//! then ([`Sweep`]). Under reduced motion it draws ready and still. No crest
//! tints the `[w] open` keycap, so that reads the same on each ready frame.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};

use super::super::super::app::App;
use super::super::super::theme;
use super::super::super::wrapped::{BANNER_CALM_MS, BANNER_CREST_MS, Sweep};
use super::super::format::truncate;

/// The star before the compacting text turns through these, one every
/// [`TURN_MS`].
const STARS: [char; 4] = ['✻', '✶', '✳', '✢'];
const TURN_MS: u64 = 120;

/// What stands before the ready message.
const MARK: char = '✦';
const KEY: &str = "[w]";
const OPEN: &str = " open";

/// The wash's tint of the warm accent: this much at the row's ends, twice it
/// behind the message, and this share of it where the fill has yet to come.
const WASH: f64 = 0.12;
const UNFILLED: f64 = 0.35;

/// How many cells behind the fill's edge glow, and the edge's own tint of the
/// highlight.
const LEAD: f64 = 3.0;
const LEAD_PEAK: f64 = 0.4;

/// A calm crest's strongest tint of the highlight.
const CALM_PEAK: f64 = 0.22;

pub(in super::super) fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, year: i32) {
    let elapsed = app.wrapped_banner_elapsed(app.anim_ms());
    let sweep = if app.config().state.reduce_motion {
        Sweep::Still
    } else {
        Sweep::at(elapsed)
    };
    paint(frame.buffer_mut(), area, year, sweep);
}

/// The calm crest a frame shows: where its middle stands (a column, maybe off
/// the row) and how wide it is.
struct Crest {
    at: f64,
    spread: f64,
}

impl Crest {
    /// `None` while no crest is on the row.
    fn of(sweep: Sweep, width: u16) -> Option<Self> {
        let Sweep::Calm(t) = sweep else {
            return None;
        };
        let spread = (f64::from(width) / 8.0).max(4.0);
        // From three spreads before the row to three past it, so it enters
        // and leaves with no edge on screen.
        let travel = 6.0f64.mul_add(spread, f64::from(width));
        (t < BANNER_CALM_MS).then(|| Self {
            at: 3.0f64.mul_add(-spread, travel * (t as f64 / BANNER_CALM_MS as f64)),
            spread,
        })
    }

    /// The crest's tint at column `x`, `0.0` to its peak.
    fn glow(&self, x: u16) -> f64 {
        let d = (f64::from(x) - self.at) / self.spread;
        CALM_PEAK * (-d * d).exp()
    }
}

/// The column the compacting fill has reached; `None` once the row is ready,
/// all of it filled.
fn fill_edge(sweep: Sweep, width: u16) -> Option<f64> {
    let Sweep::First(t) = sweep else {
        return None;
    };
    let crossed = t.min(BANNER_CREST_MS) as f64 / BANNER_CREST_MS as f64;
    Some(f64::from(width) * crossed)
}

/// What one cell of the row holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Blank,
    /// The turning star, or the ready mark.
    Mark,
    Letter,
    /// The `[w]` keycap.
    Key,
    /// The word after the keycap.
    Open,
}

/// The row's text: what it reads from `start` on, and where in it the mark
/// and the keycap stand, when they fit.
struct Parts {
    text: Vec<char>,
    start: u16,
    marked: bool,
    /// The cells of the text the keycap and its word take.
    key: std::ops::Range<usize>,
    open: std::ops::Range<usize>,
}

impl Parts {
    /// The widest form of what `sweep` reads that `width` cells hold: all of
    /// it, then without its keycap, then without its mark, then cut short.
    fn of(year: i32, width: u16, sweep: Sweep) -> Self {
        let room = usize::from(width);
        let (mark, message) = match sweep {
            Sweep::First(t) => {
                let turn = usize::try_from(t / TURN_MS).unwrap_or(0) % STARS.len();
                (
                    STARS.get(turn).copied().unwrap_or(MARK),
                    format!("Compacting {year}..."),
                )
            }
            Sweep::Calm(_) | Sweep::Still => (MARK, format!("{year} IN CONTEXT IS READY!")),
        };
        let bare = message.chars().count();
        let marked = format!("{mark} {message}");
        let whole = format!("{marked}  {KEY}{OPEN}");
        let cap = KEY.len() + OPEN.len();
        let ready = !matches!(sweep, Sweep::First(_));
        let (text, has_mark, has_key): (Vec<char>, bool, bool) = if ready && bare + 4 + cap <= room
        {
            (whole.chars().collect(), true, true)
        } else if bare + 2 <= room {
            (marked.chars().collect(), true, false)
        } else if bare <= room {
            (message.chars().collect(), false, false)
        } else {
            (truncate(&message, room).chars().collect(), false, false)
        };
        let len = text.len();
        let key = if has_key {
            len - cap..len - OPEN.len()
        } else {
            0..0
        };
        let open = if has_key { len - OPEN.len()..len } else { 0..0 };
        Self {
            start: width.saturating_sub(u16::try_from(len).unwrap_or(u16::MAX)) / 2,
            text,
            marked: has_mark,
            key,
            open,
        }
    }

    /// What column `x` holds.
    fn at(&self, x: u16) -> (char, Part) {
        let Some(i) = x.checked_sub(self.start).map(usize::from) else {
            return (' ', Part::Blank);
        };
        let Some(ch) = self.text.get(i).copied() else {
            return (' ', Part::Blank);
        };
        let part = if self.marked && i == 0 {
            Part::Mark
        } else if self.key.contains(&i) {
            Part::Key
        } else if self.open.contains(&i) {
            Part::Open
        } else {
            Part::Letter
        };
        (ch, part)
    }

    /// The warm wash under column `x`: strongest behind the text.
    fn wash(&self, x: u16, share: f64) -> Color {
        let len = self.text.len() as f64;
        let middle = f64::from(self.start) + len / 2.0;
        let near = 1.0 - ((f64::from(x) - middle).abs() / middle.max(1.0)).min(1.0);
        theme::blend_over(
            theme::bg(),
            theme::accent_2_color(),
            WASH * (1.0 + near) * share,
        )
    }
}

/// The banner for `year` as `sweep` shows it, on `area`'s top row. Written
/// cell by cell: the fill and the crest tint each cell its own colour every
/// frame, and ratatui's styles are static per span with no per-cell
/// time-varying colour.
pub(super) fn paint(buf: &mut Buffer, area: Rect, year: i32, sweep: Sweep) {
    let parts = Parts::of(year, area.width, sweep);
    let crest = Crest::of(sweep, area.width);
    let edge = fill_edge(sweep, area.width);
    let dark = theme::text_faint_color();
    for x in 0..area.width {
        let Some(cell) = buf.cell_mut(Position::new(area.x + x, area.y)) else {
            continue;
        };
        let (ch, part) = parts.at(x);
        // Behind the fill's edge a cell is lit; a ready row is lit all along.
        let behind = edge.map(|edge| edge - f64::from(x));
        let lit = behind.is_none_or(|behind| behind > 0.0);
        let base = parts.wash(x, if lit { 1.0 } else { UNFILLED });
        let style = match part {
            Part::Key => Style::new()
                .fg(theme::accent_color())
                .bg(theme::bg_sunken())
                .bold(),
            Part::Open => Style::new().fg(theme::text_color()).bg(base),
            Part::Blank | Part::Mark | Part::Letter => {
                let lead = behind
                    .filter(|behind| (0.0..=LEAD).contains(behind))
                    .map_or(0.0, |behind| LEAD_PEAK * (1.0 - behind / LEAD));
                let glow = crest.as_ref().map_or(lead, |crest| crest.glow(x));
                let fg = match (lit, part) {
                    (false, _) | (true, Part::Blank) => dark,
                    (true, Part::Mark) => theme::accent_2_color(),
                    (true, _) => theme::warning_color(),
                };
                Style::new()
                    .fg(fg)
                    .bg(theme::blend_over(base, theme::warning_color(), glow))
                    .bold()
            }
        };
        cell.set_char(ch).set_style(style);
    }
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_banner.rs"]
mod tests;
