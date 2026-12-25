//! macOS Keychain access for the `Claude Code-credentials` login item.
//!
//! Claude Code on macOS stores its OAuth login in the login Keychain (a generic
//! password: service `Claude Code-credentials`, account = the OS login name), NOT
//! in `~/.claude/.credentials.json`. So clauth's symlink swap is cosmetic on
//! macOS unless the switched account is also written here — Claude Code keeps
//! reading the Keychain.
//!
//! **Every write is a READ-MODIFY-WRITE.** Claude Code keeps ONE item holding
//! ONE JSON object: the login `claudeAiOauth` beside `mcpOAuth` (the
//! per-MCP-server logins, which belong to no Claude account) and four
//! account-scoped keys. `add-generic-password -U`
//! replaces that whole object, so a write serializing the login alone signed the
//! operator out of every MCP server on every switch. Which siblings survive is
//! [`Keep`]'s decision, and it mirrors the two rules the file path already has:
//! a switch imports from another account's store and takes an allowlist
//! (`claude::carry_live_extra_over`), a rotation rewrites this account's own item
//! and keeps everything (`profile::preserve_extra_blocks`).
//!
//! **The read costs ONE access prompt, ever.** macOS gates a read on the ITEM's
//! own ACL and binds the grant to the CALLING binary, so an "Always Allow"
//! against Apple's stable, code-signed `/usr/bin/security` sticks permanently,
//! where a grant against clauth's own `cargo build` binary would die at the next
//! rebuild under its changed ad-hoc signature. That is why this shells out
//! instead of linking `security-framework` (CCSwitcher's approach), and it is now
//! load-bearing for reads as well as writes. Measured at a console 2026-08-12: an
//! item ACL'd to a different binary (`-T /usr/bin/false`, the shape CC's own item
//! has) raised a dialog on the first `find-generic-password` and answered
//! silently on the second. Bound on that: the probe ran against a throwaway item,
//! never `Claude Code-credentials` itself, so persistence against CC's own item
//! follows from the grant being per-item rather than from an observation.
//!
//! **A failed read stops a write unless the item is provably clauth's own.** A
//! locked keychain, an ACL refusal on a headless ssh session
//! (`errSecInteractionNotAllowed`), or a dialog nobody answers inside
//! [`security_deadline`] leaves the bare item unread, and an unread item may
//! hold a login no store saved. A write or sign-out over it lands only when the
//! item's modified time still equals the one clauth recorded after its own last
//! write ([`item_stamp_path`]; `security` prints it with the secret refused, on a
//! locked keychain too, measured on macOS 27.0.1), or under a
//! [`crate::claude::BareItemPlacement::replacing_unread`] permit: a person chose
//! to lose what the item holds, or the writer is the daemon, where a refused
//! switch strands every account on the outgoing one. A read that failed WITH
//! BYTES — an unparseable item, the one failure that carries them — keeps the
//! old rule for every writer but a capture: the bytes are quarantined first,
//! then the write goes on, since nothing is lost. Any other failed read
//! refuses with nothing written. A token rotation
//! ([`keychain_mirror_rotation`]) and the namespaced per-session items keep the
//! degrade instead: the incoming blob is written alone and the event line
//! names the loss.
//! `claude.rs` wires all of it behind `#[cfg(target_os = "macos")]` + [`enabled`].
//!
//! **A successful write is only believed once read back.** `add-generic-password`
//! exiting 0 is the tool's word, not proof the item holds the bytes sent: the
//! `-i` line truncation (#66) exited 0 while the item held cut-off JSON, and
//! nothing surfaced until a later read failed to parse it. So every write reads
//! the item back RAW and byte-compares against the JSON it sent
//! ([`verify_outcome`], the ruling on what that proved in
//! [`write_disposition`]). Byte-equal is the only silent outcome. Different bytes,
//! or an item that reads back ABSENT after a reported success, is a write KNOWN
//! corrupt — the switch fails rather than complete on a lie, the read-back bytes
//! are quarantined first, and the profile store still holds the intended login,
//! so retrying the switch re-runs the write. A read-back that cannot run at all
//! (the hold's subprocess budget already spent, [`security_deadline`] expiry, a
//! read refusal over ssh) leaves the write LANDED BUT UNVERIFIED and the switch
//! COMPLETE, because an unverifiable write must not fail a completed switch.
//!
//! **Unparseable bytes are quarantined, never destroyed.** A read that answers
//! with bytes which are not the JSON object CC expects is usually a TRUNCATED
//! one — the `claudeAiOauth` head survives with its tail cut (#66, #76) — and
//! the overwrite/delete that used to treat such a read as "unreadable" is what
//! turned one corruption into a lost login plus every MCP login in the item.
//! The two sites that act on a failed read — the merge that overwrites the item
//! and the sign-out that deletes it — park the raw bytes under
//! `~/.clauth/keychain-quarantine/` first ([`quarantine_item_bytes`], the
//! `atomic_write_600` posture the parked `mcp-logins.json` already holds) and
//! name the file on the event line, once the write or delete is going on:
//! quarantine preserves the evidence, it does not refuse the switch.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::logline::logline;
use crate::profile::ClaudeCredentials;

macro_rules! census_log {
    ($($arg:tt)*) => {
        crate::logline::to_logfile(format_args!($($arg)*))
    };
}

/// Apple's Keychain CLI. Absolute path so a hostile `PATH` can't shim it.
const SECURITY_BIN: &str = "/usr/bin/security";

/// Wall-clock ceiling for a single `security` invocation before it is killed
/// (TECH-3). A stuck keychain (an unanswered "Always Allow" ACL prompt, a locked
/// keychain, a hung home volume) must NOT pin the state flock forever: the daemon
/// runs the switch, hence this subprocess, inside `with_state_lock` on its
/// single-threaded run loop, so an unbounded child would wedge auto-switch, the
/// exact failure the daemon exists to prevent.
///
/// **10 s is the PER-CALL ceiling: the window one `security` invocation gets
/// before it is killed** — on the read leg, the window an operator has to
/// answer the one-time ACL dialog before the call gives up on them. A mirror
/// is up to five invocations (a read, the attribute read a failed one
/// takes, a write or delete, the attribute read recording a write to the bare
/// item, and the write's read-back verification, [`verify_write`]); the
/// record check beside an attribute read is a file read
/// ([`recorded_as_ours`]). An adoption's precheck
/// ([`refuse_unread_bare_item`]) adds to its relink's mirror, without a
/// permit, its own secret read of the item, which the merge reads again (two
/// secret reads for an adoption over a readable item), plus the attribute
/// read a failed read without bytes takes; under a `replace` answer, the attribute read
/// alone; under the daemon's unconditional permit, nothing. The
/// deadlines above
/// this were sized against two: `lock.rs`'s 25 s state-lock timeout and the daemon's
/// 30 s `WATCHDOG_DEADLINE` sit against a 20 s mirror, and the daemon's
/// comment says to bound this shell-out rather than loosen them. Inside a hold
/// the clamp below still caps the AGGREGATE at that 20 s however many calls
/// share it; the rotation mirror, which `oauth.rs` runs after its lock closure
/// ends, spends the `runtime::KEYCHAIN_MIRROR_BUDGET` its landing arms past the
/// hold, so the landing's calls (the foreign gate's item read,
/// [`item_login_state`], then the mirror's own) share 20 s there too.
///
/// This is the PER-CALL ceiling only. What a waiting peer actually feels is the
/// whole flock hold, and a hold can run more than one mirror
/// (`adopt_first_login`'s relink, then the switch's own), so [`security_deadline`]
/// clamps this to `lock::SUBPROCESS_BUDGET`, the aggregate one hold may spend.
///
/// Measured on a macOS host 2026-08-12: a real `add-generic-password -U` costs
/// 22-29 ms and a `find-generic-password -w` 18-19 ms, so the happy path keeps a
/// ~210x margin against either bound. A deadline only ever binds a stuck keychain,
/// where both legs burn it. What the 10 s costs there is an operator with 10 s
/// rather than 20 s to answer the one-time ACL dialog on the READ leg. The WRITE
/// leg fails the switch, so a keychain that prompts for a password rather than
/// refusing outright has half as long to be answered before that; a locked
/// keychain's `add-generic-password -U` refuses outright, exit 36 with the item
/// unchanged (measured on macOS 27.0.1).
pub(crate) const SECURITY_TIMEOUT: Duration = Duration::from_secs(10);

// `runtime::KEYCHAIN_MIRROR_BUDGET` still equals the READ+WRITE pair — the two
// invocations a mirror was when it was derived. A landing makes more under
// it: the foreign gate's item read (`item_login_state`) before the pair, and the
// attribute read and the read-back verification (`verify_write`) after it. A landing arms the
// budget past its hold, so each later call gets what the earlier ones left. It
// is spelled
// over there because this module is macOS-gated while that deadline is one
// number on every host; the check is a compile error rather than a test
// because the quantity exists only in this build, so this is the only build
// that can make it.
//
// Still deliberately not `lock::SUBPROCESS_BUDGET`, which it coincides with:
// that bounds one state-flock hold's shell-outs in aggregate, and
// `oauth::land_pair` runs its mirror after the closure ends, under its own
// budget.
const _: () = assert!(
    SECURITY_TIMEOUT.as_millis() * 2 == crate::runtime::KEYCHAIN_MIRROR_BUDGET.as_millis(),
    "runtime::KEYCHAIN_MIRROR_BUDGET must stay two SECURITY_TIMEOUTs wide (the read+write pair; \
     the gate read and the verify call share it)"
);

// The in-flight-delete record's age bound
// (`runtime::namespaced_keychain_ledger::IN_FLIGHT_STALE_AFTER`, defined as
// `lock::SUBPROCESS_BUDGET`) is the guarded delete's worst-case wall
// duration for rows WITHOUT a live child: the salvage read and the delete,
// one `SECURITY_TIMEOUT` each under the one budget both collectors arm. A
// row whose stamped child is alive refuses writes past this bound — the
// deadline that would kill a stuck child is parent-local, and a crashed
// sweeper's orphaned child outlives it. The tie is a compile error here —
// the one platform both numbers exist on — so a retune of either timeout
// without the other cannot ship.
const _: () = assert!(
    SECURITY_TIMEOUT.as_millis() * 2 == crate::lock::SUBPROCESS_BUDGET.as_millis(),
    "the in-flight-delete staleness bound must stay two SECURITY_TIMEOUTs wide \
     (the salvage read + the delete, one shared budget)"
);

/// The deadline for the next `security` invocation: [`SECURITY_TIMEOUT`], clamped
/// to whatever the state-lock hold this call sits inside has left to spend
/// (`lock::clamp_to_hold_budget`), or to the budget a scope armed past its hold
/// (`oauth.rs` mirrors a rotation after its lock closure ends, under the
/// landing's own budget). Under neither it is [`SECURITY_TIMEOUT`] unchanged:
/// a caller under the rotation guard (a carry's item read, the convergence's
/// sign-out) counts it per call in `runtime::ROTATION_LOCK_TIMEOUT`'s holder
/// sums, since a queued start waits on that guard.
fn security_deadline() -> Duration {
    crate::lock::clamp_to_hold_budget(SECURITY_TIMEOUT)
}

/// Run `cmd` with a wall-clock deadline, killing (and reaping) the child if it
/// outlives `timeout`. Returns the collected [`Output`] on a normal exit, or an
/// error on spawn failure / timeout. Extracted so the deadline is unit-testable
/// with a benign hanging command (`sleep`) — no real Keychain is touched.
///
/// `stdin_payload`, when given, is written to the child's stdin which is then
/// closed (EOF) — the transport for `security -i`'s command line, keeping the
/// secret out of argv. Its length is bounded by [`SECURITY_STDIN_LINE_MAX`] by
/// construction (`put_blob_at` routes anything longer through argv instead), so
/// the single write before the poll loop cannot block on the pipe buffer.
///
/// `security` produces only a few bytes of output on the paths this module had
/// measured — but the 512 KiB argv cap admits items whose `find-generic-password
/// -w` print is past the pipe buffer (~64 KiB), so BOTH output pipes are drained
/// concurrently with the poll loop by reader threads started before it: a child
/// blocked on `write(2)` never exits, and read-after-exit would kill it at the
/// deadline instead of returning the item (the merge read as a no-bytes failure,
/// its siblings destroyed with nothing quarantined; the verify read as a +10 s
/// stall into `Unverified`). The join after exit waits for EOF exactly as
/// `wait_with_output` did; on the timeout path the readers are left to see EOF
/// on their own once the killed child is reaped, so a dead child's pipes never
/// hold the loop.
fn run_with_deadline(
    cmd: Command,
    timeout: Duration,
    stdin_payload: Option<&str>,
) -> Result<Output> {
    run_with_deadline_witnessing(cmd, timeout, stdin_payload, |_| Ok(()))
}

/// [`run_with_deadline`] with a hook fired IMMEDIATELY after the spawn,
/// before anything waits on the child: the guarded delete's legs stamp the
/// child's pid into the in-flight record here, so a crashed sweeper's
/// orphaned child — which outlives any deadline the dead parent would have
/// enforced — keeps refusing seeds for as long as it lives. A hook that
/// fails kills the child and fails the call: an unstampable child must not
/// run an unguarded delete.
fn run_with_deadline_witnessing(
    mut cmd: Command,
    timeout: Duration,
    stdin_payload: Option<&str>,
    on_spawn: impl FnOnce(u32) -> Result<()>,
) -> Result<Output> {
    #[cfg(test)]
    assert!(
        !fake::armed(),
        "a `security` call site reached a spawn with the fake Keychain armed"
    );
    // A hold whose budget is spent clamps to zero. Refuse BEFORE the spawn: the
    // payload is written below before `deadline` even exists, so the write path
    // would otherwise hand the credential JSON to a process created only to be
    // killed. Measured on a macOS host 2026-08-12: pre-fix that cost a real
    // spawn at ~1.6 ms, and the refusal now returns in ~15 µs having created
    // nothing, proven by a child whose `touch` side effect never appears.
    //
    // Zero is the ONLY value refused, and the reason is this loop's granularity
    // rather than the cost of a call. The loop `try_wait`s first and consults
    // `deadline` only on `None`, so nothing can expire before the first 25 ms
    // sleep: every non-zero timeout under ~25 ms grants ~25 ms in practice, and a
    // 1 ms deadline was measured letting a real child run to completion at exit 0
    // with no error at all. So a nearly-spent budget still buys one honest
    // attempt at a 13-29 ms `security` call, at the price of overrunning its own
    // remainder by up to one poll interval. That overrun is bounded and paid for:
    // 5 s separates `SUBPROCESS_BUDGET` from the `STATE_LOCK_TIMEOUT` a peer
    // waits out, which absorbs ~200 of them.
    if timeout.is_zero() {
        anyhow::bail!(
            "{SECURITY_BIN} not run: this lock hold's subprocess budget is already spent \
             (an earlier keychain call under the same lock took all of it)"
        );
    }
    let mut child = cmd
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn {SECURITY_BIN}"))?;
    if let Err(e) = on_spawn(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    if let Some(payload) = stdin_payload {
        use std::io::Write;
        // Write the payload, then close the pipe (drop of `stdin`) so the child
        // sees EOF and runs. On any write failure (e.g. EPIPE if it died early)
        // kill/wait the child before returning: a bare `?` would leak it as a
        // zombie, unlike the timeout and normal-exit paths below.
        let write_result: Result<()> = child
            .stdin
            .take()
            .context("child stdin unexpectedly absent")
            .and_then(|mut stdin| {
                stdin
                    .write_all(payload.as_bytes())
                    .with_context(|| format!("failed to write {SECURITY_BIN} stdin"))
            });
        if let Err(e) = write_result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    // Drain both pipes on their own threads, started BEFORE the poll loop: the
    // child must be free to write past the pipe buffer while we wait for it to
    // exit. Taking the handles moves the read ends into the threads, so they —
    // not this fn — close them at EOF.
    let stdout_reader = drain_pipe(
        child
            .stdout
            .take()
            .context("child stdout unexpectedly absent")?,
    );
    let stderr_reader = drain_pipe(
        child
            .stderr
            .take()
            .context("child stderr unexpectedly absent")?,
    );
    let deadline = Instant::now() + timeout;
    loop {
        match child
            .try_wait()
            .with_context(|| format!("failed to poll {SECURITY_BIN}"))?
        {
            Some(status) => {
                let stdout = collect_drained(stdout_reader)?;
                let stderr = collect_drained(stderr_reader)?;
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // The readers are deliberately NOT joined here: they see EOF
                    // once the reaped child's pipe ends close, and joining would
                    // re-introduce an unbounded wait if anything else inherited
                    // the write end. That case instead strands one reader thread
                    // with its buffer — bounded, and it never holds this loop.
                    // The accepted cost; do not "fix" it by re-adding the join.
                    // `{timeout:?}` rather than whole seconds: a clamped budget
                    // hands this sub-second values, which `as_secs()` prints as
                    // a nonsensical `0s`.
                    anyhow::bail!(
                        "{SECURITY_BIN} exceeded its {timeout:?} deadline and was killed \
                         (keychain locked, an ACL prompt left unanswered, or an earlier \
                         call under this lock already spent the hold's budget)"
                    );
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

/// Read `pipe` to EOF on its own thread, so a child producing more than the
/// pipe buffer cannot block on `write(2)` while the poll loop waits for it to
/// exit — see [`run_with_deadline`].
fn drain_pipe(
    mut pipe: impl std::io::Read + Send + 'static,
) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        pipe.read_to_end(&mut buf)?;
        Ok(buf)
    })
}

/// Reap a drain thread's bytes with the same error surface the post-exit
/// `wait_with_output` had ("failed to collect … output"). A panic in the reader
/// is not reachable — `read_to_end` does not panic — but the join is still
/// handled rather than unwrapped.
fn collect_drained(reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| anyhow::anyhow!("output drain thread panicked"))?
        .with_context(|| format!("failed to collect {SECURITY_BIN} output"))
}

/// Keychain generic-password service Claude Code reads/writes for its login.
/// The literal lives in `claude.rs` beside the pure rules that derive the
/// per-config-dir twins from it, so one spelling serves both sides.
const SERVICE: &str = crate::claude::CLAUDE_KEYCHAIN_SERVICE;

/// Longest `security -i` command line this writer will send, trailing `\n`
/// included. Measured on a macOS 26.5.2 host 2026-09-01 against a throwaway
/// service: the tool reads one command per line into a 4096-byte buffer of
/// command TEXT. A 4097-byte line including the `\n` round-trips intact 6/6; a
/// 4098-byte line truncates at 4096, the write exits 1, and the tail re-parses
/// as `security: unknown command`. So `line_len <= 4096` including the `\n`
/// (text <= 4095) holds 1-2 bytes of headroom under the break — and the branch
/// must key on the exact line length, because the over-ceiling failure is
/// DESTRUCTIVE: the truncated head still executes, leaving the item holding
/// cut-off JSON.
///
/// This mattered nowhere until the mirror started preserving Claude Code's
/// sibling keys: a login-only blob is 1-2 KB and never came close, while a blob
/// carrying `mcpOAuth` for a dozen-plus OAuth MCP servers clears it easily.
const SECURITY_STDIN_LINE_MAX: usize = 4096;

/// Largest value this writer will put on `security`'s argv. Measured on a
/// macOS 26.5.2 host 2026-09-01: there is NO `security`-internal ceiling — the
/// break is the exec limit itself, `E2BIG` (`Argument list too long`) at
/// 1,048,000 bytes of argv with `kern.argmax` = 1,048,576 — and that break
/// FAILS SAFE: exec never happens, so the item is left untouched. Values
/// round-trip intact through 1,047,900 bytes, so this cap holds a ~2x margin
/// under the one measured break; the margin, not the measurement, is what
/// other macOS versions get. A blob past it is refused rather than sent — not
/// the only non-destructive disposition (E2BIG past the break fails safe too),
/// but the only one that names the size and the remediation instead of
/// surfacing as a bare spawn failure. The value is defined in `runtime` beside
/// the record cap because the credentials reads share the same bound.
const SECURITY_ARGV_VALUE_MAX: usize = crate::runtime::CREDENTIALS_READ_CAP as usize;

/// How [`put_blob_at`] hands one write to `security`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PutTransport {
    /// `security -i`, command line over stdin. Keeps the token out of this
    /// process's argv, hence out of Endpoint Security exec logging (PR #21).
    Stdin,
    /// `security add-generic-password …` with the value as a real argv word.
    /// Taken exactly when the `-i` command line would exceed
    /// [`SECURITY_STDIN_LINE_MAX`], where `security` truncates instead of
    /// failing — the EDR-log property is traded for an intact item. argv is
    /// still same-UID-or-root only, the tradeoff PR #21 called already
    /// accepted. Correctness wins: the alternative is a truncated item.
    Argv,
}

/// Pick the transport for a `-i` command line of `line_len` bytes carrying a
/// `value_len`-byte password. PURE, so the decision and both ceilings are pinned
/// without a Keychain.
fn put_transport(line_len: usize, value_len: usize) -> Result<PutTransport> {
    if line_len <= SECURITY_STDIN_LINE_MAX {
        return Ok(PutTransport::Stdin);
    }
    if value_len <= SECURITY_ARGV_VALUE_MAX {
        return Ok(PutTransport::Argv);
    }
    anyhow::bail!(
        "refusing to write a {value_len}-byte Keychain item: it is over the \
         {SECURITY_ARGV_VALUE_MAX}-byte cap this writer keeps below the exec limit (the stdin \
         transport would truncate it instead of failing). The item's size is dominated by the \
         `mcpOAuth` entries carried beside the login; disable MCP servers or plugins that carry \
         OAuth entries until the item shrinks below the cap"
    )
}

/// `security(1)` exit status for `errSecItemNotFound` (-25300). Returned when no
/// matching item exists; treated as "absent" (`None`) on read and a no-op on delete.
const EXIT_ITEM_NOT_FOUND: i32 = 44;

/// Whether the live-credential paths in `claude.rs` route through the Keychain.
/// `true` in the shipped binary; under `cfg(test)` only while
/// `fake::FakeKeychain` is armed on the calling thread, so the test suite
/// otherwise keeps the file/symlink model, and it NEVER touches the operator's
/// real `Claude Code-credentials` item. The CLI plumbing itself is covered by the KC-1
/// tests, which drive `read_blob_at` / `merge_and_put_at` / `put_blob_at` /
/// `delete_at` on a throwaway service directly; the merge RULES they carry are
/// pinned platform-independently where they live (`claude.rs`, `profile.rs`).
#[cfg(not(test))]
pub(crate) fn enabled() -> bool {
    true
}

#[cfg(test)]
pub(crate) fn enabled() -> bool {
    fake::armed()
}

/// The in-memory Keychain behind `cfg(test)`'s [`enabled`], for a test that
/// drives a real entry point down the macOS path. Thread-local, so it arms the
/// test's own thread and no other. The read, write, delete and dump call sites
/// consult it first; a `security` call past them trips
/// [`run_with_deadline_witnessing`]'s panic while the fake is armed.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, HashMap};
    use std::os::unix::process::ExitStatusExt as _;
    use std::path::Path;
    use std::process::{ExitStatus, Output};
    use std::time::Duration;

    type Items = HashMap<String, String>;

    /// `security`'s exit code for an item a locked keychain keeps from it.
    const LOCKED: i32 = 36;

    thread_local! {
        static ITEMS: RefCell<Option<Items>> = const { RefCell::new(None) };
        static READ_FAILURE: Cell<Option<i32>> = const { Cell::new(None) };
        static SESSION_READ_FAILURES: RefCell<BTreeMap<String, i32>> =
            const { RefCell::new(BTreeMap::new()) };
        static FAILING_READS: Cell<usize> = const { Cell::new(0) };
        static READS: Cell<usize> = const { Cell::new(0) };
        static WRITES: Cell<u32> = const { Cell::new(0) };
        static ATTRIBUTES_FAIL: Cell<bool> = const { Cell::new(false) };
        static ATTRIBUTE_READS: Cell<usize> = const { Cell::new(0) };
        static STALL: Cell<Option<Duration>> = const { Cell::new(None) };
        static STALLED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    /// Armed while alive. Restores what it displaced on drop, a panic unwind
    /// included.
    pub(crate) struct FakeKeychain {
        prior: Option<Items>,
        prior_read_failure: Option<i32>,
        prior_session_read_failures: BTreeMap<String, i32>,
        prior_failing_reads: usize,
        prior_reads: usize,
        prior_writes: u32,
        prior_attributes_fail: bool,
        prior_attribute_reads: usize,
        prior_stall: Option<Duration>,
        prior_stalled: Duration,
    }

    impl FakeKeychain {
        /// Arm with the bare item holding `item`, or absent.
        pub(crate) fn arm(item: Option<&serde_json::Value>) -> Self {
            let items = item
                .map(|item| (super::SERVICE.to_string(), printed(&item.to_string())))
                .into_iter()
                .collect();
            Self {
                prior: ITEMS.replace(Some(items)),
                prior_read_failure: READ_FAILURE.replace(None),
                prior_session_read_failures: SESSION_READ_FAILURES.take(),
                prior_failing_reads: FAILING_READS.replace(0),
                prior_reads: READS.replace(0),
                prior_writes: WRITES.replace(0),
                prior_attributes_fail: ATTRIBUTES_FAIL.replace(false),
                prior_attribute_reads: ATTRIBUTE_READS.replace(0),
                prior_stall: STALL.replace(None),
                prior_stalled: STALLED.replace(Duration::ZERO),
            }
        }

        /// Make every subsequent fake read and delete hang for `per_call`,
        /// clamped to the deadline the real call would be killed at, so a test
        /// can pose a stuck keychain without one; those are the legs a sweep
        /// bounds.
        pub(crate) fn stall_calls(&self, per_call: Duration) {
            STALL.set(Some(per_call));
        }

        /// The wall time the stalled fake calls actually spent, summed.
        pub(crate) fn stalled(&self) -> Duration {
            STALLED.get()
        }

        /// From here on every read of an item that is there fails as a locked
        /// keychain's does: exit 36, nothing on stderr. An absent item still
        /// answers that it is absent. Writes still land.
        pub(crate) fn lock_reads(&self) {
            self.fail_reads(LOCKED);
        }

        /// From here on every read fails with exit `code`, nothing on stderr,
        /// but for an absent item's under [`LOCKED`] ([`Self::lock_reads`]).
        /// Writes still land.
        pub(crate) fn fail_reads(&self, code: i32) {
            READ_FAILURE.set(Some(code));
        }

        /// [`Self::fail_reads`] for the item of the session at `config_dir`
        /// alone, as an item's own access list refuses it.
        pub(crate) fn fail_session_reads(&self, config_dir: &Path, code: i32) {
            let service =
                super::keychain_service_for_config_dir(config_dir).expect("a session's service");
            SESSION_READ_FAILURES.with_borrow_mut(|failures| failures.insert(service, code));
        }

        /// Reads answer again after [`Self::fail_session_reads`].
        pub(crate) fn answer_session_reads(&self) {
            SESSION_READ_FAILURES.take();
        }

        /// The next `count` reads fail with exit 1, nothing on stderr, and every
        /// read after them answers: a transient failure. Writes still land.
        pub(crate) fn fail_next_reads(&self, count: usize) {
            FAILING_READS.set(count);
        }

        /// From here on an attribute read fails too: `security` itself cannot
        /// run, so no modified time answers.
        pub(crate) fn fail_attribute_reads(&self) {
            ATTRIBUTES_FAIL.set(true);
        }

        /// Another program writes the bare item: its modified time moves, and
        /// clauth records nothing.
        pub(crate) fn foreign_write(&self, item: &serde_json::Value) {
            assert!(
                write(super::SERVICE, &item.to_string()),
                "the fake is armed"
            );
        }

        /// The bare item's bytes, as `security -w` would print them.
        pub(crate) fn bare_item(&self) -> Option<String> {
            ITEMS.with_borrow(|items| items.as_ref()?.get(super::SERVICE).cloned())
        }

        /// A session's Claude Code saves `item` as its per-session item at
        /// `service`.
        pub(crate) fn save_session_item(&self, service: &str, item: &serde_json::Value) {
            assert!(write(service, &item.to_string()), "the fake is armed");
        }

        /// The per-session item at `service`, as `security -w` would print it.
        pub(crate) fn session_item(&self, service: &str) -> Option<String> {
            ITEMS.with_borrow(|items| items.as_ref()?.get(service).cloned())
        }

        /// Every read answers again.
        pub(crate) fn unlock_reads(&self) {
            READ_FAILURE.set(None);
        }

        /// How many reads this fake has answered, failed ones included.
        pub(crate) fn reads(&self) -> usize {
            READS.get()
        }

        /// How many attribute (modified-time) reads this fake has answered,
        /// failed ones included.
        pub(crate) fn attribute_reads(&self) -> usize {
            ATTRIBUTE_READS.get()
        }
    }

    impl Drop for FakeKeychain {
        fn drop(&mut self) {
            ITEMS.set(self.prior.take());
            READ_FAILURE.set(self.prior_read_failure);
            SESSION_READ_FAILURES.set(std::mem::take(&mut self.prior_session_read_failures));
            FAILING_READS.set(self.prior_failing_reads);
            READS.set(self.prior_reads);
            WRITES.set(self.prior_writes);
            ATTRIBUTES_FAIL.set(self.prior_attributes_fail);
            ATTRIBUTE_READS.set(self.prior_attribute_reads);
            STALL.set(self.prior_stall);
            STALLED.set(self.prior_stalled);
        }
    }

    /// `json` as `security -w` prints it.
    fn printed(json: &str) -> String {
        format!("{json}\n")
    }

    pub(super) fn armed() -> bool {
        ITEMS.with_borrow(Option::is_some)
    }

    /// The read's answer at `service` when armed: an inner `None` is an absent
    /// item. A stalled call fails where the real runner would time it out.
    pub(super) fn read(service: &str) -> Option<anyhow::Result<Option<String>>> {
        let item = ITEMS.with_borrow(|items| Some(items.as_ref()?.get(service).cloned()))?;
        READS.set(READS.get() + 1);
        if let Err(e) = stand_in_stall() {
            return Some(Err(e));
        }
        let transient = || {
            let left = FAILING_READS.get();
            (left > 0).then(|| {
                FAILING_READS.set(left - 1);
                1
            })
        };
        let refusal = READ_FAILURE
            .get()
            .or_else(|| SESSION_READ_FAILURES.with_borrow(|codes| codes.get(service).copied()))
            .filter(|&code| code != LOCKED || item.is_some());
        if let Some(code) = refusal.or_else(transient) {
            let failed = Output {
                status: ExitStatus::from_raw(code << 8),
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            return Some(Err(super::security_error(super::SecurityOp::Read, &failed)));
        }
        Some(Ok(item))
    }

    /// The service lines `security dump-keychain` would print when armed.
    pub(super) fn dump() -> Option<String> {
        ITEMS.with_borrow(|items| {
            let lines = items
                .as_ref()?
                .keys()
                .map(|service| format!("    0x00000007 <blob>=\"{service}\"\n"));
            Some(lines.collect())
        })
    }

    /// The modified time `security` would print for the item at `service`
    /// when armed, in its own format: every write moves it, a read never does,
    /// and a failed secret read does not stop it. An inner `None` is an absent
    /// item.
    pub(super) fn modified_time(service: &str) -> Option<anyhow::Result<Option<String>>> {
        let present = ITEMS.with_borrow(|items| Some(items.as_ref()?.contains_key(service)))?;
        ATTRIBUTE_READS.set(ATTRIBUTE_READS.get() + 1);
        if ATTRIBUTES_FAIL.get() {
            return Some(Err(anyhow::anyhow!("security could not run")));
        }
        Some(Ok(present.then(|| {
            format!("{}Z", 20_261_106_000_000_u64 + u64::from(WRITES.get()))
        })))
    }

    /// Store `json` as the item at `service`; `false` when disarmed.
    pub(super) fn write(service: &str, json: &str) -> bool {
        ITEMS.with_borrow_mut(|items| {
            items.as_mut().is_some_and(|items| {
                items.insert(service.to_string(), printed(json));
                WRITES.set(WRITES.get() + 1);
                true
            })
        })
    }

    /// Drop the item at `service`; `None` when disarmed. A stalled call that
    /// the window cannot see through fails as the real runner's timeout does,
    /// leaving the item in place.
    pub(super) fn delete(service: &str) -> Option<anyhow::Result<()>> {
        ITEMS.with_borrow_mut(|items| {
            let items = items.as_mut()?;
            Some(stand_in_stall().map(|()| {
                items.remove(service);
            }))
        })
    }

    /// Stand in for a `security` call that hangs until its deadline kills it:
    /// sleep the armed per-call stall, clamped to what the window the call
    /// sits under allows, and fail where the real runner does — a spent window
    /// refuses before any child exists, and a stall past the window times out.
    /// The time slept is recorded ([`FakeKeychain::stalled`]), so a test can
    /// bound a whole walk's Keychain spend.
    fn stand_in_stall() -> anyhow::Result<()> {
        let Some(per_call) = STALL.get() else {
            return Ok(());
        };
        let window = super::security_deadline();
        if window.is_zero() {
            anyhow::bail!(
                "{} not run: this lock hold's subprocess budget is already spent",
                super::SECURITY_BIN
            );
        }
        let slept = per_call.min(window);
        std::thread::sleep(slept);
        STALLED.set(STALLED.get() + slept);
        if per_call > window {
            anyhow::bail!("{} timed out after {window:?}", super::SECURITY_BIN);
        }
        Ok(())
    }
}

/// The `mdat` value of the attributes `security find-generic-password` prints
/// without `-w`: `YYYYMMDDHHMMSSZ`, one-second resolution. The line reads
/// `"mdat"<timedate>=0x<hex>  "<value>\000"`, the real print ending the value
/// with a literal NUL byte (the hex's `00`), which the parse strips.
fn parse_mdat(attributes: &str) -> Option<&str> {
    let line = attributes
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("\"mdat\"<timedate>="))?;
    let (_, printed) = line.split_once('"')?;
    printed
        .split(['\\', '"'])
        .next()
        .filter(|v| !v.is_empty())
        .map(|v| v.strip_suffix('\0').unwrap_or(v))
}

/// Where clauth records the bare item's modified time after its own last write.
fn item_stamp_path() -> Result<PathBuf> {
    Ok(crate::profile::clauth_dir()?.join("keychain-item-stamp"))
}

/// The item's modified time, read with its secret left alone, so a read the
/// keychain refuses still answers. `Ok(None)` when no item exists (exit 44).
fn item_modified_at(service: &str, account: &str) -> Result<Option<String>> {
    #[cfg(test)]
    if let Some(modified) = fake::modified_time(service) {
        return modified;
    }
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.args(["find-generic-password", "-s", service, "-a", account]);
    let output = run_with_deadline(cmd, security_deadline(), None)
        .with_context(|| format!("failed to run {SECURITY_BIN} find-generic-password"))?;
    if output.status.code() == Some(EXIT_ITEM_NOT_FOUND) {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(security_error(SecurityOp::Read, &output));
    }
    parse_mdat(&String::from_utf8_lossy(&output.stdout))
        .map(|mdat| Some(mdat.to_string()))
        .with_context(|| format!("{SECURITY_BIN} printed no modified time for the item"))
}

/// Whether the unread item at `(service, account)` is provably what clauth's
/// last write left, or gone: its modified time equals the record. An unread
/// attribute, or no record, proves nothing.
fn unread_item_unchanged(service: &str, account: &str) -> bool {
    match item_modified_at(service, account) {
        Ok(None) => true,
        Ok(Some(modified)) => recorded_as_ours(&modified),
        Err(_) => false,
    }
}

/// Whether the record of clauth's last bare-item write names `modified`:
/// a file read alone, for a check that already read the attribute.
fn recorded_as_ours(modified: &str) -> bool {
    item_stamp_path()
        .and_then(|path| Ok(std::fs::read_to_string(path)?))
        .is_ok_and(|recorded| recorded == modified)
}

/// Whether a write may go on over the item at `(service, account)`, whose read
/// failed: a namespaced item keeps the degrade, and the bare one needs a
/// [`crate::claude::BareItemPlacement`] permit — the daemon's unconditional
/// one, or a person's answer bound to the item's modified time, which lets the
/// write go while the item's modified time still equals it or the record
/// proves the item clauth's own — or [`unread_item_unchanged`]. An absent item
/// stays a write, an unreadable attribute stays a refusal. Exit 44 at the
/// write (no item left to lose) stays a write.
fn unread_item_may_go(service: &str, account: &str) -> bool {
    if service != SERVICE {
        return true;
    }
    match crate::claude::bare_item_replace_permit() {
        crate::claude::UnreadPermit::Unconditional => true,
        crate::claude::UnreadPermit::Answer(as_of) => match item_modified_at(service, account) {
            Ok(None) => true,
            Ok(Some(current)) => {
                as_of.is_some_and(|bound| bound == current) || recorded_as_ours(&current)
            }
            Err(_) => false,
        },
        crate::claude::UnreadPermit::Unanswered => unread_item_unchanged(service, account),
    }
}

/// Whether a failed read brought the item's raw bytes: an unparseable read,
/// the one failure that has bytes to preserve.
pub(crate) fn read_failed_with_bytes(e: &anyhow::Error) -> bool {
    carried_raw(e).is_some()
}

/// The bare item's modified time, for a question about to be raised: `None`
/// when the attribute read gives nothing, so a `replace` answer binds to
/// nothing and the record alone decides
/// ([`crate::claude::UnreadPermit::Answer`]).
pub(crate) fn unread_bare_item_modified_at() -> Option<String> {
    account()
        .ok()
        .and_then(|account| item_modified_at(SERVICE, &account).ok().flatten())
}

/// [`unread_item_unchanged`] over the bare item, for a settle whose read failed.
pub(crate) fn unread_bare_item_unchanged() -> bool {
    account().is_ok_and(|account| unread_item_unchanged(SERVICE, &account))
}

/// The adoption's precheck under the state flock: refuse while the bare item
/// cannot be read and [`unread_item_may_go`] says no, so a refusal lands with
/// nothing moved. Under a permit it makes no secret read: the daemon's
/// unconditional one lets the write go, and a person's `replace` answer goes
/// while the attribute read finds no item, or the item's modified time still
/// equals the one its question read, or the record proves the item clauth's
/// own; the write's own install then reads the item. Without a permit it
/// reads the item for this refusal alone, and the install reads it again at
/// its merge: a read that answers (an item, or that there is none) goes on
/// for the install to judge, a failed read with bytes goes on through the
/// install's quarantine, and any other failed read goes on only while the
/// attribute read finds no item or the record proves the item clauth's own.
/// An attribute read that fails refuses on every arm that takes one.
pub(crate) fn refuse_unread_bare_item() -> Result<()> {
    let account = account()?;
    let refusal =
        || crate::claude::BareItemUnplaced::Unread.refusal(crate::claude::bare_item_writer());
    if !matches!(
        crate::claude::bare_item_replace_permit(),
        crate::claude::UnreadPermit::Unanswered
    ) {
        return if unread_item_may_go(SERVICE, &account) {
            Ok(())
        } else {
            Err(refusal())
        };
    }
    let read = read_blob_at(SERVICE, &account);
    // A read that failed WITH BYTES keeps the old rule: the write goes on, and
    // the install quarantines the bytes before it overwrites them.
    if let Err(e) = &read
        && !read_failed_with_bytes(e)
        && !unread_item_may_go(SERVICE, &account)
    {
        return Err(refusal());
    }
    Ok(())
}

/// The Keychain `account` Claude Code stores its credential blob under: the OS
/// login name. Every `*-generic-password` call site in CC passes this same
/// `$USER`-derived value (its own fallback for an unusable `$USER` is the literal
/// `claude-code-user`, which clauth does not reproduce), so pinning the account
/// keeps clauth writing where CC reads.
///
/// A previous note here claimed a *separate* item at `account = "unknown"` held
/// `mcpOAuth`. That is wrong and was load-bearing for the wrong conclusion: CC
/// keeps ONE item holding one JSON blob, and `mcpOAuth` is a sibling key of
/// `claudeAiOauth` inside it (traced on 2.1.210 and
/// 2.1.227), which is what makes the read-modify-write below necessary.
fn account() -> Result<String> {
    #[cfg(test)]
    if fake::armed() {
        return Ok("fake-keychain-account".to_string());
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .context("cannot determine macOS login name ($USER/$LOGNAME unset) for Keychain access")
}

/// What a write may keep from the item it replaces. The incoming blob always
/// wins on the keys it carries; this decides what of the OLD one survives beside
/// it, by the file path's own rules.
#[derive(Clone, Copy)]
enum Keep<'a> {
    /// The incoming login belongs to THIS account, rotated by clauth
    /// (`oauth.rs`'s mirror, which fires only for the active profile and only
    /// once the live login is known not to be foreign). Nothing in the item is
    /// another account's, so every block survives.
    Everything,
    /// The incoming login may belong to another account (a switch, a relink).
    /// Only the account-independent keys cross; the outgoing account's org id,
    /// device token and gateway blocks do not, for the reason
    /// `strip_home_oauth_account` deletes the cached identity in
    /// `~/.claude.json` on every switch: a present-but-wrong one never
    /// self-corrects.
    CarriedOnly,
    /// [`Self::CarriedOnly`], but [`Self::Everything`] over an item still
    /// holding the login this re-login replaced, where the keys beside it stay
    /// the account's.
    AfterLogin(&'a crate::claude::ReplacedLogin),
}

/// Read the item's password at `(service, account)` RAW — exactly the bytes
/// `security find-generic-password -w` prints, trailing newline included —
/// without parsing them. `Ok(None)` when the item is absent (exit 44); any
/// other failure is an error. Two consumers need the bytes rather than a
/// parsed object: the write's read-back verification byte-compares against what
/// was sent, and the quarantine path preserves what a parse rejected.
fn read_raw_at(service: &str, account: &str) -> Result<Option<String>> {
    read_raw_at_witnessing(service, account, |_| Ok(()))
}

/// [`read_raw_at`] with the spawn hook — the guarded delete's read leg
/// stamps its child's pid into the in-flight record the moment the child
/// exists.
fn read_raw_at_witnessing(
    service: &str,
    account: &str,
    on_spawn: impl FnOnce(u32) -> Result<()>,
) -> Result<Option<String>> {
    #[cfg(test)]
    if let Some(read) = fake::read(service) {
        return read;
    }
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.args(["find-generic-password", "-s", service, "-a", account, "-w"]);
    let output = run_with_deadline_witnessing(cmd, security_deadline(), None, on_spawn)
        .with_context(|| format!("failed to run {SECURITY_BIN} find-generic-password"))?;
    if output.status.success() {
        let raw = String::from_utf8(output.stdout).context("Keychain password is not UTF-8")?;
        Ok(Some(raw))
    } else if output.status.code() == Some(EXIT_ITEM_NOT_FOUND) {
        Ok(None)
    } else {
        Err(security_error(SecurityOp::Read, &output))
    }
}

/// Read the JSON blob stored at `(service, account)` via
/// `security find-generic-password -w`. `Ok(None)` when the item is absent
/// (exit 44); any other failure is an error. Returns the RAW object rather than
/// a typed [`ClaudeCredentials`], which models the login alone and would drop
/// the very siblings the read exists to preserve.
///
/// A read that returns bytes which are not JSON fails with [`UnparseableItem`]
/// carrying them, so the caller can quarantine before overwriting or deleting
/// the item; every other failure (a locked keychain, a timeout, a spent budget)
/// saw no bytes and carries none.
fn read_blob_at(service: &str, account: &str) -> Result<Option<Value>> {
    let Some(raw) = read_raw_at(service, account)? else {
        return Ok(None);
    };
    match serde_json::from_str(raw.trim_end()) {
        Ok(blob) => Ok(Some(blob)),
        Err(parse_error) => Err(anyhow::Error::new(UnparseableItem { raw, parse_error })),
    }
}

/// A Keychain read that answered with bytes this module cannot parse as the
/// JSON object Claude Code expects. The bytes ride the error — never its
/// `Display`, which reaches event lines — because they are usually a TRUNCATED
/// version of the real item (the `claudeAiOauth` head survives with its tail
/// cut, #66/#76), and the two sites that act on a failed read used to destroy
/// them by overwriting or deleting the item unseen.
struct UnparseableItem {
    /// The item's password exactly as `security -w` printed it, trailing
    /// newline included.
    raw: String,
    parse_error: serde_json::Error,
}

// Hand-written like `ConsoleCredential`'s: a derived
// `Debug` would print `raw` — live credential bytes — and a stray `{:?}` on
// this error would put a session on a log line. The length is all a debug
// reader needs.
impl std::fmt::Debug for UnparseableItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnparseableItem")
            .field("raw_len", &self.raw.len())
            .field(
                "parse_position",
                &crate::format::json_parse_position(&self.parse_error),
            )
            .finish()
    }
}

impl std::fmt::Display for UnparseableItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The bytes stay off the Display: this text reaches event lines, and
        // the point of carrying them on the struct is to keep them out of
        // exactly those lines until the quarantine file takes them. The
        // position renders through the shared fragment, never serde's text.
        write!(
            f,
            "{}",
            crate::format::parse_refusal(
                "Keychain item is not valid JSON",
                crate::format::json_parse_position(&self.parse_error)
            )
        )
    }
}

impl std::error::Error for UnparseableItem {}

/// The raw item bytes a failed read carried, when it carried any. Only an
/// unparseable read has bytes to preserve — the item answered, just not with
/// JSON this module can merge; every other read failure (a locked keychain, a
/// timeout, a budget clamped to zero) saw nothing and returns `None`, behaving
/// exactly as it did before quarantine existed. PURE so the split — which
/// failures quarantine, which do not — is pinned without a Keychain.
fn carried_raw(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<UnparseableItem>().map(|u| u.raw.as_str())
}

/// Where salvaged Keychain bytes land: `~/.clauth/keychain-quarantine/`, a
/// sibling of `profiles/` in the owner-only tree (the parked
/// `mcp-logins.json`'s placement is the precedent).
const QUARANTINE_DIR: &str = "keychain-quarantine";

/// The per-event file salvaged bytes from `service` land in, under `base`'s
/// quarantine directory: a UTC timestamp names the event, the pid keeps two
/// processes that salvage the same item in the same second apart (the daemon
/// and a TUI each mirror on their own ticks), and the service name identifies
/// WHICH item the file holds — the bare item and a namespaced per-config-dir
/// one can both exist. Per-event, not per-salvage-unique: two salvages by the
/// SAME process in the same second on the same service land on one path and
/// the second rename silently replaces the first — reachable when one write's
/// read leg salvages unparseable bytes and its verify leg then quarantines a
/// corrupt read-back inside that second, and accepted because the surviving
/// file then holds the later bytes of the same incident and the event line
/// names the same path either way. PURE (the `put_transport` pattern) so the
/// derivation is pinned without a Keychain.
fn quarantine_path(base: &Path, service: &str, epoch_secs: i64, pid: u32) -> PathBuf {
    // Compact UTC rather than `epoch_secs_to_iso`'s shape: a filename on macOS
    // must not carry `:` (Finder renders it as a path separator), and an
    // out-of-range epoch degrades to the raw seconds — still unique per event,
    // still sortable, just not pretty.
    let stamp = chrono::DateTime::from_timestamp(epoch_secs, 0).map_or_else(
        || epoch_secs.to_string(),
        |dt| dt.format("%Y%m%dT%H%M%SZ").to_string(),
    );
    // `/` and NUL are the bytes a path separator could hide in; spaces and
    // dashes (all the real service names carry) stay legible.
    let service = service.replace(['/', '\0'], "_");
    base.join(QUARANTINE_DIR)
        .join(format!("{stamp}-{pid}-{service}.json"))
}

/// Write `raw` — bytes salvaged from the item at `service`, which this module
/// is about to overwrite or delete — to its quarantine file, and return the
/// path. `atomic_write_600` owns the posture (0700 dir on create, 0600 file
/// before the rename — the 0600/0700 tree invariant): the bytes are
/// exactly as sensitive as a `credentials.json`, so they inherit its placement
/// rather than landing outside the tree.
fn quarantine_item_bytes(service: &str, raw: &str) -> Result<PathBuf> {
    let path = quarantine_path(
        &crate::profile::clauth_dir()?,
        service,
        crate::usage::now_epoch_secs(),
        std::process::id(),
    );
    crate::profile::atomic_write_600(&path, raw).with_context(|| {
        format!(
            "failed to quarantine the Keychain item's bytes at {}",
            path.display()
        )
    })?;
    Ok(path)
}

/// How an event line names where salvaged bytes went: the file plus the
/// recovery hint when the quarantine landed, the loss plus the re-auth hint
/// when the write itself failed. Shared by the two sites that act on a failed
/// read, so their wording cannot drift apart. PURE so the operator-facing text
/// is pinned without staging an incident.
fn quarantine_tail(quarantined: &Result<PathBuf>) -> String {
    match quarantined {
        Ok(path) => format!(
            "raw bytes are preserved at {}: the `claudeAiOauth` login head usually survives this \
             corruption, so re-authenticate any MCP server that reports a signed-out session, or \
             slice the login out of the quarantined file",
            path.display()
        ),
        Err(e) => format!(
            "raw bytes could not be preserved ({e}): re-authenticate any MCP server that reports \
             a signed-out session, or sign in again at claude.ai"
        ),
    }
}

/// A write is going on over an item whose read failed, so it merges as `None`:
/// name the loss on the event line. A read that failed WITH BYTES quarantines
/// them first — the overwrite is exactly what would otherwise destroy them
/// (#66/#76).
fn note_merge_over_failed_read(service: &str, e: &anyhow::Error) {
    match carried_raw(e) {
        Some(raw) => logline!(
            "clauth: could not read the macOS Keychain login before replacing it ({e:#}). \
             The MCP server logins it held are replaced by whatever this profile last \
             stored, which on macOS is older than the item's own set. Their {}",
            quarantine_tail(&quarantine_item_bytes(service, raw))
        ),
        None => logline!(
            "clauth: could not read the macOS Keychain login before replacing it ({e:#}). \
             The MCP server logins it held are replaced by whatever this profile last \
             stored, which on macOS is older than the item's own set: re-authenticate \
             any MCP server that reports a signed-out session, and any that starts failing"
        ),
    }
}

/// The key both login blocks live under, and the one `merge_write`'s skip
/// compares differently from every other key.
const LOGIN: &str = "claudeAiOauth";

/// Whether two login blocks are equal ignoring null-valued keys. A modelled
/// `Option` field serializes with `skip_serializing_if`, so a captured store's
/// typed round trip drops a null-valued key (`"subscriptionType": null`) the
/// item's own block still holds, and a byte compare reads two blocks of the
/// same login as different logins. A null-valued key models nothing, so the
/// drop changes nothing the switch must respect. A non-object block keeps the
/// plain equality: it carries no keys to drop, and its shape is whatever an
/// unparseable or hand-edited item left.
fn login_values_equal(a: &Value, b: &Value) -> bool {
    let strip = |obj: &serde_json::Map<String, Value>| {
        obj.iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<serde_json::Map<String, Value>>()
    };
    match (a.as_object(), b.as_object()) {
        (Some(a_obj), Some(b_obj)) => strip(a_obj) == strip(b_obj),
        _ => a == b,
    }
}

/// The object to write: `incoming`, plus whatever [`Keep`] lets the item it
/// replaces hand over. Pure, and covered by `merged_blob_*` in this module's
/// tests, which run in the ordinary macOS suite and touch no Keychain. The rules
/// themselves are pinned where they live, so a platform that cannot compile this
/// module still guards them.
///
/// [`Keep::CarriedOnly`] widens to [`Keep::Everything`] when the item already
/// holds the login being installed, null-valued keys aside
/// ([`login_values_equal`]). That is a relink rather than a switch: the account
/// cannot have changed, so dropping its own org id and device token would be a
/// loss with no wrong-account risk to justify it. A login that DIFFERS still
/// takes the allowlist, including a rotation of the same account, which this
/// cannot recognise (`oauth.rs`'s mirror passes `Everything` explicitly because
/// only it holds that knowledge, and a re-login's relink passes
/// [`Keep::AfterLogin`] because it saw the login replaced).
fn merged_blob(incoming: &Value, existing: Option<&Value>, keep: Keep<'_>) -> Value {
    let mut out = incoming.clone();
    // A NON-EMPTY access token on both sides, never mere key presence: Claude
    // Code's logged-out shell is a login block with the tokens blanked, and two
    // accounts' shells are equal to each other. `classify_link_at` and the link
    // guard both draw the line the same way — two blanks are two logged-out
    // shells, never a match — and a shell matching here would carry the OTHER
    // account's org id and device token onto this one.
    let live_token = |v: Option<&Value>| -> Option<String> {
        v?.get(LOGIN)?
            .get("accessToken")?
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    let same_login = live_token(Some(&out)).is_some()
        && live_token(Some(&out)) == live_token(existing)
        && match (existing.and_then(|e| e.get(LOGIN)), out.get(LOGIN)) {
            (Some(existing_login), Some(out_login)) => {
                login_values_equal(existing_login, out_login)
            }
            _ => false,
        };
    let everything = match keep {
        Keep::Everything => true,
        Keep::CarriedOnly => same_login,
        Keep::AfterLogin(replaced) => {
            same_login || existing.is_some_and(|item| replaced.keeps_keys_in(item))
        }
    };
    if everything {
        crate::profile::preserve_extra_blocks(&mut out, existing);
    } else if let (Some(out_obj), Some(existing_obj)) =
        (out.as_object_mut(), existing.and_then(Value::as_object))
    {
        crate::claude::carry_live_extra_over(out_obj, existing_obj);
    }
    out
}

/// Quote `s` for `security -i`'s line tokenizer: wrap in `"…"` with `\` → `\\`
/// and `"` → `\"`. Verified empirically (macOS 15 / Darwin 25): an escaped
/// quoted string round-trips byte-identical through `add-generic-password -w`,
/// including embedded spaces, double quotes, and backslashes; an UNquoted value
/// containing whitespace is split into separate argv words (usage error).
/// Embedded newlines are refused — `-i` is a line protocol, and a `\n` inside a
/// value would be parsed as a second command.
fn security_quote(s: &str) -> Result<String> {
    if s.contains('\n') || s.contains('\r') {
        anyhow::bail!("refusing to pass a value with an embedded newline to `security -i`");
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// [`merge_and_put_reporting_at`] refusing nothing: the throwaway-item legs'
/// write. Every shipped write judges the item it replaces.
#[cfg(test)]
fn merge_and_put_at(service: &str, account: &str, incoming: &Value, keep: Keep<'_>) -> Result<()> {
    merge_and_put_reporting_at(service, account, incoming, keep, |_| true).map(|_| ())
}

/// Merge `incoming` over whatever the item at `(service, account)` already holds
/// (per `keep`) and write the result back. The read leg is what keeps CC's
/// sibling blocks alive across the `-U` replace; see the module doc for the ACL
/// prompt it costs and the posture when it fails: a failed read of the bare item
/// refuses here unless it failed with bytes (an unparseable item, whose
/// quarantine saves them) or [`unread_item_may_go`] lets the write on, merging
/// as `None`.
///
/// Whether a write happens at all is [`merge_write`]'s call, which is where the
/// skip and its reasons live.
///
/// The item as read goes to `on_read` before anything is written, so a caller
/// can save what the write is about to replace
/// into the store of the account it belongs to (`claude::sync_item_into_its_store`)
/// whether or not the write then lands, and refuse the write by returning
/// `false` (an install passes `claude::bare_item_may_take_source` — the
/// store holds the item's own login, or `bare_item_may_be_replaced` finds one
/// no store saved — and a sign-out passes `bare_item_may_be_replaced` alone).
/// Not called over an item that is absent or could not be read. `Ok(false)`
/// when `on_read` refused, else `Ok(true)`.
fn merge_and_put_reporting_at(
    service: &str,
    account: &str,
    incoming: &Value,
    keep: Keep<'_>,
    on_read: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    let read = read_blob_at(service, account);
    let existing = match read {
        Ok(existing) => existing,
        // A read that failed WITH BYTES keeps the old rule: quarantine first
        // (inside the note), then write.
        Err(e) if read_failed_with_bytes(&e) => {
            note_merge_over_failed_read(service, &e);
            None
        }
        Err(e) if unread_item_may_go(service, account) => {
            note_merge_over_failed_read(service, &e);
            None
        }
        Err(e) => {
            let writer = crate::claude::bare_item_writer();
            if matches!(
                writer,
                crate::claude::BareItemWriter::Capture | crate::claude::BareItemWriter::HeldCapture
            ) {
                return Err(crate::claude::unread_item_capture_refusal(e));
            }
            return Err(crate::claude::bare_item_sink_refusal(writer));
        }
    };
    put_merged_at(service, account, incoming, keep, existing, on_read)
}

/// The write half of a read-modify-write, over the item `existing` as read:
/// [`merge_and_put_reporting_at`]'s `on_read`, skip and return value.
fn put_merged_at(
    service: &str,
    account: &str,
    incoming: &Value,
    keep: Keep<'_>,
    existing: Option<Value>,
    on_read: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    if let Some(item) = existing.as_ref()
        && !on_read(item)
    {
        return Ok(false);
    }
    let merged = merge_write(incoming, existing.as_ref(), keep).map(|mut blob| {
        // A relink's carry keeps the incoming store's own MCP logins while the
        // MCP login sync is on; a mirror keeping everything has nothing to
        // keep apart.
        if !matches!(keep, Keep::Everything) {
            crate::claude::keep_own_mcp_logins(&mut blob, incoming, None, None);
        }
        blob
    });
    match merged {
        Some(blob) => put_blob_at(service, account, &blob).map(|()| true),
        None => Ok(true),
    }
}

/// The object [`merge_and_put_reporting_at`] must write, or `None` when the merge
/// reproduces the item and the write is skipped.
///
/// Split out of the IO so the skip is pinned without a Keychain — it is the one
/// decision in this module that costs nothing when wrong in the cheap direction
/// and a subprocess per tick when wrong in the other, and it had no test at all.
/// The rules it composes are pinned on every platform where they live
/// (`claude::carry_live_extra_over`, `profile::preserve_extra_blocks`); this and
/// [`merged_blob`] are pinned in the ordinary macOS suite, which is as wide as a
/// `#[cfg(target_os = "macos")]` module reaches.
///
/// `None` is load-bearing rather than tidy: the daemon and the TUI relink the
/// active profile on a tick, so the common call installs a login the item already
/// holds, and each avoided write is one fewer `security` subprocess drawing on a
/// budget the whole lock hold shares ([`security_deadline`]). A read that FAILED
/// and was let on ([`unread_item_may_go`]) merges as `None`, which compares equal
/// to no blob, so that path always writes: the item's siblings are the accepted
/// cost of a write clauth proved its own or was told to make.
fn merge_write(incoming: &Value, existing: Option<&Value>, keep: Keep<'_>) -> Option<Value> {
    let blob = merged_blob(incoming, existing, keep);
    if existing.is_some_and(|item| blobs_equal_ignoring_null_login(item, &blob)) {
        return None;
    }
    Some(blob)
}

/// Whether two blobs are equal everywhere but for null-valued keys inside their
/// login blocks: [`merged_blob`] widens the carry on a login that matches
/// ignoring nulls, and writing the item only to drop those keys costs a
/// subprocess and changes nothing the item serves. Everything outside the
/// login block still compares byte for byte.
fn blobs_equal_ignoring_null_login(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let (Some(a_obj), Some(b_obj)) = (a.as_object(), b.as_object()) else {
        return false;
    };
    if a_obj.len() != b_obj.len() {
        return false;
    }
    a_obj.iter().all(|(key, a_value)| match b_obj.get(key) {
        Some(b_value) if key == LOGIN => login_values_equal(a_value, b_value),
        Some(b_value) => a_value == b_value,
        None => false,
    })
}

/// The `security -i` command line that writes `json` at `(service, account)`:
/// one `add-generic-password -U`, every value [`security_quote`]-escaped,
/// newline-terminated (`-i` is a line protocol). Split out of [`put_blob_at`]
/// so the exact bytes the transport decision keys on are assertable without a
/// Keychain.
fn add_generic_password_line(service: &str, account: &str, json: &str) -> Result<String> {
    Ok(format!(
        "add-generic-password -U -s {} -a {} -w {}\n",
        security_quote(service)?,
        security_quote(account)?,
        security_quote(json)?,
    ))
}

/// What reading an item back after a reported-successful write proves about
/// that write. Carries what the caller needs to act: the differing bytes to
/// quarantine on [`VerifyOutcome::Corrupt`], the rendered cause to name on
/// [`VerifyOutcome::Unverified`].
#[derive(PartialEq, Eq)]
enum VerifyOutcome {
    /// Read back byte-equal to the JSON that was written.
    Verified,
    /// Read back with different bytes, which the variant carries for
    /// quarantine. The item is KNOWN corrupt: completing the switch would lie.
    Corrupt(String),
    /// Read back absent after a write that reported success. Equally known
    /// corrupt, but there are no bytes to quarantine — the write did not land.
    Vanished,
    /// The read-back itself could not run (a budget clamped to zero, a
    /// deadline, a read refusal over ssh). The write's own exit code said it
    /// landed, and an unverifiable write must not fail a completed switch, so
    /// this arm is success for the caller — with the rendered cause for the
    /// event line.
    Unverified(String),
}

// Hand-written like `UnparseableItem`'s: `Corrupt` carries live read-back
// credential bytes, and a derived `Debug` would print them. The cause on
// `Unverified` is rendered error text, never the bytes, so it prints.
impl std::fmt::Debug for VerifyOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyOutcome::Verified => f.write_str("Verified"),
            VerifyOutcome::Corrupt(raw) => f
                .debug_struct("Corrupt")
                .field("raw_len", &raw.len())
                .finish(),
            VerifyOutcome::Vanished => f.write_str("Vanished"),
            VerifyOutcome::Unverified(cause) => {
                f.debug_struct("Unverified").field("cause", cause).finish()
            }
        }
    }
}

/// Decide what a read-back proves about `written`. PURE (the `put_transport`
/// pattern) so the whole truth table — match, mismatch, absent, unreadable —
/// is pinned without a Keychain. The comparison is BYTES, with only the `-w`
/// output's trailing whitespace (which a written JSON never carries)
/// normalized away: a value that differs by even leading whitespace is not
/// what was written and must read as corrupt, never as a match.
fn verify_outcome(read_back: Result<Option<String>>, written: &str) -> VerifyOutcome {
    match read_back {
        Err(e) => VerifyOutcome::Unverified(format!("{e:#}")),
        Ok(None) => VerifyOutcome::Vanished,
        Ok(Some(raw)) if raw.trim_end() == written => VerifyOutcome::Verified,
        Ok(Some(raw)) => VerifyOutcome::Corrupt(raw),
    }
}

/// What a read-back outcome makes [`verify_write`] do. Carries the payload
/// each disposition needs: the read-back bytes to quarantine on
/// [`WriteDisposition::QuarantineAndFail`], the rendered cause to name on
/// [`WriteDisposition::CompleteWithNote`].
#[derive(PartialEq, Eq)]
enum WriteDisposition {
    /// The read-back matched: nothing to say, nothing to do.
    CompleteSilently,
    /// Quarantine the carried bytes, name them on the event line, and FAIL the
    /// write — the switch must not complete on a write known corrupt.
    QuarantineAndFail(String),
    /// FAIL the write: known corrupt, with no bytes to quarantine.
    Fail,
    /// Complete the switch, naming the carried cause on the event line — an
    /// unverifiable write must not fail a completed switch.
    CompleteWithNote(String),
}

// Hand-written like `UnparseableItem`'s: `QuarantineAndFail` carries the same
// live read-back credential bytes, and a derived `Debug` would print them.
impl std::fmt::Debug for WriteDisposition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteDisposition::CompleteSilently => f.write_str("CompleteSilently"),
            WriteDisposition::QuarantineAndFail(raw) => f
                .debug_struct("QuarantineAndFail")
                .field("raw_len", &raw.len())
                .finish(),
            WriteDisposition::Fail => f.write_str("Fail"),
            WriteDisposition::CompleteWithNote(cause) => f
                .debug_struct("CompleteWithNote")
                .field("cause", cause)
                .finish(),
        }
    }
}

/// Map a read-back outcome to its disposition. PURE, and pinned with
/// [`disposition_verdict`] as its other half: the classification
/// ([`verify_outcome`]) was pinned from the start, but the RULING — which
/// outcomes fail a switch, which complete it — lived only in `verify_write`'s
/// arms, and a one-line flip of it (a corrupt write completing a switch) left
/// every test in the suite green. Both halves of the ruling now live in pure,
/// truth-table-pinned code; [`verify_write`] is only the executor.
fn write_disposition(outcome: VerifyOutcome) -> WriteDisposition {
    match outcome {
        VerifyOutcome::Verified => WriteDisposition::CompleteSilently,
        VerifyOutcome::Corrupt(raw) => WriteDisposition::QuarantineAndFail(raw),
        VerifyOutcome::Vanished => WriteDisposition::Fail,
        VerifyOutcome::Unverified(cause) => WriteDisposition::CompleteWithNote(cause),
    }
}

/// The verdict each disposition hands the caller — the owner-ruled M1
/// enforcement in one pure place: a write KNOWN corrupt fails the switch, an
/// UNVERIFIABLE one completes it. PURE and pinned beside the truth table so
/// the `Err`/`Ok` literals live in tested code rather than in the executor's
/// arms.
fn disposition_verdict(disposition: &WriteDisposition) -> Result<()> {
    match disposition {
        WriteDisposition::CompleteSilently | WriteDisposition::CompleteWithNote(_) => Ok(()),
        WriteDisposition::QuarantineAndFail(_) => Err(anyhow::anyhow!(
            "Keychain write verified corrupt: the item read back different bytes than were \
             written"
        )),
        WriteDisposition::Fail => Err(anyhow::anyhow!(
            "Keychain write verified corrupt: the item is absent after a write that reported \
             success"
        )),
    }
}

/// The read-back half of [`put_blob_at`]: read the item RAW, and execute the
/// disposition the pure pair rules — [`write_disposition`] decides,
/// [`disposition_verdict`] rules, this fn runs the side effects each
/// disposition names (quarantine, event lines) and hands the ruling back
/// verbatim. `Verified` is silent. `Corrupt` quarantines the read-back bytes
/// and fails the write; `Vanished` fails it — a write known corrupt must not
/// complete a switch, and the profile store still holds the intended login so
/// the retry is safe. `Unverified` names the write as landed but unverified
/// and lets it stand: its only failure is that nobody could check it.
fn verify_write(service: &str, account: &str, written: &str) -> Result<()> {
    let disposition = write_disposition(verify_outcome(read_raw_at(service, account), written));
    let verdict = disposition_verdict(&disposition);
    match &disposition {
        // Silence is the disposition, not an oversight.
        WriteDisposition::CompleteSilently => {}
        WriteDisposition::QuarantineAndFail(raw) => match quarantine_item_bytes(service, raw) {
            Ok(path) => logline!(
                "clauth: the macOS Keychain write reported success but the item read back with \
                     different bytes, so it is known corrupt and the switch was not completed. The \
                     corrupted item's raw bytes are preserved at {}; the profile store still holds \
                     the intended login, so retry the switch to re-run the write",
                path.display()
            ),
            Err(e) => logline!(
                "clauth: the macOS Keychain write reported success but the item read back with \
                     different bytes, so it is known corrupt and the switch was not completed. \
                     Preserving the corrupted item's raw bytes failed ({e}); the profile store \
                     still holds the intended login, so retry the switch to re-run the write"
            ),
        },
        WriteDisposition::Fail => {
            logline!(
                "clauth: the macOS Keychain write reported success but the item read back absent, \
                 so the write is known corrupt and the switch was not completed. The profile \
                 store still holds the intended login, so retry the switch to re-run the write"
            );
        }
        WriteDisposition::CompleteWithNote(cause) => {
            logline!(
                "clauth: the macOS Keychain write landed but could not be read back to verify \
                 ({cause}); the switch stays complete. If Claude Code reports a signed-out or \
                 broken session, retrying the switch re-runs the write"
            );
        }
    }
    verdict
}

/// Add-or-update the item at `(service, account)` with `blob` as its password,
/// the whole `{"claudeAiOauth":{…}, …}` JSON object Claude Code expects, via
/// `security add-generic-password -U`. `-U` updates the item in place when it
/// already exists (created by Claude Code) and adds it otherwise. Callers go
/// through [`merge_and_put_reporting_at`] unless they have already derived the whole
/// object, as the sign-out has.
///
/// The transport is chosen by size ([`put_transport`]). A command line that
/// fits [`SECURITY_STDIN_LINE_MAX`] goes to `security -i` over **stdin**, so
/// the token never appears in this process's own argv — keeping it out of
/// process-exec logging (Endpoint Security `es_event_exec_t`, i.e. most EDR
/// agents), which captures full command lines at exec time but not pipe
/// contents. A line past the cap rides argv instead (the value as a real `-w`
/// argument word), DELIBERATELY giving up that EDR property only for blobs too
/// large to keep it: past the cap `security -i` does not refuse but truncates,
/// and a truncated item is a lost login plus lost MCP-server logins. (Plain
/// same-UID `ps` exposure was already an accepted tradeoff: argv is readable
/// only by the same UID or root on macOS, and a same-UID process already owns
/// the 0o600 credential files.) `-i`'s tokenizer needs the [`security_quote`]
/// escaping for values with whitespace, which the argv branch does not — argv
/// words reach `security` verbatim; the inner command's exit code propagates
/// as `security -i`'s own exit code (verified: 0 on success, 44 for
/// `errSecItemNotFound`, 2 on usage error). The no-value `-w` prompt form is
/// still unusable here — it reads from the controlling *tty*
/// (`readpassphrase`), not stdin, so a pipe can't feed it.
///
/// A write is gated on the keychain being UNLOCKED, never on the target item's
/// trust list, so it lands silently against an item ACL'd to Claude Code alone
/// and raises no dialog of its own (measured on a macOS host 2026-08-12). It
/// also does not re-ACL the item, which is why the read leg keeps needing its
/// own one-time grant.
///
/// A write that reports success is then VERIFIED: the item is read back raw
/// and byte-compared against the JSON just sent ([`stamp_and_verify_write`]). The tool's
/// exit code alone proved nothing — the `-i` truncation the transport ceilings
/// exist to prevent exited 0 while the item held cut-off JSON. A byte-equal
/// read-back is the only silent success; different bytes or an absent item
/// fail the switch with the read-back bytes quarantined first, and a read-back
/// that cannot run completes the switch as landed-but-unverified (the budget
/// the whole hold shares is one reason it cannot run, which is exactly why
/// that arm must not fail the write).
fn put_blob_at(service: &str, account: &str, blob: &Value) -> Result<()> {
    let json = serde_json::to_string(blob).context("failed to serialize the Keychain item")?;
    #[cfg(test)]
    if fake::write(service, &json) {
        return stamp_and_verify_write(service, account, &json);
    }
    let line = add_generic_password_line(service, account, &json)?;
    // Past `-i`'s line ceiling the tokenizer truncates the value instead of
    // refusing, so the transport is chosen by size, not by preference.
    let output = match put_transport(line.len(), json.len())? {
        PutTransport::Stdin => {
            let mut cmd = Command::new(SECURITY_BIN);
            cmd.arg("-i");
            run_with_deadline(cmd, security_deadline(), Some(&line))
        }
        PutTransport::Argv => {
            logline!(
                "clauth: Keychain item is {} bytes on the `{SECURITY_BIN} -i` line, over the \
                 {SECURITY_STDIN_LINE_MAX} cap; writing it through argv instead, where the token \
                 is visible to same-UID `ps` for the life of the call",
                line.len()
            );
            // No `security_quote` here: argv words reach `security` verbatim, so
            // the `-i` tokenizer's escaping would be written INTO the password.
            let mut cmd = Command::new(SECURITY_BIN);
            cmd.args([
                "add-generic-password",
                "-U",
                "-s",
                service,
                "-a",
                account,
                "-w",
                &json,
            ]);
            run_with_deadline(cmd, security_deadline(), None)
        }
    }
    .with_context(|| format!("failed to run {SECURITY_BIN} add-generic-password"))?;
    if !output.status.success() {
        return Err(security_error(SecurityOp::Write, &output));
    }
    stamp_and_verify_write(service, account, &json)
}

/// [`verify_write`], and for the bare item the record [`unread_item_unchanged`]
/// proves against. The modified time is read BEFORE the verify, so a write
/// another program lands right after this one reads back as different bytes
/// instead of reaching the record. A time or a record that fails costs the next
/// write over an unread item a question, never this write.
fn stamp_and_verify_write(service: &str, account: &str, written: &str) -> Result<()> {
    let modified = (service == SERVICE).then(|| item_modified_at(service, account));
    verify_write(service, account, written)?;
    let recorded = match modified {
        None | Some(Ok(None)) => Ok(()),
        Some(Err(e)) => Err(e),
        Some(Ok(Some(modified))) => item_stamp_path().and_then(|path| {
            crate::profile::atomic_write_600(&path, modified)
                .with_context(|| format!("failed to write {}", path.display()))
        }),
    };
    if let Err(e) = recorded {
        logline!(
            "clauth: could not record the macOS Keychain item's modified time ({e:#}); the next \
             write over an item clauth cannot read asks first"
        );
    }
    Ok(())
}

/// Delete the item at `(service, account)` via `security delete-generic-password`.
/// Idempotent — a missing item (exit 44) is `Ok`. Deleting the bare item ends the
/// record of clauth's last write to it.
fn delete_at(service: &str, account: &str) -> Result<()> {
    delete_at_witnessing(service, account, |_| Ok(()))?;
    if service == SERVICE {
        let forgotten = item_stamp_path().and_then(|path| match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("failed to remove {}", path.display()))
            }
            _ => Ok(()),
        });
        if let Err(e) = forgotten {
            logline!("clauth: could not forget the macOS Keychain item's modified time: {e:#}");
        }
    }
    Ok(())
}

/// [`delete_at`] with the spawn hook — the guarded delete's delete leg
/// stamps its child's pid into the in-flight record the moment the child
/// exists.
fn delete_at_witnessing(
    service: &str,
    account: &str,
    on_spawn: impl FnOnce(u32) -> Result<()>,
) -> Result<()> {
    #[cfg(test)]
    if let Some(deleted) = fake::delete(service) {
        return deleted;
    }
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.args(["delete-generic-password", "-s", service, "-a", account]);
    let output = run_with_deadline_witnessing(cmd, security_deadline(), None, on_spawn)
        .with_context(|| format!("failed to run {SECURITY_BIN} delete-generic-password"))?;
    if output.status.success() || output.status.code() == Some(EXIT_ITEM_NOT_FOUND) {
        Ok(())
    } else {
        Err(security_error(SecurityOp::Delete, &output))
    }
}

/// Collect a NAMESPACED Keychain item through the shared salvage-then-delete
/// core: any readable bytes are quarantined first ([`quarantine_item_bytes`]),
/// its MCP server logins go back to the account its ownership row names
/// ([`crate::runtime::hand_back_collected_item`], which keeps an item with a row
/// that did not read),
/// then the item is deleted, and what the salvage saw rides the outcome for
/// the caller's event line — a refused or prompted read (a foreign item's ACL,
/// a locked keychain) is named, never fabricated as success. The ordering is
/// pinned cross-platform in [`crate::claude::salvage_delete_namespaced_item_with`];
/// this is the macOS wiring only. The witness parameter is the type proof that
/// the delete's in-flight record was stamped under the state flock BEFORE this
/// sink runs — a record-first order, not a call-site convention. Each
/// subprocess leg stamps its spawned child's pid into the record at spawn
/// ([`run_with_deadline_witnessing`]), so a crashed sweeper's orphaned child
/// keeps refusing seeds for as long as it lives.
pub(crate) fn salvage_delete_namespaced_item(
    in_flight: &crate::runtime::namespaced_keychain_ledger::InFlightDelete,
) -> Result<crate::claude::SalvageOutcome> {
    // Told by the delete: the logins are saved by then, so a stamp that failed is
    // no failed hand-back.
    let stamped = std::cell::Cell::new(Ok(()));
    crate::claude::salvage_delete_namespaced_item_with(
        in_flight.service(),
        &account()?,
        |service, account| {
            read_raw_at_witnessing(service, account, |pid| in_flight.record_child(pid))
        },
        quarantine_item_bytes,
        |service, raw| {
            // A peer can hold the flock for longer than the item's whole window,
            // and than the in-flight record stands for without a stamp.
            crate::lock::off_the_keychain_window(|| {
                crate::lock::with_state_lock(|_held| {
                    crate::runtime::hand_back_collected_item(service, raw)?;
                    stamped.set(in_flight.restamp_locked());
                    Ok(())
                })
            })
        },
        |service, account| {
            stamped.replace(Ok(()))?;
            delete_at_witnessing(service, account, |pid| in_flight.record_child(pid))
        },
    )
}

/// The census half of the m4 LEAVE ruling's collector (2026-09-12): collect
/// the orphaned namespaced items the walk-derived sweep cannot reach — a clean
/// teardown's `Drop` removes the tree and only reads the item, a
/// profile deletion takes every tree without a sweep, and the sweep's own
/// stranding inputs (a canonicalize failure, a crash between the tombstone
/// rename and the post-closure delete, a stuck-keychain delete failure) leave
/// items no walked dir explains. `security dump-keychain` lists everything,
/// but the pure decision ([`crate::claude::census_orphan_keychain_services`])
/// admits only services in clauth's durable ownership ledger and outside the
/// `live` set [`crate::runtime::live_namespaced_keychain_services`] derives from
/// runtime dirs. A foreign `CLAUDE_CONFIG_DIR` item enters neither source and is
/// untouched; an unreadable ledger or live set deletes nothing.
///
/// Runs on every `clauth mcp` boot (accepted with the ruling). Skipped whole
/// under the Services tab's boot probe ([`crate::mcp::MCP_PROBE_ENV`]), whose 3 s
/// kill budget pays no `security` subprocess — the same gate `gc_stale_runtimes`
/// reads for the tree sweep. The delete subprocesses stay outside any state
/// lock: the dump is bounded by its own per-call [`security_deadline`], and
/// each orphan's salvage read and delete share one per-item
/// [`crate::lock::SharedSubprocessBudget`] armed after its gate hold, so a
/// peer holding the state flock spends none of the delete's window. One
/// [`crate::lock::KeychainSweepBudget`] spans the whole census: the dump is
/// charged to it and every per-orphan window opens at what it leaves, so one
/// stuck keychain costs a census one window in total, however many orphans it
/// has — the sweep bound the tree sweep keeps. Once that window is spent the
/// remaining orphans stay for a later census.
/// Loud-not-fatal throughout: a failed dump or delete logs and leaves the item
/// for a later census. The dump's stdout — the whole keychain listing, item
/// data included on some macOS versions — never reaches a log line: only the
/// pure parser sees it, and it keeps service names alone; the text is dropped
/// before the delete loop, so only parsed names outlive the parse.
///
/// `live` is derived AFTER the dump — the dump is the long pole, so a session
/// seeded while it ran must land in the spare set — and fail-closed: an
/// underivable set (an unreadable root or profile) deletes nothing rather than
/// treating the world as orphaned. Each delete re-runs the flock-held gate
/// [`crate::runtime::census_delete_gate`]: the live set re-derived and the
/// in-flight record stamped in ONE state-lock hold — the census's analogue of
/// `gc_one_pair`'s re-check hold — so a session seeded since the dump is
/// spared by the walk, and a seed landing after the hold is refused by the
/// record.
pub(crate) fn census_namespaced_items() {
    if std::env::var_os(crate::mcp::MCP_PROBE_ENV).is_some() {
        return;
    }
    // One sweep-wide window over the whole census: the dump and every
    // per-orphan attempt spend it between them, so a stuck keychain costs one
    // boot one window, never one window per orphan.
    let sweep = crate::lock::KeychainSweepBudget::arm();
    let dump_started = std::time::Instant::now();
    let dump = match dump_keychain() {
        Ok(dump) => {
            sweep.charge(dump_started.elapsed());
            dump
        }
        Err(e) => {
            census_log!(
                "clauth: the Keychain census failed ({e:#}); orphaned per-session items stay in \
                 the Keychain until a later census"
            );
            return;
        }
    };
    let owned = match crate::runtime::namespaced_keychain_ledger::owned_services() {
        Ok(owned) => owned,
        Err(e) => {
            census_log!(
                "clauth: the Keychain census cannot read its ownership ledger ({e:#}). Deleting \
                 nothing. Unreadable ownership must never authorize a delete"
            );
            return;
        }
    };
    let orphans = match crate::runtime::live_namespaced_keychain_services() {
        Ok(live) => crate::claude::census_orphan_keychain_services(&dump, &live, &owned),
        Err(e) => {
            census_log!(
                "clauth: the Keychain census cannot derive the live set ({e:#}). Deleting nothing. \
                 An underivable set must never read as every item orphaned"
            );
            return;
        }
    };
    // Only parsed names outlive the parse: the whole-keychain text is gone
    // before the delete loop's subprocesses.
    drop(dump);
    for service in orphans {
        // The census's one window is spent: no `security` call may run under
        // it, and every remaining item stays for a later census.
        if crate::lock::sweep_window_spent() {
            census_log!(
                "clauth: the Keychain census's window is spent; the remaining orphaned items \
                 stay in the Keychain until a later census"
            );
            break;
        }
        // One state-lock hold re-derives the live set AND stamps the
        // in-flight record for a service still orphaned — a seed serialized
        // after this hold is refused by the record, and one serialized before
        // it was spared by the walk (its acquire already rebuilt the dir),
        // the census's analogue of `gc_one_pair`'s re-check+stamp hold.
        let in_flight = match crate::runtime::census_delete_gate(&service) {
            Ok(None) => continue,
            Ok(Some(in_flight)) => in_flight,
            Err(e) => {
                census_log!(
                    "clauth: the Keychain census cannot gate the delete of {service} ({e:#}); \
                     stopping the census, the remaining items stay for a later one"
                );
                break;
            }
        };
        // macOS: this orphan's salvage read and delete share one subprocess
        // budget, armed AFTER the gate's hold returns so a peer holding the
        // state flock spends none of the delete's window (arm-if-not-armed, so
        // a wider scope's budget is adopted, not replaced). The census's sweep
        // cap is what the arm opens under, and the guard drops at the end of
        // this iteration, before the next item's gate hold.
        let _budget = crate::lock::SharedSubprocessBudget::arm(crate::lock::subprocess_budget());
        crate::lock::note_keychain_legs();
        match salvage_delete_namespaced_item(&in_flight) {
            Ok(salvage) => {
                let retirement = crate::runtime::namespaced_keychain_ledger::retire(&service);
                let cleared = in_flight.clear();
                census_log!(
                    "clauth: collected the orphaned per-session Keychain item {service} (no existing \
                     config dir explains it); {}; {}; {}",
                    crate::claude::salvage_tail(&salvage),
                    crate::claude::retirement_tail(&retirement),
                    crate::claude::in_flight_tail(&cleared)
                );
            }
            Err(e) => {
                let cleared = in_flight.clear();
                census_log!(
                    "clauth: collecting the orphaned per-session Keychain item {service} failed: \
                     {e:#}. It stays inert in the Keychain until a later census removes it; {}",
                    crate::claude::in_flight_tail(&cleared)
                );
            }
        }
    }
    crate::mcp_hand_back::land_waiting();
}

/// Run `security dump-keychain` and return its whole stdout. The text is the
/// keychain listing — service and account names, and item data depending on
/// the macOS version — so it is held only long enough for the pure parser to
/// read the service attributes and is never logged or carried on an error.
fn dump_keychain() -> Result<String> {
    #[cfg(test)]
    if let Some(dump) = fake::dump() {
        return Ok(dump);
    }
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.arg("dump-keychain");
    let output = run_with_deadline(cmd, security_deadline(), None)
        .with_context(|| format!("failed to run {SECURITY_BIN} dump-keychain"))?;
    if !output.status.success() {
        return Err(security_error(SecurityOp::Census, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Which `security` operation a failed invocation was running. WRITE is the
/// only one that puts a credential on the command line at all, so the split —
/// which failures may embed the tool's stderr and which must not — lives in
/// the type, not in a string an op could misspell into the wrong arm.
#[derive(Debug, Clone, Copy)]
enum SecurityOp {
    Read,
    Write,
    Delete,
    Census,
}

impl SecurityOp {
    fn as_str(self) -> &'static str {
        match self {
            SecurityOp::Read => "read",
            SecurityOp::Write => "write",
            SecurityOp::Delete => "delete",
            SecurityOp::Census => "census",
        }
    }
}

/// Build an error from a failed `security` invocation, including its exit code.
/// READ, DELETE and CENSUS embed the tool's stderr verbatim: no credential is
/// ever sent on those calls, so the text cannot be one, and it is diagnostic
/// (an ACL refusal reads differently from a usage error). WRITE does not — BY
/// CONSTRUCTION rather than by measurement: `security` HAS echoed an escaped
/// fragment of the written value into exactly this builder (`unknown command
/// "<tail>"`, observed in the field, GH #66), and this text rides event lines
/// into `daemon.log` — so a write failure reports the exit code and the stderr
/// byte COUNT, never the bytes. The one exception is the classified
/// locked-keychain transient (exit 36, `errSecInteractionNotAllowed`): its
/// diagnostic lives in exactly those withheld bytes, so the classification
/// names the cause as a HARDCODED literal keyed on the code
/// ([`crate::claude::SecurityExitClass::cause`]) instead of embedding them. A
/// READ of that classified code with an empty stderr renders the same literal,
/// since there are no bytes to embed.
fn security_error(op: SecurityOp, output: &std::process::Output) -> anyhow::Error {
    let code = output.status.code();
    let class = code.map_or(
        crate::claude::SecurityExitClass::Unclassified,
        crate::claude::classify_security_exit,
    );
    let rendered = code.map_or_else(|| "signal".to_string(), |c| c.to_string());
    let message = match op {
        SecurityOp::Write => match class.cause() {
            Some(cause) => format!(
                "Keychain {} failed (security exit {rendered}): {cause}",
                op.as_str()
            ),
            None => format!(
                "Keychain {} failed (security exit {rendered}): its {}-byte stderr is not shown, \
                 because a write's stderr can echo the value being written",
                op.as_str(),
                output.stderr.len()
            ),
        },
        SecurityOp::Read | SecurityOp::Delete | SecurityOp::Census => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // A locked keychain's read exits 36 with nothing on stderr
            // (measured 2026-10-29 on macOS), so the classification's literal
            // names the cause the empty bytes cannot.
            let shown = match (op, stderr.trim(), class.cause()) {
                (SecurityOp::Read, "", Some(cause)) => cause,
                (_, trimmed, _) => trimmed,
            };
            format!(
                "Keychain {} failed (security exit {rendered}): {shown}",
                op.as_str()
            )
        }
    };
    anyhow::Error::new(SecurityFailure { code, message })
}

/// A failed `security` invocation as an error value. Its `Display` is exactly
/// the message the event lines have always rendered ([`security_error`]'s
/// wording, per arm), and it carries the exit code so a caller that ACTS on a
/// failure can classify it ([`classified_exit`]) instead of parsing that text.
/// The tool's stderr bytes stay out of the type: the write arm renders a count
/// of them precisely because they can echo the written value, and carrying
/// them here would put them one `{:?}` from an event line. Derived `Debug` is
/// safe for the same reason — the fields are the code and the already-public
/// message, never credential bytes (unlike [`UnparseableItem`]'s hand-written
/// one).
#[derive(Debug)]
struct SecurityFailure {
    code: Option<i32>,
    message: String,
}

impl std::fmt::Display for SecurityFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SecurityFailure {}

/// The classification of a failed `security` invocation's exit status, when
/// the error carries one; `Unclassified` for every other error (a spawn
/// failure, a deadline kill — neither reports an exit code). The one seam the
/// sites that ACT on a failure consult, so the seed's retry and the sign-out's
/// skip share `claude`'s single table instead of each re-deriving it.
pub(crate) fn classified_exit(e: &anyhow::Error) -> crate::claude::SecurityExitClass {
    e.downcast_ref::<SecurityFailure>()
        .and_then(|failure| failure.code)
        .map_or(
            crate::claude::SecurityExitClass::Unclassified,
            crate::claude::classify_security_exit,
        )
}

/// Install `store`, the whole JSON object the file layer put in the live slot,
/// as Claude Code's login. This is what makes an account switch real on macOS:
/// Claude Code reads this on next launch. The MCP-server logins in the item being
/// replaced come across ([`Keep::CarriedOnly`]); the outgoing account's own
/// blocks do not.
///
/// Refuses a non-object blob rather than writing it. A store file is external
/// input to this layer, and CC parses the item's password as one JSON object, so
/// anything else would leave CC with a credential it cannot read and clauth with
/// no signal that it happened.
///
/// `on_replaced` gets the item this is about to replace, as read, before the
/// write, and leaves the item unwritten by returning `false`
/// ([`merge_and_put_reporting_at`]). `Ok(true)` when the item holds `store`
/// now. Refuses an item it could not read and cannot prove its own
/// ([`unread_item_may_go`]).
pub(crate) fn keychain_install(
    store: &Value,
    on_replaced: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    install_at(SERVICE, store, Keep::CarriedOnly, on_replaced)
}

/// [`keychain_install`] over an item whose login is `store`'s account's own
/// earlier one, or none: every block beside it survives ([`Keep::Everything`]),
/// as in [`keychain_mirror_rotation`], and an unread item is refused.
pub(crate) fn keychain_install_over_own(
    store: &Value,
    on_replaced: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    install_at(SERVICE, store, Keep::Everything, on_replaced)
}

/// [`keychain_install`] for the relink of a re-login that replaced `replaced`,
/// which decides what survives beside it ([`Keep::AfterLogin`]).
pub(crate) fn keychain_install_after_login(
    store: &Value,
    replaced: &crate::claude::ReplacedLogin,
    on_replaced: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    install_at(SERVICE, store, Keep::AfterLogin(replaced), on_replaced)
}

/// Install `store` as the login for a SPECIFIC config dir's item: the
/// namespaced `Claude Code-credentials-<sha256(dir)[0:8]>` service a
/// `clauth start` session's Claude Code reads (it sets `CLAUDE_CONFIG_DIR`,
/// so CC namespaces its Keychain item per dir), rather than the bare item a
/// global `claude` reads. The multi-session swap executor writes this item
/// alongside the credential link it repoints — on macOS CC resolves the
/// Keychain FIRST, so the file repoint alone moves nothing a session reads.
///
/// Same merge codepath, same [`Keep::CarriedOnly`] (the MCP-login carry needs
/// no rule of its own), and the same non-object refusal as [`keychain_install`]:
/// one Keychain path, two service names.
///
/// Known gap: what the replaced item held beside the outgoing member's login
/// (a `/design-login` made inside the session, which on macOS lives in this
/// item alone) is not saved into that member's store, so `preserve_non_login_keys`
/// does not reach inside a `clauth start` session here.
pub(crate) fn keychain_install_for_config_dir(
    store: &Value,
    config_dir: &Path,
    owned: &crate::runtime::namespaced_keychain_ledger::OwnedKeychainWrite,
) -> Result<()> {
    let service = keychain_service_for_config_dir(config_dir)?;
    anyhow::ensure!(
        service == owned.service(),
        "refusing to write per-session Keychain item `{service}`: the durable ownership row names \
         `{}`",
        owned.service()
    );
    install_at(&service, store, Keep::CarriedOnly, |_| true).map(|_| ())
}

/// Read the whole JSON object the per-config-dir item for `config_dir` holds,
/// or `None` when no such item exists. The swap executor's carry-back reads it
/// before [`keychain_install_for_config_dir`] overwrites it: a session's CC
/// keeps its refreshed pair only there. Same read discipline as
/// [`read_blob_at`], over the derived service.
pub(crate) fn read_config_dir_item(config_dir: &Path) -> Result<Option<Value>> {
    let service = keychain_service_for_config_dir(config_dir)?;
    read_blob_at(&service, &account()?)
}

/// Read the item at an explicitly named service: the bare
/// `Claude Code-credentials` item (the global login) or a derived
/// per-config-dir one. The `which` resolution tier is the reader.
pub(crate) fn read_blob_for_service(service: &str) -> Result<Option<Value>> {
    read_blob_at(service, &account()?)
}

/// Whether a failed item read failed because the bytes were unparseable — the
/// truncated-write class (`UnparseableItem`, #66/#76). The carry-back treats
/// this as "nothing to carry" rather than an error, so the swap's item write
/// can heal the corruption instead of skipping inertly.
pub(crate) fn read_failed_unparseable(e: &anyhow::Error) -> bool {
    carried_raw(e).is_some()
}

fn install_at(
    service: &str,
    store: &Value,
    keep: Keep<'_>,
    on_replaced: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    anyhow::ensure!(
        store.is_object(),
        "refusing to install a credential store that is not a JSON object into the Keychain"
    );
    merge_and_put_reporting_at(service, &account()?, store, keep, on_replaced)
}

/// Mirror `creds` after clauth rotated THIS account's own chain (`oauth.rs`).
/// Same account by construction, so every block the item holds survives beside
/// the fresh login ([`Keep::Everything`]): the Keychain twin of the store
/// rewrite `profile::serialize_credentials_preserving_extra` performs on the
/// same rotation. The recognition gate each caller runs reads the item before
/// this write reads it again, so a login Claude Code refreshed into the item
/// between the two reads is caught here: the write leaves an item holding a
/// login no store saved ([`crate::claude::bare_item_may_be_replaced`]). The
/// predecessor this rotation replaced is in the spent record, so the guard
/// passes it. A read that fails here, past the gate's own, keeps the degrade:
/// nobody started a rotation, so nobody can answer for it, and a refused mirror
/// leaves the item serving a bearer the rotation already replaced. `Ok(false)`
/// when the guard refused and left the item whole (it logs why), else `Ok(true)`.
pub(crate) fn keychain_mirror_rotation(creds: &ClaudeCredentials) -> Result<bool> {
    let login = serde_json::to_value(creds).context("failed to serialize Claude credentials")?;
    let account = account()?;
    let existing = read_blob_at(SERVICE, &account).unwrap_or_else(|e| {
        note_merge_over_failed_read(SERVICE, &e);
        None
    });
    put_merged_at(
        SERVICE,
        &account,
        &login,
        Keep::Everything,
        existing,
        |item| crate::claude::bare_item_may_be_replaced(item, None),
    )
}

/// What a read of the real `Claude Code-credentials` item's login tells the
/// rotation-mirror gate ([`item_login_state`]). Every caller of
/// [`keychain_mirror_rotation`] — the vanilla rotation mirror, the rotation
/// hook mirroring the freshly stamped sidecar, and the rolling re-stamp leg —
/// writes `Keep::Everything` — every sibling block in the item survives — so
/// they must establish the item's login is clauth's own FIRST: once CC
/// migrates into the Keychain and deletes the plaintext file, the file layer
/// stops being evidence, and an out-of-band `/login` as another account
/// leaves the item holding B while clauth still believes A is active — the
/// next mirror would preserve B's
/// `organizationUuid`/`trustedDeviceToken`/`enterpriseGateway` beside A's
/// bearer, a mixed identity that never self-corrects.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ItemLoginState {
    /// The item's login is one clauth put there, or the item is absent, or it
    /// holds a blank (logged-out) shell. Proceed with the mirror.
    Ours,
    /// The item holds a non-empty login matching no bearer clauth knows it
    /// wrote or replaced. Skip: leave the item intact rather than layer this
    /// account's bearer under its blocks.
    NotOurs,
    /// The item answered with bytes that are not valid JSON — almost always a
    /// TRUNCATED version of clauth's own write (#66/#76). PROCEED: the
    /// mirror's own read leg quarantines the bytes and the write heals the
    /// item, exactly the behavior this gate must not lose.
    Corrupt,
    /// The item could not be read at all (a locked keychain, a spent budget,
    /// a headless refusal). Skip: a skipped mirror only delays the new bearer,
    /// while preserving blocks nobody could read has no upside. Carries the
    /// rendered cause for the event line.
    Unreadable(String),
}

/// Read the real item and classify its login for the rotation-mirror gate
/// ([`ItemLoginState`]). "Ours" for a bearer that changes on every re-stamp
/// is decided by RECOGNITION: the caller passes the bearers it knows clauth
/// wrote or is replacing (the sidecar's pre-stamp bearer, the pre-rotation
/// chain token, the bearer about to be written), and the item's login must
/// match one of them.
///
/// This is a `security` SUBPROCESS: callers keep it out of any state-flock
/// hold (`oauth.rs` runs it after the lock closure ends, beside the write it
/// gates).
pub(crate) fn item_login_state(ours: &[&str]) -> ItemLoginState {
    let account = match account() {
        Ok(a) => a,
        Err(e) => return ItemLoginState::Unreadable(format!("{e:#}")),
    };
    match read_blob_at(SERVICE, &account) {
        Ok(blob) => {
            if login_blob_is_ours(blob.as_ref(), ours) {
                ItemLoginState::Ours
            } else {
                ItemLoginState::NotOurs
            }
        }
        Err(e) if carried_raw(&e).is_some() => ItemLoginState::Corrupt,
        Err(e) => ItemLoginState::Unreadable(format!("{e:#}")),
    }
}

/// The pure core of [`item_login_state`]: the recognition rule over an
/// already-read item blob, so the truth table is pinned without a Keychain
/// (the `put_transport` pattern). Blank means logged-out, the same line
/// [`merged_blob`]'s `live_token` draws: two logged-out shells are equal to
/// each other, so an empty token is never a match and never foreign.
fn login_blob_is_ours(blob: Option<&Value>, ours: &[&str]) -> bool {
    let Some(token) = blob
        .and_then(|b| b.get("claudeAiOauth"))
        .and_then(|l| l.get("accessToken"))
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return true;
    };
    ours.contains(&token)
}

/// Sign Claude Code out of the real `Claude Code-credentials` item:
/// [`sign_out_at`] at [`SERVICE`], under the OS login account.
///
/// It is DESTRUCTIVE and the operator has no other copy of what it drops, so
/// both acting branches say so on the event line: two of the callers discard the
/// result (`daemon`, `tui`), and a switch that quietly deleted a login would
/// otherwise leave no local trace of why Claude Code is logged out. Only
/// `force_link_profile_credentials` and `clear_claude_credentials` reach it,
/// never the guarded relink, so a path that never meant to change accounts
/// cannot destroy a login clauth does not hold (`claude::keychain_mirror_source`).
///
/// `preserve` is the caller's `preserve_non_login_keys` reading, handed in so
/// this module never reads profiles.toml itself and its tests stay pure.
/// `may_replace` gets the item as read first and leaves it whole by returning
/// `false` (`claude::bare_item_may_be_replaced`: it holds a login no store has
/// saved). `saved_elsewhere` gets it next, before the strip, and reports
/// whether its non-login keys now sit in their account's store; the strip then
/// drops the design login too ([`crate::claude::sign_out_keeps_non_login_keys`]).
/// Neither is called over an item that is absent or could not be read.
/// `Ok(true)` when the item is signed out, `Ok(false)` when it was left as it
/// was (`may_replace`, or the locked-keychain skip). A failed read that
/// brought bytes back deletes the item, quarantining them first; any other
/// failed read deletes it only where [`unread_item_may_go`] lets the write go,
/// and refuses otherwise.
pub(crate) fn keychain_sign_out(
    preserve: bool,
    may_replace: impl FnOnce(&Value) -> bool,
    saved_elsewhere: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    sign_out_unless_at(SERVICE, &account()?, preserve, may_replace, saved_elsewhere)
}

/// [`keychain_sign_out`] over an arbitrary `(service, account)`, so the e2e
/// leg drives the `may_replace` refusal against a THROWAWAY item.
fn sign_out_unless_at(
    service: &str,
    account: &str,
    preserve: bool,
    may_replace: impl FnOnce(&Value) -> bool,
    saved_elsewhere: impl FnOnce(&Value) -> bool,
) -> Result<bool> {
    let read = read_blob_at(service, account);
    if let Ok(Some(item)) = &read
        && !may_replace(item)
    {
        return Ok(false);
    }
    sign_out_saving_at(service, account, preserve, read, saved_elsewhere)
        .map(|outcome| outcome == SignOutOutcome::SignedOut)
}

/// Sign out the NAMESPACED item for a config dir — the start-site twin of
/// [`keychain_sign_out`], for a session whose profile stores no Claude login
/// (an api-key or endpoint profile). Same strip-and-maybe-delete core: the
/// session's Claude Code resolves this item before any file, so a departed
/// account's login left in it (an endpoint recapture's leftover under a
/// shared or recycled runtime dir) would keep serving that account.
pub(crate) fn keychain_sign_out_for_config_dir(
    config_dir: &Path,
    owned: &crate::runtime::namespaced_keychain_ledger::OwnedKeychainWrite,
) -> Result<SignOutOutcome> {
    let service = keychain_service_for_config_dir(config_dir)?;
    anyhow::ensure!(
        service == owned.service(),
        "refusing to write per-session Keychain item `{service}`: the durable ownership row names \
         `{}`",
        owned.service()
    );
    // Known gap: the strip `preserve_non_login_keys` off gives, whatever it
    // says. Nothing saves a per-session item's non-login keys into a member's
    // store (no owner search runs for these items, and the swap's
    // `carry_session_item_into` adopts a login, not what sits beside it), so
    // keeping a design login here would only hand the member the swap left to
    // the next one, a login-less member of the same runtime dir included.
    sign_out_at(&service, &account()?, false)
}

/// Hand a session's NAMESPACED item over to the file layer, for a swap or a
/// same-member convergence onto a refreshless store (a rolling or static
/// session token): `store` is that store, the one the session's
/// `.credentials.json` now points at. Unlike [`keychain_sign_out_for_config_dir`]
/// the item never survives holding only its MCP logins: Claude Code resolves
/// the item before any file, and an item with no `claudeAiOauth` reads as
/// "Not logged in", so the session would never reach the store. Instead the
/// item's MCP logins move into `store`
/// ([`crate::claude::carry_item_keys_into_store`]) and the item is deleted,
/// leaving the session on the store's login with its MCP logins beside it. A
/// carry that fails quarantines the item's bytes before the delete
/// ([`crate::claude::hand_off_after_carry`]); a failed read takes the
/// sign-out's own arms ([`sign_out_over_failed_read`]), the locked-keychain
/// skip among them.
pub(crate) fn keychain_hand_off_for_config_dir(
    config_dir: &Path,
    owned: &crate::runtime::namespaced_keychain_ledger::OwnedKeychainWrite,
    store: &Path,
) -> Result<SignOutOutcome> {
    let service = keychain_service_for_config_dir(config_dir)?;
    anyhow::ensure!(
        service == owned.service(),
        "refusing to write per-session Keychain item `{service}`: the durable ownership row names \
         `{}`",
        owned.service()
    );
    let account = account()?;
    let blob = match read_blob_at(&service, &account) {
        Ok(None) => return delete_at(&service, &account).map(|_| SignOutOutcome::SignedOut),
        Ok(Some(blob)) => blob,
        Err(e) => return sign_out_over_failed_read(&service, &account, &e),
    };
    let landed = match crate::claude::hand_off_carried_keys(&blob) {
        None => true,
        Some(carried) => match crate::claude::carry_item_keys_into_store(store, &carried) {
            Ok(()) => {
                // Every other account's store too: an MCP login belongs to no
                // Claude account, and the next swap may land the session on
                // any of them. Best effort, never failing the hand-off, and on
                // its own thread: it takes the state flock per store, which no
                // wait inside this Keychain budget scope may. A failed spawn
                // leaves it to the next MCP login sync: a running daemon's
                // pass, or the next hand-off.
                if let Err(e) = std::thread::Builder::new()
                    .name("clauth-mcp-fan-out".into())
                    .spawn(move || crate::claude::fan_out_carried_mcp_logins(&carried))
                {
                    logline!(
                        "clauth: could not start copying the handed-off MCP server logins \
                         into every account's store: {e}. The next MCP login sync copies \
                         them (a running daemon's pass, or the next hand-off)"
                    );
                }
                true
            }
            Err(e) => {
                logline!(
                    "clauth: could not save the per-session Keychain item's MCP server logins \
                     into {}: {e:#}",
                    store.display()
                );
                false
            }
        },
    };
    match crate::claude::hand_off_after_carry(landed) {
        crate::claude::HandOff::Delete => logline!(
            "clauth: handed the per-session Keychain item over to {}: its MCP server logins \
             are in that store now and the item was deleted, so Claude Code reads the store",
            store.display()
        ),
        crate::claude::HandOff::QuarantineThenDelete => {
            // Names only on the line, never values: the bytes go to the
            // quarantine file the tail names.
            let raw = serde_json::to_string(&blob).unwrap_or_default();
            logline!(
                "clauth: handed the per-session Keychain item over to {} by deleting it \
                 without saving its MCP server logins there. Their {}",
                store.display(),
                quarantine_tail(&quarantine_item_bytes(&service, &raw))
            );
        }
    }
    delete_at(&service, &account).map(|_| SignOutOutcome::SignedOut)
}

/// Re-point a live session's NAMESPACED item at `member`'s current rolling
/// bearer when it still holds `revoked`, the one the member's last stamp
/// replaced ([`crate::claude::repoint_copied_bearer`]). The item and the
/// sidecar are read right before the write and the rule re-checked on what
/// they hold then, so a save Claude Code made in between is judged as it is.
/// An absent item is never created; only `claudeAiOauth` changes.
///
/// [`crate::runtime::ItemRepoint::NotHeld`] when the item is absent or no
/// longer holds `revoked`; [`crate::runtime::ItemRepoint::NotYet`] when it
/// does hold it but the sidecar is unreadable or cannot replace it yet;
/// otherwise the item now holds the current bearer
/// ([`crate::runtime::ItemRepoint::Written`]). A read that had its full
/// [`SECURITY_TIMEOUT`] and failed on anything but the locked-keychain
/// transient carries [`ItemReadFailed`].
pub(crate) fn repoint_config_dir_item_bearer(
    config_dir: &Path,
    owned: &crate::runtime::namespaced_keychain_ledger::OwnedKeychainWrite,
    revoked: &str,
    sidecar: &Path,
    member: &crate::profile::ProfileName,
) -> Result<crate::runtime::ItemRepoint> {
    let service = keychain_service_for_config_dir(config_dir)?;
    anyhow::ensure!(
        service == owned.service(),
        "refusing to write per-session Keychain item `{service}`: the durable ownership row names \
         `{}`",
        owned.service()
    );
    let account = account()?;
    // A read the caller's budget clamped below its own timeout can fail on
    // that clamp alone, which proves nothing about the item.
    let full_read = crate::lock::clamp_to_hold_budget(SECURITY_TIMEOUT) == SECURITY_TIMEOUT;
    let read = read_blob_at(&service, &account).map_err(|e| {
        if !full_read || failed_on_locked_keychain(&e) {
            e
        } else {
            e.context(ItemReadFailed)
        }
    });
    let Some(mut blob) = read? else {
        return Ok(crate::runtime::ItemRepoint::NotHeld);
    };
    if !crate::claude::item_holds_revoked(&blob, revoked) {
        return Ok(crate::runtime::ItemRepoint::NotHeld);
    }
    let Some(current) = std::fs::read(sidecar)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Ok(crate::runtime::ItemRepoint::NotYet);
    };
    let behind = crate::claude::rolling_sidecar_behind_chain(member);
    let now = crate::usage::now_ms() as i64;
    if !crate::claude::repoint_copied_bearer(&mut blob, revoked, &current, now, behind) {
        return Ok(crate::runtime::ItemRepoint::NotYet);
    }
    put_blob_at(&service, &account, &blob)?;
    Ok(crate::runtime::ItemRepoint::Written)
}

/// Context on a re-point's item read that failed on anything but the
/// locked-keychain transient: an access dialog denied or left unanswered, a
/// read that ran out of time, or an item that does not parse. A read of an
/// item Claude Code created can raise an access dialog, so the re-point gives
/// such a session up rather than retrying it on the swap item retry's
/// cadence.
#[derive(Debug)]
pub(crate) struct ItemReadFailed;

impl std::fmt::Display for ItemReadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("could not read the item")
    }
}

/// Whether a failed Keychain call failed on the classified locked-keychain
/// transient, which leaves the item untouched: a caller that leaves it for a
/// later attempt logs nothing.
pub(crate) fn failed_on_locked_keychain(e: &anyhow::Error) -> bool {
    !crate::claude::failed_read_degrades_to_delete(classified_exit(e))
}

/// A sign-out over an item whose read FAILED: skip over the classified
/// locked-keychain transient, refuse what [`unread_item_may_go`] does not let on
/// — a read that failed WITH BYTES (an unparseable item) always goes on, the
/// old rule's save — otherwise delete the item, quarantining its raw bytes
/// first whenever the read brought any back. Shared by
/// [`sign_out_saving_at`] (whose doc carries the reasoning) and
/// [`keychain_hand_off_for_config_dir`], so the two cannot drift apart.
fn sign_out_over_failed_read(
    service: &str,
    account: &str,
    e: &anyhow::Error,
) -> Result<SignOutOutcome> {
    if !crate::claude::failed_read_degrades_to_delete(classified_exit(e)) {
        logline!(
            "clauth: could not sign Claude Code out of the macOS Keychain: {e:#}. The \
             item was left untouched; retry the operation once the keychain is unlocked"
        );
        return Ok(SignOutOutcome::SkippedLocked);
    }
    // A read that failed WITH BYTES keeps the old rule: the quarantine below
    // saves the bytes before the delete.
    if !read_failed_with_bytes(e) && !unread_item_may_go(service, account) {
        return Err(
            crate::claude::BareItemUnplaced::Unread.refusal(crate::claude::BareItemWriter::SignOut)
        );
    }
    match carried_raw(e) {
        Some(raw) => logline!(
            "clauth: signed Claude Code out of the macOS Keychain by deleting the item: \
             it could not be read first ({e:#}), so the MCP server logins stored beside \
             the login went with it. Their {}",
            quarantine_tail(&quarantine_item_bytes(service, raw))
        ),
        None => logline!(
            "clauth: signed Claude Code out of the macOS Keychain by deleting the item: it \
             could not be read first ({e:#}), so the MCP server logins stored beside the \
             login went with it. Re-authenticate any MCP server that reports a signed-out \
             session"
        ),
    }
    delete_at(service, account).map(|_| SignOutOutcome::SignedOut)
}

/// [`sign_out_saving_at`] with nothing saved elsewhere: the per-session items
/// and the e2e leg, whose items no account store takes over.
fn sign_out_at(service: &str, account: &str, preserve: bool) -> Result<SignOutOutcome> {
    let read = read_blob_at(service, account);
    sign_out_saving_at(service, account, preserve, read, |_| false)
}

/// What a sign-out actually did, so a caller whose downstream state follows
/// the ITEM — the swap executor's row repoint — can tell an item that is
/// really signed out from one the locked keychain left untouched. The
/// fail-closed direction there is to keep the row naming the outgoing member
/// over a skip, exactly as a failed write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignOutOutcome {
    /// The item is signed out: stripped and rewritten, deleted, or already
    /// absent/holding nothing account-scoped. Downstream state may follow.
    SignedOut,
    /// The sign-out was skipped over the classified locked-keychain
    /// transient: the read said nothing about the item's bytes, so nothing
    /// was touched and the item keeps serving whatever login it holds until
    /// the operation is retried on an unlocked keychain.
    SkippedLocked,
}

/// The sign-out core over an arbitrary `(service, account)`, parameterized the
/// way [`read_blob_at`]/[`put_blob_at`]/[`delete_at`] are so the e2e leg
/// (`tests/inline/keychain.rs`'s sign-out quarantine pin) drives a THROWAWAY
/// item — the hardwired [`SERVICE`] could only be driven against the
/// operator's real one.
///
/// Drop the account-scoped keys and keep what belongs to no account, so a
/// wrap-off or a forced relink onto a login-less profile stops the item serving
/// an account without taking every MCP-server login with it. With `preserve`
/// the design login stays as well ([`crate::claude::strip_account_credentials`]). An item left
/// holding nothing else is deleted outright, which keeps the clean-absence
/// state this had before the strip. Idempotent, and an absent item is success.
///
/// A read that fails stops here unless [`unread_item_may_go`] lets the sign-out
/// on, and then deletes instead, the item being clauth's own write, or a person
/// or the daemon having accepted the loss. One case comes first, decided by
/// [`crate::claude::failed_read_degrades_to_delete`]: a read refused by a
/// locked keychain (the classified exit-36 transient) says nothing about the
/// item's bytes, so it must not read as empty — that exact shape deleted a
/// live login in the field (2026-09-12, an ssh session). The skip leaves the
/// item untouched and says so on the event line, so an account delete keeps
/// working over ssh; a re-run of the switch or clear signs out for real once the
/// keychain unlocks, which is recoverable where the delete is not. A read that
/// failed WITH BYTES quarantines them first ([`quarantine_item_bytes`]) — the
/// delete still removes the login, but the evidence survives it, and the event
/// line says where.
///
/// `read` is the caller's [`read_blob_at`] of the item, so a caller can judge
/// the item it read before anything here acts on it ([`sign_out_unless_at`]).
fn sign_out_saving_at(
    service: &str,
    account: &str,
    preserve: bool,
    read: Result<Option<Value>>,
    saved_elsewhere: impl FnOnce(&Value) -> bool,
) -> Result<SignOutOutcome> {
    // The two `None` cases part here rather than sharing an early return: an
    // absent item is already signed out and says nothing, while a read that
    // FAILED can take the most destructive branch there is, deleting the item
    // whole — with its raw bytes quarantined first whenever the read brought
    // any back (#66/#76), and not at all over the classified locked-keychain
    // transient or an item nothing lets it delete.
    let mut blob = match read {
        Ok(None) => return delete_at(service, account).map(|_| SignOutOutcome::SignedOut),
        Ok(Some(blob)) => blob,
        Err(e) => return sign_out_over_failed_read(service, account, &e),
    };
    let saved = preserve && saved_elsewhere(&blob);
    let keep = crate::claude::sign_out_keeps_non_login_keys(preserve, saved);
    match crate::claude::strip_account_credentials(&mut blob, keep) {
        crate::claude::SignOut::Delete => {
            logline!(
                "clauth: signed Claude Code out of the macOS Keychain (the profile now active \
                 stores no Claude login). Run `clauth switch <name>` to put one back"
            );
            delete_at(service, account).map(|_| SignOutOutcome::SignedOut)
        }
        crate::claude::SignOut::Write => {
            if keep {
                // Names only, never values: the event line says which logins
                // the item still holds, a design login among them.
                let kept = blob
                    .as_object()
                    .map(|obj| {
                        obj.keys()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                logline!(
                    "clauth: signed Claude Code out of the macOS Keychain (the profile now \
                     active stores no Claude login); kept in the item: {kept}"
                );
            } else if saved {
                logline!(
                    "clauth: signed Claude Code out of the macOS Keychain (the profile now \
                     active stores no Claude login); its MCP server logins were kept and what \
                     else it held beside the login was saved into the account's store"
                );
            } else {
                logline!(
                    "clauth: signed Claude Code out of the macOS Keychain (the profile now \
                     active stores no Claude login); its MCP server logins were kept"
                );
            }
            put_blob_at(service, account, &blob).map(|_| SignOutOutcome::SignedOut)
        }
        crate::claude::SignOut::Nothing => Ok(SignOutOutcome::SignedOut),
    }
}

/// Derive the Keychain service name for a given `CLAUDE_CONFIG_DIR`.
///
/// Claude Code on macOS namespaces its Keychain item per config directory:
/// `Claude Code-credentials-<sha256(dir)[0:8]>`. A bare (non-clauth) `claude`
/// uses the unsuffixed `Claude Code-credentials` because its config dir IS
/// `~/.claude`; a `clauth start` session sets `CLAUDE_CONFIG_DIR` to its
/// per-session runtime tree, so CC there reads a namespaced item that clauth
/// never wrote — and on its first token write, CC migrates credentials INTO
/// the namespaced item and DELETES the plaintext file, after which clauth's
/// stored refresh token goes stale.
///
/// This function returns the namespaced service name exactly as CC computes it.
/// Callers that write credentials for a per-session config dir must write to
/// THIS service, not the bare [`SERVICE`], or the session's CC never reads them.
/// The naming rule itself is pure and lives in `claude.rs`
/// (`namespaced_keychain_service`), pinned on every platform; this wrapper is
/// the CANONICALIZE half, which needs the dir to exist — which is why the
/// stale-runtime GC derives a doomed tree's service before it removes the
/// tree, never after.
///
/// The suffix is the first 8 hex chars of the SHA-256 of the canonicalized
/// directory path, matching CC's `sha256(configDir).toString('hex').slice(0, 8)`.
pub(crate) fn keychain_service_for_config_dir(config_dir: &Path) -> Result<String> {
    // Canonicalize: CC resolves symlinks before hashing, and a relative path
    // would produce a different hash than the absolute one CC computes.
    let canonical = crate::canonical::identity(config_dir).with_context(|| {
        format!(
            "failed to canonicalize config dir: {}",
            config_dir.display()
        )
    })?;
    Ok(crate::claude::namespaced_keychain_service(&canonical))
}

#[cfg(test)]
#[path = "../tests/inline/keychain.rs"]
mod tests;
