//! When a plan ends or bills: the dates are a person's, because no vendor says them, and what the
//! vendor says of the plan goes before them.

use jiff::{Span, Timestamp, civil, tz::TimeZone};

use super::series::day_of;
use crate::types::{
    common::{Date, Extra, Time},
    private::{AccountFacts, ProfileEntry},
    profile::{ProfileAccountPlan, ProfileAccountPlanState},
};

/// The plan of a profile as clients see it, `None` when nobody knows anything of it. `week_ends` is
/// the reset of its weekly window.
pub(super) fn plan(
    entry: &ProfileEntry,
    facts: &AccountFacts,
    week_ends: Option<Time>,
    now: Time,
    zone: &TimeZone,
) -> Option<ProfileAccountPlan> {
    let today = day_of(now, zone);
    let serves = facts.state != Some(ProfileAccountPlanState::Canceled);
    let renews = entry.plan_renews.map(|date| date.0).filter(|_| serves);
    // An end to come goes before a renewal. A past one stands until the plan was taken up again.
    let ends = entry
        .plan_ends
        .map(|date| date.0)
        .filter(|end| *end >= today || renews.is_none_or(|renews| renews <= *end));
    let bills = renews
        .filter(|_| ends.is_none())
        .and_then(|first| next_renewal(first, today, entry.renews_yearly));
    let next = ends.or(bills);
    if facts.plan.is_none() && facts.state.is_none() && next.is_none() {
        return None;
    }
    let is_before = |week_ends: Time| {
        let begins = |day| zone.to_timestamp(civil::Date::at(day, 0, 0, 0, 0)).ok();
        next.and_then(begins)
            .map(|begins| begins < Timestamp::from(week_ends))
    };
    let week_ends = week_ends.filter(|end| *end > now && serves);
    Some(ProfileAccountPlan {
        name: facts.plan.clone(),
        state: facts.state.clone(),
        ends_at: ends.map(Date),
        bills_at: bills.map(Date),
        before_weekly_reset: week_ends.and_then(is_before),
        extra: Extra::default(),
    })
}

/// The first renewal that is today or later. Each is counted from the first one, so a plan of the
/// 31st bills on the last day of a short month and on the 31st again after it.
fn next_renewal(first: civil::Date, today: civil::Date, yearly: bool) -> Option<civil::Date> {
    let months = |date: civil::Date| i32::from(date.year()) * 12 + i32::from(date.month());
    let period = if yearly { 12 } else { 1 };
    // The last one that cannot be past yet, or the one before it.
    let mut count = (months(today) - months(first)).max(0) / period;
    loop {
        let day = first
            .checked_add(Span::new().try_months(count.checked_mul(period)?).ok()?)
            .ok()?;
        if day >= today {
            return Some(day);
        }
        count += 1;
    }
}

/// When the next day begins: a date can be past then.
pub(super) fn next_day(now: Time, zone: &TimeZone) -> Option<Time> {
    let tomorrow = day_of(now, zone).tomorrow().ok()?;
    Some(zone.to_timestamp(tomorrow.at(0, 0, 0, 0)).ok()?.into())
}

#[cfg(test)]
mod tests;
