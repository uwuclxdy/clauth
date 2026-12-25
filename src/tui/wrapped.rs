//! The yearly recap ("wrapped") behind the Tokens tab: one year's figures off
//! the data the TUI already holds (the tokens worker's stats, the fresh tps
//! snapshot, the price table; no file read of its own), the Dec 12 to Jan 10
//! window it opens in, the clock of the banner every tab shows, and the seen
//! store (`~/.clauth/wrapped.json`) recording each year the user opened. The story
//! told off it is in [`story`], the cards and sentences one year makes in
//! [`script`], the names it calls models by in [`names`], the open overlay and
//! its clock in [`deck`].
//!
//! Token figures count cache tokens wherever a day's split records them, so a
//! day the frozen stats-cache seed covers (`in_out` only) adds its in+out.
//! Day keys are the ledger's UTC dates; "today" and the window are local dates.

mod deck;
pub(crate) mod names;
mod script;
mod story;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, RangeInclusive};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

pub(crate) use deck::{Deck, DeckKey, Shot};
pub(crate) use script::tell;
pub(crate) use story::{
    Card, Delivery, FLOORS, Family, HIDDEN_FOLDER, LAND_MS, OPENING_TAIL_MS, Opening, Run,
    Sentence, Tone, Word, floors,
};

pub(crate) use deck::{COMPACTOR_MS, Compacting, Reveal};
pub(crate) use script::{clock_meridiem, count_text, mon_d, tokens_text};
pub(crate) use story::{Bill, Era, Goodbye, Persona, Poster, Share};

#[cfg(test)]
pub(crate) use story::tests::{opening, opening_data, opening_lines};
#[cfg(test)]
pub(crate) use story::{Eras, Fling};

use super::render::period_cost_backdated;
use crate::pricing::PriceTable;
use crate::tokens::{DayModelTokens, PeriodModel, TokenStats, period_models};
use crate::tps::{DayRatePeaks, Snapshot, merge_rate_peaks};

/// clauth records no data a recap can use before this year.
pub(crate) const FIRST_YEAR: i32 = 2026;

const SEEN_FILE: &str = "wrapped.json";

/// Where wrapped opens on a given local date: Dec 12 through Dec 31 shows that
/// year, Jan 1 through Jan 10 the year before; never a year before
/// [`FIRST_YEAR`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    default_year: i32,
}

impl Window {
    /// `None` outside the window, or when its year predates [`FIRST_YEAR`].
    pub(crate) fn on(today: NaiveDate) -> Option<Self> {
        let default_year = match (today.month(), today.day()) {
            (12, 12..) => today.year(),
            (1, ..=10) => today.year().checked_sub(1)?,
            _ => return None,
        };
        (default_year >= FIRST_YEAR).then_some(Self { default_year })
    }

    /// The year wrapped opens on.
    pub(crate) fn default_year(self) -> i32 {
        self.default_year
    }

    /// Every year that can open, oldest first.
    pub(crate) fn years(self) -> RangeInclusive<i32> {
        FIRST_YEAR..=self.default_year
    }
}

/// One year's recap.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Recap {
    pub(crate) year: i32,
    pub(crate) tokens: u64,
    /// January first.
    pub(crate) months: [u64; 12],
    /// One entry per calendar day of the year, Jan 1 first.
    pub(crate) days: Vec<HeatDay>,
    /// The day with the most tokens, the earliest on a tie; `None` when the
    /// year recorded none.
    pub(crate) busiest: Option<DayTokens>,
    /// Days with any tokens.
    pub(crate) active_days: usize,
    pub(crate) mix: TokenMix,
    /// Most tokens first, then name order.
    pub(crate) models: Vec<ModelRecap>,
    /// `None` while no price table is loaded.
    pub(crate) cost: Option<YearCost>,
    /// The latest of the models' back-dating starts: the days before it are
    /// priced at the first known rate. `None` when no day was back-dated.
    pub(crate) backdated_from: Option<NaiveDate>,
    /// `None` when the year recorded no speed data.
    pub(crate) speed: Option<SpeedRecap>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeatDay {
    pub(crate) date: NaiveDate,
    pub(crate) tokens: u64,
    /// After the local date the recap was built on. A UTC day key can run a
    /// day ahead of the local date, so a future day may still hold tokens.
    pub(crate) future: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DayTokens {
    pub(crate) date: NaiveDate,
    pub(crate) tokens: u64,
}

/// The year's tokens by bucket. `unsplit` is the in+out of the days the
/// stats-cache seed covers, which record no bucket split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TokenMix {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_create: u64,
    pub(crate) unsplit: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelRecap {
    pub(crate) model: String,
    pub(crate) tokens: u64,
    /// `None` while no price table is loaded.
    pub(crate) cost: Option<ModelCost>,
    /// The day the table first prices the model, when some of its days
    /// predate it and took its rates; `None` when none did.
    pub(crate) backdated_from: Option<NaiveDate>,
    /// Its tokens on each ledger day that has any.
    pub(crate) days: BTreeMap<NaiveDate, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ModelCost {
    Priced {
        usd: f64,
        /// Of the year's cost; `None` when the year cost nothing.
        share: Option<f64>,
        /// Some of its tokens fall on seed days, whose missing split leaves
        /// them without a cost.
        unsplit_days: bool,
        /// Some of its token-bearing days carry no rate in the price table.
        unpriced_days: bool,
    },
    /// The price table has no rate for any of its days.
    Unpriced,
    /// Only seed days, whose missing split leaves nothing to price.
    Unsplit,
}

impl ModelCost {
    /// Some of its tokens carry no cost: the figure is a floor (`+`).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only tests call a model's floor")
    )]
    pub(crate) fn floor(self) -> bool {
        match self {
            Self::Priced {
                unsplit_days,
                unpriced_days,
                ..
            } => unsplit_days || unpriced_days,
            Self::Unpriced | Self::Unsplit => true,
        }
    }
}

/// The year's cost, with a count per reason some tokens carry no cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct YearCost {
    pub(crate) usd: f64,
    /// Models the price table prices on none of their days.
    pub(crate) unpriced_models: usize,
    /// Models whose cost leaves out seed days, for lack of a split: those
    /// with only seed days and priced models with some.
    pub(crate) unsplit_models: usize,
    /// Priced models with some token-bearing day the price table cannot price.
    pub(crate) partly_priced_models: usize,
}

impl YearCost {
    /// Some tokens carry no cost: the total is a floor (`+`).
    pub(crate) fn floor(&self) -> bool {
        self.unpriced_models > 0 || self.unsplit_models > 0 || self.partly_priced_models > 0
    }
}

/// The year's rate peaks (the busiest 10 s window's tok/s, per day).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpeedRecap {
    /// The first day of the year with any speed data.
    pub(crate) since: NaiveDate,
    /// The highest total rate, the earliest day on a tie.
    pub(crate) peak: Option<DayRate>,
    /// Each model's highest rate and its day (the earliest on a tie), fastest
    /// first, then name order.
    pub(crate) models: Vec<ModelRate>,
    /// Each day's total peak, in date order; days without one are absent.
    pub(crate) days: Vec<DayRate>,
}

impl SpeedRecap {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only tests ask for the fastest model")
    )]
    pub(crate) fn fastest(&self) -> Option<&ModelRate> {
        self.models.first()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DayRate {
    pub(crate) date: NaiveDate,
    pub(crate) rate: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelRate {
    pub(crate) model: String,
    pub(crate) rate: f64,
    pub(crate) date: NaiveDate,
}

impl Recap {
    /// `year`'s recap off `stats` and the fresh tps snapshot (`fresh`, which
    /// holds the days the speed ledger has not folded yet), priced through
    /// `prices` with the Tokens tab's own day pricing, except that a day before
    /// the model's first rate row takes that row's rates; `today` is the local
    /// date.
    pub(crate) fn build(
        stats: &TokenStats,
        fresh: Option<&Snapshot>,
        prices: Option<&PriceTable>,
        year: i32,
        today: NaiveDate,
    ) -> Self {
        let (from, to) = (format!("{year:04}-01-01"), format!("{year:04}-12-31"));
        // A key that is no calendar date (`2026-1-5`) sorts inside the year's
        // string range yet is no day of it: every figure leaves it out, so the
        // months and days still sum to the total.
        let year_rows: Vec<DayModelTokens> = stats
            .daily_models
            .iter()
            .filter(|row| day_key(&row.date).is_some_and(|d| d.year() == year))
            .cloned()
            .collect();
        let rows = period_models(&year_rows, &from, &to);
        let days = heat_days(&year_rows, year, today);
        let mut months = [0u64; 12];
        for d in &days {
            if let Some(m) = months.get_mut(d.date.month0() as usize) {
                *m = m.saturating_add(d.tokens);
            }
        }
        let busiest = days
            .iter()
            .filter(|d| d.tokens > 0)
            .fold(None::<DayTokens>, |best, d| match best {
                Some(b) if b.tokens >= d.tokens => Some(b),
                _ => Some(DayTokens {
                    date: d.date,
                    tokens: d.tokens,
                }),
            });
        let mix = rows.iter().fold(TokenMix::default(), |acc, m| TokenMix {
            input: acc.input.saturating_add(m.split.input),
            output: acc.output.saturating_add(m.split.output),
            cache_read: acc.cache_read.saturating_add(m.split.cache_read),
            cache_create: acc.cache_create.saturating_add(m.split.cache_create),
            unsplit: acc
                .unsplit
                .saturating_add(m.in_out.saturating_sub(m.split.in_out())),
        });
        let (mut models, cost) = model_recaps(&rows, prices);
        for row in &year_rows {
            let (Some(date), Some(model)) = (
                day_key(&row.date),
                models.iter_mut().find(|m| m.model == row.model),
            ) else {
                continue;
            };
            let tokens = day_row_tokens(row);
            if tokens > 0 {
                let day = model.days.entry(date).or_default();
                *day = day.saturating_add(tokens);
            }
        }
        let backdated_from = models.iter().filter_map(|m| m.backdated_from).max();
        Self {
            year,
            tokens: models.iter().fold(0, |sum, m| sum.saturating_add(m.tokens)),
            months,
            active_days: days.iter().filter(|d| d.tokens > 0).count(),
            busiest,
            days,
            mix,
            models,
            cost,
            backdated_from,
            speed: speed_recap(stats, fresh, &from, &to),
        }
    }
}

/// A model's tokens: its in+out on every day plus the cache buckets of the
/// days that carry a split.
fn row_tokens(m: &PeriodModel) -> u64 {
    m.in_out
        .saturating_add(m.split.cache_read)
        .saturating_add(m.split.cache_create)
}

fn heat_days(rows: &[DayModelTokens], year: i32, today: NaiveDate) -> Vec<HeatDay> {
    let mut days: Vec<HeatDay> = NaiveDate::from_ymd_opt(year, 1, 1)
        .into_iter()
        .flat_map(|first| first.iter_days())
        .take_while(|d| d.year() == year)
        .map(|date| HeatDay {
            date,
            tokens: 0,
            future: date > today,
        })
        .collect();
    for row in rows {
        let Some(date) = day_key(&row.date).filter(|d| d.year() == year) else {
            continue;
        };
        if let Some(day) = days.get_mut(date.ordinal0() as usize) {
            day.tokens = day.tokens.saturating_add(day_row_tokens(row));
        }
    }
    days
}

/// One ledger row's tokens: its in+out plus the cache buckets of its split.
fn day_row_tokens(row: &DayModelTokens) -> u64 {
    let cache = row
        .split
        .as_ref()
        .map_or(0, |s| s.cache_read.saturating_add(s.cache_create));
    row.in_out.saturating_add(cache)
}

/// A canonical `YYYY-MM-DD` day key; any other spelling is no day.
fn day_key(key: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(key, "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m-%d").to_string() == key)
}

fn model_recaps(
    rows: &[PeriodModel],
    prices: Option<&PriceTable>,
) -> (Vec<ModelRecap>, Option<YearCost>) {
    let mut models: Vec<ModelRecap> = rows
        .iter()
        .filter(|m| row_tokens(m) > 0)
        .map(|m| {
            let (cost, backdated_from) = match prices {
                Some(p) => {
                    let (cost, backdated_from) = model_cost(p, m);
                    (Some(cost), backdated_from)
                }
                None => (None, None),
            };
            ModelRecap {
                model: m.model.clone(),
                tokens: row_tokens(m),
                cost,
                backdated_from,
                days: BTreeMap::new(),
            }
        })
        .collect();
    models.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
    let cost = prices.map(|_| {
        let mut year = YearCost {
            usd: 0.0,
            unpriced_models: 0,
            unsplit_models: 0,
            partly_priced_models: 0,
        };
        for m in &models {
            match m.cost {
                Some(ModelCost::Priced {
                    usd,
                    unsplit_days,
                    unpriced_days,
                    ..
                }) => {
                    year.usd += usd;
                    year.unsplit_models += usize::from(unsplit_days);
                    year.partly_priced_models += usize::from(unpriced_days);
                }
                Some(ModelCost::Unpriced) => year.unpriced_models += 1,
                Some(ModelCost::Unsplit) => year.unsplit_models += 1,
                None => {}
            }
        }
        year
    });
    if let Some(year) = cost
        && year.usd > 0.0
    {
        for m in &mut models {
            if let Some(ModelCost::Priced { usd, share, .. }) = &mut m.cost {
                *share = Some(*usd / year.usd);
            }
        }
    }
    (models, cost)
}

/// The model's cost and, when some of its days predate the first day the table
/// prices it and took that day's rates, that day.
fn model_cost(p: &PriceTable, m: &PeriodModel) -> (ModelCost, Option<NaiveDate>) {
    // A date-less row has no day to price; keep it Unsplit rather than letting
    // a `from_full` row's aggregate split fall to the Unpriced arm.
    if m.days.is_empty() {
        return (ModelCost::Unsplit, None);
    }
    // Only a canonical day can be reported, and a back-dating the card cannot
    // state is not applied.
    let first_day = p
        .first_rate_day(&m.model)
        .filter(|day| day_key(day).is_some());
    match period_cost_backdated(p, m, first_day) {
        Some((c, backdated)) => (
            ModelCost::Priced {
                usd: c.usd,
                share: None,
                unsplit_days: !m.split_complete,
                unpriced_days: c.unpriced > 0,
            },
            if backdated {
                first_day.and_then(day_key)
            } else {
                None
            },
        ),
        None if m.split.total() > 0 => (ModelCost::Unpriced, None),
        None => (ModelCost::Unsplit, None),
    }
}

/// The speed ledger's days and rate peaks, with the fresh snapshot's merged
/// in per day the way the producer's fold merges them.
fn speed_recap(
    stats: &TokenStats,
    fresh: Option<&Snapshot>,
    from: &str,
    to: &str,
) -> Option<SpeedRecap> {
    let year = (Bound::Included(from), Bound::Included(to));
    let mut peaks: BTreeMap<NaiveDate, DayRatePeaks> = BTreeMap::new();
    let fresh_peaks = fresh
        .into_iter()
        .flat_map(|s| s.rate_peaks.range::<str, _>(year));
    for (key, day) in stats
        .speed_rate_peaks
        .range::<str, _>(year)
        .chain(fresh_peaks)
    {
        if let Some(date) = day_key(key) {
            let slot = peaks.entry(date).or_default();
            *slot = merge_rate_peaks(std::mem::take(slot), day.clone());
        }
    }
    peaks.retain(|_, p| p.total.is_some() || !p.models.is_empty() || !p.accounts.is_empty());
    let fresh_cells = fresh.into_iter().flat_map(|s| s.days.range::<str, _>(year));
    let since = stats
        .speed_cells
        .range::<str, _>(year)
        .chain(fresh_cells)
        .filter(|(_, accounts)| accounts.values().any(|models| !models.is_empty()))
        .filter_map(|(key, _)| day_key(key))
        .chain(peaks.keys().copied())
        .min()?;
    let days: Vec<DayRate> = peaks
        .iter()
        .filter_map(|(date, p)| {
            p.total.map(|t| DayRate {
                date: *date,
                rate: t.value,
            })
        })
        .collect();
    let peak = days
        .iter()
        .copied()
        .fold(None::<DayRate>, |best, d| match best {
            Some(b) if b.rate >= d.rate => Some(b),
            _ => Some(d),
        });
    let mut by_model: BTreeMap<&str, DayRate> = BTreeMap::new();
    for (date, p) in &peaks {
        for (model, at) in &p.models {
            let day = DayRate {
                date: *date,
                rate: at.value,
            };
            by_model
                .entry(model.as_str())
                .and_modify(|best| {
                    if day.rate > best.rate {
                        *best = day;
                    }
                })
                .or_insert(day);
        }
    }
    let mut models: Vec<ModelRate> = by_model
        .into_iter()
        .map(|(model, d)| ModelRate {
            model: model.to_owned(),
            rate: d.rate,
            date: d.date,
        })
        .collect();
    models.sort_by(|a, b| {
        b.rate
            .total_cmp(&a.rate)
            .then_with(|| a.model.cmp(&b.model))
    });
    Some(SpeedRecap {
        since,
        peak,
        models,
        days,
    })
}

/// The frame loop's draw interval while one of the recap's animations moves,
/// under the 80 ms tick: about 30 frames a second.
pub(crate) const FAST_FRAME: Duration = Duration::from_millis(33);

/// How long the banner compacts on its first appearance in a run, before it
/// reads ready.
pub(crate) const BANNER_FIRST_MS: u64 = 2_400;

/// How long the compacting banner's fill takes to cross the row.
pub(crate) const BANNER_CREST_MS: u64 = 2_000;

/// How often a calm crest crosses the settled banner, counted from the
/// banner's first appearance.
pub(crate) const BANNER_EVERY_MS: u64 = 7_000;

/// How long a calm crest takes to cross the row.
pub(crate) const BANNER_CALM_MS: u64 = 1_600;

/// Where the banner's motion stands, some milliseconds after it first showed
/// in this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sweep {
    /// Compacting, on its first appearance: this far in.
    First(u64),
    /// A calm crest, this far in.
    Calm(u64),
    /// Nothing moves.
    Still,
}

impl Sweep {
    pub(crate) fn at(elapsed: u64) -> Self {
        if elapsed < BANNER_FIRST_MS {
            return Self::First(elapsed);
        }
        match elapsed % BANNER_EVERY_MS {
            into if elapsed >= BANNER_EVERY_MS && into < BANNER_CALM_MS => Self::Calm(into),
            _ => Self::Still,
        }
    }

    pub(crate) fn moving(self) -> bool {
        self != Self::Still
    }
}

/// The years opened so far (`~/.clauth/wrapped.json`, `{"opened":[2026]}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    opened: BTreeSet<i32>,
}

impl Seen {
    /// The seen file under `clauth_dir`.
    pub(crate) fn path(clauth_dir: &Path) -> PathBuf {
        clauth_dir.join(SEEN_FILE)
    }

    /// A missing, unreadable, non-regular, oversized or malformed file reads
    /// as no year opened. Bounded and FIFO-safe: it runs on the TUI thread.
    pub(crate) fn load(clauth_dir: &Path) -> Self {
        const CAP: u64 = crate::runtime::RECORD_READ_CAP;
        // One byte past the cap tells an oversized file from one at the cap,
        // so a valid document padded past it is refused, not read by its head.
        crate::runtime::read_regular_capped(&Self::path(clauth_dir), CAP.saturating_add(1))
            .ok()
            .flatten()
            .filter(|bytes| u64::try_from(bytes.len()).is_ok_and(|len| len <= CAP))
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn is_opened(&self, year: i32) -> bool {
        self.opened.contains(&year)
    }

    /// Holds `year` opened for this run only, writing nothing: `false` when
    /// it already was.
    pub(crate) fn mark_opened(&mut self, year: i32) -> bool {
        self.opened.insert(year)
    }

    /// Records `year` opened, keeping the years the file gained since
    /// [`Seen::load`] (another clauth run). `self` holds `year` even when the
    /// write fails, so this run treats it as opened.
    pub(crate) fn record(&mut self, clauth_dir: &Path, year: i32) -> std::io::Result<()> {
        self.opened.extend(Self::load(clauth_dir).opened);
        self.opened.insert(year);
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        crate::profile::atomic_write_600(&Self::path(clauth_dir), bytes)
    }
}

#[cfg(test)]
#[path = "../../tests/inline/tui_wrapped.rs"]
mod tests;
