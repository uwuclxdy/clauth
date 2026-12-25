//! Cross-process serialization of state mutations.
//!
//! All disk writes that touch shared clauth state (profiles.toml, per-profile
//! config/credentials, ~/.claude/settings.json, .credentials.json symlink) run
//! under an exclusive advisory file lock on ~/.clauth/.lock. This stops two
//! concurrent clauth instances from interleaving read-modify-write cycles and
//! losing each other's changes, racing OAuth refresh-token rotations, or
//! clobbering the active-profile symlink.
//!
//! The lock is re-entrant within the same thread so high-level actions
//! (e.g. `switch_profile`) can take the lock and still call helpers that take
//! it themselves without deadlocking. Two different threads of the same process
//! calling `with_state_lock` concurrently are fully serialized — only one
//! executes its closure at a time.
//!
//! Acquiring the cross-process flock is bounded by [`STATE_LOCK_TIMEOUT`]. A
//! blocking flock has no deadline, so a lease-holding fetcher whose rotation path
//! waits on a lock another clauth process holds forever would stall its tick and
//! stand the other instances down with it. The bounded wait is the first defence:
//! one tick returns a [`StateLockTimeout`] the caller retries instead of hanging.
//! A wedge that outlives it is the scheduler lease watchdog's to break — it
//! releases the lease once a tick has completed nothing for its bound (5 min of
//! running time).

use std::cell::Cell;
use std::fs::File;
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::logline::logline;
use crate::profile::clauth_dir;

pub(crate) const LOCK_FILENAME: &str = ".lock";

/// Deadline for taking the cross-process state flock before giving up with a
/// [`StateLockTimeout`]. Sized to sit between two hard bounds: the macOS switch
/// path holds this flock across the `/usr/bin/security` shell-outs (`keychain.rs`),
/// so a shorter deadline would false-timeout a waiter during a legit slow switch;
/// the daemon's 30 s `WATCHDOG_DEADLINE` caps it from above, so a main-loop drain
/// waiting on the flock returns before the watchdog false-aborts. The tick's
/// clamped window bounds every wait its drains' acquisitions take to what
/// that window leaves, so together they never spend more than it. What
/// keeps the first bound from moving is [`SUBPROCESS_BUDGET`], which caps the
/// shell-outs of one hold in aggregate rather than one at a time. On Linux the
/// flock is held across disk reads and writes, plus a 100 ms pause after each
/// of the first two failed reads of a member in `retention::remove`
/// (at most 200 ms per member), so only a genuine wedge ever reaches this
/// deadline.
const STATE_LOCK_TIMEOUT: Duration = Duration::from_secs(25);

/// The flock deadline [`StateLock::acquire`] waits out: [`STATE_LOCK_TIMEOUT`],
/// or a shorter value a test poses a wedge under. The one source of the deadline
/// so a test can shrink the whole wait — the pre-teardown sync legs included —
/// without sleeping 25 s per acquisition. Production never sets the override, so
/// the deadline is [`STATE_LOCK_TIMEOUT`] everywhere outside `cfg(test)`.
pub(crate) fn state_lock_timeout() -> Duration {
    #[cfg(test)]
    if let Some(t) = *STATE_LOCK_TIMEOUT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return t;
    }
    STATE_LOCK_TIMEOUT
}

/// The flock deadline one acquisition waits out: [`state_lock_timeout()`],
/// clamped to what the armed window leaves ONLY when the arming scope opted in
/// via [`SharedSubprocessBudget::arm_clamped`] — the daemon's tick, whose drains'
/// acquisitions must not each spend a full [`STATE_LOCK_TIMEOUT`] on waits, and
/// the start-time carry of a rolling stamp to the live slots. Flock waits spend
/// that window exactly like the keychain shell-outs do, so the second drain is
/// never handed a fresh full timeout once the window is gone. Every other
/// scope (each listed at [`SharedSubprocessBudget::arm`]) arms a budget for
/// its own shell-outs and keeps the full [`state_lock_timeout()`]: a waiter there
/// must survive a legit slow switch's hold, never clamp to its own budget. A
/// clamped acquisition past a spent window is handed zero and fails
/// immediately rather than waiting.
fn flock_wait_deadline() -> Duration {
    if !CLAMP_FLOCK_WAIT.get() {
        return state_lock_timeout();
    }
    match HOLD_DEADLINE.get() {
        Some(deadline) => deadline
            .saturating_duration_since(Instant::now())
            .min(state_lock_timeout()),
        None => state_lock_timeout(),
    }
}

/// Wall-clock ceiling on everything ONE state-lock hold may spend in
/// subprocesses, shared across every call it makes rather than granted per call.
///
/// Only macOS shells out under this lock (`keychain.rs` → `/usr/bin/security`),
/// and a per-call deadline cannot bound a hold: `switch_profile` adopting a first
/// login runs the Keychain mirror TWICE in one acquisition (its
/// `adopt_first_login` relinks the outgoing profile, then the switch relinks the
/// incoming one), each a read plus a write. At a 10 s per-call deadline that hold
/// reached 40 s against the 25 s [`STATE_LOCK_TIMEOUT`] a peer waits out, so a
/// legitimate switch false-timed-out the peer — the outcome that constant exists
/// to prevent. Bounding the shell-outs is what the daemon's own comment prescribed
/// over loosening the deadlines above it.
///
/// 20 s leaves 5 s of [`STATE_LOCK_TIMEOUT`] for the disk work around the
/// shell-outs, which is sub-millisecond. What a shared budget costs, and it is
/// real: the LAST call under a hold gets only what earlier calls left, so a switch
/// whose first mirror burned the budget on a stuck keychain fails loudly where it
/// used to get a fresh deadline and might have finished. That trade is deliberate.
/// A stuck keychain means an unanswered one-time ACL dialog or a locked keychain,
/// both of which fail the switch anyway; the write path is idempotent, so the
/// operator answers the dialog and retries.
///
/// It bounds ONE hold. A scope wider than one hold arms its own
/// [`SharedSubprocessBudget`] instead — the daemon's tick, which drains
/// `pending_switch` and `pending_switch_off` under acquisitions of their own
/// (the switch drain's decision read, any AUTH-1 refresh landing and its hold;
/// the switch-off drain's hold; on macOS a settle that carries a login into
/// its owner's store), arms one there so a tick doing both spends at most 1 ×
/// this against `WATCHDOG_DEADLINE`. The tick's window bounds its flock waits
/// too, not just the shell-outs: each acquisition clamps its wait to what the
/// window leaves (via [`SharedSubprocessBudget::arm_clamped`]), so wedged
/// drains cannot spend a full [`STATE_LOCK_TIMEOUT`] per acquisition on waits
/// in one tick. A budget armed for shell-outs alone (each scope listed at
/// [`SharedSubprocessBudget::arm`]) leaves flock waits at the full
/// [`STATE_LOCK_TIMEOUT`]. An acquisition adopts
/// the wider scope's budget (arm-if-not-armed) rather than replacing it.
pub(crate) const SUBPROCESS_BUDGET: Duration = Duration::from_secs(20);

/// How often [`StateLock::acquire`] re-polls the flock while waiting. Small enough
/// that a freed lock is taken promptly, large enough that the busy-wait costs
/// nothing over a multi-second deadline.
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// The state lock could not be taken within [`STATE_LOCK_TIMEOUT`]: another clauth
/// process is holding `~/.clauth/.lock`. A recoverable, retry-later condition kept
/// as a distinct type (surfaced through `anyhow`) so a caller can `downcast_ref`
/// and retry rather than treat it as a hard error. The scheduler's fetch tick
/// falls back to the disk cache and retries next tick without dropping its
/// usage-fetch lease.
#[derive(Debug)]
pub(crate) struct StateLockTimeout {
    waited: Duration,
}

impl StateLockTimeout {
    /// A pre-built timeout for tests that pin how OTHER modules render this
    /// error (contention, never a permissions fault) without staging a real
    /// cross-process flock wait.
    #[cfg(test)]
    pub(crate) fn stub() -> Self {
        Self {
            waited: STATE_LOCK_TIMEOUT,
        }
    }
}

impl std::fmt::Display for StateLockTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "timed out after {:.0}s acquiring the state lock; another clauth process holds ~/.clauth/.lock",
            self.waited.as_secs_f64()
        )
    }
}

impl std::error::Error for StateLockTimeout {}

// Serializes all threads of this process across the full closure duration.
// The guard is stored in the outermost StateLock and dropped only when that
// StateLock drops, so no second thread can enter while any thread is inside.
static THREAD_LOCK: Mutex<Option<File>> = Mutex::new(None);

// Per-thread reentrancy depth. Non-zero means this thread already holds
// THREAD_LOCK and must not try to re-acquire it (non-reentrant Mutex).
thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

// When this thread's [`SUBPROCESS_BUDGET`] runs out, or None when the thread
// holds no state lock. Set by the WIDEST active scope on the thread — a
// `SharedSubprocessBudget` when one is armed, else the OUTERMOST acquisition —
// so a reentrant hold keeps spending the budget it entered rather than
// resetting it, which is the whole point, since the two mirrors of an adopting
// switch reach the keychain through nested `with_state_lock` frames. An
// acquisition disarms only a budget it armed itself, so a wider scope's
// budget spans the holds that spend it.
thread_local! {
    static HOLD_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

// Whether this thread's flock waits are clamped to the armed window
// (`HOLD_DEADLINE`). Set only by [`SharedSubprocessBudget::arm_clamped`] — the
// daemon's tick, whose two drains must spend the window on waits, and the
// start-time carry of a rolling stamp, which a session start waits behind;
// every other budget scope (each listed at
// [`SharedSubprocessBudget::arm`]) arms a budget for its own shell-outs and
// keeps the full
// `STATE_LOCK_TIMEOUT` for its flock waits. Arm-if-not-armed like the budget.
thread_local! {
    static CLAMP_FLOCK_WAIT: Cell<bool> = const { Cell::new(false) };
}

// Test-only: count of landing/kick holds that TIMED OUT — i.e. waited out the
// bound on a wedged flock. Both a hold under a tick's flag AND a hold handed
// `None` (a dropped flag handoff) increment it, because the increment sits in
// `with_state_lock_flag`, the one entry point every landing/kick hold shares.
// A skip (the flag already set) and an uncontended acquisition count nothing,
// and neither does the `/profile` ride-along's `with_state_lock` wait (not a
// landing/kick hold). Process-global, not thread-local: a tick's landing and
// kick holds run on DIFFERENT threads (the drain and the workers), and the
// one-wait assertion counts them together. Safe from parallel-test pollution
// because every reader holds a `HomeSandbox`, whose `HOME_TEST_LOCK`
// serializes the whole sandbox lifetime.
#[cfg(test)]
pub(crate) static WAITED_ACQUISITIONS: AtomicU64 = AtomicU64::new(0);

/// `base`, clamped to what is left of this thread's armed budget: the state
/// lock's [`SUBPROCESS_BUDGET`], or a [`SharedSubprocessBudget`] a scope armed
/// (`oauth.rs` mirrors a rotation after its lock closure ends, under the
/// landing's own). Returns `base` untouched when neither is armed: no
/// state-flock waiter waits on such a call, and a caller under the rotation guard
/// counts it per call in `runtime::ROTATION_LOCK_TIMEOUT`'s holder sums. An
/// exhausted budget clamps to zero, which the
/// subprocess layer refuses outright rather than spawning: nothing completes in
/// zero time, and the write path hands its payload to the child before the
/// deadline is ever checked.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only the macOS Keychain shells out under this lock; the budget is pinned on every platform"
    )
)]
pub(crate) fn clamp_to_hold_budget(base: Duration) -> Duration {
    match HOLD_DEADLINE.get() {
        Some(deadline) => base.min(deadline.saturating_duration_since(Instant::now())),
        None => base,
    }
}

/// Run `hold`, a state-flock hold taken between two `security` calls of one
/// item's window, off that window's clock: the window, and the walk's sweep cap
/// it is charged to, have as much left after it as before, however long a peer
/// kept the flock. Under a window that bounds flock waits too
/// ([`SharedSubprocessBudget::arm_clamped`]) the hold spends it as any other.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "the only caller is the macOS item collection")
)]
pub(crate) fn off_the_keychain_window<T>(hold: impl FnOnce() -> T) -> T {
    let deadline = HOLD_DEADLINE.get().filter(|_| !CLAMP_FLOCK_WAIT.get());
    let from = Instant::now();
    let out = hold();
    if let Some(deadline) = deadline {
        HOLD_DEADLINE.set(Some(deadline + from.elapsed()));
    }
    out
}

/// Whether this thread holds the state flock right now (any depth).
pub(crate) fn state_lock_held() -> bool {
    DEPTH.get() > 0
}

/// What the widest budget armed on this thread leaves to spend — the window
/// the daemon's tick shares between flock waits and keychain shell-outs.
/// `None` when no budget is armed (an unscoped acquisition has yet to arm its
/// own).
pub(crate) fn armed_budget_remaining() -> Option<Duration> {
    HOLD_DEADLINE
        .get()
        .map(|d| d.saturating_duration_since(Instant::now()))
}

/// The point a scope's Keychain calls begin. A test build records here what
/// the armed window leaves ([`take_keychain_leg_windows`]), so a test pins that
/// no flock wait or token call before this point spent it; a no-op otherwise.
/// [`with_keychain_budget`] and the two direct arms call it (the census's
/// per-orphan delete, and the GC's per-item delete through
/// `runtime::gc_one_pair_synced_with`), so the recorded window is the one the
/// `security` call actually runs under.
pub(crate) fn note_keychain_legs() {
    #[cfg(test)]
    KEYCHAIN_LEG_WINDOWS.with(|w| w.borrow_mut().push(armed_budget_remaining()));
}

/// Run `legs`, a scope's Keychain calls, under one [`SharedSubprocessBudget`]
/// of `budget` armed at this call, or under the window a wider scope already
/// armed ([`SharedSubprocessBudget::arm`] adopts it: the daemon tick's window
/// reaches the landing its switch gate runs). The window is wall-clock from the arm, so
/// a caller reaches this only once every state-flock wait of its own has
/// returned, and `legs` takes no flock.
///
/// A debug build marks the scope on this thread, and an outermost
/// [`StateLock`] acquisition asserts none is open, so a flock wait inside the
/// scope (this call moved up around its caller's own hold, or opened around a
/// caller that takes one) panics wherever a debug test reaches it. The entry
/// asserts the converse, no state-flock hold open on this thread, so the scope
/// opened inside a hold (the `security` calls under the flock) panics too. The
/// GC sweep's per-item delete and the Keychain census's per-orphan delete arm
/// [`SharedSubprocessBudget::arm`] directly, past their own item's state-flock
/// hold rather than through this helper, so neither check covers them; a bare
/// [`SharedSubprocessBudget::arm`] added anywhere else reds the tree-wide site
/// scan in this module's tests instead; one moved within its file keeps the
/// count.
pub(crate) fn with_keychain_budget<T>(budget: Duration, legs: impl FnOnce() -> T) -> T {
    debug_assert!(
        DEPTH.get() == 0,
        "a Keychain budget scope (`lock::with_keychain_budget`) was opened inside a \
         state-flock hold: its `security` calls would run under the flock every peer \
         waits on; open the scope after the hold returns"
    );
    let _budget = SharedSubprocessBudget::arm(budget);
    #[cfg(debug_assertions)]
    let _scope = KeychainScope::open();
    note_keychain_legs();
    legs()
}

// Debug-only per-thread count of open [`with_keychain_budget`] scopes, read by
// [`StateLock::acquire_with_timeout`]'s entry check.
#[cfg(debug_assertions)]
thread_local! {
    static KEYCHAIN_SCOPES: Cell<u32> = const { Cell::new(0) };
}

/// One open [`with_keychain_budget`] scope on this thread; closes on drop, a
/// panic unwind included, so a failed leg leaves no scope behind.
#[cfg(debug_assertions)]
struct KeychainScope;

#[cfg(debug_assertions)]
impl KeychainScope {
    fn open() -> Self {
        KEYCHAIN_SCOPES.set(KEYCHAIN_SCOPES.get().saturating_add(1));
        Self
    }
}

#[cfg(debug_assertions)]
impl Drop for KeychainScope {
    fn drop(&mut self) {
        KEYCHAIN_SCOPES.set(KEYCHAIN_SCOPES.get().saturating_sub(1));
    }
}

// Test-only per-thread record of [`note_keychain_legs`]: the window each
// Keychain leg scope on this thread began with, `None` for an unbudgeted one.
#[cfg(test)]
thread_local! {
    static KEYCHAIN_LEG_WINDOWS: std::cell::RefCell<Vec<Option<Duration>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Drain this thread's [`note_keychain_legs`] record, oldest first.
#[cfg(test)]
pub(crate) fn take_keychain_leg_windows() -> Vec<Option<Duration>> {
    KEYCHAIN_LEG_WINDOWS.with(|w| w.take())
}

// Test-only per-thread counter: increments once per OUTERMOST acquisition, i.e.
// once per real flock wait. What it makes falsifiable is that a batching caller
// takes the flock once for N items rather than N times — the difference between
// one tick risking `STATE_LOCK_TIMEOUT` and one risking N × it. Thread-local, so
// parallel tests cannot pollute each other's count.
#[cfg(test)]
thread_local! {
    pub(crate) static OUTERMOST_ACQUISITIONS: Cell<u64> = const { Cell::new(0) };
}

// Test seam shortening `state_lock_timeout` so a wedge can be posed without a
// real 25 s wait. `None` is the production deadline. Process-wide, not
// thread-local: a tick's landing and kick holds run on DIFFERENT threads (the
// drain, the third-party drain, the kick workers), and a wedge posed under
// the tick's flag must shorten every one of those waits, not just the test
// thread's. Reset by `HomeSandbox` (which serializes the whole suite through
// `HOME_TEST_LOCK`), so a parallel test never sees a leaked override.
#[cfg(test)]
static STATE_LOCK_TIMEOUT_OVERRIDE: Mutex<Option<Duration>> = Mutex::new(None);

/// Set or clear the test-only deadline override. `None` restores
/// [`STATE_LOCK_TIMEOUT`].
#[cfg(test)]
pub(crate) fn set_state_lock_timeout_override(timeout: Option<Duration>) {
    *STATE_LOCK_TIMEOUT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
}

// Test seam shortening the shared window so a spent-window skip is drivable
// without a real 20 s wait. Thread-local, like the lock-timeout override;
// `None` is the production window.
#[cfg(test)]
thread_local! {
    static SUBPROCESS_BUDGET_OVERRIDE: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// The window the daemon's tick arms via
/// [`SharedSubprocessBudget::arm_clamped`], as do the two macOS direct arms —
/// the GC's per-item delete (`runtime::gc_one_pair_synced_with`) and the Keychain
/// census's per-orphan delete (`keychain::census_namespaced_items`) — via
/// [`SharedSubprocessBudget::arm`]: [`SUBPROCESS_BUDGET`], or a shorter value a
/// test poses a spent window under. The one source, so the tick, the two direct
/// arms and their pins read the same number.
pub(crate) fn subprocess_budget() -> Duration {
    #[cfg(test)]
    if let Some(b) = SUBPROCESS_BUDGET_OVERRIDE.with(|c| c.get()) {
        return b;
    }
    SUBPROCESS_BUDGET
}

/// Set or clear the test-only window override. `None` restores
/// [`SUBPROCESS_BUDGET`].
#[cfg(test)]
pub(crate) fn set_subprocess_budget_override(budget: Option<Duration>) {
    SUBPROCESS_BUDGET_OVERRIDE.with(|c| c.set(budget));
}

// The unspent `security` time of the Keychain-collecting walk running on this
// thread. Armed once at a walk's top, spent by the per-item windows that open
// under it ([`SharedSubprocessBudget::arm`]), and cleared by the walk's guard.
thread_local! {
    static SWEEP_LEFT: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// One Keychain-collecting walk's sweep-wide cap on `security` time:
/// `gc_runtime_trees`'s tree walk (the sweep `gc_stale_runtimes` runs),
/// `rescue_profile_trees`'s delete walk and `census_namespaced_items` arm one
/// at their top. Each item's own window
/// ([`SharedSubprocessBudget::arm`]) opens at what the sweep leaves, and its
/// drop charges only the wall time the window actually ran, capped at the
/// window, so the walk's work between items — a tree's rescue, a gate hold —
/// spends none of the cap and a fast item gives its unspent window back. N
/// items that hang `security` therefore cost the walk one
/// [`SUBPROCESS_BUDGET`] window in total, never N, while each item's window
/// still opens past its own state-flock hold.
///
/// Arm-if-not-armed, like the budget it caps: a nested walk (none exists
/// today) adopts the outer cap. Once the cap is spent,
/// [`sweep_window_spent`] holds and each walk leaves its remaining items for a
/// later census.
#[must_use]
pub(crate) struct KeychainSweepBudget {
    // Whether THIS guard armed `SWEEP_LEFT`; a guard that adopted an outer
    // cap clears nothing on drop.
    armed: bool,
}

impl KeychainSweepBudget {
    pub(crate) fn arm() -> Self {
        let armed = SWEEP_LEFT.with(Cell::get).is_none();
        if armed {
            SWEEP_LEFT.with(|left| left.set(Some(subprocess_budget())));
        }
        Self { armed }
    }

    /// Charge the sweep `elapsed` of its `security` time for a call made
    /// outside any item window: the census's one whole-Keychain dump, which
    /// runs before the per-orphan windows open. Capped at one window, so a
    /// walk's other work can never charge the cap into the negative.
    #[cfg_attr(
        not(target_os = "macos"),
        expect(
            dead_code,
            reason = "only the macOS census charges its whole-census dump"
        )
    )]
    pub(crate) fn charge(&self, elapsed: Duration) {
        charge_sweep(elapsed);
    }
}

impl Drop for KeychainSweepBudget {
    fn drop(&mut self) {
        if self.armed {
            SWEEP_LEFT.with(|left| left.set(None));
        }
    }
}

/// Take `elapsed` (capped at one window) off the walk's sweep cap; a no-op
/// with no sweep armed on this thread.
fn charge_sweep(elapsed: Duration) {
    let charged = elapsed.min(subprocess_budget());
    SWEEP_LEFT.with(|left| {
        if let Some(remaining) = left.get() {
            left.set(Some(remaining.saturating_sub(charged)));
        }
    });
}

/// Whether the walk's sweep-wide window is spent: no `security` call may run
/// under it, and the walk leaves its item for a later census. False with no
/// sweep armed, so an item collected outside a walk gets the whole
/// [`subprocess_budget`].
pub(crate) fn sweep_window_spent() -> bool {
    SWEEP_LEFT.with(|left| left.get().is_some_and(|remaining| remaining.is_zero()))
}

/// Zero-sized proof that the current thread holds the cross-process state
/// flock. Only [`with_state_lock`] mints it, handing one to its closure, so a
/// writer of shared state ([`crate::profile::AppState::set_active`],
/// [`crate::profile::Profile::set_credentials`]) can require it in its
/// signature instead of leaving the hold to a comment.
///
/// Deliberately not `Copy` or `Clone`: a copied witness would outlive the
/// hold it proves, keeping the compile-time contract bypassable.
#[derive(Debug)]
pub(crate) struct StateLockHeld(());

#[must_use]
pub(crate) struct StateLock {
    // Non-None only for the outermost acquisition on this thread.
    // Holds THREAD_LOCK for the full closure lifetime; None for reentrant calls.
    _thread_guard: Option<std::sync::MutexGuard<'static, Option<File>>>,
    // Holds the STATE rank in the global lock order — pushed once on the
    // outermost acquisition, popped on its drop. None for reentrant calls so
    // the rank is not double-pushed (it is already held by the outer frame).
    _rank: Option<crate::lockorder::RankGuard>,
    // Whether the outermost acquisition armed `HOLD_DEADLINE` itself. False
    // inside a `SharedSubprocessBudget` scope (that guard owns the budget) and
    // for reentrant frames; only a holder that armed disarms on drop.
    _armed_budget: bool,
}

impl StateLock {
    /// Acquire the state lock, bounding the cross-process flock wait by
    /// [`STATE_LOCK_TIMEOUT`]. A timeout surfaces as a [`StateLockTimeout`].
    pub(crate) fn acquire() -> Result<Self> {
        Self::acquire_with_timeout(flock_wait_deadline())
    }

    /// A section-1 landing or kick hold: the flock wait is the normal
    /// [`state_lock_timeout()`] bound, and once ANY such hold of the tick has
    /// timed out it sets the tick's `timed_out` flag, so the tick's later
    /// landing and kick holds skip the flock and take the timeout path without
    /// waiting. A wait that SUCCEEDS, however long, sets nothing, so an
    /// uncontended tick never drops a landing. The flag is the only state: no
    /// deadline, no `Instant`, no remaining-time arithmetic (cloudy
    /// 2026-10-17). A non-timeout error (an IO fault) sets nothing.
    pub(crate) fn acquire_with_flag(timed_out: &AtomicBool) -> Result<Self> {
        if timed_out.load(Ordering::Relaxed) {
            return Err(anyhow::Error::new(StateLockTimeout {
                waited: Duration::ZERO,
            }));
        }
        Self::acquire_inner(state_lock_timeout(), Some(timed_out))
    }

    /// [`acquire`](Self::acquire) with an explicit flock deadline. Split out so
    /// tests drive the timeout path with a short deadline; production always uses
    /// [`STATE_LOCK_TIMEOUT`].
    pub(crate) fn acquire_with_timeout(timeout: Duration) -> Result<Self> {
        Self::acquire_inner(timeout, None)
    }

    /// The one acquisition body both [`acquire`](Self::acquire) (no flag) and
    /// [`acquire_with_flag`](Self::acquire_with_flag) (the tick's flag) share:
    /// it wins the in-process `THREAD_LOCK`, then takes the flock. With a
    /// flag, it re-reads it after `THREAD_LOCK` is won and before the flock
    /// wait — a hold that queued on `THREAD_LOCK` behind an earlier timed-out
    /// hold must not wait its own full bound — and a flock wait that times out
    /// sets the flag. A skip and an uncontended acquisition count nothing; a
    /// non-timeout error (an IO fault) sets nothing.
    fn acquire_inner(timeout: Duration, timed_out: Option<&AtomicBool>) -> Result<Self> {
        let depth = DEPTH.get();
        if depth > 0 {
            // This thread already holds the mutex — increment depth. A reentrant
            // call never re-touches the flock, so the deadline does not apply.
            #[allow(
                clippy::expect_used,
                reason = "lock depth overflow is a programming error, unrecoverable"
            )]
            DEPTH.set(
                depth
                    .checked_add(1)
                    .expect("clauth state lock depth overflow"),
            );
            return Ok(Self {
                _thread_guard: None,
                _rank: None,
                _armed_budget: false,
            });
        }

        // Before any wait (the thread mutex, then the flock), so a refusal
        // unwinds with nothing taken.
        #[cfg(debug_assertions)]
        debug_assert!(
            KEYCHAIN_SCOPES.get() == 0,
            "a state-flock acquisition started inside a Keychain budget scope \
             (`lock::with_keychain_budget`): its wait spends the window the scope's \
             `security` calls share, so take the flock before the scope opens"
        );

        // Outermost acquisition: block until we own the thread mutex.
        // `THREAD_LOCK` is `static`, so `.lock()` yields `MutexGuard<'static, _>`
        // directly — storable in `StateLock` with no lifetime laundering.
        // Poison recovery: proceed even if a previous holder panicked. This wait
        // is itself unbounded, but its holder is not: the mutex is held only across
        // the bounded flock acquisition below plus the closure (fast disk writes,
        // or a keychain shell-out with its own kill deadline), so a waiter here can
        // never block longer than that.
        let mut guard: std::sync::MutexGuard<'static, Option<File>> = match THREAD_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };

        // Re-read the flag now that this thread owns `THREAD_LOCK`, before the
        // flock wait: the pre-check in `acquire_with_flag` ran before this
        // thread queued on `THREAD_LOCK`, and a concurrent hold may have timed
        // out and set the flag while this one waited to serialize. Skipping
        // here collapses every queued hold of the tick to the one bound the
        // first timed-out hold already spent.
        if let Some(flag) = timed_out
            && flag.load(Ordering::Relaxed)
        {
            return Err(anyhow::Error::new(StateLockTimeout {
                waited: Duration::ZERO,
            }));
        }

        if guard.is_none() {
            let dir = clauth_dir()?;
            crate::profile::mkdir_700(&dir).context("failed to create ~/.clauth")?;
            let file = crate::profile::open_state_file(&dir.join(LOCK_FILENAME))
                .context("failed to open clauth state lock file")?;
            // On timeout `guard` drops here, releasing THREAD_LOCK with the slot
            // still `None` and DEPTH still 0 — a clean unwind, no rank entered.
            if let Err(e) = lock_file_with_timeout(
                &file,
                timeout,
                |waited| {
                    let timed_out = StateLockTimeout { waited };
                    logline!("clauth: {timed_out}");
                    anyhow::Error::new(timed_out)
                },
                "failed to acquire clauth state lock",
            ) {
                if e.downcast_ref::<StateLockTimeout>().is_some()
                    && let Some(flag) = timed_out
                {
                    flag.store(true, Ordering::Relaxed);
                }
                return Err(e);
            }
            *guard = Some(file);
        }

        DEPTH.set(1);
        #[cfg(test)]
        OUTERMOST_ACQUISITIONS.with(|c| c.set(c.get() + 1));

        // Enter the STATE rank on the outermost hold. `config` (rank CONFIG) may
        // already be held — STATE sits inside it; `RankGuard::enter` asserts it.
        let rank = crate::lockorder::RankGuard::enter::<crate::lockorder::rank::State>();

        // Arm the shared subprocess budget for this hold — ARM-IF-NOT-ARMED:
        // a wider scope (`SharedSubprocessBudget`, the daemon's tick) may
        // already hold one, and re-arming here would hand every sequential
        // acquisition inside it a fresh budget, unbounding the very scope the
        // wider armer exists to bound. After the rank guard, which panics on
        // a rank violation: an arm before it would outlive the unwind with no
        // `StateLock` left to disarm it.
        let armed_budget = HOLD_DEADLINE.get().is_none();
        if armed_budget {
            HOLD_DEADLINE.set(Some(Instant::now() + SUBPROCESS_BUDGET));
        }

        Ok(Self {
            _thread_guard: Some(guard),
            _rank: Some(rank),
            _armed_budget: armed_budget,
        })
    }
}

/// Take the exclusive advisory flock on `file`, re-polling every
/// [`LOCK_POLL_INTERVAL`] until it is free or `timeout` elapses. A `WouldBlock`
/// past the deadline returns the caller-built timeout error (the state flock
/// builds and logs a [`StateLockTimeout`]; the `.claude.json` sync lock builds
/// its own); a real IO error propagates as-is under `io_context`.
pub(crate) fn lock_file_with_timeout(
    file: &File,
    timeout: Duration,
    timeout_error: impl FnOnce(Duration) -> anyhow::Error,
    io_context: &'static str,
) -> Result<()> {
    #[cfg(test)]
    flock_wait_park::park_if_armed();
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(timeout_error(timeout));
                }
                std::thread::sleep(LOCK_POLL_INTERVAL.min(deadline - now));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(e).context(io_context);
            }
        }
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        let depth = DEPTH.get();
        let new_depth = depth.saturating_sub(1);
        DEPTH.set(new_depth);

        if new_depth == 0 {
            // Outermost unwind. Clearing the File from the guard closes the fd (releasing the flock for other processes); the thread mutex releases when _thread_guard drops at the end of this fn.
            if let Some(ref mut g) = self._thread_guard {
                **g = None; // close the File → flock released
            }
            // Disarm only the budget THIS hold armed — a wider scope's
            // (`SharedSubprocessBudget`) budget outlives the inner holds that
            // spent it and is cleared by its own guard. Nobody waits on this
            // thread once the flock is free, so the next unscoped hold starts
            // on a full budget. Cleared on a panic unwind too, since Drop runs
            // there — a poisoned lock must not leave a spent budget behind to
            // strangle the recovery path.
            if self._armed_budget {
                HOLD_DEADLINE.set(None);
            }
        }
        // Reentrant calls have _thread_guard = None; nothing extra to do.
    }
}

/// Run `f` while holding the cross-process state lock, handing it the
/// [`StateLockHeld`] witness. Re-entrant within the same thread; serializes
/// concurrent calls from different threads.
pub(crate) fn with_state_lock<T>(f: impl FnOnce(&StateLockHeld) -> Result<T>) -> Result<T> {
    let _guard = StateLock::acquire()?;
    f(&StateLockHeld(()))
}

/// [`with_state_lock`] for a section-1 landing or kick hold, sharing the
/// tick's `timed_out` flag: once any such hold of the tick has timed out, the
/// later holds skip the flock and take the timeout path without waiting. With
/// no flag (a call made outside a tick, e.g. a test) this is the normal
/// [`with_state_lock`] wait.
pub(crate) fn with_state_lock_flag<T>(
    timed_out: Option<&AtomicBool>,
    f: impl FnOnce(&StateLockHeld) -> Result<T>,
) -> Result<T> {
    let acquired = match timed_out {
        Some(flag) => StateLock::acquire_with_flag(flag),
        None => StateLock::acquire(),
    };
    let _guard = match acquired {
        Ok(guard) => guard,
        Err(e) => {
            // Count a real timed-out wait (a skip's `waited` is zero), on both
            // the flagged and the handoff-dropped (`None`) branch — but never
            // the `/profile` ride-along, whose `with_state_lock` wait is a
            // different entry point and must not move the one-wait count.
            if let Some(timeout) = e.downcast_ref::<StateLockTimeout>()
                && timeout.waited > Duration::ZERO
            {
                #[cfg(test)]
                WAITED_ACQUISITIONS.fetch_add(1, Ordering::Relaxed);
            }
            return Err(e);
        }
    };
    f(&StateLockHeld(()))
}

/// One shared budget for a scope WIDER than any single state-lock hold. The
/// daemon's tick needs this: its two drains
/// (`daemon::tick`'s `drain_pending_switch` and `drain_pending_switch_off`)
/// take acquisitions of their own (the switch drain's decision read, any
/// AUTH-1 refresh landing and its hold; the switch-off drain's hold; on macOS
/// a settle's carry into an owner's store), and per-acquisition arming handed
/// a tick draining both a fresh [`SUBPROCESS_BUDGET`] apiece — 40 s of
/// stuck-keychain shell-outs, or a full [`STATE_LOCK_TIMEOUT`] (25 s) flock
/// wait per acquisition, against the daemon's 30 s watchdog, which aborts it
/// mid-switch. Armed once at the
/// top of the scope; every inner acquisition spends what is left of this one
/// and disarms nothing on release ([`StateLock`] only clears a budget it armed
/// itself). The tick also arms via [`SharedSubprocessBudget::arm_clamped`], so
/// its flock waits spend the same window — a spent window hands the next
/// acquisition no wait at all. A scope armed via [`arm`](Self::arm) alone
/// (each listed in its doc) keeps flock waits at the full
/// [`STATE_LOCK_TIMEOUT`].
///
/// Arming is ARM-IF-NOT-ARMED, so a guard taken inside an already-budgeted
/// hold adopts that hold's budget and clears nothing — the ownership chain
/// stays single however the scopes nest. Drop (including a panic unwind)
/// clears what this guard armed, only when this guard armed it.
#[must_use]
pub(crate) struct SharedSubprocessBudget {
    // Whether THIS guard armed `HOLD_DEADLINE`; false when a wider scope
    // already held one, making this guard a no-op.
    _armed_budget: bool,
    // Whether THIS guard armed the flock-wait clamp; false when a wider scope
    // already opted in, or when this scope armed via [`Self::arm`].
    _armed_clamp: bool,
    // The window this guard opened under a walk's sweep cap: drop charges the
    // sweep what the window spent, capped at the window. None when no sweep was
    // armed, or when a wider scope's budget was adopted instead.
    sweep_charge: Option<Duration>,
}

impl SharedSubprocessBudget {
    /// Arm a shared budget of `budget`, or adopt the one already armed on
    /// this thread. Flock waits stay at the full [`STATE_LOCK_TIMEOUT`]: a
    /// scope whose shell-outs the budget bounds (the macOS GC's per-item
    /// delete, the Keychain census's per-orphan delete, a landing's or the
    /// re-stamp leg's Keychain mirror, a swap's item write or sign-out, the
    /// convergence's sign-out, the session seed's write or sign-out and its
    /// retry) must not also shrink its own flock wait, which a legit slow
    /// switch's hold can outlast.
    ///
    /// The window is wall-clock from the arm. A per-item write scope (a
    /// landing's mirror, a swap's item write or sign-out, the convergence's
    /// sign-out, the seed's write or sign-out and its retry) therefore arms past
    /// its flock waits and token calls, never before them
    /// ([`with_keychain_budget`]); the GC delete
    /// (`runtime::gc_one_pair_synced_with`) and the census's per-orphan delete
    /// (`keychain::census_namespaced_items`) arm directly past their own
    /// re-check/gate hold. The daemon tick is the one whole-tick scope: it arms
    /// via [`arm_clamped`](Self::arm_clamped) so its drains spend one window on
    /// flock waits and shell-outs alike. Production passes [`SUBPROCESS_BUDGET`]
    /// or a `runtime` budget; the two direct arms, both macOS, pass
    /// [`subprocess_budget`], so the test override reaches them; tests pass a
    /// short window so the span is assertable without real waits.
    ///
    /// Inside a [`KeychainSweepBudget`] the window also opens at what the
    /// walk's sweep cap leaves, so a sweep's items share one window between
    /// them however many hang; a spent cap arms a zero window, which the
    /// `security` runner refuses before any spawn.
    pub(crate) fn arm(budget: Duration) -> Self {
        let armed_budget = HOLD_DEADLINE.get().is_none();
        let mut sweep_charge = None;
        if armed_budget {
            let window = match SWEEP_LEFT.with(Cell::get) {
                Some(remaining) => {
                    let window = budget.min(remaining);
                    sweep_charge = Some(window);
                    window
                }
                None => budget,
            };
            HOLD_DEADLINE.set(Some(Instant::now() + window));
        }
        Self {
            _armed_budget: armed_budget,
            _armed_clamp: false,
            sweep_charge,
        }
    }

    /// [`arm`](Self::arm), plus clamp flock waits on this thread to what the
    /// window leaves. Two callers. `claude::carry_stamp_to_live_slots` runs
    /// inside a session start: its waits and `security` calls together cost the
    /// start one window, and a peer's hold outlasting it leaves the slot to a
    /// later repair. The daemon's tick: its two drains take
    /// an acquisition each for the switch drain's decision read, any AUTH-1
    /// refresh landing and its hold, and the switch-off drain's hold (on macOS
    /// a settle's carry too), so unclamped each could spend a full
    /// [`STATE_LOCK_TIMEOUT`] against the 30 s `WATCHDOG_DEADLINE`. The
    /// clamp is arm-if-not-armed like the budget, so a nested guard adopts a
    /// wider clamped scope instead of re-arming it.
    pub(crate) fn arm_clamped(budget: Duration) -> Self {
        let armed_budget = HOLD_DEADLINE.get().is_none();
        let armed_clamp = !CLAMP_FLOCK_WAIT.get();
        if armed_budget {
            HOLD_DEADLINE.set(Some(Instant::now() + budget));
        }
        if armed_clamp {
            CLAMP_FLOCK_WAIT.set(true);
        }
        Self {
            _armed_budget: armed_budget,
            _armed_clamp: armed_clamp,
            sweep_charge: None,
        }
    }
}

impl Drop for SharedSubprocessBudget {
    fn drop(&mut self) {
        if let Some(window) = self.sweep_charge {
            let left = armed_budget_remaining().unwrap_or_default();
            charge_sweep(window.saturating_sub(left));
        }
        if self._armed_budget {
            HOLD_DEADLINE.set(None);
        }
        if self._armed_clamp {
            CLAMP_FLOCK_WAIT.set(false);
        }
    }
}

// Test seam parking the next flock wait: a test arms it, then the next thread
// to reach its flock wait signals `parked` and blocks until the test sends on
// `release`. For the state-lock caller (`acquire_inner`) a thread reaches here
// holding the process-wide `THREAD_LOCK`, so a parked waiter keeps `THREAD_LOCK`
// held across its whole (wedged) flock wait — the shape a test needs to order a
// later hold's skip against that waiter by channel, never wall time. Inert
// while unarmed; a dropped `Park` clears an un-consumed arm so one test can
// never leak a park into the next.
#[cfg(test)]
pub(crate) mod flock_wait_park {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender};

    /// A park the test holds: `parked` fires once the armed flock wait reaches
    /// its park point; `release` unblocks it.
    pub(crate) struct Park {
        pub(crate) parked: Receiver<()>,
        pub(crate) release: Sender<()>,
    }

    // The armed park: `release_rx` (handed to the parked thread) and `parked`
    // (handed to the test). `None` while inert.
    static ARMED: Mutex<Option<(Receiver<()>, Sender<()>)>> = Mutex::new(None);

    /// Arm the seam: the next flock wait to reach its park point signals
    /// `parked` and blocks until the test sends on `release`.
    pub(crate) fn arm() -> Park {
        let (release, release_rx) = std::sync::mpsc::channel();
        let (parked, parked_rx) = std::sync::mpsc::channel();
        let mut armed = ARMED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(armed.is_none(), "a flock-wait park is already armed");
        *armed = Some((release_rx, parked));
        Park {
            parked: parked_rx,
            release,
        }
    }

    /// The park point, called at the top of every flock wait. With a park
    /// armed, signals `parked` then blocks until released.
    pub(crate) fn park_if_armed() {
        let (release_rx, parked) = match ARMED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            Some(armed) => armed,
            None => return,
        };
        let _ = parked.send(());
        let _ = release_rx.recv();
    }

    impl Drop for Park {
        fn drop(&mut self) {
            ARMED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
        }
    }
}

#[cfg(test)]
#[path = "../tests/inline/lock.rs"]
mod tests;
