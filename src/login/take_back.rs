//! `login::take_back`: brings a login that a harness replaced back into its store. It uses `platform`
//! and `types` alone; `runner` may use this part of `login` and no other.
//!
//! The home of a run holds a link to the login. A harness that signs in or refreshes puts a file of
//! its own in the place of that link. The file is brought into the store, and the link takes its
//! place again: by an exchange of the two names, so what came out can be held against what was
//! brought. Nobody but the harness writes there otherwise.
//!
//! | file | holds |
//! |---|---|
//! | `logins/<profile id>.lock` | the one lock of the login, never moved |
//! | `logins/<profile id>/<login>` | the login, under the name that its harness gives it |
//! | `logins/<profile id>/homes/<run>/` | the home of a run |
//! | `logins/<profile id>/homes/<run>/.<login>.out` | what the link was exchanged for, until it is compared |
//! | `logins/<profile id>/unplaced-<run>` | a login that would have gone over one from another hand |
//! | `logins/<profile id>/launch-<run>.toml` | the run's variables |
//! | `logins/<profile id>/gone` | the profile was deleted: nothing goes into the store any more |
//! | `logins/.gone-<profile id>/` | the login of a profile that is being deleted |
//!
//! A login without its folder is gone too: [`Login::make`] alone makes one.

use std::{
    io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
    platform::{
        Home, LoginLock, Stands, contents_if_any, exchange_names, make_folder, make_link, my_pid,
        names_in, place_new, read_record, record_text, reference, remove, remove_folder,
        replace_proved, seam, what_stands_at, write_record, written_at,
    },
    types::{
        common::Extra,
        private::{EndNote, HomeNote, ProfileEntry, RUN_FILES, RunSecrets, RunnerNote},
        profile::ProfileId,
        run::RunId,
    },
};

/// The folder with the homes of the runs.
pub(super) const HOMES: &str = "homes";
/// Says that the profile was deleted.
pub(super) const GONE: &str = "gone";
/// How the name of a parked login begins.
pub(super) const UNPLACED: &str = "unplaced-";
/// How the name ends under which a file lies that came out of an exchange.
const OUT: &str = ".out";

/// How often a harness may be faster within one take-back. Each time it has written a new login.
const ROUNDS: usize = 16;

/// What a harness calls its login, and how one is told from something that is none.
#[derive(Debug, Clone, Copy)]
pub struct LoginKind {
    pub file: &'static str,
    pub is_login: fn(&[u8]) -> bool,
}

/// The login of one profile, where it lies.
#[derive(Debug, Clone)]
pub struct Login {
    pub(super) folder: PathBuf,
    lock: PathBuf,
    kind: LoginKind,
}

/// The home of a run, and the folder with its notes.
#[derive(Debug, Clone)]
pub struct RunHome {
    pub(super) run: RunId,
    notes: PathBuf,
}

/// What became of a login in the home of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// There was nothing to take: the harness wrote no other login, or none that is whole.
    Nothing,
    /// The store holds it.
    Placed,
    /// The store was changed by another hand. The login lies beside it.
    Parked,
    /// The profile was deleted, and this login goes with its home.
    Gone,
}

/// A place in a take-back at which the process may end or the harness may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// The harness's login was read.
    Read,
    /// It is written down which login goes into the store.
    Noted,
    /// It stands in the store.
    Placed,
    /// The new link lies beside.
    Linked,
    /// The link and the harness's file changed places.
    Exchanged,
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "a test cuts the work off here by an error"
)]
pub(super) fn reach(step: Step) -> io::Result<()> {
    seam::reach(match step {
        Step::Read => seam::LOGIN_READ,
        Step::Noted => seam::LOGIN_NOTED,
        Step::Placed => seam::LOGIN_PLACED,
        Step::Linked => seam::LOGIN_LINKED,
        Step::Exchanged => seam::LOGIN_EXCHANGED,
    });
    Ok(())
}

/// Names a login without telling it.
pub(super) fn fingerprint(login: &[u8]) -> String {
    hex::encode(Sha256::digest(login))
}

/// Whether the file or folder is there. One that nobody can look at is none that is gone: whoever
/// took it for that would let a login go with its home.
fn stands(path: &Path) -> io::Result<bool> {
    match written_at(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        looked => looked.map(|_| true),
    }
}

impl RunHome {
    pub fn of(home: &Home, run: &RunId) -> io::Result<Self> {
        Ok(Self {
            run: run.clone(),
            notes: home.run(run)?,
        })
    }

    /// Takes the run for this process, which listens at `socket`. `false`: somebody has it already.
    pub fn claim(&self, socket: Option<PathBuf>) -> io::Result<bool> {
        let note = record_text(&RunnerNote {
            v: RUN_FILES,
            process: reference(my_pid())?,
            socket,
        })?;
        place_new(&self.notes.join("runner.toml"), note.as_bytes())
    }

    pub(super) fn note(&self) -> PathBuf {
        self.notes.join("home.toml")
    }
}

impl Login {
    pub fn of(home: &Home, profile: &ProfileId, kind: LoginKind) -> io::Result<Self> {
        let folder = home.login(profile)?;
        Ok(Self {
            lock: home.logins().join(format!("{profile}.lock")),
            folder,
            kind,
        })
    }

    /// Makes the folder of the login where there is none. `stands` is the profile as it stands in
    /// `profiles.toml` now, which nobody may change meanwhile: `ConfigFiles` hands it out so. The
    /// error: the profile is being deleted.
    pub fn make(&self, stands: &ProfileEntry) -> io::Result<()> {
        if self.folder.file_name() != Some(stands.id.as_str().as_ref()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let held = self.hold(true)?;
        if held.is_none() || self.is_gone()? {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    }

    /// Takes the lock of a login that is to be read and changed. `None`: it is gone, or there never
    /// was one. Then nobody writes a word of it, or a deleted login would be there again.
    pub(super) fn lock(&self) -> io::Result<Option<LoginLock>> {
        if !stands(&self.folder)? {
            return Ok(None);
        }
        let held = self.hold(false)?;
        Ok(if self.is_gone()? { None } else { held })
    }

    /// The one place that makes the folder of a login, or its lock. The lock is given only where
    /// the folder stands, also when the profile was deleted and a run still has its home there.
    pub(super) fn hold(&self, may_make: bool) -> io::Result<Option<LoginLock>> {
        let held = LoginLock::take(&self.lock)?;
        // What was put away says that the profile is being deleted, also after its folder went.
        if may_make && !stands(&self.aside()?)? {
            make_folder(&self.folder)?;
        }
        if stands(&self.folder)? {
            return Ok(Some(held));
        }
        self.drop_lock();
        Ok(None)
    }

    /// Removes the lock, which is held. Whoever waits for it finds that it is no longer the one at
    /// its path. Windows keeps a file that is open; it is empty, and the id never comes back.
    fn drop_lock(&self) {
        drop(remove(&self.lock));
    }

    /// Where the login lies between the two halves of its delete.
    pub(super) fn aside(&self) -> io::Result<PathBuf> {
        let name = self.folder.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let name = format!(".gone-{}", name.to_string_lossy());
        Ok(self.folder.with_file_name(name))
    }

    pub(super) fn file(&self) -> PathBuf {
        self.folder.join(self.kind.file)
    }

    /// Whether the profile was deleted and a run still has its home here.
    fn is_gone(&self) -> io::Result<bool> {
        Ok(what_stands_at(&self.folder.join(GONE))? != Stands::Nothing)
    }

    pub(super) fn unplaced(&self, run: &RunId) -> PathBuf {
        self.folder.join(format!("{UNPLACED}{run}"))
    }

    /// The home of the run.
    pub fn home_of(&self, run: &RunHome) -> PathBuf {
        self.folder.join(HOMES).join(run.run.as_str())
    }

    fn secrets_of(&self, run: &RunHome) -> PathBuf {
        self.folder.join(format!("launch-{}.toml", run.run))
    }

    /// The variables of the run, which the engine left for its runner.
    pub fn read_secrets(&self, run: &RunHome) -> io::Result<RunSecrets> {
        read_record(&self.secrets_of(run))?.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// Leaves them there. The error: the profile is being deleted.
    pub fn keep_secrets(&self, run: &RunHome, secrets: &RunSecrets) -> io::Result<()> {
        let _held = self.lock()?.ok_or(io::ErrorKind::NotFound)?;
        write_record(&self.secrets_of(run), secrets)
    }

    /// Makes the home of a run with a link to the login, or with a copy where there can be no link.
    /// `from` is the folder whose other files the home shows.
    pub fn make_home(&self, run: &RunHome, from: Option<PathBuf>) -> io::Result<()> {
        let _held = self.lock()?.ok_or(io::ErrorKind::NotFound)?;
        let login = contents_if_any(&self.file())?;
        let note = HomeNote {
            v: RUN_FILES,
            login: login.as_deref().map(fingerprint),
            bringing: None,
            is_copy: false,
            from,
            extra: Extra::default(),
        };
        write_record(&run.note(), &note)?;
        let home = self.home_of(run);
        make_folder(&home)?;
        let Some(login) = login else {
            return Ok(());
        };
        let place = home.join(self.kind.file);
        make_link(&place, &self.seen_by_a_home()).or_else(|_| replace_proved(&place, &login))
    }

    /// Where a home has its login, and where what came out for it lies until it is compared.
    pub(super) fn places_in(&self, home: &Path) -> (PathBuf, PathBuf) {
        let file = self.kind.file;
        (home.join(file), home.join(format!(".{file}{OUT}")))
    }

    /// Whether a file of this name, in the home of the run or beside the login, may mean that there
    /// is something to take back.
    pub fn may_concern(&self, run: &RunHome) -> impl Fn(&str) -> bool + Send + 'static {
        let file = self.kind.file;
        let names = [
            file.to_owned(),
            format!(".{file}{OUT}"),
            format!("{UNPLACED}{}", run.run),
        ];
        move |name| names.iter().any(|one| one == name)
    }

    /// The folders in which such a file stands.
    pub fn folders_of(&self, run: &RunHome) -> [PathBuf; 2] {
        [self.home_of(run), self.folder.clone()]
    }

    /// The login as a home sees it, whatever the path above both is.
    fn seen_by_a_home(&self) -> PathBuf {
        Path::new("..").join("..").join(self.kind.file)
    }

    /// Brings the login of this run into the store, when the harness wrote another one.
    pub fn take_back(&self, run: &RunHome) -> io::Result<Back> {
        self.take_back_while(run, &mut reach)
    }

    /// The same, with something that happens at each step. Its error ends the work on the spot, as
    /// the end of the process would.
    pub(super) fn take_back_while(
        &self,
        run: &RunHome,
        reach: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> io::Result<Back> {
        let Some(_held) = self.lock()? else {
            return Ok(Back::Gone);
        };
        self.rounds(run, reach)
    }

    /// Settles a run that is over, for its runner or in the place of one that died: takes the login
    /// back, removes the home and the run's variables, and writes the last word. The last home of a
    /// deleted profile takes the folder along. When a step fails the home stays and no last word
    /// stands there, so all of it is done again.
    pub fn settle(&self, run: &RunHome, end: EndNote) -> io::Result<()> {
        let mut unplaced = false;
        // A folder that is gone took the home along.
        if stands(&self.folder)?
            && let Some(_held) = self.hold(false)?
        {
            self.rounds(run, &mut reach)?;
            // The runner before may have parked it.
            unplaced = stands(&self.unplaced(&run.run))?;
            // Whatever else has to leave the home does so here, before anything of it is removed.
            seam::reach(seam::HOME_ENDS);
            remove_folder(&self.home_of(run))?;
            remove(&self.secrets_of(run))?;
            self.leave_nothing_of_a_deleted_one()?;
        }
        seam::reach(seam::RUN_HOMELESS);
        write_record(&run.notes.join("end.toml"), &EndNote { unplaced, ..end })
    }

    /// The runs that have a home here. What the system leaves in a folder by itself is hidden.
    pub(super) fn homes(&self) -> io::Result<Vec<String>> {
        let mut homes = names_in(&self.folder.join(HOMES))?;
        homes.retain(|name| !name.starts_with('.'));
        Ok(homes)
    }

    /// Removes the folder of a deleted profile once no run has its home there. The lock is held.
    pub(super) fn leave_nothing_of_a_deleted_one(&self) -> io::Result<()> {
        if self.is_gone()? && self.homes()?.is_empty() {
            remove_folder(&self.folder)?;
            self.drop_lock();
        }
        Ok(())
    }

    /// The take-back itself. The lock is held.
    pub(super) fn rounds(
        &self,
        run: &RunHome,
        reach: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> io::Result<Back> {
        let (place, out) = self.places_in(&self.home_of(run));
        let mut back = Back::Nothing;
        for _ in 0..ROUNDS {
            if self.is_gone()? {
                return Ok(Back::Gone);
            }
            let there = what_stands_at(&place)?;
            let is_linked = there == Stands::Link;
            // What came out for a link is older than a file that the harness put there since. One
            // that is not whole may still be written, and there is a next time.
            let found = [(there, false), (what_stands_at(&out)?, true)]
                .into_iter()
                .find_map(|(stands, came_out)| match stands {
                    Stands::File(login) if (self.kind.is_login)(&login) => Some((login, came_out)),
                    _ => None,
                });
            let mut note = read_record::<HomeNote>(&run.note())?.unwrap_or_default();
            let stored = contents_if_any(&self.file())?.as_deref().map(fingerprint);
            let Some((login, came_out)) = found else {
                if is_linked && stored != note.login {
                    // Another run of this profile brought one, and the link shows it here too.
                    note.login = stored;
                    note.bringing = None;
                    write_record(&run.note(), &note)?;
                }
                return Ok(back);
            };
            let new = Some(fingerprint(&login));
            if note.is_copy && new == note.login {
                // It says nothing new, and stays whatever the store holds by now.
                return Ok(back);
            }
            reach(Step::Read)?;
            let is_new = new != note.login && new != stored;
            // The run itself may have put it there, just before its runner died.
            let is_known = stored == note.login || (stored.is_some() && stored == note.bringing);
            if is_new && !is_known {
                let unplaced = self.unplaced(&run.run);
                if contents_if_any(&unplaced)?.as_ref() != Some(&login) {
                    replace_proved(&unplaced, &login)?;
                }
                return Ok(Back::Parked);
            }
            // The login that a link leads to from here on.
            let linked = if is_new { new.clone() } else { stored };
            if linked.is_none() {
                return Ok(back);
            }
            if linked != note.login {
                note.bringing.clone_from(&linked);
                write_record(&run.note(), &note)?;
                reach(Step::Noted)?;
            }
            if is_new {
                replace_proved(&self.file(), &login)?;
                back = Back::Placed;
                reach(Step::Placed)?;
            }
            let is_linked = came_out || (!note.is_copy && self.link_again(&place, &out, reach)?);
            note.login = if is_linked { linked } else { new };
            note.bringing = None;
            // Where nothing changed meanwhile, there can be no link here.
            let login = Stands::File(login);
            note.is_copy = !is_linked && what_stands_at(&place)? == login;
            write_record(&run.note(), &note)?;
            if is_linked && what_stands_at(&out)? == login {
                remove(&out)?;
            }
            // Another round looks whether the harness was faster.
        }
        Err(io::Error::other("the login is replaced all the time")) // PLACEHOLDER(copy)
    }

    /// Exchanges the harness's file at `place` for a link to the store. The file lies at `out` then.
    /// `false` where there can be no link.
    fn link_again(
        &self,
        place: &Path,
        out: &Path,
        reach: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> io::Result<bool> {
        remove(out)?;
        if make_link(out, &self.seen_by_a_home()).is_err() {
            return Ok(false);
        }
        reach(Step::Linked)?;
        if exchange_names(out, place).is_err() {
            remove(out)?;
            return Ok(false);
        }
        reach(Step::Exchanged)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
