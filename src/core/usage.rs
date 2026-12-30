//! What the core decides about usage: the numbers of a profile that have a limit, a reset or a rest.

use std::collections::{BTreeMap, VecDeque};

use super::{Step, World, host};
use crate::types::{
    common::{Extra, Id, Number, Time},
    private::{Reading, Row, SeenWindow},
    profile::ProfileId,
    usage::{Usage, UsageFrom, UsageState, UsageType},
};

/// Two resets this close are the same window: a status line has whole seconds, other sources have
/// parts of them.
const SAME_WINDOW_S: i64 = 600;

/// The sessions whose last reading is remembered. A forgotten one is looked at once more, which
/// changes nothing.
const REMEMBERED: usize = 256;

/// The two windows of a subscription, with their lengths in seconds.
const SHORT: (&str, u64) = ("5h", 18_000);
const LONG: (&str, u64) = ("7d", 604_800);

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    /// What was read last, by profile.
    pub read: BTreeMap<ProfileId, Vec<Usage>>,
    /// The last reading of each session, the oldest first. A status line paints one again and
    /// again.
    seen: VecDeque<Reading>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// A status line shows these figures.
    Reading {
        reading: Reading,
        /// It lay in a file, because no engine took it.
        from_file: bool,
    },
    /// The chat was looked at. `at` is the time of its last reply; `None` when it has none, or when
    /// nothing proves whose chat it is.
    Dated { reading: Reading, at: Option<Time> },
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    /// Find out when the last reply of the reading's chat was written.
    ReadChatEnd { reading: Reading },
    /// Take away the file of this session, unless a status line left a newer reading there.
    ForgetFile { taken: Reading },
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    let (now, _) = event.entered();
    match event {
        super::Event::Host(entered) => match &entered.event {
            host::Event::Started(started) => {
                world.usage.read = started.kept.usage.clone();
                pass(world, now);
            }
            host::Event::Tick => {
                for profile in pass(world, now) {
                    save(world, profile, step);
                }
            }
            host::Event::LettingGo => {}
        },
        super::Event::Usage(entered) => match &entered.event {
            Event::Reading { reading, from_file } => {
                if !world.usage.seen.contains(reading) {
                    remember(world, reading);
                    step.effects.push(super::Effect::Usage(Effect::ReadChatEnd {
                        reading: reading.clone(),
                    }));
                } else if *from_file {
                    forget_file(reading, step);
                }
            }
            Event::Dated { reading, at } => {
                forget_file(reading, step);
                let profile = world.slot.of_claude().cloned();
                if let (Some(profile), Some(at)) = (profile, at) {
                    let usage = world.usage.read.entry(profile.clone()).or_default();
                    if fold(usage, reading, (*at).min(now), now) {
                        save(world, profile, step);
                    }
                }
            }
        },
        _ => {}
    }
}

/// The next reset of a window: the figure is no longer true then.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    world
        .usage
        .read
        .values()
        .flatten()
        .filter(|usage| usage.state == UsageState::Live)
        .filter_map(|usage| usage.resets_at)
        .min()
}

fn remember(world: &mut World, reading: &Reading) {
    let seen = &mut world.usage.seen;
    seen.retain(|older| older.session != reading.session);
    seen.push_back(reading.clone());
    if seen.len() > REMEMBERED {
        seen.pop_front();
    }
}

fn forget_file(reading: &Reading, step: &mut Step) {
    step.effects.push(super::Effect::Usage(Effect::ForgetFile {
        taken: reading.clone(),
    }));
}

fn save(world: &World, profile: ProfileId, step: &mut Step) {
    let usage = world.usage.read.get(&profile).cloned().unwrap_or_default();
    step.rows.push(Row::Usage { profile, usage });
}

/// Marks the windows whose reset has passed, and says whose they are.
fn pass(world: &mut World, now: Time) -> Vec<ProfileId> {
    let mut changed = Vec::new();
    for (profile, usage) in &mut world.usage.read {
        let mut passed = false;
        for usage in usage {
            if usage.state == UsageState::Live && usage.resets_at.is_some_and(|reset| reset <= now)
            {
                usage.state = UsageState::Refilled;
                passed = true;
            }
        }
        if passed {
            changed.push(profile.clone());
        }
    }
    changed
}

/// Puts a reading that was taken `at` that time over what is known, and says whether anything
/// changed.
pub(super) fn fold(usage: &mut Vec<Usage>, reading: &Reading, at: Time, now: Time) -> bool {
    let short = fold_window(usage, SHORT, reading.five_hour, at, now);
    let long = fold_window(usage, LONG, reading.seven_day, at, now);
    short || long
}

/// Inside one window the higher share stands, because usage never goes down in it.
fn fold_window(
    usage: &mut Vec<Usage>,
    (id, length_s): (&str, u64),
    seen: Option<SeenWindow>,
    at: Time,
    now: Time,
) -> bool {
    let window = seen.and_then(|seen| {
        let resets_at = Time::from_millis(seen.resets_at.checked_mul(1_000)?)?;
        Some((resets_at, SeenWindow::new(seen.used, 1.0)?.used))
    });
    let Some((resets_at, used)) = window.filter(|(resets_at, _)| *resets_at > now) else {
        return false;
    };
    let known = usage.iter_mut().find(|usage| usage.id.as_str() == id);
    if let Some(known) = known {
        if known.read_at.is_some_and(|read_at| read_at >= at) {
            return false;
        }
        let known_reset = known.resets_at.map_or(i64::MIN, Time::as_millis);
        let later = resets_at.as_millis().saturating_sub(known_reset);
        if later < -SAME_WINDOW_S * 1_000 {
            return false;
        }
        if later <= SAME_WINDOW_S * 1_000 {
            let before = known.used.map_or(0.0, Number::get);
            if used <= before {
                return false;
            }
        } else {
            known.resets_at = Some(resets_at);
        }
        known.used = Number::new(used);
        known.read_at = Some(at);
        known.from = Some(UsageFrom::Statusline);
        known.state = UsageState::Live;
        return true;
    }
    usage.push(Usage {
        id: Id::new(id).expect("the literals are ids"),
        r#type: UsageType::Window,
        name: id.to_owned(),
        unit: Some("percent".to_owned()),
        used: Number::new(used),
        left: None,
        of: None,
        length_s: Some(length_s),
        resets_at: Some(resets_at),
        expires_at: None,
        model: None,
        read_at: Some(at),
        from: Some(UsageFrom::Statusline),
        state: UsageState::Live,
        guessed: None,
        pace: None,
        text: None,
        extra: Extra::default(),
    });
    true
}

#[cfg(test)]
mod tests;
