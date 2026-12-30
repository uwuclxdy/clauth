//! What the core decides about settings: a declaration in `types`, a value in a person's file, and
//! what of the two counts.
//!
//! The file is the truth. A setting of this computer stands in `settings.toml` under its key, one of
//! a profile in the profile's table under what follows the first point. To give one more row its
//! place, add its key to [`BUILT`].

use std::{collections::BTreeMap, sync::OnceLock};

use serde_json::Value;

use super::{
    Change, Step, World,
    action::{Asked, Asking, Plan, Refusal},
    host, profile,
};
use crate::types::{
    action::{ActionId, NewAction},
    common::{
        BadInput, CommonRefusal, Extra, Id, Kind, OpenEnum, Raw, Right, Time, Words, read_input,
    },
    private::{
        Config, ConfigKey, ConfigWrite, Expected, KeptEffect, KeyWrite, MayRepeat, ProfileEntry,
        Row, Written,
    },
    profile::ProfileId,
    setting::{
        Setting, SettingFrom, SettingId, SettingOf, SettingOfKind, SettingReset, SettingRow,
        SettingSet, SettingSetAsk, SettingSetRefusal, SettingType, is_secret_name,
    },
    tables,
};

/// The settings that this build has.
pub const BUILT: [&str; 4] = [
    "usage.refresh_every",
    "session.claude_args",
    "profile.claude_args",
    "profile.env",
];

/// The effect that changes one key of a person's file.
pub(super) const WRITE: &str = "config.write";

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    config: Config,
    /// Which look into the files `config` comes from. They come back in any order.
    look: u64,
    /// What clients see.
    pub shown: BTreeMap<SettingId, Setting>,
    /// What an action gave each setting last.
    by_action: BTreeMap<SettingId, Value>,
    /// The names of the secret variables that lie with the login of each profile.
    stored: BTreeMap<ProfileId, Vec<String>>,
    /// The variables that no setting may set for a child.
    managed: Vec<String>,
    revs: host::Revs,
}

impl Part {
    /// The files as they were read last.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The entry of one profile, as the person's file has it.
    pub(super) fn entry(&self, profile: &ProfileId) -> Option<&ProfileEntry> {
        let mut entries = self.config.profiles.iter();
        entries.find(|entry| entry.id == *profile)
    }

    /// The value that counts, `None` where nothing is set and nothing is the default.
    pub(super) fn value(&self, key: &str, profile: Option<&ProfileId>) -> Option<&Value> {
        let row = rows().iter().find(|row| row.key == key)?;
        let setting = self.shown.get(&id_of(row, profile)?)?;
        let is_used = setting.invalid.is_none() && setting.from != SettingFrom::Default;
        is_used.then(|| setting.value.value())
    }

    /// Whether nobody but the harness's own row may set this variable, or nobody can.
    pub(super) fn is_managed(&self, name: &str) -> bool {
        name.is_empty()
            || name.contains(['=', '\0'])
            || self
                .managed
                .iter()
                .any(|managed| managed.eq_ignore_ascii_case(name))
    }
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// Somebody saved one of the files.
    Read {
        config: Config,
        /// The later look has the higher number.
        look: u64,
    },
    /// The change of a key came back.
    Written {
        action: ActionId,
        result: KeyWrite,
        /// What counted of the files then: a person may have changed more.
        config: Config,
        look: u64,
    },
    /// Nobody can say whether the key was changed.
    Lost { action: ActionId },
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    /// Changes one key. What of it is a secret lies where the action brought it.
    Write {
        action: ActionId,
        write: ConfigWrite,
    },
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    match event {
        super::Event::Host(entered) => {
            let host::Event::Started(started) = &entered.event else {
                return;
            };
            world.setting.by_action.clone_from(&started.kept.settings);
            world.setting.managed.clone_from(&started.managed);
            world.setting.revs = started.revs.clone();
            world.setting.stored = started
                .logins
                .iter()
                .map(|(profile, seen)| (profile.clone(), seen.secret_env.clone()))
                .collect();
            take(world, &started.config, started.look);
        }
        super::Event::Setting(entered) => match &entered.event {
            Event::Read { config, look } => take(world, config, *look),
            Event::Written {
                action,
                result,
                config,
                look,
            } => {
                if *result == KeyWrite::Written {
                    remember(world, action, step);
                }
                take(world, config, *look);
            }
            Event::Lost { .. } => return,
        },
        super::Event::Profile(entered) => match &entered.event {
            profile::Event::LoginSeen { profile, seen } => {
                let stored = &mut world.setting.stored;
                stored.insert(profile.clone(), seen.secret_env.clone());
            }
            profile::Event::Deleting {
                done: profile::Deleted::Nameless { config, look },
                ..
            } => take(world, config, *look),
            profile::Event::Deleting { .. } => return,
            #[cfg(feature = "seams")]
            profile::Event::Died { .. } => return,
        },
        _ => return,
    }
    show(world, step);
}

fn take(world: &mut World, config: &Config, look: u64) {
    if look >= world.setting.look {
        world.setting.look = look;
        world.setting.config = config.clone();
    }
}

/// Writes down what the action gave its setting, so that a change by hand is told from it.
fn remember(world: &mut World, action: &ActionId, step: &mut Step) {
    let row = world.action.row(action);
    let setting = row.and_then(|row| SettingId::new(row.action.on.as_ref()?).ok());
    let write = row.and_then(|row| write_of(row.effect.as_ref()?));
    let part = &mut world.setting;
    // A name and a note go the same way, and are no settings.
    let setting = setting.filter(|setting| part.shown.contains_key(setting));
    let (Some(write), Some(setting)) = (write, setting) else {
        return;
    };
    if let (Some(profile), "env") = (write.key.profile, write.key.key.as_str()) {
        // Each null stands for a secret, which lies with the login by now.
        let env = write.value.as_object().into_iter().flatten();
        let secret = env.filter(|(_, value)| value.is_null());
        let names = secret.map(|(name, _)| name.clone()).collect();
        part.stored.insert(profile, names);
    }
    let value = Some(write.value).filter(|value| !value.is_null());
    match &value {
        Some(value) => part.by_action.insert(setting.clone(), value.clone()),
        None => part.by_action.remove(&setting),
    };
    step.rows.push(Row::SettingSet { setting, value });
}

/// The rows of the settings that this build has.
fn rows() -> &'static [SettingRow] {
    static ROWS: OnceLock<Vec<SettingRow>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let every = tables().into_iter().flat_map(|(_, tables)| tables.settings);
        every
            .filter(|row| BUILT.contains(&row.key.as_str()))
            .collect()
    })
}

fn id_of(row: &SettingRow, profile: Option<&ProfileId>) -> Option<SettingId> {
    let of = profile.map_or_else(String::new, |profile| format!(":{profile}"));
    SettingId::new(format!("{}@{}{of}", row.key, row.of.as_str())).ok()
}

/// What a caller needs to change it.
pub(super) fn right_of<'a>(world: &'a World, id: &str) -> Option<&'a Right> {
    let setting = world.setting.shown.get(&SettingId::new(id).ok()?)?;
    Some(&setting.right)
}

/// The key of the setting in its file.
fn key_of(row: &SettingRow, profile: Option<&ProfileId>) -> ConfigKey {
    let key = match profile {
        Some(_) => row
            .key
            .split_once('.')
            .map_or(row.key.as_str(), |(_, key)| key),
        None => &row.key,
    };
    ConfigKey {
        profile: profile.cloned(),
        key: key.to_owned(),
    }
}

/// Builds every setting again and tells those that came out different.
fn show(world: &mut World, step: &mut Step) {
    let mut shown = BTreeMap::new();
    for row in rows() {
        if row.of == SettingOfKind::Host {
            let written = world.setting.config.settings.get(&row.key);
            shown.extend(build(world, row, None, written));
            continue;
        }
        for entry in &world.setting.config.profiles {
            let key = key_of(row, Some(&entry.id)).key;
            shown.extend(build(world, row, Some(&entry.id), entry.keys.get(&key)));
        }
    }
    for (id, setting) in &mut shown {
        let before = world.setting.shown.get(id);
        setting.rev = before.map_or_else(
            || world.setting.revs.of(&Kind::Setting, id.as_str()),
            |before| before.rev,
        );
        if before != Some(setting) {
            setting.rev += u64::from(before.is_some());
            step.changes.push(Change::Shown(setting.clone().into()));
        }
    }
    for (id, gone) in &world.setting.shown {
        if !shown.contains_key(id) {
            let revs = &mut world.setting.revs;
            revs.keep(&Kind::Setting, id.as_str(), gone.rev + 1);
            step.changes.push(Change::Deleted {
                kind: Kind::Setting,
                id: id.clone().into(),
            });
        }
    }
    world.setting.shown = shown;
}

fn build(
    world: &World,
    row: &SettingRow,
    profile: Option<&ProfileId>,
    written: Option<&Written>,
) -> Option<(SettingId, Setting)> {
    let id = id_of(row, profile)?;
    let stored = profile.and_then(|profile| world.setting.stored.get(profile));
    let stored: &[String] = stored.map_or(&[], Vec::as_slice);
    let mut secret_keys = Vec::new();
    let value = written.map(|written| {
        let mut value = written.value.clone();
        for (name, value) in value.as_object_mut().into_iter().flatten() {
            // What is no text in the file stays wrong, also where one is stored.
            if value.is_string() && is_secret_name(name) && stored.contains(name) {
                *value = Value::Null;
                secret_keys.push(name.clone());
            }
        }
        value
    });
    let why_not = value
        .as_ref()
        .and_then(|value| judge(&world.setting, row, value, &secret_keys).err());
    let from = match &value {
        None => SettingFrom::Default,
        Some(value) if world.setting.by_action.get(&id) == Some(value) => SettingFrom::Device,
        Some(_) => SettingFrom::File,
    };
    let invalid = why_not.as_ref().map(|why| {
        let file = if profile.is_some() {
            "profiles.toml"
        } else {
            "settings.toml"
        };
        let line = written.map_or(0, |written| written.line);
        // PLACEHOLDER(copy)
        format!(
            "{file}, line {line}: {} {}.",
            key_of(row, profile).key,
            why.why
        )
    });
    let is_used = why_not.is_none();
    let setting = Setting {
        id: id.clone(),
        rev: 1,
        key: row.key.clone(),
        of: SettingOf {
            kind: row.of.clone(),
            id: profile.cloned().map(Id::from),
            extra: Extra::default(),
        },
        group: Some(row.group.clone()),
        name: Some(row.name.clone()),
        says: row.says.clone(),
        value: Raw::new(
            value
                .filter(|_| is_used)
                .unwrap_or_else(|| row.default.clone()),
        ),
        stored: None,
        secret_keys: (row.r#type == SettingType::Map).then_some(secret_keys),
        default: Raw::new(row.default.clone()),
        from,
        r#type: row.r#type.clone(),
        unit: row.unit.clone(),
        bounds: row.bounds.clone(),
        choices: Some(row.choices.clone()).filter(|choices| !choices.is_empty()),
        right: row.right.clone(),
        risk: row.risk.clone(),
        applies: row.applies.clone(),
        needs: row.needs.clone(),
        invalid,
        extra: Extra::default(),
    };
    Some((id, setting))
}

/// Whether the setting can hold this value. The error names the place in it and what is wrong,
/// never the value: it may be a secret. `stored` are the names under which a null keeps what is
/// there.
fn judge(part: &Part, row: &SettingRow, value: &Value, stored: &[String]) -> Result<(), BadInput> {
    let wrong = |field: String, why: &str| {
        Err(BadInput {
            field: Some(field),
            why: why.to_owned(),
        })
    };
    let whole = |why| wrong(String::new(), why);
    match &row.r#type {
        SettingType::Number => {
            let bounds = serde_json::to_value(&row.bounds).unwrap_or_default();
            let least = bounds["min"].as_f64().unwrap_or(f64::MIN);
            let most = bounds["max"].as_f64().unwrap_or(f64::MAX);
            match value.as_f64() {
                None => whole("is not a number"), // PLACEHOLDER(copy)
                Some(number) if (least..=most).contains(&number) => Ok(()),
                Some(_) => whole("is out of bounds"), // PLACEHOLDER(copy)
            }
        }
        SettingType::List => {
            let Some(entries) = value.as_array() else {
                return whole("is not a list"); // PLACEHOLDER(copy)
            };
            match entries.iter().position(|entry| !is_text(entry)) {
                Some(place) => wrong(format!("/{place}"), "holds something that is not a text"), // PLACEHOLDER(copy)
                None => Ok(()),
            }
        }
        SettingType::Map => {
            let Some(entries) = value.as_object() else {
                return whole("is not a table"); // PLACEHOLDER(copy)
            };
            for (name, entry) in entries {
                let field = format!("/{}", name.replace('~', "~0").replace('/', "~1"));
                if part.is_managed(name) {
                    return wrong(field, "names a variable that clauth sets"); // PLACEHOLDER(copy)
                }
                if !is_text(entry) && !(entry.is_null() && stored.contains(name)) {
                    return wrong(field, "holds something that is not a text"); // PLACEHOLDER(copy)
                }
            }
            Ok(())
        }
        // The task that gives such a row its place says here what it can hold.
        _ => whole("has no place yet"), // PLACEHOLDER(copy)
    }
}

/// A text that a process can be given.
fn is_text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.contains('\0'))
}

/// What `setting.set` and `setting.reset` have to do.
pub(super) fn plan(world: &World, asked: &Asked, with: Value, _: Time) -> Result<Plan, Refusal> {
    let new = &asked.new;
    let missing = || Refusal::common(CommonRefusal::NoObject);
    let setting = new.on.as_ref().and_then(|id| SettingId::new(id).ok());
    let setting = setting
        .and_then(|id| world.setting.shown.get(&id))
        .ok_or_else(missing)?;
    super::action::expect_of(setting, &Kind::Setting, new, &with)?;
    let row = rows().iter().find(|row| row.key == setting.key);
    let row = row.ok_or_else(missing)?;
    let profile = setting
        .of
        .id
        .as_ref()
        .and_then(|id| ProfileId::new(id.as_str()).ok());
    let value = if new.action == <SettingReset as crate::types::common::ActionDef>::ID {
        read_input::<SettingReset>(with).map_err(|bad| Refusal::invalid(&bad))?;
        Value::Null
    } else {
        let input = read_input::<SettingSet>(with).map_err(|bad| Refusal::invalid(&bad))?;
        let value = input.value.into_value();
        let brought = asked.brought.iter();
        let brought = brought.filter_map(|place| place.strip_prefix("/value/"));
        let stored = setting.secret_keys.iter().flatten().cloned();
        let stored: Vec<String> = stored.chain(brought.map(ToOwned::to_owned)).collect();
        judge(&world.setting, row, &value, &stored).map_err(|bad| {
            let field = bad.field.unwrap_or_default();
            // PLACEHOLDER(copy)
            Refusal::own(
                SettingSetRefusal::Invalid,
                "This value does not fit the setting.",
            )
            .at(format!("/with/value{field}"))
        })?;
        value
    };
    let asks = row.risk.clone().filter(|_| !value.is_null());
    let effect = write(world, new, key_of(row, profile.as_ref()), value, false);
    Ok(match asks {
        None => Plan::Begin(effect),
        Some(risk) => Plan::Ask(
            Box::new(Asking {
                why: Some(SettingSetAsk::Risk.word().word),
                right: row.right.clone(),
                title: format!("{}?", row.name), // PLACEHOLDER(copy)
                body: risk,
                yes: "Set it",           // PLACEHOLDER(copy)
                no: "Leave it as it is", // PLACEHOLDER(copy)
                about: (Kind::Setting, setting.id.clone().into()),
            }),
            effect,
        ),
    })
}

/// The change of one key as it is kept. Where the caller said what it saw, the file has to hold
/// that still when it is written.
pub(super) fn write(
    world: &World,
    new: &NewAction,
    key: ConfigKey,
    value: Value,
    is_name: bool,
) -> KeptEffect {
    let config = &world.setting.config;
    let there = match &key.profile {
        None => config.settings.get(&key.key),
        Some(profile) => config
            .profiles
            .iter()
            .find(|entry| entry.id == *profile)
            .and_then(|entry| entry.keys.get(&key.key)),
    };
    let expected = new.expect.as_ref().filter(|expect| !expect.is_empty());
    let write = ConfigWrite {
        key,
        value,
        expected: expected.map(|_| Expected {
            value: there.map_or(Value::Null, |written| written.value.clone()),
        }),
        is_name,
    };
    let with = serde_json::to_value(write).unwrap_or_default();
    KeptEffect {
        name: WRITE.to_owned(),
        may_repeat: MayRepeat::Yes,
        with: with.as_object().cloned().unwrap_or_default().into(),
    }
}

/// The change that a kept effect stands for, `None` for one that this build cannot read.
pub(super) fn write_of(effect: &KeptEffect) -> Option<ConfigWrite> {
    (effect.name == WRITE)
        .then(|| serde_json::from_value(Value::Object(effect.with.clone().into_fields())).ok())
        .flatten()
}

/// Why a key was not changed.
pub(super) fn why_not(result: KeyWrite) -> Option<Refusal> {
    match result {
        KeyWrite::Written => None,
        KeyWrite::NoProfile => Some(Refusal::common(CommonRefusal::NoObject)),
        KeyWrite::Moved => Some(Refusal::common(CommonRefusal::Moved)),
        KeyWrite::Taken => Some(super::profile::name_taken()),
        // PLACEHOLDER(copy)
        KeyWrite::Unreadable => Some(
            Refusal::common(CommonRefusal::WrongState)
                .saying("clauth can't read the file this stands in."),
        ),
        KeyWrite::NotSaved => Some(Refusal::common(CommonRefusal::NotSaved)),
    }
}
