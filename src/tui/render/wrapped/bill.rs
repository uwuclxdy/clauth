//! Card 7 (the bill): a small theatre. Clawd, in his top hat, asks the
//! question beside three price tags; once it is answered a ticket takes their
//! place and counts up to what the year cost, with what he says to the answer
//! under it. The count only rises, and stops on the exact cost.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Bill, Card, Delivery, Reveal, Sentence, count_text};
use super::canvas::{Canvas, PX};
use super::letters::{self, Ink, Size};
use super::mascot::{self, Pose};
use super::pen::Spot;
use super::props;
use super::speech::{self, Align, Room, Speech};
use super::stage::{self, Stage};

/// The colour a tag's stripe and key are drawn in.
fn stripe(nth: usize) -> Paint {
    let tints = scene::CODE;
    tints.get(nth % tints.len()).copied().unwrap_or(scene::GOLD)
}

/// How long a price tag takes to drop in, and how long after the one before.
const TAG_MS: u64 = 260;
const TAG_EVERY_MS: u64 = 170;

/// A whole amount as a tag shows it: `$1,790`.
pub(super) fn amount_text(dollars: u64) -> String {
    format!("${}", count_text(dollars))
}

/// The exact cost: `$1,790.42`.
pub(super) fn total_text(cents: u64) -> String {
    format!("${}.{:02}", count_text(cents / 100), cents % 100)
}

/// The cents the ticket shows `since` ms after the total started to count:
/// rising fast, then settling on `cents`, and at no moment past it.
pub(super) fn counted(cents: u64, since: u64) -> u64 {
    if since >= Bill::COUNT_MS {
        return cents;
    }
    let left = 1.0 - since as f64 / Bill::COUNT_MS as f64;
    let share = 1.0 - left.powi(3);
    ((cents as f64 * share) as u64).min(cents)
}

/// A sentence as one run of normal text.
pub(super) fn words_of(sentence: &Sentence, hide_folders: bool) -> String {
    let mut out = String::new();
    for word in sentence.words(hide_folders) {
        if !out.is_empty() {
            out.push_str(&" ".repeat(word.gap.max(1)));
        }
        out.push_str(&word.text());
    }
    out
}

/// A tag as normal text: its key, then its amount.
pub(super) fn tag_text(nth: usize, dollars: u64) -> String {
    format!("{}  {}", nth + 1, amount_text(dollars))
}

/// Where the scene's parts stand, in pixels.
struct Set {
    size: i32,
    grown: i32,
    width: i32,
    height: i32,
    /// How wide each curtain hangs.
    curtain: i32,
    /// The boards' first pixel row.
    boards_y: i32,
    host: Spot,
    /// The columns the tags and the ticket stand between.
    left: i32,
    right: i32,
}

impl Set {
    fn of(stage: &Stage) -> Self {
        let size = stage.size;
        let grown = (size / 3).max(1);
        let (width, height) = (stage.cols * PX, stage.rows * PX);
        let curtain = 3 * size / PX * PX;
        let host = Spot {
            x: curtain + 13 * size / 2,
            y: height - (2 * grown + 2).max(4),
        };
        Self {
            size,
            grown,
            width,
            height,
            curtain,
            boards_y: host.y,
            host,
            left: (host.x + 11 * size + PX) / PX * PX,
            right: width - PX,
        }
    }

    fn room(&self) -> Room {
        let col = self.curtain / PX + 2;
        Room {
            col,
            row: 0,
            cols: (self.width / PX - 2 * col).max(10),
            rows: if self.size == 2 {
                2
            } else {
                (self.height / 6).max(10)
            },
        }
    }
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Card::Bill(bill) = card else {
        return None;
    };
    let mut set = Set::of(stage);
    if let Some(reveal) = stage.reveal {
        let travel = stage::eased(reveal.t, 0, Bill::TICKET_MS);
        set.host.x += (f64::from(set.width / 2 - set.host.x) * travel).round() as i32;
    }
    let hide = stage.hide_folders;
    let asked = Speech::fit(&bill.lines, hide, set.room(), Align::Centre)?;
    let delivery = Delivery::of(&bill.lines, hide);
    // The first row under the question.
    let top = (asked.bottom_y() + PX + 1) / PX;

    let parted = stage.eased(80, 850);
    theatre(&mut stage.canvas, &set, parted);
    stage.canvas.vignette(0.3);

    let pose = match stage.reveal {
        Some(reveal) => {
            ticket(stage, &set, bill, reveal, top)?;
            Pose::Presenting
        }
        None => {
            tags(stage, &set, bill, &delivery, top)?;
            if stage.now.t < delivery.end {
                Pose::Speaking
            } else {
                Pose::Hosting
            }
        }
    };
    let nod = delivery
        .speaking(stage.now.t)
        .is_some_and(|since| since < 90);
    mascot::draw(
        &mut stage.canvas,
        set.host,
        set.size,
        pose,
        stage.now.beat,
        nod,
    );
    if stage.reveal.is_none() {
        top_hat(&mut stage.canvas, &set);
    }

    asked.draw(&mut stage.canvas, &delivery, stage.now.t);
    Some(mascot::heart(set.host, set.size))
}

/// The stage: its back wall, a curtain down each side, the boards.
fn theatre(canvas: &mut Canvas, set: &Set, parted: f64) {
    let [high, low] = scene::BACKSTAGE;
    let deep = f64::from(set.boards_y);
    let [lit, dark] = scene::CURTAINS;
    let half = set.width / 2;
    let drawn = (f64::from(half - set.curtain) * parted).round() as i32;
    let edge = half - drawn;
    let folds: Vec<_> = (0..half)
        .map(|col| {
            let x = col * PX;
            let side = x.min(set.width - x);
            let front = side < edge;
            let pitch = if front { 2.8 } else { 5.0 } * f64::from(set.size);
            let offset = if front { edge - side } else { x };
            let angle = std::f64::consts::TAU * f64::from(offset) / pitch;
            let sheen = 0.5f64.mul_add(angle.cos(), 0.5);
            if front {
                (dark.shaded(0.45).mix(lit.lit(scene::BOW, 0.5), sheen), true)
            } else {
                (high.mix(low, sheen * 0.64), false)
            }
        })
        .collect();
    canvas.backdrop(0, set.boards_y, |col, y| {
        let (velvet, front) = folds[col as usize];
        let down = y / deep;
        let offset = f64::from(col * PX - set.host.x).abs();
        let cone = (1.0 - offset / (y + 6.0)).max(0.0).powi(2);
        if front {
            velvet.shaded(0.32 * down)
        } else {
            velvet.lit(scene::LAMP, 0.28 * down * cone)
        }
    });
    let [top, under] = scene::BOARDS;
    canvas.fill(
        (0, set.boards_y),
        (set.width, set.boards_y + set.grown),
        top,
    );
    canvas.fill(
        (0, set.boards_y + set.grown),
        (set.width, set.height),
        under,
    );
}

/// The host's top hat, on the head the mascot was drawn with.
fn top_hat(canvas: &mut Canvas, set: &Set) {
    let size = set.size;
    let ((left, top), (right, _)) = mascot::body(set.host, size);
    let middle = i32::midpoint(left, right);
    let crown = 4 * size;
    canvas.fill(
        (middle - crown - size, top - size),
        (middle + crown + size, top),
        scene::TOP_HAT,
    );
    canvas.fill(
        (middle - crown, top - 4 * size),
        (middle + crown, top - size),
        scene::TOP_HAT,
    );
    canvas.fill(
        (middle - crown, top - 2 * size),
        (middle + crown, top - size),
        scene::BOW,
    );
}

/// The largest letters that set every one of `texts` within `room` pixels.
fn fitting(texts: &[String], room: i32, sizes: &[Size]) -> Option<Size> {
    sizes.iter().copied().find(|size| {
        texts
            .iter()
            .all(|text| letters::width(text, *size).is_some_and(|wide| wide <= room))
    })
}

/// Cell rows a line of `size` letters takes, tails included.
fn rows_of(size: Size) -> i32 {
    (size.cap() + size.tail() + PX - 1) / PX
}

/// One run of dark text on the ticket's paper, `alpha` of the way in from
/// the paper: at `1.0` its own colour, at `0.0` lost in the paper.
fn inked(words: &str, paint: Paint, alpha: f64) -> Line<'static> {
    Line::from(Span::styled(
        words.to_owned(),
        Style::new()
            .fg(scene::TICKET.mix(paint, alpha).color())
            .bg(scene::TICKET.color())
            .bold(),
    ))
}

/// The three price tags on their posts, dropping in one after another once
/// the question is asked. `None` when the stage is too small for them.
fn tags(stage: &mut Stage, set: &Set, bill: &Bill, delivery: &Delivery, top: i32) -> Option<()> {
    let gap = PX * (set.grown + 1);
    let wide = ((set.right - set.left - 2 * gap) / 3) / PX * PX;
    let amounts = bill.amounts.map(amount_text);
    let letters = fitting(
        &amounts,
        wide - 2 * PX,
        &[Size::Display, Size::Small, Size::Tight],
    );
    let widest = amounts
        .iter()
        .map(|amount| props::cells(&inked(amount, scene::TICKET_INK, 1.0)))
        .max()
        .unwrap_or(0);
    if letters.is_none() && widest > wide / PX - 2 {
        return None;
    }
    // A row for its stripe, one for its key, its amount, and a row to spare.
    let rows = 3 + letters.map_or(1, rows_of);
    let floor = set.boards_y / PX;
    if top + rows > floor {
        return None;
    }
    let row = top + (floor - top - rows) / 3;
    for (nth, amount) in (0..).zip(&amounts) {
        let start = delivery.end + 60 + u64::try_from(nth).unwrap_or(0) * TAG_EVERY_MS;
        let landed = stage.eased(start, TAG_MS);
        if landed <= 0.0 {
            continue;
        }
        let canvas = &mut stage.canvas;
        let x0 = set.left + nth * (wide + gap);
        let rise = ((1.0 - landed) * f64::from((floor - row) * PX)).round() as i32;
        let (y0, y1) = (row * PX + rise, (row + rows) * PX + rise);
        let post = i32::midpoint(x0, x0 + wide);
        canvas.veil(
            (post - set.grown, y1),
            (post + set.grown, set.boards_y),
            scene::LAMP_STEM,
            landed,
        );
        canvas.veil((x0, y0), (x0 + wide, y1), scene::TICKET, landed);
        let stripe = stripe(usize::try_from(nth).unwrap_or(0));
        canvas.veil(
            (x0, y0),
            (x0 + wide, y0 + set.grown),
            stripe.shaded(0.25),
            landed,
        );
        if landed < 1.0 {
            continue;
        }
        let cols = (x0 / PX, (x0 + wide) / PX);
        let key = (nth + 1).to_string();
        props::centred(canvas, cols, row + 1, inked(&key, stripe.shaded(0.55), 1.0));
        match letters {
            Some(size) => {
                let across = letters::width(amount, size).unwrap_or(0);
                let ink = Ink {
                    paint: scene::TICKET_INK,
                    alpha: 1.0,
                    shadow: false,
                };
                let at = (x0 + (wide - across) / 2, (row + 2) * PX);
                letters::draw(canvas, at, amount, size, ink);
            }
            None => props::centred(canvas, cols, row + 2, inked(amount, scene::TICKET_INK, 1.0)),
        }
    }
    Some(())
}

/// The ticket the answer brings down: the amount picked, the cost counting
/// up, what the host says to the answer, and the card's small lines. Without
/// a guess the sentence lands above the count; with one, under it.
fn ticket(stage: &mut Stage, set: &Set, bill: &Bill, reveal: Reveal, top: i32) -> Option<()> {
    let hide = stage.hide_folders;
    let left = 2 * set.size;
    let right = set.width - left;
    let room = right - left - 2 * PX;
    let cols = (left / PX, right / PX);
    let total = total_text(bill.cents);
    let small: Vec<_> = bill.small.iter().map(|s| words_of(s, hide)).collect();
    let picked = reveal.picked;
    let answer_said = bill.said(picked);
    let answer = words_of(answer_said, hide);
    let answer_landing = bill.answer_landing(picked, hide);
    let count_from = bill.count_from(picked, hide);
    // The host bends under it, and holds it that much lower.
    let lip = set.boards_y - 5 * set.size + 1 + mascot::bend(set.size);
    let first = (top - 1) * PX - i32::from(set.size > 2);
    let down = stage::eased(reveal.t, 0, Bill::TICKET_MS);
    let edge = lip - (f64::from(lip - first) * down).round() as i32;
    let canvas = &mut stage.canvas;
    canvas.veil(
        (left + PX, edge + 1),
        (right + PX, lip + 1),
        scene::SHADOW,
        0.76,
    );
    for x in left..right {
        let fold = f64::from((x - left).min(right - x)) / f64::from(7 * set.size);
        let colour = scene::TICKET.mix(scene::TICKET_EDGE, (1.0 - fold).max(0.0).powi(2));
        let notch = (x / PX) % 2;
        canvas.fill((x, edge + notch), (x + 1, lip - notch), colour);
    }
    if down < 1.0 {
        canvas.fill(
            (left - PX, edge),
            (right + PX, edge + 2),
            scene::TICKET_EDGE,
        );
        canvas.fill((left, edge), (right, edge + 1), scene::CREAM);
        return Some(());
    }
    // The count owns the big type. When there is a price note, the reply
    // shares its scale rather than shrinking the bill to fit two headlines.
    let foot = (lip - 1) / PX - i32::try_from(small.len()).ok()?;
    let start = first + 1;
    let available = foot * PX - start;
    let reply = [Size::Small, Size::Tight].into_iter().find(|size| {
        set.size >= 3
            && available >= 22
            && props::lettered(&answer, *size).is_some_and(|w| w <= room)
    });
    let answer_h = reply.map_or(PX, |size| size.cap() + size.tail() - 1);
    // Two lines in letters touch the ticket's edge and each other without it.
    let air = if reply.is_some() { PX } else { 0 };
    let size = Size::ALL.into_iter().find(|size| {
        letters::width(&total, *size).is_some_and(|wide| wide <= room)
            && size.cap() + size.scale() + air <= available.saturating_sub(answer_h)
    })?;
    // Air over the first line, between the two, then under the second.
    let total_h = size.cap() + size.scale();
    let spare = available.saturating_sub(answer_h + total_h).max(0);
    let over = (spare + 2) / 3;
    let between = (spare - over + 1) / 2;
    // Normal text stands on whole rows of cells: a pixel row up when it would
    // land between two of them, else down.
    let whole = |y: i32, highest: i32| match (reply, y % PX) {
        (None, 1) if y > highest => y - 1,
        (None, 1) => y + 1,
        _ => y,
    };
    let (answer_y, total_y) = if picked.is_none() {
        let answer_y = whole(start + over, start);
        (answer_y, start + over + answer_h + between)
    } else {
        let total_y = start + over;
        let under = total_y + total_h;
        (whole(under + between, under), total_y)
    };
    if let Some(pick) = picked
        && let Some(dollars) = bill.amounts.get(pick)
    {
        let label = inked(&tag_text(pick, *dollars), stripe(pick).shaded(0.55), 1.0);
        let x = cols.0 + 2;
        let y = (lip + PX - 1) / PX + 1;
        let end = x + props::cells(&label) + 1;
        let hem = (y + 1) * PX;
        canvas.fill(((x - 1) * PX, lip), (end * PX, hem), scene::TICKET);
        canvas.fill(((x - 1) * PX, hem), (end * PX, hem + 1), stripe(pick));
        canvas.label(x, y, label);
    }
    let shown = total_text(counted(bill.cents, reveal.t.saturating_sub(count_from)));
    let across = letters::width(&shown, size)?;
    let ink = Ink {
        paint: scene::TOTAL_INK,
        alpha: 1.0,
        shadow: false,
    };
    letters::draw(
        canvas,
        ((set.width - across) / 2, total_y),
        &shown,
        size,
        ink,
    );
    answer_on_ticket(
        canvas,
        set,
        reply,
        answer_y,
        &answer,
        &answer_landing,
        reveal.t,
    )?;
    if let Some(since) = reveal.t.checked_sub(bill.small_start(picked, hide))
        && let Some(alpha) = speech::strength(canvas, since)
    {
        for (nth, line) in (0..).zip(&small) {
            props::centred(
                canvas,
                cols,
                foot + nth,
                inked(line, scene::TICKET_NOTE, alpha),
            );
        }
    }
    Some(())
}

/// The host's answer on the ticket, each word landing in the card's rhythm
/// from the moment the total stands: in `reply`'s letters centred on the
/// ticket, or in normal text between the ticket's rims. `answer` is its words
/// joined by their gaps, and `landing` is when each one lands.
fn answer_on_ticket(
    canvas: &mut Canvas,
    set: &Set,
    reply: Option<Size>,
    text_y: i32,
    answer: &str,
    landing: &Delivery,
    t: u64,
) -> Option<()> {
    let starts = landing.starts.first();
    let since = |nth: usize| -> Option<u64> {
        let at = starts?.get(nth)?;
        t.checked_sub(*at)
    };
    match reply {
        Some(size) => {
            let across = props::lettered(answer, size)?;
            let mut x = (set.width - across) / 2;
            let mut nth = 0;
            for part in answer.split(' ') {
                let width = props::lettered(part, size)?;
                if !part.is_empty() {
                    if let Some(since) = since(nth) {
                        speech::land(
                            canvas,
                            since,
                            (x, text_y),
                            &[(part.to_owned(), scene::TICKET_INK)],
                            Some(size),
                            false,
                        );
                    }
                    nth += 1;
                }
                x += width + size.space();
            }
        }
        None => {
            let across = props::cells(&inked(answer, scene::TICKET_INK, 1.0));
            let (left, right) = (2 * set.size, set.width - 2 * set.size);
            let cols = (left / PX, right / PX);
            let row = text_y / PX;
            let mut col = cols.0 + (cols.1 - cols.0 - across).max(0) / 2;
            let mut nth = 0;
            for part in answer.split(' ') {
                let cells = props::cells(&props::text(part, scene::TICKET_INK));
                if !part.is_empty() {
                    if let Some(since) = since(nth) {
                        speech::land(
                            canvas,
                            since,
                            (col * PX, row * PX),
                            &[(part.to_owned(), scene::TICKET_INK)],
                            None,
                            false,
                        );
                    }
                    nth += 1;
                }
                col += cells + 1;
            }
        }
    }
    Some(())
}
