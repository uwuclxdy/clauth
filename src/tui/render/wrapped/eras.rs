//! Card 6 (the eras): a house cut open on the right, one floor to an era, top
//! floor first. A Claude era's floor holds Clawd, a DeepSeek one the whale,
//! any other model's a screen in its colour carrying its era name; each names
//! its months and its model, or its line when several of its models ran there.
//! Clawd tells it from the street, where the model that got one day leaves its
//! badge when the year had one.

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery, Era, FLOORS, Family, Word, floors};
use super::canvas::{Canvas, PX};
use super::cast::{self, Mood};
use super::letters::{Ink, Size};
use super::mascot::{self, Pose, Side};
use super::pen::Spot;
use super::props;
use super::speech::{Align, Room, Speech};
use super::stage::Stage;

/// How long a floor takes to light up as its era moves in.
const MOVE_IN_MS: u64 = 420;

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// What the windows look out on, floor after floor.
const PANES: [[Paint; 2]; FLOORS] = [
    scene::LAPSE_MORNING,
    scene::LAPSE_NOON,
    scene::LAPSE_SUNSET,
    scene::NIGHT,
];

/// Who lives on an era's floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tenant {
    Clawd,
    Whale,
    /// No creature: a badge in the model's colour.
    Badge,
}

pub(super) fn tenant(creature: Family) -> Tenant {
    match creature {
        Family::Claude | Family::Haiku => Tenant::Clawd,
        Family::DeepSeek => Tenant::Whale,
        Family::Glm | Family::Qwen | Family::Gpt | Family::Guest(_) => Tenant::Badge,
    }
}

/// `jan - mar` for an era's months, `may` for one month.
pub(super) fn months_label(months: &[u32]) -> String {
    let name = |month: &u32| {
        let at = usize::try_from(month.checked_sub(1)?).ok()?;
        MONTHS.get(at).copied()
    };
    match (months.first().and_then(name), months.last().and_then(name)) {
        (Some(first), Some(last)) if first != last => format!("{first} - {last}"),
        (Some(only), _) => only.to_owned(),
        _ => String::new(),
    }
}

/// Where the scene's parts stand, in pixels.
struct Set {
    size: i32,
    grown: i32,
    width: i32,
    height: i32,
    /// The first column of the house.
    split_col: i32,
    /// The house's walls and roof.
    left: i32,
    right: i32,
    top: i32,
    /// The street's first pixel row: the house stands on it.
    street_y: i32,
    narrator: Spot,
    narrator_size: i32,
}

impl Set {
    fn of(stage: &Stage, guest: bool) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let (width, height) = (stage.cols * PX, stage.rows * PX);
        // Two lines of small letters need eighteen pixels below the curb.
        let (narrator_size, depth) = if guest && size >= 3 {
            (size - 1, (5 * size + 2 * grown).max(20))
        } else {
            (size, 5 * size + 2 * grown)
        };
        let street_y = (height - depth).max(height / 2) / PX * PX;
        // The sentence gets a little under half the stage: five lines of the
        // smaller letters hold three eras' worth of it at 120 columns.
        let split_col = (stage.cols * 47 / 100).max(30).min(stage.cols - 20);
        Self {
            size,
            grown,
            width,
            height,
            split_col,
            left: split_col * PX,
            right: width - 2 * PX,
            top: PX,
            street_y,
            narrator_size,
            narrator: Spot {
                x: PX + 9 * narrator_size,
                y: height - grown,
            },
        }
    }

    /// The first sentence: left of the house, over the street.
    fn room(&self) -> Room {
        Room {
            col: 2,
            row: 0,
            cols: (self.split_col - 4).max(10),
            rows: (self.street_y / PX).max(2),
        }
    }

    /// The first column right of the narrator.
    fn past_narrator(&self) -> i32 {
        (self.narrator.x + 9 * self.narrator_size) / PX + 2
    }

    /// The pixels the one-day guest's badge takes, at the street's right end.
    fn guest(&self) -> ((i32, i32), (i32, i32)) {
        let (wide, tall) = (6 * self.size, 3 * self.size);
        let right = self.width - 3 * PX;
        let foot = self.height - self.grown;
        ((right - wide, foot - tall), (right, foot))
    }

    /// The guest's sentence: in the street, between the narrator and the
    /// guest's badge.
    fn street_room(&self) -> Room {
        let col = self.past_narrator();
        let ((badge, _), _) = self.guest();
        let row = self.street_y / PX + 1;
        Room {
            col,
            row,
            cols: (badge / PX - 1 - col).max(10),
            rows: (self.height / PX - row).max(1),
        }
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Eras(eras) = card else {
        return None;
    };
    let (first, rest) = eras.lines.split_first()?;
    let set = Set::of(stage, !rest.is_empty());
    let hide = stage.hide_folders;
    let mut said = Speech::fit(std::slice::from_ref(first), hide, set.room(), Align::Left)?;
    let starts = clause_starts(&first.words(hide));
    if starts.len() == eras.eras.len() && starts.len() > 1 {
        said.align_floors(&starts, set.room());
    }
    let guest_said = match rest {
        [] => None,
        rest => Some(Speech::fit(rest, hide, set.street_room(), Align::Left)?),
    };
    let housed = floors(&eras.eras);
    // A name too long for its floor: the plain form holds it whole.
    let widest = (set.right - set.left) / PX - 4;
    if housed
        .iter()
        .any(|era| props::cells(&props::text(&era.model, scene::MOONLIT)) > widest)
    {
        return None;
    }
    let end_ms = card.motion_ms(hide);
    let delivery = card.delivery(hide);

    sky(stage, &set, &said);
    let cues = delivery.starts.first().map_or(&[][..], Vec::as_slice);
    let arrivals = arrivals(&starts, cues, housed.len());
    house(stage, &set, &housed, &arrivals, end_ms);
    street(&mut stage.canvas, &set);
    stage.canvas.vignette(0.26);

    let speaking = delivery.speaking(stage.now.t);
    let pose = if stage.now.t < delivery.end {
        Pose::Speaking
    } else {
        Pose::Hosting
    };
    let nod = speaking.is_some_and(|since| since < 90);
    mascot::draw(
        &mut stage.canvas,
        set.narrator,
        set.narrator_size,
        pose,
        stage.now.beat,
        nod,
    );
    if set.narrator_size >= 3 && speaking.is_some() {
        mascot::voice(
            &mut stage.canvas,
            set.narrator,
            set.narrator_size,
            Side::Right,
            1.0,
        );
    }

    said.draw(&mut stage.canvas, &delivery, stage.now.t);
    if let Some(guest_said) = guest_said {
        let starts = delivery.starts.get(1).cloned().unwrap_or_default();
        let arrives = starts.first().copied().unwrap_or(delivery.end);
        let came = stage.eased(arrives, MOVE_IN_MS);
        if came > 0.0
            && let Some(fling) = eras.fling.as_ref()
        {
            guest_badge(&mut stage.canvas, &set, scene::family(fling.creature), came);
        }
        let its_own = Delivery {
            starts: vec![starts],
            end: delivery.end,
        };
        guest_said.draw(&mut stage.canvas, &its_own, stage.now.t);
    }
    Some(mascot::heart(set.narrator, set.narrator_size))
}

/// The word index where each clause of `words` starts: the first word and
/// the one after each full stop.
pub(super) fn clause_starts(words: &[Word]) -> Vec<usize> {
    std::iter::once(0)
        .chain(words.iter().enumerate().filter_map(|(nth, word)| {
            (nth + 1 < words.len() && word.text().ends_with('.')).then_some(nth + 1)
        }))
        .collect()
}

/// When each floor's era arrives: the cue word opening its clause, when the
/// sentence has one clause per floor; empty when they do not line up.
pub(super) fn arrivals(starts: &[usize], cues: &[u64], floors: usize) -> Vec<u64> {
    if starts.len() == floors {
        starts
            .iter()
            .filter_map(|&at| cues.get(at).copied())
            .collect()
    } else {
        Vec::new()
    }
}

/// The night left of the house, a few stars where no word stands.
fn sky(stage: &mut Stage, set: &Set, said: &Speech) {
    let [top, low] = scene::DUSK;
    let depth = f64::from(set.street_y.max(1));
    stage.canvas.backdrop(0, set.street_y, |_, middle| {
        top.mix(low, 0.7 * middle / depth)
    });
    let beat = stage.now.beat;
    for star in 0..22u32 {
        let x = (props::scatter(star) * f64::from(set.left - 4)) as i32 + 2;
        let y = (props::scatter(star + 97) * f64::from(set.street_y - 4)) as i32 + 1;
        if said.covers((x - 1, y - 1), (x + 2, y + 2)) {
            continue;
        }
        let twinkle = if beat == 0 {
            0.6
        } else {
            let phase = beat as f64 / 900.0 + f64::from(star);
            0.25f64.mul_add(phase.sin(), 0.55)
        };
        stage.canvas.blend(x, y, scene::STAR, twinkle);
    }
}

/// The house: its roof, its walls, and a floor to each era, each lighting up
/// in its turn.
fn house(stage: &mut Stage, set: &Set, housed: &[&Era], arrivals: &[u64], end_ms: u64) {
    let grown = set.grown;
    let roof = 2 * grown;
    stage.canvas.fill(
        (set.left, set.top + roof),
        (set.right, set.street_y),
        scene::HOUSE_BEAM,
    );
    stage.canvas.fill(
        (set.left - grown, set.top),
        (set.right + grown, set.top + roof),
        scene::HOUSE_BEAM.shaded(0.3),
    );
    let floors = i32::try_from(housed.len()).unwrap_or(1).max(1);
    let inside = set.top + roof;
    let each = (set.street_y - inside) / floors;
    let step = end_ms.saturating_sub(700) / u64::try_from(floors).unwrap_or(1);
    for (nth, era) in (0..).zip(housed) {
        let top = inside + nth * each;
        let start = arrivals
            .get(nth as usize)
            .copied()
            .unwrap_or_else(|| 150 + u64::try_from(nth).unwrap_or(0) * step);
        floor(stage, set, era, nth, (top, top + each - grown), start);
    }
}

/// One era's floor from pixel row `top` up to `foot`.
fn floor(stage: &mut Stage, set: &Set, era: &Era, nth: i32, (top, foot): (i32, i32), start: u64) {
    let lit = stage.eased(start, MOVE_IN_MS);
    let beat = stage.now.beat;
    let canvas = &mut stage.canvas;
    let (left, right) = (set.left + set.grown, set.right - set.grown);
    let tall = (foot - top).max(1);
    let who = tenant(era.creature);
    let [high, low] = match who {
        Tenant::Clawd => scene::APT_WALL,
        Tenant::Whale => scene::FLOOR_WATER,
        Tenant::Badge => scene::FLOOR_PLAIN,
    };
    let pane = (2 * tall).clamp(6, 16 * set.grown);
    let from = left + pane / 2;
    for x in left..right {
        let distance = f64::from((x - from).abs()) / f64::from(right - left);
        let stripe = if (x / (3 * set.grown)) % 2 == 0 {
            0.04
        } else {
            0.0
        };
        for y in top..foot {
            let depth = f64::from(y - top) / f64::from(tall);
            let shade = depth
                .mul_add(0.14, distance.mul_add(0.74, stripe))
                .min(0.73);
            let wall = high.mix(low, depth).mix(scene::ROOM, shade);
            canvas.blend(x, y, scene::FLOOR_UNLIT.mix(wall, lit), 1.0);
        }
    }
    let base = scene::HOUSE_BEAM.shaded(0.35);
    canvas.fill((left, foot - 1), (right, foot), base);
    if lit < 0.35 {
        return;
    }

    let frame = (
        (left + 2 * set.grown, top + 1),
        (left + 2 * set.grown + pane, foot - 1),
    );
    window(canvas, frame, usize::try_from(nth).unwrap_or(0));

    let size = (tall / 5).clamp(1, set.size);
    let travel = (f64::from(9 * size) * (1.0 - lit)).round() as i32;
    let spot = Spot {
        x: left + (right - left) * 42 / 100 - travel,
        y: foot,
    };
    match who {
        Tenant::Clawd => {
            let x = spot.x + 8 * size;
            if nth == 0 {
                let desk = foot - size;
                let end = x + 4 * size;
                let screen = (x + 3 * size, desk);
                let top = desk - 3 * size;
                canvas.fill((spot.x - 8 * size, desk), (end, foot), scene::WOOD[2]);
                canvas.fill((x - 2 * size, top), screen, scene::SCREEN[1]);
                canvas.fill((x - size, top + 1), screen, scene::SCREEN_LIGHT);
                mascot::draw(canvas, spot, size, Pose::Typing, beat, false);
                canvas.fill((spot.x - 6 * size, desk), (end, desk + 1), scene::WOOD[0]);
            } else {
                let handle = foot - 3 * size;
                let edge = x + 3 * size;
                canvas.fill((x, handle - size), (edge, handle), scene::INK);
                canvas.fill((x - size, handle), (x + 4 * size, foot), scene::WOOD[1]);
                canvas.fill((x, handle), (x + size, foot), scene::BRASS[0]);
                canvas.fill((edge - size, handle), (edge, foot), scene::BRASS[0]);
                let step = if travel > 0 { beat } else { 0 };
                mascot::draw(canvas, spot, size, Pose::Walking, step, false);
            }
        }
        Tenant::Whale => {
            cast::draw(canvas, spot, size, Family::DeepSeek, Mood::Awake, beat);
            // Its tub: a pale rim across it, the bath under that.
            let (half, rim) = (9 * size, (size / 2).max(1));
            canvas.fill(
                (spot.x - half, foot - size),
                (spot.x + half, foot - size + rim),
                scene::PILLOW,
            );
            canvas.fill(
                (spot.x - half + size, foot - size + rim),
                (spot.x + half - size, foot),
                scene::PILLOW.shaded(0.22),
            );
        }
        Tenant::Badge => badge(canvas, spot, size, scene::family(era.creature), &era.name),
    }

    let end = right / PX - 2;
    let rows = (top + PX - 1) / PX..foot / PX;
    let months = months_label(&era.months);
    let place = |canvas: &mut Canvas, row: i32, words: &str, paint: Paint| {
        let col = (end + 1 - props::cells(&props::text(words, paint))).max(0);
        canvas.words(col, row, &[(words.to_owned(), paint)], lit);
    };
    if rows.len() >= 2 {
        let middle = i32::midpoint(rows.start, rows.end);
        place(canvas, middle - 1, &months, scene::CREAM);
        place(canvas, middle, &era.model, scene::MOONLIT);
    } else {
        let row = rows.start.min(foot / PX);
        let both = format!("{months}  {}", era.model);
        place(canvas, row, &both, scene::CREAM);
    }
}

/// A framed window between two corners, looking out on its floor's sky.
fn window(canvas: &mut Canvas, ((x0, y0), (x1, y1)): ((i32, i32), (i32, i32)), nth: usize) {
    if y1 - y0 < 3 || x1 - x0 < 4 {
        return;
    }
    canvas.fill((x0, y0), (x1, y1), scene::WINDOW_FRAME);
    let [high, low] = PANES[nth % PANES.len()];
    let tall = (y1 - y0 - 2).max(1);
    for y in y0 + 1..y1 - 1 {
        let depth = f64::from(y - y0 - 1) / f64::from(tall);
        canvas.fill((x0 + 1, y), (x1 - 1, y + 1), high.mix(low, depth));
    }
    let middle = i32::midpoint(x0, x1);
    match nth {
        0 => {
            for x in x0 + 1..x1 - 1 {
                let y = y0 + 1 + (x * 7).rem_euclid(tall);
                canvas.blend(x, y, scene::WHITE, 0.82);
            }
        }
        1 => {
            let y = i32::midpoint(y0, y1);
            let r = (tall / 3).max(1);
            canvas.fill((middle - 2 * r, y - r), (middle + 2 * r, y + r), scene::SUN);
        }
        _ => {
            for x in (x0 + 1..x1 - 1).step_by(3) {
                let y = y0 + 1 + (x * 5).rem_euclid(tall);
                canvas.fill((x, y), (x + 1, y1 - 1), scene::HOUSE_BEAM);
                canvas.blend(x, y, scene::LAMP, 0.95);
            }
        }
    }
    canvas.fill((middle, y0), (middle + 1, y1), scene::WINDOW_FRAME);
}

/// A model without a creature: a plain plate in its colour, on a foot, its
/// screen carrying the model's era name in the largest letters that hold it
/// whole, dark on light; a name too long for the screen leaves it bare.
fn badge(canvas: &mut Canvas, spot: Spot, size: i32, tint: Paint, name: &str) {
    let (wide, tall) = (9 * size, 4 * size);
    let (x0, y1) = (spot.x - wide / 2, spot.y - size);
    let thick = ((size + 1) / 2).max(1);
    props::plate(
        canvas,
        (x0, y1 - tall),
        (x0 + wide, y1),
        thick,
        tint,
        tint.mix(scene::WHITE, 0.45),
    );
    canvas.fill(
        (spot.x - size, y1),
        (spot.x + size, spot.y),
        tint.shaded(0.45),
    );
    let screen = (
        (x0 + thick, y1 - tall + thick),
        (x0 + wide - thick, y1 - thick),
    );
    let (screen_w, screen_h) = (screen.1.0 - screen.0.0, screen.1.1 - screen.0.1);
    let Some((letters, wide)) = screen_letters(name, (screen_w, screen_h)) else {
        return;
    };
    let x = screen.0.0 + (screen_w - wide) / 2;
    let y = screen.0.1 + (screen_h - letters_height(letters)) / 2;
    props::letter(
        canvas,
        (x, y),
        name,
        letters,
        Ink {
            paint: scene::INK,
            alpha: 1.0,
            shadow: false,
        },
    );
}

/// Pixel rows a face's glyphs occupy from their capitals' tops: its height
/// without the spare row large line spacing keeps under them.
fn letters_height(size: Size) -> i32 {
    size.cap() + size.tail() - size.scale()
}

/// The largest letters `name` fits a screen `width` wide and `height` tall at
/// whole, and the pixel columns it spans there; `None` when no face fits.
fn screen_letters(name: &str, (width, height): (i32, i32)) -> Option<(Size, i32)> {
    Size::ALL
        .into_iter()
        .chain([Size::Caption])
        .filter(|size| letters_height(*size) <= height)
        .find_map(|size| {
            props::lettered(name, size)
                .filter(|wide| *wide <= width)
                .map(|wide| (size, wide))
        })
}

/// The street the house stands on, the narrator's ground.
fn street(canvas: &mut Canvas, set: &Set) {
    let [high, low] = scene::STREET;
    let deep = f64::from((set.height - set.street_y).max(1));
    let from = f64::from(set.street_y);
    canvas.backdrop(set.street_y, set.height, |_, middle| {
        high.mix(low, ((middle - from) / deep).clamp(0.0, 1.0))
    });
    canvas.fill(
        (0, set.street_y),
        (set.width, set.street_y + 1),
        scene::STREET_EDGE,
    );
}

/// The one-day guest: a badge in its model's colour with a heart over it,
/// `came` of the way in.
fn guest_badge(canvas: &mut Canvas, set: &Set, tint: Paint, came: f64) {
    let ((x0, y0), (x1, y1)) = set.guest();
    let thick = ((set.size + 1) / 2).max(1);
    canvas.veil((x0, y0), (x1, y1), tint.mix(scene::WHITE, 0.45), came);
    canvas.veil(
        (x0 + thick, y0 + thick),
        (x1 - thick, y1 - thick),
        tint,
        came,
    );
    let (heart, block) = (i32::midpoint(x0, x1), set.grown);
    let top = y0 - 4 * block;
    for (dx, dy, wide) in [(-2, 0, 2), (1, 0, 2), (-2, 1, 5), (-1, 2, 3), (0, 3, 1)] {
        canvas.veil(
            (heart + dx * block, top + dy * block),
            (heart + (dx + wide) * block, top + (dy + 1) * block),
            scene::PINK,
            came,
        );
    }
}
