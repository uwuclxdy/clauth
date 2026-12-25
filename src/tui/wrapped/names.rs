//! What the story calls a model id: the family it belongs to, the name a
//! sentence says, the short name an era goes by, and the creature that plays
//! it. An id whose name shows nothing is no name at all, and the caller can
//! tell; the same test answers for any text, folder names included.

use std::collections::{BTreeMap, BTreeSet};

use super::Family;
use crate::format::{draws_nothing, is_blank};
use crate::tokens::model_display_name;

/// The families an id belongs to by the word its name starts with, and the
/// creature that plays each.
const OWN: [(&str, Family); 5] = [
    ("claude", Family::Claude),
    ("deepseek", Family::DeepSeek),
    ("glm", Family::Glm),
    ("qwen", Family::Qwen),
    ("gpt", Family::Gpt),
];

/// The families a story knows by name and has no creature of its own for: each
/// is the guest, in the story's own tint.
const GUESTS: [&str; 4] = ["gemini", "kimi", "grok", "minimax"];

/// Claude's small line, which keeps a creature of its own inside the family.
const HAIKU: &str = "haiku";

/// What the token ledger calls the model of a line that names none.
const NO_MODEL: &str = "unknown";

/// What the story calls a model id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name {
    /// The words a sentence says: `opus 5.5`, `qwen3.6 27b`.
    pub(crate) readable: String,
    /// The family a year counts the model in: `claude`, `glm`, or a name of
    /// its own.
    pub(crate) family: String,
    /// The short name an era of months goes by: `opus`, `glm`.
    pub(crate) era: String,
    /// The creature that plays it when its family has one of its own; `None`
    /// for a guest, whose tint the story's [`Cast`] hands out.
    pub(crate) creature: Option<Family>,
}

impl Name {
    /// What the story calls `id`; `None` when its readable name shows nothing,
    /// and for the ledger's stand-in for a line that named no model.
    pub(crate) fn of(id: &str) -> Option<Self> {
        // An id is compared case-blind and read lowercase.
        let lower = stripped(id).to_lowercase();
        if lower == NO_MODEL {
            return None;
        }
        let claimed = claimed(&lower);
        if claimed == Some("claude") {
            let (readable, line) = claude_name(&lower);
            let creature = if line == HAIKU {
                Family::Haiku
            } else {
                Family::Claude
            };
            return Some(Self {
                readable,
                family: "claude".to_owned(),
                era: line,
                creature: Some(creature),
            });
        }
        let readable = lower.replace(['-', '_'], " ").trim().to_owned();
        if !visible(&readable) {
            return None;
        }
        let family = claimed.map_or_else(|| family_without_version(&readable), str::to_owned);
        Some(Self {
            era: family.clone(),
            creature: own_creature(&family),
            readable,
            family,
        })
    }
}

/// A Claude id's readable name and its line's word, the first that is no
/// version: `opus 5.5` and `opus`. The name is the one the Tokens tab shows,
/// but an older id puts its version first (`claude-3-5-haiku`) and reads in
/// today's order, and an id with no line at all is `claude` and its version.
fn claude_name(lower: &str) -> (String, String) {
    let shown = model_display_name(lower).replace(['-', '_'], " ");
    let words: Vec<&str> = shown.split_whitespace().collect();
    let line = words
        .iter()
        .position(|word| !version_word(word) && visible(word));
    let (version, line, rest) = match line {
        Some(at) => (words[..at].join("."), words[at], &words[at + 1..]),
        None => (words.join("."), "claude", &[][..]),
    };
    let readable = [line, &version]
        .into_iter()
        .chain(rest.iter().copied())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (readable, line.to_owned())
}

/// The story's cast: the creature that plays each family it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cast {
    creatures: BTreeMap<String, Family>,
}

impl Cast {
    /// The cast of a story that ran `families`, in any order: a family with a
    /// creature of its own gets it, and a guest is tinted by its place among
    /// the story's guests in name order, so it wears one tint on every card
    /// and two guests differ while the tints last.
    pub(crate) fn of<'a>(families: impl IntoIterator<Item = &'a str>) -> Self {
        let mut guests = 0..;
        let creatures = families
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|family| {
                let creature = own_creature(family).or_else(|| guests.next().map(Family::Guest))?;
                Some((family.to_owned(), creature))
            })
            .collect();
        Self { creatures }
    }

    /// The creature that plays `family`; `None` when the story did not run it.
    pub(crate) fn creature(&self, family: &str) -> Option<Family> {
        self.creatures.get(family).copied()
    }
}

/// `an` before a name that starts with a vowel, `a` before any other.
pub(crate) fn article(name: &str) -> &'static str {
    match name.chars().next().map(|first| first.to_ascii_lowercase()) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    }
}

/// Whether `text` shows anything: whether it holds a character that is not a
/// blank, a control or a default-ignorable one.
pub(crate) fn visible(text: &str) -> bool {
    text.chars()
        .any(|c| !(is_blank(c) || c.is_control() || draws_nothing(c)))
}

/// The listed family whose word the id starts with; `None` when none claims
/// it.
fn claimed(lower: &str) -> Option<&'static str> {
    OWN.iter()
        .map(|(word, _)| *word)
        .chain(GUESTS)
        .find(|word| lower.starts_with(*word))
}

/// The creature a family with one of its own plays; `None` for a guest.
fn own_creature(family: &str) -> Option<Family> {
    OWN.iter()
        .find(|(word, _)| *word == family)
        .map(|(_, creature)| *creature)
}

/// A family no listed word claims is named by its readable words before the
/// first one that starts with a digit or is a `v` and a digit. A name with
/// nothing to show before that word keeps its whole readable name.
fn family_without_version(readable: &str) -> String {
    let words: Vec<&str> = readable.split_whitespace().collect();
    match words.iter().position(|word| version_word(word)) {
        Some(at) if words[..at].iter().any(|word| visible(word)) => words[..at].join(" "),
        _ => words.join(" "),
    }
}

/// Whether `word` opens a version: it starts with a digit or with `v` and a
/// digit.
fn version_word(word: &str) -> bool {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) if first.is_ascii_digit() => true,
        Some('v') => chars.next().is_some_and(|next| next.is_ascii_digit()),
        _ => false,
    }
}

/// The id with its vendor segments, `:word`, `[..]` and date-stamp
/// decorations gone, in any combination and order.
fn stripped(id: &str) -> &str {
    let mut rest = id;
    loop {
        // A `[..]` ending.
        if let Some(body) = rest.strip_suffix(']')
            && let Some(open) = body.rfind('[')
        {
            rest = &body[..open];
            continue;
        }
        // A trailing date stamp.
        if let Some(head) = strip_stamp(rest) {
            rest = head;
            continue;
        }
        // A `:word` ending.
        if let Some((head, word)) = rest.rsplit_once(':')
            && !word.is_empty()
            && !word.contains(['/', '[', ']'])
        {
            rest = head;
            continue;
        }
        // Any number of `vendor/` segments before the name.
        return rest.rsplit_once('/').map_or(rest, |(_, name)| name);
    }
}

/// `rest` without one trailing stamp: exactly 8 digits after a `-`, a `_`, or
/// the `@` some clouds pin a model's date with.
fn strip_stamp(rest: &str) -> Option<&str> {
    let (head, digits) = rest.rsplit_once(['-', '_', '@'])?;
    (digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(head)
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_wrapped_names.rs"]
mod tests;
