//! `GET /api/v1/agents` and `POST /api/v1/agents/{id}/stop` — the subagents and
//! delegates of every session, running ones first, and the stop of one.
//!
//! A subagent is its transcript under a session's directory plus the meta file
//! Claude Code keeps beside it, and reads `running` only while the mod bridge
//! holds an open turn of it: nothing on disk proves one is still going. A
//! delegate is its record in clauth's job store, or the ledger a collected one
//! left. The listing orders both by what their names and mtimes tell, opens one
//! meta file or job record per run it examines, at most [`EXAMINED_MAX`] a
//! request, and reads a transcript only for a row it returns. A row is the
//! closed set of fields below: a job record also holds the delegate's answer,
//! which no body here carries.
//!
//! A stop looks its id up among the runs the listing serves, never on a path,
//! and goes to the one mod instance that owns the run. It answers 200 only on
//! that mod's word that the run was stopped.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[cfg(unix)]
use super::agent::{SESSION_AMBIGUOUS, SESSION_BUSY};
use super::http::{Request, Response, sanitize_for_log};
use super::routes::{ApiContext, Caller, ErrorBody};
use super::sessions::limit_param;
#[cfg(unix)]
use crate::daemon::bridge::{RunHosts, StopOutcome, StopRun};
use crate::logline::logline;
use crate::mcp::jobs::{self, JobFile, JobPhase, StoredJob, epoch_ms};
use crate::sessions::{RunHead, SessionSource, Subagent, Walked, preview_of, run_head, title_of};
use crate::usage::{epoch_secs_to_iso, ms_to_iso, now_ms};

const LIMIT_DEFAULT: usize = 50;
const LIMIT_MAX: usize = 200;
/// Meta files and job records one request opens at most. A listing cut short by
/// it answers the rows it found, and its cursor carries on.
const EXAMINED_MAX: usize = 2_000;
/// A job store up to this size is read whole on every request, so its rows sort
/// by the times their records state. In a larger one a record is only opened
/// when the listing reaches it, and its id and its file's mtime place it: the
/// same times, to the moment it took to write the file. Half of
/// [`EXAMINED_MAX`], so a request always has room to examine further runs.
const JOBS_READ_WHOLE: usize = EXAMINED_MAX / 2;
/// How long a run stays listed after it ended.
const ENDED_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// A meta file past this is not one Claude Code wrote.
const META_MAX_BYTES: u64 = 256 * 1024;
/// Cut of the model's name, in terminal cells and characters.
const MODEL_MAX_CELLS: usize = 100;

/// The fixed sentences; nothing off the wire reaches a body.
const AGENT_NOT_FOUND: &str = "no subagent or delegate in the list has that id";
const AGENT_NOT_RUNNING: &str = "that run is not running any more";
const AGENT_UNSEEN: &str = "clauth cannot tell if that run is still going; check it at the desk";
const AGENT_NOT_STOPPABLE: &str = "the session that started this run is not open with a clauth plugin that can stop it; stop it at the desk";
#[cfg(unix)]
const STOP_WITHDRAWN: &str =
    "the session's mod did not take the stop in time, so it was taken back; send it again";
#[cfg(unix)]
const STOP_UNCONFIRMED: &str =
    "the session's mod took the stop but did not confirm it in time; the run may still stop";

// Test-only ledger of the meta files and job records opened, the twin of
// `sessions::transcript_opens`.
#[cfg(test)]
thread_local! {
    static RECORD_OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Its readers are unix-only tests, so it takes their gate.
#[cfg(all(test, unix))]
pub(crate) fn record_opens() -> usize {
    RECORD_OPENS.with(std::cell::Cell::get)
}

/// Count one meta file or job record opened.
fn note_record_open() {
    #[cfg(test)]
    RECORD_OPENS.with(|count| count.set(count.get() + 1));
}

/// `GET /api/v1/agents`'s answer.
#[derive(Serialize, ToSchema)]
pub(crate) struct AgentsBody {
    ok: bool,
    /// Running ones first, the newest started first; then those that ended in
    /// the last 24 hours, the newest ended first.
    agents: Vec<AgentRow>,
    /// The `before` of the next page, `null` only when this page ends the
    /// listing. It can follow a page shorter than `limit`, an empty one
    /// included.
    #[schema(required = true)]
    next_before: Option<String>,
}

/// What kind of run a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AgentKind {
    /// A subagent Claude Code runs inside a session.
    Subagent,
    /// A Claude Code run on another account that a session started through
    /// clauth's `delegate` tool.
    Delegate,
}

/// Where a run stands. `unknown` means clauth cannot tell: a subagent with no
/// open turn on a live mod and no word on how it ended (Claude Code marked no
/// finish, as for a workflow's agents; its session has no mod; the daemon
/// restarted since it was stopped; or it runs past the 64 open subagents a mod
/// reports), or a delegate whose server died with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AgentState {
    Running,
    Done,
    Failed,
    Stopped,
    Unknown,
}

/// One subagent or delegate.
#[derive(Serialize, ToSchema)]
pub(crate) struct AgentRow {
    /// The id the stop route takes: `agent:<agent id>` or `job:<job id>`.
    /// Neither a session id nor a transcript id.
    id: String,
    kind: AgentKind,
    /// What the run was started for: a subagent's description, a delegate's
    /// first user message, redacted and cut like the session listing's
    /// previews. Where neither says, the agent type or the kind.
    title: String,
    /// The subagent's type, `null` for a delegate.
    #[schema(required = true)]
    agent_type: Option<String>,
    /// The profile the run spends, `null` when unknown.
    #[schema(required = true)]
    account: Option<String>,
    /// The model as its run names it, `null` when unknown.
    #[schema(required = true)]
    model: Option<String>,
    /// The session the run belongs to: the one that started it.
    #[schema(required = true)]
    session_id: Option<String>,
    /// That session's Claude Code name, `null` when it has none.
    #[schema(required = true)]
    session_title: Option<String>,
    state: AgentState,
    /// When the run started, ISO-8601 UTC (`+00:00`), `null` when unknown.
    #[schema(required = true)]
    started: Option<String>,
    /// When the run ended, ISO-8601 UTC, `null` while it runs. In state
    /// `unknown` it is when the run last wrote.
    #[schema(required = true)]
    ended: Option<String>,
    /// The run's own transcript, as `GET /api/v1/sessions/{id}` takes it;
    /// `null` when no store clauth reads holds it.
    #[schema(required = true)]
    transcript_id: Option<String>,
    /// Whether the stop route can stop the run now: it is running, and the
    /// session that owns it is open in one live Claude Code process whose mod
    /// declares `agent_stop`. `false` on a running one means it can only be
    /// stopped at the desk.
    can_stop: bool,
}

/// `POST /api/v1/agents/{id}/stop`'s answer once the run was stopped.
#[derive(Serialize, ToSchema)]
pub(crate) struct StopOk {
    ok: bool,
}

/// The two bands of the listing, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Band {
    Running,
    Ended,
}

impl Band {
    const fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ended => "ended",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Running, Self::Ended]
            .into_iter()
            .find(|band| band.name() == name)
    }
}

/// A run's place in the listing, the derived order being the listing's. The
/// cursor is the place of the last run a page examined, opaque to clients.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    band: Band,
    /// When the run started, or ended in the ended band, epoch ms.
    at: Reverse<u64>,
    id: String,
}

impl Place {
    fn encode(&self) -> String {
        let Self { band, at, id } = self;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(
            "{}:{}:{id}",
            band.name(),
            at.0
        ))
    }

    fn decode(text: &str) -> Option<Self> {
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(text)
            .ok()?;
        let raw = String::from_utf8(raw).ok()?;
        let (band, rest) = raw.split_once(':')?;
        let (at, id) = rest.split_once(':')?;
        Some(Self {
            band: Band::from_name(band)?,
            at: Reverse(at.parse().ok()?),
            id: id.to_string(),
        })
    }
}

/// The meta file's keys a row shows. Every other key is dropped here.
#[derive(Debug, Default, Deserialize)]
struct Meta {
    description: Option<String>,
    #[serde(rename = "agentType")]
    agent_type: Option<String>,
    model: Option<String>,
    finished: Option<serde_json::Value>,
}

impl Meta {
    /// The meta file at `path`. An absent one names nothing; `None` is one that
    /// cannot be read or does not parse.
    fn read(path: &Path) -> Option<Self> {
        note_record_open();
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Self::default()),
            Err(_) => return None,
        };
        let mut bytes = Vec::new();
        file.take(META_MAX_BYTES).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn is_finished(&self) -> bool {
        !matches!(
            self.finished,
            None | Some(serde_json::Value::Null | serde_json::Value::Bool(false))
        )
    }

    /// The row's title, which the follow-up prompt quotes too.
    fn title(&self) -> String {
        self.description
            .as_deref()
            .and_then(preview_of)
            .or_else(|| self.agent_type.as_deref().and_then(preview_of))
            .unwrap_or_else(|| "subagent".to_string())
    }
}

/// A run the listing may hold, placed before its record is opened.
struct Candidate<'a> {
    place: Place,
    source: Source<'a>,
}

enum Source<'a> {
    Subagent {
        walked: &'a Walked,
        run: Subagent<'a>,
        is_open: bool,
    },
    Job(JobFile),
    /// A delegate of a store read whole.
    ReadJob(Box<StoredJob>),
}

/// A run the listing holds, its record read.
struct Found<'a> {
    id: String,
    state: AgentState,
    /// Epoch ms, `None` while it runs.
    ended: Option<u64>,
    run: Run<'a>,
}

enum Run<'a> {
    Subagent {
        walked: &'a Walked,
        run: Subagent<'a>,
        meta: Meta,
    },
    Delegate(Box<StoredJob>),
}

impl Found<'_> {
    fn delegate(id: String, job: Box<StoredJob>) -> Self {
        let phase = job.phase();
        Self {
            id,
            state: delegate_state(phase, &job),
            ended: (!phase.is_live()).then_some(job.anchor),
            run: Run::Delegate(job),
        }
    }

    /// The session the run belongs to, `None` for a delegate whose record names
    /// none, and the claude process that started it, `0` where unknown.
    fn owner(&self) -> (Option<&str>, u32) {
        match &self.run {
            Run::Subagent { run, .. } => (Some(run.session_id), 0),
            Run::Delegate(job) => (job.record.host_session.as_deref(), job.record.host_pid),
        }
    }
}

/// A delegate's state off the phase every surface reads.
fn delegate_state(phase: JobPhase, job: &StoredJob) -> AgentState {
    match phase {
        JobPhase::Running | JobPhase::Blocking => AgentState::Running,
        JobPhase::Stopped => AgentState::Stopped,
        JobPhase::Orphaned => AgentState::Unknown,
        JobPhase::Done if job.record.was_cancelled() => AgentState::Stopped,
        JobPhase::Done if crate::mcp::done_job_failed(&job.record) => AgentState::Failed,
        JobPhase::Done => AgentState::Done,
    }
}

/// Windows has no mod bridge: no turn is known open or aborted, and no run can
/// be stopped.
#[cfg(not(unix))]
struct RunHosts;

#[cfg(not(unix))]
impl RunHosts {
    fn holds_turn(&self, _session: &str, _agent: &str) -> bool {
        false
    }

    fn turn_aborted(&self, _session: &str, _agent: &str) -> bool {
        false
    }

    fn can_stop(&self, _session: Option<&str>, _pid: u32) -> bool {
        false
    }
}

#[cfg(unix)]
fn run_hosts(ctx: &ApiContext) -> RunHosts {
    ctx.bridge
        .as_ref()
        .map_or_else(RunHosts::default, |hub| hub.run_hosts())
}

#[cfg(not(unix))]
fn run_hosts(_: &ApiContext) -> RunHosts {
    RunHosts
}

/// Every transcript's name and what the live mods say, at one instant.
struct Runs {
    now: u64,
    walked: Vec<Walked>,
    hosts: RunHosts,
}

impl Runs {
    fn read(ctx: &ApiContext) -> Self {
        Self {
            now: now_ms(),
            walked: crate::sessions::walk(),
            hosts: run_hosts(ctx),
        }
    }

    fn is_recent(&self, ended: u64) -> bool {
        self.now.saturating_sub(ended) <= ENDED_WINDOW_MS
    }

    /// Every run the listing may hold, or the one called `only`, unordered,
    /// with how many records placing them took.
    fn candidates(&self, only: Option<&str>) -> (Vec<Candidate<'_>>, usize) {
        let mut found = Vec::new();
        for walked in &self.walked {
            let Some(run) = walked.subagent() else {
                continue;
            };
            let is_open = self.hosts.holds_turn(run.session_id, run.agent_id);
            let written = epoch_ms(walked.updated);
            if !is_open && !self.is_recent(written) {
                continue;
            }
            let id = format!("agent:{}", run.agent_id);
            if only.is_some_and(|only| only != id) {
                continue;
            }
            // Claude Code writes the meta file as the subagent starts and again
            // as it is resumed, and not while it runs (measured 2026-12-10,
            // 2.1.341), so its mtime is the start a running one sorts by.
            let (band, at) = if is_open {
                let meta = std::fs::metadata(walked.meta_path()).and_then(|meta| meta.modified());
                (Band::Running, meta.map_or(written, epoch_ms))
            } else {
                (Band::Ended, written)
            };
            found.push(Candidate {
                place: Place {
                    band,
                    at: Reverse(at),
                    id,
                },
                source: Source::Subagent {
                    walked,
                    run,
                    is_open,
                },
            });
        }

        let mut files = jobs::files();
        let reads_whole = files.len() <= JOBS_READ_WHOLE;
        let opened = if reads_whole { files.len() } else { 0 };
        if let Some(only) = only {
            files.retain(|file| only.strip_prefix("job:") == Some(file.job_id.as_str()));
        }
        for file in files {
            let id = format!("job:{}", file.job_id);
            if !reads_whole {
                let started = file.minted_at().unwrap_or(file.written_at);
                let ended = self.is_recent(file.written_at).then_some(file.written_at);
                match ended {
                    Some(at) => {
                        found.push(Candidate {
                            place: Place {
                                band: Band::Running,
                                at: Reverse(started),
                                id: id.clone(),
                            },
                            source: Source::Job(file.clone()),
                        });
                        found.push(Candidate {
                            place: Place {
                                band: Band::Ended,
                                at: Reverse(at),
                                id,
                            },
                            source: Source::Job(file),
                        });
                    }
                    None => found.push(Candidate {
                        place: Place {
                            band: Band::Running,
                            at: Reverse(started),
                            id,
                        },
                        source: Source::Job(file),
                    }),
                }
                continue;
            }
            note_record_open();
            let Some(job) = file.read(self.now) else {
                continue;
            };
            let (band, at) = if job.phase().is_live() {
                (Band::Running, job.record.started_at)
            } else if self.is_recent(job.anchor) {
                (Band::Ended, job.anchor)
            } else {
                continue;
            };
            found.push(Candidate {
                place: Place {
                    band,
                    at: Reverse(at),
                    id,
                },
                source: Source::ReadJob(Box::new(job)),
            });
        }
        (found, opened)
    }

    /// Open `candidate`'s record. `None` for one that does not parse, for a
    /// delegate that belongs in the other band, and for one that ended before
    /// the window.
    fn examine<'a>(&self, candidate: Candidate<'a>) -> Option<Found<'a>> {
        let Candidate { place, source } = candidate;
        match source {
            Source::Subagent {
                walked,
                run,
                is_open,
            } => {
                let meta = Meta::read(&walked.meta_path())?;
                let state = if is_open {
                    AgentState::Running
                } else if meta.is_finished() {
                    AgentState::Done
                } else if self.hosts.turn_aborted(run.session_id, run.agent_id) {
                    AgentState::Stopped
                } else {
                    AgentState::Unknown
                };
                Some(Found {
                    id: place.id,
                    state,
                    ended: (!is_open).then(|| epoch_ms(walked.updated)),
                    run: Run::Subagent { walked, run, meta },
                })
            }
            Source::ReadJob(job) => Some(Found::delegate(place.id, job)),
            Source::Job(file) => {
                note_record_open();
                let found = Found::delegate(place.id, Box::new(file.read(self.now)?));
                let belongs = match found.ended {
                    None => place.band == Band::Running,
                    Some(ended) => place.band == Band::Ended && self.is_recent(ended),
                };
                belongs.then_some(found)
            }
        }
    }

    /// The run called `id`, if the listing would serve it.
    fn find(&self, id: &str) -> Option<Found<'_>> {
        let (candidates, _) = self.candidates(Some(id));
        candidates
            .into_iter()
            .find_map(|candidate| self.examine(candidate))
    }

    /// The page's rows: the transcripts they name are read here and nowhere
    /// else.
    fn rows(&self, page: Vec<Found<'_>>) -> Vec<AgentRow> {
        let by_id: HashMap<&str, &Walked> = self
            .walked
            .iter()
            .map(|walked| (walked.id.as_str(), walked))
            .collect();
        let sessions: HashSet<String> = page
            .iter()
            .filter_map(|found| found.owner().0)
            .map(str::to_string)
            .collect();
        let accounts = crate::sessions::accounts_of(sessions.iter().cloned());
        let titles: HashMap<String, String> = sessions
            .into_iter()
            .filter_map(|id| {
                let title = title_of(&by_id.get(id.as_str())?.path)?;
                Some((id, title))
            })
            .collect();
        page.into_iter()
            .map(|found| self.row(found, &by_id, &accounts, &titles))
            .collect()
    }

    fn row(
        &self,
        found: Found<'_>,
        by_id: &HashMap<&str, &Walked>,
        accounts: &HashMap<String, String>,
        titles: &HashMap<String, String>,
    ) -> AgentRow {
        let (session, pid) = found.owner();
        let can_stop = found.state == AgentState::Running && self.hosts.can_stop(session, pid);
        let session_id = session.map(str::to_string);
        let session_title = session.and_then(|id| titles.get(id)).cloned();
        let ended = found.ended.map(ms_to_iso);
        match found.run {
            Run::Subagent { walked, run, meta } => {
                let head = run_head(&walked.path, |head| head.started.is_some());
                let account =
                    accounts
                        .get(run.session_id)
                        .cloned()
                        .or_else(|| match &walked.source {
                            SessionSource::Isolated { profile } => Some(profile.clone()),
                            SessionSource::Global => None,
                        });
                AgentRow {
                    id: found.id,
                    kind: AgentKind::Subagent,
                    title: meta.title(),
                    agent_type: meta.agent_type.as_deref().and_then(preview_of),
                    account,
                    model: meta.model.as_deref().and_then(model_name),
                    session_id,
                    session_title,
                    state: found.state,
                    started: head.started.map(epoch_secs_to_iso),
                    ended,
                    transcript_id: Some(walked.id.clone()),
                    can_stop,
                }
            }
            Run::Delegate(job) => {
                let record = job.record;
                let transcript = record
                    .session_id
                    .as_deref()
                    .and_then(|id| by_id.get(id).copied());
                let head = transcript.map_or_else(RunHead::default, |walked| {
                    run_head(&walked.path, |head| {
                        head.first_message.is_some() && head.model.is_some()
                    })
                });
                AgentRow {
                    id: found.id,
                    kind: AgentKind::Delegate,
                    title: head.first_message.unwrap_or_else(|| "delegate".to_string()),
                    agent_type: None,
                    account: Some(record.profile),
                    model: head.model.as_deref().and_then(model_name),
                    session_id,
                    session_title,
                    state: found.state,
                    started: (record.started_at > 0).then(|| ms_to_iso(record.started_at)),
                    ended,
                    transcript_id: transcript.map(|walked| walked.id.clone()),
                    can_stop,
                }
            }
        }
    }
}

/// A model's name fit for a row. Not redacted: a dated model id is long and
/// mixed enough to read as a secret.
fn model_name(raw: &str) -> Option<String> {
    let name = crate::format::terminal_safe(raw);
    let name = name.trim();
    (!name.is_empty()).then(|| crate::format::truncate(name, MODEL_MAX_CELLS))
}

/// `GET /api/v1/agents` — a page of the subagents and delegates.
#[utoipa::path(
    get,
    path = "/api/v1/agents",
    params(
        ("limit" = Option<u32>, Query, description = "rows per page, 1..=200 (default 50)", minimum = 1, maximum = 200),
        ("before" = Option<String>, Query, description = "the `next_before` of an earlier page; absent for the first page")
    ),
    responses(
        (status = 200, description = "a page of the subagents and delegates of every session: each running one first, then each that ended in the last 24 hours, both newest first. `state` is `unknown` where clauth cannot tell how a run stands: a subagent reads `running` only while its session's live mod reports its turn open. `can_stop` is true only while the session that owns a running one is open in one live process whose mod declares `agent_stop`. One request examines at most 2000 records, so a page can hold fewer rows than `limit`, or none: keep passing `next_before` as `before` until `next_before` is `null`", body = AgentsBody),
        (status = 400, description = "a limit outside 1..=200, or a before that no earlier page issued (`bad_request`)", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["view"]))
)]
pub(crate) fn agents(ctx: &ApiContext, req: &Request, _: &Caller<'_>) -> Response {
    let Some(limit) = limit_param(req, LIMIT_DEFAULT, LIMIT_MAX) else {
        return Response::error(400, "bad_request");
    };
    let before = match req.param("before") {
        None => None,
        Some(raw) => match Place::decode(raw) {
            Some(place) => Some(place),
            None => return Response::error(400, "bad_request"),
        },
    };

    let runs = Runs::read(ctx);
    let (mut candidates, mut examined) = runs.candidates(None);
    if let Some(before) = &before {
        candidates.retain(|candidate| candidate.place > *before);
    }
    candidates.sort_by(|a, b| a.place.cmp(&b.place));

    let mut candidates = candidates.into_iter();
    let mut page = Vec::new();
    let mut last = None;
    while page.len() < limit && examined < EXAMINED_MAX {
        let Some(candidate) = candidates.next() else {
            break;
        };
        last = Some(candidate.place.clone());
        if !matches!(candidate.source, Source::ReadJob(_)) {
            examined += 1;
        }
        page.extend(runs.examine(candidate));
    }
    let next_before = last
        .filter(|_| !candidates.as_slice().is_empty())
        .map(|place| place.encode());
    Response::serialize(
        200,
        &AgentsBody {
            ok: true,
            agents: runs.rows(page),
            next_before,
        },
    )
}

/// `POST /api/v1/agents/{id}/stop` — stop one running subagent or delegate.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/stop",
    params(
        ("id" = String, Path, description = "the row's `id`, as `GET /api/v1/agents` lists it")
    ),
    responses(
        (status = 200, description = "the run was stopped: its session's mod ended the subagent, or the delegate's server took the ask to stop. After a subagent, one prompt saying it was stopped from the phone is queued in its session; after a delegate, nothing is", body = StopOk),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no run with that id in the listing: none running and none ended in the last 24 hours (`agent_not_found`)", body = ErrorBody),
        (status = 409, description = "the run already ended, or its state is unknown and its session's live mod holds no open turn of it (`agent_not_running`, the reason saying which); no live session owns it, or its mod does not declare agent_stop (`agent_not_stoppable`); or two live sessions share its session id (`session_ambiguous`)", body = ErrorBody),
        (status = 503, description = "the session's mod did not take the stop within 5 s, so it was taken back and can stop nothing later (`stop_withdrawn`), or the mod's command queue is full and nothing was queued (`session_busy`)", body = ErrorBody),
        (status = 504, description = "the session's mod took the stop but did not confirm it within 5 s: the run may still stop, which the listing then shows (`stop_unconfirmed`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn stop(ctx: &ApiContext, _: &Request, caller: &Caller<'_>) -> Response {
    let Some(id) = caller.target else {
        return Response::error(500, "internal");
    };
    let runs = Runs::read(ctx);
    let found = runs.find(id);
    let answer = match &found {
        None => StopAnswer::Unlisted,
        Some(found) => match found.state {
            AgentState::Running => stop_found(ctx, found),
            AgentState::Done | AgentState::Failed | AgentState::Stopped => StopAnswer::Ended,
            // Its own live mod holds no open turn of it, which a turn past the
            // mod's list or lost to its reload looks like too, so neither
            // refusal claims an end.
            AgentState::Unknown => {
                let (session, pid) = found.owner();
                if runs.hosts.can_stop(session, pid) {
                    StopAnswer::Unseen
                } else {
                    StopAnswer::OutOfReach
                }
            }
        },
    };
    let session = found.as_ref().and_then(|found| found.owner().0);
    logline!(
        "clauth api: device '{}' stop of '{}' on session '{}': {}",
        caller.device_for_log(),
        sanitize_for_log(id),
        session.map_or_else(|| "-".to_string(), sanitize_for_log),
        answer.code()
    );
    answer.response()
}

/// What the stop route answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopAnswer {
    Unlisted,
    Ended,
    /// No open turn of it on its session's live mod, and no word that it ended.
    Unseen,
    OutOfReach,
    #[cfg(unix)]
    Stopped,
    #[cfg(unix)]
    Ambiguous,
    #[cfg(unix)]
    Busy,
    #[cfg(unix)]
    Withdrawn,
    #[cfg(unix)]
    Unconfirmed,
}

impl StopAnswer {
    /// The wire code of a refusal, the audit line's word for either.
    const fn code(self) -> &'static str {
        match self {
            Self::Unlisted => "agent_not_found",
            Self::Ended | Self::Unseen => "agent_not_running",
            Self::OutOfReach => "agent_not_stoppable",
            #[cfg(unix)]
            Self::Stopped => "stopped",
            #[cfg(unix)]
            Self::Ambiguous => "session_ambiguous",
            #[cfg(unix)]
            Self::Busy => "session_busy",
            #[cfg(unix)]
            Self::Withdrawn => "stop_withdrawn",
            #[cfg(unix)]
            Self::Unconfirmed => "stop_unconfirmed",
        }
    }

    fn response(self) -> Response {
        let (status, reason) = match self {
            Self::Unlisted => (404, AGENT_NOT_FOUND),
            Self::Ended => (409, AGENT_NOT_RUNNING),
            Self::Unseen => (409, AGENT_UNSEEN),
            Self::OutOfReach => (409, AGENT_NOT_STOPPABLE),
            #[cfg(unix)]
            Self::Stopped => return Response::serialize(200, &StopOk { ok: true }),
            #[cfg(unix)]
            Self::Ambiguous => (409, SESSION_AMBIGUOUS),
            #[cfg(unix)]
            Self::Busy => (503, SESSION_BUSY),
            #[cfg(unix)]
            Self::Withdrawn => (503, STOP_WITHDRAWN),
            #[cfg(unix)]
            Self::Unconfirmed => (504, STOP_UNCONFIRMED),
        };
        Response::refused(status, self.code(), reason)
    }
}

#[cfg(unix)]
impl From<StopOutcome> for StopAnswer {
    fn from(outcome: StopOutcome) -> Self {
        match outcome {
            StopOutcome::Stopped => Self::Stopped,
            StopOutcome::NotRunning => Self::Ended,
            StopOutcome::Ambiguous => Self::Ambiguous,
            StopOutcome::NotStoppable => Self::OutOfReach,
            StopOutcome::Busy => Self::Busy,
            StopOutcome::Withdrawn => Self::Withdrawn,
            StopOutcome::Unconfirmed => Self::Unconfirmed,
        }
    }
}

/// Stop a running row through the mod that owns it.
#[cfg(unix)]
fn stop_found(ctx: &ApiContext, found: &Found<'_>) -> StopAnswer {
    let Some(hub) = &ctx.bridge else {
        return StopAnswer::OutOfReach;
    };
    match &found.run {
        Run::Subagent { run, meta, .. } => {
            let follow_up = format!(
                "I stopped the subagent \"{}\" from my phone. Don't start it again unless I ask.",
                meta.title()
            );
            hub.stop_run(&StopRun::Subagent {
                session: run.session_id,
                agent: run.agent_id,
                follow_up: &follow_up,
            })
        }
        Run::Delegate(job) => hub.stop_run(&StopRun::Delegate {
            host_session: job.record.host_session.as_deref(),
            host_pid: job.record.host_pid,
            job: &job.record.job_id,
        }),
    }
    .into()
}

/// Windows has no mod bridge, so no run can be stopped there.
#[cfg(not(unix))]
fn stop_found(_: &ApiContext, _: &Found<'_>) -> StopAnswer {
    StopAnswer::OutOfReach
}

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_agents.rs"]
mod tests;
