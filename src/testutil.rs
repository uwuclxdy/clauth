//! Shared test-only helpers used across the inline test modules
//! (`tests/inline/*.rs`). Defined once here rather than copied per module so the
//! home-sandbox, mtime, and key-event scaffolding stays in a single place.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use utoipa::ToSchema;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::{
    AdditionalProperties, Array, ArrayItems, Components, Object, Schema, SchemaType, Type,
};

use crate::platform::is_sharing_violation;

/// Every `.rs` file under `dir`, recursively: the walk the source-scan tests
/// share (`out::tests::no_bare_print_macro_under_src`, the Keychain budget
/// site scan). An unreadable dir yields nothing, so each caller asserts it
/// read the crate.
pub(crate) fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rs_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}

/// `path` canonicalized and spelled as a plain path is shown or handed to
/// another program to open, derived from dunce's rule rather than by calling
/// it: on Windows a `\\?\X:\…` verbatim path drops `\\?\` while the whole
/// verbatim string is at most 260 UTF-16 units; a longer one and a
/// `\\?\UNC\…` one keep it. (dunce also keeps a path holding a reserved DOS
/// name; no test builds one.) Elsewhere canonicalize adds no prefix.
pub(crate) fn plain_path(path: &Path) -> PathBuf {
    let resolved = crate::canonical::identity(path).expect("canonical");
    let text = resolved.to_str().expect("utf-8 path");
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") && text.encode_utf16().count() <= 260 => {
            PathBuf::from(rest)
        }
        _ => resolved,
    }
}

/// `path` canonicalized and spelled as Claude Code keys its project dirs on
/// Windows: `\\?\` dropped at any length, `\\?\UNC\server\…` as
/// `\\server\…`. Elsewhere canonicalize adds no prefix.
pub(crate) fn node_path(path: &Path) -> PathBuf {
    let resolved = crate::canonical::identity(path).expect("canonical");
    let text = resolved.to_str().expect("utf-8 path");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        resolved
    }
}

/// Downcast a feed fetch's failure to ureq's own timeout and pin its REASON:
/// only `Global` is the one end-to-end budget cloudy's 2026-10-21 ruling names.
/// A `RecvBody` bound or one of ureq's other phases is a different, unruled
/// budget even when it errors inside the window.
///
/// ureq's `BodyReader` (3.4.2; unchanged through 3.5.1) surfaces its timeout as
/// `io::Error::other`, so the ureq error is the io error's inner source.
pub(crate) fn assert_one_budget_timeout<T: std::fmt::Debug>(result: &anyhow::Result<T>) {
    let err = result.as_ref().expect_err("a stalled body is an error");
    let io = err
        .downcast_ref::<std::io::Error>()
        .unwrap_or_else(|| panic!("the body stall surfaces an io error: {err:?}"));
    let ureq_err = io
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<ureq::Error>())
        .unwrap_or_else(|| panic!("the io error wraps ureq's timeout: {err:?}"));
    assert!(
        matches!(ureq_err, ureq::Error::Timeout(ureq::Timeout::Global)),
        "the body stall must trip the ONE end-to-end budget: {err:?}"
    );
}

/// Read a loopback stub's request head before it answers, as a real server
/// does. A socket closed with the request still unread sends a RST instead of a
/// FIN: Windows then fails the client's read with `os error 10053`, and macOS
/// refuses the client's next `SO_RCVTIMEO` with `EINVAL` (CI run 39758751460).
/// Returns the bytes read, through `\r\n\r\n` or the read's end.
pub(crate) fn read_request_head(sock: &mut std::net::TcpStream) -> Vec<u8> {
    use std::io::Read;
    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match sock.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    head
}

/// A loopback stub answering one request with a 200 whose `Content-Length`
/// promises far more than it sends: with `complete` off it writes the head and
/// then holds the socket open and silent, a stalled body; with it on it sends
/// [`BODY_STUB_BODY`] whole. The socket is held until the stub drops (or 60 s
/// pass), so a stalled read never ends on a FIN.
pub(crate) struct BodyStub {
    pub(crate) url: String,
    _release: std::sync::mpsc::Sender<()>,
}

/// The body a completing [`BodyStub`] serves.
pub(crate) const BODY_STUB_BODY: &str = r#"{"ok":true}"#;

pub(crate) fn serve_body_stub(complete: bool) -> BodyStub {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let url = format!("http://{}/", listener.local_addr().expect("local addr"));
    let (release, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let Ok((mut sock, _)) = listener.accept() else {
            return;
        };
        read_request_head(&mut sock);
        let reply = if complete {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY_STUB_BODY}",
                BODY_STUB_BODY.len()
            )
        } else {
            "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n".to_owned()
        };
        let _ = std::io::Write::write_all(&mut sock, reply.as_bytes());
        let _ = held.recv_timeout(std::time::Duration::from_secs(60));
    });
    BodyStub {
        url,
        _release: release,
    }
}

/// Drive one GET through `agent` against a stalled body and pin that ureq's ONE
/// end-to-end budget ends it: `Timeout::Global`, never a phase bound, after at
/// least three quarters of `bound` and under 1 s. The read runs on its own
/// thread under a 2 s wait, so an unbounded body reads as a red, never a hung
/// suite. `bound` stays under 500 ms so the window holds.
pub(crate) fn assert_stalled_body_fails_at(agent: ureq::Agent, bound: std::time::Duration) {
    let stub = serve_body_stub(false);
    let url = stub.url.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        let result = agent
            .get(&url)
            .call()
            .and_then(|mut response| response.body_mut().read_to_string());
        let _ = tx.send(result);
    });
    let result = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("a stalled body must end the call within its whole-call bound");
    let elapsed = started.elapsed();
    let err = result.expect_err("a stalled body is an error");
    assert!(
        matches!(err, ureq::Error::Timeout(ureq::Timeout::Global)),
        "a stalled body must trip the one end-to-end budget: {err:?}"
    );
    assert!(
        elapsed >= bound * 3 / 4,
        "the call waits out its bound, never a shorter one: {elapsed:?} for {bound:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "the call ends at its bound, not a longer one: {elapsed:?} for {bound:?}"
    );
    drop(stub);
}

/// Drive one GET through `agent` against a body served whole and pin that it
/// reads in full under the same whole-call bound.
pub(crate) fn assert_prompt_body_reads(agent: ureq::Agent) {
    let stub = serve_body_stub(true);
    let body = agent
        .get(&stub.url)
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .expect("a body served at once reads within the bound");
    assert_eq!(body, BODY_STUB_BODY);
}

/// RAII home sandbox: acquires `HOME_TEST_LOCK` and redirects `home_dir()` into
/// a tempdir for its lifetime, clearing the override on drop (even on panic).
/// Required for any test that writes into the per-profile tree or creates
/// session dirs, pid files, or rotation locks — otherwise those paths land in
/// the real `~/.clauth`.
pub(crate) struct HomeSandbox {
    // Drop order: tempdir first, then the shared lock when this sandbox owns it.
    _tmp: tempfile::TempDir,
    _guard: Option<crate::lockorder::RankedGuard<'static, ()>>,
    home: PathBuf,
    prev_config_dir: Option<std::ffi::OsString>,
    prev_session_id: Option<std::ffi::OsString>,
    prev_claude_pid: Option<std::ffi::OsString>,
    prev_codex_home: Option<std::ffi::OsString>,
    prev_operator_codex_home: Option<std::ffi::OsString>,
    prev_appdata: Option<std::ffi::OsString>,
    prev_ssl_cert_file: Option<std::ffi::OsString>,
    prev_ssl_cert_dir: Option<std::ffi::OsString>,
    prev_no_api: Option<std::ffi::OsString>,
}

impl HomeSandbox {
    pub(crate) fn new() -> Self {
        // Untracked HOME_TEST_LOCK acquired first; no RankedMutex/flock is held.
        let guard = crate::profile::HOME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Self::open(Some(guard))
    }

    /// The same sandbox for a caller that already holds `HOME_TEST_LOCK`: the
    /// guard stays with that caller, so the env its test sets around the
    /// sandbox is never visible to another test between the set and the drop.
    fn open_under(_held: &crate::lockorder::RankedGuard<'static, ()>) -> Self {
        Self::open(None)
    }

    fn open(guard: Option<crate::lockorder::RankedGuard<'static, ()>>) -> Self {
        // A prior test that panicked mid-override leaks it into this one: clear
        // it here (and on drop) so a parallel test never inherits a shortened
        // lock deadline it did not set. The callback/feed bounds and the
        // marker-registration pose are the same class of process-global state.
        crate::lock::set_state_lock_timeout_override(None);
        crate::usage::set_tick_fetch_deadline_override(None);
        crate::usage::set_hung_fetch_pose(None);
        // A fetch's tick deadline counts from its request slot, so a host slot
        // the previous test booked would queue this test's first request behind
        // the 5 s spacing before its deadline starts.
        crate::usage::reset_request_slots();
        set_tui_worker_join_timeout_override(None);
        crate::oauth_login::set_callback_read_timeout_override(None);
        crate::oauth_login::set_callback_reader_cap_override(None);
        crate::codex_login::set_callback_read_timeout_override(None);
        crate::pricing::set_fetch_timeout_override(None);
        crate::status::set_fetch_timeout_override(None);
        crate::mcp::jobs::reset_marker_registration_for_test();
        crate::claude_json::set_json_sync_lock_timeout_override(None);
        crate::claude_json::reset_last_synced();
        crate::claude_json::reset_pending_strip_state();
        crate::profile::reset_load_notices_for_test();
        let tmp = tempfile::tempdir().expect("create home sandbox");
        let home = tmp.path().to_path_buf();
        crate::profile::set_home_override(home.clone());
        // `home_override` does not reach `CLAUDE_CONFIG_DIR`, and the user's
        // own value names a runtime OUTSIDE this tempdir: `which::session_auth`
        // and `which::resolve_active` honor it, so a test run from inside a
        // `clauth start` session resolves the real `~/.claude/.credentials.json`
        // and reads a file it never staged. Clearing it here makes the sandbox
        // the only answer, the rule `profile::home_dir` already states for the
        // home. A test that WANTS one pins it with [`ConfigDirSandbox`], which
        // borrows this guard and so always sets it after this clear.
        let prev_config_dir = take_env("CLAUDE_CONFIG_DIR");
        // Same for the live Claude Code session the suite may run under: its
        // session id and process would stamp a minted delegate's host and decide
        // a hook's own process, passing or failing by where the suite ran.
        let prev_session_id = take_env("CLAUDE_CODE_SESSION_ID");
        let prev_claude_pid = take_env("CLAUDE_PID");
        // A Windows browser manifest's dir reads this before the home, so it
        // would name the real profile.
        let prev_appdata = take_env("APPDATA");
        // The two codex homes this process reads, cleared for the same reason:
        // a suite run from inside a `clauth start` codex session inherits a
        // session `CODEX_HOME` and a carried operator home, and both outrank
        // the sandbox for `build_codex_home_with`, the switch and the delete. A
        // test that WANTS one pins it with [`CodexHomeSandbox`] or [`EnvPin`],
        // which borrow this guard and so always set it after this clear.
        let prev_codex_home = take_env("CODEX_HOME");
        let prev_operator_codex_home = take_env("CLAUTH_OPERATOR_CODEX_HOME");
        // The TLS root decision reads these on every agent build: a runner's
        // own bundle would otherwise decide every test's trust store (and the
        // root decision logs a warning inside whichever test builds first). A
        // test that WANTS one pins it with [`EnvPin`].
        let prev_ssl_cert_file = take_env("SSL_CERT_FILE");
        let prev_ssl_cert_dir = take_env("SSL_CERT_DIR");
        // The REST kill switch: a runner exporting it would turn every
        // listener decision under test into the no-API arm.
        let prev_no_api = take_env("CLAUTH_NO_API");
        Self {
            _tmp: tmp,
            _guard: guard,
            home,
            prev_config_dir,
            prev_session_id,
            prev_claude_pid,
            prev_codex_home,
            prev_operator_codex_home,
            prev_appdata,
            prev_ssl_cert_file,
            prev_ssl_cert_dir,
            prev_no_api,
        }
    }

    /// Path to the sandboxed home directory.
    pub(crate) fn home(&self) -> &Path {
        &self.home
    }
}

/// Read `key` and remove it from the process env, for [`HomeSandbox`] to hand
/// back on drop through [`set_env`].
#[expect(
    unsafe_code,
    reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the sandbox or its caller"
)]
fn take_env(key: &str) -> Option<std::ffi::OsString> {
    let prev = std::env::var_os(key);
    // SAFETY: test-only, called with `HOME_TEST_LOCK` held, restored on drop.
    unsafe { std::env::remove_var(key) };
    prev
}

/// Set `key` to `value`, or remove it for `None`: the one env write behind
/// every [`HomeSandbox`] restore and [`EnvPin`].
#[expect(
    unsafe_code,
    reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by a sandbox or a caller's guard, which every pin borrows"
)]
fn set_env(key: &str, value: Option<impl AsRef<std::ffi::OsStr>>) {
    match value {
        // SAFETY: test-only, called with `HOME_TEST_LOCK` held.
        Some(value) => unsafe { std::env::set_var(key, value) },
        // SAFETY: test-only, called with `HOME_TEST_LOCK` held.
        None => unsafe { std::env::remove_var(key) },
    }
}

impl Drop for HomeSandbox {
    fn drop(&mut self) {
        // Join BEFORE clearing the override, not after and not per-test. A
        // worker still running past the join bound is detached, so its next
        // home read resolves whichever `HOME_OVERRIDE` is installed then — a
        // later test's sandbox under one-process `cargo test` — and never the
        // operator's real `$HOME` (a `cfg(test)` home read with no override
        // panics inside the worker's own `catch_unwind`). Doing it here rather
        // than asking each test to call the join fns covers the tests that
        // never thought about it — which is every test that will ever be
        // added. Two registries: the TUI's own `spawn_worker` handles
        // (joinable OS threads) and [`join_background_tasks`] for detach
        // mechanisms that hand back no joinable handle at all (e.g.
        // `tokio::task::spawn_blocking`).
        let stuck = join_tui_workers_bounded();
        join_background_tasks();
        // Clear the forget queue, its registered-stores flag, the `/profile`
        // memo and the seed hooks: under `cargo test` the suite is one process,
        // so a leak or an armed hook would reach the next test.
        crate::usage::reset_pending_forgets_for_test();
        crate::usage::reset_profile_fetched_for_test();
        crate::usage::clear_seed_hooks_for_test();
        crate::usage::clear_claude_resets_seed_apply_hooks_for_test();
        crate::usage::clear_codex_compare_hooks_for_test();
        crate::profile::clear_home_override();
        // Clear the process-wide lock-timeout override after the joins above
        // (a worker's last wait still needs the shortened deadline it was
        // posed under), so a test that forgot to clear it cannot leak it into
        // the next one. The callback/feed bounds and the marker-registration
        // pose leak the same way, so they clear together.
        crate::lock::set_state_lock_timeout_override(None);
        crate::usage::set_tick_fetch_deadline_override(None);
        crate::usage::set_hung_fetch_pose(None);
        set_tui_worker_join_timeout_override(None);
        crate::oauth_login::set_callback_read_timeout_override(None);
        crate::oauth_login::set_callback_reader_cap_override(None);
        crate::codex_login::set_callback_read_timeout_override(None);
        crate::pricing::set_fetch_timeout_override(None);
        crate::status::set_fetch_timeout_override(None);
        crate::mcp::jobs::reset_marker_registration_for_test();
        crate::claude_json::set_json_sync_lock_timeout_override(None);
        crate::claude_json::reset_last_synced();
        crate::claude_json::reset_pending_strip_state();
        // Restore the user's own value, after the joins above for the same
        // reason the home override is cleared there: a still-running worker that
        // sees it back resolves outside the sandbox.
        set_env("CLAUDE_CONFIG_DIR", self.prev_config_dir.take());
        set_env("CLAUDE_CODE_SESSION_ID", self.prev_session_id.take());
        set_env("CLAUDE_PID", self.prev_claude_pid.take());
        set_env("CODEX_HOME", self.prev_codex_home.take());
        set_env("SSL_CERT_FILE", self.prev_ssl_cert_file.take());
        set_env("SSL_CERT_DIR", self.prev_ssl_cert_dir.take());
        set_env(
            "CLAUTH_OPERATOR_CODEX_HOME",
            self.prev_operator_codex_home.take(),
        );
        set_env("APPDATA", self.prev_appdata.take());
        set_env("CLAUTH_NO_API", self.prev_no_api.take());
        // A non-panicking miss ran the whole teardown above; panic LAST naming
        // the count and the bound. The unwind then drops the guard (poisoning
        // `HOME_TEST_LOCK`, which the next sandbox recovers) and the tempdir.
        if let Some(msg) = stuck {
            panic!("{msg}");
        }
    }
}

/// The fake values the codex-key pins below use. `HomeSandbox::open` reads them
/// and leaves neither behind for its whole life.
const KNOWN_CODEX_KEYS: [(&str, &str); 2] = [
    ("CODEX_HOME", "/known/codex-home"),
    ("CLAUTH_OPERATOR_CODEX_HOME", "/known/operator-codex-home"),
];

/// Run `check` over a sandbox built under [`KNOWN_CODEX_KEYS`], with the run's
/// own values restored before `HOME_TEST_LOCK` is released. One lock is held
/// across the set, the sandbox and the restore, so the fake values are never
/// live outside it — not even for an unsandboxed reader — and the pin puts
/// them back even when `check` panics.
fn with_known_codex_keys<T>(check: impl FnOnce(HomeSandbox) -> T) -> T {
    let lock = crate::profile::HOME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pins: Vec<(&str, Option<&std::ffi::OsStr>)> = KNOWN_CODEX_KEYS
        .iter()
        .map(|&(key, value)| (key, Some(std::ffi::OsStr::new(value))))
        .collect();
    let pin = EnvPin::under_lock(&lock, &pins);
    let seen = check(HomeSandbox::open_under(&lock));
    drop(pin);
    drop(lock);
    seen
}

/// Both codex keys `open` clears are absent for the sandbox's whole life: a
/// suite run from inside a codex session must not build homes or move links
/// under the real carried home.
#[test]
fn the_home_sandbox_clears_both_codex_home_keys() {
    let inside = with_known_codex_keys(|sandbox| {
        let inside: Vec<Option<std::ffi::OsString>> = KNOWN_CODEX_KEYS
            .iter()
            .map(|&(key, _)| std::env::var_os(key))
            .collect();
        drop(sandbox);
        inside
    });

    for ((key, _), value) in KNOWN_CODEX_KEYS.iter().zip(&inside) {
        assert_eq!(
            value, &None,
            "{key} is cleared for the sandbox's whole life"
        );
    }
}

/// Both codex keys come back on drop at the value the run found: a restore that
/// dropped either leaves every later test in this process reading no operator
/// home.
#[test]
fn the_home_sandbox_restores_both_codex_home_keys() {
    let seen = with_known_codex_keys(|sandbox| {
        drop(sandbox);
        KNOWN_CODEX_KEYS
            .iter()
            .map(|&(key, _)| std::env::var_os(key))
            .collect::<Vec<Option<std::ffi::OsString>>>()
    });

    for ((key, value), seen) in KNOWN_CODEX_KEYS.iter().zip(&seen) {
        assert_eq!(
            seen.as_deref(),
            Some(std::ffi::OsStr::new(value)),
            "{key} comes back with the value the sandbox found"
        );
    }
}

/// The REST kill switch is unset for the sandbox's whole life and comes back on
/// drop: a runner exporting `CLAUTH_NO_API=1` must not turn a listener test's
/// answer into the no-API arm, nor lose its own value to a later test.
#[test]
fn the_home_sandbox_clears_and_restores_the_rest_kill_switch() {
    let lock = crate::profile::HOME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pin = EnvPin::under_lock(&lock, &[("CLAUTH_NO_API", Some(std::ffi::OsStr::new("1")))]);
    let sandbox = HomeSandbox::open_under(&lock);
    let inside = std::env::var_os("CLAUTH_NO_API");
    drop(sandbox);
    let after = std::env::var_os("CLAUTH_NO_API");
    drop(pin);
    drop(lock);

    assert_eq!(inside, None, "the kill switch is unset inside the sandbox");
    assert_eq!(
        after.as_deref(),
        Some(std::ffi::OsStr::new("1")),
        "the kill switch comes back with the value the sandbox found"
    );
}

/// Run a switch fn (`switch_profile`/`switch_off`/`auto_switch_if_needed`, all
/// [`crate::profile::ConfigHandle`]-taking) over an owned `AppConfig` and hand
/// the mutated value back. The fns lock internally and run their post-switch
/// feed republish on the handle, so the test moves the value in and clones it
/// out after — every later assert reads the post-switch state.
pub(crate) fn through_handle<T>(
    config: crate::profile::AppConfig,
    run: impl FnOnce(&crate::profile::ConfigHandle) -> T,
) -> (crate::profile::AppConfig, T) {
    let handle: crate::profile::ConfigHandle =
        std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
    let out = run(&handle);
    let config = handle.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (config, out)
}

/// Completion signals for detached background tasks that have no joinable
/// handle of their own — e.g. the MCP background delegate, which detaches via
/// `tokio::task::spawn_blocking` and drops the returned task handle
/// immediately (see `mcp::launch_background_delegate`). Hoisted here rather
/// than living beside `tui::TEST_WORKERS` because a second subsystem now
/// needs the same join: this is the shared test-helper home, not
/// TUI-specific. Never compiled into the binary.
#[cfg(test)]
static BACKGROUND_TASK_DONE: std::sync::Mutex<Vec<std::sync::mpsc::Receiver<()>>> =
    std::sync::Mutex::new(Vec::new());

/// How long [`join_background_tasks`] waits on one detached task before it
/// gives up and says so. A hang detector, not a race bound: every task that
/// registers here finishes in milliseconds, so nothing legitimate comes close.
/// The point of bounding it at all is that an unbounded `recv` turns a stuck
/// task into a CI job that times out with no output naming what it was waiting
/// on.
#[cfg(test)]
const BACKGROUND_TASK_JOIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Register a detached task's completion receiver so [`HomeSandbox::drop`]
/// can block on it before it clears the home override. The returned sender is
/// the task's contract: send on it as the LAST action, after every
/// `$HOME`-touching step (config load, disk write) is done. A guard bound
/// inside the task drops in reverse declaration order and therefore lands
/// AFTER the send, so any guard whose `Drop` reaches `$HOME` has to be dropped
/// explicitly before it.
///
/// Panics when no home sandbox is alive. The registry is process-global, so a
/// receiver pushed with nothing to drain it sits there until some later,
/// unrelated test's teardown blocks on a task that test never launched — a
/// failure that names the wrong test and reads as a hang in it. Failing at the
/// registration names the caller instead.
#[cfg(test)]
pub(crate) fn register_background_task() -> std::sync::mpsc::Sender<()> {
    assert!(
        crate::profile::home_override_active(),
        "a background task was registered with no home sandbox alive — hold a \
         `HomeSandbox` across the launch, or its completion signal outlives this \
         test and blocks an unrelated one's teardown"
    );
    let (tx, rx) = std::sync::mpsc::channel();
    if let Ok(mut done) = BACKGROUND_TASK_DONE.lock() {
        done.push(rx);
    }
    tx
}

/// How many registered tasks have not been joined yet. Lets a test pin that a
/// driver joined its own detached work rather than leaving it to teardown.
#[cfg(test)]
pub(crate) fn pending_background_tasks() -> usize {
    BACKGROUND_TASK_DONE.lock().map(|d| d.len()).unwrap_or(0)
}

/// Block until every task registered via [`register_background_task`] has
/// signaled completion, or [`BACKGROUND_TASK_JOIN_TIMEOUT`] elapses on one.
///
/// A disconnected channel is a finished wait, not a failure: a task that
/// panics drops its sender while unwinding, and the panic itself is what the
/// run should report.
///
/// Callable while a runtime is still alive, which is the point — a
/// `tokio::task::spawn_blocking` task is scheduled NON-MANDATORY, so dropping
/// its runtime while it is still queued discards it un-run (measured: two
/// detached fan-out delegates spawned, one never entered its closure, its job
/// left `running` past 120s). Draining here, before the drop, is what makes the
/// task's completion something a test can rely on.
#[cfg(test)]
pub(crate) fn join_background_tasks() {
    join_background_tasks_with(BACKGROUND_TASK_JOIN_TIMEOUT);
}

/// [`join_background_tasks`] against a caller-supplied bound, so the timeout
/// branch can be exercised without a test that waits out the real one.
#[cfg(test)]
pub(crate) fn join_background_tasks_with(timeout: std::time::Duration) {
    let pending: Vec<_> = BACKGROUND_TASK_DONE
        .lock()
        .map(|mut d| std::mem::take(&mut *d))
        .unwrap_or_default();
    for rx in pending {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(timeout) {
            let msg = format!(
                "a detached background task did not signal completion within {:?} \
                 (`testutil::join_background_tasks`); it is stuck before its final \
                 send, so the home override cannot be cleared safely",
                timeout
            );
            // This runs inside `HomeSandbox::drop`, where panicking during an
            // unwind aborts the process and buries the original failure.
            if std::thread::panicking() {
                crate::out::errln!("clauth: {msg}");
            } else {
                panic!("{msg}");
            }
        }
    }
}

/// The bound [`HomeSandbox::drop`] waits for TUI workers: [`BACKGROUND_TASK_JOIN_TIMEOUT`],
/// or a shorter value a test poses a hung worker under. Production never sets
/// the override. Reset by `HomeSandbox` (which serializes the whole suite
/// through `HOME_TEST_LOCK`), so a parallel test never sees a leaked override.
#[cfg(test)]
static TUI_WORKER_JOIN_TIMEOUT_OVERRIDE: std::sync::Mutex<Option<std::time::Duration>> =
    std::sync::Mutex::new(None);

/// The bound [`HomeSandbox::drop`] waits for TUI workers: the test-only
/// override when set, else [`BACKGROUND_TASK_JOIN_TIMEOUT`].
#[cfg(test)]
fn tui_worker_join_timeout() -> std::time::Duration {
    if let Some(t) = *TUI_WORKER_JOIN_TIMEOUT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return t;
    }
    BACKGROUND_TASK_JOIN_TIMEOUT
}

/// Set or clear the test-only TUI-worker join bound. `None` restores
/// [`BACKGROUND_TASK_JOIN_TIMEOUT`].
#[cfg(test)]
pub(crate) fn set_tui_worker_join_timeout_override(timeout: Option<std::time::Duration>) {
    *TUI_WORKER_JOIN_TIMEOUT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
}

/// Join every TUI worker bounded, so a worker that never finishes cannot turn a
/// test's teardown into a hung gate. On a miss the stuck workers are detached,
/// and a detached worker's next home read resolves whichever `HOME_OVERRIDE` is
/// installed then — never the operator's real `$HOME`. A panicking miss logs
/// and returns `None`; a non-panicking miss returns the message for
/// [`HomeSandbox::drop`] to panic with LAST, after the rest of the teardown.
#[cfg(test)]
fn join_tui_workers_bounded() -> Option<String> {
    let bound = tui_worker_join_timeout();
    if let Err(n) = crate::tui::join_test_workers_within(bound) {
        let suffix = if n == 1 { "" } else { "s" };
        let msg = format!("{n} TUI worker{suffix} still running past the {bound:?} join bound");
        crate::tui::detach_test_workers();
        if std::thread::panicking() {
            crate::out::errln!(
                "clauth: {msg}; detached, its next home read may resolve the next \
                 sandboxed test's home, never the real one"
            );
            None
        } else {
            Some(msg)
        }
    } else {
        None
    }
}

/// Every delegate job in the sandbox's store, as `id=state` pairs, sorted so a
/// failure message reads the same twice.
#[cfg(test)]
fn job_states() -> Vec<(String, crate::mcp::jobs::JobState)> {
    let mut out: Vec<_> = crate::mcp::jobs::jobs_dir()
        .ok()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let id = e.path().file_stem()?.to_str()?.to_string();
                    let record = crate::mcp::jobs::read(&id)?;
                    Some((id, record.state))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Assert that exactly `count` delegate jobs in the sandbox's store reached
/// `done` — so a job left at `running` reds, which is the shape the wall clock
/// this replaces reported as a timeout.
///
/// A plain assertion, not a poll. Every driver joins its detached tasks before
/// it returns, and a task writes its job file BEFORE its completion send, so
/// the store is final by the time a test reaches here. It replaces two copies
/// of a helper that polled a 10s wall clock instead — which reported a task
/// that never ran as a timeout, always within 60ms of the ceiling, in one
/// whole-suite release run out of three, in a module the diff under test never
/// touched.
#[cfg(test)]
pub(crate) fn assert_jobs_done(count: usize) {
    let states = job_states();
    let done = states
        .iter()
        .filter(|(_, state)| *state == crate::mcp::jobs::JobState::Done)
        .count();
    assert_eq!(
        done, count,
        "every job the run created is finalized once its driver returns: {states:?}"
    );
}

// ── printable-escape-hatch probes ────────────────────────────────────────────
//
// The error types that hold upstream-derived facts (`oauth::TokenFailure`,
// `RefreshError`, `KickError`, `oauth_login::AuthorizeRejection`) are contained
// by NOT being printable: no `Display` means `{e}` does not compile, and no
// `Into<anyhow::Error>` means `?` cannot launder one into something that does.
// Both properties are invisible to a normal assertion, so probe them: the
// inherent method wins method lookup whenever its bound holds, and lookup falls
// through to the blanket trait method when it does not.

pub(crate) struct Probe<T>(std::marker::PhantomData<T>);

impl<T: std::fmt::Display> Probe<T> {
    pub(crate) fn is_display() -> bool {
        true
    }
}

impl<T: Into<anyhow::Error>> Probe<T> {
    pub(crate) fn into_anyhow() -> bool {
        true
    }
}

pub(crate) trait NotDisplay {
    fn is_display() -> bool {
        false
    }
}

impl<T> NotDisplay for Probe<T> {}

pub(crate) trait NotIntoAnyhow {
    fn into_anyhow() -> bool {
        false
    }
}

impl<T> NotIntoAnyhow for Probe<T> {}

impl<T: Send> Probe<T> {
    pub(crate) fn is_send() -> bool {
        true
    }
}

pub(crate) trait NotSend {
    fn is_send() -> bool {
        false
    }
}

impl<T> NotSend for Probe<T> {}

// ── offline rotation-leg harness ─────────────────────────────────────────────
//
// Every rotation decision sits BEHIND an HTTP call, so a refusal deleted from
// `fetch_with_rotation`, `auto_start_kick` or `rotate_one_inner` is invisible to
// any test that cannot answer that call. These live here rather than beside one
// test module because both the scheduler and the oauth suites drive those legs.

/// A loopback stand-in for the Anthropic hosts, answering by request PATH so a
/// leg's request ORDER isn't baked into the fixture. Serves up to `max` requests
/// and returns the path of each one it saw, in order.
///
/// `max` must be set ABOVE what a correct run makes, never equal to it. A
/// must-NOT-call assertion (`!seen.contains(token_endpoint)`) is only meaningful
/// if the listener would have accepted and recorded that call — a `max` sized to
/// the happy path makes the forbidden request invisible and the assertion passes
/// no matter what the code does. That exact fixture bug let a deleted refusal
/// stay green here once already.
///
/// The listener is NON-BLOCKING with two deadlines. A leg that refuses early
/// makes fewer requests than `max`, and a blocking `accept` would hang the suite
/// instead of failing it — the shape a restored refusal has, so the harness
/// would swallow the very mutation it exists to catch. `IDLE_GRACE` is what
/// bounds the "nothing more is coming" case, and must stay above the 5s per-host
/// request spacing or a paced follow-up reads as absent.
pub(crate) fn serve_endpoints(
    max: usize,
    reply: impl Fn(&str, usize) -> (u16, String) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let (base, inner) = serve_endpoints_recording(max, reply);
    let handle = std::thread::spawn(move || {
        inner
            .join()
            .expect("recording listener")
            .into_iter()
            .map(|(path, _body)| path)
            .collect()
    });
    (base, handle)
}

/// [`serve_endpoints`] that also hands back each request's BODY, for a leg
/// whose correctness is in what it sent (the paste door's `redirect_uri` and
/// `state`) rather than in which endpoint it reached. Same listener, same
/// deadlines; `serve_endpoints` is a projection of this one, and this one of
/// [`serve_endpoints_raw`].
pub(crate) fn serve_endpoints_recording(
    max: usize,
    reply: impl Fn(&str, usize) -> (u16, String) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
    let (base, inner) = serve_endpoints_raw(max, reply);
    let handle = std::thread::spawn(move || {
        inner
            .join()
            .expect("raw listener")
            .into_iter()
            .map(|raw| (request_path(&raw), request_body(&raw)))
            .collect()
    });
    (base, handle)
}

/// The request path off a raw request text, as the listener saw it.
pub(crate) fn request_path(raw: &str) -> String {
    raw.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("")
        .to_string()
}

/// The body off a raw request text: everything past the header terminator.
pub(crate) fn request_body(raw: &str) -> String {
    raw.split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default()
}

/// One header's value off a raw request text, matched case-insensitively the
/// way a server reads it; `None` when the request never sent it.
pub(crate) fn request_header(raw: &str, name: &str) -> Option<String> {
    raw.split_once("\r\n\r\n")
        .map_or(raw, |(head, _)| head)
        .lines()
        .skip(1)
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
}

/// Read an ENTIRE HTTP request (headers + any `Content-Length` body) off a
/// stream before the caller writes its response. A close that leaves request
/// bytes unread sends RST instead of FIN, and an RST can discard the client's
/// not-yet-read response. A bodyless GET drains in one read, which is why only
/// the POST-driven servers need this.
pub(crate) fn drain_http_request(sock: &mut impl std::io::Read) -> Vec<u8> {
    let mut req = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        match sock.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                req.extend_from_slice(&tmp[..n]);
                if let Some(hlen) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let cl = req[..hlen]
                        .split(|&b| b == b'\n')
                        .find_map(|line| {
                            std::str::from_utf8(line)
                                .ok()?
                                .to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if req.len() >= hlen + 4 + cl {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    req
}

/// The projection under [`serve_endpoints_recording`]: hands back each
/// request's RAW text, headers included, for a leg whose correctness is in a
/// header it sent (a bearer token, an account id, a content type). It is
/// [`serve_endpoints_raw_with_headers`] replying with no extra headers, so the
/// same listener and deadlines.
pub(crate) fn serve_endpoints_raw(
    max: usize,
    reply: impl Fn(&str, usize) -> (u16, String) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    serve_endpoints_raw_with_headers(max, move |path, i| {
        let (status, body) = reply(path, i);
        (status, Vec::new(), body)
    })
}

/// [`serve_endpoints_raw`] whose replies also carry response headers, for a
/// leg that reads what the server said beside the status (the limiter's
/// rate-limit headers on a kick 429). Same listener, same deadlines.
pub(crate) fn serve_endpoints_raw_with_headers(
    max: usize,
    reply: impl Fn(&str, usize) -> (u16, Vec<(String, String)>, String) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    serve_endpoints_by_request(max, move |raw, i| reply(&request_path(raw), i))
}

/// [`serve_endpoints_raw_with_headers`] whose reply reads the whole raw
/// request, for a stub that answers by a request header (an account id) rather
/// than by path or arrival index. Same listener, same deadlines.
pub(crate) fn serve_endpoints_by_request(
    max: usize,
    reply: impl Fn(&str, usize) -> (u16, Vec<(String, String)>, String) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    /// Long enough for a leg that sleeps on pacing before its FIRST request.
    const FIRST_WAIT: Duration = Duration::from_secs(45);
    /// Above `REQUEST_SPACING_MS` (5s) plus the kick's 2s step delay.
    const IDLE_GRACE: Duration = Duration::from_secs(12);

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("local_addr").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let handle = std::thread::spawn(move || {
        let mut seen: Vec<String> = Vec::new();
        for i in 0..max {
            let deadline = Instant::now()
                + if seen.is_empty() {
                    FIRST_WAIT
                } else {
                    IDLE_GRACE
                };
            let mut sock = loop {
                if Instant::now() > deadline {
                    return seen;
                }
                match listener.accept() {
                    Ok((sock, _)) => break sock,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return seen,
                }
            };
            sock.set_nonblocking(false).ok();
            sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .ok();
            // Drain headers AND any Content-Length body before replying: a
            // close with unread bytes RSTs the client on Windows.
            let mut req = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match sock.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        req.extend_from_slice(&tmp[..n]);
                        if let Some(h) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                            let len = String::from_utf8_lossy(&req[..h])
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if req.len() >= h + 4 + len {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&req).into_owned();
            let (status, headers, body) = reply(&text, i);
            let extra: String = headers
                .iter()
                .map(|(k, v)| format!("{k}: {v}\r\n"))
                .collect();
            let _ = sock.write_all(
                format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            );
            let _ = sock.write_all(body.as_bytes());
            let _ = sock.shutdown(std::net::Shutdown::Write);
            seen.push(text);
        }
        seen
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

/// The rate-limit header block of a real `/v1/messages` 429 from an exhausted
/// 5h window, in its captured order (2026-09-24 on a Max 5x account:
/// `5h-utilization` 1.0, `representative-claim` `five_hour`; a 2026-07-14 Pro
/// capture agrees), with its two epochs supplied by the caller. The capture sent
/// `reset` 6073 s and `weekly_reset` 383473 s past its `Date`, beside
/// `retry-after: 6072`.
pub(crate) fn window_exhaustion_429_headers(
    reset: i64,
    weekly_reset: i64,
) -> Vec<(String, String)> {
    let (reset, weekly_reset) = (reset.to_string(), weekly_reset.to_string());
    [
        ("x-should-retry", "true"),
        (
            "anthropic-ratelimit-unified-representative-claim",
            "five_hour",
        ),
        ("anthropic-ratelimit-unified-upgrade-paths", "upgrade_plan"),
        (
            "anthropic-ratelimit-unified-7d-reset",
            weekly_reset.as_str(),
        ),
        ("anthropic-ratelimit-unified-7d-status", "allowed"),
        ("retry-after", "6072"),
        ("anthropic-ratelimit-unified-overage-status", "rejected"),
        ("anthropic-ratelimit-unified-5h-status", "rejected"),
        ("anthropic-ratelimit-unified-reset", reset.as_str()),
        ("anthropic-ratelimit-unified-5h-utilization", "1.0"),
        ("anthropic-ratelimit-unified-5h-surpassed-threshold", "1.0"),
        ("anthropic-ratelimit-unified-5h-reset", reset.as_str()),
        (
            "anthropic-ratelimit-unified-overage-disabled-reason",
            "org_level_disabled",
        ),
        ("anthropic-ratelimit-unified-fallback-percentage", "0.5"),
        ("anthropic-ratelimit-unified-7d-utilization", "0.62"),
        ("anthropic-ratelimit-unified-status", "rejected"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// A listener bound but never accepted, and its `http://127.0.0.1:PORT` base:
/// a request would queue a connection on it, so `accept` answering
/// `WouldBlock` afterwards ([`assert_nothing_sent`]) proves nothing was sent —
/// at once, with no stub deadline to wait out.
pub(crate) fn deaf_listener() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    (listener, format!("http://127.0.0.1:{port}"))
}

pub(crate) fn assert_nothing_sent(listener: &std::net::TcpListener) {
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("a request reached the endpoint: {other:?}"),
    }
}

pub(crate) fn rotation_fixture_config(
    name: &crate::profile::ProfileName,
) -> crate::profile::ConfigHandle {
    let mut profile = blank_profile(name);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-old".into(),
            refresh_token: Some("rt-old".into()),
            // Far outside the lead window, so the leg is REACTIVE: the 401 is
            // what drives it, not the proactive predicate.
            expires_at: Some(crate::usage::now_ms() as i64 + 86_400_000),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![],
    };
    config.state.profiles.push(name.clone());
    config.state.active_profile = Some(name.clone());
    // The roster first: it names this profile alone, so an earlier fixture's
    // profile in the same sandbox holds no store this one's chain is checked
    // against.
    crate::profile::save_app_state(&config.state).expect("save app state");
    crate::profile::save_profile(&profile).expect("save profile");
    config.profiles.push(profile);
    std::sync::Arc::new(crate::lockorder::RankedMutex::new(config))
}

/// Make the next `save_profile` for `name` fail on its credentials write, so a
/// rotation's persist leg can be driven without root or a mode flip: the write
/// goes through `atomic_write_600`, whose `rename(tmp, credentials.json)` is
/// `EISDIR` once a DIRECTORY sits at that path.
///
/// Aimed at `credentials.json` rather than the profile dir on purpose: it denies
/// exactly the write under test and nothing else, so the leg reaches its persist
/// and fails there. Breaking the whole profile dir would also deny `config.toml`
/// and every session path, making which write failed unattributable. (It used to
/// fail `RotationGuard::acquire` outright, when the rotation lock still lived in
/// that directory; the lock has since moved out of it.)
///
/// Gated with its callers: both are non-macOS tests, and an ungated helper with
/// no macOS caller is a dead-code error that reds that leg on clippy
/// `-D warnings` before a test runs.
#[cfg(not(target_os = "macos"))]
pub(crate) fn block_credentials_write(name: &crate::profile::ProfileName) {
    let path = crate::profile::profile_subpath(name, "credentials.json").expect("credentials path");
    if path.is_file() {
        std::fs::remove_file(&path).expect("drop the fixture's credentials file");
    }
    std::fs::create_dir(&path).expect("block the credentials path with a directory");
}

/// Make `dir` refuse to create files for the guard's lifetime, so a test can
/// drive a save failure without root: on Unix the dir's mode drops to 0o500
/// (no write bit), on Windows a deny ACE for Everyone (`(WD,AD)`) refuses a
/// new file. Windows still lets a new subdirectory through it (CI's
/// `windows-latest`, 2026-10-21), so a fault a test poses is a new FILE. The
/// constructor probes a real file write so a fault that never bites fails by
/// name instead of greening the test; `Drop` restores best-effort and never
/// asserts.
#[cfg(test)]
pub(crate) struct UnwritableDir {
    path: PathBuf,
}

#[cfg(test)]
impl UnwritableDir {
    pub(crate) fn new(path: &Path) -> Self {
        let guard = Self {
            path: path.to_path_buf(),
        };
        guard.arm();
        guard.probe();
        guard
    }

    #[cfg(unix)]
    fn arm(&self) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o500))
            .unwrap_or_else(|e| {
                panic!(
                    "UnwritableDir: chmod 0o500 {} failed: {e}",
                    self.path.display()
                )
            });
    }

    #[cfg(windows)]
    fn arm(&self) {
        let out = Command::new(icacls())
            .arg(&self.path)
            .arg("/deny")
            .arg("*S-1-1-0:(WD,AD)")
            .output()
            .unwrap_or_else(|e| panic!("UnwritableDir: spawn icacls failed: {e}"));
        if !out.status.success() {
            panic!(
                "UnwritableDir: icacls /deny {} failed: {}",
                self.path.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn probe(&self) {
        let probe = self
            .path
            .join(format!(".unwritable-probe-{}", std::process::id()));
        match std::fs::write(&probe, b"probe") {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                panic!(
                    "UnwritableDir({}) accepted a probe write",
                    self.path.display()
                );
            }
            Err(e) => panic!(
                "UnwritableDir({}) probe: expected PermissionDenied, got {e}",
                self.path.display()
            ),
        }
    }
}

#[cfg(test)]
impl Drop for UnwritableDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o700));
        }
        #[cfg(windows)]
        {
            let _ = Command::new(icacls())
                .arg(&self.path)
                .arg("/remove:d")
                .arg("*S-1-1-0")
                .output();
        }
    }
}

#[cfg(windows)]
fn icacls() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("icacls.exe")
}

/// RAII pin redirecting every Anthropic endpoint the rotation legs touch —
/// `/usage`, the token endpoint, and the `/v1/messages` kick — at one loopback
/// listener, and clearing them on drop even if the test panics. Also resets the
/// per-host request spacing, or the second request in a leg sleeps out
/// `REQUEST_SPACING_MS`, and the adopt's token → uuid memo, which is
/// process-lifetime: a fake token two tests share would otherwise let the first
/// answer the second's probe and delete the very request it asserts on.
///
/// Rotation decisions all sit BEHIND an HTTP call, so without this the refusals
/// in `fetch_with_rotation` / `auto_start_kick` / `rotate_one_inner` are covered
/// by nothing.
///
/// It BORROWS the [`HomeSandbox`] rather than documenting "outlive me": the
/// overrides are process-globals serialized by `HOME_TEST_LOCK`, which the home
/// sandbox holds, so dropping the home first would release that lock while the
/// overrides are still set and let the next test run against them. As a borrow
/// that inversion is E0505 at compile time instead of a race nothing checks.
pub(crate) struct EndpointSandbox<'a>(std::marker::PhantomData<&'a HomeSandbox>);

impl<'a> EndpointSandbox<'a> {
    /// Point every endpoint at `base` (an `http://127.0.0.1:PORT` listener).
    pub(crate) fn new(_home: &'a HomeSandbox, base: &str) -> Self {
        crate::oauth::set_endpoint_overrides(
            &format!("{base}/v1/oauth/token"),
            &format!("{base}/v1/messages?beta=true"),
        );
        crate::usage::set_usage_endpoint_override(
            &format!("{base}/api/oauth/usage"),
            &format!("{base}/api/oauth/profile"),
        );
        crate::usage::reset_request_slots();
        crate::usage::reset_identity_memo();
        crate::oauth::reset_stored_probe_suppression();
        Self(std::marker::PhantomData)
    }
}

impl Drop for EndpointSandbox<'_> {
    fn drop(&mut self) {
        // Join the TUI workers BEFORE clearing the endpoint overrides: a
        // worker whose HTTP fires once the overrides are gone hits the
        // test-build endpoint guard (its panic swallowed by `catch_unwind`),
        // so a test that forgot `join_test_workers()` would otherwise lose
        // the worker that proves its anchor half and stay green. Bounded like
        // `HomeSandbox::drop`, and never asserting here — this fixture's drop
        // must not panic, so a miss detaches the stuck workers and logs the
        // message instead of handing it to a later teardown that can no
        // longer see them.
        let stuck = join_tui_workers_bounded();
        crate::oauth::clear_endpoint_overrides();
        crate::usage::clear_usage_endpoint_override();
        crate::usage::reset_request_slots();
        crate::usage::reset_identity_memo();
        crate::oauth::reset_stored_probe_suppression();
        if let Some(msg) = stuck {
            crate::out::errln!("clauth: {msg}");
        }
    }
}

/// RAII pin pointing the codex token endpoint — the wire behind
/// `codex_auth::refresh_codex_chain`, which `standby_tick` hardwires — at
/// `base`, cleared on drop even if the test panics. Borrows the
/// [`HomeSandbox`] for the reason [`EndpointSandbox`] does: the override is a
/// process-global serialized by `HOME_TEST_LOCK`, and a fixture panic between
/// two plain set/clear calls would leave it pointing the next test at a dead
/// port.
pub(crate) struct CodexTokenUrlSandbox<'a>(std::marker::PhantomData<&'a HomeSandbox>);

impl<'a> CodexTokenUrlSandbox<'a> {
    pub(crate) fn new(_home: &'a HomeSandbox, base: &str) -> Self {
        crate::codex_auth::set_token_url_override(&format!("{base}/oauth/token"));
        Self(std::marker::PhantomData)
    }
}

impl Drop for CodexTokenUrlSandbox<'_> {
    fn drop(&mut self) {
        crate::codex_auth::clear_token_url_override();
    }
}

/// RAII `CLAUDE_CONFIG_DIR` pin: forces the var for its lifetime and restores the
/// previous value on drop (even on panic). Required by any test exercising a path
/// that reads the session's config dir — `which::session_auth`,
/// `which::resolve_active`, and everything attributing loaded credentials.
///
/// It BORROWS the [`HomeSandbox`] for the same reason [`EndpointSandbox`] does:
/// the env is a process-global serialized by `HOME_TEST_LOCK`, which the home
/// sandbox holds, so dropping the home first would release that lock with this
/// pin still standing and let the next test run against it. As a borrow that
/// inversion is E0505 at compile time instead of a race nothing checks.
pub(crate) struct ConfigDirSandbox<'a> {
    _pin: EnvPin<'a>,
}

impl<'a> ConfigDirSandbox<'a> {
    pub(crate) fn new(home: &'a HomeSandbox, dir: &Path) -> Self {
        Self {
            _pin: EnvPin::new(home, &[("CLAUDE_CONFIG_DIR", Some(dir.as_os_str()))]),
        }
    }
}

/// One or more process env pins, restored to their previous values on drop
/// (even on panic), in reverse order. Same contract as every pin here: the env
/// is process-global, serialized by `HOME_TEST_LOCK`, so the pin BORROWS the
/// [`HomeSandbox`] that holds it (or, through `under_lock`, the lock guard
/// itself); dropping the holder first is E0505 at compile time instead of a
/// race nothing checks.
pub(crate) struct EnvPin<'a> {
    prevs: Vec<(String, Option<std::ffi::OsString>)>,
    _home: std::marker::PhantomData<&'a HomeSandbox>,
}

impl<'a> EnvPin<'a> {
    pub(crate) fn new(_home: &'a HomeSandbox, pins: &[(&str, Option<&std::ffi::OsStr>)]) -> Self {
        Self::pin(pins)
    }

    /// The same pin for a caller holding `HOME_TEST_LOCK` with no sandbox
    /// open yet: a value the sandbox must find at open is set here first.
    fn under_lock(
        _held: &'a crate::lockorder::RankedGuard<'static, ()>,
        pins: &[(&str, Option<&std::ffi::OsStr>)],
    ) -> Self {
        Self::pin(pins)
    }

    fn pin(pins: &[(&str, Option<&std::ffi::OsStr>)]) -> Self {
        let prevs = pins
            .iter()
            .map(|&(key, value)| {
                let prev = std::env::var_os(key);
                set_env(key, value);
                (key.to_string(), prev)
            })
            .collect();
        Self {
            prevs,
            _home: std::marker::PhantomData,
        }
    }
}

impl Drop for EnvPin<'_> {
    fn drop(&mut self) {
        for (key, prev) in self.prevs.drain(..).rev() {
            set_env(&key, prev);
        }
    }
}

/// The body of the fake `claude` the agentgear lifecycle pins stage.
/// `@VERSION@` is substituted with the crate version at write time so the
/// entry the shim reports is never stale against the embedded tree. When
/// `CLAUDE_SHIM_FAIL_INSTALL` holds a non-empty value, `plugin install` prints
/// a prose marker to stderr and exits 7 instead of succeeding; every other
/// command is unaffected.
#[cfg(unix)]
const FAKE_CLAUDE_SHIM: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$CLAUDE_SHIM_LOG"
printf '%s\t%s\n' "${CLAUDE_CONFIG_DIR-}" "$*" >> "$CLAUDE_SHIM_LOG.spawns"
# The file behind every `--settings <file>` argument, one line each: the
# runtime that wrote it removes it when it drops, before a test can read it.
prev=
for arg in "$@"; do
  if [ "$prev" = "--settings" ] && [ -f "$arg" ]; then
    { tr -d '\n' < "$arg"; printf '\n'; } >> "$CLAUDE_SHIM_LOG.settings"
  fi
  prev=$arg
done
# Opt-in: dump this child's environment, so a test can pin what the spawn
# exports (the per-run job id tag included). Lands before every exit branch.
if [ -n "${CLAUDE_SHIM_ENV_DUMP-}" ]; then
  env > "$CLAUDE_SHIM_ENV_DUMP"
fi
# Opt-in: a process in its own session, the shape a delegate's Bash call
# leaves behind — the Bash runs in its own session, so a `&` child it starts
# sits outside this delegate's process group and inherits this child's
# environment, the per-run stop tag included. Records its own pid (the exec
# keeps it) into the named file, then runs the named binary for 600 s: the
# real Bash tool refuses a bare `sleep`, so tests pass a renamed copy.
if [ -n "${CLAUDE_SHIM_ESCAPED_HOLD-}" ]; then
  setsid sh -c 'printf "%s\n" "$$" > "$1"; exec "$2" 600' sh "$CLAUDE_SHIM_ESCAPED_HOLD" "$CLAUDE_SHIM_ESCAPED_BIN" &
fi
# Opt-in: a process outside both sweeps — its own session, so the group stop
# misses it, and a scrubbed environment, so the tag sweep cannot see it — that
# inherits this child's stdout and stderr and holds them open long after the
# child exits. The shape a stop cannot end, and the one that makes the run's
# post-exit pipe wait spend its whole grace. Records its pid, then runs the
# named binary for 600 s.
if [ -n "${CLAUDE_SHIM_UNSEEN_HOLD-}" ]; then
  setsid sh -c 'printf "%s\n" "$$" > "$1"; exec env -i "$2" 600' sh "$CLAUDE_SHIM_UNSEEN_HOLD" "$CLAUDE_SHIM_UNSEEN_BIN" &
fi
# Opt-in: a grandchild subshell inherits this child's stderr (the pipe clauth
# reads) and stays alive for the named seconds while the child exits at once,
# so a test can pin that the run finalizes on the child's exit without waiting
# on the grandchild's pipe.
if [ -n "${CLAUDE_SHIM_GRANDCHILD_HOLD-}" ]; then
  ( sleep "$CLAUDE_SHIM_GRANDCHILD_HOLD" ) &
  exit 0
fi
# Opt-in: write a fake transcript record keyed by the pinned delegate session
# id, so a test can pin that an isolated stop's rescue lifted it into the
# global store.
if [ -n "${CLAUDE_SHIM_TRANSCRIPT-}" ]; then
  mkdir -p "$CLAUDE_CONFIG_DIR/projects/-fake-cwd"
  printf '{"sessionId":"%s","type":"user"}\n' "$CLAUTH_DELEGATE_SESSION_ID" > "$CLAUDE_CONFIG_DIR/projects/-fake-cwd/$CLAUTH_DELEGATE_SESSION_ID.jsonl"
fi
# Opt-in: a delegate kept alive until signalled, for the stop tests: record
# this shim's pid and a same-group grandchild's pid (one per line), then wait
# on SIGTERM/SIGINT, appending which arrived before exiting 0. The grandchild
# dies with the group signal, which is what unblocks the wait for the trap.
# With CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD the grandchild ignores SIGTERM
# instead, so only the group SIGKILL after the grace can end it: a descendant
# that ignores the SIGTERM (a backgrounded shell job's shape) is what the
# grace exists for.
if [ -n "${CLAUDE_SHIM_SIGNAL_HOLD-}" ]; then
  if [ -n "${CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD-}" ]; then
    ( trap '' TERM; sleep 600 ) &
  else
    ( sleep 600 ) &
  fi
  printf '%s\n' "$$" > "$CLAUDE_SHIM_SIGNAL_HOLD"
  printf '%s\n' "$!" >> "$CLAUDE_SHIM_SIGNAL_HOLD"
  trap 'trap "" TERM; sleep "${CLAUDE_SHIM_TERM_DELAY:-0}"; printf "%s\n" TERM >> "$CLAUDE_SHIM_SIGNAL_HOLD"; exit 0' TERM
  trap 'printf "%s\n" INT >> "$CLAUDE_SHIM_SIGNAL_HOLD"; exit 0' INT
  while :; do sleep 1; done
fi
# Opt-in scripted failure: print the named stderr text and exit with the named
# code, so a test drives a delegate's non-zero-exit path through a real spawn.
if [ -n "${CLAUDE_SHIM_STDERR-}" ]; then
  printf '%s\n' "$CLAUDE_SHIM_STDERR" >&2
  exit "${CLAUDE_SHIM_EXIT-1}"
fi
# Opt-in: a delegate's row is registered by the mcp that spawns us and re-keyed
# onto our pid once we exist. When this var names a file, wait for that re-key
# (a row under the live-sessions registry whose pid is ours) and copy the row
# out, so a test can read what the registry holds while this child still runs.
if [ -n "${CLAUDE_SHIM_ROW_DUMP-}" ]; then
  i=0
  while [ "$i" -lt 10 ]; do
    for row in "$HOME"/.clauth/live_sessions/*.json; do
      [ -f "$row" ] || continue
      if grep -q "\"pid\":$$," "$row" 2>/dev/null; then
        cp "$row" "$CLAUDE_SHIM_ROW_DUMP"
        exit 0
      fi
    done
    i=$((i + 1))
    sleep 1
  done
  exit 0
fi
# Like the real background launch: the job service takes the session, the
# launch returns at once, and the job record names the config dir it reads.
# The record is written through that config dir, as Claude Code writes it.
# A `/background` prompt stands in for a foreground session moved to the
# background from its terminal, which leaves the launcher the same record.
for arg in "$@"; do
  case "$arg" in
    --bg|--background|/background)
      : "${CLAUDE_CONFIG_DIR:?}"
      job="$CLAUDE_CONFIG_DIR/jobs/fakebg$$"
      mkdir -p "$job"
      printf '{"state":"working","respawnFlags":[],"providerEnv":{"CLAUDE_CONFIG_DIR":"%s"},"sessionId":"fakebg%s-0a6e-4b11-883e-fca3a218ae52"}\n' "$CLAUDE_CONFIG_DIR" "$$" > "$job/state.json"
      mkdir -p "$CLAUDE_CONFIG_DIR/projects/-fake-cwd"
      printf '{"type":"user"}\n' > "$CLAUDE_CONFIG_DIR/projects/-fake-cwd/fakebg$$.jsonl"
      exit 0
      ;;
  esac
done
case "$1" in
  --version)
    echo "2.1.220 (Claude Code)"
    ;;
  plugin)
    case "$2" in
      list)
        # [] until an install happened, then the clauth entry with an existing
        # installPath (agentgear's verify_present checks the path on disk).
        if [ "$3" = "--json" ]; then
          if [ -f "$CLAUDE_SHIM_STATE" ]; then
            printf '[{"id":"clauth@clauth","version":"@VERSION@","enabled":true,"installPath":"%s"}]\n' "$CLAUDE_SHIM_TREE"
          else
            echo '[]'
          fi
        fi
        ;;
      marketplace)
        case "$3" in
          list)
            # The registered marketplace as `marketplace list --json` reads it:
            # recorded at add time, so agentgear's probe can compare the path.
            if [ -f "$CLAUDE_SHIM_MKT_STATE" ]; then
              printf '[{"name":"clauth","path":"%s"}]\n' "$(cat "$CLAUDE_SHIM_MKT_STATE")"
            else
              echo '[]'
            fi
            ;;
          add)
            # Re-add over the same name re-points, like the real CLI.
            printf '%s\n' "$4" > "$CLAUDE_SHIM_MKT_STATE"
            ;;
        esac
        ;;
      install)
        if [ -n "${CLAUDE_SHIM_FAIL_INSTALL-}" ]; then
          printf 'boom\356\200\200\n' >&2
          exit 7
        fi
        : > "$CLAUDE_SHIM_STATE"
        # The registry clauth's own probe reads: write the user-scope entry so
        # the Services tab recompute after the install sees it.
        mkdir -p "$CLAUDE_CONFIG_DIR/plugins"
        printf '{"plugins":{"clauth@clauth":[{"scope":"user","version":"@VERSION@","installedAt":"2026-08-25T00:00:00.000Z","installPath":"%s"}]}}\n' "$CLAUDE_SHIM_TREE" > "$CLAUDE_CONFIG_DIR/plugins/installed_plugins.json"
        ;;
    esac
    ;;
  *)
    # Opt-in: a foreground session spawn (never `--version`, `plugin`, or a
    # `--bg` launch, which exits above) exits with the named code, so a test
    # drives a launch whose child exits non-zero.
    exit "${CLAUDE_SHIM_SESSION_EXIT-0}"
    ;;
esac
exit 0
"#;

/// A stateful fake `claude` on a PATH prefix, plus the hermetic env pins the
/// agentgear lifecycle needs (home, data dir, runtime dir, the shim's own
/// vars). It
/// mutates process-global env, so it BORROWS the [`HomeSandbox`] whose
/// `HOME_TEST_LOCK` serializes every other env pin in the suite (the
/// `ConfigDirSandbox` pattern). The prefix keeps the original PATH behind it,
/// so concurrent tests that spawn `sh`/`true` still resolve them; only the
/// FIRST `claude` hit changes, and nothing else in the test binary spawns
/// `claude` (the version/hdr/mcp probes are all `cfg!(test)`-skipped).
#[cfg(unix)]
pub(crate) struct FakeClaude<'a> {
    _home: std::marker::PhantomData<&'a HomeSandbox>,
    _tmp: tempfile::TempDir,
    log: std::path::PathBuf,
    prev_path: std::ffi::OsString,
    prev_home: Option<std::ffi::OsString>,
    prev_data: Option<std::ffi::OsString>,
    prev_runtime: Option<std::ffi::OsString>,
    prev_tree: Option<std::ffi::OsString>,
    prev_state: Option<std::ffi::OsString>,
    prev_mkt_state: Option<std::ffi::OsString>,
    prev_log: Option<std::ffi::OsString>,
    prev_fail_install: Option<std::ffi::OsString>,
    prev_row_dump: Option<std::ffi::OsString>,
    prev_stderr: Option<std::ffi::OsString>,
    prev_exit: Option<std::ffi::OsString>,
    prev_grandchild_hold: Option<std::ffi::OsString>,
    prev_session_exit: Option<std::ffi::OsString>,
    prev_signal_hold: Option<std::ffi::OsString>,
    prev_term_ignoring: Option<std::ffi::OsString>,
    prev_transcript: Option<std::ffi::OsString>,
    prev_escaped_hold: Option<std::ffi::OsString>,
    prev_escaped_bin: Option<std::ffi::OsString>,
    prev_unseen_hold: Option<std::ffi::OsString>,
    prev_unseen_bin: Option<std::ffi::OsString>,
    prev_term_delay: Option<std::ffi::OsString>,
    prev_env_dump: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl<'a> FakeClaude<'a> {
    /// The full harness: the shim on a PATH prefix ahead of the operator's
    /// own PATH.
    pub(crate) fn new(home: &'a HomeSandbox) -> Self {
        let prev_path = std::env::var_os("PATH").expect("PATH is set");
        Self::stage(home, &prev_path, Some(FAKE_CLAUDE_SHIM), false)
    }

    /// The same pins with a claude-free PATH (empty shim dir + a minimal
    /// tail), so agentgear's claude backend is undetected and the lifecycle
    /// converges to `NoOp` without spawning anything.
    pub(crate) fn new_without_claude(home: &'a HomeSandbox) -> Self {
        Self::stage(home, std::ffi::OsStr::new("/usr/bin:/bin"), None, false)
    }

    /// The success pins with `CLAUDE_SHIM_FAIL_INSTALL` set to `1`, so the shim's
    /// `plugin install` prints the prose marker to stderr and exits 7, and the
    /// install failure's own error carries the marker into the toast.
    pub(crate) fn new_failing_install(home: &'a HomeSandbox) -> Self {
        let prev_path = std::env::var_os("PATH").expect("PATH is set");
        Self::stage(home, &prev_path, Some(FAKE_CLAUDE_SHIM), true)
    }

    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    fn stage(
        home: &'a HomeSandbox,
        path_tail: &std::ffi::OsStr,
        shim: Option<&str>,
        fail_install: bool,
    ) -> Self {
        let tmp = tempfile::tempdir_in(home.home()).expect("shim dir");
        let data = tmp.path().join("data");
        let run = tmp.path().join("run");
        let tree = tmp.path().join("install-tree");
        for dir in [&data, &run, &tree] {
            std::fs::create_dir_all(dir).expect("create dir");
        }
        if let Some(shim) = shim {
            let shim_path = tmp.path().join("claude");
            std::fs::write(
                &shim_path,
                shim.replace("@VERSION@", env!("CARGO_PKG_VERSION")),
            )
            .expect("write shim");
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&shim_path)
                .expect("shim meta")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&shim_path, perms).expect("chmod shim");
        }

        let pin = |key: &str, value: &std::path::Path| {
            let prev = std::env::var_os(key);
            // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
            unsafe { std::env::set_var(key, value) };
            prev
        };
        let prev_path = std::env::var_os("PATH").expect("PATH is set");
        let mut path = std::ffi::OsString::from(tmp.path());
        path.push(":");
        path.push(path_tail);
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("PATH", path) };
        let prev_data = pin("XDG_DATA_HOME", &data);
        // The home pin is what keeps `dirs`-based resolution inside the sandbox
        // on macOS: there `data_dir()` derives from `$HOME` alone and ignores
        // `XDG_DATA_HOME`, so the data pin above is a no-op for agentgear's
        // tree root.
        let prev_home = pin("HOME", home.home());
        let prev_runtime = pin("XDG_RUNTIME_DIR", &run);
        let prev_tree = pin("CLAUDE_SHIM_TREE", &tree);
        let prev_state = pin("CLAUDE_SHIM_STATE", &tmp.path().join("state"));
        let prev_mkt_state = pin("CLAUDE_SHIM_MKT_STATE", &tmp.path().join("mkt-state"));
        let log = tmp.path().join("log");
        let prev_log = pin("CLAUDE_SHIM_LOG", &log);
        let prev_fail_install = std::env::var_os("CLAUDE_SHIM_FAIL_INSTALL");
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe {
            if fail_install {
                std::env::set_var("CLAUDE_SHIM_FAIL_INSTALL", "1");
            } else {
                std::env::remove_var("CLAUDE_SHIM_FAIL_INSTALL");
            }
        }
        let prev_row_dump = std::env::var_os("CLAUDE_SHIM_ROW_DUMP");
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the dump branch.
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_ROW_DUMP");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the failure branch.
        let prev_stderr = std::env::var_os("CLAUDE_SHIM_STDERR");
        let prev_exit = std::env::var_os("CLAUDE_SHIM_EXIT");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_STDERR");
            std::env::remove_var("CLAUDE_SHIM_EXIT");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the grandchild branch.
        let prev_grandchild_hold = std::env::var_os("CLAUDE_SHIM_GRANDCHILD_HOLD");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_GRANDCHILD_HOLD");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would make every session spawn exit non-zero.
        let prev_session_exit = std::env::var_os("CLAUDE_SHIM_SESSION_EXIT");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_SESSION_EXIT");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the signal-hold
        // branch.
        let prev_signal_hold = std::env::var_os("CLAUDE_SHIM_SIGNAL_HOLD");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_SIGNAL_HOLD");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the transcript
        // branch.
        let prev_transcript = std::env::var_os("CLAUDE_SHIM_TRANSCRIPT");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_TRANSCRIPT");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would turn every signal-hold grandchild
        // TERM-ignoring.
        let prev_term_ignoring = std::env::var_os("CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the escaped
        // branch.
        let prev_escaped_hold = std::env::var_os("CLAUDE_SHIM_ESCAPED_HOLD");
        let prev_escaped_bin = std::env::var_os("CLAUDE_SHIM_ESCAPED_BIN");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_ESCAPED_HOLD");
            std::env::remove_var("CLAUDE_SHIM_ESCAPED_BIN");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the unseen-hold
        // branch.
        let prev_unseen_hold = std::env::var_os("CLAUDE_SHIM_UNSEEN_HOLD");
        let prev_unseen_bin = std::env::var_os("CLAUDE_SHIM_UNSEEN_BIN");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_UNSEEN_HOLD");
            std::env::remove_var("CLAUDE_SHIM_UNSEEN_BIN");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop. An
        // inherited value would slow every signal-hold shim's TERM exit.
        let prev_term_delay = std::env::var_os("CLAUDE_SHIM_TERM_DELAY");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_TERM_DELAY");
        }
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        // An inherited value would send every shim call down the env-dump
        // branch.
        let prev_env_dump = std::env::var_os("CLAUDE_SHIM_ENV_DUMP");
        unsafe {
            std::env::remove_var("CLAUDE_SHIM_ENV_DUMP");
        }
        Self {
            _home: std::marker::PhantomData,
            _tmp: tmp,
            log,
            prev_path,
            prev_home,
            prev_data,
            prev_runtime,
            prev_tree,
            prev_state,
            prev_mkt_state,
            prev_log,
            prev_fail_install,
            prev_row_dump,
            prev_stderr,
            prev_exit,
            prev_grandchild_hold,
            prev_session_exit,
            prev_signal_hold,
            prev_term_ignoring,
            prev_transcript,
            prev_escaped_hold,
            prev_escaped_bin,
            prev_unseen_hold,
            prev_unseen_bin,
            prev_term_delay,
            prev_env_dump,
        }
    }

    pub(crate) fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Every call the shim answered, as `(CLAUDE_CONFIG_DIR, argv)`, in call
    /// order; an unset `CLAUDE_CONFIG_DIR` reads as the empty string.
    pub(crate) fn spawns(&self) -> Vec<(String, String)> {
        let mut path = self.log.clone().into_os_string();
        path.push(".spawns");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(dir, argv)| (dir.to_string(), argv.to_string()))
            .collect()
    }

    /// The settings file behind every `--settings <file>` argument the shim
    /// was handed, parsed, in call order.
    pub(crate) fn settings_files(&self) -> Vec<serde_json::Value> {
        let mut path = self.log.clone().into_os_string();
        path.push(".settings");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("a captured settings file parses"))
            .collect()
    }

    /// Point the shim's opt-in live-row dump at `path`: the shim waits for its
    /// own row to be re-keyed and copies the row there. Restored on drop like
    /// every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_row_dump(&mut self, path: &std::path::Path) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_ROW_DUMP", path) };
    }

    /// Script the shim's failure: the named text printed to stderr and the
    /// named exit code, so a test drives a delegate's non-zero-exit path
    /// through a real spawn. Restored on drop like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_scripted_failure(&mut self, stderr: &str, exit: &str) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe {
            std::env::set_var("CLAUDE_SHIM_STDERR", stderr);
            std::env::set_var("CLAUDE_SHIM_EXIT", exit);
        }
    }

    /// Make the shim exit at once while a grandchild subshell inherits stderr
    /// and stays alive for the named seconds, so a test pins that the run
    /// finalizes on the child's exit without waiting on the grandchild's pipe.
    /// Restored on drop like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_grandchild_hold(&mut self, secs: &str) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_GRANDCHILD_HOLD", secs) };
    }

    /// Make the session spawn exit with `code` while `--version` and `plugin`
    /// calls still succeed, so a launch reaches its child and sees it fail.
    /// Restored on drop like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_session_exit(&mut self, code: &str) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_SESSION_EXIT", code) };
    }

    /// Point the shim's signal-hold opt-in at `path`: the shim records its own
    /// pid and a grandchild's pid there (one per line), waits until signalled,
    /// and appends the signal name it got before exiting 0. Restored on drop
    /// like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_signal_hold(&mut self, path: &std::path::Path) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_SIGNAL_HOLD", path) };
    }

    /// Make the shim write a fake transcript keyed by the pinned delegate
    /// session id before whatever it does next, so a test can pin that an
    /// isolated stop's rescue lifted it. Restored on drop like every other
    /// pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_transcript(&mut self) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_TRANSCRIPT", "1") };
    }

    /// Make the signal-hold grandchild ignore SIGTERM, so a stop test can pin
    /// that the group SIGKILL after the grace ends a TERM-surviving
    /// descendant. Restored on drop like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_term_ignoring_grandchild(&mut self) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD", "1") };
    }

    /// Point the shim's escaped-process opt-in at `record` and the long-lived
    /// binary it runs: the shim backgrounds that binary in its own session —
    /// outside the delegate's process group, the measured shape of a Bash
    /// call's `&` child — and records its pid in `record`. Restored on drop
    /// like every other pin. The fixture backgrounds it with `setsid`, so the
    /// helper takes its callers' platform gate.
    #[cfg(target_os = "linux")]
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_escaped_hold(&mut self, bin: &std::path::Path, record: &std::path::Path) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe {
            std::env::set_var("CLAUDE_SHIM_ESCAPED_BIN", bin);
            std::env::set_var("CLAUDE_SHIM_ESCAPED_HOLD", record);
        }
    }

    /// Point the shim's unseen-hold opt-in at `record` and the long-lived
    /// binary it runs: a process in its own session with a scrubbed
    /// environment — outside both the group stop and the tag sweep — that
    /// inherits the shim's stdout and stderr and holds them open after the
    /// shim exits. Records its own pid. The fixture backgrounds it with
    /// `setsid` and `env -i`, so the helper takes its callers' platform gate.
    /// Restored on drop like every other pin.
    #[cfg(target_os = "linux")]
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_unseen_hold(&mut self, bin: &std::path::Path, record: &std::path::Path) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe {
            std::env::set_var("CLAUDE_SHIM_UNSEEN_BIN", bin);
            std::env::set_var("CLAUDE_SHIM_UNSEEN_HOLD", record);
        }
    }

    /// Make the shim's TERM trap sleep the named seconds before it records
    /// the signal and exits, so a stop test can pose a delegate's measured
    /// SIGTERM-to-exit time. Restored on drop like every other pin.
    #[cfg(target_os = "linux")]
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_term_delay(&mut self, secs: &str) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_TERM_DELAY", secs) }
    }

    /// Point the shim's env-dump opt-in at `path`: the shim writes its own
    /// environment there at startup, so a test can pin what the spawn
    /// exports. Restored on drop like every other pin.
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn set_env_dump(&mut self, path: &std::path::Path) {
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("CLAUDE_SHIM_ENV_DUMP", path) };
    }
}

#[cfg(unix)]
impl Drop for FakeClaude<'_> {
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    fn drop(&mut self) {
        // SAFETY: restore the prior values under the same lock the sandbox holds.
        unsafe {
            std::env::set_var("PATH", &self.prev_path);
            for (key, value) in [
                ("XDG_DATA_HOME", &self.prev_data),
                ("HOME", &self.prev_home),
                ("XDG_RUNTIME_DIR", &self.prev_runtime),
                ("CLAUDE_SHIM_TREE", &self.prev_tree),
                ("CLAUDE_SHIM_STATE", &self.prev_state),
                ("CLAUDE_SHIM_MKT_STATE", &self.prev_mkt_state),
                ("CLAUDE_SHIM_LOG", &self.prev_log),
                ("CLAUDE_SHIM_FAIL_INSTALL", &self.prev_fail_install),
                ("CLAUDE_SHIM_ROW_DUMP", &self.prev_row_dump),
                ("CLAUDE_SHIM_STDERR", &self.prev_stderr),
                ("CLAUDE_SHIM_EXIT", &self.prev_exit),
                ("CLAUDE_SHIM_GRANDCHILD_HOLD", &self.prev_grandchild_hold),
                ("CLAUDE_SHIM_SESSION_EXIT", &self.prev_session_exit),
                ("CLAUDE_SHIM_SIGNAL_HOLD", &self.prev_signal_hold),
                (
                    "CLAUDE_SHIM_TERM_IGNORING_GRANDCHILD",
                    &self.prev_term_ignoring,
                ),
                ("CLAUDE_SHIM_TRANSCRIPT", &self.prev_transcript),
                ("CLAUDE_SHIM_ESCAPED_HOLD", &self.prev_escaped_hold),
                ("CLAUDE_SHIM_ESCAPED_BIN", &self.prev_escaped_bin),
                ("CLAUDE_SHIM_UNSEEN_HOLD", &self.prev_unseen_hold),
                ("CLAUDE_SHIM_UNSEEN_BIN", &self.prev_unseen_bin),
                ("CLAUDE_SHIM_TERM_DELAY", &self.prev_term_delay),
                ("CLAUDE_SHIM_ENV_DUMP", &self.prev_env_dump),
            ] {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

/// Drive a real install through the same host the Services tab calls, then
/// write the registry files CC writes that the fake CLI does not, in CC's
/// measured shapes: `known_marketplaces.json` (a directory source at the
/// agentgear pointer carrying an `installLocation`), the `settings.json`
/// `enabledPlugins["clauth@clauth"] = true` enable bit, and the top-level
/// `version: 2` the shim's `installed_plugins.json` omits. agentgear's marker
/// is stamped by the install itself, never written here by hand.
///
/// Fails loudly when the process cwd's `.claude/settings{,.local}.json` sets
/// `enabledPlugins["clauth@clauth"]` or does not parse, because the classifier
/// reads those layers first and the cwd is process-global (named in the
/// message), so it cannot be sandboxed per test.
#[cfg(unix)]
pub(crate) fn healthy_install(config: &Path) {
    refuse_cwd_settings_layer();
    assert!(
        matches!(
            crate::plugin_host::install().expect("install"),
            agentgear::Outcome::Installed
        ),
        "the fixture install must land"
    );
    let pointer = agentgear::current_pointer("clauth", "claude").expect("pointer");
    let registered = pointer.to_string_lossy().into_owned();
    let plugins_dir = config.join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("plugins dir");
    std::fs::write(
        plugins_dir.join("known_marketplaces.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "clauth": {
                "source": {"source": "directory", "path": registered},
                "installLocation": registered,
                "lastUpdated": "2026-10-26T00:00:00.000Z"
            }
        }))
        .expect("seed json"),
    )
    .expect("seed known_marketplaces.json");

    // The shim writes this on `plugin install` but omits the top-level
    // `version: 2` the classifier requires; add it in place, keeping the
    // shim's own row (whose installPath resolves to its live install tree).
    let installed_path = plugins_dir.join("installed_plugins.json");
    let mut installed: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&installed_path).expect("the shim wrote installed_plugins.json"),
    )
    .expect("the shim's registry parses");
    installed["version"] = serde_json::json!(2);
    std::fs::write(
        &installed_path,
        serde_json::to_vec_pretty(&installed).expect("seed json"),
    )
    .expect("seed installed_plugins.json");

    // Install flips the enable bit; the shim never writes settings.json.
    std::fs::write(
        config.join("settings.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "enabledPlugins": {"clauth@clauth": true}
        }))
        .expect("seed json"),
    )
    .expect("seed settings.json");
}

/// Fail loudly when the process cwd's `.claude/settings{,.local}.json` carries
/// an `enabledPlugins["clauth@clauth"]` entry or does not parse: agentgear's
/// classifier reads those layers first, so a checkout with a local disable (or
/// a torn settings file) silently flips every healthy-install verdict. The cwd
/// is process-global, so it cannot be sandboxed per test — this is the loud
/// guard, and the message names the residual.
#[cfg(unix)]
fn refuse_cwd_settings_layer() {
    let cwd = std::env::current_dir().expect("process cwd");
    for name in ["settings.json", "settings.local.json"] {
        let path = cwd.join(".claude").join(name);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!(
                "{} cannot be read ({e}); a healthy-install fixture reads the \
                 process cwd's .claude settings layer first, and agentgear reads \
                 an unreadable layer as needing a heal, so the test cannot be \
                 hermetic while that file is unreadable",
                path.display()
            ),
        };
        let value: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(e) => panic!(
                "{} does not parse as JSON ({e}); a healthy-install fixture reads \
                 the process cwd's .claude settings layer first, so the test \
                 cannot be hermetic while that file is torn",
                path.display()
            ),
        };
        if value
            .get("enabledPlugins")
            .and_then(|plugins| plugins.get("clauth@clauth"))
            .is_some()
        {
            panic!(
                "{} sets enabledPlugins[\"clauth@clauth\"]; a healthy-install \
                 fixture reads the process cwd's .claude settings layer first, so \
                 the test cannot be hermetic while that entry is present",
                path.display()
            );
        }
    }
}

/// RAII `CODEX_HOME` override — [`ConfigDirSandbox`]'s codex twin, same lock
/// discipline, same restore-on-drop.
pub(crate) struct CodexHomeSandbox<'a> {
    prev: Option<std::ffi::OsString>,
    _home: std::marker::PhantomData<&'a HomeSandbox>,
}

impl<'a> CodexHomeSandbox<'a> {
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn new(_home: &'a HomeSandbox, dir: &Path) -> Self {
        let prev = std::env::var_os("CODEX_HOME");
        // SAFETY: test-only, serialized by `HOME_TEST_LOCK`, restored on drop.
        unsafe { std::env::set_var("CODEX_HOME", dir) };
        Self {
            prev,
            _home: std::marker::PhantomData,
        }
    }
}

impl Drop for CodexHomeSandbox<'_> {
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    fn drop(&mut self) {
        // SAFETY: same as `new` — restore the prior value under the same lock.
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var("CODEX_HOME", v),
                None => std::env::remove_var("CODEX_HOME"),
            }
        }
    }
}

/// Seed a plugin registration the heal gate must act on: a `clauth@clauth`
/// user-scope row whose `installPath` is gone. The registry lives under the
/// sandboxed claude dir, so this touches nothing outside it.
#[cfg(unix)]
pub(crate) fn seed_broken_plugin_registration() {
    let dir = crate::profile::claude_dir()
        .expect("claude dir")
        .join("plugins");
    std::fs::create_dir_all(&dir).expect("plugins dir");
    std::fs::write(dir.join("known_marketplaces.json"), "{}").expect("marketplaces");
    std::fs::write(
        dir.join("installed_plugins.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "plugins": {"clauth@clauth": [{"scope": "user", "installPath": "/gone/runtime/plugins/cache"}]}
        }))
        .expect("seed json"),
    )
    .expect("installed");
}

/// RAII tier pin: forces the thread-local color tier for its lifetime, putting
/// the previous pin back on drop (even on panic). Required for a test asserting
/// a non-Full tier's style; in test builds the tier is per-thread and defaults
/// to `Full`, so an unsandboxed Full-tier assertion needs no pin. `!Send` by
/// construction: a pin is a claim on the thread that installed it, and one
/// carried to another thread would restore that thread's empty slot and leave
/// the installing thread pinned.
pub(crate) struct TierSandbox {
    prev: Option<crate::tui::theme::Tier>,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl TierSandbox {
    pub(crate) fn new(tier: crate::tui::theme::Tier) -> Self {
        let prev = crate::tui::theme::tier_override();
        crate::tui::theme::set_tier(tier);
        Self {
            prev,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Drop for TierSandbox {
    fn drop(&mut self) {
        crate::tui::theme::restore_tier(self.prev);
    }
}

/// RAII terminal-family pin, the [`TierSandbox`] shape: forces the ghostty bit
/// for its lifetime and puts the previous value back on drop (even on panic).
/// `!Send` for the same reason the tier pin is.
pub(crate) struct GhosttySandbox {
    prev: bool,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl GhosttySandbox {
    pub(crate) fn new(on: bool) -> Self {
        let prev = crate::tui::theme::ghostty_marks();
        crate::tui::theme::set_ghostty(on);
        Self {
            prev,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Drop for GhosttySandbox {
    fn drop(&mut self) {
        crate::tui::theme::set_ghostty(self.prev);
    }
}

/// A section header's foreground on `Tier::Full` while focus rests in its
/// section: `TEXT` (Catppuccin Mocha `text`, `#cdd6f4`). Literal, so a theme
/// edit cannot move the expectation with it.
pub(crate) const EYEBROW_ACTIVE: ratatui::style::Color = ratatui::style::Color::Rgb(205, 214, 244);
/// A section header's foreground on `Tier::Full` at rest: `TEXT_DIM` (Mocha
/// `subtext0`, `#a6adc8`).
pub(crate) const EYEBROW_AT_REST: ratatui::style::Color = ratatui::style::Color::Rgb(166, 173, 200);

/// Runs `f` on the local calendar day, again whenever the day turned while it
/// ran, so a pin seeded off `today` and a render reading its own clock always
/// agree on the day, a run straddling local midnight included.
pub(crate) fn on_one_local_day<T>(mut f: impl FnMut(chrono::NaiveDate) -> T) -> T {
    loop {
        let today = chrono::Local::now().date_naive();
        let out = f(today);
        if chrono::Local::now().date_naive() == today {
            return out;
        }
    }
}

/// A minimal `Profile` with every optional field unset — tests fill in what
/// they assert on.
pub(crate) fn blank_profile(name: &crate::profile::ProfileName) -> crate::profile::Profile {
    crate::profile::Profile {
        model_picker: None,
        name: name.clone(),
        base_url: None,
        api_key: None,
        auto_start: false,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: Default::default(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: None,
        weekly_threshold: None,
        last_resort: false,
        preferred: false,
        preferred_days: Vec::new(),
        plan_ends: None,
        plan_renews: None,
        rolling_token: false,
        max_auto_spend: None,
        check_weekly: true,
        check_scoped: true,
        check_credit_cap: true,
        bell_threshold: None,
        disabled: false,
        console: None,
        credentials: None,
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    }
}

/// A stored rotating OAuth pair (`credentials.json`'s shape) whose access
/// token is `access` — a profile holding one holds a login.
pub(crate) fn oauth_pair(access: &str) -> crate::profile::ClaudeCredentials {
    crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(format!("{access}-refresh")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// An OAuth profile whose captured credential is `refresh`, so the shared
/// `~/.claude/.credentials.json` link a bare `claude` reads resolves to it.
pub(crate) fn oauth_profile(name: &str, refresh: &str) -> crate::profile::Profile {
    let mut profile = blank_profile(&crate::profile::ProfileName::from(name));
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: format!("at-{name}"),
            refresh_token: Some(refresh.to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    profile
}

/// What the credential link a bare `claude` reads holds: the shared
/// `~/.claude/.credentials.json` carrying `refresh`, under the caller's pinned
/// HOME.
pub(crate) fn write_linked_credentials(refresh: &str) {
    let dir = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&dir).expect("mkdir .claude");
    std::fs::write(
        dir.join(".credentials.json"),
        format!(r#"{{"claudeAiOauth":{{"accessToken":"at","refreshToken":"{refresh}"}}}}"#),
    )
    .expect("write linked credentials");
}

/// Pad the linked `~/.claude/.credentials.json` with an `mcpOAuth` block of 70
/// one-KiB entries, past [`crate::runtime::RECORD_READ_CAP`], the way a fleet of
/// OAuth MCP servers grows the real file.
pub(crate) fn pad_linked_credentials_past_record_cap() {
    let path = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let mut blob: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read the link")).expect("parse");
    let mcp: serde_json::Map<String, serde_json::Value> = (0..70)
        .map(|i| {
            (
                format!("server-{i:02}"),
                serde_json::json!({"accessToken": "x".repeat(1024)}),
            )
        })
        .collect();
    blob["mcpOAuth"] = serde_json::Value::Object(mcp);
    let bytes = serde_json::to_vec(&blob).expect("serialize the padded blob");
    assert!(
        bytes.len() as u64 > crate::runtime::RECORD_READ_CAP,
        "fixture control: the file is past the record cap ({} bytes)",
        bytes.len()
    );
    std::fs::write(&path, &bytes).expect("write the padded credentials");
}

/// Write a long-lived `session-token.json` sidecar (no refresh token, so
/// `claude::has_session_token` reads it as a login) into `name`'s profile dir
/// under the process HOME, which the caller's `HomeSandbox` pins.
pub(crate) fn write_long_lived_sidecar(name: &crate::profile::ProfileName) {
    let mut sidecar = oauth_pair(&format!("sk-ant-oat-{name}"));
    if let Some(token) = sidecar.claude_ai_oauth.as_mut() {
        token.refresh_token = None;
    }
    let dir = crate::profile::profile_dir(name).expect("profile dir");
    std::fs::create_dir_all(&dir).expect("mkdir profile dir");
    std::fs::write(
        dir.join("session-token.json"),
        serde_json::to_vec(&sidecar).expect("serialize sidecar"),
    )
    .expect("write session-token sidecar");
}

/// Make `p` the account the usage probe reads: the switch on and a long-lived
/// setup token where a fixture's pair was, in memory and in the committed store
/// a swap re-checks its target's login against, with the token's digest the
/// loader records. Runs under the caller's `HomeSandbox`.
pub(crate) fn make_probed_account(p: &mut crate::profile::Profile) {
    p.usage_probe = true;
    p.credentials = None;
    p.has_long_lived_sidecar = true;
    crate::profile::save_profile(p).expect("save the probed profile");
    write_long_lived_sidecar(&p.name);
    p.setup_token_digest = crate::claude::installed_session_token(&p.name)
        .and_then(|token| crate::usage::OAuthIdentity::for_setup_token(&token).setup_token);
}

/// Give `p` a long-lived setup token the server refused: the sidecar a switch
/// installs, its digest as the loader records it, and the dead-login record
/// against that digest. A pair `p` holds stays beside the token, and the probe
/// switch stays as the caller set it. Runs under the caller's `HomeSandbox`
/// and registers the name there, which the record's path needs; a TUI built
/// afterwards seeds the verdict off the record.
pub(crate) fn refuse_setup_token(p: &mut crate::profile::Profile) {
    register_names(&[p.name.as_str()]);
    p.has_long_lived_sidecar = true;
    crate::profile::save_profile(p).expect("save the profile");
    write_long_lived_sidecar(&p.name);
    p.setup_token_digest = crate::claude::installed_session_token(&p.name)
        .and_then(|token| crate::usage::OAuthIdentity::for_setup_token(&token).setup_token);
    let fp = crate::usage::dead_login_fingerprint(p).expect("the token's fingerprint");
    crate::profile_cache::write_auth_expired(&p.name, fp);
    assert!(
        crate::profile_cache::auth_expired_matches(&p.name, fp),
        "the record landed"
    );
}

/// Write `entries` as a profile's `usage_history.jsonl` — the on-disk shape
/// `profile::load_usage_history` parses — so a fixture can give an account a
/// measured burn rate without running a fetch. Timestamps are `now_ms`-space
/// epoch milliseconds. The write resolves under the process HOME: the caller's
/// `HomeSandbox` (the HOME pin) is what keeps it off a real `~/.clauth`.
pub(crate) fn write_usage_history(
    name: &crate::profile::ProfileName,
    entries: &[(u64, crate::usage::UsageInfo)],
) {
    let path = crate::profile::profile_history_path(name).expect("history path");
    let Some(parent) = path.parent() else {
        return;
    };
    std::fs::create_dir_all(parent).expect("mkdir history dir");
    let mut body = String::new();
    for (ts, usage) in entries {
        let line = serde_json::json!({ "ts": ts, "name": name, "usage": usage });
        body.push_str(&line.to_string());
        body.push('\n');
    }
    std::fs::write(&path, body).expect("write history");
}

/// A JWT carrying `payload` (a JSON object) — header.payload.signature in the
/// base64url alphabet, signed by nobody: every clauth read of a codex token is
/// unverified, so this is all a schedule or label read needs.
pub(crate) fn codex_jwt(payload: &str) -> String {
    let payload = crate::oauth_login::base64url_nopad(payload.as_bytes());
    format!("h.{payload}.sig")
}

/// [`codex_jwt`] whose payload carries `exp` (epoch seconds) alone.
pub(crate) fn jwt_with_exp(exp_secs: i64) -> String {
    codex_jwt(&format!("{{\"exp\":{exp_secs}}}"))
}

/// A codex `auth.json` body holding one chain plus a key clauth never writes,
/// so a rotation's key survival is observable.
pub(crate) fn codex_auth_body(access: &str, refresh: &str) -> String {
    format!(
        "{{ \"tokens\": {{\"id_token\": \"id.x\", \"access_token\": \"{access}\", \
         \"refresh_token\": \"{refresh}\", \"account_id\": \"acc\"}}, \"keep_me\": 7 }}"
    )
}

/// Write `body` as `name`'s profile store (`profiles/<name>/auth.json`) under
/// the caller's [`HomeSandbox`].
pub(crate) fn write_codex_store(name: &str, body: &str) {
    let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir");
    crate::profile::mkdir_700(&dir).expect("mkdir");
    std::fs::write(dir.join("auth.json"), body).expect("write store");
}

pub(crate) fn read_codex_store(name: &str) -> String {
    std::fs::read_to_string(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
            .expect("dir")
            .join("auth.json"),
    )
    .expect("read store")
}

/// Writes `body` verbatim as the sandboxed `~/.clauth/codex-profiles.toml`.
pub(crate) fn write_codex_state(body: &str) {
    let dir = crate::profile::clauth_dir().expect("clauth dir");
    crate::profile::mkdir_700(&dir).expect("mkdir .clauth");
    std::fs::write(dir.join("codex-profiles.toml"), body).expect("write codex state");
}

/// The [`crate::profile::ProfileId`] a login starting on claude profile
/// `name` claims now, the way every production start claims it. A production
/// start only ever sees an account the roster holds, so a fixture that kept
/// its roster in memory alone gets `name` registered on disk first.
pub(crate) fn profile_id(name: &str) -> crate::profile::ProfileId {
    register_names(&[name]);
    crate::profile::claim_profile_id(&crate::profile::ProfileName::from(name))
        .expect("claim the profile's id")
}

/// Writes a roster-only `codex-profiles.toml` into the sandboxed `~/.clauth`.
pub(crate) fn write_codex_roster(names: &[&str]) {
    let list = names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    write_codex_state(&format!("profiles = [{list}]\n"));
}

/// Warm codex `name`'s usage cache in the shape the codex leg writes: the plan
/// in `codex_plan` (when `plan` is `Some`), never `tier`. The codex roster must
/// already hold `name` — `warm_usage` would put it on the claude roster instead.
pub(crate) fn warm_codex_usage(name: &str, plan: Option<&str>, five_h: f64, seven_d: f64) {
    let usage = crate::usage::UsageInfo {
        plan: plan.map(|plan| crate::usage::PlanInfo {
            codex_plan: Some(plan.to_string()),
            ..crate::usage::PlanInfo::default()
        }),
        five_hour: Some(crate::usage::UsageWindow {
            utilization: five_h,
            resets_at: None,
        }),
        seven_day: Some(crate::usage::UsageWindow {
            utilization: seven_d,
            resets_at: None,
        }),
        fetched_at: Some(crate::usage::now_ms()),
        ..Default::default()
    };
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );
}

/// Another clauth process inside its state-flock hold: a second open file
/// description of the lock file, flocked. Call under a [`HomeSandbox`]; drop it
/// to release.
pub(crate) fn hold_state_flock() -> std::fs::File {
    let dir = crate::profile::clauth_dir().expect("clauth dir");
    let holder = crate::profile::open_state_file(&dir.join(crate::lock::LOCK_FILENAME))
        .expect("open holder handle");
    holder.lock().expect("hold the flock");
    holder
}

/// A locked handle on `name`'s rotation lock from a separate fd, standing in
/// for another process mid-rotation (`flock(2)` binds to the open file
/// description, so this genuinely contends with `try_acquire`'s own). Creates
/// the locks directory the way `RotationGuard::open` does, since a real holder
/// made it on its way in. Call under a [`HomeSandbox`]; drop it to release.
pub(crate) fn hold_rotation_lock(name: &str) -> std::fs::File {
    let path = crate::runtime::rotation_lock_path(&crate::profile::ProfileName::from(name))
        .expect("rotation lock path");
    crate::profile::mkdir_700(path.parent().expect("lock parent")).expect("locks dir");
    let holder = crate::profile::open_state_file(&path).expect("open holder handle");
    holder.lock().expect("hold the rotation lock");
    holder
}

/// Writes `name`'s claude banked-reset reading (`limit_resets.json`, the
/// scheduler's hourly side read or the CLI's post-spend refresh) with no banked
/// total and no grant, as an older clauth stored it: the usable count, the
/// next grant's raw window names and end it kept then, and the read's own
/// epoch-ms stamp.
pub(crate) fn write_claude_limit_resets(
    name: &str,
    usable: u32,
    clears: &[&str],
    ends_at: Option<&str>,
    fetched_at: u64,
) {
    let path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from(name),
        "limit_resets.json",
    )
    .expect("limit_resets path");
    crate::profile::mkdir_700(path.parent().expect("profile dir")).expect("mkdir profile dir");
    let body = serde_json::json!({
        "usable": usable,
        "clears": clears,
        "ends_at": ends_at,
        "fetched_at": fetched_at,
    });
    std::fs::write(&path, body.to_string()).expect("write limit_resets.json");
}

/// [`write_claude_limit_resets`] for a reading that carries the banked total.
pub(crate) fn write_claude_limit_resets_banked(
    name: &str,
    usable: u32,
    banked: u32,
    clears: &[&str],
    fetched_at: u64,
) {
    let path = crate::profile::profile_subpath(
        &crate::profile::ProfileName::from(name),
        "limit_resets.json",
    )
    .expect("limit_resets path");
    crate::profile::mkdir_700(path.parent().expect("profile dir")).expect("mkdir profile dir");
    let body = serde_json::json!({
        "usable": usable,
        "banked": banked,
        "clears": clears,
        "fetched_at": fetched_at,
    });
    std::fs::write(&path, body.to_string()).expect("write limit_resets.json");
}

/// An empty scheduler activity store: the per-profile spend counts a test
/// drives its own claims through.
pub(crate) fn fresh_activity() -> crate::usage::ActivityStore {
    std::sync::Arc::new(crate::lockorder::RankedMutex::new(HashMap::new()))
}

/// Arm or clear the hook in `slot`. The seam a test orders its own action
/// against, shared by every thread-local hook slot so the type it fires with
/// is the only thing that differs. A one-shot slot takes its hook through
/// [`take_hook`] before firing it; a persistent one keeps it and fires it
/// borrowed.
pub(crate) fn set_hook<H>(
    slot: &'static std::thread::LocalKey<std::cell::RefCell<Option<H>>>,
    hook: Option<H>,
) {
    slot.with(|slot| *slot.borrow_mut() = hook);
}

/// Take the armed hook out of `slot` before firing it, so a hook that re-arms
/// its own slot does not borrow it twice.
pub(crate) fn take_hook<H>(
    slot: &'static std::thread::LocalKey<std::cell::RefCell<Option<H>>>,
) -> Option<H> {
    slot.with(|slot| slot.borrow_mut().take())
}

/// Arm the gate's park hook and return the thread that raises `flag` and drops
/// `holder` once a switch reaches its rotation-lock wait. Arms on the calling
/// thread, where the gate runs: the hook slot is thread-local.
pub(crate) fn stop_when_parked(
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    holder: std::fs::File,
) -> std::thread::JoinHandle<()> {
    let (parked_tx, parked_rx) = std::sync::mpsc::channel();
    crate::oauth::set_rotation_park_hook(Some(Box::new(move || {
        let _ = parked_tx.send(());
    })));
    std::thread::spawn(move || {
        parked_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the gate reaches its rotation-lock wait");
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(holder);
    })
}

/// Simulate a live `clauth start` session for `name`: a locked pid file in the
/// profile's sessions dir under `home` reads as alive via
/// `runtime::has_live_session`. The caller must keep the returned file alive for
/// as long as the session should read as live — dropping it releases the flock.
/// The explicit `home` pins the marker inside the caller's [`HomeSandbox`], the
/// same tree `profile_dir` resolves under that sandbox.
pub(crate) fn arm_live_session(home: &Path, name: &str) -> std::fs::File {
    let sessions = home
        .join(".clauth")
        .join("profiles")
        .join(name)
        .join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    let pid = crate::runtime::open_pid_file(&sessions.join("test-pid")).expect("open pid");
    pid.lock().expect("lock pid");
    pid
}

/// Put `names` in the on-disk profile list without creating profile content.
/// For fixtures that drive legs which re-read the record — the cache-write
/// gate, the acquire gate — but do not need per-profile files. Idempotent.
pub(crate) fn register_names(names: &[&str]) {
    let mut state = crate::profile::load_app_state().expect("load app state");
    for name in names {
        if !state.profiles.iter().any(|n| n == name) {
            state.profiles.push((*name).into());
        }
    }
    crate::profile::save_app_state(&state).expect("save app state");
}

/// Leave `name`'s `config.toml` unloadable as a profile: valid TOML holding a
/// value the profile schema rejects, the hand-edit typo a real config can
/// carry. [`crate::profile::read_profile`] and a whole-config load fail on it
/// while the credential store, the roster and the proxy claim still read.
pub(crate) fn break_profile_config(name: &str) {
    let path = crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
        .expect("profile dir")
        .join("config.toml");
    std::fs::write(&path, "fallback_threshold = \"x\"\n").expect("break the profile's config");
}

/// A peer's write: `profiles.toml`'s active marker moves to `name` (or to
/// none) while the process's config copy still names the account it loaded.
pub(crate) fn peer_switches_active_to(name: Option<&str>) {
    let mut state = crate::profile::load_app_state().expect("load app state");
    state.active_profile = name.map(Into::into);
    crate::profile::save_app_state(&state).expect("save app state");
}

/// Hold `profiles` the way a loaded config does: each one's files on disk and
/// its name on the roster, so a settings writer re-reading the account off
/// disk finds what the in-memory fixture holds.
pub(crate) fn persist_profiles(profiles: &[crate::profile::Profile]) {
    for profile in profiles {
        crate::profile::save_profile(profile).expect("save the fixture profile");
    }
    let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
    register_names(&names);
}

/// Write a plain (diverged) `~/.claude/.credentials.json` carrying `creds`.
pub(crate) fn write_live_creds(creds: &crate::profile::ClaudeCredentials) {
    let path = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir .claude");
    std::fs::write(&path, serde_json::to_vec(creds).expect("ser live")).expect("write live");
}

/// A test-only seam a race test plants: a closure the switch entry points run
/// between their gate decision and the state hold, posing a peer write. The
/// closure runs once and is cleared, so the next switch on the thread is clean.
pub(crate) mod switch_race_seam {
    use std::cell::RefCell;

    thread_local! {
        static PLANTED: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Plant the peer write to run at the next seam point. One at a time.
    pub(crate) fn plant(f: impl FnOnce() + 'static) {
        PLANTED.with(|slot| {
            let mut slot = slot.borrow_mut();
            assert!(slot.is_none(), "a seam closure is already planted");
            *slot = Some(Box::new(f));
        });
    }

    /// Run (and clear) the planted closure, if any. It runs with the slot free,
    /// so the peer it poses may pass a seam point of its own.
    pub(crate) fn run() {
        if let Some(f) = PLANTED.with(|slot| slot.borrow_mut().take()) {
            f();
        }
    }

    /// Test hygiene: nothing left planted after a run.
    pub(crate) fn assert_empty() {
        PLANTED.with(|slot| assert!(slot.borrow().is_none(), "seam closure left planted"));
    }
}

/// A test-only seam the switch tests plant: the notice the macOS bare-item
/// settle would leave, which a test build cannot produce
/// (`keychain::enabled()` is false under `cfg(test)`), so the notice's ride
/// into the switch's answer is pinned where the settle itself cannot run.
pub(crate) mod bare_item_notice_seam {
    use std::cell::RefCell;

    /// A plant's absence spelled out, so the outer state is not an
    /// `Option<Option<String>>` a caller could mistake for a plain notice.
    enum Planted {
        None,
        #[cfg_attr(
            not(unix),
            expect(dead_code, reason = "only the unix-only switch tests plant a notice")
        )]
        Notice(Option<String>),
    }

    thread_local! {
        static NOTICE: RefCell<Planted> = const { RefCell::new(Planted::None) };
    }

    /// Plant the notice the settle reports on the calling thread. One at a time.
    #[cfg(unix)]
    pub(crate) fn plant(notice: Option<String>) {
        NOTICE.with(|slot| {
            let mut slot = slot.borrow_mut();
            assert!(
                matches!(*slot, Planted::None),
                "a settle notice is already planted"
            );
            *slot = Planted::Notice(notice);
        });
    }

    /// The planted notice, `fallback` when a test planted none, cleared at the
    /// take, so the next switch on the thread reads its own settle.
    pub(crate) fn take(fallback: Option<String>) -> Option<String> {
        NOTICE.with(
            |slot| match std::mem::replace(&mut *slot.borrow_mut(), Planted::None) {
                Planted::Notice(notice) => notice,
                Planted::None => fallback,
            },
        )
    }

    /// Test hygiene: nothing left planted after a run.
    #[cfg(unix)]
    pub(crate) fn assert_empty() {
        NOTICE.with(|slot| {
            assert!(
                matches!(*slot.borrow(), Planted::None),
                "a settle notice left planted"
            );
        });
    }
}

/// The anchor worker's test seam (`tui::app::spawn_install_anchor`): a planted
/// write runs once on the WORKER thread, after the worker read the profile's
/// stored login and before its lookup, so a test can move the store between
/// the two without a sleep. Process-global rather than thread-local
/// ([`switch_race_seam`]'s shape): the seam point is not the test's own thread.
pub(crate) mod install_anchor_seam {
    use std::sync::{Mutex, OnceLock};

    type Seam = Box<dyn FnOnce() + Send + 'static>;

    fn slot() -> &'static Mutex<Option<Seam>> {
        static SLOT: OnceLock<Mutex<Option<Seam>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    /// Plant the write to run at the next seam point. One at a time; the
    /// returned guard retires an unrun seam, so a panicking test cannot hand
    /// it to a later test's worker.
    #[must_use]
    pub(crate) fn plant(f: impl FnOnce() + Send + 'static) -> Disarm {
        let mut g = slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(g.is_none(), "an anchor-worker seam is already planted");
        *g = Some(Box::new(f));
        Disarm
    }

    /// Run (and clear) the planted write, if any.
    pub(crate) fn run() {
        let seam = match slot().lock() {
            Ok(mut g) => g.take(),
            Err(p) => p.into_inner().take(),
        };
        if let Some(f) = seam {
            f();
        }
    }

    pub(crate) struct Disarm;

    impl Drop for Disarm {
        fn drop(&mut self) {
            if let Ok(mut g) = slot().lock() {
                g.take();
            }
        }
    }
}

// ── provider-cache fixtures ──────────────────────────────────────────────────
//
// A `third_party_cache.json` in each of the two SHAPES the provider legs really
// write. Both carry the complete key set, row set and row `kind`s read off an
// operator's own caches on 2026-08-15 (a DeepSeek balance profile and a z.ai bar
// profile, `serde_json` key-shape only); every number, amount and reset stamp is
// substituted, so these are shaped-from-a-capture rather than captured bytes,
// and no account figure is committed.
//
// Kept as BYTES rather than a serialized `ThirdPartyStats`: a struct built in
// Rust agrees with whatever the reader guessed, while these go through the
// production reader like every real consumer does.

/// The balance shape: `rows` only, no `bars`, and no `plan` key at all. Its
/// wallet row carries the CAPTURED `total`, which is also the label every cache
/// an older clauth wrote still holds on disk today, and the one the generic
/// scanner still passes an endpoint's own key through as. Consumers must keep
/// reading it — [`DEEPSEEK_CACHE_BYTES`] is the same shape at the current
/// spelling, and the two together are what hold both halves of that.
pub(crate) const THIRD_PARTY_CACHE_BYTES: &str = r#"{"is_available":true,"rows":[{"label":"CNY balance","value":"","kind":"heading"},{"label":"total","value":"31.45 CNY","kind":"body"},{"label":"granted","value":"0.00 CNY","kind":"body"},{"label":"topped up","value":"31.45 CNY","kind":"body"}],"bars":[],"best_effort":false}"#;

/// [`THIRD_PARTY_CACHE_BYTES`] as the DeepSeek leg writes it now: same capture,
/// same key set, wallet row at [`crate::providers::DEEPSEEK_BALANCE_ROW_LABEL`].
/// For a test asserting what a DeepSeek account renders TODAY; the constant
/// above is what it renders off a cache written before the rename.
pub(crate) const DEEPSEEK_CACHE_BYTES: &str = r#"{"is_available":true,"rows":[{"label":"CNY balance","value":"","kind":"heading"},{"label":"api balance","value":"31.45 CNY","kind":"body"},{"label":"granted","value":"0.00 CNY","kind":"body"},{"label":"topped up","value":"31.45 CNY","kind":"body"}],"bars":[],"best_effort":false}"#;

/// The same account after DeepSeek reports its balance cannot fund a call: the
/// wallets still arrive and `ThirdPartyStats::unfunded` appends the refusal, so
/// every surface can render the figure and the verdict together.
pub(crate) const DEEPSEEK_UNFUNDED_CACHE_BYTES: &str = r#"{"is_available":false,"rows":[{"label":"CNY balance","value":"","kind":"heading"},{"label":"api balance","value":"0.00 CNY","kind":"body"},{"label":"granted","value":"0.00 CNY","kind":"body"},{"label":"topped up","value":"0.00 CNY","kind":"body"},{"label":"","value":"balance too low","kind":"danger"}],"bars":[],"best_effort":false}"#;

/// The third shape, and the one a bar-count reader gets wrong: a provider that
/// PUBLISHES usage windows answering with none of them. `alibaba::window_bar`
/// drops a window whose percentage the response omitted and both are optional,
/// so this is what a qwen account caches when neither arrived — plan and
/// subscription rows, an empty `bars`, and no wallet anywhere.
pub(crate) const ALIBABA_NO_BARS_CACHE_BYTES: &str = r#"{"is_available":true,"rows":[{"label":"subscription","value":"","kind":"heading"},{"label":"status","value":"valid","kind":"body"},{"label":"remaining","value":"84 days","kind":"body"}],"bars":[],"plan":"coding plan","best_effort":false}"#;

/// The bar shape: three `bars` under a `plan` label, of which only the longest
/// window carries `used`/`total`, plus the section-headed row set a token
/// provider writes. The mixed bar keys are the point — a reader that assumed
/// every bar carries the same five fields parses this one wrong.
pub(crate) const THIRD_PARTY_BARS_CACHE_BYTES: &str = r#"{"is_available":true,"rows":[{"label":"30d","value":"","kind":"heading"},{"label":"search-prime","value":"12 / 100","kind":"body"},{"label":"web-reader","value":"3 / 100","kind":"body"},{"label":"zread","value":"0 / 50","kind":"body"},{"label":"7d tokens","value":"","kind":"heading"},{"label":"GLM-5.3","value":"80.1M","kind":"body"},{"label":"GLM-5.2","value":"40.2M","kind":"body"},{"label":"GLM-4.7","value":"3.1M","kind":"body"},{"label":"total","value":"123.4M  (1.2k calls)","kind":"faint"}],"bars":[{"label":"5h","pct":12.5,"resets_at":"2026-08-15T12:00:00Z"},{"label":"7d","pct":48.0,"resets_at":"2026-08-20T00:00:00Z"},{"label":"30d","pct":3.0,"resets_at":"2026-09-01T00:00:00Z","used":123.4,"total":4000.0}],"plan":"pro","best_effort":false}"#;
/// The cache the Alibaba arm writes for the captured Qwen Cloud monthly
/// payloads: one `30d` bar the provider marks as the account's inference quota,
/// the lite tier's 11500 allowance turning the ratio into `used / total`.
pub(crate) const QWEN_MONTHLY_CACHE: &str = r#"{"is_available":true,"rows":[],"bars":[{"label":"30d","pct":0.0095790974,"resets_at":"2026-11-11T16:00:00+00:00","used":1.101596201,"total":11500.0,"inference_quota":true}],"plan":"lite","best_effort":false}"#;

/// A real two-wallet DeepSeek cache: the empty USD wallet FIRST, the funded
/// CNY wallet second. Captured 2026-08-28 from the operator's `DS6` profile's
/// `third_party_cache.json` (every figure verbatim), with the two wallet
/// blocks reordered to the USD-first order `DS8`'s cache held after its
/// 2026-08-17 17:59 fetch — the API's own `balance_infos` order is not stable,
/// an account can hold two wallets and the provider lists them in its own
/// order. No live cache held the empty-first order when this fixture was cut,
/// so the fixture is captured bytes written through the production writer,
/// never a hand-built `ThirdPartyStats`.
pub(crate) const CAPTURED_TWO_WALLET_DS_CACHE: &str = r#"{"is_available":true,"rows":[{"label":"USD balance","value":"","kind":"heading"},{"label":"api balance","value":"0.00 USD","kind":"body"},{"label":"granted","value":"0.00 USD","kind":"body"},{"label":"topped up","value":"0.00 USD","kind":"body"},{"label":"CNY balance","value":"","kind":"heading"},{"label":"api balance","value":"498.18 CNY","kind":"body"},{"label":"granted","value":"0.00 CNY","kind":"body"},{"label":"topped up","value":"498.18 CNY","kind":"body"}],"bars":[],"best_effort":false}"#;

/// A real one-wallet DeepSeek cache, captured verbatim 2026-08-28 from the
/// operator's `D1` profile's `third_party_cache.json`. The one-wallet control
/// for the two-wallet ruling: nothing to drop, the figure must render exactly
/// as before.
pub(crate) const CAPTURED_ONE_WALLET_DS_CACHE: &str = r#"{"is_available":true,"rows":[{"label":"CNY balance","value":"","kind":"heading"},{"label":"api balance","value":"3640.55 CNY","kind":"body"},{"label":"granted","value":"0.00 CNY","kind":"body"},{"label":"topped up","value":"3640.55 CNY","kind":"body"}],"bars":[],"best_effort":false}"#;

/// Parse a captured `third_party_cache.json`, re-anchor its bar stamps (see
/// [`write_captured_third_party_cache`]), and hand back the re-serialized
/// bytes — for a test whose route to disk is a raw file write rather than the
/// production cache writer.
pub(crate) fn reanchored_bars_cache_bytes(json: &str) -> Vec<u8> {
    let mut parsed: crate::providers::ThirdPartyStats =
        serde_json::from_str(json).expect("captured cache parses");
    let now = crate::usage::now_epoch_secs();
    for bar in &mut parsed.bars {
        // Each bar is stamped now + its own window length, read off the label
        // the provider itself wrote — not the captured stamp, whose offset
        // from another bar's can be internally inconsistent (one capture held
        // a 5h bar resetting days before its own 30d bar) and preserving it
        // would re-create lapsed bars as real time moves. An unparseable label
        // still gets a future stamp: a shape fixture is not a lapsed case.
        let span = crate::usage::window_duration_secs(&bar.label).unwrap_or(3600);
        bar.resets_at = Some(crate::usage::epoch_secs_to_iso(now + span));
    }
    serde_json::to_vec(&parsed).expect("re-serialized cache parses")
}

/// Parse a captured `third_party_cache.json` and write it at `name`'s
/// sandboxed path through the production cache writer — the same route the
/// fetch leg takes — so a consumer is driven by captured bytes, never a
/// hand-built [`crate::providers::ThirdPartyStats`] that mirrors the reader's
/// own guess. A captured bar's `resets_at` is an ABSOLUTE stamp, so real time
/// drifting past it turns a fixture meant to exercise the bars SHAPE into a
/// lapsed-window case the liveness gate legitimately drops: every parseable
/// bar stamp is re-stamped at now plus its own window length (see
/// [`reanchored_bars_cache_bytes`]), so a captured cache renders its shape
/// forever and lapsed behaviour is pinned only by the tests that mean it.
pub(crate) fn write_captured_third_party_cache(name: &str, json: &str) {
    let bytes = reanchored_bars_cache_bytes(json);
    let parsed: crate::providers::ThirdPartyStats =
        serde_json::from_slice(&bytes).expect("captured cache parses");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &parsed,
    );
}

/// A live-session registry row with every field a fixture rarely varies already
/// filled: one non-isolated, chain-following session of `profile` that has never
/// swapped. Callers override the fields their case is actually about.
pub(crate) fn live_row(session_id: &str, profile: &str) -> crate::live_sessions::LiveSession {
    crate::live_sessions::LiveSession {
        session_id: session_id.to_owned(),
        start_profile: profile.to_owned(),
        harness: crate::harness::Harness::Claude,
        pid: 4242,
        claude_pid: None,
        claude_proc_start: None,
        host_token: None,
        launch_families: None,
        started_at: 1_700_000_000_000,
        cwd: None,
        isolated: false,
        follows_chain: true,
        intended_member: None,
        chain_cursor: None,
        credit_leave: false,
        credit_leave_aware: false,
        current_member: None,
        member_claude_account: None,
        last_swap_at: None,
        launch_store: None,
        boot_transport: None,
        is_delegate: false,
        background: false,
        background_hold: false,
        visited_members: vec![],
    }
}

/// Write `~/.clauth/status.json` carrying a daemon `gateway` slot in `state`,
/// so `daemon::gateway_slot(DaemonHealth::Fresh)` reads it.
pub(crate) fn write_daemon_gateway_slot(
    home: &HomeSandbox,
    state: crate::daemon::gateway::GatewayState,
) {
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    let body = serde_json::json!({
        "gateway": {
            "state": state,
            "floor": "0.48.0",
            "restarts": 0,
        }
    });
    std::fs::write(dir.join("status.json"), body.to_string()).unwrap();
}

/// Adopt a `shunt.toml` holding `config_text` into `~/.clauth/gateway.toml`
/// with `disabled`, returning the record so a caller can delete its config for
/// the `no_config` verdict.
pub(crate) fn write_adopted_record(
    home: &HomeSandbox,
    disabled: bool,
    config_text: &str,
) -> crate::gateway::GatewayRecord {
    let config = home.home().join("etc").join("shunt.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, config_text).unwrap();
    let mut record = crate::gateway::GatewayRecord::new(config).unwrap();
    record.disabled = disabled;
    crate::gateway::GatewayRecord::update(|slot| {
        *slot = Some(record.clone());
        Ok(())
    })
    .unwrap();
    record
}

/// The platform's own reason for reading `dir` as a file ("Is a directory" on
/// unix, "Access is denied." on Windows), for a fixture that plants a
/// directory where the code under test reads one and pins the OS cause.
pub(crate) fn directory_read_error(dir: &Path) -> String {
    std::fs::read_to_string(dir)
        .expect_err("a directory does not read")
        .to_string()
}

/// Make the link `link` to `to`, dated 2023-01-01: older than every edit a
/// fixture dates, where a link made now would outrank them.
#[cfg(unix)]
pub(crate) fn old_link(to: &Path, link: &Path) {
    dated_link(to, link, "202301010000");
}

/// Make the link `link` to `to`, dated `at` as `touch -t` spells it. The temp
/// dir is spelled by its real path: a test run may reach it through a link of
/// its own, whose date would count beside `at`.
#[cfg(unix)]
pub(crate) fn dated_link(to: &Path, link: &Path, at: &str) {
    let temp = std::env::temp_dir();
    let to = to.strip_prefix(&temp).map_or_else(
        |_| to.to_path_buf(),
        |rest| {
            crate::canonical::identity(&temp)
                .expect("the temp dir's real path")
                .join(rest)
        },
    );
    std::os::unix::fs::symlink(&to, link).expect("link");
    let dated = std::process::Command::new("touch")
        .args(["-h", "-t", at])
        .arg(link)
        .status()
        .expect("run touch");
    assert!(dated.success(), "date the link {}", link.display());
}

/// Overwrite a file's or a directory's modification time — for cache-staleness,
/// tie-break and age tests.
///
/// A file opens for writing. A directory opens differently per platform: unix
/// cannot open one for writing and sets its mtime through a read-only handle;
/// Windows needs write access to change any timestamp, plus
/// `FILE_FLAG_BACKUP_SEMANTICS` to open a directory handle at all.
///
/// The open retries while Windows reports a sharing violation: an open landing
/// inside another thread's `MoveFileEx` replace over the same path fails with
/// it, which is exactly what a fixture that back-dates a file the code under
/// test is concurrently republishing does. POSIX renames never block an open,
/// so `is_sharing_violation` is `false` off Windows and the loop degenerates to
/// one attempt. Bounded, so a genuinely absent file still panics with its own
/// error rather than hanging.
pub(crate) fn set_mtime(path: &Path, when: SystemTime) {
    let mut options = std::fs::OpenOptions::new();
    // `metadata` follows a symlink, as the open does.
    if std::fs::metadata(path).is_ok_and(|meta| meta.is_dir()) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        #[cfg(not(windows))]
        options.read(true);
    } else {
        options.write(true);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let file = loop {
        match options.open(path) {
            Ok(file) => break file,
            Err(e) if is_sharing_violation(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => panic!("open {} for mtime: {e}", path.display()),
        }
    };
    file.set_modified(when).expect("set_modified");
}

/// Disarm [`crate::jsonsync::set_stamp_error_hook`] when the arming test
/// returns or panics, so a forced stamp failure cannot leak into a later test's
/// writer. Both modules that arm the seam share this one guard.
pub(crate) struct StampErrorHookGuard;

impl Drop for StampErrorHookGuard {
    fn drop(&mut self) {
        crate::jsonsync::set_stamp_error_hook(false);
    }
}

/// A `Press` key event with no modifiers.
pub(crate) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Collect a `Command`'s queued env overrides: key → `Some(value)` for a set
/// var, key → `None` for a removed one. `get_envs` reflects only the explicit
/// `env`/`env_remove` ops, which is exactly what we assert. No process env or
/// spawn needed, so this is lock-free and non-flaky.
pub(crate) fn env_overrides(cmd: &Command) -> HashMap<String, Option<String>> {
    cmd.get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|s| s.to_string_lossy().into_owned()),
            )
        })
        .collect()
}

/// Every path under `root` breaking the owner-only invariant clauth holds over
/// `~/.clauth` (0o700 dirs, 0o600 files), rendered as `<mode> <path>` lines.
/// clauth's own state writers create 0o600 files; the sweep's owner-exec
/// carry-over is for the executables Claude Code writes into a runtime tree and
/// the ones a fake-mode runtime copies in mode-preserved (`copy_file`, at build
/// and on every mirror tick).
/// Symlinks are skipped — a link's own mode is meaningless and its target lives
/// outside the tree.
#[cfg(unix)]
pub(crate) fn owner_only_violations(root: &Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;

    let mut out = Vec::new();
    let Ok(meta) = root.symlink_metadata() else {
        return out;
    };
    if meta.file_type().is_symlink() {
        return out;
    }
    let is_dir = meta.file_type().is_dir();
    let mode = meta.permissions().mode() & 0o777;
    let want = if is_dir { 0o700 } else { 0o600 };
    if mode != want {
        out.push(format!("{mode:#o} {} (want {want:#o})", root.display()));
    }
    // Mirror of `enforce_clauth_perms`: a codex home's contents are codex's
    // own (exec-bit helper binaries included), so the invariant covers the
    // home NODE and stops at its threshold.
    if is_dir && crate::runtime::is_codex_home_path(root) {
        return out;
    }
    if is_dir && let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            out.extend(owner_only_violations(&entry.path()));
        }
    }
    out
}

/// Flatten a rendered `TestBackend` buffer to one `String` per row (cell symbols
/// concatenated). Shared by the TUI render tests so each keeps a single copy of
/// the buffer→text step; callers `.concat()` or `.join("\n")` to taste.
pub(crate) fn buffer_rows(buf: &ratatui::buffer::Buffer) -> Vec<String> {
    let w = buf.area.width as usize;
    let h = buf.area.height as usize;
    (0..h)
        .map(|y| (0..w).map(|x| buf.content[y * w + x].symbol()).collect())
        .collect()
}

/// Assert `line` draws its toggle in the contract's split colours for the
/// current tier: full `─●` track LINE + knob ACCENT, `○─` knob TEXT_DIM +
/// track LINE; compatible `[on]` brackets TEXT_DIM + word ACCENT, `[off]` all
/// TEXT_DIM.
pub(crate) fn assert_split_toggle(line: &ratatui::text::Line<'_>, on: bool) {
    use crate::tui::theme;
    let cells: Vec<(char, Option<ratatui::style::Color>)> = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(move |c| (c, s.style.fg)))
        .collect();
    let text: String = cells.iter().map(|(c, _)| c).collect();
    let (glyph, expected) = match (theme::tier(), on) {
        (theme::Tier::Full, true) => ("─●", vec![theme::line_color(), theme::accent_color()]),
        (theme::Tier::Full, false) => ("○─", vec![theme::text_dim_color(), theme::line_color()]),
        (theme::Tier::Compatible, true) => (
            "[on]",
            vec![
                theme::text_dim_color(),
                theme::accent_color(),
                theme::accent_color(),
                theme::text_dim_color(),
            ],
        ),
        (theme::Tier::Compatible, false) => ("[off]", vec![theme::text_dim_color(); 5]),
    };
    let byte_at = text
        .find(glyph)
        .unwrap_or_else(|| panic!("no {glyph:?} toggle in {text:?}"));
    let start = text[..byte_at].chars().count();
    let got: Vec<Option<ratatui::style::Color>> = cells[start..start + expected.len()]
        .iter()
        .map(|(_, fg)| *fg)
        .collect();
    let want: Vec<Option<ratatui::style::Color>> = expected.into_iter().map(Some).collect();
    assert_eq!(got, want, "toggle {glyph:?} cell colours in {text:?}");
}

/// Draw one frame through `draw`: the native caret it placed and the buffer.
pub(crate) fn draw_caret(
    term: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
    draw: impl FnOnce(&mut ratatui::Frame<'_>),
) -> (ratatui::layout::Position, ratatui::buffer::Buffer) {
    term.draw(draw).expect("draw a frame");
    let caret = term.get_cursor_position().expect("read the caret");
    (caret, term.backend().buffer().clone())
}

/// The symbol a rendered buffer holds at `(x, y)`.
pub(crate) fn symbol_at(buf: &ratatui::buffer::Buffer, x: u16, y: u16) -> String {
    buf[(x, y)].symbol().to_string()
}

/// The column of the rightmost `│` on row `y`: the pane border a field's
/// value area ends two cells short of (its right padding between).
pub(crate) fn right_border(buf: &ratatui::buffer::Buffer, y: u16) -> u16 {
    (0..buf.area.width)
        .rev()
        .find(|&x| buf[(x, y)].symbol() == "│")
        .expect("the row has a right border")
}

/// Pins an edit frame against its resting frame when an edited row's block
/// changes height: every row above `field` matches whole, and the `count`
/// rows from `below` (the first row under the block at rest) match whole
/// `delta` rows lower in the edit frame (higher when `delta` is negative).
pub(crate) fn assert_rows_below_shift(
    resting: &[String],
    editing: &[String],
    field: usize,
    below: usize,
    delta: isize,
    count: usize,
    case: &str,
) {
    let frames = || {
        format!(
            "resting:\n{}\nediting:\n{}",
            resting.join("\n"),
            editing.join("\n")
        )
    };
    assert_eq!(
        editing[..field],
        resting[..field],
        "[{case}] the rows above the field hold still\n{}",
        frames()
    );
    for k in 0..count {
        let at = below + k;
        let moved = at
            .checked_add_signed(delta)
            .expect("the shifted row is on the frame");
        assert_eq!(
            editing[moved],
            resting[at],
            "[{case}] resting row {at} sits at row {moved} while editing\n{}",
            frames()
        );
    }
}

/// The cells of the first occurrence of `needle` in a rendered buffer, matched
/// cell by cell (one narrow glyph per cell), so a multibyte glyph earlier on
/// the row cannot shift the column the way a byte offset would.
pub(crate) fn needle_cells<'a>(
    buf: &'a ratatui::buffer::Buffer,
    needle: &str,
) -> Option<Vec<&'a ratatui::buffer::Cell>> {
    let want: Vec<String> = needle.chars().map(String::from).collect();
    let w = buf.area.width as usize;
    let h = buf.area.height as usize;
    (0..h).find_map(|y| {
        let row = &buf.content[y * w..(y + 1) * w];
        (0..=w.checked_sub(want.len())?).find_map(|x| {
            let cells = &row[x..x + want.len()];
            cells
                .iter()
                .zip(&want)
                .all(|(cell, ch)| cell.symbol() == ch)
                .then(|| cells.iter().collect())
        })
    })
}

/// `lines` drawn top-down into a `w`-wide buffer one row per line, so a span
/// builder's output can be read cell by cell like a full frame.
pub(crate) fn lines_buffer(
    lines: Vec<ratatui::text::Line<'static>>,
    w: u16,
) -> ratatui::buffer::Buffer {
    use ratatui::widgets::Widget;
    let h = u16::try_from(lines.len()).unwrap_or(u16::MAX).max(1);
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, w, h));
    ratatui::widgets::Paragraph::new(lines).render(buf.area, &mut buf);
    buf
}

/// Asserts how `phrase` renders where its `part` is a key or a typed command
/// in prose: every non-space cell of `part` is `ACCENT`, bold for a key and
/// not for a command, and every other non-space cell of `phrase` is the prose
/// tier `prose` — its fg, its bg when it sets one, and its net modifiers — and
/// never `ACCENT` alone. The modifier comparison pins `add_modifier` only, so
/// a tier that expresses itself by removing a modifier is indistinguishable
/// from an unstyled cell here.
pub(crate) fn assert_prose_part(
    buf: &ratatui::buffer::Buffer,
    phrase: &str,
    part: &str,
    is_key: bool,
    prose: ratatui::style::Style,
) {
    let cells = needle_cells(buf, phrase)
        .unwrap_or_else(|| panic!("`{phrase}` missing:\n{}", buffer_rows(buf).join("\n")));
    let at = phrase
        .find(part)
        .map(|byte| phrase[..byte].chars().count())
        .unwrap_or_else(|| panic!("`{part}` is not inside `{phrase}`"));
    let len = part.chars().count();
    let accent = crate::tui::theme::accent_color();
    for (i, cell) in cells.iter().enumerate() {
        if cell.symbol() == " " {
            continue;
        }
        let bold = cell.modifier.contains(ratatui::style::Modifier::BOLD);
        if (at..at + len).contains(&i) {
            assert_eq!(cell.fg, accent, "`{part}` in `{phrase}`: cell {i} fg");
            assert_eq!(bold, is_key, "`{part}` in `{phrase}`: cell {i} bold");
        } else {
            assert_ne!(cell.fg, accent, "`{phrase}` outside `{part}`: cell {i} fg");
            assert_eq!(
                Some(cell.fg),
                prose.fg,
                "`{phrase}` outside `{part}`: cell {i} fg is not the prose tier {prose:?}"
            );
            if let Some(bg) = prose.bg {
                assert_eq!(
                    cell.bg, bg,
                    "`{phrase}` outside `{part}`: cell {i} bg is not the prose tier's {prose:?}"
                );
            }
            assert_eq!(
                cell.modifier, prose.add_modifier,
                "`{phrase}` outside `{part}`: cell {i} modifiers are not the prose tier's {prose:?}"
            );
        }
    }
}

// A fake `claude` on a PATH prefix whose final-run invocation holds the child
// alive for a few seconds, so a test can read a session's runtime
// `settings.json` MID-run: `ProfileRuntime`'s drop removes the tree once the
// child exits, so nothing written there survives to be asserted afterwards.

/// The poll helper: wait until a runtime settings.json appears under
/// `profile_dir`, then return its content. Bounded so a fixture that never
/// merges fails the test instead of hanging the suite.
#[cfg(unix)]
pub(crate) fn runtime_settings_until(profile_dir: &std::path::Path) -> Option<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let mut found = None;
        if let Ok(entries) = std::fs::read_dir(profile_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("runtime-") {
                    let settings = entry.path().join("settings.json");
                    if settings.is_file() {
                        found = Some(settings);
                        break;
                    }
                }
            }
        }
        if let Some(settings) = found {
            return std::fs::read_to_string(settings).ok();
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Poll the live-session registry until a row matches `stop` (or the deadline
/// passes), returning every observation in time order, duplicates across
/// passes kept — so a caller can assert a row was NEVER seen in a given state,
/// not just what the last pass held. The shared reader the mcp and `clauth
/// start` producer pins both call, so each producer's launcher choice is
/// observed through the registry it actually writes.
#[cfg(unix)]
pub(crate) fn live_session_rows_until(
    dir: &std::path::Path,
    stop: impl Fn(&crate::live_sessions::LiveSession) -> bool,
    timeout: std::time::Duration,
) -> Vec<crate::live_sessions::LiveSession> {
    let deadline = std::time::Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let mut found = false;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let Ok(bytes) = std::fs::read(entry.path()) else {
                    continue;
                };
                let Ok(row) = serde_json::from_slice::<crate::live_sessions::LiveSession>(&bytes)
                else {
                    continue;
                };
                found |= stop(&row);
                seen.push(row);
            }
        }
        if found || std::time::Instant::now() > deadline {
            return seen;
        }
        // No pause between passes: a pause can skip a row state that lasts only
        // a moment, and the callers assert a state was never seen.
        std::thread::yield_now();
    }
}

/// The recorded `procStart` spelling the fake supervisor's lock carries: field
/// 22 of `/proc/<pid>/stat` on linux (clock ticks since boot), and
/// `asctime(gmtime(pbi_start_tvsec))` on macOS — the same string the runtime's
/// verify computes, so a seeded lock matches the live pid on either OS.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn proc_start_of(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    Some(rest.split_whitespace().nth(19)?.to_string())
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn proc_start_of(pid: u32) -> Option<String> {
    crate::runtime::proc_bsdinfo(pid)
        .map(|info| crate::runtime::format_proc_start(info.pbi_start_tvsec))
}

/// `N` pids that name no running process: each is a child spawned and reaped
/// here, never one this process handed out before, so the fixture pids of one
/// test stay distinct however the OS reissues a freed pid. A made-up literal
/// can name any process or thread the box runs once the kernel has issued
/// that number.
pub(crate) fn dead_pids<const N: usize>() -> [u32; N] {
    // A leaf: nothing is acquired while it is held, so it never orders
    // against `HOME_TEST_LOCK`.
    static HANDED_OUT: std::sync::Mutex<std::collections::BTreeSet<u32>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut handed_out = HANDED_OUT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Every child stays unreaped until the last pid is picked, so a pid
    // refused as handed out cannot come straight back to the next spawn.
    let mut children = Vec::new();
    let pids = std::array::from_fn(|_| {
        loop {
            #[cfg(unix)]
            let child = Command::new("true").spawn();
            #[cfg(windows)]
            let child = Command::new("cmd").args(["/D", "/C", "exit 0"]).spawn();
            let child = child.expect("spawn a child to reap");
            let pid = child.id();
            children.push(child);
            if handed_out.insert(pid) {
                break pid;
            }
        }
    });
    for mut child in children {
        child.wait().expect("reap the child");
    }
    pids
}

/// A live thread of the test process that is not its thread-group leader,
/// parked until drop: linux answers `kill(tid, 0)` and every `/proc/<tid>/…`
/// file for it as for a process, the shape a recorded pid takes once the
/// kernel reissues it as another program's thread id.
#[cfg(all(test, target_os = "linux"))]
pub(crate) struct ParkedThread {
    pub(crate) tid: u32,
    release: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(all(test, target_os = "linux"))]
impl ParkedThread {
    pub(crate) fn spawn() -> Self {
        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let (release, parked) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let tid = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|link| link.file_name()?.to_str()?.parse::<u32>().ok());
            let _ = tid_tx.send(tid);
            // Returns once the owner releases it or drops the sender.
            let _ = parked.recv();
        });
        let tid = tid_rx
            .recv()
            .ok()
            .flatten()
            .expect("the parked thread reads its tid off /proc/thread-self");
        assert_ne!(
            tid,
            std::process::id(),
            "the parked thread is no thread-group leader"
        );
        Self {
            tid,
            release: Some(release),
            thread: Some(thread),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for ParkedThread {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(thread) = self.thread.take() {
            // A panic the parked thread raised is dropped: `Drop` never asserts.
            drop(thread.join());
        }
    }
}

/// A thread of the live process `pid` other than its leader, off
/// `/proc/<pid>/task`.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn a_thread_of(pid: u32) -> u32 {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .expect("list the process's threads")
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .find(|tid| *tid != pid)
        .expect("the process runs a thread besides its leader")
}

/// A stateful slow `claude` shim: `--version` and `plugin` probes answer
/// instantly (the start pre-flight's heal calls them), the session spawn
/// itself sleeps a bounded five seconds so the poll above can observe the
/// tree, then exits 0. Mutates process-global env, so it borrows the
/// [`HomeSandbox`] whose `HOME_TEST_LOCK` serializes every other env pin in
/// the suite — the same shape `FakeClaude` uses; this one differs only in
/// keeping the final child alive.
#[cfg(unix)]
pub(crate) struct SlowClaude<'a> {
    _home: std::marker::PhantomData<&'a HomeSandbox>,
    _tmp: tempfile::TempDir,
    prev_path: std::ffi::OsString,
    prev_home: Option<std::ffi::OsString>,
    prev_data: Option<std::ffi::OsString>,
    prev_runtime: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl<'a> SlowClaude<'a> {
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, held by the borrowed sandbox"
    )]
    pub(crate) fn new(home: &'a HomeSandbox) -> Self {
        let tmp = tempfile::tempdir_in(home.home()).expect("shim dir");
        let shim = tmp.path().join("claude");
        std::fs::write(
            &shim,
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo \"2.1.220 (Claude Code)\"; exit 0;;\n  plugin) exit 0;;\nesac\necho $$ > \"$HOME/.slow-claude.pid\"\nsleep 5\nexit 0\n",
        )
        .expect("write shim");
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&shim).expect("shim meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim, perms).expect("chmod shim");

        let prev_path = std::env::var_os("PATH").expect("PATH is set");
        let mut path = std::ffi::OsString::from(tmp.path());
        path.push(":");
        path.push(&prev_path);
        // The `dirs`-crate pins keep agentgear's data/runtime resolution off
        // the operator's real dirs, exactly like `FakeClaude::stage`.
        let pin = |key: &str, value: &std::path::Path| {
            let prev = std::env::var_os(key);
            // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
            unsafe { std::env::set_var(key, value) };
            prev
        };
        // SAFETY: test-only, serialized by HOME_TEST_LOCK, restored on drop.
        unsafe { std::env::set_var("PATH", path) };
        let prev_data = pin("XDG_DATA_HOME", &tmp.path().join("data"));
        let prev_home = pin("HOME", home.home());
        let prev_runtime = pin("XDG_RUNTIME_DIR", &tmp.path().join("run"));
        Self {
            _home: std::marker::PhantomData,
            _tmp: tmp,
            prev_path,
            prev_home,
            prev_data,
            prev_runtime,
        }
    }
}

#[cfg(unix)]
impl Drop for SlowClaude<'_> {
    #[expect(
        unsafe_code,
        reason = "env mutation is unsafe in Rust 2024; serialized by HOME_TEST_LOCK, still held here"
    )]
    fn drop(&mut self) {
        // SAFETY: restore the prior values under the same lock the sandbox holds.
        unsafe {
            std::env::set_var("PATH", &self.prev_path);
            for (key, value) in [
                ("XDG_DATA_HOME", &self.prev_data),
                ("HOME", &self.prev_home),
                ("XDG_RUNTIME_DIR", &self.prev_runtime),
            ] {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

// ── Third-party stats fixtures ────────────────────────────────────────────────

/// The `ThirdPartyStats` shell every typed-provider fixture builds: available,
/// no rows, typed (never best-effort), carrying exactly the given bars — one
/// definition so the non-bar fields cannot drift between test modules.
pub(crate) fn stats_with_bars(
    bars: Vec<crate::providers::UsageBar>,
) -> crate::providers::ThirdPartyStats {
    crate::providers::ThirdPartyStats {
        is_available: true,
        rows: Vec::new(),
        bars,
        plan: None,
        endpoint: None,
        best_effort: false,
    }
}

/// One unstamped percentage bar — the shape a provider's `5h`/`7d` windows
/// arrive as. [`bar_reset_in`] stamps one when a test needs liveness to hold.
pub(crate) fn bar(label: &str, pct: f64) -> crate::providers::UsageBar {
    crate::providers::UsageBar {
        label: label.to_string(),
        pct,
        resets_at: None,
        used: None,
        total: None,
        inference_quota: false,
    }
}

/// [`bar`] with a `resets_at` the given seconds into the future — a live
/// window, for the surfaces that judge liveness off the stamp.
pub(crate) fn bar_reset_in(
    label: &str,
    pct: f64,
    secs_in_future: i64,
) -> crate::providers::UsageBar {
    crate::providers::UsageBar {
        resets_at: Some(reset_in(secs_in_future)),
        ..bar(label, pct)
    }
}

/// ISO reset `secs` in the future, exactly — for a fixture whose expectation
/// depends on the exact instant (elapsed or remaining time).
pub(crate) fn reset_in(secs: i64) -> String {
    crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + secs)
}

/// ISO reset `secs` in the future, nudged 30 s into its minute so a floored
/// countdown keeps its text when a clock second ticks between the fixture and
/// the draw. A span under 5 min renders seconds, which no offset stabilises.
pub(crate) fn countdown_reset_in(secs: i64) -> String {
    let mid_bucket = if secs >= 300 && secs % 60 == 0 { 30 } else { 0 };
    reset_in(secs + mid_bucket)
}

/// The walk fixture reviewer A's r3 probe used: `act` and `ok` are OAuth
/// accounts (`act` exhausted at 99%, `ok` at 10% fresh or aged), `kl` is a
/// KEYLESS DeepSeek chain member — an `[env]` inference token (so the walk
/// keeps it eligible, and `load_profile` keeps its endpoint) but NO api key,
/// with a `third_party_cache.json` reading `kl_five`% — a display-only name
/// (third-party-classified, no api key), the exact shape whose cached reading
/// commit 2b's display superset lets reach the walk. The active's credentials
/// are linked so startup reconcile is Clean. Runs under the caller's
/// `HomeSandbox`.
pub(crate) fn keyless_walk_fixture(chain: &[&str], active: &str, ok_age_secs: u64, kl_five: f64) {
    use crate::profile::{AppState, ProfileName, save_app_state, save_profile};
    let oauth = |n: &str| {
        let mut p = blank_profile(&ProfileName::from(n));
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: format!("acc-{n}"),
                refresh_token: Some(format!("rt-{n}")),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        p
    };
    let act = oauth("act");
    let ok = oauth("ok");
    let mut kl = blank_profile(&ProfileName::from("kl"));
    kl.base_url = Some("https://api.deepseek.com/anthropic".into());
    kl.provider = Some(crate::providers::Provider::DeepSeek);
    kl.env
        .insert("ANTHROPIC_AUTH_TOKEN".to_string(), "tok-kl".to_string());
    for p in [&act, &kl, &ok] {
        save_profile(p).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some(active.into()),
        profiles: vec!["act".into(), "kl".into(), "ok".into()],
        fallback_chain: chain.iter().map(|&n| n.into()).collect(),
        refresh_interval_ms: 90_000,
        ..AppState::default()
    })
    .expect("save state");
    let write_oauth_cache = |name: &str, five: f64, age_secs: u64| {
        let now = crate::usage::now_epoch_secs();
        let info = crate::usage::UsageInfo {
            five_hour: Some(crate::usage::UsageWindow {
                utilization: five,
                resets_at: Some(crate::usage::epoch_secs_to_iso(now + 7200)),
            }),
            fetched_at: Some(crate::usage::now_ms() - age_secs * 1000),
            ..crate::usage::UsageInfo::default()
        };
        crate::profile_cache::write_profile_cache(
            &ProfileName::from(name),
            crate::profile_cache::USAGE_CACHE_FILE,
            &info,
        );
        let path = crate::profile::profile_dir(&ProfileName::from(name))
            .unwrap()
            .join(crate::profile_cache::USAGE_CACHE_FILE);
        set_mtime(
            &path,
            std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs),
        );
    };
    write_oauth_cache("act", 99.0, 0);
    write_oauth_cache("ok", 10.0, ok_age_secs);
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("kl"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &stats_with_bars(vec![bar_reset_in("5h", kl_five, 7200), bar("7d", 23.0)]),
    );
    if active != "kl" {
        crate::claude::force_link_profile_credentials(&ProfileName::from(active))
            .expect("link active");
    }
}

/// Resolve a `$ref` through the component schemas, following ref chains until a
/// concrete schema is reached.
pub(crate) fn schema_deref<'a>(
    schema: &'a RefOr<Schema>,
    components: &'a BTreeMap<String, RefOr<Schema>>,
) -> &'a Schema {
    match schema {
        RefOr::Ref(reference) => {
            let name = reference
                .ref_location
                .strip_prefix("#/components/schemas/")
                .unwrap_or_else(|| panic!("unexpected ref location {}", reference.ref_location));
            let component = components
                .get(name)
                .unwrap_or_else(|| panic!("unresolved component {name}"));
            schema_deref(component, components)
        }
        RefOr::T(schema) => schema,
    }
}

/// The JSON type name a serialized value carries, with an integral number read
/// as `integer` so a schema's `integer` admits only whole numbers.
fn value_json_type(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(n) => {
            if n.as_f64().is_some_and(|f| f.fract() == 0.0) {
                "integer"
            } else {
                "number"
            }
        }
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn type_name(t: &Type) -> &'static str {
    match t {
        Type::Object => "object",
        Type::String => "string",
        Type::Integer => "integer",
        Type::Number => "number",
        Type::Boolean => "boolean",
        Type::Array => "array",
        Type::Null => "null",
    }
}

/// The JSON type names a schema's `type` allows; empty for a typeless schema.
fn allowed_type_names(schema_type: &SchemaType) -> Vec<&'static str> {
    match schema_type {
        SchemaType::Type(t) => vec![type_name(t)],
        SchemaType::Array(ts) => ts.iter().map(type_name).collect(),
        SchemaType::AnyValue => Vec::new(),
    }
}

/// Whether `vtype` is admitted by one of the allowed names: `number` admits any
/// numeric value, `integer` only integral ones.
fn type_matches(vtype: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|allowed| match *allowed {
        "number" => vtype == "number" || vtype == "integer",
        other => other == vtype,
    })
}

/// Walk `value` against `schema`, resolving `$ref`s through the component map,
/// and return the first mismatch named by its JSON path.
fn walk(
    value: &serde_json::Value,
    schema: &RefOr<Schema>,
    components: &BTreeMap<String, RefOr<Schema>>,
    path: &str,
) -> Result<(), String> {
    match schema_deref(schema, components) {
        Schema::Object(object) => object_agrees(value, object, components, path),
        Schema::Array(array) => array_agrees(value, array, components, path),
        Schema::OneOf(one_of) => {
            if one_of
                .items
                .iter()
                .any(|arm| walk(value, arm, components, path).is_ok())
            {
                Ok(())
            } else {
                Err(format!("{path}: the body {value} matches no oneOf arm"))
            }
        }
        Schema::AnyOf(any_of) => {
            if any_of
                .items
                .iter()
                .any(|arm| walk(value, arm, components, path).is_ok())
            {
                Ok(())
            } else {
                Err(format!("{path}: the body {value} matches no anyOf arm"))
            }
        }
        Schema::AllOf(all_of) => {
            for arm in &all_of.items {
                walk(value, arm, components, path)?;
            }
            Ok(())
        }
        _ => Err(format!(
            "{path}: the schema is a shape the walk cannot check"
        )),
    }
}

/// Check `value` against a schema rendered as an [`Object`], which utoipa uses
/// for every leaf type as well as for objects: the value's JSON type must be
/// one the schema's `type` names, and an object value keeps today's key checks
/// and recurses through `properties` and `additionalProperties`.
fn object_agrees(
    value: &serde_json::Value,
    object: &Object,
    components: &BTreeMap<String, RefOr<Schema>>,
    path: &str,
) -> Result<(), String> {
    let allowed = allowed_type_names(&object.schema_type);
    if allowed.is_empty() {
        return Err(format!(
            "{path}: the schema names no type, so the body cannot be checked"
        ));
    }
    let vtype = value_json_type(value);
    if !type_matches(vtype, &allowed) {
        return Err(format!(
            "{path}: the schema allows {} but the body is {vtype} ({value})",
            allowed.join("|")
        ));
    }
    if vtype == "object" {
        check_object_body(
            value.as_object().expect("json object"),
            object,
            components,
            path,
        )?;
    }
    Ok(())
}

fn check_object_body(
    body: &serde_json::Map<String, serde_json::Value>,
    object: &Object,
    components: &BTreeMap<String, RefOr<Schema>>,
    path: &str,
) -> Result<(), String> {
    for (property, property_schema) in &object.properties {
        let property_path = format!("{path}.{property}");
        if object.required.iter().any(|name| name == property) && !body.contains_key(property) {
            return Err(format!(
                "{property_path}: required schema property is absent from the body"
            ));
        }
        if let Some(property_value) = body.get(property) {
            walk(property_value, property_schema, components, &property_path)?;
        }
    }
    for (key, key_value) in body {
        if object.properties.contains_key(key) {
            continue;
        }
        let key_path = format!("{path}.{key}");
        match object.additional_properties.as_deref() {
            Some(AdditionalProperties::RefOr(schema)) => {
                walk(key_value, schema, components, &key_path)?;
            }
            Some(AdditionalProperties::FreeForm(_)) => {
                return Err(format!(
                    "{key_path}: additional properties are free-form, which the walk cannot check"
                ));
            }
            None => {
                return Err(format!("{key_path}: body key is absent from the schema"));
            }
        }
    }
    Ok(())
}

fn array_agrees(
    value: &serde_json::Value,
    array: &Array,
    components: &BTreeMap<String, RefOr<Schema>>,
    path: &str,
) -> Result<(), String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("{path}: the schema is an array but the body is {value}"))?;
    if let ArrayItems::RefOrSchema(item_schema) = &array.items {
        for (index, item) in items.iter().enumerate() {
            walk(item, item_schema, components, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

/// Walk `value` against `schema`, resolving `$ref`s through the document's
/// component schemas, and panic naming the JSON path of the first mismatch.
pub(crate) fn schema_agrees(
    value: &serde_json::Value,
    schema: &RefOr<Schema>,
    components: &Components,
) {
    if let Err(message) = walk(value, schema, &components.schemas, "$") {
        panic!("{message}");
    }
}

/// Derive the schema and component map from `T` and walk them against `value`:
/// the one entry every body's schema-truth test calls, so the walk stays
/// value-only and shared.
pub(crate) fn schema_agrees_with_type<T: ToSchema>(value: &serde_json::Value) {
    let mut schemas: Vec<(String, RefOr<Schema>)> = Vec::new();
    T::schemas(&mut schemas);
    schemas.push((T::name().into_owned(), T::schema()));
    let mut components = Components::new();
    components.schemas = schemas.into_iter().collect();
    schema_agrees(value, &T::schema(), &components);
}

/// A Claude login holding `access` and the refresh token `{access}-refresh`, no expiry.
pub(crate) fn creds(access: &str) -> crate::profile::ClaudeCredentials {
    crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(format!("{access}-refresh")),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

// ── daemon-route test harness ─────────────────────────────────────────────────
//
// The request/context helpers every daemon-route test module shares: the
// control-device bearer constants, the profile seeders, the request builder,
// and the router call. Defined once here rather than copied per
// `tests/inline/*.rs` so a `Request` field or device-seeding change lands in
// one place. Every consumer is a `#![cfg(unix)]` test module, so the whole
// harness is unix-gated too: on the windows cross-lint it would otherwise read
// as dead code under `-D warnings`.

#[cfg(unix)]
mod route_harness {
    use std::net::SocketAddr;

    use super::creds;
    use crate::daemon::api::devices::{self, Tier};
    use crate::daemon::api::http::{Request, Response};
    use crate::daemon::api::routes::{ApiContext, handle};
    use crate::profile::{ConfigHandle, Profile, save_profile};

    /// The bearer of the control device every context below pairs.
    pub(crate) const TOKEN: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    /// The device [`TOKEN`] authenticates as.
    pub(crate) const DEVICE: &str = "test";
    /// The bearer of a second device, which the tests that need one pair.
    pub(crate) const OTHER_TOKEN: &str =
        "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    pub(crate) fn stored_profile(name: &str) -> Profile {
        let mut p = Profile::new(name.to_string(), None, None);
        p.credentials = Some(creds(name));
        save_profile(&p).expect("save profile");
        p
    }

    /// A context over `config`, with [`TOKEN`] paired as the control device
    /// [`DEVICE`].
    pub(crate) fn ctx_with(config: ConfigHandle) -> std::sync::Arc<ApiContext> {
        seed_device(DEVICE, Tier::Control, TOKEN);
        let status_path = crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("status.json");
        ApiContext::for_tests(
            config,
            status_path,
            None,
            crate::daemon::api::panes::absent_probe(),
        )
    }

    /// A request as the HTTP layer would hand it to the router.
    pub(crate) fn req(method: &str, path: &str, bearer: Option<&str>, body: &str) -> Request {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        Request {
            method: method.to_string(),
            path: path.to_string(),
            query: query.to_string(),
            bearer: bearer.map(str::to_string),
            authorization_seen: bearer.is_some(),
            if_none_match: None,
            body: body.as_bytes().to_vec(),
            unread: None,
            // Routing does not depend on this; the connection loop owns it.
            keep_alive: true,
            ws: Default::default(),
            cross_origin: Default::default(),
            // What every client of these routes declares for its body.
            content_type: crate::daemon::api::http::SoloHeader::One("application/json".to_string()),
        }
    }

    pub(crate) fn peer() -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 7], 50_000))
    }

    /// The router as most of these tests drive it: one fixed peer, the answer
    /// alone. A test about which device the answer went to calls [`handle`].
    pub(crate) fn call(ctx: &ApiContext, req: &Request) -> Response {
        handle(ctx, req, peer()).response
    }

    pub(crate) fn seed_device(name: &str, tier: Tier, token: &str) {
        devices::seed_for_tests(name, tier, token).expect("seed a device");
    }

    pub(crate) fn body_json(resp: &Response) -> serde_json::Value {
        serde_json::from_slice(&resp.body).expect("response body is json")
    }

    /// Write a feed body to the context's `status.json`, for the tests that
    /// stage a stale feed before driving a republish.
    pub(crate) fn write_feed(ctx: &ApiContext, body: &str) {
        std::fs::write(&ctx.status_path, body).expect("write status.json");
    }
}

#[cfg(unix)]
pub(crate) use route_harness::*;

/// An executable shell shim: `#!/bin/sh` + `body`, mode 0755. The heal
/// fixtures resolve `herdr`/`git`/`claude` off `PATH`, so a test pins their
/// behavior by prepending the shim's dir (unix-only: shebang + exec bit).
#[cfg(unix)]
pub(crate) fn write_shim(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("shim written");
    let mut perms = std::fs::metadata(&path)
        .expect("shim metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("shim chmod");
    path
}

/// The POSIX-sh `record_start <pid> <file>` function a stub body splices in
/// to record a pid's start time in exactly the spelling
/// [`crate::daemon::gateway::process_start_time`] returns for the same pid,
/// so a [`SleepGuard`]'s drop-time comparison agrees with it on every unix. A
/// failed record leaves the file empty and never touches the stub's stderr (a
/// check reads that stderr to its bound), so a missing `/proc` or `ps` reds
/// nothing.
#[cfg(all(test, unix, target_os = "linux"))]
pub(crate) const RECORD_START_SH: &str = r#"record_start() { p=$1; f=$2; sed 's/.*) //' "/proc/$p/stat" 2>/dev/null | awk '{print $20}' > "$f" 2>/dev/null; }"#;

/// macOS and the BSDs: `ps -o lstart=` under `LC_ALL=C TZ=UTC0`, trimmed the
/// way [`crate::daemon::gateway::process_start_time`] trims its `lstart`.
#[cfg(all(test, unix, not(target_os = "linux")))]
pub(crate) const RECORD_START_SH: &str = r#"record_start() { p=$1; f=$2; v=$(LC_ALL=C TZ=UTC0 ps -o lstart= -p "$p" 2>/dev/null); v=${v#${v%%[![:space:]]*}}; v=${v%${v##*[![:space:]]}}; printf '%s' "$v" > "$f" 2>/dev/null; }"#;

/// A `sleep` a stub left running, its pid in `path` and its start time in the
/// sibling file named by appending `.start` to `path` (the stub records both
/// with [`RECORD_START_SH`]: a stub that `exec`s the sleep shares its pid and
/// `exec` keeps the start time, and one that backgrounds it writes the sleep's
/// own). Killed when the test unwinds while that pid is still live AND its
/// [`crate::daemon::gateway::process_start_time`] still equals the recorded
/// start, so a pid recycled to any other process — a `sleep` included — is
/// never signalled. Reads the files at drop, so a guard armed before the stub
/// ran still holds; best-effort, never asserts.
#[cfg(all(test, unix))]
pub(crate) struct SleepGuard(pub PathBuf);

#[cfg(all(test, unix))]
impl Drop for SleepGuard {
    fn drop(&mut self) {
        let Some(pid) = std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        else {
            return;
        };
        // A missing or empty record reads as "no verified pid to signal":
        // skip, never fail-loud — the guard is best-effort and a `Drop` that
        // asserts aborts the whole test binary.
        let recorded = match std::fs::read_to_string(start_file(&self.0)) {
            Ok(text) if !text.trim().is_empty() => text.trim().to_string(),
            _ => return,
        };
        if crate::daemon::gateway::process_start_time(pid).as_deref() != Some(recorded.as_str()) {
            return;
        }
        let _ = Command::new("kill")
            .args(["-s", "KILL", &pid.to_string()])
            .status();
    }
}

/// `path` with `.start` appended to its file name — never replacing an
/// extension — the [`SleepGuard`]'s recorded-start sibling.
#[cfg(all(test, unix))]
fn start_file(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".start");
    PathBuf::from(name)
}

/// A process the test owns outright, killed and reaped when the test unwinds,
/// so a red before its own kill leaks nothing. Never asserts (`Drop` runs
/// while a test unwinds; a panic there aborts the whole binary).
#[cfg(all(test, unix))]
pub(crate) struct Owned(pub std::process::Child);

#[cfg(all(test, unix))]
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Kill the process a shim recorded in `path` when the test unwinds, a red
/// before the test's own cleanup included: a fixture-spawned holder sits in
/// its own session, so nothing else reaps it. Reads the file at drop, so a
/// guard armed before the shim wrote it still holds. Best-effort, never
/// asserts — a fixture's `Drop` must not panic into an unwinding test.
#[cfg(all(test, target_os = "linux"))]
pub(crate) struct KillOnDrop(std::option::Option<PathBuf>);

#[cfg(all(test, target_os = "linux"))]
impl KillOnDrop {
    pub(crate) fn for_record(path: &Path) -> Self {
        Self(Some(path.to_path_buf()))
    }
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let Some(path) = self.0.take() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Some(pid) = text.lines().next().and_then(|l| l.parse::<u32>().ok()) else {
            return;
        };
        let _ = Command::new("kill")
            .args(["-s", "KILL", &pid.to_string()])
            .status();
    }
}

/// How long a re-entered fixture child sleeps between polls of its parent.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const PARENT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// How many poll intervals a parent-death test allows a fixture child before it
/// is stuck: 200, because a loaded box can delay one poll by far more than an
/// interval.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const PARENT_EXIT_POLLS: u32 = 200;

/// The wait before a parent-death test calls a fixture child stuck: 10 s, clear
/// of a loaded box's scheduling delay and short enough that a real leak reds.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const PARENT_EXIT_BOUND: std::time::Duration =
    match PARENT_POLL_INTERVAL.checked_mul(PARENT_EXIT_POLLS) {
        Some(bound) => bound,
        None => panic!("PARENT_EXIT_POLLS overflows the poll interval"),
    };

/// Exit this process once its parent pid changes. A SIGKILLed parent runs no
/// `Drop`, so a re-entered fixture child has to notice the death itself: the
/// reparent moves `parent_id()` off the pid the child started under. Never
/// returns.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn exit_when_reparented(parent: u32) -> ! {
    loop {
        std::thread::sleep(PARENT_POLL_INTERVAL);
        if std::os::unix::process::parent_id() != parent {
            std::process::exit(0);
        }
    }
}

/// Wait out a fixture child whose parent was SIGKILLed, and kill it before
/// reporting if it is still there: a red must leave nothing parked behind it.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn assert_child_exits(pid: u32, start: &str, what: &str) {
    let deadline = std::time::Instant::now() + PARENT_EXIT_BOUND;
    while proc_start_of(pid).as_deref() == Some(start) {
        if std::time::Instant::now() >= deadline {
            let _ = Command::new("kill")
                .args(["-s", "KILL", &pid.to_string()])
                .status();
            panic!("{what} outlived its SIGKILLed parent");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The libtest path [`FakeSupervisor`] and [`spawn_parked`] re-enter: a
/// `#[test]` that parks until SIGTERM, or exits once its parent dies, when the
/// fixture's marker env is present and returns at once otherwise (the normal
/// suite run). Re-entering the test binary itself — a linker-signed
/// executable — keeps its environment readable
/// on macOS, where an Apple platform binary like `/bin/sh` would have it
/// withheld from the verify read.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const PARK_TEST: &str = "testutil::fake_supervisor_parks_until_sigterm";

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const READY_ENV: &str = "CLAUTH_TEST_FAKE_SUPERVISOR_READY";

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const IGNORE_TERM_ENV: &str = "CLAUTH_TEST_FAKE_SUPERVISOR_IGNORE_TERM";

/// The re-entry target: with the marker env absent this passes instantly (the
/// normal suite run); with it present the test installs a no-op SIGTERM handler
/// when told to ignore the signal, captures its parent pid, writes the ready
/// file, then exits once that parent dies. The capture precedes the ready
/// write, so whoever kills this child's parent has seen a child already
/// polling it.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn fake_supervisor_parks_until_sigterm() {
    let Some(ready) = std::env::var_os(READY_ENV) else {
        return;
    };
    if std::env::var_os(IGNORE_TERM_ENV).is_some() {
        use signal_hook::consts::signal::SIGTERM;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let _ignored = signal_hook::flag::register(SIGTERM, Arc::new(AtomicBool::new(false)))
            .expect("register the ignore-SIGTERM handler");
    }
    // Armed before the ready file: the fixture's owner kills this child's
    // parent only after reading that file.
    let parent = std::os::unix::process::parent_id();
    std::fs::write(Path::new(&ready), b"").expect("signal readiness");
    exit_when_reparented(parent);
}

/// Spawn a re-entered copy of the test binary that runs only `test`, with
/// `leading` as the argv words before the `--exact` filter (so argv can pose a
/// supervisor shape, a daemon shape or a foreign shape) and null stdio.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn reentry_command(test: &str, leading: &[&str]) -> Command {
    // Linux spawns through `/proc/self/exe`, which execs the running inode even
    // after the test binary is unlinked or rebuilt mid-run (`current_exe()`
    // then reads `<path> (deleted)` and every later spawn fails ENOENT); macOS
    // has no such magic path, so it keeps `current_exe()`.
    #[cfg(target_os = "linux")]
    let exe = std::path::PathBuf::from("/proc/self/exe");
    #[cfg(target_os = "macos")]
    let exe = std::env::current_exe().expect("the test binary");
    let mut cmd = Command::new(exe);
    cmd.args(leading)
        .arg("--exact")
        .arg(test)
        .arg("--test-threads=1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd
}

/// Spawn a re-entered copy of the test binary that runs only [`PARK_TEST`],
/// with `leading` as the argv words before the `--exact` filter, `CLAUDE_CONFIG_DIR`
/// set, and the ready path the park test must write before parking.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn reenter_parked(config_dir: &Path, leading: &[&str], ready: &Path) -> Command {
    let mut cmd = reentry_command(PARK_TEST, leading);
    cmd.env("CLAUDE_CONFIG_DIR", config_dir)
        .env(READY_ENV, ready);
    cmd
}

/// Spawn a re-entered copy of the test binary that runs only [`PARK_TEST`],
/// tagged with a `CLAUTH_DELEGATE_JOB_ID` the caller picks, writing `ready`
/// once parked: the escaped-process sweep's fixture. The tag's environment
/// must stay readable by the sweep on macOS, where an Apple platform binary
/// (a copied `/bin/sleep`) would have it withheld — a re-entered,
/// linker-signed test binary exposes it. The caller reaps the child.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn spawn_tagged_park(tag: &str, ready: &Path) -> std::process::Child {
    let mut cmd = reentry_command(PARK_TEST, &[]);
    cmd.env(READY_ENV, ready).env("CLAUTH_DELEGATE_JOB_ID", tag);
    cmd.spawn().expect("spawn tagged parked process")
}

// ── fixture parent-death harness ─────────────────────────────────────────────
//
// A test cannot SIGKILL its own process to prove a fixture child dies with its
// parent, so a re-entered copy of the test binary stands in as the parent: the
// proxy spawns the fixture child, records its pid once that child is up, then
// parks until the test kills it. The child is orphaned exactly as a SIGKILLed
// parent leaves it.

/// The env-gated re-entry target that proxies for a SIGKILLed fixture parent.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const PROXY_PARENT_TEST: &str = "testutil::fixture_proxy_parent_parks";

/// The fixture the proxy spawns: `serve` or `park`.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const PROXY_CHILD_ENV: &str = "CLAUTH_TEST_FIXTURE_PROXY_CHILD";

/// The path the proxy writes its child's pid to.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const PROXY_PID_ENV: &str = "CLAUTH_TEST_FIXTURE_PROXY_PID";

/// The file the proxy waits for before it records the pid: the child's own
/// readiness signal, so the parent dies only after the child watches it.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const PROXY_READY_ENV: &str = "CLAUTH_TEST_FIXTURE_PROXY_READY";

/// The daemon-log file the proxy hands the `serve` child's stderr.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const PROXY_LOG_ENV: &str = "CLAUTH_TEST_FIXTURE_PROXY_LOG";

/// Spawn a proxy parent whose own child is the named fixture (`serve` or
/// `park`), so the caller can SIGKILL the child's parent without dying itself.
/// `ready` is the file the child writes once it runs, and `log` the daemon log
/// a `serve` child writes to. Returns the proxy and the child's pid; the caller
/// kills the proxy and waits with [`assert_child_exits`].
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn spawn_fixture_under_proxy(
    kind: &str,
    ready: &Path,
    child_home: &Path,
    base: &str,
    log: Option<&Path>,
) -> (Owned, u32) {
    let dir = tempfile::tempdir().expect("proxy pid dir");
    let pid_out = dir.path().join("child.pid");
    let mut cmd = reentry_command(PROXY_PARENT_TEST, &[]);
    cmd.env(PROXY_CHILD_ENV, kind)
        .env(PROXY_PID_ENV, &pid_out)
        .env(PROXY_READY_ENV, ready)
        .env(SERVE_STOP_CHILD_HOME_ENV, child_home)
        .env(SERVE_STOP_TOKEN_BASE_ENV, base);
    if let Some(log) = log {
        cmd.env(PROXY_LOG_ENV, log);
    }
    let proxy = Owned(cmd.spawn().expect("spawn the fixture proxy parent"));
    // The proxy records the pid only after the child's readiness file exists,
    // so the caller's SIGKILL always lands on a child that is already watching
    // its parent.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !pid_out.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the fixture proxy never recorded its child"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let pid = std::fs::read_to_string(&pid_out)
        .expect("the proxy's pid record")
        .trim()
        .parse::<u32>()
        .expect("a child pid");
    (proxy, pid)
}

/// The env-gated target [`spawn_fixture_under_proxy`] re-enters: it spawns the
/// named fixture child, waits for that child's readiness file, records the
/// child's pid, then parks until the test SIGKILLs it. With the marker env
/// absent (the normal suite run) it passes at once.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn fixture_proxy_parent_parks() {
    let Some(kind) = std::env::var_os(PROXY_CHILD_ENV) else {
        return;
    };
    // The proxy is a re-entered child of the test too: it must not outlive a
    // SIGKILLed test process either. Its exit reparents the fixture child,
    // whose own poll then exits it.
    let parent = std::os::unix::process::parent_id();
    let _watcher = std::thread::spawn(move || exit_when_reparented(parent));
    let ready = std::path::PathBuf::from(
        std::env::var_os(PROXY_READY_ENV).expect("the proxy parent named the ready path"),
    );
    let pid_out = std::path::PathBuf::from(
        std::env::var_os(PROXY_PID_ENV).expect("the proxy parent named the pid-out path"),
    );
    let child_home = std::path::PathBuf::from(
        std::env::var_os(SERVE_STOP_CHILD_HOME_ENV).expect("the proxy parent named the child home"),
    );
    let child = match kind.to_str() {
        Some("serve") => {
            let base = std::env::var(SERVE_STOP_TOKEN_BASE_ENV)
                .expect("the proxy parent stubbed the token endpoint");
            let log = std::path::PathBuf::from(
                std::env::var_os(PROXY_LOG_ENV).expect("the proxy parent named the daemon log"),
            );
            let stderr = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .expect("the proxy's daemon log");
            serve_stop_child_command(&child_home, &base, stderr).spawn()
        }
        Some("park") => reenter_parked(&child_home, &[], &ready).spawn(),
        other => panic!("unknown fixture child {other:?}"),
    }
    .expect("spawn the fixture child");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the fixture child never became ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Published whole: the reader parses the pid as soon as the path exists, so
    // a plain write's create-then-write window would let it read an empty file.
    let staging = crate::profile::tmp_sibling(&pid_out);
    std::fs::write(&staging, child.id().to_string()).expect("stage the fixture child's pid");
    std::fs::rename(&staging, &pid_out).expect("record the fixture child's pid");
    // Park without waiting on the child: only the test's SIGKILL ends this
    // proxy, which is what orphans the child. The binding keeps clippy's
    // `zombie_processes` lint from reading the never-waited child as a leak.
    let _child = child;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// A live re-entered test binary that parks until SIGTERM or its parent's
/// death, with `arg0` (the binary's path when `None`) and `leading` as its
/// argv: a live pid whose argv does NOT hold `daemon run` while its
/// environment (readable on macOS only for non-platform binaries) carries the
/// tree's `CLAUDE_CONFIG_DIR`, or one posing as a `clauth` subcommand. The
/// caller records its start and owns its reap; the reaped `Owned` kills and
/// waits on drop.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn spawn_parked(config_dir: &Path, arg0: Option<&str>, leading: &[&str]) -> Owned {
    use std::os::unix::process::CommandExt as _;
    let dir = tempfile::tempdir().expect("parked re-entry dir");
    let ready = dir.path().join("ready");
    let mut cmd = reenter_parked(config_dir, leading, &ready);
    if let Some(arg0) = arg0 {
        cmd.arg0(arg0);
    }
    // The child is owned from the spawn, so a panic during the readiness wait
    // below still kills and reaps it (the `Owned` Drop) instead of leaking a
    // forever-parked process.
    let child = Owned(cmd.spawn().expect("spawn the re-entered test binary"));
    // Wait for the park test to write the ready file before returning, so the
    // caller records a pid that is already parked (and the tempdir can drop:
    // the ready path is no longer needed).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the parked re-entry never became ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child
}

/// A fake supervisor for the pid-stop tests: a re-entered copy of the test
/// binary run with argv `daemon run` under the chosen `CLAUDE_CONFIG_DIR`,
/// parked until SIGTERM or its parent's death. The test writes `<tree>/daemon.lock` from the
/// recorded `pid` + `proc_start` (the live pid's real start, via
/// [`proc_start_of`]). Killed and reaped on drop, best-effort, never asserts;
/// the test reaps it first to read its exit status.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) struct FakeSupervisor {
    _dir: tempfile::TempDir,
    pub(crate) child: std::process::Child,
    pub(crate) pid: u32,
    pub(crate) proc_start: String,
}

/// Kills and reaps the child it owns on drop, so a test or helper that
/// panics between the spawn and its own cleanup (a readiness assert, a
/// later check) leaves no process looping. Drop never asserts — the reaping
/// is best-effort, exactly like [`FakeSupervisor`]'s own.
#[cfg(all(test, unix))]
pub(crate) struct ReapChild(pub(crate) Option<std::process::Child>);

#[cfg(all(test, unix))]
impl Drop for ReapChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl FakeSupervisor {
    pub(crate) fn spawn(config_dir: &Path, ignore_term: bool) -> Self {
        let dir = tempfile::tempdir().expect("fake supervisor ready dir");
        let ready = dir.path().join("ready");
        let mut cmd = reenter_parked(config_dir, &["daemon", "run"], &ready);
        if ignore_term {
            cmd.env(IGNORE_TERM_ENV, "1");
        }
        let child = cmd.spawn().expect("spawn fake supervisor");
        // The guard is armed before the first fallible step, so a panic below
        // reaps the child instead of leaking a forever-looping process.
        let mut guard = ReapChild(Some(child));
        let pid = guard.0.as_ref().expect("the child is present").id();
        // Wait for the park test to write the ready file (and, in the ignore
        // arm, install the no-op SIGTERM handler) before returning: a SIGTERM
        // that lands first kills the child and turns the ignore arm into the
        // exit arm.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the fake supervisor never became ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let proc_start = proc_start_of(pid).expect("the fake supervisor's start time");
        let child = guard.0.take().expect("the child is present");
        Self {
            _dir: dir,
            child,
            pid,
            proc_start,
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl Drop for FakeSupervisor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Write `<tree>/daemon.lock` in the supervisor's content-file shape. Ungated
/// like the file it writes: [`write_live_supervisor`] poses a live supervisor
/// on every platform, and a real one writes this same pair everywhere.
pub(crate) fn write_daemon_lock(tree: &Path, pid: u32, start: &str) {
    std::fs::write(
        tree.join("daemon.lock"),
        format!("{{\"pid\":{pid},\"procStart\":\"{start}\"}}"),
    )
    .expect("write daemon.lock");
}

/// Create a FIFO at `path` for the non-regular-file guards: `std` has no
/// stable `mkfifo` and the crate forbids `unsafe`, so the test shells out to
/// the coreutils one.
#[cfg(all(test, unix))]
pub(crate) fn mkfifo(path: &Path) {
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("spawn mkfifo");
    assert!(status.success(), "mkfifo {} failed", path.display());
}

/// Record a LIVE supervisor in `tree`'s `daemon.lock`: the test process's own
/// pid with its real start time, so the record names a live process. The pid
/// is not a `daemon run` process, so the verify reads it `Unverifiable` — the
/// arm the live-session count treats as alive — and no test signals it.
pub(crate) fn write_live_supervisor(tree: &Path) {
    std::fs::create_dir_all(tree).expect("mkdir the supervised tree");
    let pid = std::process::id();
    // Windows: the supervisor's identity form is unmeasured, so any well-formed
    // record reads `Unverifiable` there and the start string is not compared.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let start = proc_start_of(pid).expect("the test process's start time");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let start = String::from("Thu Oct 22 20:59:19 2026");
    write_daemon_lock(tree, pid, &start);
}

/// Write `<tree>/daemon.status.json` in the supervisor's fallback shape.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn write_daemon_status(tree: &Path, pid: u32, start: &str) {
    std::fs::write(
        tree.join("daemon.status.json"),
        format!("{{\"supervisorPid\":{pid},\"supervisorProcStart\":\"{start}\"}}"),
    )
    .expect("write daemon.status.json");
}

/// The hang bound `reap_bounded` gives a stop-test child to die of the
/// SIGTERM its stop sent: the daemon's drain can wait up to
/// [`crate::daemon::SPEND_DRAIN_BOUND`] in all, its token spend and the tick
/// thread's exit save sharing that window, plus a margin for the loopback
/// saves and the process's own exit. A hang detector, not a race bound:
/// raising it weakens nothing.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
const SERVE_STOP_REAP_BOUND: std::time::Duration =
    crate::daemon::SPEND_DRAIN_BOUND.saturating_add(std::time::Duration::from_secs(10));

/// Wait for a fake supervisor the code under test should have SIGTERMed to
/// exit, BOUNDED by [`SERVE_STOP_REAP_BOUND`]: a red (no SIGTERM came) kills +
/// reaps the child and panics with an assertion, never hangs the suite on an
/// unbounded `wait`. Returns the exit status on success, which the caller
/// asserts is SIGTERM.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn reap_bounded(child: &mut std::process::Child) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + SERVE_STOP_REAP_BOUND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the fake supervisor was never SIGTERMed within the reap bound");
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) => panic!("waiting on the fake supervisor failed: {e}"),
        }
    }
}

// ── E2E `serve` stop harness ─────────────────────────────────────────────────
//
// The stop tests and the parent-death test re-enter the test binary to run the
// real `daemon::serve` in a separate process (`SERVE_STOP_CHILD_TEST`); the stop
// tests hold that child's token spend in a loopback stub until the test signals.
// The command builder and the stub live here so every caller shares them.

/// The env-gated re-entry target: the child test fn in `daemon_mod.rs` that
/// runs `daemon::serve`. With the marker env absent (the normal suite run) it
/// passes instantly.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const SERVE_STOP_CHILD_TEST: &str = "daemon::tests::daemon_serve_child_for_stop_tests";

/// The env var carrying the child's home dir into the re-entered test.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const SERVE_STOP_CHILD_HOME_ENV: &str = "CLAUTH_TEST_SERVE_CHILD_HOME";

/// The env var carrying the loopback stub base into the re-entered test.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const SERVE_STOP_TOKEN_BASE_ENV: &str = "CLAUTH_TEST_TOKEN_BASE";

/// Build the re-entered copy of the test binary that runs only
/// [`SERVE_STOP_CHILD_TEST`], posing argv `clauth daemon` (what
/// `daemon::probe::pid_is_clauth_daemon` accepts), with the child home and the
/// token-stub base in the env and nothing inherited that names another home or
/// reaches the network. `stderr` is the daemon-log file the caller reads back.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn serve_stop_child_command(
    child_home: &Path,
    base: &str,
    stderr: std::fs::File,
) -> Command {
    use std::os::unix::process::CommandExt as _;
    let mut cmd = reentry_command(SERVE_STOP_CHILD_TEST, &["daemon"]);
    cmd.arg0("clauth")
        .env_clear()
        .env("HOME", child_home)
        .env("PATH", "/usr/bin:/bin")
        .env("CLAUTH_NO_UPDATE", "1")
        .env("LC_ALL", "C")
        .env(crate::usage::CLAUTH_TEST_RUN_SCHEDULER, "1")
        .env(SERVE_STOP_CHILD_HOME_ENV, child_home)
        .env(SERVE_STOP_TOKEN_BASE_ENV, base)
        .stderr(stderr);
    cmd
}

/// A loopback token stub for the E2E `serve` stop tests: records every request
/// it serves, holds its reply to the FIRST `POST /v1/oauth/token` until
/// [`TokenStub::release`], and answers every other request at once. The held
/// reply is the minted pair whose `refresh_token` the test asserts landed in
/// the profile store; the `answered` marker the stub writes on that POST is the
/// test's signal that the spend is in flight.
/// Not [`serve_endpoints`]: its idle grace holds the join 12 s; this stub stops at once.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) struct TokenStub {
    pub(crate) base: String,
    answered: PathBuf,
    release: std::sync::mpsc::Sender<()>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<Vec<String>>>,
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl TokenStub {
    pub(crate) fn new(answered: PathBuf) -> Self {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let (release, released) = std::sync::mpsc::channel::<()>();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = std::sync::Arc::clone(&stop);
        let answered_flag = answered.clone();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut held = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !stop_flag.load(std::sync::atomic::Ordering::Relaxed)
                && std::time::Instant::now() < deadline
            {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        sock.set_nonblocking(false).ok();
                        sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                            .ok();
                        let raw = drain_http_request(&mut sock);
                        let request_line = std::str::from_utf8(&raw)
                            .unwrap_or_default()
                            .lines()
                            .next()
                            .unwrap_or_default();
                        let mut parts = request_line.split_whitespace();
                        let method = parts.next().unwrap_or_default();
                        let path = parts.next().unwrap_or_default();
                        seen.push(format!("{method} {path}"));
                        let is_token_post = method == "POST" && path == "/v1/oauth/token" && !held;
                        if is_token_post {
                            held = true;
                            std::fs::write(&answered_flag, b"").ok();
                            let _ = released.recv_timeout(std::time::Duration::from_secs(45));
                        }
                        let body = if is_token_post {
                            r#"{"access_token":"at-new","refresh_token":"rt-new","expires_in":28800}"#
                        } else {
                            r#"{}"#
                        };
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(reply.as_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            seen
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            answered,
            release,
            stop,
            handle: Some(handle),
        }
    }

    /// The path the stub writes when the token POST arrives.
    pub(crate) fn answered(&self) -> &Path {
        &self.answered
    }

    /// Let the held token POST reply.
    pub(crate) fn release(&self) {
        let _ = self.release.send(());
    }

    /// Stop the listener and return the requests it recorded, in order.
    pub(crate) fn finish(mut self) -> Vec<String> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.handle
            .take()
            .expect("token stub thread")
            .join()
            .expect("token stub thread panicked")
    }
}

/// The drain's log line for the held `'alpha'` spend, as the daemon writes it.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn serve_stop_drain_wait_line() -> String {
    format!(
        "clauth daemon: waiting up to {} s for the token save of 'alpha' before exiting",
        crate::daemon::SPEND_DRAIN_BOUND.as_secs()
    )
}

/// Whether the re-entered `serve` child's daemon log carries the drain's
/// [`serve_stop_drain_wait_line`].
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn serve_stop_drain_logged(log: &Path) -> bool {
    let line = serve_stop_drain_wait_line();
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .any(|l| l.split_once(' ').is_some_and(|(_, msg)| msg == line))
}

/// Whether the re-entered `serve` child's drain logged
/// [`serve_stop_drain_wait_line`], or the child already exited (so the caller's
/// assertions, not this wait, report the red).
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn serve_stop_drain_waiting(log: &Path, child: &mut std::process::Child) -> bool {
    serve_stop_drain_logged(log) || child.try_wait().ok().flatten().is_some()
}

/// Drive the re-entered `serve` child through a stop that lands mid token save:
/// wait for the stub to see the spend, run `stop` on the child's pid, wait out
/// the drain's log line, hold the save for `hold`, release it, then reap the
/// child and pin that it died of SIGTERM, saved the minted pair, logged the
/// drain's wait, and spent exactly once. `stop` gets the child's pid and home
/// (the home override a stop helper reads its lock through) and returns the
/// thread whose join is the stop's answer; `signal_red` is the caller's own
/// diagnosis for a SIGKILL arriving in place of the SIGTERM.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn serve_stop_e2e<T>(
    stop: impl FnOnce(u32, &Path) -> std::thread::JoinHandle<T>,
    hold: std::time::Duration,
    signal_red: &str,
) -> T {
    use std::os::unix::process::ExitStatusExt as _;

    let _home = HomeSandbox::new();
    let child_home = tempfile::tempdir().expect("child home");
    let scratch = tempfile::tempdir().expect("test scratch");
    let stub = TokenStub::new(scratch.path().join("answered"));
    let log_path = scratch.path().join("daemon.log");
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .expect("daemon log");
    let child = serve_stop_child_command(child_home.path(), &stub.base, stderr)
        .spawn()
        .expect("spawn the serve child");
    let pid = child.id();
    let mut child = Owned(child);

    // The token POST is the spend in flight; wait for the stub to see it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !stub.answered().exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the child never reached the token endpoint"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let stopper = stop(pid, child_home.path());
    // The drain provably reaches its wait before the save is allowed to land.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !serve_stop_drain_waiting(&log_path, &mut child.0) {
        assert!(
            std::time::Instant::now() < deadline,
            "the child neither waited on the spend nor exited"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Hold the save past the drain's start so an escalation that ignores the
    // wait lands mid-save and kills the child with SIGKILL.
    std::thread::sleep(hold);
    stub.release();

    let stopped = stopper.join().expect("the stopper ran");
    let status = reap_bounded(&mut child.0);
    assert_eq!(status.signal(), Some(15), "{signal_red}");

    let stored = std::fs::read_to_string(
        child_home
            .path()
            .join(".clauth/profiles/alpha/credentials.json"),
    )
    .expect("the profile store is written");
    assert!(
        stored.contains("rt-new"),
        "the minted pair saved before the daemon died: {stored}"
    );
    assert!(
        serve_stop_drain_logged(&log_path),
        "the drain logged its wait: {}",
        std::fs::read_to_string(&log_path).unwrap_or_default()
    );

    // The follow-up fetch after a landed rotation races the exit, so only the
    // spend itself is pinned.
    let requests = stub.finish();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.as_str() == "POST /v1/oauth/token")
            .count(),
        1,
        "exactly one token spend: {requests:?}"
    );
    stopped
}

/// A `git` shim answering `ls-remote --tags` with `$TAGS_OUTPUT` (the real
/// git's output shape) and recording every argv into `git.log`.
#[cfg(unix)]
pub(crate) fn git_shim(dir: &Path) -> PathBuf {
    write_shim(
        dir,
        "git",
        "echo \"$@\" >> \"$(dirname \"$0\")/git.log\"; if [ \"$1\" = \"ls-remote\" ] && [ \"$2\" = \"--tags\" ]; then printf '%s' \"$TAGS_OUTPUT\"; fi; exit 0",
    )
}

/// One lightweight release tag's `ls-remote --tags` line. (The annotated twin
/// — a tag-object line plus its peeled `^{}` pair — stays local to the herdr
/// tests, its only caller.)
#[cfg(unix)]
pub(crate) fn lightweight_tag(tag: &str, commit: &str) -> String {
    format!("{commit}\trefs/tags/{tag}\n")
}

/// The herdr heal shim: `plugin list --json` answers `$ANSWER_BEFORE` until an
/// install ran, then `$ANSWER_AFTER`; every other invocation logs into
/// `heal.log`, so a test pins exactly what the heal passed.
#[cfg(unix)]
pub(crate) fn stateful_heal_shim(dir: &Path) -> PathBuf {
    write_shim(
        dir,
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then if [ -f \"$(dirname \"$0\")/installed\" ]; then echo \"$ANSWER_AFTER\"; else echo \"$ANSWER_BEFORE\"; fi; exit 0; fi; if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"install\" ]; then : > \"$(dirname \"$0\")/installed\"; fi; echo \"$@\" >> \"$(dirname \"$0\")/heal.log\"; exit 0",
    )
}

/// The herdr heal's own env: the shims ahead of `PATH`, the list answers, and
/// the `ls-remote --tags` body. `extra` pins test-specific vars on top.
#[cfg(unix)]
pub(crate) fn heal_env<'a>(
    home: &'a HomeSandbox,
    herdr_shim: &Path,
    before: &str,
    after: &str,
    tags: &str,
    extra: &[(&'static str, &std::ffi::OsStr)],
) -> EnvPin<'a> {
    let path = format!(
        "{}:{}",
        home.home().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut pins: Vec<(&'static str, Option<&std::ffi::OsStr>)> = vec![
        ("HERDR_BIN_PATH", Some(herdr_shim.as_os_str())),
        ("ANSWER_BEFORE", Some(std::ffi::OsStr::new(before))),
        ("ANSWER_AFTER", Some(std::ffi::OsStr::new(after))),
        ("TAGS_OUTPUT", Some(std::ffi::OsStr::new(tags))),
        ("PATH", Some(std::ffi::OsStr::new(&path))),
    ];
    for (key, value) in extra {
        pins.push((key, Some(*value)));
    }
    EnvPin::new(home, &pins)
}

/// Pin the pane env a herdr report test drives: `HERDR_PANE_ID` selects the
/// pane, `HERDR_BIN_PATH` (usually an echo shim) names the binary the report
/// spawns. Borrows the sandbox: the env is a process-global serialized by
/// `HOME_TEST_LOCK`, which the sandbox holds.
#[cfg(unix)]
pub(crate) fn herdr_pane_env<'a>(
    home: &'a HomeSandbox,
    pane: Option<&str>,
    bin: Option<&Path>,
) -> EnvPin<'a> {
    EnvPin::new(
        home,
        &[
            ("HERDR_PANE_ID", pane.map(std::ffi::OsStr::new)),
            ("HERDR_BIN_PATH", bin.map(Path::as_os_str)),
        ],
    )
}

/// Unset every `SHUNT_*` variable the gateway's client-token and bind reads
/// take from this process's env: shunt's default tokens variable, the bind
/// override and every env-layer `[server.auth]` key this process holds, in
/// whatever case it was exported, so a shell exporting one changes no result. Borrows the sandbox:
/// the env is a process-global serialized by `HOME_TEST_LOCK`, which the
/// sandbox holds.
pub(crate) fn no_shunt_env(home: &HomeSandbox) -> EnvPin<'_> {
    let auth_keys: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            crate::gateway::is_auth_env_key(name)
                || name.eq_ignore_ascii_case(crate::gateway::BIND_ENV)
        })
        .collect();
    let pins: Vec<(&str, Option<&std::ffi::OsStr>)> = std::iter::once("SHUNT_CLIENT_TOKENS")
        .chain(auth_keys.iter().map(String::as_str))
        .map(|key| (key, None))
        .collect();
    EnvPin::new(home, &pins)
}

/// Shim that appends its full argv to `report.log` beside itself and exits 0.
/// `$0` resolves to the shim itself, so the log needs no embedded path; a
/// report test spawns the shim as `HERDR_BIN_PATH` (or on `PATH`) and reads
/// the spawned argv back from the log.
#[cfg(unix)]
pub(crate) fn echo_shim(dir: &Path, name: &str) -> PathBuf {
    write_shim(dir, name, r#"echo "$@" >> "$(dirname "$0")/report.log""#)
}

/// Same log line, then exit 1: the caller must swallow the failing status.
#[cfg(unix)]
pub(crate) fn exit1_shim(dir: &Path, name: &str) -> PathBuf {
    write_shim(
        dir,
        name,
        "echo \"$@\" >> \"$(dirname \"$0\")/report.log\"\nexit 1",
    )
}

/// herdr's refusal of a resume report it cannot attach yet (no agent detected
/// in the pane), as its CLI prints it: the whole response on stderr, exit 1.
#[cfg(unix)]
const RESUME_NOT_ACCEPTED: &str = r#"echo '{"error":{"code":"resume_not_accepted","message":"resume_argv requires the reporter to hold the pane; report its state with pane.report_agent first"},"id":"cli:request"}' >&2"#;

/// Logs its argv, refuses the first call the way herdr does before it has
/// detected the pane's agent, and accepts every call after it.
#[cfg(unix)]
pub(crate) fn refuse_once_shim(dir: &Path, name: &str) -> PathBuf {
    write_shim(
        dir,
        name,
        &format!(
            "echo \"$@\" >> \"$(dirname \"$0\")/report.log\"\n\
             if [ ! -e \"$(dirname \"$0\")/refused\" ]; then\n\
             : > \"$(dirname \"$0\")/refused\"\n{RESUME_NOT_ACCEPTED}\nexit 1\nfi"
        ),
    )
}

/// Logs its argv and answers every call with herdr's error envelope for
/// `code` on stderr, exit 1.
#[cfg(unix)]
pub(crate) fn herdr_error_shim(dir: &Path, name: &str, code: &str) -> PathBuf {
    write_shim(
        dir,
        name,
        &format!(
            "echo \"$@\" >> \"$(dirname \"$0\")/report.log\"\n\
             echo '{{\"error\":{{\"code\":\"{code}\",\"message\":\"refused\"}},\"id\":\"cli:request\"}}' >&2\n\
             exit 1"
        ),
    )
}

/// Logs its argv and refuses every call the way herdr does before it has
/// detected the pane's agent.
#[cfg(unix)]
pub(crate) fn refuse_always_shim(dir: &Path, name: &str) -> PathBuf {
    write_shim(
        dir,
        name,
        &format!("echo \"$@\" >> \"$(dirname \"$0\")/report.log\"\n{RESUME_NOT_ACCEPTED}\nexit 1"),
    )
}

/// Logs its argv, then sleeps past a bounded caller's kill deadline. `exec` so
/// the kill takes the whole process.
#[cfg(unix)]
pub(crate) fn hang_shim(dir: &Path, name: &str) -> PathBuf {
    write_shim(
        dir,
        name,
        "echo \"$@\" >> \"$(dirname \"$0\")/report.log\"; exec sleep 30",
    )
}

/// Every line the shims in `dir` recorded so far (empty when none).
#[cfg(unix)]
pub(crate) fn report_lines(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("report.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Poll `report_lines` until at least `want` lines exist or `timeout` elapses.
#[cfg(unix)]
pub(crate) fn wait_for_lines(dir: &Path, want: usize, timeout: std::time::Duration) -> Vec<String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let lines = report_lines(dir);
        if lines.len() >= want {
            return lines;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "shim log stalled at {} lines (want {want})",
            lines.len()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A Claude Code background job record, in the key set and order a live
/// `claude --bg` wrote on 2.1.303 (`~/.claude/jobs/<id>/state.json`, captured
/// 2026-10-19), naming `config_dir` as the job's `providerEnv.CLAUDE_CONFIG_DIR`.
/// Returns the job dir, which a test removes to pose `claude rm`.
pub(crate) fn write_claude_job(home: &Path, id: &str, config_dir: &Path) -> PathBuf {
    write_claude_job_in(home, id, config_dir, "working", None)
}

/// [`write_claude_job`] with the record's `state` and `firstTerminalAt` set.
/// Shapes captured on 2.1.304 (2026-10-20): `claude stop` writes `"stopped"`
/// with `firstTerminalAt` stamped, and `claude attach` on that stopped job
/// revives it as `"running"` with the stamp kept.
pub(crate) fn write_claude_job_in(
    home: &Path,
    id: &str,
    config_dir: &Path,
    state: &str,
    first_terminal_at: Option<&str>,
) -> PathBuf {
    let dir = home.join(".claude").join("jobs").join(id);
    std::fs::create_dir_all(dir.join("tmp")).expect("mkdir job dir");
    let record = serde_json::json!({
        "state": state,
        "detail": "(idle — send a prompt to start)",
        "tempo": "blocked",
        "needs": "send a prompt to start",
        "output": null,
        "children": null,
        "linkScanOffset": 0,
        "template": "bg",
        "respawnFlags": [],
        "providerEnv": { "CLAUDE_CONFIG_DIR": config_dir.to_string_lossy() },
        "intent": "",
        "sessionId": format!("{id}-0a6e-4b11-883e-fca3a218ae52"),
        "resumeSessionId": format!("{id}-0a6e-4b11-883e-fca3a218ae52"),
        "daemonShort": id,
        "cwd": "/home/dev/proj",
        "createdAt": "2026-10-19T05:25:39.445Z",
        "updatedAt": "2026-10-19T05:25:39.445Z",
        "firstTerminalAt": first_terminal_at,
        "backend": "daemon",
    });
    std::fs::write(
        dir.join("state.json"),
        serde_json::to_vec(&record).expect("encode job"),
    )
    .expect("write job");
    dir
}

/// [`write_claude_job`] with the record's `respawnFlags` set to `flags`. A
/// clauth-launched job carries `["--system-prompt-file", <path>, "--settings",
/// <spawn-settings file>]` there (captured 2026-10-20, 2.1.304); a test passes
/// any JSON value to pose a retyped field.
pub(crate) fn write_claude_job_flags(
    home: &Path,
    id: &str,
    config_dir: &Path,
    flags: serde_json::Value,
) -> PathBuf {
    let dir = write_claude_job(home, id, config_dir);
    let path = dir.join("state.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read job")).expect("parse job");
    record["respawnFlags"] = flags;
    std::fs::write(&path, serde_json::to_vec(&record).expect("encode job")).expect("write job");
    dir
}

/// The `respawnFlags` a `clauth start <p> -- --bg` job carries for `settings`,
/// in the captured order.
pub(crate) fn respawn_flags_naming(settings: &Path) -> serde_json::Value {
    serde_json::json!([
        "--system-prompt-file",
        "/home/dev/.claude/system-prompt/cc-sys.md",
        "--settings",
        settings.to_string_lossy(),
    ])
}

/// The `--seq` value of one recorded report line (the token after the flag).
#[cfg(unix)]
pub(crate) fn seq_of(line: &str) -> u64 {
    let mut tokens = line.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "--seq" {
            return tokens
                .next()
                .expect("seq value")
                .parse()
                .expect("seq is numeric");
        }
    }
    panic!("no --seq in report line: {line}");
}

/// A fetch-lease ticket the watchdog already spent: `lease` is taken (the lock
/// file lives under the sandboxed home, so the caller holds a `HomeSandbox`),
/// then released the way the watchdog releases a holder whose last tick is
/// older than its bound. A later `acquire_ticket` on `lease` takes it again,
/// under a new generation.
pub(crate) fn spent_lease_ticket(
    lease: &crate::daemon::FetchLease,
) -> crate::daemon::LeaseTicket<'_> {
    let bound = std::time::Duration::from_secs(5 * 60);
    let ticket = lease.acquire_ticket().expect("take the fetch lease");
    assert!(ticket.is_current(), "a fresh ticket is current");
    assert!(
        lease.release_if_stale(crate::usage::now_ms() + 2 * bound.as_millis() as u64, bound),
        "the watchdog releases the holder"
    );
    assert!(!ticket.is_current(), "the release spends the ticket");
    ticket
}
