//! `login`: the custody of every login. It may use `wire`, `platform` and `types`.

pub mod door;
pub mod secrets;
pub mod take_back;

use std::{io, time::Duration};

pub use take_back::{Back, Login, LoginKind, RunHome};

use crate::{
    platform::{
        Home, Stands, contents_if_any, exchange_names, make_folder, names_in, read_record, remove,
        remove_folder, rename, replace_proved, seam, sweep_staged, what_stands_at, write_record,
        written_at,
    },
    types::{
        private::{HomeNote, LoginSeen},
        run::RunId,
    },
};
use take_back::{GONE, HOMES, UNPLACED, fingerprint, reach};

impl Login {
    /// What stands there now, without a word of the login itself.
    pub fn look(&self) -> io::Result<LoginSeen> {
        let Some(_held) = self.lock()? else {
            return Ok(LoginSeen::default());
        };
        // Whoever writes here holds the lock, so what is staged now belongs to nobody.
        sweep_staged(&self.folder, Duration::ZERO)?;
        let changed_at = match written_at(&self.file()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            at => Some(at?),
        };
        let unplaced = names_in(&self.folder)?
            .iter()
            .filter_map(|name| RunId::new(name.strip_prefix(UNPLACED)?).ok())
            .collect();
        Ok(LoginSeen {
            changed_at,
            unplaced,
            secret_env: self.read_env()?.into_keys().collect(),
        })
    }

    /// Settles a login that lies beside the store, as the person said: `take` it, or keep the one
    /// in the store. A run that still lives is linked to whichever stays.
    pub fn settle_unplaced(&self, run: &RunHome, take: bool) -> io::Result<()> {
        let Some(_held) = self.lock()? else {
            return Ok(());
        };
        let unplaced = self.unplaced(&run.run);
        let Some(login) = contents_if_any(&unplaced)? else {
            return Ok(());
        };
        if take {
            replace_proved(&self.file(), &login)?;
        } else if let Some(note) = read_record::<HomeNote>(&run.note())? {
            // From here on the run's own login says nothing new.
            let note = HomeNote {
                login: Some(fingerprint(&login)),
                ..note
            };
            write_record(&run.note(), &note)?;
        }
        remove(&unplaced)
    }

    /// The first half of deleting the login: nobody finds it any more, and no run brings one back.
    /// A run that still lives keeps a login of its own until it ends. Done again after a crash, it
    /// goes on where it was: the mark is set only once every run has its own.
    pub fn put_away(&self, home: &Home) -> io::Result<()> {
        // From here on nobody makes the folder any more, also where there is none.
        let aside = self.aside()?;
        make_folder(&aside)?;
        let Some(_held) = self.hold(false)? else {
            return Ok(());
        };
        let runs: Vec<RunHome> = self
            .homes()?
            .iter()
            .filter_map(|run| RunHome::of(home, &RunId::new(run).ok()?).ok())
            .collect();
        // What a harness wrote meanwhile comes first, so that every run gets the newest.
        for run in &runs {
            self.rounds(run, &mut reach)?;
        }
        if let Some(login) = contents_if_any(&self.file())? {
            for run in &runs {
                self.leave_a_copy(run, &login)?;
            }
        }
        replace_proved(&self.folder.join(GONE), b"")?;
        seam::reach(seam::DELETE_MARKED);
        for name in names_in(&self.folder)? {
            if name != HOMES && name != GONE {
                rename(&self.folder.join(&name), &aside.join(&name))?;
                seam::reach(seam::DELETE_MOVED);
            }
        }
        self.leave_nothing_of_a_deleted_one()
    }

    /// The second half: what was put away is removed.
    pub fn destroy(&self) -> io::Result<()> {
        remove_folder(&self.aside()?)
    }

    /// Gives a run a login of its own in the place of its link, which would lead nowhere from now
    /// on. It goes with the home. A run whose harness has put a file there has one already.
    fn leave_a_copy(&self, run: &RunHome, login: &[u8]) -> io::Result<()> {
        let (place, out) = self.places_in(&self.home_of(run));
        if what_stands_at(&place)? != Stands::Link {
            return Ok(());
        }
        replace_proved(&out, login)?;
        if exchange_names(&out, &place).is_err() {
            // Where names cannot be exchanged the copy goes over the link all the same: with the
            // link the run would lose its login for certain.
            rename(&out, &place)?;
        } else if what_stands_at(&out)? != Stands::Link {
            // The harness was faster, and its login is the newer one.
            exchange_names(&out, &place)?;
            return remove(&out);
        }
        remove(&out)?;
        let note = read_record::<HomeNote>(&run.note())?.unwrap_or_default();
        let note = HomeNote {
            login: Some(fingerprint(login)),
            bringing: None,
            ..note
        };
        write_record(&run.note(), &note)
    }
}
