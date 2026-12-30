//! `runner`: the process beside a child. It may use `client`, `platform`, `types`, `login::take_back` and `harness::child`.
//!
//! It needs no engine: what it finds and what it leaves are files in `runs/<id>/`, and an engine
//! that wants to hear more connects to it. It sleeps until the child, a signal, the engine or the
//! harness's login wakes it, and has no timer but while an end was asked for.

mod talk;

use std::{io, path::PathBuf, time::Duration};

use tokio::task::JoinHandle;

use crate::{
    harness::child::{NoChild, chosen_folder, login_of, put_together},
    login::take_back::{Back, Login, RunHome},
    platform::{
        Clock, Durable, END_WITHIN, Ended, Held, Home, Listener, Stdio, Tell, Watch, append_line,
        contents_if_any, has_terminal, read_record, reference, replace, seam, variable,
        write_record,
    },
    types::{
        private::{ChildNote, EndNote, FromRunner, LaunchNote, RUN_FILES, ToRunner},
        run::{RunId, RunOutcome},
    },
};
use talk::Talk;

/// The run in the hands of this process.
struct Runner {
    home: Home,
    clock: Clock,
    launch: LaunchNote,
    /// `runs/<id>/`.
    folder: PathBuf,
    login: Login,
    run_home: RunHome,
}

/// Carries the run from its start to its end, and says how its child ended. A run that has a runner
/// already is left alone.
pub(crate) fn carry(home: Home, run: &RunId) -> Result<Ended, String> {
    let runner = Runner::claim(home, run)?;
    // One thread. What blocks has another for a moment.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_keep_alive(Duration::from_millis(1))
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(runner.carry())
}

impl Runner {
    /// Takes the run, if nobody has.
    fn claim(home: Home, run: &RunId) -> Result<Self, String> {
        let words = |error: io::Error| format!("run {run}: {error}"); // PLACEHOLDER(copy)
        let folder = home.run(run).map_err(words)?;
        let launch: LaunchNote = read_record(&folder.join("launch.toml"))
            .and_then(|note| note.ok_or_else(|| io::ErrorKind::NotFound.into()))
            .map_err(words)?;
        let kind = login_of(&launch.harness).ok_or_else(|| NoChild::Unsupported.to_string())?;
        let login = Login::of(&home, &launch.profile, kind).map_err(words)?;
        let run_home = RunHome::of(&home, run).map_err(words)?;
        if !run_home
            .claim(home.runner_socket(run).ok())
            .map_err(words)?
        {
            return Err(format!("Run {run} was started already.")); // PLACEHOLDER(copy)
        }
        seam::reach(seam::RUN_CLAIMED);
        Ok(Self {
            home,
            clock: Clock::real(),
            launch,
            folder,
            login,
            run_home,
        })
    }

    async fn carry(self) -> Result<Ended, String> {
        // A run without its socket goes on all the same: the engine finds it by its files.
        let listener = self
            .listen()
            .inspect_err(|error| self.log("its socket", error));
        let mut talk = Talk::new(listener.ok());
        let mut end = EndNote::crashed(None, self.clock.wall());
        let answer = match self.start() {
            Ok((mut held, began)) => {
                talk.tell(FromRunner::Started).await;
                let (ended, was_asked) = self.stay(&mut held, &mut talk).await;
                held.bury(was_asked);
                end.outcome = outcome_of(ended, was_asked);
                (end.code, end.signal) = (ended.code, ended.signal);
                end.started = Some(began.at);
                Ok(ended)
            }
            Err(error) => {
                self.log("its start", &error);
                Err(error.to_string())
            }
        };
        end.ended = self.clock.wall();
        match self.login.settle(&self.run_home, end) {
            Ok(()) => talk.tell(FromRunner::Ended).await,
            // Without the last file the next engine does the same once more.
            Err(error) => self.log("its end", &error),
        }
        talk.close();
        answer
    }

    fn listen(&self) -> io::Result<Listener> {
        Listener::bind(&self.home.runner_socket(&self.launch.run)?)
    }

    /// Builds the home and starts the child. It runs only once its reference is on the disk.
    fn start(&self) -> io::Result<(Held, ChildNote)> {
        let from = chosen_folder(&self.launch.harness, variable, self.home.root());
        // They are gone with a profile that was deleted meanwhile, and then nothing is made.
        let secrets = self.login.read_secrets(&self.run_home)?;
        self.login.make_home(&self.run_home, from)?;
        let stdio = if has_terminal() && !self.launch.by_engine {
            Stdio::Terminal
        } else {
            Stdio::Files {
                out: self.folder.join("stdout"),
                err: self.folder.join("stderr"),
            }
        };
        let home = self.login.home_of(&self.run_home);
        let child = put_together(&self.launch, &secrets, &self.outer()?, &home, stdio)
            .map_err(io::Error::other)?;
        let names: String = child
            .set
            .iter()
            .map(|(name, _)| format!("{name}\n"))
            .collect();
        replace(
            &self.folder.join("env-names"),
            names.as_bytes(),
            Durable::No,
        )?;
        let mut held = Held::start(&child)?;
        seam::reach(seam::CHILD_HELD);
        let note = ChildNote {
            v: RUN_FILES,
            process: reference(held.pid())?,
            at: self.clock.wall(),
        };
        write_record(&self.folder.join("child.toml"), &note)?;
        seam::reach(seam::CHILD_WRITTEN);
        held.release()?;
        Ok((held, note))
    }

    /// The variables that the run around this one got: none without such a run, or before it wrote
    /// them down. Where they stand and cannot be read, the child would inherit them, secrets among
    /// them.
    fn outer(&self) -> io::Result<Vec<String>> {
        let Some(run) = &self.launch.inside else {
            return Ok(Vec::new());
        };
        let names = self
            .home
            .run(run)
            .and_then(|folder| contents_if_any(&folder.join("env-names")))
            .and_then(|names| {
                String::from_utf8(names.unwrap_or_default()).map_err(io::Error::other)
            });
        // PLACEHOLDER(copy)
        let names = names.map_err(|error| {
            io::Error::other(format!(
                "the variables of run {run} are unreadable: {error}"
            ))
        })?;
        Ok(names.lines().map(ToOwned::to_owned).collect())
    }

    /// Stays beside the child until it has ended, and says whether somebody asked for that.
    async fn stay(&self, held: &mut Held, talk: &mut Talk) -> (Ended, bool) {
        let watch = Watch::on(
            &self.login.folders_of(&self.run_home),
            self.login.may_concern(&self.run_home),
        );
        // Then its login comes back at the end alone.
        let watch = watch.inspect_err(|error| self.log("the watch on its login", error));
        let watch = watch.ok();
        // The harness may have been faster than the watch.
        let mut taking = Some(self.take_back());
        let mut look_again = false;
        let mut kill_at: Option<Duration> = None;
        loop {
            tokio::select! {
                ended = held.ended() => {
                    if let Some(taking) = taking {
                        self.took(taking.await, talk).await;
                    }
                    let ended = ended.unwrap_or_else(|error| {
                        self.log("the wait for its child", &error);
                        Ended { code: None, signal: None }
                    });
                    return (ended, kill_at.is_some());
                }
                () = changed(watch.as_ref()) => {
                    if taking.is_none() {
                        taking = Some(self.take_back());
                    } else {
                        look_again = true;
                    }
                }
                took = done(&mut taking) => {
                    self.took(took, talk).await;
                    taking = std::mem::take(&mut look_again).then(|| self.take_back());
                }
                asked = talk.next() => {
                    let ask = match asked {
                        ToRunner::Interrupt { ask } => {
                            held.tell(Tell::Interrupt);
                            ask
                        }
                        ToRunner::End { ask } => {
                            if kill_at.is_none() {
                                held.tell(Tell::End);
                                kill_at = Some(self.clock.boot().saturating_add(END_WITHIN));
                            }
                            ask
                        }
                    };
                    talk.tell(FromRunner::Did { ask }).await;
                }
                () = self.clock.until(kill_at.unwrap_or(Duration::MAX)), if kill_at.is_some() => {
                    held.tell(Tell::Kill);
                    // Nothing outlives that, so there is no other time to wait for.
                    kill_at = Some(Duration::MAX);
                }
            }
        }
    }

    /// Takes the login back on a thread of its own: the lock may be held by another for a while.
    #[expect(
        clippy::disallowed_methods,
        reason = "the runner's one work that blocks beside its child"
    )]
    fn take_back(&self) -> JoinHandle<io::Result<Back>> {
        let (login, home) = (self.login.clone(), self.run_home.clone());
        tokio::task::spawn_blocking(move || login.take_back(&home))
    }

    async fn took(&self, took: Result<io::Result<Back>, tokio::task::JoinError>, talk: &mut Talk) {
        match took.map_err(io::Error::other).flatten() {
            Ok(Back::Placed | Back::Parked) => talk.tell(FromRunner::LoginTaken).await,
            Ok(Back::Nothing | Back::Gone) => {}
            // The login still stands in the home, and the end looks once more.
            Err(error) => self.log("its login", &error),
        }
    }

    fn log(&self, what: &str, error: &io::Error) {
        let at = self.clock.wall().to_string();
        let day = at.split('T').next().unwrap_or_default();
        let file = self.home.log().join(format!("{day}.log"));
        let line = format!("{at} failed: {what}, run {}: {error}", self.launch.run); // PLACEHOLDER(copy)
        // Where the disk takes nothing, nobody can be told.
        drop(append_line(&file, &line));
    }
}

/// What the end of the child means.
fn outcome_of(ended: Ended, was_asked: bool) -> RunOutcome {
    /// SIGHUP, SIGINT, SIGQUIT and SIGTERM: somebody wanted it to end.
    const WANTED: [i32; 4] = [1, 2, 3, 15];
    if was_asked || ended.signal.is_some_and(|signal| WANTED.contains(&signal)) {
        RunOutcome::Stopped
    } else if ended.code.is_some() {
        RunOutcome::Finished
    } else {
        RunOutcome::Crashed
    }
}

async fn changed(watch: Option<&Watch>) {
    match watch {
        Some(watch) => watch.changed().await,
        None => std::future::pending().await,
    }
}

/// Waits for the work, for ever without one, and takes it away once it is done.
async fn done<T>(work: &mut Option<JoinHandle<T>>) -> Result<T, tokio::task::JoinError> {
    match work {
        Some(running) => {
            let done = running.await;
            *work = None;
            done
        }
        None => std::future::pending().await,
    }
}
