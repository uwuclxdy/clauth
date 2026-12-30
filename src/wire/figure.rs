//! What every adapter needs: figures with their ids, and the values that vendors write in many ways.

use jiff::fmt::rfc2822::DateTimeParser;
use serde_json::{Map, Value};

use super::Reply;
use crate::types::{
    common::{Extra, Id, Number, Time},
    private::{Read, Verdict},
    usage::{Usage, UsageFrom, UsageState, UsageType},
};

pub(super) const HOUR: u64 = 3_600;
pub(super) const DAY: u64 = 24 * HOUR;

impl Read {
    /// A reply that is no good answer.
    pub(super) fn of(verdict: Verdict) -> Self {
        Self {
            verdict: Some(verdict),
            ..Self::default()
        }
    }
}

/// The figures of one reply.
#[derive(Debug)]
pub(super) struct Figures {
    from: UsageFrom,
    at: Time,
    list: Vec<Usage>,
    /// The ids of those that the reply names with a share or an amount that nobody can read.
    unread: Vec<String>,
}

impl Figures {
    pub(super) fn new(from: UsageFrom, at: Time) -> Self {
        Self {
            from,
            at,
            list: Vec::new(),
            unread: Vec::new(),
        }
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.list.iter().any(|figure| figure.id.as_str() == id)
    }

    /// Adds a figure under the id that says what it measures. The caller fills in what the reply
    /// says beside this.
    pub(super) fn add(
        &mut self,
        id: &str,
        name: &str,
        r#type: UsageType,
        rest: impl FnOnce(&mut Usage),
    ) {
        let Ok(id) = Id::new(id) else {
            return;
        };
        let mut figure = Usage {
            id,
            r#type,
            name: name.to_owned(),
            unit: None,
            used: None,
            left: None,
            of: None,
            length_s: None,
            resets_at: None,
            expires_at: None,
            model: None,
            read_at: Some(self.at),
            from: Some(self.from.clone()),
            state: UsageState::Live,
            guessed: None,
            pace: None,
            text: None,
            extra: Extra::default(),
        };
        rest(&mut figure);
        self.list.push(figure);
    }

    /// Notes that the reply names this figure and nobody can read it.
    pub(super) fn cannot_read(&mut self, id: String) {
        self.unread.push(id);
    }

    /// Adds a window of which a share is used. `None`: nobody can read the share that is there.
    pub(super) fn share(
        &mut self,
        id: &str,
        used: Option<Number>,
        resets_at: Option<Time>,
        rest: impl FnOnce(&mut Usage),
    ) {
        if used.is_none() {
            return self.cannot_read(id.to_owned());
        }
        self.add(id, id, UsageType::Window, |figure| {
            figure.unit = Some("percent".to_owned());
            figure.used = used;
            figure.resets_at = resets_at;
            rest(figure);
        });
    }

    /// Adds a window that is named after its length, and after a pool that has one of its own.
    pub(super) fn window(
        &mut self,
        length_s: u64,
        pool: Option<&str>,
        used: Option<Number>,
        resets_at: Option<Time>,
    ) {
        let (mut id, is_guessed) = length_id(length_s);
        if let Some(pool) = pool {
            id = format!("{id}:{}", id_of(pool));
        }
        self.share(&id, used, resets_at, |figure| {
            figure.length_s = Some(length_s);
            figure.guessed = is_guessed.then_some(true);
        });
    }

    /// Adds a window whose name nobody here knows: it keeps the vendor's word, and its length is
    /// not said. One without an end can be anything, and is left out.
    pub(super) fn unknown_window(
        &mut self,
        word: &str,
        used: Option<Number>,
        resets_at: Option<Time>,
    ) {
        if resets_at.is_none() {
            return;
        }
        self.share(&id_of(word), used, resets_at, |figure| {
            figure.name = words(word);
            figure.guessed = Some(true);
        });
    }

    /// The list in an order of its own, so the order of a reply means nothing. Of two that say they
    /// are the same the fuller one stays. With a figure that nobody can read it is no good answer.
    pub(super) fn finish(mut self) -> Read {
        self.list
            .sort_by_cached_key(|figure| (order(figure), std::cmp::Reverse(figure.used)));
        self.list.dedup_by(|next, first| next.id == first.id);
        let is_missing = |id: &String| !self.list.iter().any(|figure| figure.id.as_str() == id);
        self.unread.retain(is_missing);
        Read {
            verdict: (!self.unread.is_empty()).then_some(Verdict::Failed),
            figures: self.list,
            unread: self.unread,
            ..Read::default()
        }
    }
}

/// The order in which figures are listed: the shortest window first, what is no window last.
fn order(figure: &Usage) -> (u64, Id) {
    (figure.length_s.unwrap_or(u64::MAX), figure.id.clone())
}

/// A vendor's word as an id: the signs that an id has a use for go.
pub(super) fn id_of(word: &str) -> String {
    let plain = |sign: char| {
        if sign.is_alphanumeric() || matches!(sign, '_' | '-' | '.' | ':') {
            sign.to_lowercase().next().unwrap_or(sign)
        } else {
            '-'
        }
    };
    word.trim().chars().take(100).map(plain).collect()
}

/// A vendor's word as a name: `TIME_LIMIT` is `time limit`, `modelCode` is `model code`.
pub(super) fn words(word: &str) -> String {
    let mut name = String::with_capacity(word.len());
    let mut after_small = false;
    for sign in word.chars().take(100) {
        if matches!(sign, '_' | '-' | ' ') {
            name.push(' ');
            after_small = false;
            continue;
        }
        if sign.is_uppercase() && after_small {
            name.push(' ');
        }
        name.extend(sign.to_lowercase());
        after_small = sign.is_lowercase() || sign.is_ascii_digit();
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The id of a window that a reply names only by its length: `5h`, `7d`, `month` (30 days), or its
/// own whole days, hours or minutes. The flag says that nobody here knows it, so it is guessed.
pub(super) fn length_id(length_s: u64) -> (String, bool) {
    for (known, id) in [(5 * HOUR, "5h"), (7 * DAY, "7d"), (30 * DAY, "month")] {
        if length_s == known {
            return (id.to_owned(), false);
        }
    }
    let (unit, sign) = match length_s {
        // One day reads as 24h.
        length if length > DAY && length.is_multiple_of(DAY) => (DAY, "d"),
        length if length.is_multiple_of(HOUR) => (HOUR, "h"),
        _ => (60, "m"),
    };
    let count = length_s / unit;
    (format!("{count}{sign}"), true)
}

/// The body as an object, `None` for everything that is none: a page, an empty or a cut body.
pub(super) fn object(reply: &Reply) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&reply.body) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// An amount, which can be below nothing.
pub(super) fn number(value: Option<&Value>) -> Option<Number> {
    Number::new(value?.as_f64()?)
}

/// A share in percent, as the vendor gave it.
pub(super) fn percent(value: Option<&Value>) -> Option<Number> {
    share(value?.as_f64()?)
}

/// A share out of a fraction. `0.29 * 100` is a hair below 29 in a double, and shares are held
/// against whole lines, so it is rounded to a millionth of a percent.
pub(super) fn fraction(fraction: f64) -> Option<Number> {
    share((fraction * 100.0 * 1e6).round() / 1e6)
}

/// More than 100 happens, and nobody has more than all. Less than nothing says nothing.
pub(super) fn share(percent: f64) -> Option<Number> {
    let percent = Number::new(percent).filter(|percent| percent.get() >= 0.0)?;
    Some(percent.min(Number::from(100)))
}

/// A text that says something.
pub(super) fn text(value: Option<&Value>) -> Option<&str> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

/// A moment written as RFC 3339.
pub(super) fn time(value: Option<&Value>) -> Option<Time> {
    text(value)?.parse().ok()
}

/// A moment in seconds since 1970.
pub(super) fn seconds(seconds: i64) -> Option<Time> {
    Time::from_millis(seconds.checked_mul(1_000)?)
}

/// Until when `retry-after` asks to wait, `None` when that is no time from now.
pub(super) fn retry_after(reply: &Reply, at: Time) -> Option<Time> {
    let value = reply.header("retry-after")?;
    let until = match value.parse::<i64>() {
        Ok(wait) => Time::from_millis(at.as_millis().checked_add(wait.checked_mul(1_000)?)?)?,
        Err(_) => DateTimeParser::new().parse_timestamp(value).ok()?.into(),
    };
    (until > at).then_some(until)
}

/// Whether a reply is a good answer. `blames` says whether the JSON body is the vendor's own refusal
/// of the credential: only that is `Rejected`, and a page of a firewall with the same status is
/// `Failed`. A 429 is `Limited`.
pub(super) fn answer(
    reply: &Reply,
    at: Time,
    blames: impl FnOnce(&Value, u16) -> bool,
) -> Result<(), Verdict> {
    match reply.status {
        200..=299 => Ok(()),
        429 => Err(Verdict::Limited {
            until: retry_after(reply, at),
        }),
        status => {
            let body: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
            if matches!(status, 401 | 403) && blames(&body, status) {
                Err(Verdict::Rejected)
            } else {
                Err(Verdict::Failed)
            }
        }
    }
}
