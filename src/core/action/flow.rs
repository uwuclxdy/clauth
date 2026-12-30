//! An action that asks a person before it begins. That it waits, for which question and until when
//! stands in its row, so the next engine goes on waiting with the same question.

use serde_json::Value;

use super::{Asked, AsksFirst, Came, Refusal, built, save, settle, start_effect};
use crate::{
    core::{Step, World, profile, question},
    types::{
        action::{Action, ActionCancelRefusal, ActionId},
        common::{
            CommonRefusal, Extra, Id, Json, Kind, Outcome, Right, Sender, Time, WaitingFor,
            read_input,
        },
        private::{KeptAction, KeptEffect, KeptWait},
        question::{
            AnswerBody, Asks, ConfirmOption, Decision, Question, QuestionAnswer,
            QuestionAnswerRefusal, QuestionBy, QuestionClosedHow, QuestionId, WantsConfirm,
        },
    },
};

/// How long a person has to answer.
const ANSWER_WITHIN_MS: i64 = 10 * 60 * 1_000;

/// The option with which the action goes on, and the one with which it does not.
pub(in crate::core) const YES: &str = "opt_yes";
const NO: &str = "opt_no";

/// What an action has to do.
#[derive(Debug)]
pub(in crate::core) enum Plan {
    /// Nothing: this is the answer.
    Read(Json),
    /// This, at once.
    Begin(KeptEffect),
    /// This, once a person said yes.
    Ask(Box<Asking>, KeptEffect),
    /// It answers a question.
    Close(Box<Closing>),
    /// It takes another one back.
    CallOff(ActionId),
}

/// What a person is asked.
#[derive(Debug, Clone)]
pub(in crate::core) struct Asking {
    /// One of the words that the action asks for. `None` for a question of the engine's own.
    pub why: Option<&'static str>,
    pub right: Right,
    pub title: String,
    pub body: String,
    pub yes: &'static str,
    pub no: &'static str,
    pub about: (Kind, Id),
}

impl Asking {
    /// What the question wants to know.
    pub(in crate::core) fn wants(&self) -> Asks {
        let option = |id, name: &str, is_danger| ConfirmOption {
            id: Id::new(id).expect("the literals are ids"),
            name: name.to_owned(),
            says: None,
            danger: Some(is_danger),
            with: None,
            extra: Extra::default(),
        };
        Asks::Confirm(Box::new(Some(WantsConfirm {
            body: Some(self.body.clone()),
            why: self.why.map(ToOwned::to_owned),
            options: vec![option(YES, self.yes, true), option(NO, self.no, false)],
            extra: Extra::default(),
        })))
    }
}

/// An answer that fits its question.
#[derive(Debug, Clone)]
pub(in crate::core) struct Closing {
    question: QuestionId,
    how: QuestionClosedHow,
    answer: AnswerBody,
}

impl Closing {
    /// The option that was taken, `None` for a no to the whole question.
    pub(in crate::core) fn option(&self) -> Option<&str> {
        let option = self.answer.option.as_ref()?;
        (self.how == QuestionClosedHow::Answered).then_some(option.as_str())
    }
}

/// The question of an action whose row is not written yet: the row says from now on that it waits.
pub(super) fn open(row: &mut KeptAction, asking: &Asking, spare: &str, now: Time) -> Question {
    let id = QuestionId::new(format!("qst_{spare}")).expect("hex is an id");
    let until = Time::from_millis(now.as_millis().saturating_add(ANSWER_WITHIN_MS)).unwrap_or(now);
    row.action.outcome = Outcome::Running;
    row.action.waiting_for = Some(WaitingFor::Question);
    row.action.question = Some(id.clone());
    row.waits = Some(KeptWait {
        question: id.clone(),
        until,
    });
    Question {
        action: Some(row.action.id.clone()),
        until: Some(until),
        ..question::new(id, QuestionBy::Action, asking, now)
    }
}

/// Judges an answer: `question.answer`. Who may answer was looked at before.
pub(super) fn answer(
    world: &World,
    asked: &Asked,
    with: Value,
    now: Time,
) -> Result<Plan, Refusal> {
    let question = asked
        .new
        .on
        .as_deref()
        .and_then(|id| question::find(world, id));
    let question = question.ok_or_else(|| Refusal::common(CommonRefusal::NoObject))?;
    let input = read_input::<QuestionAnswer>(with).map_err(|bad| Refusal::invalid(&bad))?;
    // Its time is over whether or not somebody has closed it by now.
    let is_late = question.until.is_some_and(|until| until <= now);
    // PLACEHOLDER(copy): the four sentences below
    if question.closed.is_some() || is_late {
        let say = "This question is answered.";
        return Err(Refusal::own(QuestionAnswerRefusal::Closed, say));
    }
    if question.basis != input.basis {
        let say = "The question changed since you read it.";
        return Err(Refusal::own(QuestionAnswerRefusal::Moved, say));
    }
    if !question.answerable {
        let say = "Only the desk can answer this.";
        return Err(Refusal::own(QuestionAnswerRefusal::NotKept, say));
    }
    let how = judge(question, &input.answer).ok_or_else(|| {
        let say = "This answer does not fit the question.";
        Refusal::own(QuestionAnswerRefusal::WrongAnswer, say).at("/with/answer".to_owned())
    })?;
    Ok(Plan::Close(Box::new(Closing {
        question: question.id.clone(),
        how,
        answer: input.answer,
    })))
}

/// How this answer closes the question, `None` when it does not fit. The task that opens the first
/// question of another type says here what fits it.
fn judge(question: &Question, answer: &AnswerBody) -> Option<QuestionClosedHow> {
    if answer.decision == Some(Decision::Deny) {
        return Some(QuestionClosedHow::Denied);
    }
    let Asks::Confirm(wants) = &question.asks else {
        return None;
    };
    let wants = wants.as_ref().as_ref()?;
    let taken = answer.option.as_ref()?;
    let option = wants.options.iter().find(|option| option.id == *taken)?;
    (option.with.is_none() && answer.decision.is_none()).then_some(QuestionClosedHow::Answered)
}

/// Judges `action.cancel`: only its sender takes an action back, and only before it changed
/// anything.
pub(super) fn cancel(world: &World, asked: &Asked, _: Value, _: Time) -> Result<Plan, Refusal> {
    let id = asked
        .new
        .on
        .as_deref()
        .and_then(|id| ActionId::new(id).ok());
    let row = id.and_then(|id| world.action.rows.get(&id));
    let row = row
        .filter(|row| row.action.by.as_ref() == Some(&asked.by))
        .ok_or_else(|| Refusal::common(CommonRefusal::NoObject))?;
    if row.waits.is_none() {
        let say = "This action has begun."; // PLACEHOLDER(copy)
        return Err(Refusal::own(ActionCancelRefusal::Begun, say));
    }
    Ok(Plan::CallOff(row.action.id.clone()))
}

/// What an answer or a cancel leads to, in the same step: one answer wins, and everybody sees whose.
pub(super) fn go_on(world: &mut World, plan: Plan, by: &Sender, now: Time, step: &mut Step) {
    match plan {
        Plan::Close(closing) => {
            let waiting = question::close(
                world,
                &closing.question,
                (closing.how.clone(), Some(by), Some(&closing.answer)),
                now,
                step,
            );
            match waiting {
                Some(action) if closing.option() == Some(YES) => begin(world, &action, step),
                Some(action) => settle(world, &action, called_off(), now, step),
                None => profile::answered(world, &closing.question, closing.option(), step),
            }
        }
        Plan::CallOff(action) => {
            call_off(
                world,
                &action,
                QuestionClosedHow::Cancelled,
                Some(by),
                now,
                step,
            );
        }
        Plan::Read(_) | Plan::Begin(_) | Plan::Ask(..) => {}
    }
}

fn called_off() -> Came {
    Came::Refused(Refusal::common(CommonRefusal::CalledOff))
}

/// The person said yes.
fn begin(world: &mut World, id: &ActionId, step: &mut Step) {
    let Some(mut row) = world.action.rows.get(id).cloned() else {
        return;
    };
    row.waits = None;
    row.action = Action {
        rev: row.action.rev + 1,
        waiting_for: None,
        question: None,
        ..row.action
    };
    let effect = row.effect.as_ref();
    step.effects
        .extend(effect.and_then(|effect| start_effect(id, effect)));
    save(world, row, step);
}

fn call_off(
    world: &mut World,
    id: &ActionId,
    how: QuestionClosedHow,
    by: Option<&Sender>,
    now: Time,
    step: &mut Step,
) {
    let waits = world.action.rows.get(id).and_then(|row| row.waits.clone());
    if let Some(KeptWait { question, .. }) = waits {
        question::close(world, &question, (how, by, None), now, step);
        settle(world, id, called_off(), now, step);
    }
}

/// Calls off what nobody answered in time.
pub(super) fn run_out(world: &mut World, now: Time, step: &mut Step) {
    let rows = world.action.rows.values();
    let late: Vec<ActionId> = rows
        .filter(|row| row.waits.as_ref().is_some_and(|waits| waits.until <= now))
        .map(|row| row.action.id.clone())
        .collect();
    for id in late {
        call_off(world, &id, QuestionClosedHow::TimedOut, None, now, step);
    }
}

/// Asks again what every waiting action asks. Where the facts changed, the question on the screen
/// does too, and an answer to the old one does not count. One whose action has ended is withdrawn.
pub(super) fn look_again(world: &mut World, now: Time, step: &mut Step) {
    let waits = |id: &ActionId| {
        world
            .action
            .rows
            .get(id)
            .is_some_and(|row| row.waits.is_some())
    };
    for id in question::open_of_actions(world, waits) {
        let how = (QuestionClosedHow::Withdrawn, None, None);
        question::close(world, &id, how, now, step);
    }
    let rows = world.action.rows.values();
    let waiting: Vec<(QuestionId, Asks)> = rows
        .filter_map(|row| {
            let waits = row.waits.as_ref()?;
            let AsksFirst::Of(asking) = built(&row.action.action)?.asks else {
                return None;
            };
            let asking = asking(world, &row.action)?;
            Some((waits.question.clone(), asking.wants()))
        })
        .collect();
    for (id, asks) in waiting {
        question::change(world, &id, asks, step);
    }
}

/// The actions of this name on this object that have not ended. One that `waits` has begun nothing.
pub(in crate::core) fn open_rows<'a>(
    world: &'a World,
    action: &'a str,
    on: &'a str,
) -> impl Iterator<Item = &'a KeptAction> {
    unsure_rows(world, action, on).filter(|row| !super::is_settled(&row.action))
}

/// The same with those of which nobody knows what became of them. The facts may say it later.
pub(in crate::core) fn unsure_rows<'a>(
    world: &'a World,
    action: &'a str,
    on: &'a str,
) -> impl Iterator<Item = &'a KeptAction> {
    world.action.rows.values().filter(move |row| {
        (!super::is_settled(&row.action) || row.action.outcome == Outcome::Unknown)
            && row.action.action == action
            && row.action.on.as_deref() == Some(on)
    })
}
