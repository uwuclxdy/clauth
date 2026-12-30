//! What the core decides about slots: places that use a profile by themselves.

use super::{Change, Step, World, host, profile};
use crate::types::{
    common::{Can, Extra, Harness, Kind},
    profile::ProfileId,
    slot::{Slot, SlotId, SlotType},
};

/// The slot of a plain `claude`.
pub const HOME_CLAUDE: &str = "home:claude";

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    /// What a plain `claude` signs in with.
    pub home_claude: Option<Slot>,
}

impl Part {
    /// The profile that a plain `claude` uses.
    pub fn of_claude(&self) -> Option<&ProfileId> {
        self.home_claude.as_ref()?.profiles.first()
    }
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// A test puts a profile into the home of Claude Code.
    #[cfg(feature = "seams")]
    Seeded { profile: Option<ProfileId> },
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    match event {
        super::Event::Host(entered) => {
            if let host::Event::Started(started) = &entered.event {
                let slot = begin(started);
                step.changes.push(Change::Shown(slot.clone().into()));
                world.slot.home_claude = Some(slot);
            }
        }
        // A deleted profile is in no slot any more, before its table goes.
        super::Event::Profile(entered) => {
            if let profile::Event::Deleting {
                profile,
                done: profile::Deleted::PutAway,
                ..
            } = &entered.event
                && let Some(slot) = &mut world.slot.home_claude
                && slot.profiles.contains(profile)
            {
                slot.profiles.retain(|one| one != profile);
                slot.rev += 1;
                step.changes.push(Change::Saved(slot.clone().into()));
            }
        }
        #[cfg(feature = "seams")]
        super::Event::Slot(entered) => {
            let Event::Seeded { profile } = &entered.event;
            if let Some(slot) = &mut world.slot.home_claude {
                slot.profiles = profile.iter().cloned().collect();
                slot.rev += 1;
                step.changes.push(Change::Saved(slot.clone().into()));
            }
        }
        _ => {}
    }
}

/// The slot as it was kept, or an empty one.
fn begin(started: &host::Started) -> Slot {
    let seen = started.revs.of(&Kind::Slot, HOME_CLAUDE);
    let kept = started
        .kept
        .slots
        .iter()
        .find(|slot| slot.id.as_str() == HOME_CLAUDE);
    if let Some(slot) = kept {
        return Slot {
            rev: slot.rev.max(seen),
            ..slot.clone()
        };
    }
    Slot {
        id: SlotId::new(HOME_CLAUDE).expect("the literal is an id"),
        rev: seen,
        r#type: SlotType::Home,
        name: "Claude Code".to_owned(),
        harness: Some(Harness::Claude),
        provider: None,
        service: None,
        profiles: Vec::new(),
        resting: None,
        chain: None,
        next: None,
        off: None,
        pending: None,
        sessions: None,
        can: Can::default(),
        extra: Extra::default(),
    }
}
