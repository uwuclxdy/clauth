//! The story's first card: the mascot at a desk by the window, at the hour the
//! year began. The clock shows that hour and the sky is that hour's; the
//! folder it happened in comes up on the monitor as the sentence names it.

use chrono::Timelike;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Delivery, HIDDEN_FOLDER, OPENING_TAIL_MS, Opening, Tone};
use super::super::format::truncate;
use super::canvas::{Canvas, PX};
use super::letters::{self, Ink, Size};
use super::mascot::{self, Pose, Side};
use super::pen::Spot;
use super::speech::{Room, Speech};
use super::stage::Stage;
use crate::format::escape_control;

/// When the lamp comes on, and how long it takes to warm.
const LAMP_AT_MS: u64 = 120;
const LAMP_MS: u64 = 450;
/// When the first line of code types itself onto the monitor, how long one
/// takes, and how long after it the next one starts.
const CODE_AT_MS: u64 = 700;
const CODE_MS: u64 = 420;
const CODE_EVERY_MS: u64 = 560;
/// How long the mascot waves as a sentence starts and after the last one.
const WAVE_MS: u64 = 620;
/// How long its head stays down on a word.
const NOD_MS: u64 = 90;

/// The part of a day a sky shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sky {
    Night,
    Dawn,
    Day,
    Dusk,
}

impl Sky {
    fn at(hour: u32) -> Self {
        match hour {
            5..8 => Self::Dawn,
            8..17 => Self::Day,
            17..20 => Self::Dusk,
            _ => Self::Night,
        }
    }

    fn paints(self) -> [Paint; 2] {
        match self {
            Self::Night => scene::NIGHT,
            Self::Dawn => scene::DAWN,
            Self::Day => scene::DAY,
            Self::Dusk => scene::DUSK,
        }
    }

    /// How bright its stars are.
    fn stars(self) -> f64 {
        match self {
            Self::Night => 0.62,
            Self::Dawn | Self::Dusk => 0.3,
            Self::Day => 0.0,
        }
    }
}

/// Where everything stands, in pixels.
struct Set {
    /// The mascot's size: the rest is drawn to it.
    size: i32,
    /// How much bigger than at 120 columns the furniture is, never smaller.
    grown: i32,
    /// The first pixel row of the window sill, the wall under it and the desk.
    sill: i32,
    wall: i32,
    desk: i32,
    /// The window's left post: its first pixel column, and the one past it.
    post: (i32, i32),
    mascot: Spot,
    /// The monitor's corners.
    monitor: ((i32, i32), (i32, i32)),
    lamp: i32,
    /// The clock's right edge.
    clock: i32,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let desk = stage.rows * PX - (8 * size / 3).max(8);
        let wall = desk - 13 * size / 3;
        let sill = wall - size.max(3);
        // The desk's things keep together in the middle of a wide stage.
        // Each on whole cells, so no cell has to show more than two colours.
        let left = stage.cols - 40 * size;
        let at = |tenths: i32| (left + tenths * size * PX / 10) / PX * PX;
        // The mascot's middle is an odd pixel where that sets its body's edge
        // on a cell's: its grid is 17 blocks wide, the body from the third.
        let odd = i32::from(matches!(size % 4, 2 | 3));
        let small = size < 3;
        let post = if small {
            (0, 3)
        } else {
            (3 * (size - 2) * PX, (3 * (size - 2) + 2 * grown) * PX)
        };
        let monitor = if small {
            (at(214), at(358))
        } else {
            (at(228), at(342))
        };
        Self {
            size,
            grown,
            sill,
            wall,
            desk,
            post,
            mascot: Spot {
                x: at(155) + odd,
                y: desk + 1,
            },
            monitor: ((monitor.0, desk - 2 - 14 * size / 3), (monitor.1, desk - 2)),
            lamp: if small { at(38) } else { at(363) },
            clock: if small { at(398) } else { at(92) },
        }
    }

    /// The window's cells, for the sentences: clear of its posts, but on the
    /// narrowest stage the words need every column and may reach over them.
    fn room(&self, stage: &Stage) -> Room {
        let margin = if stage.cols < 88 {
            1
        } else {
            (self.post.1 + PX - 1) / PX + 1
        };
        Room {
            col: margin,
            row: 0,
            cols: stage.cols - 2 * margin,
            rows: self.sill / PX,
        }
    }
}

pub(super) fn draw(card: &Opening, stage: &mut Stage) -> Option<(i32, i32)> {
    let set = Set::of(stage);
    let hide = stage.hide_folders;
    let speech = Speech::opening(&card.lines, hide, set.room(stage))?;
    let delivery = Delivery::of(&card.lines, hide);
    let sky = Sky::at(card.when.hour());

    window(stage, &set, sky, &speech);
    room_and_desk(stage, &set, sky);
    let clock = clock(stage, &set, card);
    monitor(stage, &set);
    mug(stage, &set);
    let lamp = lamp_stem(stage, &set, &speech);
    lights(stage, &set, clock, lamp);
    stage.canvas.vignette(0.42);
    lamp_shade(stage, &set, lamp);

    let folder_at = delivery
        .folder_at(&card.lines, hide)
        .or_else(|| card.folder.as_ref().map(|_| delivery.end));
    screen(stage, &set, card, folder_at);
    clock_digits(stage, &set, card, clock);
    speech.draw(&mut stage.canvas, &delivery, stage.now.t);
    narrator(stage, &set, &delivery);
    Some(mascot::heart(set.mascot, set.size))
}

/// A fixed scatter of values in `0.0..1.0`, one per `seed`.
fn scatter(seed: u32) -> f64 {
    let h = seed.wrapping_mul(0x9E37_79B1);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    f64::from((h ^ (h >> 15)) >> 8) / f64::from(1u32 << 24)
}

/// The sky through the window, what shines in it where no word stands, and the
/// window's posts.
fn window(stage: &mut Stage, set: &Set, sky: Sky, speech: &Speech) {
    let [top, horizon] = sky.paints();
    let depth = f64::from(set.sill.max(1));
    // Slow off the top, so the dark behind the words lasts.
    stage.canvas.backdrop(0, set.sill, |_, y| {
        let down = y / depth;
        top.mix(horizon, down * 0.2f64.mul_add(down, 0.8))
    });
    stars(stage, set, sky, speech);
    sun_or_moon(&mut stage.canvas, set, sky, speech);
    if sky == Sky::Day {
        clouds(&mut stage.canvas, set, speech);
    }
    posts(&mut stage.canvas, set);
}

/// Twinkling stars, as bright as the sky lets them be.
fn stars(stage: &mut Stage, set: &Set, sky: Sky, speech: &Speech) {
    if sky.stars() <= 0.0 {
        return;
    }
    let canvas = &mut stage.canvas;
    let (width, beat) = (canvas.width(), stage.now.beat);
    let count = u32::try_from(width * set.sill / 110).unwrap_or(0);
    for seed in 0..count {
        let x = (scatter(seed * 3) * f64::from(width)) as i32;
        let y = (scatter(seed * 3 + 1) * f64::from(set.sill) * 0.92) as i32;
        if speech.covers((x - 1, y - 1), (x + 2, y + 2)) {
            continue;
        }
        let phase = scatter(seed * 3 + 2);
        let wave = (beat as f64 / 1_400.0 + phase).fract();
        let twinkle = 0.65f64.mul_add(phase, 0.35) * (0.5 - (wave - 0.5).abs()).mul_add(0.7, 0.65);
        canvas.blend(x, y, scene::STAR, sky.stars() * twinkle);
    }
}

/// The moon, a crescent, or by day the sun: high, or low behind the sill on
/// the side away from the lamp. A rising or a setting sun tries low first.
fn sun_or_moon(canvas: &mut Canvas, set: &Set, sky: Sky, speech: &Speech) {
    let width = canvas.width();
    // Its disc's pixels down from the middle, and across.
    let (round, reach) = (5 * set.grown, 11 * set.grown);
    let left = set.post.1 + reach + 3 * set.grown;
    let right = width - left;
    // Low, it stands half behind the window's post, clear of a wide line.
    let aside = set.post.1 + 7 * set.grown;
    let away = if set.lamp > width / 2 {
        aside
    } else {
        width - aside
    };
    let top = 17 * set.grown / 2;
    let (high, low) = ([(right, top), (left, top)], (away, set.sill - 1));
    let places = match sky {
        Sky::Night | Sky::Day => [high[0], high[1], low],
        Sky::Dawn | Sky::Dusk => [low, high[0], high[1]],
    };
    let free = places.into_iter().find(|(x, y)| {
        let under = (y + round + 1).min(set.sill);
        !speech.covers((x - reach, y - round), (x + reach + 1, under))
    });
    let Some((x, y)) = free else { return };

    let (paint, light, shine) = match sky {
        Sky::Night => (scene::MOON, scene::MOONLIGHT, 0.34),
        Sky::Dawn | Sky::Day | Sky::Dusk => (scene::SUN, scene::SUN, 0.4),
    };
    let radius = f64::from(round);
    canvas.glow((f64::from(x), f64::from(y)), radius * 2.6, light, shine);
    for (dx, dy) in (-round..=round).flat_map(|dy| (-reach..=reach).map(move |dx| (dx, dy))) {
        // In the disc's own radius, a pixel being less than half as wide as
        // it is tall.
        let across = (f64::from(dx) + 0.5) * 0.45 / radius;
        let down = f64::from(dy) / radius;
        // A second disc bites the crescent out of the moon's.
        let bitten = sky == Sky::Night && (across + 0.5).hypot(down + 0.35) <= 0.85;
        if across.hypot(down) <= 0.96 && !bitten && y + dy < set.sill {
            canvas.blend(x + dx, y + dy, paint, 0.92);
        }
    }
}

fn clouds(canvas: &mut Canvas, set: &Set, speech: &Speech) {
    let (long, thick) = (18 * set.grown, 2 * set.grown);
    for (seed, along) in [(1, 0.08), (2, 0.3), (3, 0.86)] {
        let x = (along * f64::from(canvas.width())) as i32;
        let y = (scatter(seed).mul_add(0.6, 0.2) * f64::from(set.sill)) as i32;
        if speech.covers((x, y - thick), (x + long, y + thick)) {
            continue;
        }
        let puff = ((x + long / 4, y - thick), (x + long / 4 * 3, y));
        canvas.veil((x, y), (x + long, y + thick), scene::CLOUD, 0.5);
        canvas.veil(puff.0, puff.1, scene::CLOUD, 0.5);
    }
}

/// The window's posts, and the wall beside them.
fn posts(canvas: &mut Canvas, set: &Set) {
    let width = canvas.width();
    let (from, to) = set.post;
    let wood = scene::WOOD;
    for (from, to) in [(from, to), (width - to, width - from)] {
        canvas.fill((from, 0), (to, set.sill), wood[2]);
        canvas.fill(
            (from, 0),
            (from + (to - from) / 2, set.sill),
            wood[1].shaded(0.25),
        );
    }
    for (from, to) in [(0, from), (width - from, width)] {
        canvas.fill((from, 0), (to, set.sill), scene::ROOM_SEAM);
    }
}

/// The sill, the wall under it and the desk.
fn room_and_desk(stage: &mut Stage, set: &Set, sky: Sky) {
    let canvas = &mut stage.canvas;
    let width = canvas.width();
    let bottom = canvas.height();
    // What daylight there is comes into the room.
    let daylight = match sky {
        Sky::Night => 0.0,
        Sky::Dawn | Sky::Dusk => 0.1,
        Sky::Day => 0.2,
    };
    let horizon = sky.paints()[1];
    let plank = 6 * set.grown;
    canvas.backdrop(set.sill, set.desk, |col, _| {
        let paint = if col % plank == 0 {
            scene::ROOM_SEAM
        } else {
            scene::ROOM
        };
        paint.mix(horizon, daylight)
    });
    let mut bands = |top: i32, height: i32, paints: [Paint; 3]| {
        for (paint, nth) in paints.into_iter().zip(0..) {
            let (from, to) = (top + height * nth / 3, top + height * (nth + 1) / 3);
            canvas.fill((0, from), (width, to), paint);
        }
    };
    bands(set.sill, set.wall - set.sill, scene::WOOD);
    let edge = 3 * set.grown;
    bands(set.desk, edge, scene::DESK);
    let front = set.desk + edge;
    let depth = f64::from((bottom - front).max(1));
    let [lit, dark] = scene::DESK_FRONT;
    canvas.backdrop(front, bottom, |_, y| {
        lit.mix(dark, (y - f64::from(front)) / depth)
    });
}

/// How the clock shows its digits: in large letters, or on a small stage as
/// normal text.
fn digits(set: &Set) -> Option<Size> {
    match set.size {
        ..3 => None,
        3 | 4 => Some(Size::Display),
        5 => Some(Size::Large),
        _ => Some(Size::Huge),
    }
}

fn hour(card: &Opening) -> String {
    let (_, hour) = card.when.hour12();
    format!("{hour}:{:02}", card.when.minute())
}

/// The clock's case; answers the corners of its face.
fn clock(stage: &mut Stage, set: &Set, card: &Opening) -> ((i32, i32), (i32, i32)) {
    let frame = set.grown;
    let (wide, tall) = match digits(set) {
        Some(size) => (
            letters::width(&hour(card), size).unwrap_or(0) + 8 * frame,
            size.cap() + 2 * frame,
        ),
        None => (6 * PX, PX + 2),
    };
    let right = set.clock - 2 * frame;
    let bottom = set.desk - frame;
    let face = ((right - wide, bottom - tall), (right, bottom));
    let ((x0, y0), (x1, y1)) = face;
    let canvas = &mut stage.canvas;
    canvas.fill(
        (x0 - 2 * frame, y0 - frame),
        (x1 + 2 * frame, set.desk),
        scene::CASE,
    );
    canvas.fill(
        (x0 - 2 * frame, y0 - frame),
        (x1 + 2 * frame, y0),
        scene::CASE_LIT,
    );
    canvas.fill((x0, y0), (x1, y1), scene::CLOCK_FACE);
    face
}

fn clock_digits(stage: &mut Stage, set: &Set, card: &Opening, face: ((i32, i32), (i32, i32))) {
    let ((x0, y0), (x1, _)) = face;
    let hour = hour(card);
    let canvas = &mut stage.canvas;
    let Some(size) = digits(set) else {
        let cells = i32::try_from(hour.len()).unwrap_or(0);
        let col = x0 / PX + ((x1 - x0) / PX - cells) / 2;
        canvas.words(col, y0 / PX + 1, &[(hour, scene::CLOCK_LED)], 1.0);
        return;
    };
    let width = letters::width(&hour, size).unwrap_or(0);
    let ink = Ink {
        paint: scene::CLOCK_LED,
        alpha: 1.0,
        shadow: false,
    };
    let x = x0 + (x1 - x0 - width) / 2;
    letters::draw(canvas, (x, y0 + set.grown), &hour, size, ink);
}

fn monitor(stage: &mut Stage, set: &Set) {
    let canvas = &mut stage.canvas;
    let ((x0, y0), (x1, y1)) = set.monitor;
    let middle = i32::midpoint(x0, x1);
    let foot = 5 * set.size;
    canvas.fill(
        (middle - foot / 2, y1),
        (middle + foot / 2, set.desk),
        scene::CASE.shaded(0.3),
    );
    canvas.fill((x0, y0), (x1, y1), scene::CASE);
    canvas.fill((x0, y0), (x1, y0 + set.grown), scene::CASE_LIT);
    let ((x0, y0), (x1, y1)) = glass(set);
    let [lit, dark] = scene::SCREEN;
    let depth = f64::from((y1 - y0).max(1));
    for y in y0..y1 {
        let paint = lit.mix(dark, f64::from(y - y0) / depth);
        canvas.fill((x0, y), (x1, y + 1), paint);
    }
}

/// The corners of the monitor's glass.
fn glass(set: &Set) -> ((i32, i32), (i32, i32)) {
    let ((x0, y0), (x1, y1)) = set.monitor;
    let frame = set.grown;
    ((x0 + 2 * frame, y0 + frame), (x1 - 2 * frame, y1 - frame))
}

/// What the monitor shows: code typing itself in, then the folder from the
/// moment it is named.
fn screen(stage: &mut Stage, set: &Set, card: &Opening, folder_at: Option<u64>) {
    let ((x0, y0), (x1, y1)) = glass(set);
    let grown = set.grown;
    let roomy = set.size >= 3;
    // A small screen keeps its margins to a column, so a hidden folder's name
    // has room.
    let (left, apart) = if roomy {
        (x0 + 3 * grown * PX / 2, 2 * PX)
    } else {
        (x0 + PX, PX)
    };
    let (t, beat) = (stage.now.t, stage.now.beat);
    let cursor_on = (beat / 530).is_multiple_of(2);
    let named = card
        .folder
        .as_deref()
        .zip(folder_at)
        .filter(|(_, at)| t >= *at);
    let Some((folder, at)) = named else {
        // The model's name, in its own colour, heads the code it is writing
        // where the screen has a row to spare for it.
        let title = card.model.as_ref().filter(|_| roomy);
        let title_row = y0.div_euclid(PX) + 1;
        if let Some((model, family)) = title {
            let cells = usize::try_from((x1 - left) / PX - 1).unwrap_or(0);
            let name = truncate(&escape_control(model), cells);
            let runs = [(name, scene::tone(Tone::Family(*family)))];
            stage.canvas.words(left / PX, title_row, &runs, 0.8);
        }
        let top = if title.is_some() {
            (title_row + 1) * PX + grown
        } else {
            y0 + grown
        };
        let lines = ((y1 - top) / (2 * grown)).min(4);
        for (nth, paint) in (0..lines).zip(scene::CODE) {
            let start = CODE_AT_MS + CODE_EVERY_MS * u64::try_from(nth).unwrap_or(0);
            let long = [24, 14, 30, 18]
                .get(usize::try_from(nth).unwrap_or(0))
                .copied();
            let long = f64::from(long.unwrap_or(0) * set.size / 3 * PX / 2);
            let typed = t.saturating_sub(start) as f64 / CODE_MS as f64;
            let y = top + nth * 2 * grown;
            let end = left + (long * typed.min(1.0)) as i32;
            stage
                .canvas
                .fill((left, y), (end.min(x1 - PX), y + grown), paint);
        }
        return;
    };

    let folder = if stage.hide_folders {
        HIDDEN_FOLDER
    } else {
        folder
    };
    let pop = stage.eased(at, 260);
    let (wide, tall) = (14 * grown, 5 * grown + 1);
    // The folder and its name share a row of cells.
    let icon_y = y0 + ((y1 - y0 - tall) / 2).max(0);
    let rise = ((1.0 - pop) * 2.0).round() as i32;
    let [tab, front, under] = scene::FOLDER;
    let canvas = &mut stage.canvas;
    let y = icon_y + rise;
    canvas.veil((left, y), (left + wide * 3 / 7, y + grown), tab, pop);
    canvas.veil((left, y + grown), (left + wide, y + tall), front, pop);
    canvas.veil(
        (left, y + tall - grown),
        (left + wide, y + tall),
        under,
        pop,
    );

    let text = (left + wide + apart + PX - 1) / PX * PX;
    let cells = usize::try_from((x1 - text) / PX).unwrap_or(0);
    let label_row = if roomy {
        icon_y / PX
    } else {
        (icon_y + tall / 2) / PX
    };
    let name = Line::from(Span::styled(
        truncate(&escape_control(folder), cells),
        Style::new().fg(scene::CREAM.color()).bold(),
    ));
    if pop >= 0.5 {
        canvas.label(text / PX, label_row, name);
    }
    if roomy {
        let top = (label_row + 1) * PX + grown;
        let long = f64::from(x1 - text - 4 * PX);
        let bars = [(0, 0.62, scene::CODE[0]), (2, 0.86, scene::CODE[2])];
        for (nth, (down, share, paint)) in (1..).zip(bars) {
            let typed = stage.eased(at + 220 * nth, 320);
            let y = top + down * grown;
            let end = text + (long * share * typed) as i32;
            if y + grown > y1 {
                continue;
            }
            stage.canvas.veil((text, y), (end, y + grown), paint, 0.75);
            if down > 0 && typed >= 1.0 && cursor_on {
                let x = end + PX / 2;
                stage
                    .canvas
                    .fill((x, y), (x + PX / 2 * grown, y + grown), scene::WHITE);
            }
        }
    }
}

fn mug(stage: &mut Stage, set: &Set) {
    if set.size < 3 {
        return;
    }
    let grown = set.grown;
    let canvas = &mut stage.canvas;
    let x = set.monitor.0.0 - 8 * grown * PX / 2 - PX;
    let (wide, tall) = (9 * grown, 5 * grown);
    let top = set.desk - tall;
    canvas.fill(
        (x - 2 * grown, top + grown),
        (x, top + 3 * grown),
        scene::MUG.shaded(0.25),
    );
    canvas.fill((x, top), (x + wide, set.desk), scene::MUG);
    canvas.fill(
        (x, set.desk - grown),
        (x + wide, set.desk),
        scene::MUG.shaded(0.4),
    );
    for puff in 0..3 {
        let drift = i32::try_from(stage.now.beat / 320 % 3).unwrap_or(0);
        let y = top - (2 + puff * 2) * grown - drift * grown / 2;
        let x = x + wide / 2 - if (puff + drift) % 2 == 0 { 0 } else { grown };
        let fade = 0.12f64.mul_add(-f64::from(puff), 0.42);
        canvas.veil((x, y), (x + grown, y + grown), scene::STEAM, fade);
    }
}

/// The lamp's stem, tall where no word needs the sky beside it, else short.
/// Answers the pixel row of its shade's rim.
fn lamp_stem(stage: &mut Stage, set: &Set, speech: &Speech) -> i32 {
    let (x, grown) = (set.lamp, set.grown);
    let tall = set.desk - 11 * grown;
    let half = 16 * grown;
    let rim = if speech.covers((x - half, tall - 6 * grown), (x + half, tall)) {
        set.sill + 6 * grown
    } else {
        tall
    };
    let canvas = &mut stage.canvas;
    let stem = scene::LAMP_STEM;
    canvas.fill((x - grown, rim), (x + grown, set.desk), stem);
    canvas.fill(
        (x - 7 * grown, set.desk - grown),
        (x + 7 * grown, set.desk),
        stem,
    );
    rim
}

/// The lamp's shade, lit from inside once the lamp is on.
fn lamp_shade(stage: &mut Stage, set: &Set, rim: i32) {
    let warm = stage.eased(LAMP_AT_MS, LAMP_MS);
    let (x, grown) = (set.lamp, set.grown);
    let canvas = &mut stage.canvas;
    let dark = |paint: Paint| paint.shaded(0.5 * (1.0 - warm));
    for step in 0..6 {
        let y = rim - (6 - step) * grown;
        let half = (6 + step * 8 / 5) * grown;
        for dx in -half..half {
            let edge = f64::from(dx.abs()) / f64::from(half);
            let paint = scene::LAMP.mix(scene::LAMP_RIM, 0.08 * f64::from(step));
            let cloth = dark(paint.shaded(0.26 * edge * edge));
            canvas.fill((x + dx, y), (x + dx + 1, y + grown), cloth);
        }
    }
    let half = 12 * grown;
    canvas.fill(
        (x - half, rim),
        (x + half, rim + grown),
        dark(scene::LAMP_RIM),
    );
}

/// The lights in the room, each a glow over everything behind the mascot.
fn lights(stage: &mut Stage, set: &Set, clock: ((i32, i32), (i32, i32)), rim: i32) {
    let warm = stage.eased(LAMP_AT_MS, LAMP_MS);
    let size = f64::from(set.size);
    let middle = |((x0, y0), (x1, y1)): ((i32, i32), (i32, i32))| {
        (
            f64::from(i32::midpoint(x0, x1)),
            f64::from(i32::midpoint(y0, y1)),
        )
    };
    let canvas = &mut stage.canvas;
    let (lamp, rim, desk) = (f64::from(set.lamp), f64::from(rim), f64::from(set.desk));
    canvas.glow(
        (lamp, 2.0f64.mul_add(size, rim)),
        8.0 * size,
        scene::LAMPLIGHT,
        0.5 * warm,
    );
    canvas.glow((lamp, rim), 3.0 * size, scene::LAMP_RIM, 0.58 * warm);
    canvas.glow((lamp, desk), 5.0 * size, scene::LAMPLIGHT, 0.36 * warm);
    let (mx, my) = middle(set.monitor);
    canvas.glow((mx, my), 8.5 * size, scene::SCREEN_LIGHT, 0.27);
    let glass = (size.mul_add(-1.5, mx), my + size);
    canvas.glow(glass, 4.2 * size, scene::SCREEN_LIGHT, 0.32);
    canvas.glow(middle(clock), 3.4 * size, scene::CLOCK_LED, 0.14);
}

/// The mascot, its keyboard, and its voice.
fn narrator(stage: &mut Stage, set: &Set, delivery: &Delivery) {
    let (t, beat) = (stage.now.t, stage.now.beat);
    let speaking = delivery.speaking(t);
    let waves = delivery
        .starts
        .iter()
        .filter_map(|sentence| sentence.first())
        .copied()
        .chain([delivery.end + (OPENING_TAIL_MS - WAVE_MS) / 2])
        .any(|start| (start..start + WAVE_MS).contains(&t));
    let pose = if waves { Pose::Waving } else { Pose::Typing };
    let nod = speaking.is_some_and(|since| since < NOD_MS);
    mascot::draw(&mut stage.canvas, set.mascot, set.size, pose, beat, nod);

    // The monitor's light on the side of the mascot that faces it.
    let ((_, top), (right, bottom)) = mascot::body(set.mascot, set.size);
    let light = scene::SCREEN_LIGHT.mix(scene::WHITE, 0.45);
    let canvas = &mut stage.canvas;
    let (near, far) = (set.grown, 3 * set.grown);
    canvas.veil((right - far, top), (right, bottom), light, 0.28);
    canvas.veil((right - near, top), (right, bottom), light, 0.4);

    let (x, y) = (set.mascot.x, set.desk);
    let half = 8 * set.size;
    let deep = set.grown;
    canvas.fill((x - half, y - deep), (x + half, y), scene::KEYS[1]);
    canvas.fill((x - half, y), (x + half, y + deep), scene::KEYS[2]);
    let pressed = i32::try_from(beat / 130 % 7).unwrap_or(0);
    let typing = speaking.is_some() || t < delivery.end;
    for key in 0..half / PX {
        let bright = key % 3 == 1 || (typing && key % 7 == pressed);
        if bright {
            let x = x - half + key * 2 * PX;
            canvas.fill((x, y - deep), (x + PX, y), scene::KEYS[0]);
        }
    }

    let open = match speaking {
        Some(since) => 0.45f64.mul_add((since as f64 / 110.0).min(1.0), 0.55),
        None if t < delivery.end => 0.0,
        None => 1.0,
    };
    mascot::voice(canvas, set.mascot, set.size, Side::Left, open);
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_opening.rs"]
mod tests;
