//! The mascot at scene size: the header sprite's own blocks (a body 13 by 4,
//! two eye slits, two stub arms, four feet, on a grid 17 by 5), grown whole
//! and acting. It shares the header sprite's shape and colour and nothing
//! else: the header's stage never hears of it.

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::Family;
use super::canvas::Canvas;
use super::letters::{self, Ink, Size};
use super::pen::{Eye, Pen, Spot};

/// The grid's units across and down.
const WIDE: f64 = 17.0;
const TALL: f64 = 5.0;

/// How often open eyes blink, and for how long.
const BLINK_EVERY_MS: u64 = 4_300;
const BLINK_MS: u64 = 160;

/// What the mascot is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pose {
    /// Both hands on a keyboard in front of it.
    Typing,
    /// Holding something up over its head, and feeling it.
    Holding,
    Bracing,
    Pulling,
    Presenting,
    Startled,
    Walking,
    Asleep,
    /// Telling, one arm joining in.
    Speaking,
    /// One arm out, showing what is beside it.
    Hosting,
    Winking,
    Cheering,
    /// Glad, one arm up and swinging.
    Waving,
}

#[cfg(test)]
impl Pose {
    pub(super) const ALL: [Self; 13] = [
        Self::Typing,
        Self::Holding,
        Self::Bracing,
        Self::Pulling,
        Self::Presenting,
        Self::Startled,
        Self::Walking,
        Self::Asleep,
        Self::Speaking,
        Self::Hosting,
        Self::Winking,
        Self::Cheering,
        Self::Waving,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arm {
    /// The stub the header sprite shows.
    Rest,
    Up,
    Lift,
    Down,
    /// Reaching out to its side.
    Out,
    Wave,
}

/// Which way an arm or a foot lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

/// What one pose asks of each part.
struct Act {
    eyes: (Eye, Eye),
    /// Where the two eyes start, in grid units from the left of its face.
    eyes_at: (f64, f64),
    arms: (Arm, Arm),
    /// Which pair of feet is off the ground.
    lifted: Option<Side>,
    /// Pixel rows the body stands lower than at rest.
    lower: i32,
    /// Pixel rows all of it is off the ground.
    hop: i32,
    /// Whether its feet show: a sleeper lies on them.
    feet: bool,
}

impl Pose {
    fn act(self, size: i32, beat: u64) -> Act {
        let open = if beat % BLINK_EVERY_MS >= BLINK_EVERY_MS - BLINK_MS {
            Eye::Shut
        } else {
            Eye::Bar
        };
        let rest = Act {
            eyes: (open, open),
            eyes_at: (4.0, 12.0),
            arms: (Arm::Rest, Arm::Rest),
            lifted: None,
            lower: 0,
            hop: 0,
            feet: true,
        };
        match self {
            Self::Typing => Act {
                arms: (Arm::Down, Arm::Down),
                ..rest
            },
            Self::Holding => Act {
                arms: (Arm::Up, Arm::Up),
                lower: i32::from(beat % 900 >= 780),
                ..rest
            },
            Self::Bracing => Act {
                eyes: (Eye::PinchRight, Eye::PinchLeft),
                arms: (Arm::Up, Arm::Up),
                lower: 1,
                ..rest
            },
            Self::Pulling => Act {
                eyes: (Eye::PinchRight, Eye::PinchLeft),
                arms: (Arm::Down, Arm::Rest),
                lower: size / 2,
                ..rest
            },
            Self::Presenting => Act {
                arms: (Arm::Lift, Arm::Lift),
                eyes: (open, Eye::Shut),
                lower: bend(size),
                ..rest
            },
            Self::Startled => Act {
                eyes: (Eye::Tall, Eye::Tall),
                arms: (Arm::Out, Arm::Out),
                hop: size,
                ..rest
            },
            Self::Walking => {
                let step = beat / 160 % 4;
                Act {
                    lifted: match step {
                        1 => Some(Side::Left),
                        3 => Some(Side::Right),
                        _ => None,
                    },
                    lower: -i32::from(step % 2 == 1),
                    ..rest
                }
            }
            Self::Asleep => Act {
                eyes: (Eye::Shut, Eye::Shut),
                // It lies on its feet.
                lower: size,
                feet: false,
                ..rest
            },
            Self::Speaking => Act {
                arms: (Arm::Rest, Arm::Up),
                ..rest
            },
            Self::Hosting => Act {
                arms: (Arm::Rest, Arm::Out),
                ..rest
            },
            Self::Winking => Act {
                eyes: (open, Eye::Shut),
                ..rest
            },
            Self::Cheering => Act {
                eyes: (Eye::Arched, Eye::Arched),
                arms: (Arm::Up, Arm::Up),
                hop: match beat / 120 % 8 {
                    1 | 3 => size / 2,
                    2 => size,
                    _ => 0,
                },
                ..rest
            },
            Self::Waving => Act {
                eyes: (Eye::Arched, Eye::Arched),
                // Up, then out to the side, and up again.
                arms: (
                    Arm::Rest,
                    if (beat / 320).is_multiple_of(2) {
                        Arm::Up
                    } else {
                        Arm::Wave
                    },
                ),
                ..rest
            },
        }
    }
}

/// Pixel rows it bends its feet by under what it holds up on its head.
pub(super) fn bend(size: i32) -> i32 {
    size / 3 * 2
}

/// The body's pixels at `spot`: its corners, for what leans on it or lights it.
pub(super) fn body(spot: Spot, size: i32) -> ((i32, i32), (i32, i32)) {
    let grid = (WIDE / 2.0).mul_add(-f64::from(size), f64::from(spot.x));
    let left = grid.round() as i32 + 2 * size;
    ((left, spot.y - 5 * size), (left + 13 * size, spot.y - size))
}

/// The middle of its body, where a scene closes and opens.
pub(super) fn heart(spot: Spot, size: i32) -> (i32, i32) {
    (spot.x, spot.y - 3 * size)
}

/// Draws the mascot standing on `spot`, `size` pixels to a block of the header
/// sprite, `beat` ms into what it does. `nod` lowers its head a pixel row, as
/// a word lands.
pub(super) fn draw(canvas: &mut Canvas, spot: Spot, size: i32, pose: Pose, beat: u64, nod: bool) {
    let act = pose.act(size, beat);
    let breathes_out = pose == Pose::Asleep && beat % 3_200 >= 1_600;
    let mut head = facing(canvas, spot, size, &act, nod || breathes_out);

    match pose {
        Pose::Pulling | Pose::Bracing => {
            head.block((1.3, 0.5), (1.8, 1.4), scene::MOONLIT);
        }
        Pose::Asleep => {
            nightcap(&mut head);
            let top = spot.y - 4 * size;
            snore(canvas, (spot.x + 9 * size, top - 4 * size), beat);
        }
        Pose::Holding => {
            head.block((15.4, -0.2), (16.0, 0.5), scene::MOONLIT);
        }
        Pose::Startled => {
            for x in [3.0, 8.0, 13.0] {
                head.block((x, -1.7), (x + 1.0, -0.7), scene::VOICE);
            }
        }
        Pose::Typing
        | Pose::Walking
        | Pose::Speaking
        | Pose::Hosting
        | Pose::Presenting
        | Pose::Winking
        | Pose::Cheering
        | Pose::Waving => {}
    }
}

/// How the mascot looks while it watches the evening: `slide` units its eyes
/// sit right of the middle (`0.0` at us, `2.0` at the right side of its face),
/// in `look`, with its right arm on its way down when `lowering`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Glance {
    pub(super) slide: f64,
    pub(super) look: Eye,
    pub(super) lowering: bool,
}

/// Draws the mascot standing on `spot` as [`draw`] does, facing us with its
/// arms down and its eyes at `glance`.
pub(super) fn glance(canvas: &mut Canvas, spot: Spot, size: i32, glance: Glance) {
    let act = Act {
        eyes: (glance.look, glance.look),
        eyes_at: (4.0 + glance.slide, 12.0 + glance.slide),
        arms: (
            Arm::Rest,
            if glance.lowering {
                Arm::Lift
            } else {
                Arm::Rest
            },
        ),
        lifted: None,
        lower: 0,
        hop: 0,
        feet: true,
    };
    facing(canvas, spot, size, &act, false);
}

/// The mascot's feet, body, arms and eyes as `act` asks, its head lowered
/// `head_down` rows; answers the pen of its head for what stands on it.
fn facing<'c>(
    canvas: &'c mut Canvas,
    spot: Spot,
    size: i32,
    act: &Act,
    head_down: bool,
) -> Pen<'c> {
    let unit = f64::from(size);
    let skin = scene::family(Family::Claude);
    let off_ground = Spot {
        y: spot.y - act.hop,
        ..spot
    };
    let mut pen = Pen::stand(canvas, off_ground, (WIDE, TALL), (unit, unit));

    if act.feet {
        for (x, side) in [
            (2.0, Side::Left),
            (4.0, Side::Right),
            (12.0, Side::Left),
            (14.0, Side::Right),
        ] {
            let foot = if act.lifted == Some(side) { 4.5 } else { 5.0 };
            pen.block((x, 3.5), (x + 1.0, foot), skin.shaded(0.34));
        }
    }

    // A nod lowers the head alone, so it squeezes the body instead of moving
    // it.
    let mut torso = pen.lowered(act.lower);
    torso.body((2.0, 1.0), (15.0, 4.0), skin);
    let mut head = torso.lowered(i32::from(head_down));
    head.body((2.0, 0.0), (15.0, 3.0), skin);
    if size > 1 {
        head.block((2.0, 0.0), (15.0, 1.0 / unit), skin.mix(scene::WHITE, 0.2));
    }
    draw_arm(&mut head, act.arms.0, Side::Left, skin);
    draw_arm(&mut head, act.arms.1, Side::Right, skin);
    let (left, right) = act.eyes_at;
    head.eye((left, 1.0), (left + 1.0, 2.0), act.eyes.0);
    head.eye((right, 1.0), (right + 1.0, 2.0), act.eyes.1);
    head
}

/// One view of the mascot as it turns: how many units either side of its body
/// is drawn in, and the unit each eye still in view starts on.
struct View(u8, &'static [(f64, Eye)]);

/// Its turn from us toward its right, view by view as the header's sprite
/// makes it: the eyes open and slide to the side they leave by, its edge, its
/// back widening. After the last it has its back to us.
const TURN: [View; 9] = [
    View(0, &[(4.0, Eye::Bar), (12.0, Eye::Bar)]),
    View(0, &[(5.0, Eye::Bar), (12.0, Eye::Bar)]),
    View(1, &[(6.0, Eye::Bar), (12.0, Eye::Bar)]),
    View(2, &[(8.0, Eye::Bar), (11.0, Eye::Bar)]),
    View(3, &[(10.0, Eye::Bar)]),
    View(4, &[]),
    View(3, &[]),
    View(2, &[]),
    View(1, &[]),
];
const BACK: View = View(0, &[]);

/// How long each view of the turn stays, and a breath in and out after it.
const VIEW_MS: u64 = 90;
const BREATH_MS: u64 = 2_400;

/// Draws the mascot standing on `spot` as [`draw`] does, `ms` into turning its
/// open-eyed look at us into its back, arms down, in `skin`. Once turned it
/// breathes: its body a pixel row down, and up again.
pub(super) fn turn_away(canvas: &mut Canvas, spot: Spot, size: i32, ms: u64, skin: Paint) {
    let nth = ms / VIEW_MS;
    let view = usize::try_from(nth).ok().and_then(|nth| TURN.get(nth));
    let View(inset, eyes) = view.unwrap_or(&BACK);
    let turned = ms.saturating_sub(TURN.len() as u64 * VIEW_MS);
    let breathes_out = turned % BREATH_MS >= BREATH_MS / 2;
    let (left, right) = (2.0 + f64::from(*inset), 15.0 - f64::from(*inset));
    let unit = f64::from(size);
    let mut pen = Pen::stand(canvas, spot, (WIDE, TALL), (unit, unit));
    // Nearly edge on, the feet of either side stand one behind the other.
    let near = if *inset < 3 { 2.0 } else { 0.0 };
    for x in [left, left + near, right - 1.0 - near, right - 1.0] {
        pen.block((x, 3.5), (x + 1.0, 5.0), skin.shaded(0.34));
    }
    let mut pen = pen.lowered(i32::from(breathes_out));
    pen.body((left, 0.0), (right, 4.0), skin);
    if size > 1 {
        pen.block(
            (left, 0.0),
            (right, 1.0 / unit),
            skin.mix(scene::WHITE, 0.2),
        );
    }
    if *inset == 0 {
        draw_arm(&mut pen, Arm::Rest, Side::Left, skin);
        draw_arm(&mut pen, Arm::Rest, Side::Right, skin);
    } else if *inset == 1 {
        pen.body((left - 1.0, 2.0), (right + 1.0, 3.0), skin);
    }
    for (x, look) in *eyes {
        pen.eye((*x, 1.0), (x + 1.0, 2.0), *look);
    }
}

fn draw_arm(pen: &mut Pen<'_>, arm: Arm, side: Side, skin: Paint) {
    // Drawn on the left, mirrored on the right.
    let mut block = |(x0, y0): (f64, f64), (x1, y1): (f64, f64)| match side {
        Side::Left => pen.body((x0, y0), (x1, y1), skin),
        Side::Right => pen.body((WIDE - x1, y0), (WIDE - x0, y1), skin),
    };
    match arm {
        Arm::Rest => block((0.0, 2.0), (2.0, 3.0)),
        Arm::Up => {
            block((0.0, 0.7), (2.0, 1.7));
            block((0.0, -1.3), (1.3, 0.7));
        }
        Arm::Lift => {
            block((0.0, 1.0), (2.0, 2.0));
            block((0.0, 0.0), (1.3, 1.0));
        }
        Arm::Down => {
            block((0.0, 2.0), (2.0, 3.0));
            block((0.0, 3.0), (1.3, 4.7));
        }
        Arm::Out => block((-1.6, 1.4), (2.0, 2.4)),
        Arm::Wave => {
            block((0.0, 1.0), (2.0, 2.0));
            block((-0.8, 0.3), (0.7, 1.8));
            block((-1.5, -0.5), (0.0, 0.8));
            block((-2.0, -1.1), (-0.6, 0.1));
        }
    }
}

fn nightcap(pen: &mut Pen<'_>) {
    let cap = scene::CAP;
    pen.block((4.0, -1.4), (14.0, -0.6), cap.shaded(0.12));
    pen.block((6.0, -2.0), (14.6, -1.4), cap);
    pen.block((8.4, -2.7), (15.4, -2.0), cap.shaded(0.08));
    pen.block((14.6, -2.4), (16.6, -1.4), cap.shaded(0.2));
    pen.block((15.8, -1.4), (17.4, -0.4), scene::CAP_PALE);
    pen.block((2.6, -0.7), (14.4, 0.3), scene::CAP_PALE);
}

/// A sleeper's `z` rising from pixel `x`, `y`.
pub(super) fn snore(canvas: &mut Canvas, (x, y): (i32, i32), beat: u64) {
    let rise = i32::try_from(beat / 400 % 4).unwrap_or(0);
    let ink = Ink {
        paint: scene::MOONLIT,
        alpha: 0.18f64.mul_add(-f64::from(rise), 0.9),
        shadow: false,
    };
    letters::draw(canvas, (x + rise, y - rise), "z", Size::Small, ink);
}

/// The three strokes that fan off the side of a speaking face, `open` of
/// their length (`0.0` to `1.0`).
pub(super) fn voice(canvas: &mut Canvas, spot: Spot, size: i32, side: Side, open: f64) {
    let ((left, top), (right, _)) = body(spot, size);
    let block = (size / 3).max(1);
    let steps = (size / block).min(3);
    let shown = (f64::from(steps) * open.clamp(0.0, 1.0)).ceil() as i32;
    // `out` blocks off the face, `down` rows under the top of the head.
    let mut dot = |out: i32, down: i32| {
        let x = match side {
            Side::Left => left - (out + 1) * block * 2,
            Side::Right => right + out * block * 2,
        };
        let y = top + down * block;
        canvas.fill((x, y), (x + block * 2, y + block), scene::VOICE);
    };
    let near = 4;
    for step in 0..shown {
        dot(near + step, 1 - step);
        dot(near + 1 + step, 1 + steps);
        dot(near + step, 1 + 2 * steps + step);
    }
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_mascot.rs"]
mod tests;
