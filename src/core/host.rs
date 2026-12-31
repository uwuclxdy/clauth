//! What the core decides about this computer and clauth on it.

use std::collections::{BTreeMap, BTreeSet};

use super::{Change, Step, World, item};
use crate::types::{
    action::ActionId,
    common::{Extra, Kind, OpenEnum, Time},
    host::{Host, HostAwake, HostCounts, HostId, HostReading, HostState},
    private::{Config, Kept, LoginSeen},
    profile::ProfileId,
};

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    pub host: Option<Host>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// Time has passed. Its times stand in the [`Entered`](super::Entered) around it, as for every event.
    Tick,
    /// The first event of a world, which every domain takes its part of.
    Started(Box<Started>),
    /// The engine takes no new action from here on.
    LettingGo,
}

/// What a world begins with.
#[derive(Debug, Clone)]
pub struct Started {
    /// The id for a computer that has none yet.
    pub new_id: HostId,
    pub name: String,
    pub version: String,
    pub since: Time,
    /// Whether this host stays, and so cleans up.
    pub stays: bool,
    pub kept: Kept,
    pub config: Config,
    /// The number of the look into the person's files that `config` comes from.
    pub look: u64,
    /// What stands at the login of each profile. A host for one call may leave this out.
    pub logins: BTreeMap<ProfileId, LoginSeen>,
    /// The variables that nobody may set for a child.
    pub managed: Vec<String>,
    /// The revisions that clients have seen in this epoch, by kind and id. None goes back.
    pub revs: Revs,
    /// The time zone of this computer.
    pub zone: jiff::tz::TimeZone,
    /// Actions whose effect is on its way in this process: their outcome comes by itself.
    pub under_way: BTreeSet<ActionId>,
}

/// A revision for each kind and id.
#[derive(Debug, Clone, Default)]
pub struct Revs(pub BTreeMap<(String, String), u64>);

impl Revs {
    /// Remembers the one of an object that goes, for when it comes back.
    pub fn keep(&mut self, kind: &Kind, id: &str, rev: u64) {
        self.0
            .insert((kind.as_str().to_owned(), id.to_owned()), rev);
    }

    /// The one that an object has at least.
    pub fn of(&self, kind: &Kind, id: &str) -> u64 {
        self.0
            .get(&(kind.as_str().to_owned(), id.to_owned()))
            .copied()
            .unwrap_or(1)
    }
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

/// Lets this domain see an event.
pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    if let super::Event::Item(entered) = event
        && let item::Event::Reading(reading) = &entered.event
        && let Some(host) = &mut world.host.host
    {
        host.reading.clone_from(reading);
        host.rev += 1;
        step.changes.push(Change::Shown(host.clone().into()));
    }
    let super::Event::Host(entered) = event else {
        return;
    };
    match &entered.event {
        Event::Tick => {}
        Event::Started(started) => {
            let known = started.kept.hosts.first();
            let id = known.map_or_else(|| started.new_id.clone(), |host| host.id.clone());
            let host = Host {
                rev: started.revs.of(&Kind::Host, id.as_str()),
                id,
                name: known.map_or_else(|| started.name.clone(), |host| host.name.clone()),
                version: started.version.clone(),
                state: HostState::Running,
                update: None,
                awake: HostAwake {
                    kept: false,
                    why: None,
                    until: None,
                    rule: None,
                    extra: Extra::default(),
                },
                can: None,
                counts: HostCounts {
                    working: 0,
                    waiting: 0,
                    stopped: 0,
                    unread: None,
                    extra: Extra::default(),
                },
                up_since: Some(started.since),
                // Nobody looked yet, so nothing says that everything was read.
                reading: Some(HostReading {
                    done: 0,
                    of: 0,
                    extra: Extra::default(),
                }),
                extra: Extra::default(),
            };
            let object = host.clone().into();
            step.changes.push(if known.is_some() {
                Change::Shown(object)
            } else {
                Change::Saved(object)
            });
            world.host.host = Some(host);
        }
        Event::LettingGo => {
            if let Some(host) = &mut world.host.host {
                host.state = HostState::Stopping;
                host.rev += 1;
                step.changes.push(Change::Shown(host.clone().into()));
            }
        }
    }
}
