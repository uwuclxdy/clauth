//! DeepSeek: what is left in the wallets of an api key, from `GET /user/balance`.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{Figures, answer, id_of, object, text},
};
use crate::types::{
    common::{Number, Time},
    private::{Read, Says, Source, Verdict},
    usage::{UsageFrom, UsageType},
};

/// The route that reports what is left in each wallet of an api key.
pub const USAGE: Row = Row {
    source: Source {
        name: "deepseek.balance",
        vendor: "prov_deepseek",
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::Every(&[Ask {
        method: "GET",
        host: Host::OfEndpoint,
        path: "/user/balance",
        headers: &[],
    }]),
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What `/user/balance` says: a total per currency, with its granted and its topped-up purse.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let Some(reply) = replies.first() else {
        return Read::of(Verdict::Failed);
    };
    if let Err(verdict) = answer(reply, at, |body, _| {
        body["error"]["type"] == "authentication_error"
    }) {
        return Read::of(verdict);
    }
    let Some(body) = object(reply) else {
        return Read::of(Verdict::Failed);
    };
    let Some(infos) = body.get("balance_infos").and_then(Value::as_array) else {
        return Read::of(Verdict::Failed);
    };
    let mut figures = Figures::new(UsageFrom::Provider, at);
    for info in infos {
        let Some(currency) = text(info.get("currency")) else {
            continue;
        };
        let id = id_of(currency);
        for (suffix, field, word) in [
            ("", "total_balance", "balance"),
            (":granted", "granted_balance", "granted"),
            (":topped_up", "topped_up_balance", "topped up"),
        ] {
            let Some(left) = amount(&info[field]) else {
                if info.get(field).is_some() {
                    figures.cannot_read(format!("balance:{id}{suffix}"));
                }
                continue;
            };
            figures.add(
                &format!("balance:{id}{suffix}"),
                &format!("{currency} {word}"),
                UsageType::Balance,
                |figure| {
                    figure.unit = Some(currency.to_owned());
                    figure.left = Some(left);
                },
            );
        }
    }
    figures.finish()
}

/// An amount that the reply writes either as a string or as a number.
fn amount(value: &Value) -> Option<Number> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    Number::new(number)
}
