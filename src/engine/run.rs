//! The loop: takes what came in, lets the core step, writes, publishes, answers, and begins the
//! effects, in this order.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use tokio::{
    sync::{
        mpsc::{self, UnboundedSender},
        oneshot, watch,
    },
    task::JoinSet,
};

use super::{
    Actions, Ask, Engine, LogEvent, Phase, Published, blocking,
    follow::{Order, follow_config, strays},
    logins,
};
use crate::{
    core::{
        self, Answer, Change, Effect, Event, Step, World,
        action::{self, is_settled},
        host::{self, Revs, Started},
        run::{self, Found},
        usage,
    },
    harness::child::managed_names,
    login::secrets::{forget, forget_all_but},
    platform::{Clock, host_name, random_hex, seam, sweep_staged},
    store::{self, Batch, Database, Probed, Recovered},
    types::{
        action::{Action, ActionId},
        common::{CommonRefusal, Object, OpenEnum, Outcome, Time},
        host::HostId,
        private::{Config, HostKind, Kept, Row, UsageRow, VERSION},
        run::RunId,
    },
};

/// How long the engine waits before it tries again to write.
const AGAIN: Duration = Duration::from_secs(5);
/// Sampled changes are written and told in groups this far apart.
const GROUP: Duration = Duration::from_secs(1);
/// The most that is stepped together.
const MOST: usize = 256;
/// A staged reading older than this belongs to no status line that still runs.
const HELPER_GONE: Duration = Duration::from_secs(10);

/// The one owner of the state.
#[derive(Debug)]
pub struct Loop {
    pub(super) engine: Engine,
    line: mpsc::Receiver<Ask>,
    pub(super) world: World,
    /// Each comes back as the event that it leads to.
    pub(super) effects: JoinSet<Option<Event>>,
    /// The actions whose effect is on its way.
    pub(super) under_way: BTreeSet<ActionId>,
    /// What stays for as long as this is the engine. Each tells what it sees, and nothing waits
    /// for one but the end.
    pub(super) followers: JoinSet<()>,
    /// The way to the runner of each run that is followed.
    pub(super) runners: BTreeMap<RunId, UnboundedSender<Order>>,
    /// Those who could not read the database and wait for it.
    readers: Vec<oneshot::Sender<()>>,
    /// Where Claude Code keeps its chats.
    pub(super) claude: PathBuf,
    /// Set while nothing can be written.
    down: Option<Down>,
    sampled: BTreeMap<(String, String), Object>,
    next_group: Duration,
}

/// What waits while nothing can be written.
#[derive(Debug, Default)]
struct Down {
    /// When it is tried again.
    until: Duration,
    /// Whether the database has to be opened first.
    is_closed: bool,
    is_damaged: bool,
    /// What effects led to, not written yet. It must not be lost: the effect happened.
    results: Vec<Event>,
}

/// Something to step.
#[derive(Debug)]
enum Turn {
    Event(Event),
    /// Actions of one caller, in their order. As many are taken as are settled at once, and the
    /// first that is not.
    Actions(Actions),
}

/// Who waits for the answers under these tickets.
#[derive(Debug)]
struct Waiting {
    tickets: Vec<u64>,
    tell: oneshot::Sender<Result<Vec<Action>, CommonRefusal>>,
}

/// What a group of events led to.
#[derive(Debug, Default)]
struct Group {
    waiting: Vec<Waiting>,
    batch: Batch,
    changes: Vec<Change>,
    answers: Vec<Answer>,
    effects: Vec<Effect>,
    /// Everything that is not put is taken off the topics: the state was built anew.
    is_whole: bool,
}

enum Wake {
    Asked(Ask),
    LineEnded,
    Returned(Option<Event>),
    Time,
    TryAgain,
    LettingGo,
}

impl Loop {
    pub(super) fn new(engine: Engine, line: mpsc::Receiver<Ask>) -> Self {
        Self {
            engine,
            line,
            world: World::default(),
            effects: JoinSet::new(),
            under_way: BTreeSet::new(),
            followers: JoinSet::new(),
            runners: BTreeMap::new(),
            readers: Vec::new(),
            claude: PathBuf::new(),
            down: None,
            sampled: BTreeMap::new(),
            next_group: Duration::ZERO,
        }
    }

    /// Opens the database, repairs what the engine before left, says ready, and works until it is
    /// told to let go and everything that began has ended.
    pub async fn run(mut self, probed: Probed) -> Result<(), store::Error> {
        self.start(probed).await?;
        // A host for one command reads what was made and looks for nothing new.
        if self.stays() {
            let stores = vec![self.claude.join("projects")];
            let reader = super::chats::run(self.engine.clone(), stores);
            self.followers.spawn(reader);
        }
        let mut phases = self.engine.phases();
        let mut line_is_open = true;
        loop {
            let phase = *phases.borrow_and_update();
            let is_idle = self.effects.is_empty() && self.down.is_none();
            if is_idle && phase == Phase::Starting {
                self.say_ready();
                continue;
            }
            if self.down.is_some() && phase == Phase::Starting {
                // With a full disk it can still answer.
                self.say_ready();
                continue;
            }
            if phase >= Phase::LettingGo && is_idle && !line_is_open {
                // Each of them ends by itself now, once what it writes is written.
                while self.followers.join_next().await.is_some() {}
                return Ok(());
            }
            match self.next(&mut phases, line_is_open).await {
                Wake::Asked(ask) => self.take_in(ask, phase).await,
                Wake::LineEnded => line_is_open = false,
                Wake::Returned(event) => self.take_results(event).await,
                Wake::Time => self.tick().await,
                Wake::TryAgain => self.try_again().await,
                Wake::LettingGo => {
                    // What is in the line already is answered; nobody gets into it any more.
                    self.line.close();
                    let event = self.host_event(host::Event::LettingGo);
                    self.handle(vec![event], Vec::new()).await;
                    seam::reach(seam::REFUSING);
                }
            }
        }
    }

    async fn next(&mut self, phases: &mut watch::Receiver<Phase>, line_is_open: bool) -> Wake {
        let clock = self.engine.clock();
        let is_up = self.down.is_none();
        let again = self.down.as_ref().map_or(Duration::MAX, |down| down.until);
        let group = if self.sampled.is_empty() || !is_up {
            Duration::MAX
        } else {
            self.next_group
        };
        let deadline = core::next_deadline(&self.world).filter(|_| is_up);
        tokio::select! {
            biased;
            changed = phases.wait_for(|phase| *phase >= Phase::LettingGo),
                if line_is_open && !self.line.is_closed() =>
            {
                // The sender lives in the engine, which this loop holds.
                drop(changed);
                Wake::LettingGo
            }
            Some(returned) = self.effects.join_next(), if is_up => Wake::Returned(returned.ok().flatten()),
            ask = self.line.recv(), if line_is_open => ask.map_or(Wake::LineEnded, Wake::Asked),
            () = clock.until(again), if !is_up => Wake::TryAgain,
            () = clock.until(group), if group != Duration::MAX => Wake::Time,
            () = until_wall(clock, deadline) => Wake::Time,
        }
    }

    // ---- the start

    async fn start(&mut self, probed: Probed) -> Result<(), store::Error> {
        let (engine, home) = (self.engine.clone(), self.engine.home().clone());
        let now = self.engine.clock().wall();
        let opened = blocking(move || {
            let mut swept = 0;
            for (folder, age) in [
                (home.root().to_path_buf(), Duration::ZERO),
                (home.config(), Duration::ZERO),
                (home.state(), Duration::ZERO),
                (home.readings(), HELPER_GONE),
            ] {
                // A leftover that cannot be taken away is in nobody's way.
                swept += sweep_staged(&folder, age).unwrap_or_default();
            }
            swept += sweep_staged(&home.logins(), Duration::ZERO).unwrap_or_default();
            let claude = store::claude_folder(&home)?;
            let opened = Database::open(&home, probed, now)?;
            let open = opened.kept.actions.iter().map(|row| &row.action);
            let open: Vec<ActionId> = open
                .filter(|action| !is_settled(action))
                .map(|action| action.id.clone())
                .collect();
            // What stays is no secret in a wrong place, and the next start tries again.
            drop(forget_all_but(&home, &open));
            let readings = store::take_readings(&home)?;
            let in_slots = opened.kept.slots.iter().flat_map(|slot| &slot.profiles);
            let set = opened.kept.settings.keys();
            engine.config_files().expect(
                in_slots.chain(opened.kept.usage.spends.keys()),
                set.filter_map(|setting| setting.as_str().strip_suffix("@host")),
            );
            let config = logins::read_config(&engine);
            Ok::<_, store::Error>((swept, config, claude, opened, readings))
        });
        let (swept, config, claude, opened, readings) = joined(opened.await)??;
        if swept > 0 {
            self.engine.log(&LogEvent::Swept { files: swept });
        }
        self.log_recovered(opened.recovered);
        let (config, ..) = config?;
        self.claude = claude;
        // Set here alone, and this runs once.
        drop(self.engine.0.database.set(Arc::new(opened.database)));
        self.build_world(opened.kept, (config, 0), false).await;
        if self.stays() {
            self.followers.spawn(follow_config(self.engine.clone()));
            self.take_in_strays().await;
        }
        let readings = readings.into_iter().map(|reading| {
            seam::reach(seam::TAKING_READING);
            Event::Usage(self.engine.entered(usage::Event::Reading {
                reading,
                from_file: true,
            }))
        });
        let readings: Vec<Event> = readings.collect();
        if !readings.is_empty() {
            self.handle(readings, Vec::new()).await;
        }
        Ok(())
    }

    fn stays(&self) -> bool {
        self.engine.note().host != HostKind::Command
    }

    /// Writes down the runs of which there is only a folder: the engine before died in between, or
    /// its database was damaged.
    async fn take_in_strays(&mut self) {
        let engine = self.engine.clone();
        let known: BTreeSet<RunId> = self.world.run.all.keys().cloned().collect();
        let strays = blocking(move || strays(&engine, |run| known.contains(run))).await;
        let strays = strays.map_err(std::io::Error::other).flatten();
        let strays = strays.unwrap_or_else(|error| {
            self.engine.log_failed("the runs", &error);
            Vec::new()
        });
        let strays: Vec<Event> = strays
            .into_iter()
            .map(|launch| {
                let run = launch.run.clone();
                let found = Found::Stray(Box::new(launch));
                Event::Run(self.engine.entered(run::Event::Found { run, found }))
            })
            .collect();
        if !strays.is_empty() {
            self.handle(strays, Vec::new()).await;
        }
    }

    fn say_ready(&self) {
        if self.engine.go_on_to(Phase::Ready) {
            self.engine.log(&LogEvent::Ready {
                note: self.engine.note().clone(),
            });
        }
    }

    /// Begins with a new state: what the database holds, and what the person's file says.
    async fn build_world(&mut self, kept: Kept, (config, look): (Config, u64), is_again: bool) {
        let logins = if self.stays() {
            let (home, config) = (self.engine.home().clone(), config.clone());
            let seen = blocking(move || logins::look_at_all(&home, &config)).await;
            // Set once, and it says only that somebody looked.
            let _known = self.engine.0.knows_logins.set(());
            seen.unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        // Those of profiles that went are not published any more.
        let mut revs = mem::take(&mut self.world.profile.revs.0);
        revs.extend(self.engine.0.published.borrow().revs());
        if is_again {
            // The state may differ from what was told last, so each object gets a new revision.
            // An action has its own in its row.
            for rev in revs.values_mut() {
                *rev += 1;
            }
        }
        // It keeps its id even when the database that knew it is gone.
        let new_id = self.world.host.host.as_ref().map_or_else(
            || HostId::new(format!("host_{}", random_hex(8))).expect("hex is an id"),
            |host| host.id.clone(),
        );
        // What waited for its next try has none but the new state's.
        let mut under_way = self.under_way.clone();
        under_way.retain(|action| !self.world.action.is_put_off(action));
        let started = Started {
            new_id,
            name: host_name(),
            version: VERSION.to_owned(),
            since: self.engine.note().since,
            stays: self.stays(),
            kept,
            config,
            look,
            logins,
            managed: managed_names().map(ToOwned::to_owned).collect(),
            revs: Revs(revs),
            zone: self.engine.clock().zone(),
            under_way,
        };
        self.world = World::default();
        let event = self.host_event(host::Event::Started(Box::new(started)));
        let mut group = self.step(vec![Turn::Event(event)]);
        group.is_whole = true;
        self.finish(group, Vec::new()).await;
    }

    // ---- what comes in

    async fn take_in(&mut self, first: Ask, phase: Phase) {
        let was_up = self.down.is_none();
        while self.followers.try_join_next().is_some() {}
        let mut turns = Vec::new();
        // What a follower saw is seen once, so it is kept until it can be written.
        let mut seen = Vec::new();
        let mut next = Some(first);
        while let Some(ask) = next {
            if let Ask::Happened(event) = &ask {
                seen.push(event.clone());
            }
            turns.extend(self.accept(ask, phase));
            next = (turns.len() < MOST)
                .then(|| self.line.try_recv().ok())
                .flatten();
        }
        if !turns.is_empty() {
            let group = self.step(turns);
            self.finish(group, seen).await;
        }
        if was_up {
            self.open_again().await;
        }
        for reader in self.readers.drain(..) {
            // One that left reads nothing any more.
            let _heard = reader.send(());
        }
    }

    /// Turns what is asked for into its turn, or answers at once when nothing can be taken.
    fn accept(&mut self, ask: Ask, phase: Phase) -> Option<Turn> {
        let refusal = if phase >= Phase::LettingGo {
            Some(CommonRefusal::ServiceDown)
        } else {
            self.down.as_ref().map(|_| CommonRefusal::NotSaved)
        };
        match ask {
            Ask::Actions(actions) => {
                let Some(refusal) = refusal else {
                    return Some(Turn::Actions(actions));
                };
                // A caller that left does not need to know.
                drop(actions.tell.send(Err(refusal)));
                None
            }
            Ask::Reading(reading, tell) => {
                // A status line that left has its file written by then.
                let _heard = tell.send(refusal.is_none());
                refusal.is_none().then(|| {
                    Turn::Event(Event::Usage(self.engine.entered(usage::Event::Reading {
                        reading,
                        from_file: false,
                    })))
                })
            }
            Ask::Landed(landed) => refusal.is_none().then(|| {
                for id in &landed.read.unread {
                    self.engine.log(&LogEvent::Failed {
                        what: format!("{} {id}", landed.source.name),
                        why: "can't read usage".to_owned(),
                    });
                }
                Turn::Event(Event::Usage(
                    self.engine.entered(usage::Event::Landed(landed)),
                ))
            }),
            Ask::Unreadable(error, tell) => {
                if self.down.is_none() {
                    self.set_down(&error, Vec::new());
                }
                self.readers.push(tell);
                None
            }
            Ask::Happened(event) => match &mut self.down {
                Some(down) => {
                    down.results.push(event);
                    None
                }
                None => Some(Turn::Event(event)),
            },
            // It changes nothing that is written, so it needs no database.
            Ask::News(event) => Some(Turn::Event(event)),
            #[cfg(feature = "seams")]
            Ask::Seam(event) => Some(Turn::Event(event)),
        }
    }

    async fn take_results(&mut self, first: Option<Event>) {
        let mut results: Vec<Event> = first.into_iter().collect();
        while results.len() < MOST {
            let Some(returned) = self.effects.try_join_next() else {
                break;
            };
            results.extend(returned.ok().flatten());
        }
        if !results.is_empty() {
            self.handle(results.clone(), results).await;
        }
    }

    async fn tick(&mut self) {
        let event = self.host_event(host::Event::Tick);
        self.handle(vec![event], Vec::new()).await;
    }

    fn host_event(&self, event: host::Event) -> Event {
        Event::Host(self.engine.entered(event))
    }

    // ---- the turn

    /// Steps the events together, writes what they changed as one, and only then tells anybody.
    /// `results` are those among them that came from effects.
    async fn handle(&mut self, events: Vec<Event>, results: Vec<Event>) {
        let group = self.step(events.into_iter().map(Turn::Event).collect());
        self.finish(group, results).await;
    }

    fn step(&mut self, turns: Vec<Turn>) -> Group {
        let mut group = Group::default();
        // Whoever travels takes the computer along.
        let zone = self.engine.clock().zone();
        if zone != *self.world.usage.zone() {
            let event = usage::Event::Zone { zone };
            self.step_one(Event::Usage(self.engine.entered(event)), &mut group);
        }
        for turn in turns {
            match turn {
                Turn::Event(event) => self.step_one(event, &mut group),
                Turn::Actions(actions) => self.step_actions(actions, &mut group),
            }
        }
        let now = self.engine.clock().boot();
        if !self.sampled.is_empty() && self.next_group <= now {
            self.next_group = now.saturating_add(GROUP);
            for object in mem::take(&mut self.sampled).into_values() {
                group.batch.objects.push(object.clone());
                group.changes.push(Change::Sampled(object));
            }
        }
        group
    }

    fn step_one(&mut self, event: Event, group: &mut Group) {
        let Step {
            changes,
            rows,
            answers,
            effects,
            // Whoever waits for one is in the core.
            events: _,
        } = core::step(&mut self.world, event);
        group.batch.rows.extend(rows);
        group.answers.extend(answers);
        group.effects.extend(effects);
        for change in changes {
            self.sort_in(change, group);
        }
    }

    fn step_actions(&mut self, actions: Actions, group: &mut Group) {
        let mut tickets = Vec::new();
        for asked in actions.asked {
            tickets.push(asked.ticket);
            let event = action::Event::Asked(Box::new(asked));
            self.step_one(Event::Action(self.engine.entered(event)), group);
            // The next one begins when this one has ended, and may not begin at all.
            let goes_on = group.answers.last().is_some_and(|answer| {
                let outcome = &answer.action.outcome;
                is_settled(&answer.action)
                    && !(actions.stop_on_refusal && *outcome == Outcome::Refused)
            });
            if !goes_on {
                break;
            }
        }
        group.waiting.push(Waiting {
            tickets,
            tell: actions.tell,
        });
    }

    fn sort_in(&mut self, change: Change, group: &mut Group) {
        match &change {
            Change::Sampled(object) => {
                self.sampled.insert(key_of(object), object.clone());
                return;
            }
            Change::Saved(object) => {
                // It holds the sampled fields too, so they need no group any more.
                self.sampled.remove(&key_of(object));
                group.batch.objects.push(object.clone());
            }
            Change::Shown(_) => {}
            Change::Deleted { kind, id } => {
                let key = (kind.as_str().to_owned(), id.as_str().to_owned());
                self.sampled.remove(&key);
                group.batch.gone.push((kind.clone(), id.clone()));
            }
        }
        group.changes.push(change);
    }

    async fn finish(&mut self, mut group: Group, results: Vec<Event>) {
        let batch = Arc::new(mem::take(&mut group.batch));
        if !batch.is_empty() {
            let written = Arc::clone(&batch);
            let written = self.engine.write(move |database| database.commit(&written));
            let failed = match written.await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error),
                Err(_) => Some(writer_gone()),
            };
            if let Some(error) = failed {
                // The state has to be what was committed, and this group never was.
                Box::pin(self.nothing_was_written(&error, group, results)).await;
                return;
            }
        }
        self.reach_seams(&batch);
        self.publish(&group);
        for row in &batch.rows {
            self.note_settled(row);
        }
        let answers = group.answers.into_iter();
        tell(
            group.waiting,
            answers
                .map(|answer| (answer.ticket, answer.action))
                .collect(),
        );
        for effect in group.effects {
            self.begin(effect);
        }
    }

    fn publish(&self, group: &Group) {
        if group.changes.is_empty() && !group.is_whole {
            return;
        }
        let mut published = Published::clone(&self.engine.0.published.borrow());
        let mut kept = BTreeSet::new();
        for change in &group.changes {
            if let Change::Shown(Object::Setting(setting)) = change
                && let Some(why) = setting.invalid.clone()
            {
                self.engine.log(&LogEvent::NotUsed { why });
            }
            match change {
                Change::Saved(object) | Change::Sampled(object) | Change::Shown(object) => {
                    published.put(object);
                    if group.is_whole {
                        kept.insert(key_of(object));
                    }
                }
                Change::Deleted { kind, id } => published.drop_object(kind, id.as_str()),
            }
        }
        if group.is_whole {
            published.keep_only(&kept);
        }
        let name = self
            .world
            .slot
            .of_claude()
            .and_then(|id| self.world.profile.shown.get(id))
            .map(|profile| profile.name.clone());
        published.claude_profile = name;
        self.engine.0.published.send_replace(Arc::new(published));
        seam::reach(seam::PUBLISHING);
    }

    /// Takes away what an action brought, once its outcome is written down.
    fn forget_secrets(&mut self, action: ActionId) {
        let engine = self.engine.clone();
        self.launch(format!("the secrets of {action}"), async move {
            let home = engine.home().clone();
            let forgotten = blocking(move || forget(&home, &action)).await;
            if let Err(error) = forgotten.map_err(std::io::Error::other).flatten() {
                engine.log_failed("the secrets of an action", &error);
            }
            None
        });
    }

    fn note_settled(&mut self, row: &Row) {
        let row = match row {
            Row::Action(row) => row,
            Row::ForgetAction { id, .. } => {
                self.under_way.remove(id);
                self.forget_secrets(id.clone());
                return;
            }
            Row::ForgetActionsBefore(_) | Row::Usage(_) | Row::SettingSet { .. } => return,
        };
        let action = &row.action;
        if !is_settled(action) {
            return;
        }
        self.under_way.remove(&action.id);
        self.forget_secrets(action.id.clone());
        let refusal = action.error.as_ref().map(|error| error.error.as_str());
        self.engine.log(&LogEvent::Settled {
            by: action
                .by
                .as_ref()
                .map_or("-", |by| by.r#type.as_str())
                .to_owned(),
            action: action.action.clone(),
            on: action.on.clone(),
            id: action.id.as_str().to_owned(),
            outcome: refusal
                .unwrap_or_else(|| action.outcome.as_str())
                .to_owned(),
        });
    }

    fn reach_seams(&self, batch: &Batch) {
        let has = |outcome: &Outcome| {
            batch
                .rows
                .iter()
                .any(|row| matches!(row, Row::Action(row) if row.action.outcome == *outcome))
        };
        if has(&Outcome::Accepted) {
            seam::reach(seam::ROW_COMMITTED);
        }
        if has(&Outcome::Done) {
            seam::reach(seam::OUTCOME_COMMITTED);
        }
        if batch
            .rows
            .iter()
            .any(|row| matches!(row, Row::Usage(UsageRow::Account(..))))
        {
            seam::reach(seam::READING_COMMITTED);
        }
    }

    // ---- when nothing can be written

    /// Nothing of the group happened: whoever waits for it is refused, and what effects led to is
    /// kept until it can be written.
    async fn nothing_was_written(
        &mut self,
        error: &store::Error,
        group: Group,
        results: Vec<Event>,
    ) {
        let new: BTreeSet<ActionId> = group
            .answers
            .iter()
            .filter(|answer| answer.is_new)
            .map(|answer| answer.action.id.clone())
            .collect();
        let now = self.engine.clock().wall();
        let answers = group.answers.into_iter().map(|answer| {
            let action = if new.contains(&answer.action.id) {
                // Another caller may have asked for the same action in the same group.
                action::not_saved(&answer.action, now)
            } else {
                // It has a row, and is what that says and not what this group made of it.
                let committed = self.engine.newest(&answer.action.id);
                committed.unwrap_or(answer.action)
            };
            (answer.ticket, action)
        });
        let answers = answers.collect();
        self.sampled.clear();
        let is_whole = group.is_whole;
        if is_whole {
            // What was committed before can be read all the same.
            let mut committed = Group {
                is_whole,
                changes: group.changes,
                ..Group::default()
            };
            committed
                .changes
                .retain(|change| matches!(change, Change::Shown(_)));
            self.publish(&committed);
        }
        self.set_down(error, results);
        // The state that was just built from the database would only fail in the same way.
        if !is_whole {
            self.open_again().await;
        }
        // Told last, so whoever comes back at once finds the engine as it is from now on.
        tell(group.waiting, answers);
    }

    /// From here on nothing is changed until the database was opened again.
    fn set_down(&mut self, error: &store::Error, results: Vec<Event>) {
        self.engine.log(&LogEvent::NotSaved {
            why: error.to_string(),
        });
        // What waited already goes on waiting, in its order.
        let mut waiting = self.down.take().map_or_else(Vec::new, |down| down.results);
        waiting.extend(results);
        self.down = Some(Down {
            until: self.engine.after(AGAIN),
            is_closed: true,
            is_damaged: matches!(error, store::Error::Damaged { .. }),
            results: waiting,
        });
    }

    async fn try_again(&mut self) {
        self.open_again().await;
        if let Some(down) = &mut self.down
            && !down.is_closed
        {
            let results = mem::take(&mut down.results);
            self.down = None;
            self.handle(results.clone(), results).await;
        } else if let Some(down) = &mut self.down {
            down.until = self.engine.after(AGAIN);
        }
    }

    /// Opens the database and builds the state from it. When nothing else waits to be written, the
    /// engine is up again.
    async fn open_again(&mut self) {
        let Some(down) = self.down.as_mut().filter(|down| down.is_closed) else {
            return;
        };
        let is_damaged = down.is_damaged;
        let now = self.engine.clock().wall();
        let opened = self
            .engine
            .write(move |database| database.reopen(is_damaged, now))
            .await;
        let reader = self.engine.clone();
        // Behind the writes that were asked for before: the later look has to see what they wrote.
        let config = self
            .engine
            .write_file(move || {
                let look = reader.next_number();
                (look, logins::read_config(&reader))
            })
            .await;
        match opened.unwrap_or_else(|_| Err(writer_gone())) {
            Ok((kept, recovered)) => {
                if let Some(down) = &mut self.down {
                    down.is_closed = false;
                    down.is_damaged = false;
                }
                self.log_recovered(recovered);
                // A file that a person broke meanwhile changes nothing here.
                let (config, look) = match config {
                    Ok((look, Ok((config, ..)))) => (config, look),
                    _ => (self.world.setting.config().clone(), 0),
                };
                Box::pin(self.build_world(kept, (config, look), true)).await;
                self.engine.0.chats.reopened.notify_one();
                // Building the state may have failed to write once more.
                let has_nothing_to_write =
                    |down: &mut Down| !down.is_closed && down.results.is_empty();
                self.down.take_if(has_nothing_to_write);
            }
            Err(error) => self.engine.log(&LogEvent::NotSaved {
                why: error.to_string(),
            }),
        }
    }

    fn log_recovered(&self, recovered: Option<Recovered>) {
        if let Some(Recovered { from, to, why }) = recovered {
            self.engine.log(&LogEvent::Recovered {
                from: from.display().to_string(),
                to: to.display().to_string(),
                why,
            });
        }
    }
}

/// Gives everybody the answers under their tickets.
fn tell(waiting: Vec<Waiting>, mut answers: BTreeMap<u64, Action>) {
    for Waiting { tickets, tell } in waiting {
        let answers = tickets
            .iter()
            .filter_map(|ticket| answers.remove(ticket))
            .collect();
        // A caller that left finds its actions by their ids.
        drop(tell.send(Ok(answers)));
    }
}

/// Sleeps until this time of day, for ever without one.
async fn until_wall(clock: &Clock, moment: Option<Time>) {
    match moment {
        Some(moment) => clock.until_wall(moment).await,
        None => std::future::pending().await,
    }
}

fn key_of(object: &Object) -> (String, String) {
    let id = serde_json::to_value(object)
        .ok()
        .and_then(|object| object["is"]["id"].as_str().map(ToOwned::to_owned));
    (object.word().to_owned(), id.unwrap_or_default())
}

/// The thread that writes is gone: a job on it panicked, or the engine ended.
fn writer_gone() -> store::Error {
    store::Error::Io {
        file: PathBuf::from("state"),
        error: std::io::Error::other("the writer is gone"),
    }
}

/// What a blocking call gave. One that panicked is an error like any other.
pub(super) fn joined<T>(result: Result<T, tokio::task::JoinError>) -> Result<T, store::Error> {
    result.map_err(|error| store::Error::Io {
        file: PathBuf::from("state"),
        error: std::io::Error::other(error),
    })
}
