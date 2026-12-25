//! What one year's story says: which cards it holds, every sentence they say,
//! and the facts each scene draws. This is the one place figures become
//! words. The only text in a card that did not come from here is a folder's
//! or a model's name; a prompt's own text never reaches this module.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{Datelike as _, NaiveDate, NaiveTime, Timelike as _, Weekday};

use super::names::{Cast, Name, article, visible};
use super::story::{
    Bill, Card, Day, Era, Eras, FLOORS, Family, Fling, Goodbye, Hours, Kind, Opening, Persona,
    Poster, Sentence, Share, Size, Streak, Tone, Verdict, floors,
};
use super::{ModelCost, Recap};
use crate::prompt_log::{AfterRun, FolderName, Word, YearPrompts};

/// Tokens in one reading of the lord of the rings.
const BOOK: u64 = 641_000;
/// Tokens on one page.
const PAGE: u64 = 400;
/// Prompts a year needs before its hours and its type are told.
const BUSY_YEAR: u64 = 50;
/// Days in a row that make a streak.
const STREAK_DAYS: u64 = 3;
/// Days in a row that make a marathoner.
const MARATHON_DAYS: u64 = 30;
/// Prompts that make a day worth its own card.
const BUSY_DAY: u64 = 10;
/// Months a top model needs before the eras are told.
const ERA_MONTHS: usize = 2;
/// The cheapest year the bill asks about, in cents.
const BILL_CENTS: u64 = 100;
/// A median pause between prompts under this makes a speedrunner.
const SPEEDRUN: Duration = Duration::from_secs(60);
/// The hours a prompt counts as typed at night (22:00 to 04:59) and early
/// (05:00 to 08:59).
const NIGHT_HOURS: [usize; 7] = [22, 23, 0, 1, 2, 3, 4];
const EARLY_HOURS: [usize; 4] = [5, 6, 7, 8];

const PROTIP: &str = "protip: put \"cleanupPeriodDays\": 3650 in ~/.claude/settings.json, so the next one gets every token.";
const HARNESSES: &str = "more harnesses get full support in upcoming clauth versions.";

/// The story of `recap`'s year: its cards in order, none for a year with
/// neither a prompt nor a token. `prompts` are the year's prompt counts, if
/// any were read; `protip` says whether the goodbye carries the protip; the
/// story is told on the local date `today`.
pub(crate) fn tell(
    recap: &Recap,
    prompts: Option<&YearPrompts>,
    protip: bool,
    today: NaiveDate,
) -> Vec<Card> {
    let year = Year::of(recap, prompts, today);
    if year.prompts.is_none() && recap.tokens == 0 {
        return Vec::new();
    }
    let opening = year.opening();
    let mut cards = Vec::new();
    let after_opening = opening.is_some();
    cards.extend(opening.map(Card::Opening));
    cards.extend(year.size(after_opening).map(Card::Size));
    cards.extend(year.hours().map(Card::Hours));
    cards.extend(year.streak().map(Card::Streak));
    cards.extend(year.day().map(Card::Day));
    cards.extend(year.eras().map(Card::Eras));
    cards.extend(year.bill().map(Card::Bill));
    let verdict = year.verdict();
    let persona = verdict.as_ref().map(|verdict| verdict.persona);
    cards.push(Card::Kind(year.kind(verdict)));
    cards.push(Card::Poster(year.poster(persona)));
    cards.push(Card::Goodbye(year.goodbye(protip)));
    cards
}

/// A model as the story counts it: every id with one readable name.
struct Model {
    name: Name,
    tokens: u64,
    days: BTreeMap<NaiveDate, u64>,
    /// Some id of it has no known price.
    unpriced: bool,
}

/// Everything the cards are told from.
struct Year<'a> {
    year: i32,
    recap: &'a Recap,
    /// `None` without a prompt in the year.
    prompts: Option<&'a YearPrompts>,
    /// Most tokens first, then name order.
    models: Vec<Model>,
    /// Each family and its tokens, most first, then name order.
    families: Vec<(String, u64)>,
    cast: Cast,
    /// Opened after the year has ended.
    over: bool,
}

impl<'a> Year<'a> {
    fn of(recap: &'a Recap, prompts: Option<&'a YearPrompts>, today: NaiveDate) -> Self {
        let mut by_name: BTreeMap<String, Model> = BTreeMap::new();
        for recap_model in &recap.models {
            let Some(name) = Name::of(&recap_model.model) else {
                continue;
            };
            let model = by_name
                .entry(name.readable.clone())
                .or_insert_with(|| Model {
                    name,
                    tokens: 0,
                    days: BTreeMap::new(),
                    unpriced: false,
                });
            model.tokens = model.tokens.saturating_add(recap_model.tokens);
            for (date, tokens) in &recap_model.days {
                let day = model.days.entry(*date).or_default();
                *day = day.saturating_add(*tokens);
            }
            model.unpriced |= matches!(recap_model.cost, Some(ModelCost::Unpriced));
        }
        let mut models: Vec<Model> = by_name.into_values().collect();
        models.sort_by(|a, b| {
            b.tokens
                .cmp(&a.tokens)
                .then_with(|| a.name.readable.cmp(&b.name.readable))
        });
        let mut by_family: BTreeMap<&str, u64> = BTreeMap::new();
        for model in &models {
            let family = by_family.entry(&model.name.family).or_default();
            *family = family.saturating_add(model.tokens);
        }
        let mut families: Vec<(String, u64)> = by_family
            .into_iter()
            .map(|(family, tokens)| (family.to_owned(), tokens))
            .collect();
        families.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let cast = Cast::of(families.iter().map(|(family, _)| family.as_str()));
        Self {
            year: recap.year,
            recap,
            prompts: prompts.filter(|prompts| prompts.total > 0),
            models,
            families,
            cast,
            over: today.year() > recap.year,
        }
    }

    /// The creature that plays `name`.
    fn creature(&self, name: &Name) -> Family {
        name.creature
            .or_else(|| self.cast.creature(&name.family))
            // Every family the story ran is in its cast; a guest is all any
            // other family could be.
            .unwrap_or(Family::Guest(0))
    }

    /// The families the user ran, most tokens first, as the creatures that
    /// play them.
    fn crew(&self) -> Vec<Family> {
        self.families
            .iter()
            .filter_map(|(family, _)| self.cast.creature(family))
            .collect()
    }

    /// `this year`, or `in <year>` once the year has ended.
    fn this_year(&self) -> String {
        if self.over {
            format!("in {}", self.year)
        } else {
            "this year".to_owned()
        }
    }

    /// Whether `part` of the year's tokens is `pct` percent of them or more;
    /// never for a year without tokens.
    fn token_share(&self, part: u64, pct: u64) -> bool {
        self.recap.tokens > 0 && at_least(part, self.recap.tokens, pct)
    }

    fn opening(&self) -> Option<Opening> {
        let prompts = self.prompts?;
        let first = prompts.first.as_ref()?;
        let folder = shown(first.folder.as_ref());
        let model = self
            .top_on(first.date)
            .map(|model| (model.name.readable.clone(), self.creature(&model.name)));
        let lead = if prompts.logs_start_earlier {
            format!("it started on {}, at ", mon_d(first.date))
        } else {
            format!("the first thing i remember is {}, ", mon_d(first.date))
        };
        let said = Sentence::default()
            .say(&lead, Tone::Cream)
            .say(&clock(first.time), Tone::Gold)
            .say(
                &format!(" in the {}.", part_of_day(first.time.hour())),
                Tone::Cream,
            );
        let mut lines = vec![said];
        match (&model, folder) {
            (Some((name, creature)), Some(folder)) => lines.push(
                with_folder(
                    Sentence::default()
                        .say("you, ", Tone::Moon)
                        .say(name, Tone::Family(*creature))
                        .say(", and ", Tone::Moon),
                    folder,
                    true,
                )
                .say(".", Tone::Gold),
            ),
            (Some((name, creature)), None) => lines.push(
                Sentence::default()
                    .say("you and ", Tone::Moon)
                    .say(name, Tone::Family(*creature))
                    .say(".", Tone::Moon),
            ),
            (None, Some(folder)) => lines.push(
                with_folder(
                    Sentence::default().say("you and ", Tone::Moon),
                    folder,
                    true,
                )
                .say(".", Tone::Gold),
            ),
            (None, None) => {}
        }
        Some(Opening {
            when: first.date.and_time(first.time),
            model,
            folder: folder.map(|folder| folder.as_str().to_owned()),
            lines,
        })
    }

    /// The model with the most tokens on the ledger day `date`, the first by
    /// name among equals; `None` when that day has none.
    fn top_on(&self, date: NaiveDate) -> Option<&Model> {
        self.models
            .iter()
            .filter_map(|model| Some((model, *model.days.get(&date)?)))
            .filter(|(_, tokens)| *tokens > 0)
            .fold(None::<(&Model, u64)>, |best, (model, tokens)| match best {
                Some((_, most)) if most > tokens => best,
                Some((top, most)) if most == tokens && top.name.readable < model.name.readable => {
                    best
                }
                _ => Some((model, tokens)),
            })
            .map(|(model, _)| model)
    }

    fn size(&self, after_opening: bool) -> Option<Size> {
        let tokens = self.recap.tokens;
        if tokens == 0 {
            return None;
        }
        // Token days are UTC and the prompt's day is local, so a day one
        // before the prompt's day can belong to it: only two days before or
        // earlier is before the opening.
        let before_opening = self
            .prompts
            .and_then(|prompts| prompts.first.as_ref())
            .is_some_and(|first| {
                self.recap.days.iter().any(|day| {
                    day.tokens > 0 && day.date.succ_opt().is_some_and(|next| next < first.date)
                })
            });
        let lead = if after_opening && !before_opening {
            "since then, you fed us "
        } else {
            "you fed us "
        };
        let fed = Sentence::default()
            .say(lead, Tone::Cream)
            .say(&tokens_text(tokens), Tone::Gold)
            .say(
                &format!(" {}.", noun(tokens, "token", "tokens")),
                Tone::Cream,
            );
        let books = nearest(tokens, BOOK);
        let (pages, read) = if tokens < BOOK {
            let pages = nearest(tokens, PAGE).max(1);
            let read = Sentence::default()
                .say("that's ", Tone::Mint)
                .say(&count_text(pages), Tone::Gold)
                .say(
                    &format!(" {} of reading together.", noun(pages, "page", "pages")),
                    Tone::Mint,
                );
            (Some(pages), read)
        } else if books == 1 {
            let read =
                Sentence::default().say("that's the lord of the rings, about once.", Tone::Mint);
            (None, read)
        } else {
            let read = Sentence::default()
                .say("that's the lord of the rings, about ", Tone::Mint)
                .say(&count_text(books), Tone::Gold)
                .say(" times.", Tone::Mint);
            (None, read)
        };
        Some(Size {
            tokens,
            books: if tokens < BOOK { 0 } else { books },
            pages,
            families: self.crew(),
            lines: vec![fed, read],
        })
    }

    fn hours(&self) -> Option<Hours> {
        let prompts = self.prompts.filter(|prompts| prompts.total >= BUSY_YEAR)?;
        let (top_hour, at_top) =
            (0..24u32)
                .zip(prompts.by_hour)
                .fold((0, 0), |(top, most), (hour, typed)| {
                    if typed > most {
                        (hour, typed)
                    } else {
                        (top, most)
                    }
                });
        let people = match top_hour {
            0..=4 => "most people are asleep at ",
            5..=8 => "most people are still in bed at ",
            9..=11 => "most people are on their first coffee at ",
            12..=17 => "most people are in a meeting at ",
            18..=21 => "most people are done for the day at ",
            _ => "most people are getting sleepy at ",
        };
        let asleep = Sentence::default()
            .say(people, Tone::Moon)
            .say(&hour_text(top_hour), Tone::Gold)
            .say(".", Tone::Moon);
        let typed = Sentence::default()
            .say("you typed ", Tone::Cream)
            .say(&count_text(at_top), Tone::Gold)
            .say(
                &format!(" {}.", noun(at_top, "prompt", "prompts")),
                Tone::Cream,
            );
        let latest = prompts
            .latest_night
            .as_ref()
            .map(|night| (night.evening, night.time));
        let small = latest
            .iter()
            .map(|(evening, time)| {
                Sentence::default().say(
                    &format!(
                        "up latest on {}: still going at {}",
                        mon_d(*evening),
                        clock_meridiem(*time)
                    ),
                    Tone::Moon,
                )
            })
            .collect();
        Some(Hours {
            top_hour,
            prompts: at_top,
            latest,
            families: self.crew(),
            lines: vec![asleep, typed],
            small,
        })
    }

    fn streak(&self) -> Option<Streak> {
        let prompts = self.prompts?;
        let active_days = u64::try_from(prompts.by_day.len()).unwrap_or(u64::MAX);
        let run = prompts
            .longest_run
            .clone()
            .filter(|run| run.days >= STREAK_DAYS);
        let lines = match &run {
            Some(run) => {
                let row = Sentence::default()
                    .say(&count_text(run.days), Tone::Gold)
                    .say(" days in a row.", Tone::Cream);
                let after = match run.then {
                    AfterRun::StillRunning => {
                        Some(Sentence::default().say("and it's still going.", Tone::Mint))
                    }
                    AfterRun::IntoNextYear => Some(
                        Sentence::default()
                            .say("and it ran right into ", Tone::Moon)
                            .say(&self.year.saturating_add(1).to_string(), Tone::Gold)
                            .say(".", Tone::Moon),
                    ),
                    AfterRun::Silence { days: 1 } => {
                        Some(Sentence::default().say("then exactly one day off.", Tone::Moon))
                    }
                    AfterRun::Silence { days } if days >= 2 => Some(
                        Sentence::default()
                            .say(
                                &format!("then {} days of silence.", count_text(days)),
                                Tone::Moon,
                            )
                            .say(" good.", Tone::Mint),
                    ),
                    // A run that ends is followed by at least one quiet day.
                    AfterRun::Silence { .. } => None,
                };
                std::iter::once(row).chain(after).collect()
            }
            None => vec![
                Sentence::default()
                    .say(&count_text(active_days), Tone::Gold)
                    .say(
                        &format!(
                            " {} {}.",
                            noun(active_days, "day", "days"),
                            self.this_year()
                        ),
                        Tone::Cream,
                    )
                    .say(" you came when it mattered.", Tone::Mint),
            ],
        };
        Some(Streak {
            run,
            active_days,
            families: self.crew(),
            lines,
        })
    }

    fn day(&self) -> Option<Day> {
        let day = self
            .prompts?
            .busiest_evening
            .as_ref()
            .filter(|day| day.prompts >= BUSY_DAY)?;
        let folder = shown(day.folder.as_ref());
        let then = Sentence::default()
            .say("then there was ", Tone::Cream)
            .say(&format!("{}.", month_d(day.date)), Tone::Gold);
        let what = Sentence::default()
            .say(&count_text(day.prompts), Tone::Gold)
            .say(
                &format!(
                    " {}, {} to {}. what happened?",
                    noun(day.prompts, "prompt", "prompts"),
                    clock_meridiem(day.first),
                    clock_meridiem(day.last)
                ),
                Tone::Cream,
            );
        let small = folder
            .iter()
            .map(|&folder| {
                let said = Sentence::default().say("it was ", Tone::Moon);
                with_folder(said, folder, false).say(", wasn't it", Tone::Moon)
            })
            .collect();
        Some(Day {
            date: day.date,
            prompts: day.prompts,
            first: day.first,
            last: day.last,
            by_hour: day.by_hour.clone(),
            folder: folder.map(|folder| folder.as_str().to_owned()),
            families: self.crew(),
            lines: vec![then, what],
            small,
        })
    }

    fn eras(&self) -> Option<Eras> {
        // Each month's tokens by era name; a month without any has no entry.
        let mut months: BTreeMap<u32, BTreeMap<&str, u64>> = BTreeMap::new();
        for model in &self.models {
            for (date, tokens) in &model.days {
                let era = months
                    .entry(date.month())
                    .or_default()
                    .entry(&model.name.era)
                    .or_default();
                *era = era.saturating_add(*tokens);
            }
        }
        let tops: Vec<(u32, &str)> = months
            .iter()
            .filter_map(|(month, eras)| Some((*month, top_of(eras)?)))
            .collect();
        if tops.len() < ERA_MONTHS {
            return None;
        }
        let mut runs: Vec<(&str, Vec<u32>)> = Vec::new();
        for (month, era) in tops {
            match runs.last_mut() {
                Some((last, months)) if *last == era => months.push(month),
                _ => runs.push((era, vec![month])),
            }
        }
        let eras: Vec<Era> = runs
            .into_iter()
            .map(|(era, months)| self.era(era, months))
            .collect();
        let named = |era: &Era| Tone::Family(era.creature);
        let said = match eras.as_slice() {
            [only] => {
                // A line of several models goes by its own name: no one of
                // them held the whole year.
                let line_count = self
                    .models
                    .iter()
                    .filter(|model| model.name.era == only.name)
                    .count();
                let named_by = if line_count > 1 {
                    &only.name
                } else {
                    &only.model
                };
                let sole =
                    matches!(self.models.as_slice(), [model] if model.tokens == self.recap.tokens);
                let lead = if sole {
                    "one model, all year: "
                } else {
                    "month after month, "
                };
                let tail = if sole {
                    ". that's commitment."
                } else {
                    " on top. that's commitment."
                };
                Sentence::default()
                    .say(lead, Tone::Cream)
                    .say(named_by, named(only))
                    .say(tail, Tone::Cream)
            }
            [a, b] => Sentence::default()
                .say(&format!("you were {} ", article(&a.name)), Tone::Cream)
                .say(&a.name, named(a))
                .say(" person. then ", Tone::Cream)
                .say(&b.name, named(b))
                .say(" moved in.", Tone::Cream),
            [a, b, c] => {
                let moved = Sentence::default()
                    .say(&format!("you were {} ", article(&a.name)), Tone::Cream)
                    .say(&a.name, named(a))
                    .say(" person. then ", Tone::Cream)
                    .say(&b.name, named(b))
                    .say(" moved in. then ", Tone::Cream)
                    .say(&c.name, named(c));
                if c.name == a.name {
                    moved.say(" came back.", Tone::Cream)
                } else {
                    moved.say(" did.", Tone::Cream)
                }
            }
            _ => {
                let count = |mut names: Vec<&str>| {
                    names.sort_unstable();
                    names.dedup();
                    names.len()
                };
                let took = count(eras.iter().map(|era| era.name.as_str()).collect());
                let housed = floors(&eras);
                let distinct = count(housed.iter().map(|era| era.name.as_str()).collect());
                let stayed = if took > FLOORS && distinct == FLOORS {
                    format!(" these {FLOORS} stayed longest.")
                } else {
                    String::new()
                };
                Sentence::default()
                    .say(
                        &count_text(u64::try_from(took).unwrap_or(u64::MAX)),
                        Tone::Gold,
                    )
                    .say(
                        &format!(" of us took turns {}.{stayed}", self.this_year()),
                        Tone::Cream,
                    )
            }
        };
        let fling = self
            .models
            .iter()
            .filter(|model| !eras.iter().any(|era| era.name == model.name.era))
            .find_map(
                |model| match model.days.iter().collect::<Vec<_>>().as_slice() {
                    [(date, _)] => Some(Fling {
                        model: model.name.readable.clone(),
                        date: **date,
                        creature: self.creature(&model.name),
                    }),
                    _ => None,
                },
            );
        let lines = std::iter::once(said)
            .chain(fling.iter().map(|fling| {
                Sentence::default()
                    .say(&fling.model, Tone::Family(fling.creature))
                    .say(
                        &format!(
                            " got one day, {}. it still talks about you.",
                            mon_d(fling.date)
                        ),
                        Tone::Cream,
                    )
            }))
            .collect();
        Some(Eras {
            eras,
            fling,
            families: self.crew(),
            lines,
        })
    }

    /// The era named `era` over `months`, played by its model with the most
    /// tokens in them; its sign names the line when several of its models ran
    /// there, else that model.
    fn era(&self, era: &str, months: Vec<u32>) -> Era {
        let in_era = |model: &Model| {
            model
                .days
                .iter()
                .filter(|(date, _)| months.contains(&date.month()))
                .fold(0u64, |sum, (_, tokens)| sum.saturating_add(*tokens))
        };
        // The most tokens in those months, the first by name among equals.
        let top = self
            .models
            .iter()
            .filter(|model| model.name.era == era)
            .map(|model| (model, in_era(model)))
            .max_by(|(a, a_tokens), (b, b_tokens)| {
                a_tokens
                    .cmp(b_tokens)
                    .then_with(|| b.name.readable.cmp(&a.name.readable))
            });
        let line_model_count = self
            .models
            .iter()
            .filter(|model| model.name.era == era && in_era(model) > 0)
            .count();
        Era {
            name: era.to_owned(),
            model: top
                .filter(|_| line_model_count == 1)
                .map_or_else(|| era.to_owned(), |(model, _)| model.name.readable.clone()),
            creature: top.map_or(Family::Guest(0), |(model, _)| self.creature(&model.name)),
            months,
        }
    }

    fn bill(&self) -> Option<Bill> {
        let cost = self.recap.cost?;
        let cents = to_cents(cost.usd);
        if cents < BILL_CENTS {
            return None;
        }
        let (amounts, right) = guesses(cents, self.year);
        let floor = cost.floor();
        let unpriced = self.models.iter().filter(|model| model.unpriced).count();
        let unpriced = u64::try_from(unpriced).unwrap_or(u64::MAX);
        let small = if unpriced > 0 {
            let verb = if unpriced == 1 {
                " of us doesn't have a price"
            } else {
                " of us don't have a price"
            };
            vec![
                Sentence::default()
                    .say("at least... ", Tone::Moon)
                    .say(&count_text(unpriced), Tone::Gold)
                    .say(verb, Tone::Moon),
            ]
        } else if floor {
            vec![Sentence::default().say("at least... some days don't have a price", Tone::Moon)]
        } else {
            Vec::new()
        };
        Some(Bill {
            amounts,
            right,
            cents,
            floor,
            families: self.crew(),
            lines: vec![
                Sentence::default()
                    .say("guess what all this would cost at ", Tone::Cream)
                    .say("api prices.", Tone::Gold),
            ],
            right_said: Sentence::default().say("you know yourself.", Tone::Mint),
            wrong_said: Sentence::default().say("not even close. cute though.", Tone::Cream),
            unguessed_said: Sentence::default().say("no guess? fine. here it is:", Tone::Cream),
            small,
        })
    }

    /// The type, its traits and its facts; `None` while the year has too few
    /// prompts to tell.
    fn verdict(&self) -> Option<Verdict> {
        let prompts = self.prompts.filter(|prompts| prompts.total >= BUSY_YEAR)?;
        let total = prompts.total;
        let typed_in = |hours: &[usize]| {
            hours.iter().fold(0u64, |sum, hour| {
                sum.saturating_add(prompts.by_hour.get(*hour).copied().unwrap_or(0))
            })
        };
        let night = typed_in(&NIGHT_HOURS);
        let early = typed_in(&EARLY_HOURS);
        let weekend = prompts
            .by_day
            .iter()
            .filter(|(date, _)| matches!(date.weekday(), Weekday::Sat | Weekday::Sun))
            .fold(0u64, |sum, (_, typed)| sum.saturating_add(*typed));
        let streak = prompts.longest_run.as_ref().map_or(0, |run| run.days);
        let collected = self
            .models
            .iter()
            .filter(|model| self.token_share(model.tokens, 1))
            .count();
        let top = self.models.first();
        let gap = prompts.median_gap;
        let persona = if at_least(night, total, 30) {
            Persona::NightShift
        } else if at_least(early, total, 25) {
            Persona::EarlyBird
        } else if streak >= MARATHON_DAYS {
            Persona::Marathoner
        } else if at_least(weekend, total, 45) {
            Persona::Weekender
        } else if collected >= 6 {
            Persona::Collector
        } else if top.is_some_and(|top| self.token_share(top.tokens, 80)) {
            Persona::Loyalist
        } else if gap.is_some_and(|gap| gap < SPEEDRUN) {
            Persona::Speedrunner
        } else {
            Persona::Regular
        };

        let please = count_of(prompts, Word::Please);
        let friends = self
            .families
            .iter()
            .filter(|(_, tokens)| self.token_share(*tokens, 1))
            .count();
        let mut traits = vec![persona.tagline()];
        if top.is_some_and(|top| self.token_share(top.tokens, 60)) {
            traits.push("loyal");
        }
        if friends >= 3 {
            traits.push("brings friends");
        }
        if please == 0 {
            traits.push("never says please");
        } else if at_least(please, total, 5) {
            traits.push("says please");
        } else if !at_least(please, total, 1) {
            traits.push("almost never says please");
        }
        let traits = Sentence::default().say(&traits.join(", "), Tone::Moon);

        let figure = |figure: String, rest: String| {
            Sentence::default()
                .say(&figure, Tone::Gold)
                .say(&rest, Tone::Cream)
        };
        let own = match persona {
            Persona::NightShift => {
                figure(percent(night, total), " of prompts after sunset".to_owned())
            }
            Persona::EarlyBird => {
                figure(percent(early, total), " of prompts before 9am".to_owned())
            }
            Persona::Marathoner => figure(count_text(streak), " days in a row".to_owned()),
            Persona::Weekender => figure(
                percent(weekend, total),
                " of prompts on weekends".to_owned(),
            ),
            Persona::Collector => {
                let models = u64::try_from(self.models.len()).unwrap_or(u64::MAX);
                figure(
                    count_text(models),
                    format!(" {} {}", noun(models, "model", "models"), self.this_year()),
                )
            }
            Persona::Loyalist => match top {
                Some(top) => Sentence::default()
                    .say(&percent(top.tokens, self.recap.tokens), Tone::Gold)
                    .say(" of your tokens on ", Tone::Cream)
                    .say(&top.name.readable, Tone::Family(self.creature(&top.name))),
                None => Sentence::default(),
            },
            Persona::Speedrunner => {
                let seconds = gap.map_or(0, |gap| gap.as_secs());
                figure(
                    count_text(seconds),
                    format!(" {} between prompts", noun(seconds, "second", "seconds")),
                )
            }
            Persona::Regular => {
                let days = u64::try_from(prompts.by_day.len()).unwrap_or(u64::MAX);
                figure(
                    count_text(days),
                    format!(" {} {}", noun(days, "day", "days"), self.this_year()),
                )
            }
        };
        let catchphrase = Word::ALL
            .into_iter()
            .map(|word| (word, count_of(prompts, word)))
            .fold(None::<(Word, u64)>, |best, (word, said)| match best {
                Some((_, most)) if most >= said => best,
                _ if said > 0 => Some((word, said)),
                _ => best,
            })
            .map(|(word, said)| {
                Sentence::default()
                    .say(&format!("catchphrase: {}, ", spelling(word)), Tone::Cream)
                    .say(&count_text(said), Tone::Gold)
                    .say(&format!(" {}", noun(said, "time", "times")), Tone::Cream)
            });
        let pleases = Sentence::default()
            .say("said please ", Tone::Cream)
            .say(&count_text(please), Tone::Gold)
            .say(
                &format!(" {} in ", noun(please, "time", "times")),
                Tone::Cream,
            )
            .say(&count_text(total), Tone::Gold)
            .say(
                &format!(" {}", noun(total, "prompt", "prompts")),
                Tone::Cream,
            );
        Some(Verdict {
            persona,
            traits,
            facts: std::iter::once(own)
                .chain(catchphrase)
                .chain([pleases])
                .collect(),
        })
    }

    fn kind(&self, verdict: Option<Verdict>) -> Kind {
        let lines = if verdict.is_some() {
            Sentence::default()
                .say("so. we ", Tone::Cream)
                .say("figured you out.", Tone::Gold)
        } else {
            Sentence::default().say(
                "it's early. come back next year and we'll know.",
                Tone::Mint,
            )
        };
        Kind {
            verdict,
            families: self.crew(),
            lines: vec![lines],
        }
    }

    fn poster(&self, persona: Option<Persona>) -> Poster {
        let said = Sentence::default()
            .say(&self.year.to_string(), Tone::Gold)
            .say(", in context.", Tone::Cream);
        let prompts = self.prompts;
        Poster {
            persona,
            tokens: Some(self.recap.tokens).filter(|tokens| *tokens > 0),
            prompts: prompts.map(|prompts| prompts.total),
            streak: prompts
                .and_then(|prompts| prompts.longest_run.as_ref())
                .map(|run| run.days)
                .filter(|days| *days >= 2),
            day: prompts
                .and_then(|prompts| prompts.busiest_evening.as_ref())
                .map(|day| day.date),
            model: self
                .models
                .first()
                .map(|model| (model.name.readable.clone(), self.creature(&model.name))),
            speed: self
                .recap
                .speed
                .as_ref()
                .and_then(|speed| speed.peak)
                .map(|peak| to_whole(peak.rate)),
            folders: prompts
                .into_iter()
                .flat_map(|prompts| &prompts.folders)
                .filter_map(|(folder, _)| shown(Some(folder)))
                .map(|folder| folder.as_str().to_owned())
                .take(3)
                .collect(),
            shares: self
                .families
                .iter()
                .filter(|(_, tokens)| *tokens > 0)
                .map(|(family, tokens)| Share {
                    family: family.clone(),
                    creature: self.cast.creature(family).unwrap_or(Family::Guest(0)),
                    tokens: *tokens,
                })
                .collect(),
            families: self.crew(),
            lines: vec![said],
        }
    }

    fn goodbye(&self, protip: bool) -> Goodbye {
        let small = protip
            .then_some(PROTIP)
            .into_iter()
            .chain([HARNESSES])
            .map(|line| Sentence::default().say(line, Tone::Moon))
            .collect();
        Goodbye {
            year: self.year,
            families: self.crew(),
            lines: vec![
                Sentence::default()
                    .say("to be ", Tone::Cream)
                    .say("compacted...", Tone::Gold),
            ],
            small,
        }
    }
}

/// A folder as a card says it; `None` for a name that shows nothing.
fn shown(folder: Option<&FolderName>) -> Option<&FolderName> {
    folder.filter(|folder| visible(folder.as_str()))
}

/// `said` followed by `folder` in `Tone::Gold`: `a folder called <name>` when
/// `called`, `your home folder` for the home folder, `<name>` otherwise.
fn with_folder(said: Sentence, folder: &FolderName, called: bool) -> Sentence {
    if folder.is_home() {
        said.home_folder(Tone::Gold)
    } else if called {
        said.called_folder(folder.as_str(), Tone::Gold)
    } else {
        said.folder(folder.as_str(), Tone::Gold)
    }
}

/// The era with the most tokens, the first by name among equals.
fn top_of<'e>(eras: &BTreeMap<&'e str, u64>) -> Option<&'e str> {
    eras.iter()
        .filter(|(_, tokens)| **tokens > 0)
        .fold(None::<(&str, u64)>, |best, (era, tokens)| match best {
            Some((_, most)) if most >= *tokens => best,
            _ => Some((era, *tokens)),
        })
        .map(|(era, _)| era)
}

/// Whether `part` is `pct` percent of `whole` or more, on the exact counts.
fn at_least(part: u64, whole: u64, pct: u64) -> bool {
    u128::from(part) * 100 >= u128::from(whole) * u128::from(pct)
}

/// `part` of `whole` as a whole percent, a half rounding up: `43%`.
fn percent(part: u64, whole: u64) -> String {
    let whole = u128::from(whole.max(1));
    let pct = (u128::from(part) * 200 + whole) / (2 * whole);
    format!("{pct}%")
}

/// `n / per` to the nearest whole, a half rounding up.
fn nearest(n: u64, per: u64) -> u64 {
    let per = u128::from(per.max(1));
    u64::try_from((u128::from(n) + per / 2) / per).unwrap_or(u64::MAX)
}

fn count_of(prompts: &YearPrompts, word: Word) -> u64 {
    prompts
        .words
        .iter()
        .find(|(counted, _)| *counted == word)
        .map_or(0, |(_, typed)| *typed)
}

/// How a counted word is written on a card.
fn spelling(word: Word) -> &'static str {
    match word {
        Word::Please => "please",
        Word::Thanks => "thanks",
        Word::Continue => "continue",
        Word::Hi => "hi",
        Word::Wtf => "wtf",
    }
}

/// `one` for 1, `many` for any other count.
fn noun<'w>(n: u64, one: &'w str, many: &'w str) -> &'w str {
    if n == 1 { one } else { many }
}

fn to_cents(usd: f64) -> u64 {
    to_whole(usd * 100.0)
}

/// A non-negative amount to the nearest whole; anything else is 0.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the cast saturates, and an amount past u64 is no amount a year spends"
)]
fn to_whole(amount: f64) -> u64 {
    amount.round() as u64
}

/// The bill's three amounts in whole dollars, rising, and the place of the
/// year's cost among them. The cost is rounded to two significant digits; the
/// others are at most half or at least double it, rounded down or up to as
/// many digits, so none looks more exact. Where the cost sits follows the
/// cents of the year's data, so it is the same every time the same year is
/// told.
fn guesses(cents: u64, year: i32) -> ([u64; 3], usize) {
    let unit = digits_unit(cents / 100).saturating_mul(100);
    let right = (cents.saturating_add(unit / 2) / unit).saturating_mul(unit) / 100;
    let down = |v: u64| v / digits_unit(v) * digits_unit(v);
    let up = |v: u64| v.div_ceil(digits_unit(v)).saturating_mul(digits_unit(v));
    let (half, quarter) = (down(right / 2), down(right / 4));
    let (double, quadruple) = (up(right.saturating_mul(2)), up(right.saturating_mul(4)));
    // The cost can sit lowest always, and higher only where the amounts under
    // it are a dollar or more.
    let places: Vec<usize> = [(0, true), (1, half >= 1), (2, quarter >= 1)]
        .into_iter()
        .filter_map(|(place, open)| open.then_some(place))
        .collect();
    let seed = cents.wrapping_add(u64::from(year.unsigned_abs()));
    let len = u64::try_from(places.len()).unwrap_or(1);
    let at = usize::try_from(seed % len)
        .ok()
        .and_then(|i| places.get(i).copied())
        .unwrap_or(0);
    let amounts = match at {
        0 => [right, double, quadruple],
        1 => [half, right, double],
        _ => [quarter, half, right],
    };
    (amounts, at)
}

/// The step that keeps `v` at two significant digits: 1 under 100, 10 under
/// 1 000, and so on.
fn digits_unit(v: u64) -> u64 {
    let digits = v.checked_ilog10().unwrap_or(0) + 1;
    10u64.saturating_pow(digits.saturating_sub(2))
}

/// A token count to three significant digits and its unit: `412`, `12.3k`,
/// `3.1M`, `1.54B`.
pub(crate) fn tokens_text(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let n = u128::from(n);
    let mut exp = n.ilog10();
    let step = 10u128.pow(exp - 2);
    let mut kept = (n + step / 2) / step;
    if kept >= 1_000 {
        kept /= 10;
        exp += 1;
    }
    // Past the largest unit the whole part grows instead.
    let units = ["k", "M", "B", "T"];
    let thousands = usize::try_from(exp / 3).map_or(units.len(), |t| t.min(units.len()));
    let digits = format!(
        "{kept}{}",
        "0".repeat(usize::try_from(exp - 2).unwrap_or(0))
    );
    let (int, frac) = digits.split_at(digits.len() - 3 * thousands);
    let frac = frac.trim_end_matches('0');
    let unit = units[thousands - 1];
    if frac.is_empty() {
        format!("{int}{unit}")
    } else {
        format!("{int}.{frac}{unit}")
    }
}

/// A count with thousands separators: `9,214`.
pub(crate) fn count_text(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A clock time on the 12-hour clock without am or pm: `1:12`, `10:04`.
pub(crate) fn clock(time: NaiveTime) -> String {
    let (_, hour) = time.hour12();
    format!("{hour}:{:02}", time.minute())
}

/// A clock time on the 12-hour clock with `am` or `pm` right behind it:
/// `4:59am`, `9:21pm`, `12:05am`, `12:05pm`.
pub(crate) fn clock_meridiem(time: NaiveTime) -> String {
    let (pm, hour) = time.hour12();
    format!(
        "{hour}:{:02}{}",
        time.minute(),
        if pm { "pm" } else { "am" }
    )
}

/// An hour as a sentence says it: `3am`, `10pm`, `noon`, `midnight`.
pub(crate) fn hour_text(hour: u32) -> String {
    match hour {
        0 => "midnight".to_owned(),
        12 => "noon".to_owned(),
        1..=11 => format!("{hour}am"),
        _ => format!("{}pm", hour - 12),
    }
}

/// The part of the day an hour falls in.
fn part_of_day(hour: u32) -> &'static str {
    match hour {
        18.. => "evening",
        12..=17 => "afternoon",
        _ => "morning",
    }
}

/// A date as `jan 3`.
pub(crate) fn mon_d(date: NaiveDate) -> String {
    date.format("%b %-d").to_string().to_ascii_lowercase()
}

/// A date as `august 13`.
pub(crate) fn month_d(date: NaiveDate) -> String {
    date.format("%B %-d").to_string().to_ascii_lowercase()
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_wrapped_script.rs"]
mod tests;
