//! What the engine answers its callers.

use std::{
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use super::{
    Actions, Ask, Caller, Engine, LogEvent, Phase, Rung, blocking,
    caller::{DESK, device_of},
    follow::login_seen,
    logins,
};
use crate::{
    core::{
        action::{self, Asked, Refusal, is_settled},
        run::START,
        setting::BUILT,
    },
    harness,
    login::secrets::{Secrets, forget, keep},
    platform::{
        Life, chain, host_name, life_of, names_in, process, random_hex, read_record, within,
    },
    store::{self, Database},
    types::{
        action::{Action, ActionId, NewAction},
        common::{
            ActionRow, CommonRefusal, Extra, Harness, Kind, OpenEnum, Outcome, Right, document,
        },
        host::{Hello, HelloDevice, HelloEngineIn, HelloLimits, HostId},
        private::{ChildNote, HostKind, KeptAction, Landed, Reading, VERSION, Which},
        run::RunId,
        stream::Topic,
        tables,
    },
};

/// The routes that this build has.
const ROUTES: [&str; 13] = [
    "GET /hello",
    "GET /schema",
    "GET /stream",
    "POST /stream/{stream}/topics",
    "POST /stream/{stream}/shows",
    "POST /actions",
    "GET /actions/{id}",
    "GET /history",
    "GET /sessions",
    "GET /sessions/{id}",
    "GET /sessions/{id}/items",
    "GET /sessions/{id}/raw",
    "GET /blobs/{ref}",
];

/// The database cannot be read at the moment.
#[derive(Debug, Clone, Copy)]
pub struct Unreadable;

/// The kinds that may still change.
const PROVISIONAL: [Kind; 5] = [
    Kind::Job,
    Kind::JobKind,
    Kind::Claim,
    Kind::Capacity,
    Kind::Away,
];

impl Engine {
    /// Whether this caller may use a topic.
    pub fn may_follow(caller: &Caller, topic: &Topic) -> bool {
        match caller.rung {
            Rung::Desk | Rung::Session(_) => true,
            Rung::Nobody { .. } => *topic == Topic::Profiles,
        }
    }

    /// Who this engine is and what it can do, for this caller.
    pub fn hello(&self, caller: &Caller) -> Hello {
        let published = self.0.published.borrow().clone();
        let host = published
            .first_of(&Topic::Profiles, &Kind::Host)
            .and_then(|host| {
                let id = HostId::new(host["id"].as_str()?).ok()?;
                Some((id, host["name"].as_str()?.to_owned()))
            });
        let (id, name) = host.unwrap_or_else(|| {
            let unknown = HostId::new("host_unknown").expect("the literal is an id");
            (unknown, host_name())
        });
        let is_desk = caller.rung == Rung::Desk;
        // Whoever cannot be named reads the hello, the schema and the profiles all the same.
        let rights = Some(caller.rights()).filter(|rights| !rights.is_empty());
        let rights = rights.unwrap_or_else(|| vec![Right::Read]);
        Hello {
            id,
            version: VERSION.to_owned(),
            contract: 1,
            engine_in: match self.note().host {
                HostKind::Daemon => HelloEngineIn::Daemon,
                HostKind::Window => HelloEngineIn::Tui,
                HostKind::Command => HelloEngineIn::Command,
            },
            stays: self.note().host == HostKind::Daemon,
            fingerprint: None,
            features: Vec::new(),
            device: HelloDevice {
                id: caller.device(),
                name: if is_desk {
                    name.clone()
                } else {
                    "unknown program".to_owned()
                },
                rights,
                extra: Extra::default(),
            },
            name,
            limits: HelloLimits {
                file_bytes: 10_485_760,
                files_per_message: 10,
                message_bytes: 65_536,
                page: 40,
                extra: Extra::default(),
            },
            off: Vec::new(),
            provisional: Some(PROVISIONAL.to_vec()),
            now: self.clock().wall(),
            extra: Extra::default(),
        }
    }

    /// What this build serves, and nothing more.
    pub fn schema() -> &'static Value {
        static SCHEMA: OnceLock<Value> = OnceLock::new();
        SCHEMA.get_or_init(schema)
    }

    /// The profile that a plain `claude` uses. With a `pid`: the one that this process uses.
    pub async fn which(&self, pid: Option<u32>) -> Which {
        if let Some(pid) = pid {
            let argv = blocking(move || process(pid).map(|process| process.argv)).await;
            let harness = argv
                .ok()
                .flatten()
                .and_then(|argv| harness::started_by(&argv));
            if harness != Some(Harness::Claude) {
                return Which::default();
            }
        }
        let profile = self.0.published.borrow().claude_profile.clone();
        profile.map_or_else(Which::default, |profile| Which {
            profile: Some(profile),
            source: Some("global".to_owned()),
            harness: Some(Harness::Claude),
        })
    }

    /// Takes what a status line shows, and says whether it did.
    pub async fn take_reading(&self, reading: Reading) -> bool {
        if self.phase() != Phase::Ready {
            return false;
        }
        let (tell, told) = oneshot::channel();
        self.0.asks.send(Ask::Reading(reading, tell)).await.is_ok() && told.await.unwrap_or(false)
    }

    /// Takes in what was read of a vendor, whoever asked.
    pub async fn land(&self, landed: Landed) {
        // An engine that is gone needs no figures.
        drop(self.0.asks.send(Ask::Landed(Box::new(landed))).await);
    }

    /// Asks for actions, one after the other, and says what each is once they are settled or
    /// `until` has come. `turn` is dropped once the first of them is in the line, or none will be:
    /// whoever waits for that comes after them.
    pub async fn act(
        &self,
        caller: &Caller,
        actions: Vec<NewAction>,
        stop_on_refusal: bool,
        until: Duration,
        mut turn: Option<oneshot::Sender<()>>,
    ) -> Vec<Action> {
        let mut answers: Vec<Action> = Vec::with_capacity(actions.len());
        let mut left = actions;
        while !left.is_empty() {
            let was_refused =
                |answer: &Action| stop_on_refusal && answer.outcome == Outcome::Refused;
            let stops = if answers.last().is_some_and(was_refused) {
                Some(Refusal::common(CommonRefusal::NotRun))
            } else {
                // Whatever has no time any more never began.
                let is_late = !answers.is_empty() && self.clock().boot() >= until;
                is_late.then(Refusal::no_time)
            };
            let taken = match stops {
                Some(refusal) => Err(refusal),
                None => self.ask(caller, &left, stop_on_refusal, turn.take()).await,
            };
            let mut taken = match taken {
                Ok(taken) => taken,
                Err(refusal) => {
                    let rest = self.not_begun(caller, &left, stop_on_refusal, refusal, until);
                    answers.extend(rest.await);
                    break;
                }
            };
            if let Some(last) = taken.pop() {
                // Behind one that waits for a person the next ones wait too.
                let is_last = taken.len() + 1 == left.len();
                taken.push(self.when_settled(last, is_last, until).await);
            }
            left.drain(..taken.len().min(left.len()));
            answers.extend(taken);
        }
        answers
    }

    /// Answers actions of which none begins now. Only one that this caller has no row for is
    /// refused.
    async fn not_begun(
        &self,
        caller: &Caller,
        actions: &[NewAction],
        stop_on_refusal: bool,
        mut refusal: Refusal,
        until: Duration,
    ) -> Vec<Action> {
        // Who may not act learns nothing about an id either.
        let rows = if caller.rights().contains(&Right::Control) {
            let ids = actions.iter().map(|new| new.id.clone()).collect();
            self.earlier(ids).await.ok()
        } else {
            None
        };
        let rows = rows.unwrap_or_else(|| vec![None; actions.len()]);
        if rows.iter().any(Option::is_some) {
            // A row can be read before what it changed is published: the loop answers behind that.
            drop(self.put(&[], caller, Vec::new(), false, None).await);
        }
        let (by, now) = (caller.sender(), self.clock().wall());
        let mut answers = Vec::with_capacity(actions.len());
        for (new, row) in actions.iter().zip(rows) {
            let Some(row) = row.filter(|row| row.action.by.as_ref() == Some(&by)) else {
                answers.push(action::refused(new, by.clone(), now, refusal.clone()));
                continue;
            };
            let (kept, _) = logins::take_out(new);
            let answer = action::of_row(&row, new, &by, &digest(&kept), now);
            // Nothing begins behind it, so one that waits for a person holds nobody up.
            let answer = self.when_settled(answer, true, until).await;
            if stop_on_refusal && answer.outcome == Outcome::Refused {
                refusal = Refusal::common(CommonRefusal::NotRun);
            }
            answers.push(answer);
        }
        answers
    }

    /// Puts the actions to the loop and hears about the ones that it took.
    async fn ask(
        &self,
        caller: &Caller,
        actions: &[NewAction],
        stop_on_refusal: bool,
        turn: Option<oneshot::Sender<()>>,
    ) -> Result<Vec<Action>, Refusal> {
        let rights = caller.rights();
        if rights.is_empty() {
            return Err(Refusal::common(CommonRefusal::NoRight));
        }
        if self.phase() != Phase::Ready {
            return Err(Refusal::common(CommonRefusal::ServiceDown));
        }
        self.know_logins().await;
        let ids = actions.iter().map(|new| new.id.clone()).collect();
        let not_saved = |Unreadable| Refusal::common(CommonRefusal::NotSaved);
        let earlier = self.earlier(ids).await.map_err(not_saved)?;
        let inside = if actions.iter().any(|new| new.action == START) {
            self.run_around(caller).await
        } else {
            None
        };
        let mut brought = Vec::new();
        let mut asked = Vec::with_capacity(actions.len());
        for (new, earlier) in actions.iter().zip(earlier) {
            // Nothing that is kept is made of a secret, a digest neither.
            let (new, secrets) = logins::take_out(new);
            let names = secrets.keys().cloned().collect();
            // Whoever may only read brings nothing, and an action that is known brought its own.
            if !secrets.is_empty() && earlier.is_none() && rights.contains(&Right::Control) {
                brought.extend(self.keep_secrets(&new.id, secrets).await?);
            }
            asked.push(Asked {
                ticket: self.next_number(),
                by: caller.sender(),
                rights: rights.clone(),
                inside: inside.clone(),
                brought: names,
                spare: random_hex(8),
                digest: digest(&new),
                new,
                earlier,
            });
        }
        let taken = self
            .put(actions, caller, asked, stop_on_refusal, turn)
            .await;
        for id in brought {
            // What was refused without a row, or never got its turn, has nothing to come back for.
            let answers = taken.as_deref().unwrap_or_default();
            let is_open = |answer: &Action| answer.id == id && !is_settled(answer);
            if !answers.iter().any(is_open) {
                let home = self.home().clone();
                drop(blocking(move || forget(&home, &id)).await);
            }
        }
        taken
    }

    /// Writes the secrets of an action down before anything of it is, and gives its id where they
    /// were not there yet.
    async fn keep_secrets(
        &self,
        action: &ActionId,
        secrets: Secrets,
    ) -> Result<Option<ActionId>, Refusal> {
        let (home, id) = (self.home().clone(), action.clone());
        let kept = blocking(move || keep(&home, &id, secrets)).await;
        match kept.map_err(io::Error::other).flatten() {
            Ok(is_new) => Ok(is_new.then(|| action.clone())),
            Err(error) => {
                self.log_failed("the secrets of an action", &error);
                Err(Refusal::common(CommonRefusal::NotSaved))
            }
        }
    }

    /// Looks at the logins, if nobody has: a host for one call does so only here.
    async fn know_logins(&self) {
        let look = async || {
            let engine = self.clone();
            let seen = blocking(move || {
                let (config, ..) = logins::read_config(&engine).ok()?;
                Some(logins::look_at_all(engine.home(), &config))
            });
            for (profile, seen) in seen.await.ok().flatten().unwrap_or_default() {
                self.happened(login_seen(self, &profile, seen)).await;
            }
        };
        self.0.knows_logins.get_or_init(look).await;
    }

    /// The run in which the caller stands: one of the processes above it is the run's child.
    async fn run_around(&self, caller: &Caller) -> Option<RunId> {
        let (home, pid) = (self.home().clone(), caller.pid?);
        let around = blocking(move || {
            let above: Vec<u32> = chain(pid).links.iter().map(|link| link.pid).collect();
            let mut runs: Vec<(usize, RunId)> = Vec::new();
            for name in names_in(&home.runs()).ok()? {
                // Whatever is no run's stands there without a meaning.
                let Some((run, folder)) = RunId::new(name)
                    .ok()
                    .and_then(|run| Some((run.clone(), home.run(&run).ok()?)))
                else {
                    continue;
                };
                let Ok(Some(child)) = read_record::<ChildNote>(&folder.join("child.toml")) else {
                    continue;
                };
                let place = above.iter().position(|pid| *pid == child.process.pid);
                if let Some(place) = place.filter(|_| life_of(&child.process) == Life::Lives) {
                    runs.push((place, run));
                }
            }
            // The nearest one, where a run stands in a run.
            let nearest = runs.into_iter().min_by_key(|(place, _)| *place);
            nearest.map(|(_, run)| run)
        });
        around.await.ok().flatten()
    }

    /// Hands the actions to the loop.
    async fn put(
        &self,
        actions: &[NewAction],
        caller: &Caller,
        asked: Vec<Asked>,
        stop_on_refusal: bool,
        turn: Option<oneshot::Sender<()>>,
    ) -> Result<Vec<Action>, Refusal> {
        let (tell, told) = oneshot::channel();
        let ask = Ask::Actions(Actions {
            asked,
            stop_on_refusal,
            tell,
        });
        if self.0.asks.send(ask).await.is_err() {
            return Err(Refusal::common(CommonRefusal::ServiceDown));
        }
        drop(turn);
        let taken = told.await.unwrap_or_else(|_| Ok(Vec::new()));
        let taken = taken.map_err(Refusal::common)?;
        if taken.is_empty() {
            // The loop took them and is gone: nobody can say how far it came.
            let unknown = |new| Action {
                outcome: Outcome::Unknown,
                error: None,
                ..action::refused(
                    new,
                    caller.sender(),
                    self.clock().wall(),
                    Refusal::common(CommonRefusal::ServiceDown),
                )
            };
            return Ok(actions.iter().map(unknown).collect());
        }
        Ok(taken)
    }

    /// The action once it is settled, or what it is when `until` comes. The last of a list comes back
    /// at once when it waits for a person.
    async fn when_settled(&self, answer: Action, is_last: bool, until: Duration) -> Action {
        if is_settled(&answer) || (is_last && answer.question.is_some()) {
            return answer;
        }
        let id = answer.id.clone();
        match within(self.clock(), until, self.settled(&id)).await {
            Some(Ok(Some(settled))) => settled,
            Some(Ok(None)) => action::not_saved(&answer, self.clock().wall()),
            // Its row was written, so it is what it was then at least.
            Some(Err(Unreadable)) | None => self.newest(&id).unwrap_or(answer),
        }
    }

    /// Waits until the action is settled. `None`: it left nothing behind.
    async fn settled(&self, id: &ActionId) -> Result<Option<Action>, Unreadable> {
        let mut published = self.follow();
        // The sender lives in `self`, so it cannot be gone.
        let _gone = published
            .wait_for(|published| {
                let action = published.object(&Topic::Actions, id.as_str(), DESK);
                action.is_none_or(|action| {
                    action["outcome"] != "accepted" && action["outcome"] != "running"
                })
            })
            .await
            .is_err();
        Ok(match self.newest(id) {
            Some(action) => Some(action),
            None => self.kept(id).await?,
        })
    }

    /// The action as it was committed last, when it is one of the newest.
    pub(super) fn newest(&self, id: &ActionId) -> Option<Action> {
        let published = self.0.published.borrow();
        let action = published.object(&Topic::Actions, id.as_str(), DESK)?;
        serde_json::from_value(action.clone()).ok()
    }

    /// The action with this id, when this caller sent it. The error: it cannot be looked for now.
    pub async fn action(
        &self,
        caller: &Caller,
        id: &ActionId,
    ) -> Result<Option<Action>, Unreadable> {
        let device = caller.device();
        let action = match self.newest(id) {
            Some(action) => Some(action),
            None => self.kept(id).await?,
        };
        Ok(action
            .filter(|action| action.by.as_ref().map(device_of).as_deref() == Some(device.as_str())))
    }

    /// The action out of the database.
    async fn kept(&self, id: &ActionId) -> Result<Option<Action>, Unreadable> {
        let rows = self.earlier(vec![id.clone()]).await?;
        Ok(rows.into_iter().flatten().next().map(|row| row.action))
    }

    /// The row of each of these actions, `None` for one that has none. The database alone knows
    /// every row: a topic keeps the newest by their last change, the state the newest by their
    /// number. The loop hears of a database that cannot be read.
    async fn earlier(&self, ids: Vec<ActionId>) -> Result<Vec<Option<KeptAction>>, Unreadable> {
        let count = ids.len();
        let rows = self.read(move |database| ids.iter().map(|id| database.action(id)).collect());
        Ok(rows.await?.unwrap_or_else(|| vec![None; count]))
    }

    /// What `look` finds in the database, `None` while there is none.
    pub(super) async fn read<T: Send + 'static>(
        &self,
        look: impl Fn(&Database) -> Result<T, store::Error> + Send + Sync + 'static,
    ) -> Result<Option<T>, Unreadable> {
        let Some(database) = self.0.database.get().cloned() else {
            return Ok(None);
        };
        let look = Arc::new(look);
        // A database that went away under the engine is opened again, so it is asked twice.
        for _ in 0..2 {
            let (database, look) = (Arc::clone(&database), Arc::clone(&look));
            let found = blocking(move || look(&database));
            match super::run::joined(found.await).flatten() {
                Ok(found) => return Ok(Some(found)),
                Err(error) => {
                    let (tell, told) = oneshot::channel();
                    // When the loop is gone, so is the engine.
                    drop(self.0.asks.send(Ask::Unreadable(error, tell)).await);
                    drop(told.await);
                }
            }
        }
        Err(Unreadable)
    }

    /// Writes down that somebody asked for more than it may have.
    pub fn log_refused(&self, caller: &Caller, what: &str) {
        self.log(&LogEvent::Refused {
            uid: caller.uid,
            pid: caller.pid,
            program: caller.program.clone(),
            what: what.to_owned(),
        });
    }

    /// Puts something to the loop for a test.
    #[cfg(feature = "seams")]
    pub async fn seam(&self, ask: SeamAsk, caller: &Caller) -> Option<Value> {
        use crate::core::{Event, profile, slot};
        match ask {
            SeamAsk::Dead { profile } => {
                let event = Event::Profile(self.entered(profile::Event::Died { profile }));
                drop(self.0.asks.send(Ask::Seam(event)).await);
                None
            }
            SeamAsk::Object { kind, id } => {
                let database = Arc::clone(self.0.database.get()?);
                let object = blocking(move || database.object(&kind, &id)).await;
                object.ok()?.ok()?
            }
            SeamAsk::Slot { profile } => {
                let event = Event::Slot(self.entered(slot::Event::Seeded { profile }));
                drop(self.0.asks.send(Ask::Seam(event)).await);
                None
            }
            SeamAsk::Effect { id, seconds } => {
                let event = Event::Action(self.entered(action::Event::MadeUp {
                    ticket: self.next_number(),
                    by: caller.sender(),
                    id: id.clone(),
                    seconds,
                }));
                drop(self.0.asks.send(Ask::Seam(event)).await);
                let mut published = self.follow();
                let is_there = |now: &super::Published| {
                    now.object(&Topic::Actions, id.as_str(), DESK).is_some()
                };
                drop(published.wait_for(|now| is_there(now)).await);
                serde_json::to_value(self.newest(&id)).ok()
            }
        }
    }
}

/// What a test asks for.
#[cfg(feature = "seams")]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeamAsk {
    /// Puts this profile into the home of Claude Code.
    Slot {
        profile: Option<crate::types::profile::ProfileId>,
    },
    /// Begins an effect that lasts this long.
    Effect { id: ActionId, seconds: u64 },
    /// Ends the login of a profile, as its vendor would.
    Dead {
        profile: crate::types::profile::ProfileId,
    },
    /// Shows an object that stands on no topic yet.
    Object { kind: Kind, id: String },
}

/// What tells two actions with one id apart.
fn digest(new: &NewAction) -> String {
    let body = serde_json::to_value(new).unwrap_or_default().to_string();
    hex::encode(Sha256::digest(body))
}

fn schema() -> Value {
    let whole = document().whole();
    let named = |rows: &Value, name: &str, wanted: &[&str]| -> Vec<Value> {
        let rows = rows.as_array().into_iter().flatten();
        rows.filter(|row| row[name].as_str().is_some_and(|id| wanted.contains(&id)))
            .cloned()
            .collect()
    };
    let declared: Vec<ActionRow> = tables()
        .into_iter()
        .flat_map(|(_, tables)| tables.actions)
        .collect();
    let ids = action::BUILT.each_ref().map(|built| built.id);
    let mut actions = named(&whole["actions"], "action", &ids);
    for action in &mut actions {
        // The public files leave out what is as usual; an answer says it.
        let row = declared.iter().find(|row| action["action"] == row.id);
        if let Some((row, fields)) = row.zip(action.as_object_mut()) {
            let on = row.on.map(OpenEnum::as_str);
            for (name, value) in [
                ("on", json!(on)),
                ("kept", json!(row.kept)),
                ("agents", json!(row.agents)),
                (
                    "refuses",
                    row.refuses.iter().map(|word| json!(word.word)).collect(),
                ),
            ] {
                fields.insert(name.to_owned(), value);
            }
        }
    }
    let routes: Vec<Value> = named(&whole["routes"], "route", &ROUTES)
        .iter()
        .map(|row| json!({ "route": row["route"], "right": row["right"] }))
        .collect();
    json!({
        "actions": actions, "routes": routes, "rights": whole["rights"],
        "settings": named(&whole["settings"], "key", &BUILT), "events": [],
    })
}
