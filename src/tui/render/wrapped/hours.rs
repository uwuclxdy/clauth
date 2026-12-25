//! Card 3 (Hours): city skyline and apartment building with Clawd lit at his
//! desk in the bright top window. Three sky/city moods follow `top_hour`:
//! night (22..=4), dawn (5..=8), and day (9..=21).

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery};
use super::canvas::{Canvas, PX};
use super::letters::{self, Ink, Size};
use super::mascot::{self, Pose};
use super::pen::Spot;
use super::speech::{self, Note, Room, Speech};
use super::stage::Stage;

/// How long the top apartment lamp takes to switch on.
const LIGHT_MS: u64 = 280;
/// How long Clawd stays startled after the light catches him.
const STARTLE_MS: u64 = 520;

/// Time-of-day mood derived strictly from `Hours::top_hour`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mood {
    Night,
    Dawn,
    Day,
}

impl Mood {
    fn of(top_hour: u32) -> Self {
        match top_hour {
            22..=23 | 0..=4 => Self::Night,
            5..=8 => Self::Dawn,
            _ => Self::Day,
        }
    }

    fn sky(self) -> [Paint; 2] {
        match self {
            Self::Night => scene::NIGHT,
            Self::Dawn => scene::DAWN,
            Self::Day => scene::DAY,
        }
    }

    fn city(self) -> [Paint; 2] {
        match self {
            Self::Night => scene::CITY_NIGHT,
            Self::Dawn => scene::CITY_DAWN,
            Self::Day => scene::CITY_DAY,
        }
    }

    fn building(self) -> [Paint; 2] {
        match self {
            Self::Night => scene::BLDG_NIGHT,
            Self::Dawn => scene::BLDG_DAWN,
            Self::Day => scene::BLDG_DAY,
        }
    }

    fn stars(self) -> f64 {
        match self {
            Self::Night => 0.65,
            Self::Dawn => 0.30,
            Self::Day => 0.0,
        }
    }

    fn sleepers(self) -> bool {
        matches!(self, Self::Night | Self::Dawn)
    }
}

fn scatter(seed: u32) -> f64 {
    let h = seed.wrapping_mul(0x9E37_79B1);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    f64::from((h ^ (h >> 15)) >> 8) / f64::from(1u32 << 24)
}

/// Geometry of the apartment and city scene, in pixels.
struct Set {
    size: i32,
    grown: i32,
    /// Left column of the tall right-hand apartment building (in terminal cols).
    bldg_col: i32,
    /// Right-hand tall apartment building box.
    bldg: ((i32, i32), (i32, i32)),
    /// Top illuminated window inside the tall building.
    window: ((i32, i32), (i32, i32)),
    /// Top of the lower apartment wing running under the left sentences.
    wing_top: i32,
    /// Clawd's standing spot inside the top window.
    mascot: Spot,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let width = stage.cols * PX;
        let height = stage.rows * PX;

        // Right-hand tower sized to house Clawd comfortably at `stage.size`.
        let win_w = if size < 3 {
            (20 * size).min(width * 34 / 100).max(36)
        } else {
            (22 * size).min(width * 38 / 100).max(40)
        };
        let wall_pad = if size < 3 { 2 } else { (4 * grown).max(3) };
        let bldg_w = (win_w + 2 * wall_pad).min(width * 42 / 100);
        let bldg_right = width - 2 * PX;
        let bldg_left = ((bldg_right - bldg_w) / PX * PX).max(width / 2);
        let bldg_col = bldg_left / PX;

        let bldg_top = (height * 14 / 100).clamp(4, 14);
        let win_x0 = bldg_left + wall_pad;
        let win_x1 = bldg_right - wall_pad;
        let win_y0 = bldg_top + (3 * grown).max(3);
        let win_h = (8 * size + 2).min(height * 46 / 100).max(14);
        let win_y1 = (win_y0 + win_h).min(height - 10);

        let wing_h = if size < 3 {
            (height * 19 / 100).clamp(8, 12)
        } else {
            (height * 28 / 100).clamp(12, 22)
        };
        let wing_top = (height - wing_h) / PX * PX;

        let desk_y = win_y1 - (2 * grown).max(2);
        let odd = i32::from(matches!(size % 4, 2 | 3));
        let mascot_x = (i32::midpoint(win_x0, win_x1) / PX * PX) + odd;

        Self {
            size,
            grown,
            bldg_col,
            bldg: ((bldg_left, bldg_top), (bldg_right, height)),
            window: ((win_x0, win_y0), (win_x1, win_y1)),
            wing_top,
            mascot: Spot {
                x: mascot_x,
                y: desk_y,
            },
        }
    }

    fn text_cols(&self) -> i32 {
        (self.bldg_col - 3).max(16)
    }

    fn room(&self, small_rows: i32) -> Room {
        let total_rows = (self.wing_top / PX).max(6);
        let note = small_rows + i32::from(small_rows > 0);
        Room {
            col: 2,
            row: 0,
            cols: self.text_cols(),
            rows: (total_rows - note).max(4),
        }
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Hours(hours_card) = card else {
        return None;
    };
    let set = Set::of(stage);
    let hide = stage.hide_folders;
    let mood = Mood::of(hours_card.top_hour);
    let text_cols_u16 = u16::try_from(set.text_cols()).unwrap_or(16);
    let small_lines = if hours_card.small.is_empty() {
        Vec::new()
    } else {
        speech::notes(&hours_card.small, hide, text_cols_u16, false)
    };
    let small_rows = i32::try_from(small_lines.len()).unwrap_or(0);
    let speech = Speech::headline(&hours_card.lines, hide, set.room(small_rows))?;
    let delivery = Delivery::of(&hours_card.lines, hide);
    let end_ms = card.motion_ms(hide);

    // Light switches on when sentence 2 begins (in Night/Dawn); Day starts lit.
    let switch_at = delivery
        .starts
        .get(1)
        .and_then(|s| s.first().copied())
        .unwrap_or(end_ms / 2);
    let warm = if mood == Mood::Day {
        1.0
    } else {
        stage.eased(switch_at, LIGHT_MS)
    };

    draw_sky(stage, &set, mood, &speech);
    draw_skyline(stage, &set, mood);
    draw_apartment_building(stage, &set, mood, warm);
    draw_lower_windows(stage, &set, mood);
    draw_lights(stage, &set, mood, warm);
    stage.canvas.vignette(0.30);

    draw_top_window_interior(stage, &set, &delivery, mood, switch_at, warm);
    speech.draw(&mut stage.canvas, &delivery, stage.now.t);

    if !small_lines.is_empty()
        && let Some(since) = stage.now.t.checked_sub(delivery.small_start())
        && let Some(alpha) = speech::strength(&stage.canvas, since)
    {
        draw_small_lines(&mut stage.canvas, &set, &speech, &small_lines, alpha);
    }

    Some(mascot::heart(set.mascot, set.size))
}

/// Sky gradient, stars/moon (Night & Dawn) or soft clouds/sun (Day).
fn draw_sky(stage: &mut Stage, set: &Set, mood: Mood, speech: &Speech) {
    let [top, horizon] = mood.sky();
    let height = stage.canvas.height();
    let depth = f64::from(height.max(1));
    let cell_rows = usize::try_from((height + PX - 1) / PX).unwrap_or(0);
    let row_paints: Vec<Paint> = (0..cell_rows)
        .map(|r| {
            let middle = f64::from(i32::try_from(r).unwrap_or(0) * PX) + 1.0;
            let down = (middle / depth).clamp(0.0, 1.0);
            top.mix(horizon, down * 0.25f64.mul_add(down, 0.75))
        })
        .collect();
    stage.canvas.backdrop(0, height, |_, y| {
        let idx = usize::try_from((y as i32) / PX).unwrap_or(0);
        row_paints.get(idx).copied().unwrap_or(horizon)
    });

    if mood.stars() > 0.0 {
        let canvas = &mut stage.canvas;
        let width = canvas.width();
        let beat = stage.now.beat;
        let sky_h = set.wing_top.max(12);
        let count = u32::try_from(width * sky_h / 130).unwrap_or(0);
        for seed in 0..count {
            let x = (scatter(seed * 3) * f64::from(width)) as i32;
            let y = (scatter(seed * 3 + 1) * f64::from(sky_h) * 0.9) as i32;
            if x >= set.bldg.0.0 - 2 || speech.covers((x - 1, y - 1), (x + 2, y + 2)) {
                continue;
            }
            let phase = scatter(seed * 3 + 2);
            let wave = (beat as f64 / 1_400.0 + phase).fract();
            let twinkle = 0.6f64.mul_add(phase, 0.4) * (0.5 - (wave - 0.5).abs()).mul_add(0.6, 0.7);
            canvas.blend(x, y, scene::STAR, mood.stars() * twinkle);
        }
    }

    // Moon (Night) or rising/day sun glow (Dawn/Day) clear of speech & building.
    let canvas = &mut stage.canvas;
    let round = (4 * set.grown).max(3);
    let reach = (9 * set.grown).max(7);
    let candidates = [
        (set.bldg.0.0 - reach - 4 * set.grown, 7 * set.grown),
        (
            set.bldg.0.0 - reach - 4 * set.grown,
            set.wing_top - round - 4,
        ),
    ];
    let pad = 3 * set.grown;
    let spot = candidates.into_iter().find(|(cx, cy)| {
        !speech.covers(
            (cx - reach - pad, cy - round - pad),
            (cx + reach + pad, cy + round + pad),
        )
    });
    if let Some((cx, cy)) = spot {
        match mood {
            Mood::Night => {
                let r = f64::from(round);
                canvas.glow(
                    (f64::from(cx), f64::from(cy)),
                    r * 2.4,
                    scene::MOONLIGHT,
                    0.30,
                );
                for dy in -round..=round {
                    for dx in -reach..=reach {
                        let across = (f64::from(dx) + 0.5) * 0.45 / r;
                        let down = f64::from(dy) / r;
                        let bitten = (across + 0.5).hypot(down + 0.35) <= 0.84;
                        if across.hypot(down) <= 0.95 && !bitten {
                            canvas.blend(cx + dx, cy + dy, scene::MOON, 0.90);
                        }
                    }
                }
            }
            Mood::Dawn => {
                canvas.glow(
                    (f64::from(cx), f64::from(set.wing_top)),
                    f64::from(round) * 4.0,
                    scene::SUN,
                    0.35,
                );
            }
            Mood::Day => {
                let r = f64::from(round);
                canvas.glow((f64::from(cx), f64::from(cy)), r * 2.6, scene::SUN, 0.38);
                for dy in -round..=round {
                    for dx in -reach..=reach {
                        let across = (f64::from(dx) + 0.5) * 0.45 / r;
                        let down = f64::from(dy) / r;
                        if across.hypot(down) <= 0.90 {
                            canvas.blend(cx + dx, cy + dy, scene::SUN, 0.90);
                        }
                    }
                }
            }
        }
    }

    if mood == Mood::Day {
        let long = 16 * set.grown;
        let thick = 2 * set.grown;
        for (i, along) in [(1, 0.08), (2, 0.32), (3, 0.48)] {
            let x = (along * f64::from(set.bldg.0.0)) as i32;
            let y = (scatter(i * 7).mul_add(0.45, 0.15) * f64::from(set.wing_top)) as i32;
            if x + long >= set.bldg.0.0 - 2 || speech.covers((x, y - thick), (x + long, y + thick))
            {
                continue;
            }
            canvas.veil((x, y), (x + long, y + thick), scene::CLOUD, 0.52);
            canvas.veil(
                (x + long / 4, y - thick),
                (x + long * 3 / 4, y),
                scene::CLOUD,
                0.52,
            );
        }
    }
}

/// Layered background city skyline silhouettes behind the apartment building.
fn draw_skyline(stage: &mut Stage, set: &Set, mood: Mood) {
    let canvas = &mut stage.canvas;
    let width = canvas.width();
    let height = canvas.height();
    let [far, near] = mood.city();
    let towers: [(f64, f64, i32); 7] = [
        (0.00, 0.12, 10),
        (0.10, 0.24, 16),
        (0.22, 0.35, 11),
        (0.34, 0.47, 19),
        (0.45, 0.57, 14),
        (0.55, 0.66, 22),
        (0.92, 1.00, 18),
    ];
    for (idx, (a, b, lift)) in towers.into_iter().enumerate() {
        let x0 = (a * f64::from(width)) as i32;
        let x1 = (b * f64::from(width)) as i32;
        let top = (set.wing_top - lift * set.grown / 2).max(set.bldg.0.1 + 4);
        let paint = if idx % 2 == 0 { far } else { near };
        canvas.fill((x0, top), (x1, height), paint);
        // Subtle distant tiny window specks on silhouette towers.
        let win_c = if mood == Mood::Day {
            scene::PANE_DAY.mix(paint, 0.55)
        } else {
            scene::MOONLIT.mix(paint, 0.78)
        };
        let mast = x0 + (x1 - x0) / 3;
        canvas.fill((mast, top - 2 * set.grown), (mast + 1, top), paint);
        canvas.fill((x0, top), (x1, top + 1), paint.lit(scene::MOONLIGHT, 0.14));
        let mut wy = top + 3;
        while wy + 2 < set.wing_top {
            let mut wx = x0 + 3;
            while wx + 2 < x1 - 2 {
                let seed = u32::try_from(wx * 7 + wy * 17).unwrap_or(0);
                let light = if scatter(seed) < 0.16 {
                    scene::LAMP.mix(paint, 0.53)
                } else {
                    win_c
                };
                if scatter(seed + 2) > 0.31 {
                    canvas.fill((wx, wy), (wx + 2, wy + 1), light);
                }
                wx += 5 * set.grown;
            }
            wy += 4 * set.grown;
        }
    }
}

/// Main right-hand apartment tower + lower apartment wing under the left side.
fn draw_apartment_building(stage: &mut Stage, set: &Set, mood: Mood, warm: f64) {
    let canvas = &mut stage.canvas;
    let ((bx0, by0), (bx1, by1)) = set.bldg;
    let [wall, trim] = mood.building();
    let g = set.grown;

    // Rooftop parapet and slim antenna on the main tower.
    canvas.fill((bx0 - g, by0 - 2 * g), (bx1 + g, by0), trim);
    let ant_x = bx1 - 6 * g;
    let tip = (by0 - 8 * g).max(1);
    canvas.fill((ant_x, tip), (ant_x + g, by0 - 2 * g), trim);
    canvas.fill((ant_x - g, tip), (ant_x + 2 * g, tip + g), scene::CLOCK_LED);
    // Main tower facade.
    canvas.fill((bx0, by0), (bx1, by1), wall);
    // Subtle sunlit / backlit vertical edge highlight.
    canvas.fill((bx0, by0), (bx0 + g, by1), trim);
    // Horizontal cornice ledges.
    let ((wx0, wy0), (wx1, wy1)) = set.window;
    canvas.fill((bx0 - g, wy1 + g), (bx1 + g, wy1 + 2 * g), trim);

    // Lower apartment wing spanning the bottom-left up to the main tower.
    let wing_left = 2 * PX;
    canvas.fill((wing_left, set.wing_top), (bx0, by1), wall.shaded(0.12));
    canvas.fill((wing_left - g, set.wing_top - g), (bx0, set.wing_top), trim);

    // Top window recess & frame.
    canvas.fill((wx0 - g, wy0 - g), (wx1 + g, wy1 + g), trim);
    let [lit_top, lit_bot] = scene::APT_WALL;
    let depth = f64::from((wy1 - wy0).max(1));
    for y in wy0..wy1 {
        let lit = lit_top.mix(lit_bot, f64::from(y - wy0) / depth);
        let paint = scene::APT_DARK.mix(lit, warm);
        canvas.fill((wx0, y), (wx1, y + 1), paint);
    }
}

/// Darkened/curtained sleeping windows (Night/Dawn, with subtle `z`s) or awake
/// sunlit windows (Day, no `z`s) across the lower building wing and below
/// Clawd's floor. Zero animals anywhere.
fn draw_lower_windows(stage: &mut Stage, set: &Set, mood: Mood) {
    let canvas = &mut stage.canvas;
    let height = canvas.height();
    let g = set.grown;
    let beat = stage.now.beat;
    let [_, trim] = mood.building();

    // Windows along the lower left wing.
    let wing_x0 = 2 * PX + 3 * g;
    let wing_x1 = set.bldg.0.0 - 3 * g;
    let wing_w = (wing_x1 - wing_x0).max(0);
    let count: i32 = if set.size >= 3 { 3 } else { 2 };
    let gap = (4 * g).max(3);
    let pane_w = ((wing_w - gap * (count - 1)) / count).max(8);
    let pane_y0 = set.wing_top + 2 * g;
    let pane_y1 = (height - 2 * g).max(pane_y0 + 4);

    for i in 0..count {
        let x0 = wing_x0 + i * (pane_w + gap);
        let x1 = (x0 + pane_w).min(wing_x1);
        if x1 - x0 < 6 {
            continue;
        }
        draw_lower_pane(canvas, (x0, pane_y0), (x1, pane_y1), trim, mood, g);
        if mood.sleepers() {
            let phase_beat = beat.saturating_add(u64::try_from(i).unwrap_or(0) * 500);
            draw_subtle_z(canvas, (x1 - 5 * g, pane_y0 + g), phase_beat);
        }
    }

    // Small lower-floor panes directly underneath Clawd's top window inside the tower.
    let ((bx0, _), (bx1, _)) = set.bldg;
    let sub_y0 = set.window.1.1 + 4 * g;
    let sub_y1 = (height - 2 * g).max(sub_y0);
    if sub_y1 - sub_y0 >= 5 {
        let sub_cols = if set.size >= 3 { 3 } else { 2 };
        let inner_x0 = bx0 + 4 * g;
        let inner_x1 = bx1 - 4 * g;
        let sw = ((inner_x1 - inner_x0 - gap * (sub_cols - 1)) / sub_cols).max(5);
        for i in 0..sub_cols {
            let sx0 = inner_x0 + i * (sw + gap);
            let sx1 = (sx0 + sw).min(inner_x1);
            if sx1 - sx0 >= 4 {
                draw_lower_pane(canvas, (sx0, sub_y0), (sx1, sub_y1), trim, mood, g);
            }
        }
    }
}

/// Draws one curtained apartment window pane (darkened in Night/Dawn, sunlit in Day).
fn draw_lower_pane(
    canvas: &mut Canvas,
    (x0, y0): (i32, i32),
    (x1, y1): (i32, i32),
    trim: Paint,
    mood: Mood,
    g: i32,
) {
    canvas.fill((x0 - 1, y0 - 1), (x1 + 1, y1 + 1), trim);
    if mood == Mood::Day {
        canvas.fill((x0, y0), (x1, y1), scene::PANE_DAY);
        // Sunlit upper reflection + drawn-open side curtains.
        let mid_y = i32::midpoint(y0, y1);
        canvas.fill(
            (x0, y0),
            (x1, mid_y),
            scene::PANE_DAY.mix(scene::WHITE, 0.22),
        );
        let curt = ((x1 - x0) / 5).max(2);
        canvas.fill((x0, y0), (x0 + curt, y1), scene::PANE_DAY_TRIM);
        canvas.fill((x1 - curt, y0), (x1, y1), scene::PANE_DAY_TRIM);
        // Window mullion cross.
        let mid_x = i32::midpoint(x0, x1);
        canvas.fill((mid_x, y0), (mid_x + 1, y1), trim);
        canvas.fill((x0, mid_y), (x1, mid_y + 1), trim);
    } else {
        canvas.fill((x0, y0), (x1, y1), scene::PANE_SLEEP);
        // Drawn-shut curtains framing the darkened window.
        let curt = ((x1 - x0) / 4).max(2);
        canvas.fill((x0, y0), (x0 + curt, y1), scene::CURTAIN);
        canvas.fill((x1 - curt, y0), (x1, y1), scene::CURTAIN);
        // Horizontal blind slats subtly visible inside.
        let mut sy = y0 + 2 * g;
        while sy < y1 - 1 {
            canvas.fill(
                (x0 + curt, sy),
                (x1 - curt, sy + 1),
                scene::CURTAIN.shaded(0.25),
            );
            sy += 2 * g;
        }
    }
    // Window sill.
    canvas.fill((x0 - g, y1), (x1 + g, y1 + 1), trim);
}

/// Subtle floating `z` in a darkened sleeping window (Night & Dawn only).
fn draw_subtle_z(canvas: &mut Canvas, (x, y): (i32, i32), beat: u64) {
    let drift = i32::try_from(beat / 500 % 3).unwrap_or(0);
    let ink = Ink {
        paint: scene::MOONLIT,
        alpha: (-0.08f64).mul_add(f64::from(drift), 0.45),
        shadow: false,
    };
    letters::draw(
        canvas,
        (x + drift, y.saturating_sub(drift)),
        "z",
        Size::Small,
        ink,
    );
}

/// Warm glow radiating from Clawd's lit apartment window.
fn draw_lights(stage: &mut Stage, set: &Set, mood: Mood, warm: f64) {
    if warm <= 0.01 {
        return;
    }
    let ((wx0, wy0), (wx1, wy1)) = set.window;
    let cx = f64::from(i32::midpoint(wx0, wx1));
    let cy = f64::from(i32::midpoint(wy0, wy1));
    let strength = match mood {
        Mood::Night => 0.36 * warm,
        Mood::Dawn => 0.28 * warm,
        Mood::Day => 0.16 * warm,
    };
    let size = f64::from(set.size);
    let canvas = &mut stage.canvas;
    let lamp = (cx, f64::from(wy0 + set.grown * 3));
    canvas.glow((cx, cy), size * 9.5, scene::LAMPLIGHT, strength);
    canvas.glow(lamp, size * 5.0, scene::LAMP_RIM, 0.95 * warm);
    canvas.glow((cx, f64::from(wy1)), size * 3.0, scene::LAMP, strength);
}

/// Inside Clawd's top apartment window: ceiling lamp, desk, keyboard, and
/// Clawd (two eyes in the dark -> startled when the light switches on -> typing).
fn draw_top_window_interior(
    stage: &mut Stage,
    set: &Set,
    delivery: &Delivery,
    mood: Mood,
    switch_at: u64,
    warm: f64,
) {
    let ((wx0, wy0), (wx1, wy1)) = set.window;
    let g = set.grown;
    let t = stage.now.t;
    let beat = stage.now.beat;

    // Ceiling light fixture hanging from top centre of the window.
    let mid_x = i32::midpoint(wx0, wx1);
    let lamp_w = (4 * g).max(3);
    stage.canvas.fill(
        (mid_x - g / 2, wy0),
        (mid_x + g / 2 + 1, wy0 + g),
        scene::CASE,
    );
    let bulb = scene::CASE_LIT.mix(scene::LAMP_RIM, warm);
    stage.canvas.fill(
        (mid_x - lamp_w, wy0 + g),
        (mid_x + lamp_w, wy0 + 2 * g),
        bulb,
    );

    // Desk ledge inside the window bottom.
    let desk_y = set.mascot.y;
    stage.canvas.fill(
        (wx0, desk_y),
        (wx1, wy1),
        scene::DESK[1].shaded(0.55 * (1.0 - warm)),
    );
    stage.canvas.fill(
        (wx0, desk_y),
        (wx1, desk_y + 1),
        scene::DESK[0].shaded(0.55 * (1.0 - warm)),
    );

    if warm <= 0.0 && mood != Mood::Day {
        // Before the light clicks on: two tiny glowing eyes peeking out of the dark window!
        let eye_y = set.mascot.y - 3 * set.size;
        let off = 4 * set.size;
        let ew = set.grown.max(1);
        stage.canvas.fill(
            (set.mascot.x - off, eye_y),
            (set.mascot.x - off + ew, eye_y + ew),
            scene::CREAM,
        );
        stage.canvas.fill(
            (set.mascot.x + off - ew, eye_y),
            (set.mascot.x + off, eye_y + ew),
            scene::CREAM,
        );
        return;
    }

    let speaking = delivery.speaking(t);
    let startled = mood != Mood::Day && t >= switch_at && t < switch_at + STARTLE_MS;
    let pose = if startled {
        Pose::Startled
    } else {
        Pose::Typing
    };
    let nod = speaking.is_some_and(|since| since < 90);
    mascot::draw(&mut stage.canvas, set.mascot, set.size, pose, beat, nod);

    // Small keyboard on the windowsill in front of Clawd.
    let khalf = (6 * set.size).min((wx1 - wx0) / 2 - 2);
    stage.canvas.fill(
        (set.mascot.x - khalf, desk_y - g),
        (set.mascot.x + khalf, desk_y),
        scene::KEYS[1],
    );
    let canvas = &mut stage.canvas;
    let left = set.mascot.x - khalf;
    let right = set.mascot.x + khalf;
    canvas.fill((left - g, desk_y), (right + g, desk_y + g), scene::KEYS[2]);
    let tap = i32::try_from(beat / 140 % 6).unwrap_or(0);
    for key in 0..6 {
        let x = left + key * (right - left) / 6;
        let paint = if !startled && key == tap {
            scene::WHITE
        } else {
            scene::KEYS[0]
        };
        canvas.fill((x, desk_y - g), (x + 2 * g, desk_y), paint);
    }
    if !startled && beat > 0 {
        let hand = if tap % 2 == 0 { left } else { right - 2 * g };
        canvas.fill(
            (hand, desk_y - 2 * g),
            (hand + 2 * g, desk_y - g),
            scene::LAMP,
        );
    }
}

/// Optional small lines neatly underneath the left sentences, faded in by
/// `alpha`.
fn draw_small_lines(canvas: &mut Canvas, set: &Set, speech: &Speech, lines: &[Note], alpha: f64) {
    let max_row = (set.wing_top / PX - 1).max(0);
    let count = i32::try_from(lines.len()).unwrap_or(0);
    let speech_bot = (speech.bottom_y() + PX - 1) / PX;
    let start_row = if speech_bot + count <= max_row {
        speech_bot + 1
    } else {
        speech_bot
    }
    .min(max_row.saturating_sub((count - 1).max(0)))
    .max(0);
    for (i, line) in lines.iter().enumerate() {
        let row = start_row + i32::try_from(i).unwrap_or(0);
        if row <= max_row {
            line.draw(canvas, 2, row, alpha);
        }
    }
}
