//! The mascot's friends, one creature to a model family, in the mascot's own
//! pixel language: flat blocks, slit eyes, lit from above. Each is an animal
//! (or, for a family without one, the guest) and no company's mark.

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::Family;
use super::canvas::Canvas;
use super::mascot::{self, Pose};
use super::pen::{Eye, Pen, Spot};

/// How often a creature blinks, and for how long.
const BLINK_EVERY_MS: u64 = 5_100;
const BLINK_MS: u64 = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mood {
    Awake,
    Asleep,
    Glad,
}

/// One pixel block of a creature stands this much of a mascot block, across
/// and down: the creatures are drawn finer, and about square.
const FINE: (f64, f64) = (2.0 / 3.0, 1.0 / 3.0);

/// What every creature is drawn from.
#[derive(Debug, Clone, Copy)]
struct Look {
    skin: Paint,
    mood: Mood,
    eye: Eye,
    beat: u64,
}

#[cfg(test)]
thread_local! {
    /// Every family [`draw`] was asked for on this thread, in order, so a
    /// test can hold a scene to the creatures it may show.
    static DRAWN: std::cell::RefCell<Vec<Family>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The families drawn on this thread since the last call.
#[cfg(test)]
pub(super) fn take_drawn() -> Vec<Family> {
    DRAWN.take()
}

/// Draws the creature of `family` standing on `spot` beside a mascot of
/// `size`, `beat` ms into its mood.
pub(super) fn draw(
    canvas: &mut Canvas,
    spot: Spot,
    size: i32,
    family: Family,
    mood: Mood,
    beat: u64,
) {
    #[cfg(test)]
    DRAWN.with_borrow_mut(|drawn| drawn.push(family));
    // Each creature, and how many units it stands across and down.
    type Creature = fn(&mut Pen<'_>, Look);
    let (creature, wide, tall): (Creature, f64, f64) = match family {
        Family::Claude => {
            let pose = match mood {
                Mood::Awake => Pose::Walking,
                Mood::Asleep => Pose::Asleep,
                Mood::Glad => Pose::Cheering,
            };
            // Standing still: a walk's first beat has every foot down.
            mascot::draw(canvas, spot, size, pose, 0, false);
            return;
        }
        Family::Haiku => (haiku, 11.0, 10.0),
        Family::DeepSeek => (whale, 22.0, 14.0),
        Family::Glm => (owl, 11.0, 18.0),
        Family::Qwen => (rabbit, 11.0, 20.0),
        Family::Gpt => (jellyfish, 13.0, 18.0),
        Family::Guest(_) => (guest, 10.0, 14.0),
    };
    let blinks = beat % BLINK_EVERY_MS >= BLINK_EVERY_MS - BLINK_MS;
    let look = Look {
        skin: scene::family(family),
        mood,
        eye: match mood {
            Mood::Asleep => Eye::Shut,
            Mood::Glad => Eye::Glad,
            Mood::Awake if blinks => Eye::Shut,
            Mood::Awake => Eye::Open,
        },
        beat,
    };
    let unit = (f64::from(size) * FINE.0, f64::from(size) * FINE.1);
    creature(&mut Pen::stand(canvas, spot, (wide, tall), unit), look);
    if mood == Mood::Asleep {
        let x = (wide / 2.0 + 1.0).mul_add(unit.0, f64::from(spot.x));
        let y = (tall + 3.0).mul_add(-unit.1, f64::from(spot.y));
        mascot::snore(canvas, (x.round() as i32, y.round() as i32), beat);
    }
}

/// Claude's small one: the mascot's shape at half its size, paler.
fn haiku(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    for x in [2.0, 4.0, 6.0, 8.0] {
        pen.block((x, 7.5), (x + 1.0, 10.0), skin.shaded(0.22));
    }
    pen.body((2.0, 0.0), (9.0, 8.0), skin);
    match look.mood {
        Mood::Awake => pen.body((0.0, 4.0), (11.0, 6.0), skin.shaded(0.05)),
        Mood::Asleep => pen.body((0.0, 6.0), (11.0, 8.0), skin.shaded(0.05)),
        Mood::Glad => {
            pen.body((0.0, 0.0), (1.0, 5.0), skin);
            pen.body((10.0, 0.0), (11.0, 5.0), skin);
            pen.body((0.0, 4.0), (11.0, 6.0), skin);
        }
    }
    pen.eye((3.0, 2.0), (4.0, 4.0), look.eye);
    pen.eye((7.0, 2.0), (8.0, 4.0), look.eye);
}

fn whale(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    // Asleep, the tail sinks to the ground.
    let sink = if look.mood == Mood::Asleep { 4.0 } else { 0.0 };
    pen.body((17.0, sink), (18.0, 3.0 + sink), skin);
    pen.body((20.0, sink), (22.0, 3.0 + sink), skin);
    pen.body((17.0, 2.0 + sink), (21.0, 4.0 + sink), skin);
    pen.body((18.0, 4.0 + sink), (20.0, 8.0 + sink / 2.0), skin);
    pen.body((2.0, 4.0), (12.0, 6.0), skin);
    pen.body((1.0, 6.0), (14.0, 8.0), skin);
    if look.mood != Mood::Asleep {
        pen.body((17.0, 6.0), (20.0, 9.0), skin);
    }
    pen.body((0.0, 8.0), (19.0, 10.0), skin);
    pen.body((0.0, 10.0), (18.0, 12.0), skin);
    pen.body((1.0, 12.0), (17.0, 14.0), scene::WHALE_BELLY);
    pen.eye((2.0, 8.0), (3.0, 10.0), look.eye);
    if look.mood == Mood::Glad {
        let spray = scene::MOONLIT;
        pen.block((6.0, 1.0), (7.0, 4.0), spray);
        pen.block((4.0, -1.0), (6.0, 1.0), spray);
        pen.block((7.0, -1.0), (9.0, 1.0), spray);
    }
}

fn owl(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    let wing = scene::OWL_WING;
    if look.mood == Mood::Glad {
        pen.body((-4.0, 5.0), (0.0, 8.0), wing);
        pen.body((11.0, 5.0), (15.0, 8.0), wing);
    }
    for x in [2.0, 7.0] {
        pen.block((x, 15.0), (x + 2.0, 18.0), scene::BEAK);
    }
    pen.body((0.0, 0.0), (2.0, 3.0), skin);
    pen.body((9.0, 0.0), (11.0, 3.0), skin);
    pen.body((0.0, 2.0), (11.0, 14.0), skin);
    pen.body((1.0, 14.0), (10.0, 16.0), skin);
    pen.body((0.0, 10.0), (1.0, 14.0), wing);
    pen.body((10.0, 10.0), (11.0, 14.0), wing);
    pen.body((1.0, 13.0), (2.0, 16.0), wing);
    pen.body((9.0, 13.0), (10.0, 16.0), wing);
    pen.body((3.0, 12.0), (8.0, 16.0), scene::OWL_BELLY);
    // Asleep, the lids come down over the pale of its eyes.
    let pale = if look.mood == Mood::Asleep {
        skin.mix(scene::OWL_EYE, 0.25)
    } else {
        scene::OWL_EYE
    };
    pen.block((1.0, 4.0), (5.0, 10.0), pale);
    pen.block((6.0, 4.0), (10.0, 10.0), pale);
    pen.eye((3.0, 6.0), (4.0, 8.0), look.eye);
    pen.eye((7.0, 6.0), (8.0, 8.0), look.eye);
    pen.block((5.0, 8.0), (6.0, 12.0), scene::BEAK);
}

fn rabbit(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    for x in [1.0, 7.0] {
        pen.block((x, 17.0), (x + 3.0, 20.0), skin.shaded(0.22));
    }
    match look.mood {
        // Its ears lie down with it.
        Mood::Asleep => {
            pen.body((-2.0, 8.0), (2.0, 10.0), skin);
            pen.body((9.0, 8.0), (13.0, 10.0), skin);
            pen.body((-3.0, 10.0), (-1.0, 14.0), skin);
            pen.body((12.0, 10.0), (14.0, 14.0), skin);
        }
        Mood::Awake | Mood::Glad => {
            for x in [2.0, 7.0] {
                pen.body((x, 0.0), (x + 2.0, 9.0), skin.mix(scene::WHITE, 0.1));
            }
            pen.block((3.0, 2.0), (4.0, 7.0), scene::PINK);
            pen.block((7.0, 2.0), (8.0, 7.0), scene::PINK);
        }
    }
    pen.body((1.0, 8.0), (10.0, 10.0), skin);
    pen.body((0.0, 10.0), (11.0, 18.0), skin);
    pen.body((2.0, 14.0), (9.0, 18.0), scene::RABBIT_PALE);
    if look.mood == Mood::Glad {
        for x in [0.0, 9.0] {
            pen.block((x, 12.0), (x + 2.0, 13.0), scene::PINK);
        }
    }
    pen.eye((2.0, 10.0), (3.0, 12.0), look.eye);
    pen.eye((8.0, 10.0), (9.0, 12.0), look.eye);
    pen.block((5.0, 12.0), (6.0, 14.0), scene::PINK);
}

fn jellyfish(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    let sway = if (look.beat / 400).is_multiple_of(2) {
        0.5
    } else {
        -0.5
    };
    for (i, x) in [1.0, 3.5, 6.0, 8.5, 11.0].into_iter().enumerate() {
        let (bend, tip): (f64, f64) = match look.mood {
            Mood::Awake if i.is_multiple_of(2) => (sway, 17.0),
            Mood::Awake => (-sway, 18.0),
            Mood::Asleep => (0.0, 14.0),
            // Thrown out to its sides.
            Mood::Glad => ((x - 6.0) * 0.4, 17.0),
        };
        let arm = scene::JELLY_ARM;
        for (step, (from, to)) in (0..).zip([(12.0, 14.0), (13.9, 15.5), (15.4, tip)]) {
            let x = f64::from(step).mul_add(bend / 2.0, x);
            let to = tip.min(to);
            if from < to {
                pen.block((x, from), (x + 1.0, to), arm.shaded(0.12 * f64::from(step)));
            }
        }
    }
    pen.body((3.0, 0.0), (10.0, 2.0), skin);
    pen.body((1.0, 2.0), (12.0, 4.0), skin);
    pen.body((0.0, 4.0), (13.0, 12.0), skin);
    for (from, to) in [(1.0, 3.0), (4.0, 6.0), (7.0, 9.0), (10.0, 12.0)] {
        pen.block((from, 10.0), (to, 12.0), scene::JELLY_FRILL);
    }
    pen.eye((3.0, 6.0), (4.0, 8.0), look.eye);
    pen.eye((9.0, 6.0), (10.0, 8.0), look.eye);
}

/// Whoever has no creature of their own: one big eye and a feeler.
fn guest(pen: &mut Pen<'_>, look: Look) {
    let skin = look.skin;
    for x in [1.0, 7.0] {
        pen.block((x, 11.0), (x + 2.0, 14.0), skin.shaded(0.3));
    }
    let feeler = skin.shaded(0.18);
    match look.mood {
        Mood::Awake => {
            pen.block((4.6, 1.0), (5.4, 3.0), feeler);
            pen.block((4.0, 0.0), (6.0, 1.6), scene::GOLD);
        }
        Mood::Asleep => {
            pen.block((5.0, 2.0), (9.6, 3.0), feeler);
            pen.block((9.0, 2.0), (11.0, 4.0), scene::GOLD.shaded(0.3));
        }
        Mood::Glad => {
            pen.block((4.6, 0.0), (5.4, 3.0), feeler);
            pen.block((4.0, -1.6), (6.0, 0.0), scene::LAMP_RIM);
            pen.body((-2.0, 5.0), (0.0, 7.0), skin);
            pen.body((10.0, 5.0), (12.0, 7.0), skin);
        }
    }
    pen.body((1.0, 3.0), (9.0, 5.0), skin);
    pen.body((0.0, 5.0), (10.0, 12.0), skin);
    if look.mood != Mood::Asleep {
        pen.block((3.0, 4.6), (7.0, 9.0), scene::OWL_EYE);
    }
    pen.eye((4.5, 6.0), (5.5, 8.0), look.eye);
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_cast.rs"]
mod tests;
