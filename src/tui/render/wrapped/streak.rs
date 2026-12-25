//! The walk and its lights share a distance along the same hillside. The
//! second sentence belongs to the stop at the summit, not to the climb.

use std::f64::consts::PI;

use super::super::super::theme::scene;
use super::super::super::wrapped::Card;
use super::canvas::{Canvas, PX};
use super::mascot::{self, Pose, Side};
use super::pen::Spot;
use super::props::{self, scatter};
use super::speech::{Align, Room, Speech};
use super::stage::Stage;
use crate::prompt_log::{AfterRun, Run};

const MAX_LIT: usize = 100;
const MAX_DARK: usize = 10;
const STEP_MS: u64 = 160;
const LAST_STRIDE_MS: u64 = 190;

pub(super) fn lantern_counts(run: Option<&Run>) -> (usize, usize) {
    let Some(run) = run else { return (0, 0) };
    let lit = usize::try_from(run.days).unwrap_or(MAX_LIT).min(MAX_LIT);
    let dark = match run.then {
        AfterRun::Silence { days } => usize::try_from(days).unwrap_or(MAX_DARK).min(MAX_DARK),
        AfterRun::StillRunning | AfterRun::IntoNextYear => 0,
    };
    (lit, dark)
}

struct Hill {
    size: i32,
    width: i32,
    height: i32,
    summit: Spot,
    trail: Vec<Spot>,
}

impl Hill {
    fn new(stage: &Stage) -> Self {
        let size = stage.size;
        let (width, height) = (stage.canvas.width(), stage.canvas.height());
        let summit = Spot {
            x: width * 72 / 100,
            y: height * 61 / 100 + 1,
        };
        let mut hill = Self {
            size,
            width,
            height,
            summit,
            trail: Vec::with_capacity(3 * usize::try_from(width).unwrap_or(0)),
        };
        // The long switchbacks lean in opposite directions. Round both bends
        // rather than making the walk reverse in a single pixel column.
        let base = height - size - 1;
        let near = 9 * size;
        let far = width - 11 * size;
        let end = summit.x - 12 * size;
        let middle = i32::midpoint(base, summit.y);
        let bend = 3 * size;
        let start = near + bend;
        for x in near..=far - bend {
            let u = f64::from(x - near) / f64::from(far - bend - near);
            hill.trail.push(Spot {
                x,
                y: base + (u * 1.7 * PI).cos().round() as i32,
            });
        }
        hill.turn(far - bend, bend, base + 1, middle + 1);
        for x in (start..far - bend).rev() {
            let u = f64::from(x - start) / f64::from(far - bend - start);
            hill.trail.push(Spot {
                x,
                y: middle + ((1.0 - u) * PI).cos().round() as i32,
            });
        }
        hill.turn(start, -bend, middle - 1, summit.y + size);
        for x in start..=end {
            let u = f64::from(end - x) / f64::from(end - start);
            hill.trail.push(Spot {
                x,
                y: summit.y + (u * f64::from(size)).round() as i32,
            });
        }
        hill
    }

    fn turn(&mut self, x: i32, radius: i32, from: i32, to: i32) {
        let steps = 3 * radius.abs();
        for i in 1..steps {
            let angle = PI * f64::from(i) / f64::from(steps);
            let point = Spot {
                x: x + (angle.sin() * f64::from(radius)).round() as i32,
                y: to + (f64::from(from - to) * 0.5 * (angle.cos() + 1.0)).round() as i32,
            };
            if self.trail.last() != Some(&point) {
                self.trail.push(point);
            }
        }
    }

    fn rooms(&self) -> [Room; 2] {
        let first = Room {
            col: 2,
            row: 0,
            cols: self.width / PX - 12,
            rows: 5,
        };
        let second = Room {
            col: 2,
            row: 6,
            cols: (self.summit.x - 10 * self.size) / PX - 3,
            rows: ((self.summit.y - 5) / PX - 6).max(2),
        };
        [first, second]
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Streak(streak) = card else {
        return None;
    };
    let hill = Hill::new(stage);
    let hide = stage.hide_folders;
    let delivery = card.delivery(hide);
    let Some(run) = &streak.run else {
        let room = Room {
            col: 2,
            row: 0,
            cols: stage.cols - 4,
            rows: stage.rows / 2,
        };
        let speech = Speech::fit(&streak.lines, hide, room, Align::Left)?;
        landscape(stage, &hill, &speech, true);
        let spot = Spot {
            x: hill.summit.x,
            y: hill.height - 3 * hill.size,
        };
        let speaking = delivery.speaking(stage.now.t);
        // The quiet year speaks through the breath inside its sentence; it
        // winks before the first word and once the last has settled.
        let begun = delivery
            .starts
            .first()
            .and_then(|starts| starts.first())
            .is_some_and(|first| stage.now.t >= *first);
        let pose = if begun && stage.now.t < delivery.end {
            Pose::Speaking
        } else {
            Pose::Winking
        };
        mascot::draw(
            &mut stage.canvas,
            spot,
            hill.size,
            pose,
            stage.now.beat,
            speaking.is_some_and(|since| since < 90),
        );
        let open = match speaking {
            Some(since) => 0.45f64.mul_add((since as f64 / 110.0).min(1.0), 0.55),
            None if stage.now.t < delivery.end => 0.0,
            None => 1.0,
        };
        mascot::voice(&mut stage.canvas, spot, hill.size, Side::Left, open);
        speech.draw(&mut stage.canvas, &delivery, stage.now.t);
        return Some(mascot::heart(spot, hill.size));
    };
    let speech = Speech::beside(&streak.lines, &hill.rooms(), hide)?;
    let (total, dark) = lantern_counts(Some(run));
    let t = stage.now.t;
    // The walker lies in bed from `arrival`: the second line starts
    // `Card::TUCK_MS` later, and the walk fills the card up to the bed.
    let arrival = delivery
        .starts
        .get(1)
        .and_then(|starts| starts.first())
        .map_or(delivery.end, |reply| reply.saturating_sub(Card::TUCK_MS));
    let last = arrival.saturating_sub(LAST_STRIDE_MS).max(1);
    let distance = hill.trail.len().saturating_sub(1);
    let at = usize::try_from(t.min(last) * distance as u64 / last).ok()?;
    let mut spot = *hill.trail.get(at)?;
    if t >= last {
        let advance = (t - last).min(LAST_STRIDE_MS);
        let stride = advance as f64 / LAST_STRIDE_MS as f64;
        spot.x += (f64::from(hill.summit.x - spot.x) * stride).round() as i32;
    }
    landscape(stage, &hill, &speech, false);
    trail(&mut stage.canvas, &hill);
    // A bend can have several steps in a single column. Leave the inside
    // of each hairpin open rather than planting posts on top of one another.
    let sites: Vec<_> = hill
        .trail
        .iter()
        .enumerate()
        .filter(|(_, point)| {
            let margin = 3 * hill.size;
            point.x <= hill.width - 11 * hill.size - margin
                && (point.x >= 9 * hill.size + margin || point.y > hill.height - 3 * hill.size)
        })
        .collect();
    let lamps: Vec<_> = (0..total)
        .filter_map(|i| {
            let index = i * sites.len().saturating_sub(1) / total.saturating_sub(1).max(1);
            let &(step, &point) = sites.get(index)?;
            Some((point, step <= at))
        })
        .collect();
    for (i, &(point, lit)) in lamps.iter().enumerate() {
        if lit {
            pool(&mut stage.canvas, point, hill.size, i, stage.now.beat);
        }
    }
    let sleeping = dark > 0 && t >= arrival;
    if !sleeping {
        let flame = torch(spot, hill.size);
        stage.canvas.glow(
            (f64::from(flame.x), f64::from(flame.y)),
            f64::from(hill.size * 5),
            scene::LAMP,
            0.58,
        );
    }
    stage.canvas.vignette(0.35);
    for (point, lit) in lamps {
        lantern(&mut stage.canvas, point, hill.size, lit);
    }
    let start = hill.summit.x + 9 * hill.size;
    for i in 0..dark {
        let offset = (2 * i + 1) as i32 * (hill.width - start - 2) / (2 * dark) as i32;
        let point = Spot {
            x: start + offset,
            y: hill.summit.y,
        };
        lantern(&mut stage.canvas, point, hill.size, false);
    }
    if sleeping {
        bed(stage, &hill);
    } else {
        let nod = delivery.speaking(t).is_some_and(|since| since < 90);
        walker(stage, spot, hill.size, nod, t < arrival);
    }
    speech.draw(&mut stage.canvas, &delivery, t);
    Some(mascot::heart(spot, hill.size))
}

fn landscape(stage: &mut Stage, hill: &Hill, speech: &Speech, quiet: bool) {
    let canvas = &mut stage.canvas;
    let [top, sky] = if quiet { scene::TWILIGHT } else { scene::NIGHT };
    let crest = hill.summit.y;
    let horizon = sky.mix(scene::HILL_FAR, 0.46);
    canvas.backdrop(0, hill.height, |_, y| {
        top.mix(horizon, y / f64::from(crest))
    });
    let g = (hill.size / 3).max(1);
    for i in 0..u32::try_from(hill.width * crest / 106).unwrap_or(0) {
        let x = (scatter(i * 3) * f64::from(hill.width)) as i32;
        let y = (scatter(i * 3 + 1) * f64::from(crest)) as i32;
        if !speech.covers((x - 1, y - 1), (x + 2, y + 2)) {
            let pulse = (stage.now.beat as f64 / 790.0 + f64::from(i)).sin();
            canvas.blend(x, y, scene::STAR, 0.22f64.mul_add(pulse, 0.5));
        }
    }
    let (mx, my) = (hill.width - 14 * g, 6 * g);
    let moon = (f64::from(mx), f64::from(my));
    canvas.glow(moon, 12.0 * f64::from(g), scene::MOONLIGHT, 0.35);
    for dy in -4 * g..=4 * g {
        for dx in -8 * g..=8 * g {
            if dx * dx + 4 * dy * dy <= 64 * g * g
                && (dx + 4 * g).pow(2) + 4 * (dy + g).pow(2) > 55 * g * g
            {
                canvas.blend(mx + dx, my + dy, scene::MOON, 1.0);
            }
        }
    }
    let depth = f64::from(hill.height - crest);
    for x in 0..hill.width {
        let slope = f64::from(x) / f64::from(hill.width);
        let y = crest - 2 * g + (slope * PI * 1.55).sin().mul_add(2.0, 0.5) as i32;
        let ridge = y - 2 * g - ((slope * 11.0).cos() * 2.0) as i32;
        canvas.fill((x, ridge), (x + 1, y), scene::HILL_FAR);
        for row in y..hill.height {
            let down = f64::from(row - y) / depth;
            let paint = scene::HILL_MID
                .mix(scene::HILL_DARK, down)
                .mix(scene::NIGHT[0], down.mul_add(0.37, 0.18));
            canvas.blend(x, row, paint, 1.0);
        }
    }
    for seed in 0..(hill.width * (hill.height - crest) / 9) as u32 {
        let x = (scatter(3 * seed) * f64::from(hill.width)) as i32;
        let y = crest + (scatter(3 * seed + 1) * depth) as i32;
        let light = scatter(3 * seed + 2);
        let blade = if light > 0.96 {
            scene::MINT
        } else {
            scene::HILL_LIT
        };
        let tip = (x + 1, y + g + i32::from(light > 0.8));
        canvas.veil((x, y), tip, blade, light.mul_add(0.34, 0.18));
    }
    if quiet {
        let centre = (f64::from(hill.width) * 0.43, f64::from(crest));
        canvas.glow(centre, f64::from(crest) * 0.7, scene::LAMP, 0.35);
        for i in 0..14 {
            let x = (scatter(i + 3) * f64::from(hill.width)) as i32;
            let y = crest + (scatter(i + 18) * depth) as i32;
            props::glint(canvas, (x, y), g, scene::SPARKLE, 0.7);
        }
        canvas.vignette(0.3);
    }
}

fn trail(canvas: &mut Canvas, hill: &Hill) {
    for (i, &Spot { x, y }) in hill.trail.iter().enumerate() {
        let near = 1.0 - i as f64 / hill.trail.len() as f64;
        let grain = scatter(i as u32);
        let deep = 1 + (near * f64::from(hill.size)).mul_add(0.33, grain * 0.4) as i32;
        let paint = scene::PATH_BASE
            .mix(scene::PATH_LIT, grain * 0.38)
            .shaded(0.18);
        canvas.fill((x - 1, y), (x + 1, y + deep), paint);
        if grain > 0.76 {
            canvas.blend(x, y + deep, scene::PATH_BASE, 0.48);
        }
    }
}

// Small, local lights: painting a full-screen pass per lantern would make a
// hundred-day year a hundred times the work of a quiet one.
fn pool(canvas: &mut Canvas, spot: Spot, size: i32, index: usize, beat: u64) {
    if !canvas.shades() {
        return;
    }
    let phase = scatter(index as u32) * 6.0;
    let strength = 0.04f64.mul_add((phase + beat as f64 / 390.0).sin(), 0.24);
    let radius = size + 3;
    for dy in -radius..=radius {
        for dx in -2 * radius..=2 * radius {
            let d = f64::from(dx * dx + 4 * dy * dy) / f64::from(4 * radius * radius);
            if d < 1.0 {
                let light = (1.0 - d).powi(3) * strength;
                canvas.blend(spot.x + dx, spot.y - size + dy, scene::LANTERN_GLOW, light);
            }
        }
    }
}

fn lantern(canvas: &mut Canvas, spot: Spot, size: i32, lit: bool) {
    let Spot { x, y } = spot;
    let top = y - size - 1;
    canvas.fill((x, top + 1), (x + 1, y + 1), scene::LANTERN_POST);
    let (glass, centre) = if lit {
        (scene::GOLD, scene::LANTERN_CORE)
    } else {
        (scene::LANTERN_DARK.shaded(0.18), scene::LANTERN_DARK)
    };
    let half = (size / 3).max(1);
    canvas.fill((x - half, top - half), (x + half, top + 1), glass);
    canvas.blend(x, top, centre, 1.0);
}

fn bed(stage: &mut Stage, hill: &Hill) {
    let Spot { x, y } = hill.summit;
    let s = hill.size;
    let g = (s / 3).max(1);
    let canvas = &mut stage.canvas;
    let (left, right) = (x - 8 * s, x + 8 * s);
    canvas.veil((left - g, y), (right + g, y + 2 * g), scene::SHADOW, 0.6);
    canvas.fill((left, y - 3 * s), (right, y + g), scene::BED_FRAME);
    canvas.fill((left + g, y - 3 * s), (right - g, y), scene::PILLOW);
    mascot::draw(canvas, hill.summit, s, Pose::Asleep, stage.now.beat, false);
    let tuck = y - s - 1;
    canvas.fill((left, tuck), (right, tuck + g), scene::BLANKET_STRIPE);
    for row in tuck + g..y + g {
        for col in left..right {
            let check = ((col - left) / (2 * s) + (row - tuck - g) / s) % 2;
            let cloth = scene::BLANKET.mix(scene::BLANKET_STRIPE, 0.38 * f64::from(check));
            let shade = if row >= y { 0.24 } else { 0.0 };
            canvas.blend(col, row, cloth.shaded(shade), 1.0);
        }
    }
}

fn torch(spot: Spot, size: i32) -> Spot {
    Spot {
        x: spot.x + 8 * size,
        y: spot.y - 6 * size - 1,
    }
}

fn walker(stage: &mut Stage, spot: Spot, s: i32, nod: bool, moving: bool) {
    let beat = stage.now.beat;
    let canvas = &mut stage.canvas;
    let shadow = (spot.x - 6 * s, spot.y);
    canvas.veil(shadow, (spot.x + 7 * s, spot.y + 1), scene::SHADOW, 0.72);
    let step = if moving { beat } else { 0 };
    mascot::draw(canvas, spot, s, Pose::Walking, step, nod);
    let Spot { x, y } = torch(spot, s);
    let g = (s / 3).max(1);
    let skin = scene::family(super::super::super::wrapped::Family::Claude);
    canvas.fill((x - g, y + s), (x + g, spot.y - 2 * s), skin);
    canvas.fill((x - g, y), (x + g, y + s), scene::LANTERN_POST);
    let lean = i32::from((beat / STEP_MS).is_multiple_of(2));
    canvas.fill((x - 2 * g, y - g), (x + 2 * g, y + 1), scene::LANTERN_GLOW);
    let tip = (x - g + lean, y - 2 * g);
    canvas.fill(tip, (x + g + lean, y), scene::LAMP_RIM);
    canvas.blend(x, y, scene::LANTERN_CORE, 1.0);
}
