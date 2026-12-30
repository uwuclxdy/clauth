//! Being the engine: from the lock to the lock.

use std::{sync::Arc, time::Duration};

use tokio::task::JoinHandle;

use crate::{
    api,
    engine::{self, Engine, LogEvent, Loop, Phase},
    platform::{
        Clock, Durable, EngineLock, Home, Listener, contents_if_any, remove, replace, seam, within,
    },
    store,
    types::private::{EngineNote, HostKind},
};

/// From the wish to let go to the end of the process it takes no longer than this.
const LET_GO: Duration = Duration::from_secs(20);
/// How much of it is for closing, once nothing more is waited for.
const CLOSE: Duration = Duration::from_secs(4);

/// An engine in this process, and everything that has to be let go of.
#[derive(Debug)]
pub(super) struct Hosted {
    engine: Engine,
    lock: EngineLock,
    listener: Arc<Listener>,
    serving: JoinHandle<()>,
    running: JoinHandle<Result<(), store::Error>>,
}

/// Becomes the engine: `lock` says that this process may. Nothing is written before the home is
/// known to be one that this clauth writes and that it can be reached in.
pub(super) async fn begin(
    kind: HostKind,
    lock: EngineLock,
    home: Home,
    clock: Clock,
) -> Result<Hosted, String> {
    // Another clauth may have changed the home between the first look and the lock.
    super::look_at(&home)?;
    let probed = store::probe(&home).map_err(|error| error.to_string())?;
    home.make().map_err(|error| error.to_string())?;
    let before = read_note(&home);
    let note = engine::note_of(kind, clock.wall());
    let bytes = serde_json::to_vec(&note).map_err(|error| error.to_string())?;
    replace(&home.engine_json(), &bytes, Durable::No)
        .map_err(|error| format!("{}: {error}", home.engine_json().display()))?;
    let (engine, run, listener) = open(&lock, &home, clock, note).inspect_err(|_| {
        // Nobody hosted here, so the next engine takes over from nobody.
        drop(remove(&home.engine_json()));
    })?;
    if let Some(from) = before {
        // Whoever lets go in order takes its note away.
        engine.log(&LogEvent::TookOver { from });
    }
    let serving = engine::spawn(api::serve(Arc::clone(&listener), engine.clone()));
    let running = engine::spawn(run.run(probed));
    let ready = engine.clone();
    let mut hosted = Hosted {
        engine,
        lock,
        listener,
        serving,
        running,
    };
    tokio::select! {
        () = ready.reached(Phase::Ready) => Ok(hosted),
        failed = &mut hosted.running => {
            let why = match failed {
                Ok(Ok(())) => "the engine ended as it began".to_owned(), // PLACEHOLDER(copy)
                Ok(Err(error)) => error.to_string(),
                Err(error) => error.to_string(),
            };
            // Either way this process ends now, and the first reason is the one that counts.
            drop(hosted.close().await);
            Err(why)
        }
    }
}

/// Makes the engine, and the socket through which others reach it.
fn open(
    lock: &EngineLock,
    home: &Home,
    clock: Clock,
    note: EngineNote,
) -> Result<(Engine, Loop, Arc<Listener>), String> {
    store::settle(home).map_err(|error| error.to_string())?;
    let (engine, run) =
        engine::new(lock, home.clone(), clock, note).map_err(|error| error.to_string())?;
    let socket = home.socket().map_err(|error| error.to_string())?;
    let listener =
        Listener::bind(&socket).map_err(|error| format!("{}: {error}", socket.display()))?;
    Ok((engine, run, Arc::new(listener)))
}

fn read_note(home: &Home) -> Option<EngineNote> {
    let bytes = contents_if_any(&home.engine_json()).ok()??;
    serde_json::from_slice(&bytes).ok()
}

impl Hosted {
    pub(super) fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Waits until the loop fails, which it does only by a fault of its own.
    pub(super) async fn failed(&mut self) -> String {
        match (&mut self.running).await {
            Ok(Ok(())) => "the loop ended".to_owned(), // PLACEHOLDER(copy)
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        }
    }

    /// Lets go: refuses what is new, waits for what began, tells whoever listens, and closes the
    /// database, the socket and the lock, in this order. What is not done in time is named in the
    /// log. The error says that this process still holds the lock, so it has to end.
    pub(super) async fn end(mut self, why: &str) -> Result<(), String> {
        let clock = self.engine.clock().clone();
        let begun = clock.boot();
        self.engine.let_go(why);
        let wait_until = begun.saturating_add(LET_GO.saturating_sub(CLOSE));
        if !self.running.is_finished()
            && within(&clock, wait_until, &mut self.running)
                .await
                .is_none()
        {
            self.engine.log(&LogEvent::Unfinished {
                what: self.engine.unfinished(),
            });
            self.running.abort();
        }
        seam::reach(seam::DRAINED);
        self.close().await
    }

    async fn close(self) -> Result<(), String> {
        let Self {
            engine,
            lock,
            listener,
            serving,
            running: _,
        } = self;
        engine.say_bye();
        // It ends by itself soon after the bye.
        drop(serving.await);
        seam::reach(seam::SAID_BYE);
        let until = engine.clock().boot().saturating_add(CLOSE / 2);
        let closing = engine.clone();
        let closed = engine::blocking(move || closing.close());
        if within(engine.clock(), until, closed).await.is_none() {
            // A write still runs in this process, so it is the engine until it ends: the lock
            // goes with the process and not before.
            let mut what = engine.unfinished();
            what.push("the last write".to_owned());
            engine.log_now(&LogEvent::Unfinished { what });
            std::mem::forget(lock);
            return Err("The last write did not end in time.".to_owned()); // PLACEHOLDER(copy)
        }
        seam::reach(seam::DATABASE_CLOSED);
        // Neither is needed by the next engine: it replaces a socket, and a note says nothing
        // about a process that is gone.
        drop(remove(&engine.home().engine_json()));
        if let Some(listener) = Arc::into_inner(listener) {
            drop(listener.close());
        }
        seam::reach(seam::SOCKET_CLOSED);
        drop(lock);
        Ok(())
    }
}
