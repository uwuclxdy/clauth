//! Where the engine meets the logins: which of them belongs to a profile, what an action brings that
//! is a secret, and what of a person's file does not belong there.

use std::{collections::BTreeMap, io, time::Duration};

use serde_json::{Value, json};

use super::{Engine, blocking, follow::login_seen};
use crate::{
    core::run,
    harness::child,
    login::{
        Login, LoginKind,
        secrets::{self, Secrets},
    },
    platform::Home,
    store::{self, LooseSecrets},
    types::{
        action::{ActionId, NewAction},
        common::{ActionDef, Harness, Secret, each_secret_of},
        private::{Config, ConfigWrite, KeyWrite, LoginSeen, ProfileEntry},
        profile::ProfileId,
        session::SessionStart,
        setting::{SettingSet, is_secret_name, is_secret_setting},
    },
};

/// The login of a profile. With a harness that this build does not start, only the login itself is
/// none that it could read. The error: the id is no name of a folder, so it never had one.
pub(super) fn of(home: &Home, profile: &ProfileId, harness: &Harness) -> io::Result<Login> {
    const UNKNOWN: LoginKind = LoginKind {
        file: "login",
        is_login: |_| false,
    };
    let kind = child::login_of(harness).unwrap_or(UNKNOWN);
    Login::of(home, profile, kind)
}

/// What stands at the login of every profile. One that cannot be looked at is left out.
pub(super) fn look_at_all(home: &Home, config: &Config) -> BTreeMap<ProfileId, LoginSeen> {
    let look = |entry: &ProfileEntry| {
        child::login_of(&entry.harness)?;
        let seen = of(home, &entry.id, &entry.harness).and_then(|login| login.look());
        Some((entry.id.clone(), seen.ok()?))
    };
    config.profiles.iter().filter_map(look).collect()
}

/// Looks at a login and tells the loop.
pub(super) async fn look_and_tell(engine: &Engine, profile: &ProfileId, login: Login) {
    match blocking(move || login.look()).await {
        Ok(Ok(seen)) => engine.happened(login_seen(engine, profile, seen)).await,
        Ok(Err(error)) => engine.log_failed(&format!("the login of {profile}"), &error),
        Err(_) => {}
    }
}

/// What a person's files say, and after which time to look at them again. A secret that stands in
/// one is moved to the login of its profile, and its name stays; the last part names those profiles.
pub(super) fn read_config(engine: &Engine) -> Result<Read, store::Error> {
    let mut tidied = Vec::new();
    let mut keep = |entry: &ProfileEntry, secrets: LooseSecrets| {
        let mut take = || {
            let login = of(engine.home(), &entry.id, &entry.harness)?;
            login.make(entry)?;
            login.change_env(|env| env.extend(secrets.iter().cloned()))?;
            tidied.push((entry.id.clone(), login));
            Ok(())
        };
        take().inspect_err(|error| engine.log_failed(&format!("the keys of {}", entry.id), error))
    };
    let (config, again) = engine.config_files().read(&mut keep)?;
    Ok((config, again, tidied))
}

type Read = (Config, Option<Duration>, Vec<(ProfileId, Login)>);

/// Changes one key of a person's file. The secrets of `profile.env`, which the action brought, go to
/// the login: before the file names them, and out of there after it does not.
pub(super) fn write_config(
    engine: &Engine,
    action: &ActionId,
    write: &ConfigWrite,
) -> (KeyWrite, Config) {
    // The login, and its variables as they were before.
    let mut begun: Option<(Login, Secrets)> = None;
    let mut first = |entry: &ProfileEntry, loose: &[(String, Secret)]| {
        if write.key.key != "env" {
            return Ok(());
        }
        let mut keep = || {
            // What a person has just written by hand counts, unless the action brought another.
            let mut new: Secrets = loose.iter().cloned().collect();
            let brought = secrets::brought_by(engine.home(), action)?;
            new.extend(secrets::below("/value/", brought));
            let login = of(engine.home(), &entry.id, &entry.harness)?;
            if !new.is_empty() {
                login.make(entry)?;
            }
            let mut before = login.read_env()?;
            if !before.is_empty() || !new.is_empty() {
                login.change_env(|env| {
                    before.clone_from(env);
                    env.extend(new);
                })?;
            }
            begun.get_or_insert((login, before));
            Ok(())
        };
        keep().map_err(|error: io::Error| {
            engine.log_failed(&format!("the keys of {}", entry.id), &error);
            match error.kind() {
                io::ErrorKind::NotFound => KeyWrite::NoProfile,
                // The last two: what stands there is no record, or one of a later clauth.
                io::ErrorKind::InvalidFilename
                | io::ErrorKind::InvalidData
                | io::ErrorKind::Unsupported => KeyWrite::Unreadable,
                _ => KeyWrite::NotSaved,
            }
        })
    };
    let (written, config) = engine.config_files().write(write, &mut first);
    let Some((login, before)) = begun else {
        return (written, config);
    };
    let names = write.value.as_object();
    let ended = login.change_env(|env| {
        if written == KeyWrite::Written {
            env.retain(|name, _| names.is_some_and(|names| names.contains_key(name)));
        } else {
            *env = before;
        }
    });
    match ended {
        Ok(()) => (written, config),
        // It never had one, or it went meanwhile.
        Err(error) if error.kind() == io::ErrorKind::NotFound => (written, config),
        Err(_) => (KeyWrite::NotSaved, config),
    }
}

/// Takes every secret out of what was asked for: what the contract marks as one in the input of the
/// action, and the value of a setting that is one. A null stands in the place of each. What is no
/// text that a process can be given becomes a `false`, which is refused by its place. Of an action
/// that nobody declared nothing is kept.
pub(super) fn take_out(new: &NewAction) -> (NewAction, Secrets) {
    let mut new = new.clone();
    let mut secrets = Secrets::new();
    let Some(with) = new.with.take() else {
        return (new, secrets);
    };
    let mut with = Value::Object(with.into_fields());
    let mut take = |place: &str, value: &mut Value| match value.as_str() {
        _ if value.is_null() => {}
        Some(text) if !text.contains('\0') => {
            secrets.insert(place.to_owned(), Secret::new(text));
            *value = Value::Null;
        }
        _ => *value = json!(false),
    };
    let action = match new.action.as_str() {
        run::START => SessionStart::ID,
        action => action,
    };
    if !each_secret_of(action, &mut with, &mut take) {
        return (new, secrets);
    }
    let key = new.on.as_deref().and_then(|on| Some(on.split_once('@')?.0));
    if let Some(key) = key.filter(|_| new.action == SettingSet::ID)
        && let Some(value) = with.get_mut("value")
    {
        if is_secret_setting(key) {
            take("/value", value);
        }
        // The one setting whose entries are secret by their names.
        let env = value.as_object_mut().filter(|_| key == "profile.env");
        for (name, entry) in env.into_iter().flatten() {
            if is_secret_name(name) {
                take(&format!("/value/{name}"), entry);
            }
        }
    }
    new.with = with.as_object().cloned().map(Into::into);
    (new, secrets)
}
