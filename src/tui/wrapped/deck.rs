//! The open overlay: its year, its cards, the one on screen, and that card's
//! clock. Nothing moves on by itself: the compactor `w` opens on, a card's
//! animation and the bill's reveal each play once, then wait for a key.
//!
//! The clock reads the app's animation clock (ms). `still` is a deck told to
//! stand still: no animation, no scene change, every card at its end at once.

use ratatui::crossterm::event::KeyCode;

use super::{Card, Goodbye, Recap, Window};

/// How long a scene takes to close on its mascot, and the next one to open on
/// its own.
const CLOSE_MS: u64 = 250;
const OPEN_MS: u64 = 310;

/// How long the compactor runs before it stands ready.
pub(crate) const COMPACTOR_MS: u64 = 3_000;

/// What stands before the first card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intro {
    /// Nothing: a year stepped to, or a compactor a key has left.
    Off,
    /// The compactor, once the story it packs is in.
    Due,
    /// The compactor, up since this moment.
    Since(u64),
}

/// The compactor at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Compacting {
    /// Milliseconds into its run; [`Shot::SETTLED`] once it stands ready.
    pub(crate) t: u64,
    /// Milliseconds since it came up; 0 on a still deck.
    pub(crate) beat: u64,
    /// The cards it packs.
    pub(crate) memories: usize,
}

/// The bill's answer: which amount was picked (`None` for a reveal asked for
/// without a guess), and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Answer {
    picked: Option<usize>,
    since: u64,
}

/// The bill's reveal at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reveal {
    /// The amount picked; `None` without a guess.
    pub(crate) picked: Option<usize>,
    /// Milliseconds into the reveal; [`Shot::SETTLED`] once it has ended.
    pub(crate) t: u64,
}

/// What a key did to the deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeckKey {
    /// The overlay closes.
    Close,
    /// The deck moved to another year: it needs that year's recap.
    Year,
    /// Anything else, a key that did nothing included.
    Stay,
}

/// A card that came up: its place in the deck, and when its scene began to
/// show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Up {
    at: usize,
    since: u64,
    // The outgoing scene still owns its answer while the iris closes.
    answer: Option<Answer>,
    // The goodbye keeps looping from its last typed letter, even after a skip.
    skipped_ms: u64,
}

/// What to draw of a card at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shot<'d> {
    pub(crate) card: &'d Card,
    /// Milliseconds into its animation; [`Shot::SETTLED`] once that has ended.
    pub(crate) t: u64,
    /// Milliseconds since its scene began to show; 0 on a still deck.
    pub(crate) beat: u64,
    /// How much of the scene the change to another leaves open, from `0.0`
    /// (closed on its mascot) to `1.0` (all of it).
    pub(crate) open: f64,
    /// The bill's reveal, once the bill on screen is answered.
    pub(crate) reveal: Option<Reveal>,
}

impl Shot<'_> {
    /// Past every animation's end.
    pub(crate) const SETTLED: u64 = u64::MAX;
}

#[derive(Debug, Clone)]
pub(crate) struct Deck {
    window: Window,
    year: i32,
    recap: Option<Recap>,
    cards: Vec<Card>,
    /// The card on screen; `None` until there is one.
    up: Option<Up>,
    /// The card before it, whose scene closes as the change begins.
    left: Option<Up>,
    /// When what moves on screen ends (the compactor, the card's animation,
    /// the bill's reveal): in its own time, the moment a key skipped it, or
    /// at once on a still deck.
    settles_at: u64,
    hide_folders: bool,
    intro: Intro,
}

impl Deck {
    /// The deck on the window's default year, waiting for its recap; its
    /// first card opens the moment the story is in.
    pub(crate) fn open(window: Window) -> Self {
        Self {
            window,
            year: window.default_year(),
            recap: None,
            cards: Vec::new(),
            up: None,
            left: None,
            settles_at: 0,
            hide_folders: false,
            intro: Intro::Off,
        }
    }

    /// [`Deck::open`] with the compactor before the first card.
    pub(crate) fn open_on_compactor(window: Window) -> Self {
        Self {
            intro: Intro::Due,
            ..Self::open(window)
        }
    }

    pub(crate) fn year(&self) -> i32 {
        self.year
    }

    /// How many cards the story has.
    pub(crate) fn len(&self) -> usize {
        self.cards.len()
    }

    /// The card on screen's place in the deck; `None` until there is one.
    pub(crate) fn at(&self) -> Option<usize> {
        self.up.map(|up| up.at)
    }

    /// The card on screen.
    pub(crate) fn card(&self) -> Option<&Card> {
        self.cards.get(self.at()?)
    }

    pub(crate) fn is_last(&self) -> bool {
        self.at().is_some_and(|at| at + 1 >= self.cards.len())
    }

    pub(crate) fn recap(&self) -> Option<&Recap> {
        self.recap.as_ref()
    }

    /// Whether every folder's name reads as a hidden one.
    pub(crate) fn hides_folders(&self) -> bool {
        self.hide_folders
    }

    /// Whether `[` (`-1`) or `]` (`1`) has a year to step to.
    pub(crate) fn year_step(&self, step: i32) -> Option<i32> {
        self.year
            .checked_add(step)
            .filter(|y| self.window.years().contains(y))
    }

    /// Whether the compactor is up: running, or standing ready.
    pub(crate) fn on_compactor(&self) -> bool {
        matches!(self.intro, Intro::Since(_))
    }

    /// The compactor at `now`; `None` once a key has left it, and on a deck
    /// that has none.
    pub(crate) fn compacting(&self, now: u64, still: bool) -> Option<Compacting> {
        let Intro::Since(since) = self.intro else {
            return None;
        };
        let into = now.saturating_sub(since);
        Some(Compacting {
            t: if self.moving(now) {
                into
            } else {
                Shot::SETTLED
            },
            beat: if still { 0 } else { into },
            memories: self.cards.len(),
        })
    }

    /// Whether the card on screen is the bill, still waiting for its answer.
    pub(crate) fn asks(&self) -> bool {
        self.up.is_some_and(|up| up.answer.is_none()) && matches!(self.card(), Some(Card::Bill(_)))
    }

    /// The recap arrived, and the story told off it: from `now` the compactor
    /// runs on a deck that opens on it, and the first card opens on any
    /// other. A year with no story has neither.
    pub(crate) fn start(&mut self, recap: Recap, cards: Vec<Card>, now: u64, still: bool) {
        self.recap = Some(recap);
        self.cards = cards;
        self.up = None;
        self.left = None;
        if self.cards.is_empty() {
            // Nothing to pack: a story arriving later starts the compactor.
            if self.intro != Intro::Off {
                self.intro = Intro::Due;
            }
            return;
        }
        match self.intro {
            Intro::Off => self.show(0, now, still),
            Intro::Due => {
                self.intro = Intro::Since(now);
                self.settles_at = if still {
                    now
                } else {
                    now.saturating_add(COMPACTOR_MS)
                };
            }
            // It runs on: the story it packs was built again.
            Intro::Since(_) => {}
        }
    }

    /// The same year's recap and story built again (a price table that
    /// arrived later). The card on screen stays there, its clock running on.
    /// An answered bill keeps its answer only while the question stays the
    /// same (its amounts and right place), an unguessed reveal stays shown,
    /// and other amounts ask again.
    pub(crate) fn replace(&mut self, recap: Recap, cards: Vec<Card>, now: u64, still: bool) {
        let Some((up, shown)) = self.up.zip(self.card()) else {
            self.start(recap, cards, now, still);
            return;
        };
        // Its figures may have moved since: then the card of its kind is it.
        let kind = std::mem::discriminant(shown);
        let at = cards.iter().position(|card| card == shown).or_else(|| {
            cards
                .iter()
                .position(|card| std::mem::discriminant(card) == kind)
        });
        let same_question = match (shown, at.and_then(|at| cards.get(at))) {
            (Card::Bill(old), Some(Card::Bill(new))) => {
                old.amounts == new.amounts && old.right == new.right
            }
            _ => true,
        };
        let answer = up
            .answer
            .filter(|answer| answer.picked.is_none() || same_question);
        self.recap = Some(recap);
        self.cards = cards;
        self.left = None;
        self.up = None;
        if let Some(at) = at {
            if up.answer.is_some() && answer.is_none() {
                // The question stands again at once, with nothing left to land.
                self.settles_at = now;
            }
            self.up = Some(Up { at, answer, ..up });
        } else if let Some(last) = self.cards.len().checked_sub(1) {
            self.show(up.at.min(last), now, still);
        }
    }

    fn show(&mut self, at: usize, now: u64, still: bool) {
        self.left = self.up;
        let since = if self.left.is_some() && !still {
            now.saturating_add(CLOSE_MS)
        } else {
            now
        };
        self.up = Some(Up {
            at,
            since,
            answer: None,
            skipped_ms: 0,
        });
        self.settles_at = match self.cards.get(at) {
            Some(card) if !still => since
                .saturating_add(OPEN_MS)
                .saturating_add(card.motion_ms(self.hide_folders)),
            _ => now,
        };
    }

    /// The bill's answer: its reveal plays from `now`, as long as the
    /// answer's words need after the count.
    fn reveal(&mut self, picked: Option<usize>, now: u64, still: bool) {
        let length = match self.card() {
            Some(Card::Bill(bill)) => bill.reveal_ms(picked, self.hide_folders),
            _ => 0,
        };
        let Some(up) = &mut self.up else { return };
        up.answer = Some(Answer { picked, since: now });
        self.settles_at = if still {
            now
        } else {
            now.saturating_add(length)
        };
    }

    /// Whether the compactor, the card's animation, the change to it or the
    /// bill's reveal still runs.
    pub(crate) fn moving(&self, now: u64) -> bool {
        (self.up.is_some() || self.on_compactor()) && now < self.settles_at
    }

    /// What to draw at `now`: first the scene it leaves, closing, then its
    /// own, opening, then its animation. `None` until there is a card.
    pub(crate) fn shot(&self, now: u64, still: bool) -> Option<Shot<'_>> {
        let up = self.up?;
        let moving = self.moving(now);
        let shot = |of: Up, t: u64, open: f64| {
            let card = self.cards.get(of.at)?;
            let beat = if still {
                0
            } else if matches!(card, Card::Goodbye(_)) {
                // Anchor the loop to the end of the disk's rise. A skip
                // advances this same clock to the last letter, not past it.
                now.saturating_add(of.skipped_ms)
                    .saturating_sub(of.since)
                    .saturating_sub(OPEN_MS)
                    .saturating_add(Goodbye::TYPE_FROM_MS - Goodbye::RISE_END_MS)
            } else {
                now.saturating_sub(of.since)
            };
            let reveal = of.answer.map(|answer| Reveal {
                picked: answer.picked,
                t: if moving && of == up {
                    now.saturating_sub(answer.since)
                } else {
                    Shot::SETTLED
                },
            });
            Some(Shot {
                card,
                t,
                beat,
                open,
                reveal,
            })
        };
        // An answered bill has had its own animation: only its reveal moves.
        if !moving || up.answer.is_some() {
            return shot(up, Shot::SETTLED, 1.0);
        }
        // Slow at the mascot, fast at the scene's edges.
        let eased = |left: u64, of: u64| (left as f64 / of as f64).powi(2);
        if let Some(to_close) = up.since.checked_sub(now).filter(|ms| *ms > 0)
            && let Some(left) = self.left
        {
            return shot(left, Shot::SETTLED, eased(to_close, CLOSE_MS));
        }
        let since = now.saturating_sub(up.since);
        shot(
            up,
            since.saturating_sub(OPEN_MS),
            eased(since.min(OPEN_MS), OPEN_MS),
        )
    }

    /// One key. `esc` and `q` close and `h` hides or shows folder names at any
    /// moment; while something moves, any key only lands it on its final frame
    /// (`h` does both, so a name is gone the moment someone wants it gone).
    /// On the compactor's ready frame the next-card keys open the first card.
    /// The bill takes `1`, `2` or `3` as its answer, and a next-card key
    /// before one as a reveal without a guess. On the goodbye `→` closes too.
    pub(crate) fn key(&mut self, code: KeyCode, now: u64, still: bool) -> DeckKey {
        if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
            return DeckKey::Close;
        }
        if code == KeyCode::Char('h') {
            self.hide_folders = !self.hide_folders;
        }
        if self.moving(now) {
            if let Some(up) = &mut self.up {
                up.skipped_ms = self.settles_at - now;
            }
            self.settles_at = now;
            return DeckKey::Stay;
        }
        match code {
            KeyCode::Char('[' | ']') => {
                let step = if code == KeyCode::Char('[') { -1 } else { 1 };
                let Some(year) = self.year_step(step) else {
                    return DeckKey::Stay;
                };
                *self = Self {
                    year,
                    hide_folders: self.hide_folders,
                    ..Self::open(self.window)
                };
                return DeckKey::Year;
            }
            KeyCode::Char(pick @ '1'..='3') if self.asks() => {
                let picked = pick
                    .to_digit(10)
                    .and_then(|n| usize::try_from(n.checked_sub(1)?).ok());
                self.reveal(picked, now, still);
            }
            KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                if self.on_compactor() {
                    self.intro = Intro::Off;
                    self.show(0, now, still);
                    return DeckKey::Stay;
                }
                if self.asks() {
                    self.reveal(None, now, still);
                    return DeckKey::Stay;
                }
                let goodbye = matches!(self.card(), Some(Card::Goodbye(_)));
                if self.is_last() && (code != KeyCode::Right || goodbye) {
                    return DeckKey::Close;
                }
                if let Some(next) = self.at().map(|at| at + 1).filter(|at| *at < self.len()) {
                    self.show(next, now, still);
                }
            }
            KeyCode::Left => {
                if let Some(prev) = self.at().and_then(|at| at.checked_sub(1)) {
                    self.show(prev, now, still);
                }
            }
            _ => {}
        }
        DeckKey::Stay
    }
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_wrapped_deck.rs"]
mod tests;
