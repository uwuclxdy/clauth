//! Card 10 (the goodbye): dusk over a ridge. Clawd waves beside the year's
//! glowing floppy, a soft light reaches in at the right edge, and a thought
//! cloud over the ridge types three thoughts in turn, erasing each before
//! the next, for as long as the card is up. Clawd waves, notices the light,
//! looks back at us, turns his back, and the sun goes down before him: the
//! night stays. The card's sentence is in large letters over them, its small
//! lines in normal text under the ledge they are on.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery, Family, Goodbye};
use super::canvas::{ASPECT, Canvas, Layer, PX, smooth, squared};
use super::mascot::{self, Glance, Pose};
use super::pen::{Eye, Spot};
use super::props;
use super::speech::{self, Align, Room, Speech};
use super::stage::{Moment, Stage, eased};

/// The idle loop continues from the last letter of the entrance.
const HOLD_MS: u64 = 1_600;
const ERASE_MS: u64 = 40;
const REST_MS: u64 = 480;
/// The second thought first types the wrong start of a word, stands there a
/// moment, loses its last two letters to leave `some`, waits a beat, and goes
/// on to its whole line.
const BREAK_LINE: usize = 1;
const BREAK_TEXT: &str = "someth";
const BREAK_AT: usize = BREAK_TEXT.len();
const BREAK_CUT: usize = 2;
const BREAK_HOLD_MS: u64 = 700;
const BREAK_BEAT_MS: u64 = 300;

/// How often the cloud's caret blinks.
const CARET_MS: u64 = 400;

/// How much of the sun's light one height of the sky takes away, and how many
/// heights under the horizon the sun ends: far enough down that none of its
/// light reaches over the ridges.
const SUN_FADES: f64 = 1.35;
const SUN_DROP: f64 = 0.8;

/// How far under the horizon its glare is gone, and the sun shows as a disc.
const GLARE_DROP: f64 = 0.015;

/// How far down the dusk is still the night's blue.
const DUSK_TOP: f64 = 0.27;

/// How long after the top of the sky the horizon goes dark, in lengths of the
/// time the top takes.
const HORIZON_LAGS: f64 = 0.6;

/// How bright the glow is at rest, how far its breath takes it either way over
/// four seconds, and how much brighter it swells once, as the mascot notices
/// it. Brighter, it also reaches further.
const GLOW_REST: f64 = 0.8;
const GLOW_BREATH: f64 = 0.06;
const GLOW_BREATH_MS: u64 = 4_000;
const GLOW_SWELL: f64 = 0.45;
const GLOW_WIDENS: f64 = 0.6;
/// The glow from its far edge inward, and the light in its middle as it swells
/// whole: at rest that is no white, only a lighter blue.
const GLOW_LAYERS: [Layer; 3] = [
    Layer {
        paint: scene::GLOW_HALO,
        alpha: 0.58,
        fades: (0.0, 1.0),
        disc: 0.67,
    },
    Layer {
        paint: scene::GLOW,
        alpha: 0.9,
        fades: (0.2, 0.74),
        disc: 0.45,
    },
    Layer {
        paint: scene::GLOW_CORE,
        alpha: 0.86,
        fades: (0.2, 0.5),
        disc: 0.34,
    },
];

/// When the first of the puffs comes up, how long after it each of the others
/// does, and when the cloud swells up after them and for how long.
const PUFFS_FROM_MS: u64 = 1_120;
const PUFF_APART_MS: u64 = 60;
const CLOUD_FROM_MS: u64 = 1_200;
const CLOUD_MS: u64 = 200;
/// How long one round of the puffs swelling takes, how far apart two puffs'
/// crests are, how wide a crest is, and how much a puff grows.
const SWELL_MS: u64 = 1_400;
const SWELL_LAG: f64 = 0.2;
const SWELL_WIDE: f64 = 0.36;
const SWELL_BY: f64 = 0.17;

/// Something round: the pixel its middle is on, and its radius in pixel rows.
#[derive(Debug, Clone, Copy)]
struct Round {
    x: f64,
    y: f64,
    r: f64,
}

const fn round(x: f64, y: f64, r: f64) -> Round {
    Round { x, y, r }
}

impl Round {
    /// Whether it holds a point, its radius made `by` longer.
    fn holds(self, x: f64, y: f64, by: f64) -> bool {
        squared(x - self.x, y - self.y) <= (self.r + by).powi(2)
    }

    /// Whether it inks a pixel, drawn as a disc of a few rows: without its
    /// outermost row while that is a mere tip, and without its corners, or it
    /// comes out square between two sizes.
    fn inks(self, x: f64, y: f64) -> bool {
        let (dx, dy) = (x - self.x, y - self.y);
        let corner =
            !self.holds(x + dx.signum(), self.y, 0.0) && !self.holds(self.x, y + dy.signum(), 0.0);
        self.holds(x, y, 0.0) && dy.abs() <= 0.95 * self.r && !corner
    }

    /// [`Round::holds`] for a lobe of the cloud.
    fn spreads(self, x: f64, y: f64, by: f64) -> bool {
        self.holds((x - self.x).mul_add(1.0 / LOBE_WIDE, self.x), y, by)
    }
}

/// How much wider than tall a lobe of the cloud is.
const LOBE_WIDE: f64 = 1.27;

/// The glow, the three puffs and the cloud as one drawing, placed from the
/// ledge's right end: pixels in from the picture's edge, pixel rows up from
/// the ledge.
struct Drawing {
    /// The glow's middle and its reach.
    glow: Round,
    /// From the glow to the cloud.
    puffs: [Round; 3],
    /// The cloud's top left corner; its lobes are placed from it.
    corner: (f64, f64),
    lobes: [Round; 8],
    /// How deep the cloud's shaded underside is, and how deep the paler shade
    /// over it.
    shaded: (f64, f64),
}

/// For a mascot of size 3 and more, grown with it.
const LARGE: Drawing = Drawing {
    glow: round(-11.0, 14.5, 26.0),
    puffs: [
        round(25.0, 11.5, 1.4),
        round(35.0, 16.5, 2.3),
        round(48.0, 21.5, 3.35),
    ],
    corner: (117.0, 39.0),
    lobes: [
        round(11.2, 7.1, 3.8),
        round(25.7, 5.1, 4.3),
        round(43.6, 4.3, 4.3),
        round(60.1, 5.5, 3.85),
        round(72.3, 7.4, 3.2),
        round(22.3, 9.1, 3.4),
        round(39.8, 9.5, 3.85),
        round(58.2, 9.0, 3.4),
    ],
    shaded: (1.5, 2.7),
};

/// For the smallest mascot: fewer rows, so bolder lobes and a flat shade.
const SMALL: Drawing = Drawing {
    glow: round(-7.0, 9.0, 16.0),
    puffs: [
        round(19.0, 4.5, 1.4),
        round(26.0, 8.0, 1.8),
        round(35.0, 11.5, 2.3),
    ],
    corner: (90.0, 23.0),
    lobes: [
        round(8.4, 3.9, 2.7),
        round(19.9, 3.3, 3.3),
        round(35.9, 3.1, 3.1),
        round(50.9, 3.3, 3.15),
        round(63.0, 4.5, 2.7),
        round(17.5, 4.3, 2.25),
        round(31.0, 5.15, 2.95),
        round(48.5, 5.15, 2.55),
    ],
    shaded: (1.0, 1.0),
};

/// How long the mascot's eyes take to cross its face, one step a tick, and how
/// long a blink holds.
const GLIDE_MS: u64 = 320;
const GLIDE_STEP_MS: u64 = 80;
const BLINK_MS: u64 = 160;

/// The evening at one moment, read off the card's own clock and nothing else:
/// a frame skipped or drawn twice changes none of it.
#[derive(Debug, Clone, Copy)]
struct Evening {
    /// From the sunset (`0.0`) to the night (`1.0`).
    along: f64,
    /// How much of the sun's light the things on the ledge have lost to the
    /// moon's.
    night: f64,
}

impl Evening {
    fn at(beat: u64, shades: bool) -> Self {
        let sinking = beat.saturating_sub(Goodbye::SUNSET_FROM_MS);
        let mut evening = Self {
            along: (sinking as f64 / Goodbye::SUNSET_MS as f64).min(1.0),
            night: 0.0,
        };
        evening.night = smooth(SUN_FADES * evening.sunk());
        if !shades {
            // A few steps, or a paint wavers between two of the 256 colours.
            evening.night = (evening.night * 5.0).round() / 5.0;
        }
        evening
    }

    /// How far the sun's middle is under the horizon, in heights of the sky.
    fn sunk(self) -> f64 {
        SUN_DROP * self.along.powi(3)
    }

    /// How dark the sky is `down` of the way from its top to the horizon,
    /// which goes dark last.
    fn dark(self, down: f64) -> f64 {
        smooth((1.0 + HORIZON_LAGS).mul_add(self.along, -HORIZON_LAGS * down))
    }
}

/// One moment of the cloud's lines: which line, how many of its letters show,
/// whether it still reads its broken start instead, and how long into the
/// line's hold it is when it holds whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Thought {
    line: usize,
    shown: usize,
    broken: bool,
    held: Option<u64>,
}

/// How many letters thought `nth` has.
fn letters_in(nth: usize) -> u64 {
    Goodbye::LINES.get(nth).map_or(0, |line| {
        u64::try_from(line.chars().count()).unwrap_or(u64::MAX)
    })
}

/// How many milliseconds thought `nth` takes for a whole round: its typing,
/// holds, erasing and rest.
fn span(nth: usize) -> u64 {
    let letters = letters_in(nth);
    if nth == BREAK_LINE {
        let broke = u64::try_from(BREAK_AT).unwrap_or(u64::MAX);
        let cut = u64::try_from(BREAK_CUT).unwrap_or(u64::MAX);
        let keep = broke.saturating_sub(cut);
        broke
            .saturating_mul(Goodbye::TYPE_MS)
            .saturating_add(BREAK_HOLD_MS)
            .saturating_add(cut.saturating_mul(ERASE_MS))
            .saturating_add(BREAK_BEAT_MS)
            .saturating_add(
                letters
                    .saturating_sub(keep)
                    .saturating_mul(Goodbye::TYPE_MS),
            )
            .saturating_add(HOLD_MS)
            .saturating_add(letters.saturating_mul(ERASE_MS))
            .saturating_add(REST_MS)
    } else {
        letters
            .saturating_mul(Goodbye::TYPE_MS)
            .saturating_add(HOLD_MS)
            .saturating_add(letters.saturating_mul(ERASE_MS))
            .saturating_add(REST_MS)
    }
}

/// A thought typed whole, held, erased whole and rested, `into` ms in: how
/// many of its letters show, how long into its hold it stands, and whether it
/// reads its broken start.
fn plain_thought(into: u64, letters: u64) -> (u64, Option<u64>, bool) {
    let typing = letters.saturating_mul(Goodbye::TYPE_MS);
    let holding = typing.saturating_add(HOLD_MS);
    let erasing = holding.saturating_add(letters.saturating_mul(ERASE_MS));
    if into < typing {
        ((into / Goodbye::TYPE_MS + 1).min(letters), None, false)
    } else if into < holding {
        (letters, Some(into - typing), false)
    } else if into < erasing {
        (
            letters.saturating_sub((into - holding) / ERASE_MS + 1),
            None,
            false,
        )
    } else {
        (0, None, false)
    }
}

/// The second thought, `into` ms in: `someth` types and stands, loses its last
/// two letters, waits a beat on `some`, then goes on to the whole thought,
/// which is held and erased like the others.
fn breaking_thought(into: u64, letters: u64) -> (u64, Option<u64>, bool) {
    let broke = u64::try_from(BREAK_AT).unwrap_or(u64::MAX);
    let cut = u64::try_from(BREAK_CUT).unwrap_or(u64::MAX);
    let keep = broke.saturating_sub(cut);
    let typed = broke.saturating_mul(Goodbye::TYPE_MS);
    let held = typed.saturating_add(BREAK_HOLD_MS);
    let cut_at = held.saturating_add(cut.saturating_mul(ERASE_MS));
    let held_some = cut_at.saturating_add(BREAK_BEAT_MS);
    let typed_whole = held_some.saturating_add(
        letters
            .saturating_sub(keep)
            .saturating_mul(Goodbye::TYPE_MS),
    );
    let standing = typed_whole.saturating_add(HOLD_MS);
    let erased = standing.saturating_add(letters.saturating_mul(ERASE_MS));
    if into < typed {
        ((into / Goodbye::TYPE_MS + 1).min(broke), None, true)
    } else if into < held {
        (broke, None, true)
    } else if into < cut_at {
        (
            broke.saturating_sub((into - held) / ERASE_MS + 1),
            None,
            true,
        )
    } else if into < held_some {
        (keep, None, false)
    } else if into < typed_whole {
        (
            (keep + 1 + (into - held_some) / Goodbye::TYPE_MS).min(letters),
            None,
            false,
        )
    } else if into < standing {
        (letters, Some(into - typed_whole), false)
    } else if into < erased {
        (
            letters.saturating_sub((into - standing) / ERASE_MS + 1),
            None,
            false,
        )
    } else {
        (0, None, false)
    }
}

/// The thought on the cloud at `beat` ms after the card came up: the first
/// thought whole on a card that stands still (`0`), nothing until it starts
/// typing (`None`), then each thought typed, held and erased in turn, round
/// and round.
fn thought_at(beat: u64) -> Option<Thought> {
    if beat == 0 {
        return Some(Thought {
            line: 0,
            shown: Goodbye::LINES[0].chars().count(),
            broken: false,
            held: None,
        });
    }
    let mut into = beat.checked_sub(Goodbye::TYPE_FROM_MS)?;
    let round: u64 = (0..Goodbye::LINES.len()).map(span).sum();
    into %= round.max(1);
    let mut nth = 0;
    while nth + 1 < Goodbye::LINES.len() && into >= span(nth) {
        into -= span(nth);
        nth += 1;
    }
    let letters = letters_in(nth);
    let (shown, held, broken) = if nth == BREAK_LINE {
        breaking_thought(into, letters)
    } else {
        plain_thought(into, letters)
    };
    Some(Thought {
        line: nth,
        shown: usize::try_from(shown).unwrap_or(usize::MAX),
        broken,
        held,
    })
}

/// What the cloud reads `beat` ms after the card came up.
pub(super) fn bubble(beat: u64) -> &'static str {
    let Some(thought) = thought_at(beat) else {
        return "";
    };
    let source = if thought.broken {
        BREAK_TEXT
    } else {
        Goodbye::LINES
            .get(thought.line)
            .copied()
            .unwrap_or(Goodbye::LINES[0])
    };
    let end = source
        .char_indices()
        .nth(thought.shown)
        .map_or(source.len(), |(at, _)| at);
    &source[..end]
}

/// The small lines as rows of normal text, each marked `⎿` and wrapped to
/// `cols` cells, a wrapped row set under its line's first word.
pub(super) fn small_rows(goodbye: &Goodbye, hide_folders: bool, cols: i32) -> Vec<Line<'static>> {
    let width = u16::try_from((cols - 2).max(1)).unwrap_or(u16::MAX);
    let mut rows = Vec::new();
    for sentence in &goodbye.small {
        let wrapped =
            speech::plain_note(std::slice::from_ref(sentence), hide_folders, width, false);
        for (nth, mut row) in wrapped.into_iter().enumerate() {
            let lead = if nth == 0 { "⎿ " } else { "  " };
            let style = row
                .spans
                .first()
                .map_or_else(Style::default, |span| span.style);
            row.spans.insert(0, Span::styled(lead, style));
            rows.push(row);
        }
    }
    rows
}

/// Where the scene's parts stand, in pixels.
struct Set {
    size: i32,
    grown: i32,
    width: i32,
    /// The ground's first pixel row.
    ground_y: i32,
    host: Spot,
    /// The floppy's middle.
    floppy_x: i32,
    /// The first row of the small lines.
    small_row: i32,
}

impl Set {
    fn of(stage: &Stage, small: i32) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let width = stage.cols * PX;
        let small_row = stage.rows - small;
        let ground_y = (small_row - 1) * PX;
        let host = Spot {
            x: 2 * PX + 9 * size + i32::from(matches!(size % 4, 2 | 3)),
            y: ground_y,
        };
        // The disk stands midway between the mascot and the glow's side.
        let right = width - (10 * size + 3) * PX;
        Self {
            size,
            grown,
            width,
            ground_y,
            host,
            floppy_x: i32::midpoint(host.x + 9 * size, right) / PX * PX,
            small_row,
        }
    }
}

/// The glow, the puffs and the cloud where they stand on one picture, at one
/// moment.
struct Thinking {
    glow: Round,
    /// How brightly the glow shines: under `1.0` at rest, over it as it
    /// swells.
    shine: f64,
    puffs: [Round; 3],
    lobes: [Round; 8],
    shaded: (f64, f64),
    /// The cell each thought starts on, across, and the row they all stand
    /// on.
    text: ([i32; Goodbye::LINES.len()], i32),
}

/// The middle of the cloud's outline in pixels: the middle of how far its
/// lobes reach across and down.
fn outline_middle(lobes: &[Round]) -> (f64, f64) {
    let reach = |lobe: &Round| {
        let wide = lobe.r * LOBE_WIDE / ASPECT;
        (lobe.x - wide, lobe.x + wide)
    };
    let (left, right) = lobes.iter().map(reach).fold(
        (f64::INFINITY, f64::NEG_INFINITY),
        |(left, right), (a, b)| (left.min(a), right.max(b)),
    );
    let (top, bottom) = lobes
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(top, bottom), lobe| {
            (top.min(lobe.y - lobe.r), bottom.max(lobe.y + lobe.r))
        });
    (f64::midpoint(left, right), f64::midpoint(top, bottom))
}

impl Thinking {
    /// `None` where the cloud has no room under `ceiling`, the pixel row the
    /// title ends on.
    fn of(stage: &Stage, set: &Set, ceiling: i32) -> Option<Self> {
        let (drawing, grown) = if set.size >= 3 {
            (&LARGE, f64::from(set.size + 2) / 5.0)
        } else {
            (&SMALL, 1.0)
        };
        let (edge, ledge) = (f64::from(set.width), f64::from(set.ground_y));
        let shine = glow_shine(stage);
        // On a half pixel row, so a small disc comes out the same above its
        // middle and below it.
        let placed = |at: Round| Round {
            x: grown.mul_add(-at.x, edge).round(),
            y: ((2.0 * grown).mul_add(-at.y, 2.0 * ledge)).round() / 2.0,
            r: at.r * grown,
        };
        let left = grown.mul_add(-drawing.corner.0, edge).round();
        let hung = grown.mul_add(-drawing.corner.1, ledge).round();
        let top = hung.max(f64::from(ceiling));
        // A row or two lower, it still clears the largest puff.
        if top > hung + 2.0 {
            return None;
        }
        let lobes = drawing.lobes.map(|lobe| Round {
            x: grown.mul_add(lobe.x, left),
            y: grown.mul_add(lobe.y, top),
            r: lobe.r * grown,
        });
        let (across, down) = outline_middle(&lobes);
        let cell = f64::from(PX);
        let text = Goodbye::LINES.map(|line| {
            let wide = u32::try_from(line.chars().count()).unwrap_or(u32::MAX);
            ((across / cell) - f64::from(wide) / 2.0).round() as i32
        });
        let glow = placed(drawing.glow);
        Some(Self {
            glow: Round {
                r: glow.r * GLOW_WIDENS.mul_add(shine - GLOW_REST, 1.0),
                ..glow
            },
            shine,
            puffs: drawing.puffs.map(placed),
            lobes,
            shaded: (drawing.shaded.0 * grown, drawing.shaded.1 * grown),
            text: (text, ((down - 1.0) / cell).round() as i32),
        })
    }

    /// Whether the cloud or a puff is on a pixel or beside it.
    fn covers(&self, x: i32, y: i32) -> bool {
        let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        self.lobes.iter().any(|lobe| lobe.spreads(x, y, 2.5))
            || self.puffs.iter().any(|puff| puff.holds(x, y, 2.5))
    }

    /// The glow's layers as brightly as it shines now.
    fn layers(&self) -> [Layer; 3] {
        let swells = ((self.shine - GLOW_REST) / GLOW_SWELL).clamp(0.0, 1.0);
        let [halo, body, core] = GLOW_LAYERS;
        let core = Layer {
            paint: scene::GLOW.mix(core.paint, 0.5f64.mul_add(swells, 0.5)),
            alpha: core.alpha * 0.4f64.mul_add(swells, 0.6),
            // At rest none of it reaches into the picture.
            disc: core.disc * 0.6f64.mul_add(swells, 0.4),
            ..core
        };
        [halo, body, core]
    }

    /// How much of the glow falls on something on pixel `x`, `y`.
    fn lights(&self, x: f64, y: f64) -> f64 {
        let far = squared(x - self.glow.x, y - self.glow.y).sqrt() / self.glow.r;
        smooth((1.5 - far) / 1.1) * self.shine.min(1.0)
    }

    /// How much of it falls on the ridge at pixel column `x`.
    fn rims(&self, x: i32) -> f64 {
        let far = (self.glow.x - f64::from(x)) * ASPECT / self.glow.r;
        smooth((1.2 - far) / 1.15) * self.shine.min(1.0)
    }

    /// How much of it lies on the ledge at pixel column `x`: a pool that runs
    /// out toward the disk.
    fn pools(&self, x: i32) -> f64 {
        let far = (self.glow.x - f64::from(x)) * ASPECT / self.glow.r;
        (1.0 - (far - 0.17) / 1.6).clamp(0.0, 1.0).powf(1.6) * self.shine.min(1.0)
    }
}

/// The card's sentence, set over the scene. Five rows hold it in the smaller
/// letters; a taller stage has room for the larger ones.
pub(super) fn title(goodbye: &Goodbye, stage: &Stage) -> Option<Speech> {
    let room = Room {
        col: 2,
        row: 0,
        cols: stage.cols - 4,
        rows: if stage.size >= 3 {
            stage.rows * 30 / 100
        } else {
            5
        },
    };
    Speech::fit(&goodbye.lines, stage.hide_folders, room, Align::Centre)
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Goodbye(goodbye) = card else {
        return None;
    };
    let hide = stage.hide_folders;
    let small = small_rows(goodbye, hide, stage.cols - 8);
    let said = title(goodbye, stage)?;
    let delivery = Delivery::of(&goodbye.lines, hide);
    let set = Set::of(stage, i32::try_from(small.len()).ok()?);
    // Too short for the cloud under the sentence: its plain form.
    let thinking = Thinking::of(stage, &set, said.bottom_y())?;

    let evening = Evening::at(stage.now.beat, stage.canvas.shades());

    sky(stage, &set, &said, &thinking, evening);

    let rise = stage.eased(500, 600);
    floppy(stage, &set, goodbye.year, rise, thinking.shine);

    let (canvas, now) = (&mut stage.canvas, stage.now);
    ground(canvas, &set, stage.rows * PX, evening.night, &thinking);
    mascot_beat(canvas, &set, now.beat, evening.night);
    puffs(canvas, &thinking, now);
    if now.t >= CLOUD_FROM_MS {
        cloud(canvas, &thinking, eased(now.t, CLOUD_FROM_MS, CLOUD_MS));
    }
    if now.t >= CLOUD_FROM_MS + CLOUD_MS {
        cloud_words(canvas, &thinking, now.beat);
    }
    for (nth, row) in (0..).zip(small) {
        if !row.spans.is_empty() {
            stage.canvas.label(4, set.small_row + nth, row);
        }
    }
    said.draw(&mut stage.canvas, &delivery, stage.now.t);
    Some(mascot::heart(set.host, set.size))
}

/// How brightly the glow shines: it fades in while the disk rises, breathes
/// over four seconds, and swells once as the mascot notices.
fn glow_shine(stage: &Stage) -> f64 {
    let beat = stage.now.beat;
    let breath = (std::f64::consts::TAU * beat as f64 / GLOW_BREATH_MS as f64).sin();
    let notice = Goodbye::LOOK_FROM_MS - Goodbye::NOTICE_FROM_MS;
    let swell = beat
        .checked_sub(Goodbye::NOTICE_FROM_MS)
        .filter(|ms| *ms < notice)
        .map_or(0.0, |ms| {
            let along = ms as f64 / notice as f64;
            (std::f64::consts::PI * along).sin().powi(2)
        });
    let shine = GLOW_SWELL.mul_add(swell, GLOW_BREATH.mul_add(breath, GLOW_REST));
    stage.eased(500, 600) * shine
}

/// The mascot's evening on the card's own clock: waving, noticing the glow,
/// looking back at us, turning, then watching with its back to us.
fn mascot_beat(canvas: &mut Canvas, set: &Set, beat: u64, night: f64) {
    let skin = scene::family(Family::Claude);
    if beat < Goodbye::NOTICE_FROM_MS {
        mascot::draw(canvas, set.host, set.size, Pose::Waving, beat, false);
    } else if beat < Goodbye::LOOK_FROM_MS {
        // The arm comes down and the open eyes run to the right side of its
        // face, toward the glow, a step every tick.
        let ms = beat - Goodbye::NOTICE_FROM_MS;
        let step = (ms / GLIDE_STEP_MS).min(4) as f64;
        mascot::glance(
            canvas,
            set.host,
            set.size,
            Glance {
                slide: step * 0.5,
                look: Eye::Bar,
                lowering: ms < GLIDE_STEP_MS,
            },
        );
    } else if beat < Goodbye::TURN_FROM_MS {
        // The eyes slide back to the middle, blink, and hold our look.
        let ms = beat - Goodbye::LOOK_FROM_MS;
        let (slide, look) = if ms < GLIDE_MS {
            let step = (ms / GLIDE_STEP_MS).min(4) as f64;
            ((4.0 - step) * 0.5, Eye::Bar)
        } else if ms < GLIDE_MS + BLINK_MS {
            (0.0, Eye::Shut)
        } else {
            (0.0, Eye::Bar)
        };
        mascot::glance(
            canvas,
            set.host,
            set.size,
            Glance {
                slide,
                look,
                lowering: false,
            },
        );
    } else {
        let ms = beat - Goodbye::TURN_FROM_MS;
        let skin = skin.mix(scene::CLAWD_NIGHT, night);
        mascot::turn_away(canvas, set.host, set.size, ms, skin);
    }
}

/// The sky from dusk down to a warm horizon and on into the night, the sun
/// going under it, stars and a crescent moon where no word stands, and two
/// ridges before the ground. The ridge carries a little of the glow.
fn sky(stage: &mut Stage, set: &Set, said: &Speech, thinking: &Thinking, evening: Evening) {
    let beat = stage.now.beat;
    let night = evening.night;
    let canvas = &mut stage.canvas;
    let [high, low] = scene::DUSK;
    let deep = f64::from(set.ground_y.max(1));
    let sun = set.floppy_x - 11 * set.size;
    let shades = canvas.shades();
    let [top, horizon] = scene::NIGHTFALL;
    let sunk = evening.sunk();
    let dimmed = smooth(sunk / GLARE_DROP);
    // The 256 colours lack the steps between a dusk and a night: a fade would
    // send their bands back and forth. There the dusk slides down behind the
    // ridges as it is, a row at a time, and leaves the blue of its top.
    let (sinks, glare) = if shades {
        (sunk, 0.85f64.mul_add(-dimmed, 1.0))
    } else {
        (0.0, 1.0)
    };
    let shown = |middle: f64| {
        let blue = DUSK_TOP * deep;
        if shades || middle <= blue {
            return middle;
        }
        let slid = (deep - blue) * evening.along.powi(2) / f64::from(PX);
        slid.round().mul_add(-f64::from(PX), middle).max(blue)
    };
    canvas.backdrop(0, set.ground_y, |col, middle| {
        let down = (shown(middle) / deep).clamp(0.0, 1.0);
        let dx = f64::from(col * PX - sun) * 0.45 / deep;
        let from_sun = dx.hypot(1.0 + sinks - down);
        let light = (-SUN_FADES).mul_add(from_sun, 1.0).max(0.0);
        let sky = scene::NIGHT[0].mix(high, down * 1.6).mix(low, down.powi(2));
        let sky = if shades {
            sky.mix(top.mix(horizon, down), evening.dark(down))
        } else {
            sky
        };
        let dusk = sky
            .lit(scene::PINK, light * 0.5f64.mul_add(glare, 0.4))
            .lit(scene::CLOCK_LED, light.powi(2));
        let core = (light * 1.36).powi(5) * glare;
        if shades {
            dusk.lit(scene::SUN, core).lit(scene::LAMP_RIM, core * 0.55)
        } else {
            dusk.mix(scene::LAMP, core)
        }
    });
    sun_disc(canvas, set, sun, sunk, dimmed);
    for i in 0..12u32 {
        let x = (props::scatter(i + 50) * f64::from(set.width)) as i32;
        let y = (props::scatter(i).mul_add(0.28, 0.53) * deep) as i32;
        let wide = (props::scatter(i + 27) * 9.0) as i32 * set.size;
        // Whole columns: a streak never ends half way across a cell.
        let [from, to] = [x, x + wide].map(|x| x / PX * PX);
        let thick = 0.13 * (1.0 - night);
        canvas.veil((from, y), (to, y + 1), scene::CLOUD, thick);
    }
    for star in 0..40u32 {
        let x = (props::scatter(star + 3) * f64::from(set.width - 4)) as i32 + 2;
        let y = (props::scatter(star + 211) * f64::from(set.ground_y) * 0.6) as i32 + 1;
        if said.covers((x - 1, y - 1), (x + 2, y + 2)) || thinking.covers(x, y) {
            continue;
        }
        let twinkle = if beat == 0 {
            0.55
        } else {
            0.25f64.mul_add((beat as f64 / 800.0 + f64::from(star)).sin(), 0.5)
        };
        let lit = thinking.lights(f64::from(x), f64::from(y));
        let paint = scene::STAR.mix(scene::GLOW, lit * 0.75);
        canvas.blend(x, y, paint, 0.25f64.mul_add(night, twinkle));
    }
    let reach = 3 * set.grown + 1;
    let (mx, my) = (set.width - 4 * PX - 2 * reach, reach + 1);
    if !said.covers((mx - 2 * reach, my - reach), (mx + 2 * reach, my + reach)) {
        let moon = (f64::from(mx), f64::from(my));
        canvas.glow(
            moon,
            f64::from(3 * reach),
            scene::MOONLIGHT,
            0.24f64.mul_add(night, 0.38),
        );
        let moonlit = scene::MOON.mix(scene::WHITE, 0.6 * night);
        let disc = |dx: i32, dy: i32, r: i32| dx * dx + 4 * dy * dy <= 4 * r * r;
        for dy in -reach..=reach {
            for dx in -2 * reach..=2 * reach {
                if disc(dx, dy, reach) && !disc(dx + reach, dy + reach / 2, reach) {
                    canvas.blend(mx + dx, my + dy, moonlit, 0.95);
                }
            }
        }
    }
    canvas.glow(
        (f64::from(set.floppy_x), f64::from(set.ground_y)),
        f64::from(set.ground_y) * 0.9,
        scene::LAMPLIGHT,
        0.3 * (1.0 - night),
    );
    canvas.aura(
        (thinking.glow.x, thinking.glow.y),
        thinking.glow.r,
        &thinking.layers(),
        thinking.shine,
    );
    for (ridge, (paint, dark)) in (0..).zip(scene::RIDGE.into_iter().zip(scene::RIDGE_NIGHT)) {
        let tall = (6 - 2 * ridge) * set.grown + 2;
        let seed = u32::try_from(40 * ridge).unwrap_or(0);
        for x in (0..set.width).step_by(2) {
            let across = f64::from(x) / f64::from(set.width);
            let ridge_line = across
                .mul_add(19.0, f64::from(ridge))
                .sin()
                .mul_add(0.28, 0.45);
            let grain = props::scatter(u32::try_from(x / PX).unwrap_or(0) + seed);
            let wave = grain.mul_add(0.12, ridge_line);
            let valley = (f64::from((x - sun).abs()) / f64::from(10 * set.size)).min(1.0);
            let peak = (wave * f64::from(tall) * valley).round() as i32;
            let shadow = paint
                .lit(scene::LAMP, (1.0 - valley) * 0.42)
                .mix(dark, night);
            let top = set.ground_y - peak - 1;
            ridge_face(canvas, thinking, (x, top), set.ground_y, shadow, ridge == 1);
        }
    }
}

/// One column of a ridge from `top` down to `foot`, `ridge` in the dark and
/// the glow on it: faint down its face, and along its edge on the `near` one.
/// The 256 colours have no steps for that: there the ridge is one dusky blue
/// near the glow, as round as it is.
fn ridge_face(
    canvas: &mut Canvas,
    thinking: &Thinking,
    (x, top): (i32, i32),
    foot: i32,
    ridge: Paint,
    near: bool,
) {
    const EDGE: [f64; 6] = [0.7, 0.32, 0.22, 0.18, 0.15, 0.13];
    const FACE: f64 = 0.12;
    let lit = thinking.rims(x);
    for (nth, y) in (top..foot).enumerate() {
        let paint = if canvas.shades() {
            let edge = EDGE.get(nth).filter(|_| near);
            ridge.mix(scene::GLOW, edge.copied().unwrap_or(FACE) * lit)
        } else if thinking
            .glow
            .holds(f64::from(x + 1), f64::from(y) + 0.5, -0.2 * thinking.glow.r)
        {
            scene::GLOW_HALO.mix(scene::RIDGE[0], 0.7)
        } else {
            ridge
        };
        canvas.fill((x, y), (x + PX, y + 1), paint);
    }
}

/// The sun as its glare dims, `shown` of it, its middle on pixel column `x` and
/// `sunk` heights of the sky under the horizon. It goes down a part of a pixel
/// row at a time where the terminal has the colours for it.
fn sun_disc(canvas: &mut Canvas, set: &Set, x: i32, sunk: f64, shown: f64) {
    let reach = f64::from(3 * set.size);
    let middle = (1.0 + sunk) * f64::from(set.ground_y);
    let paint = scene::LAMP_RIM.mix(scene::SUN, shown);
    let wide = (reach / 0.45) as i32 / PX * PX;
    for y in set.ground_y - 3 * set.size - 1..set.ground_y {
        let low = if canvas.shades() {
            shown * (f64::from(y) - middle + reach) / reach
        } else {
            0.0
        };
        let paint = paint.mix(scene::LAMP, low);
        for left in (x / PX * PX - wide - PX..=x + wide + PX).step_by(2) {
            let across = f64::from(left + 1 - x) * 0.45;
            let edge = reach - across.hypot(f64::from(y) + 0.5 - middle) + 0.5;
            let share = edge.clamp(0.0, 1.0);
            let share = if canvas.shades() {
                share
            } else {
                share.round()
            };
            canvas.veil((left, y), (left + PX, y + 1), paint, share * shown);
        }
    }
}

/// The year's floppy on its stand, glowing, `risen` of the way up, a touch of
/// the light at the right edge, `shine` of it, on the side it faces.
fn floppy(stage: &mut Stage, set: &Set, year: i32, risen: f64, shine: f64) {
    if risen <= 0.0 {
        return;
    }
    let beat = stage.now.beat;
    let canvas = &mut stage.canvas;
    let grown = set.grown;
    // Leave room for the brass contacts below a whole row of type.
    let (wide, tall) = (7 * PX * set.size, 6 * set.size);
    let lift = ((1.0 - risen) * f64::from(2 * PX)).round() as i32;
    let foot = (set.ground_y - PX * grown) / PX * PX + lift / PX * PX;
    let (x0, y0) = ((set.floppy_x - wide / 2) / PX * PX, foot - tall);
    let (x1, y1) = (x0 + wide, foot);
    canvas.glow(
        (f64::from(set.floppy_x), f64::from(y0 + tall / 2)),
        f64::from(tall) * 1.4,
        scene::GOLD,
        0.34 * risen,
    );
    let [body, shutter, paper] = scene::FLOPPY;
    props::plate(canvas, (x0, y0), (x1, y1), grown, body, scene::BOOK_CLASP);
    // The shutter at its top, the label under it.
    let slide = (x0 + wide / 4, x1 - wide / 4);
    let shut = y0 + grown + (tall / 4).max(1);
    canvas.fill((slide.0, y0 + grown), (slide.1, shut), shutter);
    canvas.fill(
        (slide.1 - wide / 8 - grown, y0 + grown),
        (slide.1 - wide / 8 + grown, shut),
        body,
    );
    let label_row = (y1 - 3 * grown - 3) / PX;
    canvas.fill(
        (x0 + PX, label_row * PX),
        (x1 - PX, (label_row + 1) * PX),
        paper,
    );
    canvas.fill(
        (x0 + PX, label_row * PX - 1),
        (x1 - PX, label_row * PX),
        scene::LAMP,
    );
    // Contacts rise out of the dark socket under the label.
    let lip = (label_row + 1) * PX;
    canvas.fill((x0 + grown, lip), (x1 - grown, y1), scene::INK);
    for pin in 0..7 {
        let x = x0 + wide / 5 + pin * wide / 11;
        canvas.fill((x, lip + 1), (x + grown + 1, y1), scene::GOLD);
    }
    canvas.fill((x0 - 2 * PX, y1), (x1 + 2 * PX, set.ground_y), scene::CASE);
    canvas.fill((x0 - 2 * PX, y1), (x1 + 2 * PX, y1 + grown), scene::GOLD);
    canvas.fill(
        (set.floppy_x - 2 * grown, y1 + grown),
        (set.floppy_x + 2 * grown, set.ground_y),
        scene::CLOCK_LED,
    );
    canvas.fill((x0 + grown, y0), (x1 - grown, y0 + grown), scene::GOLD);
    canvas.fill(
        (slide.0, y0 + grown),
        (slide.1, y0 + grown + 1),
        scene::IVORY,
    );
    if canvas.shades() {
        canvas.veil((x1 - grown, y0), (x1, y1), scene::GLOW_CORE, 0.42 * shine);
    }
    if risen >= 1.0 {
        let words = ratatui::text::Span::styled(
            format!("{year}.ctx"),
            ratatui::style::Style::new()
                .fg(scene::THOUGHT_INK.color())
                .bg(paper.color())
                .bold(),
        );
        props::centred(canvas, (x0 / PX, x1 / PX), label_row, Line::from(words));
        let twinkle = if beat == 0 {
            0.9
        } else {
            0.35f64.mul_add((beat as f64 / 500.0).sin(), 0.6)
        };
        let (x, y) = (x1 + 4 * grown, y0 + 2 * grown);
        let centre = (f64::from(x), f64::from(y));
        canvas.glow(centre, f64::from(5 * grown), scene::LAMP, twinkle * 0.8);
        props::glint(canvas, (x, y), 3 * grown, scene::SPARKLE, twinkle);
        canvas.fill((x - 1, y - 2), (x + 1, y + 3), scene::LAMP_RIM);
        canvas.fill((x - 3, y), (x + 3, y + 1), scene::LAMP_RIM);
    }
}

/// The ground everything stands on, a pool of the glow on its right end, and
/// the dark under it where the small lines are set.
fn ground(canvas: &mut Canvas, set: &Set, height: i32, night: f64, thinking: &Thinking) {
    let strip = scene::GROUND_STRIP.mix(scene::GROUND_NIGHT, night);
    let under = scene::RIDGE[0].mix(scene::RIDGE_NIGHT[0], night);
    let shades = canvas.shades();
    let lit = scene::GLOW.mix(scene::GLOW_CORE, 0.1);
    canvas.backdrop(set.ground_y, set.ground_y + 1, |col, _| {
        match thinking.pools(col * PX) {
            pool if shades => strip.mix(lit, pool * 0.85),
            0.62.. => scene::GLOW,
            0.35.. => scene::GLOW_HALO,
            _ => strip,
        }
    });
    canvas.backdrop(set.ground_y + 1, set.ground_y + PX, |col, _| {
        let side = scene::GLOW.mix(scene::GLOW_HALO, 0.6).shaded(0.1);
        match thinking.pools(col * PX) {
            pool if shades => strip.shaded(0.45).mix(side, pool * 0.75),
            0.62.. => scene::GLOW_HALO.shaded(0.25),
            0.35.. => scene::GLOW_HALO.shaded(0.5),
            _ => strip.shaded(0.45),
        }
    });
    canvas.backdrop(set.ground_y + PX, height, |_, _| under.shaded(0.55));
}

/// The thought cloud, `grown` of the way out of the largest puff: round lobes of
/// different sizes, its underside shaded, the glow on the side it hangs over.
fn cloud(canvas: &mut Canvas, thinking: &Thinking, grown: f64) {
    let [.., from] = thinking.puffs;
    let lobes = thinking.lobes.map(|lobe| Round {
        x: (lobe.x - from.x).mul_add(grown, from.x),
        y: (lobe.y - from.y).mul_add(grown, from.y),
        r: lobe.r * grown,
    });
    let inside = |x: f64, y: f64| lobes.iter().any(|lobe| lobe.spreads(x, y, 0.0));
    let shades = canvas.shades();
    let edge = |of: fn(Round) -> f64, pick: fn(f64, f64) -> f64, from: f64| {
        lobes.into_iter().map(of).fold(from, pick) as i32
    };
    let across = edge(
        |lobe| lobe.x - lobe.r * LOBE_WIDE / ASPECT,
        f64::min,
        f64::MAX,
    )..=edge(|lobe| lobe.x + lobe.r * LOBE_WIDE / ASPECT, f64::max, 0.0);
    let down = edge(|lobe| lobe.y - lobe.r, f64::min, f64::MAX)
        ..=edge(|lobe| lobe.y + lobe.r, f64::max, 0.0);
    let (deep, paler) = thinking.shaded;
    for y in down {
        for x in across.clone() {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            if !inside(px, py) {
                continue;
            }
            let lit = thinking.lights(px, py);
            let under = !inside(px, py + deep);
            let paint = if under {
                scene::THOUGHT_SHADE
            } else if shades && !inside(px, py + paler) {
                scene::THOUGHT.mix(scene::THOUGHT_SHADE, 0.42)
            } else {
                scene::THOUGHT
            };
            let paint = if shades {
                paint.mix(scene::GLOW, lit * 0.6)
            } else if under && lit > 0.25 {
                scene::THOUGHT.mix(scene::GLOW, 0.55)
            } else {
                paint
            };
            canvas.blend(x, y, paint, 1.0);
        }
    }
}

/// How much puff `nth` (the small one at the glow is `0`) has swelled at
/// `beat` ms: a crest passes from the small puff to the large one and back to
/// rest, once a round. Standing still (`0`) they are at rest.
fn puff_swell(beat: u64, nth: usize) -> f64 {
    if beat == 0 {
        return 0.0;
    }
    let phase = (beat % SWELL_MS) as f64 / SWELL_MS as f64;
    let u = SWELL_LAG.mul_add(-(nth as f64), phase) / SWELL_WIDE;
    if !(0.0..=1.0).contains(&u) {
        return 0.0;
    }
    (std::f64::consts::PI * u).sin()
}

/// The three puffs that climb from the glow's side to the cloud, each larger
/// and paler than the one before.
fn puffs(canvas: &mut Canvas, thinking: &Thinking, now: Moment) {
    const BLUE: [f64; 3] = [0.55, 0.25, 0.05];
    for (nth, (puff, blue)) in thinking.puffs.into_iter().zip(BLUE).enumerate() {
        if now.t < PUFFS_FROM_MS + PUFF_APART_MS * nth as u64 {
            continue;
        }
        let puff = Round {
            r: puff.r * SWELL_BY.mul_add(puff_swell(now.beat, nth), 1.0),
            ..puff
        };
        let paint = scene::THOUGHT.mix(scene::GLOW, blue);
        let shade = paint.mix(scene::GLOW_HALO, 0.28);
        let across = puff.r / ASPECT;
        for y in (puff.y - puff.r) as i32..=(puff.y + puff.r) as i32 {
            for x in (puff.x - across) as i32..=(puff.x + across) as i32 {
                let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                if puff.inks(px, py) {
                    let under = nth > 0 && !puff.inks(px, py + 1.0);
                    canvas.blend(x, y, if under { shade } else { paint }, 1.0);
                }
            }
        }
    }
}

/// How strongly the crest lights an eye at character `col` of the first
/// thought, `held` ms into its hold: the crest crosses from the first eye to
/// the last over the hold, so the left eye peaks before the right.
fn crest(held: u64, col: usize) -> f64 {
    let along = (held as f64 / HOLD_MS as f64).min(1.0);
    let at = 7.0f64.mul_add(along, 20.5);
    (1.0 - (col as f64 - at).abs() / 2.2).clamp(0.0, 1.0)
}

/// The cloud's thoughts at `beat`: what it types, the first thought's eyes
/// blue with a lighter crest passing over them while the line holds, and a
/// caret that blinks while the card moves: after the last letter of a thought
/// that shows, or on the first letter of the thought that comes next while
/// the cloud is empty.
fn cloud_words(canvas: &mut Canvas, thinking: &Thinking, beat: u64) {
    let typed = bubble(beat);
    let thought = thought_at(beat);
    let (starts, row) = thinking.text;
    // The first thought's eyes are blue while they show; its hold adds the
    // crest passing over them.
    let eyes = thought.filter(|t| t.line == 0).map(|t| t.held);
    // The column the text starts on: the thought that shows or, on an empty
    // cloud, the one that comes next, wrapped round after the last.
    let start = match thought {
        None => starts[0],
        Some(t) if t.shown == 0 => starts[(t.line + 1) % Goodbye::LINES.len()],
        Some(t) => starts[t.line],
    };
    let spans: Vec<Span<'static>> = typed
        .chars()
        .enumerate()
        .map(|(at, ch)| {
            let paint = match (eyes, ch) {
                (Some(held), '>' | '▮') => {
                    let sweep = held.map_or(0.0, |held| crest(held, at));
                    scene::THOUGHT_EYE.mix(scene::THOUGHT_EYE_CREST, sweep)
                }
                _ => scene::THOUGHT_INK,
            };
            Span::styled(ch.to_string(), Style::new().fg(paint.color()).bold())
        })
        .collect();
    canvas.label(start, row, Line::from(spans));
    // The caret: a bar on the half cell after the last letter, or on the next
    // thought's first letter while the cloud is empty. Standing still, the
    // cloud has none.
    if beat > 0 && (beat / CARET_MS).is_multiple_of(2) {
        let x = (start + i32::try_from(typed.chars().count()).unwrap_or(0)) * PX;
        canvas.fill((x, row * PX), (x + 1, (row + 1) * PX), scene::CARET);
    }
}
