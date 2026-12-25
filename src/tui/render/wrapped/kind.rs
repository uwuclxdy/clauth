//! Card 8 (your type): Clawd, a dealer in a visor under a hanging lamp, deals a
//! card across the green table. It lands face down and turns over to a
//! gold-framed `CLAUDE.md` card: the type's own picture with Clawd in it, its
//! name in large letters, then its traits and each of its facts on a row of
//! their own, in normal text on a plain panel. A year too quiet to tell keeps
//! its card face down, a `?` on its back.

use std::f64::consts::PI;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::super::theme::{Paint, scene};
use super::super::super::wrapped::{Card, Delivery, Persona, Sentence};
use super::canvas::{Canvas, PX};
use super::letters::{self, Ink, Size};
use super::mascot::{self, Pose, Side};
use super::pen::Spot;
use super::size::scatter;
use super::speech::{self, Align, Room, Speech};
use super::stage::Stage;

/// When the card leaves Clawd's hand, and how long it flies to its place.
const DEAL_AT_MS: u64 = 650;
const DEAL_MS: u64 = 820;
const ON_FELT_MS: u64 = 380;
/// How long the card takes to turn over.
const FLIP_MS: u64 = 420;
/// Of the time the turned card's face has to come in, the share its name takes
/// before the first note shows.
const NAME_SHARE: f64 = 0.3;

/// What the card face's tab reads.
const TAB: &str = "CLAUDE.md";

/// Pixel columns as long on screen as one pixel row: what keeps a round thing
/// round.
const ACROSS: f64 = 2.2;

/// The picture on a type's card face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picture {
    /// A night skyline, a crescent moon, Clawd typing by a glowing screen.
    Night,
    /// The sun rising over hills, Clawd waving at it beside a ringing alarm.
    Dawn,
    /// A running track, Clawd in a bib racing toward a chequered finish.
    Race,
    /// Sea, sand and a striped umbrella, Clawd winking on a towel.
    Beach,
    /// A cabinet of coloured gems, Clawd holding one more up.
    Gems,
    /// A great heart, Clawd glad beside it.
    Heart,
    /// Speed streaks, a lightning bolt and a stopwatch, Clawd zooming.
    Speed,
    /// A cafe counter, its stools and a calendar full of ticks, Clawd at it.
    Cafe,
}

impl Picture {
    /// The picture for the type the story hands over; keyed on the persona
    /// itself so renaming the name the card shows keeps its picture.
    fn of(persona: Persona) -> Self {
        match persona {
            Persona::NightShift => Self::Night,
            Persona::EarlyBird => Self::Dawn,
            Persona::Marathoner => Self::Race,
            Persona::Weekender => Self::Beach,
            Persona::Collector => Self::Gems,
            Persona::Loyalist => Self::Heart,
            Persona::Speedrunner => Self::Speed,
            Persona::Regular => Self::Cafe,
        }
    }

    fn draw(self, canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
        match self {
            Self::Night => night(canvas, art, unit, beat),
            Self::Dawn => dawn(canvas, art, unit, beat),
            Self::Race => race(canvas, art, unit, beat),
            Self::Beach => beach(canvas, art, unit, beat),
            Self::Gems => gems(canvas, art, unit, beat),
            Self::Heart => heart(canvas, art, unit, beat),
            Self::Speed => speed(canvas, art, unit, beat),
            Self::Cafe => cafe(canvas, art, unit, beat),
        }
    }
}

/// A box of the picture, in pixels: from its top left up to, not including,
/// its bottom right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Corners {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Corners {
    fn width(self) -> i32 {
        self.x1 - self.x0
    }

    fn height(self) -> i32 {
        self.y1 - self.y0
    }

    /// The pixel `fx` of the way across and `fy` of the way down.
    fn at(self, fx: f64, fy: f64) -> (i32, i32) {
        (
            self.x0 + (f64::from(self.width()) * fx).round() as i32,
            self.y0 + (f64::from(self.height()) * fy).round() as i32,
        )
    }

    /// The box `by` pixels in from every side.
    fn inset(self, by: i32) -> Self {
        Self {
            x0: self.x0 + by,
            y0: self.y0 + by,
            x1: self.x1 - by,
            y1: self.y1 - by,
        }
    }
}

/// The type's name in large letters, a heading's `#` before it where the line
/// holds one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Name {
    size: Size,
    /// Each line's words: one line, or `THE` over the rest.
    lines: Vec<Vec<&'static str>>,
}

impl Name {
    /// Every way to set `name`, tallest letters first; at each size one line
    /// before two, a heading's `#` before none.
    fn forms(name: &'static str) -> Vec<Self> {
        let words: Vec<&'static str> = name.split_whitespace().collect();
        let mut forms = Vec::new();
        for size in Size::ALL {
            for split in [false, true] {
                for heading in [true, false] {
                    let mut first = Vec::new();
                    if heading {
                        first.push("#");
                    }
                    let lines = match words.split_first() {
                        Some((lead, rest)) if split && !rest.is_empty() => {
                            first.push(*lead);
                            vec![first, rest.to_vec()]
                        }
                        _ => {
                            first.extend(&words);
                            vec![first]
                        }
                    };
                    forms.push(Self { size, lines });
                }
            }
        }
        forms
    }

    /// Pixel columns one line takes; `None` when the letters lack a character.
    fn line_width(&self, words: &[&str]) -> Option<i32> {
        let mut width = 0;
        for word in words {
            width += letters::width(word, self.size)?;
        }
        let gaps = i32::try_from(words.len()).ok()?.saturating_sub(1);
        Some(width + gaps * self.size.space())
    }

    /// Pixel columns the widest line takes.
    fn width(&self) -> Option<i32> {
        self.lines
            .iter()
            .try_fold(0, |widest, words| Some(widest.max(self.line_width(words)?)))
    }

    /// Pixel rows from one line's top to the next one's.
    fn step(&self) -> i32 {
        self.size.cap() + 3 * self.size.scale()
    }

    /// Pixel rows the capitals and their shadows take. A name has no tails.
    fn height(&self) -> i32 {
        let lines = i32::try_from(self.lines.len()).unwrap_or(1);
        lines * self.step() - 2 * self.size.scale()
    }

    /// Draws each line centred on pixel column `middle`, the first one's
    /// capitals' tops on pixel row `top`.
    fn draw(&self, canvas: &mut Canvas, middle: i32, top: i32, alpha: f64) {
        for (words, nth) in self.lines.iter().zip(0..) {
            let Some(width) = self.line_width(words) else {
                continue;
            };
            let mut x = middle - width / 2;
            for word in words {
                let paint = if *word == "#" {
                    scene::CARD_HASH
                } else {
                    scene::GOLD
                };
                let ink = Ink {
                    paint,
                    alpha,
                    shadow: true,
                };
                letters::draw(canvas, (x, top + nth * self.step()), word, self.size, ink);
                x += letters::width(word, self.size).unwrap_or(0) + self.size.space();
            }
        }
    }
}

/// Where everything on a turned card's face stands.
#[derive(Debug)]
struct Face {
    art: Corners,
    /// Pixels to one block of the picture's mascot.
    unit: i32,
    name: Name,
    /// The pixel row the name's first capitals stand from.
    name_y: i32,
    /// The cell the first note starts on.
    notes_at: (i32, i32),
    /// The traits, then each fact, `- ` before each, wrapped to the panel.
    notes: Vec<Line<'static>>,
}

impl Face {
    /// Lays the face out on `card`: the picture takes what the name and the
    /// notes leave, and the name the tallest letters that leave the picture
    /// its least. `None` when not even the smallest letters leave it that.
    fn of(
        card: Corners,
        size: i32,
        name: &'static str,
        (traits, facts): (&Sentence, &[Sentence]),
        hide_folders: bool,
    ) -> Option<Self> {
        let rows = card.height() / PX;
        // Inside the frame, one column of panel each side.
        let text_cols = card.width() / PX - 4;
        let notes = notes(traits, facts, hide_folders, u16::try_from(text_cols).ok()?);
        let note_rows = i32::try_from(notes.len()).ok()?;
        let least = 2 * size + 1;
        for name in Name::forms(name) {
            if name.width().is_none_or(|width| width > text_cols * PX) {
                continue;
            }
            let name_rows = (name.height() + PX - 1) / PX;
            for gap in [1, 0] {
                // The frame's two rows, a gap under the picture, under the
                // name and under the notes.
                let art_rows = rows - (2 + 3 * gap + name_rows + note_rows);
                if art_rows < least {
                    continue;
                }
                let art = Corners {
                    x0: card.x0 + 2 * PX,
                    y0: card.y0 + PX,
                    x1: card.x1 - 2 * PX,
                    y1: card.y0 + PX + art_rows * PX,
                };
                let name_row = art.y1 / PX + gap;
                return Some(Self {
                    art,
                    unit: (art.height() / 9).clamp(1, size.max(1)),
                    name_y: name_row * PX + (name_rows * PX - name.height()) / 2,
                    notes_at: (card.x0 / PX + 2, name_row + name_rows + gap),
                    name,
                    notes,
                });
            }
        }
        None
    }
}

/// The traits, then each fact, each on rows of its own with `- ` before it,
/// wrapped by whole words to `cols` cells (a word wider than the panel is cut
/// across rows).
fn notes(
    traits: &Sentence,
    facts: &[Sentence],
    hide_folders: bool,
    cols: u16,
) -> Vec<Line<'static>> {
    let lead = Style::new().fg(scene::CARD_HASH.color()).bold();
    let mut rows = Vec::new();
    for sentence in std::iter::once(traits).chain(facts) {
        let lines = speech::plain(
            std::slice::from_ref(sentence),
            hide_folders,
            cols.saturating_sub(2),
        );
        for (line, nth) in lines.into_iter().zip(0..) {
            let mark = if nth == 0 { "- " } else { "  " };
            let mut spans = vec![Span::styled(mark, lead)];
            spans.extend(line.spans);
            rows.push(Line::from(spans));
        }
    }
    rows
}

/// Where the scene's parts stand, in pixels.
#[derive(Debug)]
struct Set {
    size: i32,
    /// The table's back edge.
    floor_y: i32,
    mascot: Spot,
    /// The lamp shade's rim, under Clawd; `None` where the sentence leaves it
    /// no room.
    lamp: Option<(i32, i32)>,
    /// Where the card rests once dealt.
    card: Corners,
    /// `None` on a card that stays face down.
    face: Option<Face>,
}

impl Set {
    fn of(
        stage: &Stage,
        speech: &Speech,
        verdict: Option<(&'static str, (&Sentence, &[Sentence]))>,
    ) -> Option<Self> {
        let size = stage.size;
        let width = stage.cols * PX;
        let floor_y = floor_y(stage);
        let gap = i32::from(size >= 3);
        // A word falls `speech::DROP` pixels below its placed row as it lands.
        let top_row = (speech.bottom_y() + speech::DROP + PX - 1) / PX;
        let bottom_row = stage.rows - gap;
        let card_rows = bottom_row - top_row;
        // From Clawd's middle to its far side, and to the tip of the arm it
        // holds out.
        let behind = (17 * size + 1) / 2;
        let reach = (101 * size + 9) / 10;
        let room = width - PX - behind - reach;
        let card_width = ((card_rows * 3).max(60) * PX).min(room) / PX * PX;
        if card_rows < 6 || card_width < (len(TAB) + 8) * PX {
            return None;
        }
        let left = ((room - card_width) / 2).max(0);
        let odd = i32::from(matches!(size % 4, 2 | 3));
        let mascot = Spot {
            x: (left + behind) / PX * PX + odd,
            y: floor_y + PX,
        };
        let x0 = (mascot.x + reach + PX - 1) / PX * PX;
        let card = Corners {
            x0,
            y0: top_row * PX,
            x1: x0 + card_width,
            y1: bottom_row * PX,
        };
        let rim = mascot.y - 9 * size;
        let face = match verdict {
            Some((name, said)) => Some(Face::of(card, size, name, said, stage.hide_folders)?),
            None => None,
        };
        Some(Self {
            size,
            floor_y,
            mascot,
            lamp: (rim - 3 * size > speech.bottom_y() + speech::DROP).then_some((mascot.x, rim)),
            card,
            face,
        })
    }
}

/// The table's back edge, in pixels; Clawd stands a pixel row under it.
fn floor_y(stage: &Stage) -> i32 {
    (stage.rows - (stage.rows / 8).max(3)) * PX
}

fn len(text: &str) -> i32 {
    i32::try_from(text.len()).unwrap_or(i32::MAX)
}

/// When the deal's parts happen, in ms into the card's animation.
#[derive(Debug, Clone, Copy)]
struct Deal {
    /// The card starts to turn over: once Clawd has said its words.
    flip_at: u64,
    /// The face shows whole, its name and notes still to come in.
    face_at: u64,
    end: u64,
}

impl Deal {
    fn of(said: u64, end: u64) -> Self {
        let flip_at = said
            .max(DEAL_AT_MS + DEAL_MS + ON_FELT_MS)
            .min(end.saturating_sub(FLIP_MS));
        Self {
            flip_at,
            face_at: flip_at.saturating_add(FLIP_MS).min(end),
            end,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Facing {
    Down,
    Up,
}

/// The card as it shows at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    at: Corners,
    facing: Facing,
    /// Whether the face shows its picture and words: turned all the way.
    whole: bool,
}

/// Where the card is at the stage's moment: in Clawd's hand, flying to its
/// place as it grows, face down there, turning over, or face up.
fn shown(stage: &Stage, set: &Set, deal: Deal) -> Shown {
    let card = set.card;
    let flight = (stage.now.t.saturating_sub(DEAL_AT_MS) as f64 / DEAL_MS as f64).min(1.0);
    let thrown = (-0.5f64).mul_add((flight * PI).cos(), 0.5);
    if thrown < 1.0 {
        let unit = f64::from(set.size);
        let hand = (
            9.0f64.mul_add(unit, f64::from(set.mascot.x)),
            (-3.0f64).mul_add(unit, f64::from(set.mascot.y)),
        );
        let middle = (
            f64::from(i32::midpoint(card.x0, card.x1)),
            f64::from(i32::midpoint(card.y0, card.y1)),
        );
        let swing = 2.0f64.mul_add(thrown, -1.0);
        let lift = (-swing).mul_add(swing, 1.0) * f64::from(card.height()) / 6.0;
        let x = (middle.0 - hand.0).mul_add(thrown, hand.0);
        let y = (middle.1 - hand.1).mul_add(thrown, hand.1) - lift;
        let headroom = f64::from(card.y0);
        let grown = 0.86f64.mul_add(thrown, 0.14);
        let spin = (flight * std::f64::consts::TAU).cos().abs().max(0.04);
        let half = (
            f64::from(card.width()) * grown * spin / 2.0,
            f64::from(card.height()) * grown / 2.0,
        );
        return Shown {
            at: Corners {
                x0: (x - half.0).round() as i32,
                y0: (y - half.1).max(headroom).round() as i32,
                x1: (x + half.0).round() as i32,
                y1: (y + half.1).round() as i32,
            },
            facing: Facing::Down,
            whole: false,
        };
    }
    let t = stage.now.t;
    if set.face.is_none() || t < deal.flip_at {
        return Shown {
            at: card,
            facing: Facing::Down,
            whole: false,
        };
    }
    let turned = ((t - deal.flip_at) as f64 / FLIP_MS as f64).min(1.0);
    if turned >= 1.0 {
        return Shown {
            at: card,
            facing: Facing::Up,
            whole: true,
        };
    }
    let half = (f64::from(card.width()) * (PI * turned).cos().abs() / 2.0).round() as i32;
    let middle = i32::midpoint(card.x0, card.x1);
    Shown {
        at: Corners {
            x0: middle - half,
            x1: middle + half,
            ..card
        },
        facing: if turned < 0.5 {
            Facing::Down
        } else {
            Facing::Up
        },
        whole: false,
    }
}

/// Everything one moment of the scene is drawn from.
#[derive(Debug)]
struct Plan {
    speech: Speech,
    set: Set,
    delivery: Delivery,
    deal: Deal,
    /// `None` on a card that stays face down.
    picture: Option<Picture>,
}

/// Sets the card's sentence and lays the scene out on `stage`; `None` when
/// the stage has no room for all of it.
fn plan(card: &Card, stage: &Stage) -> Option<Plan> {
    let Card::Kind(kind) = card else {
        return None;
    };
    let hide = stage.hide_folders;
    let verdict = kind
        .verdict
        .as_ref()
        .map(|verdict| (Picture::of(verdict.persona), verdict));
    // A face-down card says little: its sentence may take more of the stage.
    let rows = match verdict {
        Some(_) => (stage.rows * 21 / 100).clamp(5, 12),
        // Down to Clawd's raised hand, 7 blocks over its feet, and clear of
        // the drop a landing word falls through.
        None => (stage.rows * 7 / 10)
            .max(5)
            .min((floor_y(stage) + PX - 7 * stage.size - speech::DROP) / PX),
    };
    let room = Room {
        col: 2,
        row: 0,
        cols: (stage.cols - 4).max(10),
        rows: rows.min(stage.rows),
    };
    let speech = Speech::fit(&kind.lines, hide, room, Align::Left)?;
    let said = verdict.map(|(_, verdict)| {
        (
            verdict.persona.name(),
            (&verdict.traits, verdict.facts.as_slice()),
        )
    });
    let set = Set::of(stage, &speech, said)?;
    let delivery = Delivery::of(&kind.lines, hide);
    let deal = Deal::of(delivery.end, card.motion_ms(hide));
    Some(Plan {
        speech,
        set,
        delivery,
        deal,
        picture: verdict.map(|(picture, _)| picture),
    })
}

pub(super) fn draw(card: &Card, stage: &mut Stage) -> Option<(i32, i32)> {
    let Plan {
        speech,
        set,
        delivery,
        deal,
        picture,
    } = plan(card, stage)?;

    parlor(&mut stage.canvas, &set);
    lamp(&mut stage.canvas, &set, &speech);
    dealer(stage, &set, &delivery, picture.is_some());
    lights(&mut stage.canvas, &set);
    stage.canvas.vignette(0.3);

    let shown = shown(stage, &set, deal);
    match (shown.facing, set.face, picture) {
        (Facing::Up, Some(face), Some(picture)) if shown.whole => {
            turned(stage, (set.card, set.size), face, picture, deal);
        }
        (Facing::Up, ..) => blank(&mut stage.canvas, shown.at),
        (Facing::Down, ..) => back(&mut stage.canvas, shown.at, set.size),
    }
    speech.draw(&mut stage.canvas, &delivery, stage.now.t);

    Some(mascot::heart(set.mascot, set.size))
}

/// The dealer's room down to the table's back edge, the rail, and the green
/// felt toward the front.
fn parlor(canvas: &mut Canvas, set: &Set) {
    let height = canvas.height();
    let [lit, dark] = scene::PARLOR;
    let wall = f64::from(set.floor_y.max(1));
    canvas.backdrop(0, set.floor_y, |_, y| {
        dark.mix(lit, (y / wall).clamp(0.0, 1.0))
    });
    let width = canvas.width();
    canvas.fill(
        (0, set.floor_y),
        (width, set.floor_y + PX),
        scene::FELT_RAIL,
    );
    let [near, far] = scene::FELT;
    let top = set.floor_y + PX;
    let deep = f64::from((height - top).max(1));
    canvas.backdrop(top, height, |_, y| {
        far.mix(near, ((y - f64::from(top)) / deep).clamp(0.0, 1.0))
    });
}

/// The green shade over Clawd, on a cord from under the sentence.
fn lamp(canvas: &mut Canvas, set: &Set, speech: &Speech) {
    let Some((x, rim)) = set.lamp else {
        return;
    };
    let size = set.size;
    // Its light falls to the table in a widening cone, a whole cell at a time
    // so the wall's empty cells stay spaces.
    if canvas.shades() {
        let first = rim / PX + 1;
        let last = set.floor_y / PX;
        let depth = f64::from((last - first).max(1));
        for row in first..last {
            let down = f64::from(row - first) / depth;
            let half = down.mul_add(f64::from(10 * size), f64::from(6 * size));
            for col in 0..canvas.width() / PX {
                let off = f64::from((col * PX + 1 - x).abs()) / half;
                if off < 1.0 {
                    let strength = (1.0 - off) * 0.5f64.mul_add(-down, 1.0) * 0.3;
                    let (cx, cy) = (col * PX, row * PX);
                    canvas.veil((cx, cy), (cx + PX, cy + PX), scene::LAMPLIGHT, strength);
                }
            }
        }
    }
    let top = rim - 2 * size;
    canvas.fill(
        (x, speech.bottom_y() + speech::DROP),
        (x + 1, top),
        scene::LAMP_STEM,
    );
    super::props::pendant(canvas, (x, rim), size, top, scene::SHADE);
}

/// The lamp's light on Clawd and on the felt in front of it.
fn lights(canvas: &mut Canvas, set: &Set) {
    let Some((x, rim)) = set.lamp else {
        return;
    };
    let size = f64::from(set.size);
    let x = f64::from(x);
    canvas.glow(
        (x, 3.0f64.mul_add(size, f64::from(rim))),
        7.0 * size,
        scene::LAMPLIGHT,
        0.14,
    );
    canvas.glow(
        (x, f64::from(set.floor_y + PX)),
        10.0 * size,
        scene::LAMPLIGHT,
        0.24,
    );
}

/// Clawd in its visor at the table, a deck before it: holding the
/// card out as it deals, or telling a quiet year to come back.
fn dealer(stage: &mut Stage, set: &Set, delivery: &Delivery, judged: bool) {
    let (t, beat) = (stage.now.t, stage.now.beat);
    let speaking = delivery.speaking(t);
    let nod = speaking.is_some_and(|since| since < 90);
    let pose = if judged && !(DEAL_AT_MS..DEAL_AT_MS + DEAL_MS / 2).contains(&t) {
        Pose::Hosting
    } else {
        Pose::Speaking
    };
    let canvas = &mut stage.canvas;
    mascot::draw(canvas, set.mascot, set.size, pose, beat, nod);
    visor(canvas, set.mascot, set.size, nod);
    deck(canvas, set);
    // Once the card is dealt Clawd falls quiet; on a quiet year its last words
    // stay with it.
    let open = match speaking {
        Some(since) => 0.45f64.mul_add((since as f64 / 110.0).min(1.0), 0.55),
        None if judged || t < delivery.end => 0.0,
        None => 1.0,
    };
    if set.size >= 3 {
        mascot::voice(canvas, set.mascot, set.size, Side::Left, open);
    }
}

/// A dealer's green visor over Clawd's brow, clear of its eyes.
fn visor(canvas: &mut Canvas, spot: Spot, size: i32, nod: bool) {
    let ((left, top), (right, _)) = mascot::body(spot, size);
    let top = top + i32::from(nod);
    canvas.fill(
        (left + size / 2, top - size),
        (right - size / 2, top),
        scene::VISOR.shaded(0.3),
    );
    canvas.fill(
        (left - size, top - size / 3),
        (right + size, top + (size / 2).max(1)),
        scene::VISOR,
    );
}

/// The deck on the felt in front of Clawd's left hand.
fn deck(canvas: &mut Canvas, set: &Set) {
    let size = set.size;
    let ((left, _), _) = mascot::body(set.mascot, size);
    let base = set.mascot.y + 2 * size;
    let thick = (size * 2 / 3).max(2);
    for layer in 0..3 {
        let y = base - (layer + 1) * thick;
        let x = left - size + layer;
        canvas.fill((x, y), (x + 6 * size, y + thick), scene::CARD_BACK[1]);
        canvas.fill((x, y), (x + 6 * size, y + 1), scene::CARD_GOLD[1]);
    }
}

/// Fills the frame between `outer` and `inner` in gold, lit along its top and
/// shaded along its foot where the terminal has the colours. Each edge is one
/// colour across its thickness, so a frame on whole cells is spaces.
fn frame(canvas: &mut Canvas, outer: Corners, inner: Corners) {
    let [lit, gold, shaded] = scene::CARD_GOLD;
    for x in outer.x0..outer.x1 {
        let u = f64::from((x - outer.x0) / PX * PX) / f64::from(outer.width().max(1));
        let shine = |centre: f64| {
            let light = (u - centre).abs().mul_add(-3.0, 1.0).max(0.0);
            if canvas.shades() {
                gold.mix(shaded, (1.0 - light) * 0.32)
                    .mix(lit, light)
                    .lit(scene::WHITE, light.powi(5) * 0.82)
            } else {
                gold
            }
        };
        let (top, foot) = (shine(0.68), shine(0.26));
        canvas.fill((x, outer.y0), (x + 1, inner.y0), top);
        canvas.fill((x, inner.y1), (x + 1, outer.y1), foot);
    }
    canvas.fill((outer.x0, inner.y0), (inner.x0, inner.y1), gold);
    canvas.fill((inner.x1, inner.y0), (outer.x1, inner.y1), gold);
}

/// How thick the frame of a card as big as `at` is.
fn rim_of(at: Corners) -> i32 {
    if at.width() >= 4 * PX && at.height() >= 4 * PX {
        PX
    } else {
        1
    }
}

/// The card's back at `at`: gold-framed purple under a lattice, and a `?` on
/// a plate in its middle where it is big enough to hold one.
fn back(canvas: &mut Canvas, at: Corners, size: i32) {
    if at.width() < 2 || at.height() < 2 {
        return;
    }
    let inner = at.inset(rim_of(at));
    frame(canvas, at, inner);
    let [line, fill] = scene::CARD_BACK;
    canvas.fill((inner.x0, inner.y0), (inner.x1, inner.y1), fill);
    let period = (6 * size).max(8);
    for y in inner.y0..inner.y1 {
        for x in inner.x0..inner.x1 {
            let (dx, dy) = (x - inner.x0, 2 * (y - inner.y0));
            if (dx + dy) % period == 0 || (dx - dy).rem_euclid(period) == 0 {
                canvas.blend(x, y, line, 1.0);
            }
        }
    }
    let Some(mark) = [Size::Huge, Size::Display, Size::Small]
        .into_iter()
        .find(|mark| {
            letters::width("?", *mark).is_some_and(|w| 3 * w <= inner.width())
                && mark.cap() + 4 <= inner.height()
        })
    else {
        return;
    };
    let wide = letters::width("?", mark).unwrap_or(0);
    let (mx, my) = (
        i32::midpoint(inner.x0, inner.x1),
        i32::midpoint(inner.y0, inner.y1),
    );
    let pad = ((inner.height() - mark.cap()) / 4).clamp(1, (mark.cap() / 2).max(1));
    canvas.fill(
        (mx - wide / 2 - 2 * pad, my - mark.cap() / 2 - pad),
        (mx + wide / 2 + 2 * pad + 1, my + mark.cap() / 2 + pad + 1),
        scene::CARD_FACE,
    );
    let ink = Ink {
        paint: scene::GOLD,
        alpha: 1.0,
        shadow: true,
    };
    letters::draw(canvas, (mx - wide / 2, my - mark.cap() / 2), "?", mark, ink);
}

/// The face mid-turn: its frame and bare panel, too narrow yet for anything
/// on it.
fn blank(canvas: &mut Canvas, at: Corners) {
    if at.width() < 2 || at.height() < 2 {
        return;
    }
    let inner = at.inset(rim_of(at));
    frame(canvas, at, inner);
    canvas.fill((inner.x0, inner.y0), (inner.x1, inner.y1), scene::CARD_FACE);
}

/// The face turned all the way: its picture, tab, pin and name, then its
/// notes one after another.
fn turned(
    stage: &mut Stage,
    (card, size): (Corners, i32),
    face: Face,
    picture: Picture,
    deal: Deal,
) {
    let (t, beat) = (stage.now.t, stage.now.beat);
    let canvas = &mut stage.canvas;
    let art = face.art;
    let inner = card.inset(PX);
    canvas.fill((inner.x0, inner.y0), (inner.x1, inner.y1), scene::CARD_FACE);
    // The picture is drawn on a canvas of its own size: nothing it draws can
    // spill onto the panel or past the card.
    let (cols, rows) = (art.width() / PX, art.height() / PX);
    let mut own = Canvas::new(
        u16::try_from(cols).unwrap_or(0),
        u16::try_from(rows).unwrap_or(0),
    );
    let bounds = Corners {
        x0: 0,
        y0: 0,
        x1: art.width(),
        y1: art.height(),
    };
    picture.draw(&mut own, bounds, face.unit, beat);
    canvas.paste(&own, (art.x0, art.y0));
    frame(canvas, card, inner);
    let line = scene::CARD_GOLD[2];
    canvas.fill((art.x0 - 1, art.y0), (art.x0, art.y1 + 1), line);
    canvas.fill((art.x1, art.y0), (art.x1 + 1, art.y1 + 1), line);
    canvas.fill((art.x0 - 1, art.y1), (art.x1 + 1, art.y1 + 1), line);
    tab(canvas, card, size);

    let length = deal.end.saturating_sub(deal.face_at);
    let came = if t >= deal.end {
        1.0
    } else {
        let name_ms = (length as f64 * NAME_SHARE).max(1.0);
        (t.saturating_sub(deal.face_at) as f64 / name_ms).min(1.0)
    };
    let alpha = if canvas.shades() {
        0.7f64.mul_add(came, 0.3)
    } else {
        1.0
    };
    face.name
        .draw(canvas, i32::midpoint(card.x0, card.x1), face.name_y, alpha);
    let notes = face.notes.len().max(1) as f64;
    for (line, nth) in face.notes.into_iter().zip(0..) {
        let share = (1.0 - NAME_SHARE).mul_add(f64::from(nth) / notes, NAME_SHARE);
        let shows_at = deal.face_at + (length as f64 * share) as u64;
        if t >= shows_at.min(deal.end) {
            canvas.label(face.notes_at.0, face.notes_at.1 + nth, line);
        }
    }
}

/// The `CLAUDE.md` tab on the card's top edge, and a pin through its corner.
fn tab(canvas: &mut Canvas, card: Corners, size: i32) {
    let (col, row) = (card.x0 / PX + 2, card.y0 / PX);
    canvas.fill(
        ((col - 1) * PX, row * PX),
        ((col + len(TAB) + 1) * PX, (row + 1) * PX),
        scene::CARD_TAB,
    );
    let label = Span::styled(TAB, Style::new().fg(scene::CREAM.color()).bold());
    canvas.label(col, row, Line::from(label));
    // The pin stays on the frame's corner cell, clear of the tab's edge.
    if size >= 3 {
        let (x, y) = (card.x0, card.y0 - 1);
        canvas.fill((x, y), (x + PX, y + 2), scene::PIN);
        canvas.blend(x, y, scene::WHITE, 0.6);
    }
}

// The pictures.

/// The colour a sky from `top` to `bottom` over `art` has at pixel row `y`:
/// one to a cell, so an empty sky is spaces.
fn sky_at(art: Corners, [top, bottom]: [Paint; 2], y: i32) -> Paint {
    let middle = y.div_euclid(PX) * PX + 1;
    let down = f64::from(middle - art.y0) / f64::from(art.height().max(1));
    top.mix(bottom, down.clamp(0.0, 1.0))
}

fn sky(canvas: &mut Canvas, art: Corners, colours: [Paint; 2]) {
    for y in art.y0..art.y1 {
        canvas.fill((art.x0, y), (art.x1, y + 1), sky_at(art, colours, y));
    }
}

/// The first pixel row of the picture's ground, on a cell's top.
fn ground(art: Corners) -> i32 {
    art.y1 - (art.height() / 5).max(PX) / PX * PX
}

/// Fills a round `r` pixel rows from its middle at `(x, y)`, each pixel row in
/// the paint `paint` gives it.
fn round(canvas: &mut Canvas, (x, y): (i32, i32), r: f64, paint: impl Fn(i32) -> Paint) {
    let across = (r * ACROSS).ceil() as i32;
    let down = r.ceil() as i32;
    for dy in -down..=down {
        for dx in -across..=across {
            let (fx, fy) = (f64::from(dx) / ACROSS, f64::from(dy));
            if fx.mul_add(fx, fy * fy) <= r * r {
                canvas.blend(x + dx, y + dy, paint(y + dy), 1.0);
            }
        }
    }
}

/// Stamps a small drawing whose `#`s are blocks `s` pixel rows tall and twice
/// as wide, its top left at `(x, y)`.
fn stamp(canvas: &mut Canvas, (x, y): (i32, i32), rows: &[&str], s: i32, paint: Paint) {
    for (row, dy) in rows.iter().zip(0..) {
        for (_, dx) in row.chars().zip(0..).filter(|(c, _)| *c == '#') {
            let (px, py) = (x + dx * 2 * s, y + dy * s);
            canvas.fill((px, py), (px + 2 * s, py + s), paint);
        }
    }
}

/// A hill whose top is `tall` pixel rows over `floor` at `fx` of the way
/// across, falling away over `half` pixel columns each side.
fn hump(canvas: &mut Canvas, art: Corners, (fx, half, tall): (f64, f64, f64), paint: Paint) {
    let floor = ground(art);
    let (middle, _) = art.at(fx, 0.0);
    let reach = half.ceil() as i32;
    for x in (middle - reach).max(art.x0)..(middle + reach).min(art.x1) {
        let off = f64::from(x - middle) / half.max(1.0);
        let rise = (tall * (-off).mul_add(off, 1.0).max(0.0).sqrt()).round() as i32;
        canvas.fill((x, floor - rise), (x + 1, art.y1), paint);
    }
}

/// A seed for [`scatter`] from a count or a pixel position.
fn index(nth: i32) -> u32 {
    nth.unsigned_abs()
}

fn night(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let (w, h) = (art.width(), art.height());
    let floor = ground(art);
    sky(canvas, art, scene::NIGHT);
    for nth in 0..(w / 12).max(5) {
        let x = art.x0 + (scatter(index(nth * 3 + 101)) * f64::from(w)) as i32;
        let y = art.y0 + (scatter(index(nth * 3 + 102)) * f64::from(h) * 0.45) as i32;
        let glint = if beat == 0 {
            0.9
        } else {
            let phase = scatter(index(nth * 3 + 103)).mul_add(6.0, beat as f64 / 600.0);
            0.3f64.mul_add(phase.sin(), 0.62)
        };
        canvas.blend(x, y, scene::STAR, glint);
    }
    let r = f64::from((h / 5).max(3));
    let moon = art.at(0.86, 0.3);
    round(canvas, moon, r, |_| scene::MOON);
    let carve = (
        moon.0 + (r * 0.9 * ACROSS) as i32,
        moon.1 - (r / 3.0) as i32,
    );
    round(canvas, carve, r, |y| sky_at(art, scene::NIGHT, y));
    // Towers with lit windows.
    let block = (w / 13).max(4);
    let mut x = art.x0;
    let mut nth = 0;
    while x < art.x1 {
        let tall = (scatter(index(nth * 7 + 11)).mul_add(0.3, 0.2) * f64::from(h)) as i32;
        let top = floor - tall;
        let paint = scene::BLDG_NIGHT[usize::from(nth % 2 == 1)];
        canvas.fill((x, top), (x + block - 1, floor), paint);
        for wy in (top + 2..floor - 1).step_by(3) {
            for wx in (x + 1..x + block - 2).step_by(3) {
                if scatter(index(nth * 131 + wx * 7 + wy)) > 0.6 {
                    canvas.blend(wx, wy, scene::LAMP_RIM, 0.9);
                }
            }
        }
        x += block;
        nth += 1;
    }
    canvas.fill((art.x0, floor), (art.x1, art.y1), scene::ROOM_SEAM);
    let spot = Spot {
        x: art.at(0.3, 0.0).0,
        y: floor,
    };
    mascot::draw(canvas, spot, unit, Pose::Typing, beat, false);
    let (_, (right, _)) = mascot::body(spot, unit);
    let screen = right + 2 * unit;
    canvas.fill(
        (screen, floor - 4 * unit),
        (screen + 5 * unit, floor - unit),
        scene::SCREEN_LIGHT,
    );
    canvas.fill(
        (screen - unit, floor - unit),
        (screen + 6 * unit, floor),
        scene::LAPTOP[0],
    );
}

fn dawn(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let (w, h) = (f64::from(art.width()), f64::from(art.height()));
    let floor = ground(art);
    sky(canvas, art, scene::SUNRISE);
    let (sun, _) = art.at(0.68, 0.0);
    let r = h * 0.4;
    for ray in 0..7 {
        let angle = PI * (0.76 * f64::from(ray) / 6.0 + 0.12);
        for step in 0..3 {
            let far = r * 0.2f64.mul_add(f64::from(step), 1.3);
            let x = sun + (angle.cos() * far * ACROSS) as i32;
            let y = floor - (angle.sin() * far) as i32;
            canvas.blend(x, y, scene::SUN, 0.85);
        }
    }
    round(canvas, (sun, floor), r, |_| scene::SUN);
    hump(canvas, art, (0.2, w * 0.32, h * 0.3), scene::HILL_MID);
    hump(canvas, art, (0.78, w * 0.36, h * 0.18), scene::HILL_LIT);
    canvas.fill((art.x0, floor), (art.x1, art.y1), scene::HILL_LIT);
    let spot = Spot {
        x: art.at(0.28, 0.0).0,
        y: floor,
    };
    mascot::draw(canvas, spot, unit, Pose::Speaking, beat, false);
    // A ringing alarm clock beside it.
    let r = f64::from((2 * unit).max(2));
    let clock = (art.at(0.46, 0.0).0, floor - r.ceil() as i32);
    let bell = (r * 0.8 * ACROSS) as i32;
    for side in [-1, 1] {
        round(
            canvas,
            (clock.0 + side * bell, clock.1 - r as i32),
            r * 0.4,
            |_| scene::ALARM,
        );
        let ring = clock.0 + side * (bell + (r * 0.9 * ACROSS) as i32);
        canvas.fill(
            (ring, clock.1 - r as i32),
            (ring + 1, clock.1),
            scene::VOICE,
        );
    }
    round(canvas, clock, r, |_| scene::ALARM);
    round(canvas, clock, r * 0.65, |_| scene::IVORY);
    let hand = (r * 0.5) as i32;
    canvas.fill(
        (clock.0, clock.1 - hand),
        (clock.0 + 1, clock.1 + 1),
        scene::INK,
    );
    canvas.fill(
        (clock.0, clock.1),
        (clock.0 + (r * 0.5 * ACROSS) as i32, clock.1 + 1),
        scene::INK,
    );
}

fn race(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let h = art.height();
    let floor = ground(art);
    sky(canvas, art, scene::RACE_SKY);
    let lanes = floor - (h / 6).max(1);
    canvas.fill(
        (art.x0, lanes - (h / 8).max(1)),
        (art.x1, lanes),
        scene::INFIELD,
    );
    canvas.fill((art.x0, lanes), (art.x1, art.y1), scene::TRACK);
    let track = art.y1 - lanes;
    let rails = if track >= 5 { 3 } else { 2 };
    for nth in 0..rails {
        let y = lanes + (track - 1) * nth / (rails - 1);
        canvas.fill((art.x0, y), (art.x1, y + 1), scene::IVORY);
    }
    // The finish: two poles, a chequered banner between them, a chequered
    // line across the track.
    let (left, _) = art.at(0.74, 0.0);
    let (right, _) = art.at(0.95, 0.0);
    let square = (h / 9).max(1);
    let top = art.y0 + square;
    for pole in [left, right] {
        canvas.fill((pole, top), (pole + unit.max(1), floor), scene::POLE);
    }
    for row in 0..2 {
        for (x, nth) in (left..right).step_by(index(2 * square) as usize).zip(0..) {
            let paint = if (nth + row) % 2 == 0 {
                scene::INK
            } else {
                scene::WHITE
            };
            let y = top + row * square;
            canvas.fill((x, y), ((x + 2 * square).min(right), y + square), paint);
        }
    }
    let line = i32::midpoint(left, right);
    for (y, nth) in (lanes..art.y1).step_by(index(square) as usize).zip(0..) {
        for column in 0..2 {
            let paint = if (nth + column) % 2 == 0 {
                scene::INK
            } else {
                scene::WHITE
            };
            let x = line + column * 2 * square;
            canvas.fill((x, y), (x + 2 * square, y + square), paint);
        }
    }
    let spot = Spot {
        x: art.at(0.42, 0.0).0,
        y: floor,
    };
    mascot::draw(canvas, spot, unit, Pose::Walking, beat, false);
    let ((body_left, body_top), (body_right, body_bottom)) = mascot::body(spot, unit);
    let middle = i32::midpoint(body_left, body_right);
    let bib = (
        (middle - 2 * unit, body_top + 5 * unit / 2),
        (middle + 2 * unit, body_bottom),
    );
    canvas.fill(bib.0, bib.1, scene::IVORY);
    canvas.fill(
        (middle - unit / 2, bib.0.1 + unit / 3),
        (middle + unit / 2 + 1, bib.1.1 - unit / 3),
        scene::INK,
    );
    for puff in 1..4 {
        let x = body_left - puff * 3 * unit;
        canvas.blend(x, floor - puff, scene::CLOUD, 0.7);
    }
}

fn beach(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let h = art.height();
    let floor = ground(art);
    sky(canvas, art, scene::DAY);
    round(
        canvas,
        art.at(0.12, 0.25),
        f64::from((h / 7).max(2)),
        |_| scene::SUN,
    );
    let (cloud_x, cloud_y) = art.at(0.44, 0.18);
    canvas.fill(
        (cloud_x, cloud_y),
        (cloud_x + 8 * unit, cloud_y + unit.max(1)),
        scene::CLOUD,
    );
    canvas.fill(
        (cloud_x + 2 * unit, cloud_y - unit.max(1)),
        (cloud_x + 6 * unit, cloud_y),
        scene::CLOUD,
    );
    let sea = art.y0 + h / 2 / PX * PX;
    let sand = (art.y0 + h * 7 / 10) / PX * PX;
    let sea_box = Corners {
        y0: sea,
        y1: sand,
        ..art
    };
    for y in sea..sand {
        canvas.fill((art.x0, y), (art.x1, y + 1), sky_at(sea_box, scene::SEA, y));
    }
    for (y, row) in (sea + 1..sand).step_by(2).zip(0..) {
        for x in (art.x0 + row * 3..art.x1).step_by(9) {
            canvas.fill((x, y), (x + 3, y + 1), scene::IVORY);
        }
    }
    canvas.fill((art.x0, sand), (art.x1, art.y1), scene::SAND);
    // A striped umbrella.
    let (pole, _) = art.at(0.7, 0.0);
    let canopy = art.y0 + h * 3 / 10;
    canvas.fill((pole, canopy), (pole + 1, floor + 1), scene::WOOD[2]);
    let tall = f64::from((h / 4).max(2));
    let half = tall * ACROSS * 1.6;
    let stripe = (half / 3.0).max(2.0);
    for x in (pole - half as i32)..=(pole + half as i32) {
        let off = f64::from(x - pole) / half;
        let rise = (tall * (-off).mul_add(off, 1.0).max(0.0).sqrt()).round() as i32;
        let paint =
            scene::UMBRELLA[usize::from((f64::from(x - pole) / stripe).floor() as i32 % 2 != 0)];
        canvas.fill((x, canopy - rise), (x + 1, canopy + 1), paint);
    }
    let spot = Spot {
        x: art.at(0.38, 0.0).0,
        y: floor,
    };
    let towel = scene::UMBRELLA[0].mix(scene::SAND, 0.3);
    canvas.fill(
        (spot.x - 10 * unit, floor - unit / 2),
        (spot.x + 10 * unit, floor + unit.max(1)),
        towel,
    );
    mascot::draw(canvas, spot, unit, Pose::Winking, beat, false);
}

/// A cut gem standing on pixel row `base`, `s` pixels to a facet.
fn gem(canvas: &mut Canvas, (x, base): (i32, i32), s: i32, paint: Paint) {
    let s = s.max(1);
    canvas.fill(
        (x - 2 * s, base - 4 * s),
        (x + 2 * s, base - 3 * s),
        paint.mix(scene::WHITE, 0.4),
    );
    for k in 0..3 * s {
        let half = 3 * s - k;
        let y = base - 3 * s + k;
        canvas.fill((x - half, y), (x + half, y + 1), paint);
    }
    canvas.blend(x - s, base - 3 * s, scene::WHITE, 0.8);
}

fn gems(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let floor = ground(art);
    sky(canvas, art, scene::VELVET);
    canvas.fill((art.x0, floor), (art.x1, art.y1), scene::WOOD[2]);
    // A cabinet of shelves, a gem of every colour on each.
    let (left, top) = art.at(0.5, 0.1);
    let (right, _) = art.at(0.94, 0.0);
    let edge = (unit / 2).max(1);
    canvas.fill((left, top), (right, floor), scene::WOOD[1]);
    canvas.fill(
        (left + edge, top + edge),
        (right - edge, floor),
        scene::VELVET[1].mix(scene::INK, 0.4),
    );
    let span = floor - top;
    let shelves = (1..=3)
        .rev()
        .find(|&shelves| {
            let step = span / shelves;
            let s = (step / 5).clamp(1, unit.max(1));
            step >= 4 * s + 1 + edge
        })
        .unwrap_or(1);
    let step = span / shelves;
    let s = (step / 5).clamp(1, unit.max(1));
    let room = 6 * s + 2 * unit;
    let count = ((right - left - 2 * edge) / room.max(1)).max(1);
    for shelf in 1..=shelves {
        let y = top + shelf * step;
        canvas.fill((left, y - 1), (right, y), scene::WOOD[0]);
        for nth in 0..count {
            let x = left + edge + room / 2 + nth * room;
            let paint = scene::GEMS[index(nth + shelf * 2) as usize % scene::GEMS.len()];
            gem(canvas, (x, y - 1), s, paint);
        }
    }
    let spot = Spot {
        x: art.at(0.25, 0.0).0,
        y: floor,
    };
    mascot::draw(canvas, spot, unit, Pose::Holding, beat, false);
    let held = (spot.y - 6 * unit - unit / 2).max(art.y0 + 4 * unit);
    gem(canvas, (spot.x, held), unit, scene::GEMS[0]);
    for (dx, dy) in [(-5, -3), (6, -1), (-3, 2), (5, 3)] {
        canvas.blend(
            spot.x + dx * unit,
            (held - 2 * unit + dy).max(art.y0),
            scene::SPARKLE,
            0.9,
        );
    }
}

fn heart(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let h = f64::from(art.height());
    let floor = ground(art);
    sky(canvas, art, scene::ROSE);
    canvas.fill(
        (art.x0, floor),
        (art.x1, art.y1),
        scene::ROSE[1].mix(scene::WHITE, 0.25),
    );
    // One great heart: the curve (x^2 + y^2 - 1)^3 = x^2 y^3, as wide on screen as
    // it is tall.
    let (mx, my) = art.at(0.64, 0.48);
    let half = h * 0.4;
    let across = (half * ACROSS * 1.2).ceil() as i32;
    let down = (half * 1.2).ceil() as i32;
    for dy in -down..=down {
        for dx in -across..=across {
            let x = f64::from(dx) / (half * ACROSS);
            let y = -f64::from(dy) / half + 0.15;
            let ring = x.mul_add(x, y * y) - 1.0;
            if (-x * x).mul_add(y.powi(3), ring.powi(3)) <= 0.0 {
                let paint = if x < -0.25 && y > 0.35 {
                    scene::HEART[1]
                } else {
                    scene::HEART[0]
                };
                canvas.blend(mx + dx, my + dy, paint, 1.0);
            }
        }
    }
    let small = ["#.#", "###", ".#."];
    for nth in 0..3 {
        let rise = if beat == 0 {
            0
        } else {
            i32::try_from(beat / 300 % 4).unwrap_or(0)
        };
        let (x, y) = art.at(
            scatter(index(nth * 5 + 61)).mul_add(0.3, 0.06),
            scatter(index(nth * 5 + 62)).mul_add(0.4, 0.08),
        );
        stamp(
            canvas,
            (x, y - rise),
            &small,
            (unit / 2).max(1),
            scene::HEART[1],
        );
    }
    let spot = Spot {
        x: art.at(0.3, 0.0).0,
        y: floor,
    };
    mascot::draw(canvas, spot, unit, Pose::Cheering, beat, false);
}

fn speed(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let floor = ground(art);
    sky(canvas, art, scene::VOLT);
    let band = (12 * unit).max(12);
    for y in art.y0..floor {
        for x in art.x0..art.x1 {
            if (x - art.x0 + 3 * (y - art.y0)).rem_euclid(band) < 2 * unit.max(1) {
                canvas.blend(x, y, scene::VOLT[1].mix(scene::WHITE, 0.2), 0.5);
            }
        }
    }
    canvas.fill((art.x0, floor), (art.x1, art.y1), scene::VOLT[0]);
    let spot = Spot {
        x: art.at(0.42, 0.0).0,
        y: floor,
    };
    let ((left, top), (_, bottom)) = mascot::body(spot, unit);
    let shift = if beat == 0 {
        0
    } else {
        i32::try_from(beat / 120 % 4).unwrap_or(0)
    };
    for (y, nth) in (top..bottom).step_by(index(unit.max(2)) as usize).zip(0..) {
        let long =
            (scatter(index(nth * 3 + 41)).mul_add(0.5, 0.5) * f64::from(left - art.x0)) as i32;
        let start = (left - long + shift).max(art.x0);
        canvas.fill((start, y), (left - unit, y + 1), scene::STREAK);
    }
    mascot::draw(canvas, spot, unit, Pose::Startled, beat, false);
    let bolt = ["..##", ".##.", "####", ".##.", "##.."];
    let s = (art.height() / 12).max(1);
    let (_, by) = art.at(0.0, 0.1);
    stamp(canvas, (art.x1 - 10 * s, by), &bolt, s, scene::BOLT);
    // A stopwatch.
    let r = f64::from((art.height() / 5).max(2));
    let watch = art.at(0.72, 0.42);
    canvas.fill(
        (watch.0 - unit / 2, watch.1 - r as i32 - unit.max(1)),
        (watch.0 + unit / 2 + 1, watch.1 - r as i32 + 1),
        scene::WATCH,
    );
    round(canvas, watch, r, |_| scene::WATCH);
    round(canvas, watch, r * 0.7, |_| scene::IVORY);
    canvas.fill(
        (watch.0, watch.1 - (r * 0.6) as i32),
        (watch.0 + 1, watch.1 + 1),
        scene::HAND,
    );
}

fn cafe(canvas: &mut Canvas, art: Corners, unit: i32, beat: u64) {
    let h = art.height();
    sky(canvas, art, scene::CAFE);
    // A chalkboard with the day's lines on it.
    let (board_left, board_top) = art.at(0.05, 0.12);
    let (board_right, board_bottom) = art.at(0.32, 0.55);
    canvas.fill(
        (board_left, board_top),
        (board_right, board_bottom),
        scene::WOOD[1],
    );
    let edge = (unit / 2).max(1);
    canvas.fill(
        (board_left + 2 * edge, board_top + edge),
        (board_right - 2 * edge, board_bottom - edge),
        scene::CHALK[0],
    );
    let inner = (board_bottom - board_top - 2 * edge).max(1);
    let lines = (inner / 2).clamp(1, 3);
    for nth in 0..lines {
        let y = board_top + edge + (inner * (2 * nth + 1) / (2 * lines)).min(inner - 1);
        let long = scatter(index(nth + 71)).mul_add(0.4, 0.45);
        let end =
            board_left + 4 * edge + (f64::from(board_right - board_left - 8 * edge) * long) as i32;
        canvas.fill((board_left + 4 * edge, y), (end, y + 1), scene::CHALK[1]);
    }
    // A calendar whose days are ticked.
    let (cal_left, cal_top) = art.at(0.74, 0.1);
    let (cal_right, cal_bottom) = art.at(0.93, 0.56);
    canvas.fill((cal_left, cal_top), (cal_right, cal_bottom), scene::IVORY);
    let bar = (h / 12).max(1);
    canvas.fill((cal_left, cal_top), (cal_right, cal_top + bar), scene::PIN);
    let tick = ["...#", "#.#.", ".#.."];
    let s = (h / 30).max(1);
    let (across, down) = (9 * s, 4 * s);
    for y in (cal_top + bar..cal_bottom - 3 * s).step_by(index(down) as usize) {
        for x in (cal_left + s..cal_right - 8 * s).step_by(index(across) as usize) {
            stamp(canvas, (x, y), &tick, s, scene::TICK);
        }
    }
    // Clawd at the counter, its mug beside it, two stools before it.
    let counter = (art.y0 + h * 62 / 100) / PX * PX;
    let spot = Spot {
        x: art.at(0.5, 0.0).0,
        y: counter + unit,
    };
    mascot::draw(canvas, spot, unit, Pose::Typing, beat, false);
    canvas.fill((art.x0, counter), (art.x1, art.y1), scene::DESK[1]);
    canvas.fill(
        (art.x0, counter),
        (art.x1, counter + unit.max(1)),
        scene::DESK[0],
    );
    canvas.fill(
        (art.x0, art.y1 - (unit / 2).max(1)),
        (art.x1, art.y1),
        scene::DESK[2],
    );
    let (mug, _) = art.at(0.63, 0.0);
    canvas.fill(
        (mug, counter - 3 * unit),
        (mug + 3 * unit, counter),
        scene::MUG,
    );
    canvas.fill(
        (mug + 3 * unit, counter - 2 * unit),
        (mug + 4 * unit, counter - unit),
        scene::MUG,
    );
    let rise = if beat == 0 {
        0
    } else {
        i32::try_from(beat / 350 % 2).unwrap_or(0)
    };
    for k in 1..3 {
        canvas.blend(
            mug + unit + (k + rise) % 2,
            counter - 3 * unit - k * unit.max(1),
            scene::STEAM,
            0.8,
        );
    }
    for fx in [0.22, 0.82] {
        let (x, _) = art.at(fx, 0.0);
        let seat = counter + (art.y1 - counter) / 3;
        canvas.fill(
            (x - 3 * unit, seat),
            (x + 3 * unit, seat + unit.max(1)),
            scene::STOOL,
        );
        canvas.fill((x, seat), (x + 1, art.y1), scene::WOOD[2]);
    }
}

#[cfg(test)]
#[path = "../../../../tests/inline/tui_render_wrapped_kind.rs"]
pub(super) mod tests;
