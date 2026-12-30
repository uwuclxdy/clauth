//! OpenRouter: the account's wallet from `GET /api/v1/credits` and a key's own cap from
//! `GET /api/v1/key`.

use std::time::Duration;

use serde_json::{Map, Value};

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{Figures, answer, number, object, text},
};
use crate::types::{
    common::{Number, Time},
    private::{Read, Says, Source, Verdict},
    usage::{UsageFrom, UsageType},
};

const fn ask(path: &'static str) -> Ask {
    Ask {
        method: "GET",
        host: Host::OfEndpoint,
        path,
        headers: &[],
    }
}

/// Both routes answer one reading: the account's wallet, and a cap on the key asked with.
pub const USAGE: Row = Row {
    source: Source {
        name: "openrouter.usage",
        vendor: "prov_openrouter",
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::Every(&[ask("/api/v1/credits"), ask("/api/v1/key")]),
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What the replies say, each half on its own or both together.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let mut figures = Figures::new(UsageFrom::Provider, at);
    let mut good = false;
    let mut limited = None;
    for reply in replies {
        let Err(verdict) = answer(reply, at, own_refusal) else {
            if let Some(body) = object(reply) {
                let data = body.get("data").and_then(Value::as_object);
                good |= data.is_some_and(|data| read_data(&mut figures, data));
            }
            continue;
        };
        match verdict {
            Verdict::Rejected => return Read::of(Verdict::Rejected),
            Verdict::Limited { .. } => limited = Some(verdict),
            _ => {}
        }
    }
    let mut read = figures.finish();
    let failed = !good || read.verdict.is_some();
    read.verdict = limited.or_else(|| failed.then_some(Verdict::Failed));
    read
}

/// Adds what one reply says; false when it is no good answer.
fn read_data(figures: &mut Figures, data: &Map<String, Value>) -> bool {
    if data.contains_key("total_credits") || data.contains_key("total_usage") {
        let both = number(data.get("total_credits")).zip(number(data.get("total_usage")));
        let Some((credits, usage)) = both else {
            figures.cannot_read("balance:usd".to_owned());
            return false;
        };
        let Some(left) = Number::new(credits.get() - usage.get()) else {
            return false;
        };
        figures.add("balance:usd", "USD balance", UsageType::Balance, |figure| {
            figure.unit = Some("USD".to_owned());
            figure.left = Some(left);
        });
    } else {
        cap(figures, data);
    }
    true
}

/// Adds a key's own cap: the spend of its reset period against the cap, and what is left under it.
fn cap(figures: &mut Figures, data: &Map<String, Value>) {
    let (period, spent) = match text(data.get("limit_reset")) {
        Some("daily") => ("day", "usage_daily"),
        Some("weekly") => ("week", "usage_weekly"),
        Some("monthly") => ("month", "usage_monthly"),
        // A cap that never starts anew has no period to be named after.
        _ => return,
    };
    let id = format!("spend:{period}");
    // Null is a key without a cap.
    let Some(limit) = data.get("limit").filter(|limit| !limit.is_null()) else {
        return;
    };
    let of = number(Some(limit));
    if of.is_none() {
        return figures.cannot_read(id);
    }
    figures.add(&id, "Key spend", UsageType::Meter, |figure| {
        figure.unit = Some("USD".to_owned());
        // What the person's own keys at other vendors cost counts too, where the key says so.
        let byok = (data.get("include_byok_in_limit") == Some(&Value::Bool(true)))
            .then(|| number(data.get(&format!("byok_{spent}"))))
            .flatten();
        figure.used = number(data.get(spent))
            .and_then(|used| Number::new(used.get() + byok.map_or(0.0, Number::get)));
        figure.left = number(data.get("limit_remaining"));
        figure.of = of;
    });
}

/// Whether the body is OpenRouter's own refusal of the key. A 403 of its own refuses the route to a
/// key that serves everything else: `/credits` is for management keys.
fn own_refusal(body: &Value, status: u16) -> bool {
    status == 401 && body["error"]["code"] == 401
}
