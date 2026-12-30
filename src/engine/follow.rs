//! What the engine stays with for as long as it is one: each run until its end, and the files that a
//! person may edit. Such a follower tells the loop what it sees, and ends when the engine lets go;
//! the next engine finds everything in the files again.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, split},
    sync::mpsc::UnboundedReceiver,
};

use super::{Engine, LogEvent, Phase, blocking, logins};
use crate::{
    core::{
        Event, profile,
        run::{self, Found, Wish},
        setting,
    },
    login::{Login, RunHome},
    platform::{
        Clock, Life, Stream, Watch, connect, end_of, follow, life_of, make_folder, my_pid,
        names_in, read_record,
    },
    types::{
        action::ActionId,
        common::Time,
        private::{
            ChildNote, EndNote, FromRunner, LaunchNote, LoginSeen, ProcessRef, RunnerNote, ToRunner,
        },
        profile::ProfileId,
        run::RunId,
    },
};

/// How long a run waits for its runner after it was written down. Whoever asked starts it at once.
const CLAIM_WITHIN: Duration = Duration::from_secs(20);
/// The first and the longest wait before something is tried again that nobody tells about.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_mins(1);

/// From this pause on a runner that lives and does not answer is one that cannot.
const DEAF_AFTER: Duration = Duration::from_secs(4);

/// Something for a runner, and the action that wants it.
pub(super) type Order = (ActionId, Wish);

/// What an engine makes of the folder of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finding {
    /// The last word stands there.
    Over,
    /// A runner has it in its hands, also where the child is gone: it is taking the login back.
    Carried,
    /// The runner died, the child lives. Nobody touches either.
    Alone,
    /// Neither lives, and nobody wrote the end.
    Dead,
    /// No runner has come yet.
    Unclaimed,
    /// It runs, or ran, where nobody here can look.
    Elsewhere,
}

/// The table: whether the last word stands there, and the life of the runner and of the child,
/// `None` where no file names one.
fn judge(has_end: bool, runner: Option<Life>, child: Option<Life>) -> Finding {
    match (runner, child) {
        _ if has_end => Finding::Over,
        (Some(Life::Lives), _) => Finding::Carried,
        (Some(Life::Unknown), _) | (_, Some(Life::Unknown)) => Finding::Elsewhere,
        // Whoever starts a child stands there before it: where one is seen, the next look sees both.
        (None, _) => Finding::Unclaimed,
        (Some(Life::Dead), Some(Life::Lives)) => Finding::Alone,
        (Some(Life::Dead), Some(Life::Dead) | None) => Finding::Dead,
    }
}

/// The files of a run, and what they mean.
#[derive(Debug)]
struct Look {
    end: Option<EndNote>,
    runner: Option<RunnerNote>,
    child: Option<ChildNote>,
    finding: Finding,
}

impl Look {
    /// Looks whether each one lives before it reads what that one writes, and at the end last: what
    /// a dead runner left is final.
    fn at(folder: &Path, life_of: impl Fn(&ProcessRef) -> Life) -> io::Result<Self> {
        let runner: Option<RunnerNote> = read_record(&folder.join("runner.toml"))?;
        let its_life = runner.as_ref().map(|runner| {
            let life = life_of(&runner.process);
            // This engine took the place of a runner that never came, and has yet to settle it.
            let is_this = life == Life::Lives && runner.process.pid == my_pid();
            if is_this { Life::Dead } else { life }
        });
        let child: Option<ChildNote> = read_record(&folder.join("child.toml"))?;
        let childs_life = child.as_ref().map(|child| life_of(&child.process));
        let end: Option<EndNote> = read_record(&folder.join("end.toml"))?;
        let finding = judge(end.is_some(), its_life, childs_life);
        Ok(Self {
            end,
            runner,
            child,
            finding,
        })
    }
}

/// One run, as its follower holds it.
struct Follower {
    engine: Engine,
    run: RunId,
    folder: PathBuf,
    login: Login,
    run_home: RunHome,
    launch: LaunchNote,
    orders: UnboundedReceiver<Order>,
    /// Those that no runner has heard yet.
    waiting: Vec<Order>,
}

/// Follows a run until its end is taken in, or until the engine lets go.
pub(super) async fn follow_run(engine: Engine, run: RunId, orders: UnboundedReceiver<Order>) {
    let home = engine.home().clone();
    let id = run.clone();
    let found = blocking(move || {
        let folder = home.run(&id)?;
        let launch: LaunchNote =
            read_record(&folder.join("launch.toml"))?.ok_or(io::ErrorKind::NotFound)?;
        let login = logins::of(&home, &launch.profile, &launch.harness)?;
        Ok::<_, io::Error>((folder, login, RunHome::of(&home, &id)?, launch))
    });
    let follower = match flat(found.await) {
        Ok((folder, login, run_home, launch)) => Follower {
            engine,
            run,
            folder,
            login,
            run_home,
            launch,
            orders,
            waiting: Vec::new(),
        },
        Err(error) => {
            // Its folder was taken away, and nobody can say what became of it.
            engine.log_failed(&format!("run {run}"), &error);
            engine
                .happened(found_out(&engine, &run, Found::Unknown))
                .await;
            return;
        }
    };
    let letting_go = follower.engine.clone();
    tokio::select! {
        biased;
        () = letting_go.reached(Phase::LettingGo) => {}
        () = follower.follow() => {}
    }
}

fn flat<T>(result: Result<io::Result<T>, tokio::task::JoinError>) -> io::Result<T> {
    result.map_err(io::Error::other).flatten()
}

fn found_out(engine: &Engine, run: &RunId, found: Found) -> Event {
    Event::Run(engine.entered(run::Event::Found {
        run: run.clone(),
        found,
    }))
}

impl Follower {
    async fn follow(mut self) {
        let mut pause = FIRST_PAUSE;
        loop {
            // It watches first and looks then, so nothing happens between the two.
            let watch = Watch::on(std::slice::from_ref(&self.folder), |_| true).ok();
            let folder = self.folder.clone();
            let look = match flat(blocking(move || Look::at(&folder, life_of)).await) {
                Ok(look) => look,
                Err(error) => {
                    self.engine.log_failed(&format!("run {}", self.run), &error);
                    self.nobody_hears().await;
                    self.wait(None, None, LONGEST_PAUSE).await;
                    continue;
                }
            };
            if let Some(child) = look.child.as_ref().filter(|_| look.end.is_none()) {
                self.tell(Found::Running(child.at)).await;
            }
            match look.finding {
                Finding::Over => {
                    if let Some(end) = look.end {
                        self.look_at_login().await;
                        self.tell(Found::Ended(Box::new(end))).await;
                    }
                    return;
                }
                Finding::Elsewhere => {
                    self.nobody_hears().await;
                    return self.tell(Found::Unknown).await;
                }
                Finding::Carried => {
                    let runner = look.runner.as_ref();
                    let socket = runner.and_then(|runner| runner.socket.clone());
                    if let Some(socket) = socket
                        && let Ok(stream) = connect(&socket).await
                    {
                        self.talk(stream).await;
                        pause = FIRST_PAUSE;
                        continue;
                    }
                    // One that has only just begun may not listen yet.
                    if pause >= DEAF_AFTER {
                        self.nobody_hears().await;
                    }
                    let process = runner.map(|runner| runner.process.clone());
                    self.wait(watch.as_ref(), process, pause).await;
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
                Finding::Alone => {
                    self.nobody_hears().await;
                    let process = look.child.map(|child| child.process);
                    self.wait(None, process, Duration::MAX).await;
                }
                Finding::Dead => {
                    if let Err(error) = self.settle(look.child.map(|child| child.at)).await {
                        self.engine.log_failed(&format!("run {}", self.run), &error);
                        self.engine.clock().pass(pause).await;
                        pause = (pause * 2).min(LONGEST_PAUSE);
                    }
                }
                Finding::Unclaimed => {
                    let since = self.launch.at.as_millis();
                    let waited = self.engine.clock().wall().as_millis().saturating_sub(since);
                    let waited = Duration::from_millis(waited.try_into().unwrap_or_default());
                    let left = CLAIM_WITHIN.saturating_sub(waited);
                    if left.is_zero() {
                        // Whoever comes now finds that it is too late.
                        if let Err(error) = self.claim().await {
                            self.engine.log_failed(&format!("run {}", self.run), &error);
                            self.engine.clock().pass(LONGEST_PAUSE).await;
                        }
                    } else {
                        self.wait(watch.as_ref(), None, left).await;
                    }
                }
            }
        }
    }

    async fn tell(&self, found: Found) {
        let event = found_out(&self.engine, &self.run, found);
        self.engine.happened(event).await;
    }

    async fn look_at_login(&self) {
        let (engine, login) = (&self.engine, self.login.clone());
        logins::look_and_tell(engine, &self.launch.profile, login).await;
    }

    /// Tells whoever wants something of the run that nobody can carry it out.
    async fn nobody_hears(&mut self) {
        for (action, _) in std::mem::take(&mut self.waiting) {
            self.answer(run::Event::NotTold { action }).await;
        }
    }

    /// Waits for whatever comes first: a change in the folder, the end of the process, this time,
    /// an order.
    async fn wait(
        &mut self,
        watch: Option<&Watch>,
        process: Option<ProcessRef>,
        longest: Duration,
    ) {
        let until = self.engine.after(longest);
        let changed = async {
            match watch {
                Some(watch) => watch.changed().await,
                None => std::future::pending().await,
            }
        };
        let ended = async {
            let waited = match &process {
                Some(process) => end_of(process).await,
                None => std::future::pending().await,
            };
            if waited.is_err() {
                // The system cannot tell, so it is asked again after a while.
                self.engine.clock().pass(LONGEST_PAUSE).await;
            }
        };
        tokio::select! {
            () = changed => {}
            () = ended => {}
            () = self.engine.clock().until(until) => {}
            Some(order) = self.orders.recv() => self.waiting.push(order),
        }
    }

    /// Hears the runner and hands it the orders, until it ends or breaks off.
    async fn talk(&mut self, stream: Stream) {
        let (read, mut write) = split(stream);
        let mut lines = BufReader::new(read).lines();
        let mut open: Vec<(u64, Order)> = Vec::new();
        // The login may have changed while nobody listened.
        self.look_at_login().await;
        loop {
            // It is taken only when its turn comes, so none is lost to another branch.
            let next = async {
                if self.waiting.is_empty() {
                    self.orders.recv().await
                } else {
                    Some(self.waiting.remove(0))
                }
            };
            tokio::select! {
                line = lines.next_line() => {
                    let Some(line) = line.ok().flatten() else {
                        break;
                    };
                    match serde_json::from_str(&line) {
                        // A later runner says what this engine does not know.
                        Err(_) => {}
                        Ok(FromRunner::Started) => {
                            let file = self.folder.join("child.toml");
                            let child = blocking(move || read_record::<ChildNote>(&file)).await;
                            if let Ok(Some(child)) = flat(child) {
                                self.tell(Found::Running(child.at)).await;
                            }
                        }
                        Ok(FromRunner::LoginTaken) => self.look_at_login().await,
                        Ok(FromRunner::Did { ask }) => {
                            let done = open.iter().position(|(number, _)| *number == ask);
                            if let Some(place) = done {
                                let (_, (action, wish)) = open.swap_remove(place);
                                // The end is told by the run itself.
                                if wish == Wish::Interrupt {
                                    self.answer(run::Event::Told { action }).await;
                                }
                            }
                        }
                        Ok(FromRunner::Ended) => break,
                    }
                }
                order = next => {
                    let Some((action, wish)) = order else {
                        break;
                    };
                    let ask = self.engine.next_number();
                    let said = match wish {
                        Wish::Interrupt => ToRunner::Interrupt { ask },
                        Wish::End => ToRunner::End { ask },
                    };
                    open.push((ask, (action, wish)));
                    let line = serde_json::to_string(&said).unwrap_or_default();
                    if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        break;
                    }
                }
            }
        }
        for (_, (action, wish)) in open {
            if wish == Wish::Interrupt {
                self.answer(run::Event::NotTold { action }).await;
            }
        }
    }

    async fn answer(&self, event: run::Event) {
        let event = Event::Run(self.engine.entered(event));
        self.engine.happened(event).await;
    }

    /// Takes the place of a runner that never came.
    async fn claim(&self) -> io::Result<()> {
        let run_home = self.run_home.clone();
        // The next look finds that this engine has it, or who came first.
        flat(blocking(move || run_home.claim(None)).await).map(drop)
    }

    /// Does for a dead runner what it would have done, by the same function.
    async fn settle(&self, started: Option<Time>) -> io::Result<()> {
        let (login, run_home) = (self.login.clone(), self.run_home.clone());
        let end = EndNote::crashed(started, self.engine.clock().wall());
        flat(blocking(move || login.settle(&run_home, end)).await)
    }
}

/// Follows the files that a person may edit.
pub(super) async fn follow_config(engine: Engine) {
    let files = [engine.home().profiles_toml(), engine.home().settings_toml()];
    let folder = engine.home().config();
    let watch = blocking(move || {
        make_folder(&folder)?;
        // A file that is a link is saved where it leads.
        let mut folders = vec![folder];
        for file in files {
            let folder = follow(&file)?.parent().map(Path::to_path_buf);
            folders.extend(folder);
        }
        folders.sort_unstable();
        folders.dedup();
        // A link may lead to a file of any name. What is staged is nobody's save yet.
        Watch::on(&folders, |name| !name.starts_with('.'))
    });
    let watch = match flat(watch.await) {
        Ok(watch) => watch,
        // Then a person's change counts from the next start on, or with the next action.
        Err(error) => return engine.log_failed("the watch on config", &error),
    };
    let every = async {
        loop {
            // The first look finds what was saved while the engine began.
            let again = read_config(&engine).await;
            // A person's program takes its time, whatever clock the engine goes by.
            let clock = Clock::real();
            tokio::select! {
                () = watch.changed() => {}
                () = clock.pass(again.unwrap_or_default()), if again.is_some() => {}
            }
        }
    };
    tokio::select! {
        biased;
        () = engine.reached(Phase::LettingGo) => {}
        () = every => {}
    }
}

/// Reads both files in their turn among the writes, and takes its look there, so that a later look
/// is always a later read, and says after which time to do it again.
async fn read_config(engine: &Engine) -> Option<Duration> {
    let reader = engine.clone();
    let read = engine.write_file(move || {
        let look = reader.next_number();
        (look, logins::read_config(&reader))
    });
    match read.await {
        Ok((look, Ok((config, again, tidied)))) => {
            for (profile, login) in tidied {
                logins::look_and_tell(engine, &profile, login).await;
            }
            let event = setting::Event::Read { config, look };
            engine.happened(Event::Setting(engine.entered(event))).await;
            again
        }
        // The state stays as it was until the file can be read again.
        Ok((_, Err(error))) => {
            engine.log(&LogEvent::NotUsed {
                why: error.to_string(),
            });
            None
        }
        Err(_) => None,
    }
}

/// The runs that have a folder and that nobody wrote down: `known` says which are. One that this
/// engine cannot read hides no other.
pub(super) fn strays(
    engine: &Engine,
    known: impl Fn(&RunId) -> bool,
) -> io::Result<Vec<LaunchNote>> {
    let home = engine.home();
    let mut strays = Vec::new();
    for name in names_in(&home.runs())? {
        let Ok(run) = RunId::new(name) else {
            continue;
        };
        if !known(&run)
            && let Ok(folder) = home.run(&run)
        {
            match read_record(&folder.join("launch.toml")) {
                Ok(launch) => strays.extend(launch),
                Err(error) => engine.log_failed(&format!("run {run}"), &error),
            }
        }
    }
    Ok(strays)
}

/// An event about a login that somebody looked at.
pub(super) fn login_seen(engine: &Engine, profile: &ProfileId, seen: LoginSeen) -> Event {
    Event::Profile(engine.entered(profile::Event::LoginSeen {
        profile: profile.clone(),
        seen,
    }))
}

#[cfg(test)]
mod tests;
