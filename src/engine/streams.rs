//! The streams that are open now. A client whose stream cannot carry its words changes it with a
//! request beside it, and names it by the id out of the `open` frame.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use tokio::sync::{mpsc, oneshot};

use super::{Caller, Engine};
use crate::{platform::random_hex, types::stream::ClientFrameTopics};

/// How many changes wait for a stream that is busy writing. One more waits with its request.
const WAITING: usize = 8;

/// A change that a request beside a stream asks for, and where its answer goes: `true` when the
/// stream took it, `false` when it left it undone.
#[derive(Debug)]
pub struct Change(pub ClientFrameTopics, pub Option<oneshot::Sender<bool>>);

/// Every open stream, by its id.
#[derive(Debug, Default)]
pub(super) struct Streams(Mutex<BTreeMap<String, Open>>);

#[derive(Debug)]
struct Open {
    by: Caller,
    changes: mpsc::Sender<Change>,
}

impl Streams {
    fn all(&self) -> MutexGuard<'_, BTreeMap<String, Open>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One of them. It is known by its id until this is dropped.
#[derive(Debug)]
pub struct OpenStream {
    pub id: String,
    /// What requests beside it want it to carry.
    pub changes: mpsc::Receiver<Change>,
    engine: Engine,
}

impl Engine {
    /// Gives this caller's new stream its id.
    pub fn open_stream(&self, by: &Caller) -> OpenStream {
        let id = random_hex(8);
        let (tell, changes) = mpsc::channel(WAITING);
        let open = Open {
            by: by.clone(),
            changes: tell,
        };
        self.0.streams.all().insert(id.clone(), open);
        OpenStream {
            id,
            changes,
            engine: self.clone(),
        }
    }

    /// Where the changes of a stream go. `None` for one that is not open, and the same for one that
    /// somebody else opened.
    pub fn stream(&self, caller: &Caller, id: &str) -> Option<mpsc::Sender<Change>> {
        let streams = self.0.streams.all();
        let open = streams.get(id)?;
        // Who a caller is follows from its rung, and so does what it may follow.
        (open.by.rung == caller.rung).then(|| open.changes.clone())
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        self.engine.0.streams.all().remove(&self.id);
    }
}
