//! What the core decides about actions: what was asked for, and what became of it.
//!
//! An action is known by its id for as long as its row is kept. Its row is written before its
//! effect begins, and says whether that effect may be begun again.

mod expect;

use std::collections::BTreeMap;

use serde_json::Value;

use super::{Answer, Change, Step, World, host, profile};
use crate::types::{
    action::{Action, ActionId, NewAction},
    common::{
        ActionDef, BadInput, CommonRefusal, Error, Extra, Kind, Outcome, Retry, RetryAfter,
        RetryWord, Sender, Time, Word, Words, YesNoUnknown,
    },
    private::{KeptAction, KeptEffect, MayRepeat, NoteWrite, Row},
    profile::{ProfileId, ProfileSetNote},
};

/// How long a row is kept.
const KEPT_MS: i64 = 7 * DAY_MS;
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// The settled rows that the state holds. An older one is asked for in the database.
const HELD: usize = 1_000;

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    rows: BTreeMap<ActionId, KeptAction>,
    next_seq: u64,
    /// When rows that are too old are taken away next. `None` in a host that does not stay.
    next_sweep: Option<Time>,
}

impl Part {
    /// The row of this action, when it is one of those that the state holds.
    pub fn row(&self, id: &ActionId) -> Option<&KeptAction> {
        self.rows.get(id)
    }
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// Somebody asks for an action. Whether they may is settled.
    Asked(Box<Asked>),
    /// A test asks for the made-up effect.
    #[cfg(feature = "seams")]
    MadeUp {
        ticket: u64,
        by: Sender,
        id: ActionId,
        seconds: u64,
    },
    /// The made-up effect ended.
    #[cfg(feature = "seams")]
    MadeUpDone { action: ActionId },
}

/// An action that is asked for.
#[derive(Debug, Clone)]
pub struct Asked {
    /// Under this number the caller waits for the [`Answer`].
    pub ticket: u64,
    pub by: Sender,
    pub new: NewAction,
    pub digest: String,
    /// The row under this id, when it was settled long enough ago that only the database has it.
    pub earlier: Option<KeptAction>,
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    /// Lasts this long and does nothing. A second time would be another one.
    #[cfg(feature = "seams")]
    MadeUp { action: ActionId, seconds: u64 },
}

/// Why an action does not happen.
#[derive(Debug, Clone)]
pub struct Refusal {
    word: Word,
    say: &'static str,
    retry: Retry,
    field: Option<String>,
}

impl Refusal {
    /// One that every action has.
    pub fn common(refusal: CommonRefusal) -> Self {
        let no = Retry::Word(RetryWord::No);
        let when_changed = Retry::Word(RetryWord::WhenChanged);
        let after = |after_s| {
            Retry::After(RetryAfter {
                after_s,
                extra: Extra::default(),
            })
        };
        let (say, retry) = match refusal {
            CommonRefusal::NoObject => ("There is nothing with this id.", no), // PLACEHOLDER(copy)
            CommonRefusal::NoRight => ("Not allowed for this program.", when_changed), // PLACEHOLDER(copy)
            CommonRefusal::SwitchedOff => ("This is switched off.", when_changed), // PLACEHOLDER(copy)
            CommonRefusal::WrongState => ("clauth can't read profiles.toml.", when_changed), // PLACEHOLDER(copy)
            CommonRefusal::NotSupported => ("This version of clauth does not have this yet.", no),
            CommonRefusal::ServiceDown => (
                "The daemon is restarting and did not take the action.",
                after(1),
            ),
            CommonRefusal::NotSaved => ("clauth can't write to the disk.", after(5)), // PLACEHOLDER(copy)
            CommonRefusal::Moved => ("It changed since you read it.", when_changed), // PLACEHOLDER(copy)
            CommonRefusal::TooLate => ("This action arrived too late.", no), // PLACEHOLDER(copy)
            CommonRefusal::IdReused => {
                ("This action id was already used with a different body.", no)
            }
            CommonRefusal::NotRun => (
                "An earlier action in the list was refused, so this one did not run.",
                no,
            ),
            CommonRefusal::CalledOff => ("It was called off.", no), // PLACEHOLDER(copy)
            CommonRefusal::Invalid => ("The action's input is wrong.", no), // PLACEHOLDER(copy)
        };
        Self {
            word: refusal.word(),
            say,
            retry,
            field: None,
        }
    }

    /// An input that its action cannot take.
    pub fn invalid(bad: &BadInput) -> Self {
        Self {
            field: bad.field.as_ref().map(|field| format!("/with{field}")),
            ..Self::common(CommonRefusal::Invalid)
        }
    }

    /// One of a list for which there was no time. It may be sent again at once.
    pub fn no_time() -> Self {
        Self {
            say: "There was no time to begin this one. Send it again.", // PLACEHOLDER(copy)
            retry: Retry::Word(RetryWord::Now),
            ..Self::common(CommonRefusal::NotRun)
        }
    }

    /// The same, with the place in the action that is at fault.
    fn at(self, field: String) -> Self {
        Self {
            field: Some(field),
            ..self
        }
    }

    /// The error of the contract. What is refused here never ran.
    pub fn error(self) -> Error {
        Error {
            error: self.word.word.to_owned(),
            say: self.word.says.unwrap_or(self.say).to_owned(),
            retry: self.retry,
            ran: YesNoUnknown::No,
            fix: None,
            field: self.field,
            extra: Extra::default(),
        }
    }
}

/// An action that is refused without a row.
pub fn refused(new: &NewAction, by: Sender, now: Time, refusal: Refusal) -> Action {
    Action {
        outcome: Outcome::Refused,
        error: Some(refusal.error()),
        ..action(new, by, now)
    }
}

/// The answer to an action whose id has a row: what that says, when it is the same action.
pub fn of_row(row: &KeptAction, new: &NewAction, by: &Sender, digest: &str, now: Time) -> Action {
    if row.digest == digest && row.action.by.as_ref() == Some(by) {
        row.action.clone()
    } else {
        let refusal = Refusal::common(CommonRefusal::IdReused);
        refused(new, by.clone(), now, refusal)
    }
}

/// The refusal of an action of which nothing could be written.
pub fn not_saved(action: &Action, now: Time) -> Action {
    Action {
        rev: 1,
        outcome: Outcome::Refused,
        made_at: now,
        result: None,
        error: Some(Refusal::common(CommonRefusal::NotSaved).error()),
        ..action.clone()
    }
}

/// Whether nothing more will become of it by itself.
pub fn is_settled(action: &Action) -> bool {
    !matches!(action.outcome, Outcome::Accepted | Outcome::Running)
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    let (now, _) = event.entered();
    match event {
        super::Event::Host(entered) => match &entered.event {
            host::Event::Started(started) => begin(world, started, now, step),
            host::Event::Tick => sweep(world, now, step),
            host::Event::LettingGo => {}
        },
        super::Event::Action(entered) => match &entered.event {
            Event::Asked(asked) => ask(world, asked, now, step),
            #[cfg(feature = "seams")]
            Event::MadeUp {
                ticket,
                by,
                id,
                seconds,
            } => make_up(world, (*ticket, by, id, *seconds), now, step),
            #[cfg(feature = "seams")]
            Event::MadeUpDone { action } => settle(world, action, Outcome::Done, None, step),
        },
        super::Event::Profile(entered) => match &entered.event {
            profile::Event::NoteWritten {
                action,
                result: NoteWrite::NotSaved,
                ..
            } => forget(world, action, step),
            profile::Event::NoteWritten { action, result, .. } => match profile::why_not(*result) {
                None => settle(world, action, Outcome::Done, None, step),
                Some(refusal) => {
                    settle(world, action, Outcome::Refused, Some(refusal), step);
                }
            },
            profile::Event::NoteLost { action } => {
                settle(world, action, Outcome::Unknown, None, step);
            }
        },
        _ => {}
    }
    trim(&mut world.action.rows);
}

/// The next time at which rows are too old.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    world.action.next_sweep
}

/// Takes over the rows of the engine before. What it left open is begun again, in the order in
/// which it was asked for, or called unknown.
fn begin(world: &mut World, started: &host::Started, now: Time, step: &mut Step) {
    world.action.next_seq = started.kept.next_seq;
    for row in &started.kept.actions {
        let id = row.action.id.clone();
        world.action.rows.insert(id.clone(), row.clone());
        step.changes.push(Change::Shown(row.action.clone().into()));
        if is_settled(&row.action) || started.under_way.contains(&id) {
            continue;
        }
        let again = row
            .effect
            .as_ref()
            .filter(|effect| effect.may_repeat == MayRepeat::Yes)
            .and_then(|effect| start_effect(&id, effect));
        match again {
            Some(effect) => step.effects.push(effect),
            None => settle(world, &id, Outcome::Unknown, None, step),
        }
    }
    if started.stays {
        sweep_at(world, now, step);
    }
}

fn sweep(world: &mut World, now: Time, step: &mut Step) {
    if world.action.next_sweep.is_some_and(|next| next <= now) {
        sweep_at(world, now, step);
    }
}

fn sweep_at(world: &mut World, now: Time, step: &mut Step) {
    let since = |ms: i64| Time::from_millis(now.as_millis().saturating_add(ms));
    world.action.next_sweep = since(DAY_MS);
    let Some(before) = since(-KEPT_MS) else {
        return;
    };
    world.action.rows.retain(|id, row| {
        let old = is_settled(&row.action) && row.action.made_at < before;
        if old {
            step.changes.push(Change::Deleted {
                kind: Kind::Action,
                id: id.clone().into(),
            });
        }
        !old
    });
    step.rows.push(Row::ForgetActionsBefore(before));
}

fn action(new: &NewAction, by: Sender, now: Time) -> Action {
    Action {
        id: new.id.clone(),
        rev: 1,
        action: new.action.clone(),
        on: new.on.clone(),
        by: Some(by),
        outcome: Outcome::Accepted,
        cause: None,
        waiting_for: None,
        question: None,
        made_at: now,
        result: None,
        error: None,
        extra: Extra::default(),
    }
}

fn ask(world: &mut World, asked: &Asked, now: Time, step: &mut Step) {
    let Asked {
        ticket,
        by,
        new,
        digest,
        earlier,
    } = asked;
    let ticket = *ticket;
    if let Some(row) = world.action.rows.get(&new.id).or(earlier.as_ref()) {
        step.answers.push(Answer {
            ticket,
            action: of_row(row, new, by, digest, now),
            is_new: false,
        });
        return;
    }
    let mut action = action(new, by.clone(), now);
    let effect = match plan(world, new, now) {
        Ok(effect) => Some(effect),
        Err(refusal) => {
            action.outcome = Outcome::Refused;
            action.error = Some(refusal.error());
            None
        }
    };
    write_down(world, action, digest.clone(), effect, ticket, step);
}

/// What the action has to do, or why it does not happen.
fn plan(world: &World, new: &NewAction, now: Time) -> Result<KeptEffect, Refusal> {
    if new.until.is_some_and(|until| until < now) {
        return Err(Refusal::common(CommonRefusal::TooLate));
    }
    let with = new.with.clone().map_or_else(
        || Value::Object(serde_json::Map::new()),
        |with| Value::Object(with.into_fields()),
    );
    match new.action.as_str() {
        ProfileSetNote::ID => {
            let profile = new
                .on
                .as_ref()
                .and_then(|id| ProfileId::new(id).ok())
                .and_then(|id| world.profile.shown.get(&id))
                .ok_or_else(|| Refusal::common(CommonRefusal::NoObject))?;
            expect::check(profile, &Kind::Profile, new.expect.as_ref(), &with)?;
            profile::set_note(&profile.id, with, new.expect.as_ref())
        }
        _ => Err(Refusal::common(CommonRefusal::NotSupported)),
    }
}

/// The effect that a kept one stands for.
fn start_effect(action: &ActionId, effect: &KeptEffect) -> Option<super::Effect> {
    match effect.name.as_str() {
        profile::WRITE_NOTE => {
            profile::write_note(action, &effect.with).map(super::Effect::Profile)
        }
        _ => None,
    }
}

/// Writes a new action down, answers it, and begins its effect.
fn write_down(
    world: &mut World,
    action: Action,
    digest: String,
    effect: Option<KeptEffect>,
    ticket: u64,
    step: &mut Step,
) {
    let begins = effect
        .as_ref()
        .and_then(|effect| start_effect(&action.id, effect));
    step.effects.extend(begins);
    step.answers.push(Answer {
        ticket,
        action: action.clone(),
        is_new: true,
    });
    let seq = world.action.next_seq;
    world.action.next_seq += 1;
    save(
        world,
        KeptAction {
            seq,
            action,
            digest,
            effect,
        },
        step,
    );
}

fn save(world: &mut World, row: KeptAction, step: &mut Step) {
    step.changes.push(Change::Saved(row.action.clone().into()));
    step.rows.push(Row::Action(Box::new(row.clone())));
    world.action.rows.insert(row.action.id.clone(), row);
}

/// Writes down what became of an action. One that is settled already stays as it is.
fn settle(
    world: &mut World,
    id: &ActionId,
    outcome: Outcome,
    refusal: Option<Refusal>,
    step: &mut Step,
) {
    let open = world.action.rows.get(id);
    let Some(row) = open.filter(|row| {
        // An unknown outcome is settled for good by the facts.
        !is_settled(&row.action) || row.action.outcome == Outcome::Unknown
    }) else {
        return;
    };
    let mut row = row.clone();
    row.action.rev += 1;
    row.action.outcome = outcome;
    row.action.error = refusal.map(Refusal::error);
    row.effect = None;
    save(world, row, step);
}

/// Leaves nothing behind of an action that did not happen because nothing could be written.
fn forget(world: &mut World, id: &ActionId, step: &mut Step) {
    if let Some(row) = world.action.rows.remove(id) {
        step.rows.push(Row::ForgetAction {
            id: id.clone(),
            seq: row.seq,
        });
        step.changes.push(Change::Deleted {
            kind: Kind::Action,
            id: id.clone().into(),
        });
    }
}

/// Lets go of the oldest settled rows beyond the bound. The database keeps them.
fn trim(rows: &mut BTreeMap<ActionId, KeptAction>) {
    // Looked at rarely, because it walks all of them.
    if rows.len() <= HELD * 2 {
        return;
    }
    let mut settled: Vec<u64> = rows
        .values()
        .filter(|row| is_settled(&row.action))
        .map(|row| row.seq)
        .collect();
    settled.sort_unstable_by(|a, b| b.cmp(a));
    if let Some(oldest) = settled.get(HELD) {
        rows.retain(|_, row| !is_settled(&row.action) || row.seq > *oldest);
    }
}

#[cfg(feature = "seams")]
fn make_up(
    world: &mut World,
    (ticket, by, id, seconds): (u64, &Sender, &ActionId, u64),
    now: Time,
    step: &mut Step,
) {
    let new = NewAction {
        id: id.clone(),
        action: "seam.effect".to_owned(),
        on: None,
        run: None,
        with: None,
        expect: None,
        until: None,
        extra: Extra::default(),
    };
    if world.action.rows.contains_key(id) {
        return;
    }
    let mut action = action(&new, by.clone(), now);
    action.outcome = Outcome::Running;
    let effect = KeptEffect {
        name: "seam.effect".to_owned(),
        may_repeat: MayRepeat::No,
        with: crate::types::common::Json::new(),
    };
    write_down(world, action, String::new(), Some(effect), ticket, step);
    step.effects.push(super::Effect::Action(Effect::MadeUp {
        action: id.clone(),
        seconds,
    }));
}
