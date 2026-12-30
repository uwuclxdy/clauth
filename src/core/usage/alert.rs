//! When a figure reaches the percent at which a person wants to hear of it.
//!
//! That it rang stands with the figure and its window, so nobody hears of it again after a restart.
//! It stands until the share falls below the line, the window ends, or nobody watches the line.

use super::{Effect, Holder, account, happened};
use crate::{
    core::{Step, World, notification},
    types::{
        common::{Number, Time},
        private::{Alert, KeptFigure},
        usage::{Usage, UsageState},
    },
};

/// Holds a figure against the lines of the profiles that have it.
pub(super) fn judge(
    world: &mut World,
    figure: &mut KeptFigure,
    holders: &[Holder],
    now: Time,
    step: &mut Step,
) {
    let shown = figure.shown.clone();
    let share = shown.as_ref().and_then(account::share);
    let window = shown.as_ref().and_then(|shown| shown.resets_at);
    let is_old = shown
        .as_ref()
        .is_some_and(|shown| shown.state == UsageState::Stale);
    if is_old && !holders.is_empty() {
        // Nobody knows what it is now.
        return;
    }
    let lines: Vec<(Holder, String, Number)> = holders
        .iter()
        .filter_map(|holder| {
            let entry = world.setting.entry(&holder.profile)?;
            Some((holder.clone(), entry.name.clone(), entry.alert_at?))
        })
        .collect();
    let of_line = |line: Number| -> Vec<Holder> {
        let its = lines.iter().filter(|(_, _, other)| *other == line);
        its.map(|(holder, _, _)| holder.clone()).collect()
    };
    let is_over = |line: Number| share.is_some_and(|share| share >= line.get());
    for alert in std::mem::take(&mut figure.alerts) {
        let watchers = of_line(alert.line);
        let is_here = account::is_same_window(alert.window, window);
        if is_here && is_over(alert.line) && !watchers.is_empty() {
            figure.alerts.push(alert);
            continue;
        }
        notification::drop_one(world, &alert.notification, step);
        if share.is_some() && !is_over(alert.line) {
            crossed("back", &watchers, figure, shown.as_ref(), step);
        }
    }
    let Some(share) = share else {
        return;
    };
    for (holder, name, line) in &lines {
        let rang = figure.alerts.iter().any(|alert| alert.line == *line);
        if rang || !is_over(*line) {
            continue;
        }
        crossed("over", &of_line(*line), figure, shown.as_ref(), step);
        // PLACEHOLDER(copy): 0.20's sentence, which knew of one window alone, with the figure's name.
        let what = shown.as_ref().map_or("", |shown| shown.name.as_str());
        let say = format!("alert: {name} {what} at {}", percent(share));
        figure.alerts.push(Alert {
            line: *line,
            window,
            notification: notification::limit_near(world, &holder.profile, &say, now, step),
        });
        step.effects
            .push(crate::core::Effect::Usage(Effect::Alert { say }));
    }
}

fn crossed(
    direction: &str,
    holders: &[Holder],
    figure: &KeptFigure,
    shown: Option<&Usage>,
    step: &mut Step,
) {
    let used = shown.and_then(|shown| shown.used).map_or(0.0, Number::get);
    let whole = shown.and_then(|shown| shown.of).map_or(100.0, Number::get);
    let left = shown.and_then(|shown| shown.left);
    let left = left.map_or_else(|| (whole - used).max(0.0), Number::get);
    let fields = [
        ("used", used.into()),
        ("left", left.into()),
        ("direction", direction.into()),
    ];
    happened("usage.threshold_crossed", holders, figure, &fields, step);
}

/// A percent as 0.20 wrote it: at most two decimals, and none that is a zero.
fn percent(share: f64) -> String {
    let text = format!("{share:.2}");
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}
