//! The guesser, for a provider that has no adapter: it asks where others keep their usage, and takes
//! what looks like it. Every figure of it is `guessed`.
//!
//! A share with the end of its window is a window, a share alone a meter. Only a reply without any
//! share gives its amounts, and they are `raw`, because nothing says what they count.

use std::time::Duration;

use serde_json::{Map, Value};

use super::{
    Ask, Asks, Host, Login, Reply, Row,
    figure::{DAY, Figures, HOUR, fraction, id_of, object, percent, retry_after, seconds, words},
};
use crate::types::{
    common::{Number, Time},
    private::{AccountFacts, Read, Says, Source, Verdict},
    usage::{UsageFrom, UsageType},
};

const fn at(path: &'static str) -> Ask {
    Ask {
        method: "GET",
        host: Host::OfEndpoint,
        path,
        headers: &[("accept", "application/json")],
    }
}

/// Whatever a provider that nobody here knows says at the usual places.
pub const GUESS: Row = Row {
    source: Source {
        name: "guess",
        vendor: "prov_unknown",
        says: Says::Everything,
    },
    login: Login::Key,
    asks: Asks::FirstGood(&[
        at("/api/monitor/usage/quota/limit"),
        at("/api/oauth/usage"),
        at("/user/balance"),
        at("/v1/credits"),
        at("/api/credits"),
        at("/api/usage"),
        at("/usage"),
    ]),
    at_most_every: Duration::ZERO,
    read: guess,
};

// The words of each thing, in small letters.
const PLAN: &str = "level plan tier subscription subscription_type organization_type account_type";
const SHARE: &str = "percentage percent pct utilization utilization_pct used_percent usedpercent \
    used_pct";
const REST: &str = "remaining left";
const RESET: &str = "nextresettime resets_at reset_at resettime reset_time reset_date expiry \
    expires expires_at expirestime";
const LABEL: &str = "name modelcode model label title scope period category";
const AMOUNT: &str = "balance balances total total_balance granted_balance topped_up_balance \
    credit credits remaining left usage used currentvalue tokens total_tokens cost amount quota";
const CURRENCY: &str = "currency unit";

fn is_one_of(words: &str, key: &str) -> bool {
    words
        .split_whitespace()
        .any(|word| word.eq_ignore_ascii_case(key))
}

/// What looks like usage in a reply. A refusal of one of these places says nothing about the key:
/// nobody knows that it would have taken one.
pub fn guess(replies: &[Reply], at: Time) -> Read {
    let Some(reply) = replies.first() else {
        return Read::of(Verdict::Failed);
    };
    if reply.status == 429 {
        return Read::of(Verdict::Limited {
            until: retry_after(reply, at),
        });
    }
    let body = object(reply).filter(|body| (200..300).contains(&reply.status) && !is_error(body));
    let Some(body) = body.map(Value::Object) else {
        return Read::of(Verdict::Failed);
    };
    let mut plan = None;
    let mut figures = Figures::new(UsageFrom::Provider, at);
    walk(&body, None, &mut |fields, key| {
        plan = plan.take().or_else(|| plan_in(fields));
        share_in(fields, key, &mut figures);
    });
    let mut figures = figures.finish().figures;
    if figures.is_empty() {
        let mut amounts = Figures::new(UsageFrom::Provider, at);
        walk(&body, None, &mut |fields, _| {
            amounts_in(fields, &mut amounts);
        });
        figures = amounts.finish().figures;
    }
    if figures.is_empty() && plan.is_none() {
        return Read::of(Verdict::Failed);
    }
    for figure in &mut figures {
        figure.guessed = Some(true);
    }
    Read {
        figures,
        account: AccountFacts {
            plan,
            ..AccountFacts::default()
        },
        ..Read::default()
    }
}

/// Whether a body that came as a good one tells of an error: `{"code": 500, "success": false}`.
fn is_error(body: &Map<String, Value>) -> bool {
    let is_high = |key| {
        body.get(key)
            .and_then(Value::as_i64)
            .is_some_and(|code| code >= 400)
    };
    body.get("success").and_then(Value::as_bool) == Some(false)
        || is_high("code")
        || is_high("status")
}

/// Who looks at an object, with the key that names it.
type See<'a> = &'a mut dyn FnMut(&Map<String, Value>, Option<&str>);

/// Shows every object to `see`. What stands in a list has the key of the
/// list only when that is a window's name: `"5h": [..]`.
fn walk(value: &Value, key: Option<&str>, see: See<'_>) {
    match value {
        Value::Object(fields) => {
            see(fields, key);
            for (key, value) in fields {
                walk(value, Some(key), see);
            }
        }
        Value::Array(items) => {
            let key = key.filter(|key| length_of(key).is_some());
            for item in items {
                walk(item, key, see);
            }
        }
        _ => {}
    }
}

/// The first field with one of these names from which something can be read.
fn first<'f, T>(
    fields: &'f Map<String, Value>,
    names: &str,
    read: impl Fn(&'f Value) -> Option<T>,
) -> Option<T> {
    fields
        .iter()
        .filter(|(key, _)| is_one_of(names, key))
        .find_map(|(_, value)| read(value))
}

fn plan_in(fields: &Map<String, Value>) -> Option<String> {
    let plan = first(fields, PLAN, |value| {
        value.as_str().map(str::trim).filter(|plan| {
            // A longer one is a text about something else.
            !plan.is_empty() && plan.len() <= 32
        })
    });
    plan.map(ToOwned::to_owned)
}

/// Adds the share that an object has: a percent, or a rest between 0 and 1 beside a reset, without
/// which it could as well be a balance.
fn share_in(fields: &Map<String, Value>, key: Option<&str>, figures: &mut Figures) {
    let resets_at = first(fields, RESET, moment);
    let used = first(fields, SHARE, |value| {
        percent(Some(value)).filter(|_| value.as_f64() <= Some(100.0))
    });
    let used = used.or_else(|| {
        resets_at?;
        let rest = first(fields, REST, Value::as_f64)?;
        (0.0..=1.0)
            .contains(&rest)
            .then(|| fraction(1.0 - rest))
            .flatten()
    });
    let Some(used) = used else {
        return;
    };
    // The key of an object is a window's own name, which its label only describes, or that of
    // whatever it lies in. A type says least: several have the same.
    let label = |words| first(fields, words, Value::as_str);
    let word = key
        .filter(|word| length_of(word).is_some())
        .or_else(|| label(LABEL))
        .or(key)
        .or_else(|| label("type"))
        .unwrap_or("usage");
    let length_s = length_of(word);
    let (id, name) = if length_s.is_some() {
        (word.to_ascii_lowercase(), word.to_ascii_lowercase())
    } else {
        (id_of(word), words(word))
    };
    let r#type = if resets_at.is_some() {
        UsageType::Window
    } else {
        UsageType::Meter
    };
    figures.add(&id, &name, r#type, |figure| {
        figure.unit = Some("percent".to_owned());
        figure.used = Some(used);
        figure.length_s = length_s;
        figure.resets_at = resets_at;
    });
}

/// Adds the amounts of an object under the vendor's words, as texts. A currency beside them tells
/// two objects apart.
fn amounts_in(fields: &Map<String, Value>, figures: &mut Figures) {
    let currency = first(fields, CURRENCY, Value::as_str);
    for (word, value) in fields {
        if !is_one_of(AMOUNT, word) {
            continue;
        }
        let number = value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .and_then(Number::new);
        if let Some(number) = number {
            let (mut id, mut text) = (id_of(word), number.to_string());
            if let Some(currency) = currency {
                id = format!("{id}:{}", id_of(currency));
                text = format!("{text} {currency}");
            }
            figures.add(&id, &words(word), UsageType::Raw, |figure| {
                figure.text = Some(text);
            });
        }
    }
}

/// A moment as a text, or in seconds or milliseconds since 1970: a number past 10^12 would be a year
/// far ahead in seconds.
fn moment(value: &Value) -> Option<Time> {
    match value.as_i64() {
        Some(number) if number > 1_000_000_000_000 => Time::from_millis(number),
        Some(number) => seconds(number),
        None => value.as_str()?.trim().parse().ok(),
    }
}

/// The length of a window that is named after it: `5h`, `7D`, `30d`.
fn length_of(word: &str) -> Option<u64> {
    let unit = match word.chars().next_back()? {
        'h' | 'H' => HOUR,
        'd' | 'D' => DAY,
        _ => return None,
    };
    let count: u64 = word[..word.len() - 1].parse().ok()?;
    let length = count.checked_mul(unit)?;
    // Longer than time itself is a word that only looks like a window.
    i64::try_from(length)
        .is_ok_and(|length| length > 0)
        .then_some(length)
}
