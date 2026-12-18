//! `POST /api/v1/panes/{id}/prompt` and `POST /api/v1/panes/{id}/keys` — the
//! control half of driving a herdr agent from the app: a prompt through
//! `herdr agent prompt`, key presses through `herdr pane send-keys`.
//!
//! herdr's own detection and refusals are the truth the app shows: an agent
//! waiting on a prompt of its own refuses a new one (`agent_blocked`), and the
//! keys route is how it gets its `y`, `enter` or `esc`. Both calls go through
//! the context's herdr seam ([`super::panes::PaneProbe`]), the one place that
//! names the binary and strips the session env, so no test runs a real herdr.
//! The audit line names the pane and the size of what was sent, never its
//! content.

use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::files::FilesRefusal;
use super::http::{Request, Response, sanitize_for_log};
use super::panes::{
    HerdrOut, HerdrProbeOut, NO_SERVER, NOT_INSTALLED, PANE_NOT_FOUND, listed_panes,
};
use super::routes::{ApiContext, Caller, ErrorBody};
#[cfg(unix)]
use crate::daemon::bridge::{AskOutcome, PromptDelivery, PromptRefusal};
use crate::logline::logline;

/// The one field `POST /api/v1/panes/{id}/prompt` accepts.
#[derive(Deserialize, ToSchema)]
pub(crate) struct PromptBody {
    /// The prompt, non-empty.
    text: String,
}

/// What `POST /api/v1/sessions/{id}/prompt` accepts.
#[derive(Deserialize, ToSchema)]
pub(crate) struct SessionPromptBody {
    /// The prompt: non-empty, unless `files` names a file, when it may be
    /// empty or blank.
    text: String,
    /// Uploaded files the prompt carries, by the `id` `POST /api/v1/files`
    /// answered: at most `per_prompt` of them (`[serve.files]` in
    /// profiles.toml, 20 by default), each once. The model reads the text,
    /// then one `Attached file: <path>` line per file in this order, and in
    /// that conversation Claude reads exactly those files without asking
    /// until each is deleted. Only a session whose live mod declares
    /// `prompt_files` takes one. Absent, `null` or empty: a prompt without
    /// files.
    #[serde(default)]
    #[schema(value_type = Option<Vec<String>>)]
    files: Option<serde_json::Value>,
}

/// The one field `POST /api/v1/panes/{id}/keys` accepts.
#[derive(Deserialize, ToSchema)]
pub(crate) struct KeysBody {
    /// herdr's key names in press order, 1..=32 of them, each 1..=32 chars of
    /// letters, digits, `-`, `+` and `_` (`y`, `enter`, `esc`, `ctrl+c`);
    /// herdr decides which names exist.
    keys: Vec<String>,
}

/// The answer both routes carry once herdr accepted the request.
#[derive(Serialize, ToSchema)]
pub(crate) struct AgentOk {
    ok: bool,
}

/// A herdr pane id's shape: `<workspace>:<pane>`, each half opening with an
/// ASCII alphanumeric and continuing with alphanumerics, `-` or `_`
/// (`w1N:p19`). Judged before any spawn, because the id lands in herdr's
/// TARGET slot, where a leading `-` is an option to herdr's parser: `--help`
/// and `-h` print help at exit 0 (measured on 0.9.0) and would read as a
/// prompt delivered. Anything else herdr would refuse by name, so the answer
/// is the same 404 it would give.
fn valid_pane_id(id: &str) -> bool {
    let Some((workspace, pane)) = id.split_once(':') else {
        return false;
    };
    let half = |half: &str| {
        half.bytes()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
            && half
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    };
    half(workspace) && half(pane)
}

/// Bounds on a keys body: the shape is validated here, the names by herdr.
const KEYS_MAX: usize = 32;
const KEY_MAX_CHARS: usize = 32;

/// The fixed sentences; nothing off the wire reaches a body.
const AGENT_BLOCKED: &str =
    "the agent is waiting on a prompt of its own; answer it with keys or the terminal stream";
pub(crate) const HERDR_REFUSED: &str = "herdr refused the request; see daemon.log";

/// herdr's error envelope (measured 2026-09-17, herdr 0.9.0, the streams
/// separated): every one is printed on STDERR with an empty stdout at exit 1,
/// a refused request (`{"error":{"code":"agent_not_found","message":"agent
/// target w9:p99 not found"},"id":"cli:agent:prompt"}`) and a server it
/// cannot reach (`{"id":"cli:pane:list","error":{"code":"server_not_running",
/// "message":"no herdr server is running at …"}}`) alike. Only the code is
/// read; the message reaches the log alone, sanitized.
#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
}

/// The envelope's code off whichever stream carries one. stdout is tried
/// first only because it is cheap: a success never coexists with an error,
/// and every envelope herdr emits sits on stderr.
pub(crate) fn error_code(out: &HerdrOut) -> Option<String> {
    [&out.stdout, &out.stderr].into_iter().find_map(|stream| {
        serde_json::from_slice::<ErrorEnvelope>(stream)
            .ok()
            .map(|envelope| envelope.error.code)
    })
}

/// Why herdr did not do it, in the terms both routes answer.
enum Refusal {
    /// herdr knows no such pane, or no agent in it.
    PaneNotFound,
    /// The agent is waiting on a prompt of its own; carries herdr's output
    /// sanitized for the log, for the route that has no answer of its own for
    /// this.
    AgentBlocked(String),
    /// herdr itself is absent, with the fixed sentence naming the state.
    Unavailable(&'static str),
    /// Any other non-zero exit; carries herdr's output, sanitized for the log.
    Herdr(String),
}

/// One herdr call through the seam, its outcome reduced to the answer. A
/// success's stdout is never read: the exit status is the whole answer.
fn drive(ctx: &ApiContext, args: &[&str]) -> Result<(), Refusal> {
    match (ctx.herdr_probe)(args, crate::herdr::PROBE_TIMEOUT) {
        HerdrProbeOut::NotInstalled => Err(Refusal::Unavailable(NOT_INSTALLED)),
        HerdrProbeOut::Ran(None) => Err(Refusal::Unavailable(NO_SERVER)),
        HerdrProbeOut::Ran(Some(HerdrOut { success: true, .. })) => Ok(()),
        HerdrProbeOut::Ran(Some(out)) => match error_code(&out).as_deref() {
            Some("agent_not_found" | "pane_not_found") => Err(Refusal::PaneNotFound),
            Some("server_not_running") => Err(Refusal::Unavailable(NO_SERVER)),
            Some("agent_blocked") => Err(Refusal::AgentBlocked(output_for_log(&out))),
            _ => Err(Refusal::Herdr(output_for_log(&out))),
        },
    }
}

/// What a refused call printed, for one log line: stderr when stdout is
/// empty (herdr's every envelope), else stdout, through the sanitizer.
pub(crate) fn output_for_log(out: &HerdrOut) -> String {
    let stream = if out.stdout.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    sanitize_for_log(&String::from_utf8_lossy(stream))
}

/// The answer a refusal maps to. Only the catch-all logs: its status names
/// the log as the place the reason went, while the others say it themselves.
fn refuse(refusal: Refusal, caller: &Caller<'_>, pane: &str, what: &str) -> Response {
    match refusal {
        Refusal::PaneNotFound => Response::refused(404, "pane_not_found", PANE_NOT_FOUND),
        Refusal::AgentBlocked(_) => Response::refused(409, "agent_blocked", AGENT_BLOCKED),
        Refusal::Unavailable(reason) => Response::refused(503, "herdr_unavailable", reason),
        Refusal::Herdr(output) => {
            logline!(
                "clauth api: device '{}' {what} on pane '{}' refused by herdr: {output}",
                caller.device_for_log(),
                sanitize_for_log(pane)
            );
            Response::refused(502, "herdr_refused", HERDR_REFUSED)
        }
    }
}

/// `POST /api/v1/panes/{id}/prompt` — submit a prompt to the agent in a pane.
///
/// `herdr agent prompt <pane> <text>` without `--wait`: the answer says herdr
/// accepted the submission, and the events stream carries what the agent does
/// with it.
#[utoipa::path(
    post,
    path = "/api/v1/panes/{id}/prompt",
    params(
        ("id" = String, Path, description = "herdr's pane id, as `GET /api/v1/panes` lists it")
    ),
    request_body = PromptBody,
    responses(
        (status = 200, description = "herdr accepted the prompt for the agent in that pane", body = AgentOk),
        (status = 400, description = "the body held no non-empty text, or a text carrying a NUL (`bad_request`)", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no pane with that id in herdr's default session, or no agent in it; an id not shaped like herdr's workspace:pane ids (each half an alphanumeric, then alphanumerics, dashes or underscores) answers this before herdr is asked (`pane_not_found`)", body = ErrorBody),
        (status = 409, description = "the agent is waiting on a prompt of its own (`agent_blocked`)", body = ErrorBody),
        (status = 502, description = "herdr refused the prompt for another reason, recorded in daemon.log (`herdr_refused`)", body = ErrorBody),
        (status = 503, description = "herdr is not installed, or no server answered on its socket (`herdr_unavailable`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn prompt(ctx: &ApiContext, req: &Request, caller: &Caller<'_>) -> Response {
    let Some(pane) = caller.target else {
        return Response::error(500, "internal");
    };
    if !valid_pane_id(pane) {
        return Response::refused(404, "pane_not_found", PANE_NOT_FOUND);
    }
    let Ok(body) = serde_json::from_slice::<PromptBody>(&req.body) else {
        return Response::error(400, "bad_request");
    };
    // A NUL cannot be an argv byte: the spawn would fail and read as herdr
    // being absent, so it is the bad input it is.
    if body.text.is_empty() || body.text.contains('\0') {
        return Response::error(400, "bad_request");
    }
    match drive(ctx, &["agent", "prompt", pane, &body.text]) {
        Ok(()) => {
            logline!(
                "clauth api: device '{}' prompted pane '{}' text_len={}",
                caller.device_for_log(),
                sanitize_for_log(pane),
                body.text.len()
            );
            Response::serialize(200, &AgentOk { ok: true })
        }
        Err(refusal) => refuse(refusal, caller, pane, "prompt"),
    }
}

/// One key name's shape: herdr's vocabulary is letters, digits, `-`, `+` and
/// `_` (`ctrl+c`, `shift-tab`), so anything else is refused here and the
/// names themselves are herdr's to judge.
fn valid_key(key: &str) -> bool {
    (1..=KEY_MAX_CHARS).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'_'))
}

/// `POST /api/v1/panes/{id}/keys` — press keys in a pane, the way a blocked
/// agent gets its answer without the terminal mirror.
#[utoipa::path(
    post,
    path = "/api/v1/panes/{id}/keys",
    params(
        ("id" = String, Path, description = "herdr's pane id, as `GET /api/v1/panes` lists it")
    ),
    request_body = KeysBody,
    responses(
        (status = 200, description = "herdr pressed the keys in that pane, in order", body = AgentOk),
        (status = 400, description = "the body held no key list of 1 to 32 names, each 1 to 32 chars of letters, digits, dash, plus and underscore (`bad_request`)", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no pane with that id in herdr's default session; an id not shaped like herdr's workspace:pane ids (each half an alphanumeric, then alphanumerics, dashes or underscores) answers this before herdr is asked (`pane_not_found`)", body = ErrorBody),
        (status = 502, description = "herdr refused the keys, a name it does not know included, recorded in daemon.log (`herdr_refused`)", body = ErrorBody),
        (status = 503, description = "herdr is not installed, or no server answered on its socket (`herdr_unavailable`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn keys(ctx: &ApiContext, req: &Request, caller: &Caller<'_>) -> Response {
    let Some(pane) = caller.target else {
        return Response::error(500, "internal");
    };
    if !valid_pane_id(pane) {
        return Response::refused(404, "pane_not_found", PANE_NOT_FOUND);
    }
    let Ok(body) = serde_json::from_slice::<KeysBody>(&req.body) else {
        return Response::error(400, "bad_request");
    };
    if !(1..=KEYS_MAX).contains(&body.keys.len()) || !body.keys.iter().all(|key| valid_key(key)) {
        return Response::error(400, "bad_request");
    }
    let mut args: Vec<&str> = vec!["pane", "send-keys", pane];
    args.extend(body.keys.iter().map(String::as_str));
    match drive(ctx, &args) {
        Ok(()) => {
            logline!(
                "clauth api: device '{}' sent keys to pane '{}' keys={}",
                caller.device_for_log(),
                sanitize_for_log(pane),
                body.keys.len()
            );
            Response::serialize(200, &AgentOk { ok: true })
        }
        // `agent_blocked` is `agent prompt`'s refusal, not `pane send-keys`'s
        // (keys are how a blocked agent gets answered), so here it is a herdr
        // answer this route does not know, logged like any other.
        Err(Refusal::AgentBlocked(output)) => {
            refuse(Refusal::Herdr(output), caller, pane, "send-keys")
        }
        Err(refusal) => refuse(refusal, caller, pane, "send-keys"),
    }
}

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_agent.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_prompt_files.rs"]
mod prompt_files_tests;

/// The answer both session-keyed command routes carry once the command reached
/// its target: `via` names the mod or the herdr fallback.
#[derive(Serialize, ToSchema)]
pub(crate) struct SessionDriveOk {
    ok: bool,
    via: &'static str,
    /// A prompt handed to a mod that reports outcomes: the id its
    /// `session.prompt` frames carry on the events stream, unique for the
    /// daemon's run. Absent on the herdr fallback, on an interrupt, and on a
    /// mod that predates the reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
}

/// The answer the ask route carries once the session's mod applied the answer,
/// or, for a mod that confirms none, once the answer is queued for it.
#[derive(Serialize, ToSchema)]
pub(crate) struct AnswerOk {
    ok: bool,
}

/// The empty-object body `POST /api/v1/sessions/{id}/interrupt` documents. The
/// route reads no field, so any JSON object (`{}` or with fields) is accepted
/// and nothing is taken off it; the object-only shape is enforced in the route
/// (B#12).
#[derive(Deserialize, ToSchema)]
pub(crate) struct InterruptBody {}

/// The one fixed sentence each no-reach state carries; nothing off the wire.
const SESSION_NOT_LIVE: &str =
    "no live session with that id: no mod instance and no herdr pane on it";
/// The ask route's own no-reach sentence: it is mod-only, so a session whose
/// mod died while its herdr pane lives has no reach here (B#18).
const ASK_NOT_LIVE: &str = "no live mod instance with that id";
pub(super) const SESSION_AMBIGUOUS: &str =
    "two live sessions share that id; refused rather than handed to either";
#[cfg(unix)]
const PROMPT_COMMAND: &str = "Claude Code reads a prompt starting with / as a command and refuses it from the phone; type it at the session's terminal";
#[cfg(unix)]
const PROMPT_BLANK: &str = "the prompt holds only whitespace";
const FILES_UNSUPPORTED: &str =
    "this session has no mod that can take files; send the prompt without them";
#[cfg(unix)]
pub(super) const SESSION_BUSY: &str = "the mod's command queue is full; retry after its next poll";
#[cfg(unix)]
const SESSION_PROMPTS_BUSY: &str =
    "the session holds too many prompts that have not run yet; retry once some of them run";
#[cfg(unix)]
const ASK_CLOSED: &str = "that ask is already answered or closed";
#[cfg(unix)]
const ASK_NOT_FOUND: &str = "no open ask with that id on that session";
#[cfg(unix)]
const ANSWER_WRONG_FORM: &str = "a question takes answers, and a permission ask takes a decision.";
#[cfg(unix)]
const ANSWER_UNKNOWN_QUESTION: &str =
    "each answer and note must name one of the ask's questions by its exact text.";
#[cfg(unix)]
const ANSWER_EMPTY: &str = "each answer must be a non-empty string.";
#[cfg(unix)]
const NOTES_UNSUPPORTED: &str =
    "this session's mod predates notes and would drop them; send the answers without notes.";
#[cfg(unix)]
const ANSWER_WITHDRAWN: &str =
    "the session's mod did not take the answer in time, so it was taken back; send it again.";
#[cfg(unix)]
const ANSWER_UNCONFIRMED: &str = "the session's mod took the answer but did not confirm it in time; it may still apply, and the ask closes if it does.";

/// The refusal of a prompt with files that no mod declaring `prompt_files`
/// takes: nothing is queued and no pane receives it.
fn files_unsupported(caller: &Caller<'_>, session: &str) -> Response {
    logline!(
        "clauth api: device '{}' refused on session '{}': files_unsupported",
        caller.device_for_log(),
        sanitize_for_log(session)
    );
    Response::refused(400, "files_unsupported", FILES_UNSUPPORTED)
}

/// Where the herdr fallback landed for one session id.
enum PaneFallback {
    /// Exactly one live pane carries the id as its `agent_session_id`.
    Pane(String),
    /// None: the session has no pane to reach.
    None,
    /// Several panes carry the id, and neither is singled out.
    Ambiguous,
}

/// The live pane whose `agent_session_id` equals `id`, through at most one
/// bounded `herdr pane list` call. herdr absent or unanswerable reads as no
/// pane, which the routes answer `session_not_live` (SB-16).
fn session_pane(ctx: &ApiContext, id: &str) -> PaneFallback {
    let Ok(panes) = listed_panes(ctx) else {
        return PaneFallback::None;
    };
    let mut matching = panes
        .into_iter()
        .filter(|pane| pane.agent_session_id() == Some(id))
        .map(|pane| pane.pane_id);
    match (matching.next(), matching.next()) {
        (Some(pane), None) => PaneFallback::Pane(pane),
        (Some(_), Some(_)) => PaneFallback::Ambiguous,
        _ => PaneFallback::None,
    }
}

/// `POST /api/v1/sessions/{id}/prompt` — prompt the session's mod, else the
/// herdr pane joined on the session id. Control tier; the mod half is unix-only
/// (Windows has no bridge), while the herdr fallback still applies on Windows.
/// A prompt carrying files goes to a mod declaring `prompt_files` alone, never
/// to a pane: the mod lets Claude read those files without asking, which no
/// pane can.
#[utoipa::path(
    post,
    path = "/api/v1/sessions/{id}/prompt",
    params(
        ("id" = String, Path, description = "the session id, as `GET /api/v1/sessions` lists it")
    ),
    request_body = SessionPromptBody,
    responses(
        (status = 200, description = "the prompt reached the session's mod, with the `prompt` id its `session.prompt` frames carry from queued to delivered or dropped when the mod reports outcomes (absent for a mod that predates them), or the herdr pane joined on the session id, with no id; a prompt with files only ever reaches a mod, and drops with the reason `file_not_found` when one of its files is gone once its turn to be submitted comes", body = SessionDriveOk),
        (status = 400, description = "the body held no text, a text carrying a NUL, or an empty text and no files (`bad_request`); files that are not a list of at most per_prompt uploaded file ids (under [serve.files] in profiles.toml, 20 by default), each once (`bad_file`); files on a session whose live mod does not take them, or that only a herdr pane reaches (`files_unsupported`); on a session with a live mod, a text whose first non-whitespace character is a slash (`prompt_command`) or, without files, one holding only whitespace (`prompt_blank`), both judged by JavaScript's whitespace set, which Claude Code always refuses; nothing is queued and no pane receives anything", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no live session with that id (`session_not_live`), the herdr fallback's pane is gone (`pane_not_found`), or one of the files is not stored, or is past its deletion time (`file_not_found`); nothing is queued", body = ErrorBody),
        (status = 409, description = "two live sessions share that id (`session_ambiguous`), or the herdr fallback's agent is blocked (`agent_blocked`)", body = ErrorBody),
        (status = 502, description = "herdr refused the fallback prompt for another reason, recorded in daemon.log (`herdr_refused`)", body = ErrorBody),
        (status = 503, description = "the herdr fallback's pane list answered, but no herdr server answered the prompt (`herdr_unavailable`), or the mod's command queue is full, or the session holds 8192 prompts with no outcome yet (`session_busy`)", body = ErrorBody),
        (status = 500, description = "the device list does not read, or a stored file cannot be read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn session_prompt(ctx: &ApiContext, req: &Request, caller: &Caller<'_>) -> Response {
    let Some(id) = caller.target else {
        return Response::error(500, "internal");
    };
    let Ok(body) = serde_json::from_slice::<SessionPromptBody>(&req.body) else {
        return Response::error(400, "bad_request");
    };
    if body.text.contains('\0') {
        return Response::error(400, "bad_request");
    }
    let files = match &body.files {
        None => Vec::new(),
        Some(files) => match ctx
            .uploads
            .prompt_files(files, std::time::SystemTime::now())
        {
            Ok(files) => files,
            Err(refusal) => {
                if matches!(refusal, FilesRefusal::NotFound) {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': file_not_found",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                }
                return refusal.response();
            }
        },
    };
    if body.text.is_empty() && files.is_empty() {
        return Response::error(400, "bad_request");
    }
    #[cfg(unix)]
    {
        if let Some(hub) = &ctx.bridge {
            if !files.is_empty() {
                hub.prune_grants(id, |file| ctx.uploads.holds(file));
            }
            match hub.deliver_prompt(id, &body.text, &files) {
                PromptDelivery::Queued { prompt } => {
                    // A file count rides the line of a prompt that carries
                    // files; a plain prompt's line stays as it was.
                    let counted = if files.is_empty() {
                        String::new()
                    } else {
                        format!(" files={}", files.len())
                    };
                    let minted = prompt
                        .as_deref()
                        .map(|prompt| format!(" prompt={prompt}"))
                        .unwrap_or_default();
                    logline!(
                        "clauth api: device '{}' prompted session '{}' via mod text_len={}{counted}{minted}",
                        caller.device_for_log(),
                        sanitize_for_log(id),
                        body.text.len()
                    );
                    return Response::serialize(
                        200,
                        &SessionDriveOk {
                            ok: true,
                            via: "mod",
                            prompt,
                        },
                    );
                }
                PromptDelivery::Refused(PromptRefusal::Command) => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': prompt_command",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(400, "prompt_command", PROMPT_COMMAND);
                }
                PromptDelivery::Refused(PromptRefusal::Blank) => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': prompt_blank",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(400, "prompt_blank", PROMPT_BLANK);
                }
                PromptDelivery::Ambiguous => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': ambiguous",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(409, "session_ambiguous", SESSION_AMBIGUOUS);
                }
                PromptDelivery::Busy => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': busy",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(503, "session_busy", SESSION_BUSY);
                }
                PromptDelivery::PromptsBusy => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': prompts busy",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(503, "session_busy", SESSION_PROMPTS_BUSY);
                }
                PromptDelivery::FilesUnsupported => return files_unsupported(caller, id),
                PromptDelivery::NoMod => {}
            }
        }
    }
    match session_pane(ctx, id) {
        PaneFallback::None => Response::refused(404, "session_not_live", SESSION_NOT_LIVE),
        // No pane lets Claude read a file without asking, so a prompt with
        // files never reaches one.
        PaneFallback::Ambiguous | PaneFallback::Pane(_) if !files.is_empty() => {
            files_unsupported(caller, id)
        }
        PaneFallback::Ambiguous => {
            logline!(
                "clauth api: device '{}' refused on session '{}': ambiguous",
                caller.device_for_log(),
                sanitize_for_log(id)
            );
            Response::refused(409, "session_ambiguous", SESSION_AMBIGUOUS)
        }
        PaneFallback::Pane(pane) => {
            match drive(ctx, &["agent", "prompt", pane.as_str(), body.text.as_str()]) {
                Ok(()) => {
                    logline!(
                        "clauth api: device '{}' prompted session '{}' via herdr text_len={}",
                        caller.device_for_log(),
                        sanitize_for_log(id),
                        body.text.len()
                    );
                    Response::serialize(
                        200,
                        &SessionDriveOk {
                            ok: true,
                            via: "herdr",
                            prompt: None,
                        },
                    )
                }
                Err(refusal) => refuse(refusal, caller, &pane, "prompt"),
            }
        }
    }
}

/// `POST /api/v1/sessions/{id}/interrupt` — interrupt the session's mod, else
/// send `esc` to the herdr pane joined on the session id.
#[utoipa::path(
    post,
    path = "/api/v1/sessions/{id}/interrupt",
    params(
        ("id" = String, Path, description = "the session id, as `GET /api/v1/sessions` lists it")
    ),
    request_body = InterruptBody,
    responses(
        (status = 200, description = "the interrupt reached the session's mod, or the herdr pane joined on the session id", body = SessionDriveOk),
        (status = 400, description = "the body is neither empty nor a JSON object (`bad_request`)", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no live session with that id (`session_not_live`), or the herdr fallback's pane is gone (`pane_not_found`)", body = ErrorBody),
        (status = 409, description = "two live sessions share that id (`session_ambiguous`)", body = ErrorBody),
        (status = 502, description = "herdr refused the fallback keys for another reason, recorded in daemon.log (`herdr_refused`)", body = ErrorBody),
        (status = 503, description = "the herdr fallback's pane list answered, but no herdr server answered the keys (`herdr_unavailable`), or the mod's command queue is full (`session_busy`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn session_interrupt(ctx: &ApiContext, req: &Request, caller: &Caller<'_>) -> Response {
    // The documented body is `{}`; an empty body is accepted too (B#26), and
    // anything that is not a JSON object (a scalar, an array) is refused before
    // any work (B#12).
    if !req.body.is_empty()
        && !serde_json::from_slice::<serde_json::Value>(&req.body)
            .is_ok_and(|value| value.is_object())
    {
        return Response::error(400, "bad_request");
    }
    let Some(id) = caller.target else {
        return Response::error(500, "internal");
    };
    #[cfg(unix)]
    {
        if let Some(hub) = &ctx.bridge {
            match hub.deliver(id, json!({ "kind": "interrupt" })) {
                crate::daemon::bridge::ModDelivery::Delivered => {
                    logline!(
                        "clauth api: device '{}' interrupted session '{}' via mod",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::serialize(
                        200,
                        &SessionDriveOk {
                            ok: true,
                            via: "mod",
                            prompt: None,
                        },
                    );
                }
                crate::daemon::bridge::ModDelivery::Ambiguous => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': ambiguous",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(409, "session_ambiguous", SESSION_AMBIGUOUS);
                }
                crate::daemon::bridge::ModDelivery::Busy => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': busy",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(503, "session_busy", SESSION_BUSY);
                }
                crate::daemon::bridge::ModDelivery::NoMod => {}
            }
        }
    }
    match session_pane(ctx, id) {
        PaneFallback::None => Response::refused(404, "session_not_live", SESSION_NOT_LIVE),
        PaneFallback::Ambiguous => {
            logline!(
                "clauth api: device '{}' refused on session '{}': ambiguous",
                caller.device_for_log(),
                sanitize_for_log(id)
            );
            Response::refused(409, "session_ambiguous", SESSION_AMBIGUOUS)
        }
        PaneFallback::Pane(pane) => {
            match drive(ctx, &["pane", "send-keys", pane.as_str(), "esc"]) {
                Ok(()) => {
                    logline!(
                        "clauth api: device '{}' interrupted session '{}' via herdr",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    Response::serialize(
                        200,
                        &SessionDriveOk {
                            ok: true,
                            via: "herdr",
                            prompt: None,
                        },
                    )
                }
                // `agent_blocked` is `agent prompt`'s refusal, not `pane
                // send-keys`'s (keys are how a blocked agent gets answered), so
                // here it is a herdr answer this route does not know.
                Err(Refusal::AgentBlocked(output)) => {
                    refuse(Refusal::Herdr(output), caller, &pane, "send-keys")
                }
                Err(refusal) => refuse(refusal, caller, &pane, "send-keys"),
            }
        }
    }
}

/// The one `decision` the ask answer takes: `allow` or `deny`, so the served
/// schema is an enum rather than a free string (B#25).
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Allow,
    Deny,
}

impl Decision {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// One answer body: exactly one of `decision` (`allow` or `deny`) or `answers`,
/// never both, never neither; `notes` rides only beside `answers`.
#[derive(Deserialize, ToSchema)]
struct AnswerBody {
    #[serde(default)]
    decision: Option<Decision>,
    /// Each answered question's exact text to its answer, at least one entry,
    /// each a non-empty string. A question left out reads as unanswered.
    #[serde(default)]
    #[schema(value_type = Option<std::collections::HashMap<String, String>>)]
    answers: Option<serde_json::Map<String, serde_json::Value>>,
    /// A question's exact text to a note on it, answered or not; sent only
    /// beside `answers`. An empty note, or a `null` map, counts as none.
    #[serde(default)]
    #[schema(value_type = Option<std::collections::HashMap<String, String>>)]
    notes: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Every value of an answer-body map is a string, the one shape the mod
/// accepts.
fn all_strings(map: &serde_json::Map<String, serde_json::Value>) -> bool {
    map.values().all(serde_json::Value::is_string)
}

/// `POST /api/v1/sessions/{id}/asks/{ask}` — answer a mod-held ask. The first
/// answer wins and closes the ask, desk or device alike (SB-7, SB-19); a
/// refused or withdrawn answer leaves it open. A session whose mod declares
/// `answer_receipts` is answered once the mod reports the answer applied or the
/// ask closes without it, waiting on the mod's receipt for up to 5 s.
#[utoipa::path(
    post,
    path = "/api/v1/sessions/{id}/asks/{ask}",
    params(
        ("id" = String, Path, description = "the session id, as `GET /api/v1/sessions` lists it"),
        ("ask" = String, Path, description = "the ask id the mod minted and posted with `ask_opened`")
    ),
    request_body = AnswerBody,
    responses(
        (status = 200, description = "the session's live mod applied the answer, and the ask closed; a mod that does not declare answer_receipts confirms nothing, so for it this means the answer is queued for the mod and the ask closed", body = AnswerOk),
        (status = 400, description = "the body names neither, or both, of decision and answers (a null names neither), a decision other than allow or deny, notes without answers or beside a decision, an answers or notes that is neither an object nor null, an answers object with no entry, or an answer or note that is not a string (`bad_request`); a decision sent to a question ask, or answers sent to any other ask (`answer_wrong_form`); an answer or non-empty note keyed by anything but one of the ask's questions' exact texts, byte for byte (`answer_unknown_question`); an empty answer (`answer_empty`); a non-empty note to a session whose live mod does not declare the notes capability, which would drop it (`notes_unsupported`). Nothing is queued and the ask stays open", body = ErrorBody),
        (status = 401, description = "no bearer, or one matching no paired device (`unauthorized`)", body = ErrorBody),
        (status = 403, description = "a page's origin outside the app_origins list (`origin_not_allowed`); a device paired by a newer clauth with a tier this one does not know (`device_tier_unknown`), or a view-only device (`control_required`)", body = ErrorBody),
        (status = 404, description = "no live session with that id (`session_not_live`), or no open ask with that id (`ask_not_found`)", body = ErrorBody),
        (status = 409, description = "two live sessions share that id (`session_ambiguous`), or the ask is already answered, or closed while the answer waited on the mod's receipt: at the desk, by an interrupt, by the session's end, or with the mod holding nothing for it (`ask_closed`)", body = ErrorBody),
        (status = 503, description = "the mod's command queue is full (`session_busy`); or the session's mod, which declares answer_receipts, did not take the answer within 5 s, so it was taken back, will never apply, and the ask is open again for a resend (`answer_withdrawn`)", body = ErrorBody),
        (status = 504, description = "the session's mod, which declares answer_receipts, took the answer but sent no receipt within 5 s: it may still apply, and the ask then closes with a session.ask closed frame by device; until then the ask takes no other answer (`answer_unconfirmed`)", body = ErrorBody),
        (status = 500, description = "the device list does not read (`internal`)", body = ErrorBody)
    ),
    security(("bearer" = ["control"]))
)]
pub(crate) fn session_answer(ctx: &ApiContext, req: &Request, caller: &Caller<'_>) -> Response {
    let Some(id) = caller.target else {
        return Response::error(500, "internal");
    };
    let Some(ask) = caller.ask else {
        return Response::error(500, "internal");
    };
    let Ok(body) = serde_json::from_slice::<AnswerBody>(&req.body) else {
        return Response::error(400, "bad_request");
    };
    // A `null` `decision`, `answers` or `notes` reads as absent: the app's
    // generated client writes every unset field as `null`.
    // Exactly one form, and its values the one shape the mod accepts. An empty
    // note is no note: only the others are queued, and the audit line counts
    // them, never their text.
    let (command, audit_tail) = match (body.decision.as_ref(), body.answers, body.notes) {
        (Some(decision), None, None) => (
            json!({ "kind": "answer", "ask": ask, "decision": decision }),
            format!("decision={}", decision.as_str()),
        ),
        (None, Some(answers), notes)
            if !answers.is_empty()
                && all_strings(&answers)
                && notes.as_ref().is_none_or(all_strings) =>
        {
            let notes: serde_json::Map<String, serde_json::Value> = notes
                .into_iter()
                .flatten()
                .filter(|(_, note)| note.as_str() != Some(""))
                .collect();
            let answered = answers.len();
            let mut command = json!({ "kind": "answer", "ask": ask, "answers": answers });
            if notes.is_empty() {
                (command, format!("answers={answered}"))
            } else {
                let noted = notes.len();
                command["notes"] = serde_json::Value::Object(notes);
                (command, format!("answers={answered} notes={noted}"))
            }
        }
        _ => return Response::error(400, "bad_request"),
    };
    #[cfg(unix)]
    {
        if let Some(hub) = &ctx.bridge {
            match hub.answer(id, ask, command) {
                AskOutcome::Queued | AskOutcome::Applied => {
                    logline!(
                        "clauth api: device '{}' answered ask '{}' on session '{}' {}",
                        caller.device_for_log(),
                        sanitize_for_log(ask),
                        sanitize_for_log(id),
                        audit_tail
                    );
                    return Response::serialize(200, &AnswerOk { ok: true });
                }
                AskOutcome::Ambiguous => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': ambiguous",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(409, "session_ambiguous", SESSION_AMBIGUOUS);
                }
                AskOutcome::Busy => {
                    logline!(
                        "clauth api: device '{}' refused on session '{}': busy",
                        caller.device_for_log(),
                        sanitize_for_log(id)
                    );
                    return Response::refused(503, "session_busy", SESSION_BUSY);
                }
                AskOutcome::Withdrawn => {
                    logline!(
                        "clauth api: device '{}' answer to ask '{}' on session '{}' withdrawn: the mod did not take it {}",
                        caller.device_for_log(),
                        sanitize_for_log(ask),
                        sanitize_for_log(id),
                        audit_tail
                    );
                    return Response::refused(503, "answer_withdrawn", ANSWER_WITHDRAWN);
                }
                AskOutcome::Unconfirmed => {
                    logline!(
                        "clauth api: device '{}' answer to ask '{}' on session '{}' unconfirmed: no receipt {}",
                        caller.device_for_log(),
                        sanitize_for_log(ask),
                        sanitize_for_log(id),
                        audit_tail
                    );
                    return Response::refused(504, "answer_unconfirmed", ANSWER_UNCONFIRMED);
                }
                AskOutcome::WrongForm => {
                    return Response::refused(400, "answer_wrong_form", ANSWER_WRONG_FORM);
                }
                AskOutcome::UnknownQuestion => {
                    return Response::refused(
                        400,
                        "answer_unknown_question",
                        ANSWER_UNKNOWN_QUESTION,
                    );
                }
                AskOutcome::EmptyAnswer => {
                    return Response::refused(400, "answer_empty", ANSWER_EMPTY);
                }
                AskOutcome::NotesUnsupported => {
                    return Response::refused(400, "notes_unsupported", NOTES_UNSUPPORTED);
                }
                AskOutcome::AskClosed => {
                    logline!(
                        "clauth api: device '{}' answer to ask '{}' on session '{}' refused: the ask was already answered or closed {}",
                        caller.device_for_log(),
                        sanitize_for_log(ask),
                        sanitize_for_log(id),
                        audit_tail
                    );
                    return Response::refused(409, "ask_closed", ASK_CLOSED);
                }
                AskOutcome::AskNotFound => {
                    return Response::refused(404, "ask_not_found", ASK_NOT_FOUND);
                }
                AskOutcome::NoSession => {
                    return Response::refused(404, "session_not_live", ASK_NOT_LIVE);
                }
            }
        }
    }
    // Windows has no mod bridge (SB-1/MB-9): the body is still validated, but
    // the mod-only ask route never holds an ask, so it reads session_not_live.
    #[cfg(not(unix))]
    let _ = (&ctx, &id, &command, &audit_tail);
    Response::refused(404, "session_not_live", ASK_NOT_LIVE)
}
