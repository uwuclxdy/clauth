//! What the core asks for outside itself. Each effect is a task with a deadline and comes back as
//! an event. Every one of them has to end before the engine lets go: a file that is written after
//! the lock is free would be written by somebody who is not the engine.

use std::{future::Future, io, path::Path, sync::PoisonError, time::Duration};

use serde_json::Value;
use tokio::sync::{
    mpsc::{UnboundedSender, unbounded_channel},
    oneshot,
};

use super::{
    Engine, Loop, Phase, alert, blocking,
    follow::{Order, follow_run},
    logins,
};
use crate::{
    core::{
        Effect, Event, action, profile,
        run::{self, Admitted},
        setting, usage,
    },
    engine::LogEvent,
    harness::claude::last_reply,
    login::{
        Login, RunHome,
        secrets::{below, brought_by},
    },
    platform::{Home, is_folder, remove_folder, seam, start_apart, within, write_record},
    store,
    types::{
        action::ActionId,
        common::{Harness, Secret, Time},
        private::{KeyWrite, Landed, LaunchNote, RUN_FILES, Reading, RunSecrets},
        profile::ProfileId,
        run::RunId,
    },
    wire::{Reply, anthropic::STATUS_LINE},
};

/// How long the change of a file may take. On Windows alone a rename is tried again for 2 s.
const WRITE: Duration = Duration::from_secs(10);
/// How long a look into a chat may take.
const READ_CHAT: Duration = Duration::from_secs(5);

impl Loop {
    /// Begins an effect.
    pub(super) fn begin(&mut self, effect: Effect) {
        let engine = self.engine.clone();
        match effect {
            Effect::Setting(setting::Effect::Write { action, write }) => {
                self.under_way.insert(action.clone());
                let name = format!("config.write of {action}");
                let (begin, begun) = oneshot::channel();
                let (id, writer) = (action.clone(), engine.clone());
                // It gets its place in the line here, so changes land in the order in which they
                // were asked for.
                let written = engine.write_file(move || {
                    // Taken in its turn among the reads, so that the later number has seen more.
                    let look = writer.next_number();
                    // The effect may be gone with its engine.
                    let _heard = begin.send(());
                    (look, logins::write_config(&writer, &id, &write))
                });
                self.launch(name, async move {
                    // Its time begins when its turn comes. The ones before it have their own.
                    let written = async {
                        drop(begun.await);
                        timed(&engine, "config.write", WRITE, written).await
                    };
                    let event = match written.await {
                        Some(Ok((look, (result, config)))) => setting::Event::Written {
                            action,
                            result,
                            config,
                            look,
                        },
                        Some(Err(_)) | None => setting::Event::Lost { action },
                    };
                    Some(Event::Setting(engine.entered(event)))
                });
            }
            Effect::Profile(effect) => self.begin_on_login(effect),
            Effect::Run(effect) => self.begin_on_run(effect),
            Effect::Usage(usage::Effect::ReadChatEnd { reading }) => {
                let folder = self.claude.clone();
                self.launch("usage.read_chat_end".to_owned(), async move {
                    let at = chat_end(&engine, folder.as_path(), &reading).await;
                    let landed = status_line(reading, at, engine.clock().wall());
                    let event = usage::Event::Landed(Box::new(landed));
                    Some(Event::Usage(engine.entered(event)))
                });
            }
            Effect::Usage(usage::Effect::Alert { say }) => {
                let home = engine.home().clone();
                self.launch("usage.alert".to_owned(), async move {
                    let rang = blocking(move || alert::ring(&home, &say)).await;
                    if let Ok(Err(error)) = rang {
                        engine.log(&LogEvent::Failed {
                            what: "usage.alert_command".to_owned(),
                            why: error.to_string(),
                        });
                    }
                    None
                });
            }
            Effect::Usage(usage::Effect::Thin { raw, hours }) => {
                self.launch("usage.thin".to_owned(), async move {
                    // One piece after the other, and whoever writes meanwhile comes in between.
                    while engine.phase() < Phase::LettingGo {
                        let piece = engine.write(move |database| database.thin(raw, hours));
                        match piece.await {
                            Ok(Ok(true)) => {}
                            Ok(Ok(false)) | Err(_) => break,
                            Ok(Err(error)) => {
                                engine.log(&LogEvent::Failed {
                                    what: "usage.thin".to_owned(),
                                    why: error.to_string(),
                                });
                                break;
                            }
                        }
                    }
                    None
                });
            }
            Effect::Usage(usage::Effect::ForgetFile { taken }) => {
                let home = engine.home().clone();
                self.launch("usage.forget_file".to_owned(), async move {
                    let forgotten = blocking(move || store::forget_reading(&home, &taken)).await;
                    if let Ok(Err(error)) = forgotten {
                        engine.log(&LogEvent::Failed {
                            what: "usage.forget_file".to_owned(),
                            why: error.to_string(),
                        });
                    }
                    None
                });
            }
            #[cfg(feature = "seams")]
            Effect::Action(crate::core::action::Effect::MadeUp { action, seconds }) => {
                self.under_way.insert(action.clone());
                self.launch(format!("seam.effect of {action}"), async move {
                    engine.clock().pass(Duration::from_secs(seconds)).await;
                    let event = crate::core::action::Event::MadeUpDone { action };
                    Some(Event::Action(engine.entered(event)))
                });
            }
            #[cfg(not(feature = "seams"))]
            Effect::Action(effect) => match effect {},
            other => unreachable_effect(other),
        }
    }

    /// Begins an effect on the login of a profile.
    fn begin_on_login(&mut self, effect: profile::Effect) {
        use profile::{Deleted, Effect as On};
        let engine = self.engine.clone();
        let (On::PutAway { profile, .. }
        | On::DropTable { profile, .. }
        | On::Destroy { profile, .. }
        | On::SettleLogin { profile, .. }) = &effect;
        let login = self.login_of(profile);
        match effect {
            // A profile without a login has nothing to put away and nothing to destroy.
            On::PutAway { action, profile } => {
                self.delete(action, profile, move |engine| {
                    login.map_or(Ok(()), |login| login.put_away(engine.home()))?;
                    Ok(Deleted::PutAway)
                });
            }
            On::DropTable { action, profile } => {
                let id = profile.clone();
                self.delete(action, profile, move |engine| {
                    let writer = engine.clone();
                    // In its turn among the reads and the other writes, and numbered there.
                    let dropped = engine.write_file(move || {
                        let look = writer.next_number();
                        (look, writer.config_files().drop_profile(&id))
                    });
                    match dropped.blocking_recv().map_err(io::Error::other)? {
                        (look, (KeyWrite::Written, config)) => {
                            seam::reach(seam::DELETE_NAMELESS);
                            Ok(Deleted::Nameless { config, look })
                        }
                        (_, (why, _)) => Err(io::Error::other(format!("profiles.toml: {why:?}"))),
                    }
                });
            }
            On::Destroy { action, profile } => {
                self.delete(action, profile, move |_| {
                    login.map_or(Ok(()), |login| login.destroy())?;
                    seam::reach(seam::DELETE_DONE);
                    Ok(Deleted::Destroyed)
                });
            }
            On::SettleLogin { profile, run, take } => {
                let Some(login) = login else { return };
                self.launch(format!("the login of {profile}"), async move {
                    let (home, its) = (engine.home().clone(), login.clone());
                    let settled =
                        blocking(move || its.settle_unplaced(&RunHome::of(&home, &run)?, take));
                    if let Err(error) = settled.await.map_err(io::Error::other).flatten() {
                        engine.log_failed(&format!("the login of {profile}"), &error);
                    }
                    // Where it still lies beside the store, the person is asked again.
                    logins::look_and_tell(&engine, &profile, login).await;
                    None
                });
            }
        }
    }

    /// Does one step of a delete.
    fn delete(
        &mut self,
        action: ActionId,
        profile: ProfileId,
        work: impl FnOnce(&Engine) -> io::Result<profile::Deleted> + Send + 'static,
    ) {
        let id = action.clone();
        self.step_of_flow(action, format!("the delete of {profile}"), move |engine| {
            let event = profile::Event::Deleting {
                action: id,
                profile,
                done: work(engine)?,
            };
            Ok(Event::Profile(engine.entered(event)))
        });
    }

    /// Does one step of a flow, on a thread that may block. The core begins the flow again after a
    /// while when the step fails, so each step has to be one that may be done twice.
    fn step_of_flow(
        &mut self,
        action: ActionId,
        what: String,
        work: impl FnOnce(&Engine) -> io::Result<Event> + Send + 'static,
    ) {
        self.under_way.insert(action.clone());
        let (engine, worker) = (self.engine.clone(), self.engine.clone());
        self.launch(format!("{what}, {action}"), async move {
            let done = blocking(move || work(&worker)).await;
            let done = done.map_err(io::Error::other).flatten();
            Some(done.unwrap_or_else(|error| {
                engine.log_failed(&what, &error);
                Event::Action(engine.entered(action::Event::Failed { action }))
            }))
        });
    }

    /// Begins an effect on a run.
    fn begin_on_run(&mut self, effect: run::Effect) {
        let engine = self.engine.clone();
        match effect {
            run::Effect::Admit {
                action,
                launch,
                env,
            } => {
                self.under_way.insert(action.clone());
                let login = self.login_of(&launch.profile);
                let home = engine.home().clone();
                self.launch(format!("run.admit of {action}"), async move {
                    let (id, note) = (action.clone(), launch.clone());
                    let admitted = blocking(move || {
                        let login = login.ok_or(io::ErrorKind::NotFound)?;
                        admit(&home, &id, &note, &env, &login)
                    });
                    let admitted = admitted.await.map_err(io::Error::other).flatten();
                    let result = admitted.unwrap_or_else(|error| {
                        engine.log_failed(&format!("run {}", launch.run), &error);
                        Admitted::NotSaved
                    });
                    let event = run::Event::Admitted {
                        action,
                        launch,
                        result,
                    };
                    Some(Event::Run(engine.entered(event)))
                });
            }
            run::Effect::Follow { run } => {
                self.follow(run);
            }
            run::Effect::Start { run } => {
                self.launch(format!("the runner of {run}"), async move {
                    let id = run.clone();
                    let started = blocking(move || {
                        let name = format!("clauth-{id}");
                        start_apart(&["__runner", id.as_str()], &name)
                    });
                    // A run whose runner never comes is settled by whoever follows it.
                    if let Err(error) = started.await.map_err(io::Error::other).flatten() {
                        engine.log_failed(&format!("the runner of {run}"), &error);
                    }
                    None
                });
            }
            run::Effect::Tell { action, run, wish } => {
                self.under_way.insert(action.clone());
                if self.follow(run).send((action.clone(), wish)).is_err() {
                    // Its follower ended, because nobody can reach the run any more.
                    let event = Event::Run(engine.entered(run::Event::NotTold { action }));
                    self.launch("run.tell".to_owned(), async move { Some(event) });
                }
            }
        }
    }

    /// Stays with a run, and gives the way to its runner.
    pub(super) fn follow(&mut self, run: RunId) -> &UnboundedSender<Order> {
        self.runners.entry(run).or_insert_with_key(|run| {
            let (orders, line) = unbounded_channel();
            let engine = self.engine.clone();
            self.followers.spawn(follow_run(engine, run.clone(), line));
            orders
        })
    }

    /// The login of a profile, `None` where its id is no name of a folder.
    fn login_of(&self, profile: &ProfileId) -> Option<Login> {
        let shown = self.world.profile.shown.get(profile);
        let harness = Harness::meant(shown.and_then(|shown| shown.harness.as_ref()));
        logins::of(self.engine.home(), profile, harness).ok()
    }

    /// Runs the effect beside the loop, under a name that the log can give when it does not end.
    pub(super) fn launch(
        &mut self,
        name: String,
        effect: impl Future<Output = Option<Event>> + Send + 'static,
    ) {
        let engine = self.engine.clone();
        let number = engine.next_number();
        engine
            .0
            .under_way
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(number, name);
        self.effects.spawn(async move {
            let event = effect.await;
            engine
                .0
                .under_way
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&number);
            event
        });
    }
}

/// Makes the folder of a run and leaves its variables with the login. Done twice it is the same.
fn admit(
    home: &Home,
    action: &ActionId,
    launch: &LaunchNote,
    env: &Value,
    login: &Login,
) -> io::Result<Admitted> {
    if !is_folder(&launch.folder).unwrap_or_default() {
        return Ok(Admitted::FolderMissing);
    }
    let run_home = RunHome::of(home, &launch.run)?;
    let folder = home.run(&launch.run)?;
    let stored = login.read_env()?;
    // A null stands for a secret, which lies with the login.
    let value = |name: &String, value: &Value| {
        let plain = value.as_str().map(Secret::new);
        Some((name.clone(), plain.or_else(|| stored.get(name).cloned())?))
    };
    let env = env.as_object().into_iter().flatten();
    let secrets = RunSecrets {
        v: RUN_FILES,
        profile: env.filter_map(|(name, one)| value(name, one)).collect(),
        launch: below("/spec/env/", brought_by(home, action)?),
    };
    // The folder comes first: whatever is left of a cut-off start is found by it.
    let kept = write_record(&folder.join("launch.toml"), launch)
        .and_then(|()| login.keep_secrets(&run_home, &secrets));
    match kept {
        Ok(()) => Ok(Admitted::Yes),
        Err(error) => {
            remove_folder(&folder)?;
            if error.kind() == io::ErrorKind::NotFound {
                return Ok(Admitted::ProfileGone);
            }
            Err(error)
        }
    }
}

/// The domains without an effect have an empty type for it, so none of theirs ever gets here.
fn unreachable_effect(effect: Effect) {
    drop(effect);
}

/// What the work gave, `None` when it took longer than it may. What it gives after that is dropped.
async fn timed<T>(
    engine: &Engine,
    effect: &str,
    longest: Duration,
    work: impl Future<Output = T>,
) -> Option<T> {
    let done = within(engine.clock(), engine.after(longest), work).await;
    if done.is_none() {
        engine.log(&LogEvent::OverDeadline {
            effect: effect.to_owned(),
            seconds: longest.as_secs(),
        });
    }
    done
}

/// What a status line showed, true at the time of the chat's last reply. Without one it says
/// nothing, and only its file goes.
fn status_line(reading: Reading, at: Option<Time>, now: Time) -> Landed {
    let input = Reply::good(serde_json::to_vec(&reading).unwrap_or_default());
    let read = at.map(|at| (STATUS_LINE.read)(&[input], at));
    Landed {
        on: None,
        source: STATUS_LINE.source,
        at: at.unwrap_or(now),
        read: read.unwrap_or_default(),
        file: Some(reading),
    }
}

/// When the last reply of the reading's chat was written.
async fn chat_end(engine: &Engine, folder: &Path, reading: &Reading) -> Option<Time> {
    let folder = folder.to_path_buf();
    let chat = reading.chat.clone();
    let now = engine.clock().wall();
    let looked = blocking(move || last_reply(&folder, Path::new(&chat), now));
    timed(engine, "usage.read_chat_end", READ_CHAT, looked)
        .await?
        .ok()?
}
