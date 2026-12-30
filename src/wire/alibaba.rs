//! Alibaba Model Studio (Qwen Cloud) Token Plan: the console gateway's three replies, one reading.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{DAY, Figures, HOUR, fraction, object, retry_after, text},
};

use crate::types::{
    common::Time,
    private::{AccountFacts, Read, Says, Source, Verdict},
    usage::UsageFrom,
};

const VENDOR: &str = "prov_alibaba";
const HOST: Host = Host::Fixed("https://bailian-singapore-cs.alibabacloud.com");
const HEADERS: &[(&str, &str)] = &[
    ("accept", "*/*"),
    ("content-type", "application/x-www-form-urlencoded"),
];

/// The gateway's codes for a console session that is over, under HTTP 200.
const LOGIN_CODES: [&str; 2] = ["BailianGateway.Login.NotLogined", "ConsoleNeedLogin"];

const ASKS: &[Ask] = &[
    Ask {
        method: "POST",
        host: HOST,
        path: "/cli/api.json?action=IntlBroadScopeAspnGateway&product=sfm_bailian&api=zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fusage",
        headers: HEADERS,
    },
    Ask {
        method: "POST",
        host: HOST,
        path: "/cli/api.json?action=IntlBroadScopeAspnGateway&product=sfm_bailian&api=zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fsubscription",
        headers: HEADERS,
    },
    Ask {
        method: "POST",
        host: HOST,
        path: "/cli/api.json?action=IntlBroadScopeAspnGateway&product=sfm_bailian&api=zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fquota-config",
        headers: HEADERS,
    },
];

/// The usage, subscription and quota-config replies, in that order.
pub const USAGE: Row = Row {
    source: Source {
        name: "alibaba.usage",
        vendor: VENDOR,
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::Every(ASKS),
    at_most_every: Duration::ZERO,
    read: usage,
};

/// What the three replies say. The usage reply gives the windows and the subscription reply the
/// plan; a failed subscription or quota-config reply takes nothing from the windows.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let Some(first) = replies.first() else {
        return Read::of(Verdict::Failed);
    };
    let body = match answer(first, at) {
        Ok(body) => body,
        Err(verdict) => return Read::of(verdict),
    };
    let mut figures = Figures::new(UsageFrom::Usage, at);
    for (share, reset, length_s) in [
        ("per5HourPercentage", "per5HourResetTime", 5 * HOUR),
        ("per1MonthPercentage", "per1MonthResetTime", 30 * DAY),
    ] {
        if let Some(share) = body.get(share) {
            let used = share.as_f64().and_then(fraction);
            let resets_at = body.get(reset).and_then(Value::as_i64);
            figures.window(length_s, None, used, resets_at.and_then(Time::from_millis));
        }
    }
    let plan = replies
        .get(1)
        .and_then(|reply| answer(reply, at).ok())
        .and_then(|subscription| text(subscription.get("specCode")).map(ToOwned::to_owned));
    Read {
        account: AccountFacts {
            plan,
            ..AccountFacts::default()
        },
        ..figures.finish()
    }
}

/// The API payload inside the gateway's nested envelopes, or what the answer says instead.
fn answer(reply: &Reply, at: Time) -> Result<Value, Verdict> {
    if reply.status == 429 {
        return Err(Verdict::Limited {
            until: retry_after(reply, at),
        });
    }
    if !(200..300).contains(&reply.status) {
        return Err(Verdict::Failed);
    }
    let body = Value::Object(object(reply).ok_or(Verdict::Failed)?);
    let gateway = &body["data"];
    let code = text(gateway.get("errorCode"));
    if code.is_some_and(|code| LOGIN_CODES.contains(&code)) {
        return Err(Verdict::ConsoleEnded);
    }
    if gateway.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(Verdict::Failed);
    }
    let inner = gateway
        .get("DataV2")
        .and_then(|outer| outer.get("data"))
        .and_then(Value::as_object)
        .filter(|inner| inner.get("success").and_then(Value::as_bool) == Some(true))
        .ok_or(Verdict::Failed)?;
    inner
        .get("data")
        .filter(|data| data.is_object())
        .cloned()
        .ok_or(Verdict::Failed)
}
