//! Card 2 (Size): the year's tokens in display-size gold letters beside Clawd
//! holding up an ornate stack of books rising out of a glowing `200K` context
//! window frame, or a modest warm stack of pages under one book.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery};
use super::canvas::{Canvas, PX};
use super::mascot::{self, Pose, Side};
use super::pen::Spot;
use super::speech::{Align, Room, Speech};
use super::stage::Stage;

/// How long one book takes to drop onto the stack.
const DROP_MS: u64 = 240;
/// How long Clawd flinches under a landing book.
const FLINCH_MS: u64 = 110;

/// Fixed pseudo-random scatter in `0.0..1.0`.
pub(super) fn scatter(seed: u32) -> f64 {
    let h = seed.wrapping_mul(0x9E37_79B1);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    f64::from((h ^ (h >> 15)) >> 8) / f64::from(1u32 << 24)
}

/// Geometry of the size scene, in pixels.
struct Set {
    size: i32,
    grown: i32,
    split_col: i32,
    floor_y: i32,
    frame_left: i32,
    frame_right: i32,
    frame_top: i32,
    mascot: Spot,
    badge_col: i32,
    badge_row: i32,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let height = stage.rows * PX;
        let floor_y = (height - (2 * grown + 2).max(4)).max(height * 3 / 4);
        let split_col = (stage.cols * 58 / 100).clamp(46, stage.cols - 32);
        let right_left = split_col * PX;
        let right_right = (stage.cols - 2) * PX;
        let right_w = (right_right - right_left).max(40);
        let cx = i32::midpoint(right_left, right_right) / PX * PX;

        let fw = (32 * size).min(right_w - 4).max(44);
        let frame_left = (cx - fw / 2) / PX * PX;
        let frame_right = (frame_left + fw) / PX * PX;
        let fh = (height * 46 / 100).clamp(16, floor_y - 6);
        let frame_top = (floor_y - fh) / PX * PX;

        // Place Clawd slightly right of frame centre so the `200K` badge at the
        // bottom-left corner has clean breathing room even at 80x24.
        let badge_w = 6 * PX;
        let min_mascot_x = frame_left + badge_w + 8 * size;
        let max_mascot_x = frame_right - 9 * size;
        let mascot_x = if min_mascot_x <= max_mascot_x {
            i32::midpoint(min_mascot_x, max_mascot_x)
        } else {
            cx + 2 * size
        };
        let odd = i32::from(matches!(size % 4, 2 | 3));
        let badge_col = (frame_left + grown - 1) / PX + 2;
        let badge_row = (floor_y / PX).saturating_sub(2).max(frame_top / PX + 1);

        Self {
            size,
            grown,
            split_col,
            floor_y,
            frame_left,
            frame_right,
            frame_top,
            mascot: Spot {
                x: (mascot_x / PX * PX) + odd,
                y: floor_y,
            },
            badge_col,
            badge_row,
        }
    }

    fn room(&self, _stage: &Stage) -> Room {
        Room {
            col: 2,
            row: 0,
            cols: (self.split_col - 3).max(10),
            rows: (self.floor_y / PX).max(4),
        }
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Size(size_card) = card else {
        return None;
    };
    let set = Set::of(stage);
    let hide = stage.hide_folders;
    let speech = Speech::fit_hero(&size_card.lines, hide, set.room(stage), Align::Left)?;
    let delivery = Delivery::of(&size_card.lines, hide);
    let end_ms = card.motion_ms(hide);

    library_backdrop(stage, &set);
    context_frame_back(stage, &set);

    let (flinch, stack_top) = if size_card.books >= 1 {
        draw_book_tower(stage, &set, size_card.books, end_ms)
    } else {
        draw_pages_stack(stage, &set, size_card.pages.unwrap_or(1), end_ms)
    };

    context_frame_border(stage, &set, size_card.books >= 1, stack_top);
    draw_lights(stage, &set, stack_top, size_card.books >= 1);
    stage.canvas.vignette(0.32);

    draw_sparkles(stage, &set, &speech, stack_top, size_card.books >= 1);
    draw_badge(&mut stage.canvas, &set);
    draw_narrator(stage, &set, &delivery, flinch);
    speech.draw(&mut stage.canvas, &delivery, stage.now.t);

    Some(mascot::heart(set.mascot, set.size))
}

/// Deep emerald-slate library backdrop with faint cell-aligned bookshelf
/// silhouettes and a warm wooden floor band.
fn library_backdrop(stage: &mut Stage, set: &Set) {
    let canvas = &mut stage.canvas;
    let width = canvas.width();
    let height = canvas.height();
    let [top, bottom] = scene::LIBRARY;
    let depth = f64::from(set.floor_y.max(1));
    let shelf_step = (12 * set.grown).max(10) / PX * PX;
    let bay = 14 * set.grown;
    let cell_rows = usize::try_from((set.floor_y + PX - 1) / PX).unwrap_or(0);
    let row_paints: Vec<(Paint, Paint, bool)> = (0..cell_rows)
        .map(|r| {
            let row_y = i32::try_from(r).unwrap_or(0) * PX;
            let middle = f64::from(row_y) + 1.0;
            let base = top.mix(bottom, (middle / depth).clamp(0.0, 1.0));
            let is_ledge = row_y > 0 && row_y < set.floor_y - 4 && row_y % shelf_step == 0;
            let alt = if is_ledge {
                base.mix(scene::SHELF_LEDGE, 0.35)
            } else {
                base.mix(scene::SHELF_BACK, 0.5)
            };
            (base, alt, is_ledge)
        })
        .collect();
    canvas.backdrop(0, set.floor_y, |col, y| {
        let idx = usize::try_from((y as i32) / PX).unwrap_or(0);
        let (base, alt, is_ledge) = row_paints
            .get(idx)
            .copied()
            .unwrap_or((bottom, bottom, false));
        if is_ledge || col % bay == 0 {
            alt
        } else {
            base
        }
    });
    for shelf in 0..set.floor_y / shelf_step {
        let foot = (shelf + 1) * shelf_step;
        let mut x = set.frame_left;
        while x < width {
            let seed = u32::try_from(foot * 31 + x).unwrap_or(0);
            let thick = (scatter(seed) * 3.0) as i32 * PX + 4 * set.grown;
            let cover = scene::BOOK_COVERS[seed as usize % scene::BOOK_COVERS.len()];
            let top = foot - shelf_step + PX + (scatter(seed + 1) * 2.0) as i32 * PX;
            canvas.veil((x, top), (x + thick, foot), cover, 0.13);
            canvas.veil((x, top + 2), (x + thick, top + 4), scene::BOOK_CLASP, 0.08);
            x += thick + PX;
        }
        canvas.fill(
            (set.frame_left, foot),
            (width, foot + PX),
            scene::SHELF_LEDGE,
        );
    }
    // Warm wooden table / floor surface along the bottom.
    let floor_h = (height - set.floor_y).max(1);
    for (paint, nth) in scene::DESK.into_iter().zip(0..) {
        let y0 = set.floor_y + floor_h * nth / 3;
        let y1 = set.floor_y + floor_h * (nth + 1) / 3;
        canvas.fill((0, y0), (width, y1.max(y0 + 1)), paint);
    }
}

/// Dark translucent interior of the `200K` context window frame.
fn context_frame_back(stage: &mut Stage, set: &Set) {
    let canvas = &mut stage.canvas;
    canvas.veil(
        (set.frame_left, set.frame_top),
        (set.frame_right, set.floor_y),
        scene::CTX_FILL,
        0.58,
    );
}

/// Crisp glowing cyan `200K` context window bracket frame. When a towering book
/// stack overflows past `frame_top`, the top bar opens cleanly around the stack.
fn context_frame_border(stage: &mut Stage, set: &Set, overflows: bool, stack_top: i32) {
    let canvas = &mut stage.canvas;
    let g = set.grown;
    let x0 = set.frame_left;
    let x1 = set.frame_right;
    let y0 = set.frame_top;
    let y1 = set.floor_y;
    let border = scene::CTX_FRAME;
    let dim_border = border.mix(scene::CTX_GLOW, 0.55);

    // Side rails.
    canvas.fill((x0, y0), (x0 + g, y1), dim_border);
    canvas.fill((x1 - g, y0), (x1, y1), dim_border);
    // Bottom rail.
    canvas.fill((x0, y1 - g), (x1, y1), dim_border);

    // Top rail: split cleanly if the book tower bursts out past `y0`.
    let burst = overflows && stack_top < y0;
    if burst {
        let lip = ((x1 - x0) / 5).max(4 * g);
        canvas.fill((x0, y0), (x0 + lip, y0 + g), border);
        canvas.fill((x1 - lip, y0), (x1, y0 + g), border);
    } else {
        canvas.fill((x0, y0), (x1, y0 + g), border);
    }

    // Bright corner ticks for crisp context-window bracket framing.
    let tick = (4 * g).min((x1 - x0) / 4);
    let vtick = (3 * g).min((y1 - y0) / 4);
    for (cx, dir_x) in [(x0, 1), (x1 - g, -1)] {
        let hx0 = if dir_x > 0 { cx } else { cx - tick + g };
        let hx1 = hx0 + tick;
        canvas.fill((hx0, y0), (hx1, y0 + g), border);
        canvas.fill((cx, y0), (cx + g, y0 + vtick), border);
        canvas.fill((hx0, y1 - g), (hx1, y1), border);
        canvas.fill((cx, y1 - vtick), (cx + g, y1), border);
    }
}

/// Crisp `200K` badge tucked inside the lower-left corner of the context frame.
fn draw_badge(canvas: &mut Canvas, set: &Set) {
    let bx = set.badge_col * PX;
    let by = set.badge_row * PX;
    canvas.fill((bx, by), (bx + 4 * PX, by + PX), scene::CTX_BADGE_BG);
    let badge = Line::from(Span::styled(
        "200K",
        Style::new().fg(scene::GOLD.color()).bold(),
    ));
    canvas.label(set.badge_col, set.badge_row, badge);
}

/// Towering stack of ornate colorful books resting on Clawd's raised hands and
/// overflowing out of the `200K` context window frame. Returns `(flinch, top_y)`.
fn draw_book_tower(stage: &mut Stage, set: &Set, books: u64, end_ms: u64) -> (bool, i32) {
    let count: usize = match books {
        0 => 0,
        1 => 3,
        2..=10 => 5,
        11..=200 => 6,
        _ => {
            if set.size >= 3 {
                8
            } else {
                6
            }
        }
    };
    let stack_base_y = set.mascot.y - 5 * set.size - set.grown;
    let top_limit = 2 * set.grown;
    let avail = (stack_base_y - top_limit).max(12);
    let bh = (avail / i32::try_from(count).unwrap_or(1)).clamp(3, 5 * set.grown + 2);
    let ring_index = count / 3;

    // Schedule all book drops cleanly inside `0..end_ms - 180` so at `end_ms`
    // every volume is completely settled.
    let drop_window = end_ms.saturating_sub(DROP_MS + 180).max(400);
    let step_ms = drop_window / u64::try_from(count.max(1)).unwrap_or(1);
    let t = stage.now.t;
    let mut flinch = false;
    let mut top_y = stack_base_y;

    for i in 0..count {
        let start = 160 + u64::try_from(i).unwrap_or(0) * step_ms;
        if t < start {
            continue;
        }
        let landed_at = start + DROP_MS;
        if t >= landed_at && t < landed_at + FLINCH_MS {
            flinch = true;
        }
        let fall = (t.saturating_sub(start) as f64 / DROP_MS as f64).min(1.0);
        let prog = fall * fall;
        let target_bottom = stack_base_y - i32::try_from(i).unwrap_or(0) * bh;
        let drop_from = -bh;
        let cur_bottom = drop_from + ((f64::from(target_bottom - drop_from)) * prog).round() as i32;
        let cur_top = cur_bottom - bh;
        if cur_top < top_y {
            top_y = cur_top;
        }

        let is_ring = i == ring_index;
        let width_pct = [94, 84, 100, 88, 92, 82, 96, 86][i % 8];
        let base_w = (18 * set.size).min(set.frame_right - set.frame_left - 6);
        let bw = (base_w * width_pct / 100).max(16);
        let jitter = [0, -2, 1, -1, 2, -2, 1, 0][i % 8] * set.grown;
        let x0 = set.mascot.x - bw / 2 + jitter;
        let x1 = x0 + bw;

        let cover = if is_ring {
            scene::BOOK_RING_COVER
        } else {
            scene::BOOK_COVERS[i % scene::BOOK_COVERS.len()]
        };
        draw_one_book(
            &mut stage.canvas,
            (x0, cur_top),
            (x1, cur_bottom),
            cover,
            is_ring,
            i % 2 == 0,
            set.grown,
        );
    }

    (flinch, top_y)
}

/// Draws a single detailed ornate book volume with spine highlights, page edge,
/// gold clasps, and optional gold ring centerpiece emblem.
fn draw_one_book(
    canvas: &mut Canvas,
    (x0, y0): (i32, i32),
    (x1, y1): (i32, i32),
    cover: Paint,
    gold_ring: bool,
    pages_right: bool,
    grown: i32,
) {
    let h = y1 - y0;
    if h <= 0 || x1 <= x0 {
        return;
    }
    let page_w = (3 * grown).min((x1 - x0) / 5).max(2);
    let (body_x0, body_x1, page_x0, page_x1) = if pages_right {
        (x0, x1 - page_w, x1 - page_w, x1)
    } else {
        (x0 + page_w, x1, x0, x0 + page_w)
    };

    // Main leather spine cover.
    canvas.fill((body_x0, y0), (body_x1, y1), cover);
    // Top highlight and bottom shadow edge for crisp volume separation.
    canvas.fill((x0, y0), (x1, y0 + 1), cover.mix(scene::WHITE, 0.24));
    if h >= 3 {
        canvas.fill((x0, y1 - 1), (x1, y1), cover.shaded(0.38));
    }
    // Cream page block inset between top and bottom covers.
    let py0 = y0 + 1;
    let py1 = (y1 - 1).max(py0 + 1);
    canvas.fill((page_x0, py0), (page_x1, py1), scene::BOOK_PAGES);
    if py1 - py0 >= 2 {
        canvas.fill(
            (page_x0, py0 + (py1 - py0) / 2),
            (page_x1, py0 + (py1 - py0) / 2 + 1),
            scene::BOOK_PAGES.shaded(0.18),
        );
    }

    // Gold decorative spine bands / clasps.
    let band_w = grown.max(1);
    let inset = (3 * grown).min((body_x1 - body_x0) / 4);
    canvas.fill(
        (body_x0 + inset, py0),
        (body_x0 + inset + band_w, py1),
        scene::BOOK_CLASP,
    );
    canvas.fill(
        (body_x1 - inset - band_w, py0),
        (body_x1 - inset, py1),
        scene::BOOK_CLASP,
    );

    let mid = i32::midpoint(body_x0, body_x1);
    if gold_ring {
        let radius = h.min(5 * grown);
        for y in y0..y1 {
            let inset = (2 * (y - y0) + 1 - h).abs() / 2;
            let half = radius - inset;
            canvas.fill((mid - half, y), (mid + half, y + 1), scene::GOLD);
            if y > y0 && y < y1 - 1 {
                canvas.fill(
                    (mid - half + grown + 1, y),
                    (mid + half - grown - 1, y + 1),
                    cover,
                );
            }
        }
    } else {
        let half = (body_x1 - body_x0) / if pages_right { 6 } else { 4 };
        let y = i32::midpoint(py0, py1);
        let stamp = cover.mix(scene::BOOK_PAGES, 0.42);
        canvas.fill((mid - half, y), (mid + half, y + grown), stamp);
        if pages_right {
            let ribbon = body_x0 + inset;
            canvas.fill((ribbon, y1 - 1), (ribbon + grown, y1 + grown), scene::BOW);
        }
    }
}

/// Modest warm stack of pages / slim notebook when the year is under 1 book
/// (`books == 0`). Stays comfortably inside the `200K` context window frame.
fn draw_pages_stack(stage: &mut Stage, set: &Set, pages: u64, end_ms: u64) -> (bool, i32) {
    let stack_base_y = set.mascot.y - 5 * set.size - set.grown;
    let max_inside = (stack_base_y - set.frame_top - 3 * set.grown).max(4);
    let layers: i32 = match pages {
        0..=30 => 1,
        31..=300 => 2,
        _ => 3,
    };
    let vol_h = ((max_inside / 3).clamp(3, 3 * set.grown + 1)).min(max_inside / layers.max(1));
    let total_h = (layers * vol_h).min(max_inside);
    let drop_at = 260u64.min(end_ms / 3);
    let prog = stage.eased(drop_at, DROP_MS);
    let t = stage.now.t;
    let flinch = t >= drop_at + DROP_MS && t < drop_at + DROP_MS + FLINCH_MS;

    let bw = (14 * set.size)
        .min(set.frame_right - set.frame_left - 8)
        .max(14);
    let top_y = stack_base_y - total_h;
    let rise = ((1.0 - prog) * 8.0).round() as i32;

    if prog > 0.05 {
        let canvas = &mut stage.canvas;
        let covers = [
            scene::BOOK_COVERS[2],
            scene::BOOK_COVERS[3],
            scene::BOOK_COVERS[5],
        ];
        for i in 0..layers {
            let y1 = stack_base_y - i * vol_h - rise;
            let y0 = y1 - vol_h;
            let inset = i * set.grown;
            let x0 = set.mascot.x - bw / 2 + inset;
            let x1 = set.mascot.x + bw / 2 - inset;
            let cover = covers[usize::try_from(i).unwrap_or(0) % covers.len()];
            // Slim warm notebook cover with prominent cream pages inset.
            canvas.fill((x0, y0), (x1, y1), scene::BOOK_PAGES);
            canvas.fill((x0, y0), (x1, y0 + 1), cover.mix(scene::WHITE, 0.18));
            canvas.fill((x0, y1 - 1), (x1, y1), cover);
            // Spine on alternating side.
            let spine_w = (3 * set.grown).max(2);
            if i % 2 == 0 {
                canvas.fill((x0, y0), (x0 + spine_w, y1), cover);
            } else {
                canvas.fill((x1 - spine_w, y0), (x1, y1), cover);
            }
        }
        // Small gold bookmark ribbon peeking out from the top page.
        let rx = set.mascot.x + bw / 2 - 4 * set.grown;
        canvas.fill(
            (rx, top_y - rise),
            (
                rx + set.grown,
                (top_y - rise + vol_h + set.grown).min(stack_base_y),
            ),
            scene::GOLD,
        );
    }

    (flinch, top_y)
}

/// Warm ambient glow around the stack and cool cyan glow around the `200K` frame.
fn draw_lights(stage: &mut Stage, set: &Set, stack_top: i32, overflows: bool) {
    let canvas = &mut stage.canvas;
    let size = f64::from(set.size);
    let frame_cx = f64::from(i32::midpoint(set.frame_left, set.frame_right));
    let frame_cy = f64::from(i32::midpoint(set.frame_top, set.floor_y));
    canvas.glow((frame_cx, frame_cy), 9.0 * size, scene::CTX_GLOW, 0.34);

    let stack_cy = f64::from(i32::midpoint(stack_top, set.mascot.y - 4 * set.size));
    let strength = if overflows { 0.42 } else { 0.24 };
    canvas.glow(
        (f64::from(set.mascot.x), stack_cy),
        8.5 * size,
        scene::LAMPLIGHT,
        strength,
    );
}

/// Gentle floating golden sparkles drifting around the book tower.
fn draw_sparkles(stage: &mut Stage, set: &Set, speech: &Speech, stack_top: i32, overflows: bool) {
    let count: u32 = if overflows { 10 } else { 4 };
    let beat = stage.now.beat;
    let canvas = &mut stage.canvas;
    let x_min = set.frame_left - 4 * set.grown;
    let x_max = (set.frame_right + 4 * set.grown).min(canvas.width() - 2);
    let y_min = stack_top.max(2);
    let y_max = (set.mascot.y - 4 * set.size).max(y_min + 4);

    for i in 0..count {
        let sx = x_min + (scatter(i * 5 + 1) * f64::from((x_max - x_min).max(1))) as i32;
        let base_y = y_min + (scatter(i * 5 + 2) * f64::from((y_max - y_min).max(1))) as i32;
        let phase = scatter(i * 5 + 3);
        let drift = if beat == 0 {
            0
        } else {
            ((phase.mul_add(6.0, beat as f64 / 700.0).sin()) * f64::from(set.grown)).round() as i32
        };
        let sy = (base_y + drift).clamp(1, y_max);
        if speech.covers((sx - 2, sy - 2), (sx + 3, sy + 3)) {
            continue;
        }
        let pulse = if beat == 0 {
            0.82
        } else {
            let wave = (beat as f64 / 1_200.0 + phase).fract();
            0.55f64.mul_add((-2.0f64).mul_add((wave - 0.5).abs(), 1.0), 0.45)
        };
        canvas.blend(sx, sy, scene::SPARKLE, pulse);
        if set.size >= 3 && i % 2 == 0 {
            canvas.blend(sx + 1, sy, scene::GOLD, pulse * 0.55);
            canvas.blend(sx, sy + 1, scene::GOLD, pulse * 0.55);
        }
    }
}

/// Clawd bracing under the stack with `Pose::Holding`, flinching on book lands
/// and speaking with voice strokes.
fn draw_narrator(stage: &mut Stage, set: &Set, delivery: &Delivery, flinch: bool) {
    let (t, beat) = (stage.now.t, stage.now.beat);
    let speaking = delivery.speaking(t);
    let nod = speaking.is_some_and(|since| since < 90);
    let pose = if flinch { Pose::Bracing } else { Pose::Holding };
    mascot::draw(&mut stage.canvas, set.mascot, set.size, pose, beat, nod);
    if flinch {
        let ((left, top), (right, _)) = mascot::body(set.mascot, set.size);
        for (x, dir) in [(left, -1), (right, 1)] {
            let x = x + dir * 3 * set.size;
            stage
                .canvas
                .fill((x - 1, top), (x + 1, top + 1), scene::SPARKLE);
            stage
                .canvas
                .blend(x + dir * 2, top + 2, scene::SPARKLE, 0.85);
        }
    }
    let open = match speaking {
        Some(since) => 0.45f64.mul_add((since as f64 / 110.0).min(1.0), 0.55),
        None if t < delivery.end => 0.0,
        None => 1.0,
    };
    // Only draw voice strokes when clear of the 200K badge on wide stages.
    if set.size >= 3 {
        mascot::voice(&mut stage.canvas, set.mascot, set.size, Side::Left, open);
    }
}
