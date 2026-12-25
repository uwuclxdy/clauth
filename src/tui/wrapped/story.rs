//! The story wrapped tells: its cards, the sentences they say, and when each
//! word of them lands. A card holds only what it was handed; how it draws
//! lives in [`super::super::render`].
//!
//! Folder and model names come off disk, so they enter a sentence escaped, and
//! a folder name is marked as one: hiding folders swaps it wherever it shows.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::format::escape_control;
use crate::prompt_log;

/// What a hidden folder name reads as.
pub(crate) const HIDDEN_FOLDER: &str = "a secret project";

/// The most floors the eras house has.
pub(crate) const FLOORS: usize = 4;

/// How long a card's scene stands before its first word lands.
const FIRST_WORD_MS: u64 = 350;
/// How long after a word the next one lands, before its own length adds on.
const WORD_BASE_MS: u64 = 70;
/// How much longer a word makes the wait for the next one.
const WORD_CHAR_MS: u64 = 14;
/// The shortest and longest wait between two words.
const WORD_MIN_MS: u64 = 100;
const WORD_MAX_MS: u64 = 200;
/// The breath after a word that ends in a comma, a semicolon or a colon.
const COMMA_MS: u64 = 170;
/// The breath after a sentence: a line's full stop, a question or an
/// exclamation mark, or its last word whatever it ends in.
const SENTENCE_MS: u64 = 560;
/// How long one word takes to settle into place.
pub(crate) const LAND_MS: u64 = 240;
/// How long after a card's last word settles its small lines start to come
/// in.
const SMALL_DELAY_MS: u64 = 200;
/// How long a card's small lines take to come in after its last word has
/// settled, and stand whole.
const SMALL_MS: u64 = SMALL_DELAY_MS + LAND_MS;
/// When the streak's walker gets into bed, in ms into the card: the walk
/// along its trail takes about as long as it always has.
const STREAK_BED_MS: u64 = 2_900;

/// Which model a word or a creature stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Claude,
    /// Claude's small one, a creature of its own.
    Haiku,
    DeepSeek,
    Glm,
    Qwen,
    Gpt,
    /// A family with no creature of its own: the guest, in the tint at this
    /// place of the guest tints.
    Guest(usize),
}

/// The colour a run of words is spoken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// The narrator's own voice.
    Cream,
    /// The quieter second sentence.
    Moon,
    /// A figure, a date, a name worth remembering.
    Gold,
    /// Something kind.
    Mint,
    /// A model's own colour.
    Family(Family),
}

/// How a piece of a sentence speaks of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderMark {
    /// The piece is ordinary text.
    None,
    /// A folder's own name, or `your home folder` for the home folder.
    Name { home: bool },
    /// A folder the sentence introduces with `a folder called <name>`.
    Called,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    text: String,
    tone: Tone,
    folder: FolderMark,
}

impl Piece {
    /// The runs this piece speaks as, folder names shown or hidden.
    fn runs(&self, hide_folders: bool) -> Vec<(&str, Tone, bool)> {
        match (self.folder, hide_folders) {
            (FolderMark::None, _) => vec![(&self.text, self.tone, false)],
            (FolderMark::Called, false) => vec![
                ("a folder called ", Tone::Moon, false),
                (&self.text, self.tone, true),
            ],
            (FolderMark::Name { home: true }, false) => {
                vec![("your home folder", self.tone, true)]
            }
            (FolderMark::Name { home: false }, false) => vec![(&self.text, self.tone, true)],
            (FolderMark::Name { .. } | FolderMark::Called, true) => {
                vec![(HIDDEN_FOLDER, self.tone, true)]
            }
        }
    }
}

/// One sentence: runs of text, read one after another exactly as given, each
/// in its own tone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sentence {
    pieces: Vec<Piece>,
}

impl Sentence {
    /// `text` in `tone`, spaces included.
    pub(crate) fn say(mut self, text: &str, tone: Tone) -> Self {
        self.pieces.push(Piece {
            text: escape_control(text),
            tone,
            folder: FolderMark::None,
        });
        self
    }

    /// A folder's own name in `tone`: hidden, it reads [`HIDDEN_FOLDER`].
    pub(crate) fn folder(self, name: &str, tone: Tone) -> Self {
        self.push_folder(name, tone, FolderMark::Name { home: false })
    }

    /// The home folder in `tone`: `your home folder`, or [`HIDDEN_FOLDER`]
    /// when folders are hidden.
    pub(crate) fn home_folder(self, tone: Tone) -> Self {
        self.push_folder("", tone, FolderMark::Name { home: true })
    }

    /// A folder's own name in `tone`, introduced as `a folder called <name>`
    /// with the introduction in [`Tone::Moon`]; hidden, it reads
    /// [`HIDDEN_FOLDER`].
    pub(crate) fn called_folder(self, name: &str, tone: Tone) -> Self {
        self.push_folder(name, tone, FolderMark::Called)
    }

    fn push_folder(mut self, name: &str, tone: Tone, folder: FolderMark) -> Self {
        self.pieces.push(Piece {
            text: escape_control(name),
            tone,
            folder,
        });
        self
    }

    pub(crate) fn names_folder(&self) -> bool {
        self.pieces
            .iter()
            .any(|piece| piece.folder != FolderMark::None)
    }

    /// The sentence's words, split at its spaces.
    pub(crate) fn words(&self, hide_folders: bool) -> Vec<Word> {
        let mut words: Vec<Word> = Vec::new();
        let mut gap = 0;
        // The word the next character joins is the last one, unless a space
        // (or the start) came before it.
        let mut open = false;
        for piece in &self.pieces {
            for (text, tone, folder) in piece.runs(hide_folders) {
                for (i, part) in text.split(' ').enumerate() {
                    if i > 0 {
                        gap += 1;
                        open = false;
                    }
                    if part.is_empty() {
                        continue;
                    }
                    let run = Run {
                        text: part.to_owned(),
                        tone,
                        folder,
                    };
                    match words.last_mut() {
                        Some(word) if open => word.runs.push(run),
                        _ => words.push(Word {
                            gap: std::mem::take(&mut gap),
                            runs: vec![run],
                        }),
                    }
                    open = true;
                }
            }
        }
        words
    }
}

/// Part of a word in one tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) text: String,
    pub(crate) tone: Tone,
    pub(crate) folder: bool,
}

/// One word and the spaces before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub(crate) gap: usize,
    pub(crate) runs: Vec<Run>,
}

impl Word {
    pub(crate) fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }

    pub(crate) fn names_folder(&self) -> bool {
        self.runs.iter().any(|run| run.folder)
    }

    /// Whether it ends in punctuation: a line reads well ending on it.
    pub(crate) fn pauses(&self) -> bool {
        self.runs
            .last()
            .is_some_and(|run| run.text.ends_with(['.', ',', ';', ':', '!', '?']))
    }

    /// How long the speaker waits before the next word, from this word's
    /// own length.
    fn step(&self) -> u64 {
        let chars = u64::try_from(self.text().chars().count()).unwrap_or(u64::MAX);
        WORD_BASE_MS
            .saturating_add(chars.saturating_mul(WORD_CHAR_MS))
            .clamp(WORD_MIN_MS, WORD_MAX_MS)
    }

    /// Whether it ends in a comma, a semicolon or a colon.
    fn breaks(&self) -> bool {
        self.runs
            .last()
            .is_some_and(|run| run.text.ends_with([',', ';', ':']))
    }

    /// Whether it ends in a full stop, a question or an exclamation mark.
    fn stops(&self) -> bool {
        self.runs
            .last()
            .is_some_and(|run| run.text.ends_with(['.', '?', '!']))
    }

    /// How long the speaker breathes after this word; `last` marks the end
    /// of its sentence, which gets the same breath whether or not it stops
    /// on punctuation.
    fn breath(&self, last: bool) -> u64 {
        if last || self.stops() {
            SENTENCE_MS
        } else if self.breaks() {
            COMMA_MS
        } else {
            0
        }
    }
}

/// When each word lands, in ms from the start of its card's animation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Delivery {
    /// One list of landing times per sentence, one time per word.
    pub(crate) starts: Vec<Vec<u64>>,
    /// When the last word has settled.
    pub(crate) end: u64,
}

impl Delivery {
    pub(crate) fn of(sentences: &[Sentence], hide_folders: bool) -> Self {
        Self::starting(sentences, hide_folders, FIRST_WORD_MS)
    }

    /// `sentences` in the card's rhythm, their first word landing `first` ms
    /// into the card.
    pub(crate) fn starting(sentences: &[Sentence], hide_folders: bool, first: u64) -> Self {
        let mut at = first;
        let mut end = 0;
        let starts = sentences
            .iter()
            .map(|sentence| {
                let words = sentence.words(hide_folders);
                let (starts, next) = lay_out(&words, at, &mut end);
                at = next;
                starts
            })
            .collect();
        Self { starts, end }
    }

    /// A finished streak's sentences: the first runs from the card's first
    /// word, the walk to bed holds the second back until the walker is in
    /// bed, and it runs from there in the same rhythm.
    fn walked(sentences: &[Sentence], hide_folders: bool, bed_at: u64) -> Self {
        let mut starts = Vec::with_capacity(sentences.len());
        let mut at = FIRST_WORD_MS;
        let mut end = 0;
        for (nth, sentence) in sentences.iter().enumerate() {
            if nth == 1 {
                at = bed_at.saturating_add(Card::TUCK_MS);
            }
            let words = sentence.words(hide_folders);
            let (sentence_starts, next) = lay_out(&words, at, &mut end);
            at = next;
            starts.push(sentence_starts);
        }
        Self { starts, end }
    }

    /// Milliseconds since the word landing at `t` began to settle; `None`
    /// when no word is landing: before the first, in a breath, and once the
    /// last has settled.
    pub(crate) fn speaking(&self, t: u64) -> Option<u64> {
        self.starts
            .iter()
            .flatten()
            .rev()
            .find_map(|start| t.checked_sub(*start).filter(|since| *since < LAND_MS))
    }

    /// When the first word naming a folder lands.
    pub(crate) fn folder_at(&self, sentences: &[Sentence], hide_folders: bool) -> Option<u64> {
        sentences
            .iter()
            .zip(&self.starts)
            .flat_map(|(sentence, starts)| sentence.words(hide_folders).into_iter().zip(starts))
            .find_map(|(word, start)| word.names_folder().then_some(*start))
    }

    /// When the card's small lines start to come in: [`SMALL_DELAY_MS`] after
    /// its last word has settled.
    pub(crate) fn small_start(&self) -> u64 {
        self.end.saturating_add(SMALL_DELAY_MS)
    }
}

/// One sentence's words from `from`: each word's landing time, the moment
/// after its last breath, and the last word's settle in `end`.
fn lay_out(words: &[Word], from: u64, end: &mut u64) -> (Vec<u64>, u64) {
    let mut at = from;
    let last = words.len().saturating_sub(1);
    let starts = words
        .iter()
        .enumerate()
        .map(|(nth, word)| {
            let start = at;
            *end = start.saturating_add(LAND_MS);
            at = at
                .saturating_add(word.step())
                .saturating_add(word.breath(nth == last));
            start
        })
        .collect();
    (starts, at)
}

/// The story's first card: the moment the year began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opening {
    /// The first prompt's local date and time.
    pub(crate) when: NaiveDateTime,
    /// The model it went to, and its family.
    pub(crate) model: Option<(String, Family)>,
    pub(crate) folder: Option<String>,
    /// Its sentences: the first alone when it knows neither model nor folder.
    pub(crate) lines: Vec<Sentence>,
}

/// How long the opening's scene goes on after its last word.
pub(crate) const OPENING_TAIL_MS: u64 = 1_100;

/// The shortest a card's animation runs; any card may run longer for its words.
const SCENE_MIN_MS: u64 = 1_500;

/// A card's animation: its words need `said` and then `tail`, never shorter
/// than [`SCENE_MIN_MS`].
fn moved(said: u64, tail: u64) -> u64 {
    said.saturating_add(tail).max(SCENE_MIN_MS)
}

/// How much the year said, and how many books that makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) tokens: u64,
    /// Times through the lord of the rings, to the nearest whole; 0 under one.
    pub(crate) books: u64,
    /// Under one book, the pages it makes, at least 1.
    pub(crate) pages: Option<u64>,
    /// Every family the user ran, most tokens first.
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
}

/// The hour the user typed most in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hours {
    /// The local hour with the most prompts, the earliest of equals.
    pub(crate) top_hour: u32,
    /// The prompts typed in that hour.
    pub(crate) prompts: u64,
    /// The latest prompt before 05:00: the evening it belongs to, and its
    /// time.
    pub(crate) latest: Option<(NaiveDate, NaiveTime)>,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
    pub(crate) small: Vec<Sentence>,
}

/// The longest run of days with a prompt, or a quiet year's days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Streak {
    /// The longest run, when it lasted long enough to be a streak; `None` for
    /// a quiet year.
    pub(crate) run: Option<prompt_log::Run>,
    /// Days of the year with a prompt.
    pub(crate) active_days: u64,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
}

/// The busiest day, which runs from 05:00 to 04:59 the next morning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Day {
    pub(crate) date: NaiveDate,
    pub(crate) prompts: u64,
    pub(crate) first: NaiveTime,
    pub(crate) last: NaiveTime,
    /// `(local hour, prompts)` from the first hour with a prompt to the last.
    pub(crate) by_hour: Vec<(u32, u64)>,
    /// The folder that holds at least half of the day.
    pub(crate) folder: Option<String>,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
    pub(crate) small: Vec<Sentence>,
}

/// The months one model line held the most tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Era {
    /// What the era goes by: `opus`, `glm`.
    pub(crate) name: String,
    /// What the floor names beside its months: the one model of the line that
    /// ran there, else the line's name when several of its models did.
    pub(crate) model: String,
    pub(crate) creature: Family,
    /// Its months with tokens, January as 1.
    pub(crate) months: Vec<u32>,
}

/// A model that got one day of the year and no era.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fling {
    pub(crate) model: String,
    pub(crate) date: NaiveDate,
    pub(crate) creature: Family,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Eras {
    /// In the order they came.
    pub(crate) eras: Vec<Era>,
    pub(crate) fling: Option<Fling>,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
}

/// The eras the house has a floor for, in the order they came: all of up to
/// four, else the four that lasted longest, the earlier of two equals.
pub(crate) fn floors(eras: &[Era]) -> Vec<&Era> {
    let mut longest: Vec<(usize, &Era)> = eras.iter().enumerate().collect();
    longest.sort_by_key(|(_, era)| std::cmp::Reverse(era.months.len()));
    longest.truncate(FLOORS);
    longest.sort_unstable_by_key(|(at, _)| *at);
    longest.into_iter().map(|(_, era)| era).collect()
}

/// What the year would have cost, as a guess among three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bill {
    /// Whole dollars, rising.
    pub(crate) amounts: [u64; 3],
    /// Which of `amounts` is the year's cost.
    pub(crate) right: usize,
    /// The exact cost, in cents.
    pub(crate) cents: u64,
    /// Some tokens carry no price: the cost is at least this.
    pub(crate) floor: bool,
    pub(crate) families: Vec<Family>,
    /// The question.
    pub(crate) lines: Vec<Sentence>,
    /// What the reveal says to a right guess, a wrong one, and none.
    pub(crate) right_said: Sentence,
    pub(crate) wrong_said: Sentence,
    pub(crate) unguessed_said: Sentence,
    pub(crate) small: Vec<Sentence>,
}

impl Bill {
    /// The bill's reveal: the ticket comes down, the total counts up, and the
    /// answer's sentence lands in the card's rhythm.
    pub(crate) const TICKET_MS: u64 = 260;
    pub(crate) const COUNT_MS: u64 = 1_000;
    /// How long the reveal stands once its answer and small lines have
    /// settled.
    const REVEAL_TAIL_MS: u64 = 340;

    /// What the reveal says to `picked`: a right guess, a wrong one, or none.
    pub(crate) fn said(&self, picked: Option<usize>) -> &Sentence {
        match picked {
            Some(pick) if pick == self.right => &self.right_said,
            Some(_) => &self.wrong_said,
            None => &self.unguessed_said,
        }
    }

    /// When each word of the answer to `picked` lands, in ms into the reveal:
    /// a guess is answered while the counted total stands; without one the
    /// sentence lands first and the total waits under it.
    pub(crate) fn answer_landing(&self, picked: Option<usize>, hide_folders: bool) -> Delivery {
        let first = match picked {
            Some(_) => Self::TICKET_MS + Self::COUNT_MS,
            None => Self::TICKET_MS,
        };
        Delivery::starting(std::slice::from_ref(self.said(picked)), hide_folders, first)
    }

    /// When the total starts to count, in ms into the reveal: once the
    /// ticket is down for a guess, and once `is:` has settled without one.
    pub(crate) fn count_from(&self, picked: Option<usize>, hide_folders: bool) -> u64 {
        match picked {
            Some(_) => Self::TICKET_MS,
            None => self.answer_landing(picked, hide_folders).end,
        }
    }

    /// How long the reveal plays once `picked` is chosen: the ticket's trip
    /// and count, the answer's words in the card's rhythm, then its small
    /// lines coming in once it has had its say, and a moment to stand.
    pub(crate) fn reveal_ms(&self, picked: Option<usize>, hide_folders: bool) -> u64 {
        let said = self.answer_end(picked, hide_folders);
        let last = if self.small.is_empty() {
            said
        } else {
            said.saturating_add(SMALL_MS)
        };
        last.saturating_add(Self::REVEAL_TAIL_MS)
    }

    /// When everything over the small lines has settled: the answer's last
    /// word and the total's count, whichever comes later.
    fn answer_end(&self, picked: Option<usize>, hide_folders: bool) -> u64 {
        let landing = self.answer_landing(picked, hide_folders).end;
        let counted = self
            .count_from(picked, hide_folders)
            .saturating_add(Self::COUNT_MS);
        landing.max(counted)
    }

    /// When the bill's small lines start to come in: [`SMALL_DELAY_MS`] after
    /// everything over them has settled.
    pub(crate) fn small_start(&self, picked: Option<usize>, hide_folders: bool) -> u64 {
        self.answer_end(picked, hide_folders)
            .saturating_add(SMALL_DELAY_MS)
    }
}

/// The eight kinds of user, the first whose rule holds winning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Persona {
    NightShift,
    EarlyBird,
    Marathoner,
    Weekender,
    Collector,
    Loyalist,
    Speedrunner,
    Regular,
}

impl Persona {
    /// The name the card shows.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::NightShift => "THE NIGHT SHIFT",
            Self::EarlyBird => "THE EARLY BIRD",
            Self::Marathoner => "THE MARATHONER",
            Self::Weekender => "THE WEEKENDER",
            Self::Collector => "THE COLLECTOR",
            Self::Loyalist => "THE LOYALIST",
            Self::Speedrunner => "THE SPEEDRUNNER",
            Self::Regular => "THE REGULAR",
        }
    }

    /// What the traits line starts with.
    pub(crate) fn tagline(self) -> &'static str {
        match self {
            Self::NightShift => "sleeps later",
            Self::EarlyBird => "up before the coffee",
            Self::Marathoner => "in it for the long run",
            Self::Weekender => "saves us for the weekend",
            Self::Collector => "has met all of us",
            Self::Loyalist => "picked a favorite",
            Self::Speedrunner => "replies before we're done",
            Self::Regular => "always comes back",
        }
    }
}

/// What the type card deals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Verdict {
    pub(crate) persona: Persona,
    /// The tagline, then each further trait that holds.
    pub(crate) traits: Sentence,
    /// The persona's own figure, the catchphrase when there is one, the
    /// pleases.
    pub(crate) facts: Vec<Sentence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kind {
    /// `None` while the year has too few prompts to tell.
    pub(crate) verdict: Option<Verdict>,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
}

/// One family's part of the year's tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Share {
    /// What the family goes by: `claude`, `deepseek`.
    pub(crate) family: String,
    pub(crate) creature: Family,
    pub(crate) tokens: u64,
}

/// Every figure of the year on one screen; each is `None` when the year has
/// none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Poster {
    pub(crate) persona: Option<Persona>,
    pub(crate) tokens: Option<u64>,
    pub(crate) prompts: Option<u64>,
    /// The longest run of days, from 2 days on.
    pub(crate) streak: Option<u64>,
    /// The busiest day.
    pub(crate) day: Option<NaiveDate>,
    /// The model with the most tokens, and the creature that plays it.
    pub(crate) model: Option<(String, Family)>,
    /// The fastest 10 s of the year, in whole tokens a second.
    pub(crate) speed: Option<u64>,
    /// Up to three, most prompts first.
    pub(crate) folders: Vec<String>,
    /// Every family with tokens in the year, most first.
    pub(crate) shares: Vec<Share>,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Goodbye {
    /// The year it closes, which its floppy is named for.
    pub(crate) year: i32,
    pub(crate) families: Vec<Family>,
    pub(crate) lines: Vec<Sentence>,
    pub(crate) small: Vec<Sentence>,
}

impl Goodbye {
    pub(crate) const LINES: [&str; 3] = [
        "big things are coming (> ▮)",
        "someone's on his way (¬‿¬)",
        "it only gets better from here.",
    ];
    pub(crate) const TYPE_MS: u64 = 80;
    pub(crate) const TYPE_FROM_MS: u64 = 2_400;
    pub(crate) const RISE_END_MS: u64 = 1_400;
    /// The evening, on the clock the thoughts type by: the mascot waves until
    /// notice, notices the glow, looks back at us, turns, and watches. The
    /// loop runs a second ahead of the card's animation clock, so the wave's
    /// five seconds, the notice's 1.4, the look's 1.2 and the turn's 0.8 are
    /// each a second further in: 5, 6.4, 7.6 and 8.4 seconds after the card
    /// comes up.
    pub(crate) const NOTICE_FROM_MS: u64 = 6_000;
    pub(crate) const LOOK_FROM_MS: u64 = 7_400;
    pub(crate) const TURN_FROM_MS: u64 = 8_600;
    /// The sun starts to go down as he turns, and takes twelve seconds to
    /// leave the sky.
    pub(crate) const SUNSET_FROM_MS: u64 = 9_400;
    pub(crate) const SUNSET_MS: u64 = 12_000;

    /// How long the first thought takes to type, the first letter at the start
    /// of its interval: its characters, not its bytes, at `TYPE_MS`.
    fn typing_ms() -> u64 {
        let letters = u64::try_from(Self::LINES[0].chars().count()).unwrap_or(u64::MAX);
        letters.saturating_sub(1).saturating_mul(Self::TYPE_MS)
    }
}

/// One card: what it was handed. A new card adds a variant here, its arms
/// below, and its scene beside the others in the renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Card {
    Opening(Opening),
    Size(Size),
    Hours(Hours),
    Streak(Streak),
    Day(Day),
    Eras(Eras),
    Bill(Bill),
    Kind(Kind),
    Poster(Poster),
    Goodbye(Goodbye),
}

impl Card {
    /// How long the walker lies in bed before a finished streak's second
    /// line starts, and how long its card stands after its last word settles.
    pub(crate) const TUCK_MS: u64 = 120;

    /// When each word the card says lands.
    pub(crate) fn delivery(&self, hide_folders: bool) -> Delivery {
        match self {
            Self::Streak(streak) if streak.run.is_some() => {
                Delivery::walked(&streak.lines, hide_folders, STREAK_BED_MS)
            }
            _ => Delivery::of(self.sentences(), hide_folders),
        }
    }

    /// The sentences the card says, in order.
    pub(crate) fn sentences(&self) -> &[Sentence] {
        match self {
            Self::Opening(opening) => &opening.lines,
            Self::Size(card) => &card.lines,
            Self::Hours(card) => &card.lines,
            Self::Streak(card) => &card.lines,
            Self::Day(card) => &card.lines,
            Self::Eras(card) => &card.lines,
            Self::Bill(card) => &card.lines,
            Self::Kind(card) => &card.lines,
            Self::Poster(card) => &card.lines,
            Self::Goodbye(card) => &card.lines,
        }
    }

    /// The lines in normal-size text under the scene, in order.
    pub(crate) fn small(&self) -> &[Sentence] {
        match self {
            Self::Hours(card) => &card.small,
            Self::Day(card) => &card.small,
            Self::Bill(card) => &card.small,
            Self::Goodbye(card) => &card.small,
            Self::Opening(_)
            | Self::Size(_)
            | Self::Streak(_)
            | Self::Eras(_)
            | Self::Kind(_)
            | Self::Poster(_) => &[],
        }
    }

    /// How long the card's animation runs: as long as its words need plus
    /// the scene's tail after them, and never shorter than the shortest card.
    pub(crate) fn motion_ms(&self, hide_folders: bool) -> u64 {
        let said = self.delivery(hide_folders).end;
        match self {
            Self::Opening(_) => moved(said, OPENING_TAIL_MS),
            Self::Size(_) => moved(said, 400),
            // The hours' light, the day's walk and the eras' floors come in
            // with the words; the small lines under the hours and the day
            // come in after them.
            Self::Hours(_) | Self::Day(_) => moved(said, 500).max(said.saturating_add(SMALL_MS)),
            Self::Eras(_) => moved(said, 500),
            Self::Streak(streak) if streak.run.is_some() => moved(said, Self::TUCK_MS),
            // The quiet year and the bill drop their last notes after the words.
            Self::Streak(_) | Self::Bill(_) => moved(said, 700),
            Self::Kind(kind) => {
                // A dealt card turns over and its face comes in after the
                // words; a quiet year's stays face down.
                let face = if kind.verdict.is_some() { 1_400 } else { 500 };
                moved(said, face)
            }
            Self::Goodbye(_) => Goodbye::RISE_END_MS + Goodbye::typing_ms(),
            // The poster's name, six figures and share bar follow its sentence.
            Self::Poster(_) => moved(said, 2_100),
        }
    }

    /// Whether a folder's name shows in the card's plain text form (its
    /// sentences and its small lines).
    pub(crate) fn names_folder_in_plain(&self) -> bool {
        self.sentences()
            .iter()
            .chain(self.small())
            .any(Sentence::names_folder)
    }

    /// Whether a folder's name shows anywhere on the card, hidden or not.
    pub(crate) fn names_folder(&self) -> bool {
        let pictured = match self {
            Self::Opening(opening) => opening.folder.is_some(),
            Self::Day(day) => day.folder.is_some(),
            Self::Poster(poster) => !poster.folders.is_empty(),
            Self::Size(_)
            | Self::Hours(_)
            | Self::Streak(_)
            | Self::Eras(_)
            | Self::Bill(_)
            | Self::Kind(_)
            | Self::Goodbye(_) => false,
        };
        pictured || self.names_folder_in_plain()
    }
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_wrapped_story.rs"]
pub(super) mod tests;
