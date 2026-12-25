//! The compactor: the machine `w` opens on, before the story's first card. A
//! dark steel box under a wide brass hopper; tokens fall in, a press comes
//! down on them and the blue gauge fills. Then a cartridge slides out of its
//! slot naming the year and how many cards it holds, and Clawd, who worked
//! the lever, cheers. It plays once and stands on that frame.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{self, Paint, scene};
use super::super::super::wrapped::COMPACTOR_MS;
use super::canvas::{Canvas, PX};
use super::mascot::{self, Pose};
use super::pen::Spot;
use super::props;
use super::stage::Stage;

/// How long the press runs; the cartridge slides out in what is left of
/// [`COMPACTOR_MS`].
const PRESS_MS: u64 = 2_300;

/// The star before the running line turns through these, one every
/// [`TURN_MS`].
const STARS: [char; 4] = ['✻', '✶', '✳', '✢'];
const TURN_MS: u64 = 120;

/// The line over the machine while it runs, `beat` ms in.
pub(super) fn running_line(year: i32, beat: u64) -> String {
    let turn = usize::try_from(beat / TURN_MS).unwrap_or(0) % STARS.len();
    let star = STARS.get(turn).copied().unwrap_or('✻');
    format!("{star} Compacting {year}...")
}

/// The cartridge's two lines: the year, and the cards it holds.
pub(super) fn cartridge_lines(year: i32, memories: usize) -> [String; 2] {
    [
        format!("✦ {year} · IN CONTEXT ✦"),
        format!("{memories} memories kept"),
    ]
}

/// How full the gauge reads `t` ms in, in percent: rising while the press
/// runs, full from then on.
pub(super) fn gauge(t: u64) -> u64 {
    (t.min(PRESS_MS) * 100) / PRESS_MS
}

/// The compactor in words, for a terminal without colour: the running line
/// while it runs, then the cartridge's.
pub(super) fn plain(year: i32, memories: usize, t: u64, beat: u64) -> Vec<Line<'static>> {
    let bold =
        |words: String, colour| Line::from(Span::styled(words, Style::new().fg(colour).bold()));
    if t < COMPACTOR_MS {
        return vec![bold(running_line(year, beat), scene::GOLD.color())];
    }
    let [label, count] = cartridge_lines(year, memories);
    vec![
        bold(label, scene::GOLD.color()),
        Line::from(Span::styled(count, theme::body())),
    ]
}

/// Where the scene's parts stand, in pixels.
struct Set {
    size: i32,
    grown: i32,
    width: i32,
    height: i32,
    /// The floor's first pixel row.
    floor_y: i32,
    /// The machine's box.
    left: i32,
    right: i32,
    top: i32,
    worker: Spot,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let (width, height) = (stage.cols * PX, stage.rows * PX);
        let floor_y = (height - (height * 18 / 100).max(3 * PX)) / PX * PX;
        // Leave a full cartridge's width inside the chamber even on a short stage.
        let wide = (30 * size).max(40 * PX);
        let left = ((width - wide) / 2 + 6 * size) / PX * PX;
        Self {
            size,
            grown,
            width,
            height,
            floor_y,
            left,
            right: left + wide,
            top: (floor_y - 11 * size).max(4 * PX + 3 * size),
            worker: Spot {
                x: left - 14 * size,
                y: floor_y,
            },
        }
    }

    /// The pressing chamber's window.
    fn chamber(&self) -> ((i32, i32), (i32, i32)) {
        let s = self.size;
        (
            (self.left + 2 * s, self.top + 2 * s),
            (self.right - 7 * s, self.floor_y - 3 * s),
        )
    }
}

/// Draws the compactor for `year` with `memories` cards packed, at the
/// stage's moment, and answers the pixel Clawd's middle is on.
pub(super) fn draw(stage: &mut Stage, year: i32, memories: usize) -> (i32, i32) {
    let set = Set::of(stage);
    let (t, beat) = (stage.now.t, stage.now.beat);
    let pressed = t.min(PRESS_MS) as f64 / PRESS_MS as f64;
    let out = stage.eased(PRESS_MS, COMPACTOR_MS - PRESS_MS);
    let running = t < PRESS_MS;

    room(&mut stage.canvas, &set);
    machine(&mut stage.canvas, &set, pressed, running, beat);
    stage.canvas.vignette(0.3);
    if running {
        falling(&mut stage.canvas, &set, t);
    }
    let pull = stage.eased(120, 520) * (1.0 - out);
    let pose = if !running {
        Pose::Cheering
    } else if pull > 0.65 {
        Pose::Pulling
    } else {
        Pose::Speaking
    };
    mascot::draw(&mut stage.canvas, set.worker, set.size, pose, beat, false);
    lever(&mut stage.canvas, &set, pull, running);

    let cols = (0, stage.cols);
    let reads = Line::from(Span::styled(
        format!("{}%", gauge(t)),
        Style::new().fg(scene::MOONLIT.color()).bold(),
    ));
    props::flush_right(
        &mut stage.canvas,
        set.right / PX - 2,
        set.floor_y / PX - 2,
        reads,
    );
    if running {
        props::centred(
            &mut stage.canvas,
            cols,
            1,
            props::text(&running_line(year, beat), scene::GOLD),
        );
    }
    if out > 0.0 {
        cartridge(stage, &set, year, memories, out);
    }
    mascot::heart(set.worker, set.size)
}

/// The workshop: a dark wall, a lamp on its cord with the light it throws, a
/// shelf of books, and the boards.
fn room(canvas: &mut Canvas, set: &Set) {
    let [high, low] = scene::WORKSHOP;
    let deep = f64::from(set.floor_y.max(1));
    let (s, g) = (set.size, set.grown);
    let (lx, ly) = (set.worker.x, 2 * s);
    let rim = ly + 2 * s;
    let shades = canvas.shades();
    canvas.backdrop(0, set.floor_y, |col, middle| {
        let wall = high.mix(low, middle / deep);
        let down = middle - f64::from(rim);
        if !shades || down < 0.0 {
            return wall;
        }
        let across = f64::from((col * PX + 1 - lx).abs());
        let wide = down.mul_add(0.92, f64::from(6 * s));
        let beam = (1.0 - (across / wide).powi(3)).max(0.0);
        let spill = (1.0 + down / f64::from(3 * s)).recip();
        wall.lit(scene::LAMPLIGHT, beam * spill.mul_add(0.56, 0.18))
    });
    let [top, mid, under] = scene::DESK;
    canvas.fill((0, set.floor_y), (set.width, set.floor_y + set.grown), top);
    canvas.fill(
        (0, set.floor_y + set.grown),
        (set.width, set.floor_y + 2 * set.grown + 1),
        mid,
    );
    canvas.fill(
        (0, set.floor_y + 2 * set.grown + 1),
        (set.width, set.height),
        under.shaded(0.35),
    );

    canvas.fill((lx, 0), (lx + g, ly), scene::LAMP_STEM);
    canvas.fill((lx - s, ly - s), (lx + s, ly), scene::LAMP);
    props::pendant(canvas, (lx, rim), s, ly, scene::LAMP_SHADE);
    for n in 0..32u32 {
        let x = (props::scatter(n + 4) * f64::from(set.width)) as i32;
        let y = (props::scatter(n + 54) * deep) as i32;
        if y > rim + g {
            canvas.blend(x, y, scene::BOOK_CLASP, 0.36);
        }
    }
    for plank in 0..22u32 {
        let x = (props::scatter(plank) * f64::from(set.width)) as i32;
        let y = set.floor_y + i32::from(plank.is_multiple_of(2));
        canvas.veil((x, y), (x + 6 * g, y + 1), scene::WOOD[2], 0.45);
    }
    canvas.fill(
        (0, set.floor_y + 2 * g),
        (set.width, set.floor_y + 3 * g),
        scene::BRASS[1],
    );
    canvas.glow(
        (f64::from(lx), f64::from(set.floor_y)),
        f64::from(6 * s),
        scene::LAMP,
        0.55,
    );
    for (x0, x1) in [(lx - 7 * s, lx + 7 * s), (set.left - s, set.right + s)] {
        canvas.veil((x0, set.floor_y), (x1, set.floor_y + g), scene::INK, 0.8);
    }

    // The shelves, right of it.
    let shelves = set.right + 5 * s;
    for shelf in 0..3 {
        let y = set.top + shelf * 4 * s;
        canvas.fill(
            (shelves, y + 3 * s),
            (set.width, y + 3 * s + set.grown),
            scene::SHELF_LEDGE,
        );
        let mut x = shelves + set.grown;
        for book in 0..12u32 {
            let seed = book + 20 * u32::try_from(shelf).unwrap_or(0);
            let wide = PX * set.grown + PX * (props::scatter(seed) * 2.0) as i32;
            let tall = 2 * s + (props::scatter(seed + 50) * f64::from(s)) as i32;
            if x + wide > set.width - PX {
                break;
            }
            let covers = scene::BOOK_COVERS;
            let cover = covers
                .get(seed as usize % covers.len())
                .copied()
                .unwrap_or(scene::BOOK_RING_COVER);
            canvas.fill(
                (x, y + 3 * s - tall),
                (x + wide, y + 3 * s),
                cover.mix(scene::WORKSHOP[0], 0.78),
            );
            let band = y + 3 * s - tall + g;
            canvas.fill(
                (x, band),
                (x + wide, band + g),
                scene::BRASS[1].shaded(0.65),
            );
            x += wide + set.grown;
        }
    }
}

/// Tokens on their way down into the hopper.
fn falling(canvas: &mut Canvas, set: &Set, t: u64) {
    let s = set.size;
    let middle = i32::midpoint(set.left, set.right) - 2 * s;
    // Start below the caption and converge inside the lip, even when the
    // wall above the hopper is only two rows high.
    let from = 2 * PX;
    let mouth = set.top - 3 * s + set.grown;
    let tints = scene::CODE;
    for token in 0..12u32 {
        let lane = (props::scatter(token + 5) - 0.5) * f64::from(16 * s);
        let phase = u64::from(token % 4) * 205 + u64::from(token / 4) * 39;
        let fall = ((t + phase) % 900) as f64 / 900.0;
        let x = (middle + (lane * 0.6f64.mul_add(-fall, 1.0)) as i32) / PX * PX;
        let y = from + (fall * f64::from((mouth - from).max(PX * 2))) as i32;
        let tint = tints
            .get(token as usize % tints.len())
            .copied()
            .unwrap_or(scene::GOLD);
        canvas.fill((x, y), (x + PX * set.grown, y + set.grown), tint);
    }
}

/// The machine: hopper, box, chamber with its press, gauge, lights and slot.
fn machine(canvas: &mut Canvas, set: &Set, pressed: f64, running: bool, beat: u64) {
    let (s, g) = (set.size, set.grown);
    let [brass, brass_dark] = scene::BRASS;
    let [steel, steel_mid, steel_dark] = scene::STEEL;
    let middle = i32::midpoint(set.left, set.right) - 2 * s;

    // The hopper: a wide lip over a funnel narrowing into the box.
    canvas.fill(
        (middle - 10 * s, set.top - 3 * s),
        (middle + 10 * s, set.top - 3 * s + g),
        brass,
    );
    for step in 0..(3 * s - g).max(1) {
        let half = 9 * s - step * 2;
        let y = set.top - 3 * s + g + step;
        let bronze = brass_dark.shaded(0.25 * f64::from(step) / f64::from(3 * s));
        canvas.fill((middle - half, y), (middle + half, y + 1), bronze);
        canvas.fill((middle - half, y), (middle - half + 3 * s, y + 1), brass);
        canvas.fill(
            (middle + half - 2 * s, y),
            (middle + half, y + 1),
            brass_dark.shaded(0.48),
        );
    }

    // The box.
    canvas.fill(
        (set.left, set.top),
        (set.right, set.floor_y + g),
        steel_dark,
    );
    canvas.fill((set.left, set.top), (set.right, set.top + g), steel);
    canvas.fill(
        (set.left + g, set.top + g),
        (set.right - g, set.top + 2 * s),
        steel_mid,
    );
    for x in [set.left + s, set.right - s] {
        for y in [set.top + s, set.floor_y - s] {
            canvas.fill((x - g, y - g), (x + g, y + g), scene::CHAMBER);
            canvas.fill((x - g, y - g), (x, y + g), brass);
        }
    }
    for (nth, led) in (0..).zip(scene::LED) {
        let x = set.right - 8 * s + nth * 2 * s;
        let lit = !running || (beat / 240 + u64::try_from(nth).unwrap_or(0)).is_multiple_of(2);
        let paint = if lit { led } else { led.shaded(0.6) };
        canvas.fill((x, set.top + s - g), (x + s, set.top + s), paint);
    }

    // The chamber: a brass rim round the dark, the press on its two rods,
    // and what it presses.
    let ((cx0, cy0), (cx1, cy1)) = set.chamber();
    props::plate(canvas, (cx0, cy0), (cx1, cy1), g, scene::CHAMBER, brass);
    let (ix0, iy0, ix1, iy1) = (cx0 + g, cy0 + g, cx1 - g, cy1 - g);
    let tall = (iy1 - iy0).max(1);
    for step in 0..tall {
        let x = ix0 + step * 2;
        let y = iy0 + step;
        canvas.veil((x, y), (x + 2 * s, y + 1), steel, 0.18);
    }
    // Running, the plate comes down over the pile; done, it is back up.
    let squeeze = ((pressed - 0.32) / 0.68).clamp(0.0, 1.0);
    let plate_y = if running {
        iy0 + (f64::from(tall - s - g) * squeeze).round() as i32
    } else {
        iy0 + s
    };
    for rod in [ix0 + (ix1 - ix0) / 4, ix1 - (ix1 - ix0) / 4] {
        canvas.fill((rod - g, iy0), (rod + g, plate_y), steel);
        canvas.fill((rod, iy0), (rod + g, plate_y), scene::CREAM);
    }
    canvas.fill((ix0, plate_y), (ix1, plate_y + s), steel);
    for x in (ix0..ix1).step_by(usize::try_from(2 * s).unwrap_or(1)) {
        canvas.fill((x, plate_y + g), ((x + s).min(ix1), plate_y + s), brass);
    }
    if running {
        let fill = (pressed / 0.48).min(1.0);
        let pile = (iy1 - (fill * f64::from(tall)).round() as i32).max(plate_y + s);
        for n in 0..21u32 {
            let x = ix0 + (props::scatter(n) * f64::from(ix1 - ix0 - PX)) as i32;
            let down = (beat as f64 / 480.0 + props::scatter(n + 31)).fract();
            let y = plate_y + s + (down * f64::from(pile - plate_y - s)) as i32;
            if y < pile {
                let tint = scene::CODE[n as usize % scene::CODE.len()];
                canvas.fill((x, y), (x + PX, y + 1), tint);
            }
        }
        let tints = scene::MUG_PALETTE;
        for y in (pile..iy1).step_by(usize::try_from(g).unwrap_or(1)) {
            for x in (ix0..ix1).step_by(usize::try_from(PX * g).unwrap_or(2)) {
                let seed = u32::try_from(x * 31 + y * 17).unwrap_or(0);
                let tint = tints
                    .get((props::scatter(seed) * 6.0) as usize % tints.len())
                    .copied()
                    .unwrap_or(scene::GOLD);
                canvas.fill((x, y), (x + PX * g, y + g), tint);
            }
        }
        canvas.glow(
            (f64::from(i32::midpoint(ix0, ix1)), f64::from(iy1)),
            f64::from(tall) * 1.45,
            scene::LAMP,
            0.55 * pressed,
        );
        canvas.glow(
            (f64::from(i32::midpoint(ix0, ix1)), f64::from(iy1 - g)),
            f64::from(4 * s),
            scene::CREAM,
            pressed.sqrt(),
        );
    }
    canvas.glow(
        (f64::from(i32::midpoint(ix0, ix1)), f64::from(set.floor_y)),
        f64::from(9 * s),
        scene::LAMP,
        0.36,
    );

    let [light, deep] = scene::GAUGE;
    let (gx0, gx1) = (cx1 + 2 * s, cx1 + 5 * s);
    canvas.fill((gx0 - s, cy0), (gx1, cy1), scene::CHAMBER);
    for tick in 0..=6 {
        let y = cy1 - tick * s;
        canvas.fill((gx0 - s, y), (gx0 - g, y + g), scene::MOONLIT);
    }
    let level = cy1 - (f64::from(cy1 - cy0) * pressed) as i32;
    canvas.fill((gx0, level), (gx1 - g, cy1), deep);
    canvas.fill((gx0, level), (gx0 + g, cy1), light);
    canvas.fill((gx0, level), (gx1 - g, (level + g).min(cy1)), light);
    for y in [cy0 - g, cy1] {
        canvas.fill((gx0 - s, y), (gx1, y + g), brass_dark);
    }
    canvas.glow(
        (f64::from(i32::midpoint(gx0, gx1)), f64::from(level)),
        f64::from(4 * s),
        light,
        0.85 * pressed.sqrt(),
    );

    // The slot the cartridge leaves by.
    canvas.fill(
        (cx0 + s, set.floor_y - 2 * s),
        (cx1 - s, set.floor_y - s),
        scene::CHAMBER,
    );
    canvas.fill(
        (cx0 + s, set.floor_y - 2 * s - 1),
        (cx1 - s, set.floor_y - 2 * s),
        brass_dark,
    );
}

/// The lever at the machine's left: pulled down while it runs, up once done.
fn lever(canvas: &mut Canvas, set: &Set, pull: f64, running: bool) {
    let (s, g) = (set.size, set.grown);
    let pivot = (set.left - g, set.floor_y - 4 * s);
    let rise = 3 * s - (pull * f64::from(5 * s)).round() as i32;
    let knob = (pivot.0 - 4 * s, pivot.1 - rise);
    if running {
        let skin = scene::family(crate::tui::wrapped::Family::Claude);
        let start = (set.worker.x + 6 * s, set.floor_y - 2 * s);
        let reach = (knob.0 - start.0).max(1);
        for dx in 0..=reach {
            let x = start.0 + dx;
            let y = start.1 + (knob.1 - start.1) * dx / reach;
            canvas.fill((x, y - s), (x + s, y + g), skin);
            canvas.fill((x, y - s), (x + s, y - s + g), skin.lit(scene::LAMP, 0.45));
        }
    }
    for step in 0..=4 * s {
        let x = pivot.0 - step;
        let y = pivot.1 - rise * step / (4 * s);
        canvas.fill((x, y - 2 * g), (x + 1, y + 2 * g), scene::INK);
        canvas.fill((x, y - g), (x + 1, y + g), scene::CREAM);
    }
    props::plate(
        canvas,
        (pivot.0 - s, pivot.1 - s),
        (pivot.0 + s, pivot.1 + s),
        g,
        scene::CHAMBER,
        scene::BRASS[1],
    );
    // Terminal pixels are taller than they are wide.
    for dy in -s..=s {
        let half = 2 * s - dy * dy / s;
        let y = knob.1 + dy;
        let red = scene::LEVER_KNOB.shaded(if dy > 0 { 0.22 } else { 0.0 });
        canvas.fill((knob.0 - half, y), (knob.0 + half, y + 1), red);
    }
    let centre = (f64::from(knob.0), f64::from(knob.1));
    canvas.glow(centre, f64::from(3 * s), scene::LEVER_KNOB, 0.45);
    canvas.fill(
        (knob.0 - s, knob.1 - g),
        (knob.0 + s, knob.1 + g),
        scene::LEVER_KNOB,
    );
    canvas.fill((knob.0 - 2 * g, knob.1 - g), knob, scene::LAMP_RIM);
}

/// The cartridge, `out` of the way out of the slot: a dark card in a gold
/// rim, glowing, with its two lines once it is all the way out.
fn cartridge(stage: &mut Stage, set: &Set, year: i32, memories: usize, out: f64) {
    let beat = stage.now.beat;
    let rows = stage.rows;
    let canvas = &mut stage.canvas;
    let lines = cartridge_lines(year, memories);
    let ink = |words: &str, paint: Paint| {
        Line::from(Span::styled(
            words.to_owned(),
            Style::new()
                .fg(paint.color())
                .bg(scene::CARTRIDGE.color())
                .bold(),
        ))
    };
    let label = ink(&lines[0], scene::GOLD);
    let count = ink(&lines[1], scene::CREAM);
    let ((cx0, _), (cx1, _)) = set.chamber();
    let cols = (props::cells(&label).max(props::cells(&count)) + 5).max(8 * set.size);
    let first = (i32::midpoint(cx0, cx1) / PX - cols / 2).max(1);
    let (x0, x1) = (first * PX, (first + cols) * PX);
    // Only the leading edge travels: the rest is still behind the slot.
    let y0 = set.floor_y - 2 * set.size;
    let depth = (rows * PX - y0 - PX).min(6 * set.size).max(1);
    let y1 = y0 + (f64::from(depth) * out).ceil() as i32;
    let row = i32::midpoint(y0, y1) / PX;
    for x in [x0, x1] {
        canvas.glow(
            (f64::from(x), f64::from(row * PX)),
            f64::from(5 * set.size),
            scene::LAMP,
            0.95 * out,
        );
        canvas.glow(
            (f64::from(x), f64::from(row * PX)),
            f64::from(2 * set.size),
            scene::SPARKLE,
            out,
        );
    }
    props::plate(
        canvas,
        (x0, y0),
        (x1, y1),
        PX * set.grown,
        scene::CARTRIDGE,
        scene::BOOK_CLASP,
    );
    if out < 1.0 {
        return;
    }
    props::centred(canvas, (first, first + cols), row - 1, label);
    props::centred(canvas, (first, first + cols), row, count);
    let twinkle = if beat == 0 {
        0.9
    } else {
        0.35f64.mul_add((beat as f64 / 450.0).sin(), 0.6)
    };
    props::glint(canvas, (x0, y1 - 1), 2 * set.grown, scene::SPARKLE, twinkle);
    props::glint(canvas, (x1, y0 + 1), 2 * set.grown, scene::SPARKLE, twinkle);
}
