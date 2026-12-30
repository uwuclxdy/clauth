//! The proxy contract: what `GET /clauth/v1/usage` says of one account and of the pool.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, ReadFn, Reply, Row,
    figure::{Figures, answer, id_of, number, object, percent, text, time},
};
use crate::types::{
    common::{Id, Number, Time},
    private::{Read, Says, Source, Verdict},
    usage::{Usage, UsageFrom, UsageType},
};

const fn row(name: &'static str, read: ReadFn) -> Row {
    Row {
        source: Source {
            name,
            vendor: "prov_proxy",
            says: Says::Everything,
        },
        login: Login::Key,
        asks: Asks::Every(&[Ask {
            method: "GET",
            host: Host::OfEndpoint,
            path: "/clauth/v1/usage",
            headers: &[("accept", "application/json")],
        }]),
        at_most_every: Duration::ZERO,
        read,
    }
}

/// The account behind the profile's own key.
pub const USAGE: Row = row("proxy.usage", usage);

/// All accounts of the proxy together.
pub const POOL: Row = row("proxy.pool", pool);

/// What the proxy says of the one account that it answers for.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let blocks = match accounts(replies, at) {
        Ok(blocks) => blocks,
        Err(verdict) => return Read::of(verdict),
    };
    let [block] = blocks.as_slice() else {
        return Read::of(Verdict::Failed);
    };
    let mut read = reading(decode(block, at, UsageFrom::Proxy));
    read.account.id = text(block.get("account")).map(ToOwned::to_owned);
    read
}

/// What is left in all accounts together: one sum for each figure, in one unit. Money and tokens are
/// never added up, and a share of a window has no sum.
pub fn pool(replies: &[Reply], at: Time) -> Read {
    let blocks = match accounts(replies, at) {
        Ok(blocks) => blocks,
        Err(verdict) => return Read::of(verdict),
    };
    let mut sums: Vec<Usage> = Vec::new();
    for usage in blocks.iter().flat_map(|b| decode(b, at, UsageFrom::Pool)) {
        if usage.r#type != UsageType::Balance {
            continue;
        }
        let Some(left) = usage.left else { continue };
        let Some(of) = usage.of else { continue };
        let Some(index) = sums
            .iter()
            .position(|sum| sum.id == usage.id && sum.unit == usage.unit)
        else {
            let mut sum = usage;
            sum.used = None;
            sums.push(sum);
            continue;
        };
        let sum = &mut sums[index];
        sum.left = sum.left.and_then(|sum| Number::new(sum.get() + left.get()));
        sum.of = sum.of.and_then(|sum| Number::new(sum.get() + of.get()));
        // It changes with each of its parts. One account that nobody can read makes no old sum.
        sum.read_at = sum.read_at.max(usage.read_at);
    }
    sums.sort_by_key(|figure| (figure.id.clone(), figure.unit.clone()));
    // What stands there in several units says which it is, each of them.
    let ids: Vec<Id> = sums.iter().map(|sum| sum.id.clone()).collect();
    for sum in &mut sums {
        if ids.iter().filter(|id| **id == sum.id).count() > 1 {
            let unit = id_of(sum.unit.as_deref().unwrap_or("none"));
            sum.id = Id::new(format!("{}:{unit}", sum.id)).unwrap_or_else(|_| sum.id.clone());
        }
    }
    reading(sums)
}

fn accounts(replies: &[Reply], at: Time) -> Result<Vec<Value>, Verdict> {
    let reply = replies.first().ok_or(Verdict::Failed)?;
    answer(reply, at, |body, status| {
        status == 401 && body["error"] == "unauthorized"
    })?;
    let mut body = object(reply).ok_or(Verdict::Failed)?;
    match body.remove("accounts") {
        Some(Value::Array(blocks)) if blocks.iter().all(has_figures) => Ok(blocks),
        _ => Err(Verdict::Failed),
    }
}

fn has_figures(block: &Value) -> bool {
    block["figures"].is_array()
}

fn decode(block: &Value, at: Time, from: UsageFrom) -> Vec<Usage> {
    let mut figures = Figures::new(from, at);
    for figure in block["figures"].as_array().into_iter().flatten() {
        let _ = add(&mut figures, figure, at);
    }
    figures.finish().figures
}

fn add(figures: &mut Figures, figure: &Value, at: Time) -> Option<()> {
    let id = text(figure.get("id"))?;
    let kind = text(figure.get("kind"))?;
    let name = text(figure.get("label")).unwrap_or(id);
    let unit = unit_of(figure);
    let r#type = match kind {
        "window" => UsageType::Window,
        "balance" => UsageType::Balance,
        _ => UsageType::Raw,
    };
    // A balance alone can be below nothing.
    let is_signed = r#type == UsageType::Balance;
    let amount = |key| number(figure.get(key)).filter(|it| is_signed || it.get() >= 0.0);
    let [mut used, left, of] = ["used", "remaining", "limit"].map(amount);
    if unit.as_deref() == Some("percent") {
        used = percent(figure.get("used"));
    }
    let chain = figure.get("chain").and_then(Value::as_str);
    let id = chain.filter(|r| matches!(*r, "5h" | "7d")).unwrap_or(id);
    figures.add(id, name, r#type, |shown| {
        shown.unit = unit;
        shown.used = used;
        shown.left = left;
        shown.of = of.filter(|o| o.get() > 0.0);
        shown.length_s = figure["window_secs"].as_u64();
        shown.resets_at = time(figure.get("resets_at"));
        shown.text = text(figure.get("summary")).map(ToOwned::to_owned);
        shown.read_at = Some(time(figure.get("read_at")).unwrap_or(at));
    });
    Some(())
}

fn reading(figures: Vec<Usage>) -> Read {
    Read {
        figures,
        ..Read::default()
    }
}

fn unit_of(figure: &Value) -> Option<String> {
    let key = match text(figure.get("unit"))? {
        "currency" => "currency",
        "custom" => "unit_label",
        unit => return Some(unit.to_owned()),
    };
    text(figure.get(key)).map(ToOwned::to_owned)
}
