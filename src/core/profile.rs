//! What the core decides about profiles: a login or a key with its settings.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    Change, ORDER, Step, World,
    action::{Asked, Asking, Came, Plan, Refusal, YES, open_rows},
    host, question, run, setting, usage,
};
use crate::types::{
    action::{Action, ActionId},
    common::{
        ActionDef, Allowed, Builder, Can, CommonRefusal, Extra, Harness, Id, Json, Kind, Named,
        Object, Right, Time, Words, YesNoUnknown, field, read_input,
    },
    private::{Config, ConfigKey, KeptEffect, LoginSeen, MayRepeat, ProfileEntry},
    profile::{
        Profile, ProfileAvailable, ProfileDelete, ProfileDeleteAsk, ProfileDeleteRefusal,
        ProfileId, ProfileLoginState, ProfileLoginStatus, ProfileRename, ProfileRenameRefusal,
        ProfileSetNote, ProfileType,
    },
    question::{Question, QuestionBy, QuestionClosedHow, QuestionId},
    run::RunId,
};

/// The effect that deletes a profile. Each of its steps may be done again.
pub(super) const DELETE: &str = "profile.delete";

/// The commands of clauth that no kind of object gives its name to. A profile with one of these
/// names could not be named on the command line.
const COMMANDS: [&str; 19] = [
    "start",
    "switch",
    "list",
    "resume",
    "login",
    "which",
    "status",
    "watch",
    "daemon",
    "mcp",
    "api",
    "completions",
    "help",
    "search",
    "config",
    "info",
    "jobs",
    "statusline",
    "rex",
];

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    /// The objects that clients see.
    pub shown: BTreeMap<ProfileId, Profile>,
    /// The revisions that a profile has at least when it comes, or comes back.
    pub revs: host::Revs,
    /// What stands at the login of each profile. One that is missing here was not looked at.
    logins: BTreeMap<ProfileId, LoginSeen>,
    /// The profiles whose login the vendor has ended.
    dead: BTreeSet<ProfileId>,
    /// When the date changes next, while a profile has a date that can pass.
    next_day: Option<Time>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// Somebody looked at the login of a profile.
    LoginSeen { profile: ProfileId, seen: LoginSeen },
    /// A step of a delete is done.
    Deleting {
        action: ActionId,
        profile: ProfileId,
        done: Deleted,
    },
    /// A test ends the login of a profile.
    #[cfg(feature = "seams")]
    Died { profile: ProfileId },
}

/// How far a delete has come.
#[derive(Debug, Clone)]
pub enum Deleted {
    /// Nobody finds the login any more.
    PutAway,
    /// Its table is out of the person's file.
    Nameless { config: Config, look: u64 },
    /// Nothing is left.
    Destroyed,
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    PutAway {
        action: ActionId,
        profile: ProfileId,
    },
    DropTable {
        action: ActionId,
        profile: ProfileId,
    },
    Destroy {
        action: ActionId,
        profile: ProfileId,
    },
    /// Settles a login that lies beside the store.
    SettleLogin {
        profile: ProfileId,
        run: RunId,
        take: bool,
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
                world.profile.logins.clone_from(&started.logins);
                usage::follow_profiles(world, now, step);
            }
        }
        super::Event::Profile(entered) => match &entered.event {
            Event::LoginSeen { profile, seen } => {
                ask_about_unplaced(world, (profile, seen), entered.wall, step);
                let logins = &mut world.profile.logins;
                logins.insert(profile.clone(), seen.clone());
            }
            Event::Deleting {
                action,
                profile,
                done,
            } => {
                if matches!(done, Deleted::Nameless { .. }) {
                    usage::follow_profiles(world, now, step);
                }
                if let Some(next) = after(action, profile, done) {
                    step.effects.push(super::Effect::Profile(next));
                }
            }
            #[cfg(feature = "seams")]
            Event::Died { profile } => {
                world.profile.dead.insert(profile.clone());
            }
        },
        super::Event::Setting(_) => usage::follow_profiles(world, now, step),
        super::Event::Usage(_) | super::Event::Slot(_) => {}
        _ => return,
    }
    show(world, tell, now, step);
    withdraw_orphans(world, now, step);
}

/// When a date of a plan can be past.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    world.profile.next_day
}

/// Builds every profile again and tells those that came out different.
fn show(world: &mut World, tell: fn(Object) -> Change, now: Time, step: &mut Step) {
    let mut entries = world.setting.config().profiles.iter();
    let has_date = entries.any(|entry| entry.plan_ends.or(entry.plan_renews).is_some());
    world.profile.next_day = has_date.then(|| world.usage.next_day(now)).flatten();
    let mut shown = BTreeMap::new();
    for entry in &world.setting.config().profiles {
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
    let (has_resets, has_reading) = (usage.resets.is_some(), usage.reading.is_some());
    let slot = world.slot.home_claude.as_ref();
    let in_slots = slot
        .filter(|slot| slot.profiles.contains(&entry.id))
        .map(|slot| slot.id.clone());
    let seen = world.profile.logins.get(&entry.id);
    // Whether one that is there still works, nobody has asked its vendor yet.
    let login = match seen {
        _ if is_login_dead(world, &entry.id) => ProfileLoginState::Dead,
        Some(LoginSeen {
            changed_at: None, ..
        }) => ProfileLoginState::Missing,
        _ => ProfileLoginState::Unknown,
    };
    let actions = [ProfileSetNote::ID, ProfileRename::ID, ProfileDelete::ID].into_iter();
    let profile = Builder::new(|unknown| Profile {
        id: entry.id.clone(),
        rev,
        name: entry.name.clone(),
        harness: Some(entry.harness.clone()),
        provider: provider_of(&entry.harness),
        service: None,
        service_id: None,
        r#type: ProfileType::Login,
        endpoint: None,
        login: ProfileLoginStatus {
            state: login,
            say: None,
            since: seen.and_then(|seen| seen.changed_at),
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
        disabled: entry.disabled,
        preferred_days: None,
        preferred: None,
        models: None,
        can: Can(actions.map(|id| (id.to_owned(), Allowed::Yes)).collect()),
        unknown,
        extra: Extra::default(),
    })
    .unread(field!(Profile, endpoint))
    .partly_unread(field!(Profile, usage))
    .unread(field!(Profile, sessions))
    .partly_unread(field!(Profile, r#type, kept))
    .unread(field!(Profile, preset))
    .unread(field!(Profile, in_chains))
    .unread(field!(Profile, seats))
    .unread(field!(Profile, free_until))
    .unread(field!(Profile, preferred_days))
    .unread(field!(Profile, preferred))
    .unread(field!(Profile, models));
    let may_be_there = [
        (has_account, field!(Profile, account)),
        (has_resets, field!(Profile, resets)),
        (has_reading, field!(Profile, reading)),
    ];
    may_be_there
        .into_iter()
        .filter(|(is_there, _)| !is_there)
        .fold(profile, |profile, (_, field)| profile.unread(field))
        .build()
}

/// The vendor that a harness signs in with by itself.
pub(super) fn provider_of(harness: &Harness) -> Named {
    let (id, name) = match harness {
        Harness::Claude => ("prov_anthropic", "Anthropic"),
        Harness::Codex => ("prov_openai", "OpenAI"),
        Harness::Agy => ("prov_google", "Google"),
        Harness::Unlisted(_) => ("prov_unknown", "unknown"),
    };
    Named {
        id: Id::new(id).expect("the literals are ids"),
        name: name.to_owned(),
        extra: Extra::default(),
    }
}

/// Whether a login of this profile lies in its store.
pub(super) fn has_login(world: &World, profile: &ProfileId) -> bool {
    let seen = world.profile.logins.get(profile);
    seen.is_some_and(|seen| seen.changed_at.is_some())
}

pub(super) fn is_login_dead(world: &World, profile: &ProfileId) -> bool {
    world.profile.dead.contains(profile)
}

/// Whether the profile is being deleted: somebody said yes, and it is not done yet.
pub(super) fn is_leaving(world: &World, profile: &ProfileId) -> bool {
    open_rows(world, ProfileDelete::ID, profile.as_str()).any(|row| row.waits.is_none())
}

/// What `profile.set_note`, `profile.rename` and `profile.delete` have to do.
pub(super) fn plan(world: &World, asked: &Asked, with: Value, _: Time) -> Result<Plan, Refusal> {
    let new = &asked.new;
    let profile = new.on.as_ref().and_then(|id| ProfileId::new(id).ok());
    let profile = profile
        .and_then(|id| world.profile.shown.get(&id))
        .ok_or_else(|| Refusal::common(CommonRefusal::NoObject))?;
    let leaving = || {
        let say = "This profile is being deleted."; // PLACEHOLDER(copy)
        Refusal::common(CommonRefusal::WrongState).saying(say)
    };
    if is_leaving(world, &profile.id) {
        return Err(leaving());
    }
    super::action::expect_of(profile, &Kind::Profile, new, &with)?;
    let key = |key: &str| ConfigKey {
        profile: Some(profile.id.clone()),
        key: key.to_owned(),
    };
    match new.action.as_str() {
        ProfileSetNote::ID => {
            let input = read_input::<ProfileSetNote>(with).map_err(|bad| Refusal::invalid(&bad))?;
            let note = input.note.into();
            Ok(Plan::Begin(setting::write(
                world,
                new,
                key("note"),
                note,
                false,
            )))
        }
        ProfileRename::ID => {
            let input = read_input::<ProfileRename>(with).map_err(|bad| Refusal::invalid(&bad))?;
            let name = input.name.trim();
            if !is_name(name) {
                let say = "This name can't be used."; // PLACEHOLDER(copy)
                let refusal = Refusal::own(ProfileRenameRefusal::NameInvalid, say);
                return Err(refusal.at("/with/name".to_owned()));
            }
            let others = world.profile.shown.values();
            let mut others = others.filter(|other| other.id != profile.id);
            if others.any(|other| other.name.eq_ignore_ascii_case(name)) {
                return Err(name_taken());
            }
            // The file is asked once more when it is written, after a crash too.
            Ok(Plan::Begin(setting::write(
                world,
                new,
                key("name"),
                name.into(),
                true,
            )))
        }
        _ => {
            read_input::<ProfileDelete>(with).map_err(|bad| Refusal::invalid(&bad))?;
            if profile.r#type == ProfileType::PoolMember {
                let say = "Its gateway or proxy holds this profile."; // PLACEHOLDER(copy)
                return Err(Refusal::own(ProfileDeleteRefusal::PoolMember, say));
            }
            if open_rows(world, ProfileDelete::ID, profile.id.as_str())
                .next()
                .is_some()
            {
                return Err(leaving());
            }
            let effect = KeptEffect {
                name: DELETE.to_owned(),
                may_repeat: MayRepeat::Yes,
                with: Json::from_iter([("profile".to_owned(), profile.id.as_str().into())]),
            };
            Ok(Plan::Ask(
                Box::new(asking_to_delete(world, profile)),
                effect,
            ))
        }
    }
}

pub(super) fn name_taken() -> Refusal {
    let say = "Another profile has this name."; // PLACEHOLDER(copy)
    Refusal::own(ProfileRenameRefusal::NameTaken, say).at("/with/name".to_owned())
}

/// Whether a profile may have this name: it stands on a command line, and nowhere else is a word of
/// its own.
fn is_name(name: &str) -> bool {
    let fits = |sign: u8| sign.is_ascii_alphanumeric() || b"@+_-.".contains(&sign);
    let is_command = COMMANDS.contains(&name) || ORDER.iter().any(|domain| domain.name() == name);
    !name.is_empty() && name.bytes().all(fits) && !name.starts_with(['-', '.']) && !is_command
}

/// What a waiting delete asks now, `None` where nobody looked at the login.
pub(super) fn asking(world: &World, action: &Action) -> Option<Asking> {
    let profile = ProfileId::new(action.on.as_ref()?).ok()?;
    let is_known = world.profile.logins.contains_key(&profile);
    let shown = world.profile.shown.get(&profile).filter(|_| is_known);
    shown.map(|profile| asking_to_delete(world, profile))
}

/// The question names the profile in `about` alone: a name out of a person's file may hold signs
/// that nobody sees.
fn asking_to_delete(world: &World, profile: &Profile) -> Asking {
    let seen = world.profile.logins.get(&profile.id);
    let login = match seen.and_then(|seen| seen.changed_at) {
        Some(at) => format!("Its login of {at}, its"),
        None => "Its".to_owned(),
    };
    let is_used = run::uses(world, &profile.id);
    let runs = if is_used {
        " What runs on it goes on until it ends."
    } else {
        ""
    };
    let why = if is_used {
        ProfileDeleteAsk::StillUsed
    } else {
        ProfileDeleteAsk::DeleteForGood
    };
    // PLACEHOLDER(copy): the texts here
    Asking {
        why: Some(why.word().word),
        right: Right::Profiles,
        title: "Delete this profile?".to_owned(),
        body: format!("{login} settings and its keys are deleted for good.{runs}"),
        yes: "Delete it",
        no: "Keep it",
        about: (Kind::Profile, profile.id.clone().into()),
    }
}

/// The first step of the delete that a kept effect stands for.
pub(super) fn delete_of(action: ActionId, effect: &KeptEffect) -> Option<Effect> {
    let profile = ProfileId::new(effect.with.get("profile")?.as_str()?).ok()?;
    Some(Effect::PutAway { action, profile })
}

/// The step after this one, `None` after the last.
fn after(action: &ActionId, profile: &ProfileId, done: &Deleted) -> Option<Effect> {
    let (action, profile) = (action.clone(), profile.clone());
    match done {
        Deleted::PutAway => Some(Effect::DropTable { action, profile }),
        Deleted::Nameless { .. } => Some(Effect::Destroy { action, profile }),
        Deleted::Destroyed => None,
    }
}

/// What became of the action that this event is about.
pub(super) fn outcome_of(event: &Event) -> Option<(ActionId, Came)> {
    match event {
        Event::Deleting {
            action,
            done: Deleted::Destroyed,
            ..
        } => Some((action.clone(), Came::Done(None))),
        _ => None,
    }
}

/// How the id of a question about a login begins that could not go into its store. The run and a
/// number follow.
const UNPLACED: &str = "qst_unplaced_";

/// Asks which of two logins counts, for each that lies beside the store, and takes back a question
/// about one that lies there no more.
pub(super) fn ask_about_unplaced(
    world: &mut World,
    (profile, seen): (&ProfileId, &LoginSeen),
    now: Time,
    step: &mut Step,
) {
    let about = Id::from(profile.clone());
    for (id, run) in question::open_with(world, UNPLACED, &about) {
        if !seen
            .unplaced
            .iter()
            .any(|unplaced| unplaced.as_str() == run)
        {
            let how = (QuestionClosedHow::Withdrawn, None, None);
            question::close(world, &id, how, now, step);
        }
    }
    for run in &seen.unplaced {
        let before = question::all_with(world, &format!("{UNPLACED}{run}."));
        // A no leaves both where they are, and a person is not asked twice for that.
        let stays = |question: &&Question| {
            let closed = question.closed.as_ref();
            closed.is_none_or(|closed| closed.how == QuestionClosedHow::Denied)
        };
        if before.last().is_some_and(stays) {
            continue;
        }
        // Closed ones are forgotten, so the number comes from the clock and not from their count.
        // Those that are left hold it up where the clock went back.
        let numbers = before
            .iter()
            .filter_map(|question| question.id.as_str().rsplit_once('.')?.1.parse::<i64>().ok());
        let number = numbers.fold(now.as_millis(), |number, one| {
            number.max(one.saturating_add(1))
        });
        let Ok(id) = QuestionId::new(format!("{UNPLACED}{run}.{number}")) else {
            continue;
        };
        // PLACEHOLDER(copy): the texts here
        let asking = Asking {
            why: None,
            right: Right::Profiles,
            title: "Two logins for one profile".to_owned(),
            body: "A session brought a login while another one was stored.".to_owned(),
            yes: "Take the session's",
            no: "Keep the stored one",
            about: (Kind::Profile, about.clone()),
        };
        let new = question::new(id, QuestionBy::Engine, &asking, now);
        question::put(world, new, step);
    }
}

/// Takes back every question about a login whose profile is gone: the login went with it.
pub(super) fn withdraw_orphans(world: &mut World, now: Time, step: &mut Step) {
    let orphans = question::all_with(world, UNPLACED).into_iter();
    let orphans = orphans.filter(|question| {
        let about = question.about.as_ref();
        let about = about.and_then(|about| ProfileId::new(about.id.as_str()).ok());
        about.is_none_or(|profile| !world.profile.shown.contains_key(&profile))
    });
    let orphans: Vec<QuestionId> = orphans.map(|question| question.id.clone()).collect();
    for id in orphans {
        let how = (QuestionClosedHow::Withdrawn, None, None);
        question::close(world, &id, how, now, step);
    }
}

/// What the answer to a question leads to that no action waits for.
pub(super) fn answered(
    world: &World,
    question: &QuestionId,
    option: Option<&str>,
    step: &mut Step,
) {
    let about = question::find(world, question.as_str()).and_then(|found| found.about.clone());
    let run = question.as_str().strip_prefix(UNPLACED);
    let run = run.and_then(|run| RunId::new(run.rsplit_once('.')?.0).ok());
    let profile = about.and_then(|about| ProfileId::new(about.id.as_str()).ok());
    if let (Some(run), Some(profile), Some(option)) = (run, profile, option) {
        step.effects
            .push(super::Effect::Profile(Effect::SettleLogin {
                profile,
                run,
                take: option == YES,
            }));
    }
}
