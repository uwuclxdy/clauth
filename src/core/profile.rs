//! What the core decides about profiles: a login or a key with its settings.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{Change, Step, World, action::Refusal, host, usage};
use crate::types::{
    action::ActionId,
    common::{
        Allowed, Builder, Can, CommonRefusal, Extra, Given, Harness, Id, Json, Kind, Named, Number,
        Object, Time, YesNoUnknown, field, read_input,
    },
    private::{KeptEffect, MayRepeat, NoteWrite, ProfileEntry},
    profile::{
        Profile, ProfileAvailable, ProfileId, ProfileLoginState, ProfileLoginStatus,
        ProfileSetNote, ProfileType,
    },
};

/// The effect that writes a note into `profiles.toml`.
pub(super) const WRITE_NOTE: &str = "profile.write_note";

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    /// The profiles as the person's file has them.
    entries: BTreeMap<ProfileId, ProfileEntry>,
    /// The objects that clients see.
    pub shown: BTreeMap<ProfileId, Profile>,
    /// The revisions that a profile has at least when it comes, or comes back.
    pub revs: host::Revs,
    /// Which look into the file `entries` come from. They come back in any order.
    look: u64,
    /// When the date changes next, while a profile has a date that can pass.
    next_day: Option<Time>,
}

impl Part {
    /// The name of a profile and the percent at which its alert rings.
    pub(super) fn alert_line(&self, profile: &ProfileId) -> Option<(&str, Number)> {
        let entry = self.entries.get(profile)?;
        Some((entry.name.as_str(), entry.alert_at?))
    }

    /// The profiles as the person's file had them last.
    pub fn entries(&self) -> Vec<ProfileEntry> {
        self.entries.values().cloned().collect()
    }

    /// The entry of one profile, as the person's file has it.
    pub(super) fn entry(&self, profile: &ProfileId) -> Option<&ProfileEntry> {
        self.entries.get(profile)
    }
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// The write of a note came back.
    NoteWritten {
        action: ActionId,
        result: NoteWrite,
        /// What the file held then, where it could be read: a person may have changed more.
        profiles: Option<Vec<ProfileEntry>>,
        /// The later look has the higher number.
        look: u64,
    },
    /// Nobody can say whether the note was written.
    NoteLost { action: ActionId },
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    WriteNote {
        action: ActionId,
        profile: ProfileId,
        note: Option<String>,
        /// What the note has to be before.
        expected: Given<String>,
    },
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    // At the start everything comes from where it is kept.
    let mut tell: fn(Object) -> Change = Change::Saved;
    let now = event.entered().0;
    match event {
        super::Event::Host(entered) => {
            if let host::Event::Started(started) = &entered.event {
                tell = Change::Shown;
                world.profile.revs = started.revs.clone();
                take(world, &started.profiles, started.look, now, step);
            }
        }
        super::Event::Profile(entered) => {
            if let Event::NoteWritten {
                profiles: Some(profiles),
                look,
                ..
            } = &entered.event
                && *look >= world.profile.look
            {
                take(world, profiles, *look, now, step);
            }
        }
        super::Event::Usage(_) | super::Event::Slot(_) => {}
        _ => return,
    }
    show(world, tell, now, step);
}

/// When a date of a plan can be past.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    world.profile.next_day
}

fn take(world: &mut World, entries: &[ProfileEntry], look: u64, now: Time, step: &mut Step) {
    world.profile.look = look;
    world.profile.entries = entries
        .iter()
        .map(|entry| (entry.id.clone(), entry.clone()))
        .collect();
    usage::follow_profiles(world, now, step);
}

/// Builds every profile again and tells those that came out different.
fn show(world: &mut World, tell: fn(Object) -> Change, now: Time, step: &mut Step) {
    let mut entries = world.profile.entries.values();
    let has_date = entries.any(|entry| entry.plan_ends.or(entry.plan_renews).is_some());
    world.profile.next_day = has_date.then(|| world.usage.next_day(now)).flatten();
    let mut shown = BTreeMap::new();
    for entry in world.profile.entries.values() {
        let before = world.profile.shown.get(&entry.id);
        let rev = before.map_or_else(
            || world.profile.revs.of(&Kind::Profile, entry.id.as_str()),
            |profile| profile.rev,
        );
        let mut profile = build(world, entry, now, rev);
        if before != Some(&profile) {
            if before.is_some() {
                profile.rev += 1;
            }
            step.changes.push(tell(profile.clone().into()));
        }
        shown.insert(entry.id.clone(), profile);
    }
    for (id, gone) in &world.profile.shown {
        if !shown.contains_key(id) {
            let revs = &mut world.profile.revs;
            revs.keep(&Kind::Profile, id.as_str(), gone.rev + 1);
            step.changes.push(Change::Deleted {
                kind: Kind::Profile,
                id: id.clone().into(),
            });
        }
    }
    world.profile.shown = shown;
}

/// The object of a profile. What nobody reads yet is named in `unknown`.
fn build(world: &World, entry: &ProfileEntry, now: Time, rev: u64) -> Profile {
    let usage = world.usage.view(entry, now);
    let has_account = usage.account.is_some();
    let slot = world.slot.home_claude.as_ref();
    let in_slots = slot
        .filter(|slot| slot.profiles.contains(&entry.id))
        .map(|slot| slot.id.clone());
    let profile = Builder::new(|unknown| Profile {
        id: entry.id.clone(),
        rev,
        name: entry.name.clone(),
        harness: entry.harness.clone(),
        provider: provider_of(entry.harness.as_ref()),
        service: None,
        service_id: None,
        r#type: ProfileType::Login,
        endpoint: None,
        login: ProfileLoginStatus {
            state: ProfileLoginState::Unknown,
            say: None,
            since: None,
            expires_at: None,
            fix: None,
            extra: Extra::default(),
        },
        account: usage.account,
        preset: None,
        in_slots: in_slots.into_iter().collect(),
        in_chains: None,
        headline: usage.headline,
        usage: usage.usage,
        buys: None,
        available: ProfileAvailable {
            is: YesNoUnknown::Unknown,
            why: None,
            say: None,
            until: None,
            extra: Extra::default(),
        },
        resets: usage.resets,
        reading: usage.reading,
        sessions: None,
        seats: None,
        free_until: None,
        note: entry.note.clone(),
        disabled: false,
        preferred_days: None,
        preferred: None,
        models: None,
        can: Can(BTreeMap::from([(
            "profile.set_note".to_owned(),
            Allowed::Yes,
        )])),
        unknown,
        extra: Extra::default(),
    })
    .unread(field!(Profile, endpoint))
    .partly_unread(field!(Profile, usage))
    .unread(field!(Profile, sessions));
    if has_account {
        profile.build()
    } else {
        profile.unread(field!(Profile, account)).build()
    }
}

/// The vendor that a harness signs in with by itself.
pub(super) fn provider_of(harness: Option<&Harness>) -> Named {
    let (id, name) = match harness {
        Some(Harness::Claude) => ("prov_anthropic", "Anthropic"),
        Some(Harness::Codex) => ("prov_openai", "OpenAI"),
        Some(Harness::Agy) => ("prov_google", "Google"),
        Some(Harness::Unlisted(_)) | None => ("prov_unknown", "unknown"),
    };
    Named {
        id: Id::new(id).expect("the literals are ids"),
        name: name.to_owned(),
        extra: Extra::default(),
    }
}

/// What `profile.set_note` has to do for this profile.
pub(super) fn set_note(
    profile: &ProfileId,
    with: Value,
    expect: Option<&Json>,
) -> Result<KeptEffect, Refusal> {
    let input = read_input::<ProfileSetNote>(with).map_err(|bad| Refusal::invalid(&bad))?;
    let mut with = Json::new();
    with.insert("profile".to_owned(), profile.as_str().into());
    with.insert("note".to_owned(), input.note.into());
    if let Some(expected) = expect.and_then(|expect| expect.get("note")) {
        with.insert("expected".to_owned(), expected.clone());
    }
    Ok(KeptEffect {
        name: WRITE_NOTE.to_owned(),
        may_repeat: MayRepeat::Yes,
        with,
    })
}

/// The write that a kept effect stands for, `None` for one that this build cannot read.
pub(super) fn write_note(action: &ActionId, with: &Json) -> Option<Effect> {
    let text = |value: &Value| value.as_str().map(ToOwned::to_owned);
    Some(Effect::WriteNote {
        action: action.clone(),
        profile: ProfileId::new(with.get("profile")?.as_str()?).ok()?,
        note: with.get("note").and_then(text),
        expected: match with.get("expected") {
            None => Given::LeftOut,
            Some(expected) => text(expected).map_or(Given::Null, Given::Value),
        },
    })
}

/// Why a note that could not be written was refused.
pub(super) fn why_not(result: NoteWrite) -> Option<Refusal> {
    match result {
        NoteWrite::Written => None,
        NoteWrite::NoProfile => Some(Refusal::common(CommonRefusal::NoObject)),
        NoteWrite::Moved => Some(Refusal::common(CommonRefusal::Moved)),
        NoteWrite::Unreadable => Some(Refusal::common(CommonRefusal::WrongState)),
        NoteWrite::NotSaved => Some(Refusal::common(CommonRefusal::NotSaved)),
    }
}
