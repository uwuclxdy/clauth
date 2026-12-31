//! `api`: the server: transport and nothing else. It may use `engine`, `platform` and `types`.

mod chats;
mod errors;
mod line;
mod routes;
mod stream;

use std::{
    convert::Infallible,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use hyper::{
    body::{Body, Bytes, Frame},
    server::conn::http1,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Notify, OnceCell, mpsc, oneshot},
    task::JoinSet,
};

use crate::{
    engine::{Caller, Engine, LogEvent, Phase},
    platform::{Listener, Peer, within},
};

/// How much of an answer waits for a client that does not read. More stays where it can still be
/// merged with what comes after.
const WAITING: usize = 64 * 1024;

/// How long the clients have to hear the end.
const FAREWELL: Duration = Duration::from_secs(1);

/// Accepts connections until the engine says bye and every client has heard it. The listener stays
/// open: whoever holds the lock closes it when its turn comes.
pub async fn serve(listener: Arc<Listener>, engine: Engine) {
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = engine.reached(Phase::Bye) => break,
            Some(_) = open.join_next() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) if peer.same_user => {
                    open.spawn(serve_connection(stream, peer, engine.clone()));
                }
                Ok((_, peer)) => refuse_other_user(&engine, peer),
                Err(error) => {
                    // Too many files are open, or the client left again. Both pass.
                    engine.log(&LogEvent::Failed {
                        what: "accept".to_owned(),
                        why: error.to_string(),
                    });
                    engine.clock().pass(Duration::from_millis(100)).await;
                }
            },
        }
    }
    let last = engine.clock().boot().saturating_add(FAREWELL);
    let all_left = async { while open.join_next().await.is_some() {} };
    // Whoever still reads after that is cut off when the set is dropped.
    let _in_time = within(engine.clock(), last, all_left).await;
}

fn refuse_other_user(engine: &Engine, peer: Peer) {
    engine.log(&LogEvent::Refused {
        uid: peer.uid,
        pid: peer.pid,
        program: String::new(),
        what: "another user".to_owned(),
    });
}

/// One connection, as its requests see it.
#[derive(Debug)]
struct Connection {
    peer: Peer,
    /// Looked up at the first request that wants it.
    caller: OnceCell<Caller>,
    was_refused: AtomicBool,
    /// Ends the connection, whatever still waits to be written.
    cut: Notify,
    /// The stream that takes the connection over, once it is a WebSocket.
    taken: Mutex<Option<oneshot::Receiver<stream::Feed>>>,
}

impl Connection {
    async fn caller(&self) -> &Caller {
        let peer = self.peer;
        self.caller
            .get_or_init(async move || crate::engine::look_up(peer).await)
            .await
    }

    /// Writes down that this caller asked for more than it may have, once for a connection.
    async fn log_refused(&self, engine: &Engine, what: &str) {
        if !self.was_refused.swap(true, Ordering::Relaxed) {
            engine.log_refused(self.caller().await, what);
        }
    }

    fn taken(&self) -> MutexGuard<'_, Option<oneshot::Receiver<stream::Feed>>> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Serves the requests of one connection, one after the other, until it ends or the engine does.
pub async fn serve_connection(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    peer: Peer,
    engine: Engine,
) {
    serve_caller(stream, peer, OnceCell::new(), engine).await;
}

/// The same for a caller who may be known already.
async fn serve_caller(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    peer: Peer,
    caller: OnceCell<Caller>,
    engine: Engine,
) {
    let connection = Arc::new(Connection {
        peer,
        caller,
        was_refused: AtomicBool::new(false),
        cut: Notify::new(),
        taken: Mutex::default(),
    });
    let service = TowerToHyperService::new(routes::router(engine.clone(), Arc::clone(&connection)));
    let mut serving = pin!(
        http1::Builder::new()
            .max_buf_size(WAITING)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
    );
    let mut is_last = false;
    loop {
        tokio::select! {
            // A client that breaks off is no error of anybody's.
            _ended = serving.as_mut() => break,
            () = connection.cut.notified() => return,
            () = engine.reached(Phase::Bye), if !is_last => {
                is_last = true;
                serving.as_mut().graceful_shutdown();
            }
        }
    }
    let taken = connection.taken().take();
    // It runs here, so whoever waits for this connection waits for its last frame too.
    if let Some(taken) = taken
        && let Ok(feed) = taken.await
    {
        // The connection ends with it, cut off or not.
        let _in_order = feed.run().await;
    }
}

/// A body whose parts are written one after the other by a task.
struct Parts(mpsc::Receiver<Bytes>);

impl Body for Parts {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.get_mut()
            .0
            .poll_recv(cx)
            .map(|part| part.map(|part| Ok(Frame::data(part))))
    }
}

/// A connection inside this process: one end for the client, the other served like any other.
/// The caller is this process.
pub fn serve_own(engine: &Engine) -> tokio::io::DuplexStream {
    let (client, server) = tokio::io::duplex(WAITING);
    let peer = Peer {
        same_user: true,
        uid: None,
        pid: Some(crate::platform::my_pid()),
    };
    drop(crate::engine::spawn(serve_connection(
        server,
        peer,
        engine.clone(),
    )));
    client
}

#[cfg(test)]
mod tests;
