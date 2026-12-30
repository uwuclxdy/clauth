//! Token Harbor: the free allowance as the headers of one completion's reply carry it.

use std::time::Duration;

use serde_json::Value;

use super::{
    Asks, Login, Reply, Row,
    figure::{DAY, Figures, answer, share},
};
use crate::types::{
    common::Time,
    private::{AccountFacts, Read, Says, Source, Verdict},
    usage::UsageFrom,
};

/// What the headers of a completion's reply say. The vendor leaves them out whenever the request had
/// tools, so no session ever gets them, only a request of clauth's own.
pub const HEADERS: Row = Row {
    source: Source {
        name: "tokenharbor.headers",
        vendor: "prov_tokenharbor",
        says: Says::ItsPart,
    },
    login: Login::Key,
    asks: Asks::None,
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What the reply says: the share of the free allowance used, and when it resets.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let Some(reply) = replies.first() else {
        return Read::of(Verdict::Failed);
    };
    if let Err(verdict) = answer(reply, at, own_refusal) {
        return Read::of(verdict);
    }
    let used = reply
        .header("x-th-free-used-pct")
        .and_then(|value| share(value.parse().ok()?));
    if used.is_none() {
        return Read::of(Verdict::Failed);
    }
    let resets_at = reply
        .header("x-th-free-resets")
        .and_then(|value| value.parse().ok());
    let mut figures = Figures::new(UsageFrom::Headers, at);
    // The free allowance runs a rolling week.
    figures.window(7 * DAY, None, used, resets_at);
    Read {
        account: AccountFacts {
            plan: reply
                .header("x-th-plan")
                .filter(|plan| !plan.is_empty())
                .map(ToOwned::to_owned),
            ..AccountFacts::default()
        },
        ..figures.finish()
    }
}

/// Whether the body is the gateway's own refusal of the key.
fn own_refusal(body: &Value, status: u16) -> bool {
    let error = &body["error"];
    error["type"] == "authentication_error" || (status == 401 && error["code"] == 401)
}
