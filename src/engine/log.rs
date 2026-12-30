//! The log: one file a day, one line for each thing that happened.

use std::{fmt, path::PathBuf};

use crate::{
    platform::Home,
    types::{common::Time, private::EngineNote},
};

/// Something worth a line.
#[derive(Debug, Clone)]
pub enum LogEvent {
    /// This process is the engine from now on.
    Ready { note: EngineNote },
    /// It stops being the engine.
    LettingGo { why: String },
    /// The engine before this one did not let go in order.
    TookOver { from: EngineNote },
    /// A damaged database was moved aside and a new one begun.
    Recovered {
        from: String,
        to: String,
        why: String,
    },
    /// Files of writes that were cut off were taken away.
    Swept { files: u32 },
    /// Somebody asked for more than it may have.
    Refused {
        uid: Option<u32>,
        pid: Option<u32>,
        program: String,
        what: String,
    },
    /// An effect took longer than it may. What it still gives is not used.
    OverDeadline { effect: String, seconds: u64 },
    /// An action came to its end.
    Settled {
        by: String,
        action: String,
        on: Option<String>,
        id: String,
        outcome: String,
    },
    /// Nothing can be written.
    NotSaved { why: String },
    /// What was not done when the engine had to end.
    Unfinished { what: Vec<String> },
    /// Something that a person wrote is not used.
    NotUsed { why: String },
    /// A part of the engine failed.
    Failed { what: String, why: String },
}

impl fmt::Display for LogEvent {
    // PLACEHOLDER(copy): every line here
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = |number: &Option<u32>| {
            number.map_or_else(|| "unknown".to_owned(), |number| number.to_string())
        };
        match self {
            Self::Ready { note } => write!(
                f,
                "ready: {} pid {}, instance {}",
                note.host.as_str(),
                note.pid,
                note.instance
            ),
            Self::LettingGo { why } => write!(f, "letting go: {}", plain(why)),
            Self::TookOver { from } => write!(
                f,
                "taken over from {} pid {}, there since {}",
                from.host.as_str(),
                from.pid,
                from.since
            ),
            Self::Recovered { from, to, why } => write!(
                f,
                "recovered: {} is the damaged database, {} a new one ({})",
                plain(from),
                plain(to),
                plain(why)
            ),
            Self::Swept { files } => write!(f, "swept: {files} staged files"),
            Self::Refused {
                uid,
                pid,
                program,
                what,
            } => write!(
                f,
                "refused: {} to {} (uid {}, pid {})",
                plain(what),
                plain(program),
                known(uid),
                known(pid)
            ),
            Self::OverDeadline { effect, seconds } => {
                write!(f, "over deadline: {} after {seconds} s", plain(effect))
            }
            Self::Settled {
                by,
                action,
                on,
                id,
                outcome,
            } => write!(
                f,
                "{}: {} on {} by {} ({})",
                plain(outcome),
                plain(action),
                plain(on.as_deref().unwrap_or("-")),
                plain(by),
                plain(id)
            ),
            Self::NotSaved { why } => write!(f, "not saved: {}", plain(why)),
            Self::NotUsed { why } => write!(f, "not used: {}", plain(why)),
            Self::Unfinished { what } => write!(f, "unfinished: {}", plain(&what.join(", "))),
            Self::Failed { what, why } => write!(f, "failed: {}: {}", plain(what), plain(why)),
        }
    }
}

impl LogEvent {
    /// The line, and the file it goes into.
    pub(super) fn line(&self, home: &Home, at: Time) -> (PathBuf, String) {
        let at = at.to_string();
        let day = at.split('T').next().unwrap_or_default();
        (
            home.log().join(format!("{day}.log")),
            format!("{at} {self}"),
        )
    }
}

/// Text from outside, in which every sign that would not be seen or would move the others is
/// written out.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for sign in text.chars() {
        let is_hidden = sign.is_control()
            || matches!(sign, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if is_hidden {
            plain.extend(sign.escape_unicode());
        } else {
            plain.push(sign);
        }
    }
    plain
}
