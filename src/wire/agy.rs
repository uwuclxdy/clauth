//! Antigravity (`agy`): the quota that `agy usage --json` prints, by pool.

use std::time::Duration;

use serde_json::Value;

use super::{
    Asks, Login, Reply, Row,
    figure::{DAY, Figures, HOUR, fraction, object, text, time},
};
use crate::types::{
    common::Time,
    private::{Read, Says, Source, Verdict},
    usage::UsageFrom,
};

/// The program's own answer, read from its stdout.
pub const USAGE: Row = Row {
    source: Source {
        name: "agy.usage",
        vendor: "prov_google",
        says: Says::Everything,
    },
    login: Login::Harness,
    asks: Asks::None,
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What `agy usage --json` prints. The pool whose buckets begin with `gemini` is the one the harness
/// spends by default; another pool adds its own word to the id. A bucket without `reset_time` was
/// never opened, and has no reset.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    read(replies, at).unwrap_or_else(|| Read::of(Verdict::Failed))
}

fn read(replies: &[Reply], at: Time) -> Option<Read> {
    let reply = replies.first().filter(|r| matches!(r.status, 200..=299))?;
    let body = Value::Object(object(reply)?);
    let groups = body.pointer("/command/data/groups")?.as_array()?;
    let mut figures = Figures::new(UsageFrom::Provider, at);
    let buckets = groups.iter().filter_map(|g| g["buckets"].as_array());
    for bucket in buckets.flatten() {
        add(&mut figures, bucket);
    }
    Some(figures.finish())
}

fn add(figures: &mut Figures, bucket: &Value) {
    let Some(word) = text(bucket.get("window")) else {
        return;
    };
    let Some(id) = text(bucket.get("id")) else {
        return;
    };
    let left = bucket["remaining_fraction"].as_f64();
    let left = left.filter(|left| (0.0..=1.0).contains(left));
    let used = left.and_then(|left| fraction(1.0 - left));
    let resets_at = time(bucket.get("reset_time"));
    let length_s = match word {
        "5h" => 5 * HOUR,
        "weekly" => 7 * DAY,
        other => return figures.unknown_window(other, used, resets_at),
    };
    let pool = id
        .split('-')
        .next()
        .filter(|pool| !pool.starts_with("gemini"));
    figures.window(length_s, pool, used, resets_at);
}
