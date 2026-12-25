//! The recap overlay: the year's story over the whole frame, the header, tab
//! body and footer hidden under it. A top row (brand, year switcher, a meter
//! of how much of the deck is behind the card on screen), a progress line
//! with one segment to a card, the card on its [`stage`], and a hint row. It
//! opens on the [`compactor`]. Below 80x24 it shows a size note instead. The
//! banner announcing it on every tab lives in [`banner`].
//!
//! A card is drawn on a pixel [`canvas`]: its sentences in large [`letters`]
//! ([`speech`]), told by the [`mascot`] among the [`cast`]. Where the terminal
//! drops colour a picture is noise, so a card shows everything it says in
//! words (sentences, the bill's amounts and reveal, the type card's
//! name/traits/facts, and small lines) in normal text, and so does the
//! compactor.

pub(super) mod banner;
mod canvas;
mod cast;
mod day;
mod hours;
mod kind;
mod letters;
mod mascot;
mod opening;
mod pen;
mod size;
mod speech;
mod stage;
mod streak;

mod bill;
mod compactor;
mod eras;
mod goodbye;
mod poster;
mod props;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use super::super::app::{App, LossWarningTarget};
use super::super::theme::{self, scene};
use super::super::wrapped::{Card, Compacting, Deck, Recap, Reveal, Sentence, Shot, Tone};
use super::footer::hint_spans;
use super::panes::{danger_hint_lines, line_cells};
use super::tokens::failed_cache_line;
use stage::{Moment, Stage};

/// The narrowest terminal the deck lays out in.
const MIN_COLS: u16 = 80;
/// The shortest terminal the deck lays out in.
const MIN_ROWS: u16 = 24;

/// The widest a card's sentences run where they show as normal text alone.
const PLAIN_COLS: u16 = 72;

const CLOSE: (&str, &str) = ("esc · q", "close");

pub(super) fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, deck: &Deck) {
    if area.width < MIN_COLS || area.height < MIN_ROWS {
        draw_size_note(frame, area, app);
        return;
    }
    let house = Style::new().bg(scene::HOUSE.color());
    frame.buffer_mut().set_style(area, house);
    let [top, progress, stage, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let gutter = Margin::new(2, 0);
    draw_top(frame, top.inner(gutter), deck);
    draw_progress(frame.buffer_mut(), progress.inner(gutter), deck);
    let still = app.wrapped_still();
    let shot = deck.shot(app.anim_ms(), still);
    let drew_scene = if let Some(shot) = shot {
        draw_card(frame.buffer_mut(), stage, shot, deck.hides_folders())
    } else if let Some(compacting) = deck.compacting(app.anim_ms(), still) {
        draw_compactor(frame.buffer_mut(), stage, deck.year(), compacting);
        false
    } else {
        draw_no_card(frame.buffer_mut(), stage.inner(gutter), app, deck);
        false
    };
    let shows_folder = deck.card().is_some_and(|card| {
        let in_scene = match shot {
            Some(drawn) if std::ptr::eq(drawn.card, card) => drew_scene,
            _ => !theme::colour_off() && stage::has_scene(card),
        };
        if in_scene {
            card.names_folder()
        } else {
            card.names_folder_in_plain()
        }
    });
    if alert_up(app) {
        super::footer::draw(frame, hints, app);
    } else {
        let row = Line::from(hint_spans(&hint_row(deck, shows_folder)));
        frame.render_widget(Paragraph::new(row).centered(), hints);
    }
}

/// The footer's alert row (the `⌃c` arm's prompt, the save cue while a quit
/// waits) outranks the deck's hints, so the quit prompt stays visible.
fn alert_up(app: &App) -> bool {
    app.footer_alert.is_some() || app.exit_wait || app.loss_pending == Some(LossWarningTarget::Quit)
}

fn draw_size_note(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let area = if alert_up(app) {
        let [note, alert] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
        super::footer::draw(frame, alert, app);
        note
    } else {
        area
    };
    let mut lines = wrapped_lines(
        &format!("make the terminal at least {MIN_COLS}x{MIN_ROWS}"),
        area.width,
        theme::dim(),
    );
    lines.push(Line::from(hint_spans(&[CLOSE])));
    draw_centered(frame.buffer_mut(), area, lines);
}

/// The filled and the open cell of the meter.
const METER_FULL: &str = "▰";
const METER_OPEN: &str = "▱";

/// The whole percent of `len` cards that `behind` of them make.
fn share_of(behind: usize, len: usize) -> usize {
    (200 * behind + len).checked_div(2 * len).unwrap_or(0)
}

/// The meter: a cell to a card, full up to the one on screen in a colour
/// running from the cool accent to the warm one, open for the ones ahead,
/// then the share of the deck that makes. A deck whose cards are not in yet
/// has no cell, and reads 0%.
fn meter(deck: &Deck) -> Line<'static> {
    let len = deck.len();
    let behind = deck.at().map_or(0, |at| at + 1);
    let mut spans: Vec<Span<'static>> = (0..len)
        .map(|nth| {
            if nth < behind {
                let along = nth as f64 / len.saturating_sub(1).max(1) as f64;
                let tint = theme::blend_over(theme::accent_color(), theme::accent_2_color(), along);
                Span::styled(METER_FULL, Style::new().fg(tint))
            } else {
                Span::styled(METER_OPEN, theme::faint())
            }
        })
        .collect();
    if len > 0 {
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(
        format!("{}%", share_of(behind, len)),
        theme::body().bold(),
    ));
    spans.push(Span::styled(" in context", theme::dim()));
    Line::from(spans)
}

/// `✻ clauth · in context` on the left, the `‹ year ›` switcher centred, the
/// meter on the right.
fn draw_top(frame: &mut Frame<'_>, area: Rect, deck: &Deck) {
    let arrow = |step: i32, glyph: &'static str| {
        let style = if deck.year_step(step).is_some() {
            theme::accent()
        } else {
            theme::faint()
        };
        Span::styled(glyph, style)
    };
    let switcher = Line::from(vec![
        arrow(-1, "‹"),
        Span::raw(" "),
        Span::styled(deck.year().to_string(), theme::body().bold()),
        Span::raw(" "),
        arrow(1, "›"),
    ]);
    let width = u16::try_from(switcher.width()).unwrap_or(u16::MAX);
    let [left, middle, right] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(width),
        Constraint::Fill(1),
    ])
    .areas(area);
    let brand = Line::from(vec![
        Span::styled("✻ ", Style::new().fg(theme::accent_2_color())),
        Span::styled("clauth", Style::new().fg(theme::accent_2_color()).bold()),
        Span::styled(" · ", theme::faint()),
        Span::styled("in context", theme::body()),
    ]);
    frame.render_widget(Paragraph::new(brand), left);
    frame.render_widget(Paragraph::new(switcher), middle);
    frame.render_widget(Paragraph::new(meter(deck)).right_aligned(), right);
}

/// One segment per card, a blank cell between two: thin for the cards behind
/// the one on screen, heavy for it, dashed for the ones ahead, so it reads
/// without its colours.
fn draw_progress(buf: &mut Buffer, area: Rect, deck: &Deck) {
    let Some(current) = deck.at() else {
        return;
    };
    let segments = Layout::horizontal(vec![Constraint::Fill(1); deck.len()])
        .spacing(1)
        .split(area);
    for (nth, segment) in segments.iter().enumerate() {
        let (glyph, paint) = match nth.cmp(&current) {
            std::cmp::Ordering::Less => ("─", scene::DONE),
            std::cmp::Ordering::Equal => ("━", scene::CURRENT),
            std::cmp::Ordering::Greater => ("╌", scene::AHEAD),
        };
        let line = glyph.repeat(segment.width.into());
        Span::styled(line, Style::new().fg(paint.color())).render(*segment, buf);
    }
}

/// The card's scene, as far as the change between two has opened it; its words
/// in normal text where colour is off or no scene drew. Returns `true` when
/// the scene drew.
fn draw_card(buf: &mut Buffer, area: Rect, shot: Shot<'_>, hide_folders: bool) -> bool {
    if theme::colour_off() {
        draw_plain(buf, area, shot, hide_folders);
        return false;
    }
    let now = Moment {
        t: shot.t,
        beat: shot.beat,
    };
    let mut stage = Stage::new(area.width, area.height, now, hide_folders);
    stage.reveal = shot.reveal;
    let Some(heart) = stage::draw(shot.card, &mut stage) else {
        draw_plain(buf, area, shot, hide_folders);
        return false;
    };
    stage.canvas.close_on(heart, shot.open);
    stage.canvas.show(buf, area);
    true
}

/// The compactor on the stage, or its lines in normal text where the terminal
/// drops colour.
fn draw_compactor(buf: &mut Buffer, area: Rect, year: i32, compacting: Compacting) {
    let Compacting { t, beat, memories } = compacting;
    if theme::colour_off() {
        draw_centered(buf, area, compactor::plain(year, memories, t, beat));
        return;
    }
    let mut stage = Stage::new(area.width, area.height, Moment { t, beat }, false);
    compactor::draw(&mut stage, year, memories);
    stage.canvas.show(buf, area);
}

/// Everything the card says in words as one block of normal text (sentences,
/// the bill's amounts and reveal, the type card's name/traits/facts, and any
/// small lines), over the whole width when a readable one is too tall.
fn draw_plain(buf: &mut Buffer, area: Rect, shot: Shot<'_>, hide_folders: bool) {
    let lines = |width: u16| plain_card_lines(shot.card, shot.reveal, hide_folders, width);
    let narrow = lines(PLAIN_COLS.min(area.width));
    let lines = if narrow.len() > area.height.into() {
        lines(area.width)
    } else {
        narrow
    };
    draw_centered(buf, area, lines);
}

/// The bill's rows under its question: each amount beside its key, the one
/// picked marked; once answered, the exact cost and what the host says to it
/// in the order the ticket shows them.
fn plain_bill_lines(
    bill: &super::super::wrapped::Bill,
    reveal: Option<Reveal>,
    hide_folders: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let picked = reveal.and_then(|reveal| reveal.picked);
    let mut rows = vec![Line::default()];
    for (nth, dollars) in bill.amounts.iter().enumerate() {
        let tag = bill::tag_text(nth, *dollars);
        rows.push(if picked == Some(nth) {
            Line::from(Span::styled(format!("› {tag}"), theme::body().bold()))
        } else {
            Line::from(Span::styled(format!("  {tag}"), theme::body()))
        });
    }
    if let Some(reveal) = reveal {
        rows.push(Line::default());
        let said = std::slice::from_ref(bill.said(reveal.picked));
        let answer = speech::plain(said, hide_folders, width);
        let since = reveal
            .t
            .saturating_sub(bill.count_from(reveal.picked, hide_folders));
        let total = Line::from(Span::styled(
            bill::total_text(bill::counted(bill.cents, since)),
            theme::body().bold(),
        ));
        if reveal.picked.is_some() {
            rows.push(total);
            rows.extend(answer);
        } else {
            rows.extend(answer);
            rows.push(total);
        }
    }
    rows
}

fn plain_card_lines(
    card: &Card,
    reveal: Option<Reveal>,
    hide_folders: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let mut rows = speech::plain(card.sentences(), hide_folders, width);
    if let Card::Bill(bill) = card {
        rows.extend(plain_bill_lines(bill, reveal, hide_folders, width));
    }
    if let Card::Kind(kind) = card
        && let Some(verdict) = kind.verdict.as_ref()
    {
        if !rows.is_empty() {
            rows.push(Line::default());
        }
        let name = [Sentence::default().say(verdict.persona.name(), Tone::Gold)];
        rows.extend(speech::plain(&name, hide_folders, width));
        rows.extend(speech::plain_note(
            std::slice::from_ref(&verdict.traits),
            hide_folders,
            width,
            false,
        ));
        if !verdict.facts.is_empty() {
            rows.push(Line::default());
            rows.extend(speech::plain_note(
                &verdict.facts,
                hide_folders,
                width,
                false,
            ));
        }
    }
    // The bill's small line waits for its answer; the question shows the
    // amounts alone.
    let small: &[Sentence] = match card {
        Card::Bill(_) if reveal.is_none() => &[],
        _ => card.small(),
    };
    if !small.is_empty() {
        if !rows.is_empty() {
            rows.push(Line::default());
        }
        // The goodbye's two small lines sit one directly under the other.
        let gap = !matches!(card, Card::Goodbye(_));
        rows.extend(speech::plain_note(small, hide_folders, width, gap));
    }
    rows
}

/// Why no card shows: the token stats still load, they failed (as the Tokens
/// tab says it), or the year has nothing to tell.
fn draw_no_card(buf: &mut Buffer, area: Rect, app: &App, deck: &Deck) {
    let lines = match deck.recap() {
        None if app.tokens_failed => {
            let mut lines = vec![failed_cache_line()];
            if let Some(cause) = app.tokens_failed_cause.as_ref() {
                lines.extend(danger_hint_lines(&cause.cause_line(), area.width.into()));
            }
            lines
        }
        None => wrapped_lines("loading your token history…", area.width, theme::dim()),
        Some(Recap { year, .. }) => wrapped_lines(
            &format!("no tokens were recorded in {year}"),
            area.width,
            theme::dim(),
        ),
    };
    draw_centered(buf, area, lines);
}

/// `text` word-wrapped to `width` cells, one line per row.
fn wrapped_lines(text: &str, width: u16, style: Style) -> Vec<Line<'static>> {
    super::prose::plain_wrap(text, width.into())
        .into_iter()
        .map(|row| Line::from(row).style(style))
        .collect()
}

/// `lines` as one block, left-aligned inside it, the block centred in `area`
/// both ways (clipped where `area` is smaller).
fn draw_centered(buf: &mut Buffer, area: Rect, lines: Vec<Line<'static>>) {
    let width = lines.iter().map(line_cells).max().unwrap_or(0);
    let block = area.centered(
        Constraint::Length(u16::try_from(width).unwrap_or(u16::MAX)),
        Constraint::Length(u16::try_from(lines.len()).unwrap_or(u16::MAX)),
    );
    Paragraph::new(lines).render(block, buf);
}

fn hint_row(deck: &Deck, shows_folder: bool) -> Vec<(&'static str, &'static str)> {
    let mut hints = Vec::new();
    if deck.on_compactor() {
        hints.push(("space", "next"));
    }
    if deck.card().is_some() {
        if deck.asks() {
            hints.push(("1 2 3", "guess"));
            hints.push(("space", "no guess"));
        } else {
            hints.push(("space", if deck.is_last() { "done" } else { "next" }));
        }
        if deck.at() != Some(0) {
            hints.push(("←", "back"));
        }
        if shows_folder {
            let h = if deck.hides_folders() {
                "show folders"
            } else {
                "hide folders"
            };
            hints.push(("h", h));
        }
    }
    if deck.year_step(-1).is_some() || deck.year_step(1).is_some() {
        hints.push(("[ ]", "year"));
    }
    hints.push(CLOSE);
    hints
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_render_wrapped.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../tests/inline/tui_render_wrapped_cards.rs"]
mod cards_tests;

#[cfg(test)]
#[path = "../../../tests/inline/tui_render_wrapped_finale.rs"]
mod finale_tests;
