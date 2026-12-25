//! The cast: a silhouette to each family, three looks to each creature, a
//! tint to each guest.

use std::collections::BTreeSet;

use super::super::canvas::Canvas;
use super::super::pen::Spot;
use super::{Mood, draw};
use crate::tui::theme::{Paint, scene};
use crate::tui::wrapped::Family;

const FAMILIES: [Family; 7] = [
    Family::Claude,
    Family::Haiku,
    Family::DeepSeek,
    Family::Glm,
    Family::Qwen,
    Family::Gpt,
    Family::Guest(0),
];

const MOODS: [Mood; 3] = [Mood::Awake, Mood::Asleep, Mood::Glad];

/// The sizes a scene grows a creature to: 2 at the 80x24 floor, 16 on a
/// terminal of 640x171. A bigger terminal grows it on past these, unpinned.
const SIZES: std::ops::RangeInclusive<i32> = 2..=16;

/// The pixels `family` paints on a plain ground at `size`.
fn look(family: Family, mood: Mood, size: i32, beat: u64) -> Vec<(i32, i32, Paint)> {
    // Room for the widest creature and the tallest, its `z` included.
    let cells = u16::try_from(size).expect("a size");
    let mut canvas = Canvas::new(20 * cells, 12 * cells);
    let (w, h) = (canvas.width(), canvas.height());
    canvas.fill((0, 0), (w, h), scene::DAY[0]);
    let spot = Spot {
        x: 20 * size,
        y: 22 * size,
    };
    draw(&mut canvas, spot, size, family, mood, beat);
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| (x, y, canvas.painted(x, y)))
        .filter(|(.., paint)| *paint != scene::DAY[0])
        .collect()
}

/// Which pixels a creature stands on, whatever its colours.
fn silhouette(family: Family, mood: Mood, size: i32) -> BTreeSet<(i32, i32)> {
    look(family, mood, size, 0)
        .into_iter()
        .map(|(x, y, _)| (x, y))
        .collect()
}

#[test]
fn every_family_has_a_silhouette_of_its_own_in_every_mood() {
    for size in [2, 3, 6] {
        for mood in MOODS {
            for (i, a) in FAMILIES.iter().enumerate() {
                let one = silhouette(*a, mood, size);
                assert!(!one.is_empty());
                for b in &FAMILIES[i + 1..] {
                    let other = silhouette(*b, mood, size);
                    let apart = one.symmetric_difference(&other).count();
                    // A quarter of the smaller one at the least.
                    let least = one.len().min(other.len()) / 4;
                    assert!(
                        apart >= least,
                        "{a:?} and {b:?} at {size}, {mood:?}: {apart}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_creature_looks_different_awake_asleep_and_glad() {
    for size in SIZES {
        for family in FAMILIES {
            let [awake, asleep, glad] = MOODS.map(|mood| look(family, mood, size, 0));
            assert_ne!(awake, asleep, "{family:?} at {size}");
            assert_ne!(awake, glad, "{family:?} at {size}");
            assert_ne!(asleep, glad, "{family:?} at {size}");
        }
    }
}

/// The eyes alone, at each of [`SIZES`]: a glad look never draws them as the
/// flat bar of a sleeper's.
#[test]
fn a_glad_creatures_eyes_never_read_as_a_sleepers() {
    // The eyes are the only ink a creature draws in the scene's ink black.
    let eyes = |family: Family, mood: Mood, size: i32| -> BTreeSet<(i32, i32)> {
        look(family, mood, size, 0)
            .into_iter()
            .filter(|(.., paint)| *paint == scene::INK)
            .map(|(x, y, _)| (x, y))
            .collect()
    };
    for size in SIZES {
        for family in FAMILIES.into_iter().filter(|f| *f != Family::Claude) {
            let (glad, asleep) = (
                eyes(family, Mood::Glad, size),
                eyes(family, Mood::Asleep, size),
            );
            assert!(!glad.is_empty(), "{family:?} at {size} has no eyes");
            assert_ne!(glad, asleep, "{family:?} at {size}: glad reads as asleep");
        }
    }
}

#[test]
fn guests_share_a_shape_and_wear_a_tint_each() {
    let tints: BTreeSet<String> = (0..6)
        .map(|i| format!("{:?}", scene::family(Family::Guest(i)).color()))
        .collect();
    assert_eq!(tints.len(), 6);
    assert_eq!(
        silhouette(Family::Guest(0), Mood::Awake, 3),
        silhouette(Family::Guest(4), Mood::Awake, 3)
    );
    assert_ne!(
        look(Family::Guest(0), Mood::Awake, 3, 0),
        look(Family::Guest(4), Mood::Awake, 3, 0)
    );
    // Past the last tint the first comes round again.
    assert_eq!(
        scene::family(Family::Guest(0)),
        scene::family(Family::Guest(6))
    );
}

#[test]
fn an_awake_creature_blinks_and_a_sleeper_never_opens_its_eyes() {
    for family in FAMILIES.into_iter().filter(|f| *f != Family::Claude) {
        let awake = look(family, Mood::Awake, 3, 0);
        assert_ne!(awake, look(family, Mood::Awake, 3, 4_940), "{family:?}");
        // Its `z` climbs, and that is all that moves.
        let asleep = |beat| look(family, Mood::Asleep, 3, beat);
        assert_eq!(asleep(0), asleep(399), "{family:?}");
        assert_ne!(asleep(0), asleep(400), "{family:?}");
        assert_eq!(asleep(0), asleep(4_800), "{family:?}: back at the bottom");
    }
}
