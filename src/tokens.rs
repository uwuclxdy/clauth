//! Token-usage statistics for the "tokens" TUI tab.
//!
//! # Design
//!
//! Two-phase load, emitted as two events per run so the tab paints instantly:
//! 1. **Base stats** ([`load_frozen_base`]) — parsed from
//!    `~/.clauth/stats-base.json`, a frozen copy of the
//!    `~/.claude/stats-cache.json` Claude Code maintains as a pre-aggregated
//!    lifetime snapshot. The global file advances when a shared tree's `/stats`
//!    result goes back at the tree's end; the frozen copy does not, so the tab's
//!    figures never move with it. A single small JSON file, so it returns in well
//!    under a millisecond and is the tab's first paint instead of a blank
//!    "reading ~/.claude".
//! 2. **Live top-up** ([`merge_topup`]) — appends days from `~/.claude/projects/`
//!    transcripts strictly newer than the base's `lastComputedDate`, avoiding
//!    double-counting days already in the snapshot. The recursive sweep also
//!    reaches subagent/workflow transcripts under `<session>/subagents/`. Each
//!    response is deduplicated by `message.id` (a content composite when absent,
//!    so an id-less line still dedups), and each message by line `uuid`, so a
//!    response mirrored into more than one file is counted once. Beyond tokens,
//!    the top-up reconstructs post-cutoff message/session/hour counts so the
//!    lifetime card and activity graph track the same live window as the token
//!    bars rather than freezing at `lastComputedDate`.
//!
//! The background sweep keeps a per-file contribution cache ([`TopUpCache`]) so
//! each 90s refresh re-reads only transcripts whose mtime advanced — the rest are
//! re-merged from memory, avoiding a full multi-hundred-MB re-read every cycle.
//!
//! # Durable ledger ([`crate::token_ledger`])
//!
//! The top-up alone is fragile: it assumes transcripts exist for every day after
//! `lastComputedDate`, but CC prunes them past `cleanupPeriodDays`, so a day after
//! a frozen base but before the retention horizon would be counted nowhere. The
//! ledger closes that: each finalized day's split is written once to
//! `~/.clauth/token_ledger.json` and folded back on load, and its watermark
//! becomes the sweep's effective cutoff — so a frozen base can't keep the
//! cold-start read growing either. Days recorded before the hourly axis carry
//! no per-hour buckets; on the first run after an upgrade, a one-shot backfill
//! ([`backfill_corpus`] + [`crate::token_ledger::Ledger::backfill_hours`])
//! re-derives them from the pre-watermark corpus and fills the rows whose flat
//! totals still match, so past days price peak/off-peak exactly where the
//! transcripts still cover them.
//!
//! # Caveat
//!
//! `stats-cache.json` reflects **all** Claude Code usage across all profiles and
//! accounts on this machine (global pool), as do the shared-runtime transcripts.
//! An `--isolated` session keeps its own throwaway store, so its usage is NOT
//! counted here. The top-up reads every JSONL file past the ledger watermark at
//! load time, which may span all profiles that share a home. This is intentional
//! — the tokens tab shows aggregate usage.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::logline::logline;
use crate::poll::run_polling_loop;
use crate::pricing::HourTokens;
use crate::usage::{epoch_secs_to_iso, iso_to_epoch_secs, now_epoch_secs};

// ── Refresh cadence ─────────────────────────────────────────────────────────

const REFRESH_INTERVAL: Duration = Duration::from_secs(90);

// ── Usage reporting shapes ───────────────────────────────────────────────────

/// How one (transcript file, model)'s usage lines report cache. CC-side
/// Anthropic-compat endpoints misreport in two known ways, detected from the
/// usage rows' own structure — never from model names or hostnames, since the
/// same model id is served by both a healthy and a broken endpoint on different
/// days (the `glm-5.3` official-z.ai vs tokenrouter split). The discriminators,
/// measured 2026-09-10 over the operator corpus: a whole-prompt reporter's
/// `input` contains its cached prefix, so `input >= cache_read` on every
/// non-degenerate row (a degenerate or mixed-segment row can dip below — the
/// ladder's half-of-read-bearing fraction gate absorbs those);
/// an Anthropic-shaped reporter accumulates
/// `cache_read(t+1) ≈ cache_read(t) + input(t)` (under 1% deviation per
/// pair, while a whole-prompt reporter that also caches the prior response
/// reaches only `cache_read(t+1) ≈ input(t) + output(t)` and misses the
/// `cache_read(t)` term at ~50% deviation); a fully-cached whole-prompt
/// reporter emits `input == cache_read` exactly, per row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UsageShape {
    /// Anthropic semantics: `input` is the uncached tail, cache metrics are
    /// truthful. Nothing corrected.
    #[default]
    Healthy,
    /// Whole prompt in `input` (OpenAI-shaped): the cached prefix is reported
    /// in both `input` and `cache_read`, so every downstream number
    /// double-counts it. `input` is corrected to `input - cache_read` per row.
    WholePromptInput,
    /// `cache_read` is present but no cache write is ever reported (always 0
    /// `cache_create`): the read metric is truthful, the write metric is
    /// absent. Nothing corrected, marked.
    NoCacheWrites,
    /// No cache metrics at all (both always 0): the provider reports only
    /// in/out. Nothing corrected, no cache lens.
    NoCacheReporting,
}

/// Usage rows below this count classify as [`UsageShape::Healthy`] — never
/// correct on statistical evidence. The exact per-row signature
/// (`input == cache_read`) is not statistical and checks before the floor.
const USAGE_ROW_FLOOR: usize = 8;

/// Relative deviation (percent) the accumulation identity
/// `cache_read(t+1) ≈ cache_read(t) + input(t)` tolerates: measured
/// 2026-09-10 over the operator corpus, true Anthropic-shaped pairs sit
/// under 1%, while whole-prompt reporters that also cache the prior response
/// miss the `cache_read(t)` term and deviate ~50%.
const CHAIN_IDENTITY_TOLERANCE_PCT: u64 = 5;

/// Absolute token slack the accumulation identity tolerates below its
/// relative bound: cache counters are block-quantized (multiples of 64), so
/// genuine early pairs with small denominators exceed the relative bound on
/// rounding alone.
const CHAIN_IDENTITY_SLACK_FLOOR: u64 = 128;

/// Rank for merging shapes across rows of one aggregate: the strongest claim
/// wins, so an aggregate touching any corrected row renders its marker.
fn shape_rank(s: UsageShape) -> u8 {
    match s {
        UsageShape::WholePromptInput => 3,
        UsageShape::NoCacheWrites => 2,
        UsageShape::NoCacheReporting | UsageShape::Healthy => 0,
    }
}

impl UsageShape {
    /// Combine the shapes of rows folded into one aggregate row: the strongest
    /// claim wins, so a model whose day-rows mix a healthy endpoint with a
    /// whole-prompt one still renders the correction marker.
    pub(crate) fn merge(self, other: UsageShape) -> UsageShape {
        if shape_rank(other) > shape_rank(self) {
            other
        } else {
            self
        }
    }
}

/// Classify each (model)'s usage rows within one transcript file and correct
/// whole-prompt `input` in place, stamping the class onto every usage row so
/// downstream accumulations carry it. Runs after
/// [`collapse_streamed_turns`], so streaming deltas never skew the evidence.
/// Per (file, model) — the finest attribution the transcript offers (no
/// endpoint field exists), which is what separates a model id served by a
/// healthy endpoint on one day from a broken one on another.
///
/// The ladder, exact per-row evidence first:
///
/// 1. Any `cache_create > 0`: the write metric exists — Anthropic semantics,
///    [`UsageShape::Healthy`]. Outranks every other signature: a file mixing
///    write-bearing rows with fully-cached-looking ones is Anthropic-shaped,
///    never corrected.
/// 2. `input == cache_read` on a majority of read-bearing rows: the whole
///    prompt is reported as fully cached — [`UsageShape::WholePromptInput`].
///    Exact, so it decides even below [`USAGE_ROW_FLOOR`]; a majority, so one
///    partial or degenerate row does not defeat the class.
/// 3. Thin evidence means Anthropic semantics: [`UsageShape::Healthy`].
/// 4. No read metric at all: [`UsageShape::NoCacheReporting`].
/// 5. Anthropic-shaped read evidence dominates — [`UsageShape::NoCacheWrites`]:
///    rows with `input < cache_read` reach at least half the read-bearing rows
///    (a whole-prompt reporter's `input` contains its cached prefix, so a
///    dipping row is Anthropic evidence; a mixed file after a mid-session
///    endpoint swap or a degenerate row dips far below half), or the
///    accumulation identity holds for a majority of pairs. The consequence
///    `cache_read(t+1) > input(t)` alone is NOT the test, since a whole-prompt
///    reporter that also caches the prior response reaches
///    `cache_read(t+1) ≈ input(t) + output(t)` and beats it.
/// 6. Otherwise `input` grows past a lagging read metric: whole-prompt
///    reporting with a partially cached prompt —
///    [`UsageShape::WholePromptInput`].
fn apply_usage_shapes(recs: &mut [LineRec]) {
    let mut by_model: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, r) in recs.iter().enumerate() {
        if r.has_usage && !r.advisor {
            by_model.entry(r.model.clone()).or_default().push(i);
        }
    }
    for idxs in by_model.values() {
        let any_cache_create = idxs.iter().any(|&i| recs[i].cache_create > 0);
        let any_cache_read = idxs.iter().any(|&i| recs[i].cache_read > 0);

        let shape = if any_cache_create {
            UsageShape::Healthy
        } else if majority_read_rows_input_eq_cache_read(recs, idxs) {
            UsageShape::WholePromptInput
        } else if idxs.len() < USAGE_ROW_FLOOR {
            UsageShape::Healthy
        } else if !any_cache_read {
            UsageShape::NoCacheReporting
        } else if anthropic_read_evidence(recs, idxs) {
            UsageShape::NoCacheWrites
        } else {
            UsageShape::WholePromptInput
        };

        if shape == UsageShape::WholePromptInput {
            // The cached prefix rides both `input` and `cache_read`; drop it
            // from `input` so the uncached tail is what remains, per row.
            for &i in idxs {
                recs[i].input = recs[i].input.saturating_sub(recs[i].cache_read);
            }
        }
        for &i in idxs {
            recs[i].shape = shape;
        }
    }
}

/// Whether `input == cache_read` on a majority of the rows that report a
/// read metric (at least one): the whole-prompt-fully-cached signature.
/// Read-bearing rows only, so a cold-start or cache-field-absent row never
/// votes; a majority, so one partial or degenerate row does not defeat the
/// class.
fn majority_read_rows_input_eq_cache_read(recs: &[LineRec], idxs: &[usize]) -> bool {
    let mut bearing = 0usize;
    let mut equal = 0usize;
    for &i in idxs {
        if recs[i].cache_read > 0 {
            bearing += 1;
            if recs[i].input == recs[i].cache_read {
                equal += 1;
            }
        }
    }
    bearing > 0 && equal * 2 > bearing
}

/// Whether the Anthropic-shaped read evidence dominates: rows with
/// `input < cache_read` reach at least half the read-bearing rows, or the
/// accumulation identity holds for a majority of pairs. A whole-prompt
/// reporter's `input` contains its cached prefix, so a dipping row is
/// Anthropic evidence — but a mixed file (an endpoint swap mid-session) or a
/// degenerate row dips without the file being Anthropic-shaped, and those
/// measure far below half while the identity stays broken, so the fraction
/// gates the sparse cases.
fn anthropic_read_evidence(recs: &[LineRec], idxs: &[usize]) -> bool {
    let mut bearing = 0usize;
    let mut dips = 0usize;
    for &i in idxs {
        if recs[i].cache_read > 0 {
            bearing += 1;
            if recs[i].input < recs[i].cache_read {
                dips += 1;
            }
        }
    }
    dips * 2 >= bearing || majority_pairs_cache_read_accumulates(recs, idxs)
}

/// Whether a majority of consecutive row pairs where BOTH rows report a read
/// metric satisfy the accumulation identity `cache_read(t+1) ≈ cache_read(t) +
/// input(t)` — the new tail joins the cached prefix — within
/// [`CHAIN_IDENTITY_TOLERANCE_PCT`] relative deviation or
/// [`CHAIN_IDENTITY_SLACK_FLOOR`] absolute tokens. A pair whose earlier row
/// reports no read metric cannot discriminate: the identity degenerates to
/// `cache_read(t+1) ≈ input(t)`, which a whole-prompt reporter that also
/// caches the prior response satisfies within its `output(t)`; a pair whose
/// later row reports none breaks the chain entirely. Neither is counted.
fn majority_pairs_cache_read_accumulates(recs: &[LineRec], idxs: &[usize]) -> bool {
    let mut counted = 0usize;
    let mut accumulates = 0usize;
    for w in idxs.windows(2) {
        let (prev, next) = (&recs[w[0]], &recs[w[1]]);
        if prev.cache_read == 0 || next.cache_read == 0 {
            continue;
        }
        counted += 1;
        let expected = prev.cache_read.saturating_add(prev.input);
        let deviation = next.cache_read.abs_diff(expected);
        let bound = (expected / 100)
            .saturating_mul(CHAIN_IDENTITY_TOLERANCE_PCT)
            .max(CHAIN_IDENTITY_SLACK_FLOOR);
        if deviation <= bound {
            accumulates += 1;
        }
    }
    accumulates * 2 > counted
}

// ── Public types ─────────────────────────────────────────────────────────────

/// Per-model lifetime aggregate. `input`/`output` exclude cache; cache is
/// separate. `input` is already the corrected uncached tail when the model's
/// rows were classified [`UsageShape::WholePromptInput`] upstream in
/// `parse_file`; [`ModelTokens::shape`] carries the class so the render can
/// mark it.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelTokens {
    pub(crate) model: String,
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_create: u64,
    /// The fast-mode subset of the four buckets above — always ≤ the totals,
    /// since the same usage lines fill both (mirrors [`HourTokens`]' `fast_*`
    /// fields). The flat cost surfaces price this subset at the model's fast
    /// rate and the remainder at the standard one.
    pub(crate) fast_input: u64,
    pub(crate) fast_output: u64,
    pub(crate) fast_cache_read: u64,
    pub(crate) fast_cache_create: u64,
    pub(crate) shape: UsageShape,
}

impl ModelTokens {
    /// input + output (matches stats-cache `dailyModelTokens` semantics).
    pub(crate) fn in_out(&self) -> u64 {
        self.input.saturating_add(self.output)
    }

    /// input + output + cache_read + cache_create.
    pub(crate) fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_create)
    }
}

/// Per-day in+out token total summed across all models that day.
#[derive(Debug, Clone)]
pub(crate) struct DayTokens {
    pub(crate) date: String, // "YYYY-MM-DD"
    pub(crate) tokens: u64,
}

/// One model's tokens on one day. stats-cache days publish only the combined
/// in+out per model, so `split` is `None` for them; transcript-derived
/// (post-cutoff) days carry the full in/out/cache split.
#[derive(Debug, Clone)]
pub(crate) struct DayModelTokens {
    pub(crate) date: String, // "YYYY-MM-DD"
    pub(crate) model: String,
    pub(crate) in_out: u64,
    /// Full split when known; `split.model` mirrors `model`.
    pub(crate) split: Option<ModelTokens>,
    /// Per-hour buckets (index = hour 0..23) when the source carried
    /// timestamps: transcript-derived rows and v2-ledger rows. `None` for
    /// stats-cache (pre-cutoff) rows and v1-ledger rows — approximation:
    /// those days price at the default tier on their dated rate.
    pub(crate) hours: Option<[HourTokens; 24]>,
}

/// One day's contribution to a [`PeriodModel`]: the full split plus its
/// per-hour buckets when the source carried them (`None` for v1-ledger days,
/// which price at the default tier).
#[derive(Debug, Clone)]
pub(crate) struct PeriodDay {
    pub(crate) date: String, // "YYYY-MM-DD"
    pub(crate) split: ModelTokens,
    pub(crate) hours: Option<[HourTokens; 24]>,
}

/// One model's aggregate over a date range ([`period_models`]). `split` sums
/// only the split-bearing days, so it is a floor unless `split_complete` —
/// cache figures and cost are exact only when every day in range carried one.
#[derive(Debug, Clone)]
pub(crate) struct PeriodModel {
    pub(crate) model: String,
    pub(crate) in_out: u64,
    pub(crate) split: ModelTokens,
    pub(crate) split_complete: bool,
    /// The split-bearing days that make up `split`, in date order — so a
    /// period cost can price each day at its dated rate and each hour at its
    /// own rate. Stats-cache days contribute in+out and the
    /// incomplete flag but no row; `from_full` rows carry none (they hold no
    /// dates).
    pub(crate) days: Vec<PeriodDay>,
}

impl PeriodModel {
    /// Wrap a fully-known aggregate (lifetime / today rows) so every Tokens
    /// view ranks and renders through one row type.
    pub(crate) fn from_full(m: &ModelTokens) -> Self {
        Self {
            model: m.model.clone(),
            in_out: m.in_out(),
            split: m.clone(),
            split_complete: true,
            days: Vec::new(),
        }
    }

    /// Display/ranking metric. Cache joins the count only when the split is
    /// fully known — callers pass `count_cache && all rows complete` so a
    /// partial split never mixes bases across rows of one list.
    pub(crate) fn metric(&self, count_cache: bool) -> u64 {
        if count_cache && self.split_complete {
            self.split.total()
        } else {
            self.in_out
        }
    }
}

/// The `count_cache` basis actually usable for a row list: cache joins the
/// counts only when every row's split is fully known, so one list never mixes
/// bases across rows.
pub(crate) fn effective_cache_basis(rows: &[PeriodModel], count_cache: bool) -> bool {
    count_cache && rows.iter().all(|m| m.split_complete)
}

/// Per-day activity counts (from stats-cache `dailyActivity`).
#[derive(Debug, Clone)]
pub(crate) struct DayActivity {
    pub(crate) date: String,
    pub(crate) messages: u64,
    pub(crate) sessions: u64,
    pub(crate) tool_calls: u64,
}

/// Per-hour token buckets for one model on one day — the per-model twin of
/// [`DaySummary::token_hours`]. Index = hour of day 0..23.
#[derive(Debug, Clone)]
pub(crate) struct HourlyModel {
    pub(crate) model: String,
    pub(crate) hours: [HourTokens; 24],
}

/// One (model, day) pair's per-hour buckets, aggregated over a single
/// transcript file by [`file_hourly_model_tokens`] — the sessions surface's
/// dated-cost view. Index = hour of day 0..23.
#[derive(Debug, Clone)]
pub(crate) struct HourlyDayModel {
    pub(crate) model: String,
    pub(crate) day: String, // "YYYY-MM-DD"
    pub(crate) hours: [HourTokens; 24],
}

/// Single-day token + message rollup, built live from today's transcripts during
/// the top-up pass (so it carries the full in/out/cache split, unlike `DayTokens`).
#[derive(Debug, Clone, Default)]
pub(crate) struct DaySummary {
    pub(crate) date: String,
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_create: u64,
    /// User/assistant messages seen for the day (transcript-derived).
    pub(crate) messages: u64,
    /// Message count per hour of day for the day, index = hour 0..23 — the
    /// daily-period twin of `TokenStats::hour_counts`.
    pub(crate) hours: [u64; 24],
    /// Token buckets per hour of day for the day, index = hour 0..23 — the
    /// per-hour twin of the flat totals above, so cost can price each hour at
    /// its own rate (peak/off-peak). Exact: every top-up rec carries its hour.
    pub(crate) token_hours: [HourTokens; 24],
    /// Per-hour buckets per model, one entry per model in `models` (same
    /// DESC-by-total order). Carried so cost can be priced per model per hour.
    pub(crate) model_hours: Vec<HourlyModel>,
    /// Per-model breakdown of the day's tokens. Carried so cost can be priced
    /// per model (rates differ by family) — the day's lifetime totals can't be
    /// isolated from `TokenStats::models`. Empty until the top-up populates it.
    pub(crate) models: Vec<ModelTokens>,
    /// Strongest usage-reporting shape among the day's (file, model) rows,
    /// so the day's headline rows can render the correction marker.
    pub(crate) shape: UsageShape,
}

impl DaySummary {
    pub(crate) fn in_out(&self) -> u64 {
        self.input.saturating_add(self.output)
    }

    pub(crate) fn total(&self) -> u64 {
        self.in_out()
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_create)
    }
}

/// Aggregated token statistics view-model.
#[derive(Debug, Clone, Default)]
pub(crate) struct TokenStats {
    /// All models individually, sorted DESC by total(). Grouping is a render concern.
    pub(crate) models: Vec<ModelTokens>,
    pub(crate) daily: Vec<DayTokens>, // chronological ASC by date
    /// Per-day per-model tokens, ASC by (date, model) — feeds the weekly /
    /// monthly period lens. Pre-cutoff entries are in+out only (see
    /// [`DayModelTokens::split`]).
    pub(crate) daily_models: Vec<DayModelTokens>,
    pub(crate) activity: Vec<DayActivity>, // chronological ASC by date
    pub(crate) hour_counts: [u64; 24],     // index = hour of day 0..23
    pub(crate) total_input: u64,
    pub(crate) total_output: u64,
    pub(crate) total_cache_read: u64,
    pub(crate) total_cache_create: u64,
    pub(crate) total_sessions: u64,
    pub(crate) total_messages: u64,
    pub(crate) first_session_date: Option<String>, // raw ISO from stats-cache
    pub(crate) last_computed_date: Option<String>, // "YYYY-MM-DD" from stats-cache
    pub(crate) topped_up_through: Option<String>,  // latest "YYYY-MM-DD" added by top-up
    /// Today's usage, built live from transcripts; `None` when idle today.
    pub(crate) today: Option<DaySummary>,
    /// The ledger's tps speed rows summed per finalized day across accounts
    /// and models: date → (output, gen_ms). Avg speed = output ÷ seconds.
    pub(crate) speed_days: std::collections::BTreeMap<String, crate::tps::DaySum>,
    /// The same ledger days per (account, model) cell, so a day the producer's
    /// cache also holds merges per model, as the fold stores it.
    pub(crate) speed_cells: crate::tps::DaySums,
    /// The ledger's per-day rate peaks (date → the busiest 10 s window's rate
    /// for the total and per account and model).
    pub(crate) speed_rate_peaks: std::collections::BTreeMap<String, crate::tps::DayRatePeaks>,
}

impl TokenStats {
    /// input + output across all models — the "work" metric that matches the
    /// daily trend (`dailyModelTokens` is in+out only). The dashboard headlines
    /// use this so today/total/daily/models all share one basis; cache is shown
    /// separately (cache-hit badge + composition card).
    pub(crate) fn total_in_out(&self) -> u64 {
        self.total_input.saturating_add(self.total_output)
    }

    /// input + output + cache_read + cache_create across all models — the full
    /// throughput, used only by the cache lens (composition card, cache-hit).
    pub(crate) fn total_tokens(&self) -> u64 {
        self.total_input
            .saturating_add(self.total_output)
            .saturating_add(self.total_cache_read)
            .saturating_add(self.total_cache_create)
    }

    /// Cache-hit ratio in 0.0..=1.0: cache_read / (cache_read + cache_create + input).
    /// Returns 0.0 when the denominator is 0.
    pub(crate) fn cache_hit_ratio(&self) -> f64 {
        let denom = self
            .total_cache_read
            .saturating_add(self.total_cache_create)
            .saturating_add(self.total_input);
        if denom == 0 {
            return 0.0;
        }
        self.total_cache_read as f64 / denom as f64
    }
}

/// Models below this lifetime total fold into the "others" row.
const OTHERS_THRESHOLD: u64 = 1_000_000;

/// Display grouping: keep Anthropic models individual, keep any other model that
/// has moved more than [`OTHERS_THRESHOLD`] tokens individual too, and fold only
/// the long tail of tiny non-Anthropic models into one "others" row.
/// Returns rows sorted DESC by `in_out()`. Pure fn, unit-testable.
pub(crate) fn group_models(models: &[ModelTokens]) -> Vec<ModelTokens> {
    let mut out: Vec<ModelTokens> = Vec::new();
    let mut others = ModelTokens {
        model: "others".to_owned(),
        ..Default::default()
    };

    for m in models {
        if is_anthropic(&m.model) || m.total() > OTHERS_THRESHOLD {
            out.push(m.clone());
        } else {
            others.input = others.input.saturating_add(m.input);
            others.output = others.output.saturating_add(m.output);
            others.cache_read = others.cache_read.saturating_add(m.cache_read);
            others.cache_create = others.cache_create.saturating_add(m.cache_create);
            // The fast subset folds beside the totals like any other fold.
            others.fast_input = others.fast_input.saturating_add(m.fast_input);
            others.fast_output = others.fast_output.saturating_add(m.fast_output);
            others.fast_cache_read = others.fast_cache_read.saturating_add(m.fast_cache_read);
            others.fast_cache_create = others.fast_cache_create.saturating_add(m.fast_cache_create);
        }
    }

    if others.total() > 0 {
        out.push(others);
    }

    // Rank by in+out ("work"), matching the dashboard's token basis, so the
    // bars descend by the value actually shown.
    out.sort_unstable_by_key(|m| std::cmp::Reverse(m.in_out()));
    out
}

/// True when the model name denotes an Anthropic model (starts with "claude").
pub(crate) fn is_anthropic(model: &str) -> bool {
    model.starts_with("claude")
}

/// Friendly display name for a model id — the single place that maps raw ids
/// to nice labels, used everywhere a model is shown.
///
/// Anthropic ids collapse to `family version` (`claude-opus-4-8` → `opus 4.8`,
/// `claude-sonnet-4-5-20250929` → `sonnet 4.5`, `claude-opus-4-6-thinking`
/// → `opus 4.6 thinking`). A trailing 8-digit date stamp is dropped. The
/// `others` bucket and any unrecognized id pass through (date-stripped).
pub(crate) fn model_display_name(model: &str) -> String {
    if model == "others" {
        return "others".to_string();
    }
    // Drop a trailing 8-digit date stamp (e.g. `-20250929`); version segments
    // are 1–2 digits, so this never eats a real version component.
    let base = match model.rsplit_once('-') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => model,
    };
    let Some(rest) = base.strip_prefix("claude-") else {
        return base.to_string();
    };
    let mut parts = rest.split('-');
    let Some(family) = parts.next() else {
        return base.to_string();
    };
    // Leading numeric/dotted segments form the version (joined by `.`); any
    // trailing words (e.g. `thinking`) are appended verbatim.
    let mut version: Vec<&str> = Vec::new();
    let mut extras: Vec<&str> = Vec::new();
    for p in parts {
        if extras.is_empty() && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            version.push(p);
        } else {
            extras.push(p);
        }
    }
    let mut out = family.to_string();
    if !version.is_empty() {
        out.push(' ');
        out.push_str(&version.join("."));
    }
    for e in extras {
        out.push(' ');
        out.push_str(e);
    }
    out
}

// ── stats-cache.json wire types ──────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct StatsCacheFile {
    last_computed_date: Option<String>,
    first_session_date: Option<String>,
    total_sessions: u64,
    total_messages: u64,
    daily_activity: Vec<WireActivity>,
    daily_model_tokens: Vec<WireDayTokens>,
    model_usage: HashMap<String, WireModelUsage>,
    hour_counts: HashMap<String, u64>,
}

/// `StatsCacheFile`'s date alone: a body whose other fields changed shape still
/// yields its `lastComputedDate`, so a publish or freeze does not stop silently.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsCacheDate {
    last_computed_date: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireActivity {
    date: String,
    message_count: u64,
    session_count: u64,
    tool_call_count: u64,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireDayTokens {
    date: String,
    tokens_by_model: HashMap<String, u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WireModelUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
}

// ── JSONL transcript wire types ──────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
struct TranscriptLine {
    timestamp: Option<String>,
    uuid: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    message: Option<TranscriptMsg>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TranscriptMsg {
    id: Option<String>,
    model: Option<String>,
    role: Option<String>,
    usage: Option<TranscriptUsage>,
    content: Option<Vec<ContentBlock>>,
}

/// One content block of an assistant message; only its `type` is read, to count
/// `tool_use` invocations for the per-day tool-call total.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TranscriptUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    /// The line's serving mode (`"fast"` / `"standard"`): the pricing feed's
    /// `when.mode` overrides key on it, so it rides into the ledger's hour
    /// buckets. Absent on every line an older client wrote — standard.
    speed: Option<String>,
    /// The per-call usage records behind this line's totals. The top-level
    /// numbers above are the sum of the `message` iterations only; a
    /// server-side advisor call rides here as its own `advisor_message`
    /// iteration, on its own model, and is NOT in the top-level totals — so
    /// without reading this list the advisor's spend never reaches the ledger.
    /// Absent on every line an older client wrote, and `null` on the
    /// `<synthetic>` refusal and error lines.
    #[serde(deserialize_with = "null_as_default")]
    iterations: Vec<UsageIteration>,
}

/// A field that may be written as `null` reads as its default, so one `null`
/// never costs the whole transcript line.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// One entry of `usage.iterations[]`: a single model call inside the line's
/// request. Only the advisor entries are read (see [`TranscriptUsage::iterations`]);
/// the `message` entries are already summed into the line's top-level usage,
/// and unknown keys (`cache_creation{}`, ...) are ignored.
#[derive(Deserialize, Default)]
#[serde(default)]
struct UsageIteration {
    #[serde(rename = "type")]
    kind: Option<String>,
    /// The model this call ran on. The advisor runs on its own model, not the
    /// line's, so it prices at that model's rate.
    model: Option<String>,
    /// The call's own serving mode. The line's `speed` does not carry over: it
    /// describes the line's own calls, not the advisor's. Absent on every
    /// iteration 2.1.314 writes — standard.
    speed: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    input_tokens: u64,
    #[serde(deserialize_with = "null_as_default")]
    output_tokens: u64,
    #[serde(deserialize_with = "null_as_default")]
    cache_read_input_tokens: u64,
    #[serde(deserialize_with = "null_as_default")]
    cache_creation_input_tokens: u64,
}

/// The `usage.iterations[].type` of a server-side advisor call.
const ADVISOR_ITERATION: &str = "advisor_message";

// ── Load ─────────────────────────────────────────────────────────────────────

/// Claude Code's aggregate, in `~/.claude` and in a shared tree.
pub(crate) const STATS_CACHE_FILE: &str = "stats-cache.json";

/// The tab's base under `~/.clauth`: the first dated global stats cache clauth
/// saw, frozen before any publish replaces a dated file.
pub(crate) const STATS_BASE_FILE: &str = "stats-base.json";

/// Why the stats-cache base read failed: each failure maps to its own lowercase
/// cause line, without exposing an upstream error body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokensLoadError {
    Missing,
    PermissionDenied,
    InvalidJson(String),
    ReadFailed(String),
}

impl TokensLoadError {
    /// The one cause line the TUI renders under the failed pill.
    pub(crate) fn cause_line(&self) -> String {
        match self {
            TokensLoadError::Missing => "no such file".to_string(),
            TokensLoadError::PermissionDenied => "permission denied".to_string(),
            TokensLoadError::InvalidJson(e) => format!("not valid stats json: {e}"),
            TokensLoadError::ReadFailed(kind) => format!("read failed: {kind}"),
        }
    }
}

/// The typed cause of a failed read of the stats cache at `path`.
pub(crate) fn read_error(e: &std::io::Error, path: &Path) -> TokensLoadError {
    let kind = e.kind();
    match kind {
        std::io::ErrorKind::NotFound => TokensLoadError::Missing,
        // Windows refuses to open a directory as a file with an access error.
        std::io::ErrorKind::PermissionDenied if path.is_dir() => {
            TokensLoadError::ReadFailed(std::io::ErrorKind::IsADirectory.to_string())
        }
        std::io::ErrorKind::PermissionDenied => TokensLoadError::PermissionDenied,
        // `ErrorKind::Uncategorized` is unstable (`io_error_uncategorized`), so its
        // Display text is the stable way to recognize the kind.
        _ if kind.to_string() == "uncategorized error" => match e.raw_os_error() {
            Some(code) => TokensLoadError::ReadFailed(format!("os error {code}")),
            None => TokensLoadError::ReadFailed(kind.to_string()),
        },
        kind => TokensLoadError::ReadFailed(kind.to_string()),
    }
}

/// Parse `stats-cache.json` into the base view-model — the fast first phase of
/// the load. No transcript sweep, so it returns in well under a millisecond; the
/// background loader emits this for an instant first paint, then merges the live
/// transcript top-up ([`merge_topup`]). Fails with the typed cause the tab
/// surfaces.
pub(crate) fn load_base(claude_dir: &Path) -> Result<TokenStats, TokensLoadError> {
    parse_stats_file(&claude_dir.join(STATS_CACHE_FILE))
}

/// [`load_base`] over the frozen base ([`STATS_BASE_FILE`]), freezing it first
/// when none exists. The tab's cutoff is the frozen `lastComputedDate`, so a
/// later global file never hands ledger days (cache split, hours, served-model
/// correction) over to stats-cache rows that carry none of those. An unusable
/// frozen file costs the freeze, never the tab: the global file stands in.
pub(crate) fn load_frozen_base(
    claude_dir: &Path,
    clauth_dir: &Path,
) -> Result<TokenStats, TokensLoadError> {
    if let Err(e) = freeze_stats_base(claude_dir, clauth_dir) {
        logline!("clauth: could not freeze the stats base: {e}");
    }
    match parse_stats_file(&clauth_dir.join(STATS_BASE_FILE)) {
        Ok(stats) => Ok(stats),
        Err(TokensLoadError::Missing) => load_base(claude_dir),
        Err(e) => {
            logline!(
                "clauth: reading the global stats cache, the frozen base failed: {}",
                e.cause_line()
            );
            load_base(claude_dir)
        }
    }
}

/// Test seam for [`freeze_stats_base`]'s second frozen-file check: a hook run
/// once between the global read and the check, posing a publisher that froze
/// the same base while this one read. Test-only.
#[cfg(test)]
pub(crate) struct StatsFreezeRereadHook;

#[cfg(test)]
thread_local! {
    static STATS_FREEZE_REREAD_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
impl StatsFreezeRereadHook {
    pub(crate) fn arm(hook: impl FnMut() + 'static) -> Self {
        STATS_FREEZE_REREAD_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Self
    }
}

#[cfg(test)]
impl Drop for StatsFreezeRereadHook {
    fn drop(&mut self) {
        STATS_FREEZE_REREAD_HOOK.with(|slot| slot.borrow_mut().take());
    }
}

#[cfg(test)]
fn run_stats_freeze_reread_hook() {
    if let Some(mut hook) = crate::testutil::take_hook(&STATS_FREEZE_REREAD_HOOK) {
        hook();
    }
}

/// Copy the global stats cache to the frozen base, unless a frozen file is
/// already there; it is never overwritten. A global file that does not exist,
/// or holds no date the tab could cut off at, has nothing to freeze, which is
/// `Ok`. A frozen body without a date would outlive every dated replacement of
/// the global file and pin the tab's cutoff to that file for good.
pub(crate) fn freeze_stats_base(claude_dir: &Path, clauth_dir: &Path) -> std::io::Result<()> {
    let frozen = clauth_dir.join(STATS_BASE_FILE);
    let is_frozen = || frozen.metadata().is_ok_and(|meta| meta.is_file());
    if is_frozen() {
        return Ok(());
    }
    let bytes = match read_stats_bytes(&claude_dir.join(STATS_CACHE_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if stats_cache_date(&bytes).is_none() {
        return Ok(());
    }
    #[cfg(test)]
    run_stats_freeze_reread_hook();
    // A publisher freezes before it moves a dated global file, so its moved
    // bytes can only be in hand here with the frozen file already in place. A
    // global that was absent has nothing to freeze: the moved file is the base.
    if is_frozen() {
        return Ok(());
    }
    crate::profile::atomic_write_600(&frozen, bytes)
}

/// Refuse anything at `path` but a regular file, links followed: a FIFO would
/// hang the reading thread.
fn require_regular_file(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::metadata(path)?;
    if meta.is_file() {
        return Ok(());
    }
    if meta.is_dir() {
        // The kind `read_error` maps a directory to, so the tab's typed cause
        // line does not change.
        return Err(std::io::Error::from(std::io::ErrorKind::IsADirectory));
    }
    Err(std::io::Error::other("not a regular file"))
}

/// The bytes of the regular file at `path`, links followed.
pub(crate) fn read_stats_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    require_regular_file(path)?;
    std::fs::read(path)
}

/// A stats-cache body's `lastComputedDate` as epoch seconds; `None` for a body
/// that does not parse or carries no usable date. The date is checked against
/// the calendar first: the arithmetic parser accepts `2026-99-99`, which would
/// sort after every real date.
pub(crate) fn stats_cache_date(bytes: &[u8]) -> Option<i64> {
    let wire: StatsCacheDate = serde_json::from_slice(bytes).ok()?;
    let date = wire.last_computed_date?;
    chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok()?;
    iso_to_epoch_secs(&format!("{date}T00:00:00+00:00"))
}

/// Parse the stats cache at `path` into the base view-model. A FIFO or a
/// directory at either stats-cache name is refused instead of read.
fn parse_stats_file(path: &Path) -> Result<TokenStats, TokensLoadError> {
    if let Err(e) = require_regular_file(path) {
        return Err(read_error(&e, path));
    }
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) => return Err(read_error(&e, path)),
    };
    parse_stats_json(raw.as_bytes())
}

fn parse_stats_json(raw: &[u8]) -> Result<TokenStats, TokensLoadError> {
    let wire: StatsCacheFile = match serde_json::from_slice(raw) {
        Ok(wire) => wire,
        Err(e) => return Err(TokensLoadError::InvalidJson(e.to_string())),
    };

    let mut models: Vec<ModelTokens> = wire
        .model_usage
        .iter()
        .map(|(name, u)| ModelTokens {
            model: name.clone(),
            input: u.input_tokens,
            output: u.output_tokens,
            cache_read: u.cache_read_input_tokens,
            cache_create: u.cache_creation_input_tokens,
            // A stats-cache row carries no per-line speed: no fast subset.
            shape: UsageShape::default(),
            ..Default::default()
        })
        .collect();
    models.sort_unstable_by_key(|m| std::cmp::Reverse(m.total()));

    let mut daily: Vec<DayTokens> = wire
        .daily_model_tokens
        .iter()
        .map(|d| DayTokens {
            date: d.date.clone(),
            tokens: d.tokens_by_model.values().copied().sum(),
        })
        .collect();
    daily.sort_unstable_by_key(|d| d.date.clone());

    let mut daily_models: Vec<DayModelTokens> = wire
        .daily_model_tokens
        .iter()
        .flat_map(|d| {
            d.tokens_by_model
                .iter()
                .map(|(model, &in_out)| DayModelTokens {
                    date: d.date.clone(),
                    model: model.clone(),
                    in_out,
                    split: None,
                    hours: None,
                })
        })
        .collect();
    daily_models.sort_unstable_by(|a, b| {
        (a.date.as_str(), a.model.as_str()).cmp(&(b.date.as_str(), b.model.as_str()))
    });

    let mut activity: Vec<DayActivity> = wire
        .daily_activity
        .iter()
        .map(|a| DayActivity {
            date: a.date.clone(),
            messages: a.message_count,
            sessions: a.session_count,
            tool_calls: a.tool_call_count,
        })
        .collect();
    activity.sort_unstable_by_key(|d| d.date.clone());

    let mut hour_counts = [0u64; 24];
    for (k, v) in &wire.hour_counts {
        if let Ok(h) = k.parse::<usize>()
            && h < 24
        {
            hour_counts[h] = *v;
        }
    }

    // Off `models`, which already carries every `model_usage` row.
    let (total_input, total_output, total_cache_read, total_cache_create) = models.iter().fold(
        (0u64, 0u64, 0u64, 0u64),
        |(input, output, read, create), m| {
            (
                input + m.input,
                output + m.output,
                read + m.cache_read,
                create + m.cache_create,
            )
        },
    );

    let stats = TokenStats {
        models,
        daily,
        daily_models,
        activity,
        hour_counts,
        total_input,
        total_output,
        total_cache_read,
        total_cache_create,
        total_sessions: wire.total_sessions,
        total_messages: wire.total_messages,
        first_session_date: wire.first_session_date,
        last_computed_date: wire.last_computed_date.clone(),
        topped_up_through: None,
        speed_days: Default::default(),
        speed_cells: Default::default(),
        speed_rate_peaks: std::collections::BTreeMap::new(),
        today: None,
    };

    Ok(stats)
}

/// Full synchronous load: parse the stats-cache, sweep transcripts once, merge.
/// Test-only — the background [`spawn`] loader uses [`load_frozen_base`] +
/// `merge_topup` directly so it can paint the base instantly and reuse its
/// per-file cache.
#[cfg(test)]
pub(crate) fn load(claude_dir: &Path) -> Option<TokenStats> {
    let mut base = load_base(claude_dir).ok()?;
    let today = today_date();
    let lcd = base.last_computed_date.clone();
    let mut cache = TopUpCache::default();
    let cutoff = match lcd.as_deref() {
        Some(date) => TopUpCutoff::After(date),
        // A rollup with no computed date already holds days we cannot locate.
        None => TopUpCutoff::Skip,
    };
    refresh_topup_cache(claude_dir, cutoff, &mut cache, |_, _| {});
    merge_topup(&mut base, &cache, cutoff, &today);
    Some(base)
}

/// Current UTC calendar date as "YYYY-MM-DD".
pub(crate) fn today_date() -> String {
    #[cfg(test)]
    if let Some(pinned) = TODAY_OVERRIDE.with(|c| c.borrow().clone()) {
        return pinned;
    }
    let iso = epoch_secs_to_iso(now_epoch_secs());
    iso.get(..10).map(str::to_owned).unwrap_or(iso)
}

// Test-only: pins [`today_date`] for the bucket-rollover tests, restoring
// the real clock after, even on a panic.
#[cfg(test)]
thread_local! {
    static TODAY_OVERRIDE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_today_pinned<T>(date: &str, run: impl FnOnce() -> T) -> T {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            TODAY_OVERRIDE.with(|c| *c.borrow_mut() = None);
        }
    }
    TODAY_OVERRIDE.with(|c| *c.borrow_mut() = Some(date.to_owned()));
    let _restore = Restore;
    run()
}

// ── Period bucketing ─────────────────────────────────────────────────────────

/// Calendar bucket granularity for the weekly / monthly period lens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bucket {
    Week,
    Month,
}

/// First day of `date`'s bucket — monday for weeks, the 1st for months.
/// Degrades to `date` itself on an unparseable input.
pub(crate) fn bucket_start(date: &str, bucket: Bucket) -> String {
    match bucket {
        Bucket::Month if date.len() >= 7 => format!("{}-01", &date[..7]),
        Bucket::Month => date.to_owned(),
        Bucket::Week => {
            let Some(secs) = iso_to_epoch_secs(&format!("{date}T00:00:00+00:00")) else {
                return date.to_owned();
            };
            let days = secs.div_euclid(86_400);
            // 1970-01-01 was a thursday; monday-indexed weekday.
            let weekday = (days + 3).rem_euclid(7);
            let iso = epoch_secs_to_iso((days - weekday) * 86_400);
            iso.get(..10).map(str::to_owned).unwrap_or(iso)
        }
    }
}

/// Inclusive (from, to) date range of the current bucket containing `today`.
pub(crate) fn current_bucket_bounds(today: &str, bucket: Bucket) -> (String, String) {
    (bucket_start(today, bucket), today.to_owned())
}

/// Fold chronological-ASC daily totals into bucket totals, one row per bucket
/// keyed (and dated) by the bucket's first day. Adjacent-fold, so the input
/// order invariant of [`TokenStats::daily`] is load-bearing.
pub(crate) fn bucket_tokens(days: &[DayTokens], bucket: Bucket) -> Vec<DayTokens> {
    let mut out: Vec<DayTokens> = Vec::new();
    for d in days {
        let key = bucket_start(&d.date, bucket);
        match out.last_mut() {
            Some(last) if last.date == key => {
                last.tokens = last.tokens.saturating_add(d.tokens);
            }
            _ => out.push(DayTokens {
                date: key,
                tokens: d.tokens,
            }),
        }
    }
    out
}

/// [`bucket_tokens`]'s activity twin. Bucket sessions are sums of daily counts,
/// so a session spanning days counts once per day it touched — a known ceiling,
/// matching how the per-day rows already report it.
pub(crate) fn bucket_activity(days: &[DayActivity], bucket: Bucket) -> Vec<DayActivity> {
    let mut out: Vec<DayActivity> = Vec::new();
    for d in days {
        let key = bucket_start(&d.date, bucket);
        match out.last_mut() {
            Some(last) if last.date == key => {
                last.messages = last.messages.saturating_add(d.messages);
                last.sessions = last.sessions.saturating_add(d.sessions);
                last.tool_calls = last.tool_calls.saturating_add(d.tool_calls);
            }
            _ => out.push(DayActivity {
                date: key,
                ..d.clone()
            }),
        }
    }
    out
}

/// Aggregate per-day per-model rows over the inclusive `from..=to` date range,
/// ranked DESC by in+out. See [`PeriodModel`] for the split-floor semantics.
pub(crate) fn period_models(days: &[DayModelTokens], from: &str, to: &str) -> Vec<PeriodModel> {
    let mut map: HashMap<&str, PeriodModel> = HashMap::new();
    for d in days {
        if d.date.as_str() < from || d.date.as_str() > to {
            continue;
        }
        let e = map.entry(d.model.as_str()).or_insert_with(|| PeriodModel {
            model: d.model.clone(),
            in_out: 0,
            split: ModelTokens {
                model: d.model.clone(),
                ..Default::default()
            },
            split_complete: true,
            days: Vec::new(),
        });
        e.in_out = e.in_out.saturating_add(d.in_out);
        match &d.split {
            Some(s) => {
                e.split.input = e.split.input.saturating_add(s.input);
                e.split.output = e.split.output.saturating_add(s.output);
                e.split.cache_read = e.split.cache_read.saturating_add(s.cache_read);
                e.split.cache_create = e.split.cache_create.saturating_add(s.cache_create);
                // The fast subset rides the same fold, so the period split
                // stays consistent with its own `days` rows.
                e.split.fast_input = e.split.fast_input.saturating_add(s.fast_input);
                e.split.fast_output = e.split.fast_output.saturating_add(s.fast_output);
                e.split.fast_cache_read = e.split.fast_cache_read.saturating_add(s.fast_cache_read);
                e.split.fast_cache_create = e
                    .split
                    .fast_cache_create
                    .saturating_add(s.fast_cache_create);
                e.split.shape = e.split.shape.merge(s.shape);
                e.days.push(PeriodDay {
                    date: d.date.clone(),
                    split: s.clone(),
                    hours: d.hours,
                });
            }
            None => e.split_complete = false,
        }
    }
    let mut out: Vec<PeriodModel> = map.into_values().collect();
    // Input order is the caller's; `daily_models` is sorted ASC by
    // (date, model), but a hand-built slice may not be — pin date order per
    // model regardless, so the per-day cost walks a chronological list.
    for m in &mut out {
        m.days.sort_unstable_by(|a, b| a.date.cmp(&b.date));
    }
    out.sort_unstable_by_key(|m| std::cmp::Reverse(m.in_out));
    out
}

// ── Recent transcript top-up ─────────────────────────────────────────────────

/// Derive a `SystemTime` cutoff from a "YYYY-MM-DD" string (00:00 UTC of that day).
fn date_to_cutoff(date: &str) -> Option<SystemTime> {
    let ts = format!("{date}T00:00:00+00:00");
    let secs = iso_to_epoch_secs(&ts)?;
    if secs < 0 {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
}

/// Recursively collect `*.jsonl` paths under `dir`, descending at most
/// `max_depth` directory levels. Subagent and workflow transcripts are nested
/// under `projects/<slug>/<session>/subagents/`, deeper than the main-session
/// files, so a single-level read would miss them. `DirEntry::file_type` does not
/// follow symlinks, so a symlinked directory is treated as a file and never
/// recursed — this bounds the walk and avoids cycles.
fn collect_jsonl(dir: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(it) => it,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_jsonl(&path, max_depth - 1, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

/// One transcript line's contribution, cached per file so an unchanged file is
/// re-merged from memory instead of re-read on the next 90s sweep. The dedup keys
/// are carried so the cross-file merge counts each response / message once even
/// when resumed or forked sessions copy lines forward.
struct LineRec {
    date: String,    // "YYYY-MM-DD"
    hour: u8,        // 0..=23
    uuid: String,    // line uuid ("" when absent) — message/hour/session dedup
    session: String, // sessionId ("" when absent)
    /// A user/assistant turn — counts toward messages, hours, sessions.
    is_message: bool,
    /// Token fields below are valid only when set (an assistant `usage` line).
    has_usage: bool,
    tok_key: String, // message.id, or a composite when absent — token dedup
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_create: u64,
    /// How this row's provider reported cache; set per (file, model) by
    /// [`apply_usage_shapes`]. `input` above is already the corrected uncached
    /// tail when this is [`UsageShape::WholePromptInput`].
    shape: UsageShape,
    /// The line billed in fast mode (`usage.speed == "fast"`): its tokens
    /// fill the hour buckets' fast subset and price at the feed's fast rate.
    fast: bool,
    tool_calls: u64,
    /// A server-side advisor iteration's usage (see [`UsageIteration`]), never
    /// a message: it is excluded from shape classification so an advisor-only
    /// model is never mistaken for a non-reporting provider and the advisor
    /// rows never join a main model's consecutive-turn chain.
    advisor: bool,
}

impl LineRec {
    /// Full token footprint of one line. This is the discriminator that picks a
    /// turn's completed streaming delta: input/cache are constant across the
    /// deltas, only output grows, so the max-total delta is the final one.
    fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_create)
    }
}

/// Add one line's token counts into an hour bucket, the fast subset beside
/// the totals when the line billed in fast mode. The hour is safe to index
/// directly: `parse_file` bounds `LineRec::hour` to 0..=23.
fn add_to_hour(bucket: &mut HourTokens, r: &LineRec) {
    bucket.input = bucket.input.saturating_add(r.input);
    bucket.output = bucket.output.saturating_add(r.output);
    bucket.cache_read = bucket.cache_read.saturating_add(r.cache_read);
    bucket.cache_create = bucket.cache_create.saturating_add(r.cache_create);
    if r.fast {
        bucket.fast_input = bucket.fast_input.saturating_add(r.input);
        bucket.fast_output = bucket.fast_output.saturating_add(r.output);
        bucket.fast_cache_read = bucket.fast_cache_read.saturating_add(r.cache_read);
        bucket.fast_cache_create = bucket.fast_cache_create.saturating_add(r.cache_create);
    }
}

/// The flat twin of [`add_to_hour`]: one line's counts into a flat aggregate,
/// the fast subset beside the totals — so the flat cost surfaces and the hour
/// buckets always agree on which tokens were fast.
fn add_to_flat(m: &mut ModelTokens, r: &LineRec) {
    m.input = m.input.saturating_add(r.input);
    m.output = m.output.saturating_add(r.output);
    m.cache_read = m.cache_read.saturating_add(r.cache_read);
    m.cache_create = m.cache_create.saturating_add(r.cache_create);
    if r.fast {
        m.fast_input = m.fast_input.saturating_add(r.input);
        m.fast_output = m.fast_output.saturating_add(r.output);
        m.fast_cache_read = m.fast_cache_read.saturating_add(r.cache_read);
        m.fast_cache_create = m.fast_cache_create.saturating_add(r.cache_create);
    }
    m.shape = m.shape.merge(r.shape);
}

/// One model's accumulation on one day during [`merge_topup`]: the flat split
/// plus per-hour buckets, so a pushed [`DayModelTokens`] row and today's
/// rollup both carry the hourly axis. The backfill sweep ([`backfill_corpus`])
/// accumulates into the same shape, so a day it fully covers re-derives
/// exactly the split the top-up would have recorded — the equality
/// [`crate::token_ledger::Ledger::backfill_hours`] fills on is against the
/// top-up's own counting rules, not a parallel approximation.
pub(crate) struct ModelDayAcc {
    pub(crate) flat: ModelTokens,
    pub(crate) hours: [HourTokens; 24],
}

struct FileContrib {
    mtime: SystemTime,
    recs: Vec<LineRec>,
}

/// How far a transcript sweep may read. A missing rollup is not the same as a
/// dateless one: with no stats cache nothing is counted yet, so the sweep has
/// to read every transcript; a rollup that exists but carries no
/// `lastComputedDate` already holds days the sweep cannot locate, so counting
/// everything would double count them. A datable boundary reads only past it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TopUpCutoff<'a> {
    All,
    After(&'a str),
    Skip,
}

impl TopUpCutoff<'_> {
    /// Whether this sweep accounts for every day up to today: the whole history
    /// (`All`), or past a boundary that the base/ledger already cover (`After`).
    /// `Skip` reads nothing, so the ledger watermark must not advance across it.
    fn covers_all_days(self) -> bool {
        !matches!(self, Self::Skip)
    }
}

/// Per-file transcript contributions persisted across the loader's 90s sweeps.
/// Only files whose mtime advanced (or are new) get re-read; everything else is
/// re-merged from memory, so the multi-hundred-MB full re-read that the old sweep
/// paid every cycle is gone. Bounded by the post-cutoff transcript volume of the
/// session — a few MB; rebuilt fresh on a cold start.
#[derive(Default)]
struct TopUpCache {
    files: HashMap<PathBuf, FileContrib>,
}

/// Re-stat every `*.jsonl` under `projects/` (recursive, so subagent and workflow
/// transcripts count too) and re-read only those modified since the last sweep,
/// refreshing their cached records. Files at/under the cutoff or no longer present
/// are dropped. The stat pass is cheap; the file IO that dominated the old sweep
/// now runs only for what actually changed between ticks.
fn refresh_topup_cache(
    claude_dir: &Path,
    cutoff: TopUpCutoff<'_>,
    cache: &mut TopUpCache,
    mut progress: impl FnMut(usize, usize),
) {
    let cutoff_st = match cutoff {
        TopUpCutoff::Skip => {
            cache.files.clear();
            return;
        }
        TopUpCutoff::All => None,
        TopUpCutoff::After(date) => match date_to_cutoff(date) {
            Some(st) => Some(st),
            None => return,
        },
    };
    let projects_dir = claude_dir.join("projects");
    let mut paths: Vec<PathBuf> = Vec::new();
    collect_jsonl(&projects_dir, 8, &mut paths);

    // Drop cache entries for files that vanished since the last sweep.
    let present: HashSet<&PathBuf> = paths.iter().collect();
    cache.files.retain(|p, _| present.contains(p));

    let total = paths.len();
    for (done, path) in paths.into_iter().enumerate() {
        progress(done + 1, total);
        let mtime = match std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
        {
            Some(t) => t,
            None => {
                cache.files.remove(&path);
                continue;
            }
        };
        // mtime guard: a file untouched since the cutoff can hold no post-cutoff
        // lines, so it never enters the cache (and its today lines, if any, would
        // also predate the cutoff day). A full sweep has no cutoff to guard against.
        if cutoff_st.is_some_and(|st| mtime <= st) {
            cache.files.remove(&path);
            continue;
        }
        match cache.files.get(&path) {
            Some(fc) if fc.mtime == mtime => {} // unchanged — keep cached records
            _ => {
                let recs = parse_file(&path);
                cache.files.insert(path, FileContrib { mtime, recs });
            }
        }
    }
}

/// Merge the cached per-file records into `base` (already holding stats-cache
/// data). The cutoff/today split is applied here, not at parse time, so an
/// advancing `last_computed_date` needs no re-read — the same records just flow to
/// different buckets. Responses are deduped by token key, messages by line uuid,
/// across all files. Token totals/models/daily extend the base; messages,
/// sessions, hour buckets, and per-day activity for days strictly after the cutoff
/// are reconstructed from transcripts (close to, but not byte-identical with,
/// Claude Code's own counters) so the lifetime card and activity graph track the
/// same live window as the token bars instead of freezing at the cutoff.
fn merge_topup(
    base: &mut TokenStats,
    cache: &TopUpCache,
    cutoff: TopUpCutoff<'_>,
    today_date: &str,
) {
    // An empty boundary sorts before every real date, so `All` counts every
    // transcript line; `Skip` counts none of them.
    let cutoff_date = match cutoff {
        TopUpCutoff::Skip => return,
        TopUpCutoff::All => "",
        TopUpCutoff::After(date) => date,
    };

    // Token aggregates seeded from base so post-cutoff days extend, never replace.
    let mut daily_map: HashMap<String, u64> = base
        .daily
        .iter()
        .map(|d| (d.date.clone(), d.tokens))
        .collect();
    let mut model_map: HashMap<String, ModelTokens> = base
        .models
        .iter()
        .cloned()
        .map(|m| (m.model.clone(), m))
        .collect();

    // Per-day per-model splits for post-cutoff days (weekly/monthly lens),
    // flat plus per-hour buckets.
    let mut day_models: HashMap<(String, String), ModelDayAcc> = HashMap::new();
    // Per-day activity for post-cutoff days + lifetime deltas.
    let mut day_msgs: HashMap<String, u64> = HashMap::new();
    let mut day_sessions: HashMap<String, HashSet<String>> = HashMap::new();
    let mut day_tools: HashMap<String, u64> = HashMap::new();
    let mut post_sessions: HashSet<String> = HashSet::new();
    let mut new_hours = [0u64; 24];

    let mut today_acc = DaySummary {
        date: today_date.to_owned(),
        ..Default::default()
    };
    let mut today_models: HashMap<String, ModelDayAcc> = HashMap::new();

    let mut seen_tok: HashSet<&str> = HashSet::new();
    let mut seen_uuid: HashSet<&str> = HashSet::new();
    let mut max_date: Option<String> = None;

    // Merge files in path-sorted order: the cross-file dedup winner is
    // first-seen, and `cache.files` is a HashMap whose iteration order is
    // random per process — with per-hour buckets the winner's hour is
    // observable (peak/off-peak), so an unseeded winner would price one
    // response in two different buckets across runs.
    let mut files: Vec<_> = cache.files.iter().collect();
    files.sort_unstable_by_key(|(a, _)| *a);
    for (_, fc) in files {
        for r in &fc.recs {
            // Message / hour / session counting (user+assistant), deduped by uuid.
            // An empty uuid can't be keyed, so it counts as-is.
            if r.is_message && (r.uuid.is_empty() || seen_uuid.insert(r.uuid.as_str())) {
                if r.date == today_date {
                    today_acc.messages = today_acc.messages.saturating_add(1);
                    if (r.hour as usize) < 24 {
                        today_acc.hours[r.hour as usize] =
                            today_acc.hours[r.hour as usize].saturating_add(1);
                    }
                }
                if r.date.as_str() > cutoff_date {
                    *day_msgs.entry(r.date.clone()).or_insert(0) += 1;
                    *day_tools.entry(r.date.clone()).or_insert(0) += r.tool_calls;
                    if (r.hour as usize) < 24 {
                        new_hours[r.hour as usize] += 1;
                    }
                    if !r.session.is_empty() {
                        day_sessions
                            .entry(r.date.clone())
                            .or_default()
                            .insert(r.session.clone());
                        post_sessions.insert(r.session.clone());
                    }
                }
            }

            // Token / model accumulation (assistant usage lines), deduped by key.
            // The hour buckets ride the same deduped branch, so a skipped
            // duplicate line contributes nothing to them either, and the
            // winning line's own hour carries its whole turn (within a file
            // that is the earliest max-total delta, so a turn spanning an hour
            // boundary lands in its final delta's hour; across files the
            // path-sorted first copy wins — the file order is pinned above, so
            // the winner and its hour are deterministic) — the same first-wins
            // rule the flat fields apply, so buckets and flat totals always
            // agree whichever copy won.
            if r.has_usage && (r.tok_key.is_empty() || seen_tok.insert(r.tok_key.as_str())) {
                if r.date == today_date {
                    today_acc.input = today_acc.input.saturating_add(r.input);
                    today_acc.output = today_acc.output.saturating_add(r.output);
                    today_acc.cache_read = today_acc.cache_read.saturating_add(r.cache_read);
                    today_acc.cache_create = today_acc.cache_create.saturating_add(r.cache_create);
                    today_acc.shape = today_acc.shape.merge(r.shape);
                    add_to_hour(&mut today_acc.token_hours[r.hour as usize], r);
                    let tm = today_models
                        .entry(r.model.clone())
                        .or_insert_with(|| ModelDayAcc {
                            flat: ModelTokens {
                                model: r.model.clone(),
                                ..Default::default()
                            },
                            hours: [HourTokens::default(); 24],
                        });
                    add_to_flat(&mut tm.flat, r);
                    add_to_hour(&mut tm.hours[r.hour as usize], r);
                }
                if r.date.as_str() > cutoff_date {
                    *daily_map.entry(r.date.clone()).or_insert(0) +=
                        r.input.saturating_add(r.output);
                    let dm = day_models
                        .entry((r.date.clone(), r.model.clone()))
                        .or_insert_with(|| ModelDayAcc {
                            flat: ModelTokens {
                                model: r.model.clone(),
                                ..Default::default()
                            },
                            hours: [HourTokens::default(); 24],
                        });
                    add_to_flat(&mut dm.flat, r);
                    add_to_hour(&mut dm.hours[r.hour as usize], r);
                    let e = model_map
                        .entry(r.model.clone())
                        .or_insert_with(|| ModelTokens {
                            model: r.model.clone(),
                            ..Default::default()
                        });
                    add_to_flat(e, r);
                    if max_date
                        .as_deref()
                        .is_none_or(|prev| r.date.as_str() > prev)
                    {
                        max_date = Some(r.date.clone());
                    }
                }
            }
        }
    }

    // Publish today's rollup (independent of the cutoff, so even a no-new-history
    // pass can still carry today's data).
    if today_acc.messages > 0 || today_acc.total() > 0 {
        let mut accs: Vec<ModelDayAcc> = today_models.into_values().collect();
        accs.sort_unstable_by_key(|a| std::cmp::Reverse(a.flat.total()));
        today_acc.models = accs.iter().map(|a| a.flat.clone()).collect();
        today_acc.model_hours = accs
            .into_iter()
            .map(|a| HourlyModel {
                model: a.flat.model,
                hours: a.hours,
            })
            .collect();
        base.today = Some(today_acc);
    }

    if max_date.is_none() && day_msgs.is_empty() {
        return;
    }

    // Flush token daily/model back, recompute totals from the merged models.
    for (date, tokens) in &daily_map {
        if let Some(existing) = base.daily.iter_mut().find(|d| &d.date == date) {
            existing.tokens = *tokens;
        } else {
            base.daily.push(DayTokens {
                date: date.clone(),
                tokens: *tokens,
            });
        }
    }
    base.daily.sort_unstable_by_key(|d| d.date.clone());

    // Post-cutoff per-day per-model rows are transcript-authoritative: drop any
    // base rows past the cutoff (normally none — stats-cache stops there) and
    // append the reconstructed split-bearing ones, hour buckets included.
    base.daily_models.retain(|d| d.date.as_str() <= cutoff_date);
    for ((date, _), acc) in day_models {
        base.daily_models.push(DayModelTokens {
            date,
            model: acc.flat.model.clone(),
            in_out: acc.flat.in_out(),
            split: Some(acc.flat),
            hours: Some(acc.hours),
        });
    }
    base.daily_models.sort_unstable_by(|a, b| {
        (a.date.as_str(), a.model.as_str()).cmp(&(b.date.as_str(), b.model.as_str()))
    });

    base.models = model_map.into_values().collect();
    base.models
        .sort_unstable_by_key(|m| std::cmp::Reverse(m.total()));
    base.total_input = base.models.iter().map(|m| m.input).sum();
    base.total_output = base.models.iter().map(|m| m.output).sum();
    base.total_cache_read = base.models.iter().map(|m| m.cache_read).sum();
    base.total_cache_create = base.models.iter().map(|m| m.cache_create).sum();

    // Append post-cutoff activity days so the activity graph extends past the
    // cutoff. Base days (≤ cutoff) are authoritative and untouched.
    let mut added_msgs = 0u64;
    for (date, msgs) in &day_msgs {
        let sessions = day_sessions.get(date).map(|s| s.len() as u64).unwrap_or(0);
        let tools = day_tools.get(date).copied().unwrap_or(0);
        added_msgs = added_msgs.saturating_add(*msgs);
        if let Some(a) = base.activity.iter_mut().find(|a| &a.date == date) {
            a.messages = *msgs;
            a.sessions = sessions;
            a.tool_calls = tools;
        } else {
            base.activity.push(DayActivity {
                date: date.clone(),
                messages: *msgs,
                sessions,
                tool_calls: tools,
            });
        }
    }
    base.activity.sort_unstable_by_key(|d| d.date.clone());

    // Lifetime deltas. Sessions span days, so the total uses the global distinct
    // post-cutoff set (not the per-day sum). A session straddling the cutoff is
    // counted in both base and here — rare, since sessions are short-lived.
    base.total_messages = base.total_messages.saturating_add(added_msgs);
    base.total_sessions = base
        .total_sessions
        .saturating_add(post_sessions.len() as u64);
    for (h, c) in new_hours.iter().enumerate() {
        base.hour_counts[h] = base.hour_counts[h].saturating_add(*c);
    }

    base.topped_up_through = max_date;
}

pub(crate) fn is_placeholder_model(model: &str) -> bool {
    model.contains(['<', '>'])
}

/// The model one usage line counts under: the one DeepSeek served where the
/// line records only the requested `claude-*` alias, else the line's own id.
fn line_model(msg: &TranscriptMsg) -> String {
    let raw = msg.model.as_deref().unwrap_or("unknown");
    crate::providers::deepseek_served_model(raw, msg.id.as_deref().unwrap_or_default())
        .unwrap_or(raw)
        .to_owned()
}

/// Parse one JSONL transcript into per-line contribution records, collapsing
/// each turn's streaming deltas into its completed line (see
/// [`collapse_streamed_turns`]), counting each line under [`line_model`], and
/// classifying + correcting the per-model usage shapes (see
/// [`apply_usage_shapes`]). The cutoff/today split happens later in
/// [`merge_topup`], so an advancing `last_computed_date` never forces a
/// re-read. Silently skips parse errors and failed line reads; the read ends
/// after [`MAX_CONSECUTIVE_READ_ERRORS`] failed reads in a row.
fn parse_file(path: &Path) -> Vec<LineRec> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };
    let reader = std::io::BufReader::new(file);
    let mut out = collapse_streamed_turns(parse_lines(reader));
    for rec in &mut out {
        if rec.has_usage && is_placeholder_model(&rec.model) {
            rec.has_usage = false;
        }
    }
    apply_usage_shapes(&mut out);
    out
}

/// Failed reads in a row that end the line loop: a read error that never
/// clears (a `.jsonl` path symlinked to a directory, say) would otherwise spin
/// it forever.
const MAX_CONSECUTIVE_READ_ERRORS: usize = 3;

/// Parse one transcript's lines into per-line contribution records: the line
/// loop behind [`parse_file`]. An unparseable or non-message line is skipped.
fn parse_lines(reader: impl std::io::BufRead) -> Vec<LineRec> {
    let mut out = Vec::new();
    let mut consecutive_read_errors = 0usize;
    for line in reader.lines() {
        let Ok(line) = line else {
            consecutive_read_errors += 1;
            if consecutive_read_errors >= MAX_CONSECUTIVE_READ_ERRORS {
                break;
            }
            continue;
        };
        consecutive_read_errors = 0;
        let parsed: TranscriptLine = match serde_json::from_str(&line) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let Some(ts) = parsed.timestamp.as_deref() else {
            continue;
        };
        if ts.len() < 10 {
            continue;
        }
        let date = ts[..10].to_owned();
        // ISO 8601 `YYYY-MM-DDThh:mm:ss…` — hour is bytes 11..13.
        let hour = ts
            .get(11..13)
            .and_then(|h| h.parse::<u8>().ok())
            .filter(|h| *h < 24)
            .unwrap_or(0);
        let Some(msg) = parsed.message.as_ref() else {
            continue;
        };
        let role = msg.role.as_deref().unwrap_or("");
        let usage = msg.usage.as_ref();
        // A user/assistant turn counts as a message; a usage-bearing line with no
        // role (some synthesized/streaming entries) is still a real response, so
        // count it too — in a normal transcript every usage line is role=assistant.
        let is_message = role == "user" || role == "assistant" || usage.is_some();
        if !is_message {
            continue;
        }

        let (has_usage, tok_key, model, input, output, cache_read, cache_create) =
            if let Some(u) = usage {
                let model = line_model(msg);
                // Dedup by `message.id` (present on every usage line); fall back to
                // a content-derived composite when absent so an id-less line still
                // dedups instead of bypassing the guard (the old over-count bug,
                // hit by usage lines that carry no `requestId`).
                let key = match msg.id.as_deref() {
                    Some(id) if !id.is_empty() => id.to_owned(),
                    _ => format!(
                        "{date}|{model}|{}|{}|{}|{}|{}",
                        u.input_tokens,
                        u.output_tokens,
                        u.cache_read_input_tokens,
                        u.cache_creation_input_tokens,
                        u.speed.as_deref() == Some("fast"),
                    ),
                };
                (
                    true,
                    key,
                    model,
                    u.input_tokens,
                    u.output_tokens,
                    u.cache_read_input_tokens,
                    u.cache_creation_input_tokens,
                )
            } else {
                (false, String::new(), String::new(), 0, 0, 0, 0)
            };

        let tool_calls = msg
            .content
            .as_ref()
            .map(|c| {
                c.iter()
                    .filter(|b| b.kind.as_deref() == Some("tool_use"))
                    .count() as u64
            })
            .unwrap_or(0);

        out.push(LineRec {
            date,
            hour,
            uuid: parsed.uuid.clone().unwrap_or_default(),
            session: parsed.session_id.clone().unwrap_or_default(),
            is_message,
            has_usage,
            tok_key,
            model,
            input,
            output,
            cache_read,
            cache_create,
            shape: UsageShape::Healthy,
            fast: usage.is_some_and(|u| u.speed.as_deref() == Some("fast")),
            tool_calls,
            advisor: false,
        });
        // The advisor's calls ride inside the line's `iterations[]` and are not
        // in its top-level usage, so each becomes its own usage record under
        // the advisor's model. The key hangs off the line's own key (the
        // message id), so every streamed copy of the line — which repeat the
        // same iterations — and every file that carries the line forward
        // dedups to one count; the ordinal counts advisor entries only, so a
        // reordered or growing `iterations[]` keeps each advisor call on the
        // same key. An advisor call prices as standard unless its own entry
        // records a `speed`: the line's `speed` is the line's, not the advisor's.
        if let (Some(u), Some(parent)) = (usage, out.last()) {
            let (date, hour, base_key) = (parent.date.clone(), parent.hour, parent.tok_key.clone());
            let advisor_calls = u
                .iterations
                .iter()
                .filter(|it| it.kind.as_deref() == Some(ADVISOR_ITERATION));
            for (n, it) in advisor_calls.enumerate() {
                if it.input_tokens
                    | it.output_tokens
                    | it.cache_read_input_tokens
                    | it.cache_creation_input_tokens
                    == 0
                {
                    continue;
                }
                let model = it
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .unwrap_or("unknown");
                out.push(LineRec {
                    date: date.clone(),
                    hour,
                    uuid: String::new(),
                    session: String::new(),
                    is_message: false,
                    has_usage: true,
                    tok_key: format!("{base_key}#adv{n}"),
                    model: model.to_owned(),
                    input: it.input_tokens,
                    output: it.output_tokens,
                    cache_read: it.cache_read_input_tokens,
                    cache_create: it.cache_creation_input_tokens,
                    shape: UsageShape::Healthy,
                    fast: it.speed.as_deref() == Some("fast"),
                    tool_calls: 0,
                    advisor: true,
                });
            }
        }
    }
    out
}

/// Collapse one assistant turn's streaming deltas into its completed line.
///
/// CC writes a turn several times as output streams in: the lines share
/// `message.id` (the `tok_key`) and carry the same input/cache counts, but
/// output grows from 0 to the final value on distinct line uuids. Deduping on
/// the id at merge time would keep the first (output=0) partial, so collapse
/// here to the occurrence with the largest total footprint. This also makes the
/// message/session/hour counters see one turn instead of every delta. Output
/// keeps first-occurrence order — replaced in place, never re-emitted from the
/// dedup map — because the usage-shape ladder's chain arm reads consecutive
/// turns.
fn collapse_streamed_turns(recs: Vec<LineRec>) -> Vec<LineRec> {
    let mut out: Vec<LineRec> = Vec::new();
    let mut idx_of: HashMap<String, usize> = HashMap::new();
    for rec in recs {
        if !rec.has_usage {
            out.push(rec);
            continue;
        }
        match idx_of.entry(rec.tok_key.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => {
                let prev = &mut out[*e.get()];
                if prev.total() < rec.total() {
                    *prev = rec;
                }
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push(rec);
            }
        }
    }
    out
}

/// Fold one transcript file into per-(model, day) per-hour buckets for the
/// sessions surface's dated cost view. `parse_file` collapses each turn's
/// streaming deltas to its completed line and dedupes a carried-forward
/// response within the file, so each token-bearing line here is one distinct
/// response and can be summed directly. Fail-soft: an unreadable file yields
/// `[]`.
pub(crate) fn file_hourly_model_tokens(path: &Path) -> Vec<HourlyDayModel> {
    let recs = parse_file(path);
    let mut by_key: HashMap<(&str, &str), HourlyDayModel> = HashMap::new();
    for r in &recs {
        if !r.has_usage {
            continue;
        }
        let e = by_key
            .entry((r.model.as_str(), r.date.as_str()))
            .or_insert_with(|| HourlyDayModel {
                model: r.model.clone(),
                day: r.date.clone(),
                hours: [HourTokens::default(); 24],
            });
        add_to_hour(&mut e.hours[r.hour as usize], r);
    }
    by_key.into_values().collect()
}

// ── One-shot ledger backfill (v1 days → hourly axis) ──────────────────────────

/// One backfill sweep's output: the per-(day, model) re-derived totals plus
/// how many transcript files were actually parsed. The worker ignores the
/// count; tests use it to pin that a second run re-reads nothing.
struct BackfillSweep {
    derived: HashMap<(String, String), ModelDayAcc>,
    /// Test-only: how many files the sweep actually parsed, so a test can
    /// pin that a second run re-reads nothing. Not compiled into the
    /// binary — production never reads the count.
    #[cfg(test)]
    files_parsed: usize,
}

/// One-shot transcript sweep behind the ledger backfill: re-derive the
/// pre-watermark per-(day, model) totals and hour buckets from the
/// `projects/` corpus for [`crate::token_ledger::Ledger::backfill_hours`].
///
/// Mirrors [`merge_topup`]'s aggregation rules exactly — the same recursive
/// walk, `parse_file`'s streaming-delta collapse, and a path-sorted
/// first-seen `tok_key` winner — so a day this corpus fully covers re-derives
/// the split the top-up would have recorded for it. Every file contributes
/// by LINE date, whenever it was last touched: a live session's transcript
/// still holds the earlier days the top-up recorded from it. Lines dated
/// after `recorded_through` are dropped because the regular top-up owns
/// them. It never feeds the top-up's totals: the top-up merges only lines
/// dated strictly after its own cutoff, so even a file both sweeps read
/// cannot double-count.
///
/// Streams one file at a time — `parse_file`'s records die with each file,
/// never accumulated the way [`TopUpCache`] persists per-file records (this
/// pass is one-shot, so there is no second sweep to reuse them for). The
/// operator corpus measures 19,673 files / 8.1 GB (migration-seam review,
/// 2026-08-20), so per-file streaming plus owned dedup keys bounds peak
/// memory at one transcript.
fn backfill_corpus(
    claude_dir: &Path,
    recorded_through: &str,
    mut progress: impl FnMut(usize, usize),
) -> BackfillSweep {
    let projects_dir = claude_dir.join("projects");
    let mut paths: Vec<PathBuf> = Vec::new();
    collect_jsonl(&projects_dir, 8, &mut paths);
    // Path-sorted so the cross-file dedup winner is deterministic — the same
    // pin merge_topup needs, because the winner's hour is observable (on the
    // operator's corpus, 0/200 sampled duplicate ids differed in timestamp
    // hour, so the winning copy's hour is faithful to the turn's own).
    paths.sort_unstable();

    let total = paths.len();
    // Owned keys only: the dedup set spans the WHOLE pass (cross-file
    // first-seen wins, matching merge_topup) and must not borrow from
    // per-file records that drop immediately after their file. With 78% of
    // usage ids appearing in 2+ files on the operator's corpus, this set is
    // the pass's one corpus-wide allocation — everything else is per file.
    let mut seen_tok: HashSet<String> = HashSet::new();
    let mut derived: HashMap<(String, String), ModelDayAcc> = HashMap::new();
    #[cfg(test)]
    let mut files_parsed = 0usize;
    for (done, path) in paths.into_iter().enumerate() {
        progress(done + 1, total);
        for r in parse_file(&path) {
            if !r.has_usage || r.date.as_str() > recorded_through {
                continue; // post-watermark lines belong to the top-up
            }
            if r.tok_key.is_empty() || seen_tok.insert(r.tok_key.clone()) {
                let acc = derived
                    .entry((r.date.clone(), r.model.clone()))
                    .or_insert_with(|| ModelDayAcc {
                        flat: ModelTokens {
                            model: r.model.clone(),
                            ..Default::default()
                        },
                        hours: [HourTokens::default(); 24],
                    });
                add_to_flat(&mut acc.flat, &r);
                add_to_hour(&mut acc.hours[r.hour as usize], &r);
            }
        }
        #[cfg(test)]
        {
            files_parsed += 1;
        }
    }
    BackfillSweep {
        derived,
        #[cfg(test)]
        files_parsed,
    }
}

/// Run the one-shot v1→v2 hourly backfill when the ledger still owes it:
/// sweep the pre-watermark corpus and hand it to
/// [`crate::token_ledger::Ledger::backfill_hours`] (exact-or-absent fill),
/// which also marks the pass done. Returns whether the pass ran — i.e.
/// whether a save should follow. Called by the tokens worker after
/// `record_covering`, so the watermark sits at yesterday only after a sweep
/// that covered every day, and the sweep's line-date bound is the
/// finalized-day boundary. Runs synchronously inside the
/// worker's single tick, so the pass never overlaps the next 90s cycle —
/// the polling loop serializes ticks by construction. The filled hours
/// reach the UI on the NEXT tick: the current run's merged base was built
/// before this pass, so a backfilled day's cost flips one 90s cycle later,
/// unlabeled. Accepted for a one-shot.
fn run_backfill(
    claude_dir: &Path,
    ledger: &mut crate::token_ledger::Ledger,
    today: &str,
    mut progress: impl FnMut(usize, usize),
) -> bool {
    let Some(through) = ledger.backfill_through(today) else {
        return false;
    };
    ledger.backfill_hours(&backfill_corpus(claude_dir, &through, &mut progress).derived);
    true
}

/// Run the one-shot shape-classifier re-derive when the ledger still owes
/// it: sweep the pre-watermark corpus (the same [`backfill_corpus`], whose
/// parse now classifies + corrects per (file, model)) and hand it to
/// [`crate::token_ledger::Ledger::rederive_shapes`] (exact-or-correct), which
/// also marks the pass done. Returns whether the pass ran — i.e. whether a
/// save should follow. Runs inside the worker's single tick, so it never
/// overlaps the hourly backfill or the next 90s cycle.
fn run_rederive(
    claude_dir: &Path,
    ledger: &mut crate::token_ledger::Ledger,
    today: &str,
    progress: impl FnMut(usize, usize),
) -> bool {
    let Some(through) = ledger.rederive_through(today) else {
        return false;
    };
    ledger.rederive_shapes(&backfill_corpus(claude_dir, &through, progress).derived);
    true
}

/// Run the one-shot served-model re-derive when the ledger still owes it:
/// sweep the pre-watermark corpus (the same [`backfill_corpus`], whose parse
/// counts each line under the model that served it) and hand it to
/// [`crate::token_ledger::Ledger::remap_models`] (whole-day gate), which also
/// marks the pass done. Returns whether the pass ran — i.e. whether a save
/// should follow. Runs inside the worker's single tick, after the other two
/// passes.
fn run_remap(
    claude_dir: &Path,
    ledger: &mut crate::token_ledger::Ledger,
    today: &str,
    progress: impl FnMut(usize, usize),
) -> bool {
    let Some(through) = ledger.remap_through(today) else {
        return false;
    };
    ledger.remap_models(&backfill_corpus(claude_dir, &through, progress).derived);
    true
}

/// Persist the ledger after a merge: record newly-finalized days, then run
/// the one-shot v1→v2 backfill, the one-shot shape re-derive and the
/// one-shot served-model re-derive. Each save is independent of whether
/// `record_covering` changed anything — a done flag must persist even on an
/// idle cycle, or the corpus re-sweeps every 90s.
fn persist_ledger(
    claude_dir: &Path,
    ledger: &mut crate::token_ledger::Ledger,
    dir: &Path,
    base: &TokenStats,
    today: &str,
    sweep_covers_all_days: bool,
    mut progress: impl FnMut(usize, usize),
) {
    if ledger.record_covering(base, today, sweep_covers_all_days) {
        ledger.save(dir);
    }
    // The speed ledger is written by the producer at day rollover; the tokens
    // worker only reads it (for `TokenStats.speed_days`), never writes it.
    if run_backfill(claude_dir, ledger, today, &mut progress) {
        ledger.save(dir);
    }
    if run_rederive(claude_dir, ledger, today, &mut progress) {
        ledger.save(dir);
    }
    if run_remap(claude_dir, ledger, today, progress) {
        ledger.save(dir);
    }
}

/// The speed ledger's days onto `base`: summed per date, per cell, and its
/// per-day rate peaks.
fn apply_speed_ledger(base: &mut TokenStats, speed: crate::token_ledger::SpeedLedger) {
    base.speed_days = speed.speed_days();
    base.speed_cells = speed.days;
    base.speed_rate_peaks = speed.rate_peaks;
}

// ── Background thread ─────────────────────────────────────────────────────────

/// Events emitted by the background loader thread.
pub(crate) enum TokensEvent {
    /// Phase 1: stats-cache parsed, transcript sweep not yet run. Lets the tab
    /// paint lifetime/model data instantly instead of blocking on the sweep.
    Base(Box<TokenStats>),
    /// Mid-sweep: `done` of `total` transcript files visited. Throttled at the
    /// send site so a multi-hundred-file sweep doesn't flood the channel.
    Progress {
        done: usize,
        total: usize,
    },
    /// Phase 2: the live transcript top-up merged in (today card, recent days,
    /// reconstructed lifetime counts). Supersedes the matching `Base`.
    Loaded(Box<TokenStats>),
    Failed(TokensLoadError),
}

/// Spawn the token-stats background worker. Each run emits two events: `Base`
/// (the instant stats-cache parse) then `Loaded` (after the transcript top-up).
/// Loads once on start, then loops on `REFRESH_INTERVAL`, reusing a per-file
/// cache so each sweep re-reads only changed transcripts. Exits when `refresh_rx`
/// disconnects (TUI shutdown).
///
/// `claude_dir` and `clauth_dir` must already be resolved by the caller — the
/// worker never re-resolves `home_dir()`, matching the pattern in `status::spawn`.
/// `clauth_dir` holds the durable per-day ledger and the frozen stats base;
/// `None` disables both (the tab still works off the global stats cache +
/// transcripts, just without the aged-day backfill, the cold-start bound, or a
/// cutoff that stays put).
pub(crate) fn spawn(
    tx: Sender<TokensEvent>,
    refresh_rx: Receiver<()>,
    claude_dir: PathBuf,
    clauth_dir: Option<PathBuf>,
) {
    std::thread::spawn(move || {
        let mut cache = TopUpCache::default();

        let run = |cache: &mut TopUpCache| {
            let loaded = match clauth_dir.as_deref() {
                Some(dir) => load_frozen_base(&claude_dir, dir),
                None => load_base(&claude_dir),
            };
            let mut rollup_missing = false;
            let mut base = match loaded {
                Ok(base) => base,
                // No rollup on disk yet — a fresh machine, a wiped `~/.claude`,
                // or a Claude Code build that hasn't written one. The ledger and
                // the transcripts are still there, so an absent cache is an
                // empty base, never a failed tab. A cache that exists and cannot
                // be read still reports its cause.
                Err(TokensLoadError::Missing) => {
                    rollup_missing = true;
                    TokenStats::default()
                }
                Err(cause) => {
                    let _ = tx.send(TokensEvent::Failed(cause));
                    return;
                }
            };
            let lcd = base.last_computed_date.clone();
            // Fold durably-recorded days (past the frozen base, before the
            // transcript horizon) into the base so they survive transcript pruning.
            let mut ledger = clauth_dir.as_deref().map(crate::token_ledger::Ledger::load);
            let speed = clauth_dir
                .as_deref()
                .map(crate::token_ledger::SpeedLedger::load)
                .unwrap_or_default();
            if let Some(l) = &ledger {
                l.apply_to_base(&mut base, lcd.as_deref());
            }
            apply_speed_ledger(&mut base, speed);
            // Phase 1 — instant lifetime/model data (stats-cache + ledger), no
            // transcript IO.
            let _ = tx.send(TokensEvent::Base(Box::new(base.clone())));
            // Phase 2 — refresh the per-file cache (changed files only) and merge.
            // Sweep only past the ledger watermark, so a frozen `lastComputedDate`
            // can't keep the cold-start read growing.
            let today = today_date();
            let cutoff_date = ledger
                .as_ref()
                .and_then(|l| l.effective_cutoff(lcd.as_deref()))
                .or_else(|| lcd.clone());
            // Three states: a datable boundary (base or ledger) bounds the read;
            // with no rollup at all a first launch must sweep every transcript
            // because nothing is counted yet; a dateless rollup keeps the skip
            // path, where counting everything would double count its days.
            let cutoff = match cutoff_date.as_deref() {
                Some(date) => TopUpCutoff::After(date),
                None if rollup_missing => TopUpCutoff::All,
                None => TopUpCutoff::Skip,
            };
            // Throttled progress: every 25th file plus the final one, so a
            // several-hundred-file sweep paints a moving count at ~1/25 the
            // per-file send volume (warm cycles still emit; render ignores
            // them — see `App::tokens_progress`).
            refresh_topup_cache(&claude_dir, cutoff, cache, |done, total| {
                if done % 25 == 0 || done == total {
                    let _ = tx.send(TokensEvent::Progress { done, total });
                }
            });
            merge_topup(&mut base, cache, cutoff, &today);
            // Persist: newly-finalized days first, then the one-shot passes.
            // All run inside this one tick, so no sweep overlaps another or
            // the next 90s cycle's.
            if let (Some(l), Some(dir)) = (ledger.as_mut(), clauth_dir.as_deref()) {
                persist_ledger(
                    &claude_dir,
                    l,
                    dir,
                    &base,
                    &today,
                    cutoff.covers_all_days(),
                    |done, total| {
                        if done % 25 == 0 || done == total {
                            let _ = tx.send(TokensEvent::Progress { done, total });
                        }
                    },
                );
                // Re-read the producer's latest folds so the Loaded event
                // carries the fresh day sums.
                apply_speed_ledger(&mut base, crate::token_ledger::SpeedLedger::load(dir));
            }
            let _ = tx.send(TokensEvent::Loaded(Box::new(base)));
        };

        // No disk cache to age-gate the first sweep against: load now, then poll.
        run_polling_loop(&refresh_rx, Duration::ZERO, REFRESH_INTERVAL, || {
            run(&mut cache)
        });
    });
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "../tests/inline/tokens.rs"]
mod tests;
