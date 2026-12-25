//! Tokens tab — global Claude Code token usage read from `~/.claude`. Claude
//! Code only: a codex session writes no transcript here, so its spend is
//! absent from every figure below rather than folded in silently.
//! (the frozen stats base + recent transcript top-up; see `crate::tokens`).
//!
//! Two views. The **dashboard** (landing page) is a fixed grid of bordered
//! cards — today, lifetime totals, daily trend, top models, token composition,
//! hour-of-day, and activity — so each metric reads on its own rather than as
//! one long scroll. The **Models** master-detail (reached with `⏎`) drills into
//! a single model. All figures are global across every model/provider Claude
//! Code has run — the on-disk pool is shared across clauth profiles, not
//! per-account.
//!
//! Both views obey the [`TokenPeriod`] lens (`t` / action menu): `lifetime`
//! is the untouched all-time dashboard; `daily`/`weekly`/`monthly` scope the
//! cards to the current calendar bucket and re-bucket the trend rows. Where
//! the data can't follow — pre-cutoff days publish no cache/in-out split —
//! cards fall back to lifetime (badged) and costs render as `+`-marked floors.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::super::app::{
    App, CardKind, StatusFocus, TokenFilter, TokenPeriod, TokenView, follow_dash_focus,
    token_period_models,
};
use super::super::theme;
use super::format::{fixed, spinner_frame};
use super::panes::{
    danger_hint_lines, draw_scrollbar, draw_selector_list, empty_state, master_detail, meta_line,
    picker_row, section_box, section_box_loading, section_box_verbatim,
};
use crate::format::{format_pct, group_thousands};
use crate::pricing::{HourTokens, PriceTable, SpeedMode};
use crate::tokens::{
    DaySummary, ModelTokens, PeriodDay, PeriodModel, TokenStats, bucket_activity, bucket_start,
    bucket_tokens, current_bucket_bounds, effective_cache_basis, is_anthropic, model_display_name,
    today_date,
};

/// Key column width for label:value rows (`sessions` (8) + a 2-cell gap).
const KEY_W: usize = 10;
/// Dashboard content-width ceiling: past this the percentage-split cards
/// stretch their edge-anchored figures into scattered fragments with a dead
/// middle, so the spare columns split evenly around a centered dashboard.
const DASH_MAX_W: u16 = 120;
/// Wider key column for the spelled-out `cache read`/`cache write` rows
/// (composition card + per-model detail): `cache write` (11) + 1 trailing space,
/// so every label keeps a gap before its bar/value and the columns stay aligned.
const WIDE_KEY_W: usize = 12;
/// Block-glyph ramp for the vertical bar charts, low → high (top partial cell).
const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
/// Hour-of-day card outer width: 24 hour buckets + 4 (border + 1-col padding
/// each side), so the fixed-width chart fills the box exactly.
const HOUR_BOX_W: u16 = 28;

pub(super) fn draw(frame: &mut Frame<'_>, area: Rect, app: &App) {
    match app.token_view {
        TokenView::Dashboard => draw_dashboard(frame, area, app),
        TokenView::Models => draw_models(frame, area, app),
    }
}

// ── shared formatters ──────────────────────────────────────────────────────

/// Compact human count: `2.74B`, `186M`, `33.7M`, `12.3K`, `945`.
pub(super) fn fmt_count(n: u64) -> String {
    let f = n as f64;
    let (v, suffix) = if f >= 1e12 {
        (f / 1e12, "T")
    } else if f >= 1e9 {
        (f / 1e9, "B")
    } else if f >= 1e6 {
        (f / 1e6, "M")
    } else if f >= 1e3 {
        (f / 1e3, "K")
    } else {
        return n.to_string();
    };
    if v >= 100.0 {
        format!("{v:.0}{suffix}")
    } else if v >= 10.0 {
        format!("{v:.1}{suffix}")
    } else {
        format!("{v:.2}{suffix}")
    }
}

/// Full USD with 2–3 decimal precision and `,`-grouped thousands: `$12,345.67`,
/// `$340.00`, `$12.50`, `$0.340`, `<$0.001`, `$0`. No K/M/B suffix — the whole
/// figure is shown, two decimals from a dollar up and three below.
pub(super) fn fmt_money(usd: f64) -> String {
    if usd <= 0.0 {
        return "$0".to_string();
    }
    if usd >= 1.0 {
        format!("${}", group_thousands(usd, 2))
    } else {
        // Sub-dollar: 3 decimals. Format first, then floor — any positive value
        // that rounds to $0.000 (incl. 0.0005 under round-half-to-even) shows
        // `<$0.001` rather than a misleading zero.
        let s = format!("${usd:.3}");
        if s == "$0.000" {
            "<$0.001".to_string()
        } else {
            s
        }
    }
}

/// Cost value style — gives the API-equivalent figures one identity across the
/// tab, distinct from the accent-bold token headline.
fn money_style() -> Style {
    Style::default().fg(theme::accent_2_color())
}

/// A `label  $cost` row. Shows `—` when no price table has loaded yet, and a
/// trailing `+` when the figure is a floor rather than a total — some models
/// carry tokens but no matching rate, or the caller knows the token set itself
/// is incomplete.
fn cost_line(label: &str, cost: Option<(f64, bool)>) -> Line<'static> {
    let value = match cost {
        Some((usd, floor)) => {
            let mut s = fmt_money(usd);
            if floor {
                s.push('+');
            }
            s
        }
        None => "—".to_string(),
    };
    Line::from(vec![key(label), Span::styled(value, money_style())])
}

// ── cost resolution (dated + hourly rates) ──────────────────────────────────

/// Per-bucket USD cost (input/output/cache) of one model over some window —
/// the model-detail card's breakdown.
#[derive(Debug, Clone, Copy, Default)]
struct CostSplit {
    input: f64,
    output: f64,
    cache: f64,
}

impl CostSplit {
    fn add(&mut self, other: Self) {
        self.input += other.input;
        self.output += other.output;
        self.cache += other.cache;
    }

    fn total(&self) -> f64 {
        self.input + self.output + self.cache
    }
}

/// One model's period cost: the USD sum plus how many token-bearing days were
/// priced nowhere (a floor marker).
pub(crate) struct PeriodCost {
    pub(crate) usd: f64,
    pub(crate) unpriced: usize,
}

/// Token total of one hour bucket (the cache-inclusive count — cost prices
/// every bucket).
fn hour_total(h: &HourTokens) -> u64 {
    h.input
        .saturating_add(h.output)
        .saturating_add(h.cache_read)
        .saturating_add(h.cache_create)
}

/// Token total of one period day: its hourly buckets when carried, else the
/// flat split.
fn day_tokens(d: &PeriodDay) -> u64 {
    match &d.hours {
        Some(hours) => hours.iter().map(hour_total).sum(),
        None => d.split.total(),
    }
}

/// Fold per-model cost contributions into `(total_usd, floor)`: a `None` cost
/// with nonzero tokens marks the summed figure as a floor (`+`).
fn priced_total<I>(contribs: I) -> (f64, bool)
where
    I: IntoIterator<Item = (Option<f64>, u64)>,
{
    let mut total = 0.0;
    let mut floor = false;
    for (cost, tokens) in contribs {
        match cost {
            Some(c) => total += c,
            None if tokens > 0 => floor = true,
            None => {}
        }
    }
    (total, floor)
}

/// Today-card cost: each model's hourly buckets priced through `cost_day` at
/// today's date, so peak/off-peak hours each carry their own rate. `None` (the
/// `—` dash) until a table loads; the `+` floor marks models with tokens but
/// no matching rate.
fn today_cost(prices: Option<&PriceTable>, t: &DaySummary) -> Option<(f64, bool)> {
    let p = prices?;
    Some(priced_total(t.model_hours.iter().map(|m| {
        (
            p.cost_day(&m.model, &t.date, &m.hours),
            m.hours.iter().map(hour_total).sum(),
        )
    })))
}

/// Lifetime TOTAL card cost: each model's aggregate priced at today's hour-0
/// rate — an at-latest-rates approximation, since the card spans all days
/// (per-day exactness lives in the day/period views). `None` (the `—` dash)
/// until a table loads.
fn lifetime_cost(prices: Option<&PriceTable>, models: &[ModelTokens]) -> Option<(f64, bool)> {
    let p = prices?;
    let today = today_date();
    Some(priced_total(
        models.iter().map(|m| (p.cost_at(m, &today, 0), m.total())),
    ))
}

/// Cost split of one flat aggregate at `(date, hour)`: the fast subset at the
/// model's fast rate, the remainder at the standard one. The date-less branch
/// of [`day_cost_split`] (a v1-ledger / stats-cache day, the documented
/// un-houred-day approximation) and of [`model_detail_cost`] price through
/// this.
fn flat_cost_split(p: &PriceTable, split: &ModelTokens, date: &str, hour: u8) -> Option<CostSplit> {
    flat_cost_split_on_row(p, split, date, date, hour)
}

/// [`flat_cost_split`] with the rate row picked on `row_date`
/// ([`PriceTable::rate_on_row_of`]).
fn flat_cost_split_on_row(
    p: &PriceTable,
    split: &ModelTokens,
    row_date: &str,
    date: &str,
    hour: u8,
) -> Option<CostSplit> {
    let r = p.rate_on_row_of(&split.model, row_date, date, hour, SpeedMode::Standard)?;
    let mut s = CostSplit {
        input: split.input.saturating_sub(split.fast_input) as f64 * r.input,
        output: split.output.saturating_sub(split.fast_output) as f64 * r.output,
        cache: split.cache_read.saturating_sub(split.fast_cache_read) as f64 * r.cache_read
            + split.cache_create.saturating_sub(split.fast_cache_create) as f64 * r.cache_write,
    };
    let (fast_in, fast_out, fast_cr, fast_cc) = (
        split.fast_input,
        split.fast_output,
        split.fast_cache_read,
        split.fast_cache_create,
    );
    if (fast_in, fast_out, fast_cr, fast_cc) != (0, 0, 0, 0) {
        let r = p.rate_on_row_of(&split.model, row_date, date, hour, SpeedMode::Fast)?;
        s.input += fast_in as f64 * r.input;
        s.output += fast_out as f64 * r.output;
        s.cache += fast_cr as f64 * r.cache_read + fast_cc as f64 * r.cache_write;
    }
    Some(s)
}

/// Per-bucket USD cost of one model-day. Hour-bearing days price each hour at
/// its own `(date, hour)` rate — the buckets' fast subset at the model's fast
/// rate, the remainder at the standard one; a day with no hours (v1-ledger /
/// stats-cache rows) prices its flat split at the day's hour-0 (default-tier)
/// rate, its fast subset at the fast rate. Mirrors `PriceTable::cost_day`'s
/// math per bucket, which the pricing module's total-only API cannot return.
fn day_cost_split(p: &PriceTable, day: &PeriodDay) -> Option<CostSplit> {
    day_cost_split_at(p, day, &day.date)
}

/// [`day_cost_split`] with the rate row picked on `row_date` instead of the
/// day's own: the back-dating path prices a day older than the model's first
/// rate row at that row's rates, the day's own weekday and hours selecting
/// its tier.
fn day_cost_split_at(p: &PriceTable, day: &PeriodDay, row_date: &str) -> Option<CostSplit> {
    let model = &day.split.model;
    match &day.hours {
        Some(hours) => {
            let mut s = CostSplit::default();
            for (hour, h) in hours.iter().enumerate() {
                let hour = hour as u8;
                let (fast_in, fast_out, fast_cr, fast_cc) = h.fast();
                if (fast_in, fast_out, fast_cr, fast_cc) != (0, 0, 0, 0) {
                    let r = p.rate_on_row_of(model, row_date, &day.date, hour, SpeedMode::Fast)?;
                    s.input += fast_in as f64 * r.input;
                    s.output += fast_out as f64 * r.output;
                    s.cache += fast_cr as f64 * r.cache_read + fast_cc as f64 * r.cache_write;
                }
                let (std_in, std_out, std_cr, std_cc) = h.standard();
                if (std_in, std_out, std_cr, std_cc) != (0, 0, 0, 0) {
                    let r =
                        p.rate_on_row_of(model, row_date, &day.date, hour, SpeedMode::Standard)?;
                    s.input += std_in as f64 * r.input;
                    s.output += std_out as f64 * r.output;
                    s.cache += std_cr as f64 * r.cache_read + std_cc as f64 * r.cache_write;
                }
            }
            Some(s)
        }
        None => flat_cost_split_on_row(p, &day.split, row_date, &day.date, 0),
    }
}

/// One model's period days priced: the USD sum, how many token-bearing days
/// were priced nowhere, whether any day priced, and whether a pre-first-row
/// fallback (`first_day`) contributed.
#[derive(Default)]
struct DayCosts {
    usd: f64,
    unpriced: usize,
    priced: bool,
    backdated: bool,
}

/// Price `m`'s period days the way [`period_cost`] does. With `first_day`
/// (`PriceTable::first_rate_day`), a token-bearing day dated before it is
/// retried at that day's rates — the model's first rate row — instead of
/// counting unpriced; a day it still cannot price stays unpriced. Only a
/// token-bearing day marks the fallback: a day with no tokens carries no cost
/// to attribute to it.
fn cost_days(p: &PriceTable, m: &PeriodModel, first_day: Option<&str>) -> DayCosts {
    let mut out = DayCosts::default();
    for d in &m.days {
        if let Some(s) = day_cost_split(p, d) {
            out.usd += s.total();
            out.priced = true;
            continue;
        }
        if day_tokens(d) == 0 {
            continue;
        }
        match first_day.filter(|first| d.date.as_str() < *first) {
            Some(first) => match day_cost_split_at(p, d, first) {
                Some(s) => {
                    out.usd += s.total();
                    out.priced = true;
                    out.backdated = true;
                }
                None => out.unpriced += 1,
            },
            None => out.unpriced += 1,
        }
    }
    out
}

/// One model's cost across its period days. `None` (the unpriced dash) when no
/// token-bearing day has a rate; `unpriced` counts token-bearing days priced
/// nowhere, marking the figure as a floor.
fn period_cost(p: &PriceTable, m: &PeriodModel) -> Option<PeriodCost> {
    if m.days.is_empty() {
        // Lifetime rows carry no dates (`PeriodModel::from_full`): priced at
        // the latest rate — an at-latest-rates approximation (per-day
        // exactness lives in the day/period views).
        return p
            .cost_at(&m.split, &today_date(), 0)
            .map(|usd| PeriodCost { usd, unpriced: 0 });
    }
    let costs = cost_days(p, m, None);
    costs.priced.then_some(PeriodCost {
        usd: costs.usd,
        unpriced: costs.unpriced,
    })
}

/// [`period_cost`] over date-bearing days, with the wrapped recap's pricing of
/// a day older than the model's first rate row: `first_day` is that row's day
/// (`PriceTable::first_rate_day`), and such a day prices at the row's rates
/// instead of counting unpriced. The flag is `true` when at least one day took
/// those rates. Lifetime rows (no days) have no such day and read `None`.
pub(crate) fn period_cost_backdated(
    p: &PriceTable,
    m: &PeriodModel,
    first_day: Option<&str>,
) -> Option<(PeriodCost, bool)> {
    if m.days.is_empty() {
        return None;
    }
    let costs = cost_days(p, m, first_day);
    costs.priced.then_some((
        PeriodCost {
            usd: costs.usd,
            unpriced: costs.unpriced,
        },
        costs.backdated,
    ))
}

/// The scoped-window card's cost: per-model per-day sums. The `+` floor marks
/// an incomplete split window or any token-bearing day priced nowhere.
fn window_cost(
    prices: Option<&PriceTable>,
    rows: &[PeriodModel],
    incomplete: bool,
) -> Option<(f64, bool)> {
    let p = prices?;
    let mut usd = 0.0;
    let mut floor = incomplete;
    for m in rows {
        match period_cost(p, m) {
            Some(c) => {
                usd += c.usd;
                floor |= c.unpriced > 0;
            }
            None => {
                floor |= m.days.iter().any(|d| day_tokens(d) > 0)
                    || (m.days.is_empty() && m.split.total() > 0);
            }
        }
    }
    Some((usd, floor))
}

/// The detail card's per-bucket cost: per-day sums at each day's dated rate,
/// or the aggregate at today's hour-0 rate for date-less `from_full` rows
/// (the lifetime card is an at-latest-rates approximation, the fast subset at
/// the fast rate). `unpriced` counts token-bearing days priced nowhere (the
/// total renders as a `+` floor).
fn model_detail_cost(p: &PriceTable, m: &PeriodModel) -> Option<(CostSplit, usize)> {
    if m.days.is_empty() {
        return flat_cost_split(p, &m.split, &today_date(), 0).map(|s| (s, 0));
    }
    let mut split = CostSplit::default();
    let mut unpriced = 0usize;
    let mut priced = false;
    for d in &m.days {
        match day_cost_split(p, d) {
            Some(s) => {
                split.add(s);
                priced = true;
            }
            None if day_tokens(d) > 0 => unpriced += 1,
            None => {}
        }
    }
    priced.then_some((split, unpriced))
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// `2026-01-18[...]` → `jan 18`. Degrades to the raw string when too short.
fn short_date(ymd: &str) -> String {
    if ymd.len() < 10 {
        return ymd.to_string();
    }
    let month: usize = ymd[5..7].parse().unwrap_or(1);
    let day: u32 = ymd[8..10].parse().unwrap_or(0);
    let mon = MONTHS.get(month.saturating_sub(1)).copied().unwrap_or("?");
    format!("{mon} {day}")
}

/// `2026-06[-..]` → `jun`. Degrades to the raw string when too short.
fn month_label(ymd: &str) -> String {
    if ymd.len() < 7 {
        return ymd.to_string();
    }
    let month: usize = ymd[5..7].parse().unwrap_or(1);
    MONTHS
        .get(month.saturating_sub(1))
        .copied()
        .unwrap_or("?")
        .to_string()
}

/// Four-cell bouncing block for the full-width indeterminate spinner.
const INDET_BLOCK: usize = 4;

/// Height-aware vertical block-bar chart: one `cell_w`-wide column per value
/// (`gap` blank cells between columns), `height` rows tall, linear-scaled to
/// the slice max, `fill`-colored. Full `█` blocks stack from the bottom; a
/// bar's top cell is a partial `▁`..`▇` glyph when the value doesn't land on
/// an exact 8th of a row. A nonzero value always keeps the `▁` floor cell, so
/// a real day never renders blank. An all-zero slice renders a flat `▁`
/// baseline. Bars are centered within `width`. Rows are top→bottom.
fn bar_chart(
    vals: &[u64],
    width: usize,
    height: usize,
    fill: Style,
    cell_w: usize,
    gap: usize,
) -> Vec<Line<'static>> {
    bar_chart_scaled(vals, width, height, fill, false, cell_w, gap)
}

/// `bar_chart` on a square-root scale, for outlier-heavy time series: linear
/// let one 982M day flatten months of normal use to sub-cell noise, and the
/// p95 hard-clip that replaced it rendered every above-cap day as an identical
/// full-height wall. sqrt keeps ordering and the peak cluster's shape while
/// quiet days stay readable; heights aren't proportional to values, so the
/// peak caption names the true max.
fn bar_chart_sqrt(
    vals: &[u64],
    width: usize,
    height: usize,
    fill: Style,
    cell_w: usize,
    gap: usize,
) -> Vec<Line<'static>> {
    bar_chart_scaled(vals, width, height, fill, true, cell_w, gap)
}

fn bar_chart_scaled(
    vals: &[u64],
    width: usize,
    height: usize,
    fill: Style,
    sqrt: bool,
    cell_w: usize,
    gap: usize,
) -> Vec<Line<'static>> {
    if height == 0 || vals.is_empty() {
        return Vec::new();
    }
    let max = vals.iter().copied().max().unwrap_or(0);
    // Height of each bar in eighth-cells (0..=height*8). No data → a flat 1/8
    // baseline so an idle window still shows a floor rather than blank space.
    let row_cap = (height * 8) as f64;
    let eighths: Vec<usize> = if max == 0 {
        vec![1; vals.len()]
    } else {
        vals.iter()
            .map(|&v| {
                let ratio = v as f64 / max as f64;
                let scaled = if sqrt { ratio.sqrt() } else { ratio };
                let e = (scaled * row_cap).round() as usize;
                if v > 0 { e.max(1) } else { e }
            })
            .collect()
    };
    let chart_w = vals.len() * cell_w + vals.len().saturating_sub(1) * gap;
    let pad = width.saturating_sub(chart_w) / 2;
    (0..height)
        .map(|row| {
            // Row 0 is the top; count each bar's filled cells up from the bottom.
            let from_bottom = height - row; // 1..=height
            let mut s = String::with_capacity(chart_w * 3);
            for (i, &e) in eighths.iter().enumerate() {
                if i > 0 {
                    s.extend(std::iter::repeat_n(' ', gap));
                }
                let full = e / 8;
                let rem = e % 8;
                let ch = if from_bottom <= full {
                    '█'
                } else if from_bottom == full + 1 && rem > 0 {
                    SPARK[rem - 1]
                } else {
                    ' '
                };
                s.extend(std::iter::repeat_n(ch, cell_w));
            }
            Line::from(vec![Span::raw(" ".repeat(pad)), Span::styled(s, fill)])
        })
        .collect()
}

/// Column layout for `n` buckets across `width` cells: `(cell_w, gap)`.
/// Buckets widen to multi-cell bars with a 1-cell gap once every one can hold
/// ≥ 2 cells — discrete, countable bars instead of a thin centered blob —
/// capped at 8 wide so a handful of monthly buckets doesn't render as walls.
/// Falls back to dense 1-cell contiguous columns when the buckets outnumber
/// the space.
fn bucket_layout(n: usize, width: usize) -> (usize, usize) {
    // Widest cell satisfying n*cell + (n-1) gaps <= width; empty series → thin.
    let cell = (width + 1)
        .checked_div(n)
        .map_or(0, |c| c.saturating_sub(1))
        .min(8);
    if cell >= 2 { (cell, 1) } else { (1, 0) }
}

/// Month labels under a dated bucket axis: one at the first visible bucket,
/// then at each bucket opening a new month. A label that would run into the
/// previous one is skipped (dense daily axes keep them ~a month apart anyway).
fn month_ticks(dates: &[&str], width: usize, cell_w: usize, gap: usize) -> Line<'static> {
    let chart_w = dates.len() * cell_w + dates.len().saturating_sub(1) * gap;
    let pad = width.saturating_sub(chart_w) / 2;
    let mut out = String::new();
    let mut prev_month = "";
    for (i, date) in dates.iter().enumerate() {
        if date.len() < 7 || date[5..7] == *prev_month {
            continue;
        }
        prev_month = &date[5..7];
        let col = i * (cell_w + gap);
        if !out.is_empty() && col < out.chars().count() + 1 {
            continue;
        }
        out.push_str(&" ".repeat(col - out.chars().count()));
        out.push_str(&month_label(date));
    }
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(out, theme::faint()),
    ])
}

/// Full-width indeterminate spinner: a 4-cell `ACCENT` `█` block
/// bouncing across a `░` `LINE` track inside a `[ ]` `LINE` frame, `label`
/// trailing in `TEXT_DIM`. Position is a triangle wave over `tick` so it rides
/// the app's one 80ms tick clock (no second timer).
fn indeterminate_bar(tick: u64, track: usize, label: &str) -> Line<'static> {
    let max = track.saturating_sub(INDET_BLOCK);
    let pos = if max == 0 {
        0
    } else {
        let period = 2 * max;
        let phase = (tick as usize) % period;
        if phase <= max { phase } else { period - phase }
    };
    let after = track.saturating_sub(pos + INDET_BLOCK);
    Line::from(vec![
        Span::styled("[", theme::line()),
        Span::styled("░".repeat(pos), theme::line()),
        Span::styled("█".repeat(INDET_BLOCK.min(track)), theme::accent()),
        Span::styled("░".repeat(after), theme::line()),
        Span::styled("]", theme::line()),
        Span::styled(format!("  {label}"), theme::dim()),
    ])
}

/// Full-width determinate progress run — bare `█`/`░` per the contract (the
/// `[ ]` frame is the indeterminate variant's tell), label trailing in dim.
fn determinate_bar(done: usize, total: usize, track: usize, label: &str) -> Line<'static> {
    let filled = (done * track).checked_div(total).unwrap_or(0).min(track);
    Line::from(vec![
        Span::styled("█".repeat(filled), theme::accent()),
        Span::styled("░".repeat(track.saturating_sub(filled)), theme::line()),
        Span::styled(format!("  {label}"), theme::dim()),
    ])
}

/// `█`×filled + `░`×rest, `value` scaled against `max`, in `fill`.
fn hbar(value: u64, max: u64, width: usize, fill: Style) -> Vec<Span<'static>> {
    let filled = if max == 0 {
        0
    } else {
        (((value as f64 / max as f64) * width as f64).round() as usize).min(width)
    };
    vec![
        Span::styled("█".repeat(filled), fill),
        Span::styled(
            "░".repeat(width.saturating_sub(filled)),
            theme::line_strong(),
        ),
    ]
}

/// Fixed-width key span in the dim+bold label style — left-justified to `KEY_W`
/// so values/bars in adjacent rows line up regardless of label length.
fn key(label: &str) -> Span<'static> {
    Span::styled(format!("{label:<KEY_W$}"), theme::label())
}

/// Inner content width of a card (`section_box` border + 1-col horizontal padding).
fn inner_w(area: Rect) -> usize {
    (area.width as usize).saturating_sub(4)
}

/// Inner content height of a card (top + bottom border rows).
fn inner_h(area: Rect) -> usize {
    (area.height as usize).saturating_sub(2)
}

/// Last `width`-bounded tail of a chronological slice (the recent days).
fn trail<T>(items: &[T], width: usize) -> &[T] {
    let n = items.len().min(width.max(1));
    &items[items.len().saturating_sub(n)..]
}

/// Total display columns of a span run.
fn span_w(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

/// A row with `left` flush to the start and `right` flush to `width`, the gap
/// filled with spaces. Alignment + color separate the two facts; `lr` itself
/// never writes a `·`.
fn lr(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let gap = width.saturating_sub(span_w(&left) + span_w(&right)).max(1);
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    Line::from(spans)
}

/// A row with `spans` centered within `width`.
fn center(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let pad = width.saturating_sub(span_w(&spans)) / 2;
    let mut out = vec![Span::raw(" ".repeat(pad))];
    out.extend(spans);
    Line::from(out)
}

fn busiest_hour(hours: &[u64; 24]) -> Option<usize> {
    let (hour, &count) = hours.iter().enumerate().max_by_key(|&(_, c)| *c)?;
    (count > 0).then_some(hour)
}

// ── dashboard view ─────────────────────────────────────────────────────────

/// Center `area` within itself at `max_w` columns when it's wider.
fn clamp_width(area: Rect, max_w: u16) -> Rect {
    if area.width <= max_w {
        return area;
    }
    Rect {
        x: area.x + (area.width - max_w) / 2,
        width: max_w,
        ..area
    }
}

/// Card rectangles for the dashboard grid, resolved per layout mode.
#[derive(Clone, Copy)]
struct DashRects {
    first: Rect,
    total: Rect,
    trend: Rect,
    models: Rect,
    comp: Rect,
    hour: Rect,
    activity: Rect,
}

/// Two-column reflow gates: enough width for a card column plus a chart column
/// beside it (the chart takes what `CARD_COL_W` leaves), enough
/// height for the full card stack (7+7+7+6 rows) with a usable hour chart below
/// it.
const TWO_COL_MIN_W: u16 = 140;
const TWO_COL_MIN_H: u16 = 32;
/// Card (left) column width in the two-column layout: 56 inner cells, room for
/// the today card's speed row with 3-digit speeds and a 5-digit peak rate.
const CARD_COL_W: u16 = 60;

/// On a big terminal the dashboard reflows to two columns — cards stacked on
/// the left, the trend + activity charts taking the whole right column, so
/// extra width buys visible history and extra height buys chart resolution
/// instead of dead margins. Otherwise the single-column grid, centered in the
/// `DASH_MAX_W` band (past it the percentage-split cards stretch their
/// edge-anchored figures into scattered fragments).
fn dash_rects(area: Rect) -> DashRects {
    // Phone width: every card pair stacks — a 45-col terminal has no room for
    // side-by-side cards (the TODAY card alone needs ~20 content cells). Rows
    // are the abundant resource there; a terminal too short for the stack
    // scrolls it by whole cards (`dash_rects_natural`) rather than crushing
    // every card.
    if super::panes::narrow(area.width) {
        let mut constraints: Vec<Constraint> = NARROW_ROWS[..6]
            .iter()
            .map(|&h| Constraint::Length(h))
            .collect();
        constraints.push(Constraint::Min(0)); // activity takes whatever is left
        let rows = Layout::vertical(constraints).split(area);
        return DashRects {
            first: rows[0],
            total: rows[1],
            trend: rows[2],
            models: rows[3],
            comp: rows[4],
            hour: rows[5],
            activity: rows[6],
        };
    }

    if area.width >= TWO_COL_MIN_W && area.height >= TWO_COL_MIN_H {
        let cols: [Rect; 2] =
            Layout::horizontal([Constraint::Length(CARD_COL_W), Constraint::Fill(1)]).areas(area);
        let left: [Rect; 5] = Layout::vertical([
            Constraint::Length(7), // today / this week / this month
            Constraint::Length(7), // total
            Constraint::Length(7), // top models
            Constraint::Length(6), // composition
            Constraint::Min(5),    // hour of day (grows)
        ])
        .areas(cols[0]);
        let right: [Rect; 2] =
            Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)])
                .areas(cols[1]);
        return DashRects {
            first: left[0],
            total: left[1],
            models: left[2],
            comp: left[3],
            hour: left[4],
            trend: right[0],
            activity: right[1],
        };
    }

    let area = clamp_width(area, DASH_MAX_W);
    // Grow the trend card toward a ~10-row cap so its chart breathes, leaving the
    // bottom row (hour + activity) its 4-row floor plus the rest of the height.
    // Falls back to the old 4-row trend on short terminals.
    let trend_floor = SINGLE_COL_ROWS[1];
    let trend_h = area
        .height
        .saturating_sub(SINGLE_COL_ROWS[0] + SINGLE_COL_ROWS[2] + SINGLE_COL_ROWS[3])
        .clamp(trend_floor, 10);
    let rows: [Rect; 4] = Layout::vertical([
        Constraint::Length(SINGLE_COL_ROWS[0]), // today/this week/this month · total
        Constraint::Length(trend_h),            // daily/weekly/monthly trend (growable)
        Constraint::Length(SINGLE_COL_ROWS[2]), // top models · composition
        Constraint::Min(SINGLE_COL_ROWS[3]),    // hour · activity (takes the rest)
    ])
    .areas(area);
    let top = halves(rows[0], 42);
    let mid = halves(rows[2], 55);
    // Hour graph is a fixed 24-bucket chart (one cell/hour). Pin its box width
    // to 24 + 4 (border + 1-col padding each side) so the graph fills it with
    // no gap; activity takes the rest and shows more history on wide terminals.
    let bot: [Rect; 2] =
        Layout::horizontal([Constraint::Length(HOUR_BOX_W), Constraint::Fill(1)]).areas(rows[3]);
    DashRects {
        first: top[0],
        total: top[1],
        trend: rows[1],
        models: mid[0],
        comp: mid[1],
        hour: bot[0],
        activity: bot[1],
    }
}

impl DashRects {
    fn get(&self, kind: CardKind) -> Rect {
        match kind {
            CardKind::First => self.first,
            CardKind::Total => self.total,
            CardKind::Trend => self.trend,
            CardKind::Models => self.models,
            CardKind::Comp => self.comp,
            CardKind::Hour => self.hour,
            CardKind::Activity => self.activity,
        }
    }
}

/// Natural card row heights for the narrow (phone-width) stacked layout, in
/// reading order: today, total, trend, top models, composition, hour, activity.
const NARROW_ROWS: [u16; 7] = [7, 7, 4, 7, 6, 9, 7];
/// Natural row heights for the single-column band layout: first|total, trend
/// (its short-terminal floor), models|comp, hour|activity at its 4-row minimum.
const SINGLE_COL_ROWS: [u16; 4] = [7, 4, 7, 4];

/// Whether the dashboard reflows to two columns at this size.
fn two_col(area: Rect) -> bool {
    !super::panes::narrow(area.width) && area.width >= TWO_COL_MIN_W && area.height >= TWO_COL_MIN_H
}

/// Focus/scroll walk order. The two-column layout reads its left column
/// top-down, then the right column; every other layout is a single column.
fn reading_order(area: Rect) -> [CardKind; 7] {
    if two_col(area) {
        [
            CardKind::First,
            CardKind::Total,
            CardKind::Models,
            CardKind::Comp,
            CardKind::Hour,
            CardKind::Trend,
            CardKind::Activity,
        ]
    } else {
        [
            CardKind::First,
            CardKind::Total,
            CardKind::Trend,
            CardKind::Models,
            CardKind::Comp,
            CardKind::Hour,
            CardKind::Activity,
        ]
    }
}

/// Total natural height of a scrollable grid (narrow or single-column), summed
/// from the same arrays the natural rect builder lays out.
fn dash_total_rows(area: Rect) -> u16 {
    if super::panes::narrow(area.width) {
        NARROW_ROWS.iter().sum()
    } else {
        SINGLE_COL_ROWS.iter().sum()
    }
}

/// Whether the grid is taller than the body at its natural heights. The
/// two-column layout never overflows (its height gate equals its content), so
/// only the narrow and single-column grids scroll.
fn dash_overflows(area: Rect) -> bool {
    if two_col(area) {
        false
    } else {
        area.height < dash_total_rows(area)
    }
}

/// Natural card rects for the whole-card scroll: fixed heights laid out in
/// virtual space (they may extend past `area`'s bottom), so the view can
/// window them without clipping a bottom border.
fn dash_rects_natural(area: Rect) -> DashRects {
    if super::panes::narrow(area.width) {
        let rows = stack_vertical(area, &NARROW_ROWS);
        return DashRects {
            first: rows[0],
            total: rows[1],
            trend: rows[2],
            models: rows[3],
            comp: rows[4],
            hour: rows[5],
            activity: rows[6],
        };
    }
    let rows = stack_vertical(area, &SINGLE_COL_ROWS);
    let top = halves(rows[0], 42);
    let mid = halves(rows[2], 55);
    let bot: [Rect; 2] =
        Layout::horizontal([Constraint::Length(HOUR_BOX_W), Constraint::Fill(1)]).areas(rows[3]);
    DashRects {
        first: top[0],
        total: top[1],
        trend: rows[1],
        models: mid[0],
        comp: mid[1],
        hour: bot[0],
        activity: bot[1],
    }
}

/// Stack `heights` full-width rows top-down from `area`'s top, extending past
/// `area`'s bottom when the sum exceeds it.
fn stack_vertical(area: Rect, heights: &[u16]) -> Vec<Rect> {
    let mut y = area.y;
    heights
        .iter()
        .map(|&h| {
            let rect = Rect {
                x: area.x,
                y,
                width: area.width,
                height: h,
            };
            y += h;
            rect
        })
        .collect()
}

/// The dashboard card's failed pill row: path and brackets dim, the word
/// `failed` danger + bold.
pub(super) fn failed_cache_line() -> Line<'static> {
    Line::from(vec![
        Span::styled("~/.claude/stats-cache.json", theme::dim()),
        Span::styled("  [ ", theme::dim()),
        Span::styled("failed", theme::danger().add_modifier(Modifier::BOLD)),
        Span::styled(" ]", theme::dim()),
    ])
}

fn draw_dashboard(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(stats) = app.token_stats.as_ref() else {
        let area = clamp_width(area, DASH_MAX_W);
        // The screen's only panel, so it owns the focus border.
        let block = section_box("tokens", true, true, area.width);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = if app.tokens_failed {
            let mut out = vec![failed_cache_line()];
            if app.tokens_failed_expanded
                && let Some(cause) = app.tokens_failed_cause.as_ref()
            {
                out.extend(danger_hint_lines(&cause.cause_line(), inner.width as usize));
            }
            out
        } else {
            // Pre-first-paint: only the stats-cache parse runs before `Base`
            // seeds the tab, so the label names that stage. Reserve the `[ ]`,
            // its gap, and the label from the track.
            const LABEL: &str = "parsing stats-cache.json…";
            let track = inner_w(area)
                .saturating_sub(2 + 2 + LABEL.chars().count())
                .clamp(INDET_BLOCK, 40);
            vec![indeterminate_bar(app.tick_count, track, LABEL)]
        };
        frame.render_widget(Paragraph::new(lines).style(theme::base()), inner);
        return;
    };

    let count_cache = app.config().state.count_cache;
    let prices = app.price_table.as_ref();
    let period = app.token_period;
    // One merged day-sum map feeds every speed surface this frame: the today
    // card, the TOTAL `avg speed`, the trend strip and its footer.
    let speed_days = merged_speed_days(stats, app);
    // While the transcript top-up is in flight, the first card's title carries a
    // braille spinner (one clock — the app's tick frame).
    let card_spin = app.tokens_topping_up.then(|| spinner_frame(app.tick_count));

    // Whole-card scroll: lay the grid out at its natural heights when it
    // overflows the body, reserve the rightmost column for the scrollbar, and
    // hide a card that would clip its bottom border below the fold.
    let reading = reading_order(area);
    let overflow = dash_overflows(area);
    // The overflowing single-column grid clamps to the centered `DASH_MAX_W`
    // band (like the fitting layout); narrow stays full-width and two-column
    // never overflows. The scrollbar reserves the band's rightmost column.
    let content_area = if overflow {
        let band = if super::panes::narrow(area.width) || two_col(area) {
            area
        } else {
            clamp_width(area, DASH_MAX_W)
        };
        Rect {
            width: band.width.saturating_sub(1),
            ..band
        }
    } else {
        area
    };
    let r = if overflow {
        dash_rects_natural(content_area)
    } else {
        dash_rects(area)
    };
    let tops: Vec<u16> = reading.iter().map(|&k| r.get(k).y).collect();
    let geometry: Vec<(u16, u16)> = tops
        .iter()
        .copied()
        .zip(reading.iter().map(|&k| r.get(k).bottom()))
        .collect();
    app.token_dash_order.set(reading);
    let prev_rows = app.token_dash_rows.replace(geometry.clone());
    let prev_viewport = app.token_dash_viewport.replace(area.height);
    // Reconcile the persisted first-visible card against the focus every frame
    // (a resize can leave focus off-screen), publishing the correction back so
    // the key path and this frame agree. Any change of the laid-out geometry —
    // a width-only resize that swaps layouts included — re-clamps the view to
    // fill the body; an unchanged geometry (a period change) does not, so a key
    // never yanks the view.
    let focus = app.token_dash_focus;
    let mut first = follow_dash_focus(
        &reading,
        &geometry,
        area.height,
        focus,
        app.token_dash_first.get(),
    );
    if prev_viewport != 0 && (prev_viewport != area.height || prev_rows != geometry) {
        first = super::super::app::clamp_dash_first(&reading, &geometry, area.height, focus, first);
    }
    app.token_dash_first.set(first);
    let scroll_top = if overflow { tops[first] } else { area.y };
    let dy = scroll_top - area.y;

    // Offset every card up by the scroll offset. Visibility is decided from the
    // unshifted rect against the scroll top (so a card scrolled above the view
    // is never drawn even at `area.y == 0`); the shifted rect is what draws.
    let mut d = r;
    d.first.y = d.first.y.saturating_sub(dy);
    d.total.y = d.total.y.saturating_sub(dy);
    d.trend.y = d.trend.y.saturating_sub(dy);
    d.models.y = d.models.y.saturating_sub(dy);
    d.comp.y = d.comp.y.saturating_sub(dy);
    d.hour.y = d.hour.y.saturating_sub(dy);
    d.activity.y = d.activity.y.saturating_sub(dy);
    let view_bottom = scroll_top.saturating_add(area.height);
    let on_screen = |rect: Rect| rect.y >= scroll_top && rect.bottom() <= view_bottom;
    let focused = |kind: CardKind| focus == kind;

    if on_screen(r.first) {
        if let Some(bucket) = period.bucket() {
            // Scoped first card: the current calendar bucket, meta = its start day.
            let (from, to) = current_bucket_bounds(&today_date(), bucket);
            // `→` = "from this day"; a `+` here would collide with the cost floor's
            // `$X+` suffix inches below it.
            let meta = format!("{} →", short_date(&from));
            card(
                frame,
                d.first,
                period.badge().unwrap_or("period"),
                Some(&meta),
                true,
                focused(CardKind::First),
                card_spin,
                period_lines(stats, inner_w(d.first), count_cache, prices, &from, &to),
            );
        } else {
            // Today's date → the today card's title-right meta badge.
            let today_meta = stats.today.as_ref().map(|t| short_date(&t.date));
            let today_body = today_lines(
                stats,
                inner_w(d.first),
                count_cache,
                prices,
                today_speed_line_within(
                    app,
                    speed_days.get(&today_date()).copied(),
                    inner_w(d.first),
                ),
            );
            card(
                frame,
                d.first,
                "today",
                today_meta.as_deref(),
                true,
                focused(CardKind::First),
                card_spin,
                today_body,
            );
        }
    }
    // Total stays the lifetime anchor in every period — the scoped window
    // already owns the first card.
    if on_screen(r.total) {
        let (total_body, total_meta) = total_lines_with_peaks(
            stats,
            &speed_days,
            inner_w(d.total),
            inner_h(d.total),
            count_cache,
            prices,
            app.fresh_tps().map(|s| &s.peaks.ever),
        );
        card(
            frame,
            d.total,
            "total",
            total_meta.as_deref(),
            false,
            focused(CardKind::Total),
            None,
            total_body,
        );
    }

    // Freshness badge → the trend card's title-right meta slot. Before the first
    // top-up lands there is no `live thru` date, so a topping-up spinner stands in.
    let trend_meta = if let Some(dd) = stats.topped_up_through.as_deref() {
        Some(format!("live thru {}", short_date(dd)))
    } else if app.tokens_topping_up {
        // Sweep counts (when the loader has reported any) ride the spinner.
        let count = app
            .tokens_progress
            .map(|(d, t)| format!(" {d}/{t}"))
            .unwrap_or_default();
        Some(format!("{} scanning{count}", spinner_frame(app.tick_count)))
    } else {
        None
    };
    let trend_title = match period {
        TokenPeriod::Weekly => "by week",
        TokenPeriod::Monthly => "by month",
        TokenPeriod::Lifetime | TokenPeriod::Daily => "daily",
    };
    // A fresh install has no daily history to chart while the first sweep runs;
    // the trend interior carries the full-width scanning bar instead of the
    // bare "no daily data" empty state (determinate once counts arrive).
    let trend_body = if stats.daily.is_empty() && app.tokens_topping_up {
        let label = match app.tokens_progress {
            Some((d, t)) => format!("scanning session logs {d}/{t}"),
            None => "scanning session logs".to_string(),
        };
        let track = inner_w(d.trend)
            .saturating_sub(2 + 2 + label.chars().count())
            .clamp(INDET_BLOCK, 40);
        vec![match app.tokens_progress {
            Some((d, t)) => determinate_bar(d, t, track, &label),
            None => indeterminate_bar(app.tick_count, track, &label),
        }]
    } else {
        trend_lines(
            stats,
            &speed_days,
            inner_w(d.trend),
            inner_h(d.trend),
            period,
        )
    };
    if on_screen(r.trend) {
        card(
            frame,
            d.trend,
            trend_title,
            trend_meta.as_deref(),
            false,
            focused(CardKind::Trend),
            None,
            trend_body,
        );
    }

    // Filter + period lenses both show as the card's title-right meta badge.
    let model_rows = token_period_models(app);
    let models_meta = join_badges(app.token_filter.badge(), Some(period.lens_badge()));
    if on_screen(r.models) {
        card(
            frame,
            d.models,
            "top models",
            models_meta.as_deref(),
            false,
            focused(CardKind::Models),
            None,
            model_lines(
                &model_rows,
                inner_w(d.models),
                5,
                effective_cache_basis(&model_rows, count_cache),
                prices,
                empty_models_msg(app.token_filter),
            ),
        );
    }
    // Composition can scope honestly only to today (transcript-derived split);
    // weekly/monthly fall back to lifetime, badged as such.
    let (comp_meta, comp) = match period {
        TokenPeriod::Daily => (Some("today"), today_comp_lines(stats, inner_w(d.comp))),
        TokenPeriod::Weekly | TokenPeriod::Monthly => {
            (Some("lifetime"), comp_lines(stats, inner_w(d.comp)))
        }
        TokenPeriod::Lifetime => (Some("lifetime"), comp_lines(stats, inner_w(d.comp))),
    };
    if on_screen(r.comp) {
        card(
            frame,
            d.comp,
            "composition",
            comp_meta,
            false,
            focused(CardKind::Comp),
            None,
            comp,
        );
    }

    // Same fallback shape as composition: per-day hours exist only for today.
    let (hour_meta, hours) = match period {
        TokenPeriod::Daily => (
            Some("today"),
            stats.today.as_ref().map(|t| t.hours).unwrap_or([0; 24]),
        ),
        TokenPeriod::Weekly | TokenPeriod::Monthly | TokenPeriod::Lifetime => {
            (Some("lifetime"), stats.hour_counts)
        }
    };
    if on_screen(r.hour) {
        card(
            frame,
            d.hour,
            "hour of day",
            hour_meta,
            false,
            focused(CardKind::Hour),
            None,
            hour_lines(&hours, inner_w(d.hour), inner_h(d.hour)),
        );
    }
    let act_meta = match period {
        TokenPeriod::Weekly => Some("by week"),
        TokenPeriod::Monthly => Some("by month"),
        TokenPeriod::Lifetime | TokenPeriod::Daily => Some("by day"),
    };
    if on_screen(r.activity) {
        card(
            frame,
            d.activity,
            "activity",
            act_meta,
            false,
            focused(CardKind::Activity),
            None,
            activity_lines(stats, inner_w(d.activity), inner_h(d.activity), period),
        );
    }

    // The scrollbar reuses the panel's right padding column (reserved above),
    // so it shows only while the grid overflows and never covers a content cell.
    if overflow {
        draw_scrollbar(
            frame,
            content_area,
            // Whole-card scroll can land past the natural total (the last card
            // sits at the body bottom), so the thumb's extent grows to match.
            (dash_total_rows(area).max(dy + area.height)) as usize,
            dy as usize,
            area.height as usize,
        );
    }
}

/// Compose the filter + period meta badges into one title-right string.
fn join_badges(filter: Option<&'static str>, period: Option<&'static str>) -> Option<String> {
    match (filter, period) {
        (Some(f), Some(p)) => Some(format!("{f}  {p}")),
        (Some(f), None) => Some(f.to_string()),
        (None, Some(p)) => Some(p.to_string()),
        (None, None) => None,
    }
}

/// Empty-state copy for a model list: name the filter when one is narrowing,
/// else the window simply has no usage.
fn empty_models_msg(filter: TokenFilter) -> &'static str {
    if filter == TokenFilter::All {
        "no model usage yet"
    } else {
        "no models match the filter"
    }
}

/// Split a row into two columns, the left taking `left_pct` percent.
fn halves(area: Rect, left_pct: u16) -> [Rect; 2] {
    Layout::horizontal([
        Constraint::Percentage(left_pct),
        Constraint::Percentage(100 - left_pct),
    ])
    .areas(area)
}

/// Draw one bordered card with its lines. `meta` (if any) renders as a
/// right-aligned title badge (the title-right meta slot); `spinner`
/// (if any) appends a braille loading frame into the title's left inset.
#[expect(
    clippy::too_many_arguments,
    reason = "one call per card carries its whole chrome: title, meta, focus, spinner"
)]
fn card(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    meta: Option<&str>,
    first: bool,
    focused: bool,
    spinner: Option<&str>,
    lines: Vec<Line<'static>>,
) {
    let mut block = match spinner {
        Some(f) => section_box_loading(title, focused, first, f, area.width),
        None => section_box(title, focused, first, area.width),
    };
    if let Some(m) = meta {
        // The badge closes with a border cell of its own (`… badge ─╮`), so
        // that dash carries the card's own border token.
        let border = if focused {
            theme::line_strong()
        } else {
            theme::line()
        };
        block = block.title(meta_line(m, border));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).style(theme::base()), inner);
}

fn today_lines(
    stats: &TokenStats,
    w: usize,
    count_cache: bool,
    prices: Option<&PriceTable>,
    speed: Line<'static>,
) -> Vec<Line<'static>> {
    let Some(t) = stats.today.as_ref() else {
        return vec![
            Line::from(Span::styled("idle so far today", theme::faint())),
            speed,
        ];
    };
    let tokens = if count_cache { t.total() } else { t.in_out() };
    vec![
        kv_accent("tokens", fmt_count(tokens)),
        cost_line("cost", today_cost(prices, t)),
        Line::from(vec![
            key("msgs"),
            Span::styled(group_thousands(t.messages as f64, 0), theme::body()),
        ]),
        speed,
        lr(
            vec![Span::styled(
                format!("{} in", fmt_count(t.input)),
                theme::dim(),
            )],
            vec![Span::styled(
                format!("{} out", fmt_count(t.output)),
                theme::dim(),
            )],
            w,
        ),
    ]
}

/// The Tokens tab's per-day speed sums: the speed ledger's folded days
/// (`stats.speed_days`) merged with the fresh producer cache's `days` (the live
/// days, derived whole, plus any day whose fold is still held). A date both
/// hold merges by the fold's own refold rule ([`crate::tps::refold_day`]: per
/// model the larger total across accounts wins), then sums: the ledger can
/// hold a day early (a fast clock moves it out of the window) while the
/// cache's copy keeps growing, and a model either side lacks still counts. A
/// date whose ledger cells the stats do not
/// carry keeps the larger day total. Each day sums over every account (the
/// reserved unattributed `*` included) and model. A stale cache contributes
/// nothing, so only the ledger's days survive, matching "never show a figure
/// clauth did not read". One merge, used by the trend strip, its footer, the
/// TOTAL `avg speed` and the today card.
fn merged_speed_days(
    stats: &TokenStats,
    app: &App,
) -> std::collections::BTreeMap<String, crate::tps::DaySum> {
    let sum = |accounts: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::tps::DaySum>,
    >| {
        accounts.values().flat_map(|models| models.values()).fold(
            crate::tps::DaySum::default(),
            |acc, d| crate::tps::DaySum {
                output: acc.output.saturating_add(d.output),
                gen_ms: acc.gen_ms.saturating_add(d.gen_ms),
                ..Default::default()
            },
        )
    };
    let mut days = stats.speed_days.clone();
    if let Some(snap) = app.fresh_tps() {
        for (date, accounts) in &snap.days {
            match stats.speed_cells.get(date) {
                Some(cells) => {
                    let mut cells = cells.clone();
                    crate::tps::refold_day(&mut cells, accounts);
                    days.insert(date.clone(), sum(&cells));
                }
                None => {
                    crate::tps::keep_larger_cell(
                        days.entry(date.clone()).or_default(),
                        &sum(accounts),
                    );
                }
            }
        }
    }
    days
}

/// The today card's `speed` row, unbounded: the render tests' form of
/// [`today_speed_line_within`].
#[cfg(test)]
fn today_speed_line(app: &App, today: Option<crate::tps::DaySum>) -> Line<'static> {
    today_speed_line_within(app, today, usize::MAX)
}

/// The today card's `speed` row: `S t/s now · S t/s today`, then today's total
/// peak RATE (`S tok/s peak`) when the fresh producer holds one. The `now`
/// figure is the fresh producer's `total.live.speed`; the `today` figure is the
/// merged day sum's average (see [`merged_speed_days`]). Parts shed whole from
/// the right to fit the card's `w` columns — the peak first, then `· S t/s
/// today`; `S t/s now` is the floor. Renders from the first
/// frame: before a producer answers, both figures read `—` and no peak shows.
fn today_speed_line_within(
    app: &App,
    today: Option<crate::tps::DaySum>,
    w: usize,
) -> Line<'static> {
    let fresh = app.fresh_tps();
    let now = fresh.and_then(|s| s.total.live.speed);
    let today = today.and_then(crate::tui::app::day_average);
    let figure = |v: Option<f64>| {
        v.map_or_else(
            || Span::styled("—", theme::faint()),
            |x| {
                Span::styled(
                    format!("{} t/s", crate::tps::format_figure(x)),
                    theme::body(),
                )
            },
        )
    };
    let mut spans = vec![
        key("speed"),
        figure(now),
        Span::styled(" now", theme::dim()),
    ];
    let mut used = span_w(&spans);
    let today_part = vec![
        Span::styled(" · ", theme::dim()),
        figure(today),
        Span::styled(" today", theme::dim()),
    ];
    let today_w = span_w(&today_part);
    if used + today_w > w {
        return Line::from(spans);
    }
    used += today_w;
    spans.extend(today_part);
    let peak = fresh
        .and_then(|s| s.peaks.today.rate.as_ref())
        .map(|p| p.value);
    if let Some(peak) = peak {
        let part = vec![
            Span::styled(" · ", theme::dim()),
            Span::styled(
                format!("{} tok/s", crate::tps::format_figure(peak)),
                theme::body(),
            ),
            Span::styled(" peak", theme::dim()),
        ];
        if used + span_w(&part) <= w {
            spans.extend(part);
        }
    }
    Line::from(spans)
}

/// The lifetime TOTAL card without a producer's peaks: the render tests' form
/// of [`total_lines_with_peaks`].
#[cfg(test)]
fn total_lines(
    stats: &TokenStats,
    speed_days: &std::collections::BTreeMap<String, crate::tps::DaySum>,
    w: usize,
    h: usize,
    count_cache: bool,
    prices: Option<&PriceTable>,
) -> (Vec<Line<'static>>, Option<String>) {
    total_lines_with_peaks(stats, speed_days, w, h, count_cache, prices, None)
}

/// The lifetime TOTAL card: kv rows grouped on the left (the old right-edge
/// `msgs`/date scatter read as fragments on wide cards), lifetime date range
/// as the returned title-right meta. `h` is the card's inner rows: the
/// `cache hit` badge takes its own line only when the rows built here plus one
/// still fit in it. `peaks` is the fresh producer's all-time half: its peak
/// speed then its peak rate end the `avg speed` row, each whole and only while
/// `w` holds it; the rate peak sheds before the speed peak and leads when there
/// is no speed peak.
fn total_lines_with_peaks(
    stats: &TokenStats,
    speed_days: &std::collections::BTreeMap<String, crate::tps::DaySum>,
    w: usize,
    h: usize,
    count_cache: bool,
    prices: Option<&PriceTable>,
    peaks: Option<&crate::tps::PeaksHalf>,
) -> (Vec<Line<'static>>, Option<String>) {
    let last = stats
        .topped_up_through
        .as_deref()
        .or(stats.daily.last().map(|d| d.date.as_str()))
        .or(stats.last_computed_date.as_deref());
    let total = if count_cache {
        stats.total_tokens()
    } else {
        stats.total_in_out()
    };
    let cache_badge = Span::styled(
        format!("{} cache hit", format_pct(stats.cache_hit_ratio() * 100.0)),
        Style::default().fg(theme::info_color()),
    );
    let tokens_left = vec![
        key("tokens"),
        Span::styled(
            fmt_count(total),
            theme::accent().add_modifier(Modifier::BOLD),
        ),
    ];
    // Every row after `tokens`, in render order, so the badge's own-line
    // fallback measures the rows it would share the card with instead of
    // counting them by hand.
    let mut tail = vec![cost_line("cost", lifetime_cost(prices, &stats.models))];
    tail.push(Line::from(vec![
        key("sessions"),
        Span::styled(
            group_thousands(stats.total_sessions as f64, 0),
            theme::body(),
        ),
    ]));
    if !speed_days.is_empty() {
        let (output, gen_ms) = speed_days
            .values()
            .fold((0u64, 0u64), |(o, g), d| (o + d.output, g + d.gen_ms));
        let avg = crate::tui::app::day_average(crate::tps::DaySum {
            output,
            gen_ms,
            ..Default::default()
        });
        let mut spans = vec![
            key("avg speed"),
            avg.map_or_else(
                || Span::styled("—", theme::faint()),
                |v| {
                    Span::styled(
                        format!("{} t/s", crate::tps::format_figure(v)),
                        theme::body(),
                    )
                },
            ),
        ];
        let mut used = span_w(&spans);
        let peak = |value: f64, unit: &'static str| {
            vec![
                Span::styled(" · ", theme::dim()),
                Span::styled(
                    format!("{} {unit}", crate::tps::format_figure(value)),
                    theme::body(),
                ),
                Span::styled(" peak", theme::dim()),
            ]
        };
        let speed_peak = peaks.and_then(|p| p.speed.as_ref()).map(|p| p.value);
        let rate_peak = peaks.and_then(|p| p.rate.as_ref()).map(|p| p.value);
        // Each peak part stands on its own: the rate peak follows a speed peak
        // that fit, or leads when there is no speed peak. When only one fits,
        // the rate peak sheds first.
        let mut rate_allowed = true;
        if let Some(value) = speed_peak {
            let part = peak(value, "t/s");
            let part_w = span_w(&part);
            rate_allowed = used + part_w <= w;
            if rate_allowed {
                used += part_w;
                spans.extend(part);
            }
        }
        if rate_allowed && let Some(value) = rate_peak {
            let part = peak(value, "tok/s");
            let part_w = span_w(&part);
            if used + part_w <= w {
                spans.extend(part);
            }
        }
        tail.push(Line::from(spans));
    }
    tail.push(Line::from(vec![
        key("msgs"),
        Span::styled(fmt_count(stats.total_messages), theme::body()),
    ]));
    let mut lines = Vec::new();
    if span_w(&tokens_left) + cache_badge.width() < w {
        lines.push(lr(tokens_left, vec![cache_badge], w));
    } else {
        lines.push(Line::from(tokens_left));
        // The card clips any row past its inner height, so the badge takes its
        // own line only when the rows sharing the card leave one free;
        // otherwise it sheds.
        if lines.len() + 1 + tail.len() <= h {
            lines.push(Line::from(vec![Span::raw("  "), cache_badge]));
        }
    }
    lines.extend(tail);
    let meta = match (stats.first_session_date.as_deref(), last) {
        (Some(first), Some(latest)) => {
            Some(format!("{} → {}", short_date(first), short_date(latest)))
        }
        _ => None,
    };
    (lines, meta)
}

/// The this-week / this-month headline card. Tokens and msgs sum the calendar
/// bucket's days; cost sums the priceable (split-bearing) days and renders as
/// a `+` floor when stats-cache days hide part of the window.
fn period_lines(
    stats: &TokenStats,
    w: usize,
    count_cache: bool,
    prices: Option<&PriceTable>,
    from: &str,
    to: &str,
) -> Vec<Line<'static>> {
    let in_range = |date: &str| date >= from && date <= to;
    let rows = crate::tokens::period_models(&stats.daily_models, from, to);
    let complete = rows.iter().all(|m| m.split_complete);
    let splits: Vec<ModelTokens> = rows.iter().map(|m| m.split.clone()).collect();
    let in_out: u64 = stats
        .daily
        .iter()
        .filter(|d| in_range(&d.date))
        .map(|d| d.tokens)
        .sum();
    if in_out == 0 && rows.is_empty() {
        return vec![Line::from(Span::styled("idle so far", theme::faint()))];
    }
    // The cache-counting basis holds only when the whole window carries splits.
    let tokens = if count_cache && complete {
        splits.iter().map(ModelTokens::total).sum()
    } else {
        in_out
    };
    let msgs: u64 = stats
        .activity
        .iter()
        .filter(|a| in_range(&a.date))
        .map(|a| a.messages)
        .sum();
    vec![
        kv_accent("tokens", fmt_count(tokens)),
        cost_line("cost", window_cost(prices, &rows, !complete)),
        Line::from(vec![
            key("msgs"),
            Span::styled(group_thousands(msgs as f64, 0), theme::body()),
        ]),
        lr(
            vec![Span::styled(short_date(from), theme::dim())],
            vec![Span::styled(short_date(to), theme::dim())],
            w,
        ),
    ]
}

/// The trend chart — per-day columns, or calendar buckets under the weekly /
/// monthly lens (peak caption names the bucket). The bars grow to fill `h` rows,
/// caption pinned to the bottom. Under the bars a speed strip carries one block
/// per bar at that day's average speed (blank where no producer ran), and the
/// caption gains `· avg S t/s`; on a short card the strip drops before the
/// month ticks.
fn trend_lines(
    stats: &TokenStats,
    speed_days: &std::collections::BTreeMap<String, crate::tps::DaySum>,
    w: usize,
    h: usize,
    period: TokenPeriod,
) -> Vec<Line<'static>> {
    let series = match period.bucket() {
        Some(b) => bucket_tokens(&stats.daily, b),
        None => stats.daily.clone(),
    };
    let tail = trail(&series, w);
    let vals: Vec<u64> = tail.iter().map(|d| d.tokens).collect();
    if vals.is_empty() {
        return vec![Line::from(Span::styled("no daily data", theme::faint()))];
    }
    let dates: Vec<&str> = tail.iter().map(|d| d.date.as_str()).collect();
    let (peak_v, peak_d) = series
        .iter()
        .max_by_key(|d| d.tokens)
        .map(|d| (d.tokens, d.date.clone()))
        .unwrap_or((0, String::new()));
    let peak = match period {
        TokenPeriod::Weekly => {
            format!("peak {} wk of {}", fmt_count(peak_v), short_date(&peak_d))
        }
        TokenPeriod::Monthly => format!("peak {} {}", fmt_count(peak_v), month_label(&peak_d)),
        TokenPeriod::Lifetime | TokenPeriod::Daily => {
            format!("peak {} {}", fmt_count(peak_v), short_date(&peak_d))
        }
    };
    // Bars widen to fill the card; a month tick row squeezes in under the axis
    // only when the chart keeps ≥ 2 rows of its own (same gate as hour-of-day).
    let (cell, gap) = bucket_layout(vals.len(), w);

    // Per-shown-bar speed sums off the merged day sums: daily keys look the day
    // up, the weekly/monthly lenses fold every day whose bucket starts at that
    // bar.
    let bucket = period.bucket();
    let day_sums: Vec<Option<crate::tps::DaySum>> = dates
        .iter()
        .map(|date| match bucket {
            None => speed_days.get(*date).copied(),
            Some(b) => {
                let mut sum = crate::tps::DaySum::default();
                for (d, s) in speed_days {
                    if bucket_start(d, b) == *date {
                        sum.output += s.output;
                        sum.gen_ms += s.gen_ms;
                    }
                }
                (sum.output > 0 || sum.gen_ms > 0).then_some(sum)
            }
        })
        .collect();
    let speeds: Vec<Option<f64>> = day_sums
        .iter()
        .map(|s| s.and_then(crate::tui::app::day_average))
        .collect();
    let any_speed = speeds.iter().any(Option::is_some);
    let max_speed = speeds.iter().flatten().fold(0.0f64, |a, s| a.max(*s));

    let ticks = h >= 4;
    // The strip needs one more row than the ticks: it drops first on a short
    // card, before the month tick row.
    let strip = any_speed && h >= 5;
    let bars_h = h.saturating_sub(1 + usize::from(ticks) + usize::from(strip));
    let mut lines = bar_chart_sqrt(&vals, w, bars_h, theme::accent(), cell, gap);
    if strip {
        lines.push(speed_strip(&speeds, max_speed, w, cell, gap));
    }
    if ticks {
        lines.push(month_ticks(&dates, w, cell, gap));
    }
    // The footer's average sums output ÷ seconds over the shown bars that have
    // a speed row; no rows → no suffix.
    let (out, gen_total) = day_sums
        .iter()
        .flatten()
        .filter(|d| d.gen_ms > 0)
        .fold((0u64, 0u64), |(o, g), d| (o + d.output, g + d.gen_ms));
    let mut caption = vec![Span::styled(peak, theme::faint())];
    if let Some(avg) = crate::tui::app::day_average(crate::tps::DaySum {
        output: out,
        gen_ms: gen_total,
        ..Default::default()
    }) {
        let suffix = Span::styled(
            format!(" · avg {} t/s", crate::tps::format_figure(avg)),
            theme::faint(),
        );
        // The suffix drops whole when the caption would not fit, never clips
        // mid-figure.
        if span_w(&caption) + suffix.width() <= w {
            caption.push(suffix);
        }
    }
    lines.push(center(caption, w));
    lines
}

/// One row under the bars: a block per bar at that day's average speed, scaled
/// to the shown days' max with the same `SPARK` ramp the bar chart's partial
/// cells use. Blank where no producer ran.
fn speed_strip(
    speeds: &[Option<f64>],
    max: f64,
    width: usize,
    cell_w: usize,
    gap: usize,
) -> Line<'static> {
    let chart_w = speeds.len() * cell_w + speeds.len().saturating_sub(1) * gap;
    let pad = width.saturating_sub(chart_w) / 2;
    let mut s = String::with_capacity(chart_w);
    for (i, speed) in speeds.iter().enumerate() {
        if i > 0 {
            s.extend(std::iter::repeat_n(' ', gap));
        }
        let ch = match speed {
            None => ' ',
            // Zero is decided off the formatted text, so it holds under either
            // `format_figure` version.
            Some(v) if crate::tps::format_figure(*v) == "0" => SPARK[0],
            Some(v) => SPARK[(((v / max) * 7.0).round() as usize).min(7)],
        };
        s.extend(std::iter::repeat_n(ch, cell_w));
    }
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(s, theme::dim()),
    ])
}

fn model_lines(
    rows: &[PeriodModel],
    w: usize,
    n: usize,
    basis: bool,
    prices: Option<&PriceTable>,
    empty_msg: &'static str,
) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return vec![Line::from(Span::styled(empty_msg, theme::faint()))];
    }
    let max = rows.first().map(|m| m.metric(basis)).unwrap_or(0);
    let names: Vec<String> = rows
        .iter()
        .take(n)
        .map(|m| model_display_name(&m.model))
        .collect();
    // Token-count strings, right-aligned to a shared column so the counts (and
    // the cost suffix after them) form clean vertical columns across rows.
    let counts: Vec<String> = rows
        .iter()
        .take(n)
        .map(|m| fmt_count(m.metric(basis)))
        .collect();
    let count_w = counts.iter().map(|s| s.chars().count()).max().unwrap_or(3);
    // Per-model API-equivalent cost suffix (empty when unpriced / not loaded),
    // right-aligned to its own shared column; a partial split or an unpriced
    // token-bearing day reads as a floor.
    let costs: Vec<String> = rows
        .iter()
        .take(n)
        .map(|m| match prices {
            // No price table at all → no column; a loaded table with an
            // unpriced model (unknown third-party id) shows the no-value dash.
            None => String::new(),
            Some(p) => match period_cost(p, m) {
                Some(c) => {
                    let mut s = fmt_money(c.usd);
                    if c.unpriced > 0 || !m.split_complete {
                        s.push('+');
                    }
                    s
                }
                None => "—".to_string(),
            },
        })
        .collect();
    let cost_w = costs.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    // Only carry the cost column when the card is wide enough for label + a
    // minimum bar + the count + cost; otherwise drop it (token bars stay legible
    // on narrow terminals rather than clipping). `cost_col` includes its gap.
    let cost_col = if cost_w > 0 { cost_w + 1 } else { 0 };
    let show_cost = cost_col > 0 && w >= 6 + 2 + 8 + count_w + cost_col;
    let cost_col = if show_cost { cost_col } else { 0 };

    // Expand the label column to the longest name when there's room; only
    // truncate (via `fixed`) when the card is too narrow. Reserve the count
    // column + two 1-cell gaps + a minimum 8-cell bar + the cost column.
    let longest = names
        .iter()
        .map(|s| Span::raw(s).width())
        .max()
        .unwrap_or(6);
    let max_label = w.saturating_sub(count_w + 2 + 8 + cost_col);
    let label_w = longest.clamp(6, max_label.max(6));
    let bar_w = w
        .saturating_sub(label_w)
        .saturating_sub(count_w + 2 + cost_col)
        .clamp(4, 30);
    rows.iter()
        .take(n)
        .zip(names.iter())
        .zip(counts.iter())
        .zip(costs.iter())
        .map(|(((m, name), count), cost)| {
            let fill = if is_anthropic(&m.model) {
                theme::accent()
            } else {
                theme::dim()
            };
            let val = m.metric(basis);
            let mut spans = vec![
                Span::styled(fixed(name, label_w), theme::body()),
                Span::raw(" "),
            ];
            spans.extend(hbar(val, max, bar_w, fill));
            spans.push(Span::styled(format!(" {count:>count_w$}"), theme::dim()));
            if show_cost {
                // The no-value dash stays faint — orange is the money identity.
                let style = if cost == "—" {
                    theme::faint()
                } else {
                    money_style()
                };
                // Cost column anchored to the card's right edge — the bar cap
                // (30) otherwise leaves the row's tail dangling mid-card.
                let gap = w
                    .saturating_sub(label_w + 1 + bar_w + 1 + count_w + cost_w)
                    .max(1);
                spans.push(Span::raw(" ".repeat(gap)));
                spans.push(Span::styled(format!("{cost:>cost_w$}"), style));
            }
            Line::from(spans)
        })
        .collect()
}

fn comp_lines(stats: &TokenStats, w: usize) -> Vec<Line<'static>> {
    comp_rows(
        stats.total_input,
        stats.total_output,
        stats.total_cache_create,
        stats.total_cache_read,
        w,
    )
}

/// Today's transcript-derived split — the one window besides lifetime whose
/// composition is fully known.
fn today_comp_lines(stats: &TokenStats, w: usize) -> Vec<Line<'static>> {
    match stats.today.as_ref() {
        Some(t) => comp_rows(t.input, t.output, t.cache_create, t.cache_read, w),
        None => vec![Line::from(Span::styled(
            "idle so far today",
            theme::faint(),
        ))],
    }
}

fn comp_rows(
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
    w: usize,
) -> Vec<Line<'static>> {
    let grand = input
        .saturating_add(output)
        .saturating_add(cache_write)
        .saturating_add(cache_read);
    let rows = [
        ("input", input, theme::accent()),
        ("output", output, theme::success()),
        ("cache write", cache_write, theme::warning()),
        ("cache read", cache_read, theme::info()),
    ];
    // Each share left-pads to the widest the column renders so the `%` signs
    // align on the rail.
    let labels = rows.map(|(_, value, _)| {
        format_pct(if grand == 0 {
            0.0
        } else {
            value as f64 / grand as f64 * 100.0
        })
    });
    let label_w = labels.iter().map(String::len).max().unwrap_or_default();
    // No floor: on a card too narrow for the bar, its cells give way before a
    // share loses its `%`.
    let bar_w = w.saturating_sub(WIDE_KEY_W + label_w + 2).min(28);
    rows.into_iter()
        .zip(labels)
        .map(|((label, value, fill), pct_label)| {
            let mut left = vec![Span::styled(
                format!("{label:<WIDE_KEY_W$}"),
                theme::label(),
            )];
            left.extend(hbar(value, grand, bar_w, fill));
            // Percentage anchored to the card's right edge (not the bar's end), so
            // the column reads as one rail however wide the card gets.
            lr(
                left,
                vec![Span::styled(
                    format!(" {pct_label:>label_w$}"),
                    theme::dim(),
                )],
                w,
            )
        })
        .collect()
}

fn hour_lines(hours: &[u64; 24], w: usize, h: usize) -> Vec<Line<'static>> {
    // 24-bucket chart grown vertically — hour columns widen up to 3 cells when
    // the card has the room (contiguous: this one is a distribution, not
    // discrete buckets) — busiest hour named below it. Tick labels squeeze in
    // only when the chart keeps ≥ 2 rows of its own.
    let peak = busiest_hour(hours)
        .map(|h| format!("peak {h:02}:00"))
        .unwrap_or_default();
    let cell = (w / 24).clamp(1, 3);
    let ticks = h >= 4;
    let chart_h = h.saturating_sub(1 + usize::from(ticks));
    let mut lines = bar_chart(hours, w, chart_h, theme::accent(), cell, 0);
    if ticks {
        // 0/6/12/18 labels at their hour's column, matching `bar_chart`'s
        // centering so ticks sit under bars at any cell width.
        let pad = w.saturating_sub(24 * cell) / 2;
        let mut row = String::new();
        for hour in [0usize, 6, 12, 18] {
            row.push_str(&" ".repeat(hour * cell - row.chars().count()));
            row.push_str(&hour.to_string());
        }
        lines.push(Line::from(vec![
            Span::raw(" ".repeat(pad)),
            Span::styled(row, theme::faint()),
        ]));
    }
    lines.push(center(vec![Span::styled(peak, theme::faint())], w));
    lines
}

fn activity_lines(
    stats: &TokenStats,
    w: usize,
    h: usize,
    period: TokenPeriod,
) -> Vec<Line<'static>> {
    let series = match period.bucket() {
        Some(b) => bucket_activity(&stats.activity, b),
        None => stats.activity.clone(),
    };
    let tail = trail(&series, w);
    let msgs: Vec<u64> = tail.iter().map(|a| a.messages).collect();
    if msgs.is_empty() {
        return vec![Line::from(Span::styled("no activity data", theme::faint()))];
    }
    let dates: Vec<&str> = tail.iter().map(|a| a.date.as_str()).collect();
    // Caption reports the single busiest-by-messages bucket's own three real
    // figures — not maxima mixed across buckets plus a lifetime tool sum (which
    // read the same in every lens). Granularity word distinguishes day/wk/mo.
    let gran = match period {
        TokenPeriod::Weekly => "wk",
        TokenPeriod::Monthly => "mo",
        TokenPeriod::Lifetime | TokenPeriod::Daily => "day",
    };
    let caption = series
        .iter()
        .max_by_key(|a| a.messages)
        .map(|a| {
            format!(
                "peak {gran}: {} msgs   {} sess   {} tools",
                fmt_count(a.messages),
                a.sessions,
                fmt_count(a.tool_calls),
            )
        })
        .unwrap_or_default();
    // Same sqrt scale, bar widening, and tick gate as the trend chart —
    // activity has the same outlier shape and the same axis question.
    let (cell, gap) = bucket_layout(msgs.len(), w);
    let ticks = h >= 4;
    let mut lines = bar_chart_sqrt(
        &msgs,
        w,
        h.saturating_sub(1 + usize::from(ticks)),
        theme::accent(),
        cell,
        gap,
    );
    if ticks {
        lines.push(month_ticks(&dates, w, cell, gap));
    }
    lines.push(center(vec![Span::styled(caption, theme::faint())], w));
    lines
}

/// `key:value` line whose value is the accent-bold headline number.
fn kv_accent(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        key(label),
        Span::styled(value, theme::accent().add_modifier(Modifier::BOLD)),
    ])
}

// ── models master-detail view ──────────────────────────────────────────────

fn draw_models(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let grouped = token_period_models(app);
    let (selector, detail) = master_detail(area, grouped.len());
    let cols = [selector, detail];
    let sel = app.token_model_cursor.min(grouped.len().saturating_sub(1));

    // The selector title carries the active lenses so the narrowed list reads
    // as such.
    let title = match join_badges(
        app.token_filter.badge(),
        Some(app.token_period.lens_badge()),
    ) {
        Some(badge) => format!("models  {badge}"),
        None => "models".to_string(),
    };
    // A lens can empty the list mid-view (menu on the Models view) —
    // `draw_selector_list`'s shared empty state talks about accounts, so
    // render the lens-specific framed empty state instead, with the key that
    // can change what it shows.
    if grouped.is_empty() {
        app.models_selector.offset.set(0);
        app.models_selector.viewport.set(0);
        app.models_selector.starts.replace(Vec::new());
        app.models_selector.block_ends.replace(Vec::new());
        app.models_selector.total.set(0);
        app.model_detail_max_scroll.set(0);
        app.model_detail_viewport.set(0);
        let block = section_box(&title, true, true, cols[0].width);
        let inner = block.inner(cols[0]);
        frame.render_widget(block, cols[0]);
        let (hotkey, action) = if app.token_filter == TokenFilter::All {
            ("t", "to change the period")
        } else {
            ("a", "to change the filter")
        };
        empty_state(
            frame,
            inner,
            empty_models_msg(app.token_filter),
            hotkey,
            action,
        );
        draw_model_detail(
            frame,
            cols[1],
            None,
            0,
            (app.price_table.as_ref(), app.price_failed),
            app.token_period,
            Some(app),
        );
        return;
    }
    draw_selector_list(
        frame,
        cols[0],
        &title,
        app.model_detail_focus == StatusFocus::List,
        sel,
        &app.models_selector,
        |w| {
            grouped
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let style = if is_anthropic(&m.model) {
                        Style::default().fg(theme::text_color())
                    } else {
                        theme::dim()
                    };
                    picker_row(
                        i == sel,
                        app.model_detail_focus == StatusFocus::List,
                        model_display_name(&m.model),
                        style,
                        w,
                    )
                })
                .collect()
        },
    );

    draw_model_detail(
        frame,
        cols[1],
        grouped.get(sel),
        period_grand(app),
        (app.price_table.as_ref(), app.price_failed),
        app.token_period,
        Some(app),
    );
}

/// Share-of-window denominator for the detail card, on the same basis as its
/// numerator per mode: full throughput for lifetime/today, in+out for scoped
/// weeks/months (the only figure every day in range carries).
fn period_grand(app: &App) -> u64 {
    let Some(stats) = app.token_stats.as_ref() else {
        return 0;
    };
    if let Some(bucket) = app.token_period.bucket() {
        let (from, to) = current_bucket_bounds(&today_date(), bucket);
        stats
            .daily
            .iter()
            .filter(|d| d.date >= from && d.date <= to)
            .map(|d| d.tokens)
            .sum()
    } else if app.token_period == TokenPeriod::Daily {
        stats.today.as_ref().map(|t| t.total()).unwrap_or(0)
    } else {
        stats.total_tokens()
    }
}

fn draw_model_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    model: Option<&PeriodModel>,
    grand: u64,
    (prices, rates_failed): (Option<&PriceTable>, bool),
    period: TokenPeriod,
    app: Option<&App>,
) {
    let focused = app.is_some_and(|app| app.model_detail_focus == StatusFocus::Detail);
    // The title IS the selected model's own identity, so it keeps its case (the
    // Panel proper-noun exception); the no-selection fallback is a structural
    // label and titles the detail uppercase.
    let block = match model {
        Some(m) => section_box_verbatim(&model_display_name(&m.model), focused, false, area.width),
        None => section_box("model", focused, false, area.width),
    };
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(m) = model else {
        if let Some(app) = app {
            app.model_detail_max_scroll.set(0);
            app.model_detail_viewport.set(0);
        }
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("no model data", theme::faint())))
                .style(theme::base()),
            inner,
        );
        return;
    };

    // This block carries the spelled-out `cache read`/`cache write` rows, so it
    // pads to WIDE_KEY_W (not the shared KEY_W) to keep the value column
    // aligned; every count left-pads to the widest so their right edges align.
    let s = &m.split;
    let value_w = if m.split_complete {
        [
            group_thousands(s.input as f64, 0),
            group_thousands(s.output as f64, 0),
            group_thousands(s.cache_read as f64, 0),
            group_thousands(s.cache_create as f64, 0),
            group_thousands(s.total() as f64, 0),
            group_thousands(s.in_out() as f64, 0),
        ]
        .into_iter()
        .map(|v| Span::raw(&v).width())
        .max()
        .unwrap_or(0)
    } else {
        Span::raw(group_thousands(m.in_out as f64, 0)).width()
    };
    let kv = |label: &str, value: String| {
        let pad = value_w.saturating_sub(Span::raw(&value).width());
        Line::from(vec![
            Span::styled(format!("{label:<WIDE_KEY_W$}"), theme::label()),
            Span::raw(" ".repeat(pad)),
            Span::styled(value, theme::body()),
        ])
    };
    let accent_kv = |label: &str, value: String| {
        let pad = value_w.saturating_sub(Span::raw(&value).width());
        Line::from(vec![
            Span::styled(format!("{label:<WIDE_KEY_W$}"), theme::label()),
            Span::raw(" ".repeat(pad)),
            Span::styled(value, theme::accent().add_modifier(Modifier::BOLD)),
        ])
    };
    let mut lines = if m.split_complete {
        vec![
            kv("input", group_thousands(s.input as f64, 0)),
            kv("output", group_thousands(s.output as f64, 0)),
            kv("cache read", group_thousands(s.cache_read as f64, 0)),
            kv("cache write", group_thousands(s.cache_create as f64, 0)),
            Line::from(""),
            accent_kv("total", group_thousands(s.total() as f64, 0)),
            kv("in+out", group_thousands(s.in_out() as f64, 0)),
        ]
    } else {
        // Part of the window predates the transcript cutoff, where only the
        // combined in+out per model exists — no split rows, no cache lens.
        vec![
            accent_kv("tokens", group_thousands(m.in_out as f64, 0)),
            Line::from(Span::styled(
                "in+out only (older days carry no split)",
                theme::faint(),
            )),
        ]
    };

    // The shape marker: a provider whose usage rows never report cache
    // writes. Rendered on the split-complete detail only, right after the
    // split rows it qualifies, so no corrected figure reads unmarked.
    if m.split_complete
        && matches!(
            s.shape,
            crate::tokens::UsageShape::WholePromptInput | crate::tokens::UsageShape::NoCacheWrites
        )
    {
        lines.push(Line::from(Span::styled(
            "cache write not reported",
            theme::faint(),
        )));
    }

    // API-equivalent cost, split by token bucket (rates differ per bucket).
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "COST · API-EQUIVALENT",
        theme::label(),
    )));
    // Cost values share the `money_style` identity (vs the body-styled
    // token counts above).
    let cost_kv = |label: &str, value: String| {
        Line::from(vec![key(label), Span::styled(value, money_style())])
    };
    match prices {
        None => {
            let label = if rates_failed {
                "rates unavailable"
            } else {
                "rates loading"
            };
            lines.push(Line::from(Span::styled(label, theme::faint())));
        }
        Some(p) => match model_detail_cost(p, m) {
            None => lines.push(Line::from(Span::styled(
                "no rate for this model",
                theme::faint(),
            ))),
            Some((split, unpriced)) if m.split_complete => {
                lines.push(cost_kv("input", fmt_money(split.input)));
                lines.push(cost_kv("output", fmt_money(split.output)));
                lines.push(cost_kv("cache", fmt_money(split.cache)));
                let mut total = fmt_money(split.total());
                if unpriced > 0 {
                    total.push('+');
                }
                lines.push(Line::from(vec![
                    key("total"),
                    Span::styled(total, money_style().add_modifier(Modifier::BOLD)),
                ]));
            }
            Some((split, _)) => {
                // Floor over the split-bearing days only.
                lines.push(Line::from(vec![
                    key("total"),
                    Span::styled(
                        format!("{}+", fmt_money(split.total())),
                        money_style().add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
        },
    }

    let bar_w = (inner.width as usize).saturating_sub(14).clamp(6, 36);

    lines.push(Line::from(""));
    let share_title = match period.badge() {
        Some(b) => format!("SHARE OF {}", b.to_uppercase()),
        None => "SHARE OF ALL TOKENS".to_string(),
    };
    lines.push(Line::from(Span::styled(share_title, theme::label())));
    // Numerator on the denominator's basis (see `period_grand`): in+out under
    // a weekly/monthly bucket, full throughput otherwise.
    let share_val = if period.bucket().is_some() {
        m.in_out
    } else {
        s.total()
    };
    let share = format_pct(if grand == 0 {
        0.0
    } else {
        share_val as f64 / grand as f64 * 100.0
    });
    let hit = m.split_complete.then(|| {
        let denom = s.cache_read + s.cache_create + s.input;
        let hit = if denom == 0 {
            0.0
        } else {
            s.cache_read as f64 / denom as f64
        };
        (hit, format_pct(hit * 100.0))
    });
    // The two bars share one width, so their readings form a column: both
    // left-pad to the wider so the `%` signs align.
    let label_w = share.len().max(hit.as_ref().map_or(0, |(_, l)| l.len()));
    let mut share_line = hbar(share_val, grand, bar_w, theme::accent());
    share_line.push(Span::styled(format!(" {share:>label_w$}"), theme::dim()));
    lines.push(Line::from(share_line));

    if let Some((hit, hit_label)) = hit {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("CACHE HIT", theme::label())));
        let mut hit_line = hbar(
            (hit * 100.0) as u64,
            100,
            bar_w,
            Style::default().fg(theme::info_color()),
        );
        hit_line.push(Span::styled(
            format!(" {hit_label:>label_w$}"),
            theme::dim(),
        ));
        lines.push(Line::from(hit_line));
    }

    let total = lines.len();
    let viewport = inner.height as usize;
    let max_scroll = if viewport == 0 {
        0
    } else {
        total.saturating_sub(viewport).min(u16::MAX as usize) as u16
    };
    let scroll = app.map_or(0, |app| {
        app.model_detail_max_scroll.set(max_scroll);
        app.model_detail_viewport.set(inner.height);
        app.model_detail_scroll.min(max_scroll)
    });
    frame.render_widget(
        Paragraph::new(lines)
            .style(theme::base())
            .scroll((scroll, 0)),
        inner,
    );
    draw_scrollbar(frame, inner, total, scroll as usize, viewport);
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_render_tokens.rs"]
mod tests;
