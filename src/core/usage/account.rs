//! Which of the readings of an account count.
//!
//! What a vendor answered last stands, raised by what came along with a session's reply after it.
//! Both are kept, and the figure that is shown follows from them, so the order in which they come
//! changes nothing.

use std::cmp::Reverse;

use crate::types::{
    common::{Id, Number, Time},
    private::{Alert, KeptAccount, KeptFigure, Landed, Reading, Says, Seen, Try, Verdict},
    profile::ProfileAccountPlanState as Plan,
    usage::{Usage, UsageState, UsageType},
};

/// Two resets this close are the same window: a status line has whole seconds, other sources have
/// parts of them, and those differ from answer to answer.
const SAME_WINDOW_MS: i64 = Reading::SAME_WINDOW_S * 1_000;

/// The longest window that counts as a short one.
const SHORT_S: u64 = 18_000;

/// How far the end of `one` window lies behind the end of `other`. One without an end is before
/// every other: nobody has opened it.
fn later_by(one: Option<Time>, other: Option<Time>) -> i64 {
    match (one, other) {
        (Some(one), Some(other)) => one.as_millis().saturating_sub(other.as_millis()),
        (Some(_), None) => i64::MAX,
        (None, Some(_)) => i64::MIN,
        (None, None) => 0,
    }
}

pub(super) fn is_same_window(one: Option<Time>, other: Option<Time>) -> bool {
    later_by(one, other).unsigned_abs() <= SAME_WINDOW_MS.unsigned_abs()
}

/// Whether a reading takes the place of what stands, each with its share and the end of its window.
/// A later window does, and an earlier one never. In the same window an answer does, but what
/// came `along` only with more.
pub(super) fn takes_over(
    next: (Option<Number>, Option<Time>),
    stands: (Option<Number>, Option<Time>),
    along: bool,
) -> bool {
    if is_same_window(next.1, stands.1) {
        !along || next.0 > stands.0
    } else {
        next.1 > stands.1
    }
}

fn is_over(usage: &Usage, now: Time) -> bool {
    usage.resets_at.is_some_and(|reset| reset <= now)
}

/// The figures that were read, each with the time at which it was true: its source can have read it
/// earlier than it was asked. One of a window that is over says nothing.
pub(super) fn readings(landed: &Landed, at: Time, now: Time) -> impl Iterator<Item = Seen> {
    let is_along = landed.source.says == Says::Along;
    let every = landed.read.figures.iter();
    let counts = move |it: &&Usage| !is_over(it, now) && (it.resets_at.is_some() || !is_along);
    every.filter(counts).map(move |usage| Seen {
        source: landed.source.name.to_owned(),
        at: usage.read_at.map_or(at, |own| own.min(at)),
        usage: usage.clone(),
    })
}

/// Takes in what was read, true `at` that time.
pub(super) fn land(account: &mut KeptAccount, landed: &Landed, at: Time, now: Time) {
    let read = &landed.read;
    let source = landed.source.name;
    if landed.source.says != Says::Along {
        // One with a figure that nobody can read is an answer all the same: that figure goes.
        let is_good = read.verdict.is_none() || !read.figures.is_empty() || !read.unread.is_empty();
        let last = account.tries.entry(source.to_owned()).or_insert(Try {
            at,
            verdict: None,
            answered_at: None,
        });
        if last.at <= at {
            last.at = at;
            last.verdict.clone_from(&read.verdict);
        }
        if !is_good || last.answered_at.is_some_and(|answered| answered > at) {
            return;
        }
        last.answered_at = Some(at);
        let facts = std::mem::take(&mut account.facts);
        account.facts = read.account.clone().or(facts);
        if read.resets.is_some() {
            account.resets.clone_from(&read.resets);
        }
        for reading in readings(landed, at, now) {
            let answer = &mut figure_mut(account, &reading.usage.id).answer;
            if answer.as_ref().is_none_or(|old| old.at <= reading.at) {
                *answer = Some(reading);
            }
        }
        if landed.source.says == Says::Everything {
            account.answered_at = account.answered_at.max(Some(at));
            for usage in &read.figures {
                let named_at = &mut figure_mut(account, &usage.id).named_at;
                *named_at = (*named_at).max(Some(at));
            }
            // What it does not name is gone.
            for figure in &mut account.figures {
                let is_named = read.figures.iter().any(|usage| usage.id == figure.id);
                let is_gone = |answer: &mut Seen| !is_named && answer.source == source;
                figure.answer.take_if(is_gone);
            }
        }
    } else {
        for reading in readings(landed, at, now) {
            figure_mut(account, &reading.usage.id).along.push(reading);
        }
    }
    let has_no_short = account.facts.has_short_window == Some(false);
    for figure in &mut account.figures {
        let has_answer = figure.answer.is_some();
        let floor = match &figure.answer {
            Some(answer) => Some(answer.at),
            // The last answer named it, with a window that was over: that says nothing of the next.
            None if figure.named_at == account.answered_at => None,
            None => account.answered_at,
        };
        figure.along.retain(|seen| {
            let is_short = seen.usage.length_s.is_some_and(|length| length <= SHORT_S);
            // The plan has no such window, whatever a session shows.
            Some(seen.at) > floor && (has_answer || !is_short || !has_no_short)
        });
        keep_what_may_count(&mut figure.along);
    }
}

fn figure_mut<'a>(account: &'a mut KeptAccount, id: &Id) -> &'a mut KeptFigure {
    let place = account.figures.iter().position(|figure| figure.id == *id);
    let place = place.unwrap_or_else(|| {
        account.figures.push(KeptFigure {
            id: id.clone(),
            answer: None,
            named_at: None,
            along: Vec::new(),
            series: None,
            alerts: Vec::new(),
            announced: None,
            ended: None,
            shown: None,
        });
        account.figures.len() - 1
    });
    &mut account.figures[place]
}

/// Leaves out each reading that can never be the one that is shown: there is one of a later window,
/// or a later one of the same window that is no lower. A lower one that came later stays, because an
/// answer from between the two would leave it alone.
fn keep_what_may_count(along: &mut Vec<Seen>) {
    along.sort_by_key(|seen| Reverse((seen.at, seen.usage.used, seen.source.clone())));
    let mut kept: Vec<Seen> = Vec::new();
    let newest = along
        .iter()
        .map(|seen| seen.usage.resets_at)
        .max()
        .flatten();
    for seen in along.drain(..) {
        let is_last_window = is_same_window(seen.usage.resets_at, newest);
        let is_higher = kept
            .last()
            .is_none_or(|later| later.usage.used < seen.usage.used);
        if is_last_window && is_higher {
            kept.push(seen);
        }
    }
    *along = kept;
}

/// Takes over what a profile read on its own before anybody knew that this is its account. What is
/// returned are the notifications of alerts that rang on both.
pub(super) fn merge(account: &mut KeptAccount, mut own: KeptAccount) -> Vec<String> {
    let mut twice = Vec::new();
    let is_newer = last_answer(&own) > last_answer(account);
    for figure in own.figures.drain(..) {
        let known = figure_mut(account, &figure.id);
        let read_at = |answer: &Option<Seen>| answer.as_ref().map(|answer| answer.at);
        if read_at(&figure.answer) > read_at(&known.answer) {
            known.answer = figure.answer;
        }
        known.named_at = known.named_at.max(figure.named_at);
        known.along.extend(figure.along);
        known.series = known.series.take().or(figure.series);
        known.announced = known.announced.max(figure.announced);
        known.ended = known.ended.max(figure.ended);
        for alert in figure.alerts {
            let is_same =
                |it: &Alert| it.line == alert.line && is_same_window(it.window, alert.window);
            if known.alerts.iter().any(is_same) {
                twice.push(alert.notification);
            } else {
                known.alerts.push(alert);
            }
        }
    }
    for (source, new) in std::mem::take(&mut own.tries) {
        let last = account.tries.entry(source).or_insert_with(|| new.clone());
        if last.at < new.at {
            *last = new;
        }
    }
    // The one that was read later knows better, the other what that one does not say.
    if is_newer {
        std::mem::swap(&mut account.facts, &mut own.facts);
        std::mem::swap(&mut account.resets, &mut own.resets);
    }
    account.answered_at = account.answered_at.max(own.answered_at);
    account.facts = std::mem::take(&mut account.facts).or(own.facts);
    account.resets = account.resets.take().or(own.resets);
    twice
}

/// Takes away what these sources said.
pub(super) fn forget(account: &mut KeptAccount, is_gone: impl Fn(&str) -> bool) {
    for figure in &mut account.figures {
        figure.answer.take_if(|answer| is_gone(&answer.source));
        figure.along.retain(|seen| !is_gone(&seen.source));
    }
    account.tries.retain(|source, _| !is_gone(source));
}

/// Works out what clients see of each figure now, and whether anybody still answers.
pub(super) fn look(account: &mut KeptAccount, now: Time, stale_ms: i64) {
    for figure in &mut account.figures {
        let before = figure.shown.take();
        figure.shown = shown(figure, now, stale_ms);
        if let Some(shown) = &mut figure.shown {
            // It is worked out anew after each reading, and holds for as long as that one does.
            shown.pace = before
                .and_then(|before| before.pace)
                .filter(|_| shown.state == UsageState::Live);
        }
    }
    account.is_silent = !last_answer(account).is_some_and(|at| is_fresh(at, now, stale_ms));
}

/// When any of its sources answered last.
pub(super) fn last_answer(account: &KeptAccount) -> Option<Time> {
    let answered = account.tries.values().filter_map(|last| last.answered_at);
    answered.max()
}

fn is_fresh(at: Time, now: Time, stale_ms: i64) -> bool {
    now.as_millis().saturating_sub(at.as_millis()) < stale_ms
}

/// The figure as it follows from what was read: the latest window of any source, in it what the
/// vendor answered, and more where a session saw more.
fn shown(figure: &KeptFigure, now: Time, stale_ms: i64) -> Option<Usage> {
    let resets_at = |seen: &Seen| seen.usage.resets_at;
    let mark = |seen: &Seen| (seen.usage.used, resets_at(seen));
    // The latest of what came along lies first.
    let every = figure.answer.iter().chain(figure.along.iter().rev());
    let base = every.reduce(|stands, next| {
        let is_next = takes_over(mark(next), mark(stands), true);
        if is_next { next } else { stands }
    })?;
    let mut usage = base.usage.clone();
    usage.read_at = Some(base.at);
    // The end is the vendor's own, not the one of whoever saw most.
    let is_in = |seen: &&Seen| is_same_window(resets_at(seen), resets_at(base));
    let answer = figure.answer.as_ref().filter(is_in);
    let along = figure.along.iter().filter(is_in).map(resets_at);
    usage.resets_at = answer.map_or_else(|| along.min().flatten(), resets_at);
    usage.state = if is_over(&usage, now) {
        // The old share is no longer true, and nobody has read the new one.
        usage.used = None;
        usage.left = None;
        UsageState::Refilled
    } else if is_fresh(base.at, now, stale_ms) {
        UsageState::Live
    } else {
        UsageState::Stale
    };
    Some(usage)
}

/// The percent that is used, `None` for what has no share.
pub(super) fn share(usage: &Usage) -> Option<f64> {
    let is_share = matches!(usage.r#type, UsageType::Window | UsageType::Meter);
    let used = usage.used.filter(|_| is_share)?.get();
    match usage.of.map(Number::get) {
        _ if usage.unit.as_deref() == Some("percent") => Some(used),
        Some(of) if of > 0.0 => Some(used / of * 100.0),
        _ => None,
    }
}

/// What stands in the way of reading an account, in the words of every surface: the worst of what
/// its sources said last. A refusal is of the one login that it was for.
pub(super) fn trouble(
    account: &KeptAccount,
    is_harness_login: bool,
    is_refused: bool,
) -> Option<&'static str> {
    // A refusal with figures was an answer all the same, one that nobody can read in full is none.
    let is_bad =
        |last: &&Try| last.answered_at != Some(last.at) || last.verdict == Some(Verdict::Failed);
    let verdicts = account.tries.values().filter(is_bad);
    let verdicts = verdicts.filter_map(|last| last.verdict.as_ref());
    let own = verdicts.filter(|verdict| **verdict != Verdict::Rejected);
    let every = own.chain(is_refused.then_some(&Verdict::Rejected));
    let words = every.map(|verdict| match verdict {
        Verdict::Rejected if is_harness_login => (0, "token rejected"),
        Verdict::Rejected => (0, "key rejected"),
        Verdict::NoPlan(Plan::Canceled) => (1, "canceled"),
        Verdict::NoPlan(_) => (1, "org refused"),
        Verdict::ConsoleEnded => (2, "login expired"),
        Verdict::Limited { .. } => (3, "rate limited"),
        Verdict::Failed => (4, "can't read usage"),
    });
    words.min().map(|(_, say)| say)
}
