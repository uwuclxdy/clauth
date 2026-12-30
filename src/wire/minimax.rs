//! MiniMax: the share used of each plan bucket's interval and weekly windows.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{DAY, Figures, HOUR, fraction, object, retry_after, text},
};
use crate::types::{
    common::Time,
    private::{Read, Says, Source, Verdict},
    usage::UsageFrom,
};

/// The bucket the harness spends: its windows alone have the plain ids.
const BUCKET: &str = "general";

/// The token plan route.
pub const USAGE: Row = Row {
    source: Source {
        name: "minimax.usage",
        vendor: "prov_minimax",
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::Every(&[Ask {
        method: "GET",
        host: Host::OfEndpoint,
        path: "/v1/token_plan/remains",
        headers: &[],
    }]),
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What the reply says of the plan's windows, or why it is no answer.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    replies.first().map_or_else(
        || Read::of(Verdict::Failed),
        |reply| match reply.status {
            429 => Read::of(Verdict::Limited {
                until: retry_after(reply, at),
            }),
            200..300 => read(reply, at).unwrap_or_else(Read::of),
            _ => Read::of(Verdict::Failed),
        },
    )
}

fn read(reply: &Reply, at: Time) -> Result<Read, Verdict> {
    let body = object(reply).ok_or(Verdict::Failed)?;
    let code = body
        .get("base_resp")
        .and_then(|resp| resp.get("status_code"));
    match code.and_then(Value::as_i64) {
        Some(0) => {}
        Some(1004 | 2049) => return Err(Verdict::Rejected),
        _ => return Err(Verdict::Failed),
    }
    let buckets = body
        .get("model_remains")
        .and_then(Value::as_array)
        .ok_or(Verdict::Failed)?;
    let mut figures = Figures::new(UsageFrom::Provider, at);
    for bucket in buckets {
        let Some(fields) = bucket.as_object() else {
            continue;
        };
        let Some(name) = text(fields.get("model_name")) else {
            continue;
        };
        for (share, value) in fields {
            add(&mut figures, bucket, name, share, value);
        }
    }
    Ok(figures.finish())
}

/// Adds one window of a bucket: what is left becomes what is used, and a bucket other than
/// `general` follows the id after a colon.
fn add(figures: &mut Figures, bucket: &Value, name: &str, share: &str, value: &Value) {
    let (start, end, fallback) = match share {
        "current_interval_remaining_percent" => ("start_time", "end_time", 5 * HOUR),
        "current_weekly_remaining_percent" => ("weekly_start_time", "weekly_end_time", 7 * DAY),
        _ => return,
    };
    let resets_at = bucket
        .get(end)
        .and_then(Value::as_i64)
        .and_then(Time::from_millis);
    let length_s = span(bucket, start, end).unwrap_or(fallback);
    let pool = (name != BUCKET).then_some(name);
    let used = value.as_f64().and_then(|left| fraction(1.0 - left / 100.0));
    // The day is cut into intervals of 5 hours, and its last one has 4.
    if length_s == 4 * HOUR && fallback == 5 * HOUR && pool.is_none() {
        return figures.share("5h", used, resets_at, |figure| {
            figure.length_s = Some(length_s);
        });
    }
    figures.window(length_s, pool, used, resets_at);
}

/// The span of a window that states both ends, in seconds.
fn span(bucket: &Value, start: &str, end: &str) -> Option<u64> {
    let from = bucket.get(start)?.as_i64()?;
    let to = bucket.get(end)?.as_i64()?;
    let secs = u64::try_from(to.checked_sub(from)? / 1_000).ok()?;
    (secs > 0).then_some(secs)
}
