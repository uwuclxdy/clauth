//! OpenAI: the usage route of codex, and the limits that codex writes into its session files.

use std::time::Duration;

use serde_json::Value;

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{Figures, answer, id_of, length_id, object, percent, seconds, text},
};
use crate::types::{
    common::{Number, Time},
    private::{AccountFacts, Read, Says, Source, Verdict},
    usage::{UsageFrom, UsageType},
};

const fn row(name: &'static str, says: Says, asks: Asks) -> Row {
    Row {
        source: Source {
            name,
            vendor: "prov_openai",
            says,
        },
        login: Login::Harness,
        asks,
        at_most_every: Duration::ZERO,
        read: usage,
    }
}

/// The route that codex asks for its limits.
pub const USAGE: Row = row(
    "openai.usage",
    Says::Everything,
    Asks::Every(&[Ask {
        method: "GET",
        host: Host::Fixed("https://chatgpt.com"),
        path: "/backend-api/wham/usage",
        headers: &[("user-agent", "codex_cli_rs")],
    }]),
);

/// The limits that come along with a session's reply, as `rate_limits` in its file.
pub const REPORT: Row = row("openai.report", Says::Along, Asks::None);

/// A window as either reply has it.
struct Window {
    /// `None`: nobody can read it.
    used: Option<Number>,
    length_s: u64,
    resets_at: Option<Time>,
    /// Why nothing more is served, on the window that is spent.
    why: Option<String>,
}

/// What either reply says. A window is named by its length: `primary` is 7 days on one plan and 30
/// on another.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    read(replies, at).unwrap_or_else(Read::of)
}

fn read(replies: &[Reply], at: Time) -> Result<Read, Verdict> {
    let reply = replies.first().ok_or(Verdict::Failed)?;
    answer(reply, at, |body, _| is_own_refusal(body))?;
    let body = object(reply).map(Value::Object).ok_or(Verdict::Failed)?;
    let known = ["rate_limit", "primary", "secondary", "credits", "plan_type"];
    if !known.iter().any(|key| body.get(*key).is_some()) {
        return Err(Verdict::Failed);
    }

    // The route wraps its windows, the report does not.
    let limits = body.get("rate_limit").unwrap_or(&body);
    let names = ["primary_window", "secondary_window", "primary", "secondary"];
    let mut windows: Vec<Window> = names
        .iter()
        .filter_map(|name| window(limits.get(*name)?, at))
        .collect();
    let why = &body["rate_limit_reached_type"];
    if !why.is_null() || limits["limit_reached"] == true {
        spend(&mut windows, why);
    }

    let mut figures = Figures::new(UsageFrom::Usage, at);
    // Codex reports each bucket that a reply names, and one model can have a bucket of its own.
    let bucket = text(body.get("limit_id")).filter(|bucket| *bucket != "codex");
    for window in windows {
        add(&mut figures, window, bucket);
    }
    credits(&mut figures, &body["credits"]);
    Ok(Read {
        account: AccountFacts {
            plan: text(body.get("plan_type")).map(str::to_ascii_lowercase),
            ..AccountFacts::default()
        },
        ..figures.finish()
    })
}

fn window(raw: &Value, at: Time) -> Option<Window> {
    let whole = |name: &str| raw.get(name)?.as_i64().filter(|value| *value > 0);
    let length = whole("limit_window_seconds")
        .or_else(|| whole("window_minutes")?.checked_mul(60))
        .and_then(|length| u64::try_from(length).ok())?;
    let resets_at = whole("reset_at")
        .or_else(|| whole("resets_at"))
        .and_then(seconds)
        .or_else(|| {
            let after = whole("reset_after_seconds")?.checked_mul(1_000)?;
            Time::from_millis(at.as_millis().checked_add(after)?)
        });
    Some(Window {
        used: percent(raw.get("used_percent")),
        length_s: length,
        resets_at,
        why: None,
    })
}

/// The vendor says that a limit is reached and not which: it is the fullest window, whatever share
/// stands there.
fn spend(windows: &mut [Window], why: &Value) {
    let known = windows.iter_mut().filter(|window| window.used.is_some());
    let Some(fullest) = known.max_by_key(|window| window.used) else {
        return;
    };
    fullest.used = Number::new(100.0);
    let word = why.get("type").or_else(|| why.get("kind"));
    fullest.why = text(Some(word.unwrap_or(why))).map(ToOwned::to_owned);
}

fn add(figures: &mut Figures, window: Window, bucket: Option<&str>) {
    let (mut id, is_guessed) = length_id(window.length_s);
    if let Some(bucket) = bucket {
        id = format!("{id}:{}", id_of(bucket));
    }
    figures.share(&id, window.used, window.resets_at, |figure| {
        figure.length_s = Some(window.length_s);
        figure.text = window.why;
        figure.guessed = is_guessed.then_some(true);
    });
}

/// Bought credits, where the account has any. A free account says `"0"` all the same.
fn credits(figures: &mut Figures, credits: &Value) {
    if credits["has_credits"] != true {
        return;
    }
    let balance = &credits["balance"];
    let written = || balance.as_str()?.trim().parse().ok();
    let left = balance.as_f64().or_else(written).and_then(Number::new);
    if let Some(left) = left {
        figures.add("balance:credit", "credits", UsageType::Balance, |figure| {
            figure.unit = Some("credit".to_owned());
            figure.left = Some(left);
        });
    }
}

/// Whether the body is OpenAI's own refusal of the login or the key.
fn is_own_refusal(body: &Value) -> bool {
    let error = &body["error"];
    let word = error["code"].as_str().or_else(|| error["type"].as_str());
    body["detail"] == "Unauthorized"
        || word.is_some_and(|word| ["invalid_api_key", "invalid_token"].contains(&word))
}
