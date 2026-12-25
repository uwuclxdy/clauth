//! How a card's sentences are set: in the tallest letters that hold every one
//! of them whole in the room the scene leaves, else in normal text, and one
//! word after another as the mascot says them.

use std::ops::Range;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Delivery, LAND_MS, Run, Sentence, Tone, Word};
use super::super::format::{grapheme_cell_width, grapheme_cells};
use super::canvas::{Canvas, PX};
use super::letters::{self, Ink, Size};

/// Pixel rows a landing word falls through.
pub(super) const DROP: i32 = 2;

/// Pixel rows between two sentences.
const APART: i32 = 2;

/// The cells of the picture a speech may use.
#[derive(Debug, Clone, Copy)]
pub(super) struct Room {
    pub(super) col: i32,
    pub(super) row: i32,
    pub(super) cols: i32,
    pub(super) rows: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Align {
    Left,
    Centre,
}

/// The form one sentence is set in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Large(Size),
    Text,
}

impl Form {
    const ALL: [Self; 6] = [
        Self::Large(Size::ALL[0]),
        Self::Large(Size::ALL[1]),
        Self::Large(Size::ALL[2]),
        Self::Large(Size::ALL[3]),
        Self::Large(Size::ALL[4]),
        Self::Text,
    ];

    /// Pixel columns `word` takes; `None` when the letters lack a character.
    fn width(self, word: &Word) -> Option<i32> {
        match self {
            Self::Large(size) => letters::width(&word.text(), size),
            Self::Text => i32::try_from(cells(word)).ok()?.checked_mul(PX),
        }
    }

    fn space(self) -> i32 {
        match self {
            Self::Large(size) => size.space(),
            Self::Text => PX,
        }
    }

    /// Pixel rows `lines` lines take, the last one's tails included.
    fn height(self, lines: usize) -> i32 {
        let lines = i32::try_from(lines).unwrap_or(i32::MAX);
        match self {
            Self::Large(size) => lines.saturating_mul(size.cap() + size.tail()),
            Self::Text => lines.saturating_mul(PX),
        }
    }
}

/// One word where it stands: the pixel its first letter starts on, and the
/// pixel row its letters' tops stand on.
#[derive(Debug)]
struct Placed {
    form: Form,
    x: i32,
    y: i32,
    width: i32,
    runs: Vec<Run>,
    /// Its sentence, and its place in it.
    said: (usize, usize),
}

/// A card's sentences, set in a room.
#[derive(Debug)]
pub(super) struct Speech {
    words: Vec<Placed>,
}

impl Speech {
    /// Sets `sentences` in `room`, the first in the tallest letters that leave
    /// the others readable; `None` when not even normal text holds them all.
    pub(super) fn fit(
        sentences: &[Sentence],
        hide_folders: bool,
        room: Room,
        align: Align,
    ) -> Option<Self> {
        let words: Vec<Vec<Word>> = sentences
            .iter()
            .map(|sentence| sentence.words(hide_folders))
            .collect();
        // Later sentences in smaller letters than the first, then in text.
        let pairs = || {
            Form::ALL
                .iter()
                .enumerate()
                .flat_map(|(i, first)| Form::ALL[i + 1..].iter().map(move |rest| (*first, *rest)))
        };
        let large = pairs().filter(|(_, rest)| *rest != Form::Text);
        let mixed = pairs().filter(|(_, rest)| *rest == Form::Text);
        large
            .chain(mixed)
            .chain([(Form::Text, Form::Text)])
            .find_map(|(first, rest)| Self::set(&words, (first, rest), room, align))
    }

    /// Each sentence owns its own area, but the delivery still counts words
    /// from the start of the card.
    pub(super) fn beside(sentences: &[Sentence], rooms: &[Room], hide: bool) -> Option<Self> {
        let mut words = Vec::new();
        for (nth, line) in sentences.iter().enumerate() {
            let mut part = Self::fit(
                std::slice::from_ref(line),
                hide,
                *rooms.get(nth)?,
                Align::Left,
            )?;
            for word in &mut part.words {
                word.said.0 = nth;
            }
            words.extend(part.words);
        }
        Some(Self { words })
    }

    /// Save the large type for the personal line, not its setup.
    pub(super) fn headline(sentences: &[Sentence], hide: bool, room: Room) -> Option<Self> {
        let words: Vec<_> = sentences.iter().map(|line| line.words(hide)).collect();
        let caption = Form::Large(Size::Caption);
        for tight in [false, true] {
            for headline in Size::ALL {
                for lead in [Form::Large(Size::Small), Form::Large(Size::Tight), caption] {
                    let forms = (lead, Form::Large(headline));
                    if let Some(speech) = Self::set_with(&words, forms, room, Align::Left, tight) {
                        return Some(speech);
                    }
                }
            }
        }
        Self::set(&words, (caption, caption), room, Align::Left)
            .or_else(|| Self::fit(sentences, hide, room, Align::Left))
    }

    pub(super) fn opening(sentences: &[Sentence], hide: bool, room: Room) -> Option<Self> {
        let speech = Self::fit(sentences, hide, room, Align::Centre)?;
        if speech
            .words
            .first()
            .is_some_and(|word| word.form == Form::Text)
        {
            let words: Vec<_> = sentences.iter().map(|line| line.words(hide)).collect();
            let forms = (Form::Large(Size::Caption), Form::Text);
            if let Some(lettered) = Self::set(&words, forms, room, Align::Centre) {
                return Some(lettered);
            }
        }
        Some(speech)
    }

    /// Like [`Speech::fit`], promoting the first gold figure in the opening
    /// sentence to a strictly larger display size when room permits. Falls back
    /// to [`Speech::fit`] when no hero word fits or exists.
    pub(super) fn fit_hero(
        sentences: &[Sentence],
        hide_folders: bool,
        room: Room,
        align: Align,
    ) -> Option<Self> {
        let words: Vec<Vec<Word>> = sentences
            .iter()
            .map(|sentence| sentence.words(hide_folders))
            .collect();
        let hero_idx = words.first().and_then(|s0| {
            s0.iter()
                .position(|w| w.runs.iter().any(|r| r.tone == Tone::Gold))
        });
        if let Some(hero_idx) = hero_idx {
            const HERO_COMBOS: [(Size, Size, Form); 13] = [
                (Size::Huge, Size::Small, Form::Large(Size::Small)),
                (Size::Huge, Size::Small, Form::Large(Size::Tight)),
                (Size::Huge, Size::Tight, Form::Large(Size::Tight)),
                (Size::Large, Size::Small, Form::Large(Size::Small)),
                (Size::Large, Size::Small, Form::Large(Size::Tight)),
                (Size::Large, Size::Tight, Form::Large(Size::Tight)),
                (Size::Display, Size::Small, Form::Large(Size::Tight)),
                (Size::Display, Size::Tight, Form::Large(Size::Tight)),
                (Size::Huge, Size::Small, Form::Text),
                (Size::Large, Size::Small, Form::Text),
                (Size::Large, Size::Tight, Form::Text),
                (Size::Display, Size::Small, Form::Text),
                (Size::Display, Size::Tight, Form::Text),
            ];
            if let Some(speech) = HERO_COMBOS
                .into_iter()
                .find_map(|combo| Self::set_hero(&words, hero_idx, combo, room, align))
            {
                return Some(speech);
            }
        }
        Self::fit(sentences, hide_folders, room, align)
    }

    fn set_hero(
        sentences: &[Vec<Word>],
        hero_idx: usize,
        (hero_size, body_size, rest_form): (Size, Size, Form),
        room: Room,
        align: Align,
    ) -> Option<Self> {
        let s0 = sentences.first()?;
        let hero_word = s0.get(hero_idx)?;
        let max = room.cols * PX;
        let hero_form = Form::Large(hero_size);
        let body_form = Form::Large(body_size);
        let hero_w = hero_form.width(hero_word)?;
        if hero_w > max {
            return None;
        }
        let before_pieces = pieces(&s0[..hero_idx], body_form, max)?;
        let before_lines = break_lines(&before_pieces, body_form, max)?;
        let mut after_pieces = pieces(&s0[hero_idx + 1..], body_form, max)?;
        for piece in &mut after_pieces {
            piece.nth += hero_idx + 1;
        }
        let gap_after = after_pieces.first().map_or(0, |p| p.gap(body_form));
        let inline_after = !after_pieces.is_empty()
            && hero_w + gap_after + line_width(&after_pieces, body_form) <= max;
        let after_lines = if inline_after {
            Vec::new()
        } else {
            break_lines(&after_pieces, body_form, max)?
        };

        let rest_blocks: Vec<_> = sentences[1..]
            .iter()
            .map(|words| {
                let ps = pieces(words, rest_form, max)?;
                let ls = break_lines(&ps, rest_form, max)?;
                Some((ps, ls))
            })
            .collect::<Option<_>>()?;

        let has_descender = |w: &Word| {
            w.runs
                .iter()
                .flat_map(|r| r.text.chars())
                .any(|c| matches!(c, 'g' | 'j' | 'p' | 'q' | 'y' | ',' | ';'))
        };
        let hero_line_h = if has_descender(hero_word) {
            hero_size.cap() + hero_size.tail()
        } else {
            hero_size.cap() + hero_size.scale() + 1
        };
        let body_h = body_form.height(1);
        let s0_h = i32::try_from(before_lines.len()).unwrap_or(0) * body_h
            + hero_line_h
            + i32::try_from(after_lines.len()).unwrap_or(0) * body_h;

        let stack = |lead: i32| {
            let mut end = lead + s0_h;
            let mut rest_tops = Vec::with_capacity(rest_blocks.len());
            for (_, lines) in &rest_blocks {
                let top = match rest_form {
                    Form::Text => end + end.rem_euclid(PX),
                    Form::Large(_) => end + APART,
                };
                end = top + rest_form.height(lines.len());
                rest_tops.push(top);
            }
            (lead, rest_tops, end)
        };
        let height = room.rows * PX;
        let (lead0, rest0, end0) = stack(0);
        let spare = height.checked_sub(end0).filter(|spare| *spare >= 0)?;
        let (lead_m, rest_m, end_m) = stack(i32::midpoint(spare, spare.min(4)).min(spare));
        let (lead, rest_tops) = if end_m <= height {
            (lead_m, rest_m)
        } else {
            (lead0, rest0)
        };

        let mut placed = Vec::new();
        let origin_x = |w: i32| {
            room.col * PX
                + match align {
                    Align::Left => 0,
                    Align::Centre => (max - w) / 2,
                }
        };
        let mut cursor_y = room.row * PX + lead;
        for line in &before_lines {
            let ws = before_pieces.get(line.clone()).unwrap_or_default();
            let mut x = origin_x(line_width(ws, body_form));
            for (i, piece) in ws.iter().enumerate() {
                if i > 0 {
                    x += piece.gap(body_form);
                }
                placed.push(Placed {
                    form: body_form,
                    x,
                    y: cursor_y,
                    width: piece.width,
                    runs: piece.word.runs.clone(),
                    said: (0, piece.nth),
                });
                x += piece.width;
            }
            cursor_y += body_h;
        }
        let total_hero_w = if inline_after {
            hero_w + gap_after + line_width(&after_pieces, body_form)
        } else {
            hero_w
        };
        let mut x = origin_x(total_hero_w);
        placed.push(Placed {
            form: hero_form,
            x,
            y: cursor_y,
            width: hero_w,
            runs: hero_word.runs.clone(),
            said: (0, hero_idx),
        });
        x += hero_w;
        if inline_after {
            let y_after = cursor_y + hero_size.cap() - body_size.cap();
            for (i, piece) in after_pieces.iter().enumerate() {
                x += if i == 0 {
                    gap_after
                } else {
                    piece.gap(body_form)
                };
                placed.push(Placed {
                    form: body_form,
                    x,
                    y: y_after,
                    width: piece.width,
                    runs: piece.word.runs.clone(),
                    said: (0, piece.nth),
                });
                x += piece.width;
            }
        }
        cursor_y += hero_line_h;
        for line in &after_lines {
            let ws = after_pieces.get(line.clone()).unwrap_or_default();
            let mut x = origin_x(line_width(ws, body_form));
            for (i, piece) in ws.iter().enumerate() {
                if i > 0 {
                    x += piece.gap(body_form);
                }
                placed.push(Placed {
                    form: body_form,
                    x,
                    y: cursor_y,
                    width: piece.width,
                    runs: piece.word.runs.clone(),
                    said: (0, piece.nth),
                });
                x += piece.width;
            }
            cursor_y += body_h;
        }

        for (nth, ((ps, lines), top)) in rest_blocks.iter().zip(rest_tops).enumerate() {
            for (i, line) in lines.iter().enumerate() {
                let y = room.row * PX + top + rest_form.height(i);
                let ws = ps.get(line.clone()).unwrap_or_default();
                let mut x = origin_x(line_width(ws, rest_form));
                if rest_form == Form::Text {
                    x = x / PX * PX;
                }
                for (j, piece) in ws.iter().enumerate() {
                    if j > 0 {
                        x += piece.gap(rest_form);
                    }
                    placed.push(Placed {
                        form: rest_form,
                        x,
                        y,
                        width: piece.width,
                        runs: piece.word.runs.clone(),
                        said: (nth + 1, piece.nth),
                    });
                    x += piece.width;
                }
            }
        }

        Some(Self { words: placed })
    }

    fn set(sentences: &[Vec<Word>], forms: (Form, Form), room: Room, align: Align) -> Option<Self> {
        Self::set_with(sentences, forms, room, align, false)
    }

    /// [`Speech::set`], with `tight_rest` standing the second sentence's lines
    /// one pixel closer: its shadow row is what gives way when the room is
    /// short for a headline.
    fn set_with(
        sentences: &[Vec<Word>],
        (first, rest): (Form, Form),
        room: Room,
        align: Align,
        tight_rest: bool,
    ) -> Option<Self> {
        let max = room.cols * PX;
        let blocks: Vec<_> = sentences
            .iter()
            .enumerate()
            .map(|(nth, words)| {
                let form = if nth == 0 { first } else { rest };
                let pieces = pieces(words, form, max)?;
                let lines = break_lines(&pieces, form, max)?;
                Some((form, pieces, lines))
            })
            .collect::<Option<_>>()?;
        // Each block's top with `lead` pixel rows over the first, and where
        // the last one ends.
        let stride = |form: Form, nth: usize| {
            let squeeze = i32::from(tight_rest && nth > 0 && matches!(form, Form::Large(_)));
            form.height(1) - squeeze
        };
        let stack = |lead: i32| {
            let mut end = lead;
            let tops: Vec<i32> = blocks
                .iter()
                .enumerate()
                .map(|(nth, (form, _, lines))| {
                    let top = match form {
                        // Normal text stands on whole rows of cells. Large
                        // letters' tails keep it off them; more of itself
                        // needs a blank row between.
                        Form::Text if nth > 0 && first == Form::Text => end + PX,
                        Form::Text => end + end.rem_euclid(PX),
                        Form::Large(_) if nth == 0 => end,
                        Form::Large(_) if first == Form::Large(Size::Caption) => end,
                        Form::Large(_) => end + APART,
                    };
                    let rows = i32::try_from(lines.len()).unwrap_or(i32::MAX);
                    end = top + stride(*form, nth).saturating_mul(rows);
                    top
                })
                .collect();
            (tops, end)
        };
        let height = room.rows * PX;
        let (tops, end) = stack(0);
        // Doubled letters that fill a room to its edges crowd it: smaller ones
        // read better.
        let least = match first {
            Form::Large(size) if size.scale() > 1 => 2 * PX,
            Form::Large(_) | Form::Text => 0,
        };
        let spare = height.checked_sub(end).filter(|spare| *spare >= least)?;
        // The middle of the room, the last line's tails counting for nothing;
        // where the rows normal text stands on push that past the room's end,
        // its top.
        let (middle, end) = stack(i32::midpoint(spare, spare.min(3)).min(spare));
        let tops = if end <= height { middle } else { tops };
        let mut placed = Vec::new();
        for (nth, ((form, pieces, lines), top)) in blocks.iter().zip(tops).enumerate() {
            let form = *form;
            for (i, line) in lines.iter().enumerate() {
                let y = room.row * PX
                    + top
                    + stride(form, nth).saturating_mul(i32::try_from(i).unwrap_or(0));
                let words = pieces.get(line.clone()).unwrap_or_default();
                let spare = max - line_width(words, form);
                let mut x = room.col * PX
                    + match align {
                        Align::Left => 0,
                        Align::Centre => spare / 2,
                    };
                if form == Form::Text {
                    x = x / PX * PX;
                }
                for (i, piece) in words.iter().enumerate() {
                    if i > 0 {
                        x += piece.gap(form);
                    }
                    placed.push(Placed {
                        form,
                        x,
                        y,
                        width: piece.width,
                        runs: piece.word.runs.clone(),
                        said: (nth, piece.nth),
                    });
                    x += piece.width;
                }
            }
        }
        Some(Self { words: placed })
    }

    /// A short house has room for one clause beside each floor, rather
    /// than a paragraph in the middle. Keep the paragraph if any clause
    /// needs more rows than its floor has.
    pub(super) fn align_floors(&mut self, starts: &[usize], room: Room) {
        if !self.words.iter().all(|word| word.form == Form::Text) {
            return;
        }
        let height = room.rows / i32::try_from(starts.len()).unwrap_or(1).max(1);
        let mut placed = Vec::new();
        for (floor, &start) in starts.iter().enumerate() {
            let end = starts.get(floor + 1).copied().unwrap_or(usize::MAX);
            let mut x = room.col * PX;
            let mut y = (room.row + height * floor as i32 + height / 2) * PX;
            for word in self
                .words
                .iter()
                .filter(|word| (start..end).contains(&word.said.1))
            {
                if x + word.width > (room.col + room.cols) * PX {
                    x = room.col * PX;
                    y += PX;
                }
                if y >= (room.row + height * (floor as i32 + 1)) * PX {
                    return;
                }
                placed.push((x, y));
                x += word.width + PX;
            }
        }
        for (word, (x, y)) in self.words.iter_mut().zip(placed) {
            (word.x, word.y) = (x, y);
        }
    }

    /// The first pixel row under the lowest placed word (its tail included), or
    /// `0` when empty.
    pub(super) fn bottom_y(&self) -> i32 {
        self.words
            .iter()
            .map(|word| word.y + word.form.height(1))
            .max()
            .unwrap_or(0)
    }

    /// Whether any word stands on the pixels from `x0`, `y0` up to `x1`, `y1`.
    pub(super) fn covers(&self, (x0, y0): (i32, i32), (x1, y1): (i32, i32)) -> bool {
        self.words.iter().any(|word| {
            let height = word.form.height(1);
            word.x - PX < x1
                && x0 < word.x + word.width + PX
                && word.y - PX < y1
                && y0 < word.y + height
        })
    }

    /// Draws the words that have landed by `t`, the ones still landing on
    /// their way in.
    pub(super) fn draw(&self, canvas: &mut Canvas, delivery: &Delivery, t: u64) {
        for word in &self.words {
            let (sentence, nth) = word.said;
            let start = delivery.starts.get(sentence).and_then(|s| s.get(nth));
            let Some(since) = start.and_then(|start| t.checked_sub(*start)) else {
                continue;
            };
            word.draw(canvas, since);
        }
    }
}

/// How far a word has settled `since` ms after it started landing, from
/// `0.0` (invisible) to `1.0` (at rest): quick to show, easing out.
fn settled(since: u64) -> f64 {
    let along = (since as f64 / LAND_MS as f64).min(1.0);
    let left = 1.0 - along;
    left.mul_add(-left, 1.0)
}

/// The strength a line shows `since` ms after it started coming in: `None`
/// while nothing shows yet, else `0.0` to `1.0`, whole from the first frame
/// at 256 colours. A fade there could snap to the very colour of the scene
/// under it.
pub(super) fn strength(canvas: &Canvas, since: u64) -> Option<f64> {
    let alpha = if canvas.shades() { settled(since) } else { 1.0 };
    (alpha > 0.0).then_some(alpha)
}

/// Draws one landing word `since` ms after it started: `runs` in `size`
/// letters from pixel `x` with their capitals' tops on pixel row `y` and a
/// `shadow` under them when asked, or in normal text on the cell at `x / PX`,
/// `y / PX` when `size` is `None`. The word fades in over [`LAND_MS`], its
/// letters dropping [`DROP`] pixel rows; at 256 colours it shows whole from
/// its first frame.
pub(super) fn land(
    canvas: &mut Canvas,
    since: u64,
    (x, y): (i32, i32),
    runs: &[(String, Paint)],
    size: Option<Size>,
    shadow: bool,
) {
    let Some(alpha) = strength(canvas, since) else {
        return;
    };
    match size {
        Some(size) => {
            let landed = settled(since);
            let top = y + ((1.0 - landed) * f64::from(DROP)).round() as i32;
            let mut pen = x;
            for (text, paint) in runs {
                let ink = Ink {
                    paint: *paint,
                    alpha,
                    shadow,
                };
                pen = letters::draw(canvas, (pen, top), text, size, ink);
            }
        }
        None => canvas.words(x / PX, y / PX, runs, alpha),
    }
}

impl Placed {
    /// Draws the word `since` ms after it began to land.
    fn draw(&self, canvas: &mut Canvas, since: u64) {
        let runs: Vec<(String, Paint)> = self
            .runs
            .iter()
            .map(|run| (run.text.clone(), scene::tone(run.tone)))
            .collect();
        match self.form {
            Form::Large(size) => land(
                canvas,
                since,
                (self.x, self.y),
                &runs,
                Some(size),
                size != Size::Caption,
            ),
            Form::Text => land(canvas, since, (self.x, self.y), &runs, None, false),
        }
    }
}

/// Part of a row of normal-size text: a run in its paint, or the spaces
/// before a word.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Run(String, Paint),
    Gap(usize),
}

/// One row of normal-size text, wrapped to the width it was set in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    parts: Vec<Part>,
}

impl Note {
    /// The cells the row takes.
    pub(super) fn cells(&self) -> i32 {
        self.parts.iter().fold(0i32, |cells, part| {
            let taken = match part {
                Part::Run(text, _) => i32::try_from(grapheme_cells(text)).unwrap_or(i32::MAX),
                Part::Gap(n) => i32::try_from(*n).unwrap_or(i32::MAX),
            };
            cells.saturating_add(taken)
        })
    }

    /// The row as styled text, bold where asked.
    fn line(&self, bold: bool) -> Line<'static> {
        let spans = self.parts.iter().map(|part| match part {
            Part::Run(text, paint) => {
                let style = if bold {
                    Style::new().fg(paint.color()).bold()
                } else {
                    Style::new().fg(paint.color())
                };
                Span::styled(text.clone(), style)
            }
            Part::Gap(n) => Span::raw(" ".repeat(*n)),
        });
        Line::from(spans.collect::<Vec<_>>())
    }

    /// Lays the row on `row` from cell `col`, each run's paint faded by
    /// `alpha` into the cell under it; the row never moves, only its colour
    /// comes in.
    pub(super) fn draw(&self, canvas: &mut Canvas, col: i32, row: i32, alpha: f64) {
        let mut at = col;
        let mut spans = Vec::new();
        for part in &self.parts {
            match part {
                Part::Gap(n) => {
                    spans.push(Span::raw(" ".repeat(*n)));
                    at = at.saturating_add(i32::try_from(*n).unwrap_or(i32::MAX));
                }
                Part::Run(text, paint) => {
                    for grapheme in Span::raw(text.as_str()).styled_graphemes(Style::new()) {
                        let ink = canvas.under(at, row).mix(*paint, alpha).color();
                        spans.push(Span::styled(
                            grapheme.symbol.to_owned(),
                            Style::new().fg(ink),
                        ));
                        at = at.saturating_add(
                            i32::try_from(grapheme_cell_width(grapheme.symbol)).unwrap_or(0),
                        );
                    }
                }
            }
        }
        canvas.label(col, row, Line::from(spans));
    }
}

/// `sentences` in normal-size text, whole, at most `width` cells to a row,
/// with a blank row between two when `gap` holds.
pub(super) fn notes(
    sentences: &[Sentence],
    hide_folders: bool,
    width: u16,
    gap: bool,
) -> Vec<Note> {
    let max = i32::from(width) * PX;
    let mut rows = Vec::new();
    for sentence in sentences {
        if gap && !rows.is_empty() {
            rows.push(Note { parts: Vec::new() });
        }
        let words = sentence.words(hide_folders);
        let Some(pieces) = pieces(&words, Form::Text, max) else {
            continue;
        };
        for line in break_lines(&pieces, Form::Text, max).unwrap_or_default() {
            let mut parts = Vec::new();
            for (i, piece) in pieces.get(line).unwrap_or_default().iter().enumerate() {
                if i > 0 {
                    parts.push(Part::Gap(piece.word.gap));
                }
                parts.extend(
                    piece
                        .word
                        .runs
                        .iter()
                        .map(|run| Part::Run(run.text.clone(), scene::tone(run.tone))),
                );
            }
            rows.push(Note { parts });
        }
    }
    rows
}

/// `sentences` in normal text, whole, at most `width` cells to a row, bold,
/// with a blank row between two.
pub(super) fn plain(sentences: &[Sentence], hide_folders: bool, width: u16) -> Vec<Line<'static>> {
    notes(sentences, hide_folders, width, true)
        .iter()
        .map(|note| note.line(true))
        .collect()
}

/// `sentences` in normal-weight text, whole, at most `width` cells to a row,
/// with a blank row between two when `gap` holds.
pub(super) fn plain_note(
    sentences: &[Sentence],
    hide_folders: bool,
    width: u16,
    gap: bool,
) -> Vec<Line<'static>> {
    notes(sentences, hide_folders, width, gap)
        .iter()
        .map(|note| note.line(false))
        .collect()
}

/// A word as a line holds it, or the part of one that a line can hold.
#[derive(Debug)]
struct Piece {
    word: Word,
    width: i32,
    /// The word's place in its sentence.
    nth: usize,
}

impl Piece {
    fn gap(&self, form: Form) -> i32 {
        i32::try_from(self.word.gap)
            .unwrap_or(i32::MAX)
            .saturating_mul(form.space())
    }
}

fn cells(word: &Word) -> usize {
    word.runs.iter().map(|run| grapheme_cells(&run.text)).sum()
}

/// The sentence's words as `form` sets them. A large word wider than a line
/// makes the whole sentence unfit (`None`); a normal-text one goes on over as
/// many lines as it needs.
fn pieces(words: &[Word], form: Form, max: i32) -> Option<Vec<Piece>> {
    let mut pieces = Vec::new();
    for (nth, word) in words.iter().enumerate() {
        let width = form.width(word)?;
        if width <= max {
            pieces.push(Piece {
                word: word.clone(),
                width,
                nth,
            });
            continue;
        }
        if form != Form::Text {
            return None;
        }
        for part in cut(word, max / PX) {
            let width = form.width(&part)?;
            pieces.push(Piece {
                word: part,
                width,
                nth,
            });
        }
    }
    Some(pieces)
}

/// `word` as parts of at most `max` cells, none starting after a space but the
/// first. Cut between two graphemes, and inside one only where it alone is
/// wider than `max`: half-width voicing marks fill a cell each.
fn cut(word: &Word, max: i32) -> Vec<Word> {
    let max = usize::try_from(max).unwrap_or(0);
    let mut parts = vec![Word {
        gap: word.gap,
        runs: Vec::new(),
    }];
    let mut used = 0;
    for run in &word.runs {
        let text = Span::raw(run.text.as_str());
        let symbols = text.styled_graphemes(Style::new()).flat_map(|grapheme| {
            let over = grapheme_cell_width(grapheme.symbol) > max;
            grapheme.symbol.split_inclusive(move |_| over)
        });
        for symbol in symbols {
            let width = grapheme_cell_width(symbol);
            if used > 0 && used + width > max {
                parts.push(Word {
                    gap: 0,
                    runs: Vec::new(),
                });
                used = 0;
            }
            used += width;
            let Some(part) = parts.last_mut() else {
                continue;
            };
            match part.runs.last_mut() {
                Some(last) if last.tone == run.tone && last.folder == run.folder => {
                    last.text.push_str(symbol);
                }
                _ => part.runs.push(Run {
                    text: symbol.to_owned(),
                    ..run.clone()
                }),
            }
        }
    }
    parts
}

fn line_width(pieces: &[Piece], form: Form) -> i32 {
    let words: i32 = pieces.iter().map(|piece| piece.width).sum();
    let gaps: i32 = pieces.iter().skip(1).map(|piece| piece.gap(form)).sum();
    words + gaps
}

/// Where to break the sentence: the fewest lines that hold it, as even as they
/// come, sooner after a comma or a full stop. `None` when a word is wider than
/// a line.
fn break_lines(pieces: &[Piece], form: Form, max: i32) -> Option<Vec<Range<usize>>> {
    let n = pieces.len();
    // best[i]: the cheapest way to set the words from `i` on, as its line
    // count, its cost, and where its first line ends.
    let mut best: Vec<Option<(usize, i64, usize)>> = vec![None; n + 1];
    best[n] = Some((0, 0, n));
    for from in (0..n).rev() {
        for to in from + 1..=n {
            let spare = max - line_width(&pieces[from..to], form);
            if spare < 0 {
                break;
            }
            let Some((lines, cost, _)) = best[to] else {
                continue;
            };
            let last = &pieces[to - 1].word;
            // A break away from a comma costs something, one after an `a` or
            // an `at` more.
            let abrupt = match (to == n || last.pauses(), cells(last)) {
                (true, _) => 0,
                (false, ..=2) => 2,
                (false, _) => 1,
            };
            let cost = cost + i64::from(spare).pow(2) + abrupt * i64::from(max / 6).pow(2);
            let this = (lines + 1, cost, to);
            if best[from].is_none_or(|b| (this.0, this.1) < (b.0, b.1)) {
                best[from] = Some(this);
            }
        }
    }
    let mut lines = Vec::new();
    let mut from = 0;
    while from < n {
        let (_, _, to) = best[from]?;
        lines.push(from..to);
        from = to;
    }
    Some(lines)
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_speech.rs"]
mod tests;
