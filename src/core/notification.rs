//! What the core decides about what a person is told, once.

use std::collections::BTreeMap;

use super::{Change, Step, World, host};
use crate::types::{
    common::{Extra, Kind, Time},
    notification::{Notification, NotificationId, NotificationType, NotificationWeight},
    profile::ProfileId,
};

/// The newest that stand. An older one goes.
const NEWEST: usize = 100;

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    /// By time and id, so the oldest comes first.
    shown: BTreeMap<(Time, NotificationId), Notification>,
    /// Counts those of this process: several can come at one moment.
    count: u64,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    let super::Event::Host(entered) = event else {
        return;
    };
    if let host::Event::Started(started) = &entered.event {
        for kept in &started.kept.notifications {
            let mut kept = kept.clone();
            let seen = started.revs.of(&Kind::Notification, kept.id.as_str());
            kept.rev = kept.rev.max(seen);
            step.changes.push(Change::Shown(kept.clone().into()));
            let key = (kept.at, kept.id.clone());
            world.notification.shown.insert(key, kept);
        }
    }
}

/// Tells that a profile is near a limit, and says under which id.
pub(super) fn limit_near(
    world: &mut World,
    profile: &ProfileId,
    say: &str,
    now: Time,
    step: &mut Step,
) -> String {
    let Part { shown, count } = &mut world.notification;
    *count += 1;
    let id = format!("nt_{}_{count}", now.as_millis());
    let notification = Notification {
        id: NotificationId::new(&id).expect("numbers are an id"),
        rev: 1,
        r#type: NotificationType::LimitNear,
        at: now,
        say: say.to_owned(),
        title: None,
        session: None,
        profile: Some(profile.clone()),
        project: None,
        service: None,
        url: None,
        incident: None,
        weight: Some(NotificationWeight::Soon),
        can: None,
        extra: Extra::default(),
    };
    step.changes
        .push(Change::Saved(notification.clone().into()));
    shown.insert((now, notification.id.clone()), notification);
    while shown.len() > NEWEST {
        if let Some(((_, id), _)) = shown.pop_first() {
            delete(id, step);
        }
    }
    id
}

/// Takes one away whose cause is over.
pub(super) fn drop_one(world: &mut World, id: &str, step: &mut Step) {
    let shown = &mut world.notification.shown;
    let key = shown
        .keys()
        .find(|(_, other)| other.as_str() == id)
        .cloned();
    if let Some(key) = key {
        shown.remove(&key);
        delete(key.1, step);
    }
}

fn delete(id: NotificationId, step: &mut Step) {
    step.changes.push(Change::Deleted {
        kind: Kind::Notification,
        id: id.into(),
    });
}
