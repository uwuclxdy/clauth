//! The two forms of a stream: what takes its frames to the client, and what a client says back.

use axum::{
    body::Bytes,
    extract::ws::{CloseCode, CloseFrame, Message, WebSocket, close_code},
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::types::stream::{ClientFrame, ClientFrameTopics};

/// Lines of an event stream are written together up to this size.
const PART: usize = 64 * 1024;

/// So many pings that nobody answers are the end.
const UNANSWERED: u8 = 2;

/// The way to one client.
#[derive(Debug)]
pub(super) enum Line {
    /// The body of an event stream.
    Events(mpsc::Sender<Bytes>),
    Socket {
        socket: Box<WebSocket>,
        /// The pings since the client was heard last.
        unanswered: u8,
    },
}

/// What came from the client.
#[derive(Debug)]
pub(super) enum Heard {
    Topics(ClientFrameTopics),
    /// A list of actions, as `POST /actions` takes it.
    Actions {
        tag: Option<Value>,
        list: Value,
    },
    /// It is there, and wants nothing that this build has.
    Sign,
    /// No frame of the contract. The socket is closed with this code.
    Nonsense(CloseCode),
    Left,
}

/// Nobody is at the other end.
#[derive(Debug)]
pub(super) struct Left;

/// What a ping found at the other end.
#[derive(Debug)]
pub(super) enum Pinged {
    /// Nobody is there.
    Left,
    /// It answered no ping while the engine was listening.
    Unheard,
}

impl Line {
    pub(super) fn of(socket: WebSocket) -> Self {
        Self::Socket {
            socket: Box::new(socket),
            unanswered: 0,
        }
    }

    /// The size up to which frames are sent as one. The messages of a socket go out one by one.
    pub(super) fn part(&self) -> usize {
        match self {
            Self::Events(_) => PART,
            Self::Socket { .. } => 0,
        }
    }

    /// Sends frames, each written as JSON. It takes as long as the client does.
    pub(super) async fn send(&mut self, frames: Vec<String>) -> Result<(), Left> {
        match self {
            Self::Events(out) => {
                let lines: String = frames
                    .iter()
                    .flat_map(|frame| ["data: ", frame, "\n\n"])
                    .collect();
                out.send(lines.into()).await.map_err(|_| Left)
            }
            Self::Socket { socket, .. } => {
                for frame in frames {
                    let sent = socket.send(Message::Text(frame.into())).await;
                    sent.map_err(|_| Left)?;
                }
                Ok(())
            }
        }
    }

    /// Asks a socket whether somebody is still there. An event stream has no way to. A ping counts
    /// only while the engine reads this socket.
    pub(super) async fn ping(&mut self, counts: bool) -> Result<(), Pinged> {
        let Self::Socket { socket, unanswered } = self else {
            return Ok(());
        };
        if counts {
            if *unanswered == UNANSWERED {
                return Err(Pinged::Unheard);
            }
            *unanswered += 1;
        }
        let sent = socket.send(Message::Ping(Bytes::new())).await;
        sent.map_err(|_| Pinged::Left)
    }

    /// Waits for the client. Nothing is lost when this is given up.
    pub(super) async fn hear(&mut self) -> Heard {
        let (socket, unanswered) = match self {
            Self::Events(out) => {
                out.closed().await;
                return Heard::Left;
            }
            Self::Socket { socket, unanswered } => (socket, unanswered),
        };
        loop {
            let heard = match socket.recv().await {
                None => Heard::Left,
                // The next look answers it, and finds nobody.
                Some(Ok(Message::Close(_))) => continue,
                Some(Ok(Message::Text(text))) => read(&text),
                Some(Ok(Message::Binary(_))) => Heard::Nonsense(close_code::UNSUPPORTED),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => Heard::Sign,
                // The library keeps the kind of its error to itself: only its words tell it.
                Some(Err(error)) if error.to_string().starts_with("Space limit") => {
                    Heard::Nonsense(close_code::SIZE)
                }
                Some(Err(_)) => Heard::Nonsense(close_code::PROTOCOL),
            };
            *unanswered = 0;
            return heard;
        }
    }

    /// Ends the stream and waits until the client has read the last of it. The caller says for how
    /// long.
    pub(super) async fn end(&mut self, code: CloseCode) {
        match self {
            // There is room again when it took the last part.
            Self::Events(out) => drop(out.reserve().await),
            Self::Socket { socket, .. } => {
                let close = CloseFrame {
                    code,
                    reason: "".into(),
                };
                if socket.send(Message::Close(Some(close))).await.is_err() {
                    return;
                }
                if code == close_code::SIZE {
                    // The rest of that message is never read, so its end cannot be seen; a client
                    // that still writes would hear of a broken line in the place of the reason.
                    std::future::pending::<()>().await;
                }
                while let Some(Ok(_)) = socket.recv().await {}
            }
        }
    }
}

/// Reads a message. A frame that only a newer client knows is passed over, as an unknown one of the
/// engine is by a client.
fn read(text: &str) -> Heard {
    let nonsense = Heard::Nonsense(close_code::POLICY);
    let Ok(frame) = serde_json::from_str::<Value>(text) else {
        return nonsense;
    };
    if frame["op"] == "actions" {
        // What is wrong in the list is answered under its tag.
        let tag = frame.get("tag").filter(|tag| !tag.is_null()).cloned();
        if tag.as_ref().is_some_and(|tag| !tag.is_string()) {
            return nonsense;
        }
        return Heard::Actions { tag, list: frame };
    }
    match serde_json::from_value(frame) {
        Ok(ClientFrame::Topics(topics)) => Heard::Topics(*topics),
        // No object of this build asks yet what is in front of the person.
        Ok(ClientFrame::Shows(_) | ClientFrame::Actions(_) | ClientFrame::Unlisted(_)) => {
            Heard::Sign
        }
        Err(_) => nonsense,
    }
}
