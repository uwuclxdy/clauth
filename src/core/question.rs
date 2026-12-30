//! What the core decides about questions: each is kept until long after its answer, so a late one
//! never meets another question than the one that was on the screen.

use std::collections::BTreeMap;

use super::{Change, Step, World, action::Asking, host};
use crate::types::{
    action::ActionId,
    common::{Extra, Id, Kind, Right, Sender, Time},
    question::{
        AnswerBody, Asks, Question, QuestionAbout, QuestionBy, QuestionClosed, QuestionClosedHow,
        QuestionId,
    },
};

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    all: BTreeMap<QuestionId, Question>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    if let super::Event::Host(entered) = event
        && let host::Event::Started(started) = &entered.event
    {
        for question in &started.kept.questions {
            let all = &mut world.question.all;
            all.insert(question.id.clone(), question.clone());
        }
        for login in &started.logins {
            super::profile::ask_about_unplaced(world, login, entered.wall, step);
        }
        super::profile::withdraw_orphans(world, entered.wall, step);
    }
}

/// Tells what every question was, once clients know the actions.
pub(super) fn show(world: &World, step: &mut Step) {
    let all = world.question.all.values();
    step.changes
        .extend(all.map(|question| Change::Shown(question.clone().into())));
}

/// A question that nobody has answered.
pub(super) fn new(id: QuestionId, by: QuestionBy, asking: &Asking, now: Time) -> Question {
    let (kind, about) = asking.about.clone();
    Question {
        asks: asking.wants(),
        id,
        rev: 1,
        basis: 1,
        as_of: None,
        right: asking.right.clone(),
        by,
        action: None,
        session: None,
        about: Some(QuestionAbout {
            kind,
            id: about,
            extra: Extra::default(),
        }),
        title: Some(asking.title.clone()),
        at: now,
        until: None,
        step: None,
        from: None,
        answerable: true,
        r#ref: None,
        short: None,
        risk: None,
        closed: None,
        extra: Extra::default(),
    }
}

pub(super) fn find<'a>(world: &'a World, id: &str) -> Option<&'a Question> {
    world.question.all.get(&QuestionId::new(id).ok()?)
}

/// What a caller needs to answer it.
pub(super) fn right_of<'a>(world: &'a World, id: &str) -> Option<&'a Right> {
    find(world, id).map(|question| &question.right)
}

/// Every question whose id begins so, the oldest first.
pub(super) fn all_with<'a>(world: &'a World, beginning: &str) -> Vec<&'a Question> {
    let all = world.question.all.values();
    let mut all: Vec<_> = all
        .filter(|question| question.id.as_str().starts_with(beginning))
        .collect();
    all.sort_by_key(|question| question.at);
    all
}

/// The open ones of them about this object, each with the part of its id behind the beginning and
/// before the last point.
pub(super) fn open_with(world: &World, beginning: &str, about: &Id) -> Vec<(QuestionId, String)> {
    let all = all_with(world, beginning).into_iter();
    all.filter(|question| {
        let is_about = question.about.as_ref().is_some_and(|its| its.id == *about);
        question.closed.is_none() && is_about
    })
    .filter_map(|question| {
        let (name, _) = question
            .id
            .as_str()
            .strip_prefix(beginning)?
            .rsplit_once('.')?;
        Some((question.id.clone(), name.to_owned()))
    })
    .collect()
}

/// The open questions of actions that no longer wait.
pub(super) fn open_of_actions(world: &World, waits: impl Fn(&ActionId) -> bool) -> Vec<QuestionId> {
    let open = world.question.all.values().filter(|question| {
        let action = question.action.as_ref();
        question.closed.is_none() && action.is_some_and(|action| !waits(action))
    });
    open.map(|question| question.id.clone()).collect()
}

/// Writes a question down.
pub(super) fn put(world: &mut World, question: Question, step: &mut Step) {
    step.changes.push(Change::Saved(question.clone().into()));
    world.question.all.insert(question.id.clone(), question);
}

/// Asks the same question about facts that changed. Its `basis` grows, and only then.
pub(super) fn change(world: &mut World, id: &QuestionId, asks: Asks, step: &mut Step) {
    let before = world.question.all.get(id);
    if let Some(before) = before.filter(|before| before.closed.is_none() && before.asks != asks) {
        let question = Question {
            asks,
            rev: before.rev + 1,
            basis: before.basis + 1,
            ..before.clone()
        };
        put(world, question, step);
    }
}

/// Closes a question, and says which action waited for it. One that is closed stays as it is.
pub(super) fn close(
    world: &mut World,
    id: &QuestionId,
    (how, by, answer): (QuestionClosedHow, Option<&Sender>, Option<&AnswerBody>),
    now: Time,
    step: &mut Step,
) -> Option<ActionId> {
    let mut question = world.question.all.get(id)?.clone();
    if question.closed.is_some() {
        return None;
    }
    question.rev += 1;
    question.closed = Some(QuestionClosed {
        how,
        by: by.cloned(),
        at: now,
        answer: answer.cloned(),
        extra: Extra::default(),
    });
    let action = question.action.clone();
    put(world, question, step);
    action
}

/// Forgets the questions that were closed before this time.
pub(super) fn forget_before(world: &mut World, time: Time, step: &mut Step) {
    world.question.all.retain(|id, question| {
        let is_old = question
            .closed
            .as_ref()
            .is_some_and(|closed| closed.at < time);
        if is_old {
            step.changes.push(Change::Deleted {
                kind: Kind::Question,
                id: id.clone().into(),
            });
        }
        !is_old
    });
}
