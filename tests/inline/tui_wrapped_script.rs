//! The story one year tells: which cards, every sentence word for word, and
//! the facts each scene is handed, for made-up years of every kind of user.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{NaiveDate, NaiveTime, Timelike as _};

use super::super::story::{
    Bill, Card, Day, Era, Eras, Fling, Hours, Persona, Poster, Sentence, Size, Streak,
};
use super::super::{DayRate, Family, ModelCost, Recap, SpeedRecap, YearCost};
use super::{
    clock, clock_meridiem, count_text, guesses, hour_text, mon_d, month_d, tell, tokens_text,
};
use crate::prompt_log::{
    AfterRun, BusiestEvening, FirstPrompt, FolderName, LatestNight, Run, Sources, Word,
    YearPrompts, year_prompts,
};
use crate::tokens::{DayModelTokens, TokenStats};

const PROTIP: &str = "protip: put \"cleanupPeriodDays\": 3650 in ~/.claude/settings.json, so the next one gets every token.";
const HARNESSES: &str = "more harnesses get full support in upcoming clauth versions.";
const SEE_YOU: &str = "to be compacted...";
const QUESTION: &str = "guess what all this would cost at api prices.";
const RIGHT: &str = "you know yourself.";
const WRONG: &str = "not even close. cute though.";
const UNGUESSED: &str = "no guess? fine. here it is:";
const FIGURED: &str = "so. we figured you out.";
const EARLY: &str = "it's early. come back next year and we'll know.";

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("a date")
}

fn time(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).expect("a time")
}

fn december() -> NaiveDate {
    date(2026, 12, 20)
}

/// The token ledger: `(day, model id, tokens)`.
fn ledger(rows: &[(&str, &str, u64)]) -> TokenStats {
    TokenStats {
        daily_models: rows
            .iter()
            .map(|(day, model, tokens)| DayModelTokens {
                date: (*day).to_owned(),
                model: (*model).to_owned(),
                in_out: *tokens,
                split: None,
                hours: None,
            })
            .collect(),
        ..Default::default()
    }
}

/// 2026's recap off `rows`, without prices or speed.
fn recap(rows: &[(&str, &str, u64)], today: NaiveDate) -> Recap {
    Recap::build(&ledger(rows), None, None, 2026, today)
}

/// The recap priced at `usd` in all, with these counts of what has no price.
fn priced(mut recap: Recap, usd: f64, unpriced: &[&str], unsplit_models: usize) -> Recap {
    for model in &mut recap.models {
        model.cost = Some(if unpriced.contains(&model.model.as_str()) {
            ModelCost::Unpriced
        } else {
            ModelCost::Priced {
                usd: 0.0,
                share: None,
                unsplit_days: false,
                unpriced_days: false,
            }
        });
    }
    recap.cost = Some(YearCost {
        usd,
        unpriced_models: unpriced.len(),
        unsplit_models,
        partly_priced_models: 0,
    });
    recap
}

/// Folder names as the prompts reader names them, read back off a made-up
/// log: the reader is the one place a folder name is made.
fn folders(names: &[&str]) -> Vec<FolderName> {
    let dir = tempfile::tempdir().expect("a temp dir");
    let log = dir.path().join("history.jsonl");
    let root = if cfg!(windows) { "C:\\srv\\" } else { "/srv/" };
    let lines: String = names
        .iter()
        .map(|name| {
            serde_json::json!({
                "display": "x",
                "timestamp": 1_780_000_000_000_i64,
                "project": format!("{root}{name}"),
                "sessionId": "s",
            })
            .to_string()
                + "\n"
        })
        .collect();
    std::fs::write(&log, lines).expect("the log");
    let sources = Sources {
        claude_log: &log,
        codex_logs: &[],
        home: dir.path(),
    };
    let year = year_prompts(&sources, 2026, &chrono::Utc, december());
    names
        .iter()
        .map(|name| {
            year.folders
                .iter()
                .find(|(folder, _)| folder.as_str() == *name)
                .expect("the folder read back")
                .0
                .clone()
        })
        .collect()
}

fn folder(name: &str) -> FolderName {
    folders(&[name]).remove(0)
}

/// The home folder's name, as the reader names it.
fn home_folder() -> FolderName {
    let dir = tempfile::tempdir().expect("a temp dir");
    let log = dir.path().join("history.jsonl");
    let line = serde_json::json!({
        "display": "x",
        "timestamp": 1_780_000_000_000_i64,
        "project": dir.path().to_string_lossy(),
        "sessionId": "s",
    });
    std::fs::write(&log, format!("{line}\n")).expect("the log");
    let sources = Sources {
        claude_log: &log,
        codex_logs: &[],
        home: dir.path(),
    };
    let year = year_prompts(&sources, 2026, &chrono::Utc, december());
    year.folders.into_iter().next().expect("the home folder").0
}

/// A year that has read no prompt.
fn no_prompts() -> YearPrompts {
    YearPrompts {
        total: 0,
        by_hour: [0; 24],
        by_day: BTreeMap::new(),
        longest_run: None,
        busiest_evening: None,
        latest_night: None,
        first: None,
        logs_start_earlier: true,
        shares: None,
        median_gap: None,
        words: Word::ALL.map(|word| (word, 0)),
        folders: Vec::new(),
        unreadable: Vec::new(),
    }
}

fn hours(pairs: &[(usize, u64)]) -> [u64; 24] {
    let mut hours = [0; 24];
    for (hour, typed) in pairs {
        hours[*hour] = *typed;
    }
    hours
}

/// `total` prompts over `days` days in a row from `from`, the earlier days
/// taking one more where they do not divide evenly.
fn spread(from: NaiveDate, days: u64, total: u64) -> BTreeMap<NaiveDate, u64> {
    from.iter_days()
        .take(days as usize)
        .enumerate()
        .map(|(nth, day)| {
            let extra = u64::from((nth as u64) < total % days);
            (day, total / days + extra)
        })
        .collect()
}

fn words(said: &[(Word, u64)]) -> [(Word, u64); 5] {
    Word::ALL.map(|word| {
        let count = said.iter().find(|(w, _)| *w == word).map_or(0, |(_, n)| *n);
        (word, count)
    })
}

fn run(days: u64, first: NaiveDate, then: AfterRun) -> Run {
    Run {
        days,
        first,
        last: first + chrono::Days::new(days - 1),
        then,
    }
}

fn first(on: NaiveDate, at: NaiveTime, folder: Option<FolderName>) -> FirstPrompt {
    FirstPrompt {
        date: on,
        time: at,
        folder,
    }
}

fn evening(
    on: NaiveDate,
    prompts: u64,
    (from, to): (NaiveTime, NaiveTime),
    folder: Option<FolderName>,
) -> BusiestEvening {
    BusiestEvening {
        date: on,
        prompts,
        first: from,
        last: to,
        by_hour: vec![(from.hour(), prompts)],
        folder,
    }
}

/// What a sentence reads as, folder names hidden or not.
fn text(sentence: &Sentence, hide: bool) -> String {
    sentence
        .words(hide)
        .iter()
        .map(|word| " ".repeat(word.gap) + &word.text())
        .collect()
}

fn kind_of(card: &Card) -> &'static str {
    match card {
        Card::Opening(_) => "opening",
        Card::Size(_) => "size",
        Card::Hours(_) => "hours",
        Card::Streak(_) => "streak",
        Card::Day(_) => "day",
        Card::Eras(_) => "eras",
        Card::Bill(_) => "bill",
        Card::Kind(_) => "type",
        Card::Poster(_) => "poster",
        Card::Goodbye(_) => "goodbye",
    }
}

/// Every text a card holds, in order: its sentences, its small lines, then
/// what the bill's reveal says and what the type card deals.
fn texts(card: &Card, hide: bool) -> Vec<String> {
    let mut said: Vec<String> = card
        .sentences()
        .iter()
        .chain(card.small())
        .map(|sentence| text(sentence, hide))
        .collect();
    match card {
        Card::Bill(bill) => said.extend(
            [&bill.right_said, &bill.wrong_said, &bill.unguessed_said]
                .into_iter()
                .map(|sentence| text(sentence, hide)),
        ),
        Card::Kind(kind) => {
            if let Some(verdict) = &kind.verdict {
                said.push(verdict.persona.name().to_owned());
                said.push(text(&verdict.traits, hide));
                said.extend(verdict.facts.iter().map(|fact| text(fact, hide)));
            }
        }
        _ => {}
    }
    said
}

fn story(cards: &[Card]) -> Vec<(&'static str, Vec<String>)> {
    cards
        .iter()
        .map(|card| (kind_of(card), texts(card, false)))
        .collect()
}

/// A made-up year and the story it must tell.
struct Year {
    name: &'static str,
    recap: Recap,
    prompts: Option<YearPrompts>,
    protip: bool,
    today: NaiveDate,
    story: Vec<(&'static str, Vec<&'static str>)>,
}

impl Year {
    fn tell(&self) -> Vec<Card> {
        tell(&self.recap, self.prompts.as_ref(), self.protip, self.today)
    }
}

// ── the made-up years ───────────────────────────────────────────────────────

/// Every card shows: three eras and a fling, a bill, the night shift.
fn every_card() -> Year {
    let mut recap = recap(
        &[
            ("2026-01-03", "claude-opus-4-5", 30_000_000),
            ("2026-01-03", "glm-4.7", 1_000_000),
            ("2026-01-10", "claude-opus-5-5", 100_000_000),
            ("2026-02-10", "claude-opus-5-5", 100_000_000),
            ("2026-03-10", "claude-opus-5-5", 100_000_000),
            ("2026-04-10", "deepseek-v4-pro", 100_000_000),
            ("2026-05-09", "claude-haiku-4-5-20251001", 20_000_000),
            ("2026-05-10", "deepseek-v4-pro", 100_000_000),
            ("2026-06-10", "deepseek-v4-pro", 100_000_000),
            ("2026-06-11", "glm-4.7", 9_000_000),
            ("2026-07-10", "deepseek-v4-pro", 100_000_000),
            ("2026-08-10", "claude-opus-5-5", 200_000_000),
            ("2026-09-10", "claude-opus-5-5", 200_000_000),
            ("2026-10-10", "claude-opus-5-5", 200_000_000),
            ("2026-11-10", "claude-opus-5-5", 100_000_000),
            ("2026-12-10", "claude-opus-5-5", 80_000_000),
        ],
        december(),
    );
    recap.speed = Some(SpeedRecap {
        since: date(2026, 1, 3),
        peak: Some(DayRate {
            date: date(2026, 9, 2),
            rate: 517.4,
        }),
        models: Vec::new(),
        days: Vec::new(),
    });
    let recap = priced(recap, 1_790.42, &[], 0);
    let names = folders(&["dotfiles", "tinyrender", "homelab", "notes"]);
    let mut by_hour = hours(&[
        (22, 600),
        (23, 700),
        (0, 800),
        (1, 500),
        (2, 362),
        (3, 1_000),
        (5, 100),
        (6, 100),
        (7, 100),
        (8, 100),
        (21, 412),
    ]);
    by_hour[9..=20].fill(370);
    let prompts = YearPrompts {
        total: 9_214,
        by_hour,
        by_day: spread(date(2026, 7, 1), 41, 9_214),
        longest_run: Some(run(41, date(2026, 7, 1), AfterRun::Silence { days: 6 })),
        busiest_evening: Some(evening(
            date(2026, 8, 13),
            187,
            (time(10, 4), time(2, 31)),
            Some(names[1].clone()),
        )),
        latest_night: Some(LatestNight {
            evening: date(2026, 11, 8),
            time: time(4, 47),
        }),
        first: Some(first(date(2026, 1, 3), time(1, 12), Some(names[0].clone()))),
        logs_start_earlier: true,
        median_gap: Some(Duration::from_secs(90)),
        words: words(&[(Word::Please, 3), (Word::Continue, 214)]),
        folders: vec![
            (names[1].clone(), 3_000),
            (names[0].clone(), 2_000),
            (names[2].clone(), 1_000),
            (names[3].clone(), 500),
        ],
        ..no_prompts()
    };
    Year {
        name: "every card",
        recap,
        prompts: Some(prompts),
        protip: true,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on jan 3, at 1:12 in the morning.",
                    "you, opus 4.5, and a folder called dotfiles.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 1.54B tokens.",
                    "that's the lord of the rings, about 2,402 times.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are asleep at 3am.",
                    "you typed 1,000 prompts.",
                    "up latest on nov 8: still going at 4:47am",
                ],
            ),
            (
                "streak",
                vec!["41 days in a row.", "then 6 days of silence. good."],
            ),
            (
                "day",
                vec![
                    "then there was august 13.",
                    "187 prompts, 10:04am to 2:31am. what happened?",
                    "it was tinyrender, wasn't it",
                ],
            ),
            (
                "eras",
                vec![
                    "you were an opus person. then deepseek moved in. then opus came back.",
                    "haiku 4.5 got one day, may 9. it still talks about you.",
                ],
            ),
            ("bill", vec![QUESTION, RIGHT, WRONG, UNGUESSED]),
            (
                "type",
                vec![
                    FIGURED,
                    "THE NIGHT SHIFT",
                    "sleeps later, loyal, almost never says please",
                    "43% of prompts after sunset",
                    "catchphrase: continue, 214 times",
                    "said please 3 times in 9,214 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, PROTIP, HARNESSES]),
        ],
    }
}

/// A quiet year: a handful of prompts, under one book, under $1.
fn quiet() -> Year {
    let recap = recap(
        &[
            ("2026-03-14", "claude-sonnet-4-6", 200_000),
            ("2026-03-20", "claude-opus-4-5", 20_000),
            ("2026-04-02", "claude-sonnet-4-6", 60_000),
            ("2026-04-05", "claude-opus-4-5", 20_000),
        ],
        december(),
    );
    let recap = priced(recap, 0.42, &[], 0);
    let prompts = YearPrompts {
        total: 12,
        by_hour: hours(&[(20, 12)]),
        by_day: spread(date(2026, 3, 14), 5, 12),
        longest_run: Some(run(2, date(2026, 3, 14), AfterRun::Silence { days: 3 })),
        busiest_evening: Some(evening(
            date(2026, 3, 14),
            4,
            (time(20, 5), time(20, 50)),
            None,
        )),
        first: Some(first(date(2026, 3, 14), time(20, 5), Some(folder("notes")))),
        logs_start_earlier: false,
        ..no_prompts()
    };
    Year {
        name: "quiet",
        recap,
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "the first thing i remember is mar 14, 8:05 in the evening.",
                    "you, sonnet 4.6, and a folder called notes.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 300k tokens.",
                    "that's 750 pages of reading together.",
                ],
            ),
            (
                "streak",
                vec!["5 days this year. you came when it mattered."],
            ),
            (
                "eras",
                vec!["month after month, sonnet 4.6 on top. that's commitment."],
            ),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// Only codex: prompts, no tokens, no folder, the weekender on its equal case.
fn codex_only() -> Year {
    let mut by_hour = hours(&[(14, 30), (18, 10)]);
    for hour in [9, 10, 11, 12, 13, 15, 16, 17] {
        by_hour[hour] = 10;
    }
    // Feb 7 and 8 are a Saturday and a Sunday: 54 of 120 is 45 %.
    let by_day = BTreeMap::from([
        (date(2026, 2, 7), 27),
        (date(2026, 2, 8), 27),
        (date(2026, 2, 9), 14),
        (date(2026, 2, 10), 13),
        (date(2026, 2, 11), 13),
        (date(2026, 2, 12), 13),
        (date(2026, 2, 13), 13),
    ]);
    let prompts = YearPrompts {
        total: 120,
        by_hour,
        by_day,
        longest_run: Some(run(3, date(2026, 12, 18), AfterRun::StillRunning)),
        busiest_evening: Some(evening(
            date(2026, 12, 1),
            10,
            (time(9, 0), time(9, 58)),
            None,
        )),
        first: Some(first(date(2026, 2, 2), time(10, 4), None)),
        median_gap: Some(Duration::from_secs(600)),
        ..no_prompts()
    };
    Year {
        name: "codex only",
        recap: recap(&[], december()),
        prompts: Some(prompts),
        protip: true,
        today: december(),
        story: vec![
            (
                "opening",
                vec!["it started on feb 2, at 10:04 in the morning."],
            ),
            (
                "hours",
                vec![
                    "most people are in a meeting at 2pm.",
                    "you typed 30 prompts.",
                ],
            ),
            ("streak", vec!["3 days in a row.", "and it's still going."]),
            (
                "day",
                vec![
                    "then there was december 1.",
                    "10 prompts, 9:00am to 9:58am. what happened?",
                ],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE WEEKENDER",
                    "saves us for the weekend, never says please",
                    "45% of prompts on weekends",
                    "said please 0 times in 120 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, PROTIP, HARNESSES]),
        ],
    }
}

/// Tokens and no prompt at all.
fn tokens_only() -> Year {
    let recap = recap(
        &[
            ("2026-06-10", "glm-4.7", 2_000_000),
            ("2026-07-10", "glm-4.7", 1_100_000),
        ],
        december(),
    );
    Year {
        name: "tokens only",
        recap: priced(recap, 2.40, &[], 0),
        prompts: None,
        protip: false,
        today: december(),
        story: vec![
            (
                "size",
                vec![
                    "you fed us 3.1M tokens.",
                    "that's the lord of the rings, about 5 times.",
                ],
            ),
            (
                "eras",
                vec!["one model, all year: glm 4.7. that's commitment."],
            ),
            ("bill", vec![QUESTION, RIGHT, WRONG, UNGUESSED]),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// No Claude tokens: seven models of five families, the collector on its
/// 1 % equal case, a guest fling, a model without a price.
fn no_claude() -> Year {
    let mut rows: Vec<(&str, &str, u64)> = vec![
        ("2026-01-15", "deepseek-v4-pro", 1_000_000),
        ("2026-02-01", "kimi-k2-thinking", 100_000),
        ("2026-02-15", "deepseek-v4-pro", 1_000_000),
        ("2026-03-01", "gpt-5.5", 500_000),
        ("2026-03-15", "deepseek-v4-pro", 1_000_000),
        ("2026-04-01", "gpt-5.5", 300_000),
        ("2026-04-15", "deepseek-v4-pro", 1_000_000),
        ("2026-05-15", "deepseek-v4-pro", 1_950_000),
        ("2026-05-20", "deepseek-v4-flash", 100_000),
        ("2026-07-20", "qwen3.6-plus", 50_000),
        ("2026-09-01", "kimi-k2-thinking", 100_000),
        ("2026-10-20", "qwen3.6-plus", 50_000),
        ("2026-11-11", "gemini-3-pro", 50_000),
    ];
    let qwen = [
        "2026-06-15",
        "2026-07-15",
        "2026-08-15",
        "2026-09-15",
        "2026-10-15",
        "2026-11-15",
        "2026-12-15",
    ];
    rows.extend(qwen.map(|day| (day, "qwen/qwen3.6-27b:free", 400_000)));
    let recap = priced(recap(&rows, december()), 37.40, &["kimi-k2-thinking"], 0);
    let mut by_hour = hours(&[(7, 100)]);
    by_hour[10..=19].fill(50);
    // Jan 5 2026 is a Monday: thirty weekdays, no weekend.
    let by_day: BTreeMap<NaiveDate, u64> = (0..6)
        .flat_map(|week| {
            (0..5).map(move |day| date(2026, 1, 5) + chrono::Days::new(week * 7 + day))
        })
        .map(|day| (day, 20))
        .collect();
    let prompts = YearPrompts {
        total: 600,
        by_hour,
        by_day,
        longest_run: Some(run(5, date(2026, 1, 5), AfterRun::Silence { days: 2 })),
        busiest_evening: Some(evening(
            date(2026, 10, 5),
            12,
            (time(7, 2), time(18, 45)),
            None,
        )),
        first: Some(first(
            date(2026, 1, 15),
            time(7, 30),
            Some(folder("garden")),
        )),
        median_gap: Some(Duration::from_secs(300)),
        words: words(&[(Word::Please, 30), (Word::Thanks, 40)]),
        ..no_prompts()
    };
    Year {
        name: "no claude",
        recap,
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on jan 15, at 7:30 in the morning.",
                    "you, deepseek v4 pro, and a folder called garden.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 10M tokens.",
                    "that's the lord of the rings, about 16 times.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are still in bed at 7am.",
                    "you typed 100 prompts.",
                ],
            ),
            (
                "streak",
                vec!["5 days in a row.", "then 2 days of silence. good."],
            ),
            (
                "day",
                vec![
                    "then there was october 5.",
                    "12 prompts, 7:02am to 6:45pm. what happened?",
                ],
            ),
            (
                "eras",
                vec![
                    "you were a deepseek person. then qwen moved in.",
                    "gemini 3 pro got one day, nov 11. it still talks about you.",
                ],
            ),
            (
                "bill",
                vec![
                    QUESTION,
                    "at least... 1 of us doesn't have a price",
                    RIGHT,
                    WRONG,
                    UNGUESSED,
                ],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE COLLECTOR",
                    "has met all of us, brings friends, says please",
                    "7 models this year",
                    "catchphrase: thanks, 40 times",
                    "said please 30 times in 600 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// One model all year: the loyalist, a bill whose only gaps are days.
fn single_model() -> Year {
    let rows: Vec<(String, u64)> = (1..=12)
        .map(|month| (format!("2026-{month:02}-01"), 60_000))
        .collect();
    let rows: Vec<(&str, &str, u64)> = rows
        .iter()
        .map(|(day, tokens)| (day.as_str(), "claude-opus-5-5", *tokens))
        .collect();
    let recap = priced(recap(&rows, december()), 120.0, &[], 1);
    let mut by_hour = hours(&[(10, 60)]);
    by_hour[11..=16].fill(40);
    let prompts = YearPrompts {
        total: 300,
        by_hour,
        // Jun 1 2026 is a Monday: two working weeks.
        by_day: [1, 2, 3, 4, 5, 8, 9, 10, 11, 12]
            .into_iter()
            .map(|day| (date(2026, 6, day), 30))
            .collect(),
        longest_run: Some(run(10, date(2026, 6, 1), AfterRun::Silence { days: 30 })),
        busiest_evening: Some(evening(
            date(2026, 6, 2),
            9,
            (time(10, 0), time(16, 0)),
            None,
        )),
        first: Some(first(date(2026, 6, 1), time(10, 30), None)),
        median_gap: Some(Duration::from_secs(200)),
        words: words(&[(Word::Wtf, 2)]),
        ..no_prompts()
    };
    Year {
        name: "single model",
        recap,
        prompts: Some(prompts),
        protip: true,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on jun 1, at 10:30 in the morning.",
                    "you and opus 5.5.",
                ],
            ),
            (
                "size",
                vec![
                    "you fed us 720k tokens.",
                    "that's the lord of the rings, about once.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are on their first coffee at 10am.",
                    "you typed 60 prompts.",
                ],
            ),
            (
                "streak",
                vec!["10 days in a row.", "then 30 days of silence. good."],
            ),
            (
                "eras",
                vec!["one model, all year: opus 5.5. that's commitment."],
            ),
            (
                "bill",
                vec![
                    QUESTION,
                    "at least... some days don't have a price",
                    RIGHT,
                    WRONG,
                    UNGUESSED,
                ],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE LOYALIST",
                    "picked a favorite, loyal, never says please",
                    "100% of your tokens on opus 5.5",
                    "catchphrase: wtf, 2 times",
                    "said please 0 times in 300 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, PROTIP, HARNESSES]),
        ],
    }
}

/// The tokens and prompts of [`seen_in_january`], as told on `today`.
fn january_year(today: NaiveDate) -> (Recap, YearPrompts) {
    let recap = recap(
        &[
            ("2026-01-10", "claude-opus-5-5", 200_000),
            ("2026-02-10", "claude-opus-5-5", 200_000),
            ("2026-03-10", "claude-sonnet-4-6", 300_000),
            ("2026-04-10", "claude-opus-5-5", 100_000),
            ("2026-05-10", "glm-4.7", 200_000),
        ],
        today,
    );
    let mut by_hour = hours(&[(19, 40)]);
    by_hour[10..=17].fill(20);
    // Jan 5 2026 is a Monday: forty weekdays.
    let by_day: BTreeMap<NaiveDate, u64> = (0..8)
        .flat_map(|week| {
            (0..5).map(move |day| date(2026, 1, 5) + chrono::Days::new(week * 7 + day))
        })
        .map(|day| (day, 5))
        .collect();
    let prompts = YearPrompts {
        total: 200,
        by_hour,
        by_day,
        longest_run: Some(run(12, date(2026, 12, 20), AfterRun::IntoNextYear)),
        busiest_evening: Some(evening(
            date(2026, 6, 3),
            30,
            (time(12, 0), time(0, 30)),
            Some(folder("dotfiles")),
        )),
        first: Some(first(
            date(2026, 1, 2),
            time(21, 15),
            Some(folder("dotfiles")),
        )),
        logs_start_earlier: false,
        median_gap: Some(Duration::from_secs(120)),
        words: words(&[(Word::Please, 2)]),
        ..no_prompts()
    };
    (recap, prompts)
}

/// Opened in January: no `this year` anywhere, and a run into the new year.
fn seen_in_january() -> Year {
    let today = date(2027, 1, 5);
    let (recap, prompts) = january_year(today);
    Year {
        name: "seen in january",
        recap,
        prompts: Some(prompts),
        protip: false,
        today,
        story: vec![
            (
                "opening",
                vec![
                    "the first thing i remember is jan 2, 9:15 in the evening.",
                    "you and a folder called dotfiles.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 1M tokens.",
                    "that's the lord of the rings, about 2 times.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are done for the day at 7pm.",
                    "you typed 40 prompts.",
                ],
            ),
            (
                "streak",
                vec!["12 days in a row.", "and it ran right into 2027."],
            ),
            (
                "day",
                vec![
                    "then there was june 3.",
                    "30 prompts, 12:00pm to 12:30am. what happened?",
                    "it was dotfiles, wasn't it",
                ],
            ),
            ("eras", vec!["3 of us took turns in 2026."]),
            (
                "type",
                vec![
                    FIGURED,
                    "THE REGULAR",
                    "always comes back",
                    "40 days in 2026",
                    "catchphrase: please, 2 times",
                    "said please 2 times in 200 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// A one-prompt year, opened in January.
fn quiet_in_january() -> Year {
    let prompts = YearPrompts {
        total: 1,
        by_hour: hours(&[(23, 1)]),
        by_day: BTreeMap::from([(date(2026, 12, 30), 1)]),
        longest_run: Some(run(1, date(2026, 12, 30), AfterRun::Silence { days: 4 })),
        busiest_evening: Some(evening(
            date(2026, 12, 30),
            1,
            (time(23, 59), time(23, 59)),
            None,
        )),
        first: Some(first(date(2026, 12, 30), time(23, 59), None)),
        words: words(&[(Word::Please, 1)]),
        ..no_prompts()
    };
    let today = date(2027, 1, 3);
    Year {
        name: "quiet in january",
        recap: recap(&[], today),
        prompts: Some(prompts),
        protip: true,
        today,
        story: vec![
            (
                "opening",
                vec!["it started on dec 30, at 11:59 in the evening."],
            ),
            ("streak", vec!["1 day in 2026. you came when it mattered."]),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, PROTIP, HARNESSES]),
        ],
    }
}

/// The counts of one real year, as measured off its logs: 20,511
/// prompts, the marathoner.
fn checked_counts() -> Year {
    let mut rows: Vec<(String, u64)> = vec![("2026-04-26".to_owned(), 1_000_000)];
    rows.extend((5..=12).map(|month| (format!("2026-{month:02}-15"), 287_375_000)));
    let rows: Vec<(&str, &str, u64)> = rows
        .iter()
        .map(|(day, tokens)| (day.as_str(), "claude-opus-4-5", *tokens))
        .collect();
    let mut by_hour = hours(&[
        (22, 1_470),
        (23, 1_300),
        (0, 900),
        (1, 500),
        (2, 233),
        (3, 100),
        (4, 30),
        (5, 200),
        (6, 200),
        (7, 200),
        (8, 200),
        (21, 1_174),
    ]);
    by_hour[9..=20].fill(1_167);
    let prompts = YearPrompts {
        total: 20_511,
        by_hour,
        by_day: spread(date(2026, 4, 26), 250, 20_511),
        longest_run: Some(run(94, date(2026, 7, 1), AfterRun::Silence { days: 1 })),
        busiest_evening: Some(evening(
            date(2026, 10, 27),
            261,
            (time(7, 41), time(1, 48)),
            None,
        )),
        latest_night: Some(LatestNight {
            evening: date(2026, 10, 30),
            time: time(4, 59),
        }),
        first: Some(first(date(2026, 4, 26), time(12, 19), None)),
        logs_start_earlier: false,
        median_gap: Some(Duration::from_secs(95)),
        words: words(&[(Word::Continue, 526), (Word::Please, 178)]),
        ..no_prompts()
    };
    Year {
        name: "checked against the counts",
        recap: recap(&rows, december()),
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "the first thing i remember is apr 26, 12:19 in the afternoon.",
                    "you and opus 4.5.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 2.3B tokens.",
                    "that's the lord of the rings, about 3,588 times.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are getting sleepy at 10pm.",
                    "you typed 1,470 prompts.",
                    "up latest on oct 30: still going at 4:59am",
                ],
            ),
            (
                "streak",
                vec!["94 days in a row.", "then exactly one day off."],
            ),
            (
                "day",
                vec![
                    "then there was october 27.",
                    "261 prompts, 7:41am to 1:48am. what happened?",
                ],
            ),
            (
                "eras",
                vec!["one model, all year: opus 4.5. that's commitment."],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE MARATHONER",
                    "in it for the long run, loyal, almost never says please",
                    "94 days in a row",
                    "catchphrase: continue, 526 times",
                    "said please 178 times in 20,511 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// The early bird on its equal case, with one please.
fn early_bird() -> Year {
    let mut by_hour = hours(&[(6, 20)]);
    by_hour[9..=20].fill(5);
    let prompts = YearPrompts {
        total: 80,
        by_hour,
        by_day: spread(date(2026, 5, 4), 5, 80),
        longest_run: Some(run(4, date(2026, 5, 4), AfterRun::Silence { days: 1 })),
        busiest_evening: Some(evening(date(2026, 5, 4), 8, (time(6, 0), time(9, 0)), None)),
        first: Some(first(date(2026, 5, 4), time(6, 0), Some(folder("garden")))),
        median_gap: Some(Duration::from_secs(300)),
        words: words(&[(Word::Please, 1)]),
        ..no_prompts()
    };
    Year {
        name: "early bird",
        recap: recap(&[], december()),
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on may 4, at 6:00 in the morning.",
                    "you and a folder called garden.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are still in bed at 6am.",
                    "you typed 20 prompts.",
                ],
            ),
            (
                "streak",
                vec!["4 days in a row.", "then exactly one day off."],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE EARLY BIRD",
                    "up before the coffee",
                    "25% of prompts before 9am",
                    "catchphrase: please, 1 time",
                    "said please 1 time in 80 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// The speedrunner, two models tied on the first day, one month of tokens.
fn speedrunner() -> Year {
    let recap = recap(
        &[
            ("2026-07-07", "gpt-5.5", 350_000),
            ("2026-07-07", "gpt-5.4", 350_000),
        ],
        december(),
    );
    let prompts = YearPrompts {
        total: 60,
        by_hour: hours(&[(13, 10), (14, 10), (15, 30), (16, 10)]),
        by_day: spread(date(2026, 7, 7), 3, 60),
        longest_run: Some(run(2, date(2026, 7, 7), AfterRun::Silence { days: 9 })),
        busiest_evening: Some(evening(
            date(2026, 7, 7),
            9,
            (time(13, 0), time(16, 0)),
            None,
        )),
        first: Some(first(date(2026, 7, 7), time(15, 0), None)),
        median_gap: Some(Duration::from_secs(59)),
        ..no_prompts()
    };
    Year {
        name: "speedrunner",
        recap,
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on jul 7, at 3:00 in the afternoon.",
                    "you and gpt 5.4.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 700k tokens.",
                    "that's the lord of the rings, about once.",
                ],
            ),
            (
                "hours",
                vec![
                    "most people are in a meeting at 3pm.",
                    "you typed 30 prompts.",
                ],
            ),
            (
                "streak",
                vec!["3 days this year. you came when it mattered."],
            ),
            (
                "type",
                vec![
                    FIGURED,
                    "THE SPEEDRUNNER",
                    "replies before we're done, never says please",
                    "59 seconds between prompts",
                    "said please 0 times in 60 prompts",
                ],
            ),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// Three eras with months between them that hold no tokens.
fn three_eras() -> Year {
    let recap = recap(
        &[
            ("2026-01-05", "claude-opus-5-5", 400_000),
            ("2026-03-05", "claude-sonnet-4-6", 300_000),
            ("2026-05-05", "glm-4.7", 100_000),
        ],
        december(),
    );
    Year {
        name: "three eras",
        recap: priced(recap, 5.02, &[], 0),
        prompts: None,
        protip: false,
        today: december(),
        story: vec![
            (
                "size",
                vec![
                    "you fed us 800k tokens.",
                    "that's the lord of the rings, about once.",
                ],
            ),
            (
                "eras",
                vec!["you were an opus person. then sonnet moved in. then glm did."],
            ),
            ("bill", vec![QUESTION, RIGHT, WRONG, UNGUESSED]),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// Five era runs: the house keeps the four longest, and the line says so.
fn five_eras() -> Year {
    let recap = recap(
        &[
            ("2026-01-05", "claude-opus-5-5", 10_000_000),
            ("2026-03-05", "deepseek-v4-pro", 10_000_000),
            ("2026-05-05", "claude-sonnet-4-6", 10_000_000),
            ("2026-07-05", "glm-4.7", 10_000_000),
            ("2026-09-05", "gpt-5.5", 10_000_000),
        ],
        december(),
    );
    Year {
        name: "five eras",
        recap: priced(recap, 5.02, &[], 0),
        prompts: None,
        protip: false,
        today: december(),
        story: vec![
            (
                "size",
                vec![
                    "you fed us 50M tokens.",
                    "that's the lord of the rings, about 78 times.",
                ],
            ),
            (
                "eras",
                vec!["5 of us took turns this year. these 4 stayed longest."],
            ),
            ("bill", vec![QUESTION, RIGHT, WRONG, UNGUESSED]),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

/// A year whose prompts all sit in the home folder itself.
fn home_year() -> Year {
    let home = home_folder();
    let recap = recap(
        &[
            ("2026-01-03", "claude-opus-5-5", 500_000),
            ("2026-02-03", "claude-opus-5-5", 500_000),
        ],
        december(),
    );
    let prompts = YearPrompts {
        total: 20,
        by_hour: hours(&[(14, 20)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 20)]),
        busiest_evening: Some(evening(
            date(2026, 3, 1),
            20,
            (time(14, 0), time(15, 0)),
            Some(home.clone()),
        )),
        first: Some(first(date(2026, 1, 3), time(14, 0), Some(home.clone()))),
        folders: vec![(home, 20)],
        ..no_prompts()
    };
    Year {
        name: "home folder",
        recap,
        prompts: Some(prompts),
        protip: false,
        today: december(),
        story: vec![
            (
                "opening",
                vec![
                    "it started on jan 3, at 2:00 in the afternoon.",
                    "you, opus 5.5, and your home folder.",
                ],
            ),
            (
                "size",
                vec![
                    "since then, you fed us 1M tokens.",
                    "that's the lord of the rings, about 2 times.",
                ],
            ),
            (
                "streak",
                vec!["1 day this year. you came when it mattered."],
            ),
            (
                "day",
                vec![
                    "then there was march 1.",
                    "20 prompts, 2:00pm to 3:00pm. what happened?",
                    "it was your home folder, wasn't it",
                ],
            ),
            (
                "eras",
                vec!["one model, all year: opus 5.5. that's commitment."],
            ),
            ("type", vec![EARLY]),
            ("poster", vec!["2026, in context."]),
            ("goodbye", vec![SEE_YOU, HARNESSES]),
        ],
    }
}

fn years() -> Vec<Year> {
    vec![
        every_card(),
        quiet(),
        codex_only(),
        tokens_only(),
        no_claude(),
        single_model(),
        seen_in_january(),
        quiet_in_january(),
        checked_counts(),
        early_bird(),
        speedrunner(),
        three_eras(),
        five_eras(),
        home_year(),
    ]
}

// ── which cards, in which order, saying what ───────────────────────────────

#[test]
fn every_made_up_year_tells_its_cards_in_order_word_for_word() {
    for year in years() {
        let want: Vec<(&str, Vec<String>)> = year
            .story
            .iter()
            .map(|(kind, lines)| (*kind, lines.iter().map(|line| (*line).to_owned()).collect()))
            .collect();
        assert_eq!(story(&year.tell()), want, "the {} year", year.name);
    }
}

/// Every line the story words, each variant on its own, and how to know it
/// in a told card's texts.
/// Whether a told card, by its kind and its texts, shows one variant.
type Shows = fn(&str, &[String]) -> bool;

fn variants() -> Vec<(&'static str, Shows)> {
    fn any(texts: &[String], keep: impl Fn(&str) -> bool) -> bool {
        texts.iter().any(|text| keep(text))
    }
    vec![
        ("opening: it started on", |k, t| {
            k == "opening"
                && any(t, |s| {
                    s.starts_with("it started on ") && s.contains(", at ")
                })
        }),
        ("opening: the first thing i remember", |k, t| {
            k == "opening" && any(t, |s| s.starts_with("the first thing i remember is "))
        }),
        ("opening: model and folder", |k, t| {
            k == "opening"
                && any(t, |s| {
                    s.starts_with("you, ") && s.contains(", and a folder called ")
                })
        }),
        ("opening: model alone", |k, t| {
            k == "opening" && any(t, |s| s.starts_with("you and ") && !s.contains("folder"))
        }),
        ("opening: folder alone", |k, t| {
            k == "opening" && any(t, |s| s.starts_with("you and a folder called "))
        }),
        ("opening: home folder", |k, t| {
            k == "opening" && any(t, |s| s.contains("your home folder."))
        }),
        ("opening: first sentence alone", |k, t| {
            k == "opening" && t.len() == 1
        }),
        ("size: since then", |k, t| {
            k == "size"
                && any(t, |s| {
                    s.starts_with("since then, you fed us ") && s.ends_with(" tokens.")
                })
        }),
        ("size: no opening", |k, t| {
            k == "size" && any(t, |s| s.starts_with("you fed us "))
        }),
        ("size: times", |k, t| {
            k == "size"
                && any(t, |s| {
                    s.starts_with("that's the lord of the rings, about ") && s.ends_with(" times.")
                })
        }),
        ("size: once", |k, t| {
            k == "size" && any(t, |s| s == "that's the lord of the rings, about once.")
        }),
        ("size: pages", |k, t| {
            k == "size"
                && any(t, |s| {
                    s.starts_with("that's ") && s.ends_with(" pages of reading together.")
                })
        }),
        ("hours: asleep", |_, t| {
            any(t, |s| s.starts_with("most people are asleep at "))
        }),
        ("hours: still in bed", |_, t| {
            any(t, |s| s.starts_with("most people are still in bed at "))
        }),
        ("hours: first coffee", |_, t| {
            any(t, |s| {
                s.starts_with("most people are on their first coffee at ")
            })
        }),
        ("hours: in a meeting", |_, t| {
            any(t, |s| s.starts_with("most people are in a meeting at "))
        }),
        ("hours: done for the day", |_, t| {
            any(t, |s| s.starts_with("most people are done for the day at "))
        }),
        ("hours: getting sleepy", |_, t| {
            any(t, |s| s.starts_with("most people are getting sleepy at "))
        }),
        ("hours: you typed", |_, t| {
            any(t, |s| {
                s.starts_with("you typed ") && s.ends_with(" prompts.")
            })
        }),
        ("hours: latest night", |_, t| {
            any(t, |s| {
                s.starts_with("up latest on ") && s.contains(": still going at ")
            })
        }),
        ("streak: in a row", |k, t| {
            k == "streak" && any(t, |s| s.ends_with(" days in a row."))
        }),
        ("streak: silence", |_, t| {
            any(t, |s| {
                s.starts_with("then ") && s.ends_with(" days of silence. good.")
            })
        }),
        ("streak: one day off", |_, t| {
            any(t, |s| s == "then exactly one day off.")
        }),
        ("streak: still going", |_, t| {
            any(t, |s| s == "and it's still going.")
        }),
        ("streak: into the next year", |_, t| {
            any(t, |s| s.starts_with("and it ran right into "))
        }),
        ("streak: quiet", |_, t| {
            any(t, |s| s.ends_with(". you came when it mattered."))
        }),
        ("day: then there was", |_, t| {
            any(t, |s| s.starts_with("then there was "))
        }),
        ("day: what happened", |_, t| {
            any(t, |s| s.ends_with(". what happened?"))
        }),
        ("day: the folder", |_, t| {
            any(t, |s| {
                s.starts_with("it was ") && s.ends_with(", wasn't it")
            })
        }),
        ("eras: one model", |_, t| {
            any(t, |s| {
                s.starts_with("one model, all year: ") && s.ends_with(". that's commitment.")
            })
        }),
        ("eras: on top", |_, t| {
            any(t, |s| {
                s.starts_with("month after month, ") && s.ends_with(" on top. that's commitment.")
            })
        }),
        ("eras: two", |_, t| {
            any(t, |s| {
                s.starts_with("you were ") && s.ends_with(" moved in.")
            })
        }),
        ("eras: three", |_, t| {
            any(t, |s| {
                s.starts_with("you were ") && s.contains(" moved in. then ") && s.ends_with(" did.")
            })
        }),
        ("eras: came back", |_, t| {
            any(t, |s| {
                s.starts_with("you were ") && s.ends_with(" came back.")
            })
        }),
        ("eras: took turns", |_, t| {
            any(t, |s| s.contains(" of us took turns "))
        }),
        ("eras: stayed longest", |_, t| {
            any(t, |s| s.ends_with(" these 4 stayed longest."))
        }),
        ("eras: fling", |_, t| {
            any(t, |s| {
                s.contains(" got one day, ") && s.ends_with(". it still talks about you.")
            })
        }),
        ("bill: the question", |_, t| any(t, |s| s == QUESTION)),
        ("bill: right", |_, t| any(t, |s| s == RIGHT)),
        ("bill: wrong", |_, t| any(t, |s| s == WRONG)),
        ("bill: no guess", |_, t| any(t, |s| s == UNGUESSED)),
        ("bill: models without a price", |_, t| {
            any(t, |s| {
                s.starts_with("at least... ") && s.ends_with(" have a price")
            })
        }),
        ("bill: days without a price", |_, t| {
            any(t, |s| s == "at least... some days don't have a price")
        }),
        ("type: figured", |_, t| any(t, |s| s == FIGURED)),
        ("type: early", |_, t| any(t, |s| s == EARLY)),
        ("type: night shift", |_, t| {
            any(t, |s| s == "THE NIGHT SHIFT")
                && any(t, |s| s.starts_with("sleeps later"))
                && any(t, |s| s.ends_with("% of prompts after sunset"))
        }),
        ("type: early bird", |_, t| {
            any(t, |s| s == "THE EARLY BIRD")
                && any(t, |s| s.starts_with("up before the coffee"))
                && any(t, |s| s.ends_with("% of prompts before 9am"))
        }),
        ("type: marathoner", |_, t| {
            any(t, |s| s == "THE MARATHONER")
                && any(t, |s| s.starts_with("in it for the long run"))
                && any(t, |s| s.ends_with(" days in a row"))
        }),
        ("type: weekender", |_, t| {
            any(t, |s| s == "THE WEEKENDER")
                && any(t, |s| s.starts_with("saves us for the weekend"))
                && any(t, |s| s.ends_with("% of prompts on weekends"))
        }),
        ("type: collector", |_, t| {
            any(t, |s| s == "THE COLLECTOR")
                && any(t, |s| s.starts_with("has met all of us"))
                && any(t, |s| s.contains(" models "))
        }),
        ("type: loyalist", |_, t| {
            any(t, |s| s == "THE LOYALIST")
                && any(t, |s| s.starts_with("picked a favorite"))
                && any(t, |s| s.contains("% of your tokens on "))
        }),
        ("type: speedrunner", |_, t| {
            any(t, |s| s == "THE SPEEDRUNNER")
                && any(t, |s| s.starts_with("replies before we're done"))
                && any(t, |s| s.ends_with(" seconds between prompts"))
        }),
        ("type: regular", |_, t| {
            any(t, |s| s == "THE REGULAR")
                && any(t, |s| s.starts_with("always comes back"))
                && any(t, |s| s.contains(" days "))
        }),
        ("type: loyal", |_, t| any(t, |s| s.contains(", loyal"))),
        ("type: brings friends", |_, t| {
            any(t, |s| s.contains(", brings friends"))
        }),
        ("type: says please", |_, t| {
            any(t, |s| s.ends_with(", says please"))
        }),
        ("type: almost never says please", |_, t| {
            any(t, |s| s.ends_with(", almost never says please"))
        }),
        ("type: never says please", |_, t| {
            any(t, |s| {
                s.ends_with(", never says please") && !s.ends_with("almost never says please")
            })
        }),
        ("type: catchphrase", |_, t| {
            any(t, |s| s.starts_with("catchphrase: "))
        }),
        ("type: said please", |_, t| {
            any(t, |s| {
                s.starts_with("said please ") && s.contains(" in ") && s.ends_with(" prompts")
            })
        }),
        ("type: said please none", |_, t| {
            any(t, |s| {
                s.starts_with("said please 0 times in ") && s.ends_with(" prompts")
            })
        }),
        ("poster: in context", |k, t| {
            k == "poster" && any(t, |s| s.ends_with(", in context."))
        }),
        ("goodbye: see you", |_, t| any(t, |s| s == SEE_YOU)),
        ("goodbye: protip", |_, t| any(t, |s| s == PROTIP)),
        ("goodbye: harnesses", |_, t| any(t, |s| s == HARNESSES)),
    ]
}

#[test]
fn every_variant_the_story_words_shows_in_some_made_up_year() {
    let told: Vec<(&str, Vec<String>)> = years()
        .iter()
        .flat_map(|year| story(&year.tell()))
        .collect();
    let missing: Vec<&str> = variants()
        .into_iter()
        .filter(|(_, shows)| !told.iter().any(|(kind, texts)| shows(kind, texts)))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(missing, Vec::<&str>::new(), "no made-up year shows these");
}

// ── no story without a prompt or a token ────────────────────────────────────

#[test]
fn a_year_with_neither_a_prompt_nor_a_token_has_no_cards() {
    let empty = recap(&[], december());
    assert_eq!(tell(&empty, None, true, december()), Vec::new());
    assert_eq!(
        tell(&empty, Some(&no_prompts()), true, december()),
        Vec::new(),
        "a log read with nothing in the year is no prompt"
    );
    for year in years() {
        let kinds: Vec<&str> = year.tell().iter().map(kind_of).collect();
        assert_eq!(
            kinds[kinds.len() - 2..],
            ["poster", "goodbye"],
            "the {} year ends on the poster and the goodbye",
            year.name
        );
    }
}

// ── figures ─────────────────────────────────────────────────────────────────

#[test]
fn figures_are_written_as_the_story_writes_them() {
    let tokens = [
        (0, "0"),
        (999, "999"),
        (1_000, "1k"),
        (1_234, "1.23k"),
        (12_345, "12.3k"),
        (123_456, "123k"),
        (250_000, "250k"),
        (999_499, "999k"),
        (999_500, "1M"),
        (3_100_000, "3.1M"),
        (10_000_000, "10M"),
        (1_540_000_000, "1.54B"),
        (1_545_000_000, "1.55B"),
        (2_300_000_000_000, "2.3T"),
        (999_950_000_000_000, "1000T"),
        (u64::MAX, "18400000T"),
    ];
    for (n, want) in tokens {
        assert_eq!(tokens_text(n), want, "{n} tokens");
    }
    for (n, want) in [
        (0, "0"),
        (999, "999"),
        (1_000, "1,000"),
        (20_511, "20,511"),
        (1_234_567, "1,234,567"),
        (9_007_199_254_740_993, "9,007,199,254,740,993"),
        (u64::MAX, "18,446,744,073,709,551,615"),
    ] {
        assert_eq!(count_text(n), want);
    }
    let clocks = [
        ((0, 5), "12:05"),
        ((1, 12), "1:12"),
        ((10, 4), "10:04"),
        ((12, 0), "12:00"),
        ((13, 48), "1:48"),
        ((23, 59), "11:59"),
    ];
    for ((h, m), want) in clocks {
        assert_eq!(clock(time(h, m)), want);
    }
    let meridiems = [
        ((0, 5), "12:05am"),
        ((1, 12), "1:12am"),
        ((4, 59), "4:59am"),
        ((10, 4), "10:04am"),
        ((12, 0), "12:00pm"),
        ((13, 48), "1:48pm"),
        ((21, 21), "9:21pm"),
        ((23, 59), "11:59pm"),
    ];
    for ((h, m), want) in meridiems {
        assert_eq!(clock_meridiem(time(h, m)), want);
    }
    let hours = [
        (0, "midnight"),
        (1, "1am"),
        (3, "3am"),
        (11, "11am"),
        (12, "noon"),
        (13, "1pm"),
        (22, "10pm"),
        (23, "11pm"),
    ];
    for (hour, want) in hours {
        assert_eq!(hour_text(hour), want);
    }
    assert_eq!(mon_d(date(2026, 1, 3)), "jan 3");
    assert_eq!(mon_d(date(2026, 9, 30)), "sep 30");
    assert_eq!(month_d(date(2026, 8, 13)), "august 13");
    assert_eq!(month_d(date(2026, 12, 1)), "december 1");
}

/// The opening's first sentence for a first prompt at `at`.
fn opened_at(at: NaiveTime) -> String {
    let prompts = YearPrompts {
        total: 1,
        by_hour: hours(&[(0, 1)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 1)]),
        first: Some(first(date(2026, 3, 1), at, None)),
        ..no_prompts()
    };
    let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
    text(&cards[0].sentences()[0], false)
}

#[test]
fn the_part_of_day_turns_at_noon_and_at_six_in_the_evening() {
    let parts = [
        ((0, 0), "12:00 in the morning."),
        ((11, 59), "11:59 in the morning."),
        ((12, 0), "12:00 in the afternoon."),
        ((17, 59), "5:59 in the afternoon."),
        ((18, 0), "6:00 in the evening."),
        ((23, 59), "11:59 in the evening."),
    ];
    for ((h, m), want) in parts {
        assert_eq!(
            opened_at(time(h, m)),
            format!("it started on mar 1, at {want}")
        );
    }
}

#[test]
fn an_opening_with_neither_a_model_nor_a_folder_is_one_sentence() {
    let prompts = YearPrompts {
        total: 1,
        by_hour: hours(&[(9, 1)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 1)]),
        first: Some(first(date(2026, 3, 1), time(9, 30), None)),
        ..no_prompts()
    };
    let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
    let Card::Opening(opening) = &cards[0] else {
        panic!("the opening first")
    };
    assert_eq!(opening.lines.len(), 1);
    assert_eq!(
        cards[0]
            .sentences()
            .iter()
            .map(|sentence| text(sentence, false))
            .collect::<Vec<_>>(),
        ["it started on mar 1, at 9:30 in the morning."]
    );
}

/// The size card's two sentences for a year of `tokens`, with no opening.
fn sized(tokens: u64) -> Vec<String> {
    let rows = [("2026-03-01", "claude-opus-5-5", tokens)];
    let cards = tell(&recap(&rows, december()), None, false, december());
    texts(&cards[0], false)
}

#[test]
fn the_size_counts_books_to_the_nearest_and_pages_under_one() {
    let size_card = |tokens: u64| {
        let rows = [("2026-03-01", "claude-opus-5-5", tokens)];
        let cards = tell(&recap(&rows, december()), None, false, december());
        let Card::Size(card) = &cards[0] else {
            panic!("the size card")
        };
        card.clone()
    };
    let lord = |n: &str| format!("that's the lord of the rings, about {n} times.");
    assert_eq!(sized(250_000)[0], "you fed us 250k tokens.");
    for (tokens, books, pages) in [
        (1, 0, Some(1)),
        (199, 0, Some(1)),
        (600, 0, Some(2)),
        (250_000, 0, Some(625)),
        (640_999, 0, Some(1_602)),
        (641_000, 1, None),
        (961_499, 1, None),
        (961_500, 2, None),
    ] {
        let card = size_card(tokens);
        assert_eq!(
            (card.tokens, card.books, card.pages),
            (tokens, books, pages),
            "{tokens} tokens"
        );
    }
    assert_eq!(
        sized(1)[1],
        "that's 1 page of reading together.",
        "one page is no plural"
    );
    assert_eq!(
        sized(199)[1],
        "that's 1 page of reading together.",
        "at least one page"
    );
    assert_eq!(sized(600)[1], "that's 2 pages of reading together.");
    assert_eq!(sized(640_999)[1], "that's 1,602 pages of reading together.");
    assert_eq!(
        sized(641_000)[1],
        "that's the lord of the rings, about once."
    );
    assert_eq!(
        sized(961_499)[1],
        "that's the lord of the rings, about once."
    );
    assert_eq!(sized(961_500)[1], lord("2"));
    assert_eq!(sized(641_000 * 2_403)[1], lord("2,403"));
}

#[test]
fn one_token_is_never_written_as_a_plural() {
    assert_eq!(
        sized(1),
        vec![
            "you fed us 1 token.".to_owned(),
            "that's 1 page of reading together.".to_owned()
        ],
        "one token and its one page"
    );
    assert_eq!(sized(2)[0], "you fed us 2 tokens.");
    let rows = [("2026-03-01", "claude-opus-5-5", 1)];
    let prompts = YearPrompts {
        total: 1,
        by_hour: hours(&[(9, 1)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 1)]),
        first: Some(first(date(2026, 3, 1), time(9, 30), None)),
        ..no_prompts()
    };
    let cards = tell(&recap(&rows, december()), Some(&prompts), false, december());
    let Card::Size(_) = &cards[1] else {
        panic!("the size after the opening")
    };
    assert_eq!(
        texts(&cards[1], false),
        vec![
            "since then, you fed us 1 token.".to_owned(),
            "that's 1 page of reading together.".to_owned()
        ]
    );
}

#[test]
fn the_size_keeps_since_then_when_tokens_come_from_the_first_prompt_day_or_one_before() {
    let size_line = |token_day: &str, first_day: NaiveDate| -> String {
        let rows = [
            (token_day, "claude-opus-5-5", 100_000),
            ("2026-10-26", "claude-opus-5-5", 200_000),
        ];
        let prompts = YearPrompts {
            total: 1,
            by_hour: hours(&[(9, 1)]),
            by_day: BTreeMap::from([(first_day, 1)]),
            first: Some(first(first_day, time(9, 30), None)),
            ..no_prompts()
        };
        let cards = tell(&recap(&rows, december()), Some(&prompts), false, december());
        let Card::Size(size) = &cards[1] else {
            panic!("the size after the opening")
        };
        text(&size.lines[0], false)
    };
    assert_eq!(
        size_line("2026-10-23", date(2026, 10, 25)),
        "you fed us 300k tokens.",
        "tokens two days before the first prompt"
    );
    for token_day in ["2026-10-24", "2026-10-25"] {
        assert_eq!(
            size_line(token_day, date(2026, 10, 25)),
            "since then, you fed us 300k tokens.",
            "token days are UTC and prompt days local: one day of slack"
        );
    }
}

#[test]
fn the_top_hour_picks_its_line_and_the_earliest_of_equals() {
    let line = |by_hour: [u64; 24]| {
        let total = by_hour.iter().sum();
        let prompts = YearPrompts {
            total,
            by_hour,
            by_day: BTreeMap::from([(date(2026, 3, 1), total)]),
            first: Some(first(date(2026, 3, 1), time(9, 0), None)),
            ..no_prompts()
        };
        let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
        let hours = cards
            .iter()
            .find(|card| kind_of(card) == "hours")
            .expect("an hours card");
        text(&hours.sentences()[0], false)
    };
    let want = |hour: usize| -> String {
        let (lead, h) = match hour {
            0..=4 => ("asleep", hour_text(hour as u32)),
            5..=8 => ("still in bed", hour_text(hour as u32)),
            9..=11 => ("on their first coffee", hour_text(hour as u32)),
            12..=17 => ("in a meeting", hour_text(hour as u32)),
            18..=21 => ("done for the day", hour_text(hour as u32)),
            _ => ("getting sleepy", hour_text(hour as u32)),
        };
        format!("most people are {lead} at {h}.")
    };
    for hour in 0..24 {
        assert_eq!(
            line(hours(&[(hour, 60)])),
            want(hour),
            "a peak at {hour}:00"
        );
    }
    assert_eq!(
        line(hours(&[(4, 30), (5, 30)])),
        "most people are asleep at 4am."
    );
    assert_eq!(
        line(hours(&[(23, 30), (0, 30)])),
        "most people are asleep at midnight."
    );
    assert_eq!(
        line(hours(&[(17, 30), (18, 30)])),
        "most people are in a meeting at 5pm."
    );
    assert_eq!(
        line(hours(&[(9, 25), (12, 25), (8, 25)])),
        "most people are still in bed at 8am."
    );
    let tied = YearPrompts {
        total: 90,
        by_hour: hours(&[(4, 30), (5, 30), (9, 30)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 90)]),
        first: Some(first(date(2026, 3, 1), time(9, 0), None)),
        ..no_prompts()
    };
    let cards = tell(&recap(&[], december()), Some(&tied), false, december());
    let hours_card = cards
        .iter()
        .find(|card| kind_of(card) == "hours")
        .expect("an hours card");
    assert_eq!(
        text(&hours_card.sentences()[1], false),
        "you typed 30 prompts.",
        "the count at the earliest top hour, not the year's total"
    );
}

#[test]
fn hours_and_type_wait_for_fifty_prompts() {
    let tell_with = |total: u64| {
        let prompts = YearPrompts {
            total,
            by_hour: hours(&[(14, total)]),
            by_day: BTreeMap::from([(date(2026, 3, 1), total)]),
            first: Some(first(date(2026, 3, 1), time(14, 0), None)),
            ..no_prompts()
        };
        let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
        story(&cards)
    };
    let at_49 = tell_with(49);
    assert!(at_49.iter().all(|(kind, _)| *kind != "hours"));
    assert!(at_49.contains(&("type", vec![EARLY.to_owned()])));
    let at_50 = tell_with(50);
    assert!(at_50.iter().any(|(kind, _)| *kind == "hours"));
    assert!(
        at_50
            .iter()
            .any(|(kind, texts)| *kind == "type" && texts[0] == FIGURED)
    );
}

#[test]
fn a_streak_needs_three_days_and_the_day_ten_prompts() {
    let story_of = |run_days: u64, day_prompts: u64| {
        let prompts = YearPrompts {
            total: 40,
            by_hour: hours(&[(14, 40)]),
            by_day: spread(date(2026, 3, 1), 4, 40),
            longest_run: Some(run(
                run_days,
                date(2026, 3, 1),
                AfterRun::Silence { days: 2 },
            )),
            busiest_evening: Some(evening(
                date(2026, 3, 1),
                day_prompts,
                (time(14, 0), time(15, 0)),
                None,
            )),
            first: Some(first(date(2026, 3, 1), time(14, 0), None)),
            ..no_prompts()
        };
        story(&tell(
            &recap(&[], december()),
            Some(&prompts),
            false,
            december(),
        ))
    };
    let short = story_of(2, 9);
    assert!(short.contains(&(
        "streak",
        vec!["4 days this year. you came when it mattered.".to_owned()]
    )));
    assert!(short.iter().all(|(kind, _)| *kind != "day"));
    let long = story_of(3, 10);
    assert!(long.contains(&(
        "streak",
        vec![
            "3 days in a row.".to_owned(),
            "then 2 days of silence. good.".to_owned()
        ]
    )));
    assert!(long.iter().any(|(kind, _)| *kind == "day"));
}

// ── eras and the fling ──────────────────────────────────────────────────────

fn eras_of(rows: &[(&str, &str, u64)]) -> Option<(Vec<String>, Eras)> {
    tell(&recap(rows, december()), None, false, december())
        .into_iter()
        .find_map(|card| match card {
            Card::Eras(eras) => Some((
                eras.lines.iter().map(|line| text(line, false)).collect(),
                eras,
            )),
            _ => None,
        })
}

#[test]
fn eras_need_a_top_model_in_two_months() {
    assert!(
        eras_of(&[
            ("2026-03-01", "claude-opus-5-5", 10),
            ("2026-03-20", "glm-4.7", 5)
        ])
        .is_none()
    );
    let (lines, _) = eras_of(&[
        ("2026-03-01", "claude-opus-5-5", 10),
        ("2026-09-20", "claude-opus-4-5", 5),
    ])
    .expect("two months, months between them without tokens");
    assert_eq!(
        lines,
        ["month after month, opus on top. that's commitment."]
    );
}

#[test]
fn an_era_names_the_line_of_several_models_but_a_sole_model_holds_the_year() {
    let deepseek = [
        ("2026-01-10", "deepseek-v4-pro", 500_000),
        ("2026-01-11", "deepseek-v4-flash", 100_000),
        ("2026-03-10", "deepseek-v4-pro", 500_000),
        ("2026-03-11", "deepseek-v4-flash", 100_000),
        ("2026-05-10", "deepseek-v4-pro", 500_000),
        ("2026-05-11", "deepseek-v4-flash", 100_000),
        ("2026-07-10", "deepseek-v4-pro", 500_000),
        ("2026-07-11", "deepseek-v4-flash", 100_000),
        ("2026-09-10", "deepseek-v4-pro", 500_000),
        ("2026-09-11", "deepseek-v4-flash", 100_000),
        ("2026-11-10", "deepseek-v4-pro", 500_000),
        ("2026-11-11", "deepseek-v4-flash", 100_000),
    ];
    let (lines, eras) = eras_of(&deepseek).expect("eras");
    assert_eq!(
        lines,
        ["month after month, deepseek on top. that's commitment."]
    );
    assert_eq!(eras.eras[0].model, "deepseek");
    let mut beside = deepseek.to_vec();
    beside.push(("2026-01-12", "claude-opus-5-5", 10));
    beside.push(("2026-01-13", "claude-opus-5-5", 10));
    let (lines, _) = eras_of(&beside).expect("eras");
    assert_eq!(
        lines,
        ["month after month, deepseek on top. that's commitment."]
    );
    let (lines, _) = eras_of(&[
        ("2026-03-01", "claude-opus-5-5", 10),
        ("2026-09-01", "claude-opus-5-5", 10),
    ])
    .expect("eras");
    assert_eq!(lines, ["one model, all year: opus 5.5. that's commitment."]);
    let (lines, eras) = eras_of(&[
        ("2026-01-10", "claude-opus-5-5", 500_000),
        ("2026-03-10", "claude-opus-5-5", 500_000),
        ("2026-05-10", "claude-opus-5-5", 500_000),
        ("2026-05-11", "claude-haiku-4-5-20251001", 100_000),
        ("2026-05-12", "claude-haiku-4-5-20251001", 100_000),
    ])
    .expect("eras");
    assert_eq!(
        lines,
        ["month after month, opus 5.5 on top. that's commitment."]
    );
    assert_eq!(eras.eras[0].model, "opus 5.5");
}

#[test]
fn a_month_goes_to_its_era_with_the_most_tokens_summed_and_a_tie_to_name_order() {
    // March: opus 5.5 and opus 4.5 together outweigh sonnet; April ties
    // sonnet and opus, and opus is first by name.
    let (lines, eras) = eras_of(&[
        ("2026-03-01", "claude-opus-5-5", 6),
        ("2026-03-02", "claude-opus-4-5", 6),
        ("2026-03-03", "claude-sonnet-4-6", 10),
        ("2026-04-01", "claude-sonnet-4-6", 10),
        ("2026-04-02", "claude-opus-5-5", 10),
        ("2026-05-01", "claude-sonnet-4-6", 10),
    ])
    .expect("eras");
    assert_eq!(lines, ["you were an opus person. then sonnet moved in."]);
    assert_eq!(
        eras.eras,
        vec![
            Era {
                name: "opus".to_owned(),
                model: "opus".to_owned(),
                creature: Family::Claude,
                months: vec![3, 4],
            },
            Era {
                name: "sonnet".to_owned(),
                model: "sonnet 4.6".to_owned(),
                creature: Family::Claude,
                months: vec![5],
            },
        ]
    );
}

#[test]
fn an_eras_sign_names_the_line_of_several_models_and_its_one_model_else() {
    // March and April share the opus floor between two models; September
    // holds opus 5.5 alone after opus 4.5 ran in the first floor's months.
    let (lines, eras) = eras_of(&[
        ("2026-03-01", "claude-opus-4-5", 10),
        ("2026-04-01", "claude-opus-5-5", 10),
        ("2026-07-01", "deepseek-v4-pro", 100),
        ("2026-09-01", "claude-opus-5-5", 20),
    ])
    .expect("eras");
    assert_eq!(
        lines,
        ["you were an opus person. then deepseek moved in. then opus came back."]
    );
    let models: Vec<(&str, &str)> = eras
        .eras
        .iter()
        .map(|era| (era.name.as_str(), era.model.as_str()))
        .collect();
    assert_eq!(
        models,
        [
            ("opus", "opus"),
            ("deepseek", "deepseek v4 pro"),
            ("opus", "opus 5.5")
        ]
    );
    // Four floors: the shared opus floor still names its line.
    let (_, eras) = eras_of(&[
        ("2026-01-01", "claude-opus-4-5", 10),
        ("2026-01-02", "claude-opus-5-5", 10),
        ("2026-02-01", "claude-opus-5-5", 10),
        ("2026-03-01", "claude-sonnet-4-6", 10),
        ("2026-05-01", "deepseek-v4-pro", 10),
        ("2026-07-01", "glm-4.7", 10),
    ])
    .expect("eras");
    let models: Vec<(&str, &str)> = eras
        .eras
        .iter()
        .map(|era| (era.name.as_str(), era.model.as_str()))
        .collect();
    assert_eq!(
        models,
        [
            ("opus", "opus"),
            ("sonnet", "sonnet 4.6"),
            ("deepseek", "deepseek v4 pro"),
            ("glm", "glm 4.7")
        ]
    );
}

#[test]
fn four_eras_count_the_names_among_them() {
    let (lines, eras) = eras_of(&[
        ("2026-01-01", "claude-opus-5-5", 10),
        ("2026-02-01", "claude-sonnet-4-6", 10),
        ("2026-03-01", "claude-opus-5-5", 10),
        ("2026-04-01", "claude-sonnet-4-6", 10),
    ])
    .expect("eras");
    assert_eq!(eras.eras.len(), 4);
    assert_eq!(lines, ["2 of us took turns this year."]);
}

#[test]
fn five_eras_say_the_four_that_stayed_longest_in_december_and_january() {
    let rows = [
        ("2026-01-05", "claude-opus-5-5", 1_000_000),
        ("2026-03-05", "deepseek-v4-pro", 1_000_000),
        ("2026-05-05", "claude-sonnet-4-6", 1_000_000),
        ("2026-07-05", "glm-4.7", 1_000_000),
        ("2026-09-05", "gpt-5.5", 1_000_000),
    ];
    for (today, line) in [
        (
            december(),
            "5 of us took turns this year. these 4 stayed longest.",
        ),
        (
            date(2027, 1, 5),
            "5 of us took turns in 2026. these 4 stayed longest.",
        ),
    ] {
        let cards = tell(&recap(&rows, today), None, false, today);
        let said: Vec<String> = cards.iter().flat_map(|card| texts(card, false)).collect();
        assert!(said.iter().any(|s| s == line), "{today}: {said:?}");
    }
}

#[test]
fn the_stayed_longest_clause_needs_five_names_and_four_on_the_floors() {
    type Row = (&'static str, &'static str, u64);
    struct Case {
        name: &'static str,
        rows: Vec<Row>,
        december: &'static str,
        january: &'static str,
    }
    let eras_lines = |rows: &[(&str, &str, u64)], today: NaiveDate| -> Vec<String> {
        tell(&recap(rows, today), None, false, today)
            .into_iter()
            .find_map(|card| match card {
                Card::Eras(eras) => Some(eras.lines.iter().map(|line| text(line, false)).collect()),
                _ => None,
            })
            .expect("an eras card")
    };
    let cases = [
        Case {
            name: "five eras of two names",
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", 10),
                ("2026-02-01", "deepseek-v4-pro", 10),
                ("2026-03-01", "claude-opus-5-5", 10),
                ("2026-04-01", "deepseek-v4-pro", 10),
                ("2026-05-01", "claude-opus-5-5", 10),
            ],
            december: "2 of us took turns this year.",
            january: "2 of us took turns in 2026.",
        },
        Case {
            name: "five eras of four names",
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", 10),
                ("2026-02-01", "deepseek-v4-pro", 10),
                ("2026-03-01", "claude-opus-5-5", 10),
                ("2026-04-01", "glm-4.7", 10),
                ("2026-05-01", "gpt-5.5", 10),
            ],
            december: "4 of us took turns this year.",
            january: "4 of us took turns in 2026.",
        },
        Case {
            name: "five eras of five names",
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", 10),
                ("2026-02-01", "deepseek-v4-pro", 10),
                ("2026-03-01", "claude-sonnet-4-6", 10),
                ("2026-04-01", "glm-4.7", 10),
                ("2026-05-01", "gpt-5.5", 10),
            ],
            december: "5 of us took turns this year. these 4 stayed longest.",
            january: "5 of us took turns in 2026. these 4 stayed longest.",
        },
        Case {
            name: "six eras of five names whose four longest hold a name twice",
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", 10),
                ("2026-02-01", "claude-opus-5-5", 10),
                ("2026-03-01", "deepseek-v4-pro", 10),
                ("2026-04-01", "deepseek-v4-pro", 10),
                ("2026-05-01", "claude-opus-5-5", 10),
                ("2026-06-01", "claude-opus-5-5", 10),
                ("2026-07-01", "claude-sonnet-4-6", 10),
                ("2026-08-01", "glm-4.7", 10),
                ("2026-09-01", "gpt-5.5", 10),
            ],
            december: "5 of us took turns this year.",
            january: "5 of us took turns in 2026.",
        },
        Case {
            name: "six eras of five names whose four longest are four names",
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", 10),
                ("2026-02-01", "claude-opus-5-5", 10),
                ("2026-03-01", "deepseek-v4-pro", 10),
                ("2026-04-01", "deepseek-v4-pro", 10),
                ("2026-05-01", "claude-sonnet-4-6", 10),
                ("2026-06-01", "claude-sonnet-4-6", 10),
                ("2026-07-01", "glm-4.7", 10),
                ("2026-08-01", "glm-4.7", 10),
                ("2026-09-01", "gpt-5.5", 10),
                ("2026-10-01", "claude-opus-5-5", 10),
            ],
            december: "5 of us took turns this year. these 4 stayed longest.",
            january: "5 of us took turns in 2026. these 4 stayed longest.",
        },
    ];
    for case in cases {
        assert_eq!(
            eras_lines(&case.rows, december()),
            [case.december],
            "{}: December",
            case.name
        );
        assert_eq!(
            eras_lines(&case.rows, date(2027, 1, 5)),
            [case.january],
            "{}: January",
            case.name
        );
    }
}

#[test]
fn the_fling_is_one_day_of_a_model_whose_line_held_no_era_the_most_tokens_among_several() {
    // Opus tops every month a fling below could land in.
    let base = [
        ("2026-01-01", "claude-opus-5-5", 1_000),
        ("2026-02-01", "claude-opus-5-5", 1_000),
        ("2026-03-01", "claude-opus-5-5", 1_000),
        ("2026-04-01", "claude-opus-5-5", 1_000),
        ("2026-05-01", "claude-opus-5-5", 1_000),
    ];
    let with = |more: &[(&'static str, &'static str, u64)]| {
        let rows: Vec<_> = base.iter().chain(more).copied().collect();
        eras_of(&rows).expect("eras")
    };
    // opus 4.5 got one day, but opus holds an era.
    assert_eq!(
        with(&[("2026-03-01", "claude-opus-4-5", 500)]).1.fling,
        None
    );
    // Two days are no fling.
    assert_eq!(
        with(&[("2026-03-01", "glm-4.7", 5), ("2026-03-02", "glm-4.7", 5)])
            .1
            .fling,
        None
    );
    // Two ids of one name on one day are one model on one day.
    let (lines, eras) = with(&[
        ("2026-03-01", "glm-4.7", 5),
        ("2026-03-01", "glm-4.7-20250801", 5),
        ("2026-04-02", "kimi-k2-thinking", 9),
        ("2026-05-03", "claude-haiku-4-5", 3),
    ]);
    assert_eq!(
        eras.fling,
        Some(Fling {
            model: "glm 4.7".to_owned(),
            date: date(2026, 3, 1),
            creature: Family::Glm,
        })
    );
    assert_eq!(
        lines[1],
        "glm 4.7 got one day, mar 1. it still talks about you."
    );
    // On equal tokens the first by name.
    let (_, eras) = with(&[
        ("2026-03-01", "glm-4.7", 9),
        ("2026-04-02", "deepseek-v4-pro", 9),
    ]);
    assert_eq!(
        eras.fling.map(|fling| fling.model),
        Some("deepseek v4 pro".to_owned())
    );
}

// ── the bill ────────────────────────────────────────────────────────────────

/// Significant digits of a whole number.
fn significant(mut v: u64) -> u32 {
    while v >= 10 && v.is_multiple_of(10) {
        v /= 10;
    }
    v.checked_ilog10().unwrap_or(0) + 1
}

#[test]
fn the_bill_offers_three_rising_amounts_far_apart_and_rounded_alike() {
    let mut places = [0usize; 3];
    let mut cents = 100u64;
    while cents < 500_000_000 {
        for year in 2026..2031 {
            let (amounts, right) = guesses(cents, year);
            assert_eq!(
                guesses(cents, year),
                (amounts, right),
                "fixed for one year's data"
            );
            places[right] += 1;
            assert!(
                amounts[0] < amounts[1] && amounts[1] < amounts[2],
                "{cents}: {amounts:?}"
            );
            assert!(amounts[0] >= 1, "{cents}: {amounts:?}");
            let cost = amounts[right];
            for (at, other) in amounts.iter().enumerate().filter(|(at, _)| *at != right) {
                assert!(
                    2 * other <= cost || *other >= 2 * cost,
                    "{cents}: {amounts:?}, {at} is no half or double of {cost}"
                );
            }
            assert!(
                amounts.iter().all(|v| significant(*v) <= 2),
                "{cents}: {amounts:?}"
            );
        }
        cents = cents * 13 / 11 + 7;
    }
    assert!(
        places.iter().all(|seen| *seen > 0),
        "the right one moves: {places:?}"
    );
    // The cost rounded for guessing, by hand.
    for (cents, want) in [
        (100, 1),
        (149, 1),
        (150, 2),
        (995, 10),
        (3_740, 37),
        (179_042, 1_800),
        (174_960, 1_700),
        (99_999, 1_000),
    ] {
        let (amounts, right) = guesses(cents, 2026);
        assert_eq!(amounts[right], want, "{cents} cents");
    }
    assert_eq!(guesses(240, 2026), ([2, 4, 8], 0));
    assert_eq!(guesses(502, 2026), ([1, 2, 5], 2));
    assert_eq!(guesses(12_000, 2026), ([60, 120, 240], 1));
    assert_eq!(guesses(3_740, 2026), ([37, 74, 150], 0));
    // A dollar cannot sit above anything smaller.
    assert_eq!(guesses(100, 2027).1, 0);
}

fn bill_of(recap: &Recap) -> Option<Bill> {
    tell(recap, None, false, december())
        .into_iter()
        .find_map(|card| match card {
            Card::Bill(bill) => Some(bill),
            _ => None,
        })
}

#[test]
fn the_bill_shows_from_one_dollar_priced_with_the_exact_cost_for_the_reveal() {
    let rows = [("2026-03-01", "claude-opus-5-5", 1_000)];
    assert!(
        bill_of(&recap(&rows, december())).is_none(),
        "no price table, no bill"
    );
    assert!(bill_of(&priced(recap(&rows, december()), 0.99, &[], 0)).is_none());
    let floor = bill_of(&priced(recap(&rows, december()), 1.0, &[], 1)).expect("a floor at $1");
    assert_eq!(
        (floor.cents, floor.floor, floor.amounts, floor.right),
        (100, true, [1, 2, 4], 0)
    );
    let exact = bill_of(&priced(recap(&rows, december()), 1_790.42, &[], 0)).expect("a bill");
    assert_eq!(
        (exact.cents, exact.floor, exact.small.len()),
        (179_042, false, 0)
    );
}

#[test]
fn the_bill_counts_models_without_a_price_by_name() {
    let rows = [
        ("2026-03-01", "claude-opus-5-5", 1_000),
        ("2026-03-01", "x-model", 1_000),
        ("2026-03-02", "x-model-20250101", 1_000),
        ("2026-03-02", "y-thing", 1_000),
    ];
    let bill = bill_of(&priced(
        recap(&rows, december()),
        50.0,
        &["x-model", "x-model-20250101", "y-thing"],
        0,
    ))
    .expect("a bill");
    let small: Vec<String> = bill.small.iter().map(|line| text(line, false)).collect();
    assert_eq!(small, ["at least... 2 of us don't have a price"]);
    // An unpriced id that names nothing has no name to count: days line.
    let unnamed = [
        ("2026-03-01", "claude-opus-5-5", 1_000),
        ("2026-03-02", "unknown", 1_000),
    ];
    let bill =
        bill_of(&priced(recap(&unnamed, december()), 50.0, &["unknown"], 0)).expect("a bill");
    let small: Vec<String> = bill.small.iter().map(|line| text(line, false)).collect();
    assert_eq!(small, ["at least... some days don't have a price"]);
}

// ── the type ────────────────────────────────────────────────────────────────

/// A 1,000-prompt year with these by-hour counts, run, weekend share, gap and
/// models, all else out of every rule's reach.
struct Shape {
    night: u64,
    early: u64,
    weekend: u64,
    streak: u64,
    gap: Option<u64>,
    please: u64,
    rows: Vec<(&'static str, &'static str, u64)>,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            night: 0,
            early: 0,
            weekend: 0,
            streak: 1,
            gap: None,
            please: 0,
            rows: Vec::new(),
        }
    }
}

fn verdict_of(shape: &Shape) -> (Persona, Vec<String>) {
    let total = 1_000;
    let by_hour = hours(&[
        (23, shape.night),
        (6, shape.early),
        (14, total - shape.night - shape.early),
    ]);
    // Jan 3 2026 is a Saturday, Jan 5 a Monday.
    let by_day = BTreeMap::from([
        (date(2026, 1, 3), shape.weekend),
        (date(2026, 1, 5), total - shape.weekend),
    ]);
    let prompts = YearPrompts {
        total,
        by_hour,
        by_day,
        longest_run: Some(run(
            shape.streak,
            date(2026, 2, 1),
            AfterRun::Silence { days: 3 },
        )),
        median_gap: shape.gap.map(Duration::from_secs),
        words: words(&[(Word::Please, shape.please)]),
        ..no_prompts()
    };
    let cards = tell(
        &recap(&shape.rows, december()),
        Some(&prompts),
        false,
        december(),
    );
    cards
        .iter()
        .find_map(|card| match card {
            Card::Kind(kind) => kind.verdict.as_ref().map(|verdict| {
                let mut said = vec![text(&verdict.traits, false)];
                said.extend(verdict.facts.iter().map(|fact| text(fact, false)));
                (verdict.persona, said)
            }),
            _ => None,
        })
        .expect("a verdict")
}

#[test]
fn each_type_holds_on_its_equal_case_and_not_one_below() {
    let night = |n| {
        verdict_of(&Shape {
            night: n,
            ..Shape::default()
        })
        .0
    };
    assert_eq!(night(300), Persona::NightShift);
    assert_eq!(night(299), Persona::Regular);
    // 29.6 % shows as 30 % and is still not the night shift.
    assert_eq!(night(296), Persona::Regular);
    let early = |n| {
        verdict_of(&Shape {
            early: n,
            ..Shape::default()
        })
        .0
    };
    assert_eq!(early(250), Persona::EarlyBird);
    assert_eq!(early(249), Persona::Regular);
    let streak = |n| {
        verdict_of(&Shape {
            streak: n,
            ..Shape::default()
        })
        .0
    };
    assert_eq!(streak(30), Persona::Marathoner);
    assert_eq!(streak(29), Persona::Regular);
    let weekend = |n| {
        verdict_of(&Shape {
            weekend: n,
            ..Shape::default()
        })
        .0
    };
    assert_eq!(weekend(450), Persona::Weekender);
    assert_eq!(weekend(449), Persona::Regular);
    let gap = |n| {
        verdict_of(&Shape {
            gap: Some(n),
            ..Shape::default()
        })
        .0
    };
    assert_eq!(gap(59), Persona::Speedrunner);
    assert_eq!(gap(60), Persona::Regular);
    assert_eq!(
        verdict_of(&Shape::default()).0,
        Persona::Regular,
        "no session held two prompts"
    );
}

#[test]
fn one_second_is_never_written_as_a_plural() {
    let (persona, said) = verdict_of(&Shape {
        gap: Some(1),
        ..Shape::default()
    });
    assert_eq!(persona, Persona::Speedrunner);
    assert_eq!(
        said,
        vec![
            "replies before we're done, never says please".to_owned(),
            "1 second between prompts".to_owned(),
            "said please 0 times in 1,000 prompts".to_owned(),
        ]
    );
}

#[test]
fn the_first_type_that_holds_wins() {
    let all = Shape {
        night: 300,
        early: 250,
        weekend: 450,
        streak: 30,
        gap: Some(1),
        rows: vec![("2026-01-01", "claude-opus-5-5", 100)],
        ..Shape::default()
    };
    assert_eq!(verdict_of(&all).0, Persona::NightShift);
    let no_night = Shape {
        early: 250,
        weekend: 450,
        streak: 30,
        gap: Some(1),
        ..Shape::default()
    };
    assert_eq!(verdict_of(&no_night).0, Persona::EarlyBird);
    let from_marathon = Shape {
        weekend: 450,
        streak: 30,
        gap: Some(1),
        ..Shape::default()
    };
    assert_eq!(verdict_of(&from_marathon).0, Persona::Marathoner);
    let from_weekend = Shape {
        weekend: 450,
        gap: Some(1),
        rows: vec![("2026-01-01", "claude-opus-5-5", 100)],
        ..Shape::default()
    };
    assert_eq!(verdict_of(&from_weekend).0, Persona::Weekender);
    let weekend_over_collector = Shape {
        weekend: 450,
        rows: six_models(),
        ..Shape::default()
    };
    assert_eq!(
        verdict_of(&weekend_over_collector).0,
        Persona::Weekender,
        "weekender over collector"
    );
    let collector_over_both = Shape {
        gap: Some(1),
        rows: vec![
            ("2026-01-01", "claude-opus-5-5", 8_000),
            ("2026-01-01", "claude-sonnet-4-6", 500),
            ("2026-01-01", "deepseek-v4-pro", 500),
            ("2026-01-01", "glm-4.7", 400),
            ("2026-01-01", "gpt-5.5", 400),
            ("2026-01-01", "qwen3.6-plus", 200),
        ],
        ..Shape::default()
    };
    assert_eq!(
        verdict_of(&collector_over_both).0,
        Persona::Collector,
        "collector over loyalist and speedrunner"
    );
    let loyal_over_speed = Shape {
        gap: Some(1),
        rows: vec![
            ("2026-01-01", "claude-opus-5-5", 80),
            ("2026-01-01", "glm-4.7", 20),
        ],
        ..Shape::default()
    };
    assert_eq!(
        verdict_of(&loyal_over_speed).0,
        Persona::Loyalist,
        "loyalist over speedrunner"
    );
    let collector_over_speed = Shape {
        gap: Some(1),
        rows: six_models(),
        ..Shape::default()
    };
    assert_eq!(
        verdict_of(&collector_over_speed).0,
        Persona::Collector,
        "collector over speedrunner"
    );
}

/// Six models of 1 % or more, the last on its equal case, and a seventh under.
fn six_models() -> Vec<(&'static str, &'static str, u64)> {
    vec![
        ("2026-01-01", "claude-opus-5-5", 4_000),
        ("2026-01-01", "claude-sonnet-4-6", 3_000),
        ("2026-01-01", "deepseek-v4-pro", 1_000),
        ("2026-01-01", "glm-4.7", 1_000),
        ("2026-01-01", "gpt-5.5", 891),
        ("2026-01-01", "qwen3.6-plus", 100),
        ("2026-01-01", "kimi-k2", 9),
    ]
}

#[test]
fn the_token_types_count_exact_shares_and_never_hold_without_tokens() {
    let collector = verdict_of(&Shape {
        rows: six_models(),
        ..Shape::default()
    });
    assert_eq!(collector.0, Persona::Collector);
    assert_eq!(
        collector.1[1], "7 models this year",
        "every model of the year"
    );
    let mut five = six_models();
    five[5].2 = 99;
    five[0].2 = 4_001;
    assert_eq!(
        verdict_of(&Shape {
            rows: five,
            ..Shape::default()
        })
        .0,
        Persona::Regular
    );

    let loyal = |top: u64, rest: u64| {
        verdict_of(&Shape {
            rows: vec![
                ("2026-01-01", "claude-opus-5-5", top),
                ("2026-01-02", "glm-4.7", rest),
            ],
            ..Shape::default()
        })
    };
    let loyalist = loyal(80, 20);
    assert_eq!(loyalist.0, Persona::Loyalist);
    assert_eq!(loyalist.1[1], "80% of your tokens on opus 5.5");
    assert_eq!(loyal(7_999, 2_001).0, Persona::Regular);
    // Ids of one name count as one model.
    let summed = verdict_of(&Shape {
        rows: vec![
            ("2026-01-01", "claude-opus-5-5", 50),
            ("2026-01-01", "claude-opus-5-5[1m]", 30),
            ("2026-01-02", "glm-4.7", 20),
        ],
        ..Shape::default()
    });
    assert_eq!(summed.0, Persona::Loyalist);
    assert_eq!(
        verdict_of(&Shape::default()).0,
        Persona::Regular,
        "no tokens, no collector and no loyalist"
    );
}

#[test]
fn a_trait_shows_only_when_it_holds() {
    let traits = |shape: Shape| verdict_of(&shape).1.remove(0);
    let regular = "always comes back";
    let with = |rows: Vec<(&'static str, &'static str, u64)>, please: u64| {
        traits(Shape {
            rows,
            please,
            ..Shape::default()
        })
    };
    let opus = |n| ("2026-01-01", "claude-opus-5-5", n);
    let glm = |n| ("2026-01-01", "glm-4.7", n);
    let gpt = |n| ("2026-01-01", "gpt-5.5", n);
    let qwen = |n| ("2026-01-01", "qwen3.6-plus", n);
    // Please: none, under 1 in 100, exactly 1 in 100, under 5 %, 5 %.
    assert_eq!(with(vec![], 0), format!("{regular}, never says please"));
    assert_eq!(
        with(vec![], 9),
        format!("{regular}, almost never says please")
    );
    assert_eq!(with(vec![], 10), regular);
    assert_eq!(with(vec![], 49), regular);
    assert_eq!(with(vec![], 50), format!("{regular}, says please"));
    // Loyal from 60 %.
    assert_eq!(
        with(vec![opus(60), glm(40)], 10),
        format!("{regular}, loyal")
    );
    assert_eq!(with(vec![opus(5_999), glm(4_001)], 10), regular);
    // Three families of 1 % or more bring friends, the third on its equal case.
    assert_eq!(
        with(vec![opus(50), glm(49), gpt(1)], 10),
        format!("{regular}, brings friends")
    );
    assert_eq!(
        with(vec![opus(500), glm(491), gpt(9), qwen(0)], 10),
        regular
    );
}

#[test]
fn the_catchphrase_is_the_most_typed_listed_word_and_absent_without_one() {
    let facts = |said: &[(Word, u64)]| {
        let prompts = YearPrompts {
            total: 100,
            by_hour: hours(&[(14, 100)]),
            by_day: BTreeMap::from([(date(2026, 3, 2), 100)]),
            words: words(said),
            ..no_prompts()
        };
        let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
        cards
            .iter()
            .find_map(|card| match card {
                Card::Kind(kind) => kind.verdict.as_ref().map(|verdict| {
                    verdict
                        .facts
                        .iter()
                        .map(|fact| text(fact, false))
                        .collect::<Vec<_>>()
                }),
                _ => None,
            })
            .expect("a verdict")
    };
    assert_eq!(
        facts(&[]),
        ["1 day this year", "said please 0 times in 100 prompts"]
    );
    assert_eq!(
        facts(&[(Word::Hi, 3), (Word::Wtf, 3), (Word::Please, 2)]),
        [
            "1 day this year",
            "catchphrase: hi, 3 times",
            "said please 2 times in 100 prompts"
        ],
        "a tie goes to the list's order"
    );
}

// ── only names come from outside, and folders hide ──────────────────────────

#[test]
fn a_folder_name_shows_only_where_hiding_folders_swaps_it() {
    let year = every_card();
    let cards = year.tell();
    // The poster's folders are no sentence: its scene draws them.
    let names = ["dotfiles", "tinyrender"];
    let shown: Vec<String> = cards.iter().flat_map(|card| texts(card, false)).collect();
    for name in names {
        assert!(shown.iter().any(|text| text.contains(name)), "{name} shows");
    }
    let hidden: Vec<String> = cards.iter().flat_map(|card| texts(card, true)).collect();
    for name in names {
        assert!(
            hidden.iter().all(|text| !text.contains(name)),
            "{name} hides: {hidden:?}"
        );
    }
    let named: Vec<&str> = cards
        .iter()
        .filter(|card| card.names_folder())
        .map(kind_of)
        .collect();
    assert_eq!(named, ["opening", "day", "poster"]);
}

#[test]
fn the_home_folder_says_your_home_folder_and_a_folder_named_home_does_not() {
    let home = home_folder();
    let named = folder("home");
    assert!(home.is_home());
    assert!(!named.is_home());
    assert_eq!(home.as_str(), "home");
    assert_eq!(named.as_str(), "home");
    for (folder, opening, day) in [
        (
            home,
            "you and your home folder.",
            "it was your home folder, wasn't it",
        ),
        (
            named,
            "you and a folder called home.",
            "it was home, wasn't it",
        ),
    ] {
        let prompts = YearPrompts {
            total: 20,
            by_hour: hours(&[(14, 20)]),
            by_day: BTreeMap::from([(date(2026, 3, 1), 20)]),
            busiest_evening: Some(evening(
                date(2026, 3, 1),
                20,
                (time(14, 0), time(15, 0)),
                Some(folder.clone()),
            )),
            first: Some(first(date(2026, 3, 1), time(14, 0), Some(folder.clone()))),
            folders: vec![(folder, 20)],
            ..no_prompts()
        };
        let cards = tell(&recap(&[], december()), Some(&prompts), false, december());
        let opening_card = cards
            .iter()
            .find(|card| matches!(card, Card::Opening(_)))
            .expect("an opening");
        assert_eq!(
            texts(opening_card, false),
            ["it started on mar 1, at 2:00 in the afternoon.", opening],
            "{opening}"
        );
        assert_eq!(
            texts(opening_card, true)[1],
            "you and a secret project.",
            "the hidden opening loses the folder phrase"
        );
        let day_card = cards
            .iter()
            .find(|card| matches!(card, Card::Day(_)))
            .expect("a day");
        assert_eq!(texts(day_card, false)[2], day);
        assert_eq!(
            texts(day_card, true)[2],
            "it was a secret project, wasn't it"
        );
        let poster = cards
            .iter()
            .find_map(|card| match card {
                Card::Poster(poster) => Some(poster),
                _ => None,
            })
            .expect("a poster");
        assert_eq!(poster.folders, ["home"], "the poster keeps `home`");
    }
}

// ── a name with nothing visible is no name ──────────────────────────────────

#[test]
fn a_folder_or_model_name_with_nothing_visible_counts_as_none() {
    let blank = folders(&["\u{200b}", "\u{2800}", "garden"]);
    let recap = recap(
        &[
            ("2026-03-01", "unknown", 5_000),
            ("2026-03-01", "\u{200b}", 5_000),
            ("2026-03-01", "claude-opus-5-5", 10),
            ("2026-04-01", "claude-opus-5-5", 10),
        ],
        december(),
    );
    let prompts = YearPrompts {
        total: 20,
        by_hour: hours(&[(14, 20)]),
        by_day: BTreeMap::from([(date(2026, 3, 1), 20)]),
        busiest_evening: Some(evening(
            date(2026, 3, 1),
            20,
            (time(14, 0), time(15, 0)),
            Some(blank[0].clone()),
        )),
        first: Some(first(date(2026, 3, 1), time(14, 0), Some(blank[1].clone()))),
        folders: vec![
            (blank[0].clone(), 9),
            (blank[1].clone(), 8),
            (blank[2].clone(), 3),
        ],
        ..no_prompts()
    };
    let cards = tell(&recap, Some(&prompts), false, december());
    let told = story(&cards);
    assert_eq!(
        told[0],
        (
            "opening",
            vec![
                "it started on mar 1, at 2:00 in the afternoon.".to_owned(),
                "you and opus 5.5.".to_owned(),
            ]
        ),
        "the unnamed tokens outweigh opus that day, and name nothing"
    );
    assert!(told.contains(&(
        "day",
        vec![
            "then there was march 1.".to_owned(),
            "20 prompts, 2:00pm to 3:00pm. what happened?".to_owned()
        ]
    )));
    assert!(told.contains(&(
        "eras",
        vec!["month after month, opus 5.5 on top. that's commitment.".to_owned()]
    )));
    let poster = cards
        .iter()
        .find_map(|card| match card {
            Card::Poster(poster) => Some(poster.clone()),
            _ => None,
        })
        .expect("a poster");
    assert_eq!(poster.folders, ["garden"]);
    assert_eq!(poster.model, Some(("opus 5.5".to_owned(), Family::Claude)));
    assert_eq!(texts(&Card::Poster(poster), false), ["2026, in context."]);
}

// ── the protip ──────────────────────────────────────────────────────────────

#[test]
fn the_goodbye_carries_the_protip_exactly_when_it_is_due() {
    let year = quiet();
    for (due, want) in [
        (true, vec![SEE_YOU, PROTIP, HARNESSES]),
        (false, vec![SEE_YOU, HARNESSES]),
    ] {
        let cards = tell(&year.recap, year.prompts.as_ref(), due, year.today);
        let goodbye = cards.last().expect("a goodbye");
        assert_eq!(kind_of(goodbye), "goodbye");
        assert_eq!(texts(goodbye, false), want, "due: {due}");
    }
}

// ── each scene's facts, as data ─────────────────────────────────────────────

#[test]
fn each_card_hands_its_scene_its_facts() {
    let year = every_card();
    let cards = year.tell();
    let crew = vec![Family::Claude, Family::DeepSeek, Family::Glm];
    let Card::Opening(opening) = &cards[0] else {
        panic!("the opening first")
    };
    assert_eq!(opening.when, date(2026, 1, 3).and_time(time(1, 12)));
    assert_eq!(opening.model, Some(("opus 4.5".to_owned(), Family::Claude)));
    assert_eq!(opening.folder.as_deref(), Some("dotfiles"));
    let Card::Size(size) = &cards[1] else {
        panic!("the size")
    };
    assert_eq!(
        (size.tokens, size.books, size.pages, &size.families),
        (1_540_000_000, 2_402, None, &crew)
    );
    let Card::Hours(hours) = &cards[2] else {
        panic!("the hours")
    };
    assert_eq!(
        (hours.top_hour, hours.prompts, hours.latest, &hours.families),
        (3, 1_000, Some((date(2026, 11, 8), time(4, 47))), &crew)
    );
    let Card::Streak(streak) = &cards[3] else {
        panic!("the streak")
    };
    assert_eq!(
        (&streak.run, streak.active_days, &streak.families),
        (
            &Some(run(41, date(2026, 7, 1), AfterRun::Silence { days: 6 })),
            41,
            &crew
        )
    );
    let Card::Day(day) = &cards[4] else {
        panic!("the day")
    };
    assert_eq!(
        (
            day.date,
            day.prompts,
            day.first,
            day.last,
            &day.by_hour,
            day.folder.as_deref(),
            &day.families
        ),
        (
            date(2026, 8, 13),
            187,
            time(10, 4),
            time(2, 31),
            &vec![(10, 187)],
            Some("tinyrender"),
            &crew
        )
    );
    let Card::Eras(eras) = &cards[5] else {
        panic!("the eras")
    };
    let era = |name: &str, model: &str, creature, months: &[u32]| Era {
        name: name.to_owned(),
        model: model.to_owned(),
        creature,
        months: months.to_vec(),
    };
    assert_eq!(
        eras.eras,
        vec![
            era("opus", "opus", Family::Claude, &[1, 2, 3]),
            era(
                "deepseek",
                "deepseek v4 pro",
                Family::DeepSeek,
                &[4, 5, 6, 7]
            ),
            era("opus", "opus 5.5", Family::Claude, &[8, 9, 10, 11, 12]),
        ]
    );
    assert_eq!(
        eras.fling,
        Some(Fling {
            model: "haiku 4.5".to_owned(),
            date: date(2026, 5, 9),
            creature: Family::Haiku,
        })
    );
    assert_eq!(&eras.families, &crew);
    let Card::Bill(bill) = &cards[6] else {
        panic!("the bill")
    };
    assert_eq!(
        (
            bill.amounts,
            bill.right,
            bill.cents,
            bill.floor,
            &bill.families
        ),
        ([1_800, 3_600, 7_200], 0, 179_042, false, &crew)
    );
    let Card::Kind(kind) = &cards[7] else {
        panic!("the type")
    };
    assert_eq!(
        kind.verdict.as_ref().map(|verdict| verdict.persona),
        Some(Persona::NightShift)
    );
    assert_eq!(kind.families, crew);
    let Card::Poster(poster) = &cards[8] else {
        panic!("the poster")
    };
    assert_eq!(
        poster,
        &Poster {
            persona: Some(Persona::NightShift),
            tokens: Some(1_540_000_000),
            prompts: Some(9_214),
            streak: Some(41),
            day: Some(date(2026, 8, 13)),
            model: Some(("opus 5.5".to_owned(), Family::Claude)),
            speed: Some(517),
            folders: vec![
                "tinyrender".to_owned(),
                "dotfiles".to_owned(),
                "homelab".to_owned()
            ],
            shares: poster.shares.clone(),
            families: crew.clone(),
            lines: poster.lines.clone(),
        }
    );
    let Card::Goodbye(goodbye) = &cards[9] else {
        panic!("the goodbye")
    };
    assert_eq!(goodbye.families, crew);
}

#[test]
fn the_day_card_keeps_every_hour_empty_ones_between_included() {
    let mut year = every_card();
    let multi = vec![(10, 40), (11, 0), (12, 80), (13, 0), (14, 67)];
    year.prompts
        .as_mut()
        .expect("prompts")
        .busiest_evening
        .as_mut()
        .expect("evening")
        .by_hour = multi.clone();
    let cards = year.tell();
    let Card::Day(day) = &cards[4] else {
        panic!("the day")
    };
    assert_eq!(day.by_hour, multi);
    assert_eq!(
        day.families,
        vec![Family::Claude, Family::DeepSeek, Family::Glm]
    );
}

#[test]
fn a_poster_without_a_figure_leaves_it_out_and_a_streak_counts_from_two_days() {
    let year = quiet();
    let cards = year.tell();
    let Some(Card::Poster(poster)) = cards.iter().find(|card| kind_of(card) == "poster") else {
        panic!("a poster")
    };
    assert_eq!(
        (
            poster.persona,
            poster.tokens,
            poster.prompts,
            poster.streak,
            poster.speed
        ),
        (None, Some(300_000), Some(12), Some(2), None)
    );
    assert_eq!(poster.folders, Vec::<String>::new());
    assert_eq!(
        poster.model,
        Some(("sonnet 4.6".to_owned(), Family::Claude))
    );
    assert_eq!(poster.day, Some(date(2026, 3, 14)));
    let mut one_day = quiet();
    if let Some(prompts) = one_day.prompts.as_mut() {
        prompts.longest_run = Some(run(1, date(2026, 3, 14), AfterRun::Silence { days: 3 }));
    }
    let cards = one_day.tell();
    let Some(Card::Poster(poster)) = cards.iter().find(|card| kind_of(card) == "poster") else {
        panic!("a poster")
    };
    assert_eq!(poster.streak, None);
    let poster_of = |year: Year| -> Poster {
        year.tell()
            .into_iter()
            .find_map(|card| match card {
                Card::Poster(poster) => Some(poster),
                _ => None,
            })
            .expect("a poster")
    };
    let codex = poster_of(codex_only());
    assert_eq!(
        (
            codex.persona,
            codex.tokens,
            codex.prompts,
            codex.streak,
            codex.day,
            codex.model,
            codex.speed,
            codex.folders
        ),
        (
            Some(Persona::Weekender),
            None,
            Some(120),
            Some(3),
            Some(date(2026, 12, 1)),
            None,
            None,
            Vec::new()
        )
    );
    let only_tokens = poster_of(tokens_only());
    assert_eq!(
        (
            only_tokens.persona,
            only_tokens.tokens,
            only_tokens.prompts,
            only_tokens.streak,
            only_tokens.day,
            only_tokens.model,
            only_tokens.speed,
            only_tokens.folders
        ),
        (
            None,
            Some(3_100_000),
            None,
            None,
            None,
            Some(("glm 4.7".to_owned(), Family::Glm)),
            None,
            Vec::new()
        )
    );
}

#[test]
fn guests_wear_their_own_tints_and_families_come_most_tokens_first() {
    let year = no_claude();
    let cards = year.tell();
    let Card::Size(Size { families, .. }) = &cards[1] else {
        panic!("the size")
    };
    // gemini and kimi are guests, tinted in name order.
    assert_eq!(
        families,
        &vec![
            Family::DeepSeek,
            Family::Qwen,
            Family::Gpt,
            Family::Guest(1),
            Family::Guest(0)
        ]
    );
    let Card::Eras(eras) = &cards[5] else {
        panic!("the eras")
    };
    assert_eq!(
        eras.fling.as_ref().map(|fling| fling.creature),
        Some(Family::Guest(0))
    );
    let Card::Day(Day { folder, .. }) = &cards[4] else {
        panic!("the day")
    };
    assert_eq!(folder, &None);
    let Card::Hours(Hours { latest, .. }) = &cards[2] else {
        panic!("the hours")
    };
    assert_eq!(latest, &None);
    let Card::Streak(Streak { run, .. }) = &cards[3] else {
        panic!("the streak")
    };
    assert_eq!(
        run.as_ref().map(|run| run.then),
        Some(AfterRun::Silence { days: 2 })
    );
}

// ── a year seen after its end ───────────────────────────────────────────────

#[test]
fn opened_in_january_no_line_says_this_year_and_in_december_they_do() {
    for year in [seen_in_january(), quiet_in_january()] {
        let told: Vec<String> = year
            .tell()
            .iter()
            .flat_map(|card| texts(card, false))
            .collect();
        assert!(
            told.iter().all(|text| !text.contains("this year")),
            "{}: {told:?}",
            year.name
        );
    }
    let (recap, prompts) = january_year(december());
    let told: Vec<String> = tell(&recap, Some(&prompts), false, december())
        .iter()
        .flat_map(|card| texts(card, false))
        .collect();
    for line in ["3 of us took turns this year.", "40 days this year"] {
        assert!(told.contains(&line.to_owned()), "{line} in {told:?}");
    }
    let collector = six_models();
    let prompts = YearPrompts {
        total: 100,
        by_hour: hours(&[(14, 100)]),
        by_day: BTreeMap::from([(date(2026, 3, 2), 100)]),
        ..no_prompts()
    };
    let january = date(2027, 1, 2);
    let told: Vec<String> = tell(
        &Recap::build(&ledger(&collector), None, None, 2026, january),
        Some(&prompts),
        false,
        january,
    )
    .iter()
    .flat_map(|card| texts(card, false))
    .collect();
    assert!(told.contains(&"7 models in 2026".to_owned()), "{told:?}");
}
