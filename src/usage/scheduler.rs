use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use crate::daemon::LeaseTicket;
use crate::lockorder::{RankedMutex, rank};
use crate::logline::logline;
use crate::oauth::RefreshError;
use crate::providers::ThirdPartyStats;

use super::claude_reset;
use super::fetch::{
    ANTHROPIC_ORIGIN, FetchError, LimitResets, PlanInfo, RequestClock, UsageInfo, UsageWindow,
    await_request_slot, awake_now, body_plan_verdict, epoch_secs_to_iso, fetch_raw, five_hour_live,
    humanize_duration, iso_to_epoch_secs, now_epoch_secs, now_ms, usage_endpoint,
    watch_request_slots, windows_maxed,
};
use crate::harness::Harness;
use crate::oauth::KickRateLimit;
use crate::profile::ProfileName;
use crate::profile_cache::{
    KICK_BLOCK_CACHE_FILE, LIMIT_RESETS_FILE, THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE,
    load_profile_cache, profile_cache_mtime_ms, remove_profile_cache, write_profile_cache_for,
};
use serde::{Deserialize, Serialize};

/// Scheduler wake interval. Network work only fires for profiles whose cadence has elapsed.
const TICK_INTERVAL: Duration = Duration::from_secs(1);

/// How long a tick waits on one fan-out worker's outcome before it leaves the
/// worker running and, on a leg that owns a status row, marks its account
/// Failed, counted from the worker's last request slot. It stays above
/// [`crate::runtime::FETCH_LEG_HOLD`], the longest a healthy leg holds the
/// ROTATION lock — the bound the const assert below pins — so a slow but
/// bounded rotation lands instead of reading Failed with its reading dropped.
/// A leg that also waits out a peer's state flock
/// (`crate::lock::state_lock_timeout`, 25 s in production, on top of that
/// bound) can still read late while healthy, and its reading is dropped.
const TICK_FETCH_DEADLINE: Duration = Duration::from_secs(90);

const _: () = assert!(
    TICK_FETCH_DEADLINE.as_nanos() > crate::runtime::FETCH_LEG_HOLD.as_nanos(),
    "the tick fetch deadline must outlast a healthy fetch leg"
);

/// The per-worker wait [`TICK_FETCH_DEADLINE`] sets, or a shorter value a test
/// poses a hung worker under. Production never sets the override.
pub(crate) fn tick_fetch_deadline() -> Duration {
    #[cfg(test)]
    if let Some(t) = *TICK_FETCH_DEADLINE_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return t;
    }
    TICK_FETCH_DEADLINE
}

// Process-global, not thread-local: the drains run on the tick's leg threads.
// Reset by `HomeSandbox`, which serializes every test that sets it.
#[cfg(test)]
static TICK_FETCH_DEADLINE_OVERRIDE: std::sync::Mutex<Option<Duration>> =
    std::sync::Mutex::new(None);

/// Set or clear the test-only deadline override. `None` restores
/// [`TICK_FETCH_DEADLINE`].
#[cfg(test)]
pub(crate) fn set_tick_fetch_deadline_override(deadline: Option<Duration>) {
    *TICK_FETCH_DEADLINE_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = deadline;
}

/// The bound a posed worker waits for its fetch to reach its hang.
#[cfg(test)]
const HUNG_FETCH_HANG_BOUND: Duration = Duration::from_secs(30);

/// What a test poses for its hung fetches: the account names whose fetch
/// must reach its hang, how many of them did, and when the last one did.
#[cfg(test)]
struct HungFetchPose {
    names: Vec<String>,
    reached: usize,
    last_reached: Option<Instant>,
}

// Process-global like the deadline override, for the same reason, and cleared
// by `HomeSandbox`.
#[cfg(test)]
static HUNG_FETCH_POSE: std::sync::Mutex<Option<HungFetchPose>> = std::sync::Mutex::new(None);

/// Set the accounts whose fetch hangs, or clear the pose with `None`. Until
/// the last of them reaches its hang, no short deadline counts. A pose that
/// names no account lasts until a request queues ([`note_request_queued`]).
#[cfg(test)]
pub(crate) fn set_hung_fetch_pose(names: Option<&[&str]>) {
    *HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = names.map(|names| HungFetchPose {
        names: names.iter().map(|name| (*name).to_string()).collect(),
        reached: 0,
        last_reached: None,
    });
}

/// Report that one posed fetch reached the point where it hangs.
#[cfg(test)]
pub(crate) fn note_hung_fetch_reached() {
    let mut pose = HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(pose) = pose.as_mut() else {
        return;
    };
    if pose.reached < pose.names.len() {
        pose.reached += 1;
        pose.last_reached = (pose.reached == pose.names.len()).then(Instant::now);
    }
}

/// End a pose that names no account: a request is booked behind its host's
/// spacing and about to sleep there, so from here only its request clock keeps
/// the drain off it.
#[cfg(test)]
pub(super) fn note_request_queued() {
    let mut pose = HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pose.as_ref().is_some_and(|pose| pose.names.is_empty()) {
        *pose = None;
    }
}

/// Assert every posed account hung and return the moment the last one did.
#[cfg(test)]
pub(crate) fn assert_hung_fetch_pose_reached() -> Instant {
    let pose = HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pose = pose.as_ref().expect("a hung fetch pose is set");
    assert!(
        pose.reached == pose.names.len(),
        "only {} of the fetches posed as hung reached their hang: {:?}",
        pose.reached,
        pose.names,
    );
    pose.last_reached
        .expect("a reached pose recorded its moment")
}

/// How often the fetch-lease holder re-trims the usage-history logs to their
/// retention window. Coarse on purpose: the trim is a full read + rewrite per
/// profile, and the window it enforces is measured in days.
const HISTORY_PRUNE_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;

/// Hard ceiling on a server-provided `retry-after` so a bogus huge value
/// can't starve a profile's refresh slot: a hint up to this value is honored
/// verbatim, a wider one is shortened to it. It no longer bounds the widest
/// non-hint gap — the #74 degraded floor ([`DEGRADED_GAP_CEILING_MS`]) does —
/// so `profile_json::MAX_LIVE_REFRESH_GAP_MS` derives from the ceiling
/// interval instead.
pub(crate) const MAX_RETRY_AFTER_MS: u64 = 15 * 60 * 1000;

/// How long a reading stays trustworthy while `/usage` polls keep being
/// refused, counted from the later of the reading and the streak's first
/// refusal (#193, [`reading_is_stale_under_refusals`]), and how long an account
/// is in use before any dead channel counts against it
/// ([`reading_dead_names`]).
const READING_DEAD_AFTER_MS: u64 = 15 * 60 * 1000;

/// Longest gap a degraded fetch can leave to a NON-TERMINAL profile's next poll
/// (#74): the 5-minute floor every backoff ladder and the generic rescan clamp
/// their GAP to, `max(interval_ms, this)` at each site. A server-provided
/// `retry-after` hint stays honored to [`MAX_RETRY_AFTER_MS`] — an endpoint
/// that NAMES its recovery time outranks the ladder, and only a hint beyond
/// the 15min clamp is shortened, never one under it. Terminal credentials
/// (`AuthExpired` — dead api key; `ConsoleExpired` — lapsed console) stop
/// outright instead.
pub(crate) const DEGRADED_GAP_CEILING_MS: u64 = 5 * 60 * 1000;

/// Base extra backoff applied after a 429 that carries no usable `retry-after`:
/// the first such 429 lands the next slot one interval + this far out. Successive
/// 429s multiply it by [`RATE_LIMIT_BACKOFF_FACTOR`]; a server-provided
/// `retry-after` overrides the whole ladder.
const RATE_LIMIT_MIN_BACKOFF_MS: u64 = 10_000;

/// Per-consecutive-429 multiplier on [`RATE_LIMIT_MIN_BACKOFF_MS`] when the
/// server gives no usable `retry-after`: streak 1 → 10s, 2 → 30s, 3 → 90s.
/// Callers cap the tail: the fetch deferrals clamp to the #74 floor and the
/// kick block to [`MAX_RETRY_AFTER_MS`]. Stops a sustained rate limit from
/// being re-hit every cadence; the streak resets on the next live fetch.
const RATE_LIMIT_BACKOFF_FACTOR: u64 = 3;

/// Last streak level at which the ACTIVE profile's 429 ladder stays capped at
/// 2× cadence ([`next_slot_deferral`]); deeper streaks release to the full
/// drain ladder. The bound exists because the `/usage` throttle is per-account
/// on requests to `/usage` itself and counts REJECTED polls (the #30
/// learning) — a cap with no release would keep re-filling that window for as
/// long as a genuine storm lasts. At the default 90s cadence this bound buys
/// ~6 dense probes (≈3 min apart) over the storm's first quarter hour — enough
/// to re-discover a recovered endpoint fast — before conceding to the ladder.
pub(crate) const ACTIVE_CAP_MAX_STREAK: u32 = 6;

/// Grace added past a 5h window's `resets_at` before the anchored post-reset
/// poll fires. Anthropic's `/usage` can briefly lag the reset instant, so polling
/// exactly at the boundary risks reading the pre-reset (still-100%) body. A single
/// anchor, no retry loop — residual staleness beyond this grace is covered at
/// render time (the `(now)` reset chip), not here.
const RESET_ANCHOR_GRACE_MS: u64 = 15_000;

/// Wall-clock instant in epoch-milliseconds. Distinct from [`IntervalMs`] so
/// instants and spans can't be confused. `#[repr(transparent)]` keeps layout
/// identical to the persisted `u64` in any `HashMap<String, u64>`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) struct EpochMs(u64);

/// Span of time in milliseconds. Distinct from [`EpochMs`] so "instant" and
/// "span" can't be mixed up. `#[repr(transparent)]` for `u64` layout identity.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) struct IntervalMs(u64);

impl EpochMs {
    pub(crate) const fn from_millis(ms: u64) -> Self {
        Self(ms)
    }

    pub(crate) const fn as_millis(self) -> u64 {
        self.0
    }

    /// Instant `interval` after this one, saturating.
    pub(crate) const fn saturating_add(self, interval: IntervalMs) -> EpochMs {
        EpochMs(self.0.saturating_add(interval.0))
    }
}

impl IntervalMs {
    pub(crate) const fn from_millis(ms: u64) -> Self {
        Self(ms)
    }

    pub(crate) const fn as_millis(self) -> u64 {
        self.0
    }
}

/// A profile's stamped next-fetch deadline: the due instant plus the ladder
/// deferral baked into it at the stamp site. `ladder_ms` is what
/// [`next_slot_deferral`] returned (the 429 ladder, or the hint when one won),
/// so `partition_due` clamps the composed deferral against the TRUE baked value
/// rather than re-deriving it from the live streak. A bootstrap stamp or a
/// non-429 stamp records 0; a hint on the third-party leg records its defer but
/// the third-party backoff is 0, so the clamp stays an identity there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct FetchStamp {
    pub(crate) due: EpochMs,
    pub(crate) ladder_ms: u64,
}

impl FetchStamp {
    /// A stamp carrying no baked ladder (bootstrap at cache mtime, a non-429
    /// fetch, or a plain now).
    pub(crate) const fn at(due: EpochMs) -> Self {
        Self { due, ladder_ms: 0 }
    }

    /// The due instant in epoch-ms. The stamp's only externally meaningful
    /// value; `ladder_ms` exists for the partition clamp alone.
    pub(crate) const fn as_millis(self) -> u64 {
        self.due.as_millis()
    }
}

pub(crate) type UsageStore = Arc<RankedMutex<HashMap<String, UsageInfo>, rank::UsageStore>>;
pub(crate) type StatusStore = Arc<RankedMutex<HashMap<String, FetchStatus>, rank::UsageStatus>>;
pub(crate) type TokenList = Arc<RankedMutex<Vec<TokenEntry>, rank::Tokens>>;

/// Which fetch leg a stamp or countdown belongs to. One profile can be both an
/// OAuth identity and a third-party provider, and the two legs fetch
/// concurrently, so a name alone can no longer key the shared cadence stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FetchLeg {
    OAuth,
    ThirdParty,
    /// The codex usage leg. No claude display profile maps to it — codex
    /// accounts are never claude config profiles — so the leg reads it through
    /// the activity state's late count alone, and stamps no countdown.
    Codex,
    /// The claude banked-reset side read. It reads the poll's endpoint but owns
    /// none of the poll's rows: its late count is what keeps a second read off
    /// an account, and the poll's own leg never sees it.
    ClaudeResets,
    /// The codex banked-reset side read: the twin of [`Self::ClaudeResets`] on
    /// the codex roster, reading the credit-list endpoint. Owns no status row,
    /// fetch mark or countdown either, and no codex display profile maps to it.
    CodexResets,
}

impl FetchLeg {
    /// The fetch leg whose cache supplies this profile's displayed figures.
    pub(crate) fn for_profile(profile: &crate::profile::Profile) -> Self {
        if profile.usage_cache_is_third_party() {
            Self::ThirdParty
        } else {
            Self::OAuth
        }
    }

    /// Build the key this leg stores under for `name`.
    pub(crate) fn key(self, name: ProfileName) -> LegKey {
        LegKey { leg: self, name }
    }
}

/// Key for the stores both fetch legs share ([`LastFetchedAt`],
/// [`NextRefreshPerProfile`]): the leg plus the profile name. A hybrid profile
/// appears once per leg, so a bare name would let the two legs overwrite each
/// other's stamp and countdown.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct LegKey {
    pub(crate) leg: FetchLeg,
    pub(crate) name: ProfileName,
}

/// Per-profile stamp of the last fetch attempt (cadence gating): the due instant
/// plus the ladder deferral baked into it.
pub(crate) type LastFetchedAt = Arc<RankedMutex<HashMap<LegKey, FetchStamp>, rank::LastFetched>>;

/// One profile's poll-health record. The two counters both ladder off
/// [`rate_limit_backoff_ms`] and clear on the next live fetch, but they stay
/// separate counters because every other reader means only one of them: a 429
/// streak feeds [`is_stuck_rate_limited`], the auto-switch freshness bypass and
/// `status.json`'s `stale`, none of which a refresh failure may claim. The mark
/// beside them is no counter: it is set by an attempt this instance sends — a
/// `/usage` fetch, a token rotation or a usage probe answer other than the
/// organization refusal — that serves no live body. A live body or a stand-down
/// tick clears it; an organization refusal neither sets nor clears it, the
/// `/profile` identity request never counts, and it ladders nothing.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct StreakCounts {
    /// Consecutive 429s from `/usage`.
    pub(crate) rate_limit: u32,
    /// Monotonic instant of the running 429 streak's first refusal; cleared
    /// with the count and by a stand-down tick, so a refusal run this process
    /// handed over with the fetch lease starts anew when retaken.
    pub(crate) rate_limit_since: Option<Instant>,
    /// Consecutive token refreshes the endpoint rejected WITHOUT confirming the
    /// token is dead ([`crate::oauth::RefreshError::Transient`]). A confirmed
    /// dead token quarantines instead and carries its own, wider backoff.
    pub(crate) refresh_fail: u32,
    /// Set by an attempt this instance sends for this account — a `/usage`
    /// fetch, a token rotation or a usage probe answer other than the
    /// organization refusal — that serves no live body. Cleared by the next live
    /// body and by a stand-down tick; an organization refusal neither sets nor
    /// clears it, and the `/profile` identity request never counts. Not a ladder
    /// axis: the usage pane's skipped-spent guard reads it so a failed fetch
    /// keeps its `Cached` pill where a seeded `Cached` (a boot seed, a
    /// stand-down hydrate) falls through to `[ spent ]`.
    pub(crate) last_fetch_failed: bool,
}

/// Per-profile poll-health streaks, driving exponential backoff in
/// [`apply_outcome`] and [`partition_due`]. Reset on the next live fetch.
pub(crate) type PollStreaks = Arc<RankedMutex<HashMap<String, StreakCounts>, rank::PollStreak>>;

/// One profile's live kick-429 block: the messages endpoint is rejecting the
/// 5h auto-start kick. Deliberately NOT a [`StreakCounts`] axis — those clear
/// on the next live `/usage` body, but `/usage` stays 200 straight through a
/// messages-limiter outage (observed 2026-07-15), so only a kick outcome may
/// clear this. Persisted per profile ([`KICK_BLOCK_CACHE_FILE`]) so a standdown
/// TUI mirrors the fetching instance and a restart doesn't forget a live block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KickBlock {
    /// Consecutive kick 429s.
    pub(crate) streak: u32,
    /// The limiter said `unified-status: rejected` — the account-level hard
    /// rejection that also gates the fallback auto-switch, not a burst 429.
    pub(crate) rejected: bool,
    /// Advertised retry ceiling (epoch secs). Upper bound only — the limiter
    /// has relented 2.4h before its own reset — so retries decay toward it
    /// instead of sleeping until it.
    pub(crate) until: Option<i64>,
    /// Next allowed kick attempt (epoch secs): `min(now + ladder, until)`.
    pub(crate) next_retry: i64,
}

/// Per-profile kick-429 blocks. Same leaf discipline as [`PollStreaks`]:
/// read/copied alone, released before any other lock, file IO outside the guard.
pub(crate) type KickBlocks = Arc<RankedMutex<HashMap<String, KickBlock>, rank::KickBlockState>>;

/// Profiles owed one weekly-reset re-test kick: their fresh usage body just
/// showed the aggregate 7d window roll over while it had been pinned at the
/// hard cap (see [`weekly_reset_pending`]). In-memory only — a process death
/// between the rollover and the kick loses the re-test until the next
/// rollover (the rolled-over body is persisted in the same call, so nothing
/// re-observes the crossing), and the standing re-test leg (`has_block`)
/// continues the retry only where a block already stands.
/// Leaf like [`KickBlocks`].
pub(crate) type WeeklyResetKicks = Arc<RankedMutex<HashSet<ProfileName>, rank::WeeklyResetKicks>>;

/// Names pushed here after a successful token rotation bypass the cadence on the next tick.
pub(crate) type RefetchQueue = Arc<RankedMutex<HashSet<String>, rank::RefetchQueue>>;

/// One queued auto-switch decision: the target plus, when the switch-away was
/// prompted by the active's api key being rejected, the active's name and the
/// broken-mark fingerprint recorded at queue time. The cause rides the record so
/// dispatch revalidates the decision itself instead of inferring intent from the
/// ambient broken map — a stale mark left beside a since-converted/re-keyed name
/// must not drop an ordinary exhaustion switch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PendingSwitchTarget {
    pub(crate) target: String,
    /// `(active name, recorded fingerprint)` set only when the active's key
    /// rejection caused this switch-away.
    pub(crate) key_rejected_cause: Option<(String, u64)>,
}

/// Auto-switch targets posted by the scheduler when the active profile crosses its threshold.
/// Set (not Vec) so duplicate enqueues collapse. Drained by `on_tick`, which dispatches a switch worker.
pub(crate) type PendingSwitch = Arc<RankedMutex<HashSet<PendingSwitchTarget>, rank::PendingSwitch>>;

/// Set true when wrap-off mode finds the entire chain exhausted (no sink below 100%).
/// Drained by `on_tick` to turn off all accounts. Bool because switch-off is a global act.
pub(crate) type PendingSwitchOff = Arc<RankedMutex<bool, rank::PendingSwitchOff>>;

/// Snapshot of one profile's OAuth identity used by the refresher.
#[derive(Clone)]
pub(crate) struct TokenEntry {
    pub(crate) name: ProfileName,
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    /// Opted into auto-start: the periodic tick opens a 5h window for this
    /// profile (kick) before fetching usage whenever its last-known window lapsed.
    pub(crate) auto_start: bool,
    /// Epoch-ms the access token expires at, when known. Gates the kick's
    /// rotate-on-429 to clock-expired tokens only.
    pub(crate) access_expires_at: Option<i64>,
    /// Persisted `auth_broken` quarantine at snapshot time; widens the poll
    /// cadence to the [`DEGRADED_GAP_CEILING_MS`] floor while set.
    pub(crate) auth_broken: bool,
    /// Elected by [`tick`] before the fan-out: this profile is the one queue
    /// member allowed to OPEN a 5h window this tick (`usage::auto_start_queue`). Decided
    /// centrally because [`fetch_oauth_due_with`] runs one worker per profile,
    /// and two workers reading the queue anchor in the same tick would both kick.
    ///
    /// `true` from [`collect_tokens`], which builds the snapshot rather than the
    /// work-list: a caller with no queue (the single-shot paths) must not have
    /// its kick silently suppressed. Only `tick` narrows it.
    pub(crate) may_open_window: bool,
    /// The OAuth identity captured WITH the token, off the same profile read, so
    /// a landing compares the credential the entry was built under against the
    /// stored one — never a snapshot read that a reload could move ahead of the
    /// token list. The rotated-pair sync refreshes the stored-token digest when
    /// it moves the pair.
    pub(crate) oauth_identity: crate::usage::OAuthIdentity,
    /// The `(name, OAuth)` epoch captured at the tick's partition (the token-list
    /// clone), so a change site landing between the clone and the worker start
    /// still reads as "moved" in section 2 and the old credential's landing never
    /// stamps cadence. Stamped here, never at build time — each tick re-captures
    /// it, so a post-change entry stamps the new credential's cadence on the
    /// next tick.
    pub(crate) epoch_at_spawn: u64,
}

/// Snapshot of one third-party profile identity used by the refresher.
#[derive(Clone)]
pub(crate) struct ThirdPartyEntry {
    pub(crate) name: ProfileName,
    pub(crate) target: crate::providers::ThirdPartyTarget,
    /// Empty for a provider whose usage surface doesn't read one (Alibaba,
    /// whose quota runs on the console session in `target`).
    pub(crate) api_key: String,
    /// The step-3 usage identity this entry would fetch under (provider plus what
    /// the fetch sends), captured at build so a landing compares it against the
    /// stored identity — never the suppression fingerprint, which hashes the same
    /// fields in a different encoding.
    pub(crate) identity: Option<u64>,
    /// The `(name, ThirdParty)` epoch captured at the tick's partition (the
    /// entry-list clone), so a change site landing between the clone and the
    /// worker start still reads as "moved" in section 2 (same rule as
    /// [`TokenEntry::epoch_at_spawn`]).
    pub(crate) epoch_at_spawn: u64,
}

impl ThirdPartyEntry {
    /// Fingerprint of the credential this entry would fetch with.
    ///
    /// Session suppression is keyed on it, which is what makes a re-login
    /// observable to a HEADLESS daemon: the daemon inserts nothing into
    /// `refetch_queue` (only the TUI's manual refresh does), so a suppressed
    /// name recorded by name alone stayed suppressed until the process
    /// restarted — even after `daemon::tick::rebuild_tokens` had already
    /// rebuilt this entry from the reloaded config with the new credential.
    /// Comparing fingerprints re-admits it the moment the credential on disk
    /// differs from the one the suppression was recorded under, and never on a
    /// schedule.
    ///
    /// A hash rather than the value, so no second copy of a live secret exists —
    /// which matters because this value is also PERSISTED, as the key of the
    /// dead-credential record the daemonless surfaces read
    /// (`profile_cache::THIRD_PARTY_AUTH_FILE`). Persistence is why it is
    /// SHA-256 over an explicit encoding rather than `DefaultHasher` over
    /// `Hash`: neither of those is stable across toolchain versions, and a
    /// fingerprint that silently changed under a rebuild would retire every
    /// record on disk. Changing this encoding has the same effect, so treat it
    /// as a format. A collision costs one profile one extra suppressed cadence.
    pub(crate) fn credential_fingerprint(&self) -> u64 {
        use sha2::{Digest as _, Sha256};
        let mut hasher = Sha256::new();
        crate::usage::hash_field(&mut hasher, self.api_key.as_bytes());
        match &self.target {
            crate::providers::ThirdPartyTarget::Known { provider, console } => {
                crate::usage::hash_field(&mut hasher, b"known");
                crate::usage::hash_field(&mut hasher, crate::usage::provider_bytes(*provider));
                match console {
                    Some(c) => {
                        crate::usage::hash_field(&mut hasher, b"console");
                        crate::usage::hash_field(&mut hasher, c.token.as_bytes());
                        crate::usage::hash_field(&mut hasher, c.site.as_str().as_bytes());
                        crate::usage::hash_field(&mut hasher, c.region.as_bytes());
                    }
                    None => crate::usage::hash_field(&mut hasher, b"no-console"),
                }
            }
            crate::providers::ThirdPartyTarget::Generic { base_url } => {
                crate::usage::hash_field(&mut hasher, b"generic");
                crate::usage::hash_field(&mut hasher, base_url.as_bytes());
            }
            crate::providers::ThirdPartyTarget::Proxy {
                service, account, ..
            } => {
                crate::usage::hash_field(&mut hasher, b"proxy");
                crate::usage::hash_field(&mut hasher, service.as_str().as_bytes());
                crate::usage::hash_field(&mut hasher, account.as_bytes());
            }
            crate::providers::ThirdPartyTarget::ProxyPool { service, .. } => {
                crate::usage::hash_field(&mut hasher, b"proxy-pool");
                crate::usage::hash_field(&mut hasher, service.as_str().as_bytes());
            }
        }
        let digest = hasher.finalize();
        let mut head = [0u8; 8];
        head.copy_from_slice(&digest[..8]);
        u64::from_le_bytes(head)
    }

    /// The dead-key fingerprint ([`crate::usage::inference_key_fingerprint`])
    /// of the api key this entry's fetch authenticates with, or `None` where
    /// the usage surface never reads the key (Alibaba's console-only quota):
    /// only a fetch that sent the key can prove it dead or alive.
    pub(crate) fn fetch_key_fingerprint(&self) -> Option<u64> {
        match &self.target {
            crate::providers::ThirdPartyTarget::Known {
                provider: crate::providers::Provider::Alibaba,
                ..
            } => None,
            // The proxy reads authenticate with clauth's admin token: the
            // profile's key never rides them.
            crate::providers::ThirdPartyTarget::Proxy { .. }
            | crate::providers::ThirdPartyTarget::ProxyPool { .. } => None,
            crate::providers::ThirdPartyTarget::Known { .. }
            | crate::providers::ThirdPartyTarget::Generic { .. } => {
                crate::usage::inference_key_fingerprint(Some(&self.api_key), None)
            }
        }
    }
}

/// Profile-name accessor shared by the OAuth and third-party entry types so
/// `partition_due` / `merge_forced` run identically over both.
trait NamedEntry {
    fn name(&self) -> &str;
    /// The fetch leg this entry belongs to; routes its stamp and countdown to
    /// the right [`LegKey`] side of the shared stores.
    fn leg(&self) -> FetchLeg;
    /// The key this entry's stamp and countdown live under.
    fn key(&self) -> LegKey {
        LegKey {
            leg: self.leg(),
            name: ProfileName::from(self.name()),
        }
    }
    /// Widen-only extra deferral added to the fixed cadence at partition time.
    /// Zero for everything but a quarantined or refresh-failing OAuth profile;
    /// clamped to the #74 degraded floor ([`degraded_extra`]).
    fn poll_backoff_ms(&self, streaks: StreakCounts, interval_ms: u64) -> u64 {
        let _ = (streaks, interval_ms);
        0
    }
    /// The cadence this entry is due at: the leg's interval, unless the entry
    /// carries one of its own.
    fn interval_ms(&self, leg_interval_ms: u64) -> u64 {
        leg_interval_ms
    }
}

impl NamedEntry for TokenEntry {
    fn name(&self) -> &str {
        &self.name
    }

    fn leg(&self) -> FetchLeg {
        FetchLeg::OAuth
    }

    fn poll_backoff_ms(&self, streaks: StreakCounts, interval_ms: u64) -> u64 {
        if self.auth_broken {
            // The flagged poll can't refresh (`fetch_with_rotation` bails before
            // spending the dead pair), so its cadence stretches to the full
            // degraded floor (a ceiling-sized raw extra reduces to exactly
            // `max(interval, CEILING) - interval`). The poll stays a (slow)
            // recovery path — adopt/carry/login still run and lift the flag —
            // rather than being excluded outright, and the deferral is computed
            // live from the flag, never baked into the `last_fetched` stamp, so
            // a lift snaps the cadence back on the very next tick.
            return degraded_extra(interval_ms, DEGRADED_GAP_CEILING_MS);
        }
        // A run of transient refresh failures climbs the same curve a 429 run
        // does, clamped to the same floor. Without it the one failure mode that
        // can hit EVERY profile at once — clauth's own request shape drifting,
        // which never quarantines because the endpoint never confirmed a dead
        // token — re-hits the token endpoint at full cadence indefinitely.
        if streaks.refresh_fail == 0 {
            return 0;
        }
        degraded_extra(interval_ms, rate_limit_backoff_ms(streaks.refresh_fail))
    }
}

impl NamedEntry for ThirdPartyEntry {
    fn name(&self) -> &str {
        &self.name
    }

    fn leg(&self) -> FetchLeg {
        FetchLeg::ThirdParty
    }
}

pub(crate) type ThirdPartyList = Arc<RankedMutex<Vec<ThirdPartyEntry>, rank::ThirdParty>>;
pub(crate) type ThirdPartyUsageStore =
    Arc<RankedMutex<HashMap<String, ThirdPartyStats>, rank::ThirdPartyUsageStore>>;
pub(crate) type ThirdPartyStatusStore =
    Arc<RankedMutex<HashMap<String, FetchStatus>, rank::ThirdPartyStatus>>;
/// Per-profile consecutive provider-429 streak, the third-party analogue of the
/// OAuth [`PollStreaks`] `rate_limit` axis. A live body clears it, a provider
/// 429 bumps it, and every other outcome leaves it untouched (a dead credential
/// [`FetchStatus::AuthExpired`] is not a dead channel, and a transient blip must
/// not drop the ramp) — the same shape [`update_streaks`] keeps for the OAuth
/// axis. Only the third-party leg writes it; the stuck decision
/// ([`reading_is_actionable`] / [`reading_dead_names`]), the status feed, and
/// the TUI Usage row read it.
pub(crate) type ThirdPartyStreaks = Arc<RankedMutex<HashMap<String, u32>, rank::ThirdPartyStreak>>;
/// Members whose dead login the server refused — an api KEY its provider
/// rejected, or a setup token the usage probe found refused: the credential
/// their sessions spend — treated as auth-broken by the chain walks (like an
/// OAuth [`AppState::auth_broken`] member). Keyed by the credential fingerprint
/// it failed under ([`dead_login_fingerprint`]), the same shape
/// [`SuppressedAuthExpiredStore`] uses, so a deleted, converted, re-keyed or
/// re-minted profile drops out at once (a reader keeps a name only while its
/// CURRENT config profile carries the recorded fingerprint, intersected under
/// one config snapshot). Live, with a durable twin (`profile_cache::DEAD_KEY_FILE`
/// for a key, `profile_cache::THIRD_PARTY_AUTH_FILE` for a setup token): a name
/// enters when a fetch or probe is refused; a fetch's live body lifts it, and
/// so does any probe answer other than a refusal (see `KeyVerdictUpdate`,
/// `note_probe_verdict`). A lapsed Alibaba console session is NOT this — its
/// api key still serves, only its usage reading is blind. Written/cleared by
/// the third-party and probe legs; the other writers are the durable twin's
/// seed ([`seed_dead_logins`] at either process's construction and on every
/// reload, add-only, still fingerprint-intersected at every read), its
/// replacing [`reseed_dead_logins`] on the first tick under a lease this
/// process took, and the stat-gated re-sync the TUI (once a second) and the
/// daemon (every tick) both run ([`crate::usage::sync_dead_logins`]), which
/// inserts the names the durable record matches and removes the ones it no
/// longer does; read by the scans, the TUI/daemon key-rejected helpers (chain
/// walks and day notices), and both switch drains.
pub(crate) type ThirdPartyBroken = Arc<RankedMutex<HashMap<String, u64>, rank::ThirdPartyBroken>>;

/// Members whose stored login read [`crate::profile::StoredLogin::Unknown`] at
/// the last drain, so the auto-switch walk passes over them until their store
/// reads again. In-memory only (no disk record): a process death clears it,
/// and each scan re-reads every name's `stored_login` lock-free and drops the
/// healed ones. Leaf like [`ThirdPartyBroken`] — written alone by the two
/// switch drains, read alone by the scans before `config`.
pub(crate) type SkippedUnreadable = Arc<RankedMutex<HashSet<String>, rank::SkippedUnreadable>>;

// Test-only: the `SkippedUnreadable` Arc the last `spawn_refresher` call on
// THIS thread was handed. A wiring pin reads it right after a daemon or TUI
// scheduler start and asserts `Arc::ptr_eq` against the store that process's
// drain marks — without a detached tick thread, which `spawn_refresher`
// suppresses under `cfg!(test)` anyway. Per-thread so parallel tests never
// observe each other's refresher.
#[cfg(test)]
thread_local! {
    pub(crate) static LAST_REFRESHER_SKIP_STORE: std::cell::RefCell<Option<SkippedUnreadable>> =
        const { std::cell::RefCell::new(None) };
}

// Test-only: the `(lease, loop body)` pair the last `spawn_refresher` call on
// THIS thread hands its two workers. Read right after a refresher start to pin
// the production wiring without a detached thread: the watchdog must watch the
// lease the state holds, and the tick thread must run [`tick_and_stamp`] so every
// completed tick stamps the lease clock. Per-thread like
// [`LAST_REFRESHER_SKIP_STORE`].
#[cfg(test)]
type RefresherStart = (Arc<crate::daemon::FetchLease>, fn(&SchedulerState));

#[cfg(test)]
thread_local! {
    pub(crate) static LAST_REFRESHER_START: std::cell::RefCell<Option<RefresherStart>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) const CLAUTH_TEST_RUN_SCHEDULER: &str = "CLAUTH_TEST_RUN_SCHEDULER";

/// Session-scoped (in-memory) map of profiles suppressed from the timer, each
/// recorded against the credential fingerprint it failed under: a third-party
/// profile's [`ThirdPartyEntry::credential_fingerprint`], a probed profile's
/// setup-token digest ([`ProbeEntry::fingerprint`]). Never persisted — clears
/// when the process exits.
///
/// One admission: a profile whose usage credential is dead
/// ([`FetchStatus::AuthExpired`]: a dead api key, a dead console session or a
/// refused setup token).
/// 429s are never added; they keep the server-directed deferral instead.
///
/// Cleared by a manual refresh (the TUI's `refetch_queue`) OR by the credential
/// changing on disk, which is the only clearing path a headless daemon has.
/// A leftover row whose fingerprint no longer matches anything is inert: it
/// filters nothing and the next suppression for that name overwrites it.
pub(crate) type SuppressedAuthExpiredStore =
    Arc<RankedMutex<HashMap<String, u64>, rank::SuppressedAuthExpired>>;

/// Per-profile next-fetch epoch-ms. Written after each `partition_due` run for
/// overview countdown display without re-running the partition math on the render thread.
pub(crate) type NextRefreshPerProfile = Arc<RankedMutex<HashMap<LegKey, u64>, rank::NextRefresh>>;

/// In-flight work for one profile. Account work blocks every fetch leg. Fetch
/// work stays per leg so one hybrid leg cannot clear the other's spinner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProfileActivityState {
    /// The TUI's: its rotate and switch gate stamp and clear it.
    account: Option<ProfileActivity>,
    /// Scheduler token spends running on this account, each counted by its own
    /// [`SchedulerSpend`]. A count, not a flag, because nothing serializes the
    /// scheduler's legs per profile; and apart from `account`, so neither owner
    /// can clear the other's marker while its spend still runs.
    scheduler_spends: u32,
    oauth: Option<ProfileActivity>,
    third_party: Option<ProfileActivity>,
    /// The codex leg marks no activity (no codex spinner surface), so this slot
    /// stays idle; it exists to give the codex late count the same per-leg home
    /// the other legs have.
    codex: Option<ProfileActivity>,
    /// Idle like `codex`: the side read marks no activity either.
    claude_resets: Option<ProfileActivity>,
    /// Idle like `claude_resets`: the codex side read marks no activity either.
    codex_resets: Option<ProfileActivity>,
    /// Per leg, how many fetch workers its drain left running past the tick
    /// fetch deadline ([`abandon_worker`]), each until it exits. A count, not a
    /// flag: one account can have two workers abandoned on the OAuth leg (its
    /// pair's `/usage` fetch and a verdict-only probe retry), and the first
    /// exit must not free the leg while the second still runs. The spinner is
    /// gone and no second worker starts on the leg meanwhile, but a worker may
    /// still spend the account's refresh token, so the account is not idle.
    /// The side read's count is the exception ([`Self::is_settled`]).
    oauth_late: u32,
    third_party_late: u32,
    codex_late: u32,
    claude_resets_late: u32,
    codex_resets_late: u32,
    /// The scheduler deliberately publishes no countdown for this leg this tick
    /// (a spent account under `refresh_spent_accounts` off, a suppressed dead
    /// credential, a selected leg on no work list), so a display surface must
    /// not read the absent deadline as a stuck worker's. Re-published whole
    /// every tick beside the countdowns.
    oauth_blanked: bool,
    third_party_blanked: bool,
}

impl ProfileActivityState {
    fn fetch(&self, leg: FetchLeg) -> Option<ProfileActivity> {
        match leg {
            FetchLeg::OAuth => self.oauth,
            FetchLeg::ThirdParty => self.third_party,
            FetchLeg::Codex => self.codex,
            FetchLeg::ClaudeResets => self.claude_resets,
            FetchLeg::CodexResets => self.codex_resets,
        }
    }

    fn fetch_mut(&mut self, leg: FetchLeg) -> &mut Option<ProfileActivity> {
        match leg {
            FetchLeg::OAuth => &mut self.oauth,
            FetchLeg::ThirdParty => &mut self.third_party,
            FetchLeg::Codex => &mut self.codex,
            FetchLeg::ClaudeResets => &mut self.claude_resets,
            FetchLeg::CodexResets => &mut self.codex_resets,
        }
    }

    fn late(&self, leg: FetchLeg) -> bool {
        let abandoned = match leg {
            FetchLeg::OAuth => self.oauth_late,
            FetchLeg::ThirdParty => self.third_party_late,
            FetchLeg::Codex => self.codex_late,
            FetchLeg::ClaudeResets => self.claude_resets_late,
            FetchLeg::CodexResets => self.codex_resets_late,
        };
        abandoned > 0
    }

    fn late_count_mut(&mut self, leg: FetchLeg) -> &mut u32 {
        match leg {
            FetchLeg::OAuth => &mut self.oauth_late,
            FetchLeg::ThirdParty => &mut self.third_party_late,
            FetchLeg::Codex => &mut self.codex_late,
            FetchLeg::ClaudeResets => &mut self.claude_resets_late,
            FetchLeg::CodexResets => &mut self.codex_resets_late,
        }
    }

    fn blanked(&self, leg: FetchLeg) -> bool {
        match leg {
            FetchLeg::OAuth => self.oauth_blanked,
            FetchLeg::ThirdParty => self.third_party_blanked,
            // No site blanks these legs: the codex side read owns no row, and
            // the banked-reset read leaves the poll's own countdown alone.
            FetchLeg::Codex | FetchLeg::ClaudeResets | FetchLeg::CodexResets => false,
        }
    }

    /// Raise `leg`'s fetch mark, unless that leg's worker was left running late:
    /// the partition starts no other worker there, so the mark is the late
    /// worker's own, and its drain already said it failed.
    fn mark_fetch(&mut self, leg: FetchLeg, activity: ProfileActivity) {
        if !self.late(leg) {
            *self.fetch_mut(leg) = Some(activity);
        }
    }

    fn selected(&self, leg: FetchLeg) -> ProfileActivity {
        self.account
            .or_else(|| (self.scheduler_spends > 0).then_some(ProfileActivity::Refreshing))
            .or_else(|| self.fetch(leg))
            .unwrap_or(ProfileActivity::Idle)
    }

    /// Nothing is recorded for the account, so its row can go. A blanked
    /// countdown IS recorded (the renderer reads it), so its state stays.
    fn is_idle(&self) -> bool {
        self.is_settled()
            && self.claude_resets_late == 0
            && self.codex_resets_late == 0
            && !self.oauth_blanked
            && !self.third_party_blanked
    }

    /// Nothing a switch or a rotation of the account has to wait for. A
    /// left-running side read is not in it: the read spends no token and lands
    /// nothing, so it holds up neither.
    fn is_settled(&self) -> bool {
        self.account.is_none()
            && self.scheduler_spends == 0
            && self.oauth.is_none()
            && self.third_party.is_none()
            && self.codex.is_none()
            && self.claude_resets.is_none()
            && self.codex_resets.is_none()
            && self.oauth_late == 0
            && self.third_party_late == 0
            && self.codex_late == 0
    }

    /// Retire the rotation marker, and only that one. `Switching` belongs to the
    /// switch gate, which clears it when its own answer drains.
    fn end_rotation(&mut self) {
        if matches!(self.account, Some(ProfileActivity::Refreshing)) {
            self.account = None;
        }
    }
}

/// In-flight work keyed by profile, with independent OAuth and provider slots.
pub(crate) type ActivityStore =
    Arc<RankedMutex<HashMap<String, ProfileActivityState>, rank::Activity>>;

/// In-flight op for one profile. Non-`Idle` shows a spinner in the overview timer slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileActivity {
    Idle,
    /// Marked due this tick but still waiting behind the per-host request throttle
    /// (`REQUEST_SPACING_MS`) — not yet firing HTTP. Flips to `Fetching` the
    /// instant its request clears the gate. Distinguishing this from `Fetching`
    /// keeps a batch of due profiles from all reading as "fetching" while only one
    /// is actually in flight (the rest are queued behind the 5s spacing).
    Queued,
    /// `/usage` HTTP fetch in flight.
    Fetching,
    /// OAuth token rotation in flight.
    Refreshing,
    /// A switch to this profile in flight off the UI thread: its AUTH-1 gate,
    /// or the Keychain check a `save`, `replace` or owner pick runs again for
    /// it. Doubles as the pending-switch state: cleared when that answer
    /// drains on the UI thread, or by a panicked check's unwind.
    Switching,
}

/// Result of one tracked operation. Drained by `on_tick`, which clears the `ActivityStore`
/// slot and surfaces the outcome as a toast.
#[derive(Debug)]
pub(crate) struct OpResult {
    pub(crate) name: String,
    pub(crate) outcome: anyhow::Result<RotateDone>,
}

/// What a rotation that did not fail did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RotateDone {
    /// The minted pair landed.
    Rotated,
    /// The store held a login the refreshed chain does not own, or none (an
    /// install or a log out, during the refresh or before memory caught up):
    /// the store kept it, and the in-memory profile now holds the store's.
    LoginChanged,
}

pub(crate) type OpResultSender = Sender<OpResult>;
pub(crate) type OpResultReceiver = Receiver<OpResult>;

/// Startup phase transitions from background workers to the UI thread.
/// Drained in `on_tick` so the first paint never waits on network or FS.
#[derive(Debug)]
pub(crate) enum StartupSignal {
    /// Reconcile finished cleanly — credentials in sync or silent continuation.
    ReconcileDone,
    /// Reconcile found credentials diverged from the active profile's stored creds.
    /// UI pushes the Divergence prompt; bootstrap waits for user action.
    /// (No OAuth probe — would spend the single-use refresh token.)
    ReconcileNeedsPrompt { active: String },
    /// Bootstrap finished (refresh + initial fetch + auto-start kicks).
    /// UI rebuilds token snapshot, spawns scheduler, applies usage, runs startup auto-switch.
    BootstrapDone,
}

pub(crate) type StartupSender = Sender<StartupSignal>;
pub(crate) type StartupReceiver = Receiver<StartupSignal>;

/// Mark OAuth or account-wide activity. `Queued`/`Fetching` belong to the OAuth
/// leg. `Refreshing`/`Switching` block both legs.
///
/// Each slot is written by its own owner and by nobody else: a leg mark leaves a
/// concurrent rotation standing, or `partition_due` re-admits the profile while
/// the rotation is still spending its single-use pair.
pub(crate) fn mark_activity(store: &ActivityStore, name: &ProfileName, activity: ProfileActivity) {
    match activity {
        // No production caller marks `Idle`; the arm keeps the match exhaustive
        // and means the same as the account owner's own clear.
        ProfileActivity::Idle => clear_activity(store, name),
        ProfileActivity::Queued | ProfileActivity::Fetching => {
            if let Ok(mut states) = store.lock() {
                states
                    .entry(name.to_string())
                    .or_default()
                    .mark_fetch(FetchLeg::OAuth, activity);
            }
        }
        ProfileActivity::Refreshing | ProfileActivity::Switching => {
            if let Ok(mut states) = store.lock() {
                states.entry(name.to_string()).or_default().account = Some(activity);
            }
        }
    }
}

/// Raise `Refreshing` for `name` unless the shutdown flag is set, read and
/// raised under ONE activity-store lock hold. `shutdown` stores the flag
/// (SeqCst) before it polls the same store, so a spend either sees the flag
/// (and refuses) or is seen by the poll (its marker is already raised) — never
/// both, never neither. Returns false and raises nothing on a refusal (the flag
/// set); true once the marker is raised.
///
/// A poisoned store fails open: the spend proceeds unmarked unless the flag is
/// set, because poison never clears and refusing on it would stop every
/// rotation for the process's life. The poison is logged once per process.
///
/// Writes the TUI-owned account slot, for the TUI's rotate workers, which raise
/// over the `Refreshing` pre-stamp their UI thread made. The scheduler's spends
/// claim [`claim_scheduler_spend_unless_shutting_down`] instead.
pub(crate) fn raise_refreshing_unless_shutting_down(
    store: &ActivityStore,
    name: &ProfileName,
    shutting_down: &AtomicBool,
) -> bool {
    admit_unless_shutting_down(store, name, shutting_down.into(), |state| {
        state.account = Some(ProfileActivity::Refreshing);
    })
}

/// What refuses a scheduler token spend: the shutdown flag always, and for a
/// spend a fetch tick starts, the lease ticket the tick acquired under, so a
/// tick that resumes after its watchdog released the lease mints nothing. A
/// bare shutdown flag converts into a gate with no ticket.
#[derive(Clone, Copy)]
pub(crate) struct SpendGate<'a> {
    shutting_down: &'a AtomicBool,
    lease: Option<LeaseTicket<'a>>,
}

impl<'a> SpendGate<'a> {
    /// A fetch tick's gate: its shutdown flag and its lease ticket.
    pub(crate) fn new(shutting_down: &'a AtomicBool, lease: Option<LeaseTicket<'a>>) -> Self {
        Self {
            shutting_down,
            lease,
        }
    }

    /// Whether a spend must not start: the shutdown flag is set, or the lease
    /// ticket is spent.
    pub(crate) fn refuses(self) -> bool {
        self.shutting_down.load(Ordering::SeqCst) || self.lease_spent()
    }

    /// Whether the tick's lease ticket is spent: a watchdog release moved the
    /// lease's generation since the tick took it. A gate with no ticket never is.
    pub(crate) fn lease_spent(self) -> bool {
        !lease_is_current(self.lease)
    }
}

impl<'a> From<&'a AtomicBool> for SpendGate<'a> {
    fn from(shutting_down: &'a AtomicBool) -> Self {
        Self {
            shutting_down,
            lease: None,
        }
    }
}

/// Whether a tick's writes may still land: no ticket (a caller outside a fetch
/// tick) always may; a ticket may while no watchdog release has moved its
/// generation.
fn lease_is_current(lease: Option<LeaseTicket<'_>>) -> bool {
    lease.is_none_or(LeaseTicket::is_current)
}

/// The scheduler's activity store and spend gate as one optional pair: what a
/// guarded token spend claims through. `None` is a caller with no scheduler
/// (the CLI, the TUI, the MCP tool, a contextless API call), which never meets
/// the stop refusal.
pub(crate) type SpendMarker<'a> = Option<(&'a ActivityStore, SpendGate<'a>)>;

/// Count one scheduler token spend on `name` unless the gate refuses it (the
/// shutdown flag is set, or the tick's lease ticket is spent), under the same
/// one-hold contract and poison policy as
/// [`raise_refreshing_unless_shutting_down`]. `None` is a refusal: nothing
/// counted, nothing to spend. The returned claim uncounts itself on drop, an
/// unwind included, and touches nothing else: the account slot stays the
/// TUI's, so a TUI clear cannot end this spend's quit wait, and this spend
/// cannot end a TUI marker.
#[must_use]
pub(crate) fn claim_scheduler_spend_unless_shutting_down<'a, 'g>(
    store: &'a ActivityStore,
    name: &'a ProfileName,
    gate: impl Into<SpendGate<'g>>,
) -> Option<SchedulerSpend<'a>> {
    admit_unless_shutting_down(store, name, gate.into(), |state| {
        state.scheduler_spends = state.scheduler_spends.saturating_add(1);
    })
    .then_some(SchedulerSpend {
        activity: store,
        name,
    })
}

/// [`claim_scheduler_spend_unless_shutting_down`] for a caller whose marker is
/// optional: `Ok(None)` = no marker, nothing to claim;
/// `Err(())` = the gate refused the spend.
pub(crate) fn claim_marked_spend<'a>(
    spend_marker: SpendMarker<'a>,
    name: &'a ProfileName,
) -> Result<Option<SchedulerSpend<'a>>, ()> {
    match spend_marker {
        Some((activity, gate)) => claim_scheduler_spend_unless_shutting_down(activity, name, gate)
            .map(Some)
            .ok_or(()),
        None => Ok(None),
    }
}

/// Run `mark` on `name`'s activity state in one store hold unless `gate`
/// refuses (the shutdown flag is set, or the gate's lease ticket is spent);
/// false on a refusal, with nothing marked.
fn admit_unless_shutting_down(
    store: &ActivityStore,
    name: &ProfileName,
    gate: SpendGate<'_>,
    mark: impl FnOnce(&mut ProfileActivityState),
) -> bool {
    let mut states = match store.lock() {
        Ok(states) => states,
        Err(_) => {
            log_activity_store_poison_once();
            return !gate.refuses();
        }
    };
    if gate.refuses() {
        return false;
    }
    mark(states.entry(name.to_string()).or_default());
    true
}

/// One running scheduler token spend on an account, counted while it lives.
/// On a poisoned store the claim counted nothing and the drop uncounts nothing:
/// poison never clears.
#[must_use]
pub(crate) struct SchedulerSpend<'a> {
    activity: &'a ActivityStore,
    name: &'a ProfileName,
}

impl Drop for SchedulerSpend<'_> {
    fn drop(&mut self) {
        if let Ok(mut states) = self.activity.lock()
            && let Some(state) = states.get_mut(self.name.as_str())
        {
            state.scheduler_spends = state.scheduler_spends.saturating_sub(1);
            if state.is_idle() {
                states.remove(self.name.as_str());
            }
        }
    }
}

/// Whether an activity-store poison has already been logged this process.
static ACTIVITY_STORE_POISON_LOGGED: AtomicBool = AtomicBool::new(false);

fn log_activity_store_poison_once() {
    if !ACTIVITY_STORE_POISON_LOGGED.swap(true, Ordering::Relaxed) {
        logline!("clauth: activity store poisoned; a refresh proceeds without a quit marker");
    }
}

/// Retire a rotation marker whose result has landed, leaving both fetch legs to
/// their own completion boundaries. A rotation result drains on the UI thread a
/// tick or more after its worker returned, so an unrelated refetch may already
/// own the OAuth leg by then.
pub(crate) fn end_rotation(store: &ActivityStore, name: &ProfileName) {
    if let Ok(mut states) = store.lock()
        && let Some(state) = states.get_mut(name.as_str())
    {
        state.end_rotation();
        if state.is_idle() {
            states.remove(name.as_str());
        }
    }
}

/// Clear account-wide activity. Each fetch leg is left to its own completion
/// boundary ([`clear_fetch_activity`]): the OAuth leg opens in
/// [`fetch_oauth_due_with`] and closes on every path out of it, panic included,
/// so reaching in here only ever drops a spinner this owner never raised.
pub(crate) fn clear_activity(store: &ActivityStore, name: &ProfileName) {
    if let Ok(mut states) = store.lock()
        && let Some(state) = states.get_mut(name.as_str())
    {
        state.account = None;
        if state.is_idle() {
            states.remove(name.as_str());
        }
    }
}

pub(crate) fn mark_fetch_activity(store: &ActivityStore, key: &LegKey, activity: ProfileActivity) {
    if let Ok(mut states) = store.lock() {
        if matches!(activity, ProfileActivity::Idle) {
            if let Some(state) = states.get_mut(key.name.as_str()) {
                *state.fetch_mut(key.leg) = None;
                if state.is_idle() {
                    states.remove(key.name.as_str());
                }
            }
        } else {
            states
                .entry(key.name.to_string())
                .or_default()
                .mark_fetch(key.leg, activity);
        }
    }
}

fn clear_fetch_activity(store: &ActivityStore, key: &LegKey) {
    mark_fetch_activity(store, key, ProfileActivity::Idle);
}

/// Activity shown beside the cache that supplies `profile`'s figures.
pub(crate) fn selected_activity(
    activity: &HashMap<String, ProfileActivityState>,
    profile: &crate::profile::Profile,
) -> ProfileActivity {
    activity
        .get(profile.name.as_str())
        .map_or(ProfileActivity::Idle, |state| {
            state.selected(FetchLeg::for_profile(profile))
        })
}

/// True iff the profile has no account or fetch work, a left-running banked
/// reset side read aside: it lands nothing a switch could race. Poison fails
/// closed.
pub(crate) fn is_idle(store: &ActivityStore, name: &ProfileName) -> bool {
    match store.lock() {
        Ok(states) => states
            .get(name.as_str())
            .is_none_or(ProfileActivityState::is_settled),
        Err(_) => false,
    }
}

/// True iff any profile has an in-flight op, a left-running banked reset side
/// read aside. Gates global actions like "rotate all".
pub(crate) fn any_busy(store: &ActivityStore) -> bool {
    match store.lock() {
        Ok(states) => states.values().any(|state| !state.is_settled()),
        Err(_) => true,
    }
}

/// Whether a refresh-token spend runs on the account: the TUI's `Refreshing` or
/// `Switching` in the account slot, or a counted scheduler spend. Each brackets
/// the token exchange through the write that makes the minted pair durable.
fn is_token_spend(state: &ProfileActivityState) -> bool {
    state.scheduler_spends > 0
        || matches!(
            state.account,
            Some(ProfileActivity::Refreshing | ProfileActivity::Switching)
        )
}

/// Whether a scheduler leg starts no fetch worker on `leg` this tick: a running
/// token spend, or one left running past its deadline.
fn holds_off_fetch(state: &ProfileActivityState, leg: FetchLeg) -> bool {
    is_token_spend(state) || state.late(leg)
}

/// One lock-and-scan behind the account-marker queries. Poison fails closed.
fn any_account_marker(
    store: &ActivityStore,
    predicate: impl Fn(&ProfileActivityState) -> bool,
) -> bool {
    match store.lock() {
        Ok(states) => states.values().any(predicate),
        Err(_) => true,
    }
}

/// True iff any profile's switch gate is in flight. Poison fails closed.
pub(crate) fn switch_gate_in_flight(store: &ActivityStore) -> bool {
    any_account_marker(store, |state| {
        matches!(state.account, Some(ProfileActivity::Switching))
    })
}

/// True while a token spend a quit waits on runs: a scheduler spend (the poll
/// leg's rotation, the auto-start kick, the CLA-ROLL re-stamp gate or the codex
/// standby refresh), the TUI's rotate (`Refreshing`) or its switch gate
/// (`Switching`, which can refresh too). Dying inside that window loses the
/// minted pair: a claude token quarantines on its resend, and a codex chain is
/// dead until a browser re-login. Poison fails closed: a poisoned store cannot
/// prove no spend runs, and exiting mid-spend is worse than `shutdown`'s 2 s
/// wait.
pub(crate) fn token_spend_in_flight(store: &ActivityStore) -> bool {
    any_account_marker(store, is_token_spend)
}

/// The account a running token spend belongs to, if any, for the save cue. Ties
/// break on the smallest name: a `HashMap` has no order of its own, and the cue
/// must name the same account on consecutive frames. Poison names none.
pub(crate) fn spending_account(store: &ActivityStore) -> Option<String> {
    match store.lock() {
        Ok(states) => states
            .iter()
            .filter(|(_, state)| is_token_spend(state))
            .map(|(name, _)| name.as_str())
            .min()
            .map(str::to_owned),
        Err(_) => None,
    }
}

/// Outcome of the most recent fetch attempt for a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FetchStatus {
    /// Live API response.
    Fresh,
    /// API failed; numbers come from on-disk cache.
    Cached,
    /// API failed and no cache available.
    Failed,
    /// API returned 429 (endpoint-level rate limit); numbers come from on-disk cache.
    RateLimited,
    /// The usage credential is dead or absent and no refresh path exists —
    /// only an operator re-login clears it, so the profile is
    /// session-suppressed rather than re-polled, and re-admitted when the
    /// credential on disk changes. Three producers: a 401 on any api-key fetch
    /// (a dead key); Alibaba's console session, whose window is set by the
    /// operator's browser sign-in and cannot be extended from here; and a 401
    /// or a 403 on the usage probe whose Anthropic error body refuses the
    /// credential (a refused setup token, re-admitted by a re-mint into
    /// `session-token.json`). The `/usage` leg has its own
    /// `auth_broken` quarantine for the analogous state.
    AuthExpired,
}

/// Rotated (access, refresh) pair from an in-fetch rotation. Propagated back into
/// `TokenList` so the next tick doesn't re-401 with the stale token and double-burn the chain.
pub(crate) type RotatedTokens = (String, Option<String>);

/// Load disk cache as `(Some, status)` or `(None, Failed)` for the rotation bail-out path.
fn load_cached_with_status(
    name: &ProfileName,
    status: FetchStatus,
) -> (Option<UsageInfo>, FetchStatus) {
    match load_profile_cache::<UsageInfo>(name, USAGE_CACHE_FILE) {
        Some(info) => (Some(info), status),
        None => (None, FetchStatus::Failed),
    }
}

/// A poll-time refresh failure is terminal (the OAuth login dropped for good)
/// only for a revoked/invalid refresh token, not a transient network/5xx/parse
/// blip. Quarantining on a terminal failure surfaces "needs reauth" on this tick
/// instead of serving stale cached usage until the next switch trips
/// `ensure_installable`. Truth table pinned by the scheduler `*_terminal` tests.
fn refresh_failure_is_terminal(err: &RefreshError) -> bool {
    matches!(err, RefreshError::Invalid { .. })
}

/// The benign face of a terminal 400: "refresh token not found or invalid" is
/// also the exact response after a single-use double-spend — Claude Code
/// refreshing the active profile's symlinked credentials mid-poll, or another
/// refresher that completed before this tick's guard was acquired (the
/// in-memory `TokenEntry` snapshot predates the guard). Re-read the profile's
/// on-disk credentials (call while STILL holding the rotation guard, so the
/// read is stable): a stored refresh token that DIFFERS from the one we just
/// spent means someone else advanced the chain (tokens are opaque, so this is
/// an inequality check, not an ordering — no writer rewinds the store, and a
/// wrong carry self-corrects next tick) — return that fresh pair for the
/// caller's `TokenList` sync instead of quarantining a healthy account.
/// `None` (unchanged, unreadable, or tokenless) means the 400 was a real
/// revocation.
///
/// A live stage is the chain head, so its pair is the fresh one. Otherwise the
/// store is fresher only when it is neither spent nor a stage's base: either is
/// a token the chain already superseded, never an advance. An unreadable spent
/// record proves nothing fresher.
fn fresher_disk_pair(name: &ProfileName, spent_refresh: &str) -> Option<RotatedTokens> {
    use crate::oauth::{SpentRecord, StageState, StagedPair};
    let record = SpentRecord::read(name);
    if matches!(record, SpentRecord::Unreadable) {
        return None;
    }
    let store = crate::oauth::read_raw_store(name).ok()??;
    let d = store.refresh_token();
    let stage = StagedPair::read(name);
    let fresh = match stage
        .as_ref()
        .filter(|g| g.state(d, &record) == StageState::Live)
    {
        Some(live) => &live.creds,
        None => {
            let d = d?;
            let superseded = record.spent(d) != Some(false)
                || stage
                    .as_ref()
                    .is_some_and(|g| g.base == crate::codex_auth::token_fingerprint(d));
            if superseded {
                return None;
            }
            &store
        }
    };
    let access = fresh.access_token()?.to_string();
    let refresh = fresh.refresh_token()?.to_string();
    (refresh != spent_refresh).then_some((access, Some(refresh)))
}

/// The carry half of the double-spend guard: when [`fresher_disk_pair`] proves
/// someone else advanced the chain, clear any pre-existing quarantine (the
/// chain is alive, so a standing `auth_broken` is stale — without this, an
/// account recovered by an external re-login would stay excluded from the
/// fallback walk and refused by every switch gate forever), queue a refetch so
/// the next tick polls with the carried pair, and hand back the cached outcome
/// whose `rotated` syncs the caller's `TokenList`. A wrong clear self-corrects:
/// if the carried pair is itself dead, its refresh 400s next tick with the
/// store unchanged and the account re-quarantines.
fn carry_external_rotation(
    config: &crate::profile::ConfigHandle,
    name: &ProfileName,
    spent_refresh: &str,
    refetch: &RefetchQueue,
) -> Option<FetchOutcome> {
    let fresh = fresher_disk_pair(name, spent_refresh)?;
    crate::oauth::mark_auth_broken(config, name, false);
    if let Ok(mut q) = refetch.lock() {
        q.insert(name.to_string());
    }
    Some(FetchOutcome::cached(
        name,
        FetchStatus::Cached,
        Some(fresh),
        None,
    ))
}

/// Whether a 429 on the usage fetch is worth rotating for. Mirrors
/// `auth::auto_start_kick`'s 429 gate: a 429 on a still-valid token is a pure
/// endpoint rate limit a refresh can't fix, but a clock-expired token would 401
/// the moment the limit clears — so its 429 masks a token that MUST be refreshed,
/// and that refresh is exactly what surfaces `auth_broken` (AUTH-1) instead of the
/// account hiding behind `RateLimited` forever. Unknown expiry stays conservative
/// (never rotate). Truth table pinned by the scheduler `rate_limited_*` tests.
pub(crate) fn token_clock_expired(access_expires_at: Option<i64>, now_ms: i64) -> bool {
    access_expires_at.is_some_and(|exp| now_ms >= exp)
}

/// Status + server hint for a rotation-leg bail that couldn't complete a
/// refresh (unwritable rotation lock, live session, missing refresh token,
/// failed refresh).
/// A bail that entered the rotation leg through the clock-expired-429 unmask
/// (`unmask_429` = the 429's `retry-after`) keeps that endpoint-level context
/// — `RateLimited` plus the hint — so `apply_outcome`'s deferral and streak
/// accounting survive the failed attempt; dropping them re-polled a
/// rate-limited endpoint on the plain cadence. A 401-entered bail stays
/// `Cached`.
fn rotation_bail_context(unmask_429: Option<Option<Duration>>) -> (FetchStatus, Option<Duration>) {
    match unmask_429 {
        Some(retry_after) => (FetchStatus::RateLimited, retry_after),
        None => (FetchStatus::Cached, None),
    }
}

/// Floor (ms) for [`rotate_lead_ms`], and the term that actually carries the
/// margin at the shipped cadence: `3 × 90 s` is 4.5 min, which LOSES to Claude
/// Code's own 5-minute refresh threshold every time. 15 min is 3× that
/// threshold and still leaves ~10 min of slack for a daemon restart or a run
/// of missed polls.
const ROTATE_LEAD_FLOOR_MS: i64 = 900_000;

/// How early the poller rotates a profile ahead of its clock expiry, with the
/// `preemptive_rotation` toggle on (the default).
///
/// Claude Code refreshes its own OAuth token once it is within **5 minutes**
/// of expiry — one predicate gates its whole demand path, measured against its
/// shipped bundle. Rotating outside that window
/// means CC never has a reason to refresh, so clauth's stored pair stays the
/// live one instead of lagging a chain CC advanced. Three poll intervals give
/// multiple rotation opportunities before expiry whatever the cadence, and the
/// floor is what clears CC's threshold at the shipped 90 s rate.
///
/// Correctness still does not depend on winning that race: when CC refreshes
/// first — clauth downtime, a lost race — the poller ADOPTS CC's fresher pair
/// rather than fighting for the chain (`oauth::try_adopt_live_rotation`).
/// Losing is not free, though. Anthropic does not punish the double-spend — the
/// pair the winner minted keeps working — but
/// clauth answers the `invalid_grant` its own loser gets with a LOCAL
/// quarantine (`mark_auth_broken`), and only an adopt, a carry, or a
/// `clauth login` lifts that. Rotating early is what keeps the chain off that
/// path, not what makes the path harmless.
fn rotate_lead_ms(interval_ms: u64) -> i64 {
    ((interval_ms as i64).saturating_mul(3)).max(ROTATE_LEAD_FLOOR_MS)
}

/// Whether this poll should rotate ahead of expiry instead of waiting for a
/// 401: the `preemptive_rotation` toggle (`enabled`, on by default) and the
/// stored expiry sitting inside the lead window. Nothing else — a live session
/// and a bare `claude` both read the very credential file a rotation writes,
/// so neither is a reason to hold off. An unknown expiry never rotates
/// proactively (never spend a single-use refresh on a token whose expiry we
/// can't prove). That rule is unconditional: the CHAIN's own stored expiry is
/// what gates this leg, and the CLA-ROLL flag only widens WHEN a rotation is
/// due, never WHETHER a provable expiry is required first.
fn proactive_rotation_due(
    enabled: bool,
    rolling: bool,
    access_expires_at: Option<i64>,
    now_ms: i64,
    interval_ms: u64,
) -> bool {
    // CLA-ROLL: a rolling profile forces the preemptive leg regardless of the
    // global toggle, because here the rotation is not only about the chain —
    // its persist re-stamps the session token, and a stale sidecar has a live
    // claude reading it.
    (enabled || rolling)
        && access_expires_at.is_some_and(|exp| now_ms + rotate_lead_ms(interval_ms) >= exp)
}

/// Backing store for [`memoized_identity`], keyed by the SHA-256 of the access
/// token rather than the token: the map outlives every call now, and the tokens
/// reaching it include ones nothing else in the process retains (a superseded
/// pair, a foreign account's live mirror), so keeping the bytes would be a new
/// retention of key material for no gain. A digest collision is the only way a
/// hit can be wrong, which is the property SHA-256 sells.
static IDENTITY_MEMO: std::sync::LazyLock<
    RankedMutex<HashMap<[u8; 32], crate::profile::AccountId>, rank::IdentityMemo>,
> = std::sync::LazyLock::new(|| RankedMutex::new(HashMap::new()));

/// SHA-256 of an access token, the shared key for both the positive memo and
/// the stored-token probe suppression in `oauth.rs`. The digest (never the
/// bytes) is what the maps retain.
pub(crate) fn identity_key(access_token: &str) -> [u8; 32] {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(access_token.as_bytes()).into()
}

/// Test-only: forget every resolved identity, so one test's fake token cannot
/// answer another's probe out of a map that now outlives both. Wired into
/// `testutil::EndpointSandbox` alongside `reset_request_slots`.
#[cfg(test)]
pub(crate) fn reset_identity_memo() {
    if let Ok(mut m) = IDENTITY_MEMO.lock() {
        m.clear();
    }
}

/// Wrap an identity probe so each access token is resolved at most once per
/// PROCESS. An access token's account uuid is immutable, so a memo hit is exact
/// rather than merely fresh — which is what makes caching safe for a check whose
/// whole job is proving two tokens belong to the same account, and why this is a
/// memo rather than a TTL on the probe.
///
/// Per-call scope was enough while the adopt below was gated to macOS. It is not
/// now: a live mirror that is permanently fresher yet permanently FOREIGN (a
/// manual CC `/login` into another account) fails the identity gate on every
/// rotation leg forever, and a per-call memo re-spends a `/profile` request
/// against the rate-limited Anthropic host each time. Process lifetime prices
/// those probes by rotation events — one per token ever seen — instead of by leg
/// count.
///
/// ONLY a `Some` is cached. A `None` means the probe failed (network, 401, shape
/// drift), and the adopt retry after a failed refresh exists precisely because the
/// live mirror may have surfaced a fresh pair since the first attempt — memoizing
/// the failure would quietly turn that second adopt into a no-op.
fn memoized_identity<'a>(
    probe: &'a dyn Fn(&str) -> Option<crate::profile::AccountId>,
) -> impl Fn(&str) -> Option<crate::profile::AccountId> + 'a {
    move |tok: &str| {
        let key = identity_key(tok);
        // Released before the probe: it reserves the per-host request slot
        // (`UsageThrottle`), which ranks OUTSIDE this leaf.
        if let Some(hit) = IDENTITY_MEMO.lock().ok().and_then(|m| m.get(&key).cloned()) {
            return Some(hit);
        }
        let uuid = probe(tok)?;
        if let Ok(mut m) = IDENTITY_MEMO.lock() {
            m.insert(key, uuid.clone());
        }
        Some(uuid)
    }
}

/// The account [`IDENTITY_MEMO`] already resolved `access_token` to, sending
/// nothing: a capture sink asks under the state flock, where no request may
/// run, so a login its entry looked up before the hold anchors there.
pub(crate) fn memoized_account(access_token: &str) -> Option<crate::profile::AccountId> {
    let m = IDENTITY_MEMO.lock().ok()?;
    m.get(&identity_key(access_token)).cloned()
}

/// [`crate::usage::probe_account_uuid`] through [`IDENTITY_MEMO`]: a resolved
/// token answers without a request, and a found id is kept for
/// [`memoized_account`]. A failure is never kept, as in [`memoized_identity`].
pub(crate) fn probe_account_uuid_memoized(
    access_token: &str,
) -> anyhow::Result<crate::profile::AccountId> {
    if let Some(hit) = memoized_account(access_token) {
        return Ok(hit);
    }
    // No memo guard is held here: the probe reserves the per-host request
    // slot, which ranks outside this leaf.
    let uuid = crate::usage::probe_account_uuid(access_token)?;
    if let Ok(mut m) = IDENTITY_MEMO.lock() {
        m.insert(identity_key(access_token), uuid.clone());
    }
    Ok(uuid)
}

/// What the plain (pre-rotation) fetch result means for `fetch_with_rotation`.
/// Produced by [`classify_pre_rotation`] — see its tests (`pre_rotation_*`) for
/// the truth table live HTTP can't drive.
#[derive(Debug)]
enum PreRotationDecision {
    /// Live API body — return straight from `fetch_with_rotation`. Boxed:
    /// `UsageInfo` dwarfs every other variant here (clippy::large_enum_variant).
    Serve(Box<UsageInfo>),
    /// 429 on a still-valid token: a pure endpoint rate limit, not a token
    /// problem — bail to cache. `plan` rides along: a canceled account's tier
    /// flip is only ever observed through the `/profile` reading the fetch
    /// took despite the 429.
    BailRateLimited {
        retry_after: Option<Duration>,
        plan: Option<PlanInfo>,
    },
    /// 401, or a 429 on a clock-expired token (AUTH-1 unmask): fall through to
    /// the rotation leg so a dead refresh token surfaces as `auth_broken`
    /// rather than staying masked as `RateLimited`. `unmask_429` is `None` for
    /// the 401 case; `Some` (the 429's retry-after) for the unmask case, so a
    /// failed unmask keeps the deferral + streak (see [`rotation_bail_context`]).
    /// The plan on the unmask arm rode a dead token and has no field here —
    /// deliberately discarded, unlike `BailRateLimited`'s.
    Rotate {
        unmask_429: Option<Option<Duration>>,
    },
    /// Any other error: bail straight to disk cache.
    BailCached,
}

/// Pure classification of the plain fetch's [`FetchError`] — no I/O, no clock
/// read of its own. `token_clock_expired` is passed in ALREADY COMPUTED by the
/// caller (see [`token_clock_expired`]) so pulling this branch logic out of
/// `fetch_with_rotation` can't introduce a second, differently-timed
/// `now_ms()` read.
fn classify_pre_rotation(
    result: Result<UsageInfo, FetchError>,
    token_clock_expired: bool,
) -> PreRotationDecision {
    match result {
        Ok(info) => PreRotationDecision::Serve(Box::new(info)),
        Err(FetchError::RateLimited { retry_after, plan }) if !token_clock_expired => {
            PreRotationDecision::BailRateLimited {
                retry_after,
                plan: plan.map(|p| *p),
            }
        }
        Err(FetchError::Status(401)) => PreRotationDecision::Rotate { unmask_429: None },
        Err(FetchError::RateLimited { retry_after, .. }) => PreRotationDecision::Rotate {
            unmask_429: Some(retry_after),
        },
        Err(_) => PreRotationDecision::BailCached,
    }
}

/// Test seam inside the poll leg's claimed rotation window: a hook, keyed by
/// profile name and run once, between the spend claim and the token exchange,
/// so a test can make the worker die while it holds the claim.
#[cfg(test)]
pub(super) type ClaimedRotationHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
static CLAIMED_ROTATION_HOOK: std::sync::Mutex<Option<HashMap<String, ClaimedRotationHook>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) fn set_claimed_rotation_hook(name: &str, f: ClaimedRotationHook) {
    if let Ok(mut g) = CLAIMED_ROTATION_HOOK.lock() {
        g.get_or_insert_with(HashMap::new)
            .insert(name.to_string(), f);
    }
}

#[cfg(test)]
fn run_claimed_rotation_hook(name: &ProfileName) {
    let hook = CLAIMED_ROTATION_HOOK
        .lock()
        .ok()
        .and_then(|mut g| g.as_mut().and_then(|m| m.remove(name.as_str())));
    if let Some(f) = hook {
        f();
    }
}

/// Test seam: a point between two statements of a fetch tick, where a test
/// runs a closure on the tick's own thread. Releasing the lease there stands
/// for the watchdog doing so while that thread was stalled just before it.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TickSeam {
    /// After the tick's last boundary check before its spend legs, ahead of the
    /// rolling re-stamp and the codex standby refresh.
    BeforeSpendLegs,
    /// After the OAuth landing's last lease check, ahead of its memory writes
    /// and the credit-refusal clear.
    AfterLanding,
    /// After one profile's history prunes in the retention trim, ahead of the
    /// next profile's lease check.
    AfterHistoryPrune,
    /// After one codex account's poll worker spawns in the codex leg, ahead of
    /// the next account's lease check.
    AfterCodexSpawn,
}

#[cfg(test)]
type SeamHook = (TickSeam, Box<dyn FnOnce()>);

#[cfg(test)]
thread_local! {
    static TICK_SEAM: std::cell::RefCell<Option<SeamHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `hook` once, on this thread, when it next reaches `seam`. Per thread,
/// so a parallel test never meets another's; an unreached seam leaves nothing
/// behind once the test thread ends.
#[cfg(test)]
pub(super) fn at_tick_seam(seam: TickSeam, hook: impl FnOnce() + 'static) {
    TICK_SEAM.with(|slot| *slot.borrow_mut() = Some((seam, Box::new(hook))));
}

#[cfg(test)]
fn tick_seam_reached(seam: TickSeam) {
    let hook = TICK_SEAM.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.take() {
            Some((at, hook)) if at == seam => Some(hook),
            other => {
                *slot = other;
                None
            }
        }
    });
    if let Some(hook) = hook {
        hook();
    }
}

/// Fetch + rotate + retry for one profile. On 401 — or a 429 on a clock-expired
/// token (the AUTH-1 dead-login unmasking, see [`token_clock_expired`]) — refresh
/// the OAuth pair, persist, retry once. A 429 on a still-valid token bails to disk
/// cache as `RateLimited`; other errors bail as `Cached`. An unmask entry whose
/// refresh can't complete keeps the 429's status + `retry-after`
/// ([`rotation_bail_context`]). Pushes `name` onto
/// `refetch` when rotation succeeded but the follow-up fetch failed. Returns a
/// [`FetchOutcome`]: the rotated pair for the caller's `TokenList` sync, the
/// `from_fetch` provenance flag, and the 429 `retry-after` hint that
/// [`apply_outcome`] turns into a deferred next-fetch slot.
///
/// A second exception to "rotate only on a rejected token": with the
/// `preemptive_rotation` toggle on (the default), a profile rotates ahead of
/// expiry (see [`rotate_lead_ms`]) so the running `claude` reads a pair clauth
/// already refreshed rather than refreshing it itself.
///
/// The rotation runs under a [`SchedulerSpend`] claim held through the land of
/// the minted pair; a refusing `spend_gate` (the shutdown flag set, or the
/// tick's lease ticket spent) bails unrotated, nothing sent.
///
/// The outcome carries [`FetchOutcome::fetch_failed`] when this tick sent a
/// request for the account and served no live body. Only three sends count: the
/// pre-rotation `/usage` fetch, the proactive plain poll in `bail_unrotated`,
/// and the token exchange. A `/profile` identity request (an adopt resolving
/// which account a pair belongs to) sends nothing counted, so a tick that only
/// adopted never marks; a reactive bail after the pre-rotation fetch is marked,
/// because that fetch already sent.
fn fetch_with_rotation<'g>(
    config: &crate::profile::ConfigHandle,
    entry: &TokenEntry,
    prev_plan: Option<PlanInfo>,
    refetch: &RefetchQueue,
    activity: &ActivityStore,
    spend_gate: impl Into<SpendGate<'g>>,
) -> FetchOutcome {
    let sent = Cell::new(false);
    let outcome = fetch_with_rotation_inner(
        config,
        entry,
        prev_plan,
        refetch,
        activity,
        spend_gate.into(),
        &sent,
    );
    if sent.get() && !outcome.from_fetch {
        outcome.with_fetch_failed()
    } else {
        outcome
    }
}

/// [`fetch_with_rotation`]'s body. `sent` records that this tick sent a request
/// of the account's own — the `/usage` fetch or the token rotation the rule
/// counts — because every non-live outcome after one is a failed attempt. Each
/// path sets it at its FIRST request; every later request in the same tick
/// follows one of those, so a set per call would only record the same tick
/// twice.
fn fetch_with_rotation_inner<'g>(
    config: &crate::profile::ConfigHandle,
    entry: &TokenEntry,
    prev_plan: Option<PlanInfo>,
    refetch: &RefetchQueue,
    activity: &ActivityStore,
    spend_gate: SpendGate<'g>,
    sent: &Cell<bool>,
) -> FetchOutcome {
    let name = &entry.name;
    let access_token = entry.access_token.as_str();
    let refresh_token = entry.refresh_token.as_deref();
    // Rotation coherence (#1): read the active flag, stored expiry, and the
    // preemptive toggle in one short config-lock window; the poll itself must
    // never hold the lock. Config — not the `TokenEntry` snapshot — is the
    // expiry source: a kick that rotated earlier in this tick has already
    // persisted the fresh expiry there, while the entry still carries the
    // pre-kick one, and a stale past expiry here would read as clock-expired
    // and re-spend the just-minted single-use pair.
    let (is_active, access_expires_at, interval_ms, preemptive, rolling_token) = config
        .lock()
        .map(|c| {
            (
                c.is_active(name),
                c.find(name).and_then(|p| p.access_token_expires_at()),
                c.state.refresh_interval_ms,
                c.state.preemptive_rotation,
                c.find(name).is_some_and(|p| p.rolling_token),
            )
        })
        // Poisoned-lock fallback. The `None` expiry alone already forces the
        // lazy path, so the other four are unreachable rather than chosen —
        // they still mirror the shipped defaults so a future reader isn't told
        // preemptive rotation is off by default. `rolling_token` falls back to
        // OFF: the rolling-token axis only ever ADDS a rotation, so the safe unreachable
        // value is the one that adds none.
        .unwrap_or((
            false,
            None,
            crate::profile::DEFAULT_REFRESH_INTERVAL_MS,
            true,
            false,
        ));
    // A live stage's pair is the chain head even while memory and the store lag
    // it (a persist that could not take the flock), so its expiry is what the
    // lead window measures; without it a wedged flock re-rotates every tick.
    let staged_expires_at = crate::oauth::has_stage(name)
        .then(|| {
            crate::oauth::live_stage_credentials(
                name,
                crate::oauth::read_raw_store(name).ok().flatten().as_ref(),
            )
        })
        .flatten()
        .and_then(|c| c.access_token_expires_at());
    let proactive = proactive_rotation_due(
        preemptive,
        rolling_token,
        access_expires_at.max(staged_expires_at),
        now_ms() as i64,
        interval_ms,
    );
    let mut unmask_429: Option<Option<Duration>> = None;
    let mut profile_fetch = crate::usage::ProfileFetchDecision {
        lease: spend_gate.lease,
        ..Default::default()
    };
    if !proactive {
        let result = fetch_raw(
            name,
            access_token,
            prev_plan.clone(),
            false,
            Some(activity),
            &mut profile_fetch,
        );
        sent.set(true);
        // Read the clock AFTER the fetch resolves — `fetch_raw` is a blocking
        // HTTP round-trip, so reading it earlier would classify a token whose
        // expiry falls inside that window against a stale `now`. Read once,
        // right here, and hand the bool to the pure classifier — never let it
        // re-read `now_ms()` on its own timing.
        let expired = token_clock_expired(access_expires_at, now_ms() as i64);
        match classify_pre_rotation(result, expired) {
            PreRotationDecision::Serve(info) => {
                return FetchOutcome::live(name, *info, None).with_profile_fetch(&profile_fetch);
            }
            PreRotationDecision::BailRateLimited { retry_after, plan } => {
                return FetchOutcome::cached(name, FetchStatus::RateLimited, None, retry_after)
                    .with_plan(plan)
                    .with_profile_fetch(&profile_fetch);
            }
            PreRotationDecision::Rotate { unmask_429: unmask } => unmask_429 = unmask,
            PreRotationDecision::BailCached => {
                return FetchOutcome::cached(name, FetchStatus::Cached, None, None)
                    .with_profile_fetch(&profile_fetch);
            }
        }
    }

    let bail_to_cache =
        |rotated: Option<RotatedTokens>, profile_fetch: &crate::usage::ProfileFetchDecision| {
            FetchOutcome::cached(name, FetchStatus::Cached, rotated, None)
                .with_profile_fetch(profile_fetch)
        };
    // The cache-only bail: what a rotation skip serves when no request of any
    // kind may leave.
    let bail_cached = |profile_fetch: &crate::usage::ProfileFetchDecision| {
        let (status, retry_after) = rotation_bail_context(unmask_429);
        FetchOutcome::cached(name, status, None, retry_after).with_profile_fetch(profile_fetch)
    };
    // A rotation bail BEFORE any refresh was spent: reactively the token is
    // already dead, so disk cache is all there is; proactively the token still
    // has >= the lead window of life, so run the plain fetch instead — winning
    // the refresh race must never cost a live usage poll.
    let bail_unrotated = |profile_fetch: &mut crate::usage::ProfileFetchDecision| {
        if proactive {
            let result = fetch_raw(
                name,
                access_token,
                prev_plan.clone(),
                false,
                Some(activity),
                profile_fetch,
            );
            sent.set(true);
            match result {
                Ok(info) => FetchOutcome::live(name, info, None).with_profile_fetch(profile_fetch),
                Err(FetchError::RateLimited { retry_after, plan }) => {
                    FetchOutcome::cached(name, FetchStatus::RateLimited, None, retry_after)
                        .with_plan(plan.map(|p| *p))
                        .with_profile_fetch(profile_fetch)
                }
                Err(_) => FetchOutcome::cached(name, FetchStatus::Cached, None, None)
                    .with_profile_fetch(profile_fetch),
            }
        } else {
            // Reactive: the plain fetch above already ran and was refused (a
            // 401, or a 429 on a clock-expired token), so this bail's failure
            // mark rides that tick's request.
            bail_cached(profile_fetch)
        }
    };

    // The claim below refuses a spent ticket, but every credential write in
    // this pre-claim span — an adopted pair, a lifted or set quarantine —
    // would already have landed beside the new holder's own: a fetch tick
    // that lost the lease runs none of it. The check sits before the
    // rotation guard, so the bail holds and drops nothing. It sends no request
    // on either arm: the plain fetch a live proactive bail runs is one too.
    if spend_gate.lease_spent() {
        return bail_cached(&profile_fetch);
    }
    // Per-profile rotation lock across the ENTIRE rotation leg — the adopt
    // below mutates the same stored credential fields as a refresh persist,
    // so both hold the same guard as `rotate_one_inner` (guard OUTERMOST,
    // then config mutex + state flock inside). A held lock means another
    // holder, in this process or another, is rotating this account, and a fetch
    // worker must not park behind it: the tick waits on the worker only up to
    // its deadline, which a peer's hold can outlast. So the rotation is skipped
    // this fetch, as on a failed acquire, rather than touching the credentials
    // unguarded.
    let Ok(Some(rotation_guard)) = crate::runtime::RotationGuard::try_acquire(name) else {
        return bail_unrotated(&mut profile_fetch);
    };

    // Both adopts below resolve the same two tokens (ours + the live mirror's),
    // and every earlier leg's answers are still in the memo — an account uuid is
    // a property of the token, so `/profile` is asked once per token ever seen.
    let identity = memoized_identity(&|tok| crate::usage::fetch_account_uuid(tok));

    // Adopt before spending: when the ACTIVE profile's live file mirror already
    // holds a FRESHER same-account pair, the running claude rotated first —
    // adopt its pair (identity-guarded) instead of burning OUR single-use
    // refresh token against a family it just superseded.
    // Queue a refetch so the next tick polls with the adopted token; disk
    // cache serves this tick.
    // Ceiling: the adopt reaches exactly as far as `claude::read_claude_credentials`
    // does — the GLOBAL `~/.claude/.credentials.json`. A `LinkMode::Fake` host
    // (Windows without symlink privilege) keeps its second chain in the SESSION's
    // runtime copy, a different file, so that one is still unrecovered here.
    // Reaching it needs a profile → live-session lookup the scheduler does not
    // have; tracked on its own.
    if is_active
        && let Some(adopted) =
            crate::oauth::try_adopt_live_rotation(config, name, &rotation_guard, &identity)
    {
        if let Ok(mut q) = refetch.lock() {
            q.insert(name.to_string());
        }
        // Carry the adopted pair as `rotated` so the caller syncs the
        // in-memory TokenList — otherwise the queued refetch would run on the
        // superseded entry and spend the revoked refresh token.
        return FetchOutcome::cached(name, FetchStatus::Cached, Some(adopted), None);
    }

    let Some(rt) = refresh_token else {
        return bail_unrotated(&mut profile_fetch);
    };
    // The carry reads disk only and spends no refresh token, so it runs even
    // under a live session the rotation below must refuse — and it must run
    // FIRST: bailing at the macOS guard before it would strand a flagged
    // profile whose on-disk pair an external re-login through the session's
    // own chain already moved, leaving the stale quarantine to lift never.
    if let Some(outcome) = carry_external_rotation(config, name, rt, refetch) {
        return outcome;
    }
    // macOS only: clauth can't write the Keychain item this session's CC reads,
    // so rotating would sign it out (`runtime::rotation_blocked_by_live_session`).
    if crate::runtime::rotation_blocked_for(name) {
        return bail_unrotated(&mut profile_fetch);
    }
    // A standing `auth_broken` quarantine means the refresh token is already
    // known dead; spending it here is a guaranteed 400. The carry leg above
    // already ran, so a stale quarantine whose on-disk pair moved lifts before
    // this spend. `bail_unrotated` skips the spend, keeps the pre-rotation
    // context (a 401 stays Cached, an unmask-429 keeps its retry-after), and
    // still runs the live usage poll on the PROACTIVE arm (the access token is
    // still valid, so a refused rotation must never cost the live reading).
    // The first adopt leg above already ran (the Err-arm one sits behind the
    // refresh this bail skips), and login, carry and adopt each lift
    // the flag themselves, so no recovery path is blocked.
    if entry.auth_broken {
        return bail_unrotated(&mut profile_fetch);
    }
    let Ok(rule) = crate::oauth::send_rule(config, name, rt, &rotation_guard) else {
        return bail_unrotated(&mut profile_fetch).with_refresh_failed();
    };
    let rt = match rule {
        crate::oauth::SendRule::Send(rt) => rt,
        // The carry's shape: the store's newer login reaches the token list and
        // the next tick polls with it.
        crate::oauth::SendRule::Adopt(pair) => {
            if crate::oauth::adopt_disk_rotation(config, name, &rotation_guard).is_err() {
                return bail_unrotated(&mut profile_fetch);
            }
            if let Ok(mut q) = refetch.lock() {
                q.insert(name.to_string());
            }
            return FetchOutcome::cached(name, FetchStatus::Cached, Some(pair), None);
        }
        crate::oauth::SendRule::Quarantine => {
            crate::oauth::mark_auth_broken(config, name, true);
            return bail_unrotated(&mut profile_fetch);
        }
        crate::oauth::SendRule::NeverSpent => return bail_unrotated(&mut profile_fetch),
        crate::oauth::SendRule::Skip => {
            return bail_unrotated(&mut profile_fetch).with_refresh_failed();
        }
    };
    let rt = rt.as_str();
    let Some(claim) = claim_scheduler_spend_unless_shutting_down(activity, name, spend_gate) else {
        // The shutdown flag is set (a spend that started now could die between
        // the token endpoint's answer and its stage write), or this tick lost
        // the lease (the holder that took it owns the rotation): bail unrotated
        // — no token sent, no marker raised, no streak or quarantine.
        return bail_unrotated(&mut profile_fetch);
    };
    #[cfg(test)]
    run_claimed_rotation_hook(name);
    // `refresh_result` (not `refresh`) so the RefreshError variant survives — the
    // poll needs to tell a dead token (quarantine) from a transient blip (retry).
    // The exchange is this tick's request: the retry below follows it.
    sent.set(true);
    let rotation = crate::oauth::settle_refresh_answer(
        config,
        name,
        rt,
        crate::oauth::refresh_result(rt, crate::oauth::stored_scopes(config, name).as_deref()),
        &rotation_guard,
    );
    // The token answer hands the profile to the OAuth leg on every exit, where
    // the retry or bail fetch follows; the claim stays to the land.
    mark_activity(activity, name, ProfileActivity::Fetching);
    let minted = match rotation {
        Ok(t) => t,
        Err(e) => {
            // Nothing was minted, so nothing is left to land.
            drop(claim);
            // A failed refresh on the ACTIVE profile usually means the live
            // claude rotated first and revoked our copy — one more adopt
            // attempt (its mirror may have JUST surfaced the fresh pair)
            // before falling back. This same path re-runs every poll, so a
            // lagging store self-heals as soon as the mirror catches up (at
            // latest CC's next launch).
            if is_active
                && let Some(adopted) =
                    crate::oauth::try_adopt_live_rotation(config, name, &rotation_guard, &identity)
            {
                if let Ok(mut q) = refetch.lock() {
                    q.insert(name.to_string());
                }
                // Sync the adopted pair into the TokenList (see the
                // rotation-leg adopt above).
                return FetchOutcome::cached(name, FetchStatus::Cached, Some(adopted), None);
            }
            if refresh_failure_is_terminal(&e) {
                // Double-spend guard before quarantining: if the on-disk pair
                // moved past the token we just spent, another refresher
                // already rotated the chain — carry the fresh pair into the
                // TokenList (clearing any stale quarantine) and retry next
                // tick (disk cache serves this one). Only an
                // unchanged-credentials 400 is a real revocation. The adopt
                // above is the identity-guarded fast path for the ACTIVE
                // profile's live mirror, on every platform since the
                // `keychain_live()` term went; this re-read catches every
                // other racer (CC writing THROUGH an intact symlink, a
                // sibling clauth process). See `carry_external_rotation`.
                if let Some(outcome) = carry_external_rotation(config, name, rt, refetch) {
                    return outcome;
                }
                // A terminal failure (dead refresh token) quarantines the
                // account on this tick; a transient one leaves the flag and
                // retries. See `refresh_failure_is_terminal`.
                crate::oauth::mark_auth_broken(config, name, true);
                return bail_unrotated(&mut profile_fetch);
            }
            // Transient: the chain may still be good, so this account keeps
            // polling rather than quarantining. Count the failure — the streak
            // is the only thing that ladders the retry and names the state on
            // the row (`auth_broken` does neither for a profile it never flags).
            return bail_unrotated(&mut profile_fetch).with_refresh_failed();
        }
    };
    // Persist under the AppConfig mutex + state lock — matches every other rotation site
    // so a concurrent `rotate_one_inner` can't interleave, and keeps in-memory AppConfig in sync.
    let (access, new_refresh) = minted.pair();
    // The refresh already spent the old single-use token, so this pair is now the
    // only usable one — carry it back even when the persist below fails, or the
    // caller's live snapshot keeps the dead token and 400s every tick
    // (`auto_start_kick` carries its pair back for the same reason). A REFUSED
    // persist carries the store's pair instead, so the token list follows the
    // store; a store with no login drops the entry.
    let rotated: Option<RotatedTokens> = Some((access.clone(), new_refresh));
    match crate::oauth::apply_rotated_tokens_locked(
        config,
        name,
        &minted.sent_fp,
        &minted.creds,
        &minted.old_access,
    ) {
        Ok(()) => {}
        Err(crate::oauth::PersistError::Refused { store }) => {
            return match crate::oauth::PersistError::carried_pair(store.as_deref()) {
                Some(pair) => bail_to_cache(Some(pair), &profile_fetch),
                None => bail_to_cache(None, &profile_fetch).with_login_gone(),
            };
        }
        Err(crate::oauth::PersistError::Failed(_)) => {
            return bail_to_cache(rotated, &profile_fetch);
        }
    }
    // The pair is durable now.
    drop(claim);
    // A successful refresh + persist clears any prior auth-broken quarantine
    // (mirrors `ensure_installable`); a no-op when the flag was already clear.
    crate::oauth::mark_auth_broken(config, name, false);
    // A refresh mints a new token for the SAME account, so no `/profile` field can
    // change because of it — the hourly TTL governs the plan here exactly as it
    // does on the plain leg above. Force a pull when holding NO plan (never
    // fetched, or an earlier `/profile` failed), OR when we rotated because
    // `/usage` 429'd on a clock-expired token: the pre-rotation attempt already
    // spent this tick's `/profile` slot on the now-dead token (a discarded read),
    // so without the force the just-written TTL stamp would skip the live-token
    // pull and a canceled account's flip would wait a full hour.
    let force_profile = prev_plan.is_none() || unmask_429.is_some();
    match fetch_raw(
        name,
        &access,
        prev_plan,
        force_profile,
        Some(activity),
        &mut profile_fetch,
    ) {
        Ok(info) => FetchOutcome::live(name, info, rotated).with_profile_fetch(&profile_fetch),
        Err(FetchError::RateLimited { retry_after, plan }) => {
            // Retry itself rate-limited. Don't push to RefetchQueue — that risks
            // a rotate→429→enqueue→rotate cycle. The retry-after deferral governs.
            // The fresh-token `/profile` reading still rides along (a canceled
            // account 429s `/usage` even on a freshly rotated token).
            FetchOutcome::cached(name, FetchStatus::RateLimited, rotated, retry_after)
                .with_plan(plan.map(|p| *p))
                .with_profile_fetch(&profile_fetch)
        }
        Err(_) => {
            // Rotation succeeded but a transient error stopped the retry.
            // Push to RefetchQueue so we retry with the new token next tick
            // rather than waiting the full refresh interval.
            if let Ok(mut q) = refetch.lock() {
                q.insert(name.to_string());
            }
            bail_to_cache(rotated, &profile_fetch)
        }
    }
}

/// One profile's fetch result, carried back to update shared state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent fact about the attempt the landing reads, not state"
)]
struct FetchOutcome {
    name: ProfileName,
    info: Option<UsageInfo>,
    status: FetchStatus,
    /// Rotated token pair when the fetch path rotated OAuth; propagated into `TokenList`.
    rotated: Option<RotatedTokens>,
    /// `info` is a live API body (not a disk-cache fallback). Only live bodies
    /// may overwrite the store / disk cache in [`apply_outcome`].
    from_fetch: bool,
    /// `info` was read off rate-limit headers, not a `/usage` body: it carries
    /// the windows the response sent but no verdict on whether the plan has a
    /// 5h limit, so [`apply_outcome`] carries the stored mark forward.
    from_headers: bool,
    /// Server `retry-after` hint from a 429; [`apply_outcome`] turns it into a
    /// deferred next-fetch slot for this profile.
    retry_after: Option<Duration>,
    /// A token refresh failed WITHOUT the endpoint confirming the token is dead,
    /// so the chain is not quarantined and this profile keeps polling. Folded
    /// into the profile's `refresh_fail` streak by [`apply_outcome`], which is
    /// what ladders the cadence and names the state on the row.
    refresh_failed: bool,
    /// This tick sent a request for the account (a `/usage` fetch, a token
    /// rotation, or a usage probe answered with anything but the organization
    /// refusal) and served no live body. Folded into the profile's
    /// `last_fetch_failed` mark by [`apply_outcome`] -> [`update_streaks`]; a
    /// live body or a stand-down tick clears the mark, and a tick that sent
    /// nothing never carries this flag.
    /// Render-only — no cadence or backoff reads it.
    fetch_failed: bool,
    /// A rotation's persist refused because the store holds no login any more
    /// (a logout landed mid-rotation): the drain drops this profile's
    /// `TokenList` entry rather than poll one more tick on a gone login.
    login_gone: bool,
    /// A `/profile` reading fetched DESPITE a `/usage` 429 (a canceled account
    /// has been observed to keep 429ing `/usage`). Overlaid onto the cached snapshot by
    /// [`apply_outcome`] so only the tier advances — windows stay cached — and
    /// persisted so the flip survives the next tick. `Some` only on the ~hourly
    /// tick `/profile` is actually re-pulled, never per masked tick.
    plan_override: Option<PlanInfo>,
    /// The OAuth identity captured at spawn (the credential the entry was built
    /// under), stamped by [`fetch_oauth_due_with`] after the worker returns.
    oauth_identity: crate::usage::OAuthIdentity,
    /// The access token the entry held at spawn — the gate for the rotated-pair
    /// sync, which writes the pair only while the entry still holds it.
    sent_access_token: String,
    /// The `(name, OAuth)` epoch at spawn — section 2 writes memory only while it
    /// has not moved.
    epoch_at_spawn: u64,
    /// Whether the worker elected a `/profile` fetch this run (the split's
    /// decision); section 1 writes the durable stamp only on a match.
    profile_wanted: bool,
    /// The attempt instant the durable stamp + memo record, when `profile_wanted`.
    profile_attempt_at: Option<u64>,
    /// The `/profile` ride-along re-anchored the stored login to another account
    /// (A→B): the drain forgets the old account's memory after the hold.
    reanchored: bool,
    /// A status line reading ([`super::observed`]): [`apply_outcome_flagged`]
    /// folds it into the stored body, dating the windows it reads by the
    /// reading, and leaves the poll's status, streaks and cadence alone.
    tap: Option<super::observed::Spooled>,
}

impl FetchOutcome {
    /// A live API body — overwrites the store and disk cache.
    fn live(name: &ProfileName, info: UsageInfo, rotated: Option<RotatedTokens>) -> Self {
        Self {
            name: name.clone(),
            info: Some(info),
            status: FetchStatus::Fresh,
            rotated,
            from_fetch: true,
            from_headers: false,
            retry_after: None,
            refresh_failed: false,
            fetch_failed: false,
            login_gone: false,
            plan_override: None,
            oauth_identity: crate::usage::OAuthIdentity::default(),
            sent_access_token: String::new(),
            epoch_at_spawn: 0,
            profile_wanted: false,
            profile_attempt_at: None,
            reanchored: false,
            tap: None,
        }
    }

    /// A status line reading a Claude Code session took off its own reply.
    fn tapped(name: &ProfileName, reading: super::observed::Spooled) -> Self {
        Self {
            info: None,
            tap: Some(reading),
            ..Self::live(name, UsageInfo::default(), None)
        }
    }

    /// Mark this live body as a header reading, whose window set is the
    /// server's but carries no plan verdict.
    fn with_headers(mut self) -> Self {
        self.from_headers = true;
        self
    }

    /// Carry the worker's `/profile` decision (wanted, attempt instant, re-anchor)
    /// so the drain gates the durable stamp + memo on it.
    fn with_profile_fetch(mut self, decision: &crate::usage::ProfileFetchDecision) -> Self {
        self.profile_wanted = decision.wanted;
        self.profile_attempt_at = decision.attempted_at;
        self.reanchored = decision.reanchored;
        self
    }

    /// Mark this outcome as following a transient refresh failure. A `Fresh`
    /// outcome is unaffected in practice — [`update_streaks`] clears the streak
    /// on a live body regardless.
    fn with_refresh_failed(mut self) -> Self {
        self.refresh_failed = true;
        self
    }

    /// Mark this outcome as a tick that sent a request and served no live body.
    fn with_fetch_failed(mut self) -> Self {
        self.fetch_failed = true;
        self
    }

    /// Mark this outcome as carrying a refused persist whose store holds no
    /// login: the drain drops the profile's `TokenList` entry.
    fn with_login_gone(mut self) -> Self {
        self.login_gone = true;
        self
    }

    /// A disk-cache fallback (`status` downgrades to `Failed` when no cache
    /// exists) — may only cold-fill an absent store entry.
    fn cached(
        name: &ProfileName,
        status: FetchStatus,
        rotated: Option<RotatedTokens>,
        retry_after: Option<Duration>,
    ) -> Self {
        let (info, status) = load_cached_with_status(name, status);
        Self {
            name: name.clone(),
            info,
            status,
            rotated,
            from_fetch: false,
            from_headers: false,
            retry_after,
            refresh_failed: false,
            fetch_failed: false,
            login_gone: false,
            plan_override: None,
            oauth_identity: crate::usage::OAuthIdentity::default(),
            sent_access_token: String::new(),
            epoch_at_spawn: 0,
            profile_wanted: false,
            profile_attempt_at: None,
            reanchored: false,
            tap: None,
        }
    }

    /// Carry a `/profile` plan fetched despite a `/usage` 429 into this cached
    /// bail. [`apply_outcome`] overlays it onto the cached windows so the tier
    /// advances (a canceled account flips Pro → Free/canceled) even though the
    /// windows stay stale. No-op when the plan is absent.
    fn with_plan(mut self, plan: Option<PlanInfo>) -> Self {
        self.plan_override = plan;
        self
    }
}

/// How long after a kick a lagging Fresh `/usage` body may still report the
/// just-opened window closed (the same 5-min ceiling as the degraded fetch
/// floor). Past it the wire's closed reading wins — a server-side reset (e.g.
/// a subscription upgrade) must reach the surfaces within minutes, not wait
/// out the window's own `resets_at`. Both ends of the comparison are wall clock
/// because `open_at` survives a restart, so a backward clock step of N seconds
/// extends the carry by up to N: accepted, since the horizon is a grace for a
/// lagging read and `resets_at` still bounds the window's liveness.
const KICK_LAG_HORIZON_SECS: i64 = 300;

/// Patch a just-kicked live 5h window back into a Fresh body that lags it. A
/// kick opens the window before `/usage` reflects it, so a Fresh body fetched
/// in the same tick can still report the window closed; writing it verbatim
/// would re-lapse the window and re-fire the kick. When `fresh` has no live 5h
/// window but `prev` holds one a kick opened — `open_at` stamped no more than
/// [`KICK_LAG_HORIZON_SECS`] ago, by this process or, through the seeded cache,
/// an earlier one — keep `prev`'s window and its stamp, so the next lagging
/// tick re-derives the bound instead of carrying the window until its own
/// `resets_at`. Any other live `prev` (wire-sourced, or a kick past the horizon
/// — e.g. a server-side reset such as a subscription upgrade) takes `fresh`
/// verbatim, so the wire's verdict wins once the kick's lag can have passed. A
/// genuine new window (live in `fresh`) or a still-closed `prev` is left
/// untouched.
fn preserve_live_window(
    mut fresh: UsageInfo,
    prev: Option<&UsageInfo>,
    now_secs: i64,
) -> UsageInfo {
    if !five_hour_live(&fresh, now_secs)
        && let Some(prev) = prev
        && five_hour_live(prev, now_secs)
        && prev
            .open_at
            .is_some_and(|open_at| now_secs - open_at <= KICK_LAG_HORIZON_SECS)
    {
        fresh.five_hour = prev.five_hour.clone();
        fresh.open_at = prev.open_at;
    }
    fresh
}

/// True iff we hold a fetched usage entry for `name` whose 5h window is absent
/// or already past its reset — the signal to open a fresh window. A plan with
/// no 5h limit has no window to open, so a marked entry is never lapsed. An
/// ABSENT store entry (never fetched this run) returns false on purpose: fetch
/// first, kick next tick, so a cold cache never kicks blind on a window that
/// may already be live.
///
/// Reads the OAuth store, NOT the picker: the auto-start kick spends the stored
/// OAuth access token and never routes through `base_url`
/// ([`crate::oauth::auto_start_kick`]), so the window the kick opens is the
/// Anthropic 5h window the OAuth leg reads. A hybrid's provider windows are the
/// walk's input, not this gate's.
fn window_lapsed(store: &UsageStore, name: &ProfileName, now_secs: i64) -> bool {
    let Ok(s) = store.lock() else {
        return false;
    };
    let Some(info) = s.get(name.as_str()) else {
        return false;
    };
    !info.no_five_hour_limit && !five_hour_live(info, now_secs)
}

/// A fresh body shows the aggregate 7d window rolled over from the hard cap
/// while the 5h window is live: the account was dead on weekly quota and is
/// fresh again, so one re-test kick is owed ([`should_open_window`]'s pending
/// arm). Pure — the caller owns the store reads and the flag write.
///
/// The HARD cap ([`crate::fallback::WEEKLY_HARD_BLOCK_PCT`]) is the gate, not
/// the soft switch line: below the cap the messages endpoint still serves, so
/// a kick re-tests nothing, and the recovery scans own the soft-line return.
/// The 5h liveness gate keeps the LAPSED case on the lapsed leg — there the
/// kick OPENS a window and belongs behind the queue's spacing.
fn weekly_reset_pending(prev: &UsageInfo, info: &UsageInfo, now_secs: i64) -> bool {
    let Some(prev_week) = prev
        .seven_day
        .as_ref()
        .filter(|w| w.utilization >= crate::fallback::WEEKLY_HARD_BLOCK_PCT)
    else {
        return false;
    };
    let (Some(prev_reset), Some(new_reset)) = (
        prev_week.resets_at.as_deref().and_then(iso_to_epoch_secs),
        info.seven_day
            .as_ref()
            .and_then(|w| w.resets_at.as_deref())
            .and_then(iso_to_epoch_secs),
    ) else {
        return false;
    };
    new_reset > prev_reset && five_hour_live(info, now_secs)
}

/// Current poll-health counts for `name` (default when absent or poisoned).
/// Read alone and released before any higher-ranked lock — POLL_STREAK(220)
/// sits below USAGE_STORE(300), so it must not be held across `window_lapsed`.
fn poll_streak(streaks: &PollStreaks, name: &ProfileName) -> StreakCounts {
    streaks
        .lock()
        .ok()
        .and_then(|m| m.get(name.as_str()).copied())
        .unwrap_or_default()
}

/// Current consecutive-429 streak for `name` (0 when absent or poisoned) — the
/// rate-limit axis of [`poll_streak`].
fn rate_limit_streak(streaks: &PollStreaks, name: &ProfileName) -> u32 {
    poll_streak(streaks, name).rate_limit
}

/// Every profile's streak counts, copied out under one short lock. Taken at the
/// call site rather than inside [`partition_due`] so POLL_STREAK(220) is never
/// held under the `LastFetched`(200)/`Activity` locks that live there.
fn streak_snapshot(streaks: &PollStreaks) -> HashMap<String, StreakCounts> {
    streaks.lock().map(|m| m.clone()).unwrap_or_default()
}

/// Current consecutive provider-429 streak for `name` (0 when absent or
/// poisoned) — the third-party twin of [`rate_limit_streak`].
fn third_party_rate_limit_streak(streaks: &ThirdPartyStreaks, name: &ProfileName) -> u32 {
    streaks
        .lock()
        .ok()
        .and_then(|m| m.get(name.as_str()).copied())
        .unwrap_or_default()
}

/// Third-party analogue of [`update_streaks`]'s `rate_limit` axis. A live body
/// clears the streak (the provider is serving again); a provider 429 bumps it;
/// anything else — [`FetchStatus::AuthExpired`] (a dead credential, not a dead
/// channel) and a transient `Cached`/`Failed` blip alike — leaves it, so the
/// ramp survives a mid-storm non-429 outcome exactly as the OAuth axis does.
/// Leaf lock, taken and released before the caller touches any other store.
fn update_third_party_streak(streaks: &ThirdPartyStreaks, name: &ProfileName, status: FetchStatus) {
    let Ok(mut m) = streaks.lock() else {
        return;
    };
    match status {
        FetchStatus::Fresh => {
            m.remove(name.as_str());
        }
        FetchStatus::RateLimited => {
            let count = m.entry(name.to_string()).or_default();
            *count = count.saturating_add(1);
        }
        FetchStatus::Cached | FetchStatus::Failed | FetchStatus::AuthExpired => {}
    }
}

/// What a third-party fetch outcome says about the api KEY, for the live
/// key-rejection set. Only a fetch that authenticated with the key
/// ([`ThirdPartyEntry::fetch_key_fingerprint`]) says anything: its refusal
/// marks the member broken and its live body clears the mark. Every other
/// outcome — a transient, a panic, and any outcome of a fetch that never read
/// the key (Alibaba's console-only quota, live or lapsed) — leaves it.
#[derive(Clone, Copy)]
enum KeyVerdictUpdate {
    /// A fetch that sent the api key was refused: mark the member broken.
    DeadKey,
    /// A fetch that sent the api key returned a live body: clear any mark.
    NotDeadKey,
    /// Nothing about the key was measured: leave the mark as it is.
    Unchanged,
}

/// The key-rejection twin of [`update_third_party_streak`]: a dead login — an
/// api KEY the provider rejected, or a refused setup token (the credential a
/// member's sessions spend — never a lapsed Alibaba console session) — marks
/// the member broken for the chain walks, recorded against the credential
/// fingerprint it failed under (so a re-key or a re-mint drops out at once). A
/// live body under the credential clears the mark, as does any non-refused
/// probe answer; every other fetch outcome leaves it standing (see
/// [`KeyVerdictUpdate`]). The durable twin is
/// `profile_cache::DEAD_KEY_FILE` for a key and
/// `profile_cache::THIRD_PARTY_AUTH_FILE` for a setup token, which the seed and
/// re-sync ([`crate::usage::sync_dead_logins`]) fold back in.
fn update_third_party_broken(
    broken: &ThirdPartyBroken,
    name: &ProfileName,
    update: KeyVerdictUpdate,
    fingerprint: u64,
) {
    let Ok(mut m) = broken.lock() else {
        return;
    };
    match update {
        KeyVerdictUpdate::DeadKey => {
            m.insert(name.to_string(), fingerprint);
        }
        KeyVerdictUpdate::NotDeadKey => {
            m.remove(name.as_str());
        }
        KeyVerdictUpdate::Unchanged => {}
    }
}

/// Names in the live key-rejection set whose CURRENT config profile still
/// carries the recorded fingerprint. `broken` is a pre-cloned snapshot of the
/// `ThirdPartyBroken` map (taken under its own guard, before `config`), and
/// `profiles` is the SAME config snapshot the caller builds the chain/render
/// state from — so a key replacement or conversion drops out the moment the
/// config write lands, never gated on the separately refreshed
/// `ThirdPartyList`. A deleted, converted or re-keyed profile drops out at
/// once — the same failure class `filter_suppressed` fixes by keying on the
/// fingerprint. Read by the scans to union into `broken`, and by the TUI/daemon
/// to hand the render and dispatch paths a pre-read set.
pub(crate) fn current_key_rejected_names(
    broken: &HashMap<String, u64>,
    profiles: &[crate::profile::Profile],
) -> Vec<ProfileName> {
    let current: HashMap<String, u64> = profiles
        .iter()
        .filter_map(|p| dead_login_fingerprint(p).map(|fp| (p.name.to_string(), fp)))
        .collect();
    broken
        .iter()
        .filter(|(name, fp)| current.get(name.as_str()) == Some(fp))
        .map(|(name, _)| ProfileName::from(name.clone()))
        .collect()
}

/// Whether a queued switch-away is stale because a repair landed between the
/// scan's queue and the dispatch. `cause` is the record's own key-rejection
/// source `(active, recorded fingerprint)`, present only when key rejection
/// caused the decision — a cause-absent record (an ordinary exhaustion/home
/// decision) is never stale, whatever the ambient broken map now holds. With a
/// cause, the switch-away drops once the active's fresh config fingerprint no
/// longer matches the recorded one (re-keyed, converted, or deleted) and stays
/// while it still matches.
pub(crate) fn queued_switch_away_is_stale(
    cause: Option<&(String, u64)>,
    profiles: &[crate::profile::Profile],
) -> bool {
    let Some((active, recorded)) = cause else {
        return false;
    };
    let Some(profile) = profiles.iter().find(|p| p.name.as_str() == active) else {
        return true;
    };
    dead_login_fingerprint(profile) != Some(*recorded)
}

/// Whether `run_fetch` should fire the auto-start kick. Mid-`/usage`-429-streak
/// (`streak != 0`) the kick is off — the endpoint is already throttling and a kick
/// on a still-valid token can neither rotate nor open anything (see
/// `auto_start_kick`) — with ONE exception (issue #83, owner ruling 2026-09-18):
/// a member a live `follows_chain` session runs on (`hosts_chain_session`) still
/// re-tests. The storm is exactly what blinds `/usage`, so the kick's own
/// rejected verdict is then the only signal that can mint the switch-grade block
/// the walk's `kick_rejected` bypass routes on; without this leg the session
/// sits on a dead member for the storm's whole duration. The streak gate is the
/// only leg relaxed — every pacing below applies unchanged, each on its own
/// leg's clock: the lapsed leg rides the block ladder (and the queue's
/// election-failure skip), the live-window re-test the poll cadence.
/// Two firing modes:
///   * LAPSED window → open it, paced by the kick's own decaying retry clock
///     (`kick_due`, [`kick_retry_due`]) so a still-dead endpoint isn't re-hit
///     every due slot.
///   * LIVE window + a standing block → RE-TEST it, on the POLL cadence (ignoring
///     the deep `kick_due` backoff). Load-bearing: a live 5h window can be a
///     Claude-web open while Claude Code's `/v1/messages` stays 429'd for this
///     account, so window liveness does NOT clear the block — only a landed kick
///     does (`note_kick_outcome` `opened`). The lapsed-window backoff can ladder
///     to ~15min; honoring it here would leave the chain refusing to switch back
///     in long after the account recovered, so a reopened window re-tests every
///     poll (~one refresh interval) until a kick lands or 429s afresh.
///
/// `queue_due` (the interleaved queue gate, `usage::auto_start_queue`) narrows the
/// LAPSED leg only. The re-test leg stays ungated on purpose: it is a health
/// probe on an already-open window whose verdict the fallback chain routes on
/// (`kick_block_switch_grade`), not a window open, so delaying it by up to
/// `5h / N` would leave the chain refusing to switch back to an account that
/// had already recovered.
///
/// The pending leg is the re-test's event-driven twin: a live window whose
/// weekly quota just reset gets ONE kick on the poll cadence (no backoff, no
/// queue — the kick opens nothing). A landed kick proves the account; a 429
/// records a block the `has_block` leg continues from.
fn should_open_window(
    streak: u32,
    hosts_chain_session: bool,
    window_lapsed: bool,
    kick_due: bool,
    has_block: bool,
    queue_due: bool,
    weekly_reset_pending: bool,
) -> bool {
    if streak != 0 && !hosts_chain_session {
        return false;
    }
    if window_lapsed {
        kick_due && queue_due
    } else if weekly_reset_pending {
        true
    } else {
        has_block
    }
}

/// The auto-start firing decision for `run_fetch`, factored out so it has a test
/// seam (`run_fetch` itself is HTTP-bound). Reads the streak, window, and kick
/// block for `name` and applies [`should_open_window`] — the `has_block` wiring
/// (`block.is_some()`) is the live-window re-test's load-bearing plumbing, and
/// `hosts` carries the mid-storm exception's hosting fact (issue #83). Locks
/// are taken one at a time (never nested), so no rank-order constraint applies.
// One arg over the lint's bar for the same reason as `run_fetch`: every one is a
// distinct input the kick decision reads, and a bundle would only rename the
// coupling.
#[allow(clippy::too_many_arguments)]
fn auto_start_should_kick(
    streaks: &PollStreaks,
    store: &UsageStore,
    kick_blocks: &KickBlocks,
    weekly_reset_kicks: &WeeklyResetKicks,
    hosts: &HashSet<String>,
    name: &ProfileName,
    now_secs: i64,
    queue_due: bool,
) -> bool {
    // A plan with no 5h limit has no window for either leg to open or re-test:
    // the lapsed leg is already false for it, and a standing block would
    // otherwise keep firing the live-window re-test for a window that cannot
    // exist. Read alone and released before any other store.
    let no_five_hour_limit = store
        .lock()
        .ok()
        .and_then(|s| s.get(name.as_str()).map(|i| i.no_five_hour_limit))
        .unwrap_or(false);
    if no_five_hour_limit {
        return false;
    }
    let block = kick_block(kick_blocks, name);
    let weekly_reset_pending = weekly_reset_kicks
        .lock()
        .ok()
        .is_some_and(|m| m.contains(name));
    should_open_window(
        rate_limit_streak(streaks, name),
        hosts.contains(name.as_str()),
        window_lapsed(store, name, now_secs),
        kick_retry_due(block.as_ref(), now_secs),
        block.is_some(),
        queue_due,
        weekly_reset_pending,
    )
}

/// Whether `row` is a chain-following session the decision leg would move: not
/// isolated, and its session still running, probed on the member it currently
/// runs as. Shared by [`scan_session_switches`] and [`chain_session_hosts`] so a
/// row can never count as hosting for the kick gate while the decision leg
/// refuses to move it (or the reverse).
fn row_follows_chain_live(row: &crate::live_sessions::LiveSession) -> bool {
    row.follows_chain && !row.isolated && {
        // `gc_stale_runtimes` reaps rows at daemon STARTUP, not per tick, so a
        // SIGKILLed session's row outlives the whole daemon run — and while the
        // child it recorded still runs, the session does too.
        row.session_is_live()
    }
}

/// The members a live `follows_chain` session currently runs as — the hosting
/// fact behind [`should_open_window`]'s mid-storm exception (issue #83).
/// Attribution matches the decision leg and the tally: `current_member`, which
/// the executor writes only on a session's FIRST swap, so a session that never
/// moved is still running as the account it launched on.
///
/// Read only while some due profile carries a nonzero `/usage` 429 streak — the
/// one state where the hosting fact can change a decision — so the steady state
/// pays nothing and a storm adds one registry read per tick, beside the one
/// [`scan_session_switches`] already does.
fn chain_session_hosts(due: &[TokenEntry], streaks: &PollStreaks) -> HashSet<String> {
    if !due.iter().any(|e| rate_limit_streak(streaks, &e.name) != 0) {
        return HashSet::new();
    }
    crate::live_sessions::list()
        .into_iter()
        .filter(row_follows_chain_live)
        .map(|row| row.current_member.unwrap_or(row.start_profile))
        .collect()
}

/// Copy of `name`'s kick block (`None` when absent or poisoned). Read alone and
/// released immediately — KickBlockState(230) is a leaf like PollStreak.
fn kick_block(blocks: &KickBlocks, name: &ProfileName) -> Option<KickBlock> {
    blocks
        .lock()
        .ok()
        .and_then(|m| m.get(name.as_str()).copied())
}

/// Fold one more kick 429 into the block: the streak climbs the shared
/// [`rate_limit_backoff_ms`] ladder (10s ×3, 15min cap), clamped to the
/// limiter's advertised ceiling — once that passes, the next tick is always due.
fn kick_block_after_429(prev: Option<KickBlock>, rl: &KickRateLimit, now_secs: i64) -> KickBlock {
    let streak = prev.map_or(1, |b| b.streak.saturating_add(1));
    // The ladder fn itself is uncapped — each call site applies its own cap
    // (the fetch deferrals the #74 5min floor, this block `MAX_RETRY_AFTER_MS`).
    // Without it a header-less deep streak schedules hours out and wedges the
    // window closed long after the limiter relents.
    let ladder_secs = (rate_limit_backoff_ms(streak).min(MAX_RETRY_AFTER_MS) / 1000).max(1) as i64;
    let mut next_retry = now_secs.saturating_add(ladder_secs);
    if let Some(until) = rl.until_epoch_secs {
        next_retry = next_retry.min(until);
    }
    KickBlock {
        streak,
        rejected: rl.rejected,
        until: rl.until_epoch_secs,
        next_retry,
    }
}

/// Whether a blocked profile may kick again. `next_retry` is already clamped to
/// the advertised ceiling, so a passed ceiling is always due.
fn kick_retry_due(block: Option<&KickBlock>, now_secs: i64) -> bool {
    block.is_none_or(|b| now_secs >= b.next_retry)
}

/// Whether a kick block is switch-grade — strong enough to rotate the fallback
/// chain around its profile: the limiter's own `rejected` verdict, confirmed by
/// at least two consecutive kicks, with the advertised ceiling still ahead. A
/// single header-less burst 429 gets the pill and the backoff but never moves
/// the chain.
pub(crate) fn kick_block_switch_grade(block: &KickBlock, now_secs: i64) -> bool {
    block.rejected && block.streak >= 2 && block.until.is_some_and(|u| now_secs < u)
}

/// Names whose live kick block is switch-grade ([`kick_block_switch_grade`]),
/// copied out under one short leaf lock for the auto-switch/recovery scans.
pub(crate) fn kick_rejected_names(blocks: &KickBlocks, now_secs: i64) -> Vec<ProfileName> {
    blocks
        .lock()
        .map(|m| {
            m.iter()
                .filter(|(_, b)| kick_block_switch_grade(b, now_secs))
                .map(|(n, _)| ProfileName::from(n.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Every switch-grade kick block's advertised lift (epoch secs), keyed by profile
/// name, read under one leaf lock. Same [`kick_block_switch_grade`] rule the
/// auto-switch walk routes around, so the Fallback tab's blocked-reason chip
/// flags a kick-rejected member without re-deriving the predicate. Read before
/// the Config lock (rank order: KickBlockState 230 < Config 400).
pub(crate) fn switch_grade_kick_lifts(blocks: &KickBlocks) -> HashMap<String, i64> {
    let now = now_epoch_secs();
    blocks
        .lock()
        .map(|m| {
            m.iter()
                .filter(|(_, b)| kick_block_switch_grade(b, now))
                .filter_map(|(n, b)| b.until.map(|u| (n.clone(), u)))
                .collect()
        })
        .unwrap_or_default()
}

/// Fold a kick's outcome into the block map + its per-profile cache file, and
/// logline the state TRANSITIONS only (silent while a streak merely grows).
/// Split so the kick leg's two-part gate can cover them: the DISK half
/// ([`note_kick_block_disk`]) runs inside the flock on an identity match, the
/// memory half here runs only while the epoch has not moved.
fn note_kick_outcome(
    blocks: &KickBlocks,
    name: &ProfileName,
    opened: bool,
    next: Option<KickBlock>,
    now_secs: i64,
) {
    note_block_outcome(blocks, name, opened, next, now_secs, BlockSource::Kick);
}

/// [`note_kick_outcome`] for either source of a kick block, which only the log
/// lines tell apart.
fn note_block_outcome(
    blocks: &KickBlocks,
    name: &ProfileName,
    opened: bool,
    next: Option<KickBlock>,
    now_secs: i64,
    source: BlockSource,
) {
    let prev = kick_block(blocks, name);
    if opened {
        if prev.is_some() {
            if let Ok(mut m) = blocks.lock() {
                m.remove(name.as_str());
            }
            match source {
                BlockSource::Kick => logline!("{name}: 5h auto-start unblocked, kick accepted"),
                BlockSource::Probe => logline!("{name}: usage probe accepted, block lifted"),
            }
        }
        return;
    }
    let Some(next) = next else {
        return;
    };
    if let Ok(mut m) = blocks.lock() {
        m.insert(name.to_string(), next);
    }
    if prev.is_none() {
        let ceiling = next
            .until
            .map(|u| {
                format!(
                    ", api ceiling in {}",
                    humanize_duration(u.saturating_sub(now_secs))
                )
            })
            .unwrap_or_default();
        match source {
            BlockSource::Kick => logline!(
                "{name}: 5h auto-start kick rate-limited (rejected: {}){ceiling}; backing off",
                next.rejected
            ),
            BlockSource::Probe => logline!(
                "{name}: usage probe rate-limited (rejected: {}){ceiling}",
                next.rejected
            ),
        }
    }
}

/// What answered for a kick block: the auto-start kick, or the usage probe on
/// an account that never kicks. Only the log lines tell them apart.
#[derive(Clone, Copy)]
enum BlockSource {
    Kick,
    Probe,
}

/// The kick block's durable write (`kick_block.json`), run inside section 1's
/// flock hold. `next` is the block computed off the memory map by the caller, so
/// no ranked lock is taken under the flock.
fn note_kick_block_disk(name: &ProfileName, opened: bool, next: Option<KickBlock>) {
    if opened {
        remove_profile_cache(name, KICK_BLOCK_CACHE_FILE);
    } else if let Some(next) = next {
        write_profile_cache_for(Harness::Claude, name, KICK_BLOCK_CACHE_FILE, &next);
    }
}

/// The kick's section-1 verdict, split so a flock TIMEOUT is distinguishable
/// from a stored-identity MISMATCH: the timeout keeps the kick's backoff memory
/// writes as cadence (F5), the mismatch writes nothing (A13).
enum KickLanding {
    /// Stored identity matched the spawn identity: the durable block was
    /// written inside the hold.
    Matched,
    /// Stored identity differs (or is unreadable): nothing was written.
    Mismatch,
    /// The flock could not be taken within the wait budget (a peer wedge):
    /// nothing was written on disk.
    Timeout,
}

/// Section 1 for the kick leg: one state-flock hold, compare the spawn identity
/// against the stored one (unreadable reads as a mismatch), and write the
/// durable block + queue-open history line only on a match. The kick hold
/// consults the tick's `timed_out` flag (once any landing or kick hold of the
/// tick has timed out, the later holds skip without waiting); the worker's
/// `/profile` ride-along keeps its own normal wait. A spent `lease` ticket
/// reads as a mismatch, checked inside the hold and again on a timeout, so a
/// tick that lost the lease writes neither the block nor its backoff.
fn kick_section1(
    name: &ProfileName,
    oauth_identity: &crate::usage::OAuthIdentity,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
    disk_write: impl FnOnce(),
) -> KickLanding {
    match crate::lock::with_state_lock_flag(timed_out, |_held| {
        if !lease_is_current(lease) {
            return Ok(false);
        }
        let (disk, unreadable) = crate::usage::read_oauth_for_compare(name);
        let ok = !unreadable && !crate::usage::oauth_changed(oauth_identity, &disk);
        if ok {
            disk_write();
        }
        Ok::<bool, anyhow::Error>(ok)
    }) {
        Ok(true) => KickLanding::Matched,
        Ok(false) => KickLanding::Mismatch,
        // A timed-out hold wrote nothing either way; the lease term only keeps
        // a spent ticket from reading the timeout as a readable landing, since
        // the timeout arm's whole job is to keep the memory backoff cadence,
        // which a tick that lost the lease must not write.
        Err(e)
            if e.downcast_ref::<crate::lock::StateLockTimeout>().is_some()
                && lease_is_current(lease) =>
        {
            KickLanding::Timeout
        }
        Err(_) => KickLanding::Mismatch,
    }
}

/// Overwrite the in-memory kick blocks with each profile's on-disk cache file —
/// the standdown mirror of the fetching instance's write-through, and the
/// bootstrap seed so a restart doesn't forget a live block. All file IO happens
/// before the single lock take.
fn sync_kick_blocks_from_cache(blocks: &KickBlocks, names: &[String]) {
    let loaded: Vec<(String, Option<KickBlock>)> = names
        .iter()
        .map(|n| {
            (
                n.clone(),
                load_profile_cache(&ProfileName::from(n.clone()), KICK_BLOCK_CACHE_FILE),
            )
        })
        .collect();
    if let Ok(mut m) = blocks.lock() {
        for (name, block) in loaded {
            match block {
                Some(b) => {
                    m.insert(name, b);
                }
                None => {
                    m.remove(&name);
                }
            }
        }
    }
}

/// The accounts without a pair, whose kick block the probe sets: they are on
/// no token list, so [`sync_kick_blocks_from_cache`] reads them beside it,
/// probe on or off, since a block outlives the switch-off.
fn pairless_kick_names(config: &crate::profile::AppConfig) -> Vec<String> {
    config
        .profiles
        .iter()
        .filter(|p| oauth_without_pair(p))
        .map(|p| p.name.to_string())
        .collect()
}

/// The switch-grade kick blocks read off DISK rather than a live scheduler's
/// memory — the daemonless mirror of [`kick_rejected_names`], over the same
/// `kick_block.json` files [`sync_kick_blocks_from_cache`] bootstraps from and
/// the same [`kick_block_switch_grade`] predicate.
///
/// Exists for the auto-start queue's membership rule
/// ([`crate::usage::auto_start_queue_members`]), which every surface must answer
/// identically or publish a queue the election is not running. `clauth status
/// --json` has no scheduler to ask, and a blocked member left in would take a
/// position and inflate `N` for as long as the limiter's advertised ceiling
/// stands — hours — shortening every OTHER member's published `next_open_at`
/// against a gap the election never applies (review round 4).
pub(crate) fn switch_grade_kick_blocked_from_cache(
    names: &[ProfileName],
    now_secs: i64,
) -> Vec<ProfileName> {
    names
        .iter()
        .filter(|n| {
            load_profile_cache::<KickBlock>(n, KICK_BLOCK_CACHE_FILE)
                .is_some_and(|b| kick_block_switch_grade(&b, now_secs))
        })
        .cloned()
        .collect()
}

/// Elect this tick's single queue opener and stamp it onto `due`.
///
/// The interleaved auto-start queue (`usage::auto_start_queue`): with several accounts on
/// `auto_start` every window reopens the instant it lapses, so they stay in
/// whatever phase they booted with and all reset together. Spacing their opens
/// by `5h / N` instead puts a fresh window within reach every `5h / N`.
///
/// Two decisions live here rather than in the worker, and both need the whole
/// picture at once:
///
///   * **Queue SIZE** comes from [`crate::usage::auto_start_queue_members`] — every member
///     that participates over time — not from `due` (only those whose cadence
///     slot came up this tick). Sizing off `due` would swing `N`, and with it
///     the gap, every tick. That rule also drops the members that cannot open a
///     window at all, so the queue never reserves a slot for a corpse and
///     spreads the live members too thin. One exclusion comes free on top: a
///     spent account under `refresh_spent_accounts = false` was already dropped
///     from `due`, so it can be a member but never the winner.
///   * **The winner** is elected from the queue members due THIS tick, because
///     [`fetch_oauth_due_with`] fans out one worker per profile and two workers
///     consulting the queue anchor concurrently would both kick.
///
/// Candidates are built BEFORE the anchor is read, so a tick with nothing lapsed
/// answers without one. That ordering is what pays for
/// [`crate::usage::queue_anchor`]'s history replay: the two paths agree (an
/// election no one can win stamps every member shut, exactly as the gap branch
/// does), and the replay is left to the ticks where a window is actually wanted.
///
/// With the toggle off `auto_start_queue_members` is empty, so every entry keeps the
/// permissive `may_open_window` that [`collect_tokens`] set — exactly the pre-queue
/// behaviour.
fn elect_auto_start_queue(
    state: &SchedulerState,
    due: &mut [TokenEntry],
    interval_ms: u64,
    now_secs: i64,
) {
    // Kick blocks first (KickBlockState 230), then the config (400) — read and
    // released before the store below, since Config outranks UsageStore(300)
    // and the two must not nest.
    let blocked = kick_rejected_names(&state.kick_blocks, now_secs);
    // The canceled exclusion reads the OAuth store's plan, snapshotted before
    // the config lock (UsageStore 300 < Config 400).
    let usage = crate::fallback::usage_snapshot(&state.store);
    // Two lists from the one config read: `queue` (members, minus the real
    // blocked set) sizes the gap and elects, `profiles` (the FULL list) is
    // the anchor input — a window open is a window open, whoever holds it.
    let (queue, profiles) = state
        .config
        .lock()
        .map(|c| {
            (
                crate::usage::auto_start_queue_members(
                    &c,
                    &blocked,
                    |n| crate::fallback::refuses_service_from_usage(n, &usage),
                    |n| usage.get(n.as_str()).is_some_and(|i| i.no_five_hour_limit),
                ),
                c.profiles
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_default();
    if queue.is_empty() {
        return;
    }

    // Non-members are never stamped by any of the three loops below:
    // `auto_start_queue_members` excludes `auth_broken` and switch-grade-blocked
    // profiles, which can never be elected, so writing them `false` would deny
    // them the lapsed leg on every tick — and since only a landed kick clears a
    // block, permanently. They keep [`collect_tokens`]'s permissive default and
    // retry on the `kick_retry_due` ladder exactly as before the queue.
    let shut = |due: &mut [TokenEntry]| {
        for entry in due.iter_mut().filter(|e| queue.contains(&e.name)) {
            entry.may_open_window = false;
        }
    };

    let candidates: Vec<crate::usage::Candidate<'_>> = queue
        .iter()
        .filter(|name| due.iter().any(|d| &d.name == *name))
        .map(|name| crate::usage::Candidate {
            name: name.as_str(),
            lapsed: window_lapsed(&state.store, name, now_secs),
            failures: crate::usage::queue_failures(&state.auto_start_queue, name, now_secs),
        })
        .collect();
    // Nothing lapsed, so nothing wants a window: `elect_queue_member` elects on
    // `lapsed` alone, so the election below could only return `None` and stamp
    // every member shut — which is what the gap branch does too. Answering here
    // is the same outcome by both paths, and it is what keeps the anchor's
    // history replay off the ticks it could not change: this is the majority of
    // every cycle (all windows live, the gap long since elapsed), and an idle
    // window's boundary oscillates ±1s around its minute anchor on every
    // recompute, so a polled account appends history on every single poll.
    if !candidates.iter().any(|c| c.lapsed) {
        shut(due);
        return;
    }

    let gap = crate::usage::queue_gap_secs(queue.len(), interval_ms);
    // The anchor replays every profile's history (the full list), while the
    // member list keeps sizing the gap and electing — so an open on a
    // non-member still gates the queue.
    let anchor = crate::usage::queue_anchor(&state.auto_start_queue, &profiles, now_secs, gap);
    if !crate::usage::queue_due(anchor, now_secs, gap) {
        // Inside the gap: no MEMBER opens a window this tick. The re-test leg
        // is untouched — `should_open_window` only consults the queue on the
        // lapsed leg, so a standing kick block still gets probed on the poll
        // cadence.
        shut(due);
        return;
    }

    let elected = crate::usage::elect_queue_member(&candidates).map(str::to_string);
    // Members only, same as `shut` above: a non-member stamped by this loop
    // could never win it back.
    for entry in due.iter_mut().filter(|e| queue.contains(&e.name)) {
        entry.may_open_window = elected.as_deref() == Some(entry.name.as_str());
    }
}

/// The one line that says a queue open FIRED.
///
/// [`note_kick_outcome`] speaks on state TRANSITIONS only — it logs a kick that
/// cleared a standing block and stays silent on the happy path — so a landed
/// queue open was invisible on every surface: nothing in the daemon log,
/// nothing in the TUI's. This is the line that answers "did the queue
/// open fire?".
///
/// `next in` is the gap itself, because [`crate::usage::note_queue_open`] has
/// just moved the anchor to `now`: the queue's next opening is exactly one gap
/// out. Silent when the profile holds no queue slot, which is also how the
/// queue toggle turns this off — with it off there is no queue to report a
/// position in, and every lapsed window simply reopens as it did before the
/// feature existed.
///
/// Computed BEFORE the state-flock hold (Config 400 cannot nest inside State
/// 500); the returned line is written inside the hold by the caller, on the
/// stored-identity match. Locks ascend and never nest: KickBlockState(230),
/// then UsageStore(300), then Config(400), each released before the next.
fn queue_open_line(
    config: &crate::profile::ConfigHandle,
    kick_blocks: &KickBlocks,
    store: &UsageStore,
    name: &str,
    interval_ms: u64,
    now_secs: i64,
) -> Option<String> {
    let blocked = kick_rejected_names(kick_blocks, now_secs);
    let usage = crate::fallback::usage_snapshot(store);
    let queue = config
        .lock()
        .map(|c| {
            crate::usage::auto_start_queue_members(
                &c,
                &blocked,
                |n| crate::fallback::refuses_service_from_usage(n, &usage),
                |n| usage.get(n.as_str()).is_some_and(|i| i.no_five_hour_limit),
            )
        })
        .unwrap_or_default();
    let slot = crate::usage::queue_slot(&queue, name, Some(now_secs), interval_ms, now_secs)?;
    Some(format!(
        "{name}: 5h auto-start window opened (queue {}/{}, next in {})",
        slot.position,
        slot.total,
        humanize_duration(crate::usage::queue_gap_secs(slot.total, interval_ms))
    ))
}

/// Fetch one profile's usage on the periodic tick. When the profile opted into
/// auto-start, fire the kick first whenever `should_open_window` says to — to OPEN
/// a lapsed window, or to RE-TEST a standing kick block on a now-live window (it
/// may have reopened via the web app while Claude Code stays 429'd) — rotating
/// once on 401 OR 429, mark the window open on success, then fetch with the
/// possibly-rotated token.
// Two args over the lint's bar, and every one of them is a distinct shared store
// this leg writes (or, for `hosts`, a per-tick fact it reads); bundling them
// into a struct would only rename the same coupling. `fetch_oauth_due` is the
// single caller.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn run_fetch(
    config: &crate::profile::ConfigHandle,
    entry: TokenEntry,
    store: &UsageStore,
    refetch: &RefetchQueue,
    activity: &ActivityStore,
    streaks: &PollStreaks,
    kick_blocks: &KickBlocks,
    weekly_reset_kicks: &WeeklyResetKicks,
    hosts: &HashSet<String>,
    auto_start_queue: &crate::usage::AutoStartQueueState,
    interval_ms: u64,
) -> FetchOutcome {
    run_fetch_flagged(
        config,
        entry,
        store,
        refetch,
        activity,
        streaks,
        kick_blocks,
        weekly_reset_kicks,
        hosts,
        auto_start_queue,
        interval_ms,
        None,
        // The test-only wrapper drives no shutdown and holds no lease ticket,
        // so the gate never refuses.
        (&std::sync::atomic::AtomicBool::new(false)).into(),
    )
}

/// [`run_fetch`] with the tick's `timed_out` flag handed to the kick hold:
/// once any landing or kick hold of the tick has timed out, the later kick
/// holds skip the flock without waiting. A call with no flag (a test) takes
/// the normal per-hold wait. `spend_gate` carries the tick's lease ticket: a
/// worker that starts after the tick lost the lease sends nothing, and one
/// already running claims no spend and lands no kick.
#[allow(clippy::too_many_arguments)]
fn run_fetch_flagged(
    config: &crate::profile::ConfigHandle,
    mut entry: TokenEntry,
    store: &UsageStore,
    refetch: &RefetchQueue,
    activity: &ActivityStore,
    streaks: &PollStreaks,
    kick_blocks: &KickBlocks,
    weekly_reset_kicks: &WeeklyResetKicks,
    hosts: &HashSet<String>,
    auto_start_queue: &crate::usage::AutoStartQueueState,
    interval_ms: u64,
    timed_out: Option<&AtomicBool>,
    spend_gate: SpendGate<'_>,
) -> FetchOutcome {
    if !lease_is_current(spend_gate.lease) {
        return FetchOutcome::cached(&entry.name, FetchStatus::Cached, None, None);
    }
    // The spawn epoch, captured at the tick's partition on the entry, so the
    // kick leg's memory writes gate on the same value the landing's section 2
    // uses — never a worker-side read a change site could move ahead of.
    let epoch_at_spawn = entry.epoch_at_spawn;
    // Auto-start leg: fire the kick before fetching when this profile opted in and
    // `should_open_window` says to — to open a lapsed window, or to re-test a
    // standing kick block on a live window (its two modes), as long as no 429
    // streak is in flight (a member hosting a live chain session excepted,
    // issue #83). The kick may rotate the chain (401 OR 429 in this branch
    // only); fold its rotated pair into both the local entry (so the
    // fetch below uses the fresh token, never re-spending) and the returned
    // outcome (so the tick syncs it into the live snapshot).
    let mut kick_rotated: Option<RotatedTokens> = None;
    let mut kick_login_gone = false;
    if entry.auto_start {
        let now_secs = now_epoch_secs();
        // WHICH leg would fire, read before the kick moves the window. The
        // queue gates the LAPSED leg only ([`should_open_window`]), so a lapsed
        // window plus an elected member is exactly a queue open; the
        // live-window re-test can also land a kick and it opens nothing.
        // Naming that a auto-start would be a lie in the one line whose whole job
        // is to say what happened.
        let lapsed = window_lapsed(store, &entry.name, now_secs);
        let queue_open = entry.may_open_window && lapsed;
        if auto_start_should_kick(
            streaks,
            store,
            kick_blocks,
            weekly_reset_kicks,
            hosts,
            &entry.name,
            now_secs,
            entry.may_open_window,
        ) {
            let kicked = crate::oauth::auto_start_kick(
                config,
                &entry.name,
                &entry.access_token,
                entry.refresh_token.as_deref(),
                entry.access_expires_at,
                Some((activity, spend_gate)),
                crate::oauth::LockWait::NoWait,
            );
            // The kick leg's writes obey the landing's two-part gate: the durable
            // block (`kick_block.json`, section 1) and the queue-open history
            // line only on a stored-identity match under the flock; the memory
            // writes (section 2) only while the epoch has not moved since spawn.
            let prev = kick_block(kick_blocks, &entry.name);
            let next = kicked
                .blocked
                .map(|rl| kick_block_after_429(prev, &rl, now_secs));
            // The queue-open history line's config-dependent inputs are read
            // BEFORE the flock hold (Config 400 cannot nest inside State 500);
            // the line itself is written inside the hold on the match (F15).
            let queue_line = if kicked.opened && queue_open {
                queue_open_line(
                    config,
                    kick_blocks,
                    store,
                    &entry.name,
                    interval_ms,
                    now_secs,
                )
            } else {
                None
            };
            let disk = kick_section1(
                &entry.name,
                &entry.oauth_identity,
                timed_out,
                spend_gate.lease,
                || {
                    note_kick_block_disk(&entry.name, kicked.opened, next);
                    if let Some(line) = &queue_line {
                        logline!("{line}");
                    }
                },
            );
            // The kick's memory writes run only while the epoch has not moved
            // since spawn, and the guard is HELD across every one (F3) so a
            // forget landing between the compare and a write cannot leave the
            // old credential's block under the new login.
            let epoch_guard = crate::usage::epoch_guard_if_current(
                &entry.name,
                crate::usage::Half::OAuth,
                epoch_at_spawn,
            );
            match (disk, epoch_guard) {
                (KickLanding::Matched, Some(_epoch)) => {
                    // Whatever leg fired it, the kick consumed the weekly-reset
                    // re-test — unless its rotation skipped on a held lock with
                    // no 429 to record: that skip answered nothing, and the
                    // one-shot re-test must survive for the next tick. A landed
                    // kick proved the account, a 429 recorded a block the
                    // standing re-test leg continues from.
                    if (!kicked.lock_held || next.is_some())
                        && let Ok(mut pending) = weekly_reset_kicks.lock()
                    {
                        pending.remove(&entry.name);
                    }
                    note_kick_outcome(kick_blocks, &entry.name, kicked.opened, next, now_secs);
                    if kicked.opened {
                        mark_window_open(store, &entry.name, now_secs);
                        // Anchor the queue on the kick, not on the window it produced —
                        // but only when the kick actually PRODUCED one. `kicked.opened`
                        // is a 2xx from `/v1/messages`, which the live-window re-test
                        // leg also gets while opening nothing (`mark_window_open`
                        // no-ops there for the same reason). Anchoring on that would
                        // re-phase the whole queue for a non-event, and push a lone
                        // account's own next auto-start out past its lapse. A kick that
                        // found the window LAPSED is the one that opened it, elected or
                        // not — an out-of-band open is still one the queue must space
                        // against.
                        if lapsed {
                            crate::usage::note_queue_open(auto_start_queue, &entry.name, now_secs);
                        }
                    } else if entry.may_open_window && !kicked.lock_held {
                        // An ELECTED kick that opened nothing. Step this member toward
                        // the election's skip threshold so a permanently kick-incapable
                        // account (the macOS `rotation_blocked_for` carve-out records no
                        // `KickBlock` and never sets `auth_broken`, so nothing else sees
                        // it) cannot head-of-line block the members behind it. The
                        // anchor deliberately does NOT move: nothing opened, so the next
                        // tick re-elects immediately. A kick whose rotation skipped on
                        // a HELD rotation lock is the one exception: the skip is a
                        // peer's rotation in progress, not this member's incapability,
                        // the queue state stays untouched, and the next tick retries.
                        crate::usage::note_queue_kick_failed(
                            auto_start_queue,
                            &entry.name,
                            now_secs,
                        );
                    }
                }
                (KickLanding::Timeout, Some(_epoch)) => {
                    // A flock wedge with the epoch unmoved keeps the kick's backoff
                    // as cadence: the memory kick block and the weekly-mark consume
                    // land, so the next interval does not re-kick an account the
                    // limiter just refused — unless the kick skipped on a held lock
                    // with no 429 to record, when the one-shot re-test survives for
                    // the next tick. `kick_block.json` and the queue anchor stay
                    // match-only.
                    if (!kicked.lock_held || next.is_some())
                        && let Ok(mut pending) = weekly_reset_kicks.lock()
                    {
                        pending.remove(&entry.name);
                    }
                    note_kick_outcome(kick_blocks, &entry.name, kicked.opened, next, now_secs);
                }
                _ => {
                    // Mismatch (or the epoch moved): a kick sent under the old
                    // credential writes no block, no synthetic window, no queue
                    // anchor (A13).
                }
            }
            kick_login_gone = kicked.login_gone;
            if let Some((access, refresh)) = kicked.rotated.clone() {
                entry.access_token = access;
                entry.refresh_token = refresh;
                kick_rotated = kicked.rotated;
            }
        } else if entry.may_open_window && lapsed {
            // Elected, lapsed, and REFUSED before the kick could fire — a 429
            // streak in flight, or a standing block whose retry clock hasn't
            // come due. The slot was still consumed with nothing opened, so it
            // steps toward the skip threshold exactly as a failed kick does;
            // otherwise a member stuck in refusal holds the slot on every tick,
            // which is the head-of-line case [`crate::usage::auto_start_queue`]'s
            // election-failure limit exists to prevent. (A lapsed NON-member
            // can reach here too while refused — harmless while it holds no
            // slot: its streak is never consulted. If it rejoins the queue
            // within the hour, the recorded refusal still counts, so a freshly
            // re-admitted member can carry one stale failure toward the skip
            // limit.)
            if let Some(_epoch) = crate::usage::epoch_guard_if_current(
                &entry.name,
                crate::usage::Half::OAuth,
                epoch_at_spawn,
            ) {
                crate::usage::note_queue_kick_failed(auto_start_queue, &entry.name, now_secs);
            }
        }
    }

    if kick_login_gone {
        // The kick's persist found the login cleared: nothing is left to poll
        // with, so the tick drops the entry instead of fetching.
        return FetchOutcome::cached(&entry.name, FetchStatus::Cached, None, None)
            .with_login_gone();
    }

    // Prior plan for the TTL'd `/profile` policy, read from the live store and
    // released before the fetch so no lock is held across HTTP.
    let prev_plan = store
        .lock()
        .ok()
        .and_then(|m| m.get(entry.name.as_str()).and_then(|i| i.plan.clone()));

    let mut outcome = fetch_with_rotation(config, &entry, prev_plan, refetch, activity, spend_gate);
    // The fetch's own rotation (if any) supersedes the kick's; otherwise carry
    // the kick's rotated pair back so the tick still syncs the spent chain.
    if outcome.rotated.is_none() {
        outcome.rotated = kick_rotated;
    }
    outcome
}

/// Clamp a NON-HINT extra deferral (ms) so the total gap `interval + extra`
/// never exceeds the #74 degraded floor: `max(interval, DEGRADED_GAP_CEILING_MS)`.
/// Only narrows — a fast rung under the floor is returned unchanged. A server
/// `retry-after` never passes through here; it is honored up to
/// [`MAX_RETRY_AFTER_MS`] at the deferral sites instead.
fn degraded_extra(interval_ms: u64, extra_ms: u64) -> u64 {
    let floor = interval_ms
        .max(DEGRADED_GAP_CEILING_MS)
        .saturating_sub(interval_ms);
    extra_ms.min(floor)
}

/// Extra backoff (ms) for the `streak`-th consecutive 429 with no usable hint:
/// `base * factor^(streak - 1)`, saturating. Unbounded on its own — the fetch
/// deferral sites clamp the tail to the #74 floor ([`degraded_extra`]) and the
/// kick block to [`MAX_RETRY_AFTER_MS`].
fn rate_limit_backoff_ms(streak: u32) -> u64 {
    let exp = streak.saturating_sub(1);
    RATE_LIMIT_MIN_BACKOFF_MS.saturating_mul(RATE_LIMIT_BACKOFF_FACTOR.saturating_pow(exp))
}

/// Deferral added to a profile's `last_fetched` stamp so `partition_due`'s fixed
/// `stamp + interval` math lands the next slot correctly. On a 429 the slot is
/// `max(server retry-after, one interval + `[`rate_limit_backoff_ms`]`)` —
/// a REAL long hint is honored verbatim, but a `0` / sub-cadence hint can
/// never suppress the streak ladder. The usage endpoint answers EVERY 429
/// with `retry-after: 0` while its sliding window counts the rejected
/// requests too; taking that "retry now" at face value re-polls at cadence,
/// keeps the window pinned full, and the profile never leaves `RateLimited`
/// (observed 2026-07-11: hours of uninterrupted per-account 429s that only a
/// growing back-off can drain). The non-hint ladder's total gap is clamped to
/// the #74 floor `max(interval, [`DEGRADED_GAP_CEILING_MS`])`; a server hint
/// still wins verbatim up to [`MAX_RETRY_AFTER_MS`]. Non-429 outcomes: no defer.
///
/// The ACTIVE profile's ladder caps at one extra interval (2× cadence) while
/// the streak is shallow (≤ [`ACTIVE_CAP_MAX_STREAK`]): a deep slot on the row
/// the user is watching mostly buys staleness (observed 2026-07-12: the
/// endpoint recovered while the active account sat out a 14-minute slot as
/// `RateLimited`). The cap must NOT be unconditional: the `/usage` window is
/// filled only by clauth's own polls — the running claude's `/v1/messages`
/// traffic never touches it — so on a SUSTAINED storm capped ~2×-cadence
/// re-polls would keep the window pinned (the exact #30 failure); past the
/// bound the active row climbs the same drain ladder as everyone else. A REAL
/// server `retry-after` still wins (though `/usage` itself only ever sends 0).
fn next_slot_deferral(
    rate_limited: bool,
    retry_after: Option<Duration>,
    streak: u32,
    interval_ms: u64,
    active: bool,
) -> IntervalMs {
    let hint = retry_after.map(|ra| ra.as_millis() as u64);
    let target_ms = if rate_limited {
        let mut ladder =
            interval_ms.saturating_add(degraded_extra(interval_ms, rate_limit_backoff_ms(streak)));
        if active && streak <= ACTIVE_CAP_MAX_STREAK {
            ladder = ladder.min(interval_ms.saturating_mul(2));
        }
        hint.unwrap_or(0).max(ladder)
    } else {
        hint.unwrap_or(0)
    };
    IntervalMs::from_millis(
        target_ms
            .min(MAX_RETRY_AFTER_MS)
            .saturating_sub(interval_ms),
    )
}

/// The GENERIC third-party outcome's flat #74 floor: a 429 with no usable
/// `retry-after` (including a `0` hint, which names no wait) lands the next
/// slot on `max(interval, [`DEGRADED_GAP_CEILING_MS`])` instead of a streak
/// ladder — a generic endpoint has no per-account streak to ramp, and its scan
/// must rescan at the degraded cadence. A real hint still wins verbatim up to
/// [`MAX_RETRY_AFTER_MS`]. Non-429 outcomes: no defer.
fn generic_slot_deferral(retry_after: Option<Duration>, interval_ms: u64) -> IntervalMs {
    let hint = retry_after
        .map(|ra| ra.as_millis() as u64)
        .filter(|ms| *ms > 0);
    let target_ms = match hint {
        Some(h) => h,
        None => interval_ms.max(DEGRADED_GAP_CEILING_MS),
    };
    IntervalMs::from_millis(
        target_ms
            .min(MAX_RETRY_AFTER_MS)
            .saturating_sub(interval_ms),
    )
}

/// Deterministic per-profile spread (phase offset + per-cycle jitter) added to a
/// live fetch's `last_fetched` stamp so distinct profiles don't fall due on the
/// same tick — avoiding a same-instant request burst against the shared host.
/// Range `[0, interval/4)`. Keyed by `(name, now)`: the name separates profiles,
/// `now` re-rolls the jitter each cycle; stable for a given stamp so the deadline
/// never moves earlier mid-wait. Only widens the gap, never shortens it.
fn deadline_spread(name: &ProfileName, now: EpochMs, interval_ms: u64) -> IntervalMs {
    use std::hash::{Hash, Hasher};
    let span = interval_ms / 4;
    if span == 0 {
        return IntervalMs::from_millis(0);
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    now.as_millis().hash(&mut h);
    IntervalMs::from_millis(h.finish() % span)
}

/// Update `name`'s failure records from a fetch `status` (plus whether its
/// refresh leg just failed transiently and whether the attempt served no live
/// body), returning the post-update counts. `Fresh` clears all of it (a live
/// body breaks the storm). Otherwise `RateLimited` bumps the 429 axis, stamping
/// the run's first refusal on the monotonic clock whenever none is recorded
/// (it opens, or a stand-down cleared it); a transient refresh
/// failure bumps its own; `fetch_failed` sets the `last_fetch_failed` mark. A
/// status that says nothing about any of them — a seeded `Cached`/`Failed` that
/// rode no attempt — leaves the entry as is so the ramp is not reset. Leaf
/// lock, taken and released before the caller writes `last_fetched`/`status`.
fn update_streaks(
    streaks: &PollStreaks,
    name: &ProfileName,
    status: FetchStatus,
    refresh_failed: bool,
    fetch_failed: bool,
) -> StreakCounts {
    let Ok(mut m) = streaks.lock() else {
        return StreakCounts::default();
    };
    // A live body clears both axes AND the failure mark: whatever went wrong,
    // this profile is serving again. That also covers the preemptive-rotation
    // case, where a refresh can fail while the still-valid access token fetches
    // fine — nothing is degraded yet, so nothing should ladder or light up the
    // row.
    if matches!(status, FetchStatus::Fresh) {
        m.remove(name.as_str());
        return StreakCounts::default();
    }
    let rate_limited = matches!(status, FetchStatus::RateLimited);
    if !rate_limited && !refresh_failed && !fetch_failed {
        // Says nothing about either axis or the mark — leave the entry (and,
        // when this profile has none, the empty map) untouched.
        return m.get(name.as_str()).copied().unwrap_or_default();
    }
    let counts = m.entry(name.to_string()).or_default();
    if rate_limited {
        counts.rate_limit_since.get_or_insert_with(awake_now);
        counts.rate_limit = counts.rate_limit.saturating_add(1);
    }
    if refresh_failed {
        counts.refresh_fail = counts.refresh_fail.saturating_add(1);
    }
    if fetch_failed {
        counts.last_fetch_failed = true;
    }
    *counts
}

/// Write one outcome into the shared stores; returns the stamped next-fetch base
/// (`last_fetched`) so the caller republishes this profile's countdown the instant
/// it lands. Disk cache written on every live response.
// One arg over the lint's bar; each is a distinct shared store or decision input
// this leg reads alone, and bundling them would only rename the same coupling.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn apply_outcome(
    outcome: FetchOutcome,
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    streaks: &PollStreaks,
    interval_ms: u64,
    is_active: bool,
    auto_start: bool,
    weekly_reset_kicks: &WeeklyResetKicks,
) -> Option<EpochMs> {
    // A fresh memo of its own: the wrapper's call sites pin landing behaviour,
    // never a tick that would read the due mark back, so the memo dies with
    // this call.
    let claude_resets_memo = new_claude_resets_memo();
    apply_outcome_flagged(
        outcome,
        store,
        status,
        last_fetched,
        streaks,
        interval_ms,
        is_active,
        auto_start,
        weekly_reset_kicks,
        &claude_resets_memo,
        None,
        None,
        None,
    )
}

/// Land `outcome` into every store of `state` the real landing writes, the
/// reset-read memo included, through [`apply_outcome_flagged`].
#[cfg(test)]
fn apply_outcome_to(state: &SchedulerState, outcome: FetchOutcome) -> Option<EpochMs> {
    apply_outcome_flagged(
        outcome,
        &state.store,
        &state.status,
        &state.last_fetched,
        &state.poll_streaks,
        crate::profile::DEFAULT_REFRESH_INTERVAL_MS,
        false,
        false,
        &state.weekly_reset_kicks,
        &state.claude_resets_memo,
        None,
        None,
        None,
    )
}

/// [`apply_outcome`] with the tick's `timed_out` flag handed to the section-1
/// hold: once any landing or kick hold of the tick has timed out, the later
/// landing holds skip the flock without waiting. A call with no flag (a test)
/// takes the normal per-hold wait. `lease` is the tick's ticket: once a
/// watchdog release spent it, the landing writes nothing at all and returns
/// `None`, checked inside the section-1 hold (the next holder's landings take
/// the same flock) and again before section 2. `member` is the profile's
/// member, for a credit refusal's reset clear; `None` for a name no profile
/// holds. A status line reading ([`FetchOutcome::tapped`]) stamps no cadence
/// and returns `None`.
#[allow(clippy::too_many_arguments)]
fn apply_outcome_flagged(
    outcome: FetchOutcome,
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    streaks: &PollStreaks,
    interval_ms: u64,
    is_active: bool,
    auto_start: bool,
    weekly_reset_kicks: &WeeklyResetKicks,
    claude_resets_memo: &ClaudeResetsMemoLock,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
    member: Option<&crate::fallback::ChainMember>,
) -> Option<EpochMs> {
    let now = EpochMs::from_millis(now_ms());

    // Only a body that came off the live API may overwrite shared state. The
    // 429/cached fallback paths recycle the on-disk snapshot — stamping that
    // as fresh would clobber a newer store entry and re-write the disk cache
    // mtime, freezing the UI (and the auto-start scan) on stale numbers for as
    // long as the rate limit lasts. `status` still surfaces RateLimited/Cached
    // so the staleness stays visible.
    let is_fresh = outcome.from_fetch;

    // A `/profile` plan fetched despite a `/usage` 429 (a canceled account has been
    // observed to keep 429ing `/usage`): the ONLY fresh signal on an otherwise cached bail. The
    // fetch path carries it only on the ~hourly tick `/profile` is re-pulled, so
    // persisting it re-stamps the disk mtime at most once an hour — not the
    // per-tick storm the cached path guards against. Windows stay cached; only
    // the tier advances.
    let plan_refresh = outcome.plan_override.clone().filter(|_| !is_fresh);

    // The sample this outcome replaces, cloned out under a short lock that is
    // released before either disk write below. Read once and shared by both
    // consumers — the live-window preservation and the history sample — so the
    // store is never locked twice for the same value. Only a fresh body or a
    // status line reading has a consumer, so the lock is not taken otherwise.
    let prev: Option<UsageInfo> = if is_fresh && (outcome.info.is_some() || outcome.tap.is_some()) {
        store
            .lock()
            .ok()
            .and_then(|s| s.get(outcome.name.as_str()).cloned())
    } else {
        None
    };

    // For a Fresh body, keep any just-opened live 5h window we already hold so a
    // lagging `/usage` read can't re-close it (see `preserve_live_window`).
    let merged: Option<UsageInfo> = outcome.info.as_ref().map(|info| {
        if !is_fresh {
            let mut info = info.clone();
            if let Some(plan) = &plan_refresh {
                info.plan = Some(plan.clone());
            }
            return info;
        }
        // The body's own window set, read before the kick-lag carry adds a
        // window back: only what the wire sent is a reading of the plan, judged
        // against the plan the landing stores.
        let body_verdict = body_plan_verdict(
            info.five_hour.as_ref(),
            info.seven_day.as_ref(),
            &info.weekly_scoped,
            info.plan.as_ref(),
        );
        // The drop gate reads the same verdict, so the two cannot disagree.
        let body_five_hour = matches!(body_verdict, Some(false));
        let mut info = preserve_live_window(info.clone(), prev.as_ref(), now_epoch_secs());
        // One derivation for both halves: a header reading says nothing about
        // the plan, and a body carrying no window is no evidence either, so
        // both keep the stored mark; a body that states a verdict stores it.
        let stored_mark = prev.as_ref().is_some_and(|p| p.no_five_hour_limit);
        info.no_five_hour_limit = if outcome.from_headers {
            stored_mark
        } else {
            body_verdict.unwrap_or(stored_mark)
        };
        // A marked plan's own body carries no 5h window, so any window here is
        // the kick-lag carry, never the wire's.
        if info.no_five_hour_limit && !body_five_hour {
            info.five_hour = None;
        }
        // The age clock: only a live fetch re-ages the body, so the plan ride
        // above keeps whatever stamp the loaded snapshot already carried.
        info.fetched_at = Some(now.as_millis());
        info
    });
    // A status line reading merges into the body it replaces, dating the
    // windows it reads by its reply; one no newer than either window's own
    // read lands no reading at all. One that lands marks the body as kept
    // current since the running 429 streak began.
    let merged = merged.or_else(|| {
        let reading = outcome.tap.as_ref()?;
        let mut info = super::observed::land_on(prev.as_ref(), reading, now_epoch_secs())?;
        info.tapped_in_streak = true;
        Some(info)
    });

    // The weekly-reset re-test mark: a fresh body whose aggregate 7d window
    // rolled over from the hard cap while the 5h window is live (see
    // [`weekly_reset_pending`]). Set for opted-in profiles only — run_fetch
    // consults the mark under `entry.auto_start`, and a mark on a profile
    // that never opts in would sit in the set for the process lifetime.
    let weekly_pending = is_fresh
        && auto_start
        && prev
            .as_ref()
            .zip(merged.as_ref())
            .is_some_and(|(prev, info)| weekly_reset_pending(prev, info, now_epoch_secs()));

    // The banked-reset side read's fast path: a fresh body whose window
    // crossed to 100% since the previous reading, or whose use fell while the
    // previous window's reset still lies ahead, marks the name due in this
    // scheduler's memo, so the same tick's later leg reads the resets once
    // inside the hour. The fall is a reset spent from outside the side read's
    // own hour (Claude Code, or a spend whose re-read failed); a fall past or
    // without a reset stamp is the reset itself, not a spend, and fires
    // nothing. The previous reading is the landing's own `prev` clone — the
    // store's entry taken before the identity compare — so a moved-login
    // landing on a name the store still holds can mark due too, buying one
    // read with the current token. An absent prev means the store held no
    // reading for the name (a first landing): it fires nothing, and the
    // hourly read covers it. A body that stays at 100% fires nothing. No
    // `auto_start` gate (unlike the weekly mark above): the resets matter on
    // every OAuth account the poll reads.
    if is_fresh
        && let Some(info) = merged.as_ref()
        && (window_crossed_full(prev.as_ref(), info)
            || window_fell_before_its_reset(prev.as_ref(), info, now_epoch_secs()))
        && let Ok(mut guard) = claude_resets_memo.lock()
    {
        guard.due.insert(outcome.name.to_string());
    }

    // A profile added while ALREADY canceled 429s `/usage` from its first poll and
    // never gets a `usage_cache.json`, so `cached()` yields `info=None` and there
    // is nothing to overlay onto. Without recording the plan on a windowless entry
    // the cancellation is dropped every tick AND the fallback walk keeps treating
    // the dead account as selectable (`refuses_service_from_usage` reads no store
    // entry). Cold-fill a plan-only body so both surfaces see it. `filter` keeps
    // this to the same ~hourly cadence as `plan_refresh`, not a per-tick write.
    let cold_fill = plan_refresh
        .clone()
        .filter(|_| merged.is_none())
        .map(|plan| UsageInfo {
            plan: Some(plan),
            // No body to rebuild from: the one stored verdict this plan-only
            // fill must not drop is the plan shape itself.
            no_five_hour_limit: store
                .lock()
                .ok()
                .and_then(|s| s.get(outcome.name.as_str()).map(|i| i.no_five_hour_limit))
                .unwrap_or(false),
            ..Default::default()
        });

    // Section 1: one state-flock hold around the disk writes, gated on the spawn
    // identity still matching the stored one. The COMPARE runs on every landing
    // — section 2's store and status writes are reading-surface entries and must
    // land only on a match too (F11) — while the disk writes below still happen
    // only when there is something to write.
    let mut durable_stamp = false;
    // The opt-in above came off the in-memory config, which a `[proxy]` record
    // landing mid-fetch leaves behind: the mark is confirmed against the record
    // on disk, in the hold its writers take, and only on the rare outcome that
    // would arm it; a config.toml that cannot say it holds none arms nothing.
    let mut weekly_mark = false;
    let has_disk_write = ((is_fresh || plan_refresh.is_some())
        && (merged.is_some() || cold_fill.is_some()))
        || outcome.profile_wanted;
    let matched = {
        let result = crate::lock::with_state_lock_flag(timed_out, |_held| {
            if !lease_is_current(lease) {
                return Ok(None);
            }
            let (disk, unreadable) = crate::usage::read_oauth_for_compare(&outcome.name);
            let ok = !unreadable && !crate::usage::oauth_changed(&outcome.oauth_identity, &disk);
            weekly_mark = ok
                && weekly_pending
                && crate::profile::stored_proxy_claim_failing_closed(&outcome.name)
                    == crate::profile::ProxyClaim::None;
            if ok && has_disk_write {
                if (is_fresh || plan_refresh.is_some())
                    && let Some(info) = merged.as_ref().or(cold_fill.as_ref())
                {
                    write_profile_cache_for(Harness::Claude, &outcome.name, USAGE_CACHE_FILE, info);
                }
                if is_fresh && let Some(info) = merged.as_ref() {
                    // A landed status line reading is sampled at the reply it
                    // came off, never at the drain: a spool drained late would
                    // otherwise stamp old figures at now and skew the burn rate.
                    match outcome.tap.as_ref() {
                        Some(reading) => crate::profile::append_usage_sample_at(
                            &outcome.name,
                            prev.as_ref(),
                            info,
                            reading.seen_at_ms,
                        ),
                        None => {
                            crate::profile::append_usage_sample(&outcome.name, prev.as_ref(), info)
                        }
                    }
                }
                if outcome.profile_wanted
                    && let Some(at) = outcome.profile_attempt_at
                {
                    durable_stamp = crate::usage::stamp_profile_fetch(&outcome.name, at);
                }
            }
            Ok::<Option<bool>, anyhow::Error>(Some(ok))
        });
        match result {
            Ok(Some(ok)) => ok,
            Ok(None) => return None,
            Err(_) => false,
        }
    };
    // Defence in depth: the shared-file writes above run under the hold's own
    // check, and a release inside that hold cannot interleave with them (the
    // hold serializes against the new holder's appends). What this check still
    // bounds is the section-2 memory writes below, which a stand-down tick
    // rehydrates from disk anyway.
    if !lease_is_current(lease) {
        return None;
    }
    #[cfg(test)]
    tick_seam_reached(TickSeam::AfterLanding);

    // Section 2: memory writes, gated on this process's epoch for `(name, OAuth)`
    // not having moved since spawn. On a mismatch (or a flock timeout) only the
    // cadence and streaks land — still epoch-gated — so a stale snapshot never
    // refetches every tick and a new credential's first fetch is never delayed.
    let _epoch = crate::usage::epoch_guard_if_current(
        &outcome.name,
        crate::usage::Half::OAuth,
        outcome.epoch_at_spawn,
    )?;

    if matched {
        if let Ok(mut s) = store.lock() {
            if let Some(info) = &merged {
                // Don't clobber newer Fresh data with a Cached fallback snapshot.
                // Cached only fills the store when no entry exists (cold start).
                if is_fresh || !s.contains_key(outcome.name.as_str()) {
                    s.insert(outcome.name.to_string(), info.clone());
                } else if let Some(plan) = &plan_refresh
                    && let Some(existing) = s.get_mut(outcome.name.as_str())
                {
                    // Advance only the tier on the live entry; its windows stay cached.
                    existing.plan = Some(plan.clone());
                }
            } else if let Some(plan) = &plan_refresh {
                // Cold-miss: advance the tier on any existing (windowless) entry, else
                // record a plan-only one so the walk can exclude the dead account.
                match s.get_mut(outcome.name.as_str()) {
                    Some(existing) => existing.plan = Some(plan.clone()),
                    None => {
                        s.insert(
                            outcome.name.to_string(),
                            UsageInfo {
                                plan: Some(plan.clone()),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        if weekly_mark && let Ok(mut pending) = weekly_reset_kicks.lock() {
            pending.insert(outcome.name.clone());
        }
    }

    // A window reset after a credit refusal that leaves the member headroom
    // clears its record: with only bare work on the active, no turn may land on
    // a refused preferred member to clear it, and it would come home only once
    // the active ran dry.
    if matched
        && is_fresh
        && let (Some(member), Some(info)) = (member, merged.as_ref())
        && let Some(refusal) = crate::profile_cache::credit_refusal(&outcome.name)
        && let Some(reset) = crate::fallback::credit_refusal_reset_at(
            member,
            prev.as_ref(),
            info,
            refusal.at_ms,
            now_epoch_secs(),
        )
    {
        crate::profile_cache::clear_credit_refusal_flagged(&outcome.name, reset, timed_out, lease);
    }

    // A status line reading rides on top of polling: the poll's status, 429
    // streak, backoff and countdown are the `/usage` and probe legs' alone.
    if outcome.tap.is_some() {
        return None;
    }

    // Server-directed deferral: a 429's `retry-after` lands the next slot on
    // `now + retry_after` (capped); a 429 with no hint backs off exponentially by
    // the consecutive-429 count; everything else keeps the cadence. Live fetches
    // also get a per-profile spread so two profiles don't fall due on the same tick.
    let rate_limited = matches!(outcome.status, FetchStatus::RateLimited);
    let counts = update_streaks(
        streaks,
        &outcome.name,
        outcome.status,
        outcome.refresh_failed,
        outcome.fetch_failed,
    );
    // The 429 that begins a streak ends what earlier status line landings
    // said: past the stuck line, only a reading landed since the running
    // streak began keeps the figures current. A streak mark, not a reading,
    // so it moves whatever the identity compare said.
    if rate_limited
        && counts.rate_limit == 1
        && let Ok(mut s) = store.lock()
        && let Some(info) = s.get_mut(outcome.name.as_str())
    {
        info.tapped_in_streak = false;
    }
    let defer = next_slot_deferral(
        rate_limited,
        outcome.retry_after,
        counts.rate_limit,
        interval_ms,
        is_active,
    );
    let spread = if outcome.from_fetch {
        deadline_spread(&outcome.name, now, interval_ms)
    } else {
        IntervalMs::from_millis(0)
    };
    let stamped = now.saturating_add(defer).saturating_add(spread);

    // Both in one critical section — ascending rank order: LAST_FETCHED(200) < USAGE_STATUS(350).
    // `status` is a reading-surface write, so it lands only on a match; the
    // cadence stamp lands either way (the epoch guard above is still held).
    if let Ok(mut lf) = last_fetched.lock() {
        lf.insert(
            FetchLeg::OAuth.key(outcome.name.clone()),
            FetchStamp {
                due: stamped,
                ladder_ms: defer.as_millis(),
            },
        );
        if matched && let Ok(mut st) = status.lock() {
            st.insert(outcome.name.to_string(), outcome.status);
        }
    }

    // The `/profile` memo is cadence: written on a match, and on a mismatch or
    // timeout only while the epoch has not moved (the guard above proves it).
    if outcome.profile_wanted
        && let Some(at) = outcome.profile_attempt_at
    {
        crate::usage::note_profile_memo(&outcome.name, at, durable_stamp);
    }

    Some(stamped)
}

/// An account the status line spool drains for: an entry on this tick's OAuth
/// or usage probe work list, with the identity and epoch the tick's partition
/// captured for it, so a reading lands under the same compare a poll of the
/// account would.
struct TapOwner {
    name: ProfileName,
    identity: crate::usage::OAuthIdentity,
    epoch_at_spawn: u64,
    auto_start: bool,
}

/// The work-list accounts whose spools [`drain_statusline_spool`] drains, one
/// per name. A probe's verdict-only retry rides beside its pair's own entry.
fn tap_owners(oauth: &[TokenEntry], probe: &[ProbeEntry]) -> Vec<TapOwner> {
    let mut seen = HashSet::new();
    oauth
        .iter()
        .map(|e| TapOwner {
            name: e.name.clone(),
            identity: e.oauth_identity.clone(),
            epoch_at_spawn: e.epoch_at_spawn,
            auto_start: e.auto_start,
        })
        .chain(probe.iter().filter(|e| !e.verdict_only).map(|e| TapOwner {
            name: e.name.clone(),
            identity: e.identity.clone(),
            epoch_at_spawn: e.epoch_at_spawn,
            auto_start: false,
        }))
        .filter(|owner| seen.insert(owner.name.clone()))
        .collect()
}

/// The plight [`drain_statusline_spool`] logs once per account: a landed
/// reading whose spool file will not go.
const SPOOL_REMOVE_PLIGHT: &str = "status line spool removal";

/// Land every spooled status line reading of `owners`, oldest first, through
/// the usage probe's own landing ([`apply_outcome_flagged`]), then remove its
/// file. A reading's file stays for the next tick once the lease is spent or
/// a landing hold of this tick timed out. Each landing that moves a 5h or 7d
/// figure is logged once per figure reached.
fn drain_statusline_spool(
    state: &SchedulerState,
    owners: &[TapOwner],
    interval_ms: u64,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let held_off =
        || !lease_is_current(lease) || timed_out.is_some_and(|f| f.load(Ordering::Relaxed));
    for owner in owners {
        let spooled = super::observed::spooled(&owner.name);
        if spooled.is_empty() {
            continue;
        }
        let member = state
            .config
            .lock()
            .ok()
            .and_then(|c| crate::fallback::reset_member_of(&c, &owner.name));
        let figures = || {
            let store = state.store.lock().ok();
            super::observed::figures(store.as_ref().and_then(|s| s.get(owner.name.as_str())))
        };
        for (path, reading) in spooled {
            if held_off() {
                return;
            }
            if let Some(reading) = reading {
                let before = figures();
                let mut outcome = FetchOutcome::tapped(&owner.name, reading);
                outcome.oauth_identity = owner.identity.clone();
                outcome.epoch_at_spawn = owner.epoch_at_spawn;
                apply_outcome_flagged(
                    outcome,
                    &state.store,
                    &state.status,
                    &state.last_fetched,
                    &state.poll_streaks,
                    interval_ms,
                    false,
                    owner.auto_start,
                    &state.weekly_reset_kicks,
                    &state.claude_resets_memo,
                    timed_out,
                    lease,
                    member.as_ref(),
                );
                if held_off() {
                    return;
                }
                let after = figures();
                if before != after && super::observed::first_report(owner.name.as_str(), &after) {
                    logline!("{}: observed usage moved {before} -> {after}", owner.name);
                }
            }
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    crate::codex_auth::clear_plight_warn(owner.name.as_str(), SPOOL_REMOVE_PLIGHT)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    if crate::codex_auth::plight_warn_once(owner.name.as_str(), SPOOL_REMOVE_PLIGHT)
                    {
                        logline!(
                            "clauth: {}: could not remove a landed status line reading {}: {e}",
                            owner.name,
                            path.display()
                        );
                    }
                }
            }
        }
    }
}

/// Optimistically mark a just-kicked profile's 5h window open in the store. A
/// 200 from the kick endpoint IS the window opening, but `/usage` can
/// rate-limit for minutes afterwards — until a live body lands, the usage tab
/// and the auto-start scan would keep seeing the stale windowless snapshot and
/// re-arm a profile whose window is already running. Utilization starts at 0
/// (the kick is ~1 token); the next live fetch overwrites the synthetic entry
/// with API truth. No-op while the stored window is still live.
///
/// The `open_at` stamp is the kick's durable record: it rides this synthetic
/// entry into the history file when the next fresh body lands (the writer
/// bridges the value it replaces), and the auto-start queue's marker pass
/// confirms the kicked window on it. Stamped only here — a lagging-tick merge
/// may forward this stamp but never mints one, and every other `UsageInfo`
/// (wire parses, `prime_window`'s out-of-band opens) carries `None`, so a
/// history line with a marker still names a kick of ours.
fn mark_window_open(store: &UsageStore, name: &ProfileName, now_secs: i64) {
    let Ok(mut s) = store.lock() else {
        return;
    };
    let info = s.entry(name.to_string()).or_default();
    let live = info
        .five_hour
        .as_ref()
        .and_then(|w| w.resets_at.as_deref())
        .and_then(iso_to_epoch_secs)
        .is_some_and(|resets_at| now_secs < resets_at);
    if live {
        return;
    }
    info.five_hour = Some(UsageWindow {
        utilization: 0.0,
        resets_at: Some(epoch_secs_to_iso(now_secs + 5 * 3600)),
    });
    info.open_at = Some(now_secs);
}

/// Startup usage seed — never blocks on HTTP. Each profile with an on-disk cache is
/// seeded straight from disk so the UI shows last-known numbers instantly, with
/// `last_fetched` stamped at the body's own fetch (see [`try_seed_cache`]) so the
/// fixed cadence *resumes* across the restart instead of resetting the countdown.
/// A body whose last fetch is older than one interval is seeded `Cached` and
/// refreshed in the background on the first tick; a younger one is `Fresh` and
/// left be. A profile with no cache at all is left unseeded and unstamped, so the
/// scheduler fetches it fresh on its first tick. `seed_names` is the display
/// superset ([`collect_oauth_seed_names`], disabled included) — seeding a
/// disabled profile's cache never adds it to the work-list.
pub(crate) fn bootstrap_fetch(
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    seed_names: &[(String, u64)],
) {
    let now = now_ms();
    for (name, interval_ms) in seed_names {
        try_seed_cache(
            store,
            status,
            last_fetched,
            &ProfileName::from(name.clone()),
            now,
            *interval_ms,
        );
    }
}

/// [`try_seed_cache`] for one name over the cadence stamp it already holds,
/// keeping the later of the two: a `retry-after` wait baked into the held
/// stamp outlives a re-seed of the last reading.
pub(crate) fn reseed_keeping_cadence(
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
    interval_ms: u64,
) {
    let key = FetchLeg::OAuth.key(name.clone());
    let held = last_fetched
        .lock()
        .ok()
        .and_then(|lf| lf.get(&key).copied());
    try_seed_cache(store, status, last_fetched, name, now_ms(), interval_ms);
    if let Some(held) = held
        && let Ok(mut lf) = last_fetched.lock()
        && lf
            .get(&key)
            .is_some_and(|seeded| seeded.as_millis() < held.as_millis())
    {
        lf.insert(key, held);
    }
}

/// Load gate shared by both startup seed sites. Takes no locks so each caller
/// stamps its own typed store and keeps its own lock rank (LAST_FETCHED then the
/// status store). Returns the loaded value, the cache mtime, and a freshness-derived
/// [`FetchStatus`] whenever a cache file exists AND is loadable; `None` only when
/// there is no cache. The cache is seeded as a starting point regardless of age:
/// `Fresh` when the clock below is younger than one refresh interval (still in the
/// fetch window — the scheduler leaves it be), `Cached` when older (shown
/// immediately while the scheduler refreshes it in the background). See
/// [`try_seed_cache`] / [`bootstrap_third_party`] for why `last_fetched` is
/// stamped at the seed clock.
///
/// `clock_fn` is the instant the seed's freshness and `last_fetched` stamp date
/// off. The OAuth leg passes the body's own `fetched_at` when the body carries
/// one (the same `oauth_age` contract every surface reads — a plan-only cache
/// rewrite moves the mtime without producing a new reading, and seeding
/// freshness off it imported that re-age into the LIVE store, which the feed
/// then publishes verbatim, R8/#74); an undatable body falls back to the mtime,
/// as does the third-party leg, whose cache has no writer that is not a fetch
/// outcome (its stamp then moves to the write instant,
/// [`crate::profile_cache::ThirdPartyCopy::written_ms`]: a proxy copy's
/// mtime carries its stalest figure's date).
fn load_cache_seed<T>(
    name: &ProfileName,
    interval_ms: u64,
    now: u64,
    clock_fn: impl Fn(&ProfileName) -> Option<u64>,
    load_fn: impl Fn(&ProfileName) -> Option<T>,
) -> Option<(T, u64, FetchStatus)> {
    let clock = clock_fn(name)?;
    let value = load_fn(name)?;
    Some((value, clock, status_at(clock, now, interval_ms)))
}

/// The status a reading dated `clock` earns at `now`: `Fresh` while it is
/// younger than one interval (still in the fetch window), `Cached` after. The
/// one rule for a dated reading, whether a startup seed reads it off disk or
/// a proxy hands over a reading its own figures date in the past.
fn status_at(clock: u64, now: u64, interval_ms: u64) -> FetchStatus {
    if now.saturating_sub(clock) < interval_ms {
        FetchStatus::Fresh
    } else {
        FetchStatus::Cached
    }
}

/// Test seam for the codex landing's section-1 compare: a hook, keyed by
/// profile name, run after the usage fetch returns but BEFORE the compare
/// re-reads `auth.json` — a test poses a codex login landing in that window.
#[cfg(test)]
type CodexCompareHook = Arc<dyn Fn(&ProfileName) + Send + Sync>;

#[cfg(test)]
static CODEX_COMPARE_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, CodexCompareHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

#[cfg(test)]
fn set_codex_compare_hook<F: Fn(&ProfileName) + Send + Sync + 'static>(name: &str, hook: F) {
    CODEX_COMPARE_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(name.to_string(), Arc::new(hook));
}

#[cfg(test)]
fn run_codex_compare_hook(name: &str) {
    let hook = CODEX_COMPARE_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(name);
    if let Some(hook) = hook {
        hook(&ProfileName::from(name));
    }
}

#[cfg(test)]
pub(crate) fn clear_codex_compare_hooks_for_test() {
    CODEX_COMPARE_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// The clock dating a usage cache body: the body's own `fetched_at` stamp,
/// which only a live fetch writes (`apply_outcome`), falling back to the cache
/// mtime when the body is undatable (a plan-only cold fill, a pre-`fetched_at`
/// cache). The future arm maps to the mtime too: a stamp in the future proves
/// the clock moved, not that the read is fresh, and the mtime is the honest
/// remaining clock. A missing body (no cache, or one that does not parse)
/// dates nothing. Shared by the startup seeds, the codex row list and the
/// feed's codex entries, so the rule lives once.
pub(crate) fn usage_cache_clock_of(name: &ProfileName, body: Option<&UsageInfo>) -> Option<u64> {
    let body = body?;
    body.fetched_at
        .filter(|at| *at <= crate::usage::now_ms())
        .or_else(|| profile_cache_mtime_ms(name, USAGE_CACHE_FILE))
}

/// [`usage_cache_clock_of`] over the cache file: the loader wrapper the startup
/// seeds pass to [`load_cache_seed`].
pub(crate) fn usage_cache_clock(name: &ProfileName) -> Option<u64> {
    let body = load_profile_cache::<UsageInfo>(name, USAGE_CACHE_FILE);
    usage_cache_clock_of(name, body.as_ref())
}

/// Seed `name` from its on-disk cache whenever one exists, returning `true`. The
/// cache is the startup starting point regardless of age: a body whose last fetch
/// is younger than one interval is `Fresh` (still in the fetch window —
/// `partition_due` won't refetch it), an older one is `Cached` (shown immediately
/// while the scheduler refreshes it in the background on the first tick). The
/// `last_fetched` slot is stamped at that same seed clock (the body's own
/// `fetched_at`, the mtime only for an undatable body), so `partition_due`
/// resumes the fixed cadence from the last real fetch — the overview countdown
/// continues where it left off across a restart rather than resetting to a full
/// interval, a fresh cache never falls due on the first tick (no startup refresh
/// burst), and a plan-only cache rewrite from a prior run cannot re-age the
/// seed. A `Cached` seed may sit on a 5h window that has since rolled over, so
/// the startup auto-switch one-shot in `finish_bootstrap` acts on `Fresh` data
/// only; stale profiles auto-switch off the corrected numbers on the
/// scheduler's first tick.
/// Test seam for the startup seeds: runs between a seed's epoch capture/disk
/// read and its store write, posing a change landing in that window. Same shape
/// as `codex_auth::set_pre_reread_hook`.
#[cfg(test)]
type SeedHook = Arc<dyn Fn(&ProfileName) + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SeedPhase {
    PreWrite,
    PostCompare,
}

#[cfg(test)]
static SEED_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<(SeedPhase, crate::usage::Half), SeedHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn set_seed_hook<F: Fn(&ProfileName) + Send + Sync + 'static>(
    phase: SeedPhase,
    half: crate::usage::Half,
    hook: F,
) {
    SEED_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((phase, half), Arc::new(hook));
}

#[cfg(test)]
fn run_seed_hook(slot: (SeedPhase, crate::usage::Half), name: &ProfileName) {
    let hook = SEED_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&slot)
        .cloned();
    if let Some(hook) = hook {
        hook(name);
    }
}

/// Test seam: clear every seed hook, so a failing assertion cannot leave one
/// installed for the next test. Called from `HomeSandbox::drop`.
#[cfg(test)]
pub(crate) fn clear_seed_hooks_for_test() {
    SEED_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

pub(crate) fn try_seed_cache(
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
    now: u64,
    interval_ms: u64,
) -> bool {
    try_seed_cache_status(store, status, last_fetched, name, now, interval_ms, None)
}

/// [`try_seed_cache`] with the status its write carries overridden: the
/// stand-down hydrate passes the durable dead-credential verdict so it lands
/// in the same insert the cache-derived status would, never a second write a
/// reader could land between.
fn try_seed_cache_status(
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
    now: u64,
    interval_ms: u64,
    status_override: Option<FetchStatus>,
) -> bool {
    let epoch = crate::usage::epoch_value(name, crate::usage::Half::OAuth);
    let Some((mut info, clock, fetch_status)) =
        load_cache_seed(name, interval_ms, now, usage_cache_clock, |n| {
            load_profile_cache::<UsageInfo>(n, USAGE_CACHE_FILE)
        })
    else {
        // A refused name keeps its verdict even where the cache yields no
        // body to seed, written in this same pass.
        record_verdict(status, name, status_override);
        return false;
    };
    let fetch_status = status_override.unwrap_or(fetch_status);
    // A plan-only body (a login plan seed, or a cold fill) carries a plan, no
    // windows and no `fetched_at`: there is no `/usage` reading to resume, so
    // the seed fills the store alone and leaves the OAuth cadence unstamped —
    // the name's first `/usage` fetch stays due on the next tick instead of
    // waiting one full interval on a `Fresh` status dated off the plan
    // rewrite's mtime. An empty default body still stamps (it is a cache the
    // scheduler seeded, not a plan rewrite).
    let plan_only = info.plan.is_some() && info.windows().is_empty() && info.fetched_at.is_none();
    #[cfg(test)]
    run_seed_hook((SeedPhase::PreWrite, crate::usage::Half::OAuth), name);
    let Some(_guard) = crate::usage::epoch_guard_if_current(name, crate::usage::Half::OAuth, epoch)
    else {
        return false;
    };
    #[cfg(test)]
    run_seed_hook((SeedPhase::PostCompare, crate::usage::Half::OAuth), name);
    if let Ok(mut s) = store.lock() {
        // The mark is the account's poll-channel fact, not this body
        // instance's: a stand-down hydrate reloads the body from the shared
        // cache, which cannot carry it, while the streak store outlives the
        // stand-down — so a landing since the streak began must survive too.
        if let Some(prev) = s.get(name.as_str()) {
            info.tapped_in_streak = prev.tapped_in_streak;
        }
        s.insert(name.to_string(), info);
    }
    if plan_only {
        // A plan-only body writes no status, but a refused name
        // keeps its verdict: the stamp is the cadence's, the verdict the
        // credential's, and this pass must carry it in its own write.
        record_verdict(status, name, status_override);
        return true;
    }
    // Ascending rank order: LAST_FETCHED(200) < USAGE_STATUS(350) — matches `apply_outcome`.
    if let Ok(mut lf) = last_fetched.lock() {
        lf.insert(
            FetchLeg::OAuth.key(name.clone()),
            FetchStamp::at(EpochMs::from_millis(clock)),
        );
        if let Ok(mut st) = status.lock() {
            st.insert(name.to_string(), fetch_status);
        }
    }
    true
}

/// Startup third-party seed — the api-key/provider analogue of [`bootstrap_fetch`].
/// Each of `seed_names` with a `third_party_cache.json` gets its reading seeded
/// straight from disk so the UI shows last-known numbers instantly. Only a name
/// the fetch leg schedules (`work`, [`collect_third_party_entries`]) also gets a
/// status off the cache mtime (`Fresh` when younger than one interval, `Cached`
/// when older; that file's only writer is a fetch outcome, which dates a proxy
/// copy by its stalest figure), or off a proxy copy's chain date when it
/// carries one, and a `last_fetched` stamp at the instant the copy was
/// written ([`crate::profile_cache::ThirdPartyCopy::written_ms`]): a status
/// claims a poll outcome, and nothing polls a disabled or keyless name. A profile with no
/// cache is left unstamped, so the scheduler fetches it fresh.
pub(crate) fn bootstrap_third_party(
    store: &ThirdPartyUsageStore,
    status: &ThirdPartyStatusStore,
    last_fetched: &LastFetchedAt,
    seed_names: &[String],
    work: &[ThirdPartyEntry],
    interval_ms: u64,
) {
    let now = now_ms();
    let scheduled: HashSet<&str> = work.iter().map(|e| e.name.as_str()).collect();
    for name in seed_names {
        seed_third_party_name(
            store,
            status,
            last_fetched,
            &ProfileName::from(name.clone()),
            scheduled.contains(name.as_str()),
            now,
            interval_ms,
        );
    }
}

/// Seed one third-party name from `third_party_cache.json` —
/// `bootstrap_third_party`'s loop and `forget_memory`'s re-seed. Epoch-gated
/// like [`try_seed_cache`].
pub(crate) fn seed_third_party_name(
    store: &ThirdPartyUsageStore,
    status: &ThirdPartyStatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
    scheduled: bool,
    now: u64,
    interval_ms: u64,
) {
    seed_third_party_name_status(
        store,
        status,
        last_fetched,
        name,
        scheduled,
        now,
        interval_ms,
        None,
    );
}

/// [`seed_third_party_name`] with the status its write carries overridden:
/// the stand-down hydrate passes the durable dead-credential verdict so it
/// lands in the same insert the cache-derived status would, never a second
/// write a reader could land between.
#[expect(
    clippy::too_many_arguments,
    reason = "the seed writes three stores and carries its schedule, clock and verdict inputs"
)]
fn seed_third_party_name_status(
    store: &ThirdPartyUsageStore,
    status: &ThirdPartyStatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
    scheduled: bool,
    now: u64,
    interval_ms: u64,
    status_override: Option<FetchStatus>,
) {
    let epoch = crate::usage::epoch_value(name, crate::usage::Half::ThirdParty);
    let mtime_of = |n: &ProfileName| profile_cache_mtime_ms(n, THIRD_PARTY_CACHE_FILE);
    let Some((copy, mtime, mtime_status)) = load_cache_seed(
        name,
        interval_ms,
        now,
        mtime_of,
        crate::profile_cache::load_third_party_copy,
    ) else {
        // A refused name keeps its verdict even where the cache yields no
        // copy to seed (an unparseable file), written in this same pass.
        record_verdict(status, name, status_override);
        return;
    };
    // The status claims what the walk may act on: a proxy copy's chain windows
    // date it, the way the leg that wrote it judged it, never the stalest
    // display figure its mtime carries. A chain dated ahead of the clock is
    // undated, so `Cached`: the clock moved, the read is no newer.
    let fetch_status = copy.chain_read_at.map_or(mtime_status, |chain| {
        now.checked_sub(chain)
            .map_or(FetchStatus::Cached, |_| status_at(chain, now, interval_ms))
    });
    let fetch_status = status_override.unwrap_or(fetch_status);
    let written = scheduled.then(|| copy.written_ms(mtime, now));
    let stats = copy.stats;
    #[cfg(test)]
    run_seed_hook((SeedPhase::PreWrite, crate::usage::Half::ThirdParty), name);
    let Some(_guard) =
        crate::usage::epoch_guard_if_current(name, crate::usage::Half::ThirdParty, epoch)
    else {
        return;
    };
    #[cfg(test)]
    run_seed_hook(
        (SeedPhase::PostCompare, crate::usage::Half::ThirdParty),
        name,
    );
    if let Ok(mut s) = store.lock() {
        s.insert(name.to_string(), stats);
    }
    let Some(written) = written else {
        return;
    };
    // Ascending rank order: LAST_FETCHED(200) < THIRD_PARTY_STATUS(280).
    if let Ok(mut lf) = last_fetched.lock() {
        lf.insert(
            FetchLeg::ThirdParty.key(name.clone()),
            FetchStamp::at(EpochMs::from_millis(written)),
        );
        if let Ok(mut st) = status.lock() {
            st.insert(name.to_string(), fetch_status);
        }
    }
}

/// Record a dead-credential verdict in the seed pass's own status write: a
/// reader between two writes could see the account as fresh or cached.
fn record_verdict<R: crate::lockorder::Rank>(
    status: &Arc<RankedMutex<HashMap<String, FetchStatus>, R>>,
    name: &ProfileName,
    verdict: Option<FetchStatus>,
) {
    if let Some(verdict) = verdict
        && let Ok(mut st) = status.lock()
    {
        st.insert(name.to_string(), verdict);
    }
}

/// Seed one codex name from the shared `usage_cache.json`; the re-seed restores
/// whatever the cache holds and writes no cadence leg. Epoch-gated like
/// [`try_seed_cache`].
pub(crate) fn seed_codex_name(
    store: &UsageStore,
    status: &StatusStore,
    name: &ProfileName,
    now: u64,
    interval_ms: u64,
) {
    let epoch = crate::usage::epoch_value(name, crate::usage::Half::Codex);
    let Some((info, _clock, fetch_status)) =
        load_cache_seed(name, interval_ms, now, usage_cache_clock, |n| {
            load_profile_cache::<UsageInfo>(n, USAGE_CACHE_FILE)
        })
    else {
        return;
    };
    let Some(_guard) = crate::usage::epoch_guard_if_current(name, crate::usage::Half::Codex, epoch)
    else {
        return;
    };
    #[cfg(test)]
    run_seed_hook((SeedPhase::PostCompare, crate::usage::Half::Codex), name);
    if let Ok(mut s) = store.lock() {
        s.insert(name.to_string(), info);
    }
    if let Ok(mut st) = status.lock() {
        st.insert(name.to_string(), fetch_status);
    }
}

/// Collect api-key profiles for the third-party fetch leg: recognised providers
/// (typed fetch) plus unrecognised api-key endpoints (generic discovery + scan).
/// A disabled profile is excluded — it must never enter the scheduler's
/// per-profile work list (no polling, no rotation).
pub(crate) fn collect_third_party_entries(
    profiles: &[crate::profile::Profile],
) -> Vec<ThirdPartyEntry> {
    profiles
        .iter()
        .filter(|p| !p.is_disabled())
        .filter_map(third_party_entry_for)
        .collect()
}

/// Profile names to SEED the third-party store from on-disk caches at startup,
/// standby and reload: every profile
/// [`crate::profile::Profile::usage_cache_is_third_party`] classifies, disabled
/// and keyless included, the same classification the readers pick on. The
/// seed is a DISPLAY concern (last-known balance / windows for the UI), so it is
/// deliberately WIDER than [`collect_third_party_entries`]'s enabled-only work
/// list: a disabled or keyless profile is seeded so its cached numbers render,
/// but it never enters the scheduler's work list. [`bootstrap_third_party`]
/// loads only a cache that already exists and writes only its reading for a
/// name outside the work list; the status and `last_fetched` stamp stay
/// work-list only.
pub(crate) fn collect_third_party_seed_names(config: &crate::profile::AppConfig) -> Vec<String> {
    config
        .profiles
        .iter()
        .filter(|p| p.usage_cache_is_third_party())
        .map(|p| p.name.to_string())
        .collect()
}

/// Whether the third-party entry constructor builds an entry for `p` — the
/// credential test [`third_party_credentialed`] plus the endpoint-shape test (a
/// recognised provider, or a generic endpoint whose `base_url` names a
/// discovery target). Hoisted so [`any_fetch_leg_polls`] reads the same
/// membership rule without building the [`ThirdPartyEntry`] just to drop it.
fn third_party_pollable(p: &crate::profile::Profile) -> bool {
    third_party_credentialed(p) && (p.provider.is_some() || p.base_url.is_some())
}

/// One profile's third-party entry, or `None` when [`third_party_pollable`] is
/// false (no usable credential, or no endpoint shape to fetch). The single
/// construction site: the work list above filters it by disabled-ness, and
/// [`profile_credential_fingerprint`] takes its fingerprint, so the identity the
/// scheduler suppresses on and the identity a persisted record is keyed by can
/// never be two different things.
fn third_party_entry_for(p: &crate::profile::Profile) -> Option<ThirdPartyEntry> {
    if !third_party_pollable(p) {
        return None;
    }
    let target = if let Some(target) = proxy_target_for(p) {
        target
    } else if let Some(provider) = p.provider {
        // The console credential rides the target because one provider's usage
        // surface can't read the api key at all (Alibaba); the others carry
        // `None` and never look.
        crate::providers::ThirdPartyTarget::Known {
            provider,
            console: p.console.clone(),
        }
    } else {
        crate::providers::ThirdPartyTarget::Generic {
            base_url: p.base_url.clone()?,
        }
    };
    Some(ThirdPartyEntry {
        name: p.name.clone(),
        target,
        api_key: p.api_key.clone().unwrap_or_default(),
        identity: crate::usage::third_party_identity(
            p.provider,
            p.api_key.as_deref(),
            p.console.as_ref(),
            p.base_url.as_deref(),
        ),
        // Stamped at the tick's partition, never here — this constructor runs
        // under the caller's Config lock in places, and acquiring the epoch
        // (rank 160) there would invert Config (400) → Epoch.
        epoch_at_spawn: 0,
    })
}

/// The proxy arm's target for `p`, keyed on the REGISTRY: a profile whose
/// `base_url` is a registered bind reads through that service. A `[proxy]`
/// record names one account of it — the per-account read — while its absence
/// is the funnel profile an auto-route setup points sessions at, which reads
/// the whole pool. A registry clauth cannot read, or a bind no row holds,
/// leaves the profile to today's generic arm.
fn proxy_target_for(p: &crate::profile::Profile) -> Option<crate::providers::ThirdPartyTarget> {
    // Pure pre-gate: a non-loopback endpoint is the generic arm's business and
    // must never cost a registry or config read — the entry constructor runs
    // over EVERY profile on each build of the entry list (boot, a reload, a
    // switch, a TUI cursor move), and a home-touching read here reaches for a
    // home its callers may not hold.
    let port = crate::proxy::loopback_port(p.base_url.as_deref()?)?;
    let registry = crate::proxy::Registry::load().ok()?;
    // The row holding the profile's port is the bind check both arms share.
    let service = registry.holder(port)?;
    // The record rides the profile's config.toml as an unmodelled key, and the
    // runtime Profile holds it as it loaded (`Profile::proxy`, the cache
    // selector's read). This arm reads it fresh, lock-free, past the bind check
    // above, so only a profile on a registered proxy bind pays the read. A
    // record clauth cannot read fails closed as a proxy account; only an absent
    // record takes the whole-pool arm.
    match crate::profile::stored_proxy_claim_failing_closed(&p.name) {
        crate::profile::ProxyClaim::None => Some(crate::providers::ThirdPartyTarget::ProxyPool {
            service: service.clone(),
            base_url: format!("http://{}", crate::proxy::bind(port)),
        }),
        crate::profile::ProxyClaim::Account(record) => {
            let row = registry.get(&record.service)?;
            if row.port != port
                || !p
                    .base_url
                    .as_deref()
                    .is_some_and(|url| crate::proxy::is_loopback_url_on(url, row.port))
            {
                return None;
            }
            Some(crate::providers::ThirdPartyTarget::Proxy {
                service: record.service.clone(),
                account: record.account.clone(),
                base_url: format!("http://{}", crate::proxy::bind(row.port)),
            })
        }
        crate::profile::ProxyClaim::Unreadable | crate::profile::ProxyClaim::Unclassifiable => None,
    }
}

/// Fingerprint of the credential `p` would fetch with. Deliberately NOT gated on
/// disabled-ness: credential identity is a property of the credential, not of
/// whether the profile is currently scheduled.
pub(crate) fn profile_credential_fingerprint(p: &crate::profile::Profile) -> Option<u64> {
    third_party_entry_for(p).map(|e| e.credential_fingerprint())
}

/// Fingerprint of the credential `p`'s sessions run on, the one a dead-login
/// verdict ([`ThirdPartyBroken`], the durable record) is bound to: a
/// third-party account's key, or the setup token of an OAuth account whose
/// long-lived sidecar a switch installs ([`dead_login_is_setup_token`]). A
/// re-key, a re-mint or the sidecar's removal moves it, and a verdict recorded
/// against the old one stops applying.
pub(crate) fn dead_login_fingerprint(p: &crate::profile::Profile) -> Option<u64> {
    profile_credential_fingerprint(p).or(if dead_login_is_setup_token(p) {
        p.setup_token_digest
    } else {
        None
    })
}

/// Whether `p`'s dead login is its setup token: an OAuth account with no pair
/// stored, or one whose long-lived sidecar a switch installs ahead of its pair
/// ([`crate::claude::install_source_path`]), so its sessions run on that token
/// whatever the pair. The surfaces word such a verdict `token rejected`.
pub(crate) fn dead_login_is_setup_token(p: &crate::profile::Profile) -> bool {
    profile_credential_fingerprint(p).is_none()
        && (oauth_without_pair(p) || (p.is_oauth() && p.has_long_lived_sidecar))
}

/// Union every profile's durable dead-login verdict
/// ([`crate::fallback::durable_key_rejected_seed`]) into `broken`: the one seed
/// the TUI and the daemon run, at construction and on every config reload, for
/// api keys and setup tokens alike, so a verdict another clauth process
/// recorded reaches this one's walks even where nothing here would learn it
/// anew (a probe switched off sends nothing). It only adds: a lease holder's
/// own verdicts are as new as its records, and every reader still drops a
/// name whose credential moved off the recorded fingerprint. A lease taken
/// over replaces instead ([`reseed_dead_logins`]).
pub(crate) fn seed_dead_logins(config: &crate::profile::ConfigHandle, broken: &ThirdPartyBroken) {
    if let Some(seed) = durable_dead_logins(config)
        && let Ok(mut broken) = broken.lock()
    {
        broken.extend(seed);
    }
}

/// [`seed_dead_logins`] for the first tick under a lease this process took,
/// which replaces the map with the records: a process that stood down fetched
/// nothing, so every verdict it holds is a seed, and one the old holder lifted
/// since must go with its record, or the two processes would judge one
/// account apart.
fn reseed_dead_logins(config: &crate::profile::ConfigHandle, broken: &ThirdPartyBroken) {
    if let Some(seed) = durable_dead_logins(config)
        && let Ok(mut broken) = broken.lock()
    {
        *broken = seed;
    }
}

/// The durable dead-login verdicts of `config`'s profiles, read under its
/// guard and handed back so the caller takes the mirror after the guard drops:
/// the mirror ranks outside `Config`.
fn durable_dead_logins(config: &crate::profile::ConfigHandle) -> Option<HashMap<String, u64>> {
    config
        .lock()
        .ok()
        .map(|cfg| crate::fallback::durable_key_rejected_seed(&cfg.profiles))
}

/// Each profile's dead-login record stats as the last [`sync_dead_logins`] pass
/// read them, `None` for a record that was not there.
pub(crate) type DeadLoginStats = HashMap<String, [Option<std::time::SystemTime>; 2]>;

/// Re-sync the durable dead-login verdicts into `broken`, gated per profile on
/// the stats of the records the verdict reads (an mtime move, or a file
/// appearing or disappearing). No config change follows a record, so the reload
/// seed never sees one the fetching process, possibly another one, clears or
/// rewrites under a credential `broken` still marks, nor one removed by hand.
/// Both directions ride the same stat walk: a record appearing seeds the name,
/// a record gone drops it. The seed's own shape gate
/// (`fallback::third_party_key_rejected`) is the one gate the insert branch
/// runs: a `ConsoleExpired` outcome also writes the record under a
/// still-matching fingerprint, and a lapsed Alibaba console session is
/// usage-only, so a profile the predicate refuses never inserts and any entry
/// it already has drops. A record is read only when its stat moved; a pass
/// costs two stats per credentialed profile. The TUI and the daemon both run
/// it, so the two processes never judge one account apart.
pub(crate) fn sync_dead_logins(
    config: &crate::profile::ConfigHandle,
    broken: &ThirdPartyBroken,
    stats: &mut DeadLoginStats,
) {
    // The credentialed profiles plus their fingerprints, collected under the
    // config guard so the stat walk below is lock-free; the mirror lock (295)
    // ranks outside Config (400), so the update happens after the guard drops.
    // The clone carries what the shared shape predicate reads — the predicate
    // itself is the gate, never a reimplementation of its fields.
    let credentialed: Vec<(crate::profile::Profile, u64)> = match config.lock() {
        Ok(cfg) => cfg
            .profiles
            .iter()
            .filter_map(|p| dead_login_fingerprint(p).map(|fp| (p.clone(), fp)))
            .collect(),
        Err(_) => return,
    };

    let stat = |name: &crate::profile::ProfileName, file: &str| {
        crate::profile_cache::profile_cache_path(name, file)
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok())
    };
    let changed: Vec<(
        crate::profile::Profile,
        [Option<std::time::SystemTime>; 2],
        u64,
    )> = credentialed
        .into_iter()
        .filter_map(|(profile, fp)| {
            let stats_now = [
                stat(&profile.name, crate::profile_cache::DEAD_KEY_FILE),
                stat(&profile.name, crate::profile_cache::THIRD_PARTY_AUTH_FILE),
            ];
            // An unseen name has no entry, so it always counts as changed.
            (stats.get(profile.name.as_str()) != Some(&stats_now))
                .then_some((profile, stats_now, fp))
        })
        .collect();
    if changed.is_empty() {
        return;
    }

    if let Ok(mut broken) = broken.lock() {
        for (profile, stats_now, fp) in changed {
            // The insert branch runs the seed's own predicate: the record must
            // match the credential the profile holds RIGHT NOW, on a profile
            // shape that can be key-rejected at all. Everything the predicate
            // refuses — a cleared record, a re-keyed one, or a lapsed Alibaba
            // console session — drops the entry.
            if crate::fallback::third_party_key_rejected(&profile, &profile.name) {
                broken.insert(profile.name.to_string(), fp);
            } else {
                broken.remove(profile.name.as_str());
            }
            stats.insert(profile.name.to_string(), stats_now);
        }
    }
}

/// Whether the third-party leg can fetch this profile at all — the credential
/// test [`collect_third_party_entries`] applies, hoisted so the RENDER layer
/// reads the same rule instead of restating it. A profile this returns `false`
/// for never gets a NEW `fetch_status` from the third-party leg, so the Usage
/// tab must say so rather than spin on "loading" forever; one left from before
/// a key drop stays until its reader drops it.
///
/// Disabled-ness is deliberately not part of it: that is a separate axis, and
/// both callers already handle it themselves.
pub(crate) fn third_party_credentialed(p: &crate::profile::Profile) -> bool {
    third_party_credentialed_fields(p.provider, p.api_key.as_deref())
}

/// The same credential test spelled off raw fields, so `third_party_identity`
/// and `third_party_credentialed` read one rule.
pub(crate) fn third_party_credentialed_fields(
    provider: Option<crate::providers::Provider>,
    api_key: Option<&str>,
) -> bool {
    match provider {
        // Alibaba's quota surface cannot read the api key (`providers::alibaba`),
        // so a console-only profile is fetchable and a keyless one must still be
        // scheduled — its fetch reports the missing session as `AuthExpired`,
        // which is an answer, where being dropped is a permanent "loading".
        Some(crate::providers::Provider::Alibaba) => true,
        // An empty or whitespace-only key is no credential (matches the load
        // boundary's `has_usable_key`): it authenticates nothing, so treating it
        // as `Some` would schedule a run that cannot work.
        _ => api_key.is_some_and(|k| !k.trim().is_empty()),
    }
}

/// Whether `p`'s reading may drive an automatic walk or the "all accounts
/// spent" banner — the surfaces cloudy's "polled readings only" ruling names.
/// An OAuth account always qualifies, and a third-party account qualifies only
/// in the polled work list ([`collect_third_party_entries`]). A display-only
/// third-party account (disabled or keyless) keeps its reading for display but
/// no walk or banner reads it as a current reading.
pub(crate) fn reading_is_polled(p: &crate::profile::Profile) -> bool {
    !p.usage_cache_is_third_party() || (!p.is_disabled() && third_party_credentialed(p))
}

/// Whether any fetch leg's rule admits this profile's SHAPE, disabled-ness
/// left out: the membership half of [`any_fetch_leg_polls`], and the question
/// [`crate::fallback::no_usage_source`] reads for its marker.
///
/// The OAuth half is [`usage_poll_pair`] itself, not a second spelling of it, so
/// the poller's membership rule and the two marks reading it cannot drift; a leg
/// added later joins this one rule and every surface keyed on it follows without
/// a change of its own, as the usage probe's [`usage_probe_admits`] does.
///
/// Split from the poll question because the two answer different things and one
/// caller needs each. Whether anything polls this member is a question of its
/// shape; whether the operator switched it off is the `Disabled` rung's to
/// describe, including on the Fallback card, which stacks the health ladder
/// under `[ disabled ]`. Read whole, this gate would call every disabled member
/// holding a login and a long-lived token unmeasurable there, and ask it for the
/// login it already holds.
pub(crate) fn any_fetch_leg_admits(p: &crate::profile::Profile) -> bool {
    oauth_cache_leg_admits(p) || third_party_pollable(p)
}

/// Whether a leg writing `usage_cache.json` admits this profile's shape: the
/// OAuth `/usage` leg ([`usage_poll_pair`]) or the usage probe
/// ([`usage_probe_admits`]), disabled-ness left out as in both. The startup
/// seed's membership ([`collect_oauth_seed_names`]), and what keeps a hybrid's
/// cached plan live while a retyped account's goes fossil
/// ([`crate::profile_json::is_canceled_cached`]).
pub(crate) fn oauth_cache_leg_admits(p: &crate::profile::Profile) -> bool {
    usage_poll_pair(p).is_some() || usage_probe_admits(p)
}

/// Whether any fetch leg's work list holds this profile — the question the
/// Overview's not-current `⋯` mark answers, and that mark is the only thing
/// that calls this. The work lists do not: each carries its own filter, and
/// this is the hoisted form of their membership rule, held to them by
/// `any_fetch_leg_polls_matches_the_work_lists_across_profile_shapes` rather
/// than by a shared call. The OAuth leg ([`collect_tokens`]) admits every
/// enabled profile with a [`usage_poll_pair`]; the third-party leg
/// ([`collect_third_party_entries`]) admits every enabled profile its one entry
/// constructor builds an entry for; the probe leg ([`collect_probe_seeds`])
/// every enabled profile [`usage_probe_admits`]. All three skip a disabled
/// profile, and a profile on no list is one no fetch leg currently refreshes
/// (a re-enable, a login, a key or the probe switch puts it back on a list).
pub(crate) fn any_fetch_leg_polls(p: &crate::profile::Profile) -> bool {
    !p.is_disabled() && any_fetch_leg_admits(p)
}

/// The third-party names whose reading an automatic walk may read: the polled
/// work list, the [`reading_is_polled`] subset of the display superset.
/// [`usage_snapshot_for_chain`] consults it so a display-only name's cached
/// reading never reaches the walk, while the frame still shows it.
pub(crate) fn polled_third_party_names(config: &crate::profile::AppConfig) -> HashSet<ProfileName> {
    config
        .profiles
        .iter()
        .filter(|p| p.usage_cache_is_third_party() && reading_is_polled(p))
        .map(|p| p.name.clone())
        .collect()
}

/// The OAuth pair `/usage` polls a profile with, `None` when it holds none:
/// the credential test [`collect_token_seeds`] applies, hoisted so the startup
/// seed and the RENDER layer read the same rule instead of restating it (the
/// OAuth leg's twin of [`third_party_credentialed`]). A profile this answers
/// `None` for never enters the OAuth leg's work list; [`any_fetch_leg_admits`]
/// combines it with the other legs' rules, and [`any_fetch_leg_polls`] puts
/// disabled-ness on top of that.
///
/// Disabled-ness is deliberately not part of it, exactly as there: a separate
/// axis, and every work list filters it itself. A pair clauth never uses
/// ([`crate::profile::Profile::spends_oauth_chain`]: a proxy account's) is
/// none here, so the OAuth leg never polls it.
pub(crate) fn usage_poll_pair(p: &crate::profile::Profile) -> Option<&crate::profile::OAuthToken> {
    if !p.spends_oauth_chain() {
        return None;
    }
    p.credentials.as_ref()?.claude_ai_oauth.as_ref()
}

/// Whether `p` is an OAuth account with no pair `/usage` reads
/// ([`usage_poll_pair`]): a setup-token account, one holding no login at all,
/// or a proxy account the load read as an OAuth login.
pub(crate) fn oauth_without_pair(p: &crate::profile::Profile) -> bool {
    p.is_oauth() && usage_poll_pair(p).is_none()
}

/// Whether the usage probe's rule admits this profile's shape: the switch on,
/// on an [`oauth_without_pair`] account with a setup token stored, the one
/// thing the probe sends. The Setup tab shows the probe rows on the same
/// accounts, so a switch set by hand where no token is stored admits nothing:
/// the account reads unmeasured, and no row exists to switch it off. A proxy
/// account ([`crate::profile::Profile::spends_oauth_chain`]) has no Claude
/// Code login, so its probe sends nothing whatever the switch says.
/// Disabled-ness is left out, as in the other legs' rules.
pub(crate) fn usage_probe_admits(p: &crate::profile::Profile) -> bool {
    p.usage_probe && p.spends_oauth_chain() && oauth_without_pair(p) && p.has_long_lived_sidecar
}

/// The accounts the probe read under `before` that it no longer reads under
/// `after`, still with no pair: the switch turned off, the setup token gone,
/// or an endpoint of their own with the switch left on. A pair stored
/// meanwhile, or a profile gone, is the reload compare's to forget: its
/// `/usage` leg may already have landed a reading.
pub(crate) fn probes_switched_off(
    before: &crate::profile::AppConfig,
    after: &crate::profile::AppConfig,
) -> Vec<ProfileName> {
    before
        .profiles
        .iter()
        .filter(|p| usage_probe_admits(p))
        .filter(|p| {
            after
                .find(&p.name)
                .is_some_and(|now| !usage_probe_admits(now) && usage_poll_pair(now).is_none())
        })
        .map(|p| p.name.clone())
        .collect()
}

/// The cadence `p`'s usage is read at: its own probe interval where the probe
/// reads it, `poll_interval_ms` everywhere else. The startup and stand-down
/// seeds, the stale cue and `status.json` judge a reading's age by this, so a
/// probe slower than the poll never makes a sound reading look overdue.
pub(crate) fn usage_interval_ms(p: &crate::profile::Profile, poll_interval_ms: u64) -> u64 {
    if usage_probe_admits(p) {
        p.usage_probe_interval_ms
    } else {
        poll_interval_ms
    }
}

/// The in-memory fields `collect_tokens` needs from one enabled OAuth profile,
/// snapshotted under the config guard so the anchor + stored-token disk reads
/// (`build_token_entries`) run AFTER the guard drops — the Config lock is a
/// contended taker-list lock, and one disk read per profile must not widen that
/// hold.
pub(crate) struct TokenSeed {
    pub(crate) name: ProfileName,
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    pub(crate) auto_start: bool,
    pub(crate) access_expires_at: Option<i64>,
    pub(crate) auth_broken: bool,
}

/// Snapshot the enabled OAuth profiles' in-memory fields — no disk IO, so a
/// guard-holding caller can drop the guard before the identity reads.
pub(crate) fn collect_token_seeds(config: &crate::profile::AppConfig) -> Vec<TokenSeed> {
    config
        .enabled_profiles()
        .filter_map(|p| {
            let oauth = usage_poll_pair(p)?;
            Some(TokenSeed {
                name: p.name.clone(),
                access_token: oauth.access_token.clone(),
                refresh_token: oauth.refresh_token.clone(),
                auto_start: p.auto_start,
                access_expires_at: oauth.expires_at,
                auth_broken: config.is_auth_broken(&p.name),
            })
        })
        .collect()
}

/// Build [`TokenEntry`]s from seeds, reading each profile's anchor + stored
/// token off disk. The spawn identity applies the staged-pair rule and adopts
/// the anchor only when the stored token still equals the in-memory token
/// ([`crate::usage::spawn_oauth_identity`]).
pub(crate) fn build_token_entries(seeds: Vec<TokenSeed>) -> Vec<TokenEntry> {
    seeds
        .into_iter()
        .map(|s| TokenEntry {
            name: s.name.clone(),
            access_token: s.access_token.clone(),
            refresh_token: s.refresh_token,
            auto_start: s.auto_start,
            access_expires_at: s.access_expires_at,
            auth_broken: s.auth_broken,
            // Permissive by default; `tick` is the only narrower.
            may_open_window: true,
            oauth_identity: crate::usage::spawn_oauth_identity(&s.name, &s.access_token),
            // Stamped at the tick's partition, which holds the epoch guard
            // (rank 160) across the clone — never here, where a caller may hold
            // the Config lock (400) and acquiring the epoch would invert the
            // order.
            epoch_at_spawn: 0,
        })
        .collect()
}

/// Collect the OAuth profiles' token snapshots for the refresher's `TokenList`.
/// Skips api-key/credential-less profiles (no `claudeAiOauth`), proxy accounts
/// ([`usage_poll_pair`]) and disabled ones (`AppConfig::enabled_profiles`) — a disabled profile must never enter
/// the scheduler's per-profile work list (no poll, no rotate, no auto-start
/// kick). Snapshots the persisted quarantine flag so the poll partition can
/// widen a flagged profile's cadence without a config lock. Shared by the TUI
/// (`App::new` / `refresh_tokens`) and the headless `daemon`.
///
/// Convenience for a caller holding an OWNED `AppConfig` (no guard held during
/// the call): snapshots then builds in one step. A guard-holding caller must
/// split into [`collect_token_seeds`] + [`build_token_entries`] so the disk
/// reads run after the guard drops.
pub(crate) fn collect_tokens(config: &crate::profile::AppConfig) -> Vec<TokenEntry> {
    build_token_entries(collect_token_seeds(config))
}

/// Profile names to SEED from on-disk usage caches at startup / standby: every
/// profile holding a [`usage_poll_pair`] and every one the usage probe admits, **disabled
/// ones included**. The startup seed is a
/// DISPLAY concern (last-known tier / windows for the UI), so it is deliberately
/// WIDER than [`collect_tokens`]'s work-list — a disabled profile is seeded so
/// its cached numbers render, but it never enters the poll / rotate / auto-start
/// work-list (that stays `collect_tokens`, enabled-only). This can't make a
/// disabled profile pollable: seeding only loads a cache that already exists
/// (`try_seed_cache` is a no-op otherwise), and no work-driving code enumerates
/// the store's keys — every poll/rotate/switch decision sources its candidates
/// from `state.tokens` or the disabled-filtered fallback chain, reading the
/// store only per known name.
///
/// Each name comes with the cadence its cache is kept at
/// ([`usage_interval_ms`]), which dates the seeded status.
pub(crate) fn collect_oauth_seed_names(
    config: &crate::profile::AppConfig,
    poll_interval_ms: u64,
) -> Vec<(String, u64)> {
    config
        .profiles
        .iter()
        .filter(|p| oauth_cache_leg_admits(p))
        .map(|p| (p.name.to_string(), usage_interval_ms(p, poll_interval_ms)))
        .collect()
}

/// Remove session-suppressed profiles from the third-party snapshot so they
/// aren't re-fetched on the timer. A poisoned lock passes the snapshot through.
///
/// An entry stays suppressed only while it still carries the credential it was
/// suppressed under. That comparison is the whole clearing path for a headless
/// daemon: nothing in `src/daemon/` writes `refetch_queue` (the TUI's manual
/// refresh is its only producer), so keying on the bare name pinned an
/// `AuthExpired` profile until the process restarted, even though the daemon
/// had already rebuilt the entry from the reloaded config with the new session.
///
/// The guard is held across the filter deliberately: the closure takes no other
/// lock, so there is no ordering hazard for `lockorder` to police, and cloning
/// the map to avoid it would copy state this loop is the only reader of.
/// Returns the kept snapshot plus the legs each dropped entry's countdown was
/// deliberately blanked for (the `publish_blanked_countdowns` input).
fn filter_suppressed(
    suppressed_auth_expired: &SuppressedAuthExpiredStore,
    snapshot: Vec<ThirdPartyEntry>,
) -> (Vec<ThirdPartyEntry>, HashSet<LegKey>) {
    let Ok(sup) = suppressed_auth_expired.lock() else {
        return (snapshot, HashSet::new());
    };
    if sup.is_empty() {
        return (snapshot, HashSet::new());
    }
    let mut blanked = HashSet::new();
    let kept = snapshot
        .into_iter()
        .filter(|e| {
            let suppressed = sup
                .get(e.name.as_str())
                .is_some_and(|recorded| *recorded == e.credential_fingerprint());
            if suppressed {
                blanked.insert(e.key());
            }
            !suppressed
        })
        .collect();
    (kept, blanked)
}

/// Fetch a pre-partitioned set of due OAuth profiles and apply outcomes to the
/// usage stores. Mirrors [`fetch_third_party_due`]: partitioning + countdown
/// publishing happen in `tick`; this leg only fetches. Each worker paces against
/// the shared `api.anthropic.com` host inside `get_json`. The workers own `Arc`
/// clones of what they touch: one left running past its deadline outlives the
/// tick that spawned it. `lease` is the tick's ticket, gating every worker's
/// spend and every landing.
fn fetch_oauth_due(
    state: &SchedulerState,
    due: Vec<TokenEntry>,
    interval_ms: u64,
    timed_out: Option<&Arc<AtomicBool>>,
    lease: Option<LeaseTicket<'_>>,
) {
    let hosts = chain_session_hosts(&due, &state.poll_streaks);
    let config = Arc::clone(&state.config);
    let store = Arc::clone(&state.store);
    let refetch_queue = Arc::clone(&state.refetch_queue);
    let activity = Arc::clone(&state.activity);
    let poll_streaks = Arc::clone(&state.poll_streaks);
    let kick_blocks = Arc::clone(&state.kick_blocks);
    let weekly_reset_kicks = Arc::clone(&state.weekly_reset_kicks);
    let auto_start_queue = Arc::clone(&state.auto_start_queue);
    let shutting_down = Arc::clone(&state.shutting_down);
    let worker_timed_out = timed_out.cloned();
    let worker_lease = lease.map(|ticket| (Arc::clone(&state.fetch_lease), ticket.generation()));
    fetch_oauth_due_with_flagged(
        state,
        due,
        interval_ms,
        timed_out.map(Arc::as_ref),
        lease,
        move |entry| {
            let ticket = worker_lease
                .as_ref()
                .map(|(lease, generation)| lease.ticket_at(*generation));
            let spend_gate = SpendGate::new(&shutting_down, ticket);
            run_fetch_flagged(
                &config,
                entry,
                &store,
                &refetch_queue,
                &activity,
                &poll_streaks,
                &kick_blocks,
                &weekly_reset_kicks,
                &hosts,
                &auto_start_queue,
                interval_ms,
                worker_timed_out.as_deref(),
                spend_gate,
            )
        },
    );
}

/// Fan out one worker per due profile and apply each outcome the instant its own
/// fetch resolves. Result processing is keyed on COMPLETION order — each worker
/// sends on an `mpsc` channel when `run` returns and the drain applies in arrival
/// order — so a slow account never stalls a faster one's spinner-clear and
/// countdown behind it in the `due` list (the join-order stall). `run` is the
/// per-profile fetch: real [`run_fetch`] in production, a deterministic fake in
/// tests. Marked `Queued`, not `Fetching`: the per-host throttle
/// (`REQUEST_SPACING_MS`) serializes the HTTP, so each worker flips itself to
/// `Fetching` (in `get_json`) only when its request clears the gate. Each worker
/// is an owned thread, so the drain can leave one running past its deadline
/// ([`drain_completions`]).
#[cfg(test)]
fn fetch_oauth_due_with<F>(state: &SchedulerState, due: Vec<TokenEntry>, interval_ms: u64, run: F)
where
    F: Fn(TokenEntry) -> FetchOutcome + Send + Sync + 'static,
{
    fetch_oauth_due_with_flagged(state, due, interval_ms, None, None, run)
}

/// [`fetch_oauth_due_with`] with the tick's `timed_out` flag: once any landing
/// or kick hold of the tick has timed out, the drain's later landing holds
/// skip the flock without waiting. `lease` is the tick's ticket, handed to
/// every landing.
fn fetch_oauth_due_with_flagged<F>(
    state: &SchedulerState,
    due: Vec<TokenEntry>,
    interval_ms: u64,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
    run: F,
) where
    F: Fn(TokenEntry) -> FetchOutcome + Send + Sync + 'static,
{
    for entry in &due {
        mark_activity(&state.activity, &entry.name, ProfileActivity::Queued);
    }
    let (tx, rx) = std::sync::mpsc::channel::<(usize, FetchOutcome)>();
    let run = Arc::new(run);
    let mut workers = Vec::with_capacity(due.len());
    for entry in due {
        let name = entry.name.clone();
        // Capture the spawn identity, the token the fetch sends, and the
        // epoch FROM THE ENTRY — one consistent read at the partition,
        // never a worker-side read the reload/change site could move
        // ahead of the spawn.
        let sent_access_token = entry.access_token.clone();
        let oauth_identity = entry.oauth_identity.clone();
        let epoch_at_spawn = entry.epoch_at_spawn;
        let ticket = WorkerTicket::new(FetchLeg::OAuth.key(name.clone()), epoch_at_spawn);
        let exit = WorkerExit::new(&ticket, &state.activity);
        let index = workers.len();
        let tx = tx.clone();
        let run = Arc::clone(&run);
        let spawned = std::thread::Builder::new()
            .name("clauth-usage-fetch".to_string())
            .spawn(move || {
                let exit = exit;
                exit.watch_request_slots();
                let mut outcome = run(entry);
                outcome.sent_access_token = sent_access_token;
                outcome.oauth_identity = oauth_identity;
                outcome.epoch_at_spawn = epoch_at_spawn;
                // A drain that stopped waiting on this worker drops this send;
                // harmless. A panicking worker never reaches here.
                let _ = tx.send((index, outcome));
                drop(exit);
            });
        match spawned {
            Ok(handle) => workers.push(FanoutWorker { ticket, handle }),
            Err(e) => {
                strand_oauth(state, &name, epoch_at_spawn, lease);
                logline!("clauth: '{name}': the usage fetch could not start: {e}");
            }
        }
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    drain_oauth_completions(state, &rx, &workers, interval_ms, timed_out, lease);

    // Reap the workers. A left-running or panicked worker sent nothing, so the
    // leg it was queued on may still be set, and this is the only site left to
    // free it. Neither account marker is the reap's: a rotation's spend claim
    // uncounts itself on unwind (`SchedulerSpend`), and the account slot is the
    // TUI's. A left-running worker still lands its own rotated pair in-worker;
    // only its reading is dropped, and dropping its handle detaches it.
    for worker in workers {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            strand_oauth(state, name, worker.ticket.epoch_at_spawn, lease);
            withdraw_countdown(&state.next_refresh_per_profile, &worker.ticket.key);
            if lease_is_current(lease) {
                log_left_running(name);
            }
        } else if worker.handle.join().is_err() {
            strand_oauth(state, name, worker.ticket.epoch_at_spawn, lease);
        }
    }
}

/// An OAuth worker that produced no outcome this tick: free its fetch mark and,
/// while the account still reads the epoch the worker was spawned under and the
/// tick still holds its lease ticket, record Failed. Nothing this tick can say
/// the fetch is healthy, so without it the store keeps the previous tick's
/// Fresh over a cache that keeps aging — the one producer of a stale cache
/// behind a non-pill fetch row.
fn strand_oauth(
    state: &SchedulerState,
    name: &ProfileName,
    epoch_at_spawn: u64,
    lease: Option<LeaseTicket<'_>>,
) {
    clear_fetch_activity(&state.activity, &FetchLeg::OAuth.key(name.clone()));
    if !lease_is_current(lease) {
        return;
    }
    if let Some(_epoch) =
        crate::usage::epoch_guard_if_current(name, crate::usage::Half::OAuth, epoch_at_spawn)
        && let Ok(mut st) = state.status.lock()
    {
        st.insert(name.to_string(), FetchStatus::Failed);
    }
}

/// The one line a worker left running past its deadline gets.
fn log_left_running(name: &ProfileName) {
    logline!(
        "clauth: '{name}': usage fetch still running after {:?}; marked failed and left running",
        tick_fetch_deadline()
    );
}

/// The line a verdict-only probe retry left running past its deadline gets: it
/// owns no status row, so unlike [`log_left_running`] it claims no Failed.
fn log_retry_left_running(name: &ProfileName) {
    logline!(
        "clauth: '{name}': usage probe retry still running after {:?}; left running",
        tick_fetch_deadline()
    );
}

/// The line a banked-reset side read left running past its deadline gets. It
/// owns no status row either, so it claims no Failed.
fn log_resets_left_running(name: &ProfileName) {
    logline!(
        "clauth: '{name}': limit reset read still running after {:?}; left running",
        tick_fetch_deadline()
    );
}

/// The line a failed banked-reset side read gets: what came back, the hint a
/// laddered status was honoured under, and the gap `stamp_resets` set, in
/// whole seconds. No body text: it may echo account data.
fn log_resets_failure(
    name: &ProfileName,
    err: &claude_reset::ResetCallError,
    next: &ResetsNext,
    gap_ms: u64,
) {
    use claude_reset::ResetCallError;
    let what = match (err, next) {
        (ResetCallError::Unauthorized, _) => "got HTTP 401".to_string(),
        (ResetCallError::Status(status), ResetsNext::Ladder { retry_after, .. }) => {
            match retry_after {
                Some(hint) => format!("got HTTP {status} (Retry-After {}s)", hint.as_secs()),
                None => format!("got HTTP {status} (no Retry-After)"),
            }
        }
        (ResetCallError::Status(status), ResetsNext::Hour) => format!("got HTTP {status}"),
        (ResetCallError::Transport, _) => "got no answer".to_string(),
        (ResetCallError::Parse, _) => "answered in a shape clauth does not read".to_string(),
    };
    logline!(
        "clauth: '{name}': the limit reset read {what}; next read in {}s",
        gap_ms / 1000
    );
}

/// What one fan-out worker and its drain share: the worker's request clock and
/// the exit/abandon handshake. `exited` and `abandoned` are written only under
/// the activity-store lock, by [`WorkerExit`] and [`abandon_worker`], so of a
/// worker ending just as its drain gives up on it, exactly one side acts.
struct WorkerTicket {
    key: LegKey,
    epoch_at_spawn: u64,
    clock: Arc<RequestClock>,
    exited: AtomicBool,
    abandoned: AtomicBool,
    /// Whether abandoning this worker clears its leg key's fetch mark. False
    /// only for a verdict-only probe retry: it rides its pair's `/usage` leg
    /// key but sets no mark of its own, so that mark belongs to the pair's
    /// worker and its abandon must leave it standing.
    owns_mark: bool,
    /// A left-running worker's completion signal: `HomeSandbox::drop` waits for
    /// it to drop with the last ticket handle before it clears the home override.
    #[cfg(test)]
    sandbox_join: std::sync::OnceLock<Sender<()>>,
}

impl WorkerTicket {
    fn new(key: LegKey, epoch_at_spawn: u64) -> Arc<Self> {
        Arc::new(Self::with_mark(key, epoch_at_spawn, true))
    }

    /// A verdict-only probe retry's ticket: it does not own its leg key's mark.
    fn verdict_only_retry(key: LegKey, epoch_at_spawn: u64) -> Arc<Self> {
        Arc::new(Self::with_mark(key, epoch_at_spawn, false))
    }

    fn with_mark(key: LegKey, epoch_at_spawn: u64, owns_mark: bool) -> Self {
        Self {
            key,
            epoch_at_spawn,
            clock: Arc::new(RequestClock::new()),
            exited: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
            owns_mark,
            #[cfg(test)]
            sandbox_join: std::sync::OnceLock::new(),
        }
    }
}

/// Moved into a fan-out worker and dropped as its last act, a panic included:
/// closes its ticket and drops the late hold-off count of a worker its drain
/// left running.
struct WorkerExit {
    ticket: Arc<WorkerTicket>,
    activity: ActivityStore,
}

impl WorkerExit {
    fn new(ticket: &Arc<WorkerTicket>, activity: &ActivityStore) -> Self {
        Self {
            ticket: Arc::clone(ticket),
            activity: Arc::clone(activity),
        }
    }

    /// Point this thread's request slots at the worker's clock.
    fn watch_request_slots(&self) {
        watch_request_slots(Arc::clone(&self.ticket.clock));
    }
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        let mut states = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ticket.exited.store(true, Ordering::Relaxed);
        if self.ticket.abandoned.load(Ordering::Relaxed) {
            let key = &self.ticket.key;
            if let Some(state) = states.get_mut(key.name.as_str()) {
                let abandoned = state.late_count_mut(key.leg);
                *abandoned = abandoned.saturating_sub(1);
                if state.is_idle() {
                    states.remove(key.name.as_str());
                }
            }
        }
    }
}

/// One spawned fan-out worker: its ticket, and the handle its reap joins unless
/// the drain left it running.
struct FanoutWorker {
    ticket: Arc<WorkerTicket>,
    handle: std::thread::JoinHandle<()>,
}

/// Leave a worker past its deadline running, unless it has already exited: in
/// the hold its exit takes, raise its leg's late count, so no second worker
/// starts there until every abandoned worker on the leg exits, and drop the
/// leg's fetch mark for a ticket that owns it. Returns whether it was left
/// running.
fn abandon_worker(activity: &ActivityStore, ticket: &WorkerTicket) -> bool {
    {
        let mut states = activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ticket.exited.load(Ordering::Relaxed) {
            return false;
        }
        ticket.abandoned.store(true, Ordering::Relaxed);
        let state = states.entry(ticket.key.name.to_string()).or_default();
        if ticket.owns_mark {
            *state.fetch_mut(ticket.key.leg) = None;
        }
        let late = state.late_count_mut(ticket.key.leg);
        *late = late.saturating_add(1);
    }
    // Outside the hold: the registration asserts a live home sandbox, and a
    // panic under the activity lock would poison the store for the process.
    #[cfg(test)]
    let _ = ticket
        .sandbox_join
        .set(crate::testutil::register_background_task());
    true
}

/// Whether a set pose still waits: for a posed fetch to reach its hang, or for
/// a request to queue when it names no account.
#[cfg(test)]
fn hung_fetch_pose_pending() -> bool {
    HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|pose| pose.last_reached.is_none())
}

/// The instant `worker`'s fetch deadline counts from: `started` with no pose
/// set, and for a posed worker the later of that and the last posed hang.
/// `None` before that hang, and for any worker beside a pose: only the bound
/// applies there.
#[cfg(test)]
fn posed_start(
    pose: Option<&HungFetchPose>,
    worker: &FanoutWorker,
    started: Instant,
) -> Option<Instant> {
    let Some(pose) = pose else {
        return Some(started);
    };
    let posed = pose
        .names
        .iter()
        .any(|name| *name == worker.ticket.key.name.as_str());
    pose.last_reached
        .filter(|_| posed)
        .map(|reached| started.max(reached))
}

/// When a worker is due: its fetch deadline past its request clock. A posed
/// hang moves only the start, so a posed test runs the sum production runs.
fn worker_due_at(worker: &FanoutWorker, deadline: Duration) -> Instant {
    // Locked before the clock is read, so a pose a worker's queued request ended
    // is never paired with a clock read before that request was booked.
    #[cfg(test)]
    let pose = HUNG_FETCH_POSE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let started = worker.ticket.clock.started();
    #[cfg(test)]
    let Some(started) = posed_start(pose.as_ref(), worker, started) else {
        return started + HUNG_FETCH_HANG_BOUND;
    };
    started + deadline
}

/// Stream fan-out outcomes in the order their fetches COMPLETE (each worker
/// sends its index and outcome on `rx` when its fetch returns), so a slow entry
/// never stalls a faster one's spinner-clear and countdown behind it in the `due`
/// list (the join-order stall). Every fan-out leg drains through here; they
/// differ only in what one landing does.
///
/// Each worker is waited on until [`tick_fetch_deadline`] past the instant it
/// leaves its host's request queue ([`RequestClock`]), so a worker still queued
/// behind the request spacing is never late. Once every worker still out is
/// past its deadline, what is already queued is landed first, then each is left
/// running ([`abandon_worker`]) and the stream ends; an outcome a left-running
/// worker sends later is dropped. A worker that sent but has not yet run its
/// exit when the stream gives up on it is still left running and its outcome
/// dropped: only the instant between its send and its exit is exposed, and an
/// account with a status row reads Failed for that tick. The stream ends early
/// only when `rx` disconnects, which needs every worker gone. A worker that
/// exits without sending (a panic) frees no wait: its slot stays pending until
/// every pending deadline has passed, and the reap finds it.
///
/// One race arm is untested, accepted rather than pinned: the read after the
/// abandon loop catches a worker that EXITED between the first `try_recv` and
/// `abandon_worker`, after sending its outcome. No seam reaches that window
/// deterministically (a worker exit inside a few-microsecond span). If the arm
/// went away, that worker would be neither abandoned nor drained: its outcome
/// drops unread, the reap's `join` is `Ok` so no strand runs, its `Fetching`
/// mark stays up, and the previous tick's status stands for one cadence — a
/// stale status and a stuck spinner until the next fetch.
fn drain_completions<'a, T>(
    rx: &'a Receiver<(usize, T)>,
    workers: &'a [FanoutWorker],
    activity: &'a ActivityStore,
) -> impl Iterator<Item = T> + 'a {
    let mut pending = vec![true; workers.len()];
    std::iter::from_fn(move || {
        loop {
            if !pending.contains(&true) {
                return None;
            }
            let now = std::time::Instant::now();
            let deadline = tick_fetch_deadline();
            // Read before the due times, so a hang reached in between costs one
            // more short wait and never a sleep to the bound.
            #[cfg(test)]
            let pose_pending = hung_fetch_pose_pending();
            let next_due = workers
                .iter()
                .zip(&pending)
                .filter(|(_, pending)| **pending)
                .map(|(worker, _)| worker_due_at(worker, deadline))
                .filter(|due| *due > now)
                .min();
            let (index, outcome) = match next_due {
                Some(due) => {
                    let wait = due - now;
                    #[cfg(test)]
                    let wait = if pose_pending {
                        wait.min(Duration::from_millis(10))
                    } else {
                        wait
                    };
                    match rx.recv_timeout(wait) {
                        Ok(sent) => sent,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                    }
                }
                None => match rx.try_recv() {
                    Ok(sent) => sent,
                    Err(_) => {
                        for (worker, pending) in workers.iter().zip(pending.iter_mut()) {
                            if *pending && abandon_worker(activity, &worker.ticket) {
                                *pending = false;
                            }
                        }
                        // A worker that exited after the read above, before it
                        // could be left running, sent its outcome first, unless
                        // it panicked.
                        match rx.try_recv() {
                            Ok(sent) => sent,
                            Err(_) => return None,
                        }
                    }
                },
            };
            if let Some(slot) = pending.get_mut(index)
                && *slot
            {
                *slot = false;
                return Some(outcome);
            }
        }
    })
}

/// Apply the `workers`' OAuth outcomes in the order their fetches COMPLETE,
/// each worker waited on only to its deadline ([`drain_completions`]).
/// Per outcome: clear the spinner, propagate a rotated token pair into the live
/// snapshot, read `is_active` at apply time, write the outcome, republish the
/// countdown. The spinner clear and the rotated-pair sync run even once the
/// tick lost the lease: they follow what a minted pair's landing already
/// wrote, never a reading.
fn drain_oauth_completions(
    state: &SchedulerState,
    rx: &Receiver<(usize, FetchOutcome)>,
    workers: &[FanoutWorker],
    interval_ms: u64,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    // Each landing below takes its own short state-flock hold, but once one
    // landing or kick hold of the tick has timed out the batch's later
    // landings skip the flock without waiting and take the timeout path.
    for outcome in drain_completions(rx, workers, &state.activity) {
        clear_fetch_activity(&state.activity, &FetchLeg::OAuth.key(outcome.name.clone()));
        // Re-anchor (A→B): the ride-along forgot the disk caches and seeded the
        // new plan in its hold; forget the old account's memory here (bump epoch,
        // clear, re-seed from the just-written seed) before section 1/2. Applied
        // only while this process's snapshot half still holds the SPAWN identity
        // (the compare-and-set 3b uses): the anchor write moved the reload
        // fingerprint, so a reload compare that ran before this drain refreshed
        // the half to the new identity — forgetting again would bump the epoch a
        // second time and discard a valid landing of the rebuilt entry (F14).
        if outcome.reanchored {
            // The spool file carries no identity of its own, and a reading
            // spooled before this drain was taken under the login the
            // re-anchor moved away from: the tick's spool drain, running
            // after these completions, would land it under the new login.
            // Dropping it here covers readings that raced in after the
            // ride-along's own `forget_disk` — one the new login spooled in
            // the same tick goes too; polling covers it.
            super::observed::drop_spool(&outcome.name);
            let still_spawn = state
                .snapshot
                .lock()
                .map(|s| {
                    s.get(outcome.name.as_str())
                        .is_none_or(|e| e.oauth == outcome.oauth_identity)
                })
                .unwrap_or(true);
            if still_spawn {
                crate::usage::forget_memory(
                    &state.memory_stores(),
                    &outcome.name,
                    crate::usage::Half::OAuth,
                );
            }
        }
        // Rotated-pair sync BEFORE section 1, only while the token-list entry
        // still holds the token the fetch sent — a rebuild that put a new
        // credential in the entry between spawn and drain is left alone.
        if let Some((new_access, new_refresh)) = &outcome.rotated
            && let Ok(mut t) = state.tokens.lock()
            && let Some(entry) = t.iter_mut().find(|e| e.name == outcome.name)
            && entry.access_token == outcome.sent_access_token
        {
            entry.access_token = new_access.clone();
            entry.refresh_token = new_refresh.clone();
            // An UNANCHORED entry's identity is its stored-token digest, so the
            // sync must refresh it: that fetch's own landing was discarded (the
            // digest it spawned with compared as changed), and the next fetch
            // sends the synced token, which must land. An anchored entry's
            // identity is the anchor, which a rotation does not move — refreshing
            // it would be dead code.
            if entry.oauth_identity.anchor.is_none() {
                entry.oauth_identity =
                    crate::usage::OAuthIdentity::for_values(None, Some(new_access));
            }
        }
        if outcome.login_gone
            && let Ok(mut t) = state.tokens.lock()
        {
            // Retain removes the entry only while it still holds the token the
            // fetch sent — a re-login that rebuilt the entry between spawn and
            // drain keeps its own entry (F9).
            t.retain(|e| !(e.name == outcome.name && e.access_token == outcome.sent_access_token));
        }
        // The active profile's 429 ladder caps low (see `next_slot_deferral`);
        // read the flag at apply time so a switch mid-flight lands the right cadence.
        // `auto_start` rides the same lock: the weekly-reset mark below only
        // matters for profiles run_fetch would kick. So does the member a
        // credit refusal's reset clear judges.
        let (is_active, auto_start, member) = state
            .config
            .lock()
            .map(|c| {
                let profile = c
                    .profiles
                    .iter()
                    .find(|p| p.name.as_str() == outcome.name.as_str());
                (
                    c.is_active(&outcome.name),
                    profile.is_some_and(|p| p.has_effective_auto_start()),
                    crate::fallback::reset_member_of(&c, &outcome.name),
                )
            })
            .unwrap_or((false, false, None));
        let name = outcome.name.clone();
        if let Some(stamped) = apply_outcome_flagged(
            outcome,
            &state.store,
            &state.status,
            &state.last_fetched,
            &state.poll_streaks,
            interval_ms,
            is_active,
            auto_start,
            &state.weekly_reset_kicks,
            &state.claude_resets_memo,
            timed_out,
            lease,
            member.as_ref(),
        ) {
            publish_one_countdown(
                &state.next_refresh_per_profile,
                &FetchLeg::OAuth.key(name),
                stamped,
                interval_ms,
            );
        }
    }
}

/// Write a dated proxy reading's copy for `name` and answer the status the
/// walk reads for it. Both dates are clamped to now: a stamp in the future
/// proves the clock moved, not that the read is newer. The copy's mtime is the
/// reading's stalest figure, the one age every surface shows
/// ([`crate::profile_json::cache_age_secs`], the status feed's `stale`/`age`);
/// its chain windows' own date rides inside the copy, where every freshness
/// decision about the chain reads it (this status, the seed, the start walk,
/// the daemon's bell and window push), so a stale display figure never holds
/// one back. Without a chain window the status reads the stalest figure, the
/// date the copy's mtime carries. Both come off the reading in hand, never
/// the file: a write that fails still judges the reading this leg read. The
/// write instant rides inside the copy too: the mtime no longer carries it,
/// and the seed restarts the leg's poll clock from it. The copy lands already
/// dated, in the one write, so a write that fails leaves the old copy as it
/// was.
fn write_dated_copy(
    name: &ProfileName,
    stats: &ThirdPartyStats,
    dates: crate::proxy_account::ReadDates,
    interval_ms: u64,
) -> FetchStatus {
    let now = std::time::SystemTime::now();
    let chain = dates.chain.map(|chain| epoch_ms_of(chain.min(now)));
    let stalest = dates.stalest.min(now);
    crate::profile_cache::write_third_party_copy(name, stats, chain, epoch_ms_of(now), stalest);
    let clock = chain.unwrap_or_else(|| epoch_ms_of(stalest));
    status_at(clock, epoch_ms_of(now), interval_ms)
}

/// `at` as epoch milliseconds, `0` before the epoch.
fn epoch_ms_of(at: std::time::SystemTime) -> u64 {
    at.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Fetch a pre-partitioned set of due third-party entries and apply outcomes to
/// the third-party stores. Partitioning + countdown publishing happen in `tick`
/// so both legs share one publish window; this leg only fetches.
#[cfg(test)]
fn fetch_third_party_due(state: &SchedulerState, due: Vec<ThirdPartyEntry>) {
    fetch_third_party_due_flagged(state, due, None, None)
}

/// One third-party fetch's result plus the spawn-time identity its landing gates
/// on, sent on the leg's completion channel.
struct ThirdPartyOutcome {
    name: ProfileName,
    fingerprint: u64,
    /// [`ThirdPartyEntry::fetch_key_fingerprint`]: `Some` only when the fetch
    /// sent the api key, so only then does its outcome speak for the key.
    key_fingerprint: Option<u64>,
    identity: Option<u64>,
    epoch_at_spawn: u64,
    is_generic: bool,
    result: Result<crate::providers::ThirdPartyStats, crate::providers::ThirdPartyError>,
    /// A proxy reading's dates ([`crate::proxy_account::ReadDate`]), `None`
    /// for any other reading.
    dates: Option<crate::proxy_account::ReadDates>,
}

/// [`fetch_third_party_due`] with the tick's `timed_out` flag: once any landing
/// or kick hold of the tick has timed out, the later landing holds skip the
/// flock without waiting. Once the tick's `lease` ticket is spent, a landing
/// writes nothing and only clears its spinner.
fn fetch_third_party_due_flagged(
    state: &SchedulerState,
    due: Vec<ThirdPartyEntry>,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let interval_ms = state.refresh_interval.load(Ordering::Relaxed);
    for entry in &due {
        mark_fetch_activity(
            &state.activity,
            &FetchLeg::ThirdParty.key(entry.name.clone()),
            ProfileActivity::Queued,
        );
    }

    let (tx, rx) = std::sync::mpsc::channel::<(usize, ThirdPartyOutcome)>();
    let fetcher = state.fetcher;
    let mut workers = Vec::with_capacity(due.len());
    let mut fingerprints = Vec::with_capacity(due.len());
    for entry in due {
        let index = workers.len();
        let name = entry.name.clone();
        // Captured before the entry moves into the worker: suppression is
        // recorded against the credential that failed, never the bare name.
        let fingerprint = entry.credential_fingerprint();
        let key_fingerprint = entry.fetch_key_fingerprint();
        // The spawn identity and epoch: the landing's section 1/2 gates.
        // The epoch rides the entry, captured at the tick's partition.
        let identity = entry.identity;
        let epoch_at_spawn = entry.epoch_at_spawn;
        // Captured for the same reason: only a Generic target's no-data
        // rescan defers to the degraded floor, and `entry` moves next.
        let is_generic = matches!(
            &entry.target,
            crate::providers::ThirdPartyTarget::Generic { .. }
        );
        // Reuse the endpoint that last worked so steady state is one request.
        let hint = state.third_party_usage_store.lock().ok().and_then(|s| {
            s.get(entry.name.as_str())
                .and_then(|st| st.endpoint.clone())
        });
        // Pace against this provider's host only: accounts on the same endpoint
        // serialize, distinct hosts (and the Anthropic OAuth leg) run in parallel.
        let host = entry.target.throttle_key();
        let ticket = WorkerTicket::new(FetchLeg::ThirdParty.key(name.clone()), epoch_at_spawn);
        let exit = WorkerExit::new(&ticket, &state.activity);
        let tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("clauth-usage-fetch".to_string())
            .spawn(move || {
                let exit = exit;
                exit.watch_request_slots();
                await_request_slot(&host);
                mark_fetch_activity(&exit.activity, &exit.ticket.key, ProfileActivity::Fetching);
                let read_date = crate::proxy_account::ReadDate::capture_here();
                let result = fetcher(&entry.target, &entry.api_key, hint.as_deref());
                let dates = read_date.take();
                // A drain that stopped waiting on this worker drops this send;
                // harmless. A panicking worker never reaches here.
                let _ = tx.send((
                    index,
                    ThirdPartyOutcome {
                        name,
                        fingerprint,
                        key_fingerprint,
                        identity,
                        epoch_at_spawn,
                        is_generic,
                        result,
                        dates,
                    },
                ));
                drop(exit);
            });
        match spawned {
            Ok(handle) => {
                workers.push(FanoutWorker { ticket, handle });
                fingerprints.push(fingerprint);
            }
            Err(e) => {
                let name = &ticket.key.name;
                strand_third_party(state, name, epoch_at_spawn, fingerprint, lease);
                logline!("clauth: '{name}': the usage fetch could not start: {e}");
            }
        }
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    for outcome in drain_completions(&rx, &workers, &state.activity) {
        let ThirdPartyOutcome {
            name,
            fingerprint,
            key_fingerprint,
            identity,
            epoch_at_spawn,
            is_generic,
            result,
            dates,
        } = outcome;
        match result {
            Ok(stats) => {
                clear_fetch_activity(&state.activity, &FetchLeg::ThirdParty.key(name.clone()));
                // Section 1: under the flock, the disk writes gate on the spawn
                // identity still matching the stored one.
                let mut status = FetchStatus::Fresh;
                let Some(matched) = third_party_section1(&name, identity, timed_out, lease, || {
                    // A live body retires the dead-credential record: the surfaces
                    // that read it have no other way to learn the session came back.
                    // It retires the dead-key record only when the fetch sent the
                    // key; a console-only body says nothing about it.
                    if key_fingerprint.is_some() {
                        crate::profile_cache::clear_auth_expired(&name);
                    } else {
                        crate::profile_cache::clear_usage_verdict(&name);
                    }
                    // A proxy reading is as old as its stalest figure, whenever
                    // clauth fetched it: the copy is dated by that, so every age
                    // read off the cache says so, while the walk's freshness
                    // keys on its chain windows.
                    match dates {
                        Some(dates) => {
                            status = write_dated_copy(&name, &stats, dates, interval_ms);
                        }
                        None => write_profile_cache_for(
                            Harness::Claude,
                            &name,
                            THIRD_PARTY_CACHE_FILE,
                            &stats,
                        ),
                    }
                    // The balance series rides the same write point as the stats
                    // cache — one landing fetch, one set of readings — and the
                    // fallback legs write none (a cached copy is not a reading).
                    crate::profile::append_wallet_readings(&name, &stats);
                }) else {
                    continue;
                };
                // Section 2: memory writes, gated on the epoch not having moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::ThirdParty,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if matched {
                    if let Ok(mut store) = state.third_party_usage_store.lock() {
                        store.insert(name.to_string(), stats);
                    }
                    if let Ok(mut st) = state.third_party_status.lock() {
                        st.insert(name.to_string(), status);
                    }
                    update_third_party_broken(
                        &state.third_party_broken,
                        &name,
                        if key_fingerprint.is_some() {
                            KeyVerdictUpdate::NotDeadKey
                        } else {
                            KeyVerdictUpdate::Unchanged
                        },
                        fingerprint,
                    );
                }
                // A landed body ends any 429 run, whatever its date.
                update_third_party_streak(&state.third_party_streaks, &name, FetchStatus::Fresh);
                stamp_last_fetched(
                    &state.last_fetched,
                    &state.next_refresh_per_profile,
                    &name,
                    interval_ms,
                    ThirdPartyDeferral::Standard,
                );
            }
            Err(err) => {
                clear_fetch_activity(&state.activity, &FetchLeg::ThirdParty.key(name.clone()));
                // Cache cold-fills an absent entry only — never overwrites live
                // store data with disk state (same rule as the OAuth path).
                let cached = load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE);
                // A 429 carries the server's `retry-after` and defers the next
                // slot (same server-directed deferral as the OAuth 429 path);
                // any other error falls back to cache, and a GENERIC no-data
                // rescan additionally defers to the degraded floor below.
                let (status, retry_after, key_update) = match &err {
                    crate::providers::ThirdPartyError::RateLimited { retry_after } => (
                        FetchStatus::RateLimited,
                        *retry_after,
                        KeyVerdictUpdate::Unchanged,
                    ),
                    // Ahead of the cache arm on purpose: a cached copy still
                    // renders (the cold-fill below is unchanged), but the STATUS
                    // has to name the dead credential — `Cached` would read as a
                    // transient blip on a state only a re-login clears. A dead
                    // api KEY is a dead ACCOUNT (its sessions spend that key), so
                    // a refusal of a fetch that sent the key also marks the
                    // member broken for the chain walks; a refusal of a
                    // console-only fetch and a lapsed Alibaba console session
                    // (`ConsoleExpired`) are usage-only and keep today's
                    // suppression, the key's mark untouched.
                    crate::providers::ThirdPartyError::AuthExpired => (
                        FetchStatus::AuthExpired,
                        None,
                        if key_fingerprint.is_some() {
                            KeyVerdictUpdate::DeadKey
                        } else {
                            KeyVerdictUpdate::Unchanged
                        },
                    ),
                    crate::providers::ThirdPartyError::ConsoleExpired => {
                        (FetchStatus::AuthExpired, None, KeyVerdictUpdate::Unchanged)
                    }
                    _ if cached.is_some() => {
                        (FetchStatus::Cached, None, KeyVerdictUpdate::Unchanged)
                    }
                    _ => (FetchStatus::Failed, None, KeyVerdictUpdate::Unchanged),
                };
                // Section 1: the verdict writes gate on the spawn identity. A
                // dead usage credential writes its record; a refusal of a fetch
                // that sent the api key also writes the dead-key record. Every
                // other outcome leaves both alone — only a live body (the `Ok`
                // arm above) clears them.
                let Some(matched) = third_party_section1(&name, identity, timed_out, lease, || {
                    if matches!(status, FetchStatus::AuthExpired) {
                        crate::profile_cache::write_auth_expired(&name, fingerprint);
                    }
                    if matches!(err, crate::providers::ThirdPartyError::AuthExpired)
                        && let Some(key) = key_fingerprint
                    {
                        crate::profile_cache::write_dead_key(&name, key);
                    }
                }) else {
                    continue;
                };
                // Section 2: memory writes, gated on the epoch not having moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::ThirdParty,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if matched {
                    if let Some(c) = cached
                        && let Ok(mut store) = state.third_party_usage_store.lock()
                    {
                        store.entry(name.to_string()).or_insert(c);
                    }
                    if let Ok(mut st) = state.third_party_status.lock() {
                        st.insert(name.to_string(), status);
                    }
                    update_third_party_broken(
                        &state.third_party_broken,
                        &name,
                        key_update,
                        fingerprint,
                    );
                    // One outcome suppresses for the rest of the session — no timer
                    // retry, only a manual refresh re-admits one for a single try: a
                    // profile whose usage credential is dead. The cadence can't fix
                    // that. 429 keeps the server-directed deferral; a generic
                    // no-data result (cached or not) defers to the degraded floor.
                    if matches!(status, FetchStatus::AuthExpired)
                        && let Ok(mut sup) = state.suppressed_auth_expired.lock()
                    {
                        sup.insert(name.to_string(), fingerprint);
                    }
                }
                // Only a provider 429 feeds the consecutive-429 streak; a live
                // body (the Fresh arm above) clears it, and AuthExpired / a
                // transient Cached/Failed leave it — see `update_third_party_streak`.
                update_third_party_streak(&state.third_party_streaks, &name, status);
                let deferral = if matches!(status, FetchStatus::RateLimited) {
                    ThirdPartyDeferral::RateLimited {
                        retry_after,
                        is_generic,
                    }
                } else if is_generic && !matches!(status, FetchStatus::AuthExpired) {
                    ThirdPartyDeferral::GenericNoData
                } else {
                    ThirdPartyDeferral::Standard
                };
                stamp_last_fetched(
                    &state.last_fetched,
                    &state.next_refresh_per_profile,
                    &name,
                    interval_ms,
                    deferral,
                );
            }
        }
    }

    // Reap the workers. A left-running or panicked worker sent nothing, so its
    // `Fetching` mark would freeze the spinner and a Fresh status would sit over
    // an aging cache (the OAuth reap's reason); this is the only site left to
    // clear either. Dropping a left-running worker's handle detaches it.
    for (worker, fingerprint) in workers.into_iter().zip(fingerprints) {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            strand_third_party(
                state,
                name,
                worker.ticket.epoch_at_spawn,
                fingerprint,
                lease,
            );
            withdraw_countdown(&state.next_refresh_per_profile, &worker.ticket.key);
            if lease_is_current(lease) {
                log_left_running(name);
            }
        } else if worker.handle.join().is_err() {
            strand_third_party(
                state,
                name,
                worker.ticket.epoch_at_spawn,
                fingerprint,
                lease,
            );
        }
    }
}

/// A third-party worker that produced no outcome this tick: free its fetch mark
/// and, while the account still reads the epoch the worker was spawned under
/// and the tick still holds its lease ticket, record Failed and leave the key's
/// dead mark as it stands.
fn strand_third_party(
    state: &SchedulerState,
    name: &ProfileName,
    epoch_at_spawn: u64,
    fingerprint: u64,
    lease: Option<LeaseTicket<'_>>,
) {
    clear_fetch_activity(&state.activity, &FetchLeg::ThirdParty.key(name.clone()));
    if !lease_is_current(lease) {
        return;
    }
    let Some(_epoch) =
        crate::usage::epoch_guard_if_current(name, crate::usage::Half::ThirdParty, epoch_at_spawn)
    else {
        return;
    };
    if let Ok(mut st) = state.third_party_status.lock() {
        st.insert(name.to_string(), FetchStatus::Failed);
    }
    update_third_party_broken(
        &state.third_party_broken,
        name,
        KeyVerdictUpdate::Unchanged,
        fingerprint,
    );
}

/// Section 1 for a third-party landing: one state-flock hold, compare the spawn
/// identity against the stored one (unreadable reads as a mismatch — write
/// nothing), and run `write` only on a match. Returns `Some(true)` on a match,
/// `Some(false)` on a mismatch or a flock timeout, and `None` once the tick's
/// `lease` ticket is spent (read inside the hold, and again on a timeout): the
/// caller then lands nothing at all. The hold consults the tick's `timed_out`
/// flag: once any landing or kick hold of the tick has timed out, the later
/// holds skip without waiting.
fn third_party_section1(
    name: &ProfileName,
    identity: Option<u64>,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
    write: impl FnOnce(),
) -> Option<bool> {
    let held = crate::lock::with_state_lock_flag(timed_out, |_held| {
        if !lease_is_current(lease) {
            return Ok(None);
        }
        let (disk, unreadable) = crate::usage::read_third_party_for_compare(name);
        let ok = !unreadable && disk == identity;
        if ok {
            write();
        }
        Ok::<Option<bool>, anyhow::Error>(Some(ok))
    });
    match held {
        Ok(verdict) => verdict,
        // A timed-out hold wrote nothing; the lease term only decides whether a
        // spent tick lands the timeout's cadence at all, and it lands nothing.
        Err(_) => lease_is_current(lease).then_some(false),
    }
}

/// One provider outcome's cadence policy. The enum excludes impossible mixes
/// such as a server hint plus the generic no-data floor.
#[derive(Clone, Copy)]
enum ThirdPartyDeferral {
    Standard,
    GenericNoData,
    RateLimited {
        retry_after: Option<Duration>,
        is_generic: bool,
    },
}

/// Stamp a profile's provider-fetch slot. The policy computes every added delay
/// in one place before the shared stores receive the typed provider key.
fn stamp_last_fetched(
    last_fetched: &LastFetchedAt,
    next_refresh: &NextRefreshPerProfile,
    name: &ProfileName,
    interval_ms: u64,
    policy: ThirdPartyDeferral,
) {
    let key = FetchLeg::ThirdParty.key(name.clone());
    let (defer, extra_deferral_ms) = match policy {
        ThirdPartyDeferral::Standard => (IntervalMs::default(), 0),
        ThirdPartyDeferral::GenericNoData => (
            IntervalMs::default(),
            degraded_extra(interval_ms, DEGRADED_GAP_CEILING_MS),
        ),
        ThirdPartyDeferral::RateLimited {
            retry_after,
            is_generic,
        } => {
            let defer = if is_generic {
                generic_slot_deferral(retry_after, interval_ms)
            } else {
                next_slot_deferral(true, retry_after, 1, interval_ms, false)
            };
            (defer, 0)
        }
    };
    let stamped = EpochMs::from_millis(now_ms())
        .saturating_add(defer)
        .saturating_add(IntervalMs::from_millis(extra_deferral_ms));
    if let Ok(mut lf) = last_fetched.lock() {
        lf.insert(
            key.clone(),
            FetchStamp {
                due: stamped,
                ladder_ms: defer.as_millis(),
            },
        );
    }
    publish_one_countdown(next_refresh, &key, stamped, interval_ms);
}

/// Partition a leg's snapshot into due entries + per-profile countdowns, with
/// forced (cadence-bypassing) names merged in. Empty snapshot → no work, no
/// lock traffic. Shared by both legs so they publish in one window.
fn partition_and_merge<T: NamedEntry + Clone>(
    snapshot: &[T],
    forced: &HashSet<String>,
    state: &SchedulerState,
    now: u64,
    interval_ms: u64,
) -> (Vec<T>, HashMap<LegKey, u64>) {
    if snapshot.is_empty() {
        return (Vec::new(), HashMap::new());
    }
    let (mut due, mut next) = partition_due(
        snapshot,
        now,
        &state.last_fetched,
        &state.activity,
        interval_ms,
        &streak_snapshot(&state.poll_streaks),
    );
    merge_forced(snapshot, forced, &mut due, &mut next, &state.activity, now);
    // A leg its late worker holds has no fetch coming, so a past deadline
    // published for it would draw `Queued` over its Failed row
    // ([`display_activity`]). The stand-down mirror keeps its countdowns: it
    // fetches nothing itself, and its partition does not come through here.
    if let Ok(activity) = state.activity.lock() {
        next.retain(|key, _| {
            !activity
                .get(key.name.as_str())
                .is_some_and(|held| held.late(key.leg))
        });
    }
    (due, next)
}

/// Full-replace publish of both legs' countdowns in one lock window. `clear`
/// before `extend` drops any deleted profile's stale key and avoids the
/// mid-tick window where one leg's countdowns are momentarily missing. The two
/// maps key on different legs, so a hybrid profile's countdowns never collide.
fn publish_countdowns(
    nrpp: &NextRefreshPerProfile,
    oauth: HashMap<LegKey, u64>,
    third_party: HashMap<LegKey, u64>,
) {
    if let Ok(mut map) = nrpp.lock() {
        map.clear();
        map.extend(oauth);
        map.extend(third_party);
    }
}

/// Leg keys for every profile whose selected leg ([`FetchLeg::for_profile`])
/// is on no work list this tick. The standing member is a keyless provider or
/// endpoint account, whose cached figures still display and whose countdown
/// nothing publishes while the key is gone — but the set is per-tick, so it
/// also holds the transient members: an OAuth entry the identity filter
/// dropped, a probe whose switch just turned off. Their countdowns republish
/// once the tick re-admits the name. The deliberately-blanked publish
/// includes these so a renderer never dates the absent deadline as a
/// left-running worker's overdue refresh. A late-held leg keeps its snapshot
/// entry (its worker still runs), so it is never treated as off the list
/// here.
fn unpolled_selected_blanked(
    selected: &[(ProfileName, FetchLeg)],
    oauth_work: &HashSet<ProfileName>,
    third_party_work: &HashSet<ProfileName>,
) -> HashSet<LegKey> {
    selected
        .iter()
        .filter(|(name, leg)| match leg {
            FetchLeg::OAuth => !oauth_work.contains(name),
            FetchLeg::ThirdParty => !third_party_work.contains(name),
            // No display profile maps to these legs.
            FetchLeg::Codex | FetchLeg::ClaudeResets | FetchLeg::CodexResets => false,
        })
        .map(|(name, leg)| leg.key(name.clone()))
        .collect()
}

/// Full-replace publish of the deliberately-blanked legs, beside the countdown
/// publish: every flag cleared, then the blanked set re-raised, so a row whose
/// countdown comes back (a spent window reset, a lifted suppression) loses its
/// blank in the same tick its deadline republishes. The same pass drops an
/// entry the clear just idled (a removed account's): the fetching tick has no
/// general idle sweep, and the entry would otherwise linger for the process's
/// life.
pub(crate) fn publish_blanked_countdowns(activity: &ActivityStore, blanked: &HashSet<LegKey>) {
    if let Ok(mut states) = activity.lock() {
        for state in states.values_mut() {
            state.oauth_blanked = false;
            state.third_party_blanked = false;
        }
        for key in blanked {
            match key.leg {
                FetchLeg::OAuth => {
                    states
                        .entry(key.name.to_string())
                        .or_default()
                        .oauth_blanked = true
                }
                FetchLeg::ThirdParty => {
                    states
                        .entry(key.name.to_string())
                        .or_default()
                        .third_party_blanked = true
                }
                // Nothing blanks these legs; a key of theirs in the set is a
                // bug, and the flag would have no reader either way.
                FetchLeg::Codex | FetchLeg::ClaudeResets | FetchLeg::CodexResets => {}
            }
        }
        states.retain(|_, state| !state.is_idle());
    }
}

/// Whether the scheduler deliberately publishes no countdown for `key`'s leg
/// this tick (a spent account under `refresh_spent_accounts` off, a suppressed
/// dead credential, a selected leg on no work list), as opposed to a
/// left-running worker holding it. The renderer's no-deadline overdue arm
/// reads this: a deliberately blanked row keeps its blank slot instead of
/// claiming an overdue refresh.
pub(crate) fn countdown_blanked(
    activity: &HashMap<String, ProfileActivityState>,
    key: &LegKey,
) -> bool {
    activity
        .get(key.name.as_str())
        .is_some_and(|state| state.blanked(key.leg))
}

/// Republish one profile's countdown (`stamped + interval`, mirroring
/// [`partition_due`]) the instant its fetch lands, so the timer jumps straight
/// from the fetch spinner to the real interval instead of holding the pre-fetch
/// `0s` until the whole batch finishes. Per-key insert (not the full clear+replace
/// of [`publish_countdowns`]) so it can't drop the other leg's keys. NEXT_REFRESH
/// (1100) is acquired alone, after the caller's lower-ranked locks — rank-safe.
fn publish_one_countdown(
    nrpp: &NextRefreshPerProfile,
    key: &LegKey,
    stamped: EpochMs,
    interval_ms: u64,
) {
    if let Ok(mut map) = nrpp.lock() {
        map.insert(key.clone(), stamped.as_millis().saturating_add(interval_ms));
    }
}

/// Drop one leg's published countdown. A worker its drain left running keeps the
/// leg from fetching, so the deadline published when the tick began would read
/// past and `Queued` ([`display_activity`]) until the next tick republishes.
fn withdraw_countdown(nrpp: &NextRefreshPerProfile, key: &LegKey) {
    if let Ok(mut map) = nrpp.lock() {
        map.remove(key);
    }
}

/// The next-refresh countdown a display surface should show for `profile`: the
/// third-party leg's value when the profile's usage cache is third-party, else
/// the OAuth leg's. The two legs key [`NextRefreshPerProfile`] separately (a
/// hybrid profile appears once per leg), and each display surface must pick the
/// side its own cache selector reads — the three call sites share this so they
/// cannot drift.
pub(crate) fn selected_next_refresh(
    next_refresh: &HashMap<LegKey, u64>,
    profile: &crate::profile::Profile,
) -> Option<u64> {
    next_refresh
        .get(&FetchLeg::for_profile(profile).key(profile.name.clone()))
        .copied()
}

/// The activity a display surface shows for a profile's fetch slot: `selected`,
/// except an [`ProfileActivity::Idle`] one whose published deadline is at or
/// before now reads [`ProfileActivity::Queued`].
///
/// Countdowns publish once at a tick's start and the tick thread then blocks
/// for the whole fan-out, so a profile that falls due inside that window has a
/// past deadline and no mark raised for it. Deriving the cue from the deadline
/// keeps that row honest (a spinner, never a frozen `0s`) without a second
/// writer, and routing both the Overview timer slot and the Usage status row
/// through here keeps the two tabs from reading the same row differently.
///
/// `fetches_here` scopes the derivation to the instance that runs the fetches
/// itself. A stood-down instance mirrors another process's disk, and the
/// deadline it publishes there is its own cache-mtime estimate — nothing on it
/// is about to fetch, so its rows stay idle: a future deadline keeps its
/// countdown, a past one reads the overdue age, never `queued`.
pub(crate) fn display_activity(
    selected: ProfileActivity,
    next_refresh: Option<u64>,
    fetches_here: bool,
) -> ProfileActivity {
    match selected {
        ProfileActivity::Idle
            if fetches_here && next_refresh.is_some_and(|next| next <= now_ms()) =>
        {
            ProfileActivity::Queued
        }
        selected => selected,
    }
}

/// Every profile that could own a `usage_history.jsonl`, disabled and
/// third-party included. Deliberately WIDER than [`collect_tokens`]'s work-list
/// and than [`collect_oauth_seed_names`]: retention is a property of the file on
/// disk, not of whether the profile is currently pollable. A disabled profile —
/// or one converted to an api-key base-url after its OAuth days — still holds
/// per-account utilization history that has to age out. Config(400) is acquired
/// alone and released here.
fn history_profile_names(config: &crate::profile::ConfigHandle) -> Vec<ProfileName> {
    config
        .lock()
        .map(|c| c.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default()
}

/// Re-trim every per-profile series log (usage + wallet history) once the
/// cadence has elapsed; reports whether it ran. The retention window itself is
/// [`crate::profile::prune_usage_history`]'s 2 days — this only bounds how far
/// past it a file can drift.
///
/// A startup-only trim was enough while the TUI was the writer (a launch
/// re-pruned), but the appender is the fetch path now, and a daemon under
/// launchd/systemd is built never to restart: nothing would ever trim it, the
/// log would grow for the life of the process, and `burn_rate_for_profile`
/// re-parses the whole file from `scan_auto_switch` on EVERY tick.
///
/// Called only by the fetch-lease holder, which is also the only appender, so
/// this rewrite races no append of its own while the caller still holds the
/// lease; a release landing inside one profile's rewrite can lose that file a
/// sample the new holder appended in the same moment. The cadence check is an
/// atomic load, so the config lock and the name list are only reached on the
/// tick that actually prunes — not on the ~21 600 ticks between two of them.
///
/// `lease` is the tick's ticket: a tick stalled inside the per-profile
/// read+rename loop can outlive its watchdog release, so the ticket is
/// re-checked before each profile's prune and the profiles past a spent one are
/// left to the next holder.
fn prune_histories_if_due(
    last_prune: &AtomicU64,
    config: &crate::profile::ConfigHandle,
    now: u64,
    lease: Option<LeaseTicket<'_>>,
) -> bool {
    let last = last_prune.load(Ordering::Relaxed);
    if now.saturating_sub(last) < HISTORY_PRUNE_INTERVAL_MS {
        return false;
    }
    // Claim the window before doing the work, so a second caller entering
    // concurrently backs off instead of pruning the same files alongside us.
    if last_prune
        .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return false;
    }
    for name in history_profile_names(config) {
        if !lease_is_current(lease) {
            return true;
        }
        crate::profile::prune_usage_history(&name);
        crate::profile::prune_wallet_history(&name);
        #[cfg(test)]
        tick_seam_reached(TickSeam::AfterHistoryPrune);
    }
    true
}

/// Injected third-party fetch: production points it at the real endpoint, tests
/// point it at a canned outcome so the suppression INSERTION side is pinnable.
type ThirdPartyFetcher = fn(
    &crate::providers::ThirdPartyTarget,
    &str,
    Option<&str>,
) -> Result<ThirdPartyStats, crate::providers::ThirdPartyError>;

/// Background scheduler state. Every field is cheap to clone and shareable
/// across worker threads. None holds a live lock guard, so the struct carries
/// no lock rank. `tick` acquires individual mutexes in rank order.
pub(crate) struct SchedulerState {
    config: crate::profile::ConfigHandle,
    tokens: TokenList,
    store: UsageStore,
    status: StatusStore,
    refresh_interval: Arc<AtomicU64>,
    next_refresh_per_profile: NextRefreshPerProfile,
    activity: ActivityStore,
    last_fetched: LastFetchedAt,
    poll_streaks: PollStreaks,
    kick_blocks: KickBlocks,
    /// Pending weekly-reset re-test kicks (see [`weekly_reset_pending`]).
    weekly_reset_kicks: WeeklyResetKicks,
    /// The claude banked-reset side read's cadence memo (see
    /// [`ResetsMemo`]): last read per account, a refused read's retry,
    /// plus the due marks a 100% crossing or a fall before its reset sets. One
    /// per scheduler, so two schedulers sharing one process each run their own
    /// hour.
    claude_resets_memo: ClaudeResetsMemoLock,
    /// The codex banked-reset side read's cadence memo, its twin of
    /// [`Self::claude_resets_memo`]: last read per codex account and a refused
    /// read's retry. One per scheduler for the same reason.
    codex_resets_memo: CodexResetsMemoLock,
    /// Interleaved auto-start queue (`usage::auto_start_queue`): the anchor the 5h-window
    /// queue spaces against, plus per-profile election health.
    auto_start_queue: crate::usage::AutoStartQueueState,
    pending_switch: PendingSwitch,
    pending_switch_off: PendingSwitchOff,
    refetch_queue: RefetchQueue,
    third_party_tokens: ThirdPartyList,
    third_party_usage_store: ThirdPartyUsageStore,
    third_party_status: ThirdPartyStatusStore,
    third_party_streaks: ThirdPartyStreaks,
    third_party_broken: ThirdPartyBroken,
    skipped_unreadable: SkippedUnreadable,
    suppressed_auth_expired: SuppressedAuthExpiredStore,
    shutting_down: Arc<AtomicBool>,
    /// Single-fetcher lease (issue #27): `acquire()` reports whether THIS
    /// instance is the current usage fetcher. Won first-come, held while ticks
    /// keep completing; a non-holder hydrates from the shared disk cache each
    /// tick. `Arc`-shared with the TUI's bootstrap so its startup switch
    /// one-shot runs only for the fetcher, with the tick thread so the flock
    /// stays held, and with the lease watchdog, which releases it once the
    /// tick thread stops completing ticks.
    fetch_lease: Arc<crate::daemon::FetchLease>,
    /// Whether a display surface reads THIS process's third-party usage store
    /// (a TUI's Usage tab / chain render). A headless daemon has none, so its
    /// stand-down hydration seeds the work list, never the display superset — a
    /// display-only name's cache buys nothing where nothing displays it.
    #[cfg_attr(not(unix), allow(dead_code))]
    // its only reader runs on a unix-gated stand-down seam
    display_reader: bool,
    /// When the usage-history logs were last trimmed to their retention window,
    /// as epoch ms. Seeded at the startup pass in [`spawn_refresher`]; the tick
    /// re-runs the trim once [`HISTORY_PRUNE_INTERVAL_MS`] has elapsed.
    last_history_prune: AtomicU64,
    /// CLA-ROLL pacing for the rolling-sidecar freshness scan.
    claude_rolling:
        crate::lockorder::RankedMutex<ClaudeRollingPacing, crate::lockorder::rank::RollingPacing>,
    fetcher: ThirdPartyFetcher,
    /// The per-process identity snapshot, shared with the TUI/daemon reload
    /// compare so the drain can run `forget_memory` (the re-anchor's memory arm)
    /// against the same maps. Leaf-ranked, never held across a store lock.
    snapshot: Arc<RankedMutex<crate::usage::SnapshotMap, rank::Snapshot>>,
}

impl SchedulerState {
    /// Bundle the reading stores `forget_memory` clears, cloning every `Arc` —
    /// the same view the TUI and daemon reload compare build, so the drain's
    /// re-anchor forget clears the one shared set of maps.
    fn memory_stores(&self) -> crate::usage::MemoryStores {
        crate::usage::MemoryStores {
            usage: Arc::clone(&self.store),
            usage_status: Arc::clone(&self.status),
            last_fetched: Arc::clone(&self.last_fetched),
            next_refresh: Arc::clone(&self.next_refresh_per_profile),
            poll_streaks: Arc::clone(&self.poll_streaks),
            kick_blocks: Arc::clone(&self.kick_blocks),
            weekly_reset_kicks: Arc::clone(&self.weekly_reset_kicks),
            claude_resets_memo: Arc::clone(&self.claude_resets_memo),
            codex_resets_memo: Arc::clone(&self.codex_resets_memo),
            auto_start_queue: Arc::clone(&self.auto_start_queue),
            third_party_usage: Arc::clone(&self.third_party_usage_store),
            third_party_status: Arc::clone(&self.third_party_status),
            third_party_streaks: Arc::clone(&self.third_party_streaks),
            third_party_broken: Arc::clone(&self.third_party_broken),
            suppressed: Arc::clone(&self.suppressed_auth_expired),
            interval_ms: Arc::clone(&self.refresh_interval),
            snapshot: Arc::clone(&self.snapshot),
        }
    }
}

#[cfg(test)]
impl SchedulerState {
    /// Test-only: a tick state sharing a real process's reading stores, token
    /// list, config and identity snapshot, so a test can drive `tick` after a
    /// real reload or the compare (P1) and assert on the SAME maps. The
    /// scheduler-owned fields start fresh.
    pub(crate) fn over_shared(
        config: crate::profile::ConfigHandle,
        tokens: TokenList,
        store: UsageStore,
        status: StatusStore,
        last_fetched: LastFetchedAt,
        poll_streaks: PollStreaks,
        snapshot: Arc<RankedMutex<crate::usage::SnapshotMap, rank::Snapshot>>,
    ) -> Self {
        Self {
            config,
            tokens,
            store,
            status,
            refresh_interval: Arc::new(AtomicU64::new(crate::profile::DEFAULT_REFRESH_INTERVAL_MS)),
            next_refresh_per_profile: Arc::new(RankedMutex::new(HashMap::new())),
            activity: Arc::new(RankedMutex::new(HashMap::new())),
            last_fetched,
            poll_streaks,
            kick_blocks: Arc::new(RankedMutex::new(HashMap::new())),
            weekly_reset_kicks: Arc::new(RankedMutex::new(HashSet::new())),
            claude_resets_memo: new_claude_resets_memo(),
            codex_resets_memo: new_codex_resets_memo(),
            auto_start_queue: crate::usage::new_auto_start_queue_state(),
            pending_switch: Arc::new(RankedMutex::new(HashSet::new())),
            pending_switch_off: Arc::new(RankedMutex::new(false)),
            refetch_queue: Arc::new(RankedMutex::new(HashSet::new())),
            third_party_tokens: Arc::new(RankedMutex::new(vec![])),
            third_party_usage_store: Arc::new(RankedMutex::new(HashMap::new())),
            third_party_status: Arc::new(RankedMutex::new(HashMap::new())),
            third_party_streaks: Arc::new(RankedMutex::new(HashMap::new())),
            third_party_broken: Arc::new(RankedMutex::new(HashMap::new())),
            skipped_unreadable: Arc::new(RankedMutex::new(HashSet::new())),
            suppressed_auth_expired: Arc::new(RankedMutex::new(HashMap::new())),
            shutting_down: Arc::new(AtomicBool::new(false)),
            fetch_lease: Arc::new(crate::daemon::FetchLease::new()),
            display_reader: false,
            last_history_prune: AtomicU64::new(now_ms()),
            claude_rolling: crate::lockorder::RankedMutex::new(ClaudeRollingPacing::default()),
            fetcher: crate::providers::fetch_third_party_usage,
            snapshot,
        }
    }
}

/// The plight-latch key for a staged pair the catch-up could not land.
const STAGE_LAND_PLIGHT: &str = "stage-land";

/// The catch-up leg (lease holder only): every configured claude profile with
/// a staged pair gets it resolved under its rotation guard — a live stage
/// lands (`oauth::land_staged_pair`), a landed one runs its hooks, an inert
/// one goes. `try_acquire`, so a busy guard skips that profile this tick and
/// the tick thread never parks; a state-flock timeout ends the pass, since
/// every later profile would wait out the same wedged holder. Inline on the
/// tick thread for the re-stamp leg's reason: the steady state finds no stage
/// at all, which costs one `stat` per profile.
fn catch_up_staged_pairs(config: &crate::profile::ConfigHandle) {
    let names: Vec<ProfileName> = match config.lock() {
        Ok(cfg) => cfg.profiles.iter().map(|p| p.name.clone()).collect(),
        Err(_) => return,
    };
    for name in names.iter().filter(|n| crate::oauth::has_stage(n)) {
        let Ok(Some(guard)) = crate::runtime::RotationGuard::try_acquire(name) else {
            continue;
        };
        match crate::oauth::land_staged_pair(config, name, &guard) {
            Ok(_) => crate::codex_auth::clear_plight_warn(name.as_str(), STAGE_LAND_PLIGHT),
            Err(e) => {
                // A failure that persists (a full disk, an unwritable store)
                // repeats every tick: logged once until a landing clears it.
                if crate::codex_auth::plight_warn_once(name.as_str(), STAGE_LAND_PLIGHT) {
                    logline!("clauth: '{name}': saving the waiting token pair failed: {e:#}");
                }
                if e.chain()
                    .any(|c| c.downcast_ref::<crate::lock::StateLockTimeout>().is_some())
                {
                    break;
                }
            }
        }
    }
}

/// One latched spend-cap 429: the member the session was on when it was seen,
/// the row's `started_at` when it landed (so a reused id never re-fires a dead
/// session's latch), the conversation it latched under, and the 429 fact
/// itself. Its line position (file, file life, end offset) is what a later
/// success is compared against: only a success in THAT file lying after it in
/// the same life clears the latch; a success in another file (a subagent) must
/// not, and a success in another life of the same file falls back to the
/// stamps. The stored conversation keys the success record and the recorded 429
/// position the scan pulls, so a scan that cannot read the session record still
/// judges the latch; a scan that reads it and finds a different conversation
/// drops the latch instead, the stored one's stint having ended. Its `uuid` is
/// what the producer's recorded position is pulled by, so a re-read of the line
/// in a new life moves the position before the comparison.
struct SpendCapLatchEntry {
    member: String,
    started_at: u64,
    conv: String,
    fact: crate::tps::SpendCap429Fact,
}

/// A request sent on the outgoing member just before a swap hold answers after
/// the hold; its 429 carries a timestamp at or after the row's swap stamp even
/// though the outgoing account served it. The latch insert therefore requires
/// the 429 to postdate the last swap by this much, and only after a swap — a
/// fresh session's first 429 has no outgoing member, so it latches at once. A
/// genuine 429 on the incoming member re-latches on the next turn, so the
/// grace only delays it. A same-member convergence also re-stamps the swap
/// stamp and re-opens the grace: a 429 inside it is dropped and the next one
/// latches.
const SPEND_CAP_IN_FLIGHT_GRACE_MS: u64 = 30_000;

/// The global active the scans last saw (`None` = no account active) and the
/// moment they first saw it, on both clocks: a transcript line's stamp compares
/// with the wall clock alone, and time asleep is no time in use.
struct GlobalActiveSeen {
    name: Option<ProfileName>,
    since_ms: u64,
    since_awake: Instant,
}

// The tps producer, one per thread. The scheduler tick runs on one
// dedicated thread for the process lifetime (the TUI's and the daemon's
// alike), and a test drives `tick` on its own test thread, so thread-local
// state is the producer's home: it survives across ticks without a field on
// [`SchedulerState`] (whose literal constructions the tests pin).
thread_local! {
    static TPS_PRODUCER: std::cell::RefCell<crate::tps::Producer> = std::cell::RefCell::new(
        if cfg!(test) {
            crate::tps::Producer::new()
        } else {
            crate::tps::Producer::new_watched()
        }
    );
    /// The lease generation the producer's last leased pass ran under: the
    /// exit save's ticket. A watchdog release moves the lease's generation, so
    /// a life that lost the lease, or re-took it with no producer pass since
    /// (the pass that runs `rejoin_files` first), saves nothing at exit.
    static TPS_LEASE_GENERATION: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
    /// (last write ms, last written bytes with `generated_at` blanked).
    static TPS_LAST_WRITE: std::cell::RefCell<(u64, Option<Vec<u8>>)> =
        const { std::cell::RefCell::new((0, None)) };
    /// live session id -> a joined spend-cap 429 the session latched during its
    /// life, keyed by the row's `session_id` (which survives a `/clear`, so an
    /// entry never leaks onto another row), never the conversation id. The
    /// entry carries the row's `started_at` and is read only while it equals
    /// the current row's, so a reused id never re-fires a dead session's latch.
    /// Cleared by a scan with no live chain row and pruned by the next
    /// non-empty scan once the session is gone or on another member, so the 429
    /// for the old stint never re-fires. Every scan judges it against the
    /// conversation it latched under and the producer's success record for the
    /// latched file, which is never drained, so a scan that cannot judge it
    /// loses no success. A scan that reads a DIFFERENT conversation on the
    /// row's own record drops it, and so does a success lying after its line in
    /// the same file life; when the latched line's pulled position is
    /// absent (a 429 without a `uuid`) or sits in a different file life than
    /// the success (a new life whose bytes no longer hold the 429's line), a
    /// newer stamp does. A 429 read with no moveable target survives to the
    /// tick a target frees — the fact is never dropped with its tick.
    static SPEND_CAP_LATCH: std::cell::RefCell<HashMap<String, SpendCapLatchEntry>> =
        std::cell::RefCell::new(HashMap::new());
    /// live session id -> the row's `started_at`, set when the session had a
    /// joined spend-cap 429 during its life: the row itself proves the session
    /// runs a credit-billed model. Read only while the stored `started_at`
    /// equals the current row's, so a reused id never inherits a dead session's
    /// mark. Kept across member changes until the session's row is gone, so an
    /// unknown-demand session moved off a capped member by its own 429 is not
    /// walked back onto it by a later scan's home pass; also cleared by a scan
    /// with no live chain row (bounds growth — the `started_at` key already
    /// makes reuse safe). A same-file recovery clears only the latch, never
    /// this mark: a successful turn on another member proves nothing about the
    /// model. Pruned only when the session has no live chain-following row: a
    /// scan in which its member is briefly out of the chain still finds the
    /// row live, so the mark survives it.
    static SPEND_CAP_CREDIT_SEEN: std::cell::RefCell<HashMap<String, u64>> =
        std::cell::RefCell::new(HashMap::new());
    /// The global active these scans last saw, and since when; the drain in
    /// [`note_credit_refusal_records`] keeps it. The grace runs from the scan
    /// that first saw the current active, and this process's first scan counts
    /// as one: a fresh lease holder reads hot transcripts whole, so a refusal
    /// from before it saw the active may have answered an earlier one, and
    /// charging it to today's active would be the wrong account. How long the
    /// active is held against a dead reading runs from the same moment
    /// ([`global_active_held_for`]).
    static GLOBAL_ACTIVE_SEEN: std::cell::RefCell<Option<GlobalActiveSeen>> =
        const { std::cell::RefCell::new(None) };
}

/// How long, awake, `active` has been the global active, off
/// [`GLOBAL_ACTIVE_SEEN`]. The global scan runs ahead of the drain that keeps
/// it, so an account other than the one the drain last saw counts as just come
/// into use. `None` where no drain ran on this thread: the first tick, whose
/// refusals are no older than itself, and the TUI's render thread, whose
/// caption names where the walk will land once the bound is over.
fn global_active_held_for(active: &ProfileName) -> Option<Duration> {
    GLOBAL_ACTIVE_SEEN.with_borrow(|seen| {
        seen.as_ref().map(|seen| {
            if seen.name.as_ref() == Some(active) {
                awake_now().saturating_duration_since(seen.since_awake)
            } else {
                Duration::ZERO
            }
        })
    })
}

/// How long `row`'s session has been on its member, by the wall clock its row
/// is stamped with: since its last swap, or its start when it never swapped.
/// `None` for a stamp ahead of the clock, which dates nothing.
fn session_member_held_for(row: &crate::live_sessions::LiveSession) -> Option<Duration> {
    now_ms()
        .checked_sub(row.last_swap_at.unwrap_or(row.started_at))
        .map(Duration::from_millis)
}

/// The end of the in-flight grace after `row`'s last swap, or its start when it
/// never swapped: a credit event before it may be the outgoing member's answer
/// to a request in flight across the swap.
fn swap_grace_end(row: &crate::live_sessions::LiveSession) -> u64 {
    row.last_swap_at.map_or(row.started_at, |t| {
        t.saturating_add(SPEND_CAP_IN_FLIGHT_GRACE_MS)
    })
}

/// The member `row`'s session ran on for a credit event at `ts`: its current
/// member, once the event clears the swap grace and while the session reads
/// that member's store.
fn row_member_at(row: &crate::live_sessions::LiveSession, ts: u64) -> Option<ProfileName> {
    let member = ProfileName::from(
        row.current_member
            .clone()
            .unwrap_or_else(|| row.start_profile.clone()),
    );
    (ts > swap_grace_end(row) && reads_member_store(row, &member)).then_some(member)
}

/// The member a drained credit event on a conversation landed on: the account
/// that answered a spend-cap 429, or served a successful turn, at `ts`. Read
/// off the conversation's one live claimant, so two live processes on it leave
/// the event unattributed, in this order:
///
/// 1. the live_sessions row whose `pid` or `claude_pid` is the claimant: a
///    `clauth start` child, or a delegate re-keyed onto its child;
/// 2. the row whose `pid` or `claude_pid` is one of the claimant's first
///    ancestors: a `clauth start` child whose pid write failed, a delegate whose
///    re-key did not land and still sits under its `clauth mcp`, or a `claude`
///    a session spawned;
/// 3. the row whose runtime tree the Claude Code job running the conversation
///    names (`~/.claude/jobs/<id>/state.json`, `sessionId` and
///    `providerEnv.CLAUDE_CONFIG_DIR`): a `claude --bg` job under a clauth
///    runtime, whose process descends from Claude Code's own service. A job
///    naming a tree no live row reads leaves the event unattributed; a job
///    naming none is a plain `claude --bg` on `~/.claude`, and a claimant the
///    service runs whose conversation no job names is a job whose tree is
///    unknown, so its event goes unattributed too;
/// 4. the global active, for a claimant whose record sits in the global
///    `~/.claude/sessions`: a bare `claude` session, unless it runs on a login
///    of its own ([`carries_own_login`]).
///
/// A pid more than one row holds names no account, and a claimant on a login
/// of its own takes no row's member either ([`row_placement`]). A conversation
/// no live process claims is attributed through its job, else through the
/// isolated tree its transcript sits in ([`isolated_tree_member`]), else
/// through the one live row whose own record names it
/// ([`CreditAttribution::row_joining`]).
///
/// A row's member takes the event only as [`row_member_at`] allows; the global
/// active only past the record's `startedAt` and the grace after these scans
/// first saw it ([`GLOBAL_ACTIVE_SEEN`]), since a fresh lease holder reads hot
/// transcripts whole and an old event may have answered an earlier active.
/// The rows, the job store and the rows' own records are read once per drain,
/// and only when an event needs them.
struct CreditAttribution<'a> {
    claims: &'a HashMap<String, Vec<ConversationClaim>>,
    /// The global active as `~/.clauth/profiles.toml` names it at the drain,
    /// not this process's config: another process's switch reaches the config
    /// up to a reload later, and a 429 from the new account in that gap must
    /// not land on the old one.
    active: Option<ProfileName>,
    global_grace_end: u64,
    rows: Option<Vec<crate::live_sessions::LiveSession>>,
    jobs: Option<crate::claude_jobs::JobTrees>,
    /// Conversation id -> the live rows whose own session record names it
    /// ([`CreditAttribution::row_joining`]), read once per drain when needed.
    joins: Option<HashMap<String, Vec<crate::live_sessions::LiveSession>>>,
}

/// The variable a `claude` reads its own login from, ahead of any stored one.
const OWN_LOGIN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// Whether the first of `pids` whose environment can be read sets
/// `CLAUDE_CODE_OAUTH_TOKEN`: a `claude` reading it runs on the account that
/// token names, not on the member its row names, and a launcher hands the
/// variable down to its child. None readable counts as no login of its own:
/// the row's own record is all there is to go on then.
fn runs_on_own_login(pids: impl IntoIterator<Item = u32>) -> bool {
    pids.into_iter()
        .find_map(|pid| {
            crate::runtime::process_environ(pid)
                .map(|env| crate::runtime::environ_sets(&env, OWN_LOGIN_ENV))
        })
        .unwrap_or(false)
}

/// The member a row places a live claimant's event on ([`row_member_at`]):
/// none when the claimant runs on a login of its own, read off its own
/// environment, else its row's `claude`'s, else the launcher's.
fn row_placement(
    row: &crate::live_sessions::LiveSession,
    claimant: u32,
    ts: u64,
) -> Option<ProfileName> {
    if runs_on_own_login([claimant].into_iter().chain(row.owned_pids())) {
        return None;
    }
    row_member_at(row, ts)
}

/// Whether the row-join stage may place through `row`: the guards the stages
/// before it read off a live claimant, asked of the row's own processes. Its
/// `claude`, else the launcher it inherited from, must run on no login of its
/// own ([`runs_on_own_login`]), and its `claude` must not run under Claude
/// Code's background service. A delegate row joins nothing unless its recorded
/// child may still run and a process it owns here has a readable environment: a
/// caller's `CLAUDE_CODE_OAUTH_TOKEN` reaches the delegate's child, so a child
/// that is gone, its pid perhaps another program's by now, or an environment
/// this host cannot read leaves its login unknown. Only a pid the row owns here
/// has its environment or ancestry read: a foreign row's recorded pid number
/// may name any local process.
fn row_join_admits(row: &crate::live_sessions::LiveSession) -> bool {
    let owned: Vec<u32> = row.owned_pids().collect();
    let child_environ_reads = || {
        row.claude_child_may_run()
            && owned
                .iter()
                .any(|&pid| crate::runtime::process_environ(pid).is_some())
    };
    if row.is_delegate && !child_environ_reads() {
        return false;
    }
    !runs_on_own_login(owned.iter().copied())
        && !row
            .claude_pid
            .is_some_and(|pid| owned.contains(&pid) && descends_from_claude_service(pid))
}

/// Whether the claimant process `pid` runs on a login of its own: a bare
/// `claude` started with `CLAUDE_CODE_OAUTH_TOKEN` writes its record into the
/// global sessions dir like any other, but serves the account that token
/// names, not the global active. An environment that cannot be read counts as
/// a login of its own, so nothing lands on the global active off it.
fn carries_own_login(pid: u32) -> bool {
    crate::runtime::process_environ(pid)
        .is_none_or(|env| crate::runtime::environ_sets(&env, OWN_LOGIN_ENV))
}

/// The profile whose isolated runtime tree `path` lies in
/// (`profiles/<name>/runtime-isolated-<sid>/…`, or the rescue tombstone it is
/// renamed to for its rescue): an isolated session never swaps, so the
/// tree's profile is the account that served everything in it. `None` for a
/// path in no such tree, the global store's included.
fn isolated_tree_member(path: &std::path::Path) -> Option<ProfileName> {
    let profiles = crate::profile::clauth_dir().ok()?.join("profiles");
    let mut parts = path.strip_prefix(&profiles).ok()?.components();
    let name = parts.next()?.as_os_str().to_str()?;
    let tree = crate::runtime::rescued_runtime_dir_name(parts.next()?.as_os_str().to_str()?);
    let isolated = !crate::runtime::is_shared_runtime_dir_name(tree)
        && crate::runtime::sid_of_runtime_dir_name(tree).is_some();
    isolated.then(|| ProfileName::from(name))
}

/// Settle what an isolated run tells of its member's credits, from the process
/// that lifts the tree at `iso_root` into the global store, before each lift:
/// its teardown, or, for a run whose clauth died first, the next start, sweep
/// or delete that rescues the tree, and again for a tree a rescue kept because
/// not every file could move. There no tree names the account, and the run's
/// process is gone by the time the producer reads the lifted copy. The tree
/// names the account ([`isolated_tree_member`]).
///
/// It reads the run as one drain reads it: the run's latest 429 goes on record
/// whether or not a later turn follows it, and a successful turn of the run
/// past the refusal then on record clears that one, by line in the 429's own
/// transcript and by stamp in the run's others, as the drain's clear does.
/// Both go through [`crate::profile_cache::settle_credit_refusal`] in one hold,
/// floor and later-wins rule included. A 429 a later turn of the run disproved
/// so leaves the floor at that turn, and a later lift that finds that 429 alone,
/// its turn's transcript moved by an earlier one, records nothing.
pub(crate) fn note_isolated_credit_refusal(iso_root: &std::path::Path) {
    let Some(member) = isolated_tree_member(iso_root) else {
        return;
    };
    let ends = crate::tps::transcript_ends(&iso_root.join("projects"));
    let latest = ends
        .iter()
        .filter_map(|end| {
            let (at_ms, uuid) = match (&end.refusal, &end.refusal_served_after) {
                (Some((at_ms, uuid)), _) | (None, Some((at_ms, uuid, _))) => (*at_ms, uuid),
                (None, None) => return None,
            };
            Some(crate::profile_cache::CreditRefusal {
                at_ms,
                file: end.file.clone(),
                uuid: uuid.clone(),
            })
        })
        .max_by_key(|refusal| refusal.at_ms);
    crate::profile_cache::settle_credit_refusal(&member, latest.as_ref(), |held| {
        // The transcript whose last 429 is the held one orders its turns
        // against it by line, the run's others by stamp. The stamp names that
        // 429: a tree renamed for its rescue gives its files another path than
        // the record's.
        ends.iter()
            .filter_map(|end| match (&end.refusal, &end.refusal_served_after) {
                (Some((at_ms, _)), _) if *at_ms == held.at_ms => None,
                (_, Some((at_ms, _, served))) if *at_ms == held.at_ms => Some(*served),
                _ => end.last_success.filter(|ts| *ts > held.at_ms),
            })
            .max()
    });
}

/// Whether one of the claimant `pid`'s first ancestors is Claude Code's
/// background service: the process a `claude --bg` job runs under.
fn descends_from_claude_service(pid: u32) -> bool {
    crate::session_record::first_ancestor(pid, |parent| {
        crate::runtime::process_is_claude_service(parent).then_some(())
    })
    .is_some()
}

/// The live rows holding one pid: none, one, or more than one, as two
/// delegates whose re-keys both failed both hold their `clauth mcp`'s pid. A
/// pid more than one row holds names no account. So does a pid a row records
/// while this host cannot rule out that the row holds it: a row whose host
/// token this host cannot check (it may hold a process here or one on another
/// host sharing its pid number), or a row another host wrote whose recorded
/// child is this process, pid and start time both.
enum Holding {
    None,
    /// Boxed: a row dwarfs the other variants (clippy::large_enum_variant).
    One(Box<crate::live_sessions::LiveSession>),
    Many,
}

impl<'a> CreditAttribution<'a> {
    fn member(&mut self, conv: &str, file: &std::path::Path, ts: u64) -> Option<ProfileName> {
        let claims: &'a HashMap<String, Vec<ConversationClaim>> = self.claims;
        let claimants = claims.get(conv).map(Vec::as_slice).unwrap_or_default();
        let Some((pid, record, in_global)) = claimants.first() else {
            return match self.session_tree(conv) {
                crate::claude_jobs::SessionTree::Named(tree) => self
                    .row_reading(&tree)
                    .and_then(|row| row_member_at(&row, ts)),
                // Unlike with a claimant, a store that cannot be read stops
                // nothing here: the global active a claimant falls back to
                // could take a job's event, the isolated tree and the row join
                // cannot.
                crate::claude_jobs::SessionTree::Unknown
                | crate::claude_jobs::SessionTree::Untracked
                | crate::claude_jobs::SessionTree::Global => {
                    isolated_tree_member(file).or_else(|| match self.row_joining(conv) {
                        Holding::One(row) => row_member_at(&row, ts),
                        Holding::Many | Holding::None => None,
                    })
                }
            };
        };
        if claimants.iter().any(|(other, _, _)| other != pid) {
            return None;
        }
        match self.row_holding(*pid) {
            Holding::One(row) => return row_placement(&row, *pid, ts),
            Holding::Many => return None,
            Holding::None => {}
        }
        match self.ancestor_row(*pid) {
            Holding::One(row) => return row_placement(&row, *pid, ts),
            Holding::Many => return None,
            Holding::None => {}
        }
        match self.session_tree(conv) {
            crate::claude_jobs::SessionTree::Named(tree) => {
                return self
                    .row_reading(&tree)
                    .and_then(|row| row_member_at(&row, ts));
            }
            crate::claude_jobs::SessionTree::Unknown => return None,
            // A claimant Claude Code's background service runs is a
            // `claude --bg` job whose record the store does not hold yet, or
            // no longer: its tree is unknown, as an unreadable store's is.
            crate::claude_jobs::SessionTree::Untracked if descends_from_claude_service(*pid) => {
                return None;
            }
            crate::claude_jobs::SessionTree::Untracked
            | crate::claude_jobs::SessionTree::Global => {}
        }
        let started_at = record.started_at?;
        if *in_global && ts > started_at && ts > self.global_grace_end && !carries_own_login(*pid) {
            self.active.clone()
        } else {
            None
        }
    }

    /// The rows whose session still runs, each probed as GC probes it — its
    /// marker, or the Claude Code child a launcher killed without teardown left
    /// running, a background row's in the account's `sessions-bg/`: a SIGKILLed
    /// session or a daemon gone without teardown leaves its row behind until
    /// the next GC, and its pids may come back as other processes, so a dead
    /// row places nothing.
    fn rows(&mut self) -> &[crate::live_sessions::LiveSession] {
        self.rows.get_or_insert_with(|| {
            crate::live_sessions::list()
                .into_iter()
                .filter(crate::live_sessions::LiveSession::session_is_live)
                .collect()
        })
    }

    fn row_holding(&mut self, pid: u32) -> Holding {
        let live = self.rows();
        // A row whose host token this host cannot check may hold `pid` or share
        // its number with a process elsewhere, so the pid names no account. A
        // row another host wrote that records this process as its child, pid
        // and start time both, may have run here too: a chance pid match
        // records another start time and leaves the stages below to place the
        // event.
        if live.iter().any(|row| match row.host_reads_local() {
            Some(true) => false,
            None => row.pid == pid || row.claude_pid == Some(pid),
            Some(false) => {
                row.claude_pid == Some(pid)
                    && row.claude_proc_start.as_deref().is_some_and(|start| {
                        crate::runtime::child_start_time(pid).as_deref() == Some(start)
                    })
            }
        }) {
            return Holding::Many;
        }
        let mut holding = live
            .iter()
            .filter(|row| row.owned_pids().any(|owned| owned == pid));
        match (holding.next(), holding.next()) {
            (None, _) => Holding::None,
            (Some(row), None) => Holding::One(Box::new(row.clone())),
            (Some(_), Some(_)) => Holding::Many,
        }
    }

    /// The rows holding the nearest of the claimant's first ancestors that any
    /// row holds.
    fn ancestor_row(&mut self, pid: u32) -> Holding {
        crate::session_record::first_ancestor(pid, |ancestor| match self.row_holding(ancestor) {
            Holding::None => None,
            held => Some(held),
        })
        .unwrap_or(Holding::None)
    }

    fn session_tree(&mut self, conv: &str) -> crate::claude_jobs::SessionTree {
        self.jobs
            .get_or_insert_with(crate::claude_jobs::job_trees)
            .session_tree(conv)
    }

    /// The live rows whose own session record (their `claude_pid`'s, in the
    /// sessions dir they read) names `conv`, the join the session leg's latch
    /// reads, with no liveness check on that record: the last stage, for a
    /// conversation no live process claims. It is the only stage that reaches
    /// a session whose `claude` already exited, and every session where no
    /// process can be matched to its record
    /// ([`crate::session_record::process_matches_record`]: anything but Linux
    /// and macOS). A row whose processes say the session runs on a login of
    /// its own or under Claude Code's background service joins nothing, as
    /// the stages before it read those claimants; neither does a delegate row
    /// whose processes here have no readable environment.
    fn row_joining(&mut self, conv: &str) -> Holding {
        if self.joins.is_none() {
            let mut joins: HashMap<String, Vec<crate::live_sessions::LiveSession>> = HashMap::new();
            for row in self.rows() {
                if let Some(joined) = session_conversation_id(row) {
                    joins.entry(joined).or_default().push(row.clone());
                }
            }
            self.joins = Some(joins);
        }
        match self
            .joins
            .as_ref()
            .and_then(|joins| joins.get(conv))
            .map(Vec::as_slice)
        {
            Some([row]) if row_join_admits(row) => Holding::One(Box::new(row.clone())),
            Some([_]) | None | Some([]) => Holding::None,
            Some([_, _, ..]) => Holding::Many,
        }
    }

    /// The live row whose config dir is `tree` (a canonical identity): a
    /// background row's fixed tree, or one of a session's two layouts.
    fn row_reading(&mut self, tree: &std::path::Path) -> Option<crate::live_sessions::LiveSession> {
        self.rows()
            .iter()
            .find(|row| {
                let profile = ProfileName::from(row.start_profile.as_str());
                let trees: Vec<std::path::PathBuf> = if row.background {
                    crate::runtime::background_runtime_tree(&profile)
                        .into_iter()
                        .collect()
                } else {
                    crate::runtime::session_runtime_trees(&profile, row.isolated, &row.session_id)
                        .map(Vec::from)
                        .unwrap_or_default()
                };
                trees
                    .iter()
                    .any(|t| crate::canonical::identity(t).is_ok_and(|id| id == tree))
            })
            .cloned()
    }
}

/// The durable half of the credit event ([`crate::profile_cache::CreditRefusal`]):
/// every drained spend-cap 429 [`CreditAttribution`] places writes its
/// member's refusal, and any later successful turn placed on a member that has
/// one clears it, whatever model served it and wherever it ran. A plan-covered
/// turn proves nothing about the credits, but clearing on it is what brings a
/// member that refused once back: the walks pass it over until a request on it
/// succeeds, and the cost of a wrong clear is one more refusal, which walks the
/// session off again. Later means after the 429's line in its own file, within
/// one read life, and by stamp in any other. The clear runs after the writes,
/// so a drain that carries a refusal and a later turn leaves none.
///
/// Returns the member each conversation's 429 was placed on and recorded for:
/// the session leg latches a 429 only on the member it went to.
///
/// Each write and clear holds the state flock through the tick's `timed_out`
/// flag: once any landing or kick hold of the tick has timed out, it takes the
/// timeout path at once rather than hold up the session scan for another
/// flock wait. Both check the tick's `lease` ticket inside that hold: a tick
/// that lost the fetch lease records and clears nothing.
fn note_credit_refusal_records(
    config: &crate::profile::ConfigHandle,
    drained: &crate::tps::SpendCapDrain,
    claims: &HashMap<String, Vec<ConversationClaim>>,
    now: u64,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) -> HashMap<String, ProfileName> {
    let mut placed = HashMap::new();
    let Ok(names) = config.lock().map(|c| {
        c.profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<ProfileName>>()
    }) else {
        return placed;
    };
    // An unreadable `profiles.toml` names no active, so nothing lands on one.
    let active = crate::profile::load_app_state()
        .ok()
        .and_then(|state| state.active_profile.as_ref().cloned());
    let since = GLOBAL_ACTIVE_SEEN.with_borrow_mut(|seen| match seen {
        Some(seen) if seen.name == active => seen.since_ms,
        _ => {
            *seen = Some(GlobalActiveSeen {
                name: active.clone(),
                since_ms: now,
                since_awake: awake_now(),
            });
            now
        }
    });
    let mut attribution = CreditAttribution {
        claims,
        active,
        global_grace_end: since.saturating_add(SPEND_CAP_IN_FLIGHT_GRACE_MS),
        rows: None,
        jobs: None,
        joins: None,
    };
    for (conv, fact) in &drained.pending {
        if let Some(member) = attribution.member(conv, &fact.file, fact.ts) {
            crate::profile_cache::write_credit_refusal_flagged(
                &member,
                &crate::profile_cache::CreditRefusal {
                    at_ms: fact.ts,
                    file: fact.file.clone(),
                    uuid: fact.uuid.clone(),
                },
                timed_out,
                lease,
            );
            // Placed only while the record holds it: one kept off by its floor
            // or a flock wait that timed out is no one's. A clear below, by a
            // later turn, leaves the placement standing.
            if crate::profile_cache::credit_refusal(&member)
                .is_some_and(|held| held.at_ms >= fact.ts)
            {
                placed.insert(conv.clone(), member);
            }
        }
    }
    if drained.turns_by_model.is_empty() {
        return placed;
    }
    for name in &names {
        let Some(refusal) = crate::profile_cache::credit_refusal(name) else {
            continue;
        };
        // The stamp of the latest turn on the member that lies after the
        // refusal, if any does.
        let mut cleared_by: Option<u64> = None;
        for (conv, files) in &drained.turns_by_model {
            for (file, by_model) in files {
                // Where the refusal's 429 line lies now, in its own file only:
                // the producer delivered that line this life, so it knows the
                // position by the line's uuid. The file test only spares the
                // producer a lookup per other file, since the lookup answers
                // for the 429's own path alone.
                let position = (*file == refusal.file)
                    .then_some(refusal.uuid.as_deref())
                    .flatten()
                    .and_then(|uuid| {
                        TPS_PRODUCER.with(|p| p.borrow().spend_cap_position(conv, uuid, file))
                    });
                for turn in by_model.values() {
                    // In the refusal's own file the line order decides, within
                    // one read life. In another file only the stamps order the
                    // turn against the refusal: two transcripts share no line
                    // order, and neither does a 429 whose position the producer
                    // does not hold.
                    let after = match position {
                        Some((life, end)) => turn.lies_after(life, end, refusal.at_ms),
                        None => turn.ts > refusal.at_ms,
                    };
                    if after && attribution.member(conv, file, turn.ts).as_ref() == Some(name) {
                        cleared_by = cleared_by.max(Some(turn.ts));
                    }
                }
            }
        }
        // The clear floors the record at the later of the refusal's instant and
        // the clearing turn's stamp, so neither a takeover's re-read of that
        // 429 nor another one stamped before the turn and drained after it is
        // recorded again, though the session whose turn cleared it may have
        // ended since.
        if let Some(turn_ts) = cleared_by {
            crate::profile_cache::clear_credit_refusal_flagged(
                name,
                refusal.at_ms.max(turn_ts),
                timed_out,
                lease,
            );
        }
    }
    placed
}

/// Whether any profile has a credit refusal on record, so a drain's successful
/// turns need their claimants read to clear one.
fn any_credit_refusal(config: &crate::profile::ConfigHandle) -> bool {
    let Ok(names) = config.lock().map(|c| {
        c.profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>()
    }) else {
        return false;
    };
    names
        .iter()
        .any(|name| crate::profile_cache::credit_refusal(name).is_some())
}

/// [`tps_producer_tick_leased`] outside a fetch tick: no lease ticket.
#[cfg(test)]
fn tps_producer_tick(now_ms: u64) {
    tps_producer_tick_leased(now_ms, None);
}

/// The lease holder's tps leg: one tail pass, then publish the snapshot into
/// `~/.clauth/tps_cache.json` (0600, the producer's own file — it never writes
/// the daemon-owned `status.json`). The whole snapshot is rewritten only when
/// its content apart from `generated_at` changed; otherwise it is refreshed
/// every 10 s (at once after a clock step back) so a reader's staleness gate
/// (`STALE_AFTER_MS` = 30 s) never trips on a merely-idle producer. The
/// producer's attribution timeline and owed-day list land in their own files
/// inside the tick; the cache is output only, so it publishes even while a
/// timeline save is pending.
///
/// `lease` is the fetch tick's ticket. The producer checks it before each of
/// its own writes, and the cache is written only while it is still current: a
/// tick stalled in the tail pass past its watchdog release writes none of the
/// shared tps files. Neither check is a lock shared with the release: the
/// check-to-write window it cannot close is stated on `Producer::tick_leased`.
fn tps_producer_tick_leased(now_ms: u64, lease: Option<LeaseTicket<'_>>) {
    if let Some(ticket) = lease {
        TPS_LEASE_GENERATION.with(|g| g.set(Some(ticket.generation())));
    }
    let snap = TPS_PRODUCER.with(|p| p.borrow_mut().tick_leased(now_ms, lease));
    if !lease_is_current(lease) {
        return;
    }
    let Ok(dir) = crate::profile::clauth_dir() else {
        return;
    };
    let mut body = snap.clone();
    body.generated_at = String::new();
    let Ok(slow_bytes) = serde_json::to_vec(&body) else {
        logline!("clauth: failed to serialize tps_cache.json for the change check");
        return;
    };
    let Ok(bytes) = serde_json::to_vec(&snap) else {
        logline!("clauth: failed to serialize tps_cache.json");
        return;
    };
    let write = TPS_LAST_WRITE.with(|c| {
        let c = c.borrow();
        let changed = c.1.as_deref() != Some(slow_bytes.as_slice());
        // A clock reading before the last write (a step back) is due at
        // once, so the cache's `generated_at` never stays ahead of the clock.
        changed || now_ms < c.0 || now_ms - c.0 >= 10_000
    });
    if !write {
        return;
    }
    if let Err(e) =
        crate::profile::atomic_write_600_fast(&dir.join(crate::tps::TPS_CACHE_FILE), &bytes)
    {
        logline!("clauth: failed to publish tps_cache.json: {e}");
        // Do not advance the stamp: the next tick retries the write.
        return;
    }
    TPS_LAST_WRITE.with(|c| {
        let mut c = c.borrow_mut();
        c.0 = now_ms;
        c.1 = Some(slow_bytes);
    });
}

/// The tick thread's last act on a clean stop: the producer's pending
/// attribution save, under the ticket of its last leased pass, so a life
/// that never ran one, or whose lease moved since, writes nothing.
fn tps_exit_save(lease: &crate::daemon::FetchLease) {
    let Some(generation) = TPS_LEASE_GENERATION.with(std::cell::Cell::get) else {
        return;
    };
    let ticket = lease.ticket_at(generation);
    TPS_PRODUCER.with(|p| p.borrow_mut().save_before_exit(now_ms(), Some(ticket)));
}

/// One scheduler tick: drain forced refetches, partition both legs, publish
/// countdowns, fan out fetches (OAuth + third-party) that republish each
/// profile's countdown as it lands, propagate rotated tokens, evaluate
/// auto-switch chain.
pub(crate) fn tick(state: &SchedulerState) {
    let interval_ms = state.refresh_interval.load(Ordering::Relaxed);

    // Single-fetcher lease (#27): exactly one instance (the daemon or a TUI)
    // fetches usage at a time. This tick tries to hold `usage-fetch.lock`;
    // another holder means we stand down and hydrate from the shared disk cache
    // instead of competing (double HTTP polling drains the per-account quota, a
    // doubled rotation races the single-use refresh chain, a doubled auto-switch
    // scan is the #27 thrash). The lease is retried each tick until won, then
    // held while ticks keep completing — so a waiter re-arms within one tick of
    // the current holder exiting (flock auto-released on process death) or of
    // its lease watchdog releasing a wedged hold. An unreadable lock stands
    // down too: an io error is never a licence to dup-fetch.
    //
    // The ticket is the generation this tick holds the lease under. Every leg
    // below gates its spends, landings and decisions on it, so a tick that
    // resumes after the watchdog released the lease applies nothing; a pair
    // this tick already minted still lands (a rotation's claim is gated, never
    // its landing).
    let Some(ticket) = state.fetch_lease.acquire_ticket() else {
        standdown_tick(state, interval_ms);
        return;
    };
    let lease = Some(ticket);
    let spend_gate = SpendGate::new(&state.shutting_down, lease);
    // The first tick under a lease this process took, from another instance
    // or at its own start: every walk below reads the dead-login map, so it
    // is re-seeded off the records first.
    if state.fetch_lease.take_new_hold() {
        reseed_dead_logins(&state.config, &state.third_party_broken);
        // The tps producer's thread-local outlives a stand-down: while this
        // process held no lease, another holder wrote the producer's three
        // shared files, so the first leg under the re-taken lease re-reads
        // them instead of saving this life's old memory over them.
        TPS_PRODUCER.with(|p| p.borrow_mut().rejoin_files(now_ms()));
    }

    // Retention trim for the logs this process appends to. Under the lease, so
    // it never races its own appends, and ahead of the fetch legs so a long-run
    // process re-trims before adding to the file rather than after.
    if !ticket.is_current() {
        return;
    }
    prune_histories_if_due(&state.last_history_prune, &state.config, now_ms(), lease);

    // Land any pair a failed persist left staged before anything below reads
    // the store or spends from memory: ahead of the re-stamp and fetch legs.
    // A tick that lost the lease leaves the stage on disk for the next holder.
    if !ticket.is_current() {
        return;
    }
    catch_up_staged_pairs(&state.config);
    #[cfg(test)]
    tick_seam_reached(TickSeam::BeforeSpendLegs);

    // CLA-ROLL: rolling-sidecar freshness scan — renew a rolling-token profile's
    // session bearer hours ahead of its clock death instead of relying on
    // rotation side effects (lease-holder only, like every other leg).
    //
    // Inline and serial on the tick thread, ahead of the fanned-out fetch
    // legs, ON PURPOSE — a deliberate departure from the `fetch_oauth_due_with`
    // worker pattern, not an oversight of it. The steady state is one due
    // profile per chain lifetime (~hours), so the fan-out's reason to exist
    // (one slow account stalling every other account's poll, every tick) has
    // no analogue here. What makes inline SAFE is `LockWait::NoWait`: the
    // gate's rotation-lock acquisition is a try-lock on this leg, because its
    // waiting form carries no deadline and a `clauth start`
    // holding the lock across its recursive `~/.claude` copy would otherwise park
    // this thread — and with it every account's poll — while the heartbeat
    // (stamped in the main loop, not here) kept reading fresh. The session
    // start's own `runtime::ROTATION_LOCK_TIMEOUT` is no substitute: it bounds
    // that caller, not this one, and it waits tens of seconds — a tick budget many
    // times over. What remains
    // is one token round trip on a cold re-stamp, which delays a single tick.
    // Anyone adding per-tick work to this leg inherits the fan-out question.
    claude_rolling_tick(
        &state.config,
        &state.claude_rolling,
        now_ms(),
        &state.activity,
        spend_gate,
        &|name| {
            crate::oauth::restamp_rolling_token(&state.config, name, crate::oauth::refresh_result)
        },
    );

    // The codex standby leg, on THIS thread rather than the daemon's
    // watchdog-bounded reconcile loop: its refreshes are blocking token round
    // trips, exactly the kind of work the claude rotations already do here,
    // and putting them under the 30s daemon watchdog would let a slow OpenAI
    // endpoint trip the abort that wipes clauth's own state. Lease-holder only
    // (like every leg here), so it is also the single cross-process writer the
    // no-replay rule needs — and self-contained over the codex roster, so the
    // claude scheduler's snapshots stay untouched (decision 4). Each pass hits
    // the wire only when a chain is actually due or kicked, so the steady
    // state is zero HTTP; the NoWait guard inside keeps a `clauth start`
    // holding rotation.lock from parking this thread.
    crate::codex_auth::standby_tick(
        now_ms() as i64,
        &chrono::Utc::now().to_rfc3339(),
        &state.activity,
        spend_gate,
    );

    // The codex usage leg. Deliberately AFTER the standby refresh above: a
    // chain that just re-stamped its access token polls with the fresh one
    // instead of spending a tick on a 401 the kick then has to undo.
    //
    // One per-tick `timed_out` flag, handed to the codex leg (this thread),
    // the OAuth drain + kick workers, and the third-party drain below: once
    // ANY landing or kick hold of the tick has timed out, the tick's later
    // landing and kick holds skip the flock without waiting, so a peer's flock
    // hold stalls the tick at most once (cloudy 2026-10-17).
    let timed_out = Arc::new(AtomicBool::new(false));
    codex_usage_tick_flagged(state, Some(timed_out.as_ref()), lease);
    if !ticket.is_current() {
        return;
    }

    // Names pushed by rotation or manual refresh — bypass cadence this tick.
    // Drained once and handed to both legs; a forced name only matches the leg
    // whose snapshot owns it, so neither starves the other.
    let forced: HashSet<String> = state
        .refetch_queue
        .lock()
        .ok()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();

    // A manual refresh (forced) clears session suppression so the profile
    // retries once this tick. If its credential is still dead it re-suppresses
    // when the outcome lands. Done before the snapshot so the name survives the
    // suppressed-name filter below.
    if !forced.is_empty()
        && let Ok(mut sup) = state.suppressed_auth_expired.lock()
    {
        for name in &forced {
            sup.remove(name);
        }
    }

    // Snapshot both legs. A poisoned OAuth lock yields an empty snapshot rather
    // than an early `return` — that would starve the third-party leg and drop
    // its already-drained forced names. Each entry's spawn epoch is captured
    // HERE, under one held epoch guard across both clones, so a change site that
    // bumps the epoch after the clone but before the worker starts still reads
    // as "moved" in section 2 (F2): the old credential's landing never stamps
    // cadence.
    //
    // The probe leg's list is built first, from the config and each sidecar:
    // the Config lock and those reads may not sit under the epoch guard.
    let (probe_seeds, retry_candidates) = state
        .config
        .lock()
        .map(|c| {
            (
                collect_probe_seeds(&c),
                refused_token_candidates(&c, &forced),
            )
        })
        .unwrap_or_default();
    let mut probe_snapshot = build_probe_entries(probe_seeds);
    probe_snapshot.extend(refused_tokens_beside_pairs(retry_candidates));
    let epoch = crate::usage::epoch_guard();
    // The partition decides "moved" itself and DROPS a stale entry rather than
    // spawning it (S2): under the epoch guard it reads the identity snapshot
    // half and compares it with each entry's own identity through the step-3
    // predicate. An entry whose identity differs from the snapshot — or whose
    // half is marked unknown after an unreadable forget (S3) — predates the
    // last forget of that name (the compare forgot it without
    // rebuilding the token list). It must not be fetched, kicked, or landed at
    // all: the credential it would send is gone, and a sentinel-epoch landing
    // that writes nothing still spends a fetch per tick. A name with NO
    // snapshot half is not stale: a present name that was forgotten always has
    // its half refreshed before the bump (the snapshot never lags its epoch),
    // so an absent half is a name the compare has not seen — a fresh/rebuilt
    // entry. The snapshot lock (leaf, above `Epoch`) is released before the
    // token-list clones.
    let snapshot: crate::usage::SnapshotMap = state
        .snapshot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut oauth_snapshot: Vec<TokenEntry> =
        state.tokens.lock().map(|t| t.clone()).unwrap_or_default();
    oauth_snapshot.retain(|entry| {
        snapshot.get(entry.name.as_str()).is_none_or(|s| {
            !s.unknown(crate::usage::Half::OAuth)
                && !crate::usage::oauth_changed(&entry.oauth_identity, &s.oauth)
        })
    });
    for entry in &mut oauth_snapshot {
        entry.epoch_at_spawn = epoch
            .get(&(entry.name.to_string(), crate::usage::Half::OAuth))
            .copied()
            .unwrap_or(0);
    }
    let mut tp_snapshot: Vec<ThirdPartyEntry> = state
        .third_party_tokens
        .lock()
        .map(|t| t.clone())
        .unwrap_or_default();
    tp_snapshot.retain(|entry| {
        snapshot.get(entry.name.as_str()).is_none_or(|s| {
            !s.unknown(crate::usage::Half::ThirdParty) && entry.identity == s.third_party
        })
    });
    for entry in &mut tp_snapshot {
        entry.epoch_at_spawn = epoch
            .get(&(entry.name.to_string(), crate::usage::Half::ThirdParty))
            .copied()
            .unwrap_or(0);
    }
    // A probe entry answers to the OAuth half exactly as a token entry does: a
    // setup token the last forget has not seen yet waits for the reload
    // compare to forget the old one first.
    probe_snapshot.retain(|entry| {
        snapshot.get(entry.name.as_str()).is_none_or(|s| {
            !s.unknown(crate::usage::Half::OAuth)
                && !crate::usage::oauth_changed(&entry.identity, &s.oauth)
        })
    });
    for entry in &mut probe_snapshot {
        entry.epoch_at_spawn = epoch
            .get(&(entry.name.to_string(), crate::usage::Half::OAuth))
            .copied()
            .unwrap_or(0);
    }
    drop(epoch);
    // Drop profiles with a dead usage credential (session-suppressed) from the
    // third-party leg so they aren't re-fetched every cadence. Only a manual
    // refresh (forced, cleared above) re-admits one for a single retry.
    let (tp_snapshot, mut blanked) = filter_suppressed(&state.suppressed_auth_expired, tp_snapshot);
    let (probe_snapshot, probe_blanked) =
        filter_suppressed_probes(&state.suppressed_auth_expired, probe_snapshot);
    blanked.extend(probe_blanked);
    // A profile whose selected leg is on no work list this tick (a keyless
    // provider or endpoint account, or a transient member an identity move
    // or a probe switch-off dropped for this tick) gets the deliberate blank
    // too: nothing publishes that leg's countdown this tick, so the renderer
    // must not date its fossil cache as a late worker's overdue refresh.
    if let Ok(cfg) = state.config.lock() {
        let selected: Vec<(ProfileName, FetchLeg)> = cfg
            .profiles
            .iter()
            .map(|p| (p.name.clone(), FetchLeg::for_profile(p)))
            .collect();
        let oauth_work: HashSet<ProfileName> = oauth_snapshot
            .iter()
            .map(|e| e.name.clone())
            .chain(probe_snapshot.iter().map(|e| e.name.clone()))
            .collect();
        let third_party_work: HashSet<ProfileName> =
            tp_snapshot.iter().map(|e| e.name.clone()).collect();
        blanked.extend(unpolled_selected_blanked(
            &selected,
            &oauth_work,
            &third_party_work,
        ));
    }

    // Partition both before either fetches, then publish in one window so the
    // countdown map never shows a leg as momentarily missing (and a deleted
    // profile's stale key is dropped by the full replace).
    let now = now_ms();
    let (mut oauth_due, mut oauth_next) =
        partition_and_merge(&oauth_snapshot, &forced, state, now, interval_ms);
    // Config toggle (`refresh_spent_accounts`): when off, drop accounts already
    // pinned at their 100% window cap from this tick's OAuth fetch — a spent
    // window can't change until it resets, so re-polling only burns quota +
    // poll load. Forced (`r`) and never-fetched accounts are never dropped (a
    // reset is only observed by polling). Also blanks a dropped account's
    // countdown + clears its Queued spinner (no pending fetch). Fetch-leg only;
    // switch/fallback predicates are untouched. Default-on keeps stock behavior.
    let refresh_spent = state
        .config
        .lock()
        .map(|c| c.state.refresh_spent_accounts)
        .unwrap_or(true);
    if !refresh_spent {
        blanked.extend(drop_spent_oauth(
            state,
            &oauth_snapshot,
            &mut oauth_due,
            &mut oauth_next,
            &forced,
        ));
    }
    // Fire-once post-reset poll: once a 5h window has reset (plus grace), force a
    // single fetch so the overview drops the stale pre-reset reading instead of
    // holding it until the natural cadence slot. After `drop_spent_oauth` so a
    // lapsed spent window is re-polled here. Store/last_fetched/activity each read
    // once, sequentially; a poisoned store or last_fetched skips anchoring, a
    // poisoned activity fails safe to "exclude all" (matching `partition_due`).
    let post_reset_resets: HashMap<String, u64> = match state.store.lock() {
        Ok(store) => oauth_snapshot
            .iter()
            .filter_map(|e| {
                Some((
                    e.name.to_string(),
                    five_hour_reset_ms(store.get(e.name.as_str())?)?,
                ))
            })
            .collect(),
        Err(_) => HashMap::new(),
    };
    if !post_reset_resets.is_empty()
        && let Ok(last_guard) = state.last_fetched.lock()
    {
        let last_fetched = last_guard.clone();
        drop(last_guard);
        let excluded: HashSet<String> = match state.activity.lock() {
            Ok(a) => a
                .iter()
                .filter(|(_, state)| holds_off_fetch(state, FetchLeg::OAuth))
                .map(|(n, _)| n.clone())
                .collect(),
            Err(_) => oauth_snapshot.iter().map(|e| e.name.to_string()).collect(),
        };
        anchor_post_reset_oauth(
            &oauth_snapshot,
            &post_reset_resets,
            &last_fetched,
            &excluded,
            &mut oauth_due,
            &mut oauth_next,
            now,
        );
    }
    // Elect this tick's single queue opener now that `oauth_due` is final —
    // before the fan-out, which is what serialises the queue.
    elect_auto_start_queue(state, &mut oauth_due, interval_ms, now_epoch_secs());

    let (tp_due, tp_next) = partition_and_merge(&tp_snapshot, &forced, state, now, interval_ms);
    // Probed accounts count down on the OAuth side. A name is on both the token
    // list and the probe list only as a refused setup token's verdict-only
    // retry beside its pair, which only a manual refresh queues.
    let (mut probe_due, mut probe_next) =
        partition_and_merge(&probe_snapshot, &forced, state, now, interval_ms);
    // A spent probed account is skipped as a polled one is, the more so since
    // each probe spends inference on it.
    if !refresh_spent {
        blanked.extend(drop_spent_oauth(
            state,
            &probe_snapshot,
            &mut probe_due,
            &mut probe_next,
            &forced,
        ));
    }
    oauth_next.extend(probe_next);
    publish_blanked_countdowns(&state.activity, &blanked);
    publish_countdowns(&state.next_refresh_per_profile, oauth_next, tp_next);

    // Names actually scheduled this tick across both legs. A forced name absent
    // from both (e.g. a profile whose creds were removed between the UI `r` and
    // this tick) was marked Queued by `enqueue_refetch` but no worker owns it, so
    // the orphan sweep at the tick's end clears it — otherwise its spinner freezes.
    let scheduled: HashSet<LegKey> = oauth_due
        .iter()
        .map(NamedEntry::key)
        .chain(tp_due.iter().map(NamedEntry::key))
        .chain(probe_due.iter().map(NamedEntry::key))
        .collect();

    // Both legs fan out concurrently, so neither waits behind the other's
    // fan-out. Per-host pacing (`await_request_slot`) keeps accounts on
    // the same endpoint serialized while distinct hosts (the Anthropic OAuth host vs
    // each api-key provider) run in parallel. The scope joins the third-party leg
    // before the post-fetch scans below, preserving their "both legs done" ordering.
    std::thread::scope(|s| {
        let tp = (!tp_due.is_empty()).then({
            let flag = Arc::clone(&timed_out);
            move || {
                s.spawn(move || {
                    // The third-party drain shares the tick's `timed_out` flag,
                    // never a private one.
                    fetch_third_party_due_flagged(state, tp_due, Some(flag.as_ref()), lease);
                })
            }
        });
        // The probe leg runs beside the other two rather than inline on this
        // thread, so its waits on the per-host request spacing overlap the
        // third-party leg's fetches. Against the OAuth leg they still add up:
        // a probe and a `/usage` poll reserve the one `api.anthropic.com`
        // request slot. The scans below run once all three are joined.
        let probe = (!probe_due.is_empty()).then({
            let flag = Arc::clone(&timed_out);
            move || {
                s.spawn(move || {
                    fetch_probe_due_flagged(state, probe_due, Some(flag.as_ref()), lease);
                })
            }
        });
        if !oauth_due.is_empty() {
            fetch_oauth_due(state, oauth_due, interval_ms, Some(&timed_out), lease);
        }
        if let Some(h) = tp {
            // Worker panics are already swallowed inside `fetch_third_party_due`;
            // this join only reaps the leg thread itself.
            let _ = h.join();
        }
        if let Some(h) = probe {
            // Worker panics are contained inside `fetch_probe_due_flagged`'s
            // own reap; this join only reaps the leg thread itself.
            let _ = h.join();
        }
    });

    // Orphan sweep: a forced name no leg scheduled keeps a stale Queued mark.
    clear_orphaned_forced(&state.activity, &forced, &scheduled);

    if !ticket.is_current() {
        return;
    }
    // Status line readings, landed ahead of the scans so a `/usage` 429 does
    // not blind them.
    drain_statusline_spool(
        state,
        &tap_owners(&oauth_snapshot, &probe_snapshot),
        interval_ms,
        Some(timed_out.as_ref()),
        lease,
    );

    // Auto-switch: evaluate every tick (not only OAuth fetch ticks) so a
    // profile that crossed its threshold is switched immediately, without
    // waiting for the next scheduled fetch. Also checks recovery post-switch-off.
    scan_auto_switch_leased(
        &state.config,
        &state.store,
        &state.third_party_usage_store,
        &state.status,
        &state.third_party_status,
        &state.third_party_streaks,
        &state.third_party_broken,
        &state.skipped_unreadable,
        &state.poll_streaks,
        &state.kick_blocks,
        &state.activity,
        &state.pending_switch,
        &state.pending_switch_off,
        lease,
    );
    // Per-session fallback, off the SAME stores the global scan just read: one
    // fetcher, N decisions. Only from here, never from `standdown_tick` — a
    // non-lease-owner decides nothing, exactly as it skips both scans above.
    scan_session_switches(
        &state.config,
        &state.store,
        &state.third_party_usage_store,
        &state.status,
        &state.third_party_status,
        &state.third_party_streaks,
        &state.third_party_broken,
        &state.poll_streaks,
        &state.kick_blocks,
        &state.skipped_unreadable,
        Some(timed_out.as_ref()),
        lease,
    );
    scan_recovery_leased(
        &state.config,
        &state.store,
        &state.third_party_usage_store,
        &state.status,
        &state.third_party_status,
        &state.kick_blocks,
        &state.pending_switch,
        &state.third_party_broken,
        &state.skipped_unreadable,
        lease,
    );

    // The claude banked-reset side read, after the OAuth fan-out, its landings
    // and the switch scans, inside the lease-holder path: the scans decide
    // switches off the stores the landings just wrote and must not wait behind
    // the read's request spacing, while a due mark a landing set is still read
    // in this tick. One read per account an hour (sooner after a refused or
    // unanswered read, on the poll's ladder), at most one account a tick, so a
    // pass costs the tick at most one request slot, one fetch deadline and the
    // tick's one flock wait.
    claude_resets_tick(state, Some(timed_out.as_ref()), lease);
    // The codex twin, right after it: one credit-list read per codex roster
    // account an hour, at most one account a tick, so the codex rail and the
    // `use a limit reset` item show without a CLI listing first. It shares
    // nothing with the claude read's host, so it costs its own request slot
    // and the same one-flock-wait budget.
    codex_resets_tick(state, Some(timed_out.as_ref()), lease);

    // tps producer leg, lease holder only (a stood-down tick returned above,
    // and so does one that lost the lease): tail transcripts and republish the
    // shared tps cache every other surface hydrates from.
    if !ticket.is_current() {
        return;
    }
    tps_producer_tick_leased(now_ms(), lease);
}

/// One profile the usage probe leg measures: the setup token it sends and the
/// identity that token gives, both off one sidecar read.
#[derive(Clone)]
struct ProbeEntry {
    name: ProfileName,
    token: String,
    identity: crate::usage::OAuthIdentity,
    interval_ms: u64,
    /// Stamped at the tick's partition under the epoch guard, like the other
    /// legs' entries.
    epoch_at_spawn: u64,
    /// A manual refresh's retry of a refused setup token beside a stored pair
    /// ([`refused_tokens_beside_pairs`]): its answer only lifts or keeps the
    /// verdict, and lands no reading over the pair's own. `identity` is then
    /// the pair's, which the verdict's landing compares against.
    verdict_only: bool,
}

impl NamedEntry for ProbeEntry {
    fn name(&self) -> &str {
        &self.name
    }

    /// The OAuth leg's key: a probed account has no `/usage` poll, and its
    /// reading, countdown and row are the OAuth ones.
    fn leg(&self) -> FetchLeg {
        FetchLeg::OAuth
    }

    fn interval_ms(&self, _leg_interval_ms: u64) -> u64 {
        self.interval_ms
    }
}

impl ProbeEntry {
    /// What a refusal is recorded against in [`SuppressedAuthExpiredStore`]:
    /// the setup token's digest, so a re-mint re-admits the account. Read off
    /// the token itself, since a retry's `identity` is the pair's.
    fn fingerprint(&self) -> u64 {
        crate::usage::OAuthIdentity::for_setup_token(&self.token)
            .setup_token
            .unwrap_or_default()
    }
}

/// Drop the probe entries whose setup token was refused, while they still
/// carry that token.
fn filter_suppressed_probes(
    suppressed_auth_expired: &SuppressedAuthExpiredStore,
    snapshot: Vec<ProbeEntry>,
) -> (Vec<ProbeEntry>, HashSet<LegKey>) {
    let Ok(sup) = suppressed_auth_expired.lock() else {
        return (snapshot, HashSet::new());
    };
    let mut blanked = HashSet::new();
    let kept = snapshot
        .into_iter()
        .filter(|e| {
            let suppressed = sup
                .get(e.name.as_str())
                .is_some_and(|recorded| *recorded == e.fingerprint());
            if suppressed {
                blanked.insert(e.key());
            }
            !suppressed
        })
        .collect();
    (kept, blanked)
}

/// The probe leg's membership: every enabled profile [`usage_probe_admits`],
/// with its own interval. Config fields alone, so a caller holding the config
/// guard reads no disk.
pub(crate) fn collect_probe_seeds(config: &crate::profile::AppConfig) -> Vec<(ProfileName, u64)> {
    config
        .enabled_profiles()
        .filter(|p| usage_probe_admits(p))
        .map(|p| (p.name.clone(), p.usage_probe_interval_ms))
        .collect()
}

/// The probe leg's work list: each seed whose sidecar holds a setup token. A
/// seed without one gets no entry, since there is nothing to probe with; its
/// usage row says so.
fn build_probe_entries(seeds: Vec<(ProfileName, u64)>) -> Vec<ProbeEntry> {
    seeds
        .into_iter()
        .filter_map(|(name, interval_ms)| {
            let token = crate::claude::installed_session_token(&name)?;
            Some(ProbeEntry {
                identity: crate::usage::OAuthIdentity::for_setup_token(&token),
                name,
                token,
                interval_ms,
                epoch_at_spawn: 0,
                verdict_only: false,
            })
        })
        .collect()
}

/// The accounts a manual refresh (`forced`) names whose dead login is a setup
/// token beside a stored pair: name, probe interval and the token's digest.
fn refused_token_candidates(
    config: &crate::profile::AppConfig,
    forced: &HashSet<String>,
) -> Vec<(ProfileName, u64, Option<u64>)> {
    config
        .enabled_profiles()
        .filter(|p| forced.contains(p.name.as_str()))
        .filter(|p| dead_login_is_setup_token(p) && usage_poll_pair(p).is_some())
        .map(|p| {
            (
                p.name.clone(),
                p.usage_probe_interval_ms,
                p.setup_token_digest,
            )
        })
        .collect()
}

/// The accounts a manual refresh (`forced`) names whose refused setup token
/// sits beside a stored pair, each as a [`ProbeEntry::verdict_only`] retry: the
/// probe leg reads no account with a pair, and the pair's `/usage` says
/// nothing about the token, so without a retry nothing but a re-mint lifts its
/// verdict. A rejected api key retries the same way. The candidates come off
/// the config ([`refused_token_candidates`]); the records and sidecars are
/// read here, under neither the Config lock nor the epoch guard.
fn refused_tokens_beside_pairs(
    candidates: Vec<(ProfileName, u64, Option<u64>)>,
) -> Vec<ProbeEntry> {
    candidates
        .into_iter()
        .filter(|(name, _, digest)| {
            digest.is_some_and(|digest| crate::profile_cache::auth_expired_matches(name, digest))
        })
        .filter_map(|(name, interval_ms, _)| {
            let token = crate::claude::installed_session_token(&name)?;
            Some(ProbeEntry {
                identity: crate::usage::read_oauth_for_compare(&name).0,
                name,
                token,
                interval_ms,
                epoch_at_spawn: 0,
                verdict_only: true,
            })
        })
        .collect()
}

/// The landing one probe answer makes. A refused token and a failed request
/// keep the last reading, as a failed `/usage` poll does. A reading carries the
/// server's wait, which the cadence honours for it as for a throttle.
fn probe_outcome(
    name: &ProfileName,
    answer: super::inference::anthropic::ProbeAnswer,
) -> FetchOutcome {
    use super::inference::anthropic::ProbeAnswer;
    // An org refusal is a live verdict — the plan it lands is what the row
    // shows — so it is no failed attempt. Every other answer that serves no
    // usage body followed a probe this tick sent, and marks the account for the
    // pane's skipped-spent guard.
    let org_refused = matches!(answer, ProbeAnswer::OrgRefused { .. });
    let outcome = match answer {
        ProbeAnswer::Reading {
            info, retry_after, ..
        } => {
            let mut outcome = FetchOutcome::live(name, *info, None).with_headers();
            outcome.retry_after = retry_after;
            outcome
        }
        ProbeAnswer::RateLimited { retry_after } => {
            FetchOutcome::cached(name, FetchStatus::RateLimited, None, retry_after)
        }
        ProbeAnswer::Rejected => {
            // The verdict holds with or without a cache: falling back to
            // `Failed` for want of one would hide that the token is dead.
            let mut outcome = FetchOutcome::cached(name, FetchStatus::AuthExpired, None, None);
            outcome.status = FetchStatus::AuthExpired;
            outcome
        }
        // The organization refused the account: a canceled subscription lands
        // the plan a `/usage` 429 on a canceled account lands, any other
        // organization code a plan marked refused, so the chain, the start and
        // every surface read the account as unable to serve and name which,
        // never as a token a re-mint would fix. The next reading carries no
        // plan and lifts it. Each landing of the plan rewrites the usage cache,
        // and the refusal holds until the organization changes, so the next
        // probe waits as long as any answer's wait goes.
        ProbeAnswer::OrgRefused { canceled } => FetchOutcome::cached(
            name,
            FetchStatus::Cached,
            None,
            Some(Duration::from_millis(MAX_RETRY_AFTER_MS)),
        )
        .with_plan(Some(PlanInfo {
            subscription_status: Some(
                if canceled {
                    "canceled"
                } else {
                    crate::usage::ORG_REFUSED_STATUS
                }
                .to_string(),
            ),
            ..PlanInfo::default()
        })),
        ProbeAnswer::Failed => FetchOutcome::cached(name, FetchStatus::Cached, None, None),
    };
    if org_refused || outcome.from_fetch {
        outcome
    } else {
        outcome.with_fetch_failed()
    }
}

/// Feed the kick-block axis off a probe reading, the one answer a probed
/// account gives it, since it never kicks: a 429 reading folds into the block
/// as the kick's own 429 would, so the limiter's `rejected` steers the chain
/// even with the windows below the cap, and a 2xx reading, or a 429 whose
/// window reads as spent, lifts it. As on the kick, the durable block lands
/// under the identity compare and the memory one while the epoch has not
/// moved since spawn.
fn note_probe_limiter(
    state: &SchedulerState,
    entry: &ProbeEntry,
    limited: Option<KickRateLimit>,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let now_secs = now_epoch_secs();
    let prev = kick_block(&state.kick_blocks, &entry.name);
    let lifted = limited.is_none();
    if lifted && prev.is_none() {
        return;
    }
    let next = limited.map(|rl| kick_block_after_429(prev, &rl, now_secs));
    let disk = kick_section1(&entry.name, &entry.identity, timed_out, lease, || {
        note_kick_block_disk(&entry.name, lifted, next);
    });
    let epoch = crate::usage::epoch_guard_if_current(
        &entry.name,
        crate::usage::Half::OAuth,
        entry.epoch_at_spawn,
    );
    if let (KickLanding::Matched, Some(_epoch)) = (disk, epoch) {
        note_block_outcome(
            &state.kick_blocks,
            &entry.name,
            lifted,
            next,
            now_secs,
            BlockSource::Probe,
        );
    }
}

/// Probe each due entry on its own owned worker and land each answer through
/// the OAuth leg's landing ([`apply_outcome_flagged`]): section 1 compares the
/// setup token's identity and writes the cache and the history line, section 2
/// the store, the status and the cadence at the entry's own interval. Every
/// worker waits on the same `api.anthropic.com` request slot, so the requests
/// still pace per host; the workers run in parallel, so a stalled probe never
/// delays another entry's landing, and one past its deadline is left running
/// ([`drain_completions`]). Once the tick's `lease` ticket is spent, the
/// entries left send nothing and only clear their spinners.
fn fetch_probe_due_flagged(
    state: &SchedulerState,
    due: Vec<ProbeEntry>,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    // A verdict-only retry rides on its pair's key, whose own `/usage` fetch
    // owns the row's activity mark: the retry sets and clears none.
    for entry in due.iter().filter(|e| !e.verdict_only) {
        mark_fetch_activity(&state.activity, &entry.key(), ProfileActivity::Queued);
    }
    // A worker re-reads the ticket after its request leaves the spacing
    // slot, as fetch_oauth_due's workers do: the ticket borrows the tick
    // frame, so the worker carries the lease Arc and the generation
    // captured at spawn.
    let worker_lease = lease.map(|ticket| (Arc::clone(&state.fetch_lease), ticket.generation()));
    let (tx, rx) = std::sync::mpsc::channel::<(usize, ProbeOutcome)>();
    let mut workers = Vec::with_capacity(due.len());
    // The verdict-only flag rides beside each WORKER (pushed only with the
    // worker, below): a late or panicked worker sends nothing, and the reap
    // needs it to know which strand rules apply. Pushed per due entry instead,
    // a spawn failure would shift every later worker onto the wrong flag.
    let mut verdict_only = Vec::with_capacity(due.len());
    for entry in due {
        let is_verdict_only = entry.verdict_only;
        // The worker's ticket is the OAuth leg's: a probed account's reading,
        // countdown and row are the OAuth ones, and the late count must hold
        // off the same slot the next tick's partition reads. A verdict-only
        // retry sets no mark, so its abandon must not clear the pair's.
        let ticket = if is_verdict_only {
            WorkerTicket::verdict_only_retry(entry.key(), entry.epoch_at_spawn)
        } else {
            WorkerTicket::new(entry.key(), entry.epoch_at_spawn)
        };
        let key = entry.key();
        if !lease_is_current(lease) {
            if !entry.verdict_only {
                clear_fetch_activity(&state.activity, &key);
            }
            continue;
        }
        let index = workers.len();
        let tx = tx.clone();
        #[cfg(test)]
        let spawn_fails = probe_spawn_fail::hit(entry.name.as_str());
        #[cfg(not(test))]
        let spawn_fails = false;
        let spawned = if spawn_fails {
            Err(std::io::Error::other("armed probe spawn failure"))
        } else {
            let worker_lease = worker_lease.clone();
            let exit = WorkerExit::new(&ticket, &state.activity);
            std::thread::Builder::new()
                .name("clauth-usage-fetch".to_string())
                .spawn(move || {
                    let exit = exit;
                    exit.watch_request_slots();
                    #[cfg(test)]
                    probe_panic::hit(entry.name.as_str());
                    // The row reads `Fetching` once the request has its slot,
                    // as the other legs' rows do, never while it queues behind
                    // another probe. The ticket is re-read here, after the
                    // slot wait and before the POST: a tick that lost the
                    // lease while its request queued sends nothing and marks
                    // no account Fetching.
                    let answer = super::inference::anthropic::probe(&entry.token, || {
                        let current = worker_lease.as_ref().is_none_or(|(lease, generation)| {
                            lease.ticket_at(*generation).is_current()
                        });
                        if current && !entry.verdict_only {
                            mark_fetch_activity(
                                &exit.activity,
                                &exit.ticket.key,
                                ProfileActivity::Fetching,
                            );
                        }
                        current
                    });
                    // A drain that stopped waiting on this worker drops this
                    // send; harmless. A panicking worker never reaches here.
                    let _ = tx.send((index, ProbeOutcome { entry, answer }));
                    drop(exit);
                })
        };
        match spawned {
            Ok(handle) => {
                workers.push(FanoutWorker { ticket, handle });
                verdict_only.push(is_verdict_only);
            }
            Err(e) => {
                let name = &ticket.key.name;
                strand_probe(state, name, ticket.epoch_at_spawn, is_verdict_only, lease);
                logline!("clauth: '{name}': the usage probe could not start: {e}");
            }
        }
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    for outcome in drain_completions(&rx, &workers, &state.activity) {
        let ProbeOutcome { entry, answer } = outcome;
        // No answer: the lease died while the request queued behind the
        // spacing slot, so nothing lands — no reading, no limiter note, no
        // verdict — only the queued mark clears.
        let Some(answer) = answer else {
            if !entry.verdict_only {
                clear_fetch_activity(&state.activity, &entry.key());
            }
            continue;
        };
        // Derived in the landing, never in the worker: the outer `Some` is
        // "the answer WAS a reading", which the 2xx lift path
        // (`note_probe_limiter` with a `None` block) runs on too.
        let limited = match &answer {
            super::inference::anthropic::ProbeAnswer::Reading { limited, .. } => Some(*limited),
            _ => None,
        };
        let dead = matches!(answer, super::inference::anthropic::ProbeAnswer::Rejected);
        if entry.verdict_only {
            // The pair's `/usage` reads this account: the retry only settles
            // the token's verdict, under the pair's identity compare.
            note_probe_verdict(state, &entry, dead, timed_out, lease);
            continue;
        }
        let key = entry.key();
        let mut outcome = probe_outcome(&entry.name, answer);
        clear_fetch_activity(&state.activity, &key);
        // Switched off while the probe was out, the account is read by nothing,
        // and the switch-off cleared what the last probe left: this answer
        // lands nowhere either, nor stands the countdown this tick published.
        let (still_probed, is_active, member) = state
            .config
            .lock()
            .map(|c| {
                (
                    c.find(&entry.name).is_some_and(usage_probe_admits),
                    c.is_active(&entry.name),
                    crate::fallback::reset_member_of(&c, &entry.name),
                )
            })
            .unwrap_or((false, false, None));
        if !still_probed {
            if let Ok(mut next) = state.next_refresh_per_profile.lock() {
                next.remove(&key);
            }
            continue;
        }
        outcome.oauth_identity = entry.identity.clone();
        outcome.epoch_at_spawn = entry.epoch_at_spawn;
        if let Some(stamped) = apply_outcome_flagged(
            outcome,
            &state.store,
            &state.status,
            &state.last_fetched,
            &state.poll_streaks,
            entry.interval_ms,
            is_active,
            false,
            &state.weekly_reset_kicks,
            &state.claude_resets_memo,
            timed_out,
            lease,
            member.as_ref(),
        ) {
            publish_one_countdown(
                &state.next_refresh_per_profile,
                &key,
                stamped,
                entry.interval_ms,
            );
            if let Some(limited) = limited {
                note_probe_limiter(state, &entry, limited, timed_out, lease);
            }
            note_probe_verdict(state, &entry, dead, timed_out, lease);
        }
    }

    // Reap the workers (the OAuth fan-out's reap shape): a left-running or
    // panicked worker sent nothing, so this is the only site left to free its
    // mark and say the probe failed. A verdict-only worker owns no mark and no
    // status of its own, so it gets only the log line.
    for (worker, verdict_only) in workers.into_iter().zip(verdict_only) {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            strand_probe(
                state,
                name,
                worker.ticket.epoch_at_spawn,
                verdict_only,
                lease,
            );
            if verdict_only {
                // A verdict-only retry owns no mark, status or countdown of
                // its own: it published none, so it withdraws none and claims
                // no Failed.
                if lease_is_current(lease) {
                    log_retry_left_running(name);
                }
            } else {
                // The countdown this tick published for the entry stands no
                // fetch: withdraw it, so the late account's timer cell reads
                // the overdue age its reading dates, or the deliberate blank
                // its leg earns off the work list (a spent skip, a suppressed
                // credential, a selected leg on no work list), never a
                // countdown no fetch will run.
                withdraw_countdown(&state.next_refresh_per_profile, &worker.ticket.key);
                if lease_is_current(lease) {
                    log_left_running(name);
                }
            }
        } else if worker.handle.join().is_err() {
            strand_probe(
                state,
                name,
                worker.ticket.epoch_at_spawn,
                verdict_only,
                lease,
            );
        }
    }
}

/// One probe's answer plus the spawn-time entry its landing reads, sent on the
/// leg's completion channel. The entry rides whole so the landing applies
/// every per-entry rule: the token's fingerprint, the pair's identity for a
/// verdict-only retry, the stamped spawn epoch.
struct ProbeOutcome {
    entry: ProbeEntry,
    /// `None` reads as no answer: the request was never sent (the ticket
    /// spent while it queued behind the spacing slot), so the landing
    /// records nothing.
    answer: Option<super::inference::anthropic::ProbeAnswer>,
}

/// A probe worker that produced no outcome this tick: free its fetch mark and,
/// while the account still reads the token the worker was spawned under and
/// the tick still holds its lease ticket, record Failed — but only while the
/// probe still admits the name, and never for a verdict-only retry, whose row
/// belongs to the pair's own `/usage` fetch.
fn strand_probe(
    state: &SchedulerState,
    name: &ProfileName,
    epoch_at_spawn: u64,
    verdict_only: bool,
    lease: Option<LeaseTicket<'_>>,
) {
    if verdict_only {
        return;
    }
    clear_fetch_activity(&state.activity, &FetchLeg::OAuth.key(name.clone()));
    if !lease_is_current(lease) {
        return;
    }
    let still_probed = state
        .config
        .lock()
        .is_ok_and(|c| c.find(name).is_some_and(usage_probe_admits));
    if still_probed
        && let Some(_epoch) =
            crate::usage::epoch_guard_if_current(name, crate::usage::Half::OAuth, epoch_at_spawn)
        && let Ok(mut st) = state.status.lock()
    {
        st.insert(name.to_string(), FetchStatus::Failed);
    }
}

/// Test seam: panic the probe leg at its next probe, once the leg has marked
/// its entries, as a panic in the request or its landing would, or a banked-reset
/// side read's worker before its request; the hook armed with it runs first, so
/// a test can switch the probe off or move the epoch while the leg is out. The
/// returned guard disarms it on drop, so an arm
/// nothing consumed never reaches another test. Nor does a live one: the leg
/// reads each setup token off the disk, so every test that runs it holds a
/// `HomeSandbox`, and the sandbox's lock runs those tests one at a time.
#[cfg(test)]
pub(crate) mod probe_panic {
    use std::sync::{Mutex, PoisonError};

    type Hook = Box<dyn FnOnce() + Send>;

    /// The armed hook and the entry it waits for, any entry when `None`.
    static ARMED: Mutex<Option<(Option<String>, Hook)>> = Mutex::new(None);

    pub(crate) fn arm_panic(hook: impl FnOnce() + Send + 'static) -> PanicArm {
        arm(None, hook)
    }

    /// Arm the panic for the entry `name` alone, so the entries the leg probes
    /// before it land as they would.
    pub(crate) fn arm_panic_at(name: &str, hook: impl FnOnce() + Send + 'static) -> PanicArm {
        arm(Some(name.to_string()), hook)
    }

    fn arm(at: Option<String>, hook: impl FnOnce() + Send + 'static) -> PanicArm {
        *ARMED.lock().unwrap_or_else(PoisonError::into_inner) = Some((at, Box::new(hook)));
        PanicArm
    }

    pub(crate) struct PanicArm;

    impl Drop for PanicArm {
        fn drop(&mut self) {
            *ARMED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    pub(super) fn hit(name: &str) {
        let hook = ARMED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|(at, _)| at.as_deref().is_none_or(|at| at == name))
            .map(|(_, hook)| hook);
        if let Some(hook) = hook {
            hook();
            panic!("the armed probe leg panic");
        }
    }
}

/// Test seam: fail the probe or side-read fan-out's spawn for one named entry,
/// the arm its `Builder::spawn` `Err` already handles (thread exhaustion),
/// without needing the system's actual thread budget. RAII like [`probe_panic`]: an arm nothing
/// consumed is disarmed on drop, and the leg's sandbox serializes the tests
/// that drive it.
#[cfg(test)]
pub(crate) mod probe_spawn_fail {
    use std::sync::{Mutex, PoisonError};

    /// The entry whose next spawn fails; `None` when disarmed.
    static ARMED: Mutex<Option<String>> = Mutex::new(None);

    pub(crate) fn arm_at(name: &str) -> SpawnFailArm {
        *ARMED.lock().unwrap_or_else(PoisonError::into_inner) = Some(name.to_string());
        SpawnFailArm
    }

    pub(crate) struct SpawnFailArm;

    impl Drop for SpawnFailArm {
        fn drop(&mut self) {
            *ARMED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    /// Whether this entry's spawn fails: takes the arm when it names `name`.
    pub(super) fn hit(name: &str) -> bool {
        ARMED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|at| at.as_str() == name)
            .is_some()
    }
}

/// Record a refused setup token as the dead login it is, on the axis a
/// rejected api key takes ([`ThirdPartyBroken`] and its durable record), so
/// every walk, start, day claim and recovery path passes the account over and
/// the chain surfaces say why; any other outcome lifts it. Bound to the token's
/// digest, so a re-mint lifts it with no write here. The record lands under
/// the identity compare, the live mark and the rest while the epoch has not
/// moved since spawn: a re-mint in flight leaves nothing against the old
/// token after its forget. A refused token rests until it changes on disk,
/// the process restarts or another takes over fetching usage, or the probe is
/// switched off and on, since the rest lives in memory only; a manual refresh
/// retries it once. The cadence cannot revive it.
fn note_probe_verdict(
    state: &SchedulerState,
    entry: &ProbeEntry,
    dead: bool,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let fingerprint = entry.fingerprint();
    let marked = state
        .third_party_broken
        .lock()
        .is_ok_and(|m| m.contains_key(entry.name.as_str()));
    if !dead && !marked && !crate::profile_cache::auth_expired_matches(&entry.name, fingerprint) {
        return;
    }
    let disk = kick_section1(&entry.name, &entry.identity, timed_out, lease, || {
        if dead {
            crate::profile_cache::write_auth_expired(&entry.name, fingerprint);
        } else {
            crate::profile_cache::clear_auth_expired(&entry.name);
        }
    });
    let epoch = crate::usage::epoch_guard_if_current(
        &entry.name,
        crate::usage::Half::OAuth,
        entry.epoch_at_spawn,
    );
    if let (KickLanding::Matched, Some(_epoch)) = (disk, epoch) {
        update_third_party_broken(
            &state.third_party_broken,
            &entry.name,
            if dead {
                KeyVerdictUpdate::DeadKey
            } else {
                KeyVerdictUpdate::NotDeadKey
            },
            fingerprint,
        );
        if dead && let Ok(mut sup) = state.suppressed_auth_expired.lock() {
            sup.insert(entry.name.to_string(), fingerprint);
        }
    }
}

/// The pacing key for `wham/usage`. Its own host, so codex polls never
/// serialize behind the anthropic ones and vice versa.
const CODEX_USAGE_ORIGIN: &str = "chatgpt.com";

/// One codex poll's cadence entry: the epoch ms the poll landed plus whether
/// it got an answer. Every landing arm overwrites the entry, so the memo
/// holds the latest completed poll that landed under the current epoch and
/// lease; a poll that completes after its epoch moved or its lease lapsed
/// writes nothing and leaves an older entry standing. A poll left running
/// wrote nothing too, and its `late(FetchLeg::Codex)` mark is what holds the
/// side read off while it is out. A forget drops the entry, which holds
/// nothing.
struct CodexPolled {
    stamp: u64,
    /// `false` only for a poll that got no answer (`FetchError::Network`): a
    /// stall, a timeout, a refused connection, or a body cut off mid-read.
    /// Every other outcome is an answer and stamps `true`.
    answered: bool,
}

/// Per-profile pacing for the codex usage leg: the last poll's stamp plus
/// whether it got an answer. Its own map rather than `LastFetchedAt` because
/// that store feeds the claude countdown surfaces, which have no codex column
/// until the published-surface phase adds one.
static CODEX_POLLED_AT: RankedMutex<Option<HashMap<String, CodexPolled>>, rank::CodexPolled> =
    RankedMutex::new(None);

/// Drop `name` from the codex poll-cadence memo — `forget_memory`'s codex arm:
/// the new account polls promptly instead of waiting out the old account's
/// cadence slot.
pub(crate) fn forget_codex_polled(name: &str) {
    if let Ok(mut guard) = CODEX_POLLED_AT.lock()
        && let Some(seen) = guard.as_mut()
    {
        seen.remove(name);
    }
}

/// A banked-reset side read's cadence: one read per hour per account,
/// independent of the poll's own interval — the resets change on a human
/// timescale. The claude read costs the same `/usage` quota class; the codex
/// read costs one credit-list request per account per hour.
const RESETS_INTERVAL_MS: u64 = 60 * 60 * 1000;

/// Per-scheduler cadence memo for a banked-reset side read: epoch ms
/// of each account's last read attempt (the tick's `now`), the names a fresh
/// landing marked due for a window that crossed to 100% or fell before its
/// reset (the claude leg's marks alone: the codex leg reads hourly), and, for
/// an account whose last read was refused (a 429, a 5xx, no answer), the epoch
/// ms its retry falls due beside its count of 429s since the last landed
/// read, hour-keeping failure or forget, which picks the rung of the poll's
/// deferral ladder. One shape, one rank per leg: the claude leg's under
/// [`rank::ClaudeResets`], the codex leg's under [`rank::CodexResets`]. A
/// plain struct built empty, as `weekly_reset_kicks` is a plain set.
pub(crate) struct ResetsMemo {
    last_read_at: HashMap<String, u64>,
    due: HashSet<String>,
    retry: HashMap<String, (u64, u32)>,
}

impl ResetsMemo {
    fn new() -> Self {
        Self {
            last_read_at: HashMap::new(),
            due: HashSet::new(),
            retry: HashMap::new(),
        }
    }

    /// Drop `name` — `clear_memory`'s OAuth and codex arms and the rename
    /// path. A re-login removes the account's reading with `forget_disk`, so
    /// the next pass reads at once; a rename carries the reading to the new
    /// name, whose seed dates the hour there. A pending retry and its rung go
    /// too.
    pub(crate) fn forget(&mut self, name: &str) {
        self.last_read_at.remove(name);
        self.due.remove(name);
        self.retry.remove(name);
    }
}

/// A side read's cadence memo, one per scheduler. A standalone leaf like
/// [`CODEX_POLLED_AT`]: taken on the tick's thread by the leg, and by the
/// forget paths and the landing's transition detector, never by a read's
/// worker, so the rank (`ClaudeResets` or `CodexResets`) keeps it above every
/// store any of those nests with.
pub(crate) type ClaudeResetsMemoLock = Arc<RankedMutex<ResetsMemo, rank::ClaudeResets>>;
pub(crate) type CodexResetsMemoLock = Arc<RankedMutex<ResetsMemo, rank::CodexResets>>;

/// A fresh, empty memo: every `SchedulerState` constructor builds its own, so
/// two schedulers sharing one process each run their own hour.
pub(crate) fn new_claude_resets_memo() -> ClaudeResetsMemoLock {
    Arc::new(RankedMutex::new(ResetsMemo::new()))
}

/// The codex twin of [`new_claude_resets_memo`].
pub(crate) fn new_codex_resets_memo() -> CodexResetsMemoLock {
    Arc::new(RankedMutex::new(ResetsMemo::new()))
}

/// Whether any usage window crossed from under 100% in `prev` to 100% or more
/// in `fresh` — the signal that brings the side read forward once, inside the
/// hour. A window absent in `prev` is not a crossing: nothing is known about
/// what it read before. Matched by label, so a reordered or per-model window
/// set still pairs.
fn window_crossed_full(prev: Option<&UsageInfo>, fresh: &UsageInfo) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    let previous: HashMap<&str, f64> = prev
        .windows()
        .into_iter()
        .map(|(label, w)| (label, w.utilization))
        .collect();
    fresh.windows().into_iter().any(|(label, w)| {
        w.utilization >= 100.0 && previous.get(label).is_some_and(|before| *before < 100.0)
    })
}

/// Whether any usage window's utilization fell between `prev` and `fresh`
/// while the PREVIOUS window's own reset still lies ahead of `now_secs`: the
/// signal of a reset spent outside the side read's own hour (Claude Code, or
/// a spend whose re-read failed), so it brings the side read forward once,
/// inside the hour, like a crossing to 100%. A window absent in `prev` is not
/// a fall: nothing is known about what it read before. A fall whose previous
/// window's reset already passed, or names no reset to parse, is the reset
/// itself, not a spend. Matched by label, like [`window_crossed_full`], and
/// judged on the previous window's stamp: a spend moves the fresh window's
/// `resets_at`, so only the previous reading still bounds the fall.
fn window_fell_before_its_reset(
    prev: Option<&UsageInfo>,
    fresh: &UsageInfo,
    now_secs: i64,
) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    let previous: HashMap<&str, &UsageWindow> = prev.windows().into_iter().collect();
    fresh.windows().into_iter().any(|(label, w)| {
        previous.get(label).is_some_and(|before| {
            w.utilization < before.utilization
                && before
                    .resets_at
                    .as_deref()
                    .and_then(iso_to_epoch_secs)
                    .is_some_and(|resets_at| now_secs < resets_at)
        })
    })
}

/// Test seam for the seed's window: runs once for `name` between the seed's
/// file read and the memo apply, posing a forget landing in between.
#[cfg(test)]
type ClaudeResetsSeedApplyHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
static CLAUDE_RESETS_SEED_APPLY_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, ClaudeResetsSeedApplyHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn set_claude_resets_seed_apply_hook<F: Fn() + Send + Sync + 'static>(
    name: &str,
    hook: F,
) {
    CLAUDE_RESETS_SEED_APPLY_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(name.to_string(), Arc::new(hook));
}

#[cfg(test)]
fn run_claude_resets_seed_apply_hook(name: &str) {
    let hook = CLAUDE_RESETS_SEED_APPLY_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(name);
    if let Some(hook) = hook {
        hook();
    }
}

/// Test seam: clear every seed-apply hook, so a failing assertion cannot leave
/// one installed for the next test. Called from `HomeSandbox::drop`.
#[cfg(test)]
pub(crate) fn clear_claude_resets_seed_apply_hooks_for_test() {
    CLAUDE_RESETS_SEED_APPLY_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// One pass of the claude banked-reset side read on the real clock:
/// [`claude_resets_tick_at`] at `now_ms()`, sharing the tick's `timed_out`
/// flag and reading one account. Runs from [`tick`] after the OAuth fan-out,
/// its landings and the switch scans, so the lease holder alone reads (like
/// every leg there), a due mark a landing set in the same tick is read in it,
/// and the scans never wait behind the read.
pub(crate) fn claude_resets_tick(
    state: &SchedulerState,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    claude_resets_tick_flagged(state, now_ms(), timed_out, Some(1), lease);
}

/// One pass of the claude banked-reset side read at virtual time `now` (epoch
/// ms). `now` is the ONLY clock the hourly gate reads, so a test drives the
/// cadence without touching the wall clock; the file's `fetched_at` stamp is
/// the real clock at the response, as the poll's own stamp is.
///
/// Each claude OAuth account the poll would poll gets one GET of the side
/// read an hour, and once more inside the hour when a fresh landing marked it
/// due (a window crossed to 100% or fell before its reset). A successful read
/// lands the usable count, the banked total, every grant it listed, and the
/// read's stamp in the account's own `limit_resets.json`. A failure
/// writes nothing, says so in one line and still stamps the memo: a refusal
/// (a 429, a 5xx, no answer) retries on the poll's deferral ladder, honouring
/// the server's Retry-After, while a 401, any other status or a body clauth
/// cannot read keeps the hour, so a broken account is not re-read every tick
/// (the codex leg's rule). Each read runs on its own worker, and one
/// still out at the tick fetch deadline, or one that never ran, counts as a
/// failure: it is left running, its late answer lands nothing, and its
/// account gets no second read until it exits.
#[cfg(test)]
pub(crate) fn claude_resets_tick_at(state: &SchedulerState, now: u64) {
    claude_resets_tick_flagged(state, now, None, None, None);
}

/// [`claude_resets_tick_at`] sharing the tick's `timed_out` flag and, when
/// `limit` is set, reading at most that many due accounts: the write's flock
/// hold is a landing hold, so once any hold of the tick has timed out it skips
/// without waiting, and a peer's flock hold stalls the tick once. Everything
/// but the read stays on this thread: a worker past its deadline must have
/// nothing left to land. `lease` is the tick's ticket, re-checked inside the
/// write's hold: a read that lost the lease on the wire writes no file and
/// leaves the hour unstamped for the next holder.
fn claude_resets_tick_flagged(
    state: &SchedulerState,
    now: u64,
    timed_out: Option<&AtomicBool>,
    limit: Option<usize>,
    lease: Option<LeaseTicket<'_>>,
) {
    // Snapshot each eligible account's token under the status and config
    // locks, along with the names the memo holds no hour for. Config is a
    // contended lock and a due-marking landing takes the memo, so neither is held
    // across the seed's file reads: the names come out under the locks, the
    // files are read with none held, and the apply runs under the epoch guard
    // and the memo. The epochs are captured after the config guard drops,
    // keeping Epoch off the contended Config lock; the flock's identity
    // compare still rejects an old token paired with a post-forget epoch on
    // any re-login.
    let (candidates, seed_names): (Vec<(ProfileName, String)>, Vec<ProfileName>) = {
        // UsageStatus ranks below Config, so it is taken first; only the
        // deferral set is needed, so the guard is released before the walk. A
        // 429's Retry-After defers the poll's own endpoint, which the side
        // read shares: an account inside it is left alone and unstamped, so
        // it reads once the deferral clears.
        let rate_limited: HashSet<String> = state
            .status
            .lock()
            .map(|s| {
                s.iter()
                    .filter(|(_, st)| matches!(st, FetchStatus::RateLimited))
                    .map(|(n, _)| n.clone())
                    .collect()
            })
            .unwrap_or_default();
        // A read left running owns the account's next one, and leaves here
        // rather than at the limit below, so it never takes the pass's read.
        // A poll left running holds the same token against the same host, and
        // a token spend is replacing it, so the account waits unstamped, as
        // under a deferral.
        // Poison fails safe to skipping the leg, as the other partitions do.
        let held_off: HashSet<String> = match state.activity.lock() {
            Ok(activity) => activity
                .iter()
                .filter(|(_, s)| {
                    s.late(FetchLeg::ClaudeResets) || holds_off_fetch(s, FetchLeg::OAuth)
                })
                .map(|(n, _)| n.clone())
                .collect(),
            Err(_) => return,
        };
        let Ok(config) = state.config.lock() else {
            return;
        };
        let mut candidates: Vec<(ProfileName, String)> = Vec::new();
        for p in config
            .enabled_profiles()
            .filter(|p| !config.is_auth_broken(&p.name))
        {
            let Some(oauth) = usage_poll_pair(p) else {
                continue;
            };
            if oauth.access_token.is_empty()
                || rate_limited.contains(p.name.as_str())
                || held_off.contains(p.name.as_str())
            {
                continue;
            }
            candidates.push((p.name.clone(), oauth.access_token.clone()));
        }
        drop(config);
        let Ok(memo) = state.claude_resets_memo.lock() else {
            return;
        };
        let seed_names = candidates
            .iter()
            .filter(|(name, _)| !memo.last_read_at.contains_key(name.as_str()))
            .map(|(name, _)| name.clone())
            .collect();
        (candidates, seed_names)
    };
    if candidates.is_empty() {
        return;
    }
    let candidates: Vec<(ProfileName, String, u64)> = {
        let epoch = crate::usage::epoch_guard();
        candidates
            .into_iter()
            .map(|(name, access_token)| {
                let epoch_at_spawn = epoch
                    .get(&(name.to_string(), crate::usage::Half::OAuth))
                    .copied()
                    .unwrap_or(0);
                (name, access_token, epoch_at_spawn)
            })
            .collect()
    };

    // A reading an earlier lease holder landed dates the hour, as the startup
    // usage seed dates the poll's cadence, so a fresh daemon or TUI keeps that
    // hour instead of reading every account again on its first pass. A
    // missing, unreadable or stamp-less file, or a stamp from the future,
    // reads on this pass.
    let seeds: HashMap<String, u64> = seed_names
        .iter()
        .filter_map(|name| {
            let at = load_profile_cache::<LimitResets>(name, LIMIT_RESETS_FILE)
                .and_then(|r| r.fetched_at)
                .filter(|at| *at <= now)?;
            Some((name.to_string(), at))
        })
        .collect();

    #[cfg(test)]
    for name in &seed_names {
        run_claude_resets_seed_apply_hook(name.as_str());
    }

    // The due set under the epoch guard and the memo: a cadence entry another
    // path set since the snapshot wins over the file's stamp, while a name the
    // snapshot found without an entry takes its hour from its reading — unless
    // its epoch moved since the snapshot, when a forget has already dropped
    // what that reading belonged to and the name waits for the next pass under
    // the login it holds now. A due mark a landing set still forces the read.
    let due: Vec<(ProfileName, String, u64)> = {
        let epoch = crate::usage::epoch_guard();
        let Ok(mut guard) = state.claude_resets_memo.lock() else {
            return;
        };
        let memo = &mut *guard;
        let mut due: Vec<(ProfileName, String, u64)> = candidates
            .into_iter()
            .filter_map(|(name, access_token, epoch_at_spawn)| {
                let last = match memo.last_read_at.get(name.as_str()).copied() {
                    Some(at) => Some(at),
                    None => {
                        // A moved epoch means a forget has already dropped what
                        // the reading belonged to: no read under the old login
                        // and no stamp, so the next pass reads under the new
                        // one.
                        if epoch
                            .get(&(name.to_string(), crate::usage::Half::OAuth))
                            .copied()
                            .unwrap_or(0)
                            != epoch_at_spawn
                        {
                            return None;
                        }
                        let at = seeds.get(name.as_str()).copied();
                        if let Some(at) = at {
                            memo.last_read_at.insert(name.to_string(), at);
                        }
                        at
                    }
                };
                let due_now = memo.due.contains(name.as_str())
                    || memo
                        .retry
                        .get(name.as_str())
                        .is_some_and(|(retry_at, _)| now >= *retry_at)
                    || last.is_none_or(|last| now.saturating_sub(last) >= RESETS_INTERVAL_MS);
                due_now.then_some((name, access_token, epoch_at_spawn))
            })
            .collect();
        // A due mark leads, then the account whose hour ran out first: a tick
        // reads one account, and a due-marked landing's read must not wait
        // behind the hourly ones.
        let hour_of = |name: &ProfileName| memo.last_read_at.get(name.as_str()).copied();
        due.sort_by(|a, b| {
            let a_marked = memo.due.contains(a.0.as_str());
            let b_marked = memo.due.contains(b.0.as_str());
            b_marked
                .cmp(&a_marked)
                .then_with(|| hour_of(&a.0).cmp(&hour_of(&b.0)))
                .then_with(|| a.0.as_str().cmp(b.0.as_str()))
        });
        if let Some(limit) = limit {
            due.truncate(limit);
        }
        due
    };
    if due.is_empty() {
        return;
    }
    let url = claude_reset::read_url_from_endpoint(usage_endpoint().as_ref());
    let (tx, rx) = std::sync::mpsc::channel::<(usize, ClaudeResetsRead)>();
    let mut workers = Vec::with_capacity(due.len());
    for (name, access_token, epoch_at_spawn) in due {
        // The identity the snapshotted token came from, captured beside the
        // token it sends: the write below compares the stored login against
        // it, as the codex leg and the poll's landing do.
        let identity = crate::usage::spawn_oauth_identity(&name, &access_token);
        let ticket = WorkerTicket::new(FetchLeg::ClaudeResets.key(name.clone()), epoch_at_spawn);
        let index = workers.len();
        let tx = tx.clone();
        let url = url.clone();
        #[cfg(test)]
        let spawn_fails = probe_spawn_fail::hit(name.as_str());
        #[cfg(not(test))]
        let spawn_fails = false;
        let spawned = if spawn_fails {
            Err(std::io::Error::other("armed resets spawn failure"))
        } else {
            let exit = WorkerExit::new(&ticket, &state.activity);
            std::thread::Builder::new()
                .name("clauth-usage-fetch".to_string())
                .spawn(move || {
                    let exit = exit;
                    exit.watch_request_slots();
                    #[cfg(test)]
                    probe_panic::hit(name.as_str());
                    await_request_slot(ANTHROPIC_ORIGIN);
                    let read = claude_reset::read_status_hinted_at(&url, &access_token);
                    // A drain that stopped waiting on this worker drops this
                    // send; harmless. A panicking worker never reaches here.
                    let _ = tx.send((
                        index,
                        ClaudeResetsRead {
                            name,
                            epoch_at_spawn,
                            identity,
                            read,
                        },
                    ));
                    drop(exit);
                })
        };
        match spawned {
            Ok(handle) => workers.push(FanoutWorker { ticket, handle }),
            Err(e) => {
                let name = &ticket.key.name;
                stamp_resets_attempt(
                    state,
                    &state.claude_resets_memo,
                    name,
                    crate::usage::Half::OAuth,
                    epoch_at_spawn,
                    now,
                );
                logline!("clauth: '{name}': the limit reset read could not start: {e}");
            }
        }
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    for outcome in drain_completions(&rx, &workers, &state.activity) {
        let ClaudeResetsRead {
            name,
            epoch_at_spawn,
            identity,
            read,
        } = outcome;
        // The read can outlive the login it was launched under: a re-login's
        // `clear_memory` (or a rename) bumps the epoch and drops the memo while
        // it is in flight. A moved name lands neither the old login's count in
        // the account's file nor this attempt's stamp in the memo, so what the
        // forget cleared stays cleared and the account reads under the new
        // login on the next pass.
        let Some(epoch) =
            crate::usage::epoch_guard_if_current(&name, crate::usage::Half::OAuth, epoch_at_spawn)
        else {
            continue;
        };
        drop(epoch);
        // Residual, as at the landing and the kick: a forget in the window
        // between this check and the write lands the old count; a re-login on
        // disk still fails the identity compare below.
        let status = match read {
            Ok(status) => status,
            Err((err, retry_after)) => {
                // Stamped whatever the lease says, as every failure is; only
                // the holder says so, and only once the stamp names the gap.
                let next = ResetsNext::after_failure(&err, retry_after);
                if let Some(gap_ms) = stamp_resets(
                    state,
                    &state.claude_resets_memo,
                    &name,
                    crate::usage::Half::OAuth,
                    epoch_at_spawn,
                    now,
                    &next,
                ) && lease_is_current(lease)
                {
                    log_resets_failure(&name, &err, &next, gap_ms);
                }
                continue;
            }
        };
        let reading = claude_reset::status_reading(&status);
        // A login another process installed (a CLI `clauth login`) moves
        // no epoch here, so the write and the stamp are gated on the
        // stored identity under the state flock: a readable moved login
        // keeps its own (absent) reading and reads on the next pass under
        // the reload's memo drop, instead of the old login's count
        // re-creating the file under a fresh hour. An unreadable store or
        // a flock timeout lands no reading either, but the reload never
        // forgets an unreadable half, so the stamp keeps such an attempt
        // an hour away instead of a request-spacing pass.
        let landed = crate::lock::with_state_lock_flag(timed_out, |_held| {
            if !lease_is_current(lease) {
                return Ok::<(bool, bool), anyhow::Error>((false, false));
            }
            let (disk, unreadable) = crate::usage::read_oauth_for_compare(&name);
            let ok = !unreadable && !crate::usage::oauth_changed(&identity, &disk);
            if ok {
                write_profile_cache_for(Harness::Claude, &name, LIMIT_RESETS_FILE, &reading);
            }
            Ok::<(bool, bool), anyhow::Error>((ok, unreadable))
        });
        if matches!(landed, Ok((false, false))) {
            continue;
        }
        stamp_resets_attempt(
            state,
            &state.claude_resets_memo,
            &name,
            crate::usage::Half::OAuth,
            epoch_at_spawn,
            now,
        );
    }

    // Reap the workers. A left-running worker's outcome is dropped and a
    // panicked worker sent none, so this is the only site left to date its
    // attempt. It owns no status, mark or countdown, so that and its line are
    // all the reap does; dropping a left-running worker's handle detaches it.
    for worker in workers {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            stamp_resets_attempt(
                state,
                &state.claude_resets_memo,
                name,
                crate::usage::Half::OAuth,
                worker.ticket.epoch_at_spawn,
                now,
            );
            if lease_is_current(lease) {
                log_resets_left_running(name);
            }
        } else if worker.handle.join().is_err() {
            stamp_resets_attempt(
                state,
                &state.claude_resets_memo,
                name,
                crate::usage::Half::OAuth,
                worker.ticket.epoch_at_spawn,
                now,
            );
            logline!("clauth: '{name}': the limit reset read stopped before it answered");
        }
    }
}

/// One side read's answer plus the spawn-time captures its landing compares,
/// sent on the leg's completion channel.
struct ClaudeResetsRead {
    name: ProfileName,
    epoch_at_spawn: u64,
    identity: crate::usage::OAuthIdentity,
    read: Result<claude_reset::ResetStatus, (claude_reset::ResetCallError, Option<Duration>)>,
}

/// How a side-read attempt sets its account's next read.
enum ResetsNext {
    /// The full hour: a landing, a rejected or unreadable answer, and a read
    /// that never started, panicked or was left running.
    Hour,
    /// A refusal (a 429, a 5xx, no answer) is no broken account: the retry
    /// rides the poll's own deferral ladder, honouring the server's hint.
    /// `climbs` is set for a 429 alone, which moves the account up a rung, as
    /// only a 429 moves the poll's (`update_streaks`).
    Ladder {
        retry_after: Option<Duration>,
        climbs: bool,
    },
}

impl ResetsNext {
    /// The next read a failed side read gets: a 429, a 5xx or no answer is a
    /// refusal; a 401, any other status and a body clauth cannot read keep
    /// the hour.
    fn after_failure(err: &claude_reset::ResetCallError, retry_after: Option<Duration>) -> Self {
        use claude_reset::ResetCallError;
        match err {
            ResetCallError::Status(429) => Self::Ladder {
                retry_after,
                climbs: true,
            },
            ResetCallError::Status(500..=599) | ResetCallError::Transport => Self::Ladder {
                retry_after,
                climbs: false,
            },
            ResetCallError::Unauthorized | ResetCallError::Status(_) | ResetCallError::Parse => {
                Self::Hour
            }
        }
    }
}

/// Date a side-read attempt that keeps the hour: [`stamp_resets`] with
/// [`ResetsNext::Hour`]. Shared by both legs: `memo` names the leg's own, and
/// `half` the epoch the landing gated on.
fn stamp_resets_attempt<R: crate::lockorder::Rank>(
    state: &SchedulerState,
    memo: &RankedMutex<ResetsMemo, R>,
    name: &ProfileName,
    half: crate::usage::Half,
    epoch_at_spawn: u64,
    now: u64,
) {
    let _ = stamp_resets(
        state,
        memo,
        name,
        half,
        epoch_at_spawn,
        now,
        &ResetsNext::Hour,
    );
}

/// Date a side-read attempt and set its account's next read; returns the gap
/// to it (ms). The memo stamps on success and every failure, and the attempt
/// consumes the due mark either way: the trigger fired, and the next read now
/// runs from it. [`ResetsNext::Ladder`] sets the retry `interval +`
/// [`next_slot_deferral`] out, the slot math the poll's own landing uses, on
/// the rung its 429s have climbed: a 5xx or no answer retries on
/// the rung as it stands and leaves the count alone. Anything else drops the
/// retry, so the next refusal starts on the first rung. Epoch-gated here, past
/// the read and any flock wait, so a forget that landed meanwhile leaves the
/// name unstamped (`None`), as the landing's pre-check does. Shared by both
/// legs: `memo` names the leg's own, and `half` the epoch the landing gated
/// on.
fn stamp_resets<R: crate::lockorder::Rank>(
    state: &SchedulerState,
    memo: &RankedMutex<ResetsMemo, R>,
    name: &ProfileName,
    half: crate::usage::Half,
    epoch_at_spawn: u64,
    now: u64,
    next: &ResetsNext,
) -> Option<u64> {
    let _epoch = crate::usage::epoch_guard_if_current(name, half, epoch_at_spawn)?;
    let mut guard = memo.lock().ok()?;
    let memo = &mut *guard;
    memo.due.remove(name.as_str());
    memo.last_read_at.insert(name.to_string(), now);
    match next {
        ResetsNext::Hour => {
            memo.retry.remove(name.as_str());
            Some(RESETS_INTERVAL_MS)
        }
        ResetsNext::Ladder {
            retry_after,
            climbs,
        } => {
            let streak = memo
                .retry
                .get(name.as_str())
                .map_or(0, |(_, streak)| *streak)
                .saturating_add(u32::from(*climbs));
            let interval_ms = state.refresh_interval.load(Ordering::Relaxed);
            let gap_ms = interval_ms.saturating_add(
                next_slot_deferral(true, *retry_after, streak, interval_ms, false).as_millis(),
            );
            memo.retry
                .insert(name.to_string(), (now.saturating_add(gap_ms), streak));
            Some(gap_ms)
        }
    }
}

/// One pass of the codex banked-reset side read on the real clock: the twin of
/// [`claude_resets_tick`] on the codex roster, at `now_ms()`, sharing the
/// tick's `timed_out` flag and reading one account. Runs from [`tick`] right
/// after the claude read, so the lease holder alone reads (like every leg
/// there), and the codex rail and the `use a limit reset` item show a codex
/// account's credits without a `clauth limit-reset` listing first.
pub(crate) fn codex_resets_tick(
    state: &SchedulerState,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    codex_resets_tick_flagged(state, now_ms(), timed_out, Some(1), lease);
}

/// One pass of the codex banked-reset side read at virtual time `now` (epoch
/// ms). `now` is the ONLY clock the hourly gate reads, as in the claude leg;
/// the file's `fetched_at` stamp is the real clock at the response, as the
/// poll's own stamp is.
///
/// Each codex roster account with a usable stored login gets one GET of the
/// credit list an hour, and nothing brings a read forward inside the hour (the
/// codex list has no usage windows to watch). A successful read lands every
/// credit the list names, the usable count and the read's stamp in the
/// account's own `limit_resets.json`, through the CLI's own lander. A failure
/// writes nothing, says so in one line and still stamps the memo: a refusal
/// (a 429, a 5xx, no answer) retries on the poll's deferral ladder, honouring
/// the server's Retry-After, while a 401, any other status or a body clauth
/// cannot read keeps the hour, so a broken account is not re-read every tick
/// (the claude leg's rule). Each read runs on its own worker, and one still
/// out at the tick fetch deadline, or one that never ran, counts as a failure:
/// it is left running, its late answer lands nothing, and its account gets no
/// second read until it exits.
#[cfg(test)]
pub(crate) fn codex_resets_tick_at(state: &SchedulerState, now: u64) {
    codex_resets_tick_flagged(state, now, None, None, None);
}

/// [`codex_resets_tick_at`] sharing the tick's `timed_out` flag and, when
/// `limit` is set, reading at most that many due accounts: the write's flock
/// hold is a landing hold, so once any hold of the tick has timed out it skips
/// without waiting, and a peer's flock hold stalls the tick once. An account
/// whose latest codex poll got no answer is skipped unstamped until a later
/// poll answers. Everything
/// but the read stays on this thread: a worker past its deadline must have
/// nothing left to land. `lease` is the tick's ticket: a read that lost the
/// lease on the wire writes no file and leaves the hour unstamped for the next
/// holder, whose own memo is empty anyway.
fn codex_resets_tick_flagged(
    state: &SchedulerState,
    now: u64,
    timed_out: Option<&AtomicBool>,
    limit: Option<usize>,
    lease: Option<LeaseTicket<'_>>,
) {
    let Ok(codex) = crate::codex_profiles::CodexState::load() else {
        return;
    };
    if codex.profiles().is_empty() {
        return;
    }
    // Hold-off sets first, the claude leg's shape: a read left running owns
    // the account's next one, a codex poll left running holds the same token
    // against the same host, and a poll whose latest completed outcome was no
    // answer would be re-hit by the read's own request, so all three wait
    // unstamped and read once their hold clears. The due set is computed
    // BEFORE the login snapshot: only a name whose hour is actually due pays
    // the preconditions' auth and quarantine reads below, so a tick whose
    // accounts all sit inside their hour reads nothing. Poison fails safe to
    // skipping the leg, as the other partitions do.
    let candidates: Vec<(ProfileName, crate::limit_reset::CodexLogin, u64)> = {
        // The poll's own cadence memo: every poll that lands under the
        // current epoch and lease overwrites the entry, so `answered: false`
        // reads as "the latest poll that landed got no answer" and clears
        // once a later poll lands; a poll discarded after its epoch moved or
        // its lease lapsed writes nothing and leaves an older entry standing.
        // A poll left running wrote nothing; its `late` mark is in `held_off`
        // below. A name with no entry (a forget, a fresh start) holds
        // nothing.
        let no_answer: HashSet<String> = match CODEX_POLLED_AT.lock() {
            Ok(guard) => guard
                .as_ref()
                .into_iter()
                .flat_map(|seen| seen.iter())
                .filter(|(_, poll)| !poll.answered)
                .map(|(n, _)| n.clone())
                .collect(),
            Err(_) => return,
        };
        let held_off: HashSet<String> = match state.activity.lock() {
            Ok(activity) => activity
                .iter()
                .filter(|(_, s)| {
                    s.late(FetchLeg::CodexResets) || holds_off_fetch(s, FetchLeg::Codex)
                })
                .map(|(n, _)| n.clone())
                .collect(),
            Err(_) => return,
        };
        let names: Vec<(ProfileName, u64)> = {
            let epoch = crate::usage::epoch_guard();
            codex
                .profiles()
                .iter()
                .filter(|name| {
                    !held_off.contains(name.as_str()) && !no_answer.contains(name.as_str())
                })
                .map(|name| {
                    let epoch_at_spawn = epoch
                        .get(&(name.to_string(), crate::usage::Half::Codex))
                        .copied()
                        .unwrap_or(0);
                    (name.clone(), epoch_at_spawn)
                })
                .collect()
        };
        // A reading an earlier lease holder landed dates the hour, as the
        // startup usage seed dates the poll's cadence, so a fresh daemon or
        // TUI keeps that hour instead of reading every account again on its
        // first pass. A missing, unreadable or stamp-less file, or a stamp
        // from the future, reads on this pass.
        let (with_entry, seed_names) = {
            let Ok(memo) = state.codex_resets_memo.lock() else {
                return;
            };
            let mut with_entry = Vec::new();
            let mut seed_names = Vec::new();
            for (name, epoch_at_spawn) in names {
                match memo.last_read_at.get(name.as_str()).copied() {
                    Some(at) => with_entry.push((name, epoch_at_spawn, at)),
                    None => seed_names.push((name, epoch_at_spawn)),
                }
            }
            (with_entry, seed_names)
        };
        let seeds: HashMap<String, u64> = seed_names
            .iter()
            .filter_map(|(name, _)| {
                let at = load_profile_cache::<LimitResets>(name, LIMIT_RESETS_FILE)
                    .and_then(|r| r.fetched_at)
                    .filter(|at| *at <= now)?;
                Some((name.to_string(), at))
            })
            .collect();
        // The due set under the epoch guard and the memo, the claude leg's
        // shape: a cadence entry another path set since the snapshot wins over
        // the file's stamp, while a name the snapshot found without an entry
        // takes its hour from its reading — unless its epoch moved since the
        // snapshot, when a forget has already dropped what that reading
        // belonged to and the name waits for the next pass under the login it
        // holds now. The account whose hour ran out first leads: a tick reads
        // one account, so the ordering decides which of two overdue accounts
        // reads this pass.
        let due: Vec<(ProfileName, u64)> = {
            let epoch = crate::usage::epoch_guard();
            let Ok(mut guard) = state.codex_resets_memo.lock() else {
                return;
            };
            let memo = &mut *guard;
            let mut due: Vec<(ProfileName, u64)> = with_entry
                .into_iter()
                .filter_map(|(name, epoch_at_spawn, last)| {
                    let due_now = memo.due.contains(name.as_str())
                        || memo
                            .retry
                            .get(name.as_str())
                            .is_some_and(|(retry_at, _)| now >= *retry_at)
                        || now.saturating_sub(last) >= RESETS_INTERVAL_MS;
                    due_now.then_some((name, epoch_at_spawn))
                })
                .collect();
            for (name, epoch_at_spawn) in seed_names {
                if epoch
                    .get(&(name.to_string(), crate::usage::Half::Codex))
                    .copied()
                    .unwrap_or(0)
                    != epoch_at_spawn
                {
                    continue;
                }
                let at = seeds.get(name.as_str()).copied();
                if let Some(at) = at {
                    memo.last_read_at.insert(name.to_string(), at);
                }
                let due_now = memo.due.contains(name.as_str())
                    || memo
                        .retry
                        .get(name.as_str())
                        .is_some_and(|(retry_at, _)| now >= *retry_at)
                    || at.is_none_or(|last| now.saturating_sub(last) >= RESETS_INTERVAL_MS);
                if due_now {
                    due.push((name, epoch_at_spawn));
                }
            }
            let hour_of = |name: &ProfileName| memo.last_read_at.get(name.as_str()).copied();
            due.sort_by(|a, b| {
                hour_of(&a.0)
                    .cmp(&hour_of(&b.0))
                    .then_with(|| a.0.as_str().cmp(b.0.as_str()))
            });
            due
        };
        // The login snapshot, only for due names and in due order, off the
        // same refusals the CLI's codex list path runs before any request: a
        // quarantined chain and a profile with no stored codex login are
        // skipped silently, as the claude leg skips a broken or pairless
        // account.
        let mut candidates: Vec<(ProfileName, crate::limit_reset::CodexLogin, u64)> = due
            .into_iter()
            .filter_map(|(name, epoch_at_spawn)| {
                let login = crate::limit_reset::codex_preconditions(name.as_str()).ok()?;
                Some((name, login, epoch_at_spawn))
            })
            .collect();
        if let Some(limit) = limit {
            candidates.truncate(limit);
        }
        candidates
    };
    if candidates.is_empty() {
        return;
    }
    // Resolved on THIS thread, once an account can actually fetch: the test
    // override is thread-local (a worker resolving it on its own thread would
    // miss it, and a test build panics without one), as the codex usage leg's
    // seam is. Production resolves the same static URL per worker.
    let url = crate::usage::codex_reset::reset_list_url();
    let (tx, rx) = std::sync::mpsc::channel::<(usize, CodexResetsRead)>();
    let mut workers = Vec::with_capacity(candidates.len());
    for (name, login, epoch_at_spawn) in candidates {
        let ticket = WorkerTicket::new(FetchLeg::CodexResets.key(name.clone()), epoch_at_spawn);
        let index = workers.len();
        let tx = tx.clone();
        let url = url.clone();
        #[cfg(test)]
        let spawn_fails = probe_spawn_fail::hit(name.as_str());
        #[cfg(not(test))]
        let spawn_fails = false;
        let spawned = if spawn_fails {
            Err(std::io::Error::other("armed codex resets spawn failure"))
        } else {
            let exit = WorkerExit::new(&ticket, &state.activity);
            std::thread::Builder::new()
                .name("clauth-usage-fetch".to_string())
                .spawn(move || {
                    let exit = exit;
                    exit.watch_request_slots();
                    #[cfg(test)]
                    probe_panic::hit(name.as_str());
                    await_request_slot(CODEX_USAGE_ORIGIN);
                    let read = crate::usage::codex_reset::list_reset_credits_hinted_at(
                        &url,
                        &login.access_token,
                        login.account_id.as_deref(),
                        login.fedramp,
                    );
                    // A drain that stopped waiting on this worker drops this
                    // send; harmless. A panicking worker never reaches here.
                    drop(tx.send((
                        index,
                        CodexResetsRead {
                            name,
                            epoch_at_spawn,
                            login,
                            read,
                        },
                    )));
                    drop(exit);
                })
        };
        match spawned {
            Ok(handle) => workers.push(FanoutWorker { ticket, handle }),
            Err(e) => {
                let name = &ticket.key.name;
                stamp_resets_attempt(
                    state,
                    &state.codex_resets_memo,
                    name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                    now,
                );
                logline!("clauth: '{name}': the codex reset list read could not start: {e}");
            }
        }
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    for outcome in drain_completions(&rx, &workers, &state.activity) {
        let CodexResetsRead {
            name,
            epoch_at_spawn,
            login,
            read,
        } = outcome;
        // The read can outlive the login it was launched under: a re-login's
        // `clear_memory` (or a rename) bumps the epoch and drops the memo while
        // it is in flight. A moved name lands neither the old login's list in
        // the account's file nor this attempt's stamp in the memo, so what the
        // forget cleared stays cleared and the account reads under the new
        // login on the next pass.
        let Some(epoch) =
            crate::usage::epoch_guard_if_current(&name, crate::usage::Half::Codex, epoch_at_spawn)
        else {
            continue;
        };
        drop(epoch);
        // Residual, as at the claude landing and the kick: a forget in the
        // window between this check and the write lands the old list; a
        // re-login on disk still fails the lander's account-id compare below.
        match read {
            Ok(credits) => {
                // The lander re-reads `auth.json` under the state flock: the
                // compare hook poses a login landing in that window.
                #[cfg(test)]
                run_codex_compare_hook(name.as_str());
                // A tick that already timed out a hold skips this flock wait,
                // and a lease lost on the wire writes no file and leaves the
                // hour unstamped, as the claude leg's in-hold checks do.
                if !lease_is_current(lease) {
                    continue;
                }
                if matches!(
                    crate::limit_reset::land_codex(name.as_str(), &login, &credits, timed_out),
                    crate::limit_reset::CodexLand::AccountMoved
                ) {
                    continue;
                }
                stamp_resets_attempt(
                    state,
                    &state.codex_resets_memo,
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                    now,
                );
            }
            Err((err, retry_after)) => {
                // Stamped whatever the lease says, as every failure is; only
                // the holder says so, and only once the stamp names the gap.
                let next = ResetsNext::after_failure(&err, retry_after);
                if let Some(gap_ms) = stamp_resets(
                    state,
                    &state.codex_resets_memo,
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                    now,
                    &next,
                ) && lease_is_current(lease)
                {
                    log_resets_failure(&name, &err, &next, gap_ms);
                }
                continue;
            }
        }
    }

    // Reap the workers, the claude leg's shape: a left-running worker's
    // outcome is dropped and a panicked worker sent none, so this is the only
    // site left to date its attempt. It owns no status, mark or countdown, so
    // that and its line are all the reap does; dropping a left-running
    // worker's handle detaches it.
    for worker in workers {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            stamp_resets_attempt(
                state,
                &state.codex_resets_memo,
                name,
                crate::usage::Half::Codex,
                worker.ticket.epoch_at_spawn,
                now,
            );
            if lease_is_current(lease) {
                log_resets_left_running(name);
            }
        } else if worker.handle.join().is_err() {
            stamp_resets_attempt(
                state,
                &state.codex_resets_memo,
                name,
                crate::usage::Half::Codex,
                worker.ticket.epoch_at_spawn,
                now,
            );
            logline!("clauth: '{name}': the codex reset list read stopped before it answered");
        }
    }
}

/// One codex side read's answer plus the spawn-time login its landing
/// compares, sent on the leg's completion channel.
struct CodexResetsRead {
    name: ProfileName,
    epoch_at_spawn: u64,
    login: crate::limit_reset::CodexLogin,
    read: Result<
        crate::usage::codex_reset::ResetCredits,
        (crate::usage::codex_reset::ResetCallError, Option<Duration>),
    >,
}

/// Codex accounts whose last poll answered 401. Their access token is stale, so
/// the standby leg force-refreshes them on its next pass — see
/// [`crate::codex_auth::kick_codex`], whose only production caller this is.
///
/// One poll per profile per refresh interval, and only for profiles that
/// actually hold a chain: an account clauth is not rotating between is not one
/// it needs a window reading for.
///
/// Readings land in the SHARED [`UsageStore`], keyed by profile name. That is
/// safe by construction rather than by convention: names are globally unique
/// across both state files (decision 2), and the claude chain walk only ever
/// indexes the map by ITS OWN members' names, so a codex entry is inert there
/// while every read-only surface (the Usage tab, the published feed) gets codex
/// for free.
#[cfg(test)]
fn codex_usage_tick(state: &SchedulerState) {
    codex_usage_tick_flagged(state, None, None)
}

/// [`codex_usage_tick`] with the tick's `timed_out` flag: once any landing or
/// kick hold of the tick has timed out, the later codex landing holds skip the
/// flock without waiting. Once the tick's `lease` ticket is spent, the leg
/// polls no further account, lands nothing and moves no codex slot.
fn codex_usage_tick_flagged(
    state: &SchedulerState,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let Ok(codex) = crate::codex_profiles::CodexState::load() else {
        return;
    };
    if codex.profiles().is_empty() {
        return;
    }
    let interval_ms = state.refresh_interval.load(Ordering::Relaxed);
    let now = now_ms();
    let due: Vec<ProfileName> = {
        let Ok(mut guard) = CODEX_POLLED_AT.lock() else {
            return;
        };
        let seen = guard.get_or_insert_with(HashMap::new);
        codex
            .profiles()
            .iter()
            .filter(|name| {
                seen.get(name.as_str())
                    .is_none_or(|poll| now.saturating_sub(poll.stamp) >= interval_ms)
            })
            .cloned()
            .collect()
    };
    // A worker the previous tick left running late owns the account's next
    // poll: it stamped no cadence, so the name is due again, but no second
    // worker starts beside it. Poison fails safe to skipping the leg, as the
    // other partitions do.
    let due: Vec<ProfileName> = match state.activity.lock() {
        Ok(activity) => due
            .into_iter()
            .filter(|name| {
                !activity
                    .get(name.as_str())
                    .is_some_and(|s| s.late(FetchLeg::Codex))
            })
            .collect(),
        Err(_) => return,
    };
    if due.is_empty() {
        return;
    }

    let (tx, rx) = std::sync::mpsc::channel::<(usize, CodexOutcome)>();
    let mut workers = Vec::with_capacity(due.len());
    for name in due {
        // A ticket spent between two spawns breaks the loop, not the leg:
        // the workers already out still reach the drain below, which skips
        // each landing under the spent ticket and abandons a hung one, so
        // the late count holds a second worker off on the re-take.
        if !lease_is_current(lease) {
            break;
        }
        // Spawn-side captures, on the tick thread: the epoch BEFORE
        // `read_store_auth` — a codex login landing between the store read and
        // the epoch read must still read as "moved" in section 2, never as an
        // unmoved epoch under the old credential — and the identity from the
        // SAME `auth.json` read that supplied the token it sends. The chain
        // comes from the profile store, never a session home: the store is the
        // one physical carrier, and this leg holds no rotation guard because it
        // only READS.
        let epoch_at_spawn = crate::usage::epoch_value(&name, crate::usage::Half::Codex);
        let Some(auth) = crate::codex_auth::read_store_auth(name.as_str()) else {
            continue;
        };
        let Some(token) = auth.access_token().map(str::to_owned) else {
            continue;
        };
        let identity = auth.account_id().map(str::to_string);
        let fedramp = auth.is_fedramp();
        // Resolved on THIS thread, once this account can actually fetch: the
        // test override is thread-local (a worker resolving it on its own
        // thread would miss it, and a test build panics without one), and a
        // due name with no stored token must not reach the seam at all.
        // Production resolves the same static URL per worker.
        let url = crate::usage::codex_usage_url_owned();
        let ticket = WorkerTicket::new(FetchLeg::Codex.key(name.clone()), epoch_at_spawn);
        let exit = WorkerExit::new(&ticket, &state.activity);
        let index = workers.len();
        let tx = tx.clone();
        let worker_name = name.clone();
        let spawned = std::thread::Builder::new()
            .name("clauth-usage-fetch".to_string())
            .spawn(move || {
                let exit = exit;
                exit.watch_request_slots();
                await_request_slot(CODEX_USAGE_ORIGIN);
                let result = crate::usage::fetch_codex_usage_at(
                    &url,
                    &token,
                    identity.as_deref(),
                    fedramp,
                    now_epoch_secs(),
                );
                // A drain that stopped waiting on this worker drops this send;
                // harmless. A panicking worker never reaches here.
                let _ = tx.send((
                    index,
                    CodexOutcome {
                        name: worker_name,
                        epoch_at_spawn,
                        identity,
                        result,
                    },
                ));
                drop(exit);
            });
        match spawned {
            Ok(handle) => workers.push(FanoutWorker { ticket, handle }),
            Err(e) => {
                strand_codex(state, &name, epoch_at_spawn, lease);
                logline!("clauth: '{name}': the codex usage fetch could not start: {e}");
            }
        }
        #[cfg(test)]
        tick_seam_reached(TickSeam::AfterCodexSpawn);
    }
    // Drop the spare sender so the drain's wait ends once every worker's clone
    // is gone (a panicked worker drops its clone on unwind).
    drop(tx);

    for outcome in drain_completions(&rx, &workers, &state.activity) {
        let CodexOutcome {
            name,
            epoch_at_spawn,
            identity,
            result,
        } = outcome;
        // The fetch is in the worker; the ticket re-check that followed it
        // in the serial leg lives here, before any landing or cadence write.
        if !lease_is_current(lease) {
            continue;
        }
        match result {
            Ok(mut info) => {
                // The age clock: only a live poll re-ages the body, so the
                // stamp reads `now_ms()` at the write — the poll's own moment,
                // not the tick's start — mirroring the OAuth leg's
                // `info.fetched_at = Some(now.as_millis())`.
                info.fetched_at = Some(crate::usage::now_ms());
                crate::codex_auth::kick_reset(name.as_str());
                #[cfg(test)]
                run_codex_compare_hook(name.as_str());
                // Section 1: re-read `auth.json` under the flock and write the
                // shared cache only while the captured account id still matches.
                let held = crate::lock::with_state_lock_flag(timed_out, |_held| {
                    if !lease_is_current(lease) {
                        return Ok(None);
                    }
                    let (disk, unreadable) = crate::usage::read_codex_for_compare(&name);
                    let ok = !unreadable && disk == identity;
                    if ok {
                        write_profile_cache_for(Harness::Codex, &name, USAGE_CACHE_FILE, &info);
                    }
                    Ok::<Option<bool>, anyhow::Error>(Some(ok))
                });
                let matched = match held {
                    Ok(Some(ok)) => ok,
                    Ok(None) => continue,
                    Err(_) => false,
                };
                // Defence in depth: the cache write above ran under the hold's
                // own check; this one only stops the section-2 memory writes,
                // which a stand-down tick rehydrates.
                if !lease_is_current(lease) {
                    continue;
                }
                // Section 2: the poll memo (cadence) and the store/status writes,
                // gated on the epoch not having moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if let Ok(mut guard) = CODEX_POLLED_AT.lock() {
                    guard.get_or_insert_with(HashMap::new).insert(
                        name.to_string(),
                        CodexPolled {
                            stamp: now,
                            answered: true,
                        },
                    );
                }
                if matched {
                    if let Ok(mut store) = state.store.lock() {
                        store.insert(name.to_string(), info);
                    }
                    if let Ok(mut st) = state.status.lock() {
                        st.insert(name.to_string(), FetchStatus::Fresh);
                    }
                }
            }
            // The token is stale, not the account: queue ONE forced refresh for
            // the standby leg and leave the last good reading in place, so a
            // transient 401 never reads as "this account has no headroom".
            Err(FetchError::Status(401)) => {
                crate::codex_auth::kick_codex(name.as_str());
                // Cadence still stamps, only while the epoch has not moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if let Ok(mut guard) = CODEX_POLLED_AT.lock() {
                    guard.get_or_insert_with(HashMap::new).insert(
                        name.to_string(),
                        CodexPolled {
                            stamp: now,
                            answered: true,
                        },
                    );
                }
            }
            // No answer (a stall, a timeout, a refused connection, or a body
            // cut off mid-read) is the one outcome the reset side read must
            // not re-hit with its own request: the entry below stamps
            // `answered: false`, the flag the side read's hold-off reads. A
            // later landing replaces it; a poll discarded after its epoch
            // moved or its lease lapsed writes nothing, so an older no-answer
            // entry holds the read off until a poll lands. Any status and an
            // unreadable JSON body is an answer and stamps `true`.
            Err(FetchError::Network) => {
                // Cadence still stamps, only while the epoch has not moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if let Ok(mut guard) = CODEX_POLLED_AT.lock() {
                    guard.get_or_insert_with(HashMap::new).insert(
                        name.to_string(),
                        CodexPolled {
                            stamp: now,
                            answered: false,
                        },
                    );
                }
            }
            Err(_) => {
                // Cadence still stamps, only while the epoch has not moved.
                let Some(_epoch) = crate::usage::epoch_guard_if_current(
                    &name,
                    crate::usage::Half::Codex,
                    epoch_at_spawn,
                ) else {
                    continue;
                };
                if let Ok(mut guard) = CODEX_POLLED_AT.lock() {
                    guard.get_or_insert_with(HashMap::new).insert(
                        name.to_string(),
                        CodexPolled {
                            stamp: now,
                            answered: true,
                        },
                    );
                }
            }
        }
    }

    // Reap the workers (the OAuth fan-out's reap shape): a left-running or
    // panicked worker sent nothing and stamped no cadence, so this is the only
    // site left to say the poll failed. The codex leg has no countdown column,
    // so nothing to withdraw.
    for worker in workers {
        let name = &worker.ticket.key.name;
        if worker.ticket.abandoned.load(Ordering::Relaxed) {
            strand_codex(state, name, worker.ticket.epoch_at_spawn, lease);
            if lease_is_current(lease) {
                log_left_running(name);
            }
        } else if worker.handle.join().is_err() {
            strand_codex(state, name, worker.ticket.epoch_at_spawn, lease);
        }
    }

    apply_codex_switch_leased(state, &codex, interval_ms, lease);
}

/// [`apply_codex_switch_leased`] outside a fetch tick: no lease ticket.
#[cfg(test)]
fn apply_codex_switch(
    state: &SchedulerState,
    codex: &crate::codex_profiles::CodexState,
    interval_ms: u64,
) {
    apply_codex_switch_leased(state, codex, interval_ms, None);
}

/// One codex usage fetch's result plus the spawn-time identity its landing
/// gates on, sent on the leg's completion channel.
struct CodexOutcome {
    name: ProfileName,
    epoch_at_spawn: u64,
    /// The account id off the same `auth.json` read that supplied the token,
    /// which section 1's re-read compares against.
    identity: Option<String>,
    result: Result<crate::usage::UsageInfo, FetchError>,
}

/// A codex worker that produced no outcome this tick: while the account still
/// reads the epoch the worker was spawned under and the tick still holds its
/// lease ticket, record Failed — the same status surface the leg's own landing
/// writes Fresh on.
fn strand_codex(
    state: &SchedulerState,
    name: &ProfileName,
    epoch_at_spawn: u64,
    lease: Option<LeaseTicket<'_>>,
) {
    clear_fetch_activity(&state.activity, &FetchLeg::Codex.key(name.clone()));
    if !lease_is_current(lease) {
        return;
    }
    let Some(_epoch) =
        crate::usage::epoch_guard_if_current(name, crate::usage::Half::Codex, epoch_at_spawn)
    else {
        return;
    };
    if let Ok(mut st) = state.status.lock() {
        st.insert(name.to_string(), FetchStatus::Failed);
    }
}

/// Walk the codex chain over the readings just taken and move the codex active
/// slot when it says to; with the slot clear AND the auto switch-off's marker
/// set, re-arm it onto the first member whose window recovered, like the
/// claude chain's switch-off recovery (a slot clauth leaves empty without a
/// switch-off stays empty until a `clauth switch`). No executor and no
/// pending-switch handshake: codex binds `auth.json` at start, so a switch
/// lands at the NEXT codex session rather than mid-flight — which is also why
/// this cannot reuse the claude `SessionSwap` path. The slot moves only while
/// the tick's `lease` ticket is current, read inside the state-flock hold the
/// slot write takes.
fn apply_codex_switch_leased(
    state: &SchedulerState,
    codex: &crate::codex_profiles::CodexState,
    interval_ms: u64,
    lease: Option<LeaseTicket<'_>>,
) {
    // `is_exhausted_from_usage` reads a member with NO entry as un-exhausted,
    // which is the only safe reading (a never-polled account may well have
    // headroom) but is not PROOF of headroom — and a codex account starts in
    // exactly that state. The freshness pass is what keeps an unknown member
    // from outranking a known-good one, so it is filled here the same way the
    // claude scan fills it, instead of leaving every codex member equally
    // preferred forever. Recovery reads it as a hard gate.
    let fresh: Vec<ProfileName> = state
        .status
        .lock()
        .map(|st| {
            codex
                .fallback_chain()
                .iter()
                .filter(|name| matches!(st.get(name.as_str()), Some(FetchStatus::Fresh)))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    // The slot the decision read: every auto-write below commits only while
    // the disk still holds it, because the daemon decides on the state its
    // tick loaded before the polls, and a hand switch landing in between
    // wins.
    let decision_slot = codex.active_profile().map(ProfileName::as_str);
    let action = if codex.active_profile().is_none() {
        // The recovery runs only for a slot the auto switch-off cleared (its
        // marker): a capture or a delete that leaves the slot empty clears
        // the marker and arms nothing, while a hand edit of `active_profile`
        // leaves it in the file.
        if !codex.switched_off() {
            return;
        }
        let usage = crate::fallback::usage_snapshot(&state.store);
        let Some(target) = crate::fallback::find_recovered_codex_member(codex, &usage, &fresh)
        else {
            return;
        };
        crate::fallback::SwitchAction::To(target)
    } else {
        // Nothing off the claude config reaches this walk: the weekly line,
        // like every other slot, is the codex file's own.
        let Some(mut snapshot) = crate::fallback::snapshot_codex_chain(codex, interval_ms) else {
            return;
        };
        snapshot.fresh = fresh;
        let Some(action) = crate::fallback::next_auto_switch_target(&snapshot, &state.store) else {
            return;
        };
        action
    };
    match action {
        crate::fallback::SwitchAction::To(target) => {
            // The switch's own `CodexState::update` re-enters this hold.
            let switched = crate::lock::with_state_lock(|_held| {
                if !lease_is_current(lease) {
                    return Ok(None);
                }
                crate::actions::switch_codex_profile_from(target.as_str(), Some(decision_slot))
                    .map(Some)
            });
            match switched {
                Ok(None) => {}
                // A hand switch landing after the decision read the slot wins
                // silently: nothing was written, and there is nothing to tell.
                Err(e)
                    if e.downcast_ref::<crate::codex_profiles::CodexSlotMoved>()
                        .is_some() => {}
                Err(e) => logline!("clauth: codex auto-switch to '{target}' failed: {e:#}"),
                Ok(Some(repointed)) => {
                    // The switch moves off an account that was spent when
                    // clauth decided it — the walk's active now, or the
                    // account the switch-off left the link on, which may have
                    // recovered on this same poll. Restarting the daemon costs
                    // a stalled turn nothing, and a turn it cuts resumes on
                    // `target`. Only when this switch moved clauth's link, and
                    // in the codex home whose link it moved: a daemon that
                    // merely predates the operator's own login file runs an
                    // account clauth does not manage, and its turns are
                    // healthy.
                    let stale_home = repointed
                        .as_deref()
                        .and_then(std::path::Path::parent)
                        .filter(|home| crate::codex_daemon::is_stale_at(home));
                    match stale_home {
                        Some(home) => {
                            logline!(
                                "clauth: codex auto-switched to '{target}'. Restarting codex's app-server daemon so its tasks resume on it"
                            );
                            crate::codex_daemon::restart_in_background(
                                home.to_path_buf(),
                                "codex auto-switch off a spent account",
                            );
                        }
                        None => logline!(
                            "clauth: codex auto-switched to '{target}'. Live at the next codex session"
                        ),
                    }
                }
            }
        }
        crate::fallback::SwitchAction::Off => {
            match crate::codex_profiles::CodexState::update(|st| {
                st.refuse_if_slot_moved(Some(decision_slot))?;
                if !lease_is_current(lease) {
                    return Ok(false);
                }
                st.set_active(None);
                st.mark_switched_off();
                Ok(true)
            }) {
                // A hand switch landing after the decision read the slot wins
                // silently: the switch-off writes nothing and records no marker.
                Err(e)
                    if e.downcast_ref::<crate::codex_profiles::CodexSlotMoved>()
                        .is_some() => {}
                Ok(false) => {}
                Err(e) => logline!("clauth: codex switch-off failed: {e:#}"),
                Ok(true) => {
                    logline!("clauth: every codex account is spent. Codex active slot cleared");
                }
            }
        }
    }
}

/// One scheduler tick while a live daemon owns the loop. The daemon
/// fetches, rotates, and decides switches; this side only re-reads its work
/// product so the UI stays current:
///   * re-seed the usage / third-party stores from the disk caches the daemon
///     keeps fresh ([`try_seed_cache`] stamps status Fresh/Cached off the cache
///     clock, and `last_fetched` at the instant the daemon fetched — so the
///     countdowns below track the daemon's real cadence), stamping a durable
///     dead-credential verdict as `AuthExpired` in the same write;
///   * republish countdowns from those stamps (partition is reused for its
///     timing math only; the due list is deliberately discarded — nothing
///     fetches here);
///   * drain forced names (a manual `r`) and clear their Queued marks — the
///     daemon can't be asked to fetch early from here, and a stranded mark
///     would freeze the row's spinner;
///   * skip rotation and both auto-switch scans entirely.
fn standdown_tick(state: &SchedulerState, interval_ms: u64) {
    let forced: HashSet<String> = state
        .refetch_queue
        .lock()
        .ok()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();

    let oauth_snapshot: Vec<TokenEntry> =
        state.tokens.lock().map(|t| t.clone()).unwrap_or_default();
    let tp_snapshot: Vec<ThirdPartyEntry> = state
        .third_party_tokens
        .lock()
        .map(|t| t.clone())
        .unwrap_or_default();
    // Seed the third-party store with the DISPLAY superset only when a display
    // surface reads it in THIS process (the TUI's Usage tab / chain render): a
    // stood-down TUI shows a disabled account's cached numbers. A headless
    // daemon's stand-down has no display reader, so it seeds the work list
    // (`tp_snapshot`) only, exactly as its boot seed does. The work lists stay
    // `oauth_snapshot` / `tp_snapshot`, and a third-party status or stamp is
    // written for a `tp_snapshot` name only.
    let (
        oauth_seed_names,
        third_party_seed_names,
        probe_seeds,
        probed_tokens,
        pairless,
        selected_legs,
    ) = state
        .config
        .lock()
        .map(|cfg| {
            let third_party_seed_names = if state.display_reader {
                collect_third_party_seed_names(&cfg)
            } else {
                tp_snapshot.iter().map(|e| e.name.to_string()).collect()
            };
            let probed_tokens: Vec<(ProfileName, u64)> = cfg
                .profiles
                .iter()
                .filter(|p| usage_probe_admits(p))
                .filter_map(|p| dead_login_fingerprint(p).map(|fp| (p.name.clone(), fp)))
                .collect();
            (
                collect_oauth_seed_names(&cfg, interval_ms),
                third_party_seed_names,
                collect_probe_seeds(&cfg),
                probed_tokens,
                pairless_kick_names(&cfg),
                cfg.profiles
                    .iter()
                    .map(|p| (p.name.clone(), FetchLeg::for_profile(p)))
                    .collect::<Vec<(ProfileName, FetchLeg)>>(),
            )
        })
        .unwrap_or_default();
    // The fetching instance's probe list, rebuilt the way its tick builds it,
    // so a probed account counts down here too.
    let mut probe_snapshot = build_probe_entries(probe_seeds);

    // The fetching instance's probe status never reaches this one; a refused
    // setup token does, through its durable record, so the row says so rather
    // than read the cached figures as current or wait on a probe that rests.
    let refused: Vec<ProfileName> = probed_tokens
        .into_iter()
        .filter(|(name, fp)| crate::profile_cache::auth_expired_matches(name, *fp))
        .map(|(name, _)| name)
        .collect();
    // The fetching instance counts no probe down for a token it rests, so
    // neither does this one: the countdown would run out at `0s` and stay.
    probe_snapshot.retain(|e| !refused.contains(&e.name));
    // The fetching instance's third-party verdict never reaches this one
    // either; a refused endpoint credential leaves the same durable record.
    let tp_refused: Vec<ProfileName> = tp_snapshot
        .iter()
        .filter(|e| crate::profile_cache::auth_expired_matches(&e.name, e.credential_fingerprint()))
        .map(|e| e.name.clone())
        .collect();
    // Both verdicts ride the hydrate's own status writes (computed here,
    // before any write of this tick, so the hydrate stamps `AuthExpired` in
    // the same insert that would carry the cache-derived form): a reader — a
    // frame, a `status.json` write — landing between a hydrate write and a
    // later seed would see the dead account as fresh or cached. A record the
    // holder cleared (a re-keyed or re-logged account) drops the name from
    // the set, so the next tick reverts to the derived form.
    hydrate_from_daemon_caches(
        &state.store,
        &state.status,
        &state.third_party_usage_store,
        &state.third_party_status,
        &state.last_fetched,
        &oauth_seed_names,
        &third_party_seed_names,
        &tp_snapshot,
        &refused,
        &tp_refused,
        interval_ms,
    );
    // Mirror the fetching instance's kick blocks (write-through cache files) so
    // a stood-down TUI still shows the blocked pill for an outage it can't see.
    let mut kick_names: Vec<String> = oauth_snapshot.iter().map(|e| e.name.to_string()).collect();
    kick_names.extend(pairless);
    sync_kick_blocks_from_cache(&state.kick_blocks, &kick_names);

    let now = now_ms();
    // The mark records this instance's own attempts; a stood-down instance
    // sends none, so its mark may be stale — the fetching instance may
    // have served the account since.
    if let Ok(mut streaks) = state.poll_streaks.lock() {
        streaks.retain(|_, counts| {
            counts.last_fetch_failed = false;
            // The same holds for when its refusals began: the time another
            // instance fetches in is no time this one was refused.
            counts.rate_limit_since = None;
            *counts != StreakCounts::default()
        });
    }
    let streaks = streak_snapshot(&state.poll_streaks);
    let (_, mut oauth_next) = partition_due(
        &oauth_snapshot,
        now,
        &state.last_fetched,
        &state.activity,
        interval_ms,
        &streaks,
    );
    let (_, probe_next) = partition_due(
        &probe_snapshot,
        now,
        &state.last_fetched,
        &state.activity,
        interval_ms,
        &streaks,
    );
    oauth_next.extend(probe_next);
    // Mirror the fetch tick's `refresh_spent_accounts` OFF handling: the daemon
    // skips spent accounts, so their disk cache stops advancing and the derived
    // countdown would freeze at `0s`. Blank it here too (the Queued sweep below
    // already clears any stranded spinner) so a stood-down TUI shows a spent row
    // the same as an armed one.
    let refresh_spent = state
        .config
        .lock()
        .map(|c| c.state.refresh_spent_accounts)
        .unwrap_or(true);
    let mut blanked: HashSet<LegKey> = if !refresh_spent && let Ok(store) = state.store.lock() {
        let mut skip = spent_skip_set(&oauth_snapshot, &forced, &store, now_epoch_secs());
        skip.extend(spent_skip_set(
            &probe_snapshot,
            &forced,
            &store,
            now_epoch_secs(),
        ));
        oauth_next.retain(|key, _| !skip.contains(key.name.as_str()));
        skip.iter()
            .map(|name| FetchLeg::OAuth.key(ProfileName::from(name.as_str())))
            .collect()
    } else {
        HashSet::new()
    };
    // A profile whose selected leg is on no work list here (a keyless
    // provider or endpoint account, or a transient member dropped for this
    // tick) gets the deliberate blank too: the mirror publishes no countdown
    // for that leg this tick, so the renderer must not date its fossil cache
    // as a late worker's overdue refresh.
    let oauth_work: HashSet<ProfileName> = oauth_snapshot
        .iter()
        .map(|e| e.name.clone())
        .chain(probe_snapshot.iter().map(|e| e.name.clone()))
        .collect();
    let third_party_work: HashSet<ProfileName> =
        tp_snapshot.iter().map(|e| e.name.clone()).collect();
    blanked.extend(unpolled_selected_blanked(
        &selected_legs,
        &oauth_work,
        &third_party_work,
    ));
    let (_, tp_next) = partition_due(
        &tp_snapshot,
        now,
        &state.last_fetched,
        &state.activity,
        interval_ms,
        &streaks,
    );
    publish_countdowns(&state.next_refresh_per_profile, oauth_next, tp_next);
    // No worker runs on the mirror, so a leg can never be late there: the
    // blanked publish carries the spent skips and the no-work-list legs, and
    // a suppressed name keeps its countdown (the mirror's work lists still
    // hold its entry).
    publish_blanked_countdowns(&state.activity, &blanked);

    clear_orphaned_forced(&state.activity, &forced, &HashSet::new());
    // With no worker running, EVERY Queued mark is an orphan — not only forced
    // ones. The bootstrap pre-marks cache-due profiles Queued so the first
    // paint shows a spinner instead of a stale countdown, expecting the first
    // tick's worker to take over and clear it; standing down, nothing ever
    // does, and the row would spin forever where the daemon-fed countdown
    // belongs. Fetching/Refreshing/Switching stay — a worker from the last
    // armed tick may genuinely still be in flight and clears itself.
    if let Ok(mut activity) = state.activity.lock() {
        activity.retain(|_, state| {
            state.oauth = state
                .oauth
                .filter(|value| !matches!(value, ProfileActivity::Queued));
            state.third_party = state
                .third_party
                .filter(|value| !matches!(value, ProfileActivity::Queued));
            !state.is_idle()
        });
    }
}

/// The store-refresh half of [`standdown_tick`], extracted store-narrow so the
/// hydrate contract is testable without a full `SchedulerState`: every seed
/// name with an on-disk cache lands in its store; an OAuth seed name and a
/// third-party `third_party_work` name also get a freshness-derived status and
/// `last_fetched` stamped at the cache clock ([`bootstrap_third_party`]). A
/// name whose cache file the daemon removed drops its stale entries; a cache
/// that exists but won't parse leaves them (a transient read must not blank a
/// reading). A name in `oauth_refused` / `tp_refused` (the durable dead-
/// credential verdicts the caller computed before this pass) gets
/// `AuthExpired` in this pass's own status write instead of the derived form,
/// so no reader between two writes can see the dead account as fresh or
/// cached.
#[expect(
    clippy::too_many_arguments,
    reason = "the stand-down hydrate writes five stores off two seed lists and two refusal sets"
)]
fn hydrate_from_daemon_caches(
    store: &UsageStore,
    status: &StatusStore,
    tp_store: &ThirdPartyUsageStore,
    tp_status: &ThirdPartyStatusStore,
    last_fetched: &LastFetchedAt,
    oauth_seed_names: &[(String, u64)],
    third_party_seed_names: &[String],
    third_party_work: &[ThirdPartyEntry],
    oauth_refused: &[ProfileName],
    tp_refused: &[ProfileName],
    interval_ms: u64,
) {
    let oauth_refused: HashSet<&str> = oauth_refused.iter().map(|n| n.as_str()).collect();
    let tp_refused: HashSet<&str> = tp_refused.iter().map(|n| n.as_str()).collect();
    let now = now_ms();
    for (name, oauth_interval_ms) in oauth_seed_names {
        let pname = ProfileName::from(name.clone());
        let verdict = oauth_refused
            .contains(name.as_str())
            .then_some(FetchStatus::AuthExpired);
        match (
            verdict,
            profile_cache_mtime_ms(&pname, USAGE_CACHE_FILE).is_some(),
        ) {
            (verdict, true) => {
                try_seed_cache_status(
                    store,
                    status,
                    last_fetched,
                    &pname,
                    now,
                    *oauth_interval_ms,
                    verdict,
                );
            }
            (Some(verdict), false) => {
                // The verdict stands where the cache is gone: drop the stale
                // reading and stamp, keep only the verdict entry.
                super::forget::remove_name_entry(store, &pname);
                super::forget::remove_leg_entry(last_fetched, &pname, FetchLeg::OAuth);
                record_verdict(status, &pname, Some(verdict));
            }
            (None, false) => remove_oauth_hydration_entries(store, status, last_fetched, &pname),
        }
    }
    let scheduled: HashSet<&str> = third_party_work.iter().map(|e| e.name.as_str()).collect();
    for name in third_party_seed_names {
        let pname = ProfileName::from(name.clone());
        let is_scheduled = scheduled.contains(name.as_str());
        let verdict = tp_refused
            .contains(name.as_str())
            .then_some(FetchStatus::AuthExpired);
        match (
            verdict,
            profile_cache_mtime_ms(&pname, THIRD_PARTY_CACHE_FILE).is_some(),
        ) {
            (verdict, true) => seed_third_party_name_status(
                tp_store,
                tp_status,
                last_fetched,
                &pname,
                is_scheduled,
                now,
                interval_ms,
                verdict,
            ),
            (Some(verdict), false) => {
                // The verdict stands where the cache is gone: drop the stale
                // reading and stamp, keep only the verdict entry.
                super::forget::remove_name_entry(tp_store, &pname);
                super::forget::remove_leg_entry(last_fetched, &pname, FetchLeg::ThirdParty);
                record_verdict(tp_status, &pname, Some(verdict));
            }
            (None, false) => {
                remove_third_party_hydration_entries(tp_store, tp_status, last_fetched, &pname)
            }
        }
    }
}

/// Drop one OAuth name's store entries the stand-down mirror owns: the usage
/// cache feeds the reading, the status and the `last_fetched` leg alone.
fn remove_oauth_hydration_entries(
    store: &UsageStore,
    status: &StatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
) {
    super::forget::remove_name_entry(store, name);
    super::forget::remove_name_entry(status, name);
    super::forget::remove_leg_entry(last_fetched, name, FetchLeg::OAuth);
}

/// Drop one third-party name's store entries the stand-down mirror owns.
fn remove_third_party_hydration_entries(
    store: &ThirdPartyUsageStore,
    status: &ThirdPartyStatusStore,
    last_fetched: &LastFetchedAt,
    name: &ProfileName,
) {
    super::forget::remove_name_entry(store, name);
    super::forget::remove_name_entry(status, name);
    super::forget::remove_leg_entry(last_fetched, name, FetchLeg::ThirdParty);
}

/// One pass of the scheduler thread: a [`tick`], then the stamp that marks it
/// completed for the lease watchdog. The stamp follows the tick, never leads
/// it, so a tick that wedges leaves the lease aging.
fn tick_and_stamp(state: &SchedulerState) {
    tick(state);
    state.fetch_lease.stamp_tick(now_ms());
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_refresher(
    config: crate::profile::ConfigHandle,
    tokens: TokenList,
    store: UsageStore,
    status: StatusStore,
    refresh_interval: Arc<AtomicU64>,
    next_refresh_per_profile: NextRefreshPerProfile,
    activity: ActivityStore,
    last_fetched: LastFetchedAt,
    poll_streaks: PollStreaks,
    kick_blocks: KickBlocks,
    auto_start_queue: crate::usage::AutoStartQueueState,
    weekly_reset_kicks: WeeklyResetKicks,
    claude_resets_memo: ClaudeResetsMemoLock,
    codex_resets_memo: CodexResetsMemoLock,
    pending_switch: PendingSwitch,
    pending_switch_off: PendingSwitchOff,
    refetch_queue: RefetchQueue,
    third_party_tokens: ThirdPartyList,
    third_party_usage_store: ThirdPartyUsageStore,
    third_party_status: ThirdPartyStatusStore,
    third_party_streaks: ThirdPartyStreaks,
    third_party_broken: ThirdPartyBroken,
    skipped_unreadable: SkippedUnreadable,
    suppressed_auth_expired: SuppressedAuthExpiredStore,
    shutting_down: Arc<AtomicBool>,
    fetch_lease: Arc<crate::daemon::FetchLease>,
    display_reader: bool,
    snapshot: Arc<RankedMutex<crate::usage::SnapshotMap, rank::Snapshot>>,
) -> crate::daemon::TickThread {
    // Seed kick blocks from the per-profile cache files on the CALLING thread
    // so a restart mid-outage resumes the decayed retry clock instead of
    // hammering. Must happen here, not inside the spawned closure below:
    // only a clean stop waits for that thread, so a home-derived path
    // resolved on it could outlive a test's `HOME_OVERRIDE` and read the
    // operator's real home.
    let mut names: Vec<String> = tokens
        .lock()
        .map(|t| t.iter().map(|e| e.name.to_string()).collect())
        .unwrap_or_default();
    names.extend(
        config
            .lock()
            .map(|c| pairless_kick_names(&c))
            .unwrap_or_default(),
    );
    sync_kick_blocks_from_cache(&kick_blocks, &names);
    // Interleaved auto-start queue. Constructed by the CALLER and passed in, the
    // same shape `kick_blocks` takes, because the TUI reads the anchor every
    // frame and a queue built in here would be unreachable from render (a
    // per-frame history replay is not an option in a render loop). Its
    // history-derived anchor is still seeded on THIS thread, for the same
    // home-path reason as the kick-block seed above — the derivation replays
    // per-profile `usage_history.jsonl` files.
    // The anchor replays EVERY profile's history — a window open is a window
    // open, whoever holds it — so the seed takes the full config profile list
    // and the per-tick gate does the same: the two agree on the anchor input
    // by construction (the blocked set and the auto-start toggle only ever
    // shaped the member list, which the anchor no longer takes).
    let anchor_seed: Vec<crate::profile::ProfileName> = config
        .lock()
        .map(|c| c.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default();
    crate::usage::seed_queue_anchor(&auto_start_queue, &anchor_seed);
    // Startup leg of the usage-history retention trim (the cadenced leg runs in
    // `tick`). Here rather than in the spawned closure for the same home-path
    // reason as the kick-block seed above.
    let history_names = history_profile_names(&config);
    for name in &history_names {
        crate::profile::prune_usage_history(name);
        crate::profile::prune_wallet_history(name);
    }
    let last_history_prune = AtomicU64::new(now_ms());

    let state = SchedulerState {
        config,
        tokens,
        store,
        status,
        refresh_interval,
        next_refresh_per_profile,
        activity,
        last_fetched,
        poll_streaks,
        kick_blocks,
        weekly_reset_kicks,
        claude_resets_memo,
        codex_resets_memo,
        auto_start_queue,
        pending_switch,
        pending_switch_off,
        refetch_queue,
        third_party_tokens,
        third_party_usage_store,
        third_party_status,
        third_party_streaks,
        third_party_broken,
        skipped_unreadable,
        suppressed_auth_expired,
        shutting_down,
        fetch_lease,
        display_reader,
        last_history_prune,
        claude_rolling: crate::lockorder::RankedMutex::new(ClaudeRollingPacing::default()),
        fetcher: crate::providers::fetch_third_party_usage,
        snapshot,
    };
    // Wiring pin: record which skip store the refresher's scan will read, so a
    // test asserts it is the SAME `Arc` a drain marks — a refactor that hands
    // the refresher a fresh store would otherwise make every mark invisible to
    // the scan while the suite stays green. Test-only, per thread.
    #[cfg(test)]
    LAST_REFRESHER_SKIP_STORE.with(|slot| {
        *slot.borrow_mut() = Some(Arc::clone(&state.skipped_unreadable));
    });
    let watchdog_lease = Arc::clone(&state.fetch_lease);
    start_refresher_workers(state, watchdog_lease, tick_and_stamp)
}

/// The only place the lease watchdog and the tick thread are spawned, so the
/// test-only wiring pin can record the arguments the spawns actually use: no
/// in-process test may start either thread through here, so the pin reads them
/// before the spawn-skip.
fn start_refresher_workers(
    state: SchedulerState,
    watchdog_lease: Arc<crate::daemon::FetchLease>,
    tick_body: fn(&SchedulerState),
) -> crate::daemon::TickThread {
    #[cfg(test)]
    LAST_REFRESHER_START.with(|slot| {
        *slot.borrow_mut() = Some((Arc::clone(&watchdog_lease), tick_body));
    });
    // Same test-skip rationale as the status/tokens/pricing workers in
    // `tui/app.rs`: a tick thread no test stops could run
    // `tick()` — which itself resolves home-derived paths and makes network
    // calls — after a test's `HOME_OVERRIDE` sandbox has already unwound. The
    // one caller that must run it is the re-entered E2E `serve` stop test: a
    // separate process that installs its own home override and dies of the
    // signal its test sends, so the thread cannot outlive the override there.
    // It opts in with `CLAUTH_TEST_RUN_SCHEDULER`; every in-process suite
    // leaves the suppression in place.
    #[cfg(test)]
    if std::env::var_os(CLAUTH_TEST_RUN_SCHEDULER).is_none() {
        return crate::daemon::TickThread::new(None, Arc::clone(&state.shutting_down));
    }
    crate::daemon::spawn_lease_watchdog(watchdog_lease, Arc::clone(&state.shutting_down));
    spawn_tick_thread(state, tick_body)
}

/// The tick thread: `tick_body` once per [`TICK_INTERVAL`] until the stop
/// flag rises, then the producer's exit save. The interval is slept on the
/// thread's park token, so a [`crate::daemon::TickThread::stop`] ends the
/// sleep at once instead of leaving the process to exit mid-sleep.
fn spawn_tick_thread(
    state: SchedulerState,
    tick_body: fn(&SchedulerState),
) -> crate::daemon::TickThread {
    let shutting_down = Arc::clone(&state.shutting_down);
    #[allow(clippy::expect_used, reason = "thread spawn failure is unrecoverable")]
    let thread = std::thread::Builder::new()
        .name("clauth-tick".into())
        .spawn(move || {
            while !state.shutting_down.load(Ordering::SeqCst) {
                sleep_unless_stopped(&state.shutting_down, TICK_INTERVAL);
                if state.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                tick_body(&state);
            }
            tps_exit_save(&state.fetch_lease);
        })
        .expect("failed to spawn scheduler tick thread");
    crate::daemon::TickThread::new(Some(thread), shutting_down)
}

/// Park for `interval`, or until the stop flag rises and an unpark lands; a
/// spurious wake parks again for the rest.
fn sleep_unless_stopped(shutting_down: &AtomicBool, interval: Duration) {
    let started = Instant::now();
    while !shutting_down.load(Ordering::SeqCst) {
        let remaining = interval.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return;
        }
        std::thread::park_timeout(remaining);
    }
}

/// Evaluate the fallback chain and queue an auto-switch target.
///
/// Snapshots the chain under `config` mutex (dropped before taking `usage_store`).
/// This split is load-bearing: `App::apply_usage` takes `usage_store` then `config`,
/// so the scheduler must never hold `config` while taking `usage_store`.
/// A profile's store entry is trustworthy for an auto-switch / recovery decision
/// only when its last fetch was live (`Fresh`). A `Cached` entry may be a 5h
/// window that has since rolled over (its stale-high utilization would drive a
/// false switch-away) and a `RateLimited` one may be the synthetic just-kicked
/// 0% placeholder (which would never switch away, or switch toward a spent
/// account) — the startup one-shot gates on `Fresh` for the same reason.
fn decision_fresh<R: crate::lockorder::Rank>(
    status: &Arc<RankedMutex<HashMap<String, FetchStatus>, R>>,
    name: &ProfileName,
) -> bool {
    matches!(
        status
            .lock()
            .ok()
            .and_then(|m| m.get(name.as_str()).copied()),
        Some(FetchStatus::Fresh)
    )
}

/// [`decision_fresh`] for the side the picker reads: a third-party-classified
/// member reads its third-party status, every other member reads the OAuth
/// status (falling back to the third-party one, so a pure third-party member
/// with no OAuth entry still counts — 2026-07-17). Consulted
/// by both `scan_auto_switch` (the walk's fresh-preference) and `scan_recovery`
/// (the relink gate), and by the TUI's caption + one-shot.
pub(crate) fn decision_fresh_any(
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    third_party: bool,
    name: &ProfileName,
) -> bool {
    if third_party {
        // The picker reads this member's windows from the provider store, so
        // the freshness gate guards that leg's status, never the OAuth leg's.
        decision_fresh(third_party_status, name)
    } else {
        decision_fresh(status, name) || decision_fresh(third_party_status, name)
    }
}

/// True when a reading is `RateLimited` AND its consecutive-429 streak has
/// passed [`ACTIVE_CAP_MAX_STREAK`], the boundary where the active cap stops
/// holding retries frequent: past it, the `/usage` throttle window is not
/// draining on its own.
///
/// The switch scans read this half in [`reading_is_actionable`]'s fresh-gate
/// bypass, without the landing mark: a spent member must still move. The
/// feed's distrust and
/// [`reading_dead_names`]'s windowless arm use [`is_stuck_rate_limited`],
/// which pairs it with the landing mark.
fn is_deep_rate_limited(status: FetchStatus, streak: u32) -> bool {
    matches!(status, FetchStatus::RateLimited) && is_stuck_streak(streak)
}

/// True when `name`'s last reading is a **deep-slot stuck** `RateLimited`
/// ([`is_deep_rate_limited`]) that no status line reading has kept current
/// since its streak began (`tapped_in_streak`, read off the account's body as
/// [`UsageInfo::tapped_in_streak`]). Such a reading is genuinely stuck, not a
/// transient blip; a landing since the streak began leaves the streak running
/// but its figures current.
///
/// The DISTRUST judgment, read by the two consumers that question a reading:
///   * `status.json`'s per-profile `stale` flag publishes it so a menu-bar
///     reader renders the reading as distrusted, not current truth.
///   * [`reading_dead_names`]'s windowless arm reads a stuck member with no
///     5h window as one whose exhaustion evidence can never arrive.
///
/// The switch scans read [`is_deep_rate_limited`] without the landing mark
/// (a landing since the streak began must not keep a spent member from
/// moving); the timed arm is
/// [`reading_is_stale_under_refusals`].
///
/// The `status`+`streak` pair each consumer hands it is OAuth-first with a
/// third-party fallback (see [`reading_is_actionable`]), so a member with no
/// OAuth status entry is judged off its third-party reading by every consumer
/// alike; no status line reading lands on that leg.
pub(crate) fn is_stuck_rate_limited(
    status: FetchStatus,
    streak: u32,
    tapped_in_streak: bool,
) -> bool {
    is_deep_rate_limited(status, streak) && !tapped_in_streak
}

/// Whether a refused channel's last reading is too old to trust: at least
/// [`READING_DEAD_AFTER_MS`] of awake time since the streak's first refusal
/// and at least that much wall-clock age on the last reading, so sleep is not
/// refusal time, an old reading waits out a full bound from the first refusal,
/// a future-dated reading dates nothing, and a status line landing restarts it.
fn reading_is_stale_under_refusals(
    status: FetchStatus,
    counts: StreakCounts,
    info: Option<&UsageInfo>,
    now_ms: u64,
) -> bool {
    if !matches!(status, FetchStatus::RateLimited) || counts.rate_limit == 0 {
        return false;
    }
    let Some(first_refusal) = counts.rate_limit_since else {
        return false;
    };
    let bound = Duration::from_millis(READING_DEAD_AFTER_MS);
    if awake_now().saturating_duration_since(first_refusal) < bound {
        return false;
    }
    info.and_then(UsageInfo::latest_read_at)
        .filter(|read| *read <= now_ms)
        .is_none_or(|read| now_ms - read >= READING_DEAD_AFTER_MS)
}

/// Whether `name`'s usage-reading channel is dead: its reading is stale under
/// refusals, or it is windowless or absent on a deep-stuck `RateLimited`
/// channel. A plan with no 5h window by design (`no_five_hour_limit`) is
/// exempt from the windowless arm alone.
fn is_dead_reading(
    status: FetchStatus,
    counts: StreakCounts,
    info: Option<&UsageInfo>,
    now_ms: u64,
) -> bool {
    reading_is_stale_under_refusals(status, counts, info, now_ms)
        || (info.is_none_or(|i| i.five_hour.is_none() && !i.no_five_hour_limit)
            && is_stuck_rate_limited(
                status,
                counts.rate_limit,
                info.is_some_and(|i| i.tapped_in_streak),
            ))
}

/// Whether a member's last store reading may drive a switch decision.
///
/// Only a confirmed-live (`Fresh`) read qualifies — a stale or synthetic entry
/// would drive a false switch (see [`decision_fresh`]). THREE exceptions bypass
/// it, each because the member can never come back `Fresh` on its own, so
/// requiring one wedges the scan on it:
///   * an auth-broken member (AUTH-4) — its login is dead (observed 2026-07-09);
///     the walk never consults its usage.
///   * a deep `RateLimited` member ([`is_deep_rate_limited`], the `RateLimited`
///     analogue) — the `/usage` throttle stayed pinned past the active cap, so no
///     `Fresh` read is coming. The deep half alone is the gate: a status line
///     reading landed since the streak began keeps the member current but must
///     not keep the walk from judging it, so the landing mark
///     ([`is_stuck_rate_limited`]) plays no part here. Unlike auth-broken, it
///     still faces the walk's own last-known exhaustion gate, so a member with
///     headroom stays put and only a genuinely spent one moves.
///   * a member whose reading channel the snapshot counts dead
///     ([`reading_dead_names`], issue #193): the held window can no longer be
///     trusted, so it must not hold the walk.
///
/// ONE predicate for the global active ([`scan_auto_switch`]) and for each
/// chain-following session's own member ([`scan_session_switches`]), either one
/// its snapshot's `active`: the rule is about what a reading is worth, which
/// does not change with who is reading it.
/// The reading follows the picker's side: a third-party-classified member is
/// judged off its third-party status + streak alone (its OAuth leg still fetches
/// but its windows no longer come from it); any other member is OAuth-first,
/// falling back to the third-party reading when it has no OAuth status entry (a
/// pure third-party profile classified OAuth by a stale config).
fn reading_is_actionable(
    snapshot: &crate::fallback::ChainSnapshot,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    streaks: &PollStreaks,
    third_party_streaks: &ThirdPartyStreaks,
    third_party: bool,
) -> bool {
    let name = &snapshot.active;
    if snapshot.broken.contains(name) || snapshot.reading_dead.contains(name) {
        return true;
    }
    let fresh_or_deep = |s: FetchStatus, streak: u32| {
        matches!(s, FetchStatus::Fresh) || is_deep_rate_limited(s, streak)
    };
    let third_party_actionable = || {
        third_party_status
            .lock()
            .ok()
            .and_then(|m| m.get(name.as_str()).copied())
            .is_some_and(|s| {
                fresh_or_deep(s, third_party_rate_limit_streak(third_party_streaks, name))
            })
    };
    if third_party {
        // The picker reads this member's windows from the provider store, so
        // its actionable reading is the provider leg's status + streak — never
        // the OAuth leg's, which a hybrid still fetches and which would read
        // Fresh while the provider leg failed.
        return third_party_actionable();
    }
    let reading = status
        .lock()
        .ok()
        .and_then(|m| m.get(name.as_str()).copied());
    match reading {
        // OAuth reading first; a hybrid member's OAuth verdict stays
        // authoritative even when the third-party leg disagrees.
        Some(s) => fresh_or_deep(s, rate_limit_streak(streaks, name)),
        // No OAuth entry (a pure third-party member never enters the OAuth leg):
        // fall back to the third-party reading so it isn't invisible to the scan.
        None => third_party_actionable(),
    }
}

/// Whether a consecutive-failure streak has run deeper than the active row's
/// retry cap ([`ACTIVE_CAP_MAX_STREAK`]) — the point past which whatever we are
/// waiting out is not draining on its own. One home for the boundary the
/// daemon's `stale` stuck arm and the row's red pill both read (the arm pairs
/// it with the landing mark, [`is_stuck_rate_limited`]).
pub(crate) fn is_stuck_streak(streak: u32) -> bool {
    streak > ACTIVE_CAP_MAX_STREAK
}

/// Members whose usage-reading channel is dead: a reading stale under
/// refusals ([`reading_is_stale_under_refusals`], issue #193), or a windowless
/// or absent entry on a deep-stuck `RateLimited` channel
/// ([`is_stuck_rate_limited`], issue #83). Filled by both chain-driving scans
/// beside `kick_rejected`/`fresh` and consulted by the walk as the fourth
/// exhaustion-gate bypass: a dead-reading ACTIVE's exhaustion evidence can
/// never arrive, so the gate must not hold the chain on it. A plan with no 5h
/// limit (`no_five_hour_limit`) keeps the windowless arm's exemption alone.
/// A third-party leg's in-memory reading carries no read time, so its members
/// keep the windowless arm alone too.
///
/// `in_use` is the member the walk starts from and how long it has been the
/// one in use, where that is known. Under [`READING_DEAD_AFTER_MS`] of use it
/// is never listed, whatever its channel says: refusals from before the user
/// picked it would undo the pick on the next scan.
#[expect(
    clippy::too_many_arguments,
    reason = "the scheduler's stores are separate handles, one parameter each"
)]
pub(crate) fn reading_dead_names(
    members: &[crate::fallback::ChainMember],
    in_use: Option<(&ProfileName, Duration)>,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    streaks: &PollStreaks,
    third_party_streaks: &ThirdPartyStreaks,
    third_party_names: &HashSet<ProfileName>,
    usage: &HashMap<String, UsageInfo>,
) -> Vec<ProfileName> {
    let now = now_ms();
    let just_picked = in_use
        .filter(|(_, held)| *held < Duration::from_millis(READING_DEAD_AFTER_MS))
        .map(|(name, _)| name);
    let third_party_stuck = |m: &crate::fallback::ChainMember| {
        third_party_status
            .lock()
            .ok()
            .and_then(|s| s.get(m.name.as_str()).copied())
            .is_some_and(|s| {
                is_stuck_rate_limited(
                    s,
                    third_party_rate_limit_streak(third_party_streaks, &m.name),
                    false,
                )
            })
    };
    members
        .iter()
        .filter(|m| {
            if just_picked == Some(&m.name) {
                return false;
            }
            let info = usage.get(m.name.as_str());
            let windowless = info.is_none_or(|i| i.five_hour.is_none() && !i.no_five_hour_limit);
            if third_party_names.contains(&m.name) {
                // The picker reads this member's windows from the provider
                // store, so its reading channel is the provider leg.
                return windowless && third_party_stuck(m);
            }
            let reading = status
                .lock()
                .ok()
                .and_then(|s| s.get(m.name.as_str()).copied());
            match reading {
                Some(s) => is_dead_reading(s, poll_streak(streaks, &m.name), info, now),
                // A pure third-party member has no OAuth status entry: fall back
                // to the third-party reading so a stuck windowless one is still
                // flagged dead, mirroring `reading_is_actionable`'s fallback.
                None => windowless && third_party_stuck(m),
            }
        })
        .map(|m| m.name.clone())
        .collect()
}

/// Re-read each skipped name's `stored_login` lock-free and drop the healed
/// ones (a read of anything other than [`crate::profile::StoredLogin::Unknown`]),
/// returning the names that are still unreadable. Callers feed the result into
/// the walk's target exclusion. Leaf discipline: the skip store is locked,
/// cloned and released before any disk read; healed names are removed one at a
/// time under a second short hold. A drain that re-marks a name this scan is
/// healing (between the clone and the removal) loses that mark — the removal
/// lands after it — so the member is picked once more before the next give-up
/// marks it again: one more defer window, never a stuck walk.
pub(crate) fn current_skipped_unreadable(skipped: &SkippedUnreadable) -> HashSet<ProfileName> {
    let names: HashSet<String> = skipped.lock().map(|s| s.clone()).unwrap_or_default();
    let mut still: HashSet<ProfileName> = HashSet::new();
    let mut healed: Vec<String> = Vec::new();
    for name in names {
        let profile = ProfileName::from(name.clone());
        if matches!(
            crate::profile::stored_login(&profile),
            crate::profile::StoredLogin::Unknown
        ) {
            still.insert(profile);
        } else {
            healed.push(name);
        }
    }
    if !healed.is_empty()
        && let Ok(mut s) = skipped.lock()
    {
        for name in &healed {
            s.remove(name);
        }
    }
    still
}

/// The skip set exactly as the last healing scan left it — no `stored_login`
/// re-read, no removal, no write. Used by readers that run AFTER the scan's
/// heal on the same tick (the per-session decision leg, the Overview
/// projection), so a name the scan is about to drop stays skipped in their view
/// until the next scan, instead of each reader re-reading every skipped
/// member's store off disk and racing the heal. The global scan runs first on
/// the same tick off the same stores, so the set these readers clone is the
/// healed one.
pub(crate) fn read_skipped_unreadable(skipped: &SkippedUnreadable) -> HashSet<ProfileName> {
    skipped
        .lock()
        .map(|s| s.iter().map(|n| ProfileName::from(n.clone())).collect())
        .unwrap_or_default()
}

/// Fill a claude `ChainSnapshot`'s non-config fields (kick-rejected,
/// reading-dead, fresh) and build the picker usage map — the store-side fill
/// block shared by `scan_auto_switch` (which clones the fields into its
/// counterfactual snapshot) and the TUI's caption + startup one-shot.
///
/// Each store is locked once and released before the next — never two leaf
/// mutexes at once, and never called while a `Config` guard is held (the stores
/// rank below `Config` in `lockorder.rs`). The caller builds the snapshot under
/// the config lock and drops that guard first.
#[expect(
    clippy::too_many_arguments,
    reason = "the scheduler's stores are separate handles, one parameter each"
)]
pub(crate) fn fill_chain_snapshot_stores(
    snapshot: &mut crate::fallback::ChainSnapshot,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    streaks: &PollStreaks,
    third_party_streaks: &ThirdPartyStreaks,
    kick_blocks: &KickBlocks,
    third_party_names: &HashSet<ProfileName>,
    polled: &HashSet<ProfileName>,
) -> HashMap<String, UsageInfo> {
    snapshot.kick_rejected = kick_rejected_names(kick_blocks, now_epoch_secs());
    // The picker snapshot is built once here and shared with the decision.
    let usage = crate::fallback::usage_snapshot_for_chain(
        store,
        third_party_usage_store,
        third_party_names,
        polled,
        &snapshot.chain,
    );
    snapshot.reading_dead = reading_dead_names(
        &snapshot.chain,
        global_active_held_for(&snapshot.active).map(|held| (&snapshot.active, held)),
        status,
        third_party_status,
        streaks,
        third_party_streaks,
        third_party_names,
        &usage,
    );
    // Freshness lives in the status stores, not in config. Unions BOTH stores
    // (OAuth + third-party) via `decision_fresh_any`, so a fresh third-party
    // member isn't invisible to this walk. A PREFERENCE for the headroom walk, a
    // gate only for a reading-dead active — see `ChainSnapshot::fresh`.
    snapshot.fresh = snapshot
        .chain
        .iter()
        .filter(|m| {
            decision_fresh_any(
                status,
                third_party_status,
                third_party_names.contains(&m.name),
                &m.name,
            )
        })
        .map(|m| m.name.clone())
        .collect();
    usage
}

/// The last "capped active held" line, so the scan logs a held switch once
/// per change of reason rather than on every tick.
static CAPPED_ACTIVE_HELD: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Log why the scan left an active at its weekly cap in place, once per
/// distinct reason. A leaf lock, taken with no other held.
fn note_capped_active_held(line: &str) {
    let Ok(mut last) = CAPPED_ACTIVE_HELD.lock() else {
        return;
    };
    if *last != line {
        line.clone_into(&mut last);
        drop(last);
        logline!("{line}");
    }
}

/// [`scan_auto_switch_leased`] outside a fetch tick: no lease ticket.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_auto_switch(
    config: &crate::profile::ConfigHandle,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    third_party_streaks: &ThirdPartyStreaks,
    third_party_broken: &ThirdPartyBroken,
    skipped_unreadable: &SkippedUnreadable,
    streaks: &PollStreaks,
    kick_blocks: &KickBlocks,
    activity: &ActivityStore,
    pending_switch: &PendingSwitch,
    pending_switch_off: &PendingSwitchOff,
) {
    scan_auto_switch_leased(
        config,
        store,
        third_party_usage_store,
        status,
        third_party_status,
        third_party_streaks,
        third_party_broken,
        skipped_unreadable,
        streaks,
        kick_blocks,
        activity,
        pending_switch,
        pending_switch_off,
        None,
    );
}

/// The global chain scan: queue a switch or a switch-off when the walk says
/// to. The queue write happens only while the tick's `lease` ticket is
/// current, read under the queue's own lock, so a tick that resumed after
/// losing the lease queues nothing. The release takes no queue lock: a release
/// landing between that read and the insert can still queue one decision.
#[expect(
    clippy::too_many_arguments,
    reason = "the scheduler's stores are separate handles, one parameter each"
)]
fn scan_auto_switch_leased(
    config: &crate::profile::ConfigHandle,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    third_party_streaks: &ThirdPartyStreaks,
    third_party_broken: &ThirdPartyBroken,
    skipped_unreadable: &SkippedUnreadable,
    streaks: &PollStreaks,
    kick_blocks: &KickBlocks,
    _activity: &ActivityStore,
    pending_switch: &PendingSwitch,
    pending_switch_off: &PendingSwitchOff,
    lease: Option<LeaseTicket<'_>>,
) {
    // Skip when a previous decision is still pending. Each lock is acquired
    // and dropped before the next — never two leaf mutexes at once.
    {
        let Ok(p) = pending_switch.lock() else { return };
        if !p.is_empty() {
            return;
        }
    }
    {
        // Pending switch-off not yet applied — skip until UI drains it.
        let Ok(off) = pending_switch_off.lock() else {
            return;
        };
        if *off {
            return;
        }
    }
    // Clone the live broken map first (rank 295 below config 400), then
    // intersect it with the SAME config snapshot the chain is built from below —
    // a repair landing since the last tick drops the name at once instead of
    // pairing fresh config with a stale entry list.
    let broken_snapshot: HashMap<String, u64> = third_party_broken
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    // A member the last drain skipped for an unreadable store rejoins the walk
    // only once its `stored_login` reads again: re-read each skipped name
    // lock-free at the top of the scan, drop the healed ones, and carry the
    // still-unreadable set into the snapshot the walk excludes on.
    let skipped_names: HashSet<ProfileName> = current_skipped_unreadable(skipped_unreadable);
    // Snapshot under `config` only — drop guard before taking `usage_store`.
    let (
        snapshot,
        without_snapshot,
        key_rejected,
        key_rejected_without_active,
        third_party_names,
        polled,
    ) = {
        let Ok(cfg) = config.lock() else { return };
        let key_rejected: HashSet<ProfileName> =
            current_key_rejected_names(&broken_snapshot, &cfg.profiles)
                .into_iter()
                .collect();
        let snapshot = crate::fallback::snapshot_chain(&cfg, &key_rejected);
        // The counterfactual run rebuilds the COMPLETE chain from the same
        // config with only the active removed from the key-rejected set, so
        // every member's home/preferred judgment is recomputed — a sibling
        // whose bare `preferred` flag stands down once the active reclaims a
        // day claim must read that truth, not the with-rejection one.
        let active = snapshot.as_ref().map(|s| s.active.clone());
        let key_rejected_without_active = match &active {
            Some(a) => {
                let mut set = key_rejected.clone();
                set.remove(a);
                set
            }
            None => key_rejected.clone(),
        };
        let without_snapshot = crate::fallback::snapshot_chain(&cfg, &key_rejected_without_active);
        // The picker's third-party classification, off the same predicate the
        // disk readers key on — computed under the same config hold the chain
        // snapshots are built from, so the set cannot drift from the members.
        let third_party_names: HashSet<ProfileName> = cfg
            .profiles
            .iter()
            .filter(|p| p.usage_cache_is_third_party())
            .map(|p| p.name.clone())
            .collect();
        let polled = polled_third_party_names(&cfg);
        (
            snapshot,
            without_snapshot,
            key_rejected,
            key_rejected_without_active,
            third_party_names,
            polled,
        )
    };
    let Some(mut snapshot) = snapshot else {
        return;
    };
    let Some(mut without_snapshot) = without_snapshot else {
        return;
    };
    // Not config state, so `snapshot_chain` can't fill it: the walk skips
    // switch-grade kick-rejected members, a rejected ACTIVE bypasses the
    // exhaustion gate (its usage reads idle while inference is refused), and
    // the dead-reading/fresh verdicts live in the status/streak stores. The
    // store-side fill runs once on `snapshot`; the kick/reading-dead/fresh
    // fields read only the member NAMES, which the two builds share, so they
    // clone into `without_snapshot` unchanged.
    let usage = fill_chain_snapshot_stores(
        &mut snapshot,
        store,
        third_party_usage_store,
        status,
        third_party_status,
        streaks,
        third_party_streaks,
        kick_blocks,
        &third_party_names,
        &polled,
    );
    without_snapshot.kick_rejected = snapshot.kick_rejected.clone();
    without_snapshot.reading_dead = snapshot.reading_dead.clone();
    without_snapshot.fresh = snapshot.fresh.clone();
    // The skip set is a target exclusion, never an active-side fact: both runs
    // share it, unlike `key_rejected`, which the without-run strips from the
    // active alone.
    snapshot.skipped_unreadable = skipped_names.into_iter().collect();
    without_snapshot.skipped_unreadable = snapshot.skipped_unreadable.clone();
    // What a bare session runs is unknown, so a member on record as refusing a
    // credit-billed request is passed over by the global account's headroom
    // and home passes and taken after its serving-sink pass, ahead of a
    // spend-armed active or member and a dead sink: its reading may read clear
    // while Claude Code refuses. A skip only, never the credit demand that
    // would widen the cap check to every member. A reading-dead active takes a
    // fresh one ahead of any sink.
    snapshot.credit_skip = crate::fallback::credit_refused_members(&snapshot);
    without_snapshot.credit_skip = snapshot.credit_skip.clone();
    // A third-party member whose api KEY the provider rejected is dead like an
    // OAuth auth-broken member — not config state (live only), so
    // `snapshot_chain` can't fill it: union the live set into `broken` so the
    // actionability bypass and the walk's target exclusion both treat it dead.
    // The without-run unions the set MINUS the active, so the active's own key
    // rejection is the one fact removed while every sibling's stays.
    snapshot.broken.extend(key_rejected.iter().cloned());
    without_snapshot
        .broken
        .extend(key_rejected_without_active.iter().cloned());

    // Only act on a reading worth acting on. The rule, and the bypasses that keep
    // it from wedging the scan, live in `reading_is_actionable` — shared with the
    // per-session leg, which applies it to each session's own member.
    let active_capped = usage.get(snapshot.active.as_str()).is_some_and(|info| {
        crate::fallback::weekly_blocked_info(
            info,
            now_epoch_secs(),
            crate::fallback::WEEKLY_HARD_BLOCK_PCT,
        )
    });
    if !reading_is_actionable(
        &snapshot,
        status,
        third_party_status,
        streaks,
        third_party_streaks,
        third_party_names.contains(&snapshot.active),
    ) {
        if active_capped {
            note_capped_active_held(&format!(
                "{}: at its weekly cap, but the reading is not actionable (status {:?}); no switch",
                snapshot.active,
                status
                    .lock()
                    .ok()
                    .and_then(|m| m.get(snapshot.active.as_str()).copied()),
            ));
        }
        return;
    }

    let decision = crate::fallback::next_auto_switch_decision_with_usage(
        &snapshot,
        &without_snapshot,
        &usage,
        &third_party_names,
        crate::fallback::ActiveBurnRate::FromDisk,
        false,
        false,
    );
    if active_capped && decision.is_none() {
        note_capped_active_held(&format!(
            "{}: at its weekly cap, but the walk found no member to switch to",
            snapshot.active
        ));
    }
    match decision {
        Some(crate::fallback::AutoSwitchDecision {
            action: crate::fallback::SwitchAction::To(name),
            key_rejection_necessary,
        }) => {
            // The record carries WHY this switch-away was queued: the active's
            // key rejection (its recorded fingerprint) only when the evaluator
            // judged that fact necessary for THIS action, else none. An
            // independently exhausted/home/overlap move comes out cause-absent,
            // so a stale mark beside a since-converted name never drops it.
            let key_rejected_cause = if key_rejection_necessary {
                broken_snapshot
                    .get(snapshot.active.as_str())
                    .copied()
                    .map(|fp| (snapshot.active.to_string(), fp))
            } else {
                None
            };
            if let Ok(mut p) = pending_switch.lock()
                && lease_is_current(lease)
            {
                p.insert(PendingSwitchTarget {
                    target: name,
                    key_rejected_cause,
                });
            }
        }
        Some(crate::fallback::AutoSwitchDecision {
            action: crate::fallback::SwitchAction::Off,
            ..
        }) => {
            if let Ok(mut off) = pending_switch_off.lock()
                && lease_is_current(lease)
            {
                *off = true;
            }
        }
        None => {}
    }
}

/// One live session's evaluation inputs, carried out of the `config` hold so the
/// walk itself runs lock-free.
struct SessionDecision {
    snapshot: crate::fallback::ChainSnapshot,
    /// The member this session's link resolves to — what the walk starts from.
    member: ProfileName,
    /// Whether `member` serves inference from its own endpoint + token, so its
    /// usage credits are never spent by this session: trigger a skips it.
    own_inference: bool,
    /// The launch transport `snapshot_session_chain` folded into the snapshot,
    /// re-carried so the walk re-checks a pick through the SAME gate the
    /// executor's install branch runs
    /// ([`crate::runtime::swap_target_precondition`]).
    launch: crate::runtime::LaunchTransport,
    row: crate::live_sessions::LiveSession,
}

/// The conversation id of the session whose `claude` child is recorded on the
/// row: its Claude Code session record's `sessionId`, read from the row's
/// `sessions` dir. `None` when the record is absent or names another pid, or
/// on an older row with no recorded child pid (which also lacks the launch
/// demand, so neither trigger moves it).
///
/// A `claude` wrapper that spawns the real binary without `exec` writes its
/// record under the grandchild's pid, which this direct lookup does not reach;
/// the sessions dir has no descendant index, so a walk would read every record
/// each tick — the join stays direct.
fn session_conversation_id(row: &crate::live_sessions::LiveSession) -> Option<String> {
    let pid = row.claude_pid?;
    let dir = crate::session_record::session_sessions_dir(row)?;
    crate::session_record::session_record(&dir, pid).map(|r| r.session_id)
}

/// Whether a conversation the row joined is ambiguous: some live process other
/// than the row's own `claude_pid` holds a session record naming it. With a
/// second live claimant the 429 cannot be attributed to this session, so it
/// must neither latch nor mark. `live_claims` is built once per scan by
/// [`scan_session_switches`], for the conversations this drain names only.
fn conversation_ambiguous(
    live_claims: &HashMap<String, HashSet<u32>>,
    conv: &str,
    own_claude_pid: Option<u32>,
) -> bool {
    live_claims
        .get(conv)
        .is_some_and(|pids| pids.iter().any(|&pid| Some(pid) != own_claude_pid))
}

/// One live process's claim on a conversation: its pid, its session record,
/// and whether that record sits in the global `~/.claude/sessions`.
type ConversationClaim = (u32, crate::session_record::SessionRecord, bool);

/// The live claimants of each conversation this drain holds a 429 for, and,
/// `with_turns`, each one it holds a successful turn for. It reads every
/// sessions dir a live row reads (chain or not, isolated or not) plus the
/// global `~/.claude/sessions`, deduped by canonical path (a shared runtime's
/// sessions dir is a symlink to the global one, and a `--bg` session writes its
/// record there even under a runtime tree). A record counts only while its
/// process is the one the record names — a dead pid or a recycled pid's stale
/// record does not. Where no start compare or liveness probe exists the check
/// is always false, so nothing claims anything: the accepted degraded case.
/// Empty when the drain names no such conversation, so the common tick pays no
/// record reads.
fn live_conversation_claims(
    drained: &crate::tps::SpendCapDrain,
    with_turns: bool,
) -> HashMap<String, Vec<ConversationClaim>> {
    let mut claims: HashMap<String, Vec<ConversationClaim>> = HashMap::new();
    let mut convs: HashSet<&str> = drained.pending.keys().map(String::as_str).collect();
    if with_turns {
        convs.extend(drained.turns_by_model.keys().map(String::as_str));
    }
    if convs.is_empty() {
        return claims;
    }
    let global = crate::profile::claude_dir()
        .ok()
        .and_then(|dir| crate::canonical::identity(dir.join("sessions")).ok());
    let mut dirs: HashSet<std::path::PathBuf> = HashSet::new();
    for row in crate::live_sessions::list() {
        let Some(dir) = crate::session_record::session_sessions_dir(&row) else {
            continue;
        };
        if let Ok(id) = crate::canonical::identity(&dir) {
            dirs.insert(id);
        }
    }
    dirs.extend(global.clone());
    for dir in dirs {
        let in_global = global.as_ref() == Some(&dir);
        for (pid, record) in live_records_naming(&dir, &convs) {
            claims
                .entry(record.session_id.clone())
                .or_default()
                .push((pid, record, in_global));
        }
    }
    claims
}

/// The records in `dir` naming one of `convs`, each with its pid, whose process
/// is still the one the record names
/// ([`crate::session_record::process_matches_record`]).
fn live_records_naming(
    dir: &std::path::Path,
    convs: &HashSet<&str>,
) -> Vec<(u32, crate::session_record::SessionRecord)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let pid = name.to_str()?.strip_suffix(".json")?.parse::<u32>().ok()?;
            // A record name of 0 or above `i32::MAX` is not a process id `kill`
            // can probe as one process (0 and negative pids address a process
            // group): skip it.
            if pid == 0 || pid > i32::MAX.unsigned_abs() {
                return None;
            }
            let record = crate::session_record::session_record(dir, pid)?;
            (convs.contains(record.session_id.as_str())
                && crate::session_record::process_matches_record(pid, &record))
            .then_some((pid, record))
        })
        .collect()
}

/// Whether the session reads the current member's credential store: its
/// `launch_store` names a file under that member's profile dir, or is absent
/// on a legacy row that never recorded one. A 429 drained while the row still
/// names the outgoing store is that member's, not the incoming one's, so it
/// must not latch against the member the session just moved to. Matched by
/// profile dir, never exact file, so a sidecar appearing or going between
/// `session-token.json` and `credentials.json` does not suppress trigger b.
fn reads_member_store(row: &crate::live_sessions::LiveSession, member: &ProfileName) -> bool {
    match row.launch_store.as_deref() {
        None => true,
        Some(store) => crate::profile::profile_dir(member).is_ok_and(|dir| store.starts_with(&dir)),
    }
}

/// Per-session fallback: decide which chain member each chain-following live
/// session should be on, and write it into that session's registry row.
///
/// The DECISION half only. Nothing here touches a link, a marker, or a credential
/// file — the session's own watchdog executes the swap
/// ([`crate::runtime::SessionSwap::poll`]), and stays the safety gate for
/// everything this leg can only guess at from outside the child process.
///
/// **The retry is the recomputation.** A dropped write needs no queue and must not
/// be given one: the decision is re-derived from scratch every tick, so a failed
/// write self-heals within one interval, and `lock.rs` logs a state-lock timeout
/// once at the lock layer already.
///
/// Lock order is the shape of this function. Snapshot under `config` (400), DROP
/// it, evaluate lock-free, then take the state flock (500) ONCE for the whole
/// batch — `with_state_lock` is reentrant, so the `update_as_daemon` calls nested
/// inside it take no second flock, where per-session acquisition would expose one
/// tick to N × `STATE_LOCK_TIMEOUT`. Holding `config` across that flock would
/// lengthen contention for every other clauth process (the same reason
/// `ProfileTtl` ranks outside `State`), and no pending-switch lock is held
/// anywhere here: those rank OUTSIDE the flock (1500/1700 vs 500), so holding one
/// across the write inverts the order.
///
/// **Backward wall-clock steps.** The latch and mark inserts compare the 429
/// row's wall-clock `timestamp` against the row's `started_at` and swap stamp,
/// so a backward step across a swap (a VM resume, a manual date set, an NTP
/// step) makes a genuine 429 read older than the stamp: trigger b is suppressed
/// until the wall clock passes the stamp again. It self-heals; trigger a reads
/// live usage, never a transcript stamp, and is unaffected.
///
/// **Unobserved swap-backs.** A latch is pruned only by a scan this process
/// runs, so a member round trip `X -> Y -> X` it never observes (a lease
/// handoff while another process holds the scheduler, two swaps inside one
/// tick) leaves the `X` stint's latch standing on the same id and `started_at`,
/// and it fires once the row is back on `X`. One spurious move off `X`, onto a
/// member the walk had already judged worse; the next scan this process runs
/// prunes it.
#[expect(
    clippy::too_many_arguments,
    reason = "the scheduler's stores are separate handles, one parameter each"
)]
fn scan_session_switches(
    config: &crate::profile::ConfigHandle,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    third_party_streaks: &ThirdPartyStreaks,
    third_party_broken: &ThirdPartyBroken,
    streaks: &PollStreaks,
    kick_blocks: &KickBlocks,
    skipped_unreadable: &SkippedUnreadable,
    timed_out: Option<&AtomicBool>,
    lease: Option<LeaseTicket<'_>>,
) {
    let rows: Vec<crate::live_sessions::LiveSession> = crate::live_sessions::list()
        .into_iter()
        // An isolated session runs a throwaway tree that is deliberately not
        // part of any chain, and the executor refuses it outright. The liveness
        // probe half lives in [`row_follows_chain_live`], shared with the
        // mid-storm kick gate so the two legs cannot disagree about which
        // sessions count.
        .filter(row_follows_chain_live)
        .collect();
    // Every live chain-following row's id, taken before the config hold: the
    // credit-seen mark's prune below keys on THIS — a row whose member is
    // briefly out of the chain still counts as live, and dropping its mark
    // would walk it back onto a capped member on the next scan.
    let row_ids: HashSet<String> = rows.iter().map(|r| r.session_id.clone()).collect();
    // The session's own spend-cap 429s: the drain's half the scheduler
    // consumes, each conversation's one winner. Drained here, before the early
    // return, so a 429 for a conversation with no live chain row is consumed
    // now rather than delivered to a session that appears later (a resume keeps
    // the conversation id); so are the successful turns per model the durable
    // credit refusals read. A file's success record is not drained: the scan
    // below pulls it from the producer while judging a latch or a credit
    // refusal, so no early return can consume one. The global account's bare
    // sessions read the drain first: they hold no chain row.
    let drained: crate::tps::SpendCapDrain =
        TPS_PRODUCER.with(|p| p.borrow_mut().drain_spend_cap());
    // Every live claim on a conversation this drain holds a 429 for, plus one a
    // successful turn names while a credit refusal is on record or this drain
    // writes one, read once for the durable refusals and, below, the rows'
    // ambiguity check.
    let with_turns = !drained.turns_by_model.is_empty()
        && (!drained.pending.is_empty() || any_credit_refusal(config));
    let claims = live_conversation_claims(&drained, with_turns);
    let placed = note_credit_refusal_records(config, &drained, &claims, now_ms(), timed_out, lease);
    if rows.is_empty() {
        // No live chain row means every latched 429 and credit-seen mark is
        // stale: a session that ends while its 429 is latched must not hand it
        // to a later session that reuses its `<pid>-<seq>` id.
        SPEND_CAP_LATCH.with(|l| l.borrow_mut().clear());
        SPEND_CAP_CREDIT_SEEN.with(|s| s.borrow_mut().clear());
        return;
    }

    // The conversation id each live row joins, read once before the config hold
    // (the mark insert below, the new-latch insert, the ambiguity check and the
    // changed-conversation drop need it). Every row is read when this drain
    // holds a 429 to attribute; otherwise only a row holding a latch is, so a
    // tick with neither pays no record reads. A live latch is judged against
    // the conversation IT stored; this join only says whether the row still
    // sits in that one.
    let read_all = !drained.pending.is_empty();
    let mut conv_of: HashMap<String, String> = HashMap::new();
    for row in &rows {
        let holds = SPEND_CAP_LATCH.with(|l| l.borrow().contains_key(&row.session_id));
        if !read_all && !holds {
            continue;
        }
        if let Some(conv) = session_conversation_id(row) {
            conv_of.insert(row.session_id.clone(), conv);
        }
    }
    // A conversation with a pending 429 in this drain is ambiguous when any
    // live process other than the row's own `claude_pid` holds a session
    // record naming it: the 429 row names no process, so it cannot be
    // attributed. Only a pending 429 needs the verdict: a recovery only drops
    // what a 429 left.
    let live_claims: HashMap<String, HashSet<u32>> = claims
        .iter()
        .map(|(conv, claimants)| {
            (
                conv.clone(),
                claimants.iter().map(|(pid, _, _)| *pid).collect(),
            )
        })
        .collect();
    // The credit-seen mark inserts over `rows`, before the config hold, so a
    // 429 drained in a scan where the row's member is briefly out of the chain
    // still marks the session — the same reason `row_ids` is taken here. Gated
    // on the session's own life and not ambiguous, and keyed by the row's
    // `started_at` so a reused id never inherits it.
    for row in &rows {
        let Some(conv) = conv_of.get(&row.session_id) else {
            continue;
        };
        if conversation_ambiguous(&live_claims, conv, row.claude_pid) {
            continue;
        }
        let Some(pending) = drained.pending.get(conv) else {
            continue;
        };
        if pending.ts > row.started_at {
            SPEND_CAP_CREDIT_SEEN.with(|s| {
                s.borrow_mut()
                    .insert(row.session_id.clone(), row.started_at)
            });
        }
    }

    // The credit-billed family set is global, read once for the whole scan —
    // never per row, and never under the config hold.
    let billed = crate::claude_json::credit_billed_families();
    // Clone the live broken map first (rank 295 below config 400), then
    // intersect with the SAME config snapshot `snapshot_session_chain` folds
    // into each member's home judgment below.
    let broken_snapshot: HashMap<String, u64> = third_party_broken
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    // The session walk honours the skip set READ ONLY: the global scan ran first
    // on the same tick off the same stores and already healed it, so this leg
    // clones the set as-is rather than re-reading each skipped member's store.
    let skipped_names: HashSet<ProfileName> = read_skipped_unreadable(skipped_unreadable);
    // Snapshot under `config` only, exactly as `scan_auto_switch` does: holding it
    // while taking `usage_store` is the `App::apply_usage` inversion.
    let (chain, pending, key_rejected, third_party_names, polled) = {
        let Ok(cfg) = config.lock() else {
            // Rows are non-empty here (the empty-rows arm above returned), so a
            // dead session's latch and mark must still be pruned: the loop that
            // builds `live_latch_members` never ran.
            SPEND_CAP_LATCH.with(|l| {
                l.borrow_mut()
                    .retain(|session_id, _| row_ids.contains(session_id));
            });
            SPEND_CAP_CREDIT_SEEN.with(|s| {
                s.borrow_mut()
                    .retain(|session_id, _| row_ids.contains(session_id));
            });
            return;
        };
        let key_rejected: HashSet<ProfileName> =
            current_key_rejected_names(&broken_snapshot, &cfg.profiles)
                .into_iter()
                .collect();
        let third_party_names: HashSet<ProfileName> = cfg
            .profiles
            .iter()
            .filter(|p| p.usage_cache_is_third_party())
            .map(|p| p.name.clone())
            .collect();
        let polled = polled_third_party_names(&cfg);
        let chain: Vec<String> = cfg
            .state
            .fallback_chain
            .iter()
            .map(|n| n.as_str().to_string())
            .collect();
        let pending: Vec<SessionDecision> = rows
            .into_iter()
            .filter_map(|row| {
                // `current_member` is `None` until a session's FIRST swap, which
                // is every session most of the time.
                let member = ProfileName::from(
                    row.current_member
                        .clone()
                        .unwrap_or_else(|| row.start_profile.clone()),
                );
                // The transport this session BOOTED with, not what its start
                // profile reads now. A row written by this clauth records it
                // (`boot_transport`); only an older row reconstructs from the
                // start profile, and that reconstruction keeps the row's own
                // `?` drop when the profile is gone.
                let launch = match &row.boot_transport {
                    Some(transport) => transport.clone(),
                    None => crate::runtime::LaunchTransport::of(
                        cfg.find(&ProfileName::from(row.start_profile.clone()))?,
                    ),
                };
                let snapshot =
                    crate::fallback::snapshot_session_chain(&cfg, &member, &launch, &key_rejected)?;
                let own_inference = cfg
                    .find(&member)
                    .is_some_and(crate::claude::has_own_inference_endpoint);
                Some(SessionDecision {
                    snapshot,
                    member,
                    own_inference,
                    launch,
                    row,
                })
            })
            .collect();
        (chain, pending, key_rejected, third_party_names, polled)
    };

    let kick_rejected = kick_rejected_names(kick_blocks, now_epoch_secs());
    // The chain members with a credit refusal on record, read once for every
    // row the scan walks, off the disk and under no guard.
    let refused_on_record: Vec<ProfileName> = chain
        .iter()
        .map(|name| ProfileName::from(name.as_str()))
        .filter(|name| crate::profile_cache::credit_refusal(name).is_some())
        .collect();
    let mut writes: Vec<(String, String, usize, bool)> = Vec::new();
    // Live session id -> member, for every row this scan walks, so the prune
    // below drops latch entries whose session ended or moved.
    let mut live_latch_members: HashMap<String, String> = HashMap::new();
    for SessionDecision {
        mut snapshot,
        member,
        own_inference,
        launch,
        row,
    } in pending
    {
        // Neither of these is config state, so `snapshot_session_chain` cannot fill
        // them — same split `scan_auto_switch` works to. `reading_dead` follows the
        // same split again (issue #83's dead-reading bypass). The picker snapshot
        // is built once and shared with the walk below. The three store/status
        // reads run over the strict chain PLUS the members dropped ONLY on
        // `ModelsDiffers`: a relaxed (credit-leave) member merged back in below
        // is then judged fresh and clear like any other member, instead of being
        // skipped for never appearing in the strict chain's fresh set. Extra
        // entries for members never merged are inert — the walk reads only the
        // names in `snapshot.chain`.
        snapshot.kick_rejected = kick_rejected.clone();
        snapshot.broken.extend(key_rejected.iter().cloned());
        let mut walk_members: Vec<crate::fallback::ChainMember> =
            Vec::with_capacity(snapshot.chain.len() + snapshot.models_differ.len());
        walk_members.extend(snapshot.chain.iter().cloned());
        walk_members.extend(snapshot.models_differ.iter().cloned());
        let usage = crate::fallback::usage_snapshot_for_chain(
            store,
            third_party_usage_store,
            &third_party_names,
            &polled,
            &walk_members,
        );
        snapshot.reading_dead = reading_dead_names(
            &walk_members,
            session_member_held_for(&row).map(|held| (&member, held)),
            status,
            third_party_status,
            streaks,
            third_party_streaks,
            &third_party_names,
            &usage,
        );
        snapshot.fresh = walk_members
            .iter()
            .filter(|m| {
                decision_fresh_any(
                    status,
                    third_party_status,
                    third_party_names.contains(&m.name),
                    &m.name,
                )
            })
            .map(|m| m.name.clone())
            .collect();
        // The skip set is a target exclusion, never an active-side fact; the
        // session snapshot carries the SAME read-only set every pass of the walk
        // below shares, and the re-walk appends its own rejected names to it.
        snapshot.skipped_unreadable = skipped_names.iter().cloned().collect();
        // The session's own spend-cap 429 row (direct evidence), joined through
        // the row's claude child pid -> its session record's `sessionId`, never
        // by account. A freshly drained 429 is latched only while its row
        // timestamp clears the in-flight grace past the session's last swap (no
        // swap means no grace: a fresh session's first 429 latches at once): a
        // request in flight across the hold answers after it, and its 429
        // belongs to the outgoing member, so the grace lets it age out.
        let reads_store = reads_member_store(&row, &member);
        let latch_after = swap_grace_end(&row);
        if let Some(conv) = conv_of.get(&row.session_id) {
            // The latch lands only when the session reads the current member's
            // store: a 429 drained while the row still names the outgoing store
            // is that member's, not the incoming one's, so it must not latch
            // against the member the session just moved to. The mark rides the
            // same branch, so latch ⊆ mark holds structurally.
            //
            // It lands too only for a 429 the drain placed on that member: one
            // placed on no one, or kept off the record, would move the session
            // with nothing to keep the walk from bringing it back for the next
            // one.
            if !conversation_ambiguous(&live_claims, conv, row.claude_pid)
                && reads_store
                && let Some(pending) = drained.pending.get(conv)
                && pending.ts > latch_after
                && placed.get(conv) == Some(&member)
            {
                SPEND_CAP_LATCH.with(|l| {
                    l.borrow_mut().insert(
                        row.session_id.clone(),
                        SpendCapLatchEntry {
                            member: member.as_str().to_owned(),
                            started_at: row.started_at,
                            conv: conv.clone(),
                            fact: pending.clone(),
                        },
                    );
                });
                SPEND_CAP_CREDIT_SEEN.with(|s| {
                    s.borrow_mut()
                        .insert(row.session_id.clone(), row.started_at)
                });
            }
        }
        // Judge this row's live latch against the conversation it latched under
        // and the producer's success record for the latched file, whatever this
        // scan could join: a scan where the session record is unreadable still
        // runs it, so a success read then drops the latch on this scan rather
        // than never. A row whose record this scan read and found naming a
        // DIFFERENT conversation drops the latch outright, before trigger b
        // reads it: a `/clear` keeps the pid (the row) but starts a new
        // conversation, so the old conversation's stint ended with its file.
        SPEND_CAP_LATCH.with(|l| {
            let mut latches = l.borrow_mut();
            let changed = latches.get(&row.session_id).is_some_and(|latched| {
                conv_of
                    .get(&row.session_id)
                    .is_some_and(|conv| conv != &latched.conv)
            });
            if changed {
                latches.remove(&row.session_id);
                return;
            }
            let Some(latched) = latches.get_mut(&row.session_id) else {
                return;
            };
            // Pull the latched line's current position before judging: a re-read
            // in a new life of the same path moved the line, so the success must
            // be compared against where it lies now, not where it lay when it
            // latched. The producer keeps the record for its whole life, so a
            // scan that skipped this block loses nothing. A position at another
            // path never moves the latch.
            if let Some(uuid) = latched.fact.uuid.as_deref()
                && let Some((life, end)) = TPS_PRODUCER.with(|p| {
                    p.borrow()
                        .spend_cap_position(&latched.conv, uuid, &latched.fact.file)
                })
            {
                latched.fact.life = life;
                latched.fact.end = end;
            }
            // Line order within one file life decides: a success lies after the
            // latched 429 when its end offset is greater in the same life.
            // Stamps never overrule that. Only when the latched line's pulled
            // position is absent (a 429 without a `uuid`) or sits in a
            // different file life than the success (a new life whose bytes no
            // longer hold the 429's line) are the stamps compared; that
            // residual covers a success whose line order against the 429 the
            // producer cannot know.
            let recovered = TPS_PRODUCER
                .with(|p| {
                    p.borrow()
                        .spend_cap_recovery(&latched.conv, &latched.fact.file)
                })
                .is_some_and(|recovery| {
                    recovery.lies_after(latched.fact.life, latched.fact.end, latched.fact.ts)
                });
            if recovered {
                latches.remove(&row.session_id);
            }
        });
        live_latch_members.insert(row.session_id.clone(), member.as_str().to_owned());
        // The latch fires only for the row's current stint: the entry stores the
        // `started_at` it landed under and reads only while that equals the
        // row's now (a reused id never re-fires a dead session's 429), on the
        // same member it latched against.
        let trigger_b = SPEND_CAP_LATCH.with(|l| {
            l.borrow().get(&row.session_id).is_some_and(|latched| {
                latched.member == member.as_str() && latched.started_at == row.started_at
            })
        });
        let credit_seen = SPEND_CAP_CREDIT_SEEN
            .with(|s| s.borrow().get(&row.session_id) == Some(&row.started_at));
        // The gate reads OAuth-first with the third-party fallback, the same rule
        // the candidate fill above applies through `decision_fresh_any` — so a
        // pure-third-party session's member is no longer invisible to it. A
        // third-party-launched session is still a SINGLETON chain
        // (`swap_eligible`'s `is_oauth` arm drops every other member), so its
        // now-visible reading opens this gate but the walk has no target to move
        // to; nothing changes for such a session. Relaxing that arm
        // (same-provider swapping is the obvious next ask) gives the reading a
        // real target to reach.
        //
        // Freshness: a credit-billed leave joins this rule (a stale cap reading
        // may be last month's); the session's own 429 bypasses it (the 429 row
        // is direct evidence).
        let reading_actionable = reading_is_actionable(
            &snapshot,
            status,
            third_party_status,
            streaks,
            third_party_streaks,
            third_party_names.contains(&member),
        );
        if !reading_actionable && !trigger_b {
            continue;
        }
        // A credit-billed launch demand leaves a capped member at once —
        // gate-independent like a known start demand, so it reads the raw cap
        // verdict, never `check_credit_cap`. The freshness gate above is its
        // hard requirement: a stale cap reading may be last month's.
        let credit_billed_launch = row
            .launch_families
            .as_deref()
            .is_some_and(|families| families.iter().any(|f| billed.contains(f)));
        let trigger_a = !own_inference
            && credit_billed_launch
            && usage
                .get(member.as_str())
                .is_some_and(crate::usage::UsageInfo::credit_capped);
        let must_leave = trigger_a || trigger_b;
        // A credit-cap leave may land on a member whose `[models]` differ, so
        // the members the strict swap-eligibility skip dropped ONLY on that
        // ground merge back in — on-disk order, once, under no config hold.
        // Gated on the row's `credit_leave_aware`: a session still running an
        // older binary reads false and keeps the strict chain, so a relaxed
        // intent is never written where its executor would refuse it.
        if must_leave && row.credit_leave_aware && !snapshot.models_differ.is_empty() {
            let mut merged: Vec<crate::fallback::ChainMember> =
                Vec::with_capacity(snapshot.chain.len() + snapshot.models_differ.len());
            for name in &chain {
                if let Some(m) = snapshot
                    .chain
                    .iter()
                    .find(|m| m.name.as_str() == name.as_str())
                {
                    merged.push(m.clone());
                } else if let Some(m) = snapshot
                    .models_differ
                    .iter()
                    .find(|m| m.name.as_str() == name.as_str())
                {
                    merged.push(m.clone());
                }
            }
            snapshot.chain = merged;
            snapshot.models_differ.clear();
        }
        // The credit demand the walk's target passes read the raw cap against:
        // a credit-billed launch stays credit-billed after the leave lands, so
        // the home passes must keep skipping the capped member it just left
        // (whatever that member's gate). `credit_seen` carries that past the
        // member change — an unknown-demand session moved off a capped member by
        // its own 429 must not be walked back onto it once the per-member latch
        // is pruned — and it already covers the current stint: every latch
        // insert also marks the session, so the latch adds no term here.
        // `must_leave` above only opens the leave guard.
        let credit_demand = credit_billed_launch || credit_seen;
        // A member on record as refusing a credit-billed request, this session's
        // own refusal or another's, in any process, reads capped for this one
        // while its credit demand holds, in every pass but the last, measured or
        // probed: what keeps a credit-billed session off it is the refusal, never
        // a reading that may carry no credit figures. An account whose credits
        // are spent still serves what the plan covers, so a session with no
        // credit demand can land on it. With every other pass spent, the session
        // takes it rather than stay on a spent member and collect 429s.
        if credit_demand {
            snapshot.credit_refused = refused_on_record.clone();
        }
        // `Off` means "sign every account out", which has no per-session form: a
        // session cannot be left credential-less mid-flight and there is no member
        // name to write. It, and a stay-put `None`, leave the row as it stands.
        //
        // The walk's first clear pick may be a member the executor would refuse:
        // its in-memory profile still says "login" while its committed store is
        // now torn or empty (the stale-config race a failed reload leaves), or a
        // readable login beside a `config.toml` that no longer parses. The leg
        // therefore re-checks its pick through the SAME gate the executor's
        // install branch runs (`swap_target_precondition`) and steps past any
        // refusal — one function, so the checks cannot drift. The `launch` it
        // passes is the boot transport the row records, so the preference and the
        // executor judge one value for a session this clauth launched; a row an
        // older clauth wrote carries no record, and for those the leg
        // reconstructs the launch from the start profile as it reads now (the
        // residual `crate::fallback::snapshot_session_chain`'s doc carries).
        // Neither rejection marks the shared skip store: the leg
        // re-checks its pick every tick, so it needs no memory of the rejection,
        // and the daemon keeps its own ruled defer/give-up lines for a member
        // whose store stays unreadable. Each rejection lands in the snapshot's
        // skip list and the walk re-runs, so at most one check per re-walk,
        // bounded by the chain length.
        let target = loop {
            let picked = match crate::fallback::next_auto_switch_target_with_usage(
                &snapshot,
                &usage,
                &third_party_names,
                crate::fallback::ActiveBurnRate::FromDisk,
                must_leave,
                credit_demand,
            ) {
                Some(crate::fallback::SwitchAction::To(name)) => name,
                _ => break None,
            };
            let picked_name = ProfileName::from(picked.as_str());
            let models = if must_leave {
                crate::runtime::ModelsRule::Any
            } else {
                crate::runtime::ModelsRule::Equal
            };
            if crate::runtime::swap_target_precondition(&picked_name, &launch, models).is_ok() {
                break Some(picked);
            }
            snapshot.skipped_unreadable.push(picked_name);
        };
        let Some(target) = target else {
            continue;
        };
        // The cursor indexes the ON-DISK chain. `snapshot.chain` is filtered
        // (disabled members, and the swap-eligibility skip), so an index into it is
        // a different number the moment any member is dropped.
        let Some(cursor) = chain.iter().position(|n| n == &target) else {
            continue;
        };
        // Already what the row says: rewriting it every tick would take the
        // cross-process flock for nothing. A dropped write still self-heals, since
        // the row then differs from the decision this comparison is made against.
        // The leave reason rides the same comparison, so a reason change on an
        // unchanged intent still rewrites the flag.
        if row.intended_member.as_deref() == Some(target.as_str())
            && row.chain_cursor == Some(cursor)
            && row.credit_leave == must_leave
        {
            continue;
        }
        writes.push((row.session_id, target, cursor, must_leave));
    }
    // Prune the latch: an entry whose session ended (no live row) or whose
    // member changed is stale — the 429 was for the old stint, and must not
    // re-fire after a swap-back.
    SPEND_CAP_LATCH.with(|l| {
        l.borrow_mut().retain(|session_id, latched| {
            live_latch_members.get(session_id) == Some(&latched.member)
        });
    });
    // Prune the credit-seen mark only for a session that is gone: it survives a
    // member change (the model it runs did not), so the home passes keep
    // reading the raw cap against the member it just left.
    SPEND_CAP_CREDIT_SEEN.with(|s| {
        s.borrow_mut()
            .retain(|session_id, _| row_ids.contains(session_id));
    });
    if writes.is_empty() {
        return;
    }

    let batch = crate::lock::with_state_lock(|_held| {
        // Inside the hold: the next holder's decisions take the same flock, so a
        // current ticket here means no other holder can have written first.
        if !lease_is_current(lease) {
            return Ok(());
        }
        for (session_id, target, cursor, credit_leave) in &writes {
            // A session that died between `list()` and this hold is skipped
            // silently — that is what keeps "no row for this id" from being this
            // leg's ordinary outcome rather than a real failure.
            if crate::live_sessions::get(session_id).is_none() {
                continue;
            }
            if let Err(e) = crate::live_sessions::update_as_daemon(session_id, |fields| {
                fields.set_intended_member(target.as_str());
                fields.set_chain_cursor(*cursor);
                fields.set_credit_leave(*credit_leave);
            }) {
                logline!("clauth: session {session_id} could not be pointed at {target}: {e:#}");
            }
        }
        Ok::<_, anyhow::Error>(())
    });
    if let Err(e) = batch {
        logline!("clauth: per-session fallback decisions deferred to the next tick: {e:#}");
    }
}

/// [`scan_recovery_leased`] outside a fetch tick: no lease ticket.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn scan_recovery(
    config: &crate::profile::ConfigHandle,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    kick_blocks: &KickBlocks,
    pending_switch: &PendingSwitch,
    third_party_broken: &ThirdPartyBroken,
    skipped_unreadable: &SkippedUnreadable,
) {
    scan_recovery_leased(
        config,
        store,
        third_party_usage_store,
        status,
        third_party_status,
        kick_blocks,
        pending_switch,
        third_party_broken,
        skipped_unreadable,
        None,
    );
}

/// Evaluate recovery after switch-off-all: when no active profile is set,
/// scan the fallback chain for any member whose utilization has dropped
/// below its threshold and queue a switch to the first one found, only while
/// the tick's `lease` ticket is current, read under the queue's own lock.
///
/// Lock-safe: acquires `config` (rank 400) then drops before `store` (300)
/// and `pending_switch` (1500) — never two tracked locks at once.
#[allow(clippy::too_many_arguments)]
fn scan_recovery_leased(
    config: &crate::profile::ConfigHandle,
    store: &UsageStore,
    third_party_usage_store: &ThirdPartyUsageStore,
    status: &StatusStore,
    third_party_status: &ThirdPartyStatusStore,
    kick_blocks: &KickBlocks,
    pending_switch: &PendingSwitch,
    third_party_broken: &ThirdPartyBroken,
    skipped_unreadable: &SkippedUnreadable,
    lease: Option<LeaseTicket<'_>>,
) {
    // Skip when a previous switch is still pending.
    if let Ok(p) = pending_switch.lock()
        && !p.is_empty()
    {
        return;
    }

    // Clone the live broken map first (rank 295 below config 400), then
    // intersect it with the SAME config snapshot the member filter and home
    // judgment below are built from.
    let broken_snapshot: HashMap<String, u64> = third_party_broken
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    // A member whose stored login stays unreadable is passed over by the
    // recovery walk exactly like the scan: the drain can never link it, so
    // re-picking it off the stale config would wedge recovery on it forever.
    let skipped: HashSet<ProfileName> = current_skipped_unreadable(skipped_unreadable);

    // Build chain-member snapshot under config lock, then drop before
    // touching store (avoids the config↔store inversion that
    // `next_auto_switch_target` avoids via ChainSnapshot). The walk-order
    // mode rides out of the same lock hold.
    let (members, walk_order, third_party_names, polled): (
        Vec<crate::fallback::ChainMember>,
        crate::profile::WalkOrder,
        HashSet<ProfileName>,
        HashSet<ProfileName>,
    ) = {
        let cfg = match config.lock() {
            Ok(c) => c,
            Err(_) => return,
        };
        let key_rejected: HashSet<ProfileName> =
            current_key_rejected_names(&broken_snapshot, &cfg.profiles)
                .into_iter()
                .collect();
        let third_party_names: HashSet<ProfileName> = cfg
            .profiles
            .iter()
            .filter(|p| p.usage_cache_is_third_party())
            .map(|p| p.name.clone())
            .collect();
        let polled = polled_third_party_names(&cfg);
        let weekly_pct = cfg.state.weekly_switch_threshold_pct();
        // Only scan for recovery after switch-off-all (no active profile).
        if cfg.state.active_profile.is_some() {
            return;
        }
        // An empty chain yields no members, so no switch follows either way: the
        // return only saves the kick-block read and the store clone, so no test
        // pins it.
        if cfg.state.fallback_chain.is_empty() {
            return;
        }
        let walk_order = cfg.state.walk_order();
        (
            cfg.state
                .fallback_chain
                .iter()
                // A disabled, auth-broken, or key-rejected member is not a
                // recovery target. Shares `fallback::walk_excluded` with the
                // render-side walks so the skip list can't drift; canceled is
                // caught inside `find_recovered_member`, off the store's plan.
                .filter(|name| !crate::fallback::walk_excluded(&cfg, name, &key_rejected))
                .map(|name| {
                    let profile = cfg.find(name);
                    crate::fallback::ChainMember {
                        name: name.clone(),
                        threshold: profile
                            .map(crate::fallback::threshold_for)
                            .unwrap_or(crate::fallback::DEFAULT_THRESHOLD),
                        last_resort: profile.is_some_and(|p| p.last_resort),
                        preferred: cfg.is_home_today(name, &key_rejected),
                        max_spend: profile.and_then(|p| p.max_auto_spend).unwrap_or(0.0),
                        weekly_line: profile
                            .map(|p| crate::fallback::member_weekly_line(p, weekly_pct))
                            .unwrap_or(weekly_pct),
                        scoped_line: profile
                            .map(|p| crate::fallback::member_scoped_line(p, weekly_pct))
                            .unwrap_or(weekly_pct),
                        check_scoped: profile.is_none_or(|p| p.check_scoped),
                        check_credit_cap: profile.is_none_or(|p| p.check_credit_cap),
                        own_inference: profile
                            .is_some_and(crate::claude::has_own_inference_endpoint),
                        plan_ends: profile.and_then(|p| p.plan_ends),
                    }
                })
                .collect(),
            walk_order,
            third_party_names,
            polled,
        )
    };

    // Relink only to a member with a confirmed-live read in EITHER store; a
    // synthetic/stale 0% entry would relink to an unverified placeholder (see
    // `decision_fresh`). Third-party-fresh members count too, so a third-party
    // fallback is recoverable after switch-off-all instead of frozen out.
    let members: Vec<crate::fallback::ChainMember> = members
        .into_iter()
        .filter(|m| !skipped.contains(&m.name))
        .filter(|m| {
            decision_fresh_any(
                status,
                third_party_status,
                third_party_names.contains(&m.name),
                &m.name,
            )
        })
        .collect();

    // A switch-grade kick-rejected member is not "recovered" — its idle-looking
    // usage is exactly what the messages-limiter rejection freezes it in. A
    // credit refusal on record does not count here: it says nothing about the
    // windows that switched clauth off, and holding the recovery on it would
    // keep every session signed out after the member reset.
    let unrecovered = kick_rejected_names(kick_blocks, now_epoch_secs());
    let usage = crate::fallback::usage_snapshot_for_chain(
        store,
        third_party_usage_store,
        &third_party_names,
        &polled,
        &members,
    );
    if let Some(name) =
        crate::fallback::find_recovered_member(&members, &usage, &unrecovered, walk_order)
        && let Ok(mut p) = pending_switch.lock()
        && lease_is_current(lease)
    {
        // Recovery has no key-rejected active (it only runs after switch-off), so
        // the record carries no cause and dispatch never revalidates it.
        p.insert(PendingSwitchTarget {
            target: name,
            key_rejected_cause: None,
        });
    }
}

/// Split `snapshot` into the due set and a per-profile next-fetch map.
///
/// Poisoned `last_fetched` returns empty rather than `last=0` (which would mark
/// all profiles due — fetch storm). Profiles currently `Switching` or `Refreshing`
/// are excluded to avoid racing the switch worker on `TokenList` or `rotate_one_inner`
/// on the single-use refresh token, and so is a leg whose last worker is still
/// running late, so a hang costs one worker rather than one per tick. Poisoned
/// activity mutex fails safe to excluded.
/// A quarantined entry's deadline widens by its `poll_backoff_ms` — read from the
/// snapshot each partition, so the widening vanishes the tick the flag lifts.
/// The 429 extra baked into `last_fetched` composes with that backoff; the sum
/// is clamped to the degraded floor here so a deep-both profile never stacks the
/// two ladder extras past `max(interval, DEGRADED_GAP_CEILING_MS)`.
fn partition_due<T: NamedEntry + Clone>(
    snapshot: &[T],
    now: u64,
    last_fetched: &LastFetchedAt,
    activity: &ActivityStore,
    interval_ms: u64,
    streaks: &HashMap<String, StreakCounts>,
) -> (Vec<T>, HashMap<LegKey, u64>) {
    let now = EpochMs::from_millis(now);
    let Ok(lf) = last_fetched.lock() else {
        return (Vec::new(), HashMap::new());
    };
    let act = activity.lock();

    let mut due = Vec::new();
    let mut per_profile = HashMap::with_capacity(snapshot.len());
    for entry in snapshot {
        let interval_ms = entry.interval_ms(interval_ms);
        let interval = IntervalMs::from_millis(interval_ms);
        let last = lf.get(&entry.key()).copied().unwrap_or_default();
        let counts = streaks.get(entry.name()).copied().unwrap_or_default();
        let backoff = entry.poll_backoff_ms(counts, interval_ms);
        // `last.ladder_ms` is the true deferral the stamp site computed
        // (`apply_outcome` records `next_slot_deferral`'s value); clamp it
        // together with this partition backoff once, here where both extras
        // meet. The partition adds only the remainder past the recorded bake.
        let partition_extra = degraded_extra(interval_ms, last.ladder_ms.saturating_add(backoff))
            .saturating_sub(last.ladder_ms);
        let next = last
            .due
            .saturating_add(interval)
            .saturating_add(IntervalMs::from_millis(partition_extra));
        per_profile.insert(entry.key(), next.as_millis());
        let excluded = match act.as_ref() {
            Ok(activity) => activity
                .get(entry.name())
                .is_some_and(|state| holds_off_fetch(state, entry.leg())),
            Err(_) => true, // Poisoned: fail safe to excluded.
        };
        if excluded {
            continue;
        }
        if now >= next {
            due.push(entry.clone());
        }
    }
    (due, per_profile)
}

/// Merge forced (cadence-bypassing) entries into `due`. Skips the legs
/// [`partition_due`] holds off (a token spend, a worker still running late) and
/// entries already due.
fn merge_forced<T: NamedEntry + Clone>(
    snapshot: &[T],
    forced: &HashSet<String>,
    due: &mut Vec<T>,
    per_profile_next: &mut HashMap<LegKey, u64>,
    activity: &ActivityStore,
    now: u64,
) {
    if forced.is_empty() {
        return;
    }
    let held_off: HashSet<LegKey> = match activity.lock() {
        Ok(activity) => snapshot
            .iter()
            .map(NamedEntry::key)
            .filter(|key| {
                activity
                    .get(key.name.as_str())
                    .is_some_and(|state| holds_off_fetch(state, key.leg))
            })
            .collect(),
        Err(_) => snapshot.iter().map(NamedEntry::key).collect(),
    };
    let mut extras: Vec<T> = Vec::with_capacity(forced.len());
    for entry in snapshot.iter().filter(|e| {
        forced.contains(e.name())
            && !held_off.contains(&e.key())
            && !due.iter().any(|d| d.name() == e.name())
    }) {
        per_profile_next.insert(entry.key(), now);
        extras.push(entry.clone());
    }
    due.extend(extras);
}

/// Apply `refresh_spent_accounts` OFF to this tick: drop spent accounts from the
/// due set, blank their published countdown, and clear any bootstrap `Queued`
/// mark. A skipped account has no pending fetch, so a countdown frozen at `0s`
/// (its `last_fetched + interval` is already past — that's why it was due) and a
/// `Queued` spinner that no worker will ever clear are both stale UI. The
/// overview timer renders blank and the usage tab reads "up to date"/"spent"
/// instead. Reads the usage store once. Fetch-leg only; switch/fallback
/// predicates are untouched. Returns the skipped names' OAuth-leg keys for the
/// blanked-countdown publish.
fn drop_spent_oauth<E: NamedEntry>(
    state: &SchedulerState,
    snapshot: &[E],
    due: &mut Vec<E>,
    next: &mut HashMap<LegKey, u64>,
    forced: &HashSet<String>,
) -> HashSet<LegKey> {
    let now_secs = now_epoch_secs();
    let skip = {
        let Ok(store) = state.store.lock() else {
            return HashSet::new(); // can't read usage → fail safe to polling everything
        };
        spent_skip_set(snapshot, forced, &store, now_secs)
    };
    if skip.is_empty() {
        return HashSet::new();
    }
    due.retain(|entry| !skip.contains(entry.name()));
    next.retain(|key, _| !skip.contains(key.name.as_str()));
    // Clear a stranded bootstrap `Queued` mark so the row stops spinning on a
    // fetch that never runs. `Fetching`/`Refreshing`/`Switching` are worker-owned
    // and left alone — one may still be in flight and clears itself on landing.
    if let Ok(mut activity) = state.activity.lock() {
        for name in &skip {
            if let Some(state) = activity.get_mut(name) {
                state.oauth = state
                    .oauth
                    .filter(|value| !matches!(value, ProfileActivity::Queued));
                if state.is_idle() {
                    activity.remove(name);
                }
            }
        }
    }
    skip.iter()
        .map(|name| FetchLeg::OAuth.key(ProfileName::from(name.as_str())))
        .collect()
}

/// Names `refresh_spent_accounts` OFF skips this tick: an unforced, already-
/// fetched account whose windows are maxed (spent). A forced (`r`) name, a
/// never-fetched one (no store entry — a reset is only seen by polling), and a
/// below-cap or lapsed one are all absent (they still poll). Pure over the store
/// map so it tests without a full `SchedulerState`.
fn spent_skip_set<E: NamedEntry>(
    snapshot: &[E],
    forced: &HashSet<String>,
    store: &HashMap<String, UsageInfo>,
    now_secs: i64,
) -> HashSet<String> {
    snapshot
        .iter()
        .filter(|entry| {
            !forced.contains(entry.name())
                && store
                    .get(entry.name())
                    .is_some_and(|info| windows_maxed(info, now_secs))
        })
        .map(|entry| entry.name().to_string())
        .collect()
}

/// Epoch-ms of a profile's 5h window reset, when it carries a parseable
/// `resets_at`. `None` for a windowless or unparseable snapshot.
fn five_hour_reset_ms(info: &UsageInfo) -> Option<u64> {
    let secs = info
        .five_hour
        .as_ref()?
        .resets_at
        .as_deref()
        .and_then(iso_to_epoch_secs)?;
    u64::try_from(secs).ok().and_then(|s| s.checked_mul(1000))
}

/// Fire-once post-reset predicate: `true` when this profile's latest fetch
/// predates its 5h window reset (`last_fetched_ms < resets_at_ms`, so the
/// utilization we hold is the stale pre-reset reading) AND the reset has since
/// passed with `grace_ms` to spare. Self-limiting: the forced fetch stamps
/// `last_fetched` past the reset, flipping `last < resets` false until the NEXT
/// reset, so it never doubles the natural cadence. `grace_ms` covers `/usage`
/// briefly lagging the reset instant.
fn should_anchor_fetch(
    resets_at_ms: Option<u64>,
    last_fetched_ms: u64,
    now_ms: u64,
    grace_ms: u64,
) -> bool {
    resets_at_ms.is_some_and(|r| last_fetched_ms < r && now_ms >= r.saturating_add(grace_ms))
}

/// Force a single post-reset poll for every OAuth profile whose 5h window reset
/// has passed since its last fetch (see [`should_anchor_fetch`]), so the overview
/// leaves the stale pre-reset reading instead of holding it until the natural
/// cadence slot. Skips every leg [`partition_due`] holds off (`excluded`: a
/// running token spend or a worker still running late) and any name already
/// `due`. A scheduled name's
/// countdown is stamped to `now_ms` (fetching now), mirroring [`merge_forced`].
/// Decomposed args (no [`SchedulerState`]) so the due decision tests directly.
fn anchor_post_reset_oauth(
    snapshot: &[TokenEntry],
    resets: &HashMap<String, u64>,
    last_fetched: &HashMap<LegKey, FetchStamp>,
    excluded: &HashSet<String>,
    due: &mut Vec<TokenEntry>,
    next: &mut HashMap<LegKey, u64>,
    now_ms: u64,
) {
    for entry in snapshot {
        if excluded.contains(entry.name.as_str()) || due.iter().any(|d| d.name == entry.name) {
            continue;
        }
        let last = last_fetched.get(&entry.key()).map_or(0, |e| e.as_millis());
        if should_anchor_fetch(
            resets.get(entry.name.as_str()).copied(),
            last,
            now_ms,
            RESET_ANCHOR_GRACE_MS,
        ) {
            next.insert(entry.key(), now_ms);
            due.push(entry.clone());
        }
    }
}

/// Clear any forced name that no leg scheduled this tick — its profile vanished
/// from both snapshots between the UI `r` and now, leaving a `Queued` mark that no
/// worker owns and would otherwise spin forever. `Refreshing`/`Switching` names
/// are owned by a rotate / switch-gate worker, so they are left in place.
fn clear_orphaned_forced(
    activity: &ActivityStore,
    forced: &HashSet<String>,
    scheduled: &HashSet<LegKey>,
) {
    if forced.is_empty() {
        return;
    }
    if let Ok(mut activity) = activity.lock() {
        for name in forced {
            let oauth = FetchLeg::OAuth.key(ProfileName::from(name.as_str()));
            let third_party = FetchLeg::ThirdParty.key(ProfileName::from(name.as_str()));
            if let Some(state) = activity.get_mut(name) {
                if !scheduled.contains(&oauth) {
                    state.oauth = state
                        .oauth
                        .filter(|value| !matches!(value, ProfileActivity::Queued));
                }
                if !scheduled.contains(&third_party) {
                    state.third_party = state
                        .third_party
                        .filter(|value| !matches!(value, ProfileActivity::Queued));
                }
                if state.is_idle() {
                    activity.remove(name);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/inline/proxy_p6.rs"]
mod proxy_p6_tests;

#[cfg(test)]
#[path = "../../tests/inline/scheduler.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "../../tests/inline/scheduler_exit_save.rs"]
mod exit_save_tests;

/// CLA-ROLL cadence for the rolling-sidecar freshness scan. The due predicate is
/// stateless against the wall clock ([`crate::oauth::rolling_sidecar_restamp_due`]),
/// so a machine-sleep gap self-corrects on the first tick after wake — no
/// monotonic bookkeeping needed.
const ROLLING_SCAN_GAP_MS: u64 = 5 * 60 * 1000;
/// Widening after a transient re-stamp failure (network trouble, a busy
/// rotation lock) — the horizon is hours wide, so minutes-scale retries lose
/// nothing while avoiding per-scan log spam.
const ROLLING_RETRY_MS: u64 = 15 * 60 * 1000;
// The gate's degrade-to-mint lead must outlast one transient retry, so the
// degrade lands before the bearer dies. (A bearer that died between two failed
// re-stamps would still degrade on the next one, but sessions would have sat
// on an expired bearer in between.)
const _: () = assert!(crate::oauth::ROLLING_DEGRADE_LEAD_MS as u64 > ROLLING_RETRY_MS);
/// A Broken verdict (dead chain, no mint to degrade to) and the re-login-shaped
/// transients change only when the operator acts, so retrying them on the
/// minutes cadence is pure log noise — they pace on this long leash instead.
/// The leash is a NOISE gate, not the exit: a browser re-login writes
/// `credentials.json` and never touches the sidecar or the flag (and a
/// `--setup-token` re-mint writes a MINT, which disarms rather than re-arms),
/// so a hold only the clock releases would sit on the operator's fix for up to
/// six hours. Every hold this long therefore records a
/// [`crate::claude::credential_fingerprint`] of the profile, and a change to
/// the login any of the three files holds — the operator's fix, or clauth's own successful
/// rotation of the chain, either of which is exactly a reason to re-judge —
/// releases the hold on the next scan: the gate runs right after the write,
/// not six hours later. A self-release re-runs one gate and, if the verdict
/// stands, re-inserts the hold — bounded by the writes themselves.
const ROLLING_BROKEN_RETRY_MS: u64 = 6 * 60 * 60 * 1000;

/// One paced re-stamp hold. `watched` is `Some` exactly on the
/// [`ROLLING_BROKEN_RETRY_MS`]-length holds — the re-login-shaped ones, whose
/// real exit is a credential file changing (the operator's fix, or clauth's
/// own successful rotation — either one is reason to re-judge), not the
/// clock. The short transient cadence stays purely time-based, and the
/// backwards-clock clamp reads the kind off `watched`, so the coupling holds
/// under a clock step too.
pub(super) struct RetryHold {
    not_before: u64,
    watched: Option<[Option<u64>; 3]>,
}

/// Pacing for the re-stamp scan: an in-memory throttle only — the durable
/// truth is the sidecar's own expiry, which every leg re-reads.
#[derive(Default)]
pub(super) struct ClaudeRollingPacing {
    next_scan_ms: u64,
    retry_after_ms: HashMap<String, RetryHold>,
}

/// CLA-ROLL: rolling-sidecar freshness scan. For every rolling-token claude
/// profile whose armed sidecar is inside the re-stamp horizon of its clock
/// death, run the full feed decision table (no-spend re-stamp / guarded
/// refresh / mint degrade) NOW instead of waiting for a rotation side effect
/// — the failure this exists for was exactly a rolling bearer expiring under a running session
/// while rotations sat parked (spent-window poll parking, daemon idle,
/// machine sleep). Lease-holder tick only, like every other leg.
///
/// Deliberately scans every ENABLED rolling profile, not just the active one
/// (`AppConfig::enabled_profiles`): a parked profile's sessions may still be
/// running on its rolling bearer (sessions
/// survive switches by design), and a fresh sidecar makes the next switch-in
/// instant. The extra rotation pressure is nil — claude usage chains already
/// rotate on the ~8h access-token cadence for usage polling, and the daemon
/// is the single writer for parked chains either way.
///
/// `gate_fn` is injected (production: [`crate::oauth::restamp_rolling_token`])
/// so the orchestration — candidates → due → pace/widen — is testable
/// offline; only the injected closure ever touches locks or the network.
///
/// A gate can spend the profile's refresh token, so each due gate runs under a
/// [`SchedulerSpend`] claim in `activity`, the store a TUI quit waits on,
/// released on return or unwind. Once `spend_gate` refuses (the shutdown flag
/// set: a spend started after the quit decided could die between the token
/// answer and its stage write; or the tick's lease ticket spent: the holder
/// that took the lease owns the re-stamp) the claim refuses and the profile is
/// skipped this scan, pacing untouched.
pub(super) fn claude_rolling_tick<'g>(
    config: &crate::profile::ConfigHandle,
    pacing: &crate::lockorder::RankedMutex<
        ClaudeRollingPacing,
        crate::lockorder::rank::RollingPacing,
    >,
    now: u64,
    activity: &ActivityStore,
    spend_gate: impl Into<SpendGate<'g>>,
    gate_fn: &dyn Fn(&ProfileName) -> crate::oauth::AuthGate,
) {
    let spend_gate = spend_gate.into();
    {
        let Ok(mut p) = pacing.lock() else { return };
        // Clamped, not just compared: these are WALL-CLOCK epoch-ms, and a
        // backwards NTP step of ΔT would otherwise suppress the entire scan
        // for ΔT while the sidecar this leg exists to renew keeps running its
        // clock down. A stamp further out than one full gap can only mean the
        // clock moved back under it, so it is pulled back into range.
        if p.next_scan_ms > now + ROLLING_SCAN_GAP_MS {
            p.next_scan_ms = now + ROLLING_SCAN_GAP_MS;
        }
        if now < p.next_scan_ms {
            return;
        }
        p.next_scan_ms = now + ROLLING_SCAN_GAP_MS;
    }
    let candidates: Vec<ProfileName> = {
        let Ok(cfg) = config.lock() else { return };
        // `enabled_profiles()`, not `profiles`: a disabled profile is off every
        // operational surface by definition, and this leg can reach a GUARDED
        // REFRESH, so sourcing the raw list spends single-use refresh tokens on
        // accounts the operator took out of service. Same view `collect_tokens`
        // uses one screen up.
        cfg.enabled_profiles()
            .filter(|p| p.rolling_token)
            .map(|p| p.name.clone())
            .collect()
    };
    // Names that leave the candidate set — profile deleted, disabled, or the
    // flag turned off — take their retry stamps with them: the map is
    // in-memory and small, but an entry nothing can ever clear is still a
    // leak, and a re-created profile of the same name would inherit a stale
    // leash it never earned.
    if let Ok(mut p) = pacing.lock() {
        p.retry_after_ms
            .retain(|held, _| candidates.iter().any(|c| c.as_str() == held));
    }
    for name in candidates {
        let held = pacing.lock().ok().and_then(|mut p| {
            // Same backwards-clock clamp as the scan stamp: a retry stamp
            // further out than its own leash can only mean the wall clock
            // moved back under it. The hold KNOWS its leash now — `watched`
            // rides exactly the long one — so each kind clamps to its own
            // bound, and a backwards step can no longer stretch a 15-minute
            // retry into an unwatched six-hour stall (the one combination
            // with no exit but the clock, which the watch exists to remove).
            let hold = p.retry_after_ms.get_mut(name.as_str())?;
            let bound = if hold.watched.is_some() {
                ROLLING_BROKEN_RETRY_MS
            } else {
                ROLLING_RETRY_MS
            };
            hold.not_before = hold.not_before.min(now + bound);
            Some((hold.not_before, hold.watched))
        });
        if let Some((not_before, watched)) = held
            && now < not_before
        {
            // A watched (re-login-shaped) hold releases the moment the
            // profile's credential files change: the operator just did the
            // thing the cause prescribed, and holding the gate shut for the
            // rest of the leash would delay the very recovery it named. The
            // fingerprint read is metadata-only IO, done OUTSIDE the pacing
            // lock — that rank is a leaf precisely because nothing else
            // happens under it.
            // A transient hold also releases once the chain has rotated past
            // the sidecar's bearer: that bearer is revoked, and every session
            // reading the sidecar fails until the next stamp. A watched hold
            // keeps its own release alone, so a quarantined chain is not
            // re-gated every scan.
            let released = match watched {
                Some(w) => w != crate::claude::credential_fingerprint(&name),
                None => crate::claude::rolling_sidecar_behind_chain(&name),
            };
            if !released {
                continue;
            }
            if let Ok(mut p) = pacing.lock() {
                p.retry_after_ms.remove(name.as_str());
            }
            logline!("clauth: '{name}' credentials changed under a re-stamp hold. Re-checking now");
        }
        if !crate::oauth::rolling_sidecar_restamp_due(config, &name, now as i64) {
            continue;
        }
        let Some(claim) = claim_scheduler_spend_unless_shutting_down(activity, &name, spend_gate)
        else {
            continue;
        };
        let gate = gate_fn(&name);
        drop(claim);
        // A standing `auth_broken` changes only via re-login, which re-arms
        // the rolling token anyway — so a quarantined chain takes the Broken
        // leash on EVERY verdict, not just a literal `Broken`. Without this, a
        // quarantined profile whose sidecar is running out its clock lands in
        // the Ready-still-due / Transient arms below and picks up a second
        // 15-minute cadence on top of the poll leg's own backoff, retrying a
        // roll that `roll_from_stored_chain` routes to `ChainStale` by flag.
        // Read AFTER the gate, which is what may have just raised it.
        let flagged = config.lock().ok().is_some_and(|c| c.is_auth_broken(&name));
        let kind = if flagged {
            HoldKind::ReloginShaped
        } else {
            HoldKind::Transient
        };
        match gate {
            // Ready = re-stamped no-spend or degraded to a serving fallback;
            // Refreshed = the rotation hook fed (and, active, mirrored). Both
            // logged at their source. A Ready that left the sidecar STILL due
            // is the degrade leg masking transient chain trouble behind a
            // live mint/bearer (review LOW) — pace it like a transient
            // instead of re-running the gate every scan.
            crate::oauth::AuthGate::Ready | crate::oauth::AuthGate::Refreshed => {
                // The due re-read (a file read) runs BEFORE the pacing lock is
                // taken — the rank is a leaf precisely because nothing else,
                // locks or IO, ever happens under it.
                let still_due =
                    crate::oauth::rolling_sidecar_restamp_due(config, &name, now as i64);
                let hold = still_due.then(|| retry_hold(&name, now, kind));
                if let Ok(mut p) = pacing.lock() {
                    match hold {
                        Some(hold) => {
                            p.retry_after_ms.insert(name.to_string(), hold);
                        }
                        None => {
                            p.retry_after_ms.remove(name.as_str());
                        }
                    }
                }
            }
            crate::oauth::AuthGate::Transient(e) => {
                if e.is_login_change() {
                    logline!("clauth: re-stamp for '{name}' deferred: {}", e.text());
                } else {
                    logline!(
                        "clauth: re-stamp for '{name}' failed (will retry): {}",
                        e.text_with_status()
                    );
                }
                // A transient whose cause only a re-login clears is not
                // transient for pacing purposes: the 15-minute cadence
                // against it re-logs the same refusal ~24 times a bearer
                // lifetime without one of them ever succeeding.
                let kind = if e.permanent_until_relogin() {
                    HoldKind::ReloginShaped
                } else {
                    kind
                };
                let hold = retry_hold(&name, now, kind);
                if let Ok(mut p) = pacing.lock() {
                    p.retry_after_ms.insert(name.to_string(), hold);
                }
            }
            crate::oauth::AuthGate::Broken => {
                let hold = retry_hold(&name, now, HoldKind::ReloginShaped);
                if let Ok(mut p) = pacing.lock() {
                    p.retry_after_ms.insert(name.to_string(), hold);
                }
            }
            // Unreachable: the re-stamp leg passes `None` as the spend marker.
            crate::oauth::AuthGate::Stopping => {}
        }
    }
}

/// Which leash a paced re-stamp hold rides. Every call site KNOWS which one it
/// is minting (the quarantine read, `permanent_until_relogin`, the Broken
/// verdict), so the kind is passed rather than inferred back from the duration
/// — the same move `sidecar_kind_of` made for the other inference: a numeric
/// coincidence is correct at every site today and breaks silently the first
/// time a non-re-login verdict wants a long leash.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HoldKind {
    /// The minutes cadence ([`ROLLING_RETRY_MS`]) — genuinely transient, and
    /// the clock is the honest exit.
    Transient,
    /// The noise leash ([`ROLLING_BROKEN_RETRY_MS`]) — re-login-shaped
    /// (permanent transient, quarantined chain, Broken verdict), whose real
    /// exit is a credential file changing, so the hold carries the watch.
    ReloginShaped,
}

/// Build the paced hold for one verdict. The duration and the watch both
/// derive from the KIND, so they cannot disagree. Computed before the pacing
/// lock is taken — the fingerprint is metadata IO, and that rank is a leaf.
fn retry_hold(name: &ProfileName, now: u64, kind: HoldKind) -> RetryHold {
    match kind {
        HoldKind::Transient => RetryHold {
            not_before: now + ROLLING_RETRY_MS,
            watched: None,
        },
        HoldKind::ReloginShaped => RetryHold {
            not_before: now + ROLLING_BROKEN_RETRY_MS,
            watched: Some(crate::claude::credential_fingerprint(name)),
        },
    }
}
