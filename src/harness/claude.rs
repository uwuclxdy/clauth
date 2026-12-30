//! Claude Code: the readers of its chats.

use std::path::Path;

use serde::Deserialize;

use crate::{
    platform::{is_plain_file, resolve, tail},
    types::common::Time,
};

/// How much of a chat's end each look for the last reply reads. An entry can be hundreds of
/// kilobytes long, so a larger look follows when the first finds none.
const LOOKS: [u64; 2] = [256 * 1024, 4 * 1024 * 1024];

/// One line of a chat, as far as its kind and time.
#[derive(Debug, Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
}

/// When the last reply of this chat was written, never later than `now`. `None` when it has no
/// reply, or when it is no chat of the Claude Code that keeps its files in `folder`: the file has to
/// lie under `projects/` there, with every link followed.
pub(crate) fn last_reply(folder: &Path, chat: &Path, now: Time) -> Option<Time> {
    let chats = resolve(&folder.join("projects")).ok()?;
    let chat = resolve(chat).ok()?;
    if !chat.starts_with(&chats) || !is_plain_file(&chat).ok()? {
        return None;
    }
    for most in LOOKS {
        let (bytes, is_cut) = tail(&chat, most).ok()?;
        if let Some(time) = last_reply_in(&bytes, is_cut) {
            return Some(time.min(now));
        }
        if !is_cut {
            break;
        }
    }
    None
}

/// The time of the last reply in the end of a chat. When it `is_cut`, its first line is only the
/// rest of one.
fn last_reply_in(end: &[u8], is_cut: bool) -> Option<Time> {
    let whole = if is_cut {
        end.get(end.iter().position(|sign| *sign == b'\n')? + 1..)?
    } else {
        end
    };
    let entry = whole
        .rsplit(|sign| *sign == b'\n')
        // Reading every line as JSON would cost far more than looking for the word.
        .filter(|line| line.windows(11).any(|part| part == b"\"assistant\""))
        .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
        .find(|entry| entry.kind.as_deref() == Some("assistant"))?;
    entry.timestamp?.parse().ok()
}

#[cfg(test)]
mod tests;
