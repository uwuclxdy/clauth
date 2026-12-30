//! `login::secrets`: the secret variables of a profile, and what an action brought and nobody has
//! put in its place yet.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::Login;
use crate::{
    platform::{
        Home, PENDING, names_in, place_new, read_record, record_text, remove, write_record,
    },
    types::{
        action::ActionId,
        common::{Extra, Secret},
        private::RUN_FILES,
    },
};

/// Secrets by their name: that of a variable, or the place in the input of the action that brought
/// one, `/spec/env/A_KEY`.
pub type Secrets = BTreeMap<String, Secret>;

/// Those whose names begin so, by the rest of them.
pub fn below(beginning: &str, secrets: Secrets) -> Secrets {
    let names = secrets.into_iter();
    names
        .filter_map(|(name, secret)| Some((name.strip_prefix(beginning)?.to_owned(), secret)))
        .collect()
}

/// Both kinds of file.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    v: u32,
    env: Secrets,
    /// `env.toml` is written back, also by an older engine.
    #[serde(flatten)]
    extra: Extra,
}

fn read(file: &Path) -> io::Result<Kept> {
    Ok(read_record(file)?.unwrap_or_default())
}

impl Login {
    fn env(&self) -> PathBuf {
        self.folder.join("env.toml")
    }

    /// The secret entries of `profile.env`.
    pub fn read_env(&self) -> io::Result<Secrets> {
        Ok(read(&self.env())?.env)
    }

    /// Changes them under the lock. The error: there is no login, see [`Login::make`].
    pub fn change_env(&self, change: impl FnOnce(&mut Secrets)) -> io::Result<()> {
        let _held = self.lock()?.ok_or(io::ErrorKind::NotFound)?;
        let mut kept = read(&self.env())?;
        let before = kept.env.clone();
        change(&mut kept.env);
        if kept.env == before {
            return Ok(());
        }
        if kept.env.is_empty() && kept.extra.fields().is_empty() {
            return remove(&self.env());
        }
        kept.v = RUN_FILES;
        write_record(&self.env(), &kept)
    }
}

/// Keeps what an action brought until its outcome is written down, and says whether it did: under an
/// id that brought something already, nothing is changed.
pub fn keep(home: &Home, action: &ActionId, env: Secrets) -> io::Result<bool> {
    let kept = record_text(&Kept {
        v: RUN_FILES,
        env,
        extra: Extra::default(),
    })?;
    place_new(&home.pending(action), kept.as_bytes())
}

/// What the action brought, nothing when it brought none.
pub fn brought_by(home: &Home, action: &ActionId) -> io::Result<Secrets> {
    Ok(read(&home.pending(action))?.env)
}

/// Forgets what the action brought.
pub fn forget(home: &Home, action: &ActionId) -> io::Result<()> {
    remove(&home.pending(action))
}

/// Forgets what every action brought that is not `open` any more, or that was never written down.
pub fn forget_all_but(home: &Home, open: &[ActionId]) -> io::Result<()> {
    let open: Vec<PathBuf> = open.iter().map(|action| home.pending(action)).collect();
    for name in names_in(&home.logins())? {
        let file = home.logins().join(&name);
        if name.starts_with(PENDING) && !open.contains(&file) {
            remove(&file)?;
        }
    }
    Ok(())
}
