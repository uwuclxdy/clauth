//! What the core decides about sessions: conversations and their states. So far: which profile a
//! start takes.

use serde_json::Value;

use super::{
    World,
    action::{Asked, Plan, Refusal},
    profile,
};
use crate::types::{
    common::{Extra, Harness, Launch, Taken, TakenWhy, Time, read_input},
    profile::ProfileId,
    session::{SessionTry, SessionTryRefusal, SessionTryResult},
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
