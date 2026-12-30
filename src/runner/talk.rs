//! What a runner says to the engine that connected to it, and hears from it: one line of JSON each.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines, ReadHalf, WriteHalf, split};

use crate::{
    platform::{Listener, Stream},
    types::private::{FromRunner, ToRunner},
};

/// Both directions of the connection to the engine.
type Engine = (Lines<BufReader<ReadHalf<Stream>>>, WriteHalf<Stream>);

/// The socket of the run, and the engine at it. There is one engine: a new one takes the place of
/// the one before.
#[derive(Debug)]
pub(super) struct Talk {
    listener: Option<Listener>,
    engine: Option<Engine>,
    /// Whether the child runs, which an engine that comes later is told first.
    has_started: bool,
}

impl Talk {
    pub(super) fn new(listener: Option<Listener>) -> Self {
        Self {
            listener,
            engine: None,
            has_started: false,
        }
    }

    /// Says it to the engine, if one listens.
    pub(super) async fn tell(&mut self, what: FromRunner) {
        self.has_started |= what == FromRunner::Started;
        let Some((_, write)) = &mut self.engine else {
            return;
        };
        let line = serde_json::to_string(&what).unwrap_or_default();
        if write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .is_err()
        {
            self.engine = None;
        }
    }

    /// Waits for the next thing that the engine wants.
    pub(super) async fn next(&mut self) -> ToRunner {
        loop {
            tokio::select! {
                stream = accepted(self.listener.as_ref()) => {
                    let (read, write) = split(stream);
                    self.engine = Some((BufReader::new(read).lines(), write));
                    if self.has_started {
                        self.tell(FromRunner::Started).await;
                    }
                }
                line = line(&mut self.engine) => match line {
                    Some(line) => {
                        // An engine that speaks another way is not understood, and not obeyed.
                        if let Ok(asked) = serde_json::from_str(&line) {
                            return asked;
                        }
                    }
                    None => self.engine = None,
                },
            }
        }
    }

    /// Closes the socket.
    pub(super) fn close(self) {
        if let Some(listener) = self.listener {
            // Its file is in nobody's way.
            drop(listener.close());
        }
    }
}

/// The next connection of a program of this user.
async fn accepted(listener: Option<&Listener>) -> Stream {
    let Some(listener) = listener else {
        return std::future::pending().await;
    };
    loop {
        match listener.accept().await {
            Ok((stream, peer)) if peer.same_user => return stream,
            // Another user, or one that left again.
            Ok(_) | Err(_) => {}
        }
    }
}

/// The next line of the engine, `None` when it is gone.
async fn line(engine: &mut Option<Engine>) -> Option<String> {
    match engine {
        Some((lines, _)) => lines.next_line().await.ok().flatten(),
        None => std::future::pending().await,
    }
}
