//! The wrapped recap's data: year figures off the token stats, the window,
//! and the seen store.

use super::{
    DayRate, DayTokens, FIRST_YEAR, HeatDay, ModelCost, ModelRate, Recap, Seen, SpeedRecap,
    TokenMix, Window, YearCost,
};
use crate::pricing::{Constraint, HourTokens, PriceEntry, PriceTable, PricedModel};
use crate::testutil::HomeSandbox;
use crate::tokens::{DayModelTokens, ModelTokens, TokenStats, period_models};
use crate::tps::{DayRatePeaks, DaySum, PeakAt, Snapshot};
use chrono::NaiveDate;
use std::collections::BTreeMap;

fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

/// A stats-cache seed day: in+out only.
fn seed(day: &str, model: &str, in_out: u64) -> DayModelTokens {
    DayModelTokens {
        date: day.to_owned(),
        model: model.to_owned(),
        in_out,
        split: None,
        hours: None,
    }
}

/// A ledger day with its four buckets and no hours.
fn split(day: &str, model: &str, buckets: (u64, u64, u64, u64)) -> DayModelTokens {
    let (input, output, cache_read, cache_create) = buckets;
    DayModelTokens {
        date: day.to_owned(),
        model: model.to_owned(),
        in_out: input + output,
        split: Some(ModelTokens {
            model: model.to_owned(),
            input,
            output,
            cache_read,
            cache_create,
            ..Default::default()
        }),
        hours: None,
    }
}

fn flat_entry(input: f64, output: f64, cache_read: f64, cache_write: f64) -> PriceEntry {
    PriceEntry {
        input,
        output,
        cache_read,
        cache_write,
        constraint: None,
        mode: None,
        window_only: false,
    }
}

fn priced(id: &str, prices: Vec<PriceEntry>) -> PricedModel {
    PricedModel {
        id: id.to_owned(),
        prices,
        effective_at: None,
    }
}

/// `a`, `b`, `c` flat; `w` dearer from 00:30 to 16:30Z; `x` absent.
fn table() -> PriceTable {
    PriceTable::capture(
        vec![
            priced("a", vec![flat_entry(1e-6, 2e-6, 1e-7, 1e-6)]),
            priced("b", vec![flat_entry(1e-6, 2e-6, 1e-7, 1e-6)]),
            priced("c", vec![flat_entry(2e-6, 0.0, 0.0, 0.0)]),
            priced(
                "w",
                vec![
                    flat_entry(1e-6, 0.0, 0.0, 0.0),
                    PriceEntry {
                        constraint: Some(Constraint::TimeWindow {
                            start: "00:30:00Z".to_owned(),
                            end: "16:30:00Z".to_owned(),
                        }),
                        ..flat_entry(4e-6, 0.0, 0.0, 0.0)
                    },
                ],
            ),
        ],
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    )
}

/// 2026 plus one day either side, every source shape: seed days (`a`, and
/// `b` which has nothing else), split days with cache, an unpriced model
/// (`x`) and a day with hours (`w`: 1 000 input at 02:00, 1 000 at 20:00).
fn year_stats() -> TokenStats {
    let mut hourly = split("2026-06-01", "w", (2_000, 0, 0, 0));
    let mut hours = [HourTokens::default(); 24];
    hours[2].input = 1_000;
    hours[20].input = 1_000;
    hourly.hours = Some(hours);
    TokenStats {
        daily_models: vec![
            split("2025-12-31", "a", (600, 400, 50, 0)),
            seed("2026-01-01", "a", 7_000),
            seed("2026-01-15", "b", 2_000),
            split("2026-03-10", "a", (1_000, 500, 3_000, 500)),
            split("2026-03-10", "x", (100, 100, 0, 0)),
            split("2026-05-05", "c", (10_000, 0, 0, 0)),
            hourly,
            split("2026-08-13", "a", (20_000, 10_000, 60_000, 10_000)),
            split("2026-12-31", "a", (1, 1, 0, 0)),
            split("2027-01-01", "a", (999, 0, 0, 0)),
        ],
        ..Default::default()
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[track_caller]
fn assert_cost(got: Option<ModelCost>, want: ModelCost) {
    let same = match (got, want) {
        (
            Some(ModelCost::Priced {
                usd,
                share,
                unsplit_days,
                unpriced_days,
            }),
            ModelCost::Priced {
                usd: wusd,
                share: wshare,
                unsplit_days: wunsplit,
                unpriced_days: wunpriced,
            },
        ) => {
            close(usd, wusd)
                && (unsplit_days, unpriced_days) == (wunsplit, wunpriced)
                && match (share, wshare) {
                    (Some(s), Some(w)) => close(s, w),
                    (s, w) => s == w,
                }
        }
        (got, want) => got == Some(want),
    };
    assert!(same, "cost {got:?}, want {want:?}");
}

// ── tokens ───────────────────────────────────────────────────────────────────

#[test]
fn the_year_total_counts_its_days_in_out_and_cache_and_nothing_either_side() {
    let recap = Recap::build(&year_stats(), None, None, 2026, date("2026-12-20"));
    // 7 000 + 2 000 seed, 5 000 + 200 + 10 000 + 2 000 + 100 000 + 2 split.
    assert_eq!(recap.tokens, 126_202);
    assert_eq!(recap.year, 2026);
    let rows = period_models(&year_stats().daily_models, "2026-01-01", "2026-12-31");
    let by_period: u64 = rows
        .iter()
        .map(|m| m.in_out + m.split.cache_read + m.split.cache_create)
        .sum();
    assert_eq!(recap.tokens, by_period);
}

/// A day key that is no calendar date sorts inside the year's string range
/// but is no day of it: it counts nowhere, so the months, the heatmap and the
/// models still sum to the total.
#[test]
fn a_day_key_that_is_no_date_counts_nowhere() {
    let stats = TokenStats {
        daily_models: vec![
            split("2026-03-10", "a", (100, 0, 0, 0)),
            split("2026-1-5", "a", (7, 0, 0, 0)),
            split("2026-02-30", "b", (11, 0, 0, 0)),
            seed("2026-02-29", "c", 13),
            split("2026-1- 05", "d", (17, 0, 0, 0)),
            split("+2026-1-05", "e", (19, 0, 0, 0)),
        ],
        ..Default::default()
    };
    let table = table();
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    assert_eq!(recap.months.iter().sum::<u64>(), recap.tokens, "months");
    assert_eq!(
        recap.days.iter().map(|d| d.tokens).sum::<u64>(),
        recap.tokens,
        "days"
    );
    assert_eq!(recap.tokens, 100);
    let names: Vec<(&str, u64)> = recap
        .models
        .iter()
        .map(|m| (m.model.as_str(), m.tokens))
        .collect();
    assert_eq!(names, [("a", 100)]);
    assert_eq!(
        recap.mix,
        TokenMix {
            input: 100,
            ..TokenMix::default()
        }
    );
    assert_eq!(recap.active_days, 1);
}

#[test]
fn the_months_sum_to_the_year_and_match_each_months_period() {
    let stats = year_stats();
    let recap = Recap::build(&stats, None, None, 2026, date("2026-12-20"));
    assert_eq!(
        recap.months,
        [9_000, 0, 5_200, 0, 10_000, 2_000, 0, 100_000, 0, 0, 0, 2]
    );
    assert_eq!(recap.months.iter().sum::<u64>(), recap.tokens);
    let bounds = [
        ("01-01", "01-31"),
        ("02-01", "02-28"),
        ("03-01", "03-31"),
        ("04-01", "04-30"),
        ("05-01", "05-31"),
        ("06-01", "06-30"),
        ("07-01", "07-31"),
        ("08-01", "08-31"),
        ("09-01", "09-30"),
        ("10-01", "10-31"),
        ("11-01", "11-30"),
        ("12-01", "12-31"),
    ];
    for (month, (from, to)) in recap.months.iter().zip(bounds) {
        let period: u64 = period_models(
            &stats.daily_models,
            &format!("2026-{from}"),
            &format!("2026-{to}"),
        )
        .iter()
        .map(|m| m.in_out + m.split.cache_read + m.split.cache_create)
        .sum();
        assert_eq!(*month, period, "2026-{from}..{to}");
    }
}

#[test]
fn the_token_mix_splits_the_year_and_keeps_seed_days_apart() {
    let recap = Recap::build(&year_stats(), None, None, 2026, date("2026-12-20"));
    assert_eq!(
        recap.mix,
        TokenMix {
            input: 33_101,
            output: 10_601,
            cache_read: 63_000,
            cache_create: 10_500,
            unsplit: 9_000,
        }
    );
}

#[test]
fn the_busiest_day_is_the_largest_and_the_earliest_on_a_tie() {
    let recap = Recap::build(&year_stats(), None, None, 2026, date("2026-12-20"));
    assert_eq!(
        recap.busiest,
        Some(DayTokens {
            date: date("2026-08-13"),
            tokens: 100_000,
        })
    );
    assert_eq!(recap.active_days, 7);

    // Equal days: the earlier wins, whichever order the rows come in.
    let tie = TokenStats {
        daily_models: vec![
            split("2026-09-02", "a", (500, 0, 0, 0)),
            split("2026-04-01", "a", (100, 0, 0, 0)),
            split("2026-07-07", "a", (300, 0, 200, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&tie, None, None, 2026, date("2026-12-20"));
    assert_eq!(
        recap.busiest,
        Some(DayTokens {
            date: date("2026-07-07"),
            tokens: 500,
        })
    );
}

#[test]
fn a_year_without_tokens_has_no_busiest_day_and_no_figures() {
    let zero = TokenStats {
        daily_models: vec![
            split("2026-03-03", "a", (0, 0, 0, 0)),
            seed("2026-04-04", "b", 0),
            split("2027-02-02", "a", (5, 5, 5, 5)),
        ],
        ..Default::default()
    };
    let table = table();
    let recap = Recap::build(&zero, None, Some(&table), 2026, date("2026-12-20"));
    assert_eq!(recap.tokens, 0);
    assert_eq!(recap.months, [0; 12]);
    assert_eq!(recap.busiest, None);
    assert_eq!(recap.active_days, 0);
    assert_eq!(recap.mix, TokenMix::default());
    assert_eq!(recap.models, Vec::new());
    assert_eq!(
        recap.cost,
        Some(YearCost {
            usd: 0.0,
            unpriced_models: 0,
            unsplit_models: 0,
            partly_priced_models: 0,
        })
    );
    assert!(!recap.cost.unwrap().floor());
    assert_eq!(recap.speed, None);
}

#[test]
fn the_heatmap_holds_every_day_and_marks_days_after_today_as_future() {
    let recap = Recap::build(&year_stats(), None, None, 2026, date("2026-12-20"));
    assert_eq!(recap.days.len(), 365);
    let at = |s: &str| {
        recap
            .days
            .iter()
            .copied()
            .find(|d| d.date == date(s))
            .unwrap()
    };
    assert_eq!(recap.days.first().unwrap().date, date("2026-01-01"));
    assert_eq!(recap.days.last().unwrap().date, date("2026-12-31"));
    assert_eq!(
        at("2026-03-10"),
        HeatDay {
            date: date("2026-03-10"),
            tokens: 5_200,
            future: false,
        }
    );
    // A past day without data is zero, never future.
    assert_eq!(
        at("2026-03-11"),
        HeatDay {
            date: date("2026-03-11"),
            tokens: 0,
            future: false,
        }
    );
    // Today is not future; tomorrow is.
    assert!(!at("2026-12-20").future);
    assert_eq!(
        at("2026-12-21"),
        HeatDay {
            date: date("2026-12-21"),
            tokens: 0,
            future: true,
        }
    );
    // A UTC day key ahead of the local date keeps its tokens.
    assert_eq!(
        at("2026-12-31"),
        HeatDay {
            date: date("2026-12-31"),
            tokens: 2,
            future: true,
        }
    );
    assert_eq!(recap.days.iter().filter(|d| d.future).count(), 11);
    assert_eq!(
        recap.days.iter().map(|d| d.tokens).sum::<u64>(),
        recap.tokens
    );

    // A past year has no future day; a leap year has 366.
    let past = Recap::build(&year_stats(), None, None, 2026, date("2027-01-05"));
    assert!(past.days.iter().all(|d| !d.future));
    let leap = TokenStats {
        daily_models: vec![split("2028-02-29", "a", (4, 0, 0, 0))],
        ..Default::default()
    };
    let leap = Recap::build(&leap, None, None, 2028, date("2028-12-15"));
    assert_eq!(leap.days.len(), 366);
    assert_eq!(
        leap.days.get(59).copied(),
        Some(HeatDay {
            date: date("2028-02-29"),
            tokens: 4,
            future: false,
        })
    );
}

// ── cost and models ──────────────────────────────────────────────────────────

#[test]
fn the_year_cost_prices_each_model_like_the_tokens_tab_and_counts_unpriced_models() {
    let table = table();
    let recap = Recap::build(&year_stats(), None, Some(&table), 2026, date("2026-12-20"));
    // a: 0.0028 (Mar 10) + 0.056 (Aug 13) + 0.000003 (Dec 31); c: 0.02;
    // w: 1 000 at the 02:00 peak rate + 1 000 off-peak = 0.004 + 0.001.
    let year = 0.058_803 + 0.02 + 0.005;
    let cost = recap.cost.unwrap();
    assert!(close(cost.usd, year), "year cost {}", cost.usd);
    // `x` has no price; `b` only seed days and `a` some.
    assert_eq!(
        cost,
        YearCost {
            usd: cost.usd,
            unpriced_models: 1,
            unsplit_models: 2,
            partly_priced_models: 0,
        }
    );
    assert!(cost.floor());

    let names: Vec<(&str, u64)> = recap
        .models
        .iter()
        .map(|m| (m.model.as_str(), m.tokens))
        .collect();
    assert_eq!(
        names,
        [
            ("a", 112_002),
            ("c", 10_000),
            ("b", 2_000),
            ("w", 2_000),
            ("x", 200)
        ]
    );
    let cost_of = |name: &str| recap.models.iter().find(|m| m.model == name).unwrap().cost;
    assert_cost(
        cost_of("a"),
        ModelCost::Priced {
            usd: 0.058_803,
            share: Some(0.058_803 / year),
            unsplit_days: true,
            unpriced_days: false,
        },
    );
    assert_cost(
        cost_of("c"),
        ModelCost::Priced {
            usd: 0.02,
            share: Some(0.02 / year),
            unsplit_days: false,
            unpriced_days: false,
        },
    );
    assert_cost(
        cost_of("w"),
        ModelCost::Priced {
            usd: 0.005,
            share: Some(0.005 / year),
            unsplit_days: false,
            unpriced_days: false,
        },
    );
    assert_cost(cost_of("b"), ModelCost::Unsplit);
    assert_cost(cost_of("x"), ModelCost::Unpriced);
    let floors: Vec<bool> = recap
        .models
        .iter()
        .map(|m| m.cost.is_some_and(ModelCost::floor))
        .collect();
    // a, c, b, w, x
    assert_eq!(floors, [true, false, true, false, true]);
}

#[test]
fn without_a_price_table_no_cost_is_shown() {
    let recap = Recap::build(&year_stats(), None, None, 2026, date("2026-12-20"));
    assert_eq!(recap.cost, None);
    assert!(recap.models.iter().all(|m| m.cost.is_none()));
    assert_eq!(recap.models.len(), 5);
}

#[test]
fn a_year_that_cost_nothing_gives_no_share() {
    let table = table();
    let stats = TokenStats {
        daily_models: vec![split("2026-02-02", "x", (10, 0, 0, 0))],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    assert_eq!(
        recap.cost,
        Some(YearCost {
            usd: 0.0,
            unpriced_models: 1,
            unsplit_models: 0,
            partly_priced_models: 0,
        })
    );
    let free = TokenStats {
        daily_models: vec![split("2026-02-02", "c", (0, 10, 0, 0))],
        ..Default::default()
    };
    let recap = Recap::build(&free, None, Some(&table), 2026, date("2026-12-20"));
    assert_cost(
        recap.models.first().unwrap().cost,
        ModelCost::Priced {
            usd: 0.0,
            share: None,
            unsplit_days: false,
            unpriced_days: false,
        },
    );
}

#[test]
fn the_top_model_counts_cache_and_breaks_a_tie_by_name() {
    // `p` leads on in+out, `q` on tokens once its cache counts.
    let stats = TokenStats {
        daily_models: vec![
            seed("2026-05-01", "p", 10_000),
            split("2026-05-01", "q", (3_000, 2_000, 6_000, 0)),
            split("2026-05-02", "n", (700, 0, 0, 0)),
            split("2026-05-02", "m", (500, 200, 0, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, None, 2026, date("2026-12-20"));
    let names: Vec<&str> = recap.models.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(names, ["q", "p", "m", "n"]);
}

/// A model the table prices from Jun 1 on: its earlier day adds tokens and no
/// cost, which floors the year, yet the model is priced, not unpriced.
#[test]
fn a_model_priced_on_some_days_floors_the_year_without_counting_as_unpriced() {
    let table = PriceTable::capture(
        vec![PricedModel {
            effective_at: Some("2026-06-01".to_owned()),
            ..priced("e", vec![flat_entry(1e-6, 0.0, 0.0, 0.0)])
        }],
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    );
    let stats = TokenStats {
        daily_models: vec![
            split("2026-03-01", "e", (1_000, 0, 0, 0)),
            split("2026-07-01", "e", (1_000, 0, 0, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    let cost = recap.cost.unwrap();
    assert!(close(cost.usd, 0.001), "year cost {}", cost.usd);
    assert_eq!(
        cost,
        YearCost {
            usd: cost.usd,
            unpriced_models: 0,
            unsplit_models: 0,
            partly_priced_models: 1,
        }
    );
    assert!(cost.floor());
    let model = recap.models.first().unwrap().cost;
    assert_cost(
        model,
        ModelCost::Priced {
            usd: 0.001,
            share: Some(1.0),
            unsplit_days: false,
            unpriced_days: true,
        },
    );
    assert!(model.is_some_and(ModelCost::floor), "the model's own `+`");
}

// ── cost: days older than a model's first rate row ───────────────────────────

/// One store row applying from `day` and observed the same day.
fn row_on(
    day: &'static str,
    model: PricedModel,
) -> (&'static str, &'static str, Option<PricedModel>) {
    (day, day, Some(model))
}

/// A store key for `m` pricing 1e-6 from 2026-06-01 and 2e-6 from 2026-09-01.
fn two_row_table() -> PriceTable {
    PriceTable::store_history_table(vec![(
        "anthropic",
        "m",
        vec![
            row_on(
                "2026-06-01",
                priced("m", vec![flat_entry(1e-6, 0.0, 0.0, 0.0)]),
            ),
            row_on(
                "2026-09-01",
                priced("m", vec![flat_entry(2e-6, 0.0, 0.0, 0.0)]),
            ),
        ],
    )])
}

#[test]
fn a_day_before_the_first_rate_row_prices_at_that_rows_rates() {
    let table = two_row_table();
    let stats = TokenStats {
        daily_models: vec![
            split("2026-03-01", "m", (1_000, 0, 0, 0)),
            split("2026-07-01", "m", (1_000, 0, 0, 0)),
            split("2026-10-01", "m", (1_000, 0, 0, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    // 0.001 + 0.001 + 0.002: the pre-row day takes the first row's rate, each
    // day on or after the first row its own date's.
    let year = recap.cost.expect("a table is loaded");
    assert!(close(year.usd, 0.004), "year cost {}", year.usd);
    assert_eq!(
        year,
        YearCost {
            usd: year.usd,
            unpriced_models: 0,
            unsplit_models: 0,
            partly_priced_models: 0,
        }
    );
    assert!(!year.floor(), "a back-dated day leaves no `+`");
    let model = recap.models.first().expect("one model");
    assert_eq!(model.backdated_from, Some(date("2026-06-01")));
    assert_eq!(recap.backdated_from, Some(date("2026-06-01")));
    assert_cost(
        model.cost,
        ModelCost::Priced {
            usd: 0.004,
            share: Some(1.0),
            unsplit_days: false,
            unpriced_days: false,
        },
    );
}

#[test]
fn a_back_dated_day_takes_the_first_rows_hour_tiers() {
    let peak = PriceEntry {
        constraint: Some(Constraint::TimeWindow {
            start: "00:30".to_owned(),
            end: "16:30".to_owned(),
        }),
        ..flat_entry(4e-6, 0.0, 0.0, 0.0)
    };
    let table = PriceTable::store_history_table(vec![(
        "deepseek",
        "w",
        vec![
            row_on(
                "2026-09-01",
                priced("w", vec![flat_entry(1e-6, 0.0, 0.0, 0.0), peak]),
            ),
            row_on(
                "2026-10-01",
                priced("w", vec![flat_entry(9e-6, 0.0, 0.0, 0.0)]),
            ),
        ],
    )]);
    let mut day = split("2026-03-01", "w", (2_000, 0, 0, 0));
    let mut hours = [HourTokens::default(); 24];
    hours[2].input = 1_000;
    hours[20].input = 1_000;
    day.hours = Some(hours);
    let stats = TokenStats {
        daily_models: vec![day],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    // 02:00 sits inside the first row's window (4e-6) and 20:00 outside it
    // (1e-6) — never the later row's flat 9e-6.
    let year = recap.cost.expect("a table is loaded");
    assert!(close(year.usd, 0.005), "year cost {}", year.usd);
    assert_eq!(
        recap.models.first().expect("one model").backdated_from,
        Some(date("2026-09-01"))
    );
}

#[test]
fn the_year_reports_the_latest_first_rate_day_across_models() {
    let key = |id: &'static str, day: &'static str| {
        (
            "anthropic",
            id,
            vec![row_on(
                day,
                priced(id, vec![flat_entry(1e-6, 0.0, 0.0, 0.0)]),
            )],
        )
    };
    let table = PriceTable::store_history_table(vec![
        key("a", "2026-04-01"),
        key("b", "2026-07-15"),
        key("c", "2026-01-01"),
    ]);
    let stats = TokenStats {
        daily_models: vec![
            split("2026-02-01", "a", (1_000, 0, 0, 0)),
            split("2026-03-01", "b", (1_000, 0, 0, 0)),
            split("2026-05-01", "a", (1_000, 0, 0, 0)),
            split("2026-09-01", "b", (1_000, 0, 0, 0)),
            split("2026-02-01", "c", (1_000, 0, 0, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    let by_model = |name: &str| recap.models.iter().find(|m| m.model == name).unwrap();
    assert_eq!(by_model("a").backdated_from, Some(date("2026-04-01")));
    assert_eq!(by_model("b").backdated_from, Some(date("2026-07-15")));
    assert_eq!(
        by_model("c").backdated_from,
        None,
        "a model priced on every day is never reported"
    );
    assert_eq!(
        recap.backdated_from,
        Some(date("2026-07-15")),
        "the latest first rate day across models, never the first"
    );
    assert!(!recap.cost.expect("a table is loaded").floor());
}

#[test]
fn only_days_older_than_the_first_rate_row_take_its_rates() {
    // `m` prices from 03-01 and is removed from 05-01: the 02-01 day is
    // back-dated, the 06-01 day (inside the row span, priced nowhere) keeps
    // its floor. `absent` has no row, `s` only a seed day.
    let table = PriceTable::store_history_table(vec![(
        "anthropic",
        "m",
        vec![
            row_on(
                "2026-03-01",
                priced("m", vec![flat_entry(1e-6, 0.0, 0.0, 0.0)]),
            ),
            ("2026-05-01", "2026-05-01", None),
        ],
    )]);
    let stats = TokenStats {
        daily_models: vec![
            split("2026-02-01", "m", (1_000, 0, 0, 0)),
            split("2026-06-01", "m", (1_000, 0, 0, 0)),
            split("2026-02-01", "absent", (500, 0, 0, 0)),
            seed("2026-02-01", "s", 300),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    let year = recap.cost.expect("a table is loaded");
    assert!(close(year.usd, 0.001), "year cost {}", year.usd);
    assert_eq!(
        year,
        YearCost {
            usd: year.usd,
            unpriced_models: 1,
            unsplit_models: 1,
            partly_priced_models: 1,
        }
    );
    assert!(year.floor());
    let model = |name: &str| recap.models.iter().find(|m| m.model == name).unwrap();
    assert_eq!(model("m").backdated_from, Some(date("2026-03-01")));
    assert_cost(
        model("m").cost,
        ModelCost::Priced {
            usd: 0.001,
            share: Some(1.0),
            unsplit_days: false,
            unpriced_days: true,
        },
    );
    assert_cost(model("absent").cost, ModelCost::Unpriced);
    assert_eq!(
        model("absent").backdated_from,
        None,
        "a model no row prices is never back-dated"
    );
    assert_cost(model("s").cost, ModelCost::Unsplit);
}

/// A day carrying no tokens before the first rate row is not a day the recap
/// priced at that row: it must not report a back-dating the cost card would
/// state.
#[test]
fn a_zero_token_day_before_the_first_rate_row_is_no_back_dating() {
    let table = PriceTable::store_history_table(vec![(
        "anthropic",
        "z",
        vec![row_on(
            "2026-03-01",
            priced("z", vec![flat_entry(1e-6, 0.0, 0.0, 0.0)]),
        )],
    )]);
    let stats = TokenStats {
        daily_models: vec![
            split("2026-01-01", "z", (0, 0, 0, 0)),
            split("2026-04-01", "z", (1_000, 0, 0, 0)),
        ],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    let model = recap.models.first().expect("one model");
    assert_eq!(model.backdated_from, None, "no token was back-dated");
    assert_eq!(recap.backdated_from, None);
    assert!(close(recap.cost.expect("a table is loaded").usd, 0.001));
}

// ── speed ────────────────────────────────────────────────────────────────────

fn peak(value: f64) -> PeakAt {
    PeakAt { value, at: 0 }
}

fn rates(total: Option<f64>, models: &[(&str, f64)]) -> DayRatePeaks {
    DayRatePeaks {
        total: total.map(peak),
        accounts: BTreeMap::new(),
        models: models
            .iter()
            .map(|(m, v)| ((*m).to_owned(), peak(*v)))
            .collect(),
    }
}

fn cell(day: &str, model: &str) -> (String, BTreeMap<String, BTreeMap<String, DaySum>>) {
    let sum = DaySum {
        output: 100,
        gen_ms: 1_000,
        speed: None,
    };
    (
        day.to_owned(),
        BTreeMap::from([("acct".to_owned(), BTreeMap::from([(model.to_owned(), sum)]))]),
    )
}

#[test]
fn speed_takes_the_years_rate_peaks_from_the_data() {
    let stats = TokenStats {
        speed_cells: BTreeMap::from([cell("2025-12-30", "m1"), cell("2026-10-16", "m1")]),
        speed_rate_peaks: BTreeMap::from([
            (
                "2025-12-31".to_owned(),
                rates(Some(9_999.0), &[("m9", 9_999.0)]),
            ),
            (
                "2026-10-25".to_owned(),
                rates(Some(248.3), &[("m1", 200.0), ("m2", 150.0), ("m3", 120.0)]),
            ),
            (
                "2026-11-09".to_owned(),
                rates(Some(517.0), &[("m1", 330.0), ("m3", 120.0)]),
            ),
            (
                "2026-11-20".to_owned(),
                rates(Some(517.0), &[("m2", 330.0)]),
            ),
            (
                "2027-01-02".to_owned(),
                rates(Some(9_999.0), &[("m9", 9_999.0)]),
            ),
        ]),
        ..Default::default()
    };
    let speed = Recap::build(&stats, None, None, 2026, date("2026-12-20"))
        .speed
        .unwrap();
    assert_eq!(
        speed,
        SpeedRecap {
            since: date("2026-10-16"),
            peak: Some(DayRate {
                date: date("2026-11-09"),
                rate: 517.0,
            }),
            models: vec![
                ModelRate {
                    model: "m1".to_owned(),
                    rate: 330.0,
                    date: date("2026-11-09"),
                },
                ModelRate {
                    model: "m2".to_owned(),
                    rate: 330.0,
                    date: date("2026-11-20"),
                },
                ModelRate {
                    model: "m3".to_owned(),
                    rate: 120.0,
                    date: date("2026-10-25"),
                },
            ],
            days: vec![
                DayRate {
                    date: date("2026-10-25"),
                    rate: 248.3,
                },
                DayRate {
                    date: date("2026-11-09"),
                    rate: 517.0,
                },
                DayRate {
                    date: date("2026-11-20"),
                    rate: 517.0,
                },
            ],
        }
    );
    assert_eq!(speed.fastest().map(|m| m.model.as_str()), Some("m1"));
}

/// A day holding only per-account peaks starts the year; a day with model
/// peaks and no total feeds the models but not the per-day series.
#[test]
fn a_day_without_a_total_peak_feeds_the_start_and_the_models_only() {
    let account_only = DayRatePeaks {
        accounts: BTreeMap::from([("acct".to_owned(), peak(70.0))]),
        ..Default::default()
    };
    let stats = TokenStats {
        speed_rate_peaks: BTreeMap::from([
            ("2026-10-20".to_owned(), account_only),
            ("2026-10-21".to_owned(), rates(None, &[("m1", 90.0)])),
            ("2026-10-22".to_owned(), rates(Some(60.0), &[("m1", 60.0)])),
        ]),
        ..Default::default()
    };
    let speed = Recap::build(&stats, None, None, 2026, date("2026-12-20"))
        .speed
        .unwrap();
    assert_eq!(
        speed,
        SpeedRecap {
            since: date("2026-10-20"),
            peak: Some(DayRate {
                date: date("2026-10-22"),
                rate: 60.0,
            }),
            models: vec![ModelRate {
                model: "m1".to_owned(),
                rate: 90.0,
                date: date("2026-10-21"),
            }],
            days: vec![DayRate {
                date: date("2026-10-22"),
                rate: 60.0,
            }],
        }
    );
}

#[test]
fn a_year_without_speed_data_reports_none() {
    let stats = TokenStats {
        speed_cells: BTreeMap::from([
            cell("2025-12-30", "m1"),
            ("2026-05-05".to_owned(), BTreeMap::new()),
        ]),
        speed_rate_peaks: BTreeMap::from([
            ("2027-01-02".to_owned(), rates(Some(80.0), &[("m1", 80.0)])),
            ("2026-06-06".to_owned(), rates(None, &[])),
        ]),
        ..Default::default()
    };
    assert_eq!(
        Recap::build(&stats, None, None, 2026, date("2026-12-20")).speed,
        None
    );
}

#[test]
fn speed_cells_without_rate_peaks_give_a_start_and_no_figure() {
    let stats = TokenStats {
        speed_cells: BTreeMap::from([cell("2026-10-16", "m1")]),
        ..Default::default()
    };
    let speed = Recap::build(&stats, None, None, 2026, date("2026-12-20"))
        .speed
        .unwrap();
    assert_eq!(
        speed,
        SpeedRecap {
            since: date("2026-10-16"),
            peak: None,
            models: Vec::new(),
            days: Vec::new(),
        }
    );
    assert_eq!(speed.fastest(), None);
}

/// The days the speed ledger has not folded yet (today, yesterday) live only
/// in the fresh snapshot: a day both hold keeps each grouping's larger peak.
#[test]
fn the_fresh_snapshot_adds_the_unfolded_days_and_a_shared_day_keeps_the_larger_peak() {
    let stats = TokenStats {
        speed_cells: BTreeMap::from([cell("2026-12-18", "m1")]),
        speed_rate_peaks: BTreeMap::from([
            (
                "2026-12-18".to_owned(),
                rates(Some(250.0), &[("m1", 250.0)]),
            ),
            (
                "2026-12-19".to_owned(),
                rates(Some(300.0), &[("m1", 300.0), ("m2", 90.0)]),
            ),
        ]),
        ..Default::default()
    };
    let fresh = Snapshot {
        days: BTreeMap::from([cell("2026-12-19", "m2"), cell("2026-12-20", "m2")]),
        rate_peaks: BTreeMap::from([
            (
                "2026-12-19".to_owned(),
                rates(Some(400.0), &[("m1", 120.0), ("m2", 410.0)]),
            ),
            (
                "2026-12-20".to_owned(),
                rates(Some(200.0), &[("m3", 200.0)]),
            ),
            (
                "2027-01-01".to_owned(),
                rates(Some(9_999.0), &[("m9", 9_999.0)]),
            ),
        ]),
        ..Default::default()
    };
    let speed = Recap::build(&stats, Some(&fresh), None, 2026, date("2026-12-20"))
        .speed
        .unwrap();
    assert_eq!(
        speed,
        SpeedRecap {
            since: date("2026-12-18"),
            peak: Some(DayRate {
                date: date("2026-12-19"),
                rate: 400.0,
            }),
            models: vec![
                ModelRate {
                    model: "m2".to_owned(),
                    rate: 410.0,
                    date: date("2026-12-19"),
                },
                ModelRate {
                    model: "m1".to_owned(),
                    rate: 300.0,
                    date: date("2026-12-19"),
                },
                ModelRate {
                    model: "m3".to_owned(),
                    rate: 200.0,
                    date: date("2026-12-20"),
                },
            ],
            days: vec![
                DayRate {
                    date: date("2026-12-18"),
                    rate: 250.0,
                },
                DayRate {
                    date: date("2026-12-19"),
                    rate: 400.0,
                },
                DayRate {
                    date: date("2026-12-20"),
                    rate: 200.0,
                },
            ],
        }
    );
}

/// A first speed day the ledger has not folded yet still starts the year.
#[test]
fn speed_data_only_in_the_fresh_snapshot_starts_the_year_there() {
    let fresh = Snapshot {
        days: BTreeMap::from([cell("2026-12-19", "m1")]),
        ..Default::default()
    };
    let speed = Recap::build(
        &TokenStats::default(),
        Some(&fresh),
        None,
        2026,
        date("2026-12-20"),
    )
    .speed
    .unwrap();
    assert_eq!(
        speed,
        SpeedRecap {
            since: date("2026-12-19"),
            peak: None,
            models: Vec::new(),
            days: Vec::new(),
        }
    );
}

// ── the window ───────────────────────────────────────────────────────────────

#[test]
fn the_window_runs_from_dec_12_through_jan_10() {
    let default = |s: &str| Window::on(date(s)).map(Window::default_year);
    assert_eq!(default("2026-12-11"), None);
    assert_eq!(default("2026-12-12"), Some(2026));
    assert_eq!(default("2026-12-31"), Some(2026));
    assert_eq!(default("2027-01-01"), Some(2026));
    assert_eq!(default("2027-01-10"), Some(2026));
    assert_eq!(default("2027-01-11"), None);
    assert_eq!(default("2027-06-15"), None);
    // The window before the first year with data opens nothing.
    assert_eq!(default("2026-01-05"), None);
    assert_eq!(FIRST_YEAR, 2026);
}

#[test]
fn the_window_offers_every_year_from_the_first() {
    let years =
        |s: &str| Window::on(date(s)).map_or_else(Vec::new, |w| w.years().collect::<Vec<_>>());
    assert_eq!(years("2027-01-05"), [2026]);
    assert_eq!(years("2027-12-20"), [2026, 2027]);
    assert_eq!(years("2026-12-20"), [2026]);
    assert_eq!(years("2029-01-10"), [2026, 2027, 2028]);
    assert_eq!(years("2026-12-11"), Vec::<i32>::new());
}

// ── the seen store ───────────────────────────────────────────────────────────

fn clauth_dir(home: &HomeSandbox) -> std::path::PathBuf {
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn listing(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn recording_a_year_writes_only_the_seen_file_and_a_fresh_read_sees_it() {
    let home = HomeSandbox::new();
    let dir = crate::profile::clauth_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("other.json"), b"{}").unwrap();

    let mut seen = Seen::load(&dir);
    assert!(!seen.is_opened(2026));
    seen.record(&dir, 2026).unwrap();
    assert!(seen.is_opened(2026));

    assert_eq!(listing(&dir), ["other.json", "wrapped.json"]);
    assert_eq!(
        std::fs::read_to_string(dir.join("wrapped.json")).unwrap(),
        r#"{"opened":[2026]}"#
    );
    assert_eq!(std::fs::read(dir.join("other.json")).unwrap(), b"{}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.join("wrapped.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let fresh = Seen::load(&dir);
    assert!(fresh.is_opened(2026));
    assert!(!fresh.is_opened(2025));
    assert!(!fresh.is_opened(2027));
    drop(home);
}

#[test]
fn a_record_keeps_the_years_another_run_recorded() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    let mut this_run = Seen::load(&dir);
    Seen::load(&dir).record(&dir, 2026).unwrap();
    this_run.record(&dir, 2027).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("wrapped.json")).unwrap(),
        r#"{"opened":[2026,2027]}"#
    );
}

#[test]
fn a_bad_seen_file_reads_as_nothing_opened_and_the_next_record_replaces_it() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    for bad in [
        &b"{not json"[..],
        br#"{"opened":"2026"}"#,
        br#"{"opened":[2026.5]}"#,
        br#"{"opened":null}"#,
        br#"[2026]"#,
        b"",
        b"\xff\xfe",
    ] {
        std::fs::write(dir.join("wrapped.json"), bad).unwrap();
        let mut seen = Seen::load(&dir);
        assert!(!seen.is_opened(2026), "{bad:?}");
        seen.record(&dir, 2027).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("wrapped.json")).unwrap(),
            r#"{"opened":[2027]}"#,
            "{bad:?}"
        );
        assert_eq!(listing(&dir), ["wrapped.json"], "{bad:?}");
    }
}

#[test]
fn a_missing_seen_file_reads_as_nothing_opened() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    let seen = Seen::load(&dir);
    assert!(!seen.is_opened(2026));
    assert_eq!(listing(&dir), Vec::<String>::new());
    // A missing `.clauth` too: the record creates it.
    let gone = home.home().join("gone");
    let mut seen = Seen::load(&gone);
    assert!(!seen.is_opened(2026));
    seen.record(&gone, 2026).unwrap();
    assert!(Seen::load(&gone).is_opened(2026));
}

#[cfg(unix)]
#[test]
fn an_unreadable_seen_file_reads_as_nothing_opened_and_the_next_record_replaces_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    let path = dir.join("wrapped.json");
    std::fs::write(&path, r#"{"opened":[2026]}"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        // Root reads through a 000 mode: nothing to observe.
        return;
    }
    let mut seen = Seen::load(&dir);
    assert!(!seen.is_opened(2026));
    seen.record(&dir, 2027).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{"opened":[2027]}"#
    );
}

#[test]
fn a_directory_in_place_of_the_seen_file_reads_as_nothing_and_fails_the_record() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    std::fs::create_dir_all(dir.join("wrapped.json")).unwrap();
    let mut seen = Seen::load(&dir);
    assert!(!seen.is_opened(2026));
    assert!(seen.record(&dir, 2026).is_err());
    // This run still counts the year opened, and the failed write left no
    // temp file behind.
    assert!(seen.is_opened(2026));
    assert_eq!(listing(&dir), ["wrapped.json"]);
}

/// A FIFO in place of the file never blocks the TUI thread's read.
#[cfg(unix)]
#[test]
fn a_fifo_in_place_of_the_seen_file_reads_as_nothing_without_blocking() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    let path = dir.join("wrapped.json");
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(Seen::load(&dir).is_opened(2026));
    });
    let opened = rx.recv_timeout(std::time::Duration::from_secs(10));
    if opened.is_err() {
        // Unblock a reader stuck in the open; nonblocking, so a reader that
        // already left never stalls this test while it holds the sandbox.
        use std::os::unix::fs::OpenOptionsExt as _;
        drop(
            std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path),
        );
    }
    assert_eq!(opened, Ok(false));
}

/// A seen file past the read cap reads as nothing opened.
#[test]
fn an_oversized_seen_file_reads_as_nothing_opened() {
    let home = HomeSandbox::new();
    let dir = clauth_dir(&home);
    let mut body = String::from(r#"{"opened":[2026"#);
    while body.len() <= 64 * 1024 {
        body.push_str(",2026");
    }
    body.push_str("]}");
    std::fs::write(dir.join("wrapped.json"), &body).unwrap();
    assert!(!Seen::load(&dir).is_opened(2026));

    // A whole document within the first 64 KiB, padded past it: the cap
    // refuses the file rather than reading its head.
    let padded = |len: usize| {
        let mut body = String::from(r#"{"opened":[2026]}"#);
        body.push_str(&" ".repeat(len - body.len()));
        body
    };
    std::fs::write(dir.join("wrapped.json"), padded(64 * 1024)).unwrap();
    assert!(Seen::load(&dir).is_opened(2026), "a file at the cap reads");
    std::fs::write(dir.join("wrapped.json"), padded(64 * 1024 + 1)).unwrap();
    assert!(!Seen::load(&dir).is_opened(2026), "one byte past the cap");
}

// ── no file IO ───────────────────────────────────────────────────────────────

/// No `HomeSandbox` is held: a recap that resolved a home path would panic in
/// `profile::home_dir`. Residual: another test holding a sandbox at the same
/// moment lends this one its home.
#[test]
fn building_a_recap_reads_no_home_path() {
    let table = table();
    let recap = Recap::build(&year_stats(), None, Some(&table), 2026, date("2026-12-20"));
    assert_eq!(recap.tokens, 126_202);
}

/// The code above `pub(crate) struct Seen` names none of the file APIs or
/// clauth paths below. Residual: a file API outside this list, recap code
/// placed after the seen store, and file IO inside a callee in another module
/// (`period_models`, `period_cost_backdated`, `first_rate_day`,
/// `merge_rate_peaks`).
#[test]
fn only_the_seen_store_touches_files() {
    let src = include_str!("../../src/tui/wrapped.rs");
    let (recap, seen) = src
        .split_once("pub(crate) struct Seen")
        .expect("the seen store's struct");
    // The scan finds the seen store's own file access where it lives.
    assert!(seen.contains("read_regular_capped(") && seen.contains("atomic_write_600("));
    for io in [
        "std::fs",
        "fs::",
        "File",
        "OpenOptions",
        "exists(",
        "metadata(",
        "include_",
        "read_json",
        "read_regular",
        "atomic_write",
        "clauth_dir",
        "home_dir",
        "::load(",
    ] {
        let hits: Vec<&str> = recap.lines().filter(|l| l.contains(io)).collect();
        assert_eq!(hits, Vec::<&str>::new(), "{io}");
    }
}

/// A back-dated day takes the first rate row's tiers as its OWN weekday and
/// hours select them, never the first row's weekday.
#[test]
fn a_back_dated_day_takes_the_first_rows_weekday_tier_on_its_own_weekday() {
    // The first row applies from 2026-08-23, a Sunday; its Mon-Fri 01:00-04:00
    // tier charges 3e-6 over the 1e-6 base. 2026-03-02 is a Monday.
    let peak = PriceEntry {
        constraint: Some(Constraint::Days {
            days: ["monday", "tuesday", "wednesday", "thursday", "friday"]
                .map(str::to_owned)
                .to_vec(),
            start: Some("01:00".to_owned()),
            end: Some("04:00".to_owned()),
        }),
        ..flat_entry(3e-6, 0.0, 0.0, 0.0)
    };
    let table = PriceTable::store_history_table(vec![(
        "deepseek",
        "w",
        vec![row_on(
            "2026-08-23",
            priced("w", vec![flat_entry(1e-6, 0.0, 0.0, 0.0), peak]),
        )],
    )]);
    let mut day = split("2026-03-02", "w", (2_000, 0, 0, 0));
    let mut hours = [HourTokens::default(); 24];
    hours[2].input = 1_000;
    hours[20].input = 1_000;
    day.hours = Some(hours);
    let stats = TokenStats {
        daily_models: vec![day],
        ..Default::default()
    };
    let recap = Recap::build(&stats, None, Some(&table), 2026, date("2026-12-20"));
    // 02:00 on a Monday takes the weekday tier (3e-6), 20:00 the base (1e-6).
    let year = recap.cost.expect("a table is loaded");
    assert!(close(year.usd, 0.004), "year cost {}", year.usd);
    assert_eq!(recap.backdated_from, Some(date("2026-08-23")));
}
