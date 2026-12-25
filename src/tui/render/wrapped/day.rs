//! Card 5 (The Day): continuous time-lapse sky transitioning from `first` to
//! `last`, bottom brick wall and timeline bar, one colorful stack of steaming
//! coffee mugs per non-zero hour of `by_hour`, and Clawd typing at his laptop
//! on the right under the optional folder note.

use chrono::{NaiveTime, Timelike};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery, clock_meridiem};
use super::canvas::{Canvas, PX};
use super::mascot::{self, Pose};
use super::pen::Spot;
use super::speech::{self, Align, Note, Room, Speech};
use super::stage::Stage;

fn scatter(seed: u32) -> f64 {
    let h = seed.wrapping_mul(0x9E37_79B1);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    f64::from((h ^ (h >> 15)) >> 8) / f64::from(1u32 << 24)
}

/// Maps local clock time into continuous evening hours (`5.0..29.0`), matching
/// the 05:00 to 04:59 day boundary.
fn evening_hour(t: NaiveTime) -> f64 {
    let h = f64::from(t.hour()) + f64::from(t.minute()) / 60.0;
    if t.hour() < 5 { h + 24.0 } else { h }
}

/// Smoothly interpolates `[top, horizon]` sky paints for any local solar hour
/// in `0.0..24.0`.
fn sky_at_hour(hour: f64) -> [Paint; 2] {
    const KEYS: [(f64, [Paint; 2]); 8] = [
        (0.0, scene::NIGHT),
        (4.5, scene::NIGHT),
        (6.5, scene::DAWN),
        (9.5, scene::LAPSE_MORNING),
        (14.0, scene::LAPSE_NOON),
        (18.0, scene::LAPSE_SUNSET),
        (20.5, scene::NIGHT),
        (24.0, scene::NIGHT),
    ];
    let h = hour.rem_euclid(24.0);
    for pair in KEYS.windows(2) {
        let (h0, p0) = pair[0];
        let (h1, p1) = pair[1];
        if h >= h0 && h <= h1 {
            let f = ((h - h0) / (h1 - h0).max(1e-6)).clamp(0.0, 1.0);
            return [p0[0].mix(p1[0], f), p0[1].mix(p1[1], f)];
        }
    }
    scene::NIGHT
}

struct Set {
    size: i32,
    grown: i32,
    timeline_row: i32,
    wall_top: i32,
    wall_bot: i32,
    mugs_left: i32,
    mugs_right: i32,
    mascot_final: Spot,
    note_max_cols: u16,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let width = stage.cols * PX;
        let timeline_row = (stage.rows - 1).max(0);
        let wall_bot = timeline_row * PX;
        let wall_h = (3 * grown + 1).clamp(3, 7);
        let wall_top = (wall_bot - wall_h).max(12);

        let odd = i32::from(matches!(size % 4, 2 | 3));
        let mascot_x =
            ((width - 11 * size - 2).clamp(width * 3 / 4, width - 9 * size) / PX * PX) + odd;
        let mugs_left = 3 * PX;
        let mugs_right = (mascot_x - 10 * size - 2 * grown).max(mugs_left + 16);
        let note_max_cols = u16::try_from((stage.cols - 4).min(48)).unwrap_or(24);

        Self {
            size,
            grown,
            timeline_row,
            wall_top,
            wall_bot,
            mugs_left,
            mugs_right,
            mascot_final: Spot {
                x: mascot_x,
                y: wall_top,
            },
            note_max_cols,
        }
    }

    fn room(&self, stage: &Stage) -> Room {
        let cols = (stage.cols * 76 / 100).clamp(52, stage.cols - 10);
        let rows = ((self.wall_top / PX) * 64 / 100).clamp(6, (self.wall_top / PX - 6).max(6));
        Room {
            col: 2,
            row: 0,
            cols,
            rows,
        }
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Day(day_card) = card else {
        return None;
    };
    let set = Set::of(stage);
    let hide = stage.hide_folders;
    let speech = Speech::fit(&day_card.lines, hide, set.room(stage), Align::Left)?;
    let delivery = Delivery::of(&day_card.lines, hide);
    let end_ms = card.motion_ms(hide);

    // Pre-wrap optional folder note so we can bail cleanly to plain form if a
    // gigantic folder name cannot fit without overlapping the scene.
    let note_lines = if day_card.small.is_empty() {
        Vec::new()
    } else {
        speech::notes(&day_card.small, hide, set.note_max_cols, false)
    };
    let head_row = (set.mascot_final.y - 5 * set.size) / PX;
    let note_count = i32::try_from(note_lines.len()).unwrap_or(0);
    let note_max_w = note_lines.iter().map(Note::cells).max().unwrap_or(0);
    let note_left_col = (stage.cols - 2 - note_max_w).max(2);
    let note_top_row = if note_count == 0 {
        None
    } else {
        let preferred_top = (head_row - note_count - 1).max(0);
        let speech_bot_row = (speech.bottom_y() + PX - 1) / PX;
        let overlaps_speech = (0..note_count).any(|i| {
            let y = (preferred_top + i) * PX;
            speech.covers(
                (note_left_col * PX, y),
                ((note_left_col + note_max_w) * PX, y + PX),
            )
        });
        let top = if overlaps_speech {
            speech_bot_row
        } else {
            preferred_top
        };
        if top + note_count > head_row {
            return None;
        }
        Some(top)
    };

    let h0 = evening_hour(day_card.first);
    let h1 = evening_hour(day_card.last);
    let span = (h1 - h0).max(0.0);

    let walk_end = (end_ms * 76 / 100).max(900);
    let walk = if stage.now.t >= walk_end {
        1.0
    } else {
        (stage.now.t as f64 / walk_end as f64).clamp(0.0, 1.0)
    };

    let note_band_y = note_top_row.map_or(set.mascot_final.y - 5 * set.size - 4 * PX, |top| {
        (top * PX - PX).min(set.mascot_final.y - 5 * set.size - 4 * PX)
    });
    draw_timelapse_sky(stage, &set, &speech, (h0, span), note_band_y, walk);
    draw_brick_wall(&mut stage.canvas, &set);
    draw_timeline_bar(&mut stage.canvas, &set, day_card.first, day_card.last);

    let note_floor_y = note_top_row.map_or(0, |top| (top + note_count) * PX);
    let mugs_ceiling = (speech.bottom_y() + PX)
        .max(note_floor_y)
        .min(set.wall_top - 6)
        .max(6);
    draw_mug_stacks(stage, &set, &day_card.by_hour, mugs_ceiling, walk);

    let mascot_spot = if walk >= 1.0 {
        set.mascot_final
    } else {
        let start_x = set.mugs_left + 8 * set.grown;
        let x = start_x + (f64::from(set.mascot_final.x - start_x) * walk).round() as i32;
        Spot { x, y: set.wall_top }
    };

    stage.canvas.glow(
        (
            f64::from(mascot_spot.x),
            f64::from(mascot_spot.y - 3 * set.size),
        ),
        f64::from(set.size) * 6.0,
        scene::SCREEN_LIGHT,
        0.24,
    );
    stage.canvas.vignette(0.28);

    draw_clawd_and_laptop(stage, &set, mascot_spot, &delivery, walk < 1.0);
    speech.draw(&mut stage.canvas, &delivery, stage.now.t);

    if let Some(top_row) = note_top_row
        && let Some(since) = stage.now.t.checked_sub(delivery.small_start())
        && let Some(alpha) = speech::strength(&stage.canvas, since)
    {
        draw_folder_note(
            &mut stage.canvas,
            stage.cols,
            &set,
            top_row,
            &note_lines,
            alpha,
        );
    }

    Some(mascot::heart(mascot_spot, set.size))
}

/// Smooth horizontal time-lapse sky transitioning from `h0` to `h0 + span`,
/// with clouds in daytime bands, stars & crescent moon in night bands.
fn draw_timelapse_sky(
    stage: &mut Stage,
    set: &Set,
    speech: &Speech,
    (h0, span): (f64, f64),
    note_band_y: i32,
    walk: f64,
) {
    let cols_f = f64::from((stage.cols - 1).max(1));
    let depth = f64::from(set.wall_top.max(1));
    let col_skies: Vec<[Paint; 2]> = (0..stage.cols)
        .map(|col| {
            let along = f64::from(col) / cols_f;
            let sky = sky_at_hour(along.mul_add(span, h0));
            let lit = (walk - along).mul_add(6.0, 1.0).clamp(0.0, 1.0);
            [
                scene::NIGHT[0].mix(sky[0], lit),
                scene::NIGHT[1].mix(sky[1], lit),
            ]
        })
        .collect();
    let cell_rows = usize::try_from((set.wall_top + PX - 1) / PX).unwrap_or(0);
    let row_weights: Vec<f64> = (0..cell_rows)
        .map(|r| {
            let middle = f64::from(i32::try_from(r).unwrap_or(0) * PX) + 1.0;
            let down = (middle / depth).clamp(0.0, 1.0);
            down * 0.25f64.mul_add(down, 0.75)
        })
        .collect();
    stage.canvas.backdrop(0, set.wall_top, |col, y| {
        let col_idx = usize::try_from(col).unwrap_or(0);
        let [top, horizon] = col_skies.get(col_idx).copied().unwrap_or(scene::NIGHT);
        let row_idx = usize::try_from((y as i32) / PX).unwrap_or(0);
        let w = row_weights.get(row_idx).copied().unwrap_or(1.0);
        top.mix(horizon, w)
    });

    // Warm horizon glow around sunset (~18:00) if it falls inside the day's span.
    let width = stage.canvas.width();
    let horizon = set.wall_top - 3 * set.size;
    if span > 0.0 && (h0..=h0 + span).contains(&18.0) {
        let along = (18.0 - h0) / span;
        let lit = (walk - along).mul_add(5.0, 1.0).clamp(0.0, 1.0);
        let x = (along * f64::from(width)) as i32;
        let centre = (f64::from(x), f64::from(horizon));
        let sky = &mut stage.canvas;
        sky.glow(centre, f64::from(7 * set.size), scene::BOW, lit * 0.72);
        sky.glow(centre, f64::from(4 * set.size), scene::LAMP, lit);
        for dy in 0..3 * set.size {
            let half = (f64::from((3 * set.size).pow(2) - dy * dy).sqrt() * 2.0) as i32;
            let y = horizon - dy;
            sky.veil((x - half, y), (x + half, y + 1), scene::SUN, lit * 0.8);
        }
    }
    for layer in 0..2 {
        let mut x = 0;
        while x < width {
            let seed = (x + layer * 23) as u32;
            let wide = 4 + (scatter(seed) * 9.0) as i32;
            let tall = (scatter(seed + 3) * f64::from(2 * set.size)) as i32;
            let y = horizon + layer * set.size - tall / 2;
            let city = scene::HILL_FAR.mix(scene::CITY_NIGHT[0], f64::from(layer) * 0.65);
            let alpha = if layer == 0 { 0.68 } else { 1.0 };
            stage
                .canvas
                .veil((x, y), (x + wide, set.wall_top), city, alpha);
            if tall > set.size && x < set.mugs_right && f64::from(x) < walk * f64::from(width) {
                stage.canvas.blend(x + 1, y + 1, scene::LAMP_RIM, 0.45);
            }
            x += wide;
        }
    }

    // Soft clouds in daytime columns (`7..17`) clear of speech and folder-note band.
    let long = 14 * set.grown;
    let thick = 2 * set.grown;
    for i in 0..6u32 {
        let u = scatter(i * 5 + 1);
        let hour = u.mul_add(span, h0).rem_euclid(24.0);
        if !(7.0..17.5).contains(&hour) {
            continue;
        }
        let cx = (u * f64::from((width - long).max(1))) as i32;
        let cy = (scatter(i * 5 + 2).mul_add(0.45, 0.25) * f64::from(set.wall_top)) as i32;
        if speech.covers((cx - 2, cy - thick - 1), (cx + long + 2, cy + thick + 1))
            || (cx + long >= set.mugs_right - 16 * PX && cy + thick >= note_band_y)
        {
            continue;
        }
        stage
            .canvas
            .veil((cx, cy), (cx + long, cy + thick), scene::CLOUD, 0.48);
        stage.canvas.veil(
            (cx + long / 4, cy - thick),
            (cx + long * 3 / 4, cy),
            scene::CLOUD,
            0.48,
        );
    }

    // Twinkling stars in night/twilight columns (`19.5..24` and `0..5.5`).
    let beat = stage.now.beat;
    let count = u32::try_from(width * set.wall_top / 120).unwrap_or(0);
    for seed in 0..count {
        let u = scatter(seed * 3);
        let hour = u.mul_add(span, h0).rem_euclid(24.0);
        let nightness = if !(5.5..19.5).contains(&hour) {
            0.70
        } else if !(6.5..18.5).contains(&hour) {
            0.28
        } else {
            0.0
        };
        if nightness <= 0.0 {
            continue;
        }
        let x = (u * f64::from(width)) as i32;
        let y = (scatter(seed * 3 + 1) * f64::from(set.wall_top) * 0.85) as i32;
        // Keep stars clear of speech and of the folder note band above Clawd.
        if speech.covers((x - 1, y - 1), (x + 2, y + 2))
            || (x >= set.mugs_right - 16 * PX && y >= note_band_y)
        {
            continue;
        }
        let phase = scatter(seed * 3 + 2);
        let wave = (beat as f64 / 1_400.0 + phase).fract();
        let twinkle = 0.65f64.mul_add(phase, 0.35) * (0.5 - (wave - 0.5).abs()).mul_add(0.6, 0.7);
        stage.canvas.blend(x, y, scene::STAR, nightness * twinkle);
    }

    // Crescent moon in the late-night region (upper-right if night is in span),
    // else a soft sun in the upper-right for all-daytime sprints.
    let end_hour = (h0 + span).rem_euclid(24.0);
    let round = (4 * set.grown).max(3);
    let reach = (9 * set.grown).max(7);
    let mx = width - reach - 6 * set.grown;
    let my = (7 * set.grown).min(set.wall_top - round - 4).max(round + 1);
    if !speech.covers((mx - reach, my - round), (mx + reach, my + round)) {
        let r = f64::from(round);
        let is_night = !(6.0..19.0).contains(&end_hour);
        let (paint, light, shine) = if is_night {
            (scene::MOON, scene::MOONLIGHT, 0.30)
        } else {
            (scene::SUN, scene::SUN, 0.36)
        };
        stage
            .canvas
            .glow((f64::from(mx), f64::from(my)), r * 2.4, light, shine);
        for dy in -round..=round {
            for dx in -reach..=reach {
                let across = (f64::from(dx) + 0.5) * 0.45 / r;
                let down = f64::from(dy) / r;
                let bitten = is_night && (across + 0.5).hypot(down + 0.35) <= 0.84;
                if across.hypot(down) <= 0.94 && !bitten {
                    stage.canvas.blend(mx + dx, my + dy, paint, 0.90);
                }
            }
        }
    }
}

/// Warm brick ledge along the bottom of the stage where mugs and Clawd sit.
fn draw_brick_wall(canvas: &mut Canvas, set: &Set) {
    let width = canvas.width();
    canvas.fill((0, set.wall_top), (width, set.wall_bot), scene::WALL_BRICK);
    canvas.fill(
        (0, set.wall_top),
        (width, set.wall_top + 1),
        scene::WALL_TOP,
    );

    let brick_w = (8 * set.grown).max(6);
    let row_h = (2 * set.grown).max(2);
    let mut y = set.wall_top + 1;
    let mut row = 0;
    while y < set.wall_bot {
        canvas.fill((0, y), (width, y + 1), scene::WALL_MORTAR);
        let offset = if row % 2 == 0 { 0 } else { brick_w / 2 };
        let mut x = offset;
        while x < width {
            canvas.fill(
                (x, y),
                (x + 1, (y + row_h).min(set.wall_bot)),
                scene::WALL_MORTAR,
            );
            x += brick_w;
        }
        y += row_h;
        row += 1;
    }
}

/// Clean bottom timeline bar showing formatted `first` and `last` times.
fn draw_timeline_bar(canvas: &mut Canvas, set: &Set, first: NaiveTime, last: NaiveTime) {
    let y0 = set.timeline_row * PX;
    canvas.fill((0, y0), (canvas.width(), y0 + PX), scene::TIMELINE_BG);

    let left_text = clock_meridiem(first);
    let right_text = clock_meridiem(last);
    let right_cells = i32::try_from(right_text.len()).unwrap_or(4);
    let right_col = ((set.mugs_right / PX) - right_cells).max(10);

    canvas.label(
        2,
        set.timeline_row,
        Line::from(Span::styled(
            left_text,
            Style::new().fg(scene::CREAM.color()).bold(),
        )),
    );
    canvas.label(
        right_col,
        set.timeline_row,
        Line::from(Span::styled(
            right_text,
            Style::new().fg(scene::CREAM.color()).bold(),
        )),
    );
}

/// One colorful stack of steaming coffee mugs per non-zero hour of `by_hour`.
/// Zero-prompt hours leave an open gap on the brick ledge.
fn draw_mug_stacks(
    stage: &mut Stage,
    set: &Set,
    by_hour: &[(u32, u64)],
    ceiling_y: i32,
    walk: f64,
) {
    if by_hour.is_empty() {
        return;
    }
    let n = i32::try_from(by_hour.len()).unwrap_or(1).max(1);
    let span_w = (set.mugs_right - set.mugs_left).max(8);
    let max_prompts = by_hour.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1);

    let slot_w = f64::from(span_w) / f64::from(n);
    let mug_w = (slot_w.floor() as i32 - 3).clamp(2, 9 * set.grown);
    let mug_h = (mug_w / 3 + 2).clamp(3, 5 * set.grown);
    let centres: Vec<i32> = (0..n)
        .map(|idx| set.mugs_left + (slot_w * (f64::from(idx) + 0.5)).round() as i32)
        .collect();
    let min_gap = centres
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .min()
        .unwrap_or(i32::MAX);
    // Handles stop a pixel short of the next cup, so narrow slots shade them
    // down to one column or leave them off rather than overwrite a neighbour.
    let handle_w = (min_gap - mug_w - 1).clamp(0, 2);
    let avail_h = (set.wall_top - ceiling_y - 2).max(mug_h);
    let max_mugs = (avail_h / mug_h).clamp(1, 10);
    let beat = stage.now.beat;
    let canvas = &mut stage.canvas;

    for (idx, (_, count)) in by_hour.iter().enumerate() {
        if *count == 0 {
            continue;
        }
        let frac = (idx as f64 + 0.5) / (by_hour.len() as f64);
        if walk < 1.0 && frac > walk + 0.02 {
            continue;
        }
        let Some(&cx) = centres.get(idx) else {
            continue;
        };
        let x0 = cx - mug_w / 2;
        let x1 = x0 + mug_w;

        let mugs = ((*count as f64 / max_prompts as f64) * f64::from(max_mugs))
            .round()
            .clamp(1.0, f64::from(max_mugs)) as i32;

        for level in 0..mugs {
            let y1 = set.wall_top - level * mug_h;
            let y0 = y1 - mug_h;
            let color = scene::MUG_PALETTE
                [(idx + usize::try_from(level).unwrap_or(0)) % scene::MUG_PALETTE.len()];
            let ceramic = color.mix(scene::MUG, 0.27);
            let rim = ceramic.lit(scene::LAMP_RIM, 0.5);
            let shade = ceramic.shaded(0.42);
            let foot = i32::from(mug_w >= 4);
            canvas.fill((x0, y0), (x1, y1 - 1), color);
            canvas.fill((x0, y0), (x1, y0 + 1), rim);
            canvas.fill((x0 + foot, y1 - 1), (x1 - foot, y1), shade);
            canvas.fill((x1 - 1, y0 + 1), (x1, y1 - 1), ceramic.shaded(0.2));
            let right = level % 2 == 0;
            if handle_w > 0 {
                let handle = if right { x1 } else { x0 - handle_w };
                let back = if right { handle + handle_w - 1 } else { handle };
                canvas.fill((handle, y0), (handle + handle_w, y0 + 1), rim);
                canvas.fill((back, y0 + 1), (back + 1, y1 - 1), ceramic);
                canvas.fill((handle, y1 - 1), (handle + handle_w, y1), shade);
            }
        }

        // Gentle rising steam wisps over taller stacks.
        if mugs >= 2 {
            let top_y = set.wall_top - mugs * mug_h;
            let drift = if beat == 0 {
                0
            } else {
                i32::try_from((beat / 340 + u64::try_from(idx).unwrap_or(0)) % 3).unwrap_or(0)
            };
            for puff in 0..2 {
                let sy = top_y - 1 - puff * 2 - drift / 2;
                let sx = cx + if (puff + drift) % 2 == 0 { 0 } else { -1 };
                if sy > ceiling_y {
                    canvas.blend(
                        sx,
                        sy,
                        scene::STEAM,
                        (-0.14f64).mul_add(f64::from(puff), 0.45),
                    );
                }
            }
        }
    }
}

/// Clawd typing at his laptop on the brick wall.
fn draw_clawd_and_laptop(
    stage: &mut Stage,
    set: &Set,
    spot: Spot,
    delivery: &Delivery,
    walking: bool,
) {
    let (t, beat) = (stage.now.t, stage.now.beat);
    let speaking = delivery.speaking(t);
    let pose = if walking { Pose::Walking } else { Pose::Typing };
    let nod = speaking.is_some_and(|since| since < 90);
    mascot::draw(&mut stage.canvas, spot, set.size, pose, beat, nod);

    // Compact silver laptop sitting right in front of Clawd's lower body.
    let g = set.grown;
    let lw = 11 * set.size;
    let lh = 2 * set.size;
    let lx0 = spot.x - lw / 2;
    let lx1 = lx0 + lw;
    let ly1 = spot.y;
    let ly0 = ly1 - lh;
    let [body, glow] = scene::LAPTOP;
    let canvas = &mut stage.canvas;
    canvas.fill((lx0, ly0), (lx1, ly1), body);
    canvas.fill((lx0, ly0), (lx1, ly0 + 1), body.mix(scene::WHITE, 0.25));
    // Small glowing emblem in the middle of the laptop lid.
    let mx = i32::midpoint(lx0, lx1);
    let my = i32::midpoint(ly0, ly1);
    canvas.fill((mx - g / 2, my), (mx + g / 2 + 1, (my + g).min(ly1)), glow);
}

/// Right-aligned optional folder note (`it was <folder>, wasn't it`) cleanly
/// above Clawd's head, respecting wide and combining grapheme cell widths,
/// faded in by `alpha`.
fn draw_folder_note(
    canvas: &mut Canvas,
    stage_cols: i32,
    set: &Set,
    top_row: i32,
    notes: &[Note],
    alpha: f64,
) {
    for (i, note) in notes.iter().enumerate() {
        let cells = note.cells();
        let col = (stage_cols - 2 - cells).max(2);
        let row = top_row + i32::try_from(i).unwrap_or(0);
        if row >= 0 && row < set.timeline_row {
            note.draw(canvas, col, row, alpha);
        }
    }
}
