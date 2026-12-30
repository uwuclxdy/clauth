//! What is remembered of a figure over time, and how fast it is used up.

use std::collections::BTreeMap;

use jiff::{Timestamp, civil, tz::TimeZone};

use super::account::{is_same_window, takes_over};
use crate::types::{
    common::{Date, Number, Time},
    private::{Day, KeptFigure, Point, Row, Seen, Series, Sum, UsageRow},
    usage::{Usage, UsagePace, UsageState, UsageType},
};

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// How the rate of a series is worked out from its last readings.
struct Slope {
    /// Nothing older counts. The weight of a reading halves with each quarter of it.
    back_ms: i64,
    /// A value that stood still for longer ended what was before.
    idle_ms: i64,
}

/// A window of up to 5 hours.
const WINDOW: Slope = Slope {
    back_ms: HOUR_MS,
    idle_ms: 10 * 60_000,
};
const SHORT_S: u64 = 18_000;

/// A balance.
const BALANCE: Slope = Slope {
    back_ms: DAY_MS,
    idle_ms: 6 * HOUR_MS,
};

/// The readings that a rate needs at least.
const LEAST: usize = 3;

/// How much a window counts that is used up evenly, as a part of its length: it keeps the rate of a
/// young window from running away.
const EVEN: f64 = 0.1;

/// The day of a moment in this zone.
pub(super) fn day_of(moment: Time, zone: &TimeZone) -> civil::Date {
    zone.to_datetime(Timestamp::from(moment)).date()
}

/// The hour of a moment on the clocks of this zone: each lies in one day, in India too.
fn hour_of(moment: Time, zone: &TimeZone) -> Time {
    let offset = zone.to_offset(Timestamp::from(moment)).seconds();
    let local = moment.as_millis() + i64::from(offset) * 1_000;
    Time::from_millis(moment.as_millis() - local.rem_euclid(HOUR_MS)).unwrap_or(moment)
}

/// A value that stood for a while: the first reading and the last one that say so.
struct Stood<'a> {
    first: &'a Point,
    last: &'a Point,
}

/// What stood one after the other, out of readings in the order of their times.
fn stood<'a>(readings: impl IntoIterator<Item = &'a Point>) -> Vec<Stood<'a>> {
    let mut all: Vec<Stood<'a>> = Vec::new();
    for point in readings {
        let mark = |point: &Point| (Some(point.value), point.resets_at);
        match all.last_mut() {
            Some(it)
                if it.last.value == point.value
                    && is_same_window(it.last.resets_at, point.resets_at) =>
            {
                it.last = point;
            }
            // The vendor says that the window is over and nobody opened the next one.
            Some(it)
                if (point.along || point.resets_at.is_some())
                    && !takes_over(mark(point), mark(it.last), point.along) => {}
            _ => all.push(Stood {
                first: point,
                last: point,
            }),
        }
    }
    all
}

/// Puts a reading of a figure into its place and writes down what it changed. The hours and the day
/// are written with it, so every sum on the disk is whole at every moment.
///
/// The hour of the newest reading and the one before it are worked out anew from their readings, so
/// the order in which those come changes nothing. An older hour is closed: a reading of it counts for
/// the rate alone, and what it adds is in the first rise after it.
pub(super) fn follow(
    figure: &mut KeptFigure,
    reading: &Seen,
    along: bool,
    recent: &mut BTreeMap<u32, Vec<Point>>,
    next_series: &mut u32,
    zone: &TimeZone,
    rows: &mut Vec<Row>,
) {
    let usage = &reading.usage;
    let (value, counts_left) = match (usage.used, usage.left) {
        (Some(used), _) => (used, false),
        (None, Some(left)) => (left, true),
        (None, None) => return,
    };
    let point = Point {
        at: reading.at,
        value,
        resets_at: usage.resets_at,
        source: reading.source.clone(),
        along,
    };
    let hour = hour_of(point.at, zone);
    let open = Time::from_millis(hour.as_millis() - HOUR_MS).unwrap_or(hour);
    // Values that count something else are another series.
    let is_other = |it: &mut Series| it.counts_left != counts_left || it.unit != usage.unit;
    if let Some(other) = figure.series.take_if(is_other) {
        recent.remove(&other.number);
    }
    let series = figure.series.get_or_insert_with(|| {
        *next_series += 1;
        Series {
            number: *next_series - 1,
            counts_left,
            unit: usage.unit.clone(),
            last: point.clone(),
            open,
            before: None,
            day: None,
        }
    });
    let readings = recent.entry(series.number).or_default();
    if open > series.open {
        let closed = readings.partition_point(|it| it.at < open);
        close(series, &readings[..closed], open, zone);
    }
    let Err(place) = readings.binary_search_by(|it| order(it).cmp(&order(&point))) else {
        return;
    };
    readings.insert(place, point.clone());
    if point.at < series.open {
        return;
    }

    let stood = stood(series.open_readings(readings));
    let last = stood.last().map_or(&point, |it| it.last).clone();
    let changed = stood.partition_point(|it| it.first.at < point.at);
    if changed < stood.len() {
        let mut write = |row| rows.push(Row::Usage(row));
        for at in changed..stood.len() {
            // With the last time at which the old value was read, so that a pause is no slope.
            let before = at.checked_sub(1).map(|at| stood[at].last);
            for point in before.into_iter().chain([stood[at].first]) {
                write(UsageRow::Point(series.number, point.clone()));
            }
        }
        let mut day = series.day;
        for (begins, sum) in series.hours(&stood, zone) {
            let whole = with_day(day, sum, zone);
            day = Some(whole);
            if begins >= hour {
                let zone_name = zone.iana_name().unwrap_or("UTC").to_owned();
                write(UsageRow::Hour(series.number, begins, sum));
                write(UsageRow::Day(
                    series.number,
                    whole.date,
                    zone_name,
                    whole.sum,
                ));
            }
        }
    }
    series.last = last;
}

/// The place of a reading. Of two at one moment an answer comes last, and so it stands.
fn order(point: &Point) -> (Time, bool, Number, &str) {
    (point.at, !point.along, point.value, &point.source)
}

impl Series {
    /// The readings of the hours that are open, after what stood when they began.
    fn open_readings<'a>(&'a self, readings: &'a [Point]) -> impl Iterator<Item = &'a Point> {
        let open = readings.partition_point(|it| it.at < self.open);
        self.before.iter().chain(&readings[open..])
    }

    /// The sum of each open hour in which something changed, by when it begins.
    fn hours(&self, stood: &[Stood<'_>], zone: &TimeZone) -> Vec<(Time, Sum)> {
        let mut hours: Vec<(Time, Sum)> = Vec::new();
        for (at, now) in stood.iter().enumerate() {
            let now = now.first;
            let before = at.checked_sub(1).map(|at| stood[at].last);
            if before.is_none() && self.before.is_some() {
                continue;
            }
            let spent = before.map_or(0.0, |before| spent(before, now, self.counts_left));
            let sum = Sum {
                at: now.at,
                first: now.value,
                last: now.value,
                highest: now.value,
                spent: Number::new(spent).unwrap_or_else(|| Number::from(0)),
            };
            let hour = hour_of(now.at, zone);
            let older = hours.pop_if(|(begins, _)| *begins == hour);
            hours.push((hour, together(older.map(|(_, sum)| sum), sum)));
        }
        hours
    }
}

/// Closes the hours before `open`, of which these are the readings: their sums stay as they are.
fn close(series: &mut Series, readings: &[Point], open: Time, zone: &TimeZone) {
    let stood = stood(series.open_readings(readings));
    let hours = series.hours(&stood, zone).into_iter();
    let add = |day, (_, sum)| Some(with_day(day, sum, zone));
    let day = hours.fold(series.day, add);
    let before = stood.last().map(|it| it.last.clone());
    (series.open, series.before, series.day) = (open, before, day);
}

/// The day of this hour, and the sum of it with what the day had before.
///
/// Days do not go back: who flies west has the same date twice, and what is written stays.
fn with_day(day: Option<Day>, hour: Sum, zone: &TimeZone) -> Day {
    let date = Date(day_of(hour.at, zone));
    match day {
        Some(day) if day.date >= date => Day {
            date: day.date,
            sum: together(Some(day.sum), hour),
        },
        _ => Day { date, sum: hour },
    }
}

/// Two sums as one, the older one first.
fn together(older: Option<Sum>, newer: Sum) -> Sum {
    let Some(older) = older else {
        return newer;
    };
    Sum {
        first: older.first,
        highest: older.highest.max(newer.highest),
        spent: Number::new(older.spent.get() + newer.spent.get()).unwrap_or(older.spent),
        ..newer
    }
}

/// The clock went back. What is dated ahead of it counts as read now, and where that is an hour that
/// has not come yet, its sum stays as it is and only what stands goes on.
pub(super) fn turn_back(
    series: &mut Series,
    recent: &mut BTreeMap<u32, Vec<Point>>,
    zone: &TimeZone,
    now: Time,
) {
    let readings = recent.entry(series.number).or_default();
    let hour = hour_of(now, zone);
    if hour_of(series.last.at, zone) > hour {
        close(series, readings, hour, zone);
        *readings = vec![series.last.clone()];
        // No day is ahead either: every day until then would count to it.
        if let Some(day) = &mut series.day {
            day.date = day.date.min(Date(day_of(now, zone)));
        }
    }
    let ends = series.before.iter_mut().chain([&mut series.last]);
    for reading in readings.iter_mut().chain(ends) {
        reading.at = reading.at.min(now);
    }
}

/// What was used up between two readings: a rise of what is used, a fall of what is left. A new
/// window began at nothing, and a refill gives nothing back.
fn spent(before: &Point, now: &Point, counts_left: bool) -> f64 {
    let (before_value, value) = (before.value.get(), now.value.get());
    let spent = if counts_left {
        before_value - value
    } else if is_same_window(before.resets_at, now.resets_at) {
        value - before_value
    } else {
        value
    };
    spent.max(0.0)
}

/// How the rate of a figure is worked out from its readings, `None` where they are not asked.
fn slope_of(usage: &Usage) -> Option<&'static Slope> {
    let is_short = usage.length_s.is_some_and(|length| length <= SHORT_S);
    match usage.r#type {
        UsageType::Window if is_short && usage.used.is_some() => Some(&WINDOW),
        UsageType::Balance if usage.left.is_some() => Some(&BALANCE),
        _ => None,
    }
}

/// Works out how fast a figure is used up, from the readings until now, and forgets those that
/// neither the rate nor an open hour looks back at.
pub(super) fn set_pace(figure: &mut KeptFigure, recent: &mut BTreeMap<u32, Vec<Point>>, now: Time) {
    let Some(series) = &figure.series else {
        return;
    };
    let readings = recent.entry(series.number).or_default();
    let how = figure.shown.as_ref().and_then(slope_of);
    let oldest = now
        .as_millis()
        .saturating_sub(how.map_or(0, |how| how.back_ms));
    let oldest = oldest.min(series.open.as_millis());
    let old = readings.partition_point(|point| point.at.as_millis() < oldest);
    // What stood then stays, whoever said it: a pause can have begun with it.
    let stands = stood(&readings[..old]).last().map(|it| it.last.clone());
    if let Some(stands) = stands {
        let along = false;
        readings.splice(..old, [Point { along, ..stands }]);
    }
    let pace = pace(figure, readings, now);
    if let Some(shown) = &mut figure.shown {
        shown.pace = pace;
    }
}

/// How fast a figure is used up, and when nothing is left at this rate. `None` where nothing says.
fn pace(figure: &KeptFigure, readings: &[Point], now: Time) -> Option<UsagePace> {
    let shown = figure.shown.as_ref()?;
    if shown.state != UsageState::Live {
        return None;
    }
    let slope = |how: &Slope, value: Number, falls| {
        let ends =
            |it: Stood<'_>| [it.first, it.last].map(|it| (it.at.as_millis(), it.value.get()));
        let mut known: Vec<_> = stood(readings).into_iter().flat_map(ends).collect();
        // The last one stands until now.
        known.pop();
        slope(&known, value.get(), now.as_millis(), how, falls)
    };
    #[expect(
        clippy::cast_precision_loss,
        reason = "0.20 works with doubles, and no time here is past 2^53"
    )]
    let (per_hour, left) = match (&shown.r#type, shown.used, shown.left) {
        (UsageType::Window, Some(used), _) if shown.unit.as_deref() == Some("percent") => {
            let per_hour = match slope_of(shown) {
                Some(how) => slope(how, used, false)? * HOUR_MS as f64,
                None => average(used.get(), shown.length_s?, shown.resets_at?, now)? / 24.0,
            };
            (per_hour, 100.0 - used.get())
        }
        (UsageType::Balance, _, Some(left)) => {
            let per_day = -slope(&BALANCE, left, true)? * DAY_MS as f64;
            // One that is filled up, or stands still, is not used up.
            ((per_day > 0.0).then_some(per_day)? / 24.0, left.get())
        }
        _ => return None,
    };
    Some(UsagePace {
        per_hour: Some(Number::new(per_hour)?),
        runs_out_at: runs_out(per_hour, left, now),
        extra: crate::types::common::Extra::default(),
    })
}

fn runs_out(per_hour: f64, left: f64, now: Time) -> Option<Time> {
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "a time too far away is none, which `Time` says"
    )]
    let millis = (left.max(0.0) / per_hour * HOUR_MS as f64) as i64;
    let is_used = per_hour > 0.0;
    is_used
        .then(|| Time::from_millis(now.as_millis().checked_add(millis)?))
        .flatten()
}

/// The change of a value in a millisecond: a line through its last readings, the newest weighing
/// most. `falls` is a value that is used up by falling, so a rise of it began anew, as a fall does
/// for the other. `None` with fewer than three different values since then.
#[expect(
    clippy::cast_precision_loss,
    clippy::suboptimal_flops,
    reason = "the digits are those of 0.20"
)]
fn slope(known: &[(i64, f64)], value: f64, now: i64, how: &Slope, falls: bool) -> Option<f64> {
    let mut points = known.to_vec();
    points.push((now, value));
    let is_equal = |one: f64, other: f64| one.total_cmp(&other).is_eq();
    // A pause: the same value twice, too far apart. This goes before the next step, which leaves one
    // of each.
    let pause = points.windows(2).rposition(|pair| {
        is_equal(pair[0].1, pair[1].1) && pair[1].0.saturating_sub(pair[0].0) > how.idle_ms
    });
    points.drain(..pause.map_or(0, |at| at + 1));
    // Of a value that stood still the last reading counts.
    points.reverse();
    points.dedup_by(|next, first| is_equal(next.1, first.1));
    points.reverse();
    let anew = points.windows(2).rposition(|pair| {
        if falls {
            pair[1].1 > pair[0].1
        } else {
            pair[1].1 < pair[0].1
        }
    });
    let oldest = now.saturating_sub(how.back_ms);
    let first = points.iter().position(|(at, _)| *at >= oldest).unwrap_or(0);
    let points = points.get(first.max(anew.map_or(0, |at| at + 1))..)?;
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return None;
    };
    if points.len() < LEAST {
        return None;
    }
    let half_life = how.back_ms as f64 / 4.0;
    let base = first.0 as f64;
    let (mut sw, mut swx, mut swy, mut swxx, mut swxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (at, value) in points {
        let age = last.0.saturating_sub(*at).max(0) as f64;
        let w = 0.5_f64.powf(age / half_life);
        let x = *at as f64 - base;
        sw += w;
        swx += w * x;
        swy += w * value;
        swxx += w * x * x;
        swxy += w * x * value;
    }
    let spread = sw * swxx - swx * swx;
    (spread.abs() >= f64::EPSILON).then_some((sw * swxy - swx * swy) / spread)
}

/// The percent that a longer window loses a day: what is used over the time that has passed, and no
/// more than that with a tenth of the window added that was used evenly.
#[expect(
    clippy::cast_precision_loss,
    clippy::suboptimal_flops,
    reason = "the digits are those of 0.20"
)]
fn average(used: f64, length_s: u64, resets_at: Time, now: Time) -> Option<f64> {
    let length = i64::try_from(length_s).ok()?;
    let seconds = |time: Time| time.as_millis().div_euclid(1_000);
    let left = (seconds(resets_at) - seconds(now)).clamp(0, length);
    let passed = length - left;
    if passed <= 0 {
        return None;
    }
    let passed_days = passed as f64 / 86_400.0;
    let even_days = length as f64 * EVEN / 86_400.0;
    let plain = used / passed_days;
    let capped = (used + 100.0 * EVEN) / (passed_days + even_days);
    Some(plain.min(capped))
}

#[cfg(test)]
mod tests;
