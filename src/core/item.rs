//! What the core decides about the pieces of a chat: what of them is shown, and what stands on the
//! topic of a chat that somebody looks at.

use std::{borrow::Cow, collections::BTreeMap, sync::LazyLock};

use regex::{Captures, Regex};
use serde::de::DeserializeOwned;
use serde_json::{Error, Value, json};

use super::{Change, Step, World};
use crate::types::{
    common::{Kind, chat_ref},
    host::HostReading,
    item::Item,
    question::Question,
    session::{Session, SessionId},
};

/// The items on the topic of a chat, and those of one stored page.
pub const MOST: u64 = 40;
/// The most bytes that the items of one answer have together. One item alone may have more.
const PAGE: usize = 48 * 1024;
/// The most bytes of one text in an answer. The rest of it stands behind a ref.
const TEXT: usize = 12 * 1024;
/// The most signs of a line, and of the first words behind a ref.
const LINE: usize = 400;

/// The state of this domain: what is on a topic is known where it was read.
#[derive(Debug, Default)]
pub struct Part;

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// What changed of the newest items of a chat that somebody looks at.
    Read {
        session: Box<Session>,
        items: Vec<Item>,
        questions: Vec<Question>,
        /// These are all of them, and what stood on the topic before goes.
        is_anew: bool,
    },
    /// Nobody looks at this chat any more, or it is gone.
    Left { session: SessionId },
    /// How far the reading of the chats is. `None`: everything was read.
    Reading(Option<HostReading>),
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

pub(super) fn step(_: &mut World, event: &super::Event, step: &mut Step) {
    let super::Event::Item(entered) = event else {
        return;
    };
    // It takes everything of the chat off its topic, and nothing off the one of a copy, whose items
    // have the same ids.
    let close = |session: &SessionId| Change::Deleted {
        kind: Kind::Session,
        id: session.clone().into(),
    };
    match &entered.event {
        Event::Read {
            session,
            items,
            questions,
            is_anew,
        } => {
            step.changes.extend(is_anew.then(|| close(&session.id)));
            let items = items.iter().cloned().map(Into::into);
            let questions = questions.iter().cloned().map(Into::into);
            let session = Session::clone(session).into();
            let shown = items.chain(questions).chain([session]);
            step.changes.extend(shown.map(Change::Shown));
        }
        Event::Left { session } => step.changes.push(close(session)),
        // It stands on the host.
        Event::Reading(_) => {}
    }
}

/// An item or a question as an answer gives it: masked first, so that no cut leaves half a secret,
/// then its texts cut.
pub fn for_answer<T: DeserializeOwned>(mut value: Value) -> Result<T, Error> {
    prepare(&mut value);
    serde_json::from_value(value)
}

fn prepare(value: &mut Value) {
    mask_all(value);
    cut(value);
}

/// As many of the items as fit into one answer, by their places: those nearest to `near`.
pub fn for_page(items: BTreeMap<u64, Value>, near: u64) -> BTreeMap<u64, Result<Item, Error>> {
    let mut offered: Vec<_> = items.into_iter().collect();
    offered.sort_by_key(|(place, _)| place.abs_diff(near));
    let mut left = PAGE;
    let mut page = BTreeMap::new();
    for (place, mut item) in offered {
        prepare(&mut item);
        let size = item.to_string().len();
        if size > left && !page.is_empty() {
            break;
        }
        left = left.saturating_sub(size);
        page.insert(place, serde_json::from_value(item));
    }
    page
}

/// Shortens what an item holds to what an answer has room for.
fn cut(item: &mut Value) {
    let session = item["session"].as_str().unwrap_or_default().to_owned();
    let place = item["place"].as_u64().unwrap_or_default();
    for (field, behind) in [("text", "rest"), ("say", "raw")] {
        let Some(text) = item[field].as_str().filter(|text| written(text) > TEXT) else {
            continue;
        };
        let rest = json!({
            "ref": chat_ref(&session, place, field), "bytes": text.len(),
            "media": "text/markdown",
        });
        item[field] = json!(cut_at(text, TEXT));
        item[behind] = rest;
    }
    if let Some(thinking) = item["thinking"]["text"].as_str() {
        item["thinking"]["text"] = json!(cut_at(thinking, TEXT));
    }
    for field in ["subject", "why", "preview"] {
        if let Some(text) = item[field].as_str() {
            item[field] = json!(shortened(text.trim(), field != "preview"));
        }
    }
    for field in ["input", "output", "raw"] {
        if let Some(first) = item[field]["preview"].as_str() {
            item[field]["preview"] = json!(shortened(first, false));
        }
    }
    let files = item.get_mut("files").and_then(Value::as_array_mut);
    let files = files.into_iter().flatten();
    for file in files.filter(|file| file["hunks"].is_array()) {
        let whole = file.to_string();
        let mut left = TEXT;
        let mut lines = LINE;
        let hunks = file["hunks"].as_array_mut().into_iter().flatten();
        for lines_of in hunks.filter_map(|hunk| hunk["lines"].as_array_mut()) {
            let fits = lines_of.iter().take(lines).take_while(|line| {
                let size = line.to_string().len();
                let fits = size <= left;
                left = left.saturating_sub(size);
                fits
            });
            let fits = fits.count();
            lines -= fits;
            if fits < lines_of.len() {
                lines_of.truncate(fits);
                left = 0;
            }
        }
        if left == 0 || lines == 0 {
            file["full"] = json!({
                "ref": chat_ref(&session, place, "files"), "bytes": whole.len(),
                "media": "application/json",
            });
        }
    }
}

/// The first signs of a text that an answer keeps, in one line when asked.
fn shortened(text: &str, is_one_line: bool) -> String {
    let line: String = text.chars().take(LINE).collect();
    if is_one_line {
        line.replace(['\n', '\r'], " ")
    } else {
        line
    }
}

/// How long the text is in JSON.
fn written(text: &str) -> usize {
    let escapes = text.bytes().map(|byte| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' => 2,
        0..32 => 6,
        _ => 1,
    });
    escapes.sum()
}

/// The beginning of the text that is no longer than this in JSON.
fn cut_at(text: &str, most: usize) -> &str {
    let mut left = most;
    let end = text.char_indices().find(|(at, sign)| {
        let size = written(&text[*at..*at + sign.len_utf8()]);
        let fits = size <= left;
        left = left.saturating_sub(size);
        !fits
    });
    end.map_or(text, |(end, _)| &text[..end])
}

/// What stands in the place of a secret.
const MASK: &str = "[REDACTED]";

/// The fields that no text of a chat gets into: ids, words of the contract, names of tools, modes
/// and models, and paths, by which a client asks for a file.
const NEVER_MASKED: [&str; 17] = [
    "id", "session", "turn", "at", "type", "ref", "media", "tool", "verb", "state", "child",
    "question", "from", "to", "path", "of", "step",
];

/// Masks every text in the value, but those of the fields above.
pub fn mask_all(value: &mut Value) {
    // A step without a better subject has its whole input there.
    if value["subject"].is_string() && value["subject"] == value["input"]["preview"] {
        value["subject"] = json!(masked_json(value["subject"].as_str().unwrap_or_default()));
    }
    if value["media"] == "application/json"
        && let Some(text) = value["preview"].as_str()
    {
        value["preview"] = json!(masked_json(text));
    }
    match value {
        Value::String(text) => {
            if let Cow::Owned(masked) = masked(text) {
                *text = masked;
            }
        }
        Value::Array(values) => values.iter_mut().for_each(mask_all),
        Value::Object(fields) => {
            for (name, value) in fields {
                if !NEVER_MASKED.contains(&name.as_str()) || !value.is_string() {
                    mask_all(value);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// What a key looks like, and what stands in its place. The order is load-bearing: the precise rules
/// run first and leave their mask, which the later ones never touch.
static KEYS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    let rules = [
        // The shapes in which vendors give out their keys.
        (r"\bsk-[A-Za-z0-9_-]{8,}", MASK),
        (r"\bgh[pousr]_[A-Za-z0-9]{20,}", MASK),
        (r"\bgithub_pat_[A-Za-z0-9_]{20,}", MASK),
        (r"(?i)\bxox[baprs]-[A-Za-z0-9-]{10,}", MASK),
        (r"\bAIza[A-Za-z0-9_-]{10,}", MASK),
        (r"\bAKIA[0-9A-Z]{16}\b", MASK),
        (r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", MASK),
        (r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=-]{8,}", "${1}[REDACTED]"),
        (r"(://[^\s:/@]+:)([^\s/@]+)(@)", "${1}[REDACTED]${3}"),
        // A name that says that it is secret, and the value behind it.
        (
            r#"(?i)("[a-z0-9_.-]*(?:token|secret|password|api[_-]?key|authorization)[a-z0-9_.-]*"\s*:\s*")((?:[^"\\]|\\.)*)(")"#,
            "${1}[REDACTED]${3}",
        ),
        // The same inside a text in quotes, as an agent writes JSON on a shell's line.
        (
            r#"(?i)(\\+"[a-z0-9_.-]*(?:token|secret|password|api[_-]?key|authorization)[a-z0-9_.-]*\\+"\s*:\s*\\+")((?:[^"\\]|\\+[^"\\])*)(\\+")"#,
            "${1}[REDACTED]${3}",
        ),
        (
            r#"(?i)\b([a-z0-9_.-]*(?:token|secret|password|api[_-]?key|authorization)[a-z0-9_.-]*\s*=\s*)([^\s"']+)"#,
            "${1}[REDACTED]",
        ),
    ];
    let compiled = rules.map(|(rule, to)| (compile(rule), to));
    compiled.into()
});

/// A long run of the signs that keys are made of.
static RUN: LazyLock<Regex> = LazyLock::new(|| compile(r"[A-Za-z0-9+/=_-]{24,}"));

fn compile(rule: &str) -> Regex {
    Regex::new(rule).expect("a rule written here is a valid pattern")
}

/// The text with a mask in the place of everything that looks like a secret: the tokens that
/// vendors give out, what stands behind a name such as `password`, and long runs of letters and
/// digits. A mask too many costs a word, one too few a key.
pub fn masked(text: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    for (rule, to) in &*KEYS {
        if rule.is_match(&out) {
            out = Cow::Owned(rule.replace_all(&out, *to).into_owned());
        }
    }
    if RUN.is_match(&out) {
        let hide = |run: &Captures<'_>| {
            let run = &run[0];
            // Words and paths have no digits, numbers no letters.
            let is_key = run.contains(|sign: char| sign.is_ascii_digit())
                && run.contains(|sign: char| sign.is_ascii_alphabetic());
            if is_key { MASK } else { run }.to_owned()
        };
        out = Cow::Owned(RUN.replace_all(&out, hide).into_owned());
    }
    out
}

/// Masks a text that is JSON in each of its strings as they are read, and then as a whole: a rule
/// does not know a quote or a new line that is written as an escape.
fn masked_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let mut is_escaped = false;
        let end = rest[start + 1..].bytes().position(|byte| {
            let is_end = byte == b'"' && !is_escaped;
            is_escaped = byte == b'\\' && !is_escaped;
            is_end
        });
        let Some(end) = end.map(|end| start + 1 + end + 1) else {
            break;
        };
        out.push_str(&rest[..start]);
        let written = &rest[start..end];
        let words = serde_json::from_str::<String>(written);
        match words.as_deref().map(masked) {
            Ok(Cow::Owned(masked)) => out.push_str(&json!(masked).to_string()),
            _ => out.push_str(written),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    masked(&out).into_owned()
}

#[cfg(test)]
mod tests;
