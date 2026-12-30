//! Z.ai: the share of a coding plan's token windows, from its quota route.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{DAY, Figures, HOUR, object, percent, retry_after, text},
};
use crate::types::{
    common::Time,
    private::{AccountFacts, Read, Says, Source, Verdict},
    usage::UsageFrom,
};

/// The quota route.
pub const USAGE: Row = Row {
    source: Source {
        name: "zai.usage",
        vendor: "prov_zai",
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::Every(&[Ask {
        method: "GET",
        host: Host::OfEndpoint,
        path: "/api/monitor/usage/quota/limit",
        headers: &[],
    }]),
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What the reply says of the plan and its windows, or why it is no answer.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    replies.first().map_or_else(
        || Read::of(Verdict::Failed),
        |reply| match reply.status {
            429 => Read::of(Verdict::Limited {
                until: retry_after(reply, at),
            }),
            200..300 => read(reply, at).unwrap_or_else(|| Read::of(refusal(reply))),
            _ => Read::of(refusal(reply)),
        },
    )
}

fn read(reply: &Reply, at: Time) -> Option<Read> {
    let body = object(reply)?;
    if body.get("success").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let data = body.get("data")?.as_object()?;
    let limits = data.get("limits")?.as_array()?;
    let mut figures = Figures::new(UsageFrom::Provider, at);
    for limit in limits {
        add(&mut figures, limit);
    }
    Some(Read {
        account: AccountFacts {
            plan: text(data.get("level")).map(ToOwned::to_owned),
            ..AccountFacts::default()
        },
        ..figures.finish()
    })
}

/// `TIME_LIMIT` is the MCP web tools' monthly quota, never an inference window.
fn add(figures: &mut Figures, limit: &Value) {
    let Some(kind) = text(limit.get("type")) else {
        return;
    };
    if kind == "TIME_LIMIT" {
        return;
    }
    let used = percent(limit.get("percentage"));
    let resets_at = limit
        .get("nextResetTime")
        .and_then(Value::as_i64)
        .and_then(Time::from_millis);
    match length(limit) {
        Some(length_s) => figures.window(length_s, None, used, resets_at),
        None => figures.unknown_window(kind, used, resets_at),
    }
}

/// A limit's length: `unit` 3 hours, 6 weeks, 5 months, times `number`.
fn length(limit: &Value) -> Option<u64> {
    let unit = match limit.get("unit")?.as_u64()? {
        3 => HOUR,
        6 => 7 * DAY,
        5 => 30 * DAY,
        _ => return None,
    };
    limit
        .get("number")?
        .as_u64()?
        .checked_mul(unit)
        .filter(|length| *length > 0)
}

/// Only the vendor's own error body refuses the key: `success: false` with code 1001 (measured
/// 2026-12-27, unauthenticated on `/api/anthropic/v1/models`). A firewall page or a proxy's 401 is
/// `Failed`.
fn refusal(reply: &Reply) -> Verdict {
    let is_auth = object(reply).as_ref().is_some_and(|body| {
        body.get("code").and_then(Value::as_i64) == Some(1001)
            && body.get("success").and_then(Value::as_bool) == Some(false)
    });
    if is_auth && matches!(reply.status, 200 | 401 | 403) {
        Verdict::Rejected
    } else {
        Verdict::Failed
    }
}
