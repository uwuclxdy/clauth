//! Finding the engine, or becoming it.

use std::{fmt, path::PathBuf, time::Duration};

use hyper::{Method, StatusCode, body::Bytes};

use super::{Client, Exchange, FIRST_PAUSE, LONGEST_PAUSE, Trouble, exchange::Pieces};
use crate::{
    platform::{EngineLock, Home, contents_if_any, start_of, within},
    types::private::{Claim, ClaimLine, EngineNote, HostKind, VERSION},
};

/// Who holds the lock, and does not answer.
#[derive(Debug)]
pub enum Held {
    /// The process that wrote its name down when it took the lock, and still runs.
    By(EngineNote),
    /// Somebody who did not say.
    Unnamed { lock: PathBuf, waited: Duration },
}

impl Held {
    /// Reads who took the lock last. It decides nothing.
    fn read(home: &Home, waited: Duration) -> Self {
        note_of_holder(home).map_or_else(
            || Self::Unnamed {
                lock: home.lock(),
                waited,
            },
            Self::By,
        )
    }

    /// Why this clauth cannot ask that engine: they are of two minor versions.
    fn of_another_version(&self) -> String {
        // PLACEHOLDER(copy): both sentences
        let engine = match self {
            Self::By(note) => format!(
                "Process {}, clauth {}, holds the lock since {}.",
                note.pid,
                note.version.as_deref().unwrap_or("of another version"),
                note.since
            ),
            Self::Unnamed { lock, .. } => {
                format!("Another version of clauth holds {}.", lock.display())
            }
        };
        format!("{engine} This is clauth {VERSION}. Restart the older one.")
    }
}

impl fmt::Display for Held {
    // PLACEHOLDER(copy): both sentences
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::By(EngineNote { pid, since, .. }) => write!(
                f,
                "clauth does not answer. Process {pid} holds its lock since {since}."
            ),
            Self::Unnamed { lock, waited } => write!(
                f,
                "clauth does not answer. {} is held, waited {:.0} s.",
                lock.display(),
                waited.as_secs_f64()
            ),
        }
    }
}

/// What the holder wrote about itself, when that process still runs.
fn note_of_holder(home: &Home) -> Option<EngineNote> {
    let bytes = contents_if_any(&home.engine_json()).ok()??;
    let note: EngineNote = serde_json::from_slice(&bytes).ok()?;
    (note.started.is_some() && start_of(note.pid) == note.started).then_some(note)
}

/// What came of looking for an engine.
#[derive(Debug)]
pub enum Sought<T> {
    /// It answered.
    Answered(T),
    /// There is none, and this process may be it now.
    Free(EngineLock),
}

/// The engine that heard a claim.
#[derive(Debug)]
pub struct Claimed {
    pub note: EngineNote,
    /// Whether it lets go for the claimant.
    pub yields: bool,
    exchange: Exchange,
}

impl Claimed {
    /// Waits until that engine let go or died. The claim lives as long as this does.
    pub async fn ended(&mut self) {
        while let Ok(Some(_)) = self.exchange.next().await {}
    }
}

impl Client {
    /// Asks the engine, and when there is none, takes the lock: both in turn, because an engine
    /// closes its socket before its lock. `ask` is called once for each try, `may_begin` before the
    /// lock is touched. The error says who holds it at `until`, or at once when that is another
    /// version, or why nobody can.
    pub async fn seek<T>(
        &self,
        until: Duration,
        mut ask: impl AsyncFnMut(&Self) -> Result<T, Trouble>,
        may_begin: impl Fn(&Home) -> Result<(), String>,
    ) -> Result<Sought<T>, String> {
        let begun = self.clock.boot();
        let found = within(&self.clock, until, async {
            let mut pause = FIRST_PAUSE;
            loop {
                match ask(self).await {
                    Ok(answer) => return Ok(Sought::Answered(answer)),
                    Err(Trouble::NoEngine(_)) => {
                        may_begin(&self.home)?;
                        if let Some(lock) = self.try_lock()? {
                            return Ok(Sought::Free(lock));
                        }
                    }
                    Err(trouble) if trouble.is_passing() => {}
                    Err(trouble) if trouble.is_of_another_version() => {
                        return Err(self.holder(Duration::ZERO).of_another_version());
                    }
                    Err(trouble) => return Err(trouble.to_string()),
                }
                self.clock.pass(pause).await;
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
        });
        found.await.unwrap_or_else(|| {
            let waited = self.clock.boot().saturating_sub(begun);
            Err(self.holder(waited).to_string())
        })
    }

    /// Takes the lock when nobody has it.
    pub fn try_lock(&self) -> Result<Option<EngineLock>, String> {
        let lock = self.home.lock();
        EngineLock::try_take(&lock).map_err(|error| format!("{}: {error}", lock.display()))
    }

    /// Who holds the lock now, as far as it said so.
    pub fn holder(&self, waited: Duration) -> Held {
        Held::read(&self.home, waited)
    }

    /// Tells the engine that a host of this kind wants its place, and hears who it is.
    pub async fn claim(&self, host: HostKind) -> Result<Claimed, Trouble> {
        let claim = serde_json::to_vec(&Claim { host }).map_err(|_| Trouble::Garbled)?;
        let mut exchange = self
            .open(Method::POST, "/v1/private/claim", Some(Bytes::from(claim)))
            .await?;
        if exchange.status() != StatusCode::OK {
            return Err(Trouble::Refused {
                status: exchange.status(),
                error: None,
            });
        }
        let mut pieces = Pieces::default();
        while let Some(bytes) = exchange.next().await? {
            pieces.add(&bytes);
            if let Some(line) = pieces.line() {
                let Ok(ClaimLine::Holder { note, yields }) = serde_json::from_slice(&line) else {
                    return Err(Trouble::Garbled);
                };
                return Ok(Claimed {
                    note,
                    yields,
                    exchange,
                });
            }
        }
        Err(Trouble::Garbled)
    }
}
