//! The mod bridge: `~/.clauth/bridge.sock`, the session a socket peer resolves
//! to, the control routes that queue commands for a mod (`POST /event`,
//! `GET /poll`), and the per-ask wait (`GET /wait`) that parks a held check on
//! its own ask without touching the session's poll.
//!
//! The daemon binds the socket only under `--listen`, below the singleton claim.
//! Every event, poll and command resolves the peer pid back to an
//! [`Instance`] through the [`PeerResolver`] — never taking a session id off the
//! wire — and keys the session per `(pid, procStart, sessionId)` so a recycled
//! pid, a `/clear` or a second live process cannot cross sessions or swallow
//! another session's commands. The one fallback is an `end` the resolver no
//! longer knows the peer for, taken under the instance the hub already holds
//! for that pid ([`Hub::held_for_end`]) and only when it names that instance's
//! own session. Linux and macOS only: the whole module is `#[cfg(unix)]` at
//! its declaration in `mod.rs`.

use std::collections::btree_map;
use std::collections::hash_map::{Entry, RandomState};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::daemon::api::files::StoredFile;
use crate::daemon::api::http::sanitize_for_log;
use crate::logline::logline;
use crate::oauth_login::{Malformed, percent_decode_bytes};

/// One event body, in bytes. A mod event is small by construction (a row wake
/// carries its `uuid`, never its content; an ask carries its tool input), so a
/// body past this bound is refused 413 and the mod falls back to Claude Code's
/// own dialog rather than holding a check the daemon cannot relay.
const BODY_LIMIT: usize = 1024 * 1024;

/// A transcript record relayed past this many bytes goes out as a stub naming
/// its byte offset and size, never the row (SB-10); the client pages it through
/// the history route. The line's length without its newline is what is judged.
const RECORD_LIMIT: usize = 1024 * 1024;

/// Frames one subscription buffers before it is dropped: a full buffer is a
/// client not draining its stream, so the hub drops it and the client
/// reconnects for a fresh snapshot (SB-10).
pub(crate) const SUBSCRIBER_BOUND: usize = 64;

/// How long a control-tier device keeps counting as connected after its last
/// `/events` stream closed: the daemon ends every stream at its lifetime and the
/// app reconnects about a second later (`retry: 1000`), so the routine reconnect
/// never releases a held question to the desk.
const CONTROL_GRACE: Duration = Duration::from_secs(5);

/// How long the asks route waits for a mod declaring [`Cap::AnswerReceipts`]
/// to report the answer it was handed, and the agents stop route for one
/// declaring [`Cap::AgentStop`] to report the stop.
const RECEIPT_WAIT: Duration = Duration::from_secs(5);

/// How often the sweep closes silent instances, so a silent session's end
/// frames go out near the silence bound, never at the next interaction, and
/// drops the prompts a silence close kept once their process is gone or its
/// pid's record moved.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// An instance whose poll has been silent this long closes: twice the server's
/// poll wait, the bound the mod's `$.http.fetch` stays under.
const SILENCE_LIMIT: Duration = Duration::from_secs(40);

/// The wait the bridge server hands every `GET /poll` that finds no command.
const POLL_WAIT: Duration = Duration::from_secs(20);

/// Cap on one request's head (request line plus headers). A real bridge head
/// is a few hundred bytes, so 16 KiB is far above it and no honest request
/// nears the cap, while a peer cannot make the daemon buffer an unbounded
/// head (SB-10).
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// The whole request's wall-clock budget — head and body together — so a peer
/// trickling one byte just under any per-read bound is cut off here, not after
/// days (SB-10). Deliberately not per read.
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

/// How long one answer write may block: a peer that never reads a large poll
/// answer must not hold a connection thread forever (SB-10).
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Cap on concurrent event requests and every request's read phase — the work
/// the bridge does before a poll parks. Commands never arrive over the socket:
/// they leave inside poll answers. A parked poll drops this slot before it
/// parks, so every live session's parked poll never eats the slot an event
/// needs; the size matches the REST API's own connection cap (SB-10).
const MAX_EVENT_CONNECTIONS: usize = 32;

/// Cap on parked polls: each live mod parks one for up to [`POLL_WAIT`]. Far
/// above any realistic session count, while still bounding the threads a
/// same-user flood can park (SB-10's daemon-wide poll cap).
const MAX_PARKED_POLLS: usize = 256;

/// Cap on one instance's queued commands, counted together with any a poll has
/// drained and is still writing (the in-flight count). A live mod's current
/// load drains the queue on every poll, so the queue stays empty or
/// near-empty; the cap only bites a mod that stopped polling, whose commands
/// would otherwise grow without bound while every command route kept
/// answering 200 (SB-10, SB-19).
/// 8192 doubles the write-timeout pin's 4096-command batch, so the cap never
/// bites a live mod while still bounding one stopped-reading instance. It
/// bounds the prompts one instance holds still awaiting an outcome too: no
/// poll drains those, so a mod that never reports would otherwise grow the
/// snapshot without bound.
pub(crate) const MAX_QUEUED_COMMANDS: usize = 8192;

/// Cap on one instance's parked per-ask waits. Each held check parks its own
/// `GET /wait`; the cap bounds the parked connections one instance can pin
/// (SB-10's per-instance wait cap), so a mod that asks while already holding
/// many checks falls back to the stock dialog instead of parking without
/// bound.
pub(crate) const MAX_WAITS_PER_INSTANCE: usize = 8;

/// Settled prompt outcomes one live instance keeps beside its queued prompts,
/// for the snapshot a reconnecting stream opens with; queued prompts are
/// never evicted.
const KEPT_PROMPT_OUTCOMES: usize = 16;

/// Cap on the open subagent turns one instance lists and one poll reports:
/// every such turn rides the poll's query, so this bounds both the query's
/// share of the 16 KiB bridge head budget and the snapshot one instance grows.
const MAX_OPEN_AGENT_TURNS: usize = 64;

/// How long the hub remembers a subagent's aborted last turn: the agents
/// listing's own ended window, past which no row can read the mark. One entry
/// is two ids, far smaller than the transcript its run already left on disk,
/// so the memory follows the work rather than a count.
const ABORTED_KEEP: Duration = Duration::from_hours(24);

/// How long the accept loop pauses after an error it cannot attribute to one
/// connection, so a persistent failure cannot spin a core (mirrors the REST
/// API's accept loop).
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// The two wall-clock bounds on one connection, injected so a test drives a
/// deadline in milliseconds instead of minutes; production passes
/// [`Limits::DEFAULT`] (mirrors the REST API's `Limits`).
#[derive(Clone, Copy)]
struct Limits {
    request_deadline: Duration,
    write_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            request_deadline: REQUEST_DEADLINE,
            write_timeout: WRITE_TIMEOUT,
        }
    }
}

/// Releases one connection-budget slot however the handler thread ends, panic
/// included — a leaked slot would permanently shrink the cap (mirrors the REST
/// API's `ConnectionSlot`).
struct Slot<'a>(&'a AtomicUsize);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A resolved session: the id the peer's process is in now, and the process
/// start the record carries. The start keys a recycled pid apart from its
/// predecessor; the id keys a `/clear` apart.
#[derive(Clone, Debug)]
pub(crate) struct Instance {
    pub(crate) session_id: String,
    pub(crate) proc_start: String,
}

/// Resolves a socket peer pid to its [`Instance`], or `None` for a pid nothing
/// knows. The daemon fills it with [`production_resolver`]; a test fills it
/// with a table it can rewrite mid-test.
pub(crate) type PeerResolver = Box<dyn Fn(u32) -> Option<Instance> + Send + Sync>;

/// The hub dropped a subscription: its channel filled and was removed (SB-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dropped;

/// One `/events` subscriber: a bounded channel of `(event, data)` frames. A
/// full channel drops the subscription — the stream ends and the client
/// reconnects for a fresh snapshot (SB-10). A control-tier subscription makes
/// its device count as connected while it is live; once it drops or the hub
/// drops its channel, [`Hub::control_presence`]'s grace keeps the device
/// counted for [`CONTROL_GRACE`] more. Dropped with no hub lock held: the drop
/// takes the hub lock to wake the parked waits.
pub(crate) struct Subscription {
    rx: Receiver<(String, Value)>,
    hub: Arc<Hub>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.unsubscribe(self.id);
    }
}

impl Subscription {
    /// The next frame within `timeout`, or `None` when none arrived (a zero
    /// timeout polls) or the hub dropped this subscription. Test-only: the
    /// events loop drives the non-consuming [`try_next`] instead.
    #[cfg(test)]
    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Option<(String, Value)> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// The next frame, or the drop verdict, from one non-consuming read: a
    /// frame and the verdict come from the same call, so a frame landing between
    /// a drain and a drop check is never eaten (SB-10).
    pub(crate) fn try_next(&self) -> Result<Option<(String, Value)>, Dropped> {
        match self.rx.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(Dropped),
        }
    }
}

/// One open ask, in open order, with what the snapshot and the `session.ask`
/// frame carry.
struct OpenAsk {
    tool: Value,
    input: Value,
    agent_id: Value,
    /// The 1-based line the mod found an `Edit`'s `old_string` on, see
    /// [`posted_start_line`]. The daemon opens no file for it.
    start_line: Option<u64>,
    /// Whether the mod held this check for a device answer:
    /// [`Hub::control_presence`] at each `ask_opened` post, where a re-post
    /// only ever turns it on; cleared when a wait releases the ask to the
    /// desk. An unheld ask is shown and closed, but never answered (SB-19).
    held: bool,
}

/// An answer queued for a mod declaring [`Cap::AnswerReceipts`] that neither a
/// receipt nor the ask's close has settled. The state sits in a cell shared
/// with the route waiting on it, so an instance end that removes this entry
/// still leaves the route the receipt that landed first. The open ask the
/// answer took out of `open_asks` stays with that route, which alone can put
/// it back.
struct Awaited {
    state: Arc<Mutex<AwaitState>>,
}

impl Awaited {
    /// Where the answer stands, from the cell the route waiting on it reads.
    fn state(&self) -> AwaitState {
        read_state(&self.state)
    }

    /// Move the answer to `state`: the route parked on the cell re-reads it.
    fn settle(&self, state: AwaitState) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }
}

/// The state behind a cell a waiting route shares with its instance.
fn read_state<S: Copy>(cell: &Mutex<S>) -> S {
    *cell
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Where one [`Awaited`] answer stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AwaitState {
    /// The asks route waits on the mod's receipt.
    Pending,
    /// The route answered `504` and waits no more: a late `applied` closes
    /// the ask `by: device`, a late `not_held` leaves the close to the mod.
    Unconfirmed,
    /// The mod applied it and the `closed` `by: device` frame went out.
    Applied,
    /// The mod held nothing for it. No frame went out: the mod's own
    /// `ask_closed` sends the ask's close.
    NotHeld,
}

/// What a mod declaring [`Cap::AnswerReceipts`] reports of one answer it was
/// handed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Receipt {
    /// A hold took it: the check is answered.
    Applied,
    /// The mod held nothing for the ask: the desk, an interrupt or another
    /// module load settled it first.
    NotHeld,
}

/// An `answer_receipt` event's ask and receipt, or `None` for one the daemon
/// cannot read: a missing or non-string ask, or a state other than `applied`
/// or `not_held`.
fn answer_receipt(value: &Value) -> Option<(&str, Receipt)> {
    let ask = value.get("ask")?.as_str()?;
    let receipt = match value.get("state")?.as_str()? {
        "applied" => Receipt::Applied,
        "not_held" => Receipt::NotHeld,
        _ => return None,
    };
    Some((ask, receipt))
}

/// The run a phone's stop names, by the id its own engine knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopRun<'a> {
    /// A subagent of `session`. `follow_up` goes into that session's prompt
    /// queue once its mod reports the subagent stopped.
    Subagent {
        session: &'a str,
        agent: &'a str,
        follow_up: &'a str,
    },
    /// A delegate, with the conversation and the claude process that started
    /// it: `None` and `0` where its record names neither.
    Delegate {
        host_session: Option<&'a str>,
        host_pid: u32,
        job: &'a str,
    },
}

impl StopRun<'_> {
    /// The command a mod stops the run on, `stop` being the id its receipt
    /// names.
    fn command(&self, stop: &str) -> Value {
        match self {
            Self::Subagent { agent, .. } => {
                json!({"kind": "stop_agent", "stop": stop, "agent": agent})
            }
            Self::Delegate { job, .. } => json!({"kind": "stop_agent", "stop": stop, "job": job}),
        }
    }

    /// The instance that can stop the run, as [`run_owner`] takes it.
    fn owner(&self) -> (Option<&str>, u32) {
        match *self {
            Self::Subagent { session, .. } => (Some(session), 0),
            Self::Delegate {
                host_session,
                host_pid,
                ..
            } => (host_session, host_pid),
        }
    }
}

/// A stop command queued for a mod that neither its receipt, its deadline nor
/// the instance's end has settled. Every route asking for the same run waits
/// on this one command, so a run is stopped once and followed up once.
struct AwaitedStop {
    /// The id the command carries and the receipt repeats, so a receipt of an
    /// earlier stop of the run never settles this one.
    stop: String,
    run: AwaitedRun,
    deadline: Instant,
    state: Arc<Mutex<StopState>>,
}

/// The run an [`AwaitedStop`] is for, with what its receipt settles.
enum AwaitedRun {
    Subagent { agent: String, follow_up: String },
    Delegate { job: String },
}

impl AwaitedStop {
    fn is_for(&self, run: &StopRun<'_>) -> bool {
        match (&self.run, run) {
            (AwaitedRun::Subagent { agent, .. }, StopRun::Subagent { agent: asked, .. }) => {
                agent == asked
            }
            (AwaitedRun::Delegate { job }, StopRun::Delegate { job: asked, .. }) => job == asked,
            _ => false,
        }
    }

    fn settle(&self, state: StopState) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }

    /// How the stop ends without a receipt: taken back while its command is
    /// still among `queued`, else left out with the mod.
    fn unreceipted(&self, queued: &VecDeque<Value>) -> StopState {
        if queued_stop(queued, &self.stop).is_some() {
            StopState::Withdrawn
        } else {
            StopState::Unconfirmed
        }
    }
}

/// Where the command of the stop `stop` sits in `queued`.
fn queued_stop(queued: &VecDeque<Value>, stop: &str) -> Option<usize> {
    queued.iter().position(|command| {
        command.get("kind").and_then(Value::as_str) == Some("stop_agent")
            && command.get("stop").and_then(Value::as_str) == Some(stop)
    })
}

/// Where one [`AwaitedStop`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopState {
    /// Its routes wait on the mod's receipt.
    Pending,
    /// The mod stopped the run.
    Stopped,
    /// The run had ended when the mod looked for it.
    NotRunning,
    /// No poll took the command in time: it was taken back, never to apply.
    Withdrawn,
    /// A poll took the command and no receipt came in time.
    Unconfirmed,
}

/// What a mod declaring [`Cap::AgentStop`] reports of one stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopReceipt {
    /// A subagent ended on it, or a delegate's server took the ask to stop.
    Taken,
    /// Nothing was running under the id.
    NotFound,
}

/// A `stop_receipt` event's stop and receipt, or `None` for one the daemon
/// cannot read: a missing or non-string `stop`, or a state other than
/// `stopped`, `asked` or `not_found`.
fn stop_receipt(value: &Value) -> Option<(&str, StopReceipt)> {
    let stop = value.get("stop")?.as_str()?;
    let receipt = match value.get("state")?.as_str()? {
        "stopped" | "asked" => StopReceipt::Taken,
        "not_found" => StopReceipt::NotFound,
        _ => return None,
    };
    Some((stop, receipt))
}

/// Which edge of a subagent's turn an `agent_turn` event reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnEdge {
    Start,
    End,
}

impl TurnEdge {
    /// The wire name, on the event's and the `session.agent` frame's `state`.
    const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }
}

/// One subagent turn edge the mod reports: its own event kind, never
/// `turn_start`/`turn_end`, so a daemon that predates it refuses it rather
/// than relaying a subagent's turn as the main loop's.
struct AgentTurn<'a> {
    agent_id: &'a str,
    edge: TurnEdge,
    turn: &'a str,
    /// Whether an `end` says the turn was aborted: the phone's stop, the
    /// desk's, an interrupt. A mod that predates the mark sends none.
    aborted: bool,
}

/// An `agent_turn` event's fields, or `None` for one the daemon cannot read: a
/// missing, empty or non-string `agent_id`, a `state` other than `start` or
/// `end`, or a missing, empty or non-string `turn`. An `aborted` other than
/// `true` reads as no mark.
fn agent_turn(value: &Value) -> Option<AgentTurn<'_>> {
    let agent_id = value
        .get("agent_id")?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let edge = match value.get("state")?.as_str()? {
        "start" => TurnEdge::Start,
        "end" => TurnEdge::End,
        _ => return None,
    };
    let turn = value
        .get("turn")?
        .as_str()
        .filter(|turn| !turn.is_empty())?;
    Some(AgentTurn {
        agent_id,
        edge,
        turn,
        aborted: edge == TurnEdge::End
            && value.get("aborted").and_then(Value::as_bool) == Some(true),
    })
}

/// An `answer` command's ask id, or `None` for any other command.
fn answered_ask(command: &Value) -> Option<&str> {
    if command.get("kind").and_then(Value::as_str) != Some("answer") {
        return None;
    }
    command.get("ask").and_then(Value::as_str)
}

/// An `ask_opened` post's `start_line`, kept only as a positive integer: the
/// value goes on to every paired device, so a string, zero, a negative or a
/// float reads as absent.
fn posted_start_line(value: &Value) -> Option<u64> {
    value
        .get("start_line")
        .and_then(Value::as_u64)
        .filter(|line| *line > 0)
}

/// One tailed transcript file (the main file or a subagent's): the complete-
/// line offset and the torn tail read so far. A wake reads only the bytes past
/// the retained head, so a growing torn line is never re-read each wake, and
/// the read is capped past the last newline (SB-10).
#[derive(Clone)]
struct FileTail {
    path: PathBuf,
    /// Byte offset of the torn line's head (the next line to relay once
    /// complete); complete lines before it are consumed.
    offset: u64,
    /// The torn line's head bytes already read, capped at [`RECORD_LIMIT`]: a
    /// line past that relays as a stub, whose bytes are unneeded (SB-10).
    torn: Vec<u8>,
    /// The torn line's true length so far, past the cap: a stub's `size`.
    torn_len: u64,
    /// The file's `(dev, ino)` at first sight: a replaced file resets the
    /// offset to 0 rather than reading from mid-line (SB-11).
    dev: u64,
    ino: u64,
}

/// The hub: one per daemon, holding every mod instance in memory (never a file,
/// never a `live_sessions` row — SB-5) and the one place a command becomes a
/// queued mod command.
///
/// Lock order (acquire in this order, never reversed): `inner` → `subs` →
/// `push`. The three are plain std mutexes; a future taker of a later lock then
/// an earlier one deadlocks against any earlier-then-later site. No peer
/// resolve, device-store read, registry read, probe or transcript store walk
/// runs under any of them: the account resolve, the peer re-resolve and the
/// transcript locate run after the locks drop (SB-10).
pub(crate) struct Hub {
    listening: bool,
    resolver: PeerResolver,
    /// A random nonce minted at construction: prompt and stop ids carry it, so
    /// an id an earlier daemon run minted — still held by a live mod — collides
    /// with one this run mints only by a 2^-64 chance.
    id_nonce: u64,
    inner: Mutex<Inner>,
    changed: Condvar,
    /// Live `/events` subscribers; a full channel is dropped on the next
    /// broadcast (SB-10).
    subs: Mutex<Subscribers>,
    /// The push sender's inbox, wired by the daemon after it stands: an ask
    /// opening while no open ask is held for the phone announces the session's
    /// `blocked` transition through it (WP-8).
    push: Mutex<Option<crate::push::Queue>>,
    /// How long [`Hub::answer`] and [`Hub::stop_run`] wait on a
    /// receipt-declaring mod's receipt: [`RECEIPT_WAIT`], or a test's own bound.
    receipt_wait: Duration,
    /// Test-only: the virtual clock's offset past [`Instant::now`], so a test
    /// pins the silence close without sleeping 40 s.
    #[cfg(test)]
    clock_offset: std::sync::atomic::AtomicU64,
    /// Test-only: a one-shot pause between a poll's first look and its park,
    /// so a test lands a change inside that window deterministically.
    #[cfg(test)]
    before_park: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

/// The live `/events` subscribers, and when the last control-tier one closed.
#[derive(Default)]
struct Subscribers {
    live: Vec<Subscriber>,
    next_id: u64,
    /// When a control-tier subscription last closed, on the hub's clock: the
    /// start of the [`CONTROL_GRACE`] once none is live.
    last_control_close: Option<Instant>,
}

struct Subscriber {
    id: u64,
    tx: SyncSender<(String, Value)>,
    control: bool,
}

impl Subscribers {
    /// Drop every subscriber `keep` refuses, stamping `now` as the last
    /// control close when a control-tier one goes. Returns whether the drop
    /// removed the last control subscriber: the moment a held ask's wait must
    /// re-read [`Hub::control_presence`].
    fn retain(&mut self, now: Instant, mut keep: impl FnMut(&Subscriber) -> bool) -> bool {
        let mut closed_control = false;
        self.live.retain(|sub| {
            let kept = keep(sub);
            closed_control |= !kept && sub.control;
            kept
        });
        if closed_control {
            self.last_control_close = Some(now);
        }
        closed_control && !self.live.iter().any(|sub| sub.control)
    }

    /// Whether a control-tier device counts as connected at `now`.
    fn control_presence(&self, now: Instant) -> ControlPresence {
        if self.live.iter().any(|sub| sub.control) {
            return ControlPresence::Open;
        }
        match self.last_control_close.map(|closed| closed + CONTROL_GRACE) {
            Some(lapses) if now < lapses => ControlPresence::Grace(lapses),
            _ => ControlPresence::Absent,
        }
    }
}

/// Whether a control-tier device counts as connected, the condition the hub
/// holds a question for a device answer under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlPresence {
    /// A control-tier `/events` stream is open.
    Open,
    /// The last control-tier stream closed inside the grace, which ends at
    /// this instant on the hub's clock.
    Grace(Instant),
    /// No control-tier stream is open or closed inside the grace, or the
    /// daemon is not listening.
    Absent,
}

impl ControlPresence {
    fn holds(self) -> bool {
        self != Self::Absent
    }
}

#[derive(Default)]
struct Inner {
    instances: std::collections::HashMap<u32, Live>,
    /// The next [`Live::generation`]; bumped only when a new instance is made.
    next_generation: u64,
    /// Pids already logged as unknown, for the SB-3 "not registered, logged
    /// once" memo.
    unknown_logged: HashSet<u32>,
    /// The last minted prompt id's counter, hub-wide, so no client ever sees
    /// one id name two prompts; the hub's nonce keeps ids unique across runs.
    last_prompt: u64,
    /// The last minted stop id's counter, hub-wide as `last_prompt` is.
    last_stop: u64,
    /// Subagents whose last turn ended aborted, as `(session, agent_id, noted
    /// at)`, oldest first, kept for [`ABORTED_KEEP`]. It outlives the instance
    /// that reported it and dies with the daemon.
    aborted_agents: VecDeque<(String, String, Instant)>,
    /// Prompts silence closes set aside, keyed by the closed instance's pid.
    /// A pid never holds a kept set and a live instance at once: the contact
    /// that mints the pid's next instance settles its kept set first
    /// ([`Hub::reconcile`]).
    kept: HashMap<u32, Kept>,
    /// Each conversation's uploaded-file grants: what poll answers list to a
    /// mod declaring [`Cap::PromptFiles`].
    grants: Grants,
}

impl Inner {
    /// Each kept set's pid with the process start and session it was kept
    /// for: the records a re-resolve judges ([`Hub::moved_records`]).
    fn kept_records(&self) -> Vec<(u32, String, String)> {
        self.kept
            .iter()
            .map(|(pid, kept)| (*pid, kept.proc_start.clone(), kept.session_id.clone()))
            .collect()
    }

    /// The live, non-ending instances, as `(pid, session)`.
    fn taking_commands(&self) -> impl Iterator<Item = (u32, &str)> + Clone {
        self.instances
            .iter()
            .filter(|(_, live)| !live.ending)
            .map(|(pid, live)| (*pid, live.session_id.as_str()))
    }

    /// Remember how the last turn of `session`'s subagent `agent` stands at
    /// `now`: a turn that opened or ended by itself forgets an earlier abort,
    /// and a mark past [`ABORTED_KEEP`] can never be read again.
    fn note_agent_turn(&mut self, now: Instant, session: &str, agent: &str, aborted: bool) {
        self.forget_stale_aborts(now);
        self.aborted_agents
            .retain(|(held_session, held, _)| held_session != session || held != agent);
        if aborted {
            self.aborted_agents
                .push_back((session.to_owned(), agent.to_owned(), now));
        }
    }

    /// Forget the abort marks past [`ABORTED_KEEP`], which no listed row can
    /// reach: the deque is oldest first.
    fn forget_stale_aborts(&mut self, now: Instant) {
        while self
            .aborted_agents
            .front()
            .is_some_and(|(_, _, noted)| now.saturating_duration_since(*noted) > ABORTED_KEEP)
        {
            self.aborted_agents.pop_front();
        }
    }

    /// Remove the instance a refused first contact just minted at `pid`,
    /// putting back the prompts it took from the pid's kept set: a refused
    /// contact changes nothing, so those prompts wait for the next one.
    fn unmint(&mut self, pid: u32) {
        if let Some(mut fresh) = self.instances.remove(&pid)
            && let Some(kept) = Kept::set_aside(&mut fresh)
        {
            self.kept.insert(pid, kept);
        }
    }
}

/// Each conversation's uploaded-file grants, by session id: what poll answers
/// list to a mod declaring [`Cap::PromptFiles`]. Grants belong to the
/// conversation, not an instance, so a resume on another instance with the id
/// keeps them; they leave when the last prompt carrying them drops for good
/// unlanded, or once the store lets the file go. A conversation left with no
/// files keeps no entry, and `next_epoch` never repeats a value, so a
/// recreated list never matches a listing recorded before it.
#[derive(Default)]
struct Grants {
    by_session: BTreeMap<String, SessionGrants>,
    next_epoch: u64,
}

/// The next fresh grant epoch: never 0 (the absent list's epoch) and never
/// repeated.
fn bump_epoch(counter: &mut u64) -> u64 {
    *counter = counter.wrapping_add(1);
    if *counter == 0 {
        *counter = 1;
    }
    *counter
}

impl Grants {
    /// Whether no conversation holds any granted file.
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.by_session.is_empty()
    }

    /// The epoch of `session`'s list; 0 when it holds no files.
    fn epoch(&self, session: &str) -> u64 {
        self.by_session
            .get(session)
            .map_or(0, |grants| grants.epoch)
    }

    /// The paths `session`'s conversation may read without asking.
    fn paths(&self, session: &str) -> Vec<String> {
        self.by_session
            .get(session)
            .map_or_else(Vec::new, |grants| grants.files.keys().cloned().collect())
    }

    /// The store's ids among `session`'s granted files, or every
    /// conversation's when `session` is `None`.
    fn file_ids(&self, session: Option<&str>) -> BTreeSet<String> {
        self.by_session
            .iter()
            .filter(|(held, _)| session.is_none_or(|only| only == held.as_str()))
            .flat_map(|(_, grants)| grants.files.values().map(|grant| grant.file.clone()))
            .collect()
    }

    /// Grant `files` to `session`'s conversation for a queued prompt carrying
    /// them, moving the epoch when a path joined the list.
    fn grant_prompt_files(&mut self, session: &str, files: &[StoredFile]) {
        if files.is_empty() {
            return;
        }
        let Self {
            by_session,
            next_epoch,
        } = self;
        let session_grants =
            by_session
                .entry(session.to_owned())
                .or_insert_with(|| SessionGrants {
                    files: BTreeMap::new(),
                    epoch: 0,
                });
        let mut joined = false;
        for file in files {
            match session_grants.files.entry(file.path.clone()) {
                btree_map::Entry::Occupied(mut slot) => {
                    let grant = slot.get_mut();
                    grant.queued = grant.queued.saturating_add(1);
                }
                btree_map::Entry::Vacant(slot) => {
                    slot.insert(Grant {
                        file: file.id.clone(),
                        queued: 1,
                        landed: false,
                    });
                    joined = true;
                }
            }
        }
        if joined {
            session_grants.epoch = bump_epoch(next_epoch);
        }
    }

    /// Settle the files of one prompt of `session`: once it landed (delivered,
    /// or may have been) they stay; a drop for good takes each out unless
    /// another queued prompt still carries it. `true` when a path left the
    /// list, moving its epoch; a conversation with no files left keeps no
    /// entry.
    fn settle_prompt_files(&mut self, session: &str, files: &[String], landed: bool) -> bool {
        let Self {
            by_session,
            next_epoch,
        } = self;
        let Some(session_grants) = by_session.get_mut(session) else {
            return false;
        };
        let mut left = false;
        for path in files {
            let Some(grant) = session_grants.files.get_mut(path) else {
                continue;
            };
            grant.queued = grant.queued.saturating_sub(1);
            grant.landed |= landed;
            if grant.queued == 0 && !grant.landed {
                session_grants.files.remove(path);
                left = true;
            }
        }
        if left {
            session_grants.epoch = bump_epoch(next_epoch);
        }
        let empty = session_grants.files.is_empty();
        if empty {
            by_session.remove(session);
        }
        left
    }

    /// Take every file id in `gone` out of `session`'s grants, or out of every
    /// conversation's when `session` is `None`. `true` when any list changed;
    /// a conversation with no files left keeps no entry.
    fn forget_files(&mut self, session: Option<&str>, gone: &BTreeSet<String>) -> bool {
        let Self {
            by_session,
            next_epoch,
        } = self;
        let mut changed = false;
        for (held, session_grants) in by_session.iter_mut() {
            if session.is_some_and(|only| only != held) {
                continue;
            }
            let before = session_grants.files.len();
            session_grants
                .files
                .retain(|_, grant| !gone.contains(&grant.file));
            if session_grants.files.len() != before {
                session_grants.epoch = bump_epoch(next_epoch);
                changed = true;
            }
        }
        by_session.retain(|_, session_grants| !session_grants.files.is_empty());
        changed
    }
}

/// The files answer a poll of `peer_pid`'s `live` carries and its listing,
/// from the conversation's grants: `None` for a mod that does not declare
/// [`Cap::PromptFiles`].
fn answer_files(
    live: &mut Live,
    peer_pid: u32,
    grants: &Grants,
) -> (Option<Vec<String>>, Option<Listing>) {
    let session = live.session_id.clone();
    let epoch = grants.epoch(&session);
    let paths = grants.paths(&session);
    match live.list_files_to_current_load(peer_pid, epoch, paths) {
        Some((files, listing)) => (Some(files), Some(listing)),
        None => (None, None),
    }
}

/// Whether `live` owes its current load the conversation's files list.
fn owes_files(live: &Live, grants: &Grants) -> bool {
    live.owes_files(grants.epoch(&live.session_id))
}

/// Defines `Cap`, its wire names and its variant list from one table, so a
/// capability cannot reach the enum without also reaching the wire parse (the
/// shape `lockorder`'s `ranks!` gives its own one-line definitions).
macro_rules! caps {
    ($($(#[$variant_doc:meta])* $variant:ident => $wire:literal),* $(,)?) => {
        /// A capability a mod declares by name on its `start` (`"caps": [...]`)
        /// and on every poll (`caps=<name>,<name>`). A name this daemon does
        /// not know is dropped, so a newer mod's extra names never reach a
        /// client.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub(crate) enum Cap {
            $(
                $(#[$variant_doc])*
                $variant,
            )*
        }

        impl Cap {
            /// Every variant, generated beside them so a new one is parsed from
            /// the wire the moment it exists.
            const ALL: &[Self] = &[$(Self::$variant),*];

            /// The wire name, as the mod declares it and a client reads it.
            pub(crate) const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }
        }
    };
}

caps! {
    /// The mod applies an answer's `notes`; an older mod drops them.
    Notes => "notes",
    /// The mod reports each answer it is handed (`answer_receipt`): applied
    /// to the check it holds, or no hold found for it. The asks route answers
    /// such a mod's answer only once the receipt says what became of it.
    AnswerReceipts => "answer_receipts",
    /// The mod stops one subagent or delegate it is told to and reports what
    /// became of it (`stop_receipt`). The agents route sends a stop to such a
    /// mod alone.
    AgentStop => "agent_stop",
    /// The mod takes a prompt carrying uploaded files (`files`), submits it
    /// only while each file is still there, and lets Claude read exactly those
    /// files without asking in that conversation while its poll answers list
    /// them. The prompt route sends a prompt with files to such a mod alone.
    PromptFiles => "prompt_files",
}

impl Cap {
    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|cap| cap.name() == name)
    }

    /// The known names among `names`, each once.
    fn set_of<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<Self> {
        names.into_iter().filter_map(Self::from_name).collect()
    }

    /// `caps` by wire name, in declaration order.
    pub(crate) fn names(caps: &BTreeSet<Self>) -> Vec<&'static str> {
        caps.iter().map(|cap| cap.name()).collect()
    }
}

/// One live claude instance, keyed by its peer pid. Liveness is the poll of
/// its current module load ([`Loads`]): `last_poll` moves on each such poll,
/// and one silent past [`SILENCE_LIMIT`] closes the instance (SB-13).
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent per-instance state flags (announced, prompt_reports, tailing, ending), never read as one combined mode"
)]
struct Live {
    proc_start: String,
    session_id: String,
    seq_high: u64,
    /// Open asks in open order, with what the snapshot and frames carry.
    open_asks: Vec<(String, OpenAsk)>,
    /// Ask ids already closed, so a device answer's later `ask_closed` event
    /// and a second answer both read as closed. The value is the answer a
    /// device queued (`null` for a desk close or the session's end), kept so a
    /// wait arriving after the answer returns it at once; the wait that
    /// delivers the answer drops the payload, keeping only the id, so a live
    /// instance never accumulates an answer per closed ask (W4). An answer
    /// awaiting its receipt ([`Live::awaited`]) is here too, until a withdraw
    /// takes it back out.
    closed_asks: HashMap<String, Value>,
    /// Answers queued for a mod declaring [`Cap::AnswerReceipts`] that its
    /// receipt or the ask's close has not settled, by ask id: at most one per
    /// ask, which is out of `open_asks` while its answer is.
    awaited: HashMap<String, Awaited>,
    /// Stops queued for a mod declaring [`Cap::AgentStop`] and not settled
    /// yet, at most one per run.
    stops: Vec<AwaitedStop>,
    /// Whether this instance sent (or reserved) a `blocked` push: set in the
    /// same lock hold that decides to push, cleared only by
    /// [`Hub::note_ask_opened`]'s rollback when no push queue is wired. Beside
    /// an open held ask, while a device counts as connected, it suppresses the
    /// next question's push; beside only unheld asks it decides nothing (WP-8).
    announced: bool,
    /// The `start` event's cwd and interactive, for the snapshot.
    cwd: Value,
    interactive: Value,
    /// Whether the mod reports each prompt's outcome, as the current load's
    /// last `start` (`"prompt_reports": true`) or poll (`prompt_reports=1`)
    /// said: a hot reload onto a mod that never reports turns it off. A mod
    /// that never reports gets no prompt id, so nothing sits queued here for a
    /// session that would never settle it.
    prompt_reports: bool,
    /// The capabilities the current load declared on its last `start` or poll,
    /// each of which replaces them: a hot reload onto an older mod really
    /// drops a capability, and a note sent on a stale `notes` would be lost.
    caps: BTreeSet<Cap>,
    /// Which module load of the mod speaks for this instance: only its starts
    /// and polls set `prompt_reports` and `caps` or drain `commands`.
    loads: Loads,
    /// The open main-loop turn's id: set by `turn_start`, cleared by
    /// `turn_end`, and replaced as a whole by an accepted poll that reports
    /// the mod's open turns, for the snapshot's `turn`.
    main_turn: Option<String>,
    /// Each subagent with an open turn, as `(agent_id, turn)` in first-start
    /// order, bounded to [`MAX_OPEN_AGENT_TURNS`], for the snapshot's
    /// `agents`: a subagent resumed while listed replaces its turn in place,
    /// its end removes it, and a start past the bound lists nothing. A main
    /// `turn_end` leaves it: a background subagent's turn runs on past the
    /// main turn's end. An accepted poll that reports the mod's open turns
    /// replaces the whole list.
    agent_turns: Vec<(String, String)>,
    /// The main transcript, located at registration and tailed on each
    /// main-file wake; `None` until the file is found (SB-11).
    main_file: Option<FileTail>,
    /// Subagent transcripts by `agent_id`, each tailed from its first sight.
    subagent_files: HashMap<String, FileTail>,
    /// Subagent files present at registration, by agent stem, with their length
    /// then: a file listed here starts at that length, one created after
    /// registration starts at 0 (SB-11).
    subagent_snapshot: HashMap<String, u64>,
    commands: VecDeque<Value>,
    /// Commands a poll has drained and is still writing its answer for. They
    /// stay counted against [`MAX_QUEUED_COMMANDS`] until the write settles, so
    /// a write in flight never opens headroom a command route fills past the
    /// cap (A#1).
    inflight: usize,
    /// Bumped whenever a poll parks on this instance, so a replaced poll can
    /// tell it was replaced and stop waiting.
    poll_epoch: u64,
    /// Parked per-ask waits (`GET /wait`) held right now, keyed by ask id and
    /// bounded by [`MAX_WAITS_PER_INSTANCE`] across the map. A wait answers at
    /// once when its ask is already closed, so it never spends a slot; only a
    /// wait parked on an open ask counts. The per-ask key lets a poll that
    /// delivered an answer command leave the payload for a wait still parked on
    /// that ask.
    parked_waits: HashMap<String, usize>,
    /// Monotonic per hub: a parked poll captures this and compares on wake, so
    /// a `/clear` or recycled pid that replaced the instance never feeds its
    /// commands to the abandoned poll (SB-4).
    generation: u64,
    /// Whether a transcript tail is running for this instance right now (the
    /// registration locate included). A wake arriving during one queues its own
    /// file in `rewake` and returns; the finishing tail drains `rewake`, so
    /// concurrent wakes never copy the same offset, relay the same rows, or
    /// relay through the wrong file (SB-11).
    tailing: bool,
    /// File re-runs queued while a tail ran, keyed by file: `None` is the main
    /// file, `Some(agent_id)` a subagent's. The finishing tail drains the set
    /// and runs each file's relay once, except while the instance is ending:
    /// the end's final tail keeps them and drains them before the removal
    /// (SB-11).
    rewake: HashSet<Option<String>>,
    /// Set while the `end` event's final tail is in flight: a duplicate end
    /// arriving before the removal answers 200 and touches nothing, so one end
    /// owns the final tail, the removal and the end frames. An ending instance
    /// takes no delivery: the mod stops polling before it posts `end`, so a
    /// command queued during the final read would be acknowledged and never
    /// run.
    ending: bool,
    last_poll: Instant,
    /// Every prompt minted for this instance and not yet evicted, in mint
    /// order: each still queued, plus the [`KEPT_PROMPT_OUTCOMES`] most recently
    /// settled, so a reconnecting stream learns what became of a prompt it saw
    /// queued.
    prompts: Vec<MintedPrompt>,
    /// The settled ids in `prompts`, oldest settle first: the eviction order.
    settled_prompts: VecDeque<String>,
    /// The conversation file list last recorded as sent to this instance's
    /// current load ([`Live::owes_files`]). A load that has not been sent the
    /// list as it stands answers its next poll at once instead of parking, so
    /// a reloaded mod, a resumed conversation and a restarted daemon get
    /// their list within one poll round trip.
    listed: Option<Listed>,
}

/// The conversation's file list as one poll answer recorded sending it: the
/// load that received it and the grant epoch it carried.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Listed {
    loads: Loads,
    epoch: u64,
}

/// One conversation's uploaded-file grants, keyed by absolute path. A
/// prompt's files join at its queueing, so they are listed before its submit;
/// they leave when the prompt drops for good unlanded, or once the store lets
/// the file go ([`Hub::prune_grants`]). `epoch` moves on each change to the
/// list, so an answer that listed an older list is known stale.
struct SessionGrants {
    files: BTreeMap<String, Grant>,
    epoch: u64,
}

/// One uploaded file in a conversation's grants.
struct Grant {
    /// The id the upload store holds it under.
    file: String,
    /// The prompts carrying it with no outcome yet.
    queued: usize,
    /// Whether a prompt carrying it reached the conversation, or may have.
    landed: bool,
}

impl Live {
    fn new(resolved: &Instance, now: Instant, generation: u64) -> Self {
        // Registration owns the tail slot from the start: `tailing` is `true`
        // until [`Hub::locate_at_registration`] ends it, so an append wake
        // racing that locate queues a re-run instead of locating the file at
        // offset 0 and replaying history (SB-11). `main_file` starts `None` and
        // is written by the same registration.
        Self {
            proc_start: resolved.proc_start.clone(),
            session_id: resolved.session_id.clone(),
            seq_high: 0,
            open_asks: Vec::new(),
            closed_asks: HashMap::new(),
            awaited: HashMap::new(),
            stops: Vec::new(),
            announced: false,
            cwd: Value::Null,
            interactive: Value::Null,
            prompt_reports: false,
            caps: BTreeSet::new(),
            loads: Loads::Unheard,
            main_turn: None,
            agent_turns: Vec::new(),
            main_file: None,
            subagent_files: HashMap::new(),
            subagent_snapshot: HashMap::new(),
            commands: VecDeque::new(),
            inflight: 0,
            poll_epoch: 0,
            parked_waits: HashMap::new(),
            generation,
            tailing: true,
            rewake: HashSet::new(),
            ending: false,
            last_poll: now,
            prompts: Vec::new(),
            settled_prompts: VecDeque::new(),
            listed: None,
        }
    }

    /// The commands this instance owns right now: its queued commands plus any
    /// a poll has drained and is still writing. The cap counts both, so a
    /// stopped-reading mod can never pin more than [`MAX_QUEUED_COMMANDS`]
    /// commands even while one poll answer after another fails to write.
    fn owned(&self) -> usize {
        self.commands.len() + self.inflight
    }

    /// Settle the stop `stop` with no receipt: withdrawn and unqueued when no
    /// poll took its command, else unconfirmed. Both halves share the caller's
    /// hold of the hub lock, the lock a poll drains under, so a stop answered
    /// as withdrawn can never reach the mod.
    fn close_stop(&mut self, stop: &str) -> StopState {
        let Some(at) = self.stops.iter().position(|held| held.stop == stop) else {
            return StopState::Unconfirmed;
        };
        let awaited = self.stops.remove(at);
        let state = awaited.unreceipted(&self.commands);
        if let Some(at) = queued_stop(&self.commands, stop) {
            self.commands.remove(at);
        }
        awaited.settle(state);
        state
    }

    /// Settle the stop `stop` on the mod's receipt, handing back the run it
    /// was for; `None` for a stop nothing waits on any more.
    fn settle_stop(&mut self, stop: &str, receipt: StopReceipt) -> Option<AwaitedRun> {
        let at = self.stops.iter().position(|held| held.stop == stop)?;
        let awaited = self.stops.remove(at);
        awaited.settle(match receipt {
            StopReceipt::Taken => StopState::Stopped,
            StopReceipt::NotFound => StopState::NotRunning,
        });
        Some(awaited.run)
    }

    /// The prompts this instance holds with no outcome yet: the count a
    /// reporting instance's cap bounds, since a poll drains the command but
    /// only a report settles the record.
    fn queued_prompts(&self) -> usize {
        self.prompts
            .iter()
            .filter(|minted| minted.state == PromptState::Queued)
            .count()
    }

    /// Move a queued prompt to its settled `state`, evicting the oldest
    /// settled one past [`KEPT_PROMPT_OUTCOMES`], and hand back the files it
    /// carried for the conversation's grants to settle. `None` for an id this
    /// instance holds no queued prompt under: a repeat report, or one naming
    /// an id never minted here.
    fn settle_prompt(&mut self, id: &str, state: PromptState) -> Option<Vec<String>> {
        let entry = self
            .prompts
            .iter_mut()
            .find(|minted| minted.id == id && minted.state == PromptState::Queued)?;
        entry.state = state;
        let files = std::mem::take(&mut entry.files);
        self.settled_prompts.push_back(id.to_owned());
        if self.settled_prompts.len() > KEPT_PROMPT_OUTCOMES
            && let Some(evicted) = self.settled_prompts.pop_front()
        {
            self.prompts.retain(|minted| minted.id != evicted);
        }
        Some(files)
    }

    /// Set the handed mark of the prompt commands among `commands`: a poll
    /// draining them marks each true, and a failed answer's requeue clears it.
    fn mark_handed(&mut self, commands: &[Value], handed: bool) {
        for command in commands {
            if command.get("kind").and_then(Value::as_str) != Some("prompt") {
                continue;
            }
            let Some(id) = command.get("prompt").and_then(Value::as_str) else {
                continue;
            };
            if let Some(minted) = self.prompts.iter_mut().find(|minted| minted.id == id) {
                minted.handed = handed;
            }
        }
    }

    /// What a poll answer to the current load lists under `files`
    /// ([`poll_body`]): the conversation's paths when this instance declares
    /// [`Cap::PromptFiles`], recorded as listed to the current load at
    /// `epoch`; `None` for a mod that does not take files.
    fn list_files_to_current_load(
        &mut self,
        peer_pid: u32,
        epoch: u64,
        paths: Vec<String>,
    ) -> Option<(Vec<String>, Listing)> {
        if !self.caps.contains(&Cap::PromptFiles) {
            return None;
        }
        let listed = Listed {
            loads: self.loads,
            epoch,
        };
        self.listed = Some(listed);
        Some((
            paths,
            Listing {
                peer_pid,
                generation: self.generation,
                listed,
            },
        ))
    }

    /// Whether the current load of a mod taking files has not been sent the
    /// conversation's list as it stands at `epoch`: its next poll answers at
    /// once instead of parking.
    fn owes_files(&self, epoch: u64) -> bool {
        self.caps.contains(&Cap::PromptFiles)
            && self.listed
                != Some(Listed {
                    loads: self.loads,
                    epoch,
                })
    }
}

/// The mod's module loads one instance has heard from. The mod counts each
/// load in `$.state` and sends that load number on every `start` (`"load"`)
/// and poll (`load=`); a mod released before load numbers sends none. A start
/// and a poll ride different connections, so a poll a torn-down module sent
/// before a hot reload can reach the hub after the new module's start: only a
/// start or poll of the current load counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loads {
    /// Nothing heard yet: whatever comes first is current, as a restarted
    /// daemon meeting a live mod has nothing to judge it by.
    Unheard,
    /// The current load sends this number, the highest seen.
    Numbered(u64),
    /// The current load sends no number. It came after every load numbered up
    /// to `after`, the highest number seen, if any.
    Unnumbered { after: Option<u64> },
}

impl Loads {
    /// Whether a poll sent under `load` comes from the current load or a
    /// newer one: a newer number is a load whose start never reached the hub.
    fn admits_poll(self, load: Option<u64>) -> bool {
        match (self, load) {
            (Self::Unheard, _) | (Self::Unnumbered { .. }, None) => true,
            (Self::Numbered(high), Some(n)) => n >= high,
            (Self::Numbered(_), None) => false,
            (Self::Unnumbered { after }, Some(n)) => after.is_none_or(|high| n > high),
        }
    }

    /// Admit a poll sent under `load`, moving the current load to it.
    /// `false` for a poll of an older load, which changes nothing.
    fn admit_poll(&mut self, load: Option<u64>) -> bool {
        let current = self.admits_poll(load);
        if current {
            self.adopt(load);
        }
        current
    }

    /// Admit a `start` sent under `load`, moving the current load to it. An
    /// unnumbered start is always current: a released mod's start is the
    /// downgrade it stands for, and the event `seq` already refuses a stale
    /// one. A numbered start is judged as a poll is.
    fn admit_start(&mut self, load: Option<u64>) -> bool {
        let current = load.is_none() || self.admits_poll(load);
        if current {
            self.adopt(load);
        }
        current
    }

    fn adopt(&mut self, load: Option<u64>) {
        *self = match (load, *self) {
            (Some(n), _) => Self::Numbered(n),
            (None, Self::Unheard) => Self::Unnumbered { after: None },
            (None, Self::Numbered(high)) => Self::Unnumbered { after: Some(high) },
            (None, unnumbered @ Self::Unnumbered { .. }) => unnumbered,
        };
    }
}

/// One prompt minted for an instance: its id, where it stands, and the paths
/// of the files it carries until it settles.
struct MintedPrompt {
    id: String,
    state: PromptState,
    files: Vec<String>,
    /// Whether a poll drained this prompt's command into an answer the mod
    /// may have taken; cleared when a failed answer's requeue puts it back.
    /// A handed prompt counts as possibly read if the instance ends before
    /// its outcome reaches the daemon.
    handed: bool,
}

/// What a silence close keeps of the instance it closed: a module that stops
/// polling may only be stopped (a desk `claude` suspended with Ctrl+Z), and
/// it keeps its own prompt queue, so the prompts it may still run wait here
/// instead of dropping. They go back, ids unchanged, to the next instance on
/// the same pid, process start and session id ([`Hub::reconcile`]), and the
/// prompts drop `session_end` once nothing can run them: the pid's record
/// moved or its process is gone ([`Hub::sweep`], or the pid's next contact),
/// or an `end` for the session lands, since the mod empties its queue at
/// every session end.
struct Kept {
    proc_start: String,
    session_id: String,
    /// The closed instance's prompts with no outcome yet, in mint order.
    prompts: Vec<MintedPrompt>,
    /// Its prompt commands no poll drained, in queue order. Its other
    /// commands answered, interrupted or stopped something of a session that
    /// has ended.
    commands: VecDeque<Value>,
}

impl Kept {
    /// Take `live`'s prompts with no outcome yet and its undrained prompt
    /// commands out of it; `None` when it holds neither.
    fn set_aside(live: &mut Live) -> Option<Self> {
        let (prompts, settled): (Vec<_>, Vec<_>) = std::mem::take(&mut live.prompts)
            .into_iter()
            .partition(|minted| minted.state == PromptState::Queued);
        live.prompts = settled;
        let (commands, others): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut live.commands)
            .into_iter()
            .partition(|command| command.get("kind").and_then(Value::as_str) == Some("prompt"));
        live.commands = others;
        (!prompts.is_empty() || !commands.is_empty()).then(|| Self {
            proc_start: live.proc_start.clone(),
            session_id: live.session_id.clone(),
            prompts,
            commands,
        })
    }

    /// Whether `resolved` is the process and session these prompts were kept
    /// for.
    fn belongs_to(&self, resolved: &Instance) -> bool {
        self.proc_start == resolved.proc_start && self.session_id == resolved.session_id
    }
}

/// Where one minted prompt stands.
#[derive(Clone, PartialEq, Eq)]
enum PromptState {
    /// Handed to the mod, no outcome reported yet.
    Queued,
    /// The mod submitted it and Claude Code took it, with the transcript
    /// record id the mod named (`None` when it gave none or gave a value that
    /// is not a non-empty string).
    Delivered(Option<String>),
    Dropped(DropReason),
}

/// Why a prompt never reached the conversation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DropReason {
    /// Claude Code refused it on every try the mod made.
    Refused,
    /// Claude Code dropped it for good: removed from its queue before it ran,
    /// or any other drop a retry cannot undo.
    Removed,
    /// The mod cannot tell whether Claude Code took it: a fresh module load
    /// found the submit still out.
    Unknown,
    /// A file it carries was gone when its turn to be submitted came.
    FileNotFound,
    /// The session ended with it still queued; only the daemon reports this.
    SessionEnd,
}

impl PromptState {
    /// One prompt's `session.prompt` frame, the snapshot's entry shape too.
    fn frame(&self, session: &str, prompt: &str) -> Value {
        let (state, reason, record) = match self {
            Self::Queued => ("queued", None, None),
            Self::Delivered(record) => ("delivered", None, record.as_deref()),
            Self::Dropped(DropReason::Refused) => ("dropped", Some("refused"), None),
            Self::Dropped(DropReason::Removed) => ("dropped", Some("removed"), None),
            Self::Dropped(DropReason::Unknown) => ("dropped", Some("unknown"), None),
            Self::Dropped(DropReason::FileNotFound) => ("dropped", Some("file_not_found"), None),
            Self::Dropped(DropReason::SessionEnd) => ("dropped", Some("session_end"), None),
        };
        let mut frame = json!({"session": session, "prompt": prompt, "state": state});
        if let Some(reason) = reason {
            frame["reason"] = json!(reason);
        }
        if let Some(record) = record {
            frame["record"] = json!(record);
        }
        frame
    }
}

/// A mod `prompt` report's id and outcome, or `None` for a report the daemon
/// cannot read: a missing or non-string id, a state other than `delivered` or
/// `dropped`, a drop without a reason the mod may give, or a delivery
/// carrying one. `session_end` is the daemon's own reason, never the mod's.
/// A delivery's `record` id rides only when it is a non-empty string; any
/// other parsed value is left out and never costs the delivery.
fn prompt_report(value: &Value) -> Option<(&str, PromptState)> {
    let prompt = value.get("prompt")?.as_str()?;
    let reason = value.get("reason").map(Value::as_str);
    let state = match (value.get("state")?.as_str()?, reason) {
        ("delivered", None) => PromptState::Delivered(prompt_record(value)),
        ("dropped", Some(Some("refused"))) => PromptState::Dropped(DropReason::Refused),
        ("dropped", Some(Some("removed"))) => PromptState::Dropped(DropReason::Removed),
        ("dropped", Some(Some("unknown"))) => PromptState::Dropped(DropReason::Unknown),
        ("dropped", Some(Some("file_not_found"))) => PromptState::Dropped(DropReason::FileNotFound),
        _ => return None,
    };
    Some((prompt, state))
}

/// The transcript record id a delivered report names: a non-empty string, else
/// `None`.
fn prompt_record(value: &Value) -> Option<String> {
    value
        .get("record")?
        .as_str()
        .filter(|record| !record.is_empty())
        .map(str::to_owned)
}

/// A prompt text Claude Code's `$.prompt.submit` always refuses, so the mod
/// path refuses it before queueing rather than letting the mod retry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptRefusal {
    /// Begins with `/` after JavaScript's `trimStart()`: read as a command.
    Command,
    /// Empty after JavaScript's `trim()`.
    Blank,
}

impl PromptRefusal {
    fn of(text: &str) -> Option<Self> {
        let rest = text.trim_start_matches(is_js_whitespace);
        if rest.is_empty() {
            Some(Self::Blank)
        } else if rest.starts_with('/') {
            Some(Self::Command)
        } else {
            None
        }
    }
}

/// The prompt the model reads: the text, then one `Attached file: <path>` line
/// per file in the order sent. A text Claude Code would trim to nothing is left
/// out, so the lines alone make the prompt; a prompt without files is its text,
/// byte for byte.
fn with_attachments<'a>(text: &'a str, files: &[StoredFile]) -> std::borrow::Cow<'a, str> {
    if files.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let lines: Vec<String> = files
        .iter()
        .map(|file| format!("Attached file: {}", file.path))
        .collect();
    let lines = lines.join("\n");
    if text.trim_matches(is_js_whitespace).is_empty() {
        std::borrow::Cow::Owned(lines)
    } else {
        std::borrow::Cow::Owned(format!("{text}\n\n{lines}"))
    }
}

/// JavaScript's `String.prototype.trim` set: Unicode `Zs` plus TAB, VT, FF,
/// U+FEFF and the line terminators LF, CR, U+2028, U+2029. Rust's
/// `char::is_whitespace` differs on U+0085 and U+FEFF, and the engine's
/// refusal is judged by this set.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{B}' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// What [`Hub::deliver`] found on the mod side of a prompt or interrupt.
pub(crate) enum ModDelivery {
    /// Exactly one live instance: the command is queued for its poll.
    Delivered,
    /// Two live instances resolve to the id: refused, never handed to either.
    Ambiguous,
    /// The one live instance's queue is at [`MAX_QUEUED_COMMANDS`]: refused
    /// 503 rather than queued past the cap (A#1).
    Busy,
    /// No live instance: the route falls back to herdr.
    NoMod,
}

/// What [`Hub::deliver_prompt`] found on the mod side of a prompt.
pub(crate) enum PromptDelivery {
    /// Exactly one live instance: the prompt is queued for its poll. `prompt`
    /// is the minted id when that instance reports outcomes, `None` when its
    /// mod predates the reports and the prompt rides without one.
    Queued { prompt: Option<String> },
    /// Exactly one live instance, and a text Claude Code always refuses:
    /// nothing queued, nothing minted.
    Refused(PromptRefusal),
    /// Two live instances resolve to the id: refused, never handed to either.
    Ambiguous,
    /// The one live instance's command queue is at [`MAX_QUEUED_COMMANDS`].
    Busy,
    /// The one live instance holds [`MAX_QUEUED_COMMANDS`] prompts still
    /// awaiting an outcome: a poll frees no place, only a report does.
    PromptsBusy,
    /// A prompt with files, and the one live instance's mod does not declare
    /// [`Cap::PromptFiles`] or report outcomes: nothing queued.
    FilesUnsupported,
    /// No live instance: the route falls back to herdr, text untouched, for a
    /// prompt without files.
    NoMod,
}

/// What a queued prompt may spend against [`MAX_QUEUED_COMMANDS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptRoom {
    /// A prompt a client sent: both caps are hard.
    Capped,
    /// The follow-up of a stop the mod confirmed. The stop was admitted only
    /// below the cap and its own command left the queue when the mod took it,
    /// so the follow-up takes that slot back instead of being dropped. At most
    /// one rides per stop route in flight, so the queue overshoots by no more
    /// than the stops held open.
    StopFollowUp,
}

/// The live, non-ending instances holding one session id, as the command
/// routes count them.
enum Holders {
    One(u32),
    Many,
    None,
}

/// The instance among `live` that holds a run started in `session` by the
/// claude process `pid` (`0` where unknown, and for a subagent, whose session
/// is its process's own). A `/clear` moves a process to another session id, so
/// the process wins over another one now on the id it left; two instances on
/// the id are refused, as every command route refuses them.
fn run_owner<'a>(
    live: impl Iterator<Item = (u32, &'a str)> + Clone,
    session: Option<&str>,
    pid: u32,
) -> Holders {
    let still_there = pid != 0 && live.clone().any(|(held, _)| held == pid);
    let mut on_session = live
        .filter(|(_, held)| session == Some(*held))
        .map(|(held, _)| held);
    match (on_session.next(), on_session.next()) {
        (Some(_), Some(_)) => Holders::Many,
        (Some(one), None) if !still_there => Holders::One(one),
        _ if still_there => Holders::One(pid),
        _ => Holders::None,
    }
}

/// What the agents listing reads off the hub, taken under one lock hold.
#[derive(Default)]
pub(crate) struct RunHosts {
    hosts: Vec<RunHost>,
    /// [`Inner::aborted_agents`].
    aborted: HashSet<(String, String)>,
}

/// One live, non-ending instance as [`RunHosts`] holds it.
struct RunHost {
    pid: u32,
    session: String,
    /// Whether its mod declares [`Cap::AgentStop`].
    stops: bool,
    /// The subagents it holds an open turn of.
    open: HashSet<String>,
}

impl RunHosts {
    /// Whether a live instance on `session` holds an open turn of `agent`.
    pub(crate) fn holds_turn(&self, session: &str, agent: &str) -> bool {
        self.hosts
            .iter()
            .any(|host| host.session == session && host.open.contains(agent))
    }

    /// Whether a mod reported the last turn of `session`'s `agent` aborted.
    pub(crate) fn turn_aborted(&self, session: &str, agent: &str) -> bool {
        self.aborted
            .contains(&(session.to_owned(), agent.to_owned()))
    }

    /// Whether a stop of a run started in `session` by process `pid` would
    /// reach a mod that takes one.
    pub(crate) fn can_stop(&self, session: Option<&str>, pid: u32) -> bool {
        let live = self
            .hosts
            .iter()
            .map(|host| (host.pid, host.session.as_str()));
        match run_owner(live, session, pid) {
            Holders::One(owner) => self
                .hosts
                .iter()
                .any(|host| host.pid == owner && host.stops),
            Holders::Many | Holders::None => false,
        }
    }
}

/// What [`Hub::stop_run`] answers a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopOutcome {
    /// The mod stopped the run; a subagent's follow-up prompt is queued.
    Stopped,
    /// The run ended before the mod could stop it.
    NotRunning,
    /// Two live instances are on the run's session.
    Ambiguous,
    /// No live instance owns the run, or its mod declares no
    /// [`Cap::AgentStop`].
    NotStoppable,
    /// The instance's command queue is at [`MAX_QUEUED_COMMANDS`]: nothing is
    /// queued.
    Busy,
    /// No poll took the stop in time: it was taken back and can stop nothing.
    Withdrawn,
    /// A poll took the stop and no receipt came in time: the run may stop yet.
    Unconfirmed,
}

/// What [`Hub::answer`] found on the mod side of an ask answer.
pub(crate) enum AskOutcome {
    /// The ask was open and the instance's current load declares no
    /// [`Cap::AnswerReceipts`]: the answer is queued and the ask closes, with
    /// no word on whether the mod applies it.
    Queued,
    /// The ask was open, and the mod reported it applied the answer: the ask
    /// closed.
    Applied,
    /// No poll or wait took the answer within the receipt wait: it was taken
    /// back, never to apply, and the ask is open again for a resend, announced
    /// with the fields its first `opened` frame carried.
    Withdrawn,
    /// A poll or wait took the answer and no receipt came within the receipt
    /// wait: it may still apply, and the ask closes if it does.
    Unconfirmed,
    /// Two live instances resolve to the id.
    Ambiguous,
    /// The ask is open but the instance's queue is at [`MAX_QUEUED_COMMANDS`]:
    /// refused 503, the ask stays open for a retry (A#1).
    Busy,
    /// A `decision` sent to a question ask, or `answers` sent to any other
    /// ask: refused, nothing queued, the ask stays open.
    WrongForm,
    /// An answer or note key is not byte-equal to one of the open ask's
    /// question texts: refused, nothing queued, the ask stays open.
    UnknownQuestion,
    /// An answer is empty: refused, nothing queued, the ask stays open.
    EmptyAnswer,
    /// The answer carries a note and the instance's mod declared no
    /// [`Cap::Notes`], so it would drop the note: refused, nothing queued, the
    /// ask stays open.
    NotesUnsupported,
    /// The ask was answered (or closed at the desk) already, or closed while
    /// its answer waited on the receipt: at the desk, by an interrupt, by the
    /// session's end, or with the mod holding nothing for it.
    AskClosed,
    /// The instance never held that ask id.
    AskNotFound,
    /// No live instance for the id.
    NoSession,
}

/// The commands one poll drained, kept so `serve` can put them back when the
/// answer write fails (A#1). `generation` names the instance they came from: a
/// closed or replaced instance drops them rather than leaking them into its
/// successor's queue, and `inflight` stays counted on the live instance until
/// the write settles.
struct Drained {
    peer_pid: u32,
    generation: u64,
    commands: Vec<Value>,
}

/// A poll answer's `files` listing as recorded to a load, kept so `serve` can
/// clear it when writing the answer fails and the mod never received the list.
struct Listing {
    peer_pid: u32,
    generation: u64,
    listed: Listed,
}

/// What a woken parked poll does next: answer the mod or park again.
enum ParkStep {
    Answer(PollAnswer),
    Wait,
}

/// One poll's full answer: the wire pair every caller reads, plus the drained
/// commands and the list's listing only `serve` uses when the write fails.
struct PollAnswer {
    status: u16,
    body: Value,
    drained: Option<Drained>,
    listing: Option<Listing>,
}

impl PollAnswer {
    /// An answer that drained nothing, so there is nothing to requeue.
    fn empty(status: u16, body: Value, listing: Option<Listing>) -> Self {
        Self {
            status,
            body,
            drained: None,
            listing,
        }
    }

    /// A 200 carrying `commands` and `files`, and the drained token when
    /// `commands` is non-empty.
    fn commands(
        peer_pid: u32,
        generation: u64,
        remote: bool,
        commands: Vec<Value>,
        files: Option<Vec<String>>,
        listing: Option<Listing>,
    ) -> Self {
        let body = poll_body(remote, &commands, files);
        let drained = (!commands.is_empty()).then(|| Drained {
            peer_pid,
            generation,
            commands,
        });
        Self {
            status: 200,
            body,
            drained,
            listing,
        }
    }
}

/// A fresh nonce for this hub's prompt and stop ids. Randomness here buys
/// uniqueness across daemon runs, not secrecy: an id only has to never collide
/// with one an earlier run already handed a mod.
fn mint_id_nonce() -> u64 {
    let mut bytes = [0u8; 8];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u64::from_le_bytes(bytes),
        // Uniqueness is all an id needs, so a hashed fallback still separates runs.
        Err(_) => RandomState::new().build_hasher().finish(),
    }
}

impl Hub {
    pub(crate) fn new(listening: bool, resolver: PeerResolver) -> Arc<Self> {
        Self::build(listening, resolver, RECEIPT_WAIT)
    }

    /// A hub whose asks and stop routes wait `receipt_wait` on a receipt
    /// instead of [`RECEIPT_WAIT`], so a test drives the deadline in
    /// milliseconds.
    #[cfg(test)]
    pub(crate) fn with_receipt_wait(
        listening: bool,
        resolver: PeerResolver,
        receipt_wait: Duration,
    ) -> Arc<Self> {
        Self::build(listening, resolver, receipt_wait)
    }

    fn build(listening: bool, resolver: PeerResolver, receipt_wait: Duration) -> Arc<Self> {
        Arc::new(Self {
            listening,
            resolver,
            id_nonce: mint_id_nonce(),
            inner: Mutex::new(Inner::default()),
            changed: Condvar::new(),
            subs: Mutex::new(Subscribers::default()),
            push: Mutex::new(None),
            receipt_wait,
            #[cfg(test)]
            clock_offset: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            before_park: Mutex::new(None),
        })
    }

    /// The hub's clock. Test builds move it with [`advance_clock`]; production
    /// runs on the real monotonic clock.
    fn now(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now() + Duration::from_nanos(self.clock_offset.load(Ordering::Relaxed))
        }
        #[cfg(not(test))]
        {
            Instant::now()
        }
    }

    /// Move the hub's virtual clock forward, so a test drives the silence close
    /// ([`SILENCE_LIMIT`]) and the end of [`CONTROL_GRACE`] without sleeping.
    /// The move happens under the hub lock and wakes every parked wait, as a
    /// real clock reaching a parked wait's grace end would.
    #[cfg(test)]
    pub(crate) fn advance_clock(&self, delta: Duration) {
        let _inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.clock_offset.fetch_add(
            u64::try_from(delta.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        self.changed.notify_all();
    }

    /// Test-only: arm a one-shot pause between a poll's first look and its
    /// park. The next poll past the first look signals `reached` and waits up
    /// to five seconds for `release`, holding that window open so a test lands
    /// a change in it deterministically.
    #[cfg(test)]
    pub(crate) fn arm_before_park(
        &self,
        reached: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        *self
            .before_park
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((reached, release));
    }

    /// The seam's pause, called with no hub lock held between a poll's first
    /// look and its park. One arm runs once.
    #[cfg(test)]
    fn pause_before_park(&self) {
        let armed = self
            .before_park
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((reached, release)) = armed {
            let _ = reached.send(());
            let _ = release.recv_timeout(Duration::from_secs(5));
        }
    }

    /// Test-only: wait until a poll has parked on `pid`'s instance — its poll
    /// epoch reached `min_epoch` — signalled through `changed`, so a test
    /// orders two threads by a flag rather than a sleep (B#4). Returns `false`
    /// when the timeout elapses first. Sound because a poll holds the hub mutex
    /// from its epoch bump through `Condvar::wait_timeout`, so the epoch is
    /// visible here exactly once the poll is parked.
    #[cfg(test)]
    pub(crate) fn wait_until_parked(&self, pid: u32, min_epoch: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        while guard
            .instances
            .get(&pid)
            .is_none_or(|live| live.poll_epoch < min_epoch)
        {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (g, _) = self
                .changed
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            guard = g;
        }
        true
    }

    /// Test-only: wait until a wait has parked on `pid`'s instance for `ask` —
    /// its `parked_waits` entry exists — signalled through `changed`, so a test
    /// orders a broadcast against a parked wait rather than a sleep. Returns
    /// `false` when the timeout elapses first. Sound because a wait holds the
    /// hub mutex from its `parked_waits` insertion through
    /// `Condvar::wait_timeout`, so the entry is visible here exactly once the
    /// wait is parked.
    #[cfg(test)]
    pub(crate) fn wait_until_wait_parked(&self, pid: u32, ask: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        while guard
            .instances
            .get(&pid)
            .is_none_or(|live| !live.parked_waits.contains_key(ask))
        {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (g, _) = self
                .changed
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            guard = g;
        }
        true
    }

    /// Test-only: how many routes wait on a stop of `pid`'s instance, each
    /// holding its stop's cell from the queueing to its answer.
    #[cfg(test)]
    pub(crate) fn stops_waiting(&self, pid: u32) -> usize {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.instances.get(&pid).map_or(0, |live| {
            live.stops
                .iter()
                .map(|awaited| Arc::strong_count(&awaited.state) - 1)
                .sum()
        })
    }

    /// Open a bounded frame subscription for a stream authenticated as `tier`;
    /// only a [`Tier::Control`] one counts toward [`Hub::control_presence`]. A
    /// full channel is dropped on the next broadcast, ending the client's stream
    /// (SB-10).
    ///
    /// [`Tier::Control`]: crate::daemon::api::devices::Tier::Control
    pub(crate) fn subscribe_as(
        self: &Arc<Self>,
        tier: Option<&crate::daemon::api::devices::Tier>,
    ) -> Subscription {
        let control = tier == Some(&crate::daemon::api::devices::Tier::Control);
        let (tx, rx) = sync_channel(SUBSCRIBER_BOUND);
        let id = {
            let mut subs = self.subs.lock().unwrap_or_else(|p| p.into_inner());
            let id = subs.next_id;
            subs.next_id += 1;
            subs.live.push(Subscriber { id, tx, control });
            id
        };
        Subscription {
            rx,
            hub: Arc::clone(self),
            id,
        }
    }

    /// A frame tap that never counts as a connected device.
    #[cfg(test)]
    pub(crate) fn subscribe(self: &Arc<Self>) -> Subscription {
        self.subscribe_as(None)
    }

    /// Broadcast one frame to every live subscriber, dropping any whose channel
    /// is full — never blocking the hub on a slow client (SB-10). A dropped
    /// control-tier channel counts as that stream's close, and dropping the
    /// last control subscriber wakes every parked wait, so a held ask's wait
    /// re-reads [`Hub::control_presence`] now rather than at its own bound.
    fn broadcast(&self, event: &str, data: Value) {
        let now = self.now();
        let mut subs = self.subs.lock().unwrap_or_else(|p| p.into_inner());
        if subs.retain(now, |sub| {
            sub.tx.try_send((event.to_string(), data.clone())).is_ok()
        }) {
            // Every caller holds `inner`, so the wake lands under the hub
            // lock: a wait reads presence under that lock, so it is either
            // past this close or already parked.
            self.changed.notify_all();
        }
    }

    /// Drop every live subscription now, so a test ends a stream on a frame it
    /// observed rather than on a wall-clock deadline (the stream returns `Ok`
    /// once its channel reads `Dropped`). Test-only: production subscriptions
    /// end by filling their own channel (SB-10).
    #[cfg(test)]
    pub(crate) fn drop_subscriptions(&self) {
        let now = self.now();
        let last_control_gone = self
            .subs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(now, |_| false);
        if last_control_gone {
            // As `unsubscribe`: the wake lands under the hub lock a wait reads
            // presence under, so it is either past this close or already
            // parked.
            let _inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.changed.notify_all();
        }
    }

    /// A subscription's drop: its subscriber leaves (unless a broadcast already
    /// dropped it, which stamped the close then), and a control-tier one that
    /// leaves no control-tier subscriber behind wakes every parked wait, so a
    /// held ask's wait re-reads [`Hub::control_presence`] now rather than at
    /// its own bound.
    fn unsubscribe(&self, id: u64) {
        let now = self.now();
        let last_control_gone = {
            let mut subs = self.subs.lock().unwrap_or_else(|p| p.into_inner());
            subs.retain(now, |sub| sub.id != id)
        };
        if last_control_gone {
            // The wake is sent under the hub lock: a wait reads presence under
            // that lock, so it is either past this close or already parked.
            let _inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.changed.notify_all();
        }
    }

    /// Whether a control-tier device counts as connected: the daemon is
    /// listening and a control-tier `/events` stream is open or closed less
    /// than [`CONTROL_GRACE`] ago. An ask is held for a device answer only
    /// under it, and a held ask's wait releases it to the desk once it lapses.
    fn control_presence(&self, now: Instant) -> ControlPresence {
        if !self.listening {
            return ControlPresence::Absent;
        }
        self.subs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .control_presence(now)
    }

    /// The end frames for a closing instance: every open ask, and every ask
    /// whose awaited answer sent no close frame yet, closes `by: session_end`,
    /// every prompt still queued drops `session_end`, then the `end` status
    /// (SB-13). A stop still awaited settles with it, its command gone with the
    /// instance's queue. Every removal path that emits end frames calls this,
    /// so the one notify here wakes any wait, poll, asks or stop route parked
    /// on the instance, and every prompt the instance still holds queued gets
    /// its drop. The two
    /// first-contact arms emit nothing: a refused one puts its prompts back
    /// ([`Inner::unmint`]), an `end` one drops them through
    /// [`Hub::drop_queued`]. A silence close that is not ending takes the
    /// queued prompts out into a [`Kept`] set first, so it sends no drop.
    fn emit_instance_end(&self, grants: &mut Grants, live: &Live) {
        for awaited in &live.stops {
            awaited.settle(awaited.unreceipted(&live.commands));
        }
        let unclosed = live
            .awaited
            .iter()
            .filter(|(_, awaited)| awaited.state() != AwaitState::Applied)
            .map(|(ask, _)| ask);
        for ask in live.open_asks.iter().map(|(ask, _)| ask).chain(unclosed) {
            self.broadcast(
                "session.ask",
                json!({"session": live.session_id, "ask": ask, "state": "closed", "by": "session_end"}),
            );
        }
        self.drop_queued(grants, &live.session_id, &live.prompts);
        self.broadcast(
            "session.status",
            json!({"session": live.session_id, "state": "end"}),
        );
        self.changed.notify_all();
    }

    /// One `dropped` `session_end` frame for each of `prompts` still queued:
    /// nothing can run it any more, and its files leave the conversation's
    /// grants unless another queued prompt still carries them or a poll
    /// already handed it to the mod, which then counts as possibly read.
    fn drop_queued(&self, grants: &mut Grants, session: &str, prompts: &[MintedPrompt]) {
        let mut changed = false;
        for minted in prompts {
            if minted.state == PromptState::Queued {
                self.broadcast(
                    "session.prompt",
                    PromptState::Dropped(DropReason::SessionEnd).frame(session, &minted.id),
                );
                changed |= grants.settle_prompt_files(session, &minted.files, minted.handed);
            }
        }
        if changed {
            self.changed.notify_all();
        }
    }

    /// The snapshot a (re)connecting stream opens with: one entry per live mod
    /// instance (two entries share a session id when two instances hold it),
    /// every open ask and every kept prompt (a silence close's [`Kept`] set
    /// included, listed `queued` under its session id, which may have no
    /// session entry),
    /// sessions sorted by id then the instance's peer pid, asks and prompts in
    /// that same instance order, each instance's asks in open order and its
    /// prompts in mint order. An entry's `caps` are the instance's own, none
    /// once its `end` owns the final read: an ending instance takes no more
    /// answers. Its `turn` is the open main turn's id (`null` with none) and
    /// its `agents` each subagent with an open turn, `{agent_id, turn}` in
    /// first-start order, both read from the instance's own state, so a frame
    /// a stream missed never pins either; an ending instance reads `null` and
    /// `[]`, and a removed one takes both with it. The revalidation closes
    /// moved or silent instances and drops kept sets whose process is gone or
    /// moved first, with the peer resolve running off every hub lock (SB-10,
    /// SB-13).
    pub(crate) fn snapshot(&self) -> Value {
        let records: Vec<(u32, String, String)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let now = self.now();
            self.close_silent(&mut inner, now);
            let mut records = inner.kept_records();
            records.extend(
                inner
                    .instances
                    .iter()
                    .map(|(pid, live)| (*pid, live.proc_start.clone(), live.session_id.clone())),
            );
            records
        };
        let moved = self.moved_records(&records);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.close_moved(&mut inner, &moved);
        let mut sessions: Vec<(u32, &Live)> = inner
            .instances
            .iter()
            .map(|(pid, live)| (*pid, live))
            .collect();
        sessions.sort_by(|(a_pid, a), (b_pid, b)| {
            a.session_id
                .cmp(&b.session_id)
                .then_with(|| a_pid.cmp(b_pid))
        });
        let session_entries: Vec<Value> = sessions
            .iter()
            .map(|(_, live)| {
                let (caps, turn, agents): (_, _, Vec<Value>) = if live.ending {
                    (Vec::new(), None, Vec::new())
                } else {
                    (
                        Cap::names(&live.caps),
                        live.main_turn.as_deref(),
                        live.agent_turns
                            .iter()
                            .map(|(agent_id, turn)| json!({"agent_id": agent_id, "turn": turn}))
                            .collect(),
                    )
                };
                json!({
                    "session": live.session_id,
                    "cwd": live.cwd,
                    "interactive": live.interactive,
                    "caps": caps,
                    "turn": turn,
                    "agents": agents,
                })
            })
            .collect();
        let asks: Vec<Value> = sessions
            .iter()
            .flat_map(|(_, live)| {
                live.open_asks.iter().map(|(ask, info)| {
                    json!({
                        "session": live.session_id,
                        "ask": ask,
                        "tool": info.tool,
                        "input": info.input,
                        "agent_id": info.agent_id,
                        "start_line": info.start_line,
                        "held": info.held,
                    })
                })
            })
            .collect();
        let mut holders: Vec<(&str, u32, &[MintedPrompt])> = sessions
            .iter()
            .map(|(pid, live)| (live.session_id.as_str(), *pid, live.prompts.as_slice()))
            .chain(
                inner
                    .kept
                    .iter()
                    .map(|(pid, kept)| (kept.session_id.as_str(), *pid, kept.prompts.as_slice())),
            )
            .collect();
        holders.sort_by(|(a_session, a_pid, _), (b_session, b_pid, _)| {
            a_session.cmp(b_session).then_with(|| a_pid.cmp(b_pid))
        });
        let prompts: Vec<Value> = holders
            .iter()
            .flat_map(|(session, _, prompts)| {
                prompts
                    .iter()
                    .map(|minted| minted.state.frame(session, &minted.id))
            })
            .collect();
        json!({"sessions": session_entries, "asks": asks, "prompts": prompts})
    }

    /// The periodic sweep: close every instance silent past the bound now, so
    /// its end frames go out near the bound, not at the next interaction
    /// (SB-13), then re-resolve every kept set's pid off the hub lock and drop
    /// each set whose process is gone or whose pid's record moved, so a
    /// process that exits while silent has its prompts dropped within one
    /// sweep with no later contact (SB-10).
    pub(crate) fn sweep(&self) {
        let records = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.close_silent(&mut inner, self.now());
            inner.kept_records()
        };
        if records.is_empty() {
            return;
        }
        let moved = self.moved_records(&records);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.close_moved(&mut inner, &moved);
    }

    /// Wire the push sender's inbox (production, after the sender starts): an
    /// ask opening while no open ask is held for the phone announces the
    /// session's `blocked` transition through it (WP-8).
    pub(crate) fn wire_push(&self, queue: crate::push::Queue) {
        *self.push.lock().unwrap_or_else(|p| p.into_inner()) = Some(queue);
    }

    /// One event from the mod at `peer_pid`, resolved to a session and handled.
    /// The session comes from the resolver; only an `end` from a peer it no
    /// longer knows falls back to the instance the hub holds for that pid
    /// ([`Hub::held_for_end`]), then runs the same `end` path.
    pub(crate) fn event(&self, peer_pid: u32, body: &[u8]) -> (u16, Value) {
        if body.len() > BODY_LIMIT {
            logline!(
                "clauth bridge: peer {peer_pid} refused: body_len={}",
                body.len()
            );
            return (413, error_value("body_too_large"));
        }
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let resolved = (self.resolver)(peer_pid);
        let fallback = resolved.is_none();
        let Some(resolved) = resolved.or_else(|| {
            parsed
                .as_ref()
                .and_then(|value| self.held_for_end(peer_pid, value))
        }) else {
            self.log_unknown_peer(peer_pid);
            return (403, error_value("unknown_peer"));
        };
        let Some(value) = parsed else {
            return (400, error_value("bad_request"));
        };
        let Some(named) = value.get("session").and_then(Value::as_str) else {
            return (400, error_value("bad_request"));
        };
        let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
            return (400, error_value("bad_request"));
        };
        if named != resolved.session_id {
            logline!(
                "clauth bridge: peer {peer_pid} refused session '{}' (resolved '{}') body_len={}",
                sanitize_for_log(named),
                sanitize_for_log(&resolved.session_id),
                body.len()
            );
            return (403, error_value("session_mismatch"));
        }
        // Validate the kind and its fields before the sequence advances or the
        // instance is created (A#13): a refused event must not consume its seq.
        let kind = match value.get("kind").and_then(Value::as_str) {
            Some(k @ ("start" | "turn_start" | "turn_end" | "append" | "end" | "prompt")) => k,
            Some("ask_opened") if value.get("ask").and_then(Value::as_str).is_some() => {
                "ask_opened"
            }
            Some("ask_closed") if value.get("ask").and_then(Value::as_str).is_some() => {
                "ask_closed"
            }
            Some("answer_receipt") => "answer_receipt",
            Some("agent_turn") => "agent_turn",
            Some("stop_receipt") => "stop_receipt",
            _ => return (400, error_value("bad_request")),
        };
        let report = if kind == "prompt" {
            let Some(report) = prompt_report(&value) else {
                return (400, error_value("bad_request"));
            };
            Some(report)
        } else {
            None
        };
        let receipt = if kind == "answer_receipt" {
            let Some(receipt) = answer_receipt(&value) else {
                return (400, error_value("bad_request"));
            };
            Some(receipt)
        } else {
            None
        };
        let agent = if kind == "agent_turn" {
            let Some(agent) = agent_turn(&value) else {
                return (400, error_value("bad_request"));
            };
            Some(agent)
        } else {
            None
        };
        let stopped = if kind == "stop_receipt" {
            let Some(stopped) = stop_receipt(&value) else {
                return (400, error_value("bad_request"));
            };
            Some(stopped)
        } else {
            None
        };

        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = self.now();
        self.close_silent(&mut inner, now);

        // `end` goes through the same reconcile path so a moved record closes
        // the old instance before the sequence is judged (A#14); an end taken
        // under the held instance reconciles onto that same instance. The final
        // transcript tail runs between the judge and the removal, with every
        // read off the hub lock, so the rows no wake reached relay before the
        // `end` status closes the stream's view. An `end` for a pid whose
        // instance this call just minted emits nothing: no `start` was ever
        // broadcast for it.
        if kind == "end" {
            // The fallback identity was read before this lock: if the instance
            // it named was replaced since, the end stays an unknown peer rather
            // than reconciling onto the successor.
            if fallback
                && !inner.instances.get(&peer_pid).is_some_and(|live| {
                    live.session_id == resolved.session_id && live.proc_start == resolved.proc_start
                })
            {
                drop(inner);
                self.log_unknown_peer(peer_pid);
                return (403, error_value("unknown_peer"));
            }
            let generation = {
                let (live, created) = self.reconcile(&mut inner, peer_pid, &resolved, now);
                if seq <= live.seq_high {
                    // A refused event must not leave the instance it just minted
                    // (A#13): a fresh instance still holds its registration tail
                    // slot, so leaving it would wedge every later tail.
                    if created {
                        inner.unmint(peer_pid);
                    }
                    return (409, error_value("stale_sequence"));
                }
                // A first-contact end mints the instance this call owns: nothing
                // to relay, and the fresh instance still holds its registration
                // tail slot, so remove it (A#13). Its only frames are the drops
                // of the prompts a silence close kept for this session, which
                // the mod's end emptied from its own queue.
                if created {
                    if let Some(fresh) = inner.instances.remove(&peer_pid) {
                        self.drop_queued(&mut inner.grants, &fresh.session_id, &fresh.prompts);
                    }
                    return (200, json!({ "ok": true }));
                }
                // A duplicate end while the first one still runs its final
                // tail: the first end owns the removal and the end frames.
                if live.ending {
                    return (200, json!({ "ok": true }));
                }
                live.ending = true;
                // Wake an asks route waiting on this instance: the end answers
                // it now, however long the final tail's removal waits.
                self.changed.notify_all();
                live.generation
            };
            drop(inner);

            // The final tail: relay the main transcript and each subagent file
            // the instance already holds a tail for, once more. The instance
            // stays live through the reads and is removed only once they
            // settle and no re-run is left, so every record of these reads
            // lands before the end frame.
            let mut queue = VecDeque::new();
            {
                let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let Some(guard) = self.end_wait_tail_slot(guard, peer_pid, generation) else {
                    return (200, json!({ "ok": true }));
                };
                let live = guard
                    .instances
                    .get(&peer_pid)
                    .unwrap_or_else(|| unreachable!("the slot wait saw the instance"));
                queue.push_back(None);
                queue.extend(live.subagent_files.keys().cloned().map(Some));
            }
            loop {
                self.drain_tail_queue(peer_pid, named, &mut queue);
                let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let Some(mut guard) = self.end_wait_tail_slot(guard, peer_pid, generation) else {
                    return (200, json!({ "ok": true }));
                };
                let live = guard
                    .instances
                    .get(&peer_pid)
                    .unwrap_or_else(|| unreachable!("the slot wait saw the instance"));
                if live.rewake.is_empty() {
                    let live = guard
                        .instances
                        .remove(&peer_pid)
                        .unwrap_or_else(|| unreachable!("the slot wait saw the instance"));
                    self.emit_instance_end(&mut guard.grants, &live);
                    return (200, json!({ "ok": true }));
                }
                queue = guard
                    .instances
                    .get_mut(&peer_pid)
                    .unwrap_or_else(|| unreachable!("the slot wait saw the instance"))
                    .rewake
                    .drain()
                    .collect();
            }
        }

        let (live, created) = self.reconcile(&mut inner, peer_pid, &resolved, now);
        // An `ask_opened` for an ask whose answer still waits on a receipt is a
        // re-post no live mod sends (it mints a fresh id per question): refused
        // before the sequence advances, so it neither lists the ask open beside
        // its awaited answer nor drops the payload a withdraw needs.
        if kind == "ask_opened"
            && let Some(ask) = value.get("ask").and_then(Value::as_str)
            && live.awaited.contains_key(ask)
        {
            return (409, error_value("ask_awaited"));
        }
        let generation = live.generation;
        if seq <= live.seq_high {
            // The same A#13 rule as the `end` path: a refused first contact
            // must not leave its freshly minted instance holding the tail slot.
            if created {
                inner.unmint(peer_pid);
            }
            return (409, error_value("stale_sequence"));
        }
        live.seq_high = seq;

        let mut opened_wait = false;
        let mut append_agent: Option<Option<String>> = None;
        let mut settled_run: Option<AwaitedRun> = None;
        let mut settled_prompt: Option<(String, Vec<String>, bool)> = None;
        let (status, body) = match kind {
            "start" => {
                // A start of an older load than the current one changes nothing.
                if live
                    .loads
                    .admit_start(value.get("load").and_then(Value::as_u64))
                {
                    // Wake a parked poll of the load this start replaced: it
                    // answers empty, never draining what the new load owns.
                    self.changed.notify_all();
                    live.cwd = value.get("cwd").cloned().unwrap_or(Value::Null);
                    live.interactive = value.get("interactive").cloned().unwrap_or(Value::Null);
                    live.prompt_reports =
                        value.get("prompt_reports").and_then(Value::as_bool) == Some(true);
                    live.caps = Cap::set_of(
                        value
                            .get("caps")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    );
                    self.broadcast(
                        "session.status",
                        json!({
                            "session": named,
                            "state": "start",
                            "cwd": live.cwd,
                            "interactive": live.interactive,
                            "caps": Cap::names(&live.caps),
                        }),
                    );
                }
                (200, json!({ "ok": true }))
            }
            "turn_start" | "turn_end" => {
                let turn = value.get("turn").cloned().unwrap_or(Value::Null);
                live.main_turn = match kind {
                    "turn_start" => turn.as_str().map(str::to_owned),
                    _ => None,
                };
                self.broadcast(
                    "session.status",
                    json!({"session": named, "state": kind, "turn": turn}),
                );
                (200, json!({ "ok": true }))
            }
            "append" => {
                append_agent = Some(
                    value
                        .get("agent_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                );
                (200, json!({ "ok": true }))
            }
            "ask_opened" => {
                let ask = value.get("ask").and_then(Value::as_str).unwrap_or_default();
                // The flag rides the response for the mod's hold decision
                // (SB-9, MB-1).
                let hold = self.control_presence(now).holds();
                let tool = value.get("tool").cloned().unwrap_or(Value::Null);
                let input = value.get("input").cloned().unwrap_or(Value::Null);
                let agent_id = value.get("agent_id").cloned().unwrap_or(Value::Null);
                let start_line = posted_start_line(&value);
                // A new question announces its `blocked` push unless one already
                // went out (or is reserved) beside an ask held for the phone:
                // the decision and the reservation share this lock hold, so a
                // second ask beside a held one pushes nothing. With no device
                // counted as connected (`hold` false), a held ask whose wait has
                // not yet released it holds nothing for the phone either. An
                // unheld or released ask stays open until its tool call settles,
                // long after the desk answered it, so the reservation alone would
                // swallow the next question's push (WP-8). A re-post of an open
                // ask is no new question. `note_ask_opened` rolls the reservation
                // back when no push queue is wired, so a wait opened before the
                // queue still announces once one is.
                let reposted = live.open_asks.iter().any(|(id, _)| id == ask);
                let announce = !reposted
                    && (!live.announced
                        || !hold
                        || !live.open_asks.iter().any(|(_, info)| info.held));
                if announce {
                    live.announced = true;
                }
                live.closed_asks.remove(ask);
                let held = match live.open_asks.iter_mut().find(|(id, _)| id == ask) {
                    Some((_, info)) => {
                        info.tool = tool.clone();
                        info.input = input.clone();
                        info.agent_id = agent_id.clone();
                        info.start_line = start_line;
                        info.held |= hold;
                        info.held
                    }
                    None => {
                        live.open_asks.push((
                            ask.to_string(),
                            OpenAsk {
                                tool: tool.clone(),
                                input: input.clone(),
                                agent_id: agent_id.clone(),
                                start_line,
                                held: hold,
                            },
                        ));
                        hold
                    }
                };
                self.broadcast(
                    "session.ask",
                    json!({"session": named, "ask": ask, "state": "opened", "tool": tool, "input": input, "agent_id": agent_id, "start_line": start_line, "held": held}),
                );
                opened_wait = announce;
                (200, json!({ "ok": true, "remote": held, "hold": held }))
            }
            "ask_closed" => {
                let ask = value.get("ask").and_then(Value::as_str).unwrap_or_default();
                // Only the mod's own closers pass through: an ask its interrupt
                // aborted posts `interrupt`; anything else it sends — `desk`, a
                // daemon-owned stamp like `device` or `session_end`, any other
                // string, or none — reads as the desk.
                let by = match value.get("by").and_then(Value::as_str) {
                    Some("interrupt") => "interrupt",
                    _ => "desk",
                };
                if !live.closed_asks.contains_key(ask) {
                    live.open_asks.retain(|(id, _)| id != ask);
                    live.closed_asks.insert(ask.to_string(), Value::Null);
                    // Wake a wait parked on this ask (and the poll, which finds
                    // nothing to drain): a desk close queues no command, so this
                    // notify is the close's only wake.
                    self.changed.notify_all();
                    self.broadcast(
                        "session.ask",
                        json!({"session": named, "ask": ask, "state": "closed", "by": by}),
                    );
                } else {
                    // The mod's hold was already lost (a `503 busy`, `remote:false`
                    // or a rejected fetch), so its late `ask_closed` is the ask's
                    // last consumer: drop the kept payload, keep the id.
                    live.closed_asks.insert(ask.to_string(), Value::Null);
                    // An answer awaiting its receipt sent no close frame: this
                    // close is the ask's, and it answers a route still waiting.
                    if live
                        .awaited
                        .get(ask)
                        .is_some_and(|awaited| awaited.state() != AwaitState::Applied)
                    {
                        live.awaited.remove(ask);
                        self.changed.notify_all();
                        self.broadcast(
                            "session.ask",
                            json!({"session": named, "ask": ask, "state": "closed", "by": by}),
                        );
                    }
                }
                (200, json!({ "ok": true }))
            }
            "answer_receipt" => {
                if let Some((ask, receipt)) = receipt {
                    self.settle_receipt(live, named, ask, receipt);
                }
                (200, json!({ "ok": true }))
            }
            "agent_turn" => {
                if let Some(AgentTurn {
                    agent_id,
                    edge,
                    turn,
                    ..
                }) = agent
                {
                    match edge {
                        TurnEdge::Start => {
                            // A start past the bound lists nothing; its frame
                            // still relays, as the engine raised it.
                            if let Some((_, open)) =
                                live.agent_turns.iter_mut().find(|(id, _)| id == agent_id)
                            {
                                turn.clone_into(open);
                            } else if live.agent_turns.len() < MAX_OPEN_AGENT_TURNS {
                                live.agent_turns
                                    .push((agent_id.to_owned(), turn.to_owned()));
                            }
                        }
                        // An end whose start this instance never saw (a
                        // reconnect, a reload) finds nothing listed and still
                        // relays its frame.
                        TurnEdge::End => live.agent_turns.retain(|(id, _)| id != agent_id),
                    }
                    self.broadcast(
                        "session.agent",
                        json!({"session": named, "agent_id": agent_id, "state": edge.name(), "turn": turn}),
                    );
                }
                (200, json!({ "ok": true }))
            }
            "prompt" => {
                if let Some((prompt, state)) = report {
                    let landed = matches!(
                        state,
                        PromptState::Delivered(_) | PromptState::Dropped(DropReason::Unknown)
                    );
                    let frame = state.frame(named, prompt);
                    if let Some(files) = live.settle_prompt(prompt, state) {
                        settled_prompt = Some((live.session_id.clone(), files, landed));
                        self.broadcast("session.prompt", frame);
                    }
                }
                (200, json!({ "ok": true }))
            }
            "stop_receipt" => {
                if let Some((stop, receipt)) = stopped {
                    let run = live.settle_stop(stop, receipt);
                    self.changed.notify_all();
                    if receipt == StopReceipt::Taken {
                        settled_run = run;
                    }
                }
                (200, json!({ "ok": true }))
            }
            _ => unreachable!("the kind was validated above"),
        };
        if let Some((session, files, landed)) = settled_prompt
            && inner.grants.settle_prompt_files(&session, &files, landed)
        {
            self.changed.notify_all();
        }
        if let Some(turn) = &agent {
            inner.note_agent_turn(self.now(), named, turn.agent_id, turn.aborted);
        }
        if let Some(AwaitedRun::Subagent { agent, follow_up }) = settled_run {
            self.follow_up_stop(&mut inner, peer_pid, named, &agent, &follow_up);
        }
        drop(inner);

        // The locate, the transcript tail and the ask-open push all run with no
        // hub lock held: a store walk, a file read or a herdr probe must never
        // stall the hub (SB-10, SB-11, WP-8).
        if created {
            self.locate_at_registration(peer_pid, named, generation);
        }
        if let Some(agent_id) = append_agent {
            self.relay_append(peer_pid, named, agent_id.as_deref());
        }
        if opened_wait {
            self.note_ask_opened(peer_pid, generation);
        }
        (status, body)
    }

    /// What a subagent the mod just reported stopped leaves behind: its turn is
    /// over and was aborted, whatever order its own `end` comes in, and its
    /// session is told once, by a prompt queued under the receipt's own lock
    /// hold.
    fn follow_up_stop(
        &self,
        inner: &mut Inner,
        pid: u32,
        session: &str,
        agent: &str,
        follow_up: &str,
    ) {
        if let Some(live) = inner.instances.get_mut(&pid) {
            live.agent_turns.retain(|(held, _)| held != agent);
        }
        inner.note_agent_turn(self.now(), session, agent, true);
        if !matches!(
            self.queue_prompt(inner, pid, follow_up, &[], PromptRoom::StopFollowUp),
            PromptDelivery::Queued { .. }
        ) {
            logline!(
                "clauth bridge: session '{}' took no follow-up prompt for a stopped subagent",
                sanitize_for_log(session)
            );
        }
    }

    /// Whether a live mod instance holds `session` (WP-8): the follower skips
    /// its blocked push for a session the mod owns. A scan of the instance map
    /// under `inner` only — no IO, probe or store walk. The silence close runs
    /// first under the same lock (it does no IO), so an instance silent past
    /// the bound stops suppressing the follower's push here instead of up to
    /// [`SWEEP_INTERVAL`] later.
    pub(crate) fn has_live_instance(&self, session: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.close_silent(&mut inner, self.now());
        inner
            .instances
            .values()
            .any(|live| live.session_id == session)
    }

    /// The ask-open half of the `blocked` push (WP-8): the mod is the only push
    /// source for its session, so a question opening with no open ask held for
    /// the phone announces through the wired inbox, with no pane probe. The
    /// account resolve runs off every hub lock — it reads the registry, which
    /// must never stall the hub (SB-10). The push latch is the instance's
    /// `announced`, reserved in the `ask_opened` arm under the same lock hold that
    /// decided to push: this sends through the wired inbox, or rolls the
    /// reservation back when none is wired, so a wait opened before the queue
    /// still announces once one is.
    fn note_ask_opened(&self, peer_pid: u32, generation: u64) {
        let queue = self.push.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(queue) = queue else {
            // No push queue wired: roll the reservation back, unless a
            // replacement instance owns its own latch (WP-8).
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(live) = inner.instances.get_mut(&peer_pid)
                && live.generation == generation
            {
                live.announced = false;
            }
            return;
        };
        queue.send(crate::push::Trigger::SessionBlocked {
            account: self.session_account(peer_pid),
        });
    }

    /// The account the session's joined `live_sessions` row spends (pid
    /// membership, the same join [`session_config_dir_for`] makes), else the
    /// globally active profile.
    fn session_account(&self, peer_pid: u32) -> Option<String> {
        match session_row_for(peer_pid) {
            Some(row) => Some(
                row.current_member
                    .unwrap_or_else(|| row.start_profile.clone()),
            ),
            None => crate::profile::active_profile_name().map(|name| name.to_string()),
        }
    }

    /// Locate the main transcript at registration and snapshot the subagent
    /// files that exist now, with no hub lock held (the locate is a store
    /// walk). `generation` names the instance this registration belongs to: a
    /// `/clear` or recycled pid landing during the locate never inherits the
    /// stale tail. Registration owns the tail slot ([`Live::new`] starts
    /// `tailing`), so a wake racing this locate queues a re-run instead of
    /// locating at offset 0 and replaying history; ending the slot here runs
    /// those re-runs once (SB-11).
    fn locate_at_registration(&self, peer_pid: u32, session: &str, generation: u64) {
        self.finish_registration(
            peer_pid,
            session,
            generation,
            self.registration_tail(session),
        );
    }

    /// The registration locate's read half: walk the stores for the session's
    /// main transcript, read its length now, and open the tail at the last
    /// newline, with the subagent snapshot. Rows written after this returns
    /// relay once the slot ends. `None` when the locate misses or the file
    /// vanished before it could be opened.
    fn registration_tail(&self, session: &str) -> Option<(FileTail, HashMap<String, u64>)> {
        let walked = crate::sessions::locate(session)?;
        // Rows written between the instance's creation and this length read are
        // history-only, by design: they reach clients through the history route
        // (`GET /api/v1/sessions/{id}`), never the live relay (SB-11).
        let len = std::fs::metadata(&walked.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let offset = back_to_newline(&walked.path, len);
        let snapshot = snapshot_subagents(&walked.path, session);
        let main = FileTail::new(walked.path, offset)?;
        Some((main, snapshot))
    }

    /// The registration locate's write half: hold the tail slot to the end,
    /// write the located tail back, and run the re-runs queued while the slot
    /// was held (SB-11).
    fn finish_registration(
        &self,
        peer_pid: u32,
        session: &str,
        generation: u64,
        located: Option<(FileTail, HashMap<String, u64>)>,
    ) {
        let Some((main, snapshot)) = located else {
            // The locate missed or the file vanished between the locate and the
            // read: skip the tail; a later wake locates it again (SB-11).
            let rewakes = self.finish_tail(peer_pid, generation);
            self.run_rewakes(peer_pid, session, rewakes);
            return;
        };
        let rewakes = self.write_back_tail(peer_pid, generation, Vec::new(), move |live| {
            live.main_file = Some(main);
            live.subagent_snapshot = snapshot;
        });
        self.run_rewakes(peer_pid, session, rewakes);
    }

    /// Relay the transcript rows an append wake points at. Every file read (the
    /// main locate, the subagents listing, the tail) runs with no hub lock
    /// held; the locks are taken only to copy the tail state out and write it
    /// back (SB-10, SB-11).
    fn relay_append(&self, peer_pid: u32, session: &str, agent_id: Option<&str>) {
        let mut queue: VecDeque<Option<String>> = VecDeque::new();
        queue.push_back(agent_id.map(str::to_owned));
        self.drain_tail_queue(peer_pid, session, &mut queue);
    }

    /// Run one tail for each key in `queue`, extending it with the re-runs each
    /// tail drains, until no re-run is pending: a wake for any file during any
    /// tail relays through its own file, never a different one (SB-11).
    fn drain_tail_queue(&self, peer_pid: u32, session: &str, queue: &mut VecDeque<Option<String>>) {
        while let Some(key) = queue.pop_front() {
            let more = match key {
                None => self.relay_main(peer_pid, session),
                Some(agent_id) => self.relay_subagent(peer_pid, session, &agent_id),
            };
            queue.extend(more);
        }
    }

    /// Run the re-runs a tail (or a registration locate) drained, one pass per
    /// file key, until none is pending (SB-11).
    fn run_rewakes(&self, peer_pid: u32, session: &str, rewakes: HashSet<Option<String>>) {
        let mut queue: VecDeque<Option<String>> = rewakes.into_iter().collect();
        self.drain_tail_queue(peer_pid, session, &mut queue);
    }

    /// One main-file tail pass: hold the tail slot, read the file, write the
    /// tail back, and return the file re-runs queued while it ran (SB-11).
    fn relay_main(&self, peer_pid: u32, session: &str) -> HashSet<Option<String>> {
        let (generation, main) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(live) = inner.instances.get_mut(&peer_pid) else {
                return HashSet::new();
            };
            if live.tailing {
                live.rewake.insert(None);
                return HashSet::new();
            }
            live.tailing = true;
            (live.generation, live.main_file.clone())
        };

        let mut tail = match main {
            Some(tail) => tail,
            None => {
                // The registration locate missed; the file appeared after, so
                // it starts at 0 (SB-11). The store walk runs with no lock.
                match crate::sessions::locate(session).and_then(|w| FileTail::new(w.path, 0)) {
                    Some(tail) => tail,
                    None => return self.finish_tail(peer_pid, generation),
                }
            }
        };

        let lines = tail_file(&mut tail);
        let frames: Vec<Value> = lines
            .into_iter()
            .filter_map(|(offset, line)| record_payload(session, None, offset, line))
            .collect();
        self.write_back_tail(peer_pid, generation, frames, move |live| {
            live.main_file = Some(tail);
        })
    }

    /// One subagent-file tail pass: hold the tail slot, list the subagent file,
    /// read it, write it back, and return the file re-runs queued while it ran
    /// (SB-11).
    fn relay_subagent(
        &self,
        peer_pid: u32,
        session: &str,
        agent_id: &str,
    ) -> HashSet<Option<String>> {
        let (generation, main, snapshot, sub) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(live) = inner.instances.get_mut(&peer_pid) else {
                return HashSet::new();
            };
            if live.tailing {
                live.rewake.insert(Some(agent_id.to_string()));
                return HashSet::new();
            }
            live.tailing = true;
            (
                live.generation,
                live.main_file.clone(),
                live.subagent_snapshot.clone(),
                live.subagent_files.get(agent_id).cloned(),
            )
        };

        let main = match main {
            Some(main) => main,
            None => match crate::sessions::locate(session).and_then(|w| FileTail::new(w.path, 0)) {
                Some(main) => main,
                None => return self.finish_tail(peer_pid, generation),
            },
        };
        let dir = subagents_dir(&main.path, session);
        let tail = match sub {
            Some(tail) => Some(tail),
            None => {
                let stem = format!("agent-{agent_id}");
                listed_subagent(&dir, &stem).and_then(|path| {
                    // A file snapshotted at registration starts at its snapshot
                    // length; one created after starts at 0 (SB-11).
                    let offset = snapshot
                        .get(agent_id)
                        .map_or(0, |len| back_to_newline(&path, *len));
                    FileTail::new(path, offset)
                })
            }
        };
        let Some(mut tail) = tail else {
            // Persist a newly located main file so later wakes skip the walk,
            // then end the slot (SB-11).
            return self.write_back_tail(peer_pid, generation, Vec::new(), move |live| {
                if live.main_file.is_none() {
                    live.main_file = Some(main);
                }
            });
        };
        let lines = tail_file(&mut tail);
        let frames: Vec<Value> = lines
            .into_iter()
            .filter_map(|(offset, line)| record_payload(session, Some(agent_id), offset, line))
            .collect();
        self.write_back_tail(peer_pid, generation, frames, move |live| {
            if live.main_file.is_none() {
                live.main_file = Some(main);
            }
            live.subagent_files.insert(agent_id.to_string(), tail);
        })
    }

    /// End a tail slot without a write-back or broadcast: clear `tailing` only
    /// while the instance at `peer_pid` still has `generation`, returning the
    /// file re-runs queued while the tail ran. An ending instance keeps them
    /// in `rewake` for its end's final tail to drain (SB-11).
    fn finish_tail(&self, peer_pid: u32, generation: u64) -> HashSet<Option<String>> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match inner.instances.get_mut(&peer_pid) {
            Some(live) if live.generation == generation => {
                live.tailing = false;
                // The slot just freed: wake the end path's wait, which only
                // removes the instance once no tail is running and no re-run
                // is pending.
                self.changed.notify_all();
                if live.ending {
                    HashSet::new()
                } else {
                    std::mem::take(&mut live.rewake)
                }
            }
            _ => HashSet::new(),
        }
    }

    /// Wait until the instance at `peer_pid` still has `generation` and no
    /// tail holds its slot. The end path parks here while any tail runs and
    /// re-checks `rewake` between drains, so the instance is removed only
    /// with the slot free and no re-run pending, and its own reads settle
    /// before its end frames. A re-run a tail took before the end began is
    /// out of this wait's sight: one still unstarted at the removal relays
    /// nothing. A close by another path (`close_silent`, a moved record, a
    /// replaced instance) removes without that wait and still drops an
    /// in-flight read's rows. Returns the guard to act under; `None` when the
    /// instance was closed or replaced — whoever removed it already emitted
    /// its end frames.
    fn end_wait_tail_slot<'a>(
        &self,
        mut guard: MutexGuard<'a, Inner>,
        peer_pid: u32,
        generation: u64,
    ) -> Option<MutexGuard<'a, Inner>> {
        loop {
            let live = guard.instances.get(&peer_pid)?;
            if live.generation != generation {
                return None;
            }
            if live.tailing {
                guard = self.changed.wait(guard).unwrap_or_else(|p| p.into_inner());
                continue;
            }
            return Some(guard);
        }
    }

    /// Write a tail back and broadcast its frames only while the instance at
    /// `peer_pid` still has `generation` — the check and the broadcasts share
    /// one lock hold, so a record can never follow its own instance's `end`
    /// (SB-11). Returns the file re-runs queued while the tail ran; an ending
    /// instance keeps them in `rewake` for its end's final tail to drain.
    fn write_back_tail(
        &self,
        peer_pid: u32,
        generation: u64,
        frames: Vec<Value>,
        write_back: impl FnOnce(&mut Live),
    ) -> HashSet<Option<String>> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (alive, rewakes) = match inner.instances.get_mut(&peer_pid) {
            Some(live) if live.generation == generation => {
                write_back(live);
                live.tailing = false;
                (
                    true,
                    if live.ending {
                        HashSet::new()
                    } else {
                        std::mem::take(&mut live.rewake)
                    },
                )
            }
            _ => (false, HashSet::new()),
        };
        if alive {
            for data in &frames {
                self.broadcast("session.record", data.clone());
            }
            // The slot just freed: wake the end path's wait, which only
            // removes the instance once no tail is running and no re-run is
            // pending.
            self.changed.notify_all();
        }
        rewakes
    }

    /// One poll from the mod at `peer_pid` naming `session`, blocking up to
    /// `wait` for a command. Commands are delivered once, to their own
    /// instance's queue alone. A direct caller (a test) that receives the
    /// answer has the write succeed by construction, so its drained commands
    /// are consumed here. Production polls only through
    /// [`Hub::poll_announced`], so the consume-or-requeue choice stays in
    /// `serve`. `reports` is the poll's `prompt_reports` flag, which replaces
    /// the instance's as its `/poll` query flag does. It declares no
    /// capabilities, so it leaves the instance none, and sends no load number,
    /// as a mod released before load numbers polls ([`Loads`]).
    #[cfg(test)]
    pub(crate) fn poll_as(
        &self,
        peer_pid: u32,
        session: &str,
        wait: Duration,
        reports: bool,
    ) -> (u16, Value) {
        let PollAnswer {
            status,
            body,
            drained,
            ..
        } = self.poll_answer(peer_pid, session, wait, reports);
        if let Some(drained) = drained {
            self.consume(drained);
        }
        (status, body)
    }

    /// [`poll_as`] with `reports: false`.
    #[cfg(test)]
    pub(crate) fn poll(&self, peer_pid: u32, session: &str, wait: Duration) -> (u16, Value) {
        self.poll_as(peer_pid, session, wait, false)
    }

    /// A written poll answer, as [`poll_as`] serves one, for a poll declaring
    /// `caps` and `prompt_reports` under load 1: the poll a mod that declares
    /// those capabilities sends.
    #[cfg(test)]
    pub(crate) fn poll_declaring(
        &self,
        peer_pid: u32,
        session: &str,
        wait: Duration,
        caps: &[Cap],
    ) -> (u16, Value) {
        let announced = Announced {
            prompt_reports: true,
            caps: caps.iter().copied().collect(),
            load: Some(1),
            turns: None,
        };
        let PollAnswer {
            status,
            body,
            drained,
            ..
        } = self.poll_announced(peer_pid, session, wait, announced);
        if let Some(drained) = drained {
            self.consume(drained);
        }
        (status, body)
    }

    /// Resolve `peer_pid` to its instance and check `session` against it: the
    /// one guard every poll and wait answer shares, so an unknown peer and a
    /// session mismatch refuse alike. `what` names the route in the audit line.
    fn resolve_peer(
        &self,
        peer_pid: u32,
        session: &str,
        what: &str,
    ) -> Result<Instance, (u16, Value)> {
        let Some(resolved) = (self.resolver)(peer_pid) else {
            self.log_unknown_peer(peer_pid);
            return Err((403, error_value("unknown_peer")));
        };
        if resolved.session_id != session {
            logline!(
                "clauth bridge: peer {peer_pid} refused {what} for '{}' (resolved '{}')",
                sanitize_for_log(session),
                sanitize_for_log(&resolved.session_id)
            );
            return Err((403, error_value("session_mismatch")));
        }
        Ok(resolved)
    }

    /// [`Hub::poll_announced`] for a poll declaring no capabilities and no
    /// load number, with `reports` as its `prompt_reports` flag.
    #[cfg(test)]
    fn poll_answer(
        &self,
        peer_pid: u32,
        session: &str,
        wait: Duration,
        reports: bool,
    ) -> PollAnswer {
        let announced = Announced {
            prompt_reports: reports,
            caps: BTreeSet::new(),
            load: None,
            turns: None,
        };
        self.poll_announced(peer_pid, session, wait, announced)
    }

    /// [`poll_as`] with the drained commands carried back, so `serve` can
    /// requeue them when the answer write fails rather than letting a 200'd
    /// command vanish (A#1). A restarted daemon first meets a live mod by its
    /// poll, so the poll's [`Announced`] lands on the instance it reconciles:
    /// its `prompt_reports` and `caps` replace the instance's, and its open
    /// turns, when it reports them, replace `main_turn` and `agent_turns`.
    /// Each answer to the current load lists the files its conversation may
    /// read without asking, read under the same lock hold as its commands
    /// ([`poll_body`]). A load not yet sent that list answers its next poll at
    /// once instead of parking ([`Live::owes_files`]): a fresh module load, a
    /// resumed conversation and a restarted daemon get the list within one
    /// poll round trip. A poll checks its commands and the list owed its
    /// current load before every wait, the first included, so a command or a
    /// list change that landed between its first look and its park still
    /// answers at once; a parked poll wakes early with either when it changes
    /// ([`Hub::prune_grants`], a settled prompt or a sweep's
    /// [`Hub::forget_store_files`]), so the change reaches the mod within one
    /// round trip. The listing is recorded here and cleared by `serve` when
    /// the write fails. A poll of an older module load than the instance's
    /// current one ([`Loads`]) answers empty at once and touches nothing: no
    /// announcement, no drain, no liveness, no park, so the current load's
    /// parked poll stays parked.
    fn poll_announced(
        &self,
        peer_pid: u32,
        session: &str,
        wait: Duration,
        announced: Announced,
    ) -> PollAnswer {
        let resolved = match self.resolve_peer(peer_pid, session, "poll") {
            Ok(resolved) => resolved,
            Err((status, body)) => return PollAnswer::empty(status, body, None),
        };
        // The device store is read once per poll answer (A#15), before the hub
        // lock, so the read never stalls the hub (SB-10).
        let remote = self.remote_flag();
        let load = announced.load;
        let (created, generation, commands, files, listing, now_answered) = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let now = self.now();
            self.close_silent(&mut inner, now);
            let created = {
                let (live, created) = self.reconcile(&mut inner, peer_pid, &resolved, now);
                // A just-minted instance has heard no load, so it admits this poll
                // and never stays behind with its registration tail slot held.
                if !live.loads.admit_poll(load) {
                    return PollAnswer::empty(200, poll_body(remote, &[], None), None);
                }
                live.last_poll = now;
                live.prompt_reports = announced.prompt_reports;
                live.caps = announced.caps;
                // The mod's open turns ride the poll like its caps: an accepted
                // poll replaces them, so a start or end frame the bridge refused
                // or lost, or a silence close's dropped state, is right again
                // within one poll.
                if let Some(turns) = announced.turns {
                    live.main_turn = turns.main;
                    live.agent_turns = turns.agents;
                }
                created
            };
            let Inner {
                instances, grants, ..
            } = &mut *inner;
            let live = instances
                .get_mut(&peer_pid)
                .unwrap_or_else(|| unreachable!("reconcile left the instance live"));
            let commands: Vec<Value> = live.commands.drain(..).collect();
            live.inflight += commands.len();
            live.mark_handed(&commands, true);
            // A load still owed its files answers at once rather than park.
            let now_answered = !commands.is_empty() || wait.is_zero() || owes_files(live, grants);
            let (files, listing) = if now_answered {
                answer_files(live, peer_pid, grants)
            } else {
                (None, None)
            };
            (
                created,
                live.generation,
                commands,
                files,
                listing,
                now_answered,
            )
        };
        // A poll as the instance's first contact registers its transcripts too
        // (SB-11): a daemon restart under a live mod meets it by poll first,
        // and its first wake must then read only rows written after the poll.
        if created {
            self.locate_at_registration(peer_pid, session, generation);
        }
        if now_answered {
            return PollAnswer::commands(peer_pid, generation, remote, commands, files, listing);
        }

        // Test seam: a test holds this window open between the first look
        // above and the park below to land a change inside it.
        #[cfg(test)]
        self.pause_before_park();

        // Park: this poll replaces any prior parked poll of the same instance,
        // and a parked poll only ever drains its own instance's queue (SB-4).
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let my_epoch = match inner.instances.get_mut(&peer_pid) {
            Some(live) if live.generation == generation && live.loads.admits_poll(load) => {
                live.poll_epoch = live.poll_epoch.wrapping_add(1);
                live.poll_epoch
            }
            // The instance was replaced or closed during the registration
            // locate, or a newer load started since the drain: this poll no
            // longer owns the park.
            _ => return PollAnswer::empty(200, poll_body(remote, &[], None), None),
        };
        let my_generation = generation;
        // Whether this poll still speaks for the instance at `peer_pid`.
        let owns = |live: &Live| {
            live.generation == my_generation
                && live.poll_epoch == my_epoch
                && live.loads.admits_poll(load)
        };
        // Wake the poll this one replaced (A#2).
        self.changed.notify_all();
        let mut guard = inner;
        let deadline = Instant::now() + wait;
        // Checked before each wait, the first included: a command or a list
        // change landing between the drain's hold above and this park's found
        // no waiter to wake; a timed-out pass answers from the same check.
        let mut timed_out = false;
        loop {
            let step = {
                let Inner {
                    instances, grants, ..
                } = &mut *guard;
                match instances.get_mut(&peer_pid) {
                    // The instance was replaced (a `/clear` or recycled pid), a
                    // newer poll parked on it, or a newer load started: empty,
                    // never a command the successor owns (A#1, A#3).
                    Some(live) if !owns(live) => {
                        ParkStep::Answer(PollAnswer::empty(200, poll_body(remote, &[], None), None))
                    }
                    Some(live) => {
                        let commands: Vec<Value> = live.commands.drain(..).collect();
                        live.inflight += commands.len();
                        live.mark_handed(&commands, true);
                        // A list that changed since this load was sent it wakes
                        // the park with the new list, never after the wait.
                        let answered =
                            !commands.is_empty() || timed_out || owes_files(live, grants);
                        if !answered {
                            ParkStep::Wait
                        } else {
                            let (files, listing) = answer_files(live, peer_pid, grants);
                            if commands.is_empty() {
                                ParkStep::Answer(PollAnswer::empty(
                                    200,
                                    poll_body(remote, &[], files),
                                    listing,
                                ))
                            } else {
                                ParkStep::Answer(PollAnswer::commands(
                                    peer_pid,
                                    my_generation,
                                    remote,
                                    commands,
                                    files,
                                    listing,
                                ))
                            }
                        }
                    }
                    None => {
                        ParkStep::Answer(PollAnswer::empty(200, poll_body(remote, &[], None), None))
                    }
                }
            };
            if let ParkStep::Answer(answer) = step {
                return answer;
            }
            let now = Instant::now();
            if now >= deadline {
                timed_out = true;
                continue;
            }
            let (g, timeout) = self
                .changed
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            guard = g;
            timed_out = timeout.timed_out();
        }
    }

    /// Park one `GET /wait` on its own open ask until that ask closes, its
    /// bound elapses, the instance dies, or [`Hub::control_presence`] lapses —
    /// never touching the session's parked poll. A lapse answers `remote:
    /// false` for the still-open ask, releasing it to the desk; so does a wait
    /// arriving after the lapse, without parking. Unlike a poll, a wait drains
    /// nothing, never bumps `poll_epoch`, and never mints an instance: it
    /// always follows an `ask_opened`, so an absent instance reads as an ask
    /// never opened.
    pub(crate) fn wait_ask(
        &self,
        peer_pid: u32,
        session: &str,
        ask: &str,
        wait: Duration,
    ) -> (u16, Value) {
        if let Err((status, body)) = self.resolve_peer(peer_pid, session, "wait") {
            return (status, body);
        }
        // A closed ask's answer carries the paired-device flag, as the poll
        // does: the mod reads `remote` before the answer, so a device answer
        // queued before its stream closed still reaches the mod. The device
        // store is read once per wait answer (A#15), before the hub lock, so
        // the read never stalls the hub (SB-10).
        let remote = self.remote_flag();

        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(live) = inner.instances.get_mut(&peer_pid) else {
            return (404, error_value("ask_not_found"));
        };
        let generation = live.generation;
        if let Some(answer) = live.closed_asks.get(ask) {
            let answer = answer.clone();
            live.closed_asks.insert(ask.to_string(), Value::Null);
            return (200, wait_body(remote, Some(answer), true));
        }
        if !live.open_asks.iter().any(|(id, _)| id == ask) {
            return (404, error_value("ask_not_found"));
        }
        let mut presence = self.control_presence(self.now());
        if !presence.holds() {
            release_ask(live, ask);
            return (200, wait_body(false, None, false));
        }
        if live.parked_waits.values().sum::<usize>() >= MAX_WAITS_PER_INSTANCE {
            return (503, error_value("busy"));
        }
        *live.parked_waits.entry(ask.to_string()).or_default() += 1;
        // A park is a state change the shared condvar carries: wake a watcher
        // of `parked_waits` so it re-reads the entry now, not at its bound.
        self.changed.notify_all();
        let deadline = Instant::now() + wait;
        loop {
            let now = Instant::now();
            if now >= deadline {
                leave_wait(&mut inner, peer_pid, generation, ask);
                return (200, wait_body(presence.holds(), None, false));
            }
            // A grace lapsing wakes nothing, so the park ends at the lapse; a
            // control stream closing wakes the park through `unsubscribe`.
            let park = match presence {
                ControlPresence::Grace(lapses) => {
                    (deadline - now).min(lapses.saturating_duration_since(self.now()))
                }
                ControlPresence::Open | ControlPresence::Absent => deadline - now,
            };
            let (guard, _timed_out) = self
                .changed
                .wait_timeout(inner, park)
                .unwrap_or_else(|p| p.into_inner());
            inner = guard;
            let Some(live) = inner.instances.get(&peer_pid) else {
                leave_wait(&mut inner, peer_pid, generation, ask);
                return (200, wait_body(remote, None, true));
            };
            if live.generation != generation {
                leave_wait(&mut inner, peer_pid, generation, ask);
                return (200, wait_body(remote, None, true));
            }
            let Some(answer) = live.closed_asks.get(ask).cloned() else {
                // Still open: release it once presence lapsed, else a
                // spurious wake or another ask's event woke the shared
                // condvar, so park again.
                presence = self.control_presence(self.now());
                if !presence.holds() {
                    leave_wait(&mut inner, peer_pid, generation, ask);
                    release_ask(
                        inner
                            .instances
                            .get_mut(&peer_pid)
                            .unwrap_or_else(|| unreachable!("the parked wait holds the instance")),
                        ask,
                    );
                    return (200, wait_body(false, None, false));
                }
                continue;
            };
            leave_wait(&mut inner, peer_pid, generation, ask);
            // The answer rode this wait out: drop the payload, keep the id so
            // the ask still reads as closed to a later answer or `ask_closed`.
            if let Some(live) = inner.instances.get_mut(&peer_pid)
                && live.generation == generation
            {
                live.closed_asks.insert(ask.to_string(), Value::Null);
            }
            return (200, wait_body(remote, Some(answer), true));
        }
    }

    /// Mark a poll's drained commands delivered: the write succeeded, so the
    /// commands are consumed (dropped) and the instance's in-flight count
    /// falls. A replaced or closed instance needs nothing — its count died
    /// with it — and the token's commands drop here either way.
    fn consume(&self, drained: Drained) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(live) = inner.instances.get_mut(&drained.peer_pid) else {
            return;
        };
        if live.generation != drained.generation {
            return;
        }
        live.inflight = live.inflight.saturating_sub(drained.commands.len());
        // A delivered `answer` command is that ask's last consumer via the poll
        // only when no wait is parked on it: a parked wait still delivers the
        // payload, and dropping it here would race the wait to a null answer.
        // Drop the kept payload then, keep the id so the ask still reads as
        // closed to a later answer or `ask_closed`.
        for command in &drained.commands {
            if let Some(ask) = answered_ask(command)
                && !live.parked_waits.contains_key(ask)
            {
                live.closed_asks.insert(ask.to_string(), Value::Null);
            }
        }
    }

    /// Clear the listing a poll answer recorded when its write failed: the
    /// mod never got the list, so the load's next poll answers with it at
    /// once instead of parking through the wait. Clears only the exact record
    /// that answer made, so a newer load's or a changed list's listing stands.
    fn unlist(&self, listing: &Listing) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(live) = inner.instances.get_mut(&listing.peer_pid) else {
            return;
        };
        if live.generation == listing.generation && live.listed == Some(listing.listed) {
            live.listed = None;
            self.changed.notify_all();
        }
    }

    /// Put a poll's drained commands back at the front of their instance's
    /// queue, in order, when the answer write failed (A#1). Only when that
    /// instance is still the live one at `peer_pid`; a closed or replaced
    /// instance drops them — its poll already took them off its own queue and
    /// the mod will re-poll, so neither its successor nor a dead session
    /// inherits them. Never checked against the cap: these commands were
    /// already in the queue and are still counted in `inflight` until now, so
    /// restoring them never adds headroom a command route already used.
    fn requeue(&self, drained: Drained) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(live) = inner.instances.get_mut(&drained.peer_pid) else {
            return;
        };
        if live.generation != drained.generation {
            return;
        }
        live.inflight = live.inflight.saturating_sub(drained.commands.len());
        live.mark_handed(&drained.commands, false);
        for command in drained.commands.into_iter().rev() {
            live.commands.push_front(command);
        }
        self.changed.notify_all();
    }

    /// Queue `command` for the named session's live mod instance, counted by
    /// [`Hub::holders`].
    pub(crate) fn deliver(&self, session: &str, command: Value) -> ModDelivery {
        let (mut inner, holders) = self.holders(session);
        let pid = match holders {
            Holders::None => return ModDelivery::NoMod,
            Holders::Many => return ModDelivery::Ambiguous,
            Holders::One(pid) => pid,
        };
        let live = inner
            .instances
            .get_mut(&pid)
            .unwrap_or_else(|| unreachable!("the holder was counted under this lock hold"));
        if live.owned() >= MAX_QUEUED_COMMANDS {
            return ModDelivery::Busy;
        }
        live.commands.push_back(command);
        self.changed.notify_all();
        ModDelivery::Delivered
    }

    /// Queue a phone prompt for the named session's live mod instance. A mod
    /// that reports outcomes gets a freshly minted id, recorded and announced
    /// with its `queued` frame; one that predates the reports gets the bare
    /// command. The text is judged on the same resolve that would queue it, so
    /// a text Claude Code always refuses is refused only where a mod would
    /// submit it, and the herdr fallback still gets it untouched. A prompt
    /// carrying `files` goes only to a mod declaring [`Cap::PromptFiles`], the
    /// decision taken under the same lock hold as the queueing.
    pub(crate) fn deliver_prompt(
        &self,
        session: &str,
        text: &str,
        files: &[StoredFile],
    ) -> PromptDelivery {
        let (mut inner, holders) = self.holders(session);
        let pid = match holders {
            Holders::None => return PromptDelivery::NoMod,
            Holders::Many => return PromptDelivery::Ambiguous,
            Holders::One(pid) => pid,
        };
        self.queue_prompt(&mut inner, pid, text, files, PromptRoom::Capped)
    }

    /// Forget each file granted to `session`'s conversation that `holds` says
    /// the upload store no longer holds, which it never will again. The
    /// prompt route runs this before it grants more, so a conversation holds
    /// at most the store's files plus one prompt's. `holds` runs off the hub
    /// lock.
    pub(crate) fn prune_grants(&self, session: &str, holds: impl Fn(&str) -> bool) {
        let granted: BTreeSet<String> = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.grants.file_ids(Some(session))
        };
        let gone: BTreeSet<String> = granted.into_iter().filter(|file| !holds(file)).collect();
        if gone.is_empty() {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.grants.forget_files(Some(session), &gone) {
            self.changed.notify_all();
        }
    }

    /// Forget every granted file the upload store deleted, from every
    /// conversation: a sweep calls this so each list drops it, and parked
    /// polls wake with the list without it.
    pub(crate) fn forget_store_files(&self, gone: &BTreeSet<String>) {
        if gone.is_empty() {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.grants.forget_files(None, gone) {
            self.changed.notify_all();
        }
    }

    /// [`Hub::deliver_prompt`] for the instance at `pid`, under the caller's
    /// lock hold.
    fn queue_prompt(
        &self,
        inner: &mut Inner,
        pid: u32,
        text: &str,
        files: &[StoredFile],
        room: PromptRoom,
    ) -> PromptDelivery {
        let text = with_attachments(text, files);
        if let Some(refusal) = PromptRefusal::of(&text) {
            return PromptDelivery::Refused(refusal);
        }
        let Inner {
            instances,
            last_prompt,
            grants,
            ..
        } = inner;
        let Some(live) = instances.get_mut(&pid) else {
            return PromptDelivery::NoMod;
        };
        if !files.is_empty() && !(live.prompt_reports && live.caps.contains(&Cap::PromptFiles)) {
            return PromptDelivery::FilesUnsupported;
        }
        if room == PromptRoom::Capped && live.owned() >= MAX_QUEUED_COMMANDS {
            return PromptDelivery::Busy;
        }
        if !live.prompt_reports {
            live.commands
                .push_back(json!({"kind": "prompt", "text": text}));
            self.changed.notify_all();
            return PromptDelivery::Queued { prompt: None };
        }
        if room == PromptRoom::Capped && live.queued_prompts() >= MAX_QUEUED_COMMANDS {
            return PromptDelivery::PromptsBusy;
        }
        *last_prompt += 1;
        let prompt = format!("p-{:x}-{last_prompt:x}", self.id_nonce);
        let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
        let mut command = json!({"kind": "prompt", "text": text, "prompt": prompt});
        if !paths.is_empty() {
            command["files"] = json!(paths);
        }
        live.commands.push_back(command);
        let session = live.session_id.clone();
        grants.grant_prompt_files(&session, files);
        live.prompts.push(MintedPrompt {
            id: prompt.clone(),
            state: PromptState::Queued,
            files: paths,
            handed: false,
        });
        self.changed.notify_all();
        self.broadcast(
            "session.prompt",
            PromptState::Queued.frame(&live.session_id, &prompt),
        );
        PromptDelivery::Queued {
            prompt: Some(prompt),
        }
    }

    /// The live, non-ending instances holding `session`, counted under the
    /// returned lock hold. Re-resolves only the instances holding the named
    /// id first (A#15), off every hub lock, so a moved or silent instance
    /// closes before the count decides (SB-4, SB-10, SB-13).
    fn holders(&self, session: &str) -> (MutexGuard<'_, Inner>, Holders) {
        let records: Vec<(u32, String, String)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.close_silent(&mut inner, self.now());
            inner
                .instances
                .iter()
                .filter(|(_, live)| live.session_id == session)
                .map(|(pid, live)| (*pid, live.proc_start.clone(), live.session_id.clone()))
                .collect()
        };
        let moved = self.moved_records(&records);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.close_moved(&mut inner, &moved);
        let mut matching = inner
            .instances
            .iter()
            .filter(|(_, live)| live.session_id == session && !live.ending)
            .map(|(pid, _)| *pid);
        let holders = match (matching.next(), matching.next()) {
            (None, _) => Holders::None,
            (Some(pid), None) => Holders::One(pid),
            (Some(_), Some(_)) => Holders::Many,
        };
        (inner, holders)
    }

    /// Answer a held ask on the named session's live mod instance: the first
    /// answer [`answer_refusal`] takes, whose notes (if any) the instance's mod
    /// declared [`Cap::Notes`] for, with room left in the queue wins and is
    /// taken out of the open asks; every other outcome leaves the ask open and
    /// queues nothing. A mod whose current load declares no
    /// [`Cap::AnswerReceipts`] closes the ask at once
    /// ([`AskOutcome::Queued`]); for one that does, the call blocks until the
    /// mod's receipt or the ask's close settles the answer, or the receipt
    /// wait ends ([`Hub::await_receipt`]).
    pub(crate) fn answer(&self, session: &str, ask: &str, command: Value) -> AskOutcome {
        let (mut inner, holders) = self.holders(session);
        let pid = match holders {
            Holders::None => return AskOutcome::NoSession,
            Holders::Many => return AskOutcome::Ambiguous,
            Holders::One(pid) => pid,
        };
        let live = inner
            .instances
            .get_mut(&pid)
            .unwrap_or_else(|| unreachable!("the holder was counted under this lock hold"));
        let Some((place, (_, info))) = live
            .open_asks
            .iter()
            .enumerate()
            .find(|(_, (id, _))| id == ask)
        else {
            return if live.closed_asks.contains_key(ask) {
                AskOutcome::AskClosed
            } else {
                AskOutcome::AskNotFound
            };
        };
        // Only a held ask is answerable (SB-19): the mod holds the check only
        // while a control-tier device counted as connected at open time, and an
        // unheld ask is never answerable whatever the device state at answer
        // time.
        if !info.held {
            return AskOutcome::AskNotFound;
        }
        if let Some(refusal) = answer_refusal(&info.tool, &info.input, &command) {
            return refusal;
        }
        // Read under this lock hold, as the receipts cap below is: a `/clear`
        // or a reload between the check and the queueing could swap in a mod
        // that drops the note.
        if command.get("notes").is_some() && !live.caps.contains(&Cap::Notes) {
            return AskOutcome::NotesUnsupported;
        }
        if live.owned() >= MAX_QUEUED_COMMANDS {
            return AskOutcome::Busy;
        }
        let (_, info) = live.open_asks.remove(place);
        // The answer rides the closed-asks record, so a wait arriving after it
        // returns it at once (stripped of the `kind`/`ask` wire wrapper the poll
        // command keeps).
        live.closed_asks
            .insert(ask.to_string(), answer_value(&command));
        live.commands.push_back(command);
        self.changed.notify_all();
        if !live.caps.contains(&Cap::AnswerReceipts) {
            self.broadcast(
                "session.ask",
                json!({"session": session, "ask": ask, "state": "closed", "by": "device"}),
            );
            return AskOutcome::Queued;
        }
        let state = Arc::new(Mutex::new(AwaitState::Pending));
        live.awaited.insert(
            ask.to_string(),
            Awaited {
                state: Arc::clone(&state),
            },
        );
        let generation = live.generation;
        self.await_receipt(inner, pid, generation, ask, &state, (place, info))
    }

    /// Block on the receipt for the answer to `ask` just queued on `pid`'s
    /// instance, parked on the hub's own wake: the receipt, the ask's close or
    /// the instance's end answers at once. The receipt is read from `settled`,
    /// the cell [`Awaited`] shares with this route, so an `applied` that landed
    /// before an instance end still answers `Applied` whatever removed the
    /// instance since. At the receipt wait's end the answer is withdrawn if no
    /// poll or wait took it, else left out as unconfirmed; that judgement and
    /// the withdraw share one hold of the hub lock, the lock every poll drains
    /// and every wait takes its payload under, so an answer is either delivered
    /// or withdrawn, never both.
    fn await_receipt(
        &self,
        mut inner: MutexGuard<'_, Inner>,
        pid: u32,
        generation: u64,
        ask: &str,
        settled: &Mutex<AwaitState>,
        (place, open): (usize, OpenAsk),
    ) -> AskOutcome {
        let deadline = Instant::now() + self.receipt_wait;
        loop {
            match read_state(settled) {
                AwaitState::Applied => {
                    // The mod applied it before whatever ended the instance
                    // since: the close frame went out, so the answer is 200.
                    if let Some(live) = inner
                        .instances
                        .get_mut(&pid)
                        .filter(|live| live.generation == generation)
                    {
                        live.awaited.remove(ask);
                    }
                    return AskOutcome::Applied;
                }
                // The entry stays for the mod's own close to announce.
                AwaitState::NotHeld => return AskOutcome::AskClosed,
                // Only this loop's deadline sets `Unconfirmed`, and it answers
                // there in the same iteration: no route reads it here.
                AwaitState::Unconfirmed => return AskOutcome::Unconfirmed,
                AwaitState::Pending => {}
            }
            // A replaced or closed instance took its answer with it: its end
            // closed the ask.
            let Some(live) = inner
                .instances
                .get_mut(&pid)
                .filter(|live| live.generation == generation)
            else {
                return AskOutcome::AskClosed;
            };
            // A close took the entry out, its frame sent; an ending instance's
            // end closes the ask once its final tail settles.
            if live.ending || !live.awaited.contains_key(ask) {
                return AskOutcome::AskClosed;
            }
            let now = Instant::now();
            if now >= deadline {
                if let Some(restored) = withdraw_answer(live, ask, place, open) {
                    // Announce the reopened ask with the fields its first
                    // `opened` frame carried: a client that dropped it on a
                    // reconnect during the wait lists the ask again.
                    if let Some((_, reopened)) = live.open_asks.get(restored) {
                        self.broadcast(
                            "session.ask",
                            json!({
                                "session": live.session_id,
                                "ask": ask,
                                "state": "opened",
                                "tool": reopened.tool,
                                "input": reopened.input,
                                "agent_id": reopened.agent_id,
                                "start_line": reopened.start_line,
                                "held": reopened.held,
                            }),
                        );
                    }
                    return AskOutcome::Withdrawn;
                }
                if let Some(awaited) = live.awaited.get(ask) {
                    awaited.settle(AwaitState::Unconfirmed);
                }
                return AskOutcome::Unconfirmed;
            }
            inner = self
                .changed
                .wait_timeout(inner, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// Settle the answer to `ask` awaiting `live`'s receipt: `applied` sends
    /// the ask's `closed` `by: device` frame, `not_held` sends none (the mod's
    /// own `ask_closed` closes the ask). A receipt for an answer no longer
    /// awaited, or one reporting what already settled it, changes nothing. An
    /// `applied` after a `not_held` — two module loads seeing one answer, the
    /// load that applies it posting after the one that held nothing — still
    /// sends the close and ends the wait: the second load's report never
    /// undoes the answer the first applied.
    fn settle_receipt(&self, live: &mut Live, session: &str, ask: &str, receipt: Receipt) {
        let Some(state) = live.awaited.get(ask).map(Awaited::state) else {
            return;
        };
        if state == AwaitState::Applied
            || (receipt == Receipt::NotHeld && state != AwaitState::Pending)
        {
            return;
        }
        if receipt == Receipt::Applied {
            self.broadcast(
                "session.ask",
                json!({"session": session, "ask": ask, "state": "closed", "by": "device"}),
            );
        }
        if state == AwaitState::Pending {
            if let Some(awaited) = live.awaited.get(ask) {
                awaited.settle(match receipt {
                    Receipt::Applied => AwaitState::Applied,
                    Receipt::NotHeld => AwaitState::NotHeld,
                });
            }
            self.changed.notify_all();
        } else {
            // `Applied` after a 504 or a `not_held`: the frame went out and
            // nothing waits, so the entry is done.
            live.awaited.remove(ask);
        }
    }

    /// The hub under its lock with every silent or moved instance closed first:
    /// each live peer is re-resolved once, off every hub lock (SB-10).
    fn revalidated(&self) -> MutexGuard<'_, Inner> {
        let records: Vec<(u32, String, String)> = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.close_silent(&mut inner, self.now());
            inner
                .instances
                .iter()
                .map(|(pid, live)| (*pid, live.proc_start.clone(), live.session_id.clone()))
                .collect()
        };
        let moved = self.moved_records(&records);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.close_moved(&mut inner, &moved);
        inner
    }

    /// What the agents listing needs of the live mods: whose subagents have an
    /// open turn, whose were aborted, and who takes a stop.
    pub(crate) fn run_hosts(&self) -> RunHosts {
        let mut inner = self.revalidated();
        inner.forget_stale_aborts(self.now());
        RunHosts {
            hosts: inner
                .instances
                .iter()
                .filter(|(_, live)| !live.ending)
                .map(|(pid, live)| RunHost {
                    pid: *pid,
                    session: live.session_id.clone(),
                    stops: live.caps.contains(&Cap::AgentStop),
                    open: live.agent_turns.iter().map(|(id, _)| id.clone()).collect(),
                })
                .collect(),
            aborted: inner
                .aborted_agents
                .iter()
                .map(|(session, agent, _)| (session.clone(), agent.clone()))
                .collect(),
        }
    }

    /// Stop `run` through the mod of the instance that owns it, waiting on the
    /// mod's receipt for up to the receipt wait. A second stop of a run whose
    /// first is still awaited joins it: one command, one answer for both.
    pub(crate) fn stop_run(&self, run: &StopRun<'_>) -> StopOutcome {
        let mut inner = self.revalidated();
        let (session, pid) = run.owner();
        let pid = match run_owner(inner.taking_commands(), session, pid) {
            Holders::One(pid) => pid,
            Holders::Many => return StopOutcome::Ambiguous,
            Holders::None => return StopOutcome::NotStoppable,
        };
        let Inner {
            instances,
            last_stop,
            ..
        } = &mut *inner;
        let live = instances
            .get_mut(&pid)
            .unwrap_or_else(|| unreachable!("the owner was found under this lock hold"));
        if !live.caps.contains(&Cap::AgentStop) {
            return StopOutcome::NotStoppable;
        }
        if let StopRun::Subagent { agent, .. } = run
            && !live.agent_turns.iter().any(|(held, _)| held == agent)
        {
            return StopOutcome::NotRunning;
        }
        let (stop, deadline, state) =
            if let Some(awaited) = live.stops.iter().find(|awaited| awaited.is_for(run)) {
                (
                    awaited.stop.clone(),
                    awaited.deadline,
                    Arc::clone(&awaited.state),
                )
            } else {
                if live.owned() >= MAX_QUEUED_COMMANDS {
                    return StopOutcome::Busy;
                }
                *last_stop += 1;
                let stop = format!("s-{:x}-{last_stop:x}", self.id_nonce);
                let deadline = Instant::now() + self.receipt_wait;
                let state = Arc::new(Mutex::new(StopState::Pending));
                live.commands.push_back(run.command(&stop));
                live.stops.push(AwaitedStop {
                    stop: stop.clone(),
                    run: match *run {
                        StopRun::Subagent {
                            agent, follow_up, ..
                        } => AwaitedRun::Subagent {
                            agent: agent.to_owned(),
                            follow_up: follow_up.to_owned(),
                        },
                        StopRun::Delegate { job, .. } => AwaitedRun::Delegate {
                            job: job.to_owned(),
                        },
                    },
                    deadline,
                    state: Arc::clone(&state),
                });
                self.changed.notify_all();
                (stop, deadline, state)
            };
        let generation = live.generation;
        self.await_stop(inner, pid, generation, &stop, deadline, &state)
    }

    /// Block until the stop `stop` on `pid`'s instance settles, parked on the
    /// hub's own wake. The outcome is read from `state`, the cell every route
    /// waiting on this stop shares, so an instance gone since the receipt
    /// still answers what the receipt said. An ending instance polls no more,
    /// so its stop settles at once, as one at its deadline does.
    fn await_stop(
        &self,
        mut inner: MutexGuard<'_, Inner>,
        pid: u32,
        generation: u64,
        stop: &str,
        deadline: Instant,
        state: &Mutex<StopState>,
    ) -> StopOutcome {
        loop {
            let mut standing = read_state(state);
            let now = Instant::now();
            if standing == StopState::Pending {
                standing = match inner.instances.get_mut(&pid) {
                    Some(live) if live.generation == generation => {
                        if live.ending || now >= deadline {
                            live.close_stop(stop)
                        } else {
                            StopState::Pending
                        }
                    }
                    _ => StopState::Unconfirmed,
                };
            }
            match standing {
                StopState::Pending => {}
                StopState::Stopped => return StopOutcome::Stopped,
                StopState::NotRunning => return StopOutcome::NotRunning,
                StopState::Withdrawn => return StopOutcome::Withdrawn,
                StopState::Unconfirmed => return StopOutcome::Unconfirmed,
            }
            inner = self
                .changed
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// The session ids with a live mod instance, for the listing's `via`, each
    /// with its `caps`: the capabilities every live, non-ending instance on the
    /// id declared, since a command could reach either of two (SB-4) while an
    /// instance whose `end` already owns its final read takes no more. An id
    /// only ending instances hold keeps its entry, with no caps, so the row
    /// still names `mod`. Every live peer is re-resolved once — the listing has
    /// no named id to scope by (A#15) — off every hub lock, so a moved or
    /// silent instance cannot claim its old id (SB-10).
    pub(crate) fn live_session_caps(&self) -> HashMap<String, BTreeSet<Cap>> {
        let inner = self.revalidated();
        let mut sessions: HashMap<String, BTreeSet<Cap>> = HashMap::new();
        for live in inner.instances.values().filter(|live| !live.ending) {
            match sessions.entry(live.session_id.clone()) {
                Entry::Occupied(mut shared) => {
                    shared.get_mut().retain(|cap| live.caps.contains(cap))
                }
                Entry::Vacant(first) => {
                    first.insert(live.caps.clone());
                }
            }
        }
        for live in inner.instances.values().filter(|live| live.ending) {
            sessions.entry(live.session_id.clone()).or_default();
        }
        sessions
    }

    /// Whether a device can drive the session: the daemon's listener is bound
    /// and a control-tier device is paired, read fresh on every call (SB-9,
    /// MB-1). It gates the mod running phone prompts and interrupts, so it
    /// needs no live stream: a script posting a prompt opens none. Holding a
    /// question needs more, see [`Hub::control_presence`].
    fn remote_flag(&self) -> bool {
        self.listening && crate::daemon::api::devices::has_control_device()
    }

    /// The identity an `end` from a peer the resolver no longer knows is taken
    /// under: at `/exit` the resolver already answers `None` for the peer when
    /// the mod posts `end` (observed 2/2 in a sandbox, 2026-11-07). Only an
    /// `end` naming the very session the hub already holds for `peer_pid` and
    /// carrying the `seq` the end path judges qualifies; anything else stays an
    /// unknown peer. No process-start check of its own: the pid is the
    /// connecting process's own (`SO_PEERCRED` / `LOCAL_PEERPID`), so the poster
    /// is the held instance's process or one that took its pid after it died.
    /// A recycled pid keeps its predecessor's instance until a re-resolve
    /// ([`process_gone_or_moved`]: linux by start time, macOS by liveness alone)
    /// or the silence sweep closes it, and can end it first: the end frame that
    /// dead instance gets anyway, sent early.
    fn held_for_end(&self, peer_pid: u32, value: &Value) -> Option<Instance> {
        if value.get("kind").and_then(Value::as_str) != Some("end") {
            return None;
        }
        let named = value.get("session").and_then(Value::as_str)?;
        value.get("seq").and_then(Value::as_u64)?;
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let live = inner
            .instances
            .get(&peer_pid)
            .filter(|live| live.session_id == named)?;
        Some(Instance {
            session_id: live.session_id.clone(),
            proc_start: live.proc_start.clone(),
        })
    }

    /// Log the SB-3 "not registered, logged once" line for `peer_pid`.
    fn log_unknown_peer(&self, peer_pid: u32) {
        let first = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .unknown_logged
            .insert(peer_pid);
        if first {
            logline!("clauth bridge: peer {peer_pid} not registered");
        }
    }

    /// Close every instance whose poll is silent past [`SILENCE_LIMIT`], each
    /// with its end frames. No resolver call: liveness is the poll alone
    /// (SB-13). A silent module may only be stopped, so its prompts with no
    /// outcome yet go into a [`Kept`] set instead of dropping, unless its own
    /// `end` already landed: the mod emptied its queue then.
    fn close_silent(&self, inner: &mut Inner, now: Instant) {
        let pids: Vec<u32> = inner
            .instances
            .iter()
            .filter(|(_, live)| now.saturating_duration_since(live.last_poll) > SILENCE_LIMIT)
            .map(|(pid, _)| *pid)
            .collect();
        for pid in pids {
            if let Some(mut live) = inner.instances.remove(&pid) {
                if !live.ending
                    && let Some(kept) = Kept::set_aside(&mut live)
                {
                    inner.kept.insert(pid, kept);
                }
                self.emit_instance_end(&mut inner.grants, &live);
            }
        }
    }

    /// Find or create the instance at `pid`; a record whose id or process start
    /// moved closes the old instance first (with its end frames), so a recycled
    /// pid or `/clear` never inherits the session that used to be there. A new
    /// instance settles the pid's [`Kept`] set: kept for this very process and
    /// session, its prompts and commands are the new instance's, ids and order
    /// unchanged; kept for another, they drop `session_end`, as nothing can run
    /// them now. A second live instance on an id another instance holds is
    /// audited (SB-4).
    fn reconcile<'a>(
        &self,
        inner: &'a mut Inner,
        pid: u32,
        resolved: &Instance,
        now: Instant,
    ) -> (&'a mut Live, bool) {
        let moved = inner.instances.get(&pid).is_some_and(|live| {
            live.proc_start != resolved.proc_start || live.session_id != resolved.session_id
        });
        if moved && let Some(old) = inner.instances.remove(&pid) {
            self.emit_instance_end(&mut inner.grants, &old);
        }
        let existed = inner.instances.contains_key(&pid);
        let peers: Vec<u32> = if existed {
            Vec::new()
        } else {
            inner
                .instances
                .iter()
                .filter(|&(other, live)| *other != pid && live.session_id == resolved.session_id)
                .map(|(other, _)| *other)
                .collect()
        };
        let kept = if existed {
            None
        } else {
            inner.kept.remove(&pid)
        };
        let (live, created) = match inner.instances.entry(pid) {
            Entry::Occupied(slot) => (slot.into_mut(), false),
            Entry::Vacant(slot) => {
                inner.next_generation = inner.next_generation.wrapping_add(1);
                (
                    slot.insert(Live::new(resolved, now, inner.next_generation)),
                    true,
                )
            }
        };
        match kept {
            Some(kept) if kept.belongs_to(resolved) => {
                live.prompts = kept.prompts;
                live.commands = kept.commands;
            }
            Some(kept) => self.drop_queued(&mut inner.grants, &kept.session_id, &kept.prompts),
            None => {}
        }
        // A pid that resolves is registered, so forget its "unknown, logged
        // once" memo: the set stays bounded to pids still unknown (A#7).
        inner.unknown_logged.remove(&pid);
        if !peers.is_empty() {
            let mut pids = peers;
            pids.push(pid);
            pids.sort_unstable();
            logline!(
                "clauth bridge: session '{}' now has {} live instances (pids {})",
                sanitize_for_log(&resolved.session_id),
                pids.len(),
                pids.iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        (live, created)
    }

    /// Re-resolve the live instances `records` snapshotted and return which of
    /// them moved, keyed by pid with the identity the resolve compared against.
    /// The resolve runs off every hub lock: the resolver reads `sessions/`,
    /// `/proc` and the `live_sessions` registry, none of which may stall the
    /// hub (SB-10).
    fn moved_records(&self, records: &[(u32, String, String)]) -> HashMap<u32, (String, String)> {
        let mut moved = HashMap::new();
        for (pid, proc_start, session_id) in records {
            if self.pid_moved(*pid, proc_start, session_id) {
                moved.insert(*pid, (proc_start.clone(), session_id.clone()));
            }
        }
        moved
    }

    /// Whether `pid`'s record moved away from the live instance's recorded
    /// identity (a recycled pid, a `/clear`), or the record is gone and the
    /// process is too (SB-19). A resolver `None` for a live, same-start
    /// process is not moved (SB-13): the record is briefly unreadable, not the
    /// session gone.
    fn pid_moved(&self, pid: u32, proc_start: &str, session_id: &str) -> bool {
        match (self.resolver)(pid) {
            None => process_gone_or_moved(pid, proc_start),
            Some(resolved) => {
                proc_start != resolved.proc_start || session_id != resolved.session_id
            }
        }
    }

    /// Close every pid in `moved` whose live instance still carries the
    /// identity the resolve compared against, with its end frames, and drop
    /// `session_end` the prompts of a [`Kept`] set kept for that identity. The
    /// identity re-check keeps a pid replaced while the resolve ran from
    /// closing as its successor (SB-4).
    fn close_moved(&self, inner: &mut Inner, moved: &HashMap<u32, (String, String)>) {
        for (pid, (proc_start, session_id)) in moved {
            let matches = inner.instances.get(pid).is_some_and(|live| {
                live.proc_start == *proc_start && live.session_id == *session_id
            });
            if matches && let Some(live) = inner.instances.remove(pid) {
                self.emit_instance_end(&mut inner.grants, &live);
            }
            let kept_matches = inner.kept.get(pid).is_some_and(|kept| {
                kept.proc_start == *proc_start && kept.session_id == *session_id
            });
            if kept_matches && let Some(kept) = inner.kept.remove(pid) {
                self.drop_queued(&mut inner.grants, &kept.session_id, &kept.prompts);
            }
        }
    }
}

/// Whether the process behind a resolver-`None` pid is gone or is another
/// process: the record vanished, so the instance closes only when the peer it
/// was keyed to no longer exists (a live, same-start process's brief
/// unreadability keeps it — SB-13). Linux compares field 22 of
/// `/proc/<pid>/stat` against the recorded start (a dead pid fails the read, a
/// recycled pid the compare); macOS compares nothing but liveness, since the
/// `procStart` form there is unmeasured.
fn process_gone_or_moved(pid: u32, proc_start: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        !crate::session_record::proc_start_matches(pid, proc_start)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = proc_start;
        !crate::runtime::namespaced_keychain_ledger::pid_alive(pid)
    }
}

fn error_value(code: &str) -> Value {
    json!({ "error": code })
}

/// One `GET /poll` answer. `files` rides only an answer that speaks for the
/// instance's current load, and only for a mod declaring [`Cap::PromptFiles`]:
/// every file the conversation may read without asking, which replaces what
/// the mod held. Any other answer leaves the key out, and the mod's list as it
/// was.
fn poll_body(remote: bool, commands: &[Value], files: Option<Vec<String>>) -> Value {
    let mut body = json!({ "remote": remote, "commands": commands });
    if let Some(files) = files {
        body["files"] = json!(files);
    }
    body
}

/// One `GET /wait` answer: `remote` (whether the mod keeps the hold: control
/// presence while the ask is open, the paired-device flag once it closed or its
/// session is gone), the ask's answer (`null` when the ask closed without one
/// or the bound elapsed with it still open), and whether the ask is closed.
fn wait_body(remote: bool, answer: Option<Value>, closed: bool) -> Value {
    json!({ "remote": remote, "answer": answer, "closed": closed })
}

/// The answer a device queued, stripped of the `kind`/`ask` wire wrapper the
/// poll command carries: the wait answers with the payload alone, the same
/// shapes the mod form-matches in a poll answer.
fn answer_value(command: &Value) -> Value {
    let mut stripped = command.as_object().cloned().unwrap_or_default();
    stripped.remove("kind");
    stripped.remove("ask");
    Value::Object(stripped)
}

/// The question texts an `AskUserQuestion` ask holds: its `input` is the
/// tool's `questions` array, each entry naming its text under `question`.
/// `input` alone never makes an ask a question ask; one whose input yields no
/// text refuses every `answers` key as unknown.
fn ask_questions(input: &Value) -> Vec<&str> {
    input
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("question").and_then(Value::as_str))
        .collect()
}

/// Why an answer the model could not use is refused, or `None` to take it.
/// The ask's kind comes from its `tool`, never its `input`'s shape: a
/// `decision` sent to a question ask, or `answers` sent to any other, is the
/// wrong form. For a question ask every `answers` and `notes` key must be
/// byte-equal to one of its question texts (a key matching none would reach
/// the model as no answer at all), then every answer must be a non-empty
/// string. A question left unanswered is allowed, a note on it included.
fn answer_refusal(tool: &Value, input: &Value, command: &Value) -> Option<AskOutcome> {
    let answers = command.get("answers").and_then(Value::as_object);
    let question_ask = tool.as_str() == Some("AskUserQuestion");
    if question_ask != answers.is_some() {
        return Some(AskOutcome::WrongForm);
    }
    // A permission ask's decision is the form it takes: nothing to check.
    let answers = answers?;
    let no_notes = Map::new();
    let notes = command
        .get("notes")
        .and_then(Value::as_object)
        .unwrap_or(&no_notes);
    let questions = ask_questions(input);
    if !answers
        .keys()
        .chain(notes.keys())
        .all(|key| questions.contains(&key.as_str()))
    {
        return Some(AskOutcome::UnknownQuestion);
    }
    if !answers
        .values()
        .all(|answer| answer.as_str().is_some_and(|text| !text.is_empty()))
    {
        return Some(AskOutcome::EmptyAnswer);
    }
    None
}

/// Release a parked wait's slot, only when the instance it parked on is still
/// the live one at `peer_pid` — a replaced or closed instance's counter died
/// with it, so the successor's must not be charged for its wait.
fn leave_wait(inner: &mut Inner, peer_pid: u32, generation: u64, ask: &str) {
    if let Some(live) = inner.instances.get_mut(&peer_pid)
        && live.generation == generation
        && let Some(parked) = live.parked_waits.get_mut(ask)
    {
        if *parked <= 1 {
            live.parked_waits.remove(ask);
        } else {
            *parked -= 1;
        }
    }
}

/// Take back the awaited answer to `ask` while no poll or wait took it: its
/// command still queued (a poll whose write failed requeued it) and its payload
/// still kept for a wait. The ask goes back to `place` in `open_asks` (`place`
/// clamped to the asks opened or closed during the wait) with the record it had,
/// its `held` included, so a resend is taken; the caller announces the reopened
/// ask. `None`, changing nothing, once a poll or wait took it.
fn withdraw_answer(live: &mut Live, ask: &str, place: usize, open: OpenAsk) -> Option<usize> {
    let queued = live
        .commands
        .iter()
        .position(|command| answered_ask(command) == Some(ask));
    let kept = live
        .closed_asks
        .get(ask)
        .is_some_and(|payload| !payload.is_null());
    let (Some(at), true) = (queued, kept) else {
        return None;
    };
    live.awaited.remove(ask)?;
    live.commands.remove(at);
    live.closed_asks.remove(ask);
    let place = place.min(live.open_asks.len());
    live.open_asks.insert(place, (ask.to_string(), open));
    Some(place)
}

/// A release to the desk ends the ask's answerability: clear `held` so a
/// device answer arriving after the release is refused, never queued into a
/// mod that holds nothing (SB-19).
fn release_ask(live: &mut Live, ask: &str) {
    if let Some((_, info)) = live.open_asks.iter_mut().find(|(id, _)| id == ask) {
        info.held = false;
    }
}

/// One complete transcript line a wake relayed.
enum RelayedLine {
    /// The full line bytes, whatever their size: parsed (or stubbed by size) in
    /// [`record_payload`].
    Record(Vec<u8>),
    /// A line that outgrew [`RECORD_LIMIT`] while torn, already decided to
    /// carry a `uuid` by streaming its file range at completion (SB-10).
    Stub { size: u64 },
}

impl FileTail {
    /// A new tail for `path` starting at `offset`, recording its `(dev, ino)`
    /// so a later replacement resets the offset (SB-11). `None` when the file
    /// cannot be read: a metadata failure skips the tail rather than recording
    /// `(0, 0)` and replaying the whole file as a replaced one.
    fn new(path: PathBuf, offset: u64) -> Option<Self> {
        let meta = std::fs::metadata(&path).ok()?;
        let (dev, ino) = file_id(&meta);
        Some(Self {
            path,
            offset,
            torn: Vec::new(),
            torn_len: 0,
            dev,
            ino,
        })
    }
}

/// The `(dev, ino)` of a file's metadata, the identity that survives a rename.
fn file_id(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// Read `[start, start + max)` of `path`, or to EOF, whichever is first.
fn read_range(path: &Path, start: u64, max: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(max).read_to_end(&mut buf)?;
    Ok(buf)
}

/// One past the last newline at or before `len` in `path`: the first byte of
/// the line containing `len`, so a file first seen mid-line starts at that
/// line's head, never mid-line (SB-11). The scan reads a bounded tail window.
fn back_to_newline(path: &Path, len: u64) -> u64 {
    let window = (RECORD_LIMIT as u64).min(len);
    let start = len - window;
    let Ok(bytes) = read_range(path, start, window) else {
        return 0;
    };
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(nl) => start + nl as u64 + 1,
        None => 0,
    }
}

/// Read the complete lines of `tail`'s file newly written past `tail`,
/// returning each with its byte offset and advancing `tail` to the new torn
/// head. The read is bounded: a torn line's head is retained once (capped at
/// [`RECORD_LIMIT`]) and a wake reads only the bytes past it, so a growing torn
/// line is never re-read each wake (SB-10).
fn tail_file(tail: &mut FileTail) -> Vec<(u64, RelayedLine)> {
    let mut lines = Vec::new();
    let meta = match std::fs::metadata(&tail.path) {
        Ok(meta) => meta,
        Err(_) => return lines,
    };
    let id = file_id(&meta);
    if id != (tail.dev, tail.ino) {
        tail.dev = id.0;
        tail.ino = id.1;
        tail.offset = 0;
        tail.torn.clear();
        tail.torn_len = 0;
    }
    let len = meta.len();
    if tail.offset > len || tail.offset + tail.torn_len > len {
        // The file shrank below the torn head: start over at the new end.
        tail.offset = tail.offset.min(len);
        tail.torn.clear();
        tail.torn_len = 0;
    }
    let start = tail.offset + tail.torn_len;
    if start > len {
        return lines;
    }
    // Read the new bytes past the retained head to the file's end: complete
    // lines (however long) relay, and the retained torn head is capped below so
    // a growing torn line is never buffered past [`RECORD_LIMIT`] (SB-10).
    let Ok(buf) = read_range(&tail.path, start, len - start) else {
        return lines;
    };

    let rest = if tail.torn_len > 0 {
        if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            // The pending torn head completes at the first newline.
            let size = tail.torn_len + nl as u64;
            if size > RECORD_LIMIT as u64 {
                // The line outgrew the bound while torn: decide its `uuid`
                // exactly now, by streaming its file range (SB-10). The
                // retained head is unneeded either way.
                std::mem::take(&mut tail.torn);
                if range_has_uuid(&tail.path, tail.offset, size) {
                    lines.push((tail.offset, RelayedLine::Stub { size }));
                }
            } else {
                let mut full = std::mem::take(&mut tail.torn);
                full.extend_from_slice(&buf[..nl]);
                lines.push((tail.offset, RelayedLine::Record(full)));
            }
            tail.offset += size + 1;
            tail.torn_len = 0;
            &buf[nl + 1..]
        } else {
            // Still torn: retain the head capped at [`RECORD_LIMIT`], count the
            // rest so the stub's `size` is right when it completes (SB-10).
            let room = RECORD_LIMIT.saturating_sub(tail.torn.len());
            tail.torn.extend_from_slice(&buf[..room.min(buf.len())]);
            tail.torn_len += buf.len() as u64;
            return lines;
        }
    } else {
        &buf[..]
    };

    let mut pos = 0usize;
    while let Some(nl) = rest[pos..].iter().position(|&b| b == b'\n') {
        let end = pos + nl;
        lines.push((tail.offset, RelayedLine::Record(rest[pos..end].to_vec())));
        tail.offset += (nl + 1) as u64;
        pos = end + 1;
    }
    let torn_rest = &rest[pos..];
    tail.torn = torn_rest[..RECORD_LIMIT.min(torn_rest.len())].to_vec();
    tail.torn_len = torn_rest.len() as u64;
    lines
}

/// A typed partial parse that decides a line's `uuid` without building a tree
/// (SB-10). `IgnoredAny` consumes the value, whatever its shape.
#[derive(serde::Deserialize)]
struct UuidOnly {
    uuid: Option<serde::de::IgnoredAny>,
}

/// The frame one complete line relays, or `None` when it relays nothing: a
/// record carrying a `uuid` goes out as the history route's `{offset, record}`,
/// one past the bound as a stub naming its offset and size (SB-10, SB-11). A
/// [`RelayedLine::Stub`] was already decided to carry a `uuid` at completion.
fn record_payload(
    session: &str,
    agent_id: Option<&str>,
    offset: u64,
    line: RelayedLine,
) -> Option<Value> {
    match line {
        RelayedLine::Record(line) => {
            if line.len() > RECORD_LIMIT {
                return has_uuid(&line).then(|| {
                    json!({"session": session, "agent_id": agent_id, "offset": offset, "size": line.len(), "truncated": true})
                });
            }
            let record = serde_json::from_slice::<Value>(&line).ok()?;
            record.get("uuid")?;
            Some(
                json!({"session": session, "agent_id": agent_id, "offset": offset, "record": record}),
            )
        }
        RelayedLine::Stub { size } => Some(json!({
            "session": session,
            "agent_id": agent_id,
            "offset": offset,
            "size": size,
            "truncated": true,
        })),
    }
}

/// Whether a complete line carries a `uuid`, decided with a typed partial
/// struct that builds no tree (SB-10).
fn has_uuid(line: &[u8]) -> bool {
    serde_json::from_slice::<UuidOnly>(line)
        .map(|only| only.uuid.is_some())
        .unwrap_or(false)
}

/// Whether the `[offset, offset + size)` byte range of `path` is one JSON line
/// carrying a `uuid`: the torn-oversize path streams the range instead of
/// scanning a retained prefix, so a `uuid` after the bulky `message`/
/// `attachment` keys still reads, and a nested `"uuid"` inside the content
/// does not false-positive (SB-10).
fn range_has_uuid(path: &Path, offset: u64, size: u64) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    serde_json::from_reader::<_, UuidOnly>(file.take(size))
        .map(|only| only.uuid.is_some())
        .unwrap_or(false)
}

/// The session's `subagents/` dir, next to the main transcript.
fn subagents_dir(main_path: &Path, session: &str) -> PathBuf {
    main_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(session)
        .join("subagents")
}

/// The subagent files under the session's `subagents/` dir that exist now, by
/// agent stem, with their length: a file present at registration starts at its
/// length; one created after starts at 0 (SB-11).
fn snapshot_subagents(main_path: &Path, session: &str) -> HashMap<String, u64> {
    let dir = subagents_dir(main_path, session);
    let mut snapshot = HashMap::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return snapshot;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(agent_id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("agent-"))
        else {
            continue;
        };
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        snapshot.insert(agent_id.to_string(), len);
    }
    snapshot
}

/// The `agent-<id>.jsonl` file listed under `dir` whose stem matches `stem`
/// exactly; a forged id (`../x`, `a/b`) matches no listed name (SB-11).
fn listed_subagent(dir: &Path, stem: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && path.file_stem().and_then(|s| s.to_str()) == Some(stem)
        {
            return Some(path);
        }
    }
    None
}

/// Bind the bridge socket at `path`: the dir is created 0700 and the socket
/// lands 0600, owned by the daemon alone. A path already holding a live
/// listener is refused; a refused connect proves the file stale, and only then
/// is it unlinked and re-bound (SB-1). The daemon singleton claim is the
/// caller's to hold — this bind's job is the connect probe.
pub(crate) fn bind(path: &Path) -> std::io::Result<UnixListener> {
    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path has no parent",
        )
    })?;
    crate::profile::mkdir_700(dir)?;
    match bind_0600(path) {
        Ok(listener) => Ok(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Only a refused connect proves the file stale; any other connect
            // error (a mode-000 live socket, say) refuses rather than unlink.
            match UnixStream::connect(path) {
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    "a live listener holds the bridge socket",
                )),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) =>
                {
                    std::fs::remove_file(path)?;
                    bind_0600(path)
                }
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn bind_0600(path: &Path) -> std::io::Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Serve HTTP/1.1 (`POST /event`, `GET /poll?session=<id>`,
/// `GET /wait?session=<id>&ask=<ask>`) over the socket,
/// reading the peer pid off each accepted connection. One thread per
/// connection, so a parked 20 s poll never blocks another connection's event.
pub(crate) fn spawn_server(listener: UnixListener, hub: Arc<Hub>) -> std::io::Result<Server> {
    spawn_server_with_limits(listener, hub, Limits::default())
}

/// The bridge server's join handle and, in test builds, a stop handle so a test
/// that starts a server can join its accept thread before the sandbox drops
/// (A#6). Production holds no handle: the loop runs for the daemon's life and
/// the thread is detached.
pub(crate) struct Server {
    #[cfg(test)]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    stop: TestStop,
}

/// Stops the accept loop so the server thread can be joined (A#6). Test-only:
/// production never stops the loop.
#[cfg(test)]
struct TestStop {
    flag: Arc<AtomicBool>,
    path: Option<PathBuf>,
    /// Live connection threads (spawned, not yet returned): `stop` waits for
    /// this to reach zero before the sandbox drops (A#2).
    conns: Arc<AtomicUsize>,
}

/// How long `stop` waits for in-flight connection threads to finish. One
/// thread lives at most a parked poll's [`POLL_WAIT`] (or a request read plus
/// answer write in production), so 30 s covers every injected test limit with
/// margin. A bound, never a join-forever: a thread that outlives it is left
/// detached rather than hanging the test.
#[cfg(test)]
const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Releases one live-connection count when a connection thread ends, panic
/// included — `stop` waits on this count reaching zero (A#2). The accept loop
/// increments before spawning, so the count never under-reports a thread that
/// was spawned but has not yet run.
struct ConnDone<'a>(&'a AtomicUsize);

impl Drop for ConnDone<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
impl Server {
    /// Signal the accept loop and join it and its connection threads. Panics
    /// when the self-connect that must wake the accept loop fails: without the
    /// wake the join would hang, so the loud failure names the gone socket
    /// instead (A#2).
    pub(crate) fn stop(mut self) {
        self.stop_impl(false);
    }

    /// The stop machinery shared with [`Drop`]: `from_drop` keeps it silent —
    /// a panic during unwind would abort — and best-effort where the explicit
    /// `stop` would panic.
    fn stop_impl(&mut self, from_drop: bool) {
        let Some(thread) = self.thread.take() else {
            return; // already stopped
        };
        self.stop.flag.store(true, Ordering::Relaxed);
        // One self-connect wakes `incoming()` out of its accept, so the loop
        // observes the flag and breaks; the connection is never read. A failed
        // connect means the loop cannot be woken, so the join would hang.
        let woke = match &self.stop.path {
            Some(path) => UnixStream::connect(path).is_ok(),
            None => false,
        };
        if !woke {
            let reason = match &self.stop.path {
                Some(path) => format!("the socket at {} is gone or unreachable", path.display()),
                None => "the listener has no path".to_string(),
            };
            if from_drop {
                // Cannot wake the loop; dropping `thread` detaches it rather
                // than joining forever. Say so, but never panic during unwind.
                logline!("clauth bridge: server stop could not wake the accept loop: {reason}");
                return;
            }
            panic!("bridge server stop could not wake the accept loop: {reason}");
        }
        let _ = thread.join();
        // Wait for the in-flight connection threads to finish, bounded (A#2).
        let deadline = Instant::now() + STOP_JOIN_TIMEOUT;
        while self.stop.conns.load(Ordering::Relaxed) != 0 {
            if Instant::now() >= deadline {
                // A thread still running past the bound is left detached. The
                // explicit stop fails loudly naming the count; the Drop path,
                // already unwinding, logs it instead.
                let count = self.stop.conns.load(Ordering::Relaxed);
                if from_drop {
                    logline!("clauth bridge: server stop left {count} live connection(s)");
                    return;
                }
                panic!("bridge server stop timed out with {count} live connection(s)");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
impl Drop for Server {
    /// Run on the panic path too: a failing assertion must still stop the
    /// server before the sandbox drops (B#3). Never panics here.
    fn drop(&mut self) {
        self.stop_impl(true);
    }
}

/// The same server over injected [`Limits`], so a test drives a deadline in
/// milliseconds rather than minutes.
fn spawn_server_with_limits(
    listener: UnixListener,
    hub: Arc<Hub>,
    limits: Limits,
) -> std::io::Result<Server> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let accept_flag = Arc::clone(&stop_flag);
    let conns = Arc::new(AtomicUsize::new(0));
    #[cfg(test)]
    let conns_stop = Arc::clone(&conns);
    #[cfg(test)]
    let path = listener
        .local_addr()
        .ok()
        .and_then(|addr| addr.as_pathname().map(PathBuf::from));
    let spawned = std::thread::Builder::new()
        .name("clauth-bridge".to_string())
        .spawn(move || {
            let events = Arc::new(AtomicUsize::new(0));
            let parked = Arc::new(AtomicUsize::new(0));
            for conn in listener.incoming() {
                if accept_flag.load(Ordering::Relaxed) {
                    break;
                }
                let stream = match conn {
                    Ok(stream) => stream,
                    Err(e) => {
                        logline!("clauth bridge: accept failed: {e}");
                        std::thread::sleep(ACCEPT_BACKOFF);
                        continue;
                    }
                };
                // Claim the event slot in the accept loop, BEFORE spawning the
                // per-connection thread (A#4): a reconnect storm is bounded by
                // the cap, never by thread-spawn failure. The thread re-wraps
                // the claim in a [`Slot`] so every exit path releases it.
                let Some(stream) = claim_event(stream, &events, limits) else {
                    continue;
                };
                let hub = Arc::clone(&hub);
                let events_conn = Arc::clone(&events);
                let parked = Arc::clone(&parked);
                let conns_conn = Arc::clone(&conns);
                // Count the connection before the spawn so `stop` never joins
                // past a thread that was spawned but has not yet run; the
                // thread's `ConnDone` releases it however it ends.
                conns.fetch_add(1, Ordering::Relaxed);
                if std::thread::Builder::new()
                    .name("clauth-bridge-conn".to_string())
                    .spawn(move || {
                        let _conn = ConnDone(&conns_conn);
                        let event = Slot(&events_conn);
                        serve(stream, &hub, event, &parked, limits);
                    })
                    .is_err()
                {
                    // The claim was made in the accept loop; a failed spawn never
                    // ran the `Slot` or `ConnDone` guards, so release both here
                    // (A#4).
                    events.fetch_sub(1, Ordering::Relaxed);
                    conns.fetch_sub(1, Ordering::Relaxed);
                    logline!("clauth bridge: failed to spawn a connection thread");
                }
            }
        });
    #[cfg(not(test))]
    let _ = spawned?;
    #[cfg(test)]
    let thread = spawned?;
    Ok(Server {
        #[cfg(test)]
        thread: Some(thread),
        #[cfg(test)]
        stop: TestStop {
            flag: stop_flag,
            path,
            conns: conns_stop,
        },
    })
}

/// Claim one event-budget slot, refusing the connection with a 503 and one log
/// line when the budget is full. The accept loop calls this BEFORE spawning a
/// per-connection thread (A#4); the stream is only handed to a thread when the
/// slot is held.
fn claim_event(mut stream: UnixStream, events: &AtomicUsize, limits: Limits) -> Option<UnixStream> {
    if events.fetch_add(1, Ordering::Relaxed) >= MAX_EVENT_CONNECTIONS {
        events.fetch_sub(1, Ordering::Relaxed);
        logline!(
            "clauth bridge: refused a connection: {MAX_EVENT_CONNECTIONS} concurrent event connections"
        );
        let _ = stream.set_write_timeout(Some(limits.write_timeout));
        write_response(&mut stream, 503, &error_value("busy"));
        None
    } else {
        Some(stream)
    }
}

fn serve(
    mut stream: UnixStream,
    hub: &Arc<Hub>,
    event: Slot<'_>,
    parked: &AtomicUsize,
    limits: Limits,
) {
    // The write bound applies to every answer, the budget refusals included, so
    // a peer that never reads cannot hold the thread in `write!` (A#3).
    if stream
        .set_write_timeout(Some(limits.write_timeout))
        .is_err()
    {
        return;
    }
    let Some(pid) = peer_pid(&stream) else {
        write_response(&mut stream, 403, &error_value("unknown_peer"));
        return;
    };
    let request = match read_request(&mut stream, Instant::now() + limits.request_deadline) {
        Err(ReadError::Eof) => return,
        Err(ReadError::HeadTooLarge) => {
            logline!("clauth bridge: peer {pid} refused: request head over the cap");
            write_response(&mut stream, 400, &error_value("bad_request"));
            return;
        }
        Err(ReadError::Chunked) => {
            logline!("clauth bridge: peer {pid} refused: chunked transfer encoding");
            write_response(&mut stream, 400, &error_value("bad_request"));
            return;
        }
        Err(ReadError::BodyTooLarge(len)) => {
            logline!("clauth bridge: peer {pid} refused: body_len={len}");
            write_response(&mut stream, 413, &error_value("body_too_large"));
            return;
        }
        Err(ReadError::Deadline) => {
            logline!("clauth bridge: peer {pid} refused: request deadline exceeded");
            write_response(&mut stream, 503, &error_value("busy"));
            return;
        }
        Err(ReadError::Malformed) => {
            logline!("clauth bridge: peer {pid} refused: malformed request");
            write_response(&mut stream, 400, &error_value("bad_request"));
            return;
        }
        Ok(request) => request,
    };
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/event") => {
            let (status, answer) = hub.event(pid, &request.body);
            write_response(&mut stream, status, &answer);
        }
        ("GET", path) if path.starts_with("/poll") => {
            let session = parse_poll_session(path).unwrap_or_default();
            let announced = Announced::from_poll(path);
            // Leave the event budget before parking: a parked poll holds the
            // poll budget, never an event slot (SB-10).
            drop(event);
            if parked.fetch_add(1, Ordering::Relaxed) >= MAX_PARKED_POLLS {
                parked.fetch_sub(1, Ordering::Relaxed);
                logline!("clauth bridge: refused a poll: {MAX_PARKED_POLLS} parked polls");
                write_response(&mut stream, 503, &error_value("busy"));
                return;
            }
            let _poll_slot = Slot(parked);
            let PollAnswer {
                status,
                body,
                drained,
                listing,
            } = hub.poll_announced(pid, session, POLL_WAIT, announced);
            // `written` only means the kernel took the bytes, not that the mod
            // processed them: a mod that closes after a short buffered answer
            // loses those commands, and a failed write settling after a newer
            // poll delivered newer commands requeues the older ones behind them
            // (order holds within the queue, not across that race). An
            // application-level ack per applied command would close both; an
            // answer to a mod declaring answer receipts has one (`Hub::answer`),
            // and so does every stop (`Hub::stop_run`).
            let written = write_response(&mut stream, status, &body);
            if !written && let Some(listing) = listing {
                hub.unlist(&listing);
            }
            match drained {
                // A failed write never delivered them: put them back at the
                // front for the next poll, in order (A#1).
                Some(drained) if !written => hub.requeue(drained),
                Some(drained) => hub.consume(drained),
                None => {}
            }
        }
        ("GET", path) if path.starts_with("/wait") => {
            let Some((session, ask)) = parse_wait_query(path) else {
                write_response(&mut stream, 400, &error_value("bad_request"));
                return;
            };
            // Leave the event budget before parking, exactly as a poll does: a
            // parked wait holds the poll budget, never an event slot (SB-10).
            drop(event);
            if parked.fetch_add(1, Ordering::Relaxed) >= MAX_PARKED_POLLS {
                parked.fetch_sub(1, Ordering::Relaxed);
                logline!("clauth bridge: refused a wait: {MAX_PARKED_POLLS} parked polls");
                write_response(&mut stream, 503, &error_value("busy"));
                return;
            }
            let _wait_slot = Slot(parked);
            let (status, body) = hub.wait_ask(pid, session, ask, POLL_WAIT);
            let _ = write_response(&mut stream, status, &body);
        }
        _ => {
            write_response(&mut stream, 404, &error_value("not_found"));
        }
    }
}

/// The peer pid of an accepted bridge connection: `SO_PEERCRED` on linux,
/// `LOCAL_PEERPID` on macOS. `None` only when the kernel refuses to say, which
/// reads as an unknown peer rather than trusting any id off the wire.
#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    #[allow(unsafe_code)]
    // SAFETY: `getsockopt` copies the kernel's credential for this live socket
    // into `cred`, which we own and whose size `len` names; the fd is open and
    // belongs to `stream`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    (rc == 0).then_some(cred.pid as u32)
}

#[cfg(target_os = "macos")]
fn peer_pid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    #[allow(unsafe_code)]
    // SAFETY: `getsockopt` copies the kernel's peer pid for this live socket
    // into a `pid_t` we own; the length is that type's, and the fd is open.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            &mut pid as *mut libc::pid_t as *mut libc::c_void,
            &mut len,
        )
    };
    (rc == 0).then_some(pid as u32)
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

/// Why [`read_request`] could not produce a [`Request`].
#[derive(Debug)]
enum ReadError {
    /// The peer closed cleanly before a request completed: nothing to answer.
    Eof,
    /// The head grew past [`MAX_HEAD_BYTES`].
    HeadTooLarge,
    /// `Transfer-Encoding` was present: chunked is refused, not implemented.
    Chunked,
    /// `Content-Length` named a body past [`BODY_LIMIT`], decided before the
    /// body is read (SB-10).
    BodyTooLarge(usize),
    /// The whole request outlived its deadline (a trickling peer), not one read.
    Deadline,
    /// Truncated, unreadable, or self-contradictory.
    Malformed,
}

/// One deadline-bounded read. The socket's timeout is re-armed to the remaining
/// budget before every read, so the WHOLE request — head and body — is bounded
/// by `deadline`, never a per-read window a trickling peer can reset (SB-10).
fn read_chunk(
    stream: &mut UnixStream,
    deadline: Instant,
    tmp: &mut [u8; 4096],
) -> Result<usize, ReadError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ReadError::Deadline);
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_| ReadError::Malformed)?;
    stream.read(tmp).map_err(|e| {
        if matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ) {
            ReadError::Deadline
        } else {
            ReadError::Malformed
        }
    })
}

/// Read one request: the head through `\r\n\r\n` bounded by [`MAX_HEAD_BYTES`],
/// a case-insensitive `Content-Length`, then exactly that many body bytes, all
/// under one wall-clock `deadline`. A body past [`BODY_LIMIT`] is refused from
/// the header alone, before any of it is read (SB-10); chunked is refused
/// outright.
fn read_request(stream: &mut UnixStream, deadline: Instant) -> Result<Request, ReadError> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_HEAD_BYTES {
            return Err(ReadError::HeadTooLarge);
        }
        let n = read_chunk(stream, deadline, &mut tmp)?;
        if n == 0 {
            return Err(ReadError::Eof);
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(ReadError::Malformed)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(ReadError::Malformed)?.to_string();
    let path = parts.next().ok_or(ReadError::Malformed)?.to_string();
    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(ReadError::Malformed);
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(ReadError::Chunked);
        }
        if name.eq_ignore_ascii_case("content-length") {
            // `1*DIGIT` only (RFC 9110 §8.6), so a repeated header that
            // disagrees is a hard error rather than a second reading of where
            // one message ends.
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ReadError::Malformed);
            }
            let parsed: usize = value.parse().map_err(|_| ReadError::Malformed)?;
            if content_length.is_some_and(|seen| seen != parsed) {
                return Err(ReadError::Malformed);
            }
            content_length = Some(parsed);
        }
    }
    let content_length = content_length.unwrap_or(0);
    if content_length > BODY_LIMIT {
        return Err(ReadError::BodyTooLarge(content_length));
    }
    let body_start = head_end + 4;
    while buf.len() < body_start + content_length {
        let n = read_chunk(stream, deadline, &mut tmp)?;
        if n == 0 {
            return Err(ReadError::Malformed);
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[body_start..body_start + content_length].to_vec();
    Ok(Request { method, path, body })
}

/// The value of the first `key=value` pair for `key` in a path's query, none
/// when no such pair exists; a pair with no `=` or an empty trailing pair is
/// skipped rather than refusing the query.
fn query_param<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    let query = path.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (pair_key, value) = pair.split_once('=')?;
        (pair_key == key).then_some(value)
    })
}

fn parse_poll_session(path: &str) -> Option<&str> {
    query_param(path, "session")
}

/// What a poll's query announces about its mod: the mod sends all of it on
/// every poll, so a restarted daemon that first meets a live mod by its poll
/// still learns it.
struct Announced {
    /// `prompt_reports=1`: the mod reports each prompt's outcome.
    prompt_reports: bool,
    /// `caps=<name>,<name>`: the capabilities the mod declares, known names
    /// only; none when the query carries no `caps`.
    caps: BTreeSet<Cap>,
    /// `load=<n>`: the module load that sent the poll ([`Loads`]); none when
    /// the query carries no `load` or one that is not a decimal `u64`.
    load: Option<u64>,
    /// `turn=<id>&agents=<agent_id>:<turn>,…`: the mod's open turns, `None`
    /// for a poll of a mod that does not report them (a query with no `turn`
    /// key), which changes neither the instance's `turn` nor its `agents`.
    turns: Option<OpenTurns>,
}

impl Announced {
    fn from_poll(path: &str) -> Self {
        Self {
            prompt_reports: query_param(path, "prompt_reports") == Some("1"),
            caps: Cap::set_of(
                query_param(path, "caps")
                    .into_iter()
                    .flat_map(|names| names.split(',')),
            ),
            // Digits only: `u64`'s parse also takes a leading `+`.
            load: query_param(path, "load")
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse().ok()),
            turns: OpenTurns::from_poll(path),
        }
    }
}

/// The open turns a poll reports: the main loop's open turn id, if one runs,
/// and each subagent with an open turn, in the mod's order.
#[derive(Debug, Default)]
struct OpenTurns {
    main: Option<String>,
    agents: Vec<(String, String)>,
}

impl OpenTurns {
    /// The open turns `path` reports, `None` when its query carries no `turn`
    /// key (a mod older than the poll's open-turn fields). An empty `turn`
    /// value is no open main turn, and so is one that does not percent-decode.
    /// Each `agents` entry is `<agent_id>:<turn>` with both sides
    /// percent-encoded: an entry with no `:`, an empty side, a side that is
    /// not a percent-encoded UTF-8 string, or one past
    /// [`MAX_OPEN_AGENT_TURNS`] is skipped, never a refused poll. A repeated
    /// agent id replaces its turn where it first listed, as the event path's
    /// re-start does.
    fn from_poll(path: &str) -> Option<Self> {
        let turn = query_param(path, "turn")?;
        let main = decoded_side(turn);
        let mut agents: Vec<(String, String)> = Vec::new();
        for entry in query_param(path, "agents")
            .into_iter()
            .flat_map(|list| list.split(','))
        {
            let Some((agent_id, turn)) = entry.split_once(':') else {
                continue;
            };
            let (Some(agent_id), Some(turn)) = (decoded_side(agent_id), decoded_side(turn)) else {
                continue;
            };
            if let Some((_, open)) = agents
                .iter_mut()
                .find(|(id, _)| id.as_str() == agent_id.as_str())
            {
                *open = turn;
            } else if agents.len() < MAX_OPEN_AGENT_TURNS {
                agents.push((agent_id, turn));
            }
        }
        Some(Self { main, agents })
    }
}

/// One percent-encoded side of an `agents` entry, or `None` for an empty one
/// or one that is not a percent-encoded UTF-8 string: the mod encodes each
/// side with `encodeURIComponent`, so anything else is a peer's malformed
/// entry, skipped rather than stored.
fn decoded_side(text: &str) -> Option<String> {
    let bytes = percent_decode_bytes(text, false, Malformed::Refuse)?;
    String::from_utf8(bytes)
        .ok()
        .filter(|side| !side.is_empty())
}

/// The `session` and `ask` of a `GET /wait` query, both required — a missing
/// one reads as `400 bad_request`, never a default that could wait on the wrong
/// ask.
fn parse_wait_query(path: &str) -> Option<(&str, &str)> {
    Some((query_param(path, "session")?, query_param(path, "ask")?))
}

fn write_response(stream: &mut UnixStream, status: u16, body: &Value) -> bool {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .is_ok()
}

/// The production resolver: reads the peer pid's Claude Code session record
/// under the config dir the peer's `live_sessions` row joins (else `~/.claude`)
/// and verifies the record belongs to a live peer: `procStart` against
/// `/proc/<pid>/stat` field 22 on linux, liveness on macOS.
pub(crate) fn production_resolver() -> PeerResolver {
    Box::new(|pid| {
        let dir = session_config_dir_for(pid)?;
        let record = crate::session_record::session_record(&dir.join("sessions"), pid)?;
        // The record must belong to a live process. On linux its `procStart`
        // must equal field 22 of `/proc/<pid>/stat` (measured equal), so a
        // stale record a recycled pid left reads as unknown. On macOS the pid
        // must be alive: the `procStart` form there is unmeasured, so nothing
        // compares it and a recycled pid stays undetectable until it is
        // measured, while a dead peer's lingering record (an unclean exit
        // leaves it) reads as unknown too.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !crate::session_record::process_matches_record(pid, &record) {
            return None;
        }
        Some(Instance {
            session_id: record.session_id,
            proc_start: record.proc_start,
        })
    })
}

/// Bind `~/.clauth/bridge.sock` and serve it, returning the hub for the
/// [`ApiContext`]. A bind or spawn failure logs one line naming the path and
/// why, and the daemon runs on with no bridge (`None`) — rotation and fallback
/// never stop for it (SB-1). A `--standby` daemon never reaches this before it
/// takes over: `serve_prepared` runs only below the singleton claim and a
/// promotion.
pub(crate) fn start() -> Option<Arc<Hub>> {
    let hub = Hub::new(true, production_resolver());
    spawn_sweep(&hub);
    let path = match crate::profile::clauth_dir() {
        Ok(dir) => dir.join("bridge.sock"),
        Err(e) => {
            logline!("clauth daemon: no mod bridge: {e:#}");
            return None;
        }
    };
    let listener = match bind(&path) {
        Ok(listener) => listener,
        Err(e) => {
            logline!("clauth daemon: no mod bridge on {}: {e}", path.display());
            return None;
        }
    };
    match spawn_server(listener, Arc::clone(&hub)) {
        Ok(_server) => Some(hub),
        Err(e) => {
            logline!("clauth daemon: no mod bridge: failed to spawn the bridge server: {e}");
            None
        }
    }
}

/// The periodic silence sweep, detached for the daemon's life: a `Weak` handle
/// so the thread never keeps the hub alive past its last owner, and the sweep
/// closes silent instances near the bound, not at the next interaction (SB-13),
/// and drops kept prompts whose process is gone or whose pid's record moved
/// ([`Hub::sweep`]).
fn spawn_sweep(hub: &Arc<Hub>) {
    let weak = Arc::downgrade(hub);
    let spawned = std::thread::Builder::new()
        .name("clauth-bridge-sweep".to_string())
        .spawn(move || {
            loop {
                std::thread::sleep(SWEEP_INTERVAL);
                let Some(hub) = weak.upgrade() else {
                    break;
                };
                hub.sweep();
            }
        });
    if let Err(e) = spawned {
        logline!(
            "clauth bridge: failed to start the sweep ({e}); silent sessions close on the next interaction"
        );
    }
}

/// The `live_sessions` row the peer pid joins to, by the same membership
/// [`session_config_dir_for`] uses: the peer itself, else its direct parent
/// when that parent is a `clauth start`/`resume` (SB-5).
fn session_row_for(pid: u32) -> Option<crate::live_sessions::LiveSession> {
    let rows = crate::live_sessions::list();
    let newest = crate::daemon::api::panes::newest_per_pid(&rows);
    newest
        .iter()
        .find(|row| row.pid == pid)
        .map(|row| (*row).clone())
        .or_else(|| {
            let parent = crate::session_record::parent_pid(pid)?;
            if !is_clauth_launch(parent) {
                return None;
            }
            newest
                .iter()
                .find(|row| row.pid == parent)
                .map(|row| (*row).clone())
        })
}

/// The config dir the peer's session reads: the runtime tree of the
/// `live_sessions` row whose pid is the peer itself (a delegate's row carries
/// the claude pid), else the peer's direct parent when that parent is a
/// `clauth start`/`resume`; `~/.claude` when no row joins (SB-3, SB-5).
///
/// A background row resolves to the account's fixed `runtime-bg`, never the
/// per-session trees: the launcher's session record and the daemon's watchdog
/// both write through that one tree.
fn session_config_dir_for(pid: u32) -> Option<PathBuf> {
    match session_row_for(pid) {
        Some(row) => {
            let profile = crate::profile::ProfileName::from(row.start_profile.as_str());
            if row.background {
                return crate::runtime::background_runtime_tree(&profile).ok();
            }
            crate::runtime::session_sessions_tree(&row.start_profile, row.isolated, &row.session_id)
        }
        None => crate::profile::claude_dir().ok(),
    }
}

// Test seam for the SB-5 parent arm: the production check reads
// `/proc/<pid>/cmdline` for a binary literally named `clauth`, which a test
// cannot stage without a second binary. [`LaunchOverride`] declares one pid a
// launch for the calling thread's duration; each test drives its own resolver
// call on its own thread.
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static LAUNCH_OVERRIDE: std::cell::RefCell<std::collections::HashSet<u32>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) struct LaunchOverride {
    pid: u32,
}

#[cfg(all(test, target_os = "linux"))]
impl LaunchOverride {
    pub(crate) fn pose(pid: u32) -> Self {
        LAUNCH_OVERRIDE.with(|set| {
            set.borrow_mut().insert(pid);
        });
        Self { pid }
    }
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for LaunchOverride {
    fn drop(&mut self) {
        LAUNCH_OVERRIDE.with(|set| {
            set.borrow_mut().remove(&self.pid);
        });
    }
}

#[cfg(target_os = "linux")]
fn is_clauth_launch(pid: u32) -> bool {
    #[cfg(test)]
    if LAUNCH_OVERRIDE.with(|set| set.borrow().contains(&pid)) {
        return true;
    }
    use std::os::unix::ffi::OsStrExt;
    let Some(argv) = crate::runtime::process_argv(pid) else {
        return false;
    };
    let [argv0, argv1, ..] = argv.as_slice() else {
        return false;
    };
    let name = Path::new(std::ffi::OsStr::from_bytes(argv0)).file_name();
    name == Some(std::ffi::OsStr::new("clauth")) && matches!(argv1.as_slice(), b"start" | b"resume")
}

#[cfg(target_os = "macos")]
fn is_clauth_launch(pid: u32) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    #[allow(unsafe_code)]
    // SAFETY: `proc_pidpath` copies the executable path for `pid` into `buf`,
    // which we own; the return is the byte length, 0 on failure.
    let rc = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len() as u32,
        )
    };
    if rc <= 0 {
        return false;
    }
    let path = Path::new(std::ffi::OsStr::from_bytes(&buf[..rc as usize]));
    // The executable alone is readable here (proc_pidpath gives no argv), so a
    // `clauth` whose second argument is not `start`/`resume` still reads as a
    // launch: the argv check is unmeasured on macOS.
    path.file_name() == Some(std::ffi::OsStr::new("clauth"))
}

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_extra.rs"]
mod extra_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_fix.rs"]
mod fix_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_fix2.rs"]
mod fix2_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_frames.rs"]
mod frames_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_wait.rs"]
mod wait_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_prompts.rs"]
mod prompts_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_loads.rs"]
mod loads_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_kept.rs"]
mod kept_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_receipts.rs"]
mod receipts_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_agents.rs"]
mod agents_tests;

#[cfg(test)]
#[path = "../../tests/inline/daemon_bridge_files.rs"]
mod files_tests;
