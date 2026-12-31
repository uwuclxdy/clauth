//! `engine`: the loop, hosting, running effects, devices and presence. It may use `types`, `core`, `platform`, `store`, `wire`, `login`, `harness` and `services`.
//!
//! One task, [`Loop`], owns the state. Everybody else holds an [`Engine`]: it sends the loop what
//! happened, and reads what was published last.

mod alert;
mod answers;
mod caller;
mod chats;
mod effects;
mod follow;
mod history;
mod log;
mod logins;
mod publish;
mod run;
mod streams;

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::{
    sync::{OnceCell, mpsc, oneshot, watch},
    task::JoinHandle,
};

pub use answers::Unreadable;
pub use caller::{Caller, Rung};
pub use chats::{ItemsQuery, Looking, NoChat};
pub use history::{BadQuery, HistoryQuery};
pub use log::LogEvent;
pub use publish::{Cursor, Published, Viewer};
pub use run::Loop;
pub use streams::{Change, OpenStream};

use crate::{
    core::{Entered, Event, action::Asked},
    platform::{Clock, EngineLock, Home, Peer, Worker, append_line, my_pid, random_hex, start_of},
    store::{self, ConfigFiles, Database},
    types::{
        action::Action,
        common::{CommonRefusal, Time},
        private::{EngineNote, HostKind, Landed, Reading, VERSION},
    },
};

/// How far an engine is. It only ever goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    /// It opens the database and repairs what the one before it left.
    Starting,
    Ready,
    /// It takes no new action, and ends what it began.
    LettingGo,
    /// Everything is written. Whoever listens hears the end.
    Bye,
}

/// Something for the loop.
#[derive(Debug)]
pub(crate) enum Ask {
    Actions(Actions),
    /// A status line shows a reading. The answer is whether it was taken.
    Reading(Reading, oneshot::Sender<bool>),
    /// Somebody read usage. While nothing can be written it is dropped: the next reading says it
    /// again.
    Landed(Box<Landed>),
    /// The database could not be read. The answer comes when it was opened again, or could not be.
    Unreadable(store::Error, oneshot::Sender<()>),
    /// Something that a follower saw.
    Happened(Event),
    /// Something that a part beside the loop found out.
    News(crate::core::Event),
    #[cfg(feature = "seams")]
    Seam(Event),
}

/// Actions of one caller, in their order.
#[derive(Debug)]
pub(crate) struct Actions {
    asked: Vec<Asked>,
    /// Whether none after a refused one is begun.
    stop_on_refusal: bool,
    /// Hears about the ones that were taken, from the first on, at least one; or why none was.
    tell: oneshot::Sender<Result<Vec<Action>, CommonRefusal>>,
}

/// How many callers may wait in line. One more waits for its place.
const LINE: usize = 1_024;

/// The engine, as everybody but the loop sees it.
#[derive(Debug, Clone)]
pub struct Engine(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    home: Home,
    clock: Clock,
    /// The files that a person may edit.
    config_files: ConfigFiles,
    note: EngineNote,
    asks: mpsc::Sender<Ask>,
    phase: watch::Sender<Phase>,
    published: watch::Sender<Arc<Published>>,
    streams: streams::Streams,
    /// The highest host that wants to be the engine in the place of this one.
    outranked: watch::Sender<bool>,
    database: OnceLock<Arc<Database>>,
    /// Whether the loop knows what stands at every login. A host for one call looks only when an
    /// action wants to know.
    knows_logins: OnceCell<()>,
    /// Commits and the log, one after the other. Gone once the engine let go.
    writer: Mutex<Option<Worker>>,
    /// The writes of files, one after the other, in the order in which they were asked for.
    files: Mutex<Option<Worker>>,
    /// What runs outside the loop now, by a number of its own.
    under_way: Mutex<BTreeMap<u64, String>>,
    numbers: AtomicU64,
    chats: chats::Chats,
}

/// What this process writes down when it took the lock.
pub fn note_of(kind: HostKind, now: Time) -> EngineNote {
    let pid = my_pid();
    EngineNote {
        pid,
        started: start_of(pid),
        host: kind,
        instance: random_hex(8),
        since: now,
        version: Some(VERSION.to_owned()),
    }
}

/// Makes the engine and its loop. Nothing runs yet, and everybody who asks is told to come back.
/// The lock says that this process may: the caller keeps it for as long as either lives.
pub fn new(
    _lock: &EngineLock,
    home: Home,
    clock: Clock,
    note: EngineNote,
) -> io::Result<(Engine, Loop)> {
    let (asks, line) = mpsc::channel(LINE);
    let engine = Engine(Arc::new(Inner {
        config_files: ConfigFiles::of(&home, Clock::real()),
        home,
        clock,
        note,
        asks,
        phase: watch::Sender::new(Phase::Starting),
        published: watch::Sender::new(Arc::default()),
        streams: streams::Streams::default(),
        outranked: watch::Sender::new(false),
        database: OnceLock::new(),
        knows_logins: OnceCell::new(),
        writer: Mutex::new(Some(Worker::start("clauth-writer")?)),
        files: Mutex::new(Some(Worker::start("clauth-files")?)),
        under_way: Mutex::default(),
        numbers: AtomicU64::new(1),
        chats: chats::Chats::default(),
    }));
    let run = Loop::new(engine.clone(), line);
    Ok((engine, run))
}

/// Starts a task. Whoever starts one holds on to it, or it ends with its connection.
#[expect(
    clippy::disallowed_methods,
    reason = "every task of the engine and of the server starts here"
)]
pub fn spawn<T: Send + 'static>(task: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    tokio::spawn(task)
}

/// Runs what blocks on a thread for that.
#[expect(
    clippy::disallowed_methods,
    reason = "every call that blocks leaves the loop here"
)]
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    tokio::task::spawn_blocking(work)
}

/// Who is at the other end of a connection.
pub async fn look_up(peer: Peer) -> Caller {
    let looked = blocking(move || Caller::of(peer)).await;
    looked.unwrap_or_else(|_| Caller::unknown(peer))
}

impl Engine {
    pub fn home(&self) -> &Home {
        &self.0.home
    }

    pub fn clock(&self) -> &Clock {
        &self.0.clock
    }

    fn config_files(&self) -> &ConfigFiles {
        &self.0.config_files
    }

    /// Who this engine is.
    pub fn note(&self) -> &EngineNote {
        &self.0.note
    }

    /// The number space of this engine's topics.
    pub fn epoch(&self) -> &str {
        &self.0.note.instance
    }

    pub fn phase(&self) -> Phase {
        *self.0.phase.borrow()
    }

    /// Hears every phase from now on.
    pub fn phases(&self) -> watch::Receiver<Phase> {
        self.0.phase.subscribe()
    }

    /// Waits until the engine is in this phase or a later one.
    pub async fn reached(&self, phase: Phase) {
        let mut phases = self.phases();
        // The sender lives in `self`, so it cannot be gone.
        drop(phases.wait_for(|now| *now >= phase).await);
    }

    pub(super) fn go_on_to(&self, phase: Phase) -> bool {
        self.0.phase.send_if_modified(|now| {
            let is_later = *now < phase;
            if is_later {
                *now = phase;
            }
            is_later
        })
    }

    /// Hears what is published from now on.
    pub fn follow(&self) -> watch::Receiver<Arc<Published>> {
        self.0.published.subscribe()
    }

    /// A host of this kind wants to be the engine. Whether this one lets go for it.
    pub fn claimed_by(&self, claimant: HostKind) -> bool {
        let yields = claimant > self.0.note.host;
        if yields {
            self.0.outranked.send_replace(true);
        }
        yields
    }

    /// Waits until a higher host wants to be the engine.
    pub async fn outranked(&self) {
        let mut outranked = self.0.outranked.subscribe();
        drop(outranked.wait_for(|is| *is).await);
    }

    /// Stops taking new actions. The loop ends once everything that began has ended.
    pub fn let_go(&self, why: &str) {
        if self.go_on_to(Phase::LettingGo) {
            self.log(&LogEvent::LettingGo {
                why: why.to_owned(),
            });
        }
    }

    /// Tells everybody who listens that this was the last.
    pub fn say_bye(&self) {
        self.go_on_to(Phase::Bye);
    }

    /// Adds a line to the log. It is written in the order of the calls, and nobody waits for it.
    pub fn log(&self, event: &LogEvent) {
        let (file, line) = event.line(&self.0.home, self.0.clock.wall());
        let writer = self.0.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(writer) = &*writer {
            drop(writer.run(move || append_line(&file, &line)));
        }
    }

    fn log_failed(&self, what: &str, error: &io::Error) {
        self.log(&LogEvent::Failed {
            what: what.to_owned(),
            why: error.to_string(),
        });
    }

    /// Tells the loop what a follower saw. An engine that lets go hears nothing any more: the next
    /// one sees it for itself.
    async fn happened(&self, event: Event) {
        drop(self.0.asks.send(Ask::Happened(event)).await);
    }

    /// Adds a line to the log at once, past everything that still waits to be written.
    pub fn log_now(&self, event: &LogEvent) {
        let (file, line) = event.line(&self.0.home, self.0.clock.wall());
        // The engine ends here, so nobody is left who could be told.
        drop(append_line(&file, &line));
    }

    /// What runs outside the loop and has not come back.
    pub fn unfinished(&self) -> Vec<String> {
        let under_way = self.0.under_way.lock();
        let under_way = under_way.unwrap_or_else(PoisonError::into_inner);
        under_way.values().cloned().collect()
    }

    /// Closes the database, once the loop has ended. It waits for the last write and the last
    /// line, and blocks meanwhile.
    pub fn close(&self) {
        let take = |worker: &Mutex<Option<Worker>>| {
            worker.lock().unwrap_or_else(PoisonError::into_inner).take()
        };
        if let Some(files) = take(&self.0.files) {
            files.finish();
        }
        if let Some(writer) = take(&self.0.writer) {
            if let Some(database) = self.0.database.get().cloned() {
                drop(writer.run(move || database.close()));
            }
            writer.finish();
        }
    }

    /// Tells the loop about a login, as whoever looked at one does.
    #[cfg(test)]
    pub(crate) async fn tell_login(
        &self,
        profile: &crate::types::profile::ProfileId,
        seen: crate::types::private::LoginSeen,
    ) {
        self.happened(follow::login_seen(self, profile, seen)).await;
    }

    #[cfg(test)]
    pub(crate) fn database(&self) -> &Database {
        self.0.database.get().expect("the engine is ready")
    }

    /// Runs `work` on the thread that writes the database.
    fn write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Database) -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let database = self.0.database.get().cloned();
        let writer = self.0.writer.lock().unwrap_or_else(PoisonError::into_inner);
        match (&*writer, database) {
            (Some(writer), Some(database)) => writer.run(move || work(&database)),
            _ => oneshot::channel().1,
        }
    }

    /// Runs `work` on the thread that writes files.
    fn write_file<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let files = self.0.files.lock().unwrap_or_else(PoisonError::into_inner);
        match &*files {
            Some(files) => files.run(work),
            None => oneshot::channel().1,
        }
    }

    /// The event with the time of now.
    fn entered<E>(&self, event: E) -> Entered<E> {
        Entered {
            wall: self.0.clock.wall(),
            boot: self.0.clock.boot(),
            event,
        }
    }

    fn next_number(&self) -> u64 {
        self.0.numbers.fetch_add(1, Ordering::Relaxed)
    }

    fn after(&self, time: Duration) -> Duration {
        self.0.clock.boot().saturating_add(time)
    }
}
