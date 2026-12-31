//! What happened over time, for `GET /history`.

use std::{cmp::Reverse, collections::BTreeMap};

use jiff::{Span as Length, Timestamp, ToSpan, civil, tz::TimeZone};

use super::{Engine, Unreadable};
use crate::{
    core::usage::shown_id,
    store::{Remembered, Span},
    types::{
        common::{Date, Extra, OpenEnum, Time},
        profile::ProfileId,
        stream::Topic,
        token::{HistoryPage, HistoryPageBy, UsageHistory, UsagePoint},
    },
};

/// The most that a page may hold, in bytes.
const LARGEST: usize = 50_000;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// What is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    by: HistoryPageBy,
    of: Of,
    from: Option<Date>,
    to: Option<Date>,
}

/// Whose history it is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Of {
    Host,
    Profile(ProfileId),
    /// Something that has no usage of its own: a project, a session, a model.
    Else,
}

/// A part of the query that cannot be read, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadQuery(pub &'static str);

impl HistoryQuery {
    pub fn read(query: &BTreeMap<String, String>) -> Result<Self, BadQuery> {
        let word = |name: &str| query.get(name).map(String::as_str);
        let by = HistoryPageBy::read(word("by").unwrap_or("day"));
        if !by.is_listed() {
            return Err(BadQuery("by"));
        }
        let of = match word("of").unwrap_or("host").split_once(':') {
            None if word("of").is_none_or(|of| of == "host") => Of::Host,
            Some(("profile", id)) => Of::Profile(ProfileId::new(id).map_err(|_| BadQuery("of"))?),
            Some(("project" | "session" | "model", _)) => Of::Else,
            _ => return Err(BadQuery("of")),
        };
        let date = |name: &'static str| {
            let date = word(name).map(str::parse::<Date>).transpose();
            date.map_err(|_| BadQuery(name))
        };
        let (from, to) = (date("from")?, date("to")?);
        if from.zip(to).is_some_and(|(from, to)| from > to) {
            return Err(BadQuery("from"));
        }
        Ok(Self { by, of, from, to })
    }

    /// The time that is asked for, `None` when it is outside the calendar.
    fn span(&self, now: Time, zone: &TimeZone) -> Option<Span> {
        let today = zone.to_datetime(Timestamp::from(now)).date();
        let to = self.to.map_or(today, |date| date.0);
        let begins = |day: civil::Date| {
            let at = zone.to_timestamp(day.at(0, 0, 0, 0)).ok()?;
            Some(Time::from(at))
        };
        let back = |length: Length| to.checked_sub(length).ok();
        let days = |from: civil::Date| {
            let from = self.from.map_or(from, |date| date.0);
            Some(Span::Days(Date(from), Date(to)))
        };
        match &self.by {
            HistoryPageBy::Hour => {
                let end = match self.to {
                    Some(date) => begins(date.0.tomorrow().ok()?)?,
                    None => Time::from_millis(now.as_millis().checked_add(1)?)?,
                };
                let from = match self.from {
                    Some(date) => begins(date.0)?,
                    None => Time::from_millis(end.as_millis().checked_sub(DAY_MS)?)?,
                };
                Some(Span::Hours(from, end))
            }
            HistoryPageBy::Week => days(monday(back(11.weeks())?)?),
            HistoryPageBy::Month => days(back(11.months())?.first_of_month()),
            HistoryPageBy::Day | HistoryPageBy::Unlisted(_) => days(back(29.days())?),
        }
    }
}

fn monday(day: civil::Date) -> Option<civil::Date> {
    let since = i64::from(day.weekday().to_monday_zero_offset());
    day.checked_sub(since.days()).ok()
}

/// The points of a figure: the last value of each period.
fn points(
    sums: &[(Option<Date>, crate::types::private::Sum)],
    by: &HistoryPageBy,
) -> Vec<UsagePoint> {
    let period = |day: Option<Date>| {
        let day = day?.0;
        match by {
            HistoryPageBy::Week => monday(day),
            HistoryPageBy::Month => Some(day.first_of_month()),
            _ => Some(day),
        }
    };
    let mut points: Vec<(Option<civil::Date>, UsagePoint)> = Vec::new();
    for (day, sum) in sums {
        let period = period(*day);
        points.pop_if(|(last, _)| period.is_some() && *last == period);
        let point = UsagePoint {
            at: sum.at,
            used: sum.last,
            extra: Extra::default(),
        };
        points.push((period, point));
    }
    points.into_iter().map(|(_, point)| point).collect()
}

fn size(it: &impl serde::Serialize) -> usize {
    serde_json::to_vec(it).map_or(0, |bytes| bytes.len())
}

/// Makes the page fit. One of the host drops the figures that are used least, one of a profile the
/// oldest points.
fn cut(page: &mut HistoryPage, is_of_host: bool) {
    let Some(usage) = &mut page.usage else {
        return;
    };
    let limit = LARGEST - 1_000;
    if is_of_host {
        let mut left = limit;
        usage.retain(|figure| {
            let size = size(figure) + 1;
            let fits = size <= left;
            // The first that does not fit ends the page: the ones behind it are used less.
            left = if fits { left - size } else { 0 };
            fits
        });
        return;
    }
    let points = usage.iter().flat_map(|figure| &figure.points);
    let mut points: Vec<(Time, usize)> = points.map(|it| (it.at, size(it) + 1)).collect();
    points.sort_unstable_by_key(|(at, _)| Reverse(*at));
    let mut bytes = size(usage) - points.iter().map(|(_, size)| size).sum::<usize>();
    let first_too_many = points.iter().find(|(_, size)| {
        bytes += size;
        bytes > limit
    });
    let Some((cut, _)) = first_too_many else {
        return;
    };
    for figure in usage {
        let old = figure.points.partition_point(|point| point.at <= *cut);
        // The newest of each stays in any case.
        let old = old.min(figure.points.len().saturating_sub(1));
        figure.points.drain(..old);
    }
}

impl Engine {
    /// The usage of this time. What was spent in tokens is not there yet, so no row has any.
    pub async fn history(&self, query: HistoryQuery) -> Result<HistoryPage, Unreadable> {
        let zone = self.clock().zone();
        let span = query.span(self.clock().wall(), &zone);
        let of = match &query.of {
            Of::Host => Some(None),
            Of::Profile(profile) => Some(Some(profile.clone())),
            Of::Else => None,
        };
        let mut remembered: Vec<Remembered> = match of.zip(span) {
            Some((of, span)) => {
                let read = self.read(move |database| database.history(of.as_ref(), span));
                read.await?.unwrap_or_default()
            }
            None => Vec::new(),
        };
        if query.of == Of::Host {
            remembered.sort_by_key(|it| (Reverse(it.last), it.figure.clone(), it.profile.clone()));
        }
        let published = self.0.published.borrow();
        let usage = remembered.into_iter().filter_map(|it| {
            let points = points(&it.sums, &query.by);
            let home = it.profile.as_ref().and_then(|profile| {
                let object = published.object(&Topic::Profiles, profile.as_str(), "")?;
                object["provider"]["id"].as_str()
            });
            (!points.is_empty()).then(|| UsageHistory {
                usage_id: shown_id(&it.figure, &it.vendor, it.vendors, home),
                profile: it.profile,
                points,
                extra: Extra::default(),
            })
        });
        let mut page = HistoryPage {
            usage: Some(usage.collect()),
            by: query.by,
            zone: zone.iana_name().unwrap_or("UTC").to_owned(),
            rows: Vec::new(),
            // Usage comes out of no chat.
            whole: true,
            extra: Extra::default(),
        };
        cut(&mut page, query.of == Of::Host);
        Ok(page)
    }
}
