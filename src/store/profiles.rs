//! `config/profiles.toml`, which a person may edit. A write changes one key and leaves every other
//! byte as it is.

use std::{io, ops::Range, time::Duration};

use toml_edit::{Document, Item, TableLike, Value};

use super::{Error, place_of};
use crate::{
    platform::{Durable, Home, Replaced, contents_if_any, follow, nap, replace_if_still},
    types::{
        common::{Date, Given, Harness, Number, OpenEnum},
        private::{NoteWrite, ProfileEntry},
        profile::ProfileId,
    },
};

/// How often a write starts again because somebody saved the file meanwhile. An editor does that
/// once, a program that does it all the time wins.
const TRIES: u32 = 50;

/// The key of a profile's note.
const NOTE: &str = "note";

/// The text of the file and every profile in it, in its order. A program that saves in place
/// empties the file first, so a look that lacks one of `known`, or finds no profile at all, counts
/// only when the next one finds the same bytes.
pub fn read_settled(
    home: &Home,
    known: &[ProfileId],
) -> Result<(String, Vec<ProfileEntry>), Error> {
    read_settled_while(home, known, &mut || nap(Duration::from_millis(50)))
}

pub(super) fn read_settled_while(
    home: &Home,
    known: &[ProfileId],
    pause: &mut dyn FnMut(),
) -> Result<(String, Vec<ProfileEntry>), Error> {
    let file = home.profiles_toml();
    let mut before = None;
    for _ in 0..TRIES {
        let bytes = contents_if_any(&file).map_err(Error::io(&file))?;
        let read = parse(home, bytes.as_deref().unwrap_or_default());
        let is_whole = read.as_ref().is_ok_and(|(_, entries)| {
            let has = |id: &ProfileId| entries.iter().any(|entry| entry.id == *id);
            known.iter().all(has) && (bytes.is_none() || !entries.is_empty())
        });
        if is_whole || before.as_ref() == Some(&bytes) {
            return read;
        }
        before = Some(bytes);
        pause();
    }
    Err(Error::io(&file)(io::ErrorKind::ResourceBusy.into()))
}

/// Writes the note of a profile, or takes it away. `expected` is what it has to be before. The
/// second part is what the file holds then, `None` when it could not be read.
pub fn set_note(
    home: &Home,
    profile: &ProfileId,
    note: Option<&str>,
    expected: &Given<String>,
    known: &[ProfileId],
) -> (NoteWrite, Option<Vec<ProfileEntry>>) {
    set_note_while(home, profile, note, expected, known, &mut || {})
}

/// The same, with something that happens after the file was read.
pub(super) fn set_note_while(
    home: &Home,
    profile: &ProfileId,
    note: Option<&str>,
    expected: &Given<String>,
    known: &[ProfileId],
    meanwhile: &mut dyn FnMut(),
) -> (NoteWrite, Option<Vec<ProfileEntry>>) {
    let Ok(file) = follow(&home.profiles_toml()) else {
        return (NoteWrite::Unreadable, None);
    };
    for _ in 0..TRIES {
        let Ok((text, entries)) = read_settled(home, known) else {
            return (NoteWrite::Unreadable, None);
        };
        let Some(entry) = entries.iter().find(|entry| entry.id == *profile) else {
            return (NoteWrite::NoProfile, Some(entries));
        };
        if entry.note.as_deref() == note {
            return (NoteWrite::Written, Some(entries));
        }
        let is_expected = match expected {
            Given::LeftOut => true,
            Given::Null => entry.note.is_none(),
            Given::Value(expected) => entry.note.as_ref() == Some(expected),
        };
        if !is_expected {
            return (NoteWrite::Moved, Some(entries));
        }
        let wanted: Vec<ProfileEntry> = entries
            .iter()
            .map(|entry| ProfileEntry {
                note: if entry.id == *profile {
                    note.map(ToOwned::to_owned)
                } else {
                    entry.note.clone()
                },
                ..entry.clone()
            })
            .collect();
        // The new text has to say what is wanted and nothing else, whatever shape the person gave
        // the file.
        let edited = [with_note, with_note_anywhere]
            .iter()
            .filter_map(|edit| edit(&text, profile, note))
            .find(|edited| {
                parse(home, edited.as_bytes()).is_ok_and(|(_, entries)| entries == wanted)
            });
        let Some(edited) = edited else {
            return (NoteWrite::Unreadable, Some(entries));
        };
        meanwhile();
        match replace_if_still(&file, text.as_bytes(), edited.as_bytes(), Durable::Yes) {
            Ok(Replaced::Yes) => return (NoteWrite::Written, Some(wanted)),
            Ok(Replaced::ChangedMeanwhile) => {}
            Err(_) => return (NoteWrite::NotSaved, Some(entries)),
        }
    }
    (NoteWrite::NotSaved, None)
}

fn parse(home: &Home, bytes: &[u8]) -> Result<(String, Vec<ProfileEntry>), Error> {
    let malformed = |text: &str, at: Option<Range<usize>>, why| {
        let (line, column) = place_of(text, at.map_or(0, |span| span.start));
        Error::Malformed {
            file: home.profiles_toml(),
            line,
            column,
            why,
        }
    };
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| malformed("", None, "not UTF-8"))?; // PLACEHOLDER(copy)
    let document = Document::parse(text.as_str())
        .map_err(|error| malformed(&text, error.span(), "not TOML"))?; // PLACEHOLDER(copy)
    let mut entries = Vec::new();
    if let Some(profiles) = document.get("profiles") {
        let table = profiles
            .as_table_like()
            .ok_or_else(|| malformed(&text, profiles.span(), "not a table"))?; // PLACEHOLDER(copy)
        for (key, item) in table.iter() {
            let id = ProfileId::new(key)
                .map_err(|_| malformed(&text, item.span(), "not a profile id"))?; // PLACEHOLDER(copy)
            let fields = item
                .as_table_like()
                .ok_or_else(|| malformed(&text, item.span(), "not a table"))?; // PLACEHOLDER(copy)
            let word = |name: &str| match fields.get(name) {
                None => Ok(None),
                Some(item) => item
                    .as_str()
                    .map(|word| Some(word.to_owned()))
                    .ok_or_else(|| malformed(&text, item.span(), "not a string")), // PLACEHOLDER(copy)
            };
            // What a person mistyped here stops nothing: it counts as not set, and stays.
            let date = |name: &str| fields.get(name)?.as_str().and_then(date_of);
            let alert_at = fields.get("alert_at").and_then(|item| {
                let whole = item.as_integer().and_then(|at| u32::try_from(at).ok());
                whole
                    .map(Number::from)
                    .or_else(|| Number::new(item.as_float()?))
                    .filter(|at| (0.0..=100.0).contains(&at.get()))
            });
            entries.push(ProfileEntry {
                name: word("name")?.unwrap_or_else(|| id.as_str().to_owned()),
                harness: word("harness")?.map(|word| Harness::read(&word)),
                note: word(NOTE)?,
                alert_at,
                plan_ends: date("plan_ends"),
                plan_renews: date("plan_renews"),
                renews_yearly: fields.get("plan_period").and_then(Item::as_str) == Some("year"),
                id,
            });
        }
    }
    drop(document);
    Ok((text, entries))
}

/// A day as the contract's pattern has it: four digits, two and two.
fn date_of(text: &str) -> Option<Date> {
    let is_plain = text.len() == 10
        && text.bytes().enumerate().all(|(at, sign)| match at {
            4 | 7 => sign == b'-',
            _ => sign.is_ascii_digit(),
        });
    is_plain.then(|| text.parse().ok()).flatten()
}

/// The text with another note: the value alone is exchanged, however the profile is written, and one
/// line is written or taken out. `None` where the note has no line of its own.
fn with_note(text: &str, profile: &ProfileId, note: Option<&str>) -> Option<String> {
    let document = Document::parse(text).ok()?;
    let profiles = document.get("profiles")?.as_table_like()?;
    let fields = profiles.get(profile.as_str())?;
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |at| from + at);
    let written = note.map(|note| Value::from(note).to_string());
    let (range, new) = match (fields.as_table_like()?.get_key_value(NOTE), written) {
        (Some((_, item)), Some(written)) => (item.span()?, written),
        (Some((key, item)), None) => {
            let key_start = key.span()?.start;
            let start = text[..key_start].rfind('\n').map_or(0, |at| at + 1);
            let value_end = item.span()?.end;
            let end = line_end(value_end);
            let behind = text[value_end..end].trim_start_matches([' ', '\t', ',', '\r']);
            // Between braces other fields may stand on the line.
            let is_alone = text[start..key_start].trim().is_empty()
                && (behind.is_empty() || behind.starts_with('#'));
            if !fields.is_table() && !is_alone {
                return None;
            }
            if behind.starts_with('#') {
                // A remark beside the note stays.
                let remark = value_end + text[value_end..end].find('#')?;
                (start..remark, String::new())
            } else if end == text.len() {
                // The last line of a file without a line end: the one before it gets none either.
                let before = &text[..start];
                let before = before.strip_suffix('\n').unwrap_or(before);
                let before = before.strip_suffix('\r').unwrap_or(before);
                (before.len()..end, String::new())
            } else {
                (start..end + 1, String::new())
            }
        }
        (None, Some(written)) => {
            let table = fields.as_table()?;
            let last = table
                .get_values()
                .iter()
                .filter_map(|(_, value)| value.span())
                .map(|span| span.end)
                .max()
                .or_else(|| table.span().map(|span| span.end))?;
            let end = line_end(last);
            let line_break = if text[..end].ends_with('\r') || text.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            if end == text.len() {
                (end..end, format!("{line_break}{NOTE} = {written}"))
            } else {
                (end + 1..end + 1, format!("{NOTE} = {written}{line_break}"))
            }
        }
        (None, None) => return None,
    };
    let mut edited = text.to_owned();
    edited.replace_range(range, &new);
    Some(edited)
}

/// The same where the note has no line of its own, and where a new one has no table to stand in.
fn with_note_anywhere(text: &str, profile: &ProfileId, note: Option<&str>) -> Option<String> {
    let mut document = Document::parse(text).ok()?.into_mut();
    let fields: &mut dyn TableLike = document
        .get_mut("profiles")?
        .as_table_like_mut()?
        .get_mut(profile.as_str())?
        .as_table_like_mut()?;
    match note {
        Some(note) => {
            fields.insert(NOTE, Item::Value(note.into()));
        }
        None => {
            fields.remove(NOTE);
        }
    }
    Some(document.to_string())
}
