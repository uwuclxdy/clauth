//! What the core decides about actions: what was asked for, and what became of it.
//!
//! An action is known by its id for as long as its row is kept. Its row is written before its
//! effect begins, and says whether that effect may be begun again. One that only reads has no row.
//! One that asks a person first waits in its row, with its question beside it: `flow` has that.

mod expect;
mod flow;

use std::{collections::BTreeMap, sync::OnceLock};

use serde_json::Value;

use super::{Answer, Change, Step, World, host, profile, question, run, session, setting};
use crate::types::{
    action::{Action, ActionCancel, ActionId, NewAction},
    common::{
        ActionDef, ActionRow, BadInput, CommonRefusal, Error, Extra, Form, Json, Kind, Outcome,
        Retry, RetryAfter, RetryWord, Right, Sender, Time, Word, Words, YesNoUnknown, grants,
    },
    private::{KeptAction, KeptEffect, KeyWrite, MayRepeat, Row},
    profile::{ProfileDelete, ProfileRename, ProfileSetNote},
    question::QuestionAnswer,
    run::{RunEnd, RunId, RunInterrupt},
    session::SessionTry,
    setting::{SettingReset, SettingSet},
    tables,
};

pub(super) use expect::check_of as expect_of;
pub(super) use flow::{Asking, Plan, YES, open_rows, unsure_rows};

/// An action that this build has.
#[derive(Debug)]
pub struct Built {
    pub id: &'static str,
    /// What it has to do, or why it does not happen. The refusals that every action has came
    /// first; `expect` and its own are here.
    plan: fn(&World, &Asked, Value, Time) -> Result<Plan, Refusal>,
    asks: AsksFirst,
}

/// What an action asks a person before it begins.
#[derive(Debug)]
enum AsksFirst {
    Nobody,
    /// What it asked once, whatever happens meanwhile.
    TheSame,
    /// This, out of the state as it is now; `None` leaves the question as it stands. The question
    /// on the screen follows the state, and an answer to an older one does not count.
    Of(fn(&World, &Action) -> Option<Asking>),
}

/// Every action that this build has. One that asks a person says here how its question follows the
/// state: without that it is refused.
pub static BUILT: [Built; 11] = {
    use AsksFirst::{Nobody, Of, TheSame};
    const fn row(
        id: &'static str,
        asks: AsksFirst,
        plan: fn(&World, &Asked, Value, Time) -> Result<Plan, Refusal>,
    ) -> Built {
        Built { id, plan, asks }
    }
    [
        row(ProfileSetNote::ID, Nobody, profile::plan),
        row(ProfileRename::ID, Nobody, profile::plan),
        row(ProfileDelete::ID, Of(profile::asking), profile::plan),
        row(SettingSet::ID, TheSame, setting::plan),
        row(SettingReset::ID, Nobody, setting::plan),
        row(SessionTry::ID, Nobody, session::try_out),
        row(RunInterrupt::ID, Nobody, run::plan),
        row(RunEnd::ID, TheSame, run::plan),
        row(QuestionAnswer::ID, Nobody, flow::answer),
        row(ActionCancel::ID, Nobody, flow::cancel),
        row(run::START, Nobody, run::start),
    ]
};

fn built(action: &str) -> Option<&'static Built> {
    let built = BUILT.iter().find(|built| built.id == action);
    built.filter(|built| cfg!(feature = "seams") || built.id != run::START)
}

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
    /// The flows of which a step failed.
    put_off: BTreeMap<ActionId, PutOff>,
}

/// A flow that is begun again because one of its steps failed.
#[derive(Debug, Clone, Copy)]
struct PutOff {
    /// `None` while it is under way once more.
    until: Option<Time>,
    /// How long it waited last.
    pause_ms: i64,
}

/// The first and the longest wait before a flow is begun again.
const FIRST_PAUSE_MS: i64 = 1_000;
const LONGEST_PAUSE_MS: i64 = 60_000;

impl Part {
    /// The row of this action, when it is one of those that the state holds.
    pub fn row(&self, id: &ActionId) -> Option<&KeptAction> {
        self.rows.get(id)
    }

    /// Whether a step of this action failed and it waits for the next try.
    pub fn is_put_off(&self, id: &ActionId) -> bool {
        self.put_off.get(id).is_some_and(|off| off.until.is_some())
    }
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// Somebody asks for an action. Whether they may is settled.
    Asked(Box<Asked>),
    /// A step of a flow failed. The log says why.
    Failed { action: ActionId },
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
    /// What the caller may do.
    pub rights: Vec<Right>,
    /// The run in which the caller stands.
    pub inside: Option<RunId>,
    /// What was asked for. A secret in it is a null here, and lies where the action brought it.
    pub new: NewAction,
    /// The places of those secrets, `/value/A_KEY`: any other null came as one.
    pub brought: Vec<String>,
    /// Signs that nobody had before, for the id of whatever the action makes.
    pub spare: String,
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

    /// One that an action has for itself. `say` counts where the contract has no sentence for it.
    pub(super) fn own(word: impl Words, say: &'static str) -> Self {
        Self {
            word: word.word(),
            say,
            retry: Retry::Word(RetryWord::WhenChanged),
            field: None,
        }
    }

    /// The same, in other words.
    pub(super) fn saying(self, say: &'static str) -> Self {
        Self { say, ..self }
    }

    /// The same, with the place in the action that is at fault.
    pub(super) fn at(self, field: String) -> Self {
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
            host::Event::Tick => {
                sweep(world, now, step);
                flow::run_out(world, now, step);
                try_again(world, now, step);
            }
            host::Event::LettingGo => {}
        },
        super::Event::Action(entered) => match &entered.event {
            Event::Asked(asked) => ask(world, asked, now, step),
            Event::Failed { action } => settle(world, action, Came::Nothing, now, step),
            #[cfg(feature = "seams")]
            Event::MadeUp {
                ticket,
                by,
                id,
                seconds,
            } => make_up(world, (*ticket, by, id, *seconds), now, step),
            #[cfg(feature = "seams")]
            Event::MadeUpDone { action } => settle(world, action, Came::Done(None), now, step),
        },
        super::Event::Setting(entered) => match &entered.event {
            setting::Event::Read { .. } => {}
            setting::Event::Written { action, result, .. } => {
                let came = match (*result, setting::why_not(*result)) {
                    (KeyWrite::NotSaved, _) => Came::Nothing,
                    (_, None) => Came::Done(None),
                    (_, Some(refusal)) => Came::Refused(refusal),
                };
                settle(world, action, came, now, step);
            }
            setting::Event::Lost { action } => {
                settle(world, action, Came::Unknown(None), now, step);
            }
        },
        super::Event::Profile(entered) => {
            if let Some((action, came)) = profile::outcome_of(&entered.event) {
                settle(world, &action, came, now, step);
            }
        }
        super::Event::Run(entered) => {
            for (action, came) in run::outcomes_of(world, &entered.event) {
                settle(world, &action, came, now, step);
            }
        }
        _ => return,
    }
    flow::look_again(world, now, step);
    trim(&mut world.action.rows);
}

/// What became of an action.
#[derive(Debug)]
pub(super) enum Came {
    /// It happened, and gives this.
    Done(Option<Json>),
    Refused(Refusal),
    /// Nobody can say. With the reason, where there is one.
    Unknown(Option<Refusal>),
    /// Something could not be done, a full disk for one. A flow, to which a person said yes, is
    /// tried again. Of any other action nothing is left, its id is free, and its caller hears it.
    Nothing,
}

/// The next time at which rows are too old, at which a person has not answered in time, or at which
/// something is tried again.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    let rows = world.action.rows.values();
    let waits = rows.filter_map(|row| row.waits.as_ref().map(|waits| waits.until));
    let put_off = world.action.put_off.values().filter_map(|off| off.until);
    waits.chain(put_off).chain(world.action.next_sweep).min()
}

/// Begins every flow again whose wait is over, with its first step: each may be done twice.
fn try_again(world: &mut World, now: Time, step: &mut Step) {
    let Part { rows, put_off, .. } = &mut world.action;
    for (id, off) in put_off {
        if off.until.is_some_and(|until| until <= now) {
            off.until = None;
            let effect = rows.get(id).and_then(|row| row.effect.as_ref());
            step.effects
                .extend(effect.and_then(|effect| start_effect(id, effect)));
        }
    }
}

/// Lets a flow wait before it is begun again, twice as long each time. `false` for an action that
/// is none, or that nobody may begin twice.
fn put_off(world: &mut World, id: &ActionId, now: Time) -> bool {
    let Part { rows, put_off, .. } = &mut world.action;
    let effect = rows
        .get(id)
        .filter(|row| row.action.outcome == Outcome::Running)
        .and_then(|row| row.effect.as_ref());
    if effect.is_none_or(|effect| effect.may_repeat == MayRepeat::No) {
        return false;
    }
    let pause_ms = put_off.get(id).map_or(FIRST_PAUSE_MS, |off| {
        off.pause_ms.saturating_mul(2).min(LONGEST_PAUSE_MS)
    });
    let until = Time::from_millis(now.as_millis().saturating_add(pause_ms)).unwrap_or(now);
    let until = Some(until);
    put_off.insert(id.clone(), PutOff { until, pause_ms });
    true
}

/// Takes over the rows of the engine before. What it left open is begun again, in the order in
/// which it was asked for, or called unknown.
fn begin(world: &mut World, started: &host::Started, now: Time, step: &mut Step) {
    world.action.next_seq = started.kept.next_seq;
    for row in &started.kept.actions {
        let id = row.action.id.clone();
        world.action.rows.insert(id.clone(), row.clone());
        step.changes.push(Change::Shown(row.action.clone().into()));
        if is_settled(&row.action) || row.waits.is_some() || started.under_way.contains(&id) {
            continue;
        }
        let again = row
            .effect
            .as_ref()
            .filter(|effect| effect.may_repeat == MayRepeat::Yes)
            .and_then(|effect| start_effect(&id, effect));
        match again {
            Some(effect) => step.effects.push(effect),
            None => settle(world, &id, Came::Unknown(None), now, step),
        }
    }
    question::show(world, step);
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
    question::forget_before(world, before, step);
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

/// The row of this action in the contract.
fn declared(action: &str) -> Option<&'static ActionRow> {
    static ROWS: OnceLock<BTreeMap<&str, ActionRow>> = OnceLock::new();
    let rows = ROWS.get_or_init(|| {
        let every = tables().into_iter().flat_map(|(_, tables)| tables.actions);
        every.map(|row| (row.id, row)).collect()
    });
    rows.get(action)
}

/// Whether the caller may ask for this at all. A question and a setting name a right of their own.
fn may(world: &World, asked: &Asked) -> bool {
    let row = declared(&asked.new.action);
    let on = asked.new.on.as_deref().unwrap_or_default();
    let own = match asked.new.action.as_str() {
        QuestionAnswer::ID => question::right_of(world, on),
        SettingSet::ID | SettingReset::ID => setting::right_of(world, on),
        _ => None,
    };
    let right = own.unwrap_or_else(|| row.map_or(&Right::Control, |row| row.right));
    let has = |right| grants(&asked.rights, right);
    has(right) && (*right == Right::Read || has(&Right::Control))
}

fn ask(world: &mut World, asked: &Asked, now: Time, step: &mut Step) {
    let Asked {
        ticket,
        by,
        new,
        digest,
        earlier,
        ..
    } = asked;
    let ticket = *ticket;
    let without_a_row = |action| Answer {
        ticket,
        action,
        is_new: false,
    };
    if !may(world, asked) {
        // It leaves no row: one who may not act could take ids away from those who may.
        let refusal = Refusal::common(CommonRefusal::NoRight);
        let answer = refused(new, by.clone(), now, refusal);
        step.answers.push(without_a_row(answer));
        return;
    }
    let is_read = declared(&new.action).is_some_and(|row| row.form == Some(Form::Read));
    if is_read {
        let answer = match plan(world, asked, now) {
            Ok(Plan::Read(result)) => Action {
                outcome: Outcome::Done,
                result: Some(result),
                ..action(new, by.clone(), now)
            },
            Ok(_) => refused(
                new,
                by.clone(),
                now,
                Refusal::common(CommonRefusal::NotSupported),
            ),
            Err(refusal) => refused(new, by.clone(), now, refusal),
        };
        step.answers.push(without_a_row(answer));
        return;
    }
    if let Some(row) = world.action.rows.get(&new.id).or(earlier.as_ref()) {
        step.answers.push(Answer {
            ticket,
            action: of_row(row, new, by, digest, now),
            is_new: false,
        });
        return;
    }
    let mut row = KeptAction {
        seq: world.action.next_seq,
        action: action(new, by.clone(), now),
        digest: digest.clone(),
        effect: None,
        waits: None,
    };
    let mut goes_on = None;
    let mut opens = None;
    match plan(world, asked, now) {
        Ok(Plan::Begin(effect)) => row.effect = Some(effect),
        Ok(Plan::Ask(asking, effect)) => {
            row.effect = Some(effect);
            opens = Some(flow::open(&mut row, &asking, &asked.spare, now));
        }
        Ok(Plan::Read(result)) => {
            row.action.outcome = Outcome::Done;
            row.action.result = Some(result);
        }
        Ok(plan @ (Plan::Close(_) | Plan::CallOff(_))) => {
            row.action.outcome = Outcome::Done;
            goes_on = Some(plan);
        }
        Err(refusal) => {
            row.action.outcome = Outcome::Refused;
            row.action.error = Some(refusal.error());
        }
    }
    write_down(world, row, ticket, step);
    // Clients hear of an action before its question, because that decides who hears of the latter.
    if let Some(question) = opens {
        question::put(world, question, step);
    }
    if let Some(plan) = goes_on {
        flow::go_on(world, plan, by, now, step);
    }
}

/// What the action has to do, or why it does not happen. The refusals that every action has come
/// first, then `expect`, then its own.
fn plan(world: &World, asked: &Asked, now: Time) -> Result<Plan, Refusal> {
    let new = &asked.new;
    let not_supported = || Refusal::common(CommonRefusal::NotSupported);
    let built = built(&new.action).ok_or_else(not_supported)?;
    if new.until.is_some_and(|until| until < now) {
        return Err(Refusal::common(CommonRefusal::TooLate));
    }
    let with = new.with.clone().map_or_else(
        || Value::Object(serde_json::Map::new()),
        |with| Value::Object(with.into_fields()),
    );
    let plan = (built.plan)(world, asked, with, now)?;
    let is_unsaid = matches!((&plan, &built.asks), (Plan::Ask(..), AsksFirst::Nobody));
    if is_unsaid {
        Err(not_supported())
    } else {
        Ok(plan)
    }
}

/// The effect that a kept one stands for.
fn start_effect(action: &ActionId, effect: &KeptEffect) -> Option<super::Effect> {
    let id = action.clone();
    match effect.name.as_str() {
        setting::WRITE => setting::write_of(effect)
            .map(|write| super::Effect::Setting(setting::Effect::Write { action: id, write })),
        profile::DELETE => profile::delete_of(id, effect).map(super::Effect::Profile),
        run::ADMIT | run::TELL => run::effect_of(id, effect).map(super::Effect::Run),
        _ => None,
    }
}

/// Writes a new action down, answers it, and begins its effect, unless a person comes first.
fn write_down(world: &mut World, row: KeptAction, ticket: u64, step: &mut Step) {
    let begins = row.effect.as_ref().filter(|_| row.waits.is_none());
    let begins = begins.and_then(|effect| start_effect(&row.action.id, effect));
    step.effects.extend(begins);
    step.answers.push(Answer {
        ticket,
        action: row.action.clone(),
        is_new: true,
    });
    world.action.next_seq += 1;
    save(world, row, step);
}

fn save(world: &mut World, row: KeptAction, step: &mut Step) {
    step.changes.push(Change::Saved(row.action.clone().into()));
    step.rows.push(Row::Action(Box::new(row.clone())));
    world.action.rows.insert(row.action.id.clone(), row);
}

/// Writes down what became of an action. One that is settled already stays as it is.
fn settle(world: &mut World, id: &ActionId, came: Came, now: Time, step: &mut Step) {
    let (outcome, result, error) = match came {
        Came::Done(result) => (Outcome::Done, result, None),
        Came::Refused(refusal) => (Outcome::Refused, None, Some(refusal.error())),
        Came::Unknown(why) => {
            let error = why.map(|why| Error {
                ran: YesNoUnknown::Unknown,
                retry: Retry::Word(RetryWord::No),
                ..why.error()
            });
            (Outcome::Unknown, None, error)
        }
        Came::Nothing if put_off(world, id, now) => return,
        Came::Nothing => return forget(world, id, step),
    };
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
    row.action.result = result;
    row.action.error = error;
    row.action.waiting_for = None;
    row.action.question = None;
    row.effect = None;
    row.waits = None;
    world.action.put_off.remove(id);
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
    let row = KeptAction {
        seq: world.action.next_seq,
        action,
        digest: String::new(),
        effect: Some(KeptEffect {
            name: "seam.effect".to_owned(),
            may_repeat: MayRepeat::No,
            with: Json::new(),
        }),
        waits: None,
    };
    write_down(world, row, ticket, step);
    step.effects.push(super::Effect::Action(Effect::MadeUp {
        action: id.clone(),
        seconds,
    }));
}
