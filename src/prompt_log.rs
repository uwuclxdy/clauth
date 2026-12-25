//! One year's counts about the prompts the user typed, for the yearly recap.
//!
//! What it reads: the prompt log Claude Code keeps (`history.jsonl` in its
//! config dir) and every codex log a caller names, one per codex home, each one
//! JSON object per typed prompt. One file reached by two names counts once. It
//! opens the logs read-only, goes through them one line at a time, and writes
//! nothing.
//!
//! What it keeps: how many prompts fell on each hour and day, when the first,
//! the last and the latest ones were, how many each project folder got (by the
//! folder's own name, never its path), how long the pauses between prompts
//! were, and how often the words of one fixed list ([`Word`]) came up.
//!
//! What it never keeps: the text of a prompt. A line's text is looked at while
//! that line is in hand and dropped with it. [`YearPrompts`] has no field that
//! could carry it, [`UnreadableLog`] names only which log failed, and nothing
//! here logs.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, Read as _};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{
    DateTime, Datelike as _, NaiveDate, NaiveTime, TimeZone, Timelike as _, Utc, Weekday,
};
use regex::Regex;
use serde::Deserialize;

/// The longest line read, its newline included. A longer one is skipped whole:
/// the log is appended by other programs, and one runaway line must not become
/// this process's memory.
const LINE_CAP: u64 = 4 * 1024 * 1024;

/// The hour an evening day starts at: a prompt before it belongs to the evening
/// of the day before.
const EVENING_START: u32 = 5;

/// Nothing but punctuation and blanks, in any script. The ASCII class adds the
/// marks Unicode files under symbols, such as `~`.
#[expect(clippy::expect_used, reason = "the punctuation pattern is a literal")]
static PUNCTUATION_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\p{P}[:punct:]\s]*$").expect("the punctuation pattern is a literal")
});

/// Where the prompts are read from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sources<'a> {
    pub(crate) claude_log: &'a Path,
    /// One log per codex home; a failed one is named by its place here.
    pub(crate) codex_logs: &'a [&'a Path],
    /// The user's home directory, whose folder is named `home` instead of after
    /// the user.
    pub(crate) home: &'a Path,
}

/// One year's counts. Every figure is over the same prompts, those dated in the
/// year on the local clock, with two exceptions that look past it:
/// [`Run::then`] and [`Self::logs_start_earlier`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct YearPrompts {
    pub(crate) total: u64,
    /// By local hour of the day, midnight first.
    pub(crate) by_hour: [u64; 24],
    /// By local calendar day; a day without a prompt has no entry.
    pub(crate) by_day: BTreeMap<NaiveDate, u64>,
    pub(crate) longest_run: Option<Run>,
    pub(crate) busiest_evening: Option<BusiestEvening>,
    pub(crate) latest_night: Option<LatestNight>,
    pub(crate) first: Option<FirstPrompt>,
    /// Whether any log holds a dated line from before the year, a bare command
    /// included: when not, the first prompt may only be the oldest one still on
    /// disk.
    pub(crate) logs_start_earlier: bool,
    pub(crate) shares: Option<Shares>,
    /// The median pause between one prompt and the next one its log holds for
    /// the same session, each pause taken in whole seconds.
    pub(crate) median_gap: Option<Duration>,
    /// In the order of [`Word::ALL`].
    pub(crate) words: [(Word, u64); Word::ALL.len()],
    /// Most prompts first, ties in name order; the home folder and a folder
    /// only named `home` count together, by name.
    pub(crate) folders: Vec<(FolderName, u64)>,
    /// The logs that could not be opened or read, in source order. A log named
    /// at several places is named at each place its own read failed, and only
    /// that read's prompts are missing: a file that read whole under another
    /// name still counts.
    pub(crate) unreadable: Vec<UnreadableLog>,
}

/// The longest run of consecutive days with a prompt, the latest on a tie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) days: u64,
    pub(crate) first: NaiveDate,
    pub(crate) last: NaiveDate,
    pub(crate) then: AfterRun,
}

/// What came after a [`Run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterRun {
    /// Its last day is today or yesterday.
    StillRunning,
    /// Whole days without a prompt before the next one (in the next year too)
    /// or, with none yet, before today.
    Silence { days: u64 },
    /// The year cut the run: January 1 has a prompt too.
    IntoNextYear,
}

/// The evening day (05:00 to 04:59 the next morning, dated by the day it began
/// on) with the most prompts, the latest on a tie. Only the year's own prompts
/// count, so its first hours make an evening dated December 31 of the year
/// before, and its last evening ends at midnight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BusiestEvening {
    pub(crate) date: NaiveDate,
    pub(crate) prompts: u64,
    pub(crate) first: NaiveTime,
    pub(crate) last: NaiveTime,
    /// `(local hour, prompts)` for every hour from the first one with a prompt
    /// to the last, the empty ones between them included.
    pub(crate) by_hour: Vec<(u32, u64)>,
    /// The folder at least half of the prompts were typed in; the first by name
    /// when two hold exactly half each, and on a tie of names the folder only
    /// named `home` before the home folder.
    pub(crate) folder: Option<FolderName>,
}

/// The prompt with the latest clock time before 05:00.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LatestNight {
    /// The evening it belongs to, the day before its own calendar date.
    pub(crate) evening: NaiveDate,
    pub(crate) time: NaiveTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FirstPrompt {
    pub(crate) date: NaiveDate,
    pub(crate) time: NaiveTime,
    /// `None` for a codex prompt, whose log names no folder.
    pub(crate) folder: Option<FolderName>,
}

/// Parts of the year's prompts, each from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shares {
    /// Typed 22:00 to 04:59.
    pub(crate) night: f64,
    /// Typed 05:00 to 08:59.
    pub(crate) early: f64,
    /// Typed on a Saturday or a Sunday.
    pub(crate) weekend: f64,
}

/// The last component of a project's absolute path, as both tools write it.
/// Any other text has no folder to name and would come out whole. A project at
/// the home directory itself is named `home` and marked so a card can tell it
/// from a folder that is only named `home`; the mark keeps the two apart in an
/// evening's count, and on a tie of names the folder only named `home` comes
/// before the home folder. The year's folder ranking merges them by name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FolderName {
    name: String,
    home: bool,
}

impl FolderName {
    /// `None` for a path that is no absolute path, or has no last component.
    /// `homes` are the spellings of the home directory.
    fn of(project: &str, homes: &[PathBuf]) -> Option<Self> {
        let project = Path::new(project);
        if !project.is_absolute() {
            return None;
        }
        if homes.iter().any(|home| home == project) {
            return Some(Self {
                name: "home".to_owned(),
                home: true,
            });
        }
        Some(Self {
            name: project.file_name()?.to_str()?.to_owned(),
            home: false,
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.name
    }

    /// Whether this is the user's home directory itself rather than a folder
    /// that happens to be named `home`.
    pub(crate) fn is_home(&self) -> bool {
        self.home
    }
}

/// The only words ever counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Word {
    Please,
    Thanks,
    Continue,
    Hi,
    Wtf,
}

impl Word {
    pub(crate) const ALL: [Self; 5] = [
        Self::Please,
        Self::Thanks,
        Self::Continue,
        Self::Hi,
        Self::Wtf,
    ];

    /// Whether the word counts for `prompt`, which is trimmed.
    fn counts_in(self, prompt: &str) -> bool {
        match self {
            Self::Please => holds_any(prompt, &["please", "pls", "plz"]),
            Self::Thanks => holds_any(prompt, &["thanks", "thx"]),
            Self::Continue => is_only(prompt, "continue"),
            Self::Hi => is_only(prompt, "hi"),
            Self::Wtf => holds_any(prompt, &["wtf"]),
        }
    }
}

/// Which prompt log: Claude Code's, or one codex log a caller named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Log {
    ClaudeCode,
    /// The log at this place in [`Sources::codex_logs`].
    Codex(usize),
}

/// A prompt log that exists and could not be opened or read to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnreadableLog(pub(crate) Log);

impl fmt::Display for UnreadableLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Log::ClaudeCode => "could not read Claude Code's prompt log",
            Log::Codex(_) => "could not read codex's prompt log",
        })
    }
}

/// The counts of `year`, dated on the clock of `zone`, as of `today`.
///
/// A log that is not there counts as empty. A log that exists and cannot be
/// opened or read costs only its own prompts: every other log is still counted,
/// and [`YearPrompts::unreadable`] names it.
pub(crate) fn year_prompts<Tz: TimeZone>(
    sources: &Sources<'_>,
    year: i32,
    zone: &Tz,
    today: NaiveDate,
) -> YearPrompts {
    let mut tally = Tally::new(year, zone, sources.home, today);
    let mut seen = Vec::new();
    let logs = std::iter::once((Log::ClaudeCode, sources.claude_log)).chain(
        sources
            .codex_logs
            .iter()
            .enumerate()
            .map(|(place, &path)| (Log::Codex(place), path)),
    );
    for (log, path) in logs {
        tally.read(log, path, &mut seen);
    }
    tally.finish(today)
}

/// One line of Claude Code's log. No `Debug`: it holds a prompt's text.
#[derive(Deserialize)]
struct ClaudeLine<'a> {
    #[serde(borrow)]
    display: Cow<'a, str>,
    /// Epoch milliseconds.
    timestamp: i64,
    project: Option<String>,
    #[serde(rename = "sessionId")]
    session: Option<String>,
}

/// One line of codex's log. No `Debug`: it holds a prompt's text.
#[derive(Deserialize)]
struct CodexLine<'a> {
    #[serde(borrow)]
    text: Cow<'a, str>,
    /// Epoch seconds.
    ts: i64,
    #[serde(rename = "session_id")]
    session: Option<String>,
}

/// What either log format says about a prompt. No `Debug`: it holds the text.
struct Line<'a> {
    at: DateTime<Utc>,
    text: Cow<'a, str>,
    project: Option<String>,
    session: Option<String>,
}

impl Log {
    /// The line in `bytes`, or `None` when it is not one this log's writer
    /// leaves: no such object, or dated outside the calendar or before 1970,
    /// where only a missing time lands.
    fn parse(self, bytes: &[u8]) -> Option<Line<'_>> {
        // serde reads an array into a struct too, its items in field order.
        if bytes.trim_ascii_start().first() != Some(&b'{') {
            return None;
        }
        let line = match self {
            Self::ClaudeCode => {
                let line: ClaudeLine<'_> = serde_json::from_slice(bytes).ok()?;
                Line {
                    at: DateTime::from_timestamp_millis(line.timestamp)?,
                    text: line.display,
                    project: line.project,
                    session: line.session,
                }
            }
            Self::Codex(_) => {
                let line: CodexLine<'_> = serde_json::from_slice(bytes).ok()?;
                Line {
                    at: DateTime::from_timestamp_secs(line.ts)?,
                    text: line.text,
                    project: None,
                    session: line.session,
                }
            }
        };
        (line.at > DateTime::UNIX_EPOCH).then_some(line)
    }
}

/// Reads the next line into `line`, left empty when it is longer than
/// [`LINE_CAP`] with its newline. `false`: the log is at its end.
fn next_line(log: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<bool> {
    line.clear();
    let read = log.by_ref().take(LINE_CAP + 1).read_until(b'\n', line)?;
    if u64::try_from(read).is_ok_and(|read| read > LINE_CAP) {
        let ended = line.ends_with(b"\n");
        line.clear();
        if !ended {
            log.skip_until(b'\n')?;
        }
    }
    Ok(read != 0)
}

/// What tells two names of one file from two files.
#[derive(Debug, PartialEq, Eq)]
enum FileIdent {
    /// Its device or volume, and its number there.
    Number(u64, u64),
    /// Where its name leads, on a volume that numbers no file. Two hard links
    /// to one file read as two there.
    Path(PathBuf),
}

impl FileIdent {
    /// `number` is what the file system answered for the open file at `path`.
    /// Windows answers 0 or all ones where a file has no 64-bit number, as on
    /// some network shares and on ReFS, and neither names a file (MS-FSCC
    /// 2.1.9).
    fn of(number: Option<(u64, u64)>, path: &Path) -> Option<Self> {
        match number {
            Some((volume, file)) if file != 0 && file != u64::MAX => {
                Some(Self::Number(volume, file))
            }
            _ => crate::canonical::identity(path).ok().map(Self::Path),
        }
    }
}

#[cfg(unix)]
fn number_of(file: &File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = file.metadata().ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn number_of(file: &File) -> Option<(u64, u64)> {
    let info = winapi_util::file::information(file).ok()?;
    Some((info.volume_serial_number(), info.file_index()))
}

/// Whether `text`, trimmed, is a prompt: not empty, not a command with nothing
/// after it, not a shell line.
fn is_prompt(text: &str) -> bool {
    let bare_command = text.starts_with('/') && !text.contains(char::is_whitespace);
    !(text.is_empty() || bare_command || text.starts_with('!'))
}

/// Whether `prompt` holds one of `spellings` as a whole word.
fn holds_any(prompt: &str, spellings: &[&str]) -> bool {
    prompt
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| spellings.iter().any(|s| word.eq_ignore_ascii_case(s)))
}

/// Whether `prompt` is `word` and nothing else, punctuation after it aside.
fn is_only(prompt: &str, word: &str) -> bool {
    prompt
        .split_at_checked(word.len())
        .is_some_and(|(start, rest)| {
            start.eq_ignore_ascii_case(word) && PUNCTUATION_ONLY.is_match(rest)
        })
}

/// The counts while the logs are read. It grows with the year's days, sessions,
/// folders and distinct pauses, never with the logs' text.
struct Tally<'a, Tz> {
    year: i32,
    /// The last year a line can matter in: the one after the counted year, or
    /// after today's.
    latest_year: i32,
    zone: &'a Tz,
    /// The home directory as given, and where its links lead. A log's own
    /// spelling is not resolved, since a folder on a dead mount could hang the
    /// read: on Windows, where a working directory may hold a link, a home
    /// logged by a third spelling keeps that folder's name.
    homes: Vec<PathBuf>,
    by_hour: [u64; 24],
    by_day: BTreeMap<NaiveDate, u64>,
    /// The first day after the year with a prompt.
    next_year: Option<NaiveDate>,
    evenings: BTreeMap<NaiveDate, Evening>,
    /// Clock time first: the order the latest one is picked by.
    latest_night: Option<(NaiveTime, NaiveDate)>,
    first: Option<(DateTime<Utc>, FirstPrompt)>,
    logs_start_earlier: bool,
    /// How often each pause came up, by its whole seconds.
    gaps: BTreeMap<u64, u64>,
    words: [(Word, u64); Word::ALL.len()],
    unreadable: Vec<UnreadableLog>,
}

/// The state a log's read rolls back to when it fails partway.
impl<Tz> Clone for Tally<'_, Tz> {
    fn clone(&self) -> Self {
        Self {
            year: self.year,
            latest_year: self.latest_year,
            zone: self.zone,
            homes: self.homes.clone(),
            by_hour: self.by_hour,
            by_day: self.by_day.clone(),
            next_year: self.next_year,
            evenings: self.evenings.clone(),
            latest_night: self.latest_night,
            first: self.first.clone(),
            logs_start_earlier: self.logs_start_earlier,
            gaps: self.gaps.clone(),
            words: self.words,
            unreadable: self.unreadable.clone(),
        }
    }
}

/// One evening day's prompts.
#[derive(Clone)]
struct Evening {
    first: (DateTime<Utc>, NaiveTime),
    last: (DateTime<Utc>, NaiveTime),
    /// By hours since [`EVENING_START`].
    by_hour: BTreeMap<u32, u64>,
    /// By folder, the home folder counted apart from one only named `home`.
    folders: BTreeMap<FolderName, u64>,
}

impl<'a, Tz: TimeZone> Tally<'a, Tz> {
    fn new(year: i32, zone: &'a Tz, home: &Path, today: NaiveDate) -> Self {
        Self {
            year,
            latest_year: year.max(today.year()).saturating_add(1),
            zone,
            homes: std::iter::once(home.to_path_buf())
                .chain(crate::canonical::plain(home))
                .collect(),
            by_hour: [0; 24],
            by_day: BTreeMap::new(),
            next_year: None,
            evenings: BTreeMap::new(),
            latest_night: None,
            first: None,
            logs_start_earlier: false,
            gaps: BTreeMap::new(),
            words: Word::ALL.map(|word| (word, 0)),
            unreadable: Vec::new(),
        }
    }

    /// Adds `path`'s prompts, or, when the file behind it was already read,
    /// none. A log that is not there counts as empty; one that cannot be
    /// opened or read is noted and costs only its own prompts. `seen` keeps
    /// each read file open: a number is free for the next file once its own is
    /// deleted and closed.
    fn read(&mut self, log: Log, path: &Path, seen: &mut Vec<(FileIdent, File)>) {
        let file = match crate::runtime::open_regular(path) {
            Ok(Some(file)) => file,
            Ok(None) => return,
            Err(()) => return self.unreadable.push(UnreadableLog(log)),
        };
        let identity = FileIdent::of(number_of(&file), path);
        if seen.iter().any(|(seen, _)| identity.as_ref() == Some(seen)) {
            return;
        }
        if self.read_lines(log, BufReader::new(&file)).is_err() {
            self.unreadable.push(UnreadableLog(log));
        } else if let Some(identity) = identity {
            seen.push((identity, file));
        }
    }

    /// Adds every line `log`'s shape `reader` yields. A read that fails partway
    /// undoes every line it added, so a failed log costs all of its prompts and
    /// no others.
    fn read_lines(&mut self, log: Log, mut reader: impl BufRead) -> Result<(), ()> {
        let backup = self.clone();
        let mut line = Vec::new();
        // Each log's own sessions: ids from two logs name unrelated sessions.
        let mut sessions = HashMap::new();
        loop {
            match next_line(&mut reader, &mut line) {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(_) => {
                    *self = backup;
                    return Err(());
                }
            }
            if let Some(line) = log.parse(&line) {
                self.add(line, &mut sessions);
            }
        }
    }

    fn add(&mut self, line: Line<'_>, sessions: &mut HashMap<String, DateTime<Utc>>) {
        // No zone is a year off UTC, so these need no local date, and a zone's
        // rules may not reach as far as a damaged line's time.
        if line.at.year() < self.year.saturating_sub(1) {
            self.logs_start_earlier = true;
            return;
        }
        if line.at.year() > self.latest_year {
            return;
        }
        let local = line.at.with_timezone(self.zone).naive_local();
        let (date, time) = (local.date(), local.time());
        if date.year() < self.year {
            self.logs_start_earlier = true;
            return;
        }
        let text = line.text.trim();
        if !is_prompt(text) {
            return;
        }
        if date.year() > self.year {
            self.next_year = Some(self.next_year.map_or(date, |next| next.min(date)));
            return;
        }

        self.by_hour[time.hour() as usize] += 1;
        *self.by_day.entry(date).or_default() += 1;
        for (word, count) in &mut self.words {
            if word.counts_in(text) {
                *count += 1;
            }
        }
        if let Some(session) = line.session
            && let Some(before) = sessions.insert(session, line.at)
            // An error when the clock was set back between the two.
            && let Ok(gap) = (line.at - before).to_std()
        {
            *self.gaps.entry(gap.as_secs()).or_default() += 1;
        }
        let folder = line
            .project
            .and_then(|project| FolderName::of(&project, &self.homes));
        if self.first.as_ref().is_none_or(|(at, _)| line.at < *at) {
            let folder = folder.clone();
            self.first = Some((line.at, FirstPrompt { date, time, folder }));
        }

        let evening = if time.hour() < EVENING_START {
            let evening = date.pred_opt().unwrap_or(date);
            self.latest_night = self.latest_night.max(Some((time, evening)));
            evening
        } else {
            date
        };
        self.evenings
            .entry(evening)
            .or_insert_with(|| Evening::starting((line.at, time)))
            .add((line.at, time), folder);
    }

    fn finish(self, today: NaiveDate) -> YearPrompts {
        // The ranking counts the home folder and a folder only named `home`
        // together, by name; the first entry of a name keeps its mark.
        let mut folders = BTreeMap::<String, (FolderName, u64)>::new();
        for (folder, prompts) in self.evenings.values().flat_map(|e| &e.folders) {
            let entry = folders
                .entry(folder.name.clone())
                .or_insert_with(|| (folder.clone(), 0));
            entry.1 += *prompts;
        }
        // The map is in name order, and a stable sort keeps it between ties.
        let mut folders: Vec<_> = folders.into_values().collect();
        folders.sort_by_key(|(_, prompts)| std::cmp::Reverse(*prompts));
        YearPrompts {
            total: self.by_hour.iter().sum(),
            longest_run: longest_run(&self.by_day, self.next_year, today),
            // `max_by_key` gives the last of equals, here the latest evening.
            busiest_evening: self
                .evenings
                .iter()
                .max_by_key(|(_, evening)| evening.prompts())
                .map(|(date, evening)| evening.summary(*date)),
            latest_night: self
                .latest_night
                .map(|(time, evening)| LatestNight { evening, time }),
            first: self.first.map(|(_, first)| first),
            logs_start_earlier: self.logs_start_earlier,
            shares: shares(&self.by_hour, &self.by_day),
            median_gap: median(&self.gaps),
            words: self.words,
            folders,
            unreadable: self.unreadable,
            by_hour: self.by_hour,
            by_day: self.by_day,
        }
    }
}

impl Evening {
    fn starting(prompt: (DateTime<Utc>, NaiveTime)) -> Self {
        Self {
            first: prompt,
            last: prompt,
            by_hour: BTreeMap::new(),
            folders: BTreeMap::new(),
        }
    }

    fn add(&mut self, prompt: (DateTime<Utc>, NaiveTime), folder: Option<FolderName>) {
        self.first = self.first.min(prompt);
        self.last = self.last.max(prompt);
        let since_start = (prompt.1.hour() + 24 - EVENING_START) % 24;
        *self.by_hour.entry(since_start).or_default() += 1;
        if let Some(folder) = folder {
            *self.folders.entry(folder).or_default() += 1;
        }
    }

    fn prompts(&self) -> u64 {
        self.by_hour.values().sum()
    }

    fn summary(&self, date: NaiveDate) -> BusiestEvening {
        let prompts = self.prompts();
        let hour = |entry: Option<(&u32, _)>| entry.map_or(0, |(since_start, _)| *since_start);
        let first_hour = hour(self.by_hour.first_key_value());
        let last_hour = hour(self.by_hour.last_key_value());
        BusiestEvening {
            date,
            prompts,
            first: self.first.1,
            last: self.last.1,
            by_hour: (first_hour..=last_hour)
                .map(|since_start| {
                    let prompts = self.by_hour.get(&since_start).copied().unwrap_or_default();
                    ((since_start + EVENING_START) % 24, prompts)
                })
                .collect(),
            folder: self
                .folders
                .iter()
                .find(|(_, held)| **held >= prompts.div_ceil(2))
                .map(|(folder, _)| folder.clone()),
        }
    }
}

fn longest_run(
    by_day: &BTreeMap<NaiveDate, u64>,
    next_year: Option<NaiveDate>,
    today: NaiveDate,
) -> Option<Run> {
    let mut longest: Option<(u64, NaiveDate, NaiveDate)> = None;
    let mut current: Option<(u64, NaiveDate, NaiveDate)> = None;
    for &day in by_day.keys() {
        let run = match current {
            Some((days, first, last)) if last.succ_opt() == Some(day) => (days + 1, first, day),
            _ => (1, day, day),
        };
        current = Some(run);
        if longest.is_none_or(|(days, ..)| run.0 >= days) {
            longest = Some(run);
        }
    }
    let (days, first, last) = longest?;

    let then = if last.succ_opt().is_none_or(|next| next >= today) {
        AfterRun::StillRunning
    } else {
        let later_days = (Bound::Excluded(last), Bound::Unbounded);
        let next_prompt = by_day.range(later_days).next().map(|(day, _)| *day);
        let silence_end = next_prompt.or(next_year).unwrap_or(today);
        match (silence_end - last).num_days().unsigned_abs() - 1 {
            0 => AfterRun::IntoNextYear,
            days => AfterRun::Silence { days },
        }
    };
    Some(Run {
        days,
        first,
        last,
        then,
    })
}

/// `None` when the year has no prompt to take a part of.
fn shares(by_hour: &[u64; 24], by_day: &BTreeMap<NaiveDate, u64>) -> Option<Shares> {
    let total: u64 = by_hour.iter().sum();
    let of_total = |prompts: u64| prompts as f64 / total as f64;
    let (mut night, mut early) = (0, 0);
    for (hour, prompts) in by_hour.iter().enumerate() {
        match hour {
            22.. | 0..5 => night += prompts,
            5..9 => early += prompts,
            _ => {}
        }
    }
    let weekend = by_day
        .iter()
        .filter(|(day, _)| matches!(day.weekday(), Weekday::Sat | Weekday::Sun))
        .map(|(_, prompts)| prompts)
        .sum();
    (total > 0).then(|| Shares {
        night: of_total(night),
        early: of_total(early),
        weekend: of_total(weekend),
    })
}

/// The middle of `gaps` (whole seconds to how often), halfway between the
/// middle two when their number is even.
fn median(gaps: &BTreeMap<u64, u64>) -> Option<Duration> {
    let total: u64 = gaps.values().sum();
    let nth = |n: u64| {
        let mut seen = 0;
        gaps.iter()
            .find(|(_, times)| {
                seen += **times;
                seen > n
            })
            .map(|(seconds, _)| Duration::from_secs(*seconds))
    };
    Some((nth(total.checked_sub(1)? / 2)? + nth(total / 2)?) / 2)
}

#[cfg(test)]
#[path = "../tests/inline/prompt_log.rs"]
mod tests;
