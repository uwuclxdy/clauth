//! What the core decides about sessions: conversations and their states. So far: which profile a
//! start takes.

use serde_json::Value;

use super::{
    World,
    action::{Asked, Plan, Refusal},
    item::masked,
    profile,
};
use crate::types::{
    common::{
        Builder, Can, Extra, Harness, Launch, Reach, Taken, TakenWhy, Time, WayIn, field,
        read_input, spelled,
    },
    item::ItemId,
    private::chat::{Chat, Words},
    profile::ProfileId,
    session::{
        Pick, Said, SaidWho, Session, SessionCameFrom, SessionCameFromHow, SessionContext,
        SessionId, SessionMarks, SessionNamedBy, SessionRole, SessionState, SessionStateIs,
        SessionTry, SessionTryRefusal, SessionTryResult,
    },
};

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part;

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

pub(super) fn step(_: &mut World, _: &super::Event, _: &mut super::Step) {}

/// Works out what a start would take: `session.try`. It is never stored.
pub(super) fn try_out(world: &World, _: &Asked, with: Value, _: Time) -> Result<Plan, Refusal> {
    let input = read_input::<SessionTry>(with).map_err(|bad| Refusal::invalid(&bad))?;
    let result = SessionTryResult {
        taken: take(world, &input.spec)?,
        modes: None,
        model: None,
        effort: None,
        mode: None,
        would_ask: None,
        extra: Extra::default(),
    };
    let result = serde_json::to_value(result).unwrap_or_default();
    Ok(Plan::Read(
        result.as_object().cloned().unwrap_or_default().into(),
    ))
}

/// The profile that a start with this launch takes now, and why.
pub(super) fn take(world: &World, launch: &Launch) -> Result<Taken, Refusal> {
    let is_picked =
        launch.chain.is_some() || launch.job_kind.is_some() || launch.auto == Some(true);
    let (profile, why) = match &launch.profile {
        Some(profile) => (Some(profile.clone()), TakenWhy::Chosen),
        // Chains and kinds of work pick nobody yet.
        None if is_picked => (None, TakenWhy::Order),
        None => (
            in_slot(world, Harness::meant(launch.harness.as_ref())),
            TakenWhy::Slot,
        ),
    };
    // PLACEHOLDER(copy): the sentences below
    let profile = profile.ok_or_else(|| {
        let say = "No profile can take this start.";
        Refusal::own(SessionTryRefusal::NothingFits, say)
    })?;
    let shown = world.profile.shown.get(&profile);
    let fits =
        |harness: &Harness| shown.is_some_and(|shown| shown.harness.as_ref() == Some(harness));
    let is_usable = shown.is_some_and(|shown| !shown.disabled)
        && launch.harness.as_ref().is_none_or(fits)
        && profile::has_login(world, &profile)
        && !profile::is_leaving(world, &profile);
    if profile::is_login_dead(world, &profile) {
        let say = "The profile's login no longer works.";
        return Err(Refusal::own(SessionTryRefusal::LoginDead, say));
    }
    if !is_usable {
        let say = "The profile can't be used.";
        return Err(Refusal::own(SessionTryRefusal::ProfileUnusable, say));
    }
    let say = match why {
        TakenWhy::Chosen => "The profile you named.",
        _ => "The profile a plain start uses.",
    };
    Ok(Taken {
        profile,
        model: None,
        why: Some(why),
        say: say.to_owned(),
        left_out: None,
        capacity: None,
        extra: Extra::default(),
    })
}

/// The profile that a plain start of this harness uses.
fn in_slot(world: &World, harness: &Harness) -> Option<ProfileId> {
    match harness {
        Harness::Claude => world.slot.of_claude().cloned(),
        _ => None,
    }
}

/// The most signs of a title, and of the words on a card.
const WORDS: usize = 200;

/// The words as a card shows them: masked first, so that no cut leaves half a secret, then its
/// hidden signs written out, in at most 200 signs.
pub fn for_card(text: &str) -> String {
    spelled(&masked(text.trim())).chars().take(WORDS).collect()
}

/// The session of a chat, as far as its files tell. What only a running process knows is named in
/// `unknown`.
pub fn of_chat(chat: &Chat) -> Option<Session> {
    let card = &chat.card;
    let id = SessionId::new(chat.id.clone()).ok()?;
    let item = |id: &str| ItemId::new(id).ok();
    let said = |words: &Words| Said {
        who: if words.is_person {
            SaidWho::Person
        } else {
            SaidWho::Agent
        },
        text: words.text.clone(),
        at: words.at,
        item: item(&words.item),
        extra: Extra::default(),
    };
    let live = |word: &str| {
        (!word.is_empty()).then(|| Pick {
            live: Some(word.to_owned()),
            live_name: None,
            picked: None,
            picked_name: None,
            by: None,
            from: None,
            extra: Extra::default(),
        })
    };
    let first = card.first.as_ref();
    let title = card.title.clone();
    let named_by = match (&title, card.is_named) {
        (Some(_), true) => SessionNamedBy::Person,
        (Some(_), false) => SessionNamedBy::Harness,
        (None, _) => SessionNamedBy::FirstWords,
    };
    let title = title.or_else(|| first.map(|words| words.text.clone()));
    let came_from = card.fork.as_ref().and_then(|(session, last)| {
        Some(SessionCameFrom {
            session: SessionId::new(session.clone()).ok()?,
            how: SessionCameFromHow::Fork,
            item: item(last),
            extra: Extra::default(),
        })
    });
    let since = chat.active()?;
    let builder = Builder::new(|unknown| Session {
        id,
        rev: chat.rev,
        as_of: Some(since),
        harness: Harness::Claude,
        harness_id: Some(chat.name.clone()),
        role: if chat.parent.is_some() {
            SessionRole::Subagent
        } else {
            SessionRole::Main
        },
        parent: chat
            .parent
            .as_ref()
            .and_then(|parent| SessionId::new(parent.clone()).ok()),
        parent_call: card.call.as_deref().and_then(item),
        went_on: None,
        by: None,
        cause: None,
        came_from,
        attended: card.by_program.map(|by_program| !by_program),
        title: title.unwrap_or_default(),
        named_by: Some(named_by),
        project: None,
        job: None,
        folder: card.folder.clone(),
        live_folder: None,
        branch: Some(card.branch.clone()).filter(|branch| !branch.is_empty()),
        profile: None,
        taken: None,
        waits_for_capacity: None,
        state: SessionState {
            is: SessionStateIs::Unknown,
            since,
            questions: None,
            only_desk: None,
            extra: Extra::default(),
        },
        now: None,
        retry: None,
        stopped: None,
        on_limit: None,
        plan: None,
        context: (card.context > 0).then(|| SessionContext {
            used: card.context,
            window: None,
            parts: None,
            compacting: None,
            extra: Extra::default(),
        }),
        model: live(&chat.known.model),
        effort: live(&chat.known.effort),
        mode: live(&chat.known.mode),
        modes: None,
        usage: None,
        waiting_messages: None,
        helpers: None,
        commands: None,
        changes: None,
        goal: None,
        agent_type: card.agent.clone(),
        first: first.map(said),
        last: card.last.as_ref().map(said),
        marks: SessionMarks {
            pinned: false,
            archived: false,
            extra: Extra::default(),
        },
        unread: None,
        started: card.started,
        ended: None,
        last_active: Some(since),
        runs: Vec::new(),
        more_live: None,
        delegate: None,
        launch: None,
        reach: Reach {
            by: vec![WayIn::File],
            terminal: None,
            extra: Extra::default(),
        },
        left: None,
        rights: None,
        readable: Some(true),
        can: Can::default(),
        unknown,
        extra: Extra::default(),
    });
    let session = builder
        .unread(field!(Session, project))
        .unread(field!(Session, profile))
        .unread(field!(Session, usage))
        .unread(field!(Session, runs))
        .unread(field!(Session, stopped))
        .unread(field!(Session, ended));
    Some(session.build())
}
