//! The mascot at scene size: the header sprite's own shape and colour, a look
//! to every pose, whole blocks at every size, and the strokes of its voice.

use std::collections::BTreeSet;

use super::super::canvas::Canvas;
use super::super::pen::Spot;
use super::{Pose, Side, body, draw, heart, turn_away, voice};
use crate::testutil::{HomeSandbox, TierSandbox};
use crate::tui::clawd::Clawd;
use crate::tui::mascot::Mascot;
use crate::tui::theme::{self, scene};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// What one pixel of `buf` shows, off its cell's quadrant glyph.
fn pixel(buf: &Buffer, x: u16, y: u16) -> Color {
    let cell = &buf[(x / 2, y / 2)];
    let inked = match cell.symbol() {
        " " => 0,
        "▘" => 1,
        "▝" => 2,
        "▀" => 3,
        "▖" => 4,
        "▌" => 5,
        "▞" => 6,
        "▛" => 7,
        "▗" => 8,
        "▚" => 9,
        "▐" => 10,
        "▜" => 11,
        "▄" => 12,
        "▙" => 13,
        "▟" => 14,
        "█" => 15,
        other => panic!("no quadrant glyph: {other:?}"),
    };
    if inked & (1 << (x % 2 + 2 * (y % 2))) == 0 {
        cell.bg
    } else {
        cell.fg
    }
}

/// The scene the poses are drawn on: `cols` by `rows` cells of one colour no
/// part of the mascot wears.
fn shown(cols: u16, rows: u16, paint: impl FnOnce(&mut Canvas)) -> Buffer {
    let mut canvas = Canvas::new(cols, rows);
    canvas.fill((0, 0), (canvas.width(), canvas.height()), scene::DAY[0]);
    paint(&mut canvas);
    let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
    let area = buf.area;
    canvas.show(&mut buf, area);
    buf
}

fn pixels(buf: &Buffer) -> Vec<(u16, u16, Color)> {
    let (w, h) = (buf.area.width * 2, buf.area.height * 2);
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| (x, y, pixel(buf, x, y)))
        .filter(|(.., colour)| *colour != scene::DAY[0].color())
        .collect()
}

/// At one pixel to a block the mascot standing still is the header's rest
/// pose, pixel for pixel: its body, arms and feet, and its eyes cut out.
#[test]
fn the_mascot_at_one_pixel_to_a_block_is_the_header_sprite() {
    let lines = Clawd::new().draw(None, 0);
    let header = Buffer::with_lines(lines);
    assert_eq!((header.area.width, header.area.height), (9, 3));
    let cutout = theme::clawd_cutout_color();
    let body = theme::accent_2_color();
    let mut want = BTreeSet::new();
    let mut want_eyes = BTreeSet::new();
    for y in 0..6 {
        for x in 0..18 {
            let colour = pixel(&header, x, y);
            if colour == body {
                want.insert((x, y));
            } else if colour == cutout {
                want_eyes.insert((x, y));
            }
        }
    }
    assert_eq!((want.len(), want_eyes.len()), (13 * 4 + 4 + 4 - 2, 2));

    // The sprite's left arm starts on its second pixel column, and its feet
    // end on its fifth row.
    let spot = Spot { x: 9, y: 5 };
    let scene = shown(9, 3, |canvas| {
        draw(canvas, spot, 1, Pose::Walking, 0, false)
    });
    let eye = scene::INK.color();
    let (eyes, rest): (Vec<_>, Vec<_>) = pixels(&scene)
        .into_iter()
        .partition(|(.., colour)| *colour == eye);
    let place = |drawn: Vec<(u16, u16, Color)>| -> BTreeSet<(u16, u16)> {
        drawn.into_iter().map(|(x, y, _)| (x, y)).collect()
    };
    assert_eq!(place(rest), want, "body, arms and feet");
    assert_eq!(place(eyes), want_eyes, "eyes");
}

#[test]
fn every_pose_looks_like_no_other_and_wears_the_mascots_colour() {
    for size in [2, 3, 6] {
        let spot = Spot {
            x: 20 * size,
            y: 12 * size,
        };
        let (cols, rows) = (20 * size, 7 * size);
        let (cols, rows) = (
            cols.try_into().expect("cols"),
            rows.try_into().expect("rows"),
        );
        let looks: Vec<_> = Pose::ALL
            .into_iter()
            .map(|pose| {
                let scene = shown(cols, rows, |canvas| {
                    draw(canvas, spot, size, pose, 0, false)
                });
                (pose, pixels(&scene))
            })
            .collect();
        for (i, (pose, look)) in looks.iter().enumerate() {
            assert!(
                look.iter().any(|(.., c)| *c == theme::accent_2_color()),
                "{pose:?} at {size}"
            );
            for (other, others) in &looks[i + 1..] {
                assert_ne!(look, others, "{pose:?} is {other:?} at {size}");
            }
        }
    }
}

type Marks = BTreeSet<(i32, i32)>;

/// The two eyes' block corners, top left: the grid's units 4 and 12 on row 1
/// of the head, at the head's own offset.
fn eyes_of(spot: Spot, size: i32, pose: Pose, beat: u64, nod: bool) -> [(i32, i32); 2] {
    let ((left, top), _) = body(spot, size);
    let act = pose.act(size, beat);
    let y = top + act.lower - act.hop + i32::from(nod) + size;
    [(left + 2 * size, y), (left + 10 * size, y)]
}

/// A shown colour's brightness, 0 to 255000: 299 red, 587 green, 114 blue.
fn brightness(colour: Color) -> u32 {
    let (r, g, b) = match colour {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => xterm_rgb(index),
        other => panic!("no colour: {other:?}"),
    };
    let (r, g, b) = (u32::from(r), u32::from(g), u32::from(b));
    299 * r + 587 * g + 114 * b
}

/// The RGB of a standard xterm-256 index.
fn xterm_rgb(index: u8) -> (u8, u8, u8) {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => panic!("terminal-defined colour {index}"),
        16..=231 => {
            let n = index - 16;
            (
                LEVELS[usize::from(n / 36)],
                LEVELS[usize::from(n / 6 % 6)],
                LEVELS[usize::from(n % 6)],
            )
        }
        _ => {
            let v = 8 + (index - 232) * 10;
            (v, v, v)
        }
    }
}

/// Whether a shown pixel is dark enough to be the eye's ink: the skin, its
/// highlight and every blend without ink stay far lighter on both tiers.
fn is_eye(colour: Color) -> bool {
    brightness(colour) < 80_000
}

/// The eye's dark pixels relative to its block's top left, read from the
/// finished cells across the head around it.
fn eye_marks(buf: &Buffer, (x0, y0): (i32, i32), size: i32) -> Marks {
    let mut marks = Marks::new();
    for dy in -size..2 * size {
        for dx in -size - 1..=2 * size {
            let x = u16::try_from(x0 + dx).expect("eye column in frame");
            let y = u16::try_from(y0 + dy).expect("eye row in frame");
            if is_eye(pixel(buf, x, y)) {
                marks.insert((dx, dy));
            }
        }
    }
    marks
}

fn mirrored(marks: &Marks, size: i32) -> Marks {
    marks.iter().map(|&(x, y)| (size - 1 - x, y)).collect()
}

fn rect(x0: i32, x1: i32, y0: i32, y1: i32) -> Marks {
    (x0..x1)
        .flat_map(|x| (y0..y1).map(move |y| (x, y)))
        .collect()
}

/// The shut line the mascot has always drawn: one stroke thick along the
/// block's bottom, reaching one stroke past it on each side.
fn closed_line(size: i32) -> Marks {
    let thin = (size / 3).max(1);
    rect(-thin, size + thin, size - thin, size)
}

/// The happy arch and the left eye's strained pinch, in strokes from the
/// block's top left.
fn drawn_strokes(size: i32) -> (Marks, Marks) {
    let thin = (size / 3).max(1);
    let grown = |strokes: &[(i32, i32)]| -> Marks {
        strokes
            .iter()
            .flat_map(|&(x, y)| rect(x * thin, (x + 1) * thin, y * thin, (y + 1) * thin))
            .collect()
    };
    if size == 2 {
        (
            grown(&[(0, 0), (1, 0), (-1, 1), (2, 1)]),
            grown(&[(0, 0), (1, 1), (0, 2)]),
        )
    } else {
        (
            grown(&[(1, 0), (0, 1), (2, 1), (-1, 2), (3, 2)]),
            grown(&[(0, 0), (1, 1), (2, 1), (0, 2)]),
        )
    }
}

fn eye_case(pose: Pose, size: i32, spot: Spot, beat: u64, nod: bool) -> (Buffer, [(i32, i32); 2]) {
    let buf = shown(66, 30, |canvas| draw(canvas, spot, size, pose, beat, nod));
    (buf, eyes_of(spot, size, pose, beat, nod))
}

/// No pose wears a bow tie at any size: nothing the mascot paints is the
/// scene's bow red.
#[test]
fn no_pose_wears_a_bow_tie_at_any_size() {
    let _home = HomeSandbox::new();
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let bow = scene::BOW.color();
        for size in 1..=6 {
            for &pose in &Pose::ALL {
                for beat in [0, 4_140] {
                    let spot = Spot { x: 64, y: 48 };
                    let buf = shown(66, 30, |canvas| draw(canvas, spot, size, pose, beat, false));
                    let hits: Vec<_> = pixels(&buf)
                        .into_iter()
                        .filter(|(.., colour)| *colour == bow)
                        .collect();
                    assert!(
                        hits.is_empty(),
                        "{tier:?} {pose:?} size {size} beat {beat}: bow tie at {hits:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn no_white_shows_on_the_mascot_in_any_pose() {
    let _home = HomeSandbox::new();
    let skin = scene::DAWN[1];
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        let white = scene::WHITE.color();
        for size in 1..=6 {
            for &pose in &Pose::ALL {
                for beat in [0, 4_140] {
                    for dx in [0, 1] {
                        for nod in [false, true] {
                            let spot = Spot { x: 64 + dx, y: 48 };
                            let buf =
                                shown(66, 30, |canvas| draw(canvas, spot, size, pose, beat, nod));
                            let ((left, top), (right, _)) = body(spot, size);
                            let act = pose.act(size, beat);
                            let head_top = top + act.lower - act.hop + i32::from(nod);
                            for y in head_top..head_top + 3 * size {
                                for x in left..right {
                                    let cell = &buf[(
                                        u16::try_from(x / 2).expect("cell column"),
                                        u16::try_from(y / 2).expect("cell row"),
                                    )];
                                    assert!(
                                        cell.fg != white && cell.bg != white,
                                        "{tier:?} {pose:?} size {size} beat {beat} offset {dx} nod {nod} at {x},{y}: white in the head"
                                    );
                                }
                            }
                        }
                    }
                }
            }
            for ms in (0..9).map(|nth| nth * 90).chain([810, 2_010]) {
                for dx in [0, 1] {
                    let spot = Spot { x: 64 + dx, y: 48 };
                    let buf = shown(66, 30, |canvas| turn_away(canvas, spot, size, ms, skin));
                    for y in 0..30u16 {
                        for x in 0..66u16 {
                            let cell = &buf[(x, y)];
                            assert!(
                                cell.fg != white && cell.bg != white,
                                "{tier:?} turn size {size} {ms} ms offset {dx} at {x},{y}: white on the mascot"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn every_eye_stays_inside_its_block_and_the_closed_line_keeps_its_shape() {
    let _home = HomeSandbox::new();
    let looks = [
        Pose::Typing,
        Pose::Cheering,
        Pose::Waving,
        Pose::Startled,
        Pose::Bracing,
        Pose::Pulling,
    ];
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in 2..=6 {
            let thin = (size / 3).max(1);
            for pose in looks {
                for dx in [0, 1] {
                    for nod in [false, true] {
                        let spot = Spot { x: 64 + dx, y: 48 };
                        let (buf, eyes) = eye_case(pose, size, spot, 0, nod);
                        for (side, at) in eyes.into_iter().enumerate() {
                            let marks = eye_marks(&buf, at, size);
                            assert!(
                                !marks.is_empty(),
                                "{tier:?} {pose:?} size {size} offset {dx} nod {nod} side {side}: no eye"
                            );
                            for &(x, y) in &marks {
                                assert!(
                                    (-thin..size + thin).contains(&x)
                                        && (-thin..size + thin).contains(&y),
                                    "{tier:?} {pose:?} size {size} offset {dx} nod {nod} side {side}: mark {x},{y} leaves the block's stroke"
                                );
                            }
                        }
                    }
                }
            }
            for (pose, beat) in [(Pose::Typing, 4_140u64), (Pose::Asleep, 0)] {
                for dx in [0, 1] {
                    for nod in [false, true] {
                        let spot = Spot { x: 64 + dx, y: 48 };
                        let (buf, eyes) = eye_case(pose, size, spot, beat, nod);
                        let want = closed_line(size);
                        for (side, at) in eyes.into_iter().enumerate() {
                            assert_eq!(
                                eye_marks(&buf, at, size),
                                want,
                                "{tier:?} {pose:?} size {size} beat {beat} offset {dx} nod {nod} side {side}: the closed line keeps its shape"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn at_one_pixel_a_block_each_look_is_another_shape_than_the_closed_line() {
    let _home = HomeSandbox::new();
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for dx in [0, 1] {
            for nod in [false, true] {
                let spot = Spot { x: 64 + dx, y: 48 };
                let mut looks = Vec::new();
                for (name, pose, beat) in [
                    ("open", Pose::Typing, 0u64),
                    ("happy", Pose::Cheering, 0),
                    ("startled", Pose::Startled, 0),
                    ("straining", Pose::Bracing, 0),
                    ("closed", Pose::Typing, 4_140),
                ] {
                    let (buf, eyes) = eye_case(pose, 1, spot, beat, nod);
                    let marks = eye_marks(&buf, eyes[0], 1);
                    assert!(
                        !marks.is_empty(),
                        "{tier:?} {name} offset {dx} nod {nod}: no eye"
                    );
                    for &(x, y) in &marks {
                        assert!(
                            (-1..2).contains(&x) && (-1..2).contains(&y),
                            "{tier:?} {name} offset {dx} nod {nod}: mark {x},{y} leaves the block's stroke"
                        );
                    }
                    looks.push((name, marks));
                }
                for (name, marks) in &looks[..4] {
                    assert_ne!(
                        marks, &looks[4].1,
                        "{tier:?} {name} offset {dx} nod {nod}: reads as the closed line"
                    );
                }
                for (i, (name, marks)) in looks.iter().enumerate() {
                    for (other, their) in &looks[i + 1..] {
                        assert_ne!(
                            marks, their,
                            "{tier:?} {name} and {other} offset {dx} nod {nod}: the same shape"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_eyes_tell_happy_startled_straining_open_and_closed_apart() {
    let _home = HomeSandbox::new();
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        let _tier = TierSandbox::new(tier);
        for size in [2, 3, 6] {
            let thin = (size / 3).max(1);
            for dx in [0, 1] {
                for nod in [false, true] {
                    let spot = Spot { x: 64 + dx, y: 48 };
                    let read = |pose: Pose, beat: u64| -> (Marks, Marks) {
                        let (buf, eyes) = eye_case(pose, size, spot, beat, nod);
                        (
                            eye_marks(&buf, eyes[0], size),
                            eye_marks(&buf, eyes[1], size),
                        )
                    };
                    let case =
                        |pose: Pose| format!("{tier:?} {pose:?} size {size} offset {dx} nod {nod}");

                    let open = read(Pose::Typing, 0);
                    assert_eq!(
                        open.0,
                        open.1,
                        "{}: the two eyes differ",
                        case(Pose::Typing)
                    );
                    assert_eq!(
                        open.0,
                        rect(0, size, 0, size),
                        "{}: the open eye is the plain dark bar",
                        case(Pose::Typing)
                    );
                    for pose in [Pose::Walking, Pose::Speaking, Pose::Hosting] {
                        let (left, right) = read(pose, 0);
                        assert_eq!(
                            left,
                            open.0,
                            "{}: open eyes differ from the open bar",
                            case(pose)
                        );
                        assert_eq!(
                            right,
                            open.1,
                            "{}: open eyes differ from the open bar",
                            case(pose)
                        );
                    }

                    let (arch, pinch) = drawn_strokes(size);
                    let happy = read(Pose::Cheering, 0);
                    assert_eq!(happy.0, arch, "{}: the arch", case(Pose::Cheering));
                    for pose in [Pose::Cheering, Pose::Waving] {
                        let (left, right) = read(pose, 0);
                        assert_eq!(
                            mirrored(&right, size),
                            left,
                            "{}: the two eyes differ",
                            case(pose)
                        );
                        let top = left.iter().map(|&(_, y)| y).min().expect("happy eye");
                        let bottom = left.iter().map(|&(_, y)| y).max().expect("happy eye");
                        let span = |row: i32| {
                            let xs: Vec<i32> = left
                                .iter()
                                .filter(|&&(_, y)| y == row)
                                .map(|&(x, _)| x)
                                .collect();
                            (
                                *xs.iter().min().expect("span start"),
                                *xs.iter().max().expect("span end"),
                            )
                        };
                        let (top_min, top_max) = span(top);
                        let (bottom_min, bottom_max) = span(bottom);
                        assert!(
                            top < bottom && top_min > bottom_min && top_max < bottom_max,
                            "{}: happy eyes arch up at the middle: {left:?}",
                            case(pose)
                        );
                        for &(x, y) in &left {
                            assert!(
                                (-thin..size + thin).contains(&x)
                                    && (-thin..size + thin).contains(&y),
                                "{}: mark {x},{y} leaves the block's stroke",
                                case(pose)
                            );
                        }
                        assert_eq!(
                            left,
                            happy.0,
                            "{}: happy eyes differ from each other",
                            case(pose)
                        );
                    }

                    let strained = read(Pose::Bracing, 0);
                    assert_eq!(strained.0, pinch, "{}: the pinch", case(Pose::Bracing));
                    for pose in [Pose::Bracing, Pose::Pulling] {
                        let (left, right) = read(pose, 0);
                        assert_eq!(
                            mirrored(&right, size),
                            left,
                            "{}: the two eyes differ",
                            case(pose)
                        );
                        let top = left.iter().map(|&(_, y)| y).min().expect("strained eye");
                        let bottom = left.iter().map(|&(_, y)| y).max().expect("strained eye");
                        let tip = left.iter().map(|&(x, _)| x).max().expect("strained eye");
                        let tip_rows: BTreeSet<i32> = left
                            .iter()
                            .filter(|&&(x, _)| x == tip)
                            .map(|&(_, y)| y)
                            .collect();
                        assert!(
                            tip_rows.iter().all(|&y| y > top && y < bottom),
                            "{}: strained eyes pinch inward at the middle: {left:?}",
                            case(pose)
                        );
                        for &(x, y) in &left {
                            assert!(
                                (-thin..size + thin).contains(&x)
                                    && (-thin..size + thin).contains(&y),
                                "{}: mark {x},{y} leaves the block's stroke",
                                case(pose)
                            );
                        }
                        assert_eq!(
                            left,
                            strained.0,
                            "{}: straining eyes differ from each other",
                            case(pose)
                        );
                    }

                    let startled = read(Pose::Startled, 0);
                    assert_eq!(
                        mirrored(&startled.1, size),
                        startled.0,
                        "{}: the two eyes differ",
                        case(Pose::Startled)
                    );
                    assert_eq!(
                        startled.0,
                        rect(0, size, -thin, size),
                        "{}: the startled eye is a slightly taller bar",
                        case(Pose::Startled)
                    );

                    let closed = read(Pose::Asleep, 0);
                    assert_eq!(
                        mirrored(&closed.1, size),
                        closed.0,
                        "{}: the two eyes differ",
                        case(Pose::Asleep)
                    );
                    assert_eq!(
                        closed.0,
                        closed_line(size),
                        "{}: the closed line",
                        case(Pose::Asleep)
                    );
                    let shut = read(Pose::Typing, 4_140);
                    assert_eq!(
                        shut.0,
                        closed.0,
                        "{}: a blink draws the closed line",
                        case(Pose::Typing)
                    );

                    let looks = [
                        ("open", &open.0),
                        ("happy", &happy.0),
                        ("strained", &strained.0),
                        ("startled", &startled.0),
                        ("closed", &closed.0),
                    ];
                    for (i, (name, marks)) in looks.iter().enumerate() {
                        for (other, their) in &looks[i + 1..] {
                            assert_ne!(
                                marks, their,
                                "{tier:?} size {size} offset {dx} nod {nod}: {name} eyes read as {other} eyes"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn an_open_eye_keeps_its_glint_for_the_creatures() {
    use super::super::pen::{Eye, Pen};
    let _home = HomeSandbox::new();
    let glint = |tier: theme::Tier, look: Eye, width: i32| -> BTreeSet<(i32, i32)> {
        let _tier = TierSandbox::new(tier);
        let white = scene::WHITE.color();
        let buf = shown(10, 10, |canvas| {
            let unit = f64::from(width);
            let mut pen = Pen::stand(canvas, Spot { x: 21, y: 20 }, (4.0, 4.0), (unit, unit));
            pen.eye((0.0, 0.0), (1.0, 1.0), look);
        });
        let mut spots = BTreeSet::new();
        for y in 0..20u16 {
            for x in 0..20u16 {
                if pixel(&buf, x, y) == white {
                    spots.insert((i32::from(x), i32::from(y)));
                }
            }
        }
        spots
    };
    for tier in [theme::Tier::Full, theme::Tier::Compatible] {
        assert_eq!(
            glint(tier, Eye::Open, 3),
            BTreeSet::from([(17, 8)]),
            "{tier:?}: an open eye keeps its glint"
        );
        for look in [Eye::Shut, Eye::Glad] {
            assert!(
                glint(tier, look, 3).is_empty(),
                "{tier:?} {look:?}: no glint"
            );
        }
        assert!(
            glint(tier, Eye::Open, 2).is_empty(),
            "{tier:?}: a two-pixel eye has no glint"
        );
    }
}

#[test]
fn it_stands_on_its_spot_whole_at_every_size() {
    for size in 1..=8 {
        let spot = Spot {
            x: 12 * size,
            y: 8 * size,
        };
        let (cols, rows) = (12 * size, 5 * size);
        let scene = shown(
            cols.try_into().expect("cols"),
            rows.try_into().expect("rows"),
            |canvas| draw(canvas, spot, size, Pose::Walking, 0, false),
        );
        let drawn = pixels(&scene);
        let ((left, top), (right, under)) = body(spot, size);
        assert_eq!((right - left, under - top), (13 * size, 4 * size));
        let ys = drawn.iter().map(|(_, y, _)| i32::from(*y));
        let xs = drawn.iter().map(|(x, ..)| i32::from(*x));
        assert_eq!((ys.clone().min(), ys.max()), (Some(top), Some(spot.y - 1)));
        // An arm of two blocks to each side of the body.
        assert_eq!(
            (xs.clone().min(), xs.max()),
            (Some(left - 2 * size), Some(right + 2 * size - 1)),
            "size {size}"
        );
        let (x, y) = heart(spot, size);
        assert!((left..right).contains(&x) && (top..under).contains(&y));
    }
}

#[test]
fn open_eyes_blink_now_and_then_and_a_walk_lifts_its_feet_in_turn() {
    let spot = Spot { x: 40, y: 24 };
    let at = |pose: Pose, beat: u64| {
        pixels(&shown(40, 14, |canvas| {
            draw(canvas, spot, 3, pose, beat, false);
        }))
    };
    assert_eq!(at(Pose::Typing, 0), at(Pose::Typing, 4_139), "eyes open");
    let shut = at(Pose::Typing, 4_140);
    assert_ne!(at(Pose::Typing, 0), shut);
    assert_eq!(shut, at(Pose::Typing, 4_299));
    assert_eq!(at(Pose::Typing, 0), at(Pose::Typing, 4_300), "open again");

    let walk = [0, 160, 320, 480, 640].map(|beat| at(Pose::Walking, beat));
    assert_ne!(walk[0], walk[1]);
    assert_eq!(walk[0], walk[2], "both feet down between two steps");
    assert_ne!(walk[1], walk[3], "left, then right");
    assert_eq!(walk[0], walk[4]);
}

/// The turn as the header's sprite makes it, at a pixel to a block: `#` the
/// mascot, `o` an eye. Its first two views keep the smile, which takes more
/// than a block.
#[test]
fn its_turn_slides_the_eyes_out_of_view_one_by_one_and_ends_on_its_back() {
    let skin = scene::DAWN[1];
    let picture_at = |ms: u64| -> Vec<String> {
        let scene = shown(9, 3, |canvas| {
            turn_away(canvas, Spot { x: 9, y: 5 }, 1, ms, skin);
        });
        let mark = |x, y| match pixel(&scene, x, y) {
            sky if sky == scene::DAY[0].color() => '.',
            ink if ink == scene::INK.color() => 'o',
            _ => '#',
        };
        // The sprite's left arm starts on its second pixel column.
        (0..5)
            .map(|y| (1..18).map(|x| mark(x, y)).collect())
            .collect()
    };
    let picture = |nth: u64| picture_at(nth * 90);
    let views = [
        [
            "...###########...",
            "...###o#####o#...",
            "..#############..",
            "...###########...",
            "...#.#.....#.#...",
        ],
        [
            "....#########....",
            "....####o##o#....",
            "....#########....",
            "....#########....",
            "....#.#...#.#....",
        ],
        [
            ".....#######.....",
            ".....#####o#.....",
            ".....#######.....",
            ".....#######.....",
            ".....#.....#.....",
        ],
        [
            "......#####......",
            "......#####......",
            "......#####......",
            "......#####......",
            "......#...#......",
        ],
        [
            ".....#######.....",
            ".....#######.....",
            ".....#######.....",
            ".....#######.....",
            ".....#.....#.....",
        ],
        [
            "....#########....",
            "....#########....",
            "....#########....",
            "....#########....",
            "....#.#...#.#....",
        ],
        [
            "...###########...",
            "...###########...",
            "..#############..",
            "...###########...",
            "...#.#.....#.#...",
        ],
        [
            "..#############..",
            "..#############..",
            "#################",
            "..#############..",
            "..#.#.......#.#..",
        ],
    ];
    for (nth, view) in (2..).zip(views) {
        assert_eq!(picture(nth), view, "view {nth}");
    }
    // Each view holds for its 90 ms.
    assert_eq!(picture(2), picture_at(2 * 90 + 89), "a view's last moment");
}

#[test]
fn once_turned_it_breathes_a_row_down_and_up_and_its_feet_stay() {
    let skin = scene::DAWN[1];
    for size in [2, 3, 6] {
        // Its feet on whole cells where they are two pixels wide.
        let spot = Spot {
            x: 11 * size + size % 4 / 2,
            y: 8 * size,
        };
        let (cols, rows) = (12 * size, 5 * size);
        let at = |ms: u64| {
            pixels(&shown(
                cols.try_into().expect("cols"),
                rows.try_into().expect("rows"),
                |canvas| turn_away(canvas, spot, size, ms, skin),
            ))
        };
        let extent = |look: &[(u16, u16, Color)]| {
            let rows = look.iter().map(|(_, y, _)| i32::from(*y));
            (rows.clone().min(), rows.max())
        };
        // Its feet: the rows under the body, whichever way it breathes.
        let feet = |look: &[(u16, u16, Color)]| -> Vec<(u16, u16, Color)> {
            let under = |y: u16| i32::from(y) > spot.y - size;
            look.iter().filter(|(_, y, _)| under(*y)).copied().collect()
        };
        // The turn ends at 810 ms on the breath's upper half.
        let up = at(810);
        let down = at(2_010);
        assert_eq!(at(809).len(), at(720).len(), "the last view of the turn");
        for (ms, want) in [
            (2_009, &up),
            (3_209, &down),
            (3_210, &up),
            (810 + 2_400 * 1_000, &up),
            (2_010 + 2_400 * 1_000, &down),
        ] {
            assert_eq!(at(ms), *want, "size {size}, {ms} ms");
        }
        assert_eq!(extent(&up), (Some(spot.y - 5 * size), Some(spot.y - 1)));
        assert_eq!(
            extent(&down),
            (Some(spot.y - 5 * size + 1), Some(spot.y - 1)),
            "size {size}"
        );
        assert_eq!(feet(&up), feet(&down), "size {size}");
    }
}

#[test]
fn a_nod_lowers_the_head_one_row_and_leaves_the_feet() {
    let spot = Spot { x: 40, y: 24 };
    let at = |nod: bool| {
        pixels(&shown(40, 14, |canvas| {
            draw(canvas, spot, 3, Pose::Walking, 0, nod);
        }))
    };
    let top = |look: &[(u16, u16, Color)]| look.iter().map(|(_, y, _)| *y).min();
    let feet = |look: &[(u16, u16, Color)]| -> Vec<(u16, u16, Color)> {
        look.iter().filter(|(_, y, _)| *y >= 21).copied().collect()
    };
    let (still, nod) = (at(false), at(true));
    assert_eq!((top(&still), top(&nod)), (Some(9), Some(10)));
    assert_eq!(feet(&still), feet(&nod));
}

#[test]
fn the_voice_fans_three_strokes_off_the_face_and_mirrors_on_its_other_side() {
    let spot = Spot { x: 60, y: 24 };
    let strokes = |side: Side, open: f64| -> BTreeSet<(i32, i32)> {
        pixels(&shown(60, 14, |canvas| {
            voice(canvas, spot, 3, side, open);
        }))
        .into_iter()
        .map(|(x, y, _)| (x.into(), y.into()))
        .collect()
    };
    let ((left, _), (right, _)) = body(spot, 3);
    let west = strokes(Side::Left, 1.0);
    // Three steps of three blocks, a block two pixels wide; the middle stroke
    // runs straight.
    assert_eq!(west.len(), 3 * 3 * 2);
    assert!(west.iter().all(|(x, _)| *x < left), "clear of the body");
    let rows: BTreeSet<i32> = west.iter().map(|(_, y)| *y).collect();
    assert_eq!(rows.len(), 7, "up, straight and down");
    let mirrored: BTreeSet<(i32, i32)> = strokes(Side::Right, 1.0)
        .into_iter()
        .map(|(x, y)| (left + right - 1 - x, y))
        .collect();
    assert_eq!(mirrored, west);
    assert!(strokes(Side::Left, 0.0).is_empty(), "silent");
    let part = strokes(Side::Left, 0.4);
    assert!(part.len() < west.len() && part.is_subset(&west));
}
