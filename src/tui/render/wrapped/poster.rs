//! Card 9 (the poster): the year on one framed sheet. Its sentence, the type's
//! name in the largest letters that fit, every figure the year has in two
//! columns round Clawd, a bar of each model family's share of the tokens
//! across the whole width, and up to three folder names. A figure the year
//! lacks takes no place.

use ratatui::text::Line;

use super::super::super::theme::scene;
use super::super::super::wrapped::{
    Card, Delivery, HIDDEN_FOLDER, Persona, Poster, Share, Tone, count_text, mon_d, tokens_text,
};
use super::super::format::truncate;
use super::canvas::PX;
use super::letters::{Ink, Size};
use super::mascot::{self, Pose};
use super::pen::Spot;
use super::props;
use super::speech::{Align, Room, Speech};
use super::stage::Stage;
use crate::format::escape_control;

/// How long after the one before a figure shows, and how long it takes.
const FIGURE_EVERY_MS: u64 = 150;
const FIGURE_MS: u64 = 240;

/// How long the share bar takes to run across.
const BAR_MS: u64 = 700;

/// One figure of the year.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Figure {
    pub(super) value: String,
    pub(super) label: &'static str,
    pub(super) tone: Tone,
}

/// The poster's figures in two columns, each top down: the ones the year has,
/// nothing for the ones it lacks.
pub(super) fn figures(poster: &Poster) -> [Vec<Figure>; 2] {
    let figure = |value: String, label, tone| Figure { value, label, tone };
    let left = [
        poster
            .tokens
            .map(|tokens| figure(tokens_text(tokens), "tokens", Tone::Gold)),
        poster
            .streak
            .map(|days| figure(format!("{} days", count_text(days)), "in a row", Tone::Mint)),
        poster
            .prompts
            .map(|prompts| figure(count_text(prompts), "prompts", Tone::Cream)),
    ];
    let right = [
        poster.speed.map(|speed| {
            figure(
                format!("{} tok/s", count_text(speed)),
                "peak speed",
                Tone::Moon,
            )
        }),
        poster
            .model
            .as_ref()
            .map(|(model, creature)| figure(model.clone(), "main model", Tone::Family(*creature))),
        poster
            .day
            .map(|day| figure(mon_d(day), "that one day", Tone::Gold)),
    ];
    [
        left.into_iter().flatten().collect(),
        right.into_iter().flatten().collect(),
    ]
}

/// The folders' row: their names, or how many the poster keeps to itself;
/// `None` without a folder.
pub(super) fn folders_line(folders: &[String], hide_folders: bool) -> Option<String> {
    if !hide_folders {
        return (!folders.is_empty()).then(|| folders.join(" · "));
    }
    match folders.len() {
        0 => None,
        1 => Some(HIDDEN_FOLDER.to_owned()),
        2 => Some("two secret projects".to_owned()),
        _ => Some("three secret projects".to_owned()),
    }
}

/// The folder row within `room` cells: the private wording when hidden,
/// otherwise the escaped names with only the overlong ones cut with `…`.
fn folders_line_in(folders: &[String], hide_folders: bool, room: i32) -> Option<String> {
    if hide_folders {
        return folders_line(folders, true);
    }
    if folders.is_empty() || room <= 0 {
        return None;
    }
    let names: Vec<String> = folders.iter().map(|name| escape_control(name)).collect();
    fit_folders(&names, room)
}

/// The escaped folder names joined with ` · ` within `room` cells: names that
/// fit stay whole and the longest shorten with `…` until the row fits.
fn fit_folders(names: &[String], room: i32) -> Option<String> {
    let sep = " · ";
    let separators = i32::try_from(names.len().saturating_sub(1)).unwrap_or(0) * 3;
    let budget = room - separators;
    if budget <= 0 {
        return None;
    }
    let widths: Vec<i32> = names
        .iter()
        .map(|name| props::cells(&props::text(name, scene::GOLD)))
        .collect();
    let total = widths.iter().sum::<i32>();
    if total <= budget {
        return Some(names.join(sep));
    }
    let max = widths.iter().copied().max().unwrap_or(0);
    let cap = (1..=max)
        .rev()
        .find(|&cap| widths.iter().map(|&wide| wide.min(cap)).sum::<i32>() <= budget)?;
    let cut: Vec<String> = names
        .iter()
        .zip(&widths)
        .map(|(name, &wide)| {
            if wide > cap {
                truncate(name, usize::try_from(cap).unwrap_or(0))
            } else {
                name.clone()
            }
        })
        .collect();
    Some(cut.join(sep))
}

/// Each share as its label: the family and its whole percent of the full token
/// sum, which adds past `u64::MAX` across families.
pub(super) fn share_labels(shares: &[Share]) -> Vec<String> {
    let all = shares.iter().fold(0u128, |sum, share| {
        sum.saturating_add(u128::from(share.tokens))
    });
    shares
        .iter()
        .map(|share| {
            let percent = (u128::from(share.tokens) * 100 + all / 2)
                .checked_div(all)
                .unwrap_or(0);
            format!("{} {percent}%", share.family)
        })
        .collect()
}

/// The columns each kept share takes of `cols`: proportional to its tokens
/// with at least one cell each while they fit, the first `cols` shares kept in
/// order when they do not; the rounding left over widens the leading
/// equal-token shares.
pub(super) fn share_cols(shares: &[Share], cols: i32) -> Vec<i32> {
    let Ok(cols) = usize::try_from(cols) else {
        return Vec::new();
    };
    if shares.is_empty() || cols == 0 {
        return Vec::new();
    }
    let col = |wide: usize| i32::try_from(wide).unwrap_or(i32::MAX);
    if shares.len() > cols {
        return vec![1; cols];
    }
    let tokens: Vec<u128> = shares.iter().map(|s| u128::from(s.tokens)).collect();
    let total: u128 = tokens.iter().sum();
    if total == 0 {
        let each = cols / shares.len();
        let more = cols % shares.len();
        return (0..shares.len())
            .map(|i| col(each + usize::from(i < more)))
            .collect();
    }
    let mut active: Vec<usize> = (0..shares.len()).collect();
    let mut budget = cols;
    loop {
        let active_total: u128 = active.iter().map(|&i| tokens[i]).sum();
        if active_total == 0 {
            break;
        }
        let short: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| tokens[i] * u128::try_from(budget).unwrap_or(0) < active_total)
            .collect();
        if short.is_empty() {
            break;
        }
        for i in short {
            budget = budget.saturating_sub(1);
            active.retain(|&j| j != i);
        }
    }
    let mut wide = vec![1usize; shares.len()];
    let active_total: u128 = active.iter().map(|&i| tokens[i]).sum();
    if active.is_empty() {
        // Every share holds its single cell.
    } else if active_total == 0 {
        let each = budget / active.len();
        let more = budget % active.len();
        for (pos, &i) in active.iter().enumerate() {
            wide[i] = each + usize::from(pos < more);
        }
    } else {
        let budget128 = u128::try_from(budget).unwrap_or(0);
        for &i in &active {
            let share = (tokens[i] * budget128)
                .checked_div(active_total)
                .unwrap_or_default();
            wide[i] = usize::try_from(share).unwrap_or(1).max(1);
        }
        let used: usize = active.iter().map(|&i| wide[i]).sum();
        let leftover = budget.saturating_sub(used);
        let max_tokens = active.iter().map(|&i| tokens[i]).max().unwrap_or(0);
        let leaders: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&i| tokens[i] == max_tokens)
            .collect();
        for pos in 0..leftover {
            if let Some(&i) = leaders.get(pos % leaders.len()) {
                wide[i] += 1;
            }
        }
    }
    wide.into_iter().map(col).collect()
}

/// The poster's type in letters: the whole name, or the small `THE` beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Name {
    /// The leading `THE` set small beside a larger rest.
    pub(super) lead: Option<(&'static str, Size)>,
    pub(super) rest: (&'static str, Size),
    /// Pixel columns the whole name takes.
    pub(super) width: i32,
}

/// The ways `name` may be set within `avail` pixels, largest first: the whole
/// name, or the small leading `THE` beside the rest in a double-size face.
pub(super) fn name_plans(name: &'static str, avail: i32) -> Vec<Name> {
    let mut plans = Vec::new();
    let lead = name.strip_prefix("THE ");
    for size in [Size::Huge, Size::Large] {
        if let Some(wide) = props::lettered(name, size).filter(|wide| *wide <= avail) {
            plans.push(Name {
                lead: None,
                rest: (name, size),
                width: wide,
            });
        }
        if let (Some(rest), Some(lead_wide)) = (lead, props::lettered("THE", Size::Tight))
            && let Some(rest_wide) = props::lettered(rest, size)
        {
            let width = lead_wide + Size::Tight.space() + rest_wide;
            if width <= avail {
                plans.push(Name {
                    lead: Some(("THE", Size::Tight)),
                    rest: (rest, size),
                    width,
                });
            }
        }
    }
    for size in [Size::Display, Size::Small, Size::Tight] {
        if let Some(wide) = props::lettered(name, size).filter(|wide| *wide <= avail) {
            plans.push(Name {
                lead: None,
                rest: (name, size),
                width: wide,
            });
        }
    }
    plans
}

/// How the sheet's parts are set, top down, in cell rows.
struct Plan {
    /// The sentence in letters, or in normal text.
    said: Speech,
    /// The type's name and the letters it stands in.
    name: Option<Name>,
    name_row: i32,
    /// The letters the figures' values stand in; `None` for normal text. A
    /// value too wide for its column in them stands in smaller ones.
    values: Option<Size>,
    /// The pixels a column's values may run across.
    room: i32,
    figures_row: i32,
    /// Rows from one figure to the next.
    slot: i32,
    bar_row: i32,
    folders: Option<(i32, String)>,
}

/// Cell rows a line of `size` letters takes, tails and shadow included.
fn rows_of(size: Size) -> i32 {
    (size.cap() + size.tail() + PX - 1) / PX
}

/// Cell rows capitals in `size` letters take, their shadow included: what a
/// figure's value, with no descenders to reserve a tail for, holds.
fn ink_rows(size: Size) -> i32 {
    (size.cap() + size.scale() + PX - 1) / PX
}

/// Cell rows a type's name reserves: capitals alone above double size, whose
/// tails no name uses, and the whole line in the smaller sizes.
fn type_rows(size: Size) -> i32 {
    if size.scale() > 1 {
        ink_rows(size)
    } else {
        rows_of(size)
    }
}

/// The letters the figures' values may stand in, largest first.
const VALUE_SIZES: [Size; 3] = [Size::Display, Size::Small, Size::Tight];

/// The letters `value` stands in on a sheet set in `plan`: those, or the next
/// smaller that keep it within `room` pixels; `None` for normal text.
fn value_letters(value: &str, plan: Option<Size>, room: i32) -> Option<Size> {
    let plan = plan?;
    VALUE_SIZES
        .into_iter()
        .skip_while(|size| *size != plan)
        .find(|size| props::lettered(value, *size).is_some_and(|wide| wide <= room))
}

impl Plan {
    /// The largest figures, then the largest name, that leave every part its
    /// rows; `None` when even the smallest do not fit.
    fn of(poster: &Poster, stage: &Stage, columns: &[Vec<Figure>; 2]) -> Option<Self> {
        let hide = stage.hide_folders;
        let (cols, rows) = (stage.cols, stage.rows);
        let folders = folders_line_in(&poster.folders, hide, cols - 6);
        // The frame's two rows, the bar's two, and the folders' one.
        let under = 3 + i32::from(folders.is_some());
        let most = columns.iter().map(Vec::len).max().unwrap_or(0);
        let most = i32::try_from(most).unwrap_or(0);
        // A column's width: half the sheet less Clawd and the margins.
        let room = ((cols - 6 - 13 * stage.size / PX) / 2).max(8) * PX;
        let names = poster.persona.map(Persona::name);
        let name_plans: Vec<Option<Name>> = match names {
            Some(name) => name_plans(name, (cols - 6) * PX)
                .into_iter()
                .map(Some)
                .collect(),
            None => vec![None],
        };
        // Clawd's rows between the columns, his raised arms included.
        let host = (13 * stage.size / 2 + PX) / PX;
        for values in VALUE_SIZES.into_iter().map(Some).chain([None]) {
            for name in name_plans.iter().copied() {
                let slot = values.map_or(2, |size| ink_rows(size) + 1);
                let name_rows = name.map_or(0, |name| type_rows(name.rest.1));
                // The rows between the name and the bar: the taller of the
                // figures and Clawd.
                let body = (most * slot).max(host);
                let left = rows - 1 - under - name_rows - body;
                if left < 1 {
                    continue;
                }
                let speech = Room {
                    col: 3,
                    row: 1,
                    cols: cols - 6,
                    rows: left.min(rows_of(Size::Small).max(2)),
                };
                let Some(said) = Speech::fit(&poster.lines, hide, speech, Align::Centre) else {
                    continue;
                };
                let name_row = (said.bottom_y() + PX - 1) / PX;
                let figures_row = name_row + name_rows;
                let bar_row = rows - under;
                if figures_row + body > bar_row {
                    continue;
                }
                return Some(Self {
                    said,
                    name,
                    name_row,
                    values,
                    room,
                    figures_row,
                    slot,
                    bar_row,
                    folders: folders.map(|line| (rows - 2, line)),
                });
            }
        }
        None
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Poster(poster) = card else {
        return None;
    };
    let columns = figures(poster);
    let plan = Plan::of(poster, stage, &columns)?;
    let hide = stage.hide_folders;
    let delivery = Delivery::of(&poster.lines, hide);
    let width = stage.cols * PX;
    let size = stage.size;
    let grown = (size / 3).max(1);
    let host = Spot {
        x: width / 2 / PX * PX + i32::from(matches!(size % 4, 2 | 3)),
        y: plan.bar_row * PX,
    };

    sheet(stage, host);
    confetti(stage, &plan, host, grown);

    // The name, once the sentence is said.
    if let Some(name) = plan.name {
        let landed = stage.eased(delivery.end, FIGURE_MS);
        if landed > 0.0 {
            let drop = ((1.0 - landed) * 3.0).round() as i32;
            let top = plan.name_row * PX + drop;
            let (rest, size) = name.rest;
            let left = (width - name.width) / 2;
            let gold = Ink {
                paint: scene::GOLD,
                alpha: landed,
                shadow: true,
            };
            match name.lead {
                Some((lead, lead_size)) => {
                    let cream = Ink {
                        paint: scene::CREAM,
                        alpha: landed,
                        shadow: true,
                    };
                    let lead_top = top + (size.cap() - lead_size.cap());
                    props::letter(&mut stage.canvas, (left, lead_top), lead, lead_size, cream);
                    let rest_wide = props::lettered(rest, size).unwrap_or(0);
                    let at = (left + name.width - rest_wide, top);
                    props::letter(&mut stage.canvas, at, rest, size, gold);
                }
                None => {
                    props::letter(&mut stage.canvas, (left, top), rest, size, gold);
                }
            }
        }
    }

    // The figures, one after another, left column first.
    let first = delivery.end + FIGURE_MS;
    let mut nth: u64 = 0;
    for (side, column) in columns.iter().enumerate() {
        for (place, figure) in (0..).zip(column) {
            let shown = stage.eased(first + nth * FIGURE_EVERY_MS, FIGURE_MS);
            nth += 1;
            if shown <= 0.0 {
                continue;
            }
            let row = plan.figures_row + place * plan.slot;
            draw_figure(stage, &plan, figure, side == 1, row, shown);
        }
    }
    let after = first + nth * FIGURE_EVERY_MS;

    bar(stage, poster, plan.bar_row, after);
    if let Some((row, line)) = plan.folders.as_ref()
        && stage.now.t >= after
    {
        props::centred(
            &mut stage.canvas,
            (0, width / PX),
            *row,
            props::text(line, scene::GOLD),
        );
    }

    let pose = if stage.now.t < after + BAR_MS {
        Pose::Speaking
    } else {
        Pose::Cheering
    };
    let jump = stage.eased(delivery.end, 480);
    let height = (jump * std::f64::consts::PI).sin() * f64::from(size);
    let foot = Spot {
        y: host.y - height.round() as i32,
        ..host
    };
    mascot::draw(&mut stage.canvas, foot, size, pose, stage.now.beat, false);
    plan.said.draw(&mut stage.canvas, &delivery, stage.now.t);
    Some(mascot::heart(host, size))
}

/// The sheet: a dusk sky inside a gilt frame.
fn sheet(stage: &mut Stage, host: Spot) {
    let (width, height) = (stage.cols * PX, stage.rows * PX);
    let canvas = &mut stage.canvas;
    let [high, low] = scene::POSTER_SKY;
    let deep = f64::from(height.max(1));
    let source = host.y - 3 * stage.size;
    canvas.backdrop(0, height, |col, middle| {
        let dx = f64::from(col * PX - host.x) * 0.45;
        let dy = f64::from(source) - middle;
        let wash = high.mix(low, middle / deep);
        let angle = dx.atan2(dy);
        let ray = (angle * 16.0).cos().max(0.0);
        let reach = (1.0 - dx.hypot(dy) / deep).max(0.0);
        wash.lit(scene::LAMP, reach * ray.mul_add(0.22, 0.13))
    });
    canvas.vignette(0.34);
    // The frame: a bright line inside a darker one, a pixel row each.
    for (inset, paint) in [(0, scene::POSTER_RIM_DARK), (1, scene::POSTER_RIM)] {
        let (x0, y0, x1, y1) = (PX + inset, inset, width - PX - inset, height - inset);
        for x in x0..x1 {
            let u = f64::from(x) / f64::from(width);
            let shine = |at: f64| paint.lit(scene::LAMP_RIM, (u - at).abs().mul_add(-5.0, 1.0));
            if inset == 0 {
                canvas.fill((x, y0), (x + 1, y0 + 1), shine(0.72));
            }
            canvas.fill((x, y1 - 1), (x + 1, y1), shine(0.23));
        }
        canvas.fill((x0, y0), (x0 + 1, y1), paint);
        canvas.fill((x1 - 1, y0), (x1, y1), paint);
    }
}

/// One figure from cell row `row`: its value in letters or bold text, set on
/// the last rows of its place, and its label under it.
fn draw_figure(stage: &mut Stage, plan: &Plan, figure: &Figure, right: bool, row: i32, shown: f64) {
    let cols = stage.cols;
    let paint = scene::tone(figure.tone);
    let canvas = &mut stage.canvas;
    let label = props::text(figure.label, scene::MOONLIT.shaded(0.25));
    // The label's row: under the tallest letters the sheet's values take.
    let under = row + plan.slot - 1;
    match value_letters(&figure.value, plan.values, plan.room) {
        Some(size) => {
            let across = props::lettered(&figure.value, size).unwrap_or(0);
            let x = if right {
                (cols - 3) * PX - across
            } else {
                3 * PX
            };
            let ink = Ink {
                paint,
                alpha: shown,
                shadow: true,
            };
            let top = (under - ink_rows(size)) * PX;
            props::letter(canvas, (x, top), &figure.value, size, ink);
        }
        None => {
            let cells = usize::try_from(plan.room / PX).unwrap_or(0);
            let value = props::text(&truncate(&escape_control(&figure.value), cells), paint);
            if right {
                props::flush_right(canvas, cols - 4, under - 1, value);
            } else {
                canvas.label(3, under - 1, value);
            }
        }
    }
    if shown < 1.0 {
        return;
    }
    if right {
        props::flush_right(canvas, cols - 4, under, label);
    } else {
        canvas.label(3, under, label);
    }
}

struct ShareLabel {
    segment: i32,
    room: i32,
    line: Line<'static>,
}

/// A gauge has only one fill colour. Each segment here determines when
/// its label appears, not where it sits in the legend.
fn bar(stage: &mut Stage, poster: &Poster, row: i32, start: u64) {
    let run = stage.eased(start, BAR_MS);
    if poster.shares.is_empty() || run <= 0.0 {
        return;
    }
    let (from, to) = (2, stage.cols - 2);
    let reach = from + (f64::from(to - from) * run).round() as i32;
    let widths = share_cols(&poster.shares, to - from);
    let labels = share_labels(&poster.shares);
    let mut col = from;
    let mut legend = Vec::with_capacity(widths.len());
    let mut previous = None;
    // The canvas smooths one cell beside text. Leave that cell at each rim
    // and count the trailing space with each label, including the last.
    let mut spare = to - from - 1;
    for ((share, wide), label) in poster
        .shares
        .iter()
        .zip(widths.iter().copied())
        .zip(labels.iter().take(widths.len()))
    {
        let tint = scene::poster_tint(share.creature, previous);
        let fill = scene::poster_fill(tint);
        previous = Some(fill);
        let next = col + wide;
        stage.canvas.fill(
            (col * PX, (row + 1) * PX),
            (next.min(reach) * PX, (row + 2) * PX),
            fill,
        );
        let line = props::text(label, scene::poster_ink(tint));
        let room = props::cells(&line).saturating_add(1);
        legend.push(ShareLabel {
            segment: col,
            room,
            line,
        });
        col = next;
        spare -= room;
        // Removing the widest frees at least the space just spent and
        // keeps the most names, favouring earlier shares on ties.
        if spare < 0
            && let Some((widest, _)) = legend.iter().enumerate().max_by_key(|(_, tag)| tag.room)
        {
            spare += legend.remove(widest).room;
        }
    }

    // Widen the one-cell gaps to at most three. Include unrevealed labels
    // when centring the group so the visible ones stay put.
    let gaps = i32::try_from(legend.len().saturating_sub(1)).unwrap_or(0);
    let extra = spare.checked_div(gaps).unwrap_or(0).min(2);
    let mut x = from + 1 + (spare - gaps * extra) / 2;
    for label in legend {
        if label.segment >= reach {
            break;
        }
        stage.canvas.label(x, row, label.line);
        x += label.room + extra;
    }
}

/// A few bright specks round the name, twinkling once the card stands.
fn confetti(stage: &mut Stage, plan: &Plan, host: Spot, grown: i32) {
    let (width, beat) = (stage.cols * PX, stage.now.beat);
    let tints = [scene::GOLD, scene::MINT, scene::PINK, scene::MOONLIT];
    let band = (plan.figures_row * PX, host.y - 2 * PX);
    let span = (band.1 - band.0).max(1);
    for speck in 0..44u32 {
        let x = (props::scatter(speck + 7) * f64::from(width - 12)) as i32 + 6;
        let drift = (beat as f64 / 4_600.0 + props::scatter(speck + 131)).fract();
        let y = band.0 + (drift * f64::from(span)) as i32;
        let middle = (x - width / 2).abs();
        if middle > 12 * stage.size && y >= band.0 + span / 4 {
            continue;
        }
        let lit = if beat == 0 {
            0.7
        } else {
            0.3f64.mul_add((beat as f64 / 700.0 + f64::from(speck)).sin(), 0.6)
        };
        let tint = tints
            .get(speck as usize % tints.len())
            .copied()
            .unwrap_or(scene::GOLD);
        stage
            .canvas
            .veil((x, y), (x + 2 * grown, y + grown), tint, lit);
    }
}
