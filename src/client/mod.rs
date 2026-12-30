//! `client`: the connection that every surface uses. It may use `platform` and `types`.

mod exchange;
mod follow;
mod seek;

use std::{
    fmt, future::Future, io, path::Path, pin::Pin, process::ExitCode, sync::Arc, time::Duration,
};

use hyper::{Method, StatusCode, body::Bytes};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use tokio::io::DuplexStream;

pub use exchange::Exchange;
pub use follow::{Follow, Heard};
pub use seek::{Claimed, Held, Sought};

use crate::{
    platform::{
        Clock, Durable, EngineLock, Home, Replaced, connect, contents_if_any, replace_if_still,
        within,
    },
    types::{
        action::{Action, ActionAnswers, NewAction},
        common::{Error, Outcome, Retry, RetryWord},
        private::{HostKind, OfLater, Reading, Which},
        run::RunId,
    },
};

/// The first and the longest wait before something is tried again.
const FIRST_PAUSE: Duration = Duration::from_millis(5);
const LONGEST_PAUSE: Duration = Duration::from_millis(100);

/// Why there is no answer.
#[derive(Debug)]
pub enum Trouble {
    /// Nobody is there: no socket, a refused connection or one that broke.
    NoEngine(io::Error),
    /// The engine does not carry it out.
    Refused {
        status: StatusCode,
        error: Option<Box<Error>>,
    },
    /// The answer is not what it should be.
    Garbled,
}

impl Trouble {
    /// Whether the same may work a moment later.
    pub fn is_passing(&self) -> bool {
        match self {
            Self::NoEngine(_) => true,
            Self::Refused { error, .. } => error
                .as_ref()
                .is_some_and(|error| pause_of(&error.retry).is_some()),
            Self::Garbled => false,
        }
    }

    /// Whether that engine is of another minor version, which takes no private message of this one.
    fn is_of_another_version(&self) -> bool {
        matches!(self, Self::Refused { error: Some(error), .. } if error.error == "unavailable")
            && !self.is_passing()
    }
}

impl fmt::Display for Trouble {
    // PLACEHOLDER(copy): every sentence here that is not the engine's
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEngine(error) => write!(f, "clauth is not running: {error}"),
            Self::Refused {
                error: Some(error), ..
            } => f.write_str(&error.say),
            Self::Refused { status, .. } => write!(f, "clauth answered {status}"),
            Self::Garbled => f.write_str("clauth gave an answer that this version cannot read"),
        }
    }
}

impl std::error::Error for Trouble {}

/// How long to wait before the same is sent again, `None` when that is no use.
fn pause_of(retry: &Retry) -> Option<Duration> {
    match retry {
        Retry::Word(RetryWord::Now) => Some(Duration::ZERO),
        Retry::After(after) => Some(Duration::from_secs(after.after_s)),
        Retry::Word(_) | Retry::Unlisted(_) => None,
    }
}

/// Opens a connection to the engine in this very process.
pub type Own = Arc<dyn Fn() -> DuplexStream + Send + Sync>;

/// What a command does while its process is the engine.
pub type Work = Box<dyn FnOnce(Client) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// What a surface needs of the one layer that can put an engine into this process.
pub trait Hosting {
    /// Refuses a home that this clauth must not write to, in a sentence.
    fn look_at(&self, home: &Home) -> Result<(), String>;

    /// The same for a home in which only a reading is left for the next engine.
    fn may_leave_in(&self, home: &Home) -> Result<(), String>;

    /// Is the engine while `work` runs, then lets go.
    fn host_for(&self, lock: EngineLock, home: Home, work: Work) -> Result<(), String>;

    /// Is the engine whenever nobody higher is, until it is told to stop.
    fn stay(&self, kind: HostKind) -> Result<(), String>;

    /// Is the runner of a run until its child has ended, and gives the code of that.
    fn carry(&self, run: &RunId) -> Result<ExitCode, String>;
}

/// The connection of every surface. In the engine's own process the same bytes go through memory.
#[derive(Clone)]
pub struct Client {
    home: Home,
    clock: Clock,
    own: Option<Own>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("home", &self.home)
            .field("clock", &self.clock)
            .field("is_own", &self.own.is_some())
            .finish()
    }
}

impl Client {
    /// A client of the engine of this home, wherever it runs.
    pub fn new(home: Home, clock: Clock) -> Self {
        Self {
            home,
            clock,
            own: None,
        }
    }

    /// A client of the engine in this process.
    pub fn of_own(home: Home, clock: Clock, own: Own) -> Self {
        Self {
            home,
            clock,
            own: Some(own),
        }
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// The moment this long from now.
    pub fn after(&self, time: Duration) -> Duration {
        self.clock.boot().saturating_add(time)
    }

    /// Sends one request and gives the answer with its body still on the way.
    pub async fn open(
        &self,
        method: Method,
        path: &str,
        body: Option<Bytes>,
    ) -> Result<Exchange, Trouble> {
        if let Some(own) = &self.own {
            return Exchange::begin(own(), method, path, body).await;
        }
        let socket = self.home.socket().map_err(Trouble::NoEngine)?;
        let stream = connect(&socket).await.map_err(Trouble::NoEngine)?;
        Exchange::begin(stream, method, path, body).await
    }

    /// Sends one request and reads its answer.
    async fn ask<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&(impl Serialize + Sync)>,
    ) -> Result<T, Trouble> {
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| Trouble::Garbled)?;
        let mut exchange = self.open(method, path, body.map(Bytes::from)).await?;
        let bytes = exchange.rest().await?;
        if exchange.status() != StatusCode::OK {
            return Err(Trouble::Refused {
                status: exchange.status(),
                error: serde_json::from_slice(&bytes).ok().map(Box::new),
            });
        }
        serde_json::from_slice(&bytes).map_err(|_| Trouble::Garbled)
    }

    /// The profile that a plain `claude` uses, or the one of this process.
    pub async fn which(&self, pid: Option<u32>) -> Result<Which, Trouble> {
        let path = pid.map_or_else(
            || "/v1/private/which".to_owned(),
            |pid| format!("/v1/private/which?pid={pid}"),
        );
        self.ask(Method::GET, &path, None::<&()>).await
    }

    /// Gives a reading to the engine. When none takes it before `until`, it is left in a file for
    /// the next one, in a home that `may_write` allows.
    pub async fn leave_reading(
        &self,
        reading: &Reading,
        until: Duration,
        may_write: impl Fn(&Home) -> Result<(), String>,
    ) {
        let path = "/v1/private/readings";
        let given = self.ask::<()>(Method::POST, path, Some(reading));
        let is_open = match within(&self.clock, until, given).await {
            None => true,
            Some(Err(trouble)) => trouble.is_passing() || trouble.is_of_another_version(),
            Some(Ok(())) => false,
        };
        let file = self
            .home
            .reading_of(&reading.session)
            .filter(|_| is_open && may_write(&self.home).is_ok());
        if let Some((file, bytes)) = file.zip(serde_json::to_vec(reading).ok()) {
            // A status line has nobody to tell that this did not work, and shows its line anyway.
            drop(leave_in(&file, reading, &bytes));
        }
    }

    /// Sends an action once and gives what became of it so far, `None` without an answer.
    pub async fn once(&self, action: &NewAction) -> Option<Action> {
        let list = json!({ "actions": [action] });
        let answers = self.ask::<ActionAnswers>(Method::POST, "/v1/actions", Some(&list));
        answers.await.ok()?.actions.into_iter().next()
    }

    /// Sends an action until somebody says what became of it: again with the same id when no
    /// answer came, or when its refusal says when to come back. `None` at `until`.
    pub async fn act(&self, action: &NewAction, until: Duration) -> Option<Action> {
        within(&self.clock, until, async {
            let mut pause = FIRST_PAUSE;
            loop {
                let wait = match self.once(action).await {
                    Some(answer) => {
                        let again = answer
                            .error
                            .as_ref()
                            .filter(|_| answer.outcome == Outcome::Refused)
                            .and_then(|error| pause_of(&error.retry));
                        match again {
                            Some(wait) => wait,
                            None if is_open(&answer) => LONGEST_PAUSE,
                            None => return answer,
                        }
                    }
                    None => Duration::ZERO,
                };
                self.clock.pass(wait.max(pause)).await;
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
        })
        .await
    }
}

/// Puts a reading into the file of its session, unless what lies there says as much.
fn leave_in(file: &Path, reading: &Reading, bytes: &[u8]) -> io::Result<()> {
    // Another status line may write at the same moment. Whoever comes second looks again.
    for _ in 0..16 {
        let there = contents_if_any(file)?.unwrap_or_default();
        let is_said = match Reading::in_file(&there, &reading.session) {
            Ok(Some(there)) => reading.adds_nothing_to(&there),
            Err(OfLater) => true,
            Ok(None) => false,
        };
        if is_said || replace_if_still(file, &there, bytes, Durable::No)? == Replaced::Yes {
            break;
        }
    }
    Ok(())
}

/// Whether more will become of it. The same action sent again is answered with what it is by then.
fn is_open(action: &Action) -> bool {
    matches!(action.outcome, Outcome::Accepted | Outcome::Running)
}

/// Runs a client on this one thread.
pub fn run<T>(work: impl Future<Output = T>) -> io::Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(runtime.block_on(work))
}
