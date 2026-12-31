//! The readers of chats: what stands in the files that a harness writes, as the pieces of the
//! contract's items.
//!
//! A reader is one function over one whole line and what is [`Known`] of the lines before it. It
//! knows no clock and no other file. The same function finds the places of the items when a line is
//! new, and makes the items when somebody looks at them: `F` is what becomes of the parts that only
//! the second one needs, [`IgnoredAny`](serde::de::IgnoredAny) or a [`Value`](serde_json::Value).

mod claude;
mod loose;
mod show;

use std::borrow::Cow;

pub(crate) use claude::{about_helper, read, source_of};
pub(crate) use show::Showing;

use crate::types::{
    common::Time,
    item::{ItemMarkWhat, ItemTurnEndHow, StepState},
    private::chat::Reply,
};

/// The line with U+FFFD in the place of each half of a surrogate pair that stands alone. JavaScript
/// writes one where it cut a text inside an emoji, and `serde_json` refuses it in a text that it reads
/// but not in one that it passes over.
pub(crate) fn well_formed(line: &[u8]) -> Cow<'_, [u8]> {
    let half = |at: usize| -> Option<u16> {
        let sign = line.get(at..at + 6)?.strip_prefix(b"\\u")?;
        let sign = u16::from_str_radix(std::str::from_utf8(sign).ok()?, 16).ok()?;
        (0xd800..0xe000).contains(&sign).then_some(sign)
    };
    let mut whole = Cow::Borrowed(line);
    let mut at = 0;
    while let Some(next) = line
        .get(at..)
        .and_then(|rest| rest.iter().position(|byte| *byte == b'\\'))
    {
        at += next;
        at += match (half(at), half(at + 6)) {
            (Some(0xd800..0xdc00), Some(0xdc00..)) => 12,
            (Some(_), _) => {
                whole.to_mut()[at..at + 6].copy_from_slice(b"\\ufffd");
                6
            }
            // An escaped backslash is no beginning of another escape.
            (None, _) => 2,
        };
    }
    whole
}

/// Which chat a file belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    /// The id of its session.
    pub(crate) chat: String,
    /// The harness's own id.
    pub(crate) name: String,
    pub(crate) parent: Option<String>,
}

/// What a line says.
#[derive(Debug)]
pub(crate) struct Heard<'a, F> {
    pub(crate) at: Option<Time>,
    /// The line's own id. A copy of the line in another file has the same.
    pub(crate) id: Cow<'a, str>,
    pub(crate) pieces: Vec<Piece<'a, F>>,
    /// What the line counts, as it was written. Several lines of one reply count the same tokens.
    pub(crate) reply: Option<Reply>,
}

/// A new item, or more of one.
#[derive(Debug)]
pub(crate) struct Piece<'a, F> {
    pub(crate) place: u64,
    /// The id of an item that begins here.
    pub(crate) begins: Option<Cow<'a, str>>,
    pub(crate) what: What<'a, F>,
}

#[derive(Debug)]
pub(crate) enum What<'a, F> {
    Message {
        text: Cow<'a, str>,
        by: By<'a>,
        /// The name of a slash command, and what stands behind it.
        command: Option<(String, String)>,
    },
    /// More words of an answer, or thoughts.
    Answer {
        text: Cow<'a, str>,
        thinking: Option<Cow<'a, str>>,
        thought_ms: u64,
        is_cut: bool,
    },
    Call {
        tool: Cow<'a, str>,
        input: F,
    },
    Result {
        state: StepState,
        content: F,
        /// What the harness wrote down beside it.
        details: F,
    },
    End {
        how: Option<ItemTurnEndHow>,
        tokens: Option<u64>,
        ms: Option<u64>,
    },
    Mark {
        what: ItemMarkWhat,
        from: Option<String>,
        to: Option<String>,
        before: Option<u64>,
        after: Option<u64>,
    },
    Note {
        say: Cow<'a, str>,
        /// Whether the line itself goes with it, because nobody here knows what it means.
        is_raw: bool,
    },
}

/// Who wrote a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum By<'a> {
    Person,
    /// A rule, a cron job or another program that runs by itself.
    Automation,
    /// A program that runs the harness, or a plugin in it with its name.
    Program(Option<Cow<'a, str>>),
    Parent,
    /// An origin that this reader does not know.
    Unknown,
}
