//! A host that stays: the engine whenever nobody higher is.

use std::time::Duration;

use super::host;
use crate::{
    client::{Claimed, Client, Held, Trouble},
    platform::{Clock, EngineLock, Home, Stops, errln, within},
    types::private::HostKind,
};

/// How often a daemon says whom it waits for.
const SAY_AGAIN: Duration = Duration::from_secs(5);
/// The first and the longest wait before both the socket and the lock are tried again.
const FIRST_PAUSE: Duration = Duration::from_millis(5);
const LONGEST_PAUSE: Duration = Duration::from_millis(200);
/// A host that let go for a higher one leaves the lock alone for so long. The higher one needs a
/// moment to take it.
const MAKE_ROOM: Duration = Duration::from_secs(2);

/// What came of waiting for the place of the engine.
enum Place {
    Mine(EngineLock),
    /// Another daemon has it.
    Taken(u32),
}

/// Hosts until it is told to stop. A signal lets go in order; one more changes nothing.
pub(super) async fn stay(kind: HostKind, home: Home, clock: Clock) -> Result<(), String> {
    let mut stops = Stops::listen().map_err(|error| error.to_string())?;
    let client = Client::new(home.clone(), clock.clone());
    let mut leave_alone_until = Duration::ZERO;
    loop {
        super::look_at(&home)?;
        let place = tokio::select! {
            _signal = stops.next() => return Ok(()),
            place = find_place(kind, &client, leave_alone_until) => place?,
        };
        let lock = match place {
            Place::Mine(lock) => lock,
            Place::Taken(pid) => {
                errln!("clauth daemon: already running (pid {pid}); exiting");
                return Ok(());
            }
        };
        let mut hosted = host::begin(kind, lock, home.clone(), clock.clone()).await?;
        let engine = hosted.engine().clone();
        tokio::select! {
            signal = stops.next() => return hosted.end(signal).await,
            () = engine.outranked() => {
                hosted.end("a higher host asks for it").await?;
                leave_alone_until = client.after(MAKE_ROOM);
            }
            why = hosted.failed() => {
                drop(hosted.end(&why).await);
                return Err(why);
            }
        }
    }
}

/// Waits until the engine can be here: claims it from whoever has it, and tries the lock when
/// nobody answers.
async fn find_place(
    kind: HostKind,
    client: &Client,
    leave_alone_until: Duration,
) -> Result<Place, String> {
    let begun = client.clock().boot();
    let mut waits = Waits {
        kind,
        begun,
        say_at: begun.saturating_add(SAY_AGAIN),
    };
    let mut pause = FIRST_PAUSE;
    loop {
        // One that accepts and never answers holds nobody up for ever.
        let claimed = within(client.clock(), waits.say_at, client.claim(kind)).await;
        match claimed {
            Some(Ok(claimed)) if claimed.note.host == kind && kind == HostKind::Daemon => {
                return Ok(Place::Taken(claimed.note.pid));
            }
            // One that may not claim is not told who the engine is, but the engine wrote it down.
            Some(Err(Trouble::Refused { .. }))
                if kind == HostKind::Daemon
                    && let Held::By(note) = client.holder(Duration::ZERO)
                    && note.host == kind =>
            {
                return Ok(Place::Taken(note.pid));
            }
            Some(Ok(claimed)) => {
                waits.for_the_end(client, claimed).await;
                pause = FIRST_PAUSE;
            }
            Some(Err(_)) if client.clock().boot() >= leave_alone_until => {
                if let Some(lock) = client.try_lock()? {
                    return Ok(Place::Mine(lock));
                }
            }
            Some(Err(_)) | None => {}
        }
        waits.say(client);
        client.clock().pass(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// What a waiting host says, and when it says it next.
struct Waits {
    kind: HostKind,
    begun: Duration,
    say_at: Duration,
}

impl Waits {
    /// Keeps the claim until that engine let go or died.
    async fn for_the_end(&mut self, client: &Client, mut claimed: Claimed) {
        while within(client.clock(), self.say_at, claimed.ended())
            .await
            .is_none()
        {
            self.say(client);
        }
    }

    /// Says whom it waits for, when it is time. A window has its screen for that.
    fn say(&mut self, client: &Client) {
        let now = client.clock().boot();
        if now < self.say_at {
            return;
        }
        self.say_at = now.saturating_add(SAY_AGAIN);
        if self.kind == HostKind::Daemon {
            errln!(
                "clauth daemon: waiting. {}",
                client.holder(now.saturating_sub(self.begun))
            ); // PLACEHOLDER(copy)
        }
    }
}
