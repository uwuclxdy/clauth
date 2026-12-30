//! What the database keeps about usage.
//!
//! | table | key | value |
//! |---|---|---|
//! | `usage.accounts` | the account | a [`KeptAccount`] |
//! | `usage.spends` | the profile | which accounts it spends |
//! | `usage.readings` | the series and the time | value, end of the window, source, came along |
//! | `usage.hours` | the series and the hour | a [`Sum`] |
//! | `usage.days` | the series and the day, `20261230` | a [`Sum`], and the time zone of the day |
//!
//! The three series are plain numbers, because there are many of them. A reading, its hour and its
//! day come in one commit, so what is too old only has to go.

use std::collections::BTreeMap;

use jiff::civil;
use redb::{
    ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, TableHandle,
    Value as RedbValue, WriteTransaction,
};

use super::{Database, seal, unseal};
use crate::{
    store::Error,
    types::{
        common::{Date, Id, Number, Time},
        private::{KeptAccount, KeptUsage, Point, Spends, Sum, UsageRow},
        profile::ProfileId,
    },
};

/// First, last, highest and spent, and when the last one was read.
type SumRow = (f64, f64, f64, f64, i64);
/// The value, the end of its window, the source, and whether it came along with a session's reply.
type ReadingRow<'a> = (f64, Option<i64>, &'a str, bool);

const ACCOUNTS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("usage.accounts");
const SPENDS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("usage.spends");
const READINGS: TableDefinition<'_, (u32, i64), ReadingRow<'_>> =
    TableDefinition::new("usage.readings");
const HOURS: TableDefinition<'_, (u32, i64), SumRow> = TableDefinition::new("usage.hours");
const DAYS: TableDefinition<'_, (u32, i64), (SumRow, &str)> = TableDefinition::new("usage.days");

const HOUR_MS: i64 = 3_600_000;

/// How many old rows go in one commit. That takes a few milliseconds, and others write in between.
const PIECE: usize = 2_000;

/// A part of the time for which a history is asked.
#[derive(Debug, Clone, Copy)]
pub enum Span {
    /// By the hour, from the first moment until before the second.
    Hours(Time, Time),
    /// By the day, both counted.
    Days(Date, Date),
}

/// What is known of one figure over time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// One of the profiles that have it, `None` when none is left.
    pub profile: Option<ProfileId>,
    pub figure: Id,
    /// The vendor of the account, and at how many this profile spends.
    pub vendor: String,
    pub vendors: usize,
    /// The value that was read last.
    pub last: Number,
    /// By the day each has its day.
    pub sums: Vec<(Option<Date>, Sum)>,
}

/// Makes the tables that are not there.
pub(super) fn create(transaction: &WriteTransaction) -> Result<(), redb::Error> {
    transaction.open_table(ACCOUNTS)?;
    transaction.open_table(SPENDS)?;
    transaction.open_table(READINGS)?;
    transaction.open_table(HOURS)?;
    transaction.open_table(DAYS)?;
    Ok(())
}

/// The names of the tables.
pub(super) fn names() -> [String; 5] {
    [
        ACCOUNTS.name().to_owned(),
        SPENDS.name().to_owned(),
        READINGS.name().to_owned(),
        HOURS.name().to_owned(),
        DAYS.name().to_owned(),
    ]
}

fn day_number(day: Date) -> i64 {
    let (year, month, day) = (day.0.year(), day.0.month(), day.0.day());
    i64::from(year) * 10_000 + i64::from(month) * 100 + i64::from(day)
}

fn day_of(number: i64) -> Option<Date> {
    let part = |number: i64| i8::try_from(number % 100).ok();
    let year = i16::try_from(number / 10_000).ok()?;
    let day = civil::Date::new(year, part(number / 100)?, part(number)?);
    day.ok().map(Date)
}

fn row_of(sum: &Sum) -> SumRow {
    let [first, last, highest, spent] =
        [sum.first, sum.last, sum.highest, sum.spent].map(Number::get);
    (first, last, highest, spent, sum.at.as_millis())
}

fn sum_of((first, last, highest, spent, at): SumRow) -> Option<Sum> {
    Some(Sum {
        at: Time::from_millis(at)?,
        first: Number::new(first)?,
        last: Number::new(last)?,
        highest: Number::new(highest)?,
        spent: Number::new(spent)?,
    })
}

pub(super) fn write(transaction: &WriteTransaction, row: &UsageRow) -> Result<(), redb::Error> {
    match row {
        UsageRow::Account(key, None) => {
            transaction.open_table(ACCOUNTS)?.remove(key.as_str())?;
        }
        UsageRow::Account(key, Some(account)) => {
            let body = seal(account)?;
            let mut accounts = transaction.open_table(ACCOUNTS)?;
            accounts.insert(key.as_str(), body.as_slice())?;
        }
        UsageRow::Spends(profile, spends) => {
            let mut table = transaction.open_table(SPENDS)?;
            if spends.is_empty() {
                table.remove(profile.as_str())?;
            } else {
                let body = seal(spends)?;
                table.insert(profile.as_str(), body.as_slice())?;
            }
        }
        UsageRow::Point(series, point) => {
            let resets_at = point.resets_at.map(Time::as_millis);
            let source = point.source.as_str();
            let value = (point.value.get(), resets_at, source, point.along);
            let mut readings = transaction.open_table(READINGS)?;
            readings.insert((*series, point.at.as_millis()), value)?;
        }
        UsageRow::Hour(series, hour, sum) => {
            let mut hours = transaction.open_table(HOURS)?;
            hours.insert((*series, hour.as_millis()), row_of(sum))?;
        }
        UsageRow::Day(series, day, zone, sum) => {
            let mut days = transaction.open_table(DAYS)?;
            days.insert((*series, day_number(*day)), (row_of(sum), zone.as_str()))?;
        }
    }
    Ok(())
}

type Accounts = BTreeMap<String, KeptAccount>;
type EverySpends = BTreeMap<ProfileId, Vec<Spends>>;

fn accounts(transaction: &ReadTransaction) -> Result<(Accounts, EverySpends), redb::Error> {
    let mut accounts = Accounts::new();
    for row in transaction.open_table(ACCOUNTS)?.iter()? {
        let (key, body) = row?;
        accounts.extend(unseal(body.value()).map(|body| (key.value().to_owned(), body)));
    }
    let mut every = EverySpends::new();
    for row in transaction.open_table(SPENDS)?.iter()? {
        let (profile, body) = row?;
        if let (Ok(profile), Some(spends)) = (ProfileId::new(profile.value()), unseal(body.value()))
        {
            every.insert(profile, spends);
        }
    }
    Ok((accounts, every))
}

/// What an engine begins with.
pub(super) fn load(transaction: &ReadTransaction, now: Time) -> Result<KeptUsage, redb::Error> {
    let (accounts, spends) = accounts(transaction)?;
    let readings = transaction.open_table(READINGS)?;
    let mut kept = KeptUsage::default();
    let every = accounts.values().flat_map(|account| &account.figures);
    for series in every.filter_map(|figure| figure.series.as_ref()) {
        // A rate looks back an hour, one of a balance a day, and the open hours are worked out too.
        let back = if series.counts_left { 24 } else { 1 } * HOUR_MS;
        let oldest = now.as_millis().saturating_sub(back);
        let oldest = oldest.min(series.open.as_millis());
        // A row behind the last reading is of a clock that was ahead.
        let newest = series.last.at.as_millis().max(oldest);
        let point = |at: i64, (value, resets_at, source, along): ReadingRow<'_>| {
            Some(Point {
                at: Time::from_millis(at)?,
                value: Number::new(value)?,
                resets_at: resets_at.and_then(Time::from_millis),
                source: source.to_owned(),
                along,
            })
        };
        let mut recent = Vec::new();
        let mut older = readings.range((series.number, i64::MIN)..(series.number, oldest))?;
        if let Some(row) = older.next_back() {
            let (key, value) = row?;
            recent.extend(point(key.value().1, value.value()));
        }
        for row in readings.range((series.number, oldest)..=(series.number, newest))? {
            let (key, value) = row?;
            recent.extend(point(key.value().1, value.value()));
        }
        if recent.last().is_none_or(|row| row.at < series.last.at) {
            recent.push(series.last.clone());
        }
        kept.next_series = kept.next_series.max(series.number + 1);
        kept.recent.insert(series.number, recent);
    }
    // A series whose figure went still has its rows, and nobody may write on it.
    kept.next_series = [
        kept.next_series,
        after_last(&readings)?,
        after_last(&transaction.open_table(HOURS)?)?,
        after_last(&transaction.open_table(DAYS)?)?,
    ]
    .into_iter()
    .max()
    .unwrap_or_default();
    kept.accounts = accounts;
    kept.spends = spends;
    Ok(kept)
}

/// The first number behind those of a table.
fn after_last<V: RedbValue + 'static>(
    table: &impl ReadableTable<(u32, i64), V>,
) -> Result<u32, redb::Error> {
    let last = table.last()?;
    Ok(last.map_or(0, |(key, _)| key.value().0.saturating_add(1)))
}

impl Database {
    /// Takes away one piece of the readings and of the hours from before these times, and says
    /// whether there is more.
    pub fn thin(&self, readings: Time, hours: Time) -> Result<bool, Error> {
        self.with(|database| {
            let transaction = database.begin_write()?;
            let left = thin_table(&transaction, READINGS, readings, PIECE)?;
            let left = thin_table(&transaction, HOURS, hours, left)?;
            if left == PIECE {
                transaction.abort()?;
            } else {
                transaction.commit()?;
            }
            Ok(left == 0)
        })
    }

    /// The history of every figure of a profile, or without one that of every weekly window of every
    /// account.
    pub fn history(&self, of: Option<&ProfileId>, span: Span) -> Result<Vec<Remembered>, Error> {
        self.with(|database| {
            let transaction = database.begin_read()?;
            let (accounts, spends) = accounts(&transaction)?;
            let (hours, days) = (
                transaction.open_table(HOURS)?,
                transaction.open_table(DAYS)?,
            );
            let mut every = Vec::new();
            for (key, account) in &accounts {
                let spends_it = |profile: &&ProfileId| {
                    let its = spends.get(*profile).into_iter().flatten();
                    its.into_iter().any(|spends| spends.account == *key)
                };
                let profile = match of {
                    Some(of) => Some(of).filter(spends_it),
                    None => spends.keys().find(spends_it),
                };
                if of.is_some() && profile.is_none() {
                    continue;
                }
                let its = profile.and_then(|profile| spends.get(profile));
                for figure in &account.figures {
                    // What is left has no field in a point of the contract, which says what is used.
                    let Some(series) = figure.series.as_ref().filter(|it| !it.counts_left) else {
                        continue;
                    };
                    let is_weekly = figure.id.as_str().split(':').next() == Some("7d");
                    if of.is_none() && !is_weekly {
                        continue;
                    }
                    let number = series.number;
                    let mut sums = Vec::new();
                    match span {
                        Span::Hours(from, to) => {
                            let span = (number, from.as_millis())..(number, to.as_millis());
                            for row in hours.range(span)? {
                                let sum = sum_of(row?.1.value());
                                sums.extend(sum.map(|sum| (None, sum)));
                            }
                        }
                        Span::Days(from, to) => {
                            let span = (number, day_number(from))..=(number, day_number(to));
                            for row in days.range(span)? {
                                let (key, value) = row?;
                                let sum = sum_of(value.value().0);
                                sums.extend(sum.map(|sum| (day_of(key.value().1), sum)));
                            }
                        }
                    }
                    every.push(Remembered {
                        profile: profile.cloned(),
                        figure: figure.id.clone(),
                        vendor: key.split('/').next().unwrap_or_default().to_owned(),
                        vendors: its.map_or(0, Vec::len),
                        last: series.last.value,
                        sums,
                    });
                }
            }
            Ok(every)
        })
    }
}

/// Takes at most `most` rows from before this time out of a table, and says how many it could take
/// still.
fn thin_table<V: RedbValue + 'static>(
    transaction: &WriteTransaction,
    table: TableDefinition<'_, (u32, i64), V>,
    before: Time,
    most: usize,
) -> Result<usize, redb::Error> {
    let mut table = transaction.open_table(table)?;
    let mut left = most;
    for series in 0..after_last(&table)? {
        if left == 0 {
            break;
        }
        let old = (series, i64::MIN)..(series, before.as_millis());
        let old: Vec<_> = table
            .range(old)?
            .take(left)
            .map(|row| Ok(row?.0.value()))
            .collect::<Result<_, redb::Error>>()?;
        left -= old.len();
        for key in old {
            table.remove(key)?;
        }
    }
    Ok(left)
}
