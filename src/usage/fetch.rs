use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::harness::Harness;
use crate::lockorder::{RankedMutex, rank};
use crate::logline::logline;
use crate::profile::{AccountId, ProfileName};
use crate::profile_cache::{
    ACCOUNT_ID_CACHE_FILE, PROFILE_FETCHED_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache,
    remove_profile_cache, write_profile_cache_for,
};

use super::scheduler::{ActivityStore, MAX_RETRY_AFTER_MS, ProfileActivity, mark_activity};

#[cfg_attr(
    test,
    allow(
        dead_code,
        reason = "test builds panic in the endpoint resolver instead of reaching the production URL"
    )
)]
const USAGE_ENDPOINT: &str = "https://api.anthropic.com/api/oauth/usage";
#[cfg_attr(
    test,
    allow(
        dead_code,
        reason = "test builds panic in the endpoint resolver instead of reaching the production URL"
    )
)]
const PROFILE_ENDPOINT: &str = "https://api.anthropic.com/api/oauth/profile";

/// Test-only [`USAGE_ENDPOINT`] override, the `/usage` half of the offline
/// rotation-leg harness (`oauth::set_endpoint_overrides` owns the token and
/// messages halves). `fetch_with_rotation` decides whether to rotate from what
/// this endpoint answers, so its 401 leg is unreachable without it. Serialized by
/// `profile::HOME_TEST_LOCK`. Never compiled into the binary.
#[cfg(test)]
static USAGE_ENDPOINT_OVERRIDE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// `/profile` rides along on the retry after a rotation, so it needs redirecting
/// too — otherwise the test's successful re-poll escapes to the real host.
#[cfg(test)]
static PROFILE_ENDPOINT_OVERRIDE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_usage_endpoint_override(usage: &str, profile: &str) {
    {
        let mut guard = USAGE_ENDPOINT_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(usage.to_string());
    }
    let mut guard = PROFILE_ENDPOINT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(profile.to_string());
}

#[cfg(test)]
pub(crate) fn clear_usage_endpoint_override() {
    {
        let mut guard = USAGE_ENDPOINT_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
    }
    let mut guard = PROFILE_ENDPOINT_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = None;
}

/// The `/usage` URL every OAuth leg resolves through, so a test's
/// `testutil::EndpointSandbox` redirects the poll and the claude banked-reset
/// side read alike.
pub(crate) fn usage_endpoint() -> std::borrow::Cow<'static, str> {
    #[cfg(test)]
    {
        if let Some(url) = USAGE_ENDPOINT_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return std::borrow::Cow::Owned(url);
        }
        panic!(
            "usage endpoint requested with no test override; hold a `testutil::EndpointSandbox`"
        );
    }
    #[cfg(not(test))]
    {
        std::borrow::Cow::Borrowed(USAGE_ENDPOINT)
    }
}

fn profile_endpoint() -> std::borrow::Cow<'static, str> {
    #[cfg(test)]
    {
        if let Some(url) = PROFILE_ENDPOINT_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return std::borrow::Cow::Owned(url);
        }
        panic!(
            "profile endpoint requested with no test override; hold a `testutil::EndpointSandbox`"
        );
    }
    #[cfg(not(test))]
    {
        std::borrow::Cow::Borrowed(PROFILE_ENDPOINT)
    }
}

/// Re-fetch `/profile` (plan / rate-limit tier) at most once per hour per
/// profile. The tier rarely changes, so the steady usage poll reuses the cached
/// plan and only hits `/profile` on first load, after a 401 rotation, once the
/// hour lapses, or on a manual single-profile refresh (which expires this
/// clock). Halves the steady request volume against the rate-limited host.
const PROFILE_TTL_MS: u64 = 60 * 60 * 1000;

/// A memoized `/profile` attempt: the epoch-ms it was stamped, and whether the
/// durable stamp write landed. The flag separates a stamp REMOVED by another
/// process (present-then-absent → lapsed) from a stamp whose write failed
/// (absent → serve the memo, so a failing write never storms).
#[derive(Clone, Copy)]
struct ProfileStamp {
    at_ms: u64,
    durable_landed: bool,
}

/// Per-profile `/profile` fetch-attempt memo — the in-memory half of the TTL
/// clock for the policy above, backed by a durable per-profile stamp
/// ([`PROFILE_FETCHED_CACHE_FILE`]) so the hour survives a restart. A true leaf
/// (`rank::ProfileTtl`): every acquisition is take-read/insert-release and none
/// spans the stamp's disk IO, which is what lets the rank sit late enough for its
/// real holders (`Rotation` on the post-401 retry, `Config` on an account swap).
static PROFILE_FETCHED: LazyLock<RankedMutex<HashMap<String, ProfileStamp>, rank::ProfileTtl>> =
    LazyLock::new(|| RankedMutex::new(HashMap::new()));

/// Minimum spacing between consecutive requests to the same endpoint host,
/// enforced process-wide and keyed per host (see [`NEXT_REQUEST_SLOT`]). Accounts
/// sharing a host (every Anthropic OAuth account hits `api.anthropic.com`) pace this
/// far apart so a same-instant multi-profile burst (startup, refetch-queue drains, a
/// window-reset kick fan-out) can't trip a 429; accounts on distinct hosts (each
/// api-key provider) reserve independent slots and never wait on each other. Steady
/// polling sits well below this rate, so it only bites on bursts.
pub(crate) const REQUEST_SPACING_MS: u64 = 5_000;

/// Origin all OAuth `/usage`, `/profile`, and `/v1/messages` kick requests target —
/// they are hardcoded to this host regardless of a profile's `base_url`, so it is
/// their per-host pacing key in [`NEXT_REQUEST_SLOT`].
pub(crate) const ANTHROPIC_ORIGIN: &str = "https://api.anthropic.com";

/// Earliest epoch-ms the next request to each host may fire, keyed by endpoint
/// origin. Each caller reserves its host's next free slot (advancing it by
/// [`REQUEST_SPACING_MS`]) and sleeps until then. Leaf-ranked and held only to
/// reserve the slot — never across the sleep or the HTTP round trip.
static NEXT_REQUEST_SLOT: LazyLock<RankedMutex<HashMap<String, u64>, rank::UsageThrottle>> =
    LazyLock::new(|| RankedMutex::new(HashMap::new()));

/// Pure slot reservation: from a host's current earliest-allowed slot and `now`,
/// return `(advanced_slot, wait_ms)` — the slot reserved for the next caller on that
/// host (one [`REQUEST_SPACING_MS`] past this caller's fire time) and how long this
/// caller must wait for its own slot.
fn reserve_slot(current_slot: u64, now: u64) -> (u64, u64) {
    let fire_at = current_slot.max(now);
    (
        fire_at.saturating_add(REQUEST_SPACING_MS),
        fire_at.saturating_sub(now),
    )
}

/// Block until this caller's spacing slot for `host`, reserving the following slot
/// for the next caller on the same host. Distinct hosts hold independent slots, so
/// requests to different endpoints never serialize against each other.
pub(crate) fn await_request_slot(host: &str) {
    let now = now_ms();
    let wait_ms = {
        let mut slots = NEXT_REQUEST_SLOT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = slots.entry(host.to_string()).or_insert(0);
        let (next, wait) = reserve_slot(*slot, now);
        *slot = next;
        wait
    };
    let wait = Duration::from_millis(wait_ms);
    SLOT_CLOCK.with_borrow(|clock| {
        if let Some(clock) = clock {
            clock.restart_at(Instant::now() + wait);
        }
    });
    if wait_ms > 0 {
        #[cfg(test)]
        super::scheduler::note_request_queued();
        std::thread::sleep(wait);
    }
}

/// The wait a request to `host` faces right now behind its reserved spacing
/// slot, without reserving one: the read a deadline-gated caller (the daemon
/// tick's pre-hold `/profile` lookup) makes to skip rather than sleep past its
/// bound. The reservation itself happens later in [`await_request_slot`], so a
/// fan-out landing between this read and that reserve can still add queue.
pub(crate) fn request_slot_wait_ms(host: &str) -> u64 {
    let now = now_ms();
    NEXT_REQUEST_SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(host)
        .map_or(0, |slot| slot.saturating_sub(now))
}

/// When a fan-out worker last left, or is booked to leave, its host's request
/// queue: the instant its tick's fetch deadline counts from. Starts at the
/// worker's spawn; every [`await_request_slot`] the worker's thread makes moves
/// it to that request's slot, so a worker queued behind [`REQUEST_SPACING_MS`]
/// never spends its deadline waiting for its turn.
pub(crate) struct RequestClock {
    base: Instant,
    started_ms: AtomicU64,
}

impl RequestClock {
    pub(crate) fn new() -> Self {
        Self {
            base: Instant::now(),
            started_ms: AtomicU64::new(0),
        }
    }

    pub(crate) fn started(&self) -> Instant {
        self.base + Duration::from_millis(self.started_ms.load(Ordering::Relaxed))
    }

    fn restart_at(&self, at: Instant) {
        let offset =
            u64::try_from(at.saturating_duration_since(self.base).as_millis()).unwrap_or(u64::MAX);
        self.started_ms.store(offset, Ordering::Relaxed);
    }
}

thread_local! {
    /// The clock this thread's request slots move; set by a fan-out worker.
    static SLOT_CLOCK: std::cell::RefCell<Option<Arc<RequestClock>>> =
        const { std::cell::RefCell::new(None) };
}

/// Make every [`await_request_slot`] the calling thread makes move `clock`.
/// Called first on a fan-out worker's own thread, which it then serves for life.
pub(crate) fn watch_request_slots(clock: Arc<RequestClock>) {
    SLOT_CLOCK.set(Some(clock));
}

/// Clear every host's reserved spacing slot. Test-only: a real-bytes listener
/// test that drives a request builder through [`await_request_slot`] resets the
/// slot first so it never sleeps out the [`REQUEST_SPACING_MS`] window under the
/// shared-process `cargo test` runner (nextest isolates per process).
#[cfg(test)]
pub(crate) fn reset_request_slots() {
    NEXT_REQUEST_SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// The slot currently reserved for `host`, `None` when it holds none. Test-only
/// companion to [`reset_request_slots`]: a leg that skips [`await_request_slot`]
/// is otherwise only observable by timing a second same-host request through the
/// full [`REQUEST_SPACING_MS`] sleep, which costs the suite 5 s per assertion.
#[cfg(test)]
pub(crate) fn reserved_request_slot(host: &str) -> Option<u64> {
    NEXT_REQUEST_SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(host)
        .copied()
}

/// Reserve `count` spacing slots for `host` without sleeping: a test posing a
/// queued fan-out ahead of a request books the queue directly instead of
/// parking `count` threads through their [`REQUEST_SPACING_MS`] waits.
#[cfg(test)]
pub(crate) fn book_request_slots(host: &str, count: u64) {
    let now = now_ms();
    let mut slots = NEXT_REQUEST_SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = slots.entry(host.to_string()).or_insert(0);
    for _ in 0..count {
        let (next, _) = reserve_slot(*slot, now);
        *slot = next;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UsageWindow {
    pub(crate) utilization: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resets_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct ExtraUsage {
    #[serde(default)]
    pub(crate) is_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) monthly_limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) used_credits: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) utilization: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) currency: Option<String>,
    /// Per-period credit breakdowns (`daily`/`weekly`) — shape is not yet
    /// observable on any account, so they're held as raw JSON and read
    /// defensively at render time (see [`ExtraPeriod::from_value`]); a number,
    /// object, or null all parse without breaking the `/usage` body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) daily: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) weekly: Option<serde_json::Value>,
}

/// A defensively-extracted view of an `extra_usage.daily`/`weekly` sub-object.
/// The real shape is undocumented and null on every reachable account, so this
/// pulls only the numeric fields it recognizes and treats anything else as
/// absent — never a parse failure.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExtraPeriod {
    pub(crate) used_credits: Option<f64>,
    pub(crate) utilization: Option<f64>,
    pub(crate) monthly_limit: Option<f64>,
    pub(crate) currency: Option<String>,
}

impl ExtraPeriod {
    /// Pull the recognized numeric fields out of a raw `daily`/`weekly` value.
    /// `None` when the value carries nothing renderable.
    pub(crate) fn from_value(v: &serde_json::Value) -> Option<Self> {
        let obj = v.as_object()?;
        let num = |k: &str| obj.get(k).and_then(serde_json::Value::as_f64);
        let p = ExtraPeriod {
            used_credits: num("used_credits"),
            utilization: num("utilization"),
            monthly_limit: num("monthly_limit"),
            currency: obj
                .get("currency")
                .and_then(|c| c.as_str())
                .map(str::to_string),
        };
        (p.utilization.is_some() || p.used_credits.is_some()).then_some(p)
    }
}

/// Absolute used/limit dollar figures for a usage window, from the raw
/// `used_dollars`/`limit_dollars` fields. The wire shape is undetermined (Claude
/// Code's own client ignores these), so they're parsed leniently (see
/// [`json_to_dollars`]) and only surface when a value is actually present.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WindowDollars {
    pub(crate) label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) limit: Option<f64>,
}

/// Lenient money → dollars. Accepts a bare number (already dollars, per the
/// `_dollars` field name), a `{amount_minor, exponent}` minor-unit object, or an
/// `{amount}` object (number or numeric string). Anything else → `None`, never a
/// panic or parse error — the wire shape is unconfirmed.
fn json_to_dollars(v: &serde_json::Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    let obj = v.as_object()?;
    if let Some(minor) = obj.get("amount_minor").and_then(serde_json::Value::as_i64) {
        let exp = obj
            .get("exponent")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(2) as i32;
        return Some(minor as f64 / 10f64.powi(exp));
    }
    match obj.get("amount") {
        Some(serde_json::Value::Number(n)) => n.as_f64(),
        Some(serde_json::Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// A per-model weekly window derived from a `weekly_scoped` entry in the
/// `/usage` `limits[]` array. `label` is built from the scope's model name
/// (`"7d fable"`, `"7d opus"`, …), so a model the server adds later shows up as
/// a bar with no code change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ScopedWindow {
    pub(crate) label: String,
    #[serde(flatten)]
    pub(crate) window: UsageWindow,
}

/// Pay-as-you-go spend / credit cap from the `/usage` `spend` block. Distinct
/// from [`ExtraUsage`] (the legacy credits field): the API now returns both, so
/// each renders its own bar when populated. Dollar figures are normalized from
/// the API's minor-unit money objects.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct SpendInfo {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) currency: Option<String>,
}

impl SpendInfo {
    /// Build from the raw `spend` block, converting minor-unit money to dollars.
    fn from_raw(s: &RawSpend) -> Self {
        SpendInfo {
            enabled: s.enabled,
            used: s.used.as_ref().and_then(RawMoney::to_dollars),
            limit: s.limit.as_ref().and_then(RawMoney::to_dollars),
            percent: s.percent,
            currency: s
                .used
                .as_ref()
                .or(s.limit.as_ref())
                .and_then(|m| m.currency.clone()),
        }
    }

    /// Whether the account carries a spend row at all: a bar while billing is
    /// on, or the `billing off` note for a stale limit. A disabled account with
    /// no limit renders nothing.
    pub(crate) fn is_visible(&self) -> bool {
        self.enabled || self.limit.is_some()
    }

    /// True iff the pay-as-you-go cap is spent: billing is ON and the amounts
    /// read past the limit (when both are read), else the wire's own `percent`
    /// reads 100+. A billing-off account carrying a stale limit (kerry,
    /// 2026-07-17: enabled false, limit $50, used $31.07) is never capped —
    /// the flag gates the figures, never the other way round. Nothing read is
    /// no evidence of a cap.
    pub(crate) fn is_capped(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match (self.used, self.limit) {
            (Some(used), Some(limit)) => used >= limit,
            _ => self.percent.is_some_and(|p| p >= 100.0),
        }
    }
}

impl ExtraUsage {
    /// True iff the legacy credit block is capped: billing is ON and the
    /// block's own `utilization` reads 100+, else both amounts read past the
    /// limit. Nothing read is no evidence of a cap.
    pub(crate) fn is_capped(&self) -> bool {
        if !self.is_enabled {
            return false;
        }
        if let Some(utilization) = self.utilization {
            return utilization >= 100.0;
        }
        match (self.used_credits, self.monthly_limit) {
            (Some(used), Some(limit)) => used >= limit,
            _ => false,
        }
    }
}

impl UsageInfo {
    /// Either credit block is capped ([`SpendInfo::is_capped`] /
    /// [`ExtraUsage::is_capped`]) — the cap verdict the status feed publishes.
    pub(crate) fn credit_capped(&self) -> bool {
        self.spend.as_ref().is_some_and(SpendInfo::is_capped)
            || self.extra_usage.as_ref().is_some_and(ExtraUsage::is_capped)
    }
}

/// Canonical account tier, computed once at fetch time. The single source of
/// truth that `format::account_tier` renders from — collapses the old
/// four-field `PlanInfo` fan-out into one enum. `Serialize`/`Deserialize` keep it
/// in the `usage_cache.json` shape; a value this build cannot read (a newer
/// clauth's variant) arrives as `Unknown` and costs the label alone.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub(crate) enum PlanTier {
    Max(#[serde(default)] Option<u16>),
    Ultra,
    Pro,
    Team,
    Enterprise,
    Free,
    #[default]
    Unknown,
}

/// The plan name Claude Code 2.1.314 displays off `/profile`
/// `organization.plan_display_name`: 1 to 40 characters, a Unicode letter or
/// digit at each end (a `+` may also end it), and only letters, digits, space,
/// `.`, `+` and `-` between. Anything else would render a stray control
/// character or an unbounded label.
#[allow(clippy::expect_used, reason = "the plan-name pattern is a literal")]
static PLAN_DISPLAY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\p{L}\p{N}](?:[\p{L}\p{N} .+-]{0,38}[\p{L}\p{N}+])?$")
        .expect("the plan-name pattern is a literal")
});

/// The one plan-name check: the wire read and the cache read both go through it.
fn is_plan_display_name(name: &str) -> bool {
    PLAN_DISPLAY_NAME.is_match(name)
}

impl PlanTier {
    /// Classify a tier from the raw `/profile` fields. `rate_limit_tier` carries
    /// the Max multiplier when present.
    pub(crate) fn from_profile(
        org_type: Option<&str>,
        has_max: bool,
        has_pro: bool,
        rate_limit_tier: Option<&str>,
    ) -> Self {
        let org_type = org_type.unwrap_or("");
        if org_type.contains("ultra") {
            return PlanTier::Ultra;
        }
        match org_type {
            "claude_max" => PlanTier::Max(max_multiplier(rate_limit_tier)),
            "claude_pro" => PlanTier::Pro,
            "claude_team" | "claude_teams" => PlanTier::Team,
            "claude_enterprise" => PlanTier::Enterprise,
            "claude_free" | "free" => PlanTier::Free,
            "" => {
                if has_max {
                    PlanTier::Max(None)
                } else if has_pro {
                    PlanTier::Pro
                } else {
                    PlanTier::Unknown
                }
            }
            _ => PlanTier::Unknown,
        }
    }

    /// Map the OAuth token's `subscription_type` so a not-yet-fetched profile
    /// still shows a sane tier label. A missing claim (a credential-less or
    /// never-fetched profile) or an unrecognized value → `Unknown`, never a
    /// fabricated paid tier: `Unknown` renders neutrally (both `short_label` and
    /// `display` omit it) instead of a "Pro" out of thin air.
    pub(crate) fn from_subscription_type(s: Option<&str>) -> Self {
        let Some(s) = s else {
            return PlanTier::Unknown;
        };
        if s.contains("ultra") {
            return PlanTier::Ultra;
        }
        match s {
            "pro" => PlanTier::Pro,
            "max" => PlanTier::Max(None),
            "team" | "teams" => PlanTier::Team,
            "enterprise" => PlanTier::Enterprise,
            // `login_profile_from_raw` mints this token for a `Free` account, so
            // without the arm clauth fails to read back its own write.
            "free" => PlanTier::Free,
            _ => PlanTier::Unknown,
        }
    }

    /// The long `Claude <tier>` form, for every known tier. `None`
    /// for `Unknown`, mirroring [`PlanTier::short_label`]: a bare "Claude" reads
    /// as a real plan the account never claimed, so each surface renders its own
    /// no-data form instead.
    ///
    /// The wire still sends `default_claude_max_20x` / `default_claude_max_5x`
    /// for the plans whose labels here read `Ultra` / `Max`.
    pub(crate) fn display(&self) -> Option<String> {
        Some(match self {
            PlanTier::Max(Some(20)) => "Claude Ultra".to_string(),
            PlanTier::Max(Some(5)) | PlanTier::Max(None) => "Claude Max".to_string(),
            PlanTier::Max(Some(n)) => format!("Claude Max {n}x"),
            PlanTier::Pro => "Claude Pro".to_string(),
            PlanTier::Team => "Claude Team".to_string(),
            PlanTier::Enterprise => "Claude Enterprise".to_string(),
            PlanTier::Free => "Claude Free".to_string(),
            PlanTier::Ultra => "Claude Ultra".to_string(),
            PlanTier::Unknown => return None,
        })
    }

    /// Compact tier label without the `Claude ` prefix, for contexts that
    /// already name the provider (e.g. the MCP inventory's `[anthropic, …]`).
    /// `None` for an unknown tier so callers can omit it entirely.
    pub(crate) fn short_label(&self) -> Option<String> {
        Some(match self {
            PlanTier::Max(Some(20)) => "Ultra".to_string(),
            PlanTier::Max(Some(5)) | PlanTier::Max(None) => "Max".to_string(),
            PlanTier::Max(Some(n)) => format!("Max {n}x"),
            PlanTier::Pro => "Pro".to_string(),
            PlanTier::Team => "Team".to_string(),
            PlanTier::Enterprise => "Enterprise".to_string(),
            PlanTier::Free => "Free".to_string(),
            PlanTier::Ultra => "Ultra".to_string(),
            PlanTier::Unknown => return None,
        })
    }
}

impl PlanInfo {
    /// The server's own plan name, kept only when it passes the rule Claude
    /// Code applies: a value read back off a hand-edited cache gets the same
    /// check the wire did.
    fn display_name(&self) -> Option<&str> {
        self.plan_display_name
            .as_deref()
            .filter(|name| is_plan_display_name(name))
    }

    /// Whether this plan names a plan at all: a classified tier or the server's
    /// own valid name. An unclassified bare tier is no answer, so a surface
    /// falls through to the OAuth token claim the way its sibling does.
    pub(crate) fn is_classified(&self) -> bool {
        self.tier != PlanTier::Unknown || self.display_name().is_some()
    }

    /// The server's own name, when it may name the plan: never on a `Free`
    /// tier, whatever the subscription status. The tier is the organization's
    /// own answer that no paid plan is live (a canceled subscription drops it
    /// to `claude_free`), so a name beside it never outranks it.
    fn server_label(&self) -> Option<&str> {
        self.display_name().filter(|_| self.tier != PlanTier::Free)
    }

    /// Compact plan label for this fetched plan: the server's own name wins over
    /// the local map, except where [`Self::server_label`] keeps it out.
    pub(crate) fn short_label(&self) -> Option<String> {
        match self.server_label() {
            Some(name) => Some(name.to_string()),
            None => self.tier.short_label(),
        }
    }

    /// The long `Claude <plan>` label for this fetched plan: the server's own
    /// name wins over the local map, except where [`Self::server_label`] keeps
    /// it out.
    pub(crate) fn display(&self) -> Option<String> {
        match self.server_label() {
            Some(name) => Some(format!("Claude {name}")),
            None => self.tier.display(),
        }
    }
}

/// A tier this build does not know reads `Unknown` instead of failing the whole
/// `usage_cache.json` parse: a newer clauth's variant, or a known name with a
/// payload this build cannot read, costs the tier label and no other field.
fn lenient_tier<'de, D>(deserializer: D) -> Result<PlanTier, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(raw).unwrap_or_default())
}

/// Pull the trailing `Nx` multiplier out of a rate-limit tier like
/// `default_claude_max_5x` / `default_claude_max_20x`.
fn max_multiplier(tier: Option<&str>) -> Option<u16> {
    let tier = tier?;
    let last = tier.rsplit('_').next()?;
    last.strip_suffix('x').and_then(|m| {
        m.chars()
            .all(|c| c.is_ascii_digit())
            .then(|| m.parse().ok())?
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct PlanInfo {
    #[serde(default, deserialize_with = "lenient_tier")]
    pub(crate) tier: PlanTier,
    /// `/profile` `organization.plan_display_name`, the server's own name for
    /// the plan. The fetch keeps it only when it passes
    /// [`is_plan_display_name`]; every read re-checks it, since the cache is a
    /// file the user can edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) plan_display_name: Option<String>,
    /// `/profile` `organization.subscription_status` verbatim (`active`,
    /// `trialing`, `canceled`, …). A canceled subscription drops the org to the
    /// `claude_free` tier while its 5h window stays cached, so the raw status is
    /// the only proof the account is dead rather than a genuine free plan. Kept
    /// as the raw string (not a closed enum) so an unrecognized future status
    /// never fails the whole `usage_cache.json` parse — same fail-to-refetch
    /// contract the `PlanTier` serde note carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) subscription_status: Option<String>,
    /// The codex account's plan, verbatim from `wham/usage`'s `plan_type`
    /// (`plus`/`pro`/`go`/`prolite`/`team`/`business`/…). Held as its own field
    /// rather than folded into [`PlanTier`], whose every label spells
    /// "Claude <tier>" — which would render a ChatGPT Pro account as "Claude
    /// Pro". A claude profile never sets it; a codex profile never sets `tier`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) codex_plan: Option<String>,
    /// `/profile` `account.email` with the `account.uuid` it was read for. It
    /// arrives in the same body as the tier, so it rides the same hourly
    /// `/profile` TTL. `None` on a profile with no OAuth login (no `/profile`
    /// leg), on a codex profile, and until the first `/profile` read after a
    /// cache that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) email: Option<AccountEmail>,
}

/// An account's address, paired with the account it belongs to: a plan
/// carried over from an earlier login keeps its old pair, so a reader checks
/// `account` against the login's identity anchor before naming anyone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AccountEmail {
    pub(crate) address: String,
    pub(crate) account: AccountId,
}

impl PlanInfo {
    /// A precisely canceled subscription — distinct from a never-subscribed Free
    /// account, whose status is absent or something other than `canceled`.
    pub(crate) fn is_canceled(&self) -> bool {
        self.subscription_status.as_deref() == Some("canceled")
    }

    /// Whether the usage probe was refused for the organization rather than for
    /// the token or a canceled plan: an organization on hold or disabled, a key
    /// whose creator left it, an endpoint closed to its region, or an address
    /// outside its allowed range. The probe's landing writes
    /// [`ORG_REFUSED_STATUS`] as the status, as it writes `canceled` for a
    /// canceled plan, and its next reading lifts it the same way.
    pub(crate) fn is_org_refused(&self) -> bool {
        self.subscription_status.as_deref() == Some(ORG_REFUSED_STATUS)
    }

    /// Whether the account cannot serve at all: its plan canceled, or its
    /// organization refusing it. The one predicate every walk and recovery
    /// excludes on; the surfaces then name which.
    pub(crate) fn refuses_service(&self) -> bool {
        self.is_canceled() || self.is_org_refused()
    }
}

/// The subscription status the usage probe lands for an organization that
/// refuses the account ([`PlanInfo::is_org_refused`]). clauth's own word:
/// `/profile` sends no such status.
pub(crate) const ORG_REFUSED_STATUS: &str = "org_refused";

/// One provider-neutral banked limit-reset reading. A codex poll fills
/// `usable` alone (its body lists no reset); a read of the resets themselves
/// (the claude scheduler's hourly side read, the post-spend refresh, the codex
/// listing) fills every field, keeping each reset the server lists so every
/// surface names them all. The enclosing `None` means the harness carried no
/// reading, never that the count was zero. Every field past `usable` is
/// skipped while empty, so a codex poll's cache bytes and an older file's
/// load do not change.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct LimitResets {
    pub(crate) usable: u32,
    /// Every reset left, usable or not: the Usage row counts `usable` against
    /// this total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) banked: Option<u32>,
    /// Every claude grant the read listed, in the server's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) grants: Vec<super::claude_reset::Grant>,
    /// Every codex credit the list read named, in the server's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) credits: Vec<super::codex_reset::ResetCredit>,
    /// The claude block's one cooldown stamp, raw server spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cooldown_until: Option<String>,
    /// The claude block's weekly reset, raw server spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) weekly_resets_at: Option<String>,
    /// Whether the claude account sat at a limit a reset covers when read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) at_limit: bool,
    /// Epoch ms of the read that produced this reading, the reading's own
    /// stamp. `None` on a codex poll's reading (its poll stamps the surrounding
    /// [`UsageInfo`] instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fetched_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct UsageInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) plan: Option<PlanInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) five_hour: Option<UsageWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) seven_day: Option<UsageWindow>,
    /// The account-wide MONTHLY inference quota a third-party provider marked
    /// as such (Alibaba's `30d` bar). A per-account ceiling, never a per-model
    /// window: it gates like the weekly line when the account has no 7d
    /// window, and never lands in [`UsageInfo::weekly_scoped`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) monthly: Option<UsageWindow>,
    /// Per-model weekly windows (`weekly_scoped` limits) in `limits[]` order —
    /// grows as the server exposes new models, no per-model field needed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) weekly_scoped: Vec<ScopedWindow>,
    /// Absolute dollar figures per window label (`5h`/`7d`), when the endpoint
    /// carries `used_dollars`/`limit_dollars`. Empty on every current account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) window_dollars: Vec<WindowDollars>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) extra_usage: Option<ExtraUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) spend: Option<SpendInfo>,
    /// codex's `rate_limit_reached_type.type` when the server says the account
    /// is blocked (`rate_limit_reached`, `workspace_owner_credits_depleted`, …).
    /// The BLOCK itself is already folded into the window's utilization; this is
    /// the reason, for a surface that wants to say why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) codex_limit_reached: Option<String>,
    /// Banked usage-limit resets the account can spend to reopen a window
    /// early. A codex poll fills it from its reset-credits block, which rides
    /// the same response; the claude arm's side read writes `limit_resets.json`
    /// and never fills this field. The poll only reads it; spending one is
    /// `clauth limit-reset`, run by the operator, which reads the block directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) limit_resets: Option<LimitResets>,
    /// The authoritative 5h-window open instant, in epoch seconds. Present only
    /// on the synthetic stamp a landed kick wrote ([`crate::usage::scheduler`]'s
    /// `mark_window_open`): a history line carrying it is clauth's own durable
    /// record of that kick, and the auto-start queue confirms the window on it.
    /// Wire parses carry `None`; the one wire-written line that carries a stamp
    /// is a lagging-tick merge forwarding the kick's own, so the marker still
    /// names that kick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) open_at: Option<i64>,
    /// Epoch-ms of the fetch that produced this body: the read time of every
    /// figure but a 5h or 7d one a status line reading dated later
    /// ([`Self::window_read_at`]). EVERY OAuth surface dates the body through
    /// the one contract in [`crate::profile_json::oauth_age`] and
    /// [`crate::profile_json::oauth_chain_age`]: `status.json`, the TUI stale
    /// cue and the MCP payloads alike. Stamped only on live fetch outcomes, so a
    /// plan-only cache re-write advances no age; `None` = undated (a plan-only
    /// cold fill, or a cache written before this field existed), which reads
    /// STALE with no age published rather than fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fetched_at: Option<u64>,
    /// Epoch-ms read time of [`Self::five_hour`] when a status line reading
    /// read it after the fetch that produced the body; `None` = read with the
    /// body, at `fetched_at`. A live fetch writes a body without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) five_hour_read_at: Option<u64>,
    /// [`Self::five_hour_read_at`] for [`Self::seven_day`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) seven_day_read_at: Option<u64>,
    /// The account's plan carries no 5h limit at all: a live `/usage` body sent
    /// neither a `session` limit nor a top-level `five_hour` object while it did
    /// carry a weekly window (the aggregate one or a per-model `weekly_scoped`
    /// one) on a plan that is not `PlanTier::Team` (an idle Team account sends
    /// `five_hour: null` beside a weekly window and holds 5h windows at other
    /// times). Absence alone is ordinary (an unread body, a header reading, a
    /// cold cache), so this is a verdict about the PLAN, not about a reading. The
    /// `/usage` body assembly ([`body_plan_verdict`]) sets it from the body's own
    /// windows and the plan the landing stores — `true` with no 5h window but a
    /// weekly one unless the plan is Team, `false` with a 5h window or a Team
    /// plan — and the landing keeps the stored value for a body that states
    /// none; a header reading never moves it, and every other writer carries the
    /// stored value forward.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) no_five_hour_limit: bool,
    /// In memory only: a status line reading landed on this body since the
    /// outcome that began the account's last `/usage` 429 streak. Every
    /// landing sets it, that outcome clears it, and a live poll's body starts
    /// without it; so on an account past the stuck line it says the figures
    /// are kept current while the streak runs on
    /// ([`crate::usage::is_stuck_rate_limited`]).
    #[serde(skip)]
    pub(crate) tapped_in_streak: bool,
}

/// Fixed labels for the two always-present windows. Per-model weekly labels are
/// built dynamically from the scope name (see [`ScopedWindow`]).
pub(crate) const LABEL_5H: &str = "5h";
pub(crate) const LABEL_7D: &str = "7d";
/// The label of a provider-marked monthly inference-quota window. It is a
/// WINDOW label here, not a duration claim: an unmarked `30d` bar never
/// reaches this slot (a stale z.ai cache's MCP web-tools quota is dropped as
/// unmarked, and a fresh z.ai read labels its month-long bar `mcp tools`).
pub(crate) const LABEL_30D: &str = "30d";

impl UsageInfo {
    /// All available windows as `(label, &UsageWindow)` pairs: 5h, 7d, the
    /// monthly inference quota when present, then each per-model weekly window
    /// in `limits[]` order.
    pub(crate) fn windows(&self) -> Vec<(&str, &UsageWindow)> {
        let mut out = Vec::new();
        if let Some(w) = &self.five_hour {
            out.push((LABEL_5H, w));
        }
        if let Some(w) = &self.seven_day {
            out.push((LABEL_7D, w));
        }
        if let Some(w) = &self.monthly {
            out.push((LABEL_30D, w));
        }
        for s in &self.weekly_scoped {
            out.push((s.label.as_str(), &s.window));
        }
        out
    }

    /// The account's LONG window and its label — the weekly headroom/line the
    /// fallback walk judges: the aggregate `seven_day` (`LABEL_7D`) when
    /// present, else the account-wide monthly inference quota (`LABEL_30D`).
    /// Precedence is by PRESENCE, not liveness: a caller that needs a live
    /// window applies liveness (e.g. [`long_window_live`]) to what this
    /// returned, exactly as it did to the 7d window before, so the list, push,
    /// overview and chain never pick by different rules. Every site that reads
    /// the 7d window as the account's weekly headroom or weekly line calls
    /// this, so a monthly-only account gates and orders exactly like a weekly
    /// one.
    pub(crate) fn long_window(&self) -> Option<(&'static str, &UsageWindow)> {
        self.seven_day
            .as_ref()
            .map(|w| (LABEL_7D, w))
            .or_else(|| self.monthly.as_ref().map(|w| (LABEL_30D, w)))
    }

    /// Most representative weekly window: the aggregate `seven_day` when present,
    /// else the first per-model window.
    pub(crate) fn weekly_window(&self) -> Option<&UsageWindow> {
        self.seven_day
            .as_ref()
            .or_else(|| self.weekly_scoped.first().map(|s| &s.window))
    }

    /// Epoch ms the figure under `label` was read at: the 5h and 7d windows'
    /// own read times when a status line reading dated them, every other
    /// figure (a per-model window, the monthly quota, extra usage, spend) at
    /// the body's `fetched_at`. A window's own read counts only while it is
    /// newer than the body's fetch: a poll reads every window, so a stamp the
    /// fetch has superseded dates nothing and the fetch's time stands.
    /// `None` = undated.
    pub(crate) fn window_read_at(&self, label: &str) -> Option<u64> {
        let after_fetch = |at: u64| self.fetched_at.is_none_or(|fetched| at > fetched);
        match label {
            LABEL_5H => self
                .five_hour_read_at
                .filter(|at| after_fetch(*at))
                .or(self.fetched_at),
            LABEL_7D => self
                .seven_day_read_at
                .filter(|at| after_fetch(*at))
                .or(self.fetched_at),
            _ => self.fetched_at,
        }
    }

    /// When the stalest figure the body holds was read, so a date published
    /// for the whole body is never younger than any figure in it: `fetched_at`
    /// for a body holding a figure only a fetch reads (a per-model window, the
    /// monthly quota, dollars, extra usage, spend) or no figure at all, else
    /// the older of its 5h and 7d read times. `None` = undated.
    pub(crate) fn oldest_read_at(&self) -> Option<u64> {
        let holds_fetch_only_figure = self.monthly.is_some()
            || !self.weekly_scoped.is_empty()
            || !self.window_dollars.is_empty()
            || self.extra_usage.is_some()
            || self.spend.is_some();
        if holds_fetch_only_figure {
            return self.fetched_at;
        }
        self.chain_read_at()
    }

    /// When the 5h and 7d figures were read, the older of the two present:
    /// the reading the switch walks and the 5h alert act on. A body with
    /// neither dates at `fetched_at`. `None` = undated.
    pub(crate) fn chain_read_at(&self) -> Option<u64> {
        let stamps: Vec<Option<u64>> = [
            (self.five_hour.is_some(), LABEL_5H),
            (self.seven_day.is_some(), LABEL_7D),
        ]
        .into_iter()
        .filter(|(present, _)| *present)
        .map(|(_, label)| self.window_read_at(label))
        .collect();
        if stamps.is_empty() {
            return self.fetched_at;
        }
        stamps
            .into_iter()
            .try_fold(u64::MAX, |oldest, stamp| stamp.map(|at| oldest.min(at)))
    }

    /// The later read time of the 5h and 7d figures, so a status line landing
    /// after the poll dates the body by its reply. `None` = undated.
    pub(crate) fn latest_read_at(&self) -> Option<u64> {
        [self.window_read_at(LABEL_5H), self.window_read_at(LABEL_7D)]
            .into_iter()
            .flatten()
            .max()
    }

    /// The body with every read time cleared: what a history line and its
    /// unchanged check compare, since two reads of the same figures differ
    /// only in when they were read.
    pub(crate) fn without_read_times(&self) -> Self {
        Self {
            fetched_at: None,
            five_hour_read_at: None,
            seven_day_read_at: None,
            ..self.clone()
        }
    }
}

/// Nominal length of the rolling window named by `label`, in seconds. `None`
/// for labels with no fixed window (e.g. the monthly extra-credits bar).
pub(crate) fn window_duration_secs(label: &str) -> Option<i64> {
    if label == LABEL_5H {
        Some(5 * 3600)
    } else if label == LABEL_7D || label.starts_with("7d ") {
        // `7d` plus every per-model weekly label (`"7d fable"`, `"7d opus"`, …).
        Some(7 * 86_400)
    } else {
        // Provider window labels of the form `<n>h` / `<n>d` (e.g. `5h`, `7d`,
        // a provider-marked `30d`) so any api-key account with a windowed limit
        // gets the same average pace + ideal-pace line as the OAuth windows.
        parse_nh_nd_label(label)
    }
}

/// Parse a `"<n>h"` / `"<n>d"` window label into a duration in seconds. `None`
/// for any other shape.
///
/// The label is a third-party provider's free-form JSON string, so it is
/// untrusted: the unit is taken as a whole character (a byte-index split lands
/// mid-codepoint on a multi-byte tail) and the scale-up is checked (`9e15h`
/// overflows an `i64`, and a wrapped negative duration would panic the
/// `clamp(0, duration)` in every consumer).
fn parse_nh_nd_label(label: &str) -> Option<i64> {
    let unit = label.chars().next_back()?;
    let n = label[..label.len() - unit.len_utf8()]
        .parse::<i64>()
        .ok()
        .filter(|&n| n > 0)?;
    match unit {
        'h' => n.checked_mul(3600),
        'd' => n.checked_mul(86_400),
        _ => None,
    }
}

/// Ideal-pace percentage (0..=100) for a usage window at `now_secs`: the share
/// of the window already elapsed. Usage spread evenly across the window tracks
/// this line, so a fill past it is ahead of pace and a fill behind it is under
/// pace. `None` when the window has no reset time or no fixed duration.
pub(crate) fn ideal_pace_pct(label: &str, window: &UsageWindow, now_secs: i64) -> Option<f64> {
    let duration = window_duration_secs(label)?;
    let reset = iso_to_epoch_secs(window.resets_at.as_deref()?)?;
    let remaining = (reset - now_secs).clamp(0, duration);
    let elapsed = duration - remaining;
    Some(elapsed as f64 / duration as f64 * 100.0)
}

/// Weight of the on-pace pseudo-observation that caps [`window_avg_pace_per_day`],
/// as a fraction of the window's own length. An over-pace window needs this much
/// elapsed time before its measurement outweighs the cap (16.8 h into a week,
/// 30 min into a 5h window). For a utilization inside the API's own 0..=100
/// range that puts a ceiling of
/// `100 × (1 + PACE_PRIOR_FRACTION) / (PACE_PRIOR_FRACTION × duration_days)`
/// on the reported pace — 157 %/d for a week.
const PACE_PRIOR_FRACTION: f64 = 0.1;

/// Average burn pace in %/day for `window`: utilization over the time elapsed
/// since the window opened (`resets_at − duration`), capped for a window running
/// ahead of its own ideal pace.
///
/// The plain quotient divides by ~0 for as long as a window is young, so early
/// activity reads as an enormous %/day and the ETA it feeds claims a week's
/// budget runs dry within a day. Blending in a pseudo-observation worth
/// [`PACE_PRIOR_FRACTION`] of the window at the ideal pace holds the denominator
/// off zero, which bounds the result and decays out as real elapsed time
/// accumulates.
///
/// The cap is ONE-SIDED, because only the high side is pathological: a small
/// numerator over a small denominator stays small, while a large one explodes.
/// The two forms cross exactly where utilization meets [`ideal_pace_pct`], so
/// taking the lower never reports an at-or-under-pace window above its plain
/// average (an idle window still paces at 0, never at the prior) and trims only
/// the overshoot above the line. The run-dry projection the callers derive keeps
/// the plain form's threshold either way: both warn iff utilization is past the
/// ideal line.
///
/// Anchored to the window rather than to sample history, so which account served
/// the traffic cannot move it. `None` when the window carries no reset time, has
/// no fixed duration, or has not opened yet (`resets_at` a full duration out,
/// which `/usage` reports for an idle 5h window).
pub(crate) fn window_avg_pace_per_day(
    label: &str,
    window: &UsageWindow,
    now_secs: i64,
) -> Option<f64> {
    let duration = window_duration_secs(label)?;
    let reset = iso_to_epoch_secs(window.resets_at.as_deref()?)?;
    let remaining = (reset - now_secs).clamp(0, duration);
    let elapsed = duration - remaining;
    if elapsed <= 0 {
        return None;
    }
    let elapsed_days = elapsed as f64 / 86_400.0;
    let prior_days = duration as f64 * PACE_PRIOR_FRACTION / 86_400.0;
    let plain = window.utilization / elapsed_days;
    let capped = (window.utilization + 100.0 * PACE_PRIOR_FRACTION) / (elapsed_days + prior_days);
    Some(plain.min(capped))
}

#[derive(Deserialize)]
struct RawUsage {
    // Legacy top-level windows — the fallback for when `limits[]` omits a
    // `session` / `weekly_all` entry, and the only carrier of the per-window
    // `*_dollars` figures (they never appear on `limits[]` entries).
    #[serde(default)]
    five_hour: Option<RawWindow>,
    #[serde(default)]
    seven_day: Option<RawWindow>,
    /// Normalized rate-limit list — the source of truth for every window.
    #[serde(default)]
    limits: Vec<RawLimit>,
    #[serde(default)]
    extra_usage: Option<ExtraUsage>,
    #[serde(default)]
    spend: Option<RawSpend>,
}

/// A top-level window object (`five_hour`/`seven_day`). Carries the percentage +
/// reset like [`UsageWindow`] plus the lenient `*_dollars` figures held as raw
/// JSON (undetermined shape).
#[derive(Deserialize)]
struct RawWindow {
    #[serde(default)]
    utilization: f64,
    #[serde(default)]
    resets_at: Option<String>,
    #[serde(default)]
    used_dollars: Option<serde_json::Value>,
    #[serde(default)]
    limit_dollars: Option<serde_json::Value>,
}

impl RawWindow {
    fn to_window(&self) -> UsageWindow {
        UsageWindow {
            utilization: self.utilization,
            resets_at: self.resets_at.clone(),
        }
    }

    /// The window's absolute dollar figures, labeled, or `None` when neither
    /// `used_dollars` nor `limit_dollars` resolves to a number.
    fn dollars(&self, label: &str) -> Option<WindowDollars> {
        let used = self.used_dollars.as_ref().and_then(json_to_dollars);
        let limit = self.limit_dollars.as_ref().and_then(json_to_dollars);
        (used.is_some() || limit.is_some()).then(|| WindowDollars {
            label: label.to_string(),
            used,
            limit,
        })
    }
}

/// One entry of the `/usage` `limits[]` array. `kind` selects the window
/// (`session` → 5h, `weekly_all` → 7d, `weekly_scoped` → per-model); `scope`
/// carries the model name for scoped entries. `is_active` is intentionally not
/// read — the array is already scoped to what applies, and 5h/7d must show
/// regardless of it.
#[derive(Deserialize)]
struct RawLimit {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    percent: Option<f64>,
    #[serde(default)]
    resets_at: Option<String>,
    #[serde(default)]
    scope: Option<RawScope>,
}

#[derive(Deserialize)]
struct RawScope {
    #[serde(default)]
    model: Option<RawScopeModel>,
    /// Consumption surface (web / desktop / code / …) for a surface-scoped
    /// limit. Undetermined shape (string vs `{id, display_name}`), so held as
    /// raw JSON and read leniently by [`RawScope::label`].
    #[serde(default)]
    surface: Option<serde_json::Value>,
}

impl RawScope {
    /// Human label for a scoped limit: the model's display name when present,
    /// else the surface name (string, or an object's `display_name`/`id`).
    fn label(&self) -> Option<String> {
        if let Some(name) = self.model.as_ref().and_then(|m| m.display_name.as_deref()) {
            return Some(name.to_string());
        }
        let surface = self.surface.as_ref()?;
        if let Some(s) = surface.as_str() {
            return Some(s.to_string());
        }
        let obj = surface.as_object()?;
        obj.get("display_name")
            .or_else(|| obj.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }
}

#[derive(Deserialize)]
struct RawScopeModel {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct RawSpend {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    used: Option<RawMoney>,
    #[serde(default)]
    limit: Option<RawMoney>,
    #[serde(default)]
    percent: Option<f64>,
}

/// A minor-unit money object (`{amount_minor, currency, exponent}`) as returned
/// under `spend`. `exponent` defaults to 2 (cents) when absent.
#[derive(Deserialize)]
struct RawMoney {
    #[serde(default)]
    amount_minor: Option<i64>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    exponent: Option<i32>,
}

impl RawMoney {
    fn to_dollars(&self) -> Option<f64> {
        Some(self.amount_minor? as f64 / 10f64.powi(self.exponent.unwrap_or(2)))
    }
}

/// The window set derived from a parsed `/usage` body.
#[derive(Default)]
struct DerivedWindows {
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
    weekly_scoped: Vec<ScopedWindow>,
    window_dollars: Vec<WindowDollars>,
}

/// Derive the window set from a parsed `/usage` body. `limits[]` is the source
/// of truth: `session` → 5h, `weekly_all` → 7d, and each `weekly_scoped` entry
/// becomes a dynamic `"7d <model>"` window (from the scope's model or surface
/// name) — so a model the server adds later is picked up automatically. A
/// missing `session` / `weekly_all` limit falls back to the legacy top-level
/// field, which is also the only carrier of the per-window `*_dollars` figures.
fn windows_from_raw(raw: &RawUsage) -> DerivedWindows {
    let mut five = None;
    let mut seven = None;
    let mut scoped = Vec::new();
    for limit in &raw.limits {
        let window = UsageWindow {
            utilization: limit.percent.unwrap_or(0.0),
            resets_at: limit.resets_at.clone(),
        };
        match limit.kind.as_deref() {
            Some("session") => five = Some(window),
            Some("weekly_all") => seven = Some(window),
            Some("weekly_scoped") => {
                if let Some(name) = limit.scope.as_ref().and_then(RawScope::label) {
                    scoped.push(ScopedWindow {
                        label: format!("{LABEL_7D} {}", name.to_lowercase()),
                        window,
                    });
                }
            }
            _ => {}
        }
    }
    // Dollar figures ride only the top-level window objects, never `limits[]`.
    let window_dollars = [(LABEL_5H, &raw.five_hour), (LABEL_7D, &raw.seven_day)]
        .into_iter()
        .filter_map(|(label, w)| w.as_ref().and_then(|w| w.dollars(label)))
        .collect();
    DerivedWindows {
        five_hour: five.or_else(|| raw.five_hour.as_ref().map(RawWindow::to_window)),
        seven_day: seven.or_else(|| raw.seven_day.as_ref().map(RawWindow::to_window)),
        weekly_scoped: scoped,
        window_dollars,
    }
}

/// The plan verdict a `/usage` body states, read off the windows it carries and
/// the plan the landing stores: `Some(true)` when it has no 5h window while it
/// does carry a weekly one — the aggregate `weekly_all` entry or any per-model
/// `weekly_scoped` one — on any plan but Team, `Some(false)` when it carries a
/// 5h window or when the plan is `PlanTier::Team`, and `None` when it carries
/// no window at all, which states nothing about the plan.
///
/// An idle Team account sends `five_hour: null` beside a weekly window while it
/// holds 5h windows at other times (GH #192), so that body never marks a Team
/// plan and clears a stored mark; on every other plan, the unknown one included,
/// it marks the account as one without a 5h limit.
///
/// One predicate for both readers, so they cannot disagree: [`assemble_usage`]
/// stores it as [`UsageInfo::no_five_hour_limit`], and the scheduler's landing
/// keeps the stored mark for the `None` case.
pub(crate) fn body_plan_verdict(
    five_hour: Option<&UsageWindow>,
    seven_day: Option<&UsageWindow>,
    weekly_scoped: &[ScopedWindow],
    plan: Option<&PlanInfo>,
) -> Option<bool> {
    if five_hour.is_some() {
        Some(false)
    } else if seven_day.is_some() || !weekly_scoped.is_empty() {
        Some(plan.is_none_or(|p| p.tier != PlanTier::Team))
    } else {
        None
    }
}

#[derive(Deserialize)]
struct RawProfile {
    #[serde(default)]
    account: Option<RawProfileAccount>,
    #[serde(default)]
    organization: Option<RawProfileOrg>,
}

#[derive(Deserialize)]
struct RawProfileAccount {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    has_claude_max: bool,
    #[serde(default)]
    has_claude_pro: bool,
}

#[derive(Deserialize)]
struct RawProfileOrg {
    #[serde(default)]
    organization_type: Option<String>,
    #[serde(default)]
    rate_limit_tier: Option<String>,
    #[serde(default)]
    subscription_status: Option<String>,
    #[serde(default)]
    plan_display_name: Option<String>,
}

/// HTTP layer error. `Status` carries an HTTP code so the fetch path can
/// distinguish a 401 (refresh + retry) from a connection blip (cache); a 429
/// gets its own variant carrying the server's `retry-after` hint (rate-limited,
/// cache — never rotate, defer the next attempt).
#[derive(Debug)]
pub(crate) enum FetchError {
    Status(u16),
    /// HTTP 429. `retry_after` is the server's `retry-after` header when
    /// present (delta-seconds or an IMF HTTP-date); an unparseable value is
    /// absent, and a `0` / past date parses to `ZERO` ("retry now"). `plan`
    /// carries a `/profile` reading taken DESPITE the 429: a canceled account
    /// has been observed to keep 429ing `/usage` (one sample), so the profile
    /// leg is the only place its cancellation has been observed. `None` from the
    /// low-level `get_json` (no profile context there); populated by [`fetch_raw`].
    /// Boxed so a plan field this build grows again never inflates every
    /// `Result<_, FetchError>` into `clippy::result_large_err`.
    RateLimited {
        retry_after: Option<Duration>,
        plan: Option<Box<PlanInfo>>,
    },
    Network,
    Parse,
}

/// Parse a `retry-after` header value into a delay from now. Accepts the
/// delta-seconds form (`120`) and the IMF-fixdate HTTP-date form
/// (`Wed, 21 Oct 2015 07:28:00 GMT`); a past date yields `Duration::ZERO` and
/// anything else returns `None` — no usable hint. The result is clamped to
/// [`MAX_RETRY_AFTER_MS`] (see [`parse_retry_after_at`]).
pub(crate) fn parse_retry_after(value: &str) -> Option<Duration> {
    parse_retry_after_at(value, now_epoch_secs())
}

/// Pure core of [`parse_retry_after`] taking the reference instant, so the
/// HTTP-date branch is deterministic under test.
///
/// Both branches clamp the returned delay to [`MAX_RETRY_AFTER_MS`]: a server
/// hint past the cap becomes the cap (the maintainer's 2026-09-07 ruling), and
/// the bound keeps every consumer's `as_millis() as u64` cast from wrapping — an
/// unbounded 2^61-second hint would otherwise cast to exactly 0 ms, i.e.
/// "retry now". `Duration::ZERO` survives the clamp; the deferral sites'
/// own `.min(MAX_RETRY_AFTER_MS)` stays as defense in depth.
pub(crate) fn parse_retry_after_at(value: &str, now_secs: i64) -> Option<Duration> {
    let value = value.trim();
    let raw = if let Ok(secs) = value.parse::<u64>() {
        Duration::from_secs(secs)
    } else {
        let target = httpdate_to_epoch_secs(value)?;
        Duration::from_secs(target.saturating_sub(now_secs).max(0) as u64)
    };
    Some(raw.min(Duration::from_millis(MAX_RETRY_AFTER_MS)))
}

/// Parse an HTTP-date in IMF-fixdate form (`Wed, 21 Oct 2015 07:28:00 GMT`) to
/// Unix epoch seconds. The obsolete RFC-850 / asctime forms and anything
/// malformed return `None`. Every calendar field is range-checked BEFORE any
/// arithmetic: the year fits the 4DIGIT grammar (0..=9999), the day exists in
/// its month, and the time fields are non-negative — so no out-of-range input
/// reaches `days_from_civil` or the epoch arithmetic.
fn httpdate_to_epoch_secs(value: &str) -> Option<i64> {
    let mut parts = value.split_ascii_whitespace();
    parts.next()?; // day-of-week (e.g. "Wed,") — unused
    let day: i64 = parts.next()?.parse().ok()?;
    let month: i64 = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let mut hms = parts.next()?.split(':');
    if parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    // IMF-fixdate year is 4DIGIT (RFC 9110 §5.6.7), so anything outside
    // 0..=9999 is malformed. The bound also makes the arithmetic below
    // overflow-proof: 9999-12-31 is ~2.5e11 epoch seconds, orders of
    // magnitude inside i64, so no product can overflow on either profile.
    if hms.next().is_some()
        || !(0..=9999).contains(&year)
        || !(1..=days_in_month(year, month)).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Length of `month` (1..=12) in `year`, proleptic Gregorian, leap-year-correct
/// February.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 31,
    }
}

/// Connect deadline for every call [`AGENT`] makes.
const USAGE_HTTP_CONNECT_SECS: u64 = 4;
/// Response-HEADER deadline for the same — the header phase's bound, armed from
/// the phase's start and stopping once the headers arrive.
pub(crate) const USAGE_HTTP_RECV_HEADERS_SECS: u64 = 8;

/// The two deadlines a usage-style call carries, added — and the whole call's
/// bound: [`usage_config`] arms `timeout_global` with this sum, whose upstream
/// wording is "end-to-end, from DNS lookup to finishing reading the response
/// body", so the body is held to it too and the sum is a ceiling on such a call
/// unless the request sets a bound of its own (push does).
pub(crate) const USAGE_HTTP_DEADLINES: Duration =
    Duration::from_secs(USAGE_HTTP_CONNECT_SECS + USAGE_HTTP_RECV_HEADERS_SECS);

/// The config a usage-style agent starts from, with `whole` as its end-to-end
/// bound: the shared shape behind [`usage_agent`], and behind the codex WHAM
/// agent, whose only delta is `.accept("")`.
pub(super) fn usage_config(
    whole: Duration,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(USAGE_HTTP_CONNECT_SECS)))
        .timeout_recv_response(Some(Duration::from_secs(USAGE_HTTP_RECV_HEADERS_SECS)))
        .timeout_global(Some(whole))
        // ureq 3 defaults non-2xx to `Err(Error::StatusCode)`; our callers read
        // the status off the `Ok` response (401 → rotate, 429 → retry-after).
        // Without this flag those branches are unreachable and every HTTP error
        // collapses into `Network`.
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(crate::tls_roots::root_certs())
                .build(),
        )
}

/// A usage-style agent with `whole` as its end-to-end bound — built once for
/// [`AGENT`], and again at a short bound where a test needs one.
pub(crate) fn usage_agent(whole: Duration) -> ureq::Agent {
    usage_config(whole).build().into()
}

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| usage_agent(USAGE_HTTP_DEADLINES));

/// Shared HTTP agent for usage-style GETs (also used by `crate::providers`).
/// Status codes arrive on the `Ok` response — see the builder comment.
pub(crate) fn http_agent() -> &'static ureq::Agent {
    &AGENT
}

/// `User-Agent` for `/usage` + `/profile` requests. Anthropic rate-limits this
/// endpoint far harder for clients that don't identify as Claude Code
/// (anthropics/claude-code#31637), so mimic its UA byte-for-byte: CC's axios
/// client sends `claude-cli/<version> (external, cli)` (verified on the wire —
/// `cli` is the interactive entrypoint tag). Version resolved once per process
/// from the locally-detected CC; falls back to a bare `claude-cli`.
static USER_AGENT: LazyLock<String> =
    LazyLock::new(|| match crate::plugin_probe::cc_version().as_deref() {
        Some(v) => match v.split_whitespace().next() {
            Some(ver) if !ver.is_empty() => format!("claude-cli/{ver} (external, cli)"),
            _ => "claude-cli".to_string(),
        },
        None => "claude-cli".to_string(),
    });

/// CC's `claude-cli/<ver> (external, cli)` User-Agent, shared by every request
/// that identifies as the interactive CLI client: `/usage` and the `/v1/messages`
/// window kick (`crate::oauth::kick`). One source of truth so the kick can't
/// drift back to ureq's default UA — the header the rate limiter keys on hardest.
pub(crate) fn cli_user_agent() -> &'static str {
    USER_AGENT.as_str()
}

/// Which of Claude Code's two `api.anthropic.com` clients to imitate. CC polls
/// `/usage` with its `claude-cli` client but reads `/profile` through a plain
/// axios instance — different UA, and `/profile` carries `Cache-Control: no-cache`
/// with no `anthropic-beta`.
#[derive(Clone, Copy)]
pub(crate) enum AuthClient {
    /// `/usage`: `claude-cli/<ver> (external, cli)` UA + `anthropic-beta`.
    Usage,
    /// `/profile`: `axios/1.15.2` UA + `Cache-Control: no-cache`, no beta.
    Profile,
}

/// The headers the usage poll's `/usage` ([`AuthClient::Usage`]) and `/profile`
/// ([`AuthClient::Profile`]) GETs carry, applied over a request built on
/// [`http_agent`]: bearer, Accept, Content-Type, then the client's
/// UA/beta/cache-control split. Shared so an operator command's reads send
/// exactly what the poll sends, without the poll's request-slot spacing or
/// activity marks — an operator command spaces nothing, as the codex arm does.
pub(crate) fn apply_auth_headers<B>(
    req: ureq::RequestBuilder<B>,
    access_token: &str,
    client: AuthClient,
) -> ureq::RequestBuilder<B> {
    let req = req
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("Accept", "application/json, text/plain, */*")
        .header("Content-Type", "application/json");
    match client {
        AuthClient::Usage => req
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", USER_AGENT.as_str()),
        AuthClient::Profile => req
            .header("User-Agent", crate::oauth::TOKEN_USER_AGENT)
            .header("Cache-Control", "no-cache"),
    }
}

fn get_json(
    url: &str,
    access_token: &str,
    activity: Option<&ActivityStore>,
    name: &ProfileName,
    client: AuthClient,
) -> std::result::Result<String, FetchError> {
    await_request_slot(ANTHROPIC_ORIGIN);
    // The throttle wait is over and the request is about to leave the gate — flip
    // the spinner from `Queued` to `Fetching` so only the profile actually in
    // flight reads as fetching, not the whole batch waiting behind the spacing.
    if let Some(activity) = activity {
        mark_activity(activity, name, ProfileActivity::Fetching);
    }
    // Both CC clients send Accept + Content-Type (the latter even without a body);
    // the UA and the beta/cache-control headers are what split the two.
    let req = apply_auth_headers(AGENT.get(url), access_token, client);
    let mut response = req.call().map_err(|_| FetchError::Network)?;
    let status = response.status().as_u16();
    if status == 429 {
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);
        return Err(FetchError::RateLimited {
            retry_after,
            plan: None,
        });
    }
    if status >= 400 {
        return Err(FetchError::Status(status));
    }
    response
        .body_mut()
        .read_to_string()
        .map_err(|_| FetchError::Network)
}

/// Mark `name`'s plan stale so the next fetch re-pulls `/profile` — the manual
/// single-profile refresh (Usage `r` / action menu). A global "refresh all"
/// deliberately does not call this, so it keeps reusing the cached plan. Clears
/// BOTH halves of the clock: dropping only the map entry would leave the durable
/// stamp to be read straight back in as fresh, silently reducing the manual
/// refresh to a no-op for `/profile`.
pub(crate) fn expire_profile_ttl(name: &ProfileName) {
    PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(name.as_str());
    remove_profile_cache(name, PROFILE_FETCHED_CACHE_FILE);
}

/// Drop `name`'s in-memory memo while leaving the durable stamp in place —
/// `forget_memory`'s memory-only arm. The durable stamp is `forget_disk(OAuth)`'s
/// to remove; clearing it here would delete a stamp a refresher just wrote for
/// the new login.
pub(crate) fn forget_profile_memo(name: &ProfileName) {
    PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(name.as_str());
}

/// Test seam: drop every in-memory `/profile` memo entry, so a stamp an
/// earlier test wrote cannot reach the next test. Called from `HomeSandbox::drop`.
#[cfg(test)]
pub(crate) fn reset_profile_fetched_for_test() {
    PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// The profile has a usable identity anchor. A blank/whitespace uuid is shape
/// drift, never an identity — same contract as [`reconcile_identity_anchor_held`]
/// and [`fetch_account_uuid`].
fn has_identity_anchor(name: &ProfileName) -> bool {
    load_profile_cache::<AccountId>(name, ACCOUNT_ID_CACHE_FILE)
        .is_some_and(|u| !u.as_str().trim().is_empty())
}

/// The last `/profile` attempt stamp for `name`, honouring the durable stamp only
/// once the profile is anchored. `reconcile_identity_anchor_held` writes the anchor as
/// a ride-along on the `/profile` body, so trusting the stamp of an anchor-less
/// profile would defer that write by up to an hour — and it is exactly the
/// unanchored profile that needs it, since without an anchor a dead stored pair
/// wedges the profile in `auth_broken`. Unanchored profiles therefore pay one
/// `/profile` per launch until the first write lands, then join everyone else.
///
/// The durable stamp is the cross-process clock: on every memo hit the stamp is
/// re-checked, so a stamp removed by ANY process (an install's
/// [`expire_profile_ttl`], a copy-back's [`mark_profile_read_stale`]) reads as
/// lapsed whatever this process's memo says — a landed stamp now absent forces
/// one `/profile` pull, which re-stamps and rejoins the normal TTL. A memo whose
/// own durable write failed is served for its TTL (so a failing write never
/// storms), at the cost of not seeing a later removal.
fn last_profile_attempt(name: &ProfileName) -> Option<u64> {
    let memo = PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(name.as_str())
        .copied();
    if let Some(ProfileStamp {
        at_ms,
        durable_landed,
    }) = memo
    {
        // A stamp this process wrote (durable_landed) that is now ABSENT was
        // removed by another process: lapsed, whatever the memo says. A stamp
        // whose durable write failed (never landed) serves the memo, so a
        // failing write never storms. A durable stamp ANOTHER process wrote
        // (present with a different value) is not a removal, so the memo's
        // value stands.
        if durable_landed && load_profile_cache::<u64>(name, PROFILE_FETCHED_CACHE_FILE).is_none() {
            return None;
        }
        return Some(at_ms);
    }
    if !has_identity_anchor(name) {
        return None;
    }
    // Cold map (process start): adopt the durable stamp and memoize it. The lock
    // is taken fresh here — never held across the read above.
    let disk = load_profile_cache::<u64>(name, PROFILE_FETCHED_CACHE_FILE)?;
    PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            name.to_string(),
            ProfileStamp {
                at_ms: disk,
                durable_landed: true,
            },
        );
    Some(disk)
}

/// Decide whether to fetch `/profile` this round and stamp the attempt. Fetches
/// when `force` is set (a rotation retry holding no plan yet), on first load (no
/// stamp on disk either), or once the hourly TTL lapses. A manual single-profile
/// refresh arrives here as a lapsed clock, not a force: it calls
/// [`expire_profile_ttl`] first. Stamping on attempt — success or
/// failure alike — caps `/profile` at one hit per hour per profile, so a
/// persistently failing endpoint can't turn into a per-tick storm (the plan is
/// best-effort; a cold profile just shows no tier until the next hourly try).
///
/// A stamp in the FUTURE (clock rollback: an NTP correction, a VM restore) is not
/// freshness and never counts as such — `checked_sub` fails toward fetching, which
/// also re-stamps the bogus clock back to sanity. Saturating the age to `0` here
/// would instead mute `/profile` until wall-clock caught up, and — now that the
/// stamp outlives the process — it would stay muted across every restart.
/// Decide whether to fetch `/profile` this round, WITHOUT writing anything — the
/// worker's one-per-run decision, reusable by the rotation retry. Fetches when
/// `force` is set (a rotation retry holding no plan yet), on first load (no
/// stamp on disk either), or once the hourly TTL lapses. A manual single-profile
/// refresh arrives here as a lapsed clock, not a force: it calls
/// [`expire_profile_ttl`] first. The stamp and memo writes moved to the landing
/// ([`stamp_profile_fetch`] / [`note_profile_memo`]) so a landing the credential
/// changed under writes none.
pub(crate) fn decide_profile_fetch(name: &ProfileName, force: bool, now: u64) -> bool {
    let fresh = last_profile_attempt(name)
        .and_then(|t| now.checked_sub(t))
        .is_some_and(|age| age < PROFILE_TTL_MS);
    force || !fresh
}

/// Write the durable `/profile` attempt stamp, returning whether it landed.
/// Called by section 1 on an identity match (a failing `/profile` on a match
/// still stamps — the rate cap), and inside the re-anchor's hold after the
/// anchor write (whose `forget_disk` removed the stamp).
pub(crate) fn stamp_profile_fetch(name: &ProfileName, now: u64) -> bool {
    crate::profile_cache::write_profile_cache_reported_for(
        Harness::Claude,
        name,
        PROFILE_FETCHED_CACHE_FILE,
        &now,
    )
}

/// Write the in-memory `/profile` memo. Called by section 2 on a match, and on a
/// mismatch or timeout only while the epoch has not moved — the memo is cadence,
/// so a stale snapshot never re-fetches every tick.
pub(crate) fn note_profile_memo(name: &ProfileName, now: u64, durable_landed: bool) {
    PROFILE_FETCHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            name.to_string(),
            ProfileStamp {
                at_ms: now,
                durable_landed,
            },
        );
}

/// Test-only combined helper: decide, then stamp + memo when elected. Pins the
/// TTL decision AND both write halves without driving a landing; the production
/// fetch path calls the split halves so the writes gate on the landing identity.
#[cfg(test)]
pub(crate) fn take_profile_fetch(name: &ProfileName, force: bool, now: u64) -> bool {
    if decide_profile_fetch(name, force, now) {
        let durable_landed = stamp_profile_fetch(name, now);
        note_profile_memo(name, now, durable_landed);
        true
    } else {
        false
    }
}

/// What the worker's `/profile` leg decided this run, carried to the drain so
/// the durable stamp and memo gate on the landing's identity rather than the
/// worker's own writes.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ProfileFetchDecision<'a> {
    /// The fetch tick's lease ticket, when the worker runs under one: the
    /// ride-along's writes check it inside their state-flock hold, so a worker
    /// that resumes after the tick lost the lease writes none of them.
    pub(crate) lease: Option<crate::daemon::LeaseTicket<'a>>,
    /// [`decide_profile_fetch`] elected a `/profile` fetch.
    pub(crate) wanted: bool,
    /// The attempt instant the durable stamp + memo record, when `wanted`.
    pub(crate) attempted_at: Option<u64>,
    /// The ride-along re-anchored the stored login to another account (A→B): the
    /// drain forgets the old account's memory and drops its undrained spool
    /// after the hold.
    pub(crate) reanchored: bool,
}

/// Map an already-parsed `/profile` body to a [`PlanInfo`] (tier, the server's
/// own plan name and the raw subscription status). The single place the fetch
/// path turns `/profile` into a plan, shared by the normal leg and the 429-bail
/// leg.
fn plan_from_profile(p: &RawProfile) -> PlanInfo {
    let org = p.organization.as_ref();
    PlanInfo {
        tier: PlanTier::from_profile(
            org.and_then(|o| o.organization_type.as_deref()),
            p.account.as_ref().is_some_and(|a| a.has_claude_max),
            p.account.as_ref().is_some_and(|a| a.has_claude_pro),
            org.and_then(|o| o.rate_limit_tier.as_deref()),
        ),
        plan_display_name: org
            .and_then(|o| o.plan_display_name.as_deref())
            .filter(|name| is_plan_display_name(name))
            .map(str::to_string),
        // Verbatim, but never clauth's own word for an organization's refusal:
        // only the usage probe's landing may write that.
        subscription_status: org
            .and_then(|o| o.subscription_status.clone())
            .filter(|status| status != ORG_REFUSED_STATUS),
        // The claude leg never reads a codex plan.
        codex_plan: None,
        email: p.account.as_ref().and_then(|a| {
            fn present(s: Option<&str>) -> Option<&str> {
                s.map(str::trim).filter(|s| !s.is_empty())
            }
            Some(AccountEmail {
                address: present(a.email.as_deref())?.to_string(),
                account: AccountId::from(present(a.uuid.as_deref())?),
            })
        }),
    }
}

/// The TTL-gated `/profile` leg on its own: `Some(plan)` only when
/// [`take_profile_fetch`] elects to fetch AND the leg parses; `None` when it's
/// skipped this round or the fetch/parse fails. Split out of [`fetch_raw`] so
/// the `/usage` 429 bail can run the SAME leg — a canceled account has not been
/// observed to return a 200 `/usage`, so in practice this is the only path that
/// surfaces its cancellation.
/// Never bypasses the hourly cap unless `force_profile` (the rotation retry
/// holding no plan yet).
pub(crate) fn fetch_profile_plan(
    name: &ProfileName,
    access_token: &str,
    force_profile: bool,
    activity: Option<&ActivityStore>,
    decision: &mut ProfileFetchDecision<'_>,
) -> Option<PlanInfo> {
    let now = now_ms();
    if !decide_profile_fetch(name, force_profile, now) {
        return None;
    }
    decision.wanted = true;
    decision.attempted_at = Some(now);
    // Ask about the STORED login, not the fetcher's in-memory token: after a
    // copy-back the work-list token is stale, and a `/profile` read with it
    // would be refused by the stored-token guard and defer the re-anchor a full
    // TTL. Sending the stored token is spend-free (no refresh); the `/usage`
    // read keeps the in-memory token.
    let token = match crate::profile::stored_access_token(name) {
        Some(stored) if stored != access_token => stored,
        _ => access_token.to_string(),
    };
    let text = get_json(
        profile_endpoint().as_ref(),
        &token,
        activity,
        name,
        AuthClient::Profile,
    )
    .ok()?;
    let p: RawProfile = serde_json::from_str(&text).ok()?;
    // Both ride-alongs in ONE state-flock hold behind ONE stored-token check:
    // the anchor reconcile and the rate-limit tier stamp share the body's guard.
    // A re-anchor (A→B) additionally runs the plan's forget order inside the
    // same hold: `forget_disk`, the disk seed of this body's plan, the anchor
    // write, then the `/profile` stamp re-written (its `forget_disk` removed it).
    let tier = raw_rate_limit_tier(&p);
    let lease = decision.lease;
    let ride_along = crate::lock::with_state_lock(|held| {
        // A tick that lost the fetch lease leaves the identity, plan and tier
        // writes to the new holder's own `/profile` read.
        if !lease.is_none_or(crate::daemon::LeaseTicket::is_current)
            || !crate::profile::stored_token_matches(name, &token)
        {
            return Ok(());
        }
        let uuid = p
            .account
            .as_ref()
            .and_then(|a| a.uuid.as_deref())
            .map(str::trim)
            .filter(|u| !u.is_empty());
        if let Some(uuid) = uuid {
            crate::profile_cache::forget_credit_refusal_of_another_account(
                name,
                &AccountId::from(uuid.to_string()),
                now,
            );
            let (before, unreadable) = crate::usage::read_oauth_for_compare(name);
            let after = crate::usage::OAuthIdentity::for_values(
                Some(&AccountId::from(uuid.to_string())),
                Some(&token),
            );
            if unreadable {
                // An unreadable stored identity takes the mismatch path: no
                // forget order AND no anchor write (N7) — a torn store must
                // read as RETRY, never as "re-anchor from what we could not
                // compare".
            } else if crate::usage::oauth_changed(&before, &after) {
                crate::usage::forget_disk(name, crate::usage::Half::OAuth);
                if crate::usage::names_another_account(
                    crate::usage::last_account(name).as_ref(),
                    &after,
                ) {
                    crate::usage::forget_account_disk(name);
                }
                // The throughput identity of an OAuth-only profile is its anchor
                // digest, so A→B moves it too: forget the throughput file when its
                // own identity changed (the change sites' `forget_disk_plan`
                // shape). A hybrid's endpoint auth keeps one identity, so nothing
                // is forgotten there.
                let endpoint = crate::profile::stored_endpoint_identity(name);
                let (base_url, api_key, env_token_owned) = match &endpoint {
                    Some(e) => (
                        e.base_url.as_deref(),
                        e.api_key.as_deref(),
                        crate::profile::inference_env_token(&e.env),
                    ),
                    None => (None, None, None),
                };
                let env_token = env_token_owned.as_deref();
                let throughput_before =
                    crate::usage::throughput_identity(&before, base_url, api_key, env_token);
                let throughput_after =
                    crate::usage::throughput_identity(&after, base_url, api_key, env_token);
                if throughput_before != throughput_after {
                    crate::usage::forget_disk(name, crate::usage::Half::Throughput);
                }
                let plan = plan_from_profile(&p);
                write_profile_cache_for(
                    Harness::Claude,
                    name,
                    USAGE_CACHE_FILE,
                    &UsageInfo {
                        plan: Some(plan),
                        ..Default::default()
                    },
                );
                reconcile_identity_anchor_held(name, &p, held);
                stamp_profile_fetch(name, now);
                decision.reanchored = true;
            } else {
                reconcile_identity_anchor_held(name, &p, held);
            }
        }
        if let Some(tier) = &tier {
            match crate::profile::stamp_rate_limit_tier_if_missing_held(name, tier, held) {
                Ok(true) => {
                    logline!(
                        "clauth: {name}: backfilled the rate-limit tier into the stored chain"
                    );
                }
                Ok(false) => {}
                Err(e) => logline!("clauth: {name}: rate-limit tier backfill failed: {e:#}"),
            }
        }
        Ok::<(), anyhow::Error>(())
    });
    if let Err(e) = ride_along {
        logline!("clauth: {name}: /profile ride-alongs failed: {e:#}");
    }
    Some(plan_from_profile(&p))
}

/// Combine the `/usage` result with the `/profile` leg. On a 200 `/usage`,
/// behaves as before — a freshly fetched plan falls back to `prev_plan`. On a
/// 429, still runs `fetch_plan` and returns the error CARRYING only a freshly
/// observed plan (never `prev_plan`), so the scheduler persists the tier flip
/// exactly on the ~hourly tick `/profile` is re-pulled, not on every masked
/// tick. Split from the HTTP legs so the decouple is testable without live IO.
fn assemble_usage(
    usage: std::result::Result<String, FetchError>,
    prev_plan: Option<PlanInfo>,
    fetch_plan: impl FnOnce() -> Option<PlanInfo>,
) -> std::result::Result<UsageInfo, FetchError> {
    match usage {
        Ok(text) => {
            let raw: RawUsage = serde_json::from_str(&text).map_err(|_| FetchError::Parse)?;
            // A `/profile` failure never drops usage — it falls back to `prev_plan`.
            let plan = fetch_plan().or(prev_plan);
            let windows = windows_from_raw(&raw);
            let spend = raw.spend.as_ref().map(SpendInfo::from_raw);
            // The body's own plan verdict: no 5h window while a weekly one is
            // present is a plan without a 5h limit, not an unread 5h window,
            // except on a Team plan whose idle body carries the same shape. A
            // body carrying neither window states nothing about the plan; the
            // landing keeps the stored mark for it.
            let no_five_hour_limit = matches!(
                body_plan_verdict(
                    windows.five_hour.as_ref(),
                    windows.seven_day.as_ref(),
                    &windows.weekly_scoped,
                    plan.as_ref(),
                ),
                Some(true)
            );
            Ok(UsageInfo {
                plan,
                five_hour: windows.five_hour,
                seven_day: windows.seven_day,
                // The OAuth wire never carries a monthly inference quota.
                monthly: None,
                weekly_scoped: windows.weekly_scoped,
                window_dollars: windows.window_dollars,
                extra_usage: raw.extra_usage,
                spend,
                // Codex-only readings: the claude body carries neither.
                codex_limit_reached: None,
                limit_resets: None,
                open_at: None,
                fetched_at: None,
                five_hour_read_at: None,
                seven_day_read_at: None,
                no_five_hour_limit,
                tapped_in_streak: false,
            })
        }
        Err(FetchError::RateLimited { retry_after, .. }) => Err(FetchError::RateLimited {
            retry_after,
            plan: fetch_plan().map(Box::new),
        }),
        Err(e) => Err(e),
    }
}

/// Fetch `/usage`; fetch `/profile` only when [`take_profile_fetch`] says so,
/// otherwise carry `prev_plan` forward. `force_profile` bypasses the TTL; the
/// rotation retry sets it only when no plan is held yet, since a refresh mints a
/// token for the same account and can't change what `/profile` would say. A
/// `/usage` 429 no longer suppresses `/profile`: the profile leg still runs and
/// its plan rides the error, so a canceled (`claude_free`) account — observed to
/// 429 `/usage` on every tick so far — is finally observed.
pub(crate) fn fetch_raw(
    name: &ProfileName,
    access_token: &str,
    prev_plan: Option<PlanInfo>,
    force_profile: bool,
    activity: Option<&ActivityStore>,
    decision: &mut ProfileFetchDecision<'_>,
) -> std::result::Result<UsageInfo, FetchError> {
    let usage = get_json(
        usage_endpoint().as_ref(),
        access_token,
        activity,
        name,
        AuthClient::Usage,
    );
    assemble_usage(usage, prev_plan, || {
        fetch_profile_plan(name, access_token, force_profile, activity, decision)
    })
}

/// Reconcile the profile's identity anchor (`account_id.json`) from an already-
/// parsed `/profile` response, riding the hourly tier fetch — zero extra HTTP.
/// The `/profile` read is the authority: whenever the account Anthropic reports
/// for the STORED login differs from the anchor (or the anchor is absent), the
/// anchor is written to it — which repairs a wrong anchor any path left, where
/// the old write-if-missing only filled a missing one. A profile that predates
/// login-time anchor seeding has none, and without one
/// `oauth::try_adopt_live_rotation` cannot prove a diverged live login is the
/// same account once the stored pair is fully dead — the profile wedges in
/// `auth_broken` even when the live session holds a healthy fresher pair
/// (observed 2026-07-09). A blank uuid is shape drift, never an identity (same
/// contract as [`fetch_account_uuid`]).
///
/// Run inside the caller's state-flock hold (the `/profile` read's two
/// ride-alongs share ONE hold and ONE stored-token check). A same-account read
/// writes nothing; a replacement writes the new anchor first and removes the
/// known-wrong anchor only when that write fails (leaving the profile
/// unanchored, never on the displaced account), and logs both values only when
/// the write landed.
fn reconcile_identity_anchor_held(
    name: &ProfileName,
    profile: &RawProfile,
    held: &crate::lock::StateLockHeld,
) {
    let Some(uuid) = profile
        .account
        .as_ref()
        .and_then(|a| a.uuid.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    else {
        return;
    };
    reconcile_identity_anchor_to_held(name, uuid, held);
}

/// [`reconcile_identity_anchor_held`] for an account id already read off a
/// `/profile` answer for the profile's stored login: the caller holds the
/// state flock and has checked that login is still the one the answer was
/// for. A blank id writes nothing.
pub(crate) fn reconcile_identity_anchor_to_held(
    name: &ProfileName,
    uuid: &str,
    _held: &crate::lock::StateLockHeld,
) {
    let uuid = uuid.trim();
    if uuid.is_empty() {
        return;
    }
    let new_uuid = AccountId::from(uuid.to_string());
    let current = load_profile_cache::<AccountId>(name, ACCOUNT_ID_CACHE_FILE);
    if current.as_deref() == Some(uuid) {
        return;
    }
    // Write the new anchor first (an atomic replace), so a reader never sees
    // the anchor absent over a still-present login; only a failed write removes
    // it, leaving the profile unanchored, never on the displaced account.
    let landed = crate::profile_cache::write_profile_cache_reported_for(
        Harness::Claude,
        name,
        ACCOUNT_ID_CACHE_FILE,
        &new_uuid,
    );
    if !landed {
        remove_profile_cache(name, ACCOUNT_ID_CACHE_FILE);
        logline!("clauth: {name}: could not write the identity anchor");
    } else if let Some(old) = current
        && old.trim() != uuid
    {
        logline!("clauth: {name}: identity anchor {old:?} -> {new_uuid:?}");
    }
}

/// Test-facing wrapper for [`reconcile_identity_anchor_held`]: take the state
/// flock, check the stored token, run the held body, and log a flock failure.
/// The production `/profile` leg calls the held body directly inside a combined
/// one-flock ride-along.
#[cfg(test)]
fn reconcile_identity_anchor(name: &ProfileName, access_token: &str, profile: &RawProfile) {
    let result = crate::lock::with_state_lock(|held| {
        if !crate::profile::stored_token_matches(name, access_token) {
            return Ok(());
        }
        reconcile_identity_anchor_held(name, profile, held);
        Ok::<(), anyhow::Error>(())
    });
    if let Err(e) = result {
        logline!("clauth: {name}: identity anchor reconcile failed: {e:#}");
    }
}

/// Everything a login needs from one `/profile` body: the subscription-type
/// string Claude Code stores (`"max"`/`"pro"`/`"team"`/`"enterprise"`/`"free"`;
/// `None` for an unrecognized tier), the organization's raw `rate_limit_tier`
/// (Claude Code stamps it verbatim as `claudeAiOauth.rateLimitTier`), and the
/// account uuid the token authenticates as. Every field is independently `None`
/// — a body carrying some but not the others still yields what it has.
pub(crate) struct LoginProfile {
    pub(crate) subscription_type: Option<String>,
    pub(crate) rate_limit_tier: Option<String>,
    pub(crate) account_uuid: Option<AccountId>,
    /// The plan the same body carries (tier, and the email paired with its
    /// `account.uuid`) — the seed a login writes into `usage_cache.json` so the
    /// account's real tier shows at once, before the first poll.
    pub(crate) plan: PlanInfo,
}

/// The org's raw `rate_limit_tier` off a parsed `/profile` body, trimmed;
/// blank/whitespace-only reads as absent — shape drift, not a tier. The one
/// extraction both consumers share: the login stamp (via
/// [`login_profile_from_raw`]) and the poll backfill.
fn raw_rate_limit_tier(p: &RawProfile) -> Option<String> {
    p.organization
        .as_ref()
        .and_then(|o| o.rate_limit_tier.as_deref())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// Pull the login values out of an already-parsed `/profile` response. Split
/// from the HTTP leg so the mapping is testable against literal bodies.
/// A present-but-blank uuid is shape drift, never an identity (same contract as
/// [`fetch_account_uuid`]); a blank or whitespace-only `rate_limit_tier` reads
/// `None` the same way.
fn login_profile_from_raw(p: RawProfile) -> LoginProfile {
    let org = p.organization.as_ref();
    let tier = PlanTier::from_profile(
        org.and_then(|o| o.organization_type.as_deref()),
        p.account.as_ref().is_some_and(|a| a.has_claude_max),
        p.account.as_ref().is_some_and(|a| a.has_claude_pro),
        org.and_then(|o| o.rate_limit_tier.as_deref()),
    );
    let rate_limit_tier = raw_rate_limit_tier(&p);
    // Before `p.account` moves into `account_uuid` below.
    let plan = plan_from_profile(&p);
    LoginProfile {
        rate_limit_tier,
        subscription_type: match tier {
            PlanTier::Max(_) => Some("max".to_string()),
            PlanTier::Pro => Some("pro".to_string()),
            PlanTier::Team => Some("team".to_string()),
            PlanTier::Enterprise => Some("enterprise".to_string()),
            PlanTier::Free => Some("free".to_string()),
            PlanTier::Ultra | PlanTier::Unknown => None,
        },
        account_uuid: p
            .account
            .and_then(|a| a.uuid)
            .filter(|u| !u.trim().is_empty())
            .map(AccountId::from),
        // The one mapping the fetch path uses, so the login seed is the same
        // plan a `/profile` read would write.
        plan,
    }
}

/// Fetch `/profile` ONCE with a freshly minted OAuth access token and read every
/// value the login needs out of that single body. Used by the interactive login
/// (`oauth_login`) to (a) confirm the minted token actually works against the API
/// — a `401` here means the login produced a dud token — (b) stamp the new
/// profile's tier so it shows the real plan immediately instead of the
/// unknown-tier "Pro" fallback, (c) stamp the rate-limit tier Claude Code reads
/// at startup before any save (#78), (d) seed the identity anchor
/// ([`seed_login_anchor`]) without a second round trip, and (e) carry the body's
/// plan so the login's install seeds it into `usage_cache.json`
/// ([`seed_plan_cache`]) at once. Goes through the shared `/profile` fetch
/// ([`AuthClient::Profile`]). Returns the HTTP error text so the caller can
/// surface it.
pub(crate) fn probe_login_profile(access_token: &str) -> anyhow::Result<LoginProfile> {
    let text = get_json(
        profile_endpoint().as_ref(),
        access_token,
        None,
        &ProfileName::from("login"),
        AuthClient::Profile,
    )
    .map_err(profile_fetch_error)?;
    let p: RawProfile = serde_json::from_str(&text)
        .map_err(|_| anyhow::anyhow!("profile response was not JSON"))?;
    Ok(login_profile_from_raw(p))
}

/// A test's stand-in for another process's compare landing inside the install's
/// hold, right before the anchor write. Run once for the profile it names.
#[cfg(test)]
pub(crate) type CompareHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
static COMPARE_HOOK: std::sync::Mutex<Option<std::collections::HashMap<String, CompareHook>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_compare_hook(profile: &str, f: CompareHook) {
    COMPARE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(profile.to_string(), f);
}

#[cfg(test)]
fn run_compare_hook(profile: &str) {
    let hook = COMPARE_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|hooks| hooks.remove(profile));
    if let Some(f) = hook {
        f();
    }
}

/// Seed a profile's identity anchor from a completed login install — or clear it
/// when the install proves no account uuid. UNCONDITIONAL overwrite, unlike
/// [`reconcile_identity_anchor_held`]'s read-time reconcile (which writes only when
/// the stored login's account differs): this is the install's (re)seeder, so a
/// reauth that swaps a DIFFERENT account onto the name must replace the old
/// anchor rather than keep proving the old identity. Best-effort — a login is
/// never failed over its anchor — but a write that does not land is logged, never
/// silent.
///
/// A `None`/blank uuid (a failed probe, an off-disk snapshot, or shape drift) is
/// NOT proof of identity, so the old anchor is removed rather than left vouching
/// for a login it never proved.
pub(crate) fn seed_login_anchor(name: &ProfileName, account_uuid: Option<&AccountId>) {
    let Some(uuid) = account_uuid.map(|u| u.trim()).filter(|u| !u.is_empty()) else {
        remove_profile_cache(name, ACCOUNT_ID_CACHE_FILE);
        return;
    };
    // Write the new anchor first (an atomic replace): a reader between this
    // write and a failed write's remove sees either the old or the new anchor,
    // never a gap where the anchor is absent over a still-present login (which
    // a compare would read as a spurious change). Only a failed write removes
    // the anchor, leaving the profile unanchored, never on the account the
    // write was meant to replace.
    #[cfg(test)]
    run_compare_hook(name.as_str());
    if !crate::profile_cache::write_profile_cache_reported_for(
        Harness::Claude,
        name,
        ACCOUNT_ID_CACHE_FILE,
        &AccountId::from(uuid.to_string()),
    ) {
        remove_profile_cache(name, ACCOUNT_ID_CACHE_FILE);
        logline!("clauth: {name}: could not write the identity anchor");
    }
}

/// Seed a freshly installed OAuth login's plan into `usage_cache.json` — the
/// plan the login's `/profile` probe body carried — so every surface shows the
/// account's real tier at once, before the first poll. Called INSIDE the
/// install's state-flock hold, after `forget_disk` and before the identity
/// writes (credentials, `config.toml`, the anchor), so a reloading process that
/// re-seeds from disk after the writes finds the seed already there, and this
/// process's `forget_memory` re-seed picks it up once the hold drops. Writes the
/// profile path DIRECTLY (never `write_profile_cache_for`): the new-account seed runs
/// before the roster carries the name, so the off-roster gate would drop it. No
/// `/profile` stamp and no TTL memo — the plan's next `/profile` stays due right
/// after the login, and a failed one still keeps the seed.
///
/// A plan whose account pairing names a different account than the login being
/// installed is not this login's plan (a stale plan carried over from an earlier
/// login) and is refused. A plan with no pairing has nothing to mismatch and
/// seeds its tier.
pub(crate) fn seed_plan_cache(
    name: &ProfileName,
    plan: PlanInfo,
    account_uuid: Option<&AccountId>,
) {
    if let Some(email) = plan.email.as_ref()
        && !account_uuid.is_some_and(|u| u.trim() == email.account.trim())
    {
        return;
    }
    let info = UsageInfo {
        plan: Some(plan),
        ..UsageInfo::default()
    };
    let Some(path) =
        crate::profile_cache::profile_cache_path(name, crate::profile_cache::USAGE_CACHE_FILE)
    else {
        return;
    };
    let Ok(json) = serde_json::to_vec(&info) else {
        return;
    };
    if let Err(e) = crate::profile::atomic_write_600(&path, json) {
        logline!("clauth: {name}: could not save the login's plan: {e}");
    }
}

/// Replace the plan in `name`'s usage cache with the one a same-account re-login
/// just read, when the two disagree on tier or subscription status. Resubscribing
/// changes the plan without changing the account, so [`seed_plan_cache`] never
/// runs for it, and a cached `canceled` would keep the account out of every walk
/// until the next `/profile` read. A cache holding no plan has nothing to correct
/// and is left to that read. Answers whether the two disagreed — once they do,
/// every exit answers `true`, a cache path that will not resolve or a body that
/// will not serialize included — the caller's cue to expire the `/profile`
/// clock for processes holding the old plan in memory.
///
/// Only the plan moves, and the file keeps its mtime: the windows beside it are
/// as old as they were, and for a body carrying no `fetched_at` the mtime is
/// the age clock, so a plan-only rewrite must not advance it.
pub(crate) fn correct_cached_plan(
    name: &ProfileName,
    plan: PlanInfo,
    account_uuid: &AccountId,
) -> bool {
    if plan
        .email
        .as_ref()
        .is_some_and(|email| account_uuid.trim() != email.account.trim())
    {
        return false;
    }
    let Some(mut info) =
        load_profile_cache::<UsageInfo>(name, crate::profile_cache::USAGE_CACHE_FILE)
    else {
        return false;
    };
    let agrees = info.plan.as_ref().is_none_or(|cached| {
        cached.tier == plan.tier && cached.subscription_status == plan.subscription_status
    });
    if agrees {
        return false;
    }
    let Some(path) =
        crate::profile_cache::profile_cache_path(name, crate::profile_cache::USAGE_CACHE_FILE)
    else {
        return true;
    };
    let dated = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    info.plan = Some(plan);
    let Ok(json) = serde_json::to_vec(&info) else {
        return true;
    };
    if let Err(e) = crate::profile::atomic_write_600_dated(&path, &json, dated) {
        logline!("clauth: {name}: could not save the login's plan: {e}");
    }
    true
}

/// Whether `name`'s stored `/usage` body says its plan has no 5h limit. Reads
/// the cache file, not an in-memory store: the CLI's one-shot paths
/// (`clauth switch`'s window prime) have no scheduler behind them.
pub(crate) fn no_five_hour_limit_cached(name: &ProfileName) -> bool {
    crate::profile_cache::load_profile_cache::<UsageInfo>(
        name,
        crate::profile_cache::USAGE_CACHE_FILE,
    )
    .is_some_and(|info| info.no_five_hour_limit)
}

/// Remove a profile's durable `/profile` stamp — the cross-process half of
/// [`expire_profile_ttl`], used by a `clauth start` session's copy-back of its
/// login into the account. The copy-back makes NO network call: it marks the
/// account's `/profile` reading stale, and the next `/profile` read (the
/// daemon's or the TUI's) re-anchors the account from the body the fetch gets.
/// Takes no ranked lock, so it may run inside the state-flock hold (which the
/// build-time drain's caller needs); the ranked in-memory memo half of
/// [`expire_profile_ttl`] stays outside every hold, and the memo honours the
/// removed stamp on its next read ([`last_profile_attempt`]).
pub(crate) fn mark_profile_read_stale(store: &std::path::Path) {
    let Some(name) = store
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    else {
        return;
    };
    remove_profile_cache(&ProfileName::from(name), PROFILE_FETCHED_CACHE_FILE);
}

/// The account uuid `access_token` authenticates as, via `/api/oauth/profile`
/// — the identity anchor for adopting a live-session rotation
/// (`oauth::try_adopt_live_rotation`): two tokens belong to the same account
/// iff their uuids match. Best-effort `None` on any failure (network, 401,
/// shape drift) — callers must treat that as "identity unproven" and refuse.
pub(crate) fn fetch_account_uuid(access_token: &str) -> Option<AccountId> {
    probe_account_uuid(access_token).ok()
}

/// [`fetch_account_uuid`] whose failure names its cause, for a caller that
/// tells the user why an owner lookup failed.
pub(crate) fn probe_account_uuid(access_token: &str) -> anyhow::Result<AccountId> {
    let text = get_json(
        profile_endpoint().as_ref(),
        access_token,
        None,
        &ProfileName::from("identity"),
        AuthClient::Profile,
    )
    .map_err(profile_fetch_error)?;
    serde_json::from_str::<RawProfile>(&text)
        .ok()
        .and_then(|p| p.account?.uuid)
        // A present-but-blank uuid is shape drift, not an identity — two
        // blanks comparing equal must never prove two tokens are the same
        // account (the None contract above).
        .filter(|u| !u.trim().is_empty())
        .map(AccountId::from)
        .ok_or_else(|| anyhow::anyhow!("profile response was not readable"))
}

/// `/profile` refused the access token (HTTP 401): it expired or was revoked,
/// whatever its own `expiresAt` says. Typed, so a caller can ask instead of
/// retrying a lookup that cannot succeed.
#[derive(Debug)]
pub(crate) struct ProfileUnauthorized;

impl std::fmt::Display for ProfileUnauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("profile endpoint returned HTTP 401")
    }
}

impl std::error::Error for ProfileUnauthorized {}

/// A newly installed login's account lookup that named no account. `cause` is
/// the crate's own text for the failure ([`profile_fetch_error`]'s, never a
/// response body), so the log may carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountLookupFailed {
    cause: String,
}

impl AccountLookupFailed {
    /// A failed `/profile` call's own error.
    pub(crate) fn of(e: &anyhow::Error) -> Self {
        Self {
            cause: format!("{e:#}"),
        }
    }

    /// A failure with no typed form: a body naming no uuid, a lookup whose
    /// cause did not travel.
    pub(crate) fn untyped() -> Self {
        Self {
            cause: "the lookup failed".to_string(),
        }
    }

    /// An access token past its own `expiresAt`, refused unsent: `/profile`
    /// answers 401 for it for good, so no request went out. The note and
    /// toast still say so (the account cannot be looked up through that
    /// token); the log's cause names what happened.
    pub(crate) fn expired() -> Self {
        Self {
            cause: "its access token had expired".to_string(),
        }
    }

    /// The log line for the profile `name` the login was installed into.
    pub(crate) fn log(&self, name: &str) {
        logline!(
            "clauth: {name}: could not look up its account ({})",
            self.cause
        );
    }
}

/// The user-facing cause of a failed `/profile` request.
fn profile_fetch_error(e: FetchError) -> anyhow::Error {
    match e {
        FetchError::Status(401) => ProfileUnauthorized.into(),
        FetchError::Status(s) => anyhow::anyhow!("profile endpoint returned HTTP {s}"),
        FetchError::RateLimited { .. } => anyhow::anyhow!("profile endpoint rate-limited (429)"),
        FetchError::Network => anyhow::anyhow!("network error reaching the profile endpoint"),
        FetchError::Parse => anyhow::anyhow!("profile response was not readable"),
    }
}

#[cfg(test)]
thread_local! {
    /// Per-thread [`now_ms`] override; `None` reads the system clock.
    static TEST_NOW_MS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// Per-thread [`awake_now`] override in posed milliseconds; `None` reads
    /// the system monotonic clock.
    static TEST_AWAKE_MS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// Real instant and posed millisecond an [`awake_now`] override is anchored
    /// at, so posed durations compare as [`Instant`]s do.
    static TEST_AWAKE_ORIGIN: std::cell::Cell<Option<(Instant, u64)>> =
        const { std::cell::Cell::new(None) };
}

/// Pose this test thread's [`now_ms`]; `None` restores the system clock.
#[cfg(test)]
pub(crate) fn set_now_ms(now: Option<u64>) {
    TEST_NOW_MS.with(|clock| clock.set(now));
}

/// Pose this test thread's [`awake_now`] at `awake_ms`, in the same posed
/// milliseconds as [`set_now_ms`]; `None` restores the monotonic clock.
#[cfg(test)]
pub(crate) fn set_awake_ms(awake: Option<u64>) {
    TEST_AWAKE_MS.with(|clock| clock.set(awake));
    if awake.is_none() {
        TEST_AWAKE_ORIGIN.with(|origin| origin.set(None));
    }
}

pub(crate) fn now_ms() -> u64 {
    #[cfg(test)]
    {
        if let Some(now) = TEST_NOW_MS.with(std::cell::Cell::get) {
            return now;
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The monotonic clock the refusal bound measures: Linux (`CLOCK_MONOTONIC`)
/// and macOS (`CLOCK_UPTIME_RAW`) pause it while the machine sleeps, so time
/// asleep does not count as refusal time.
pub(crate) fn awake_now() -> Instant {
    #[cfg(test)]
    {
        if let Some(awake) = TEST_AWAKE_MS.with(std::cell::Cell::get) {
            let (origin, posed_at) = TEST_AWAKE_ORIGIN.with(|cell| {
                cell.get().unwrap_or_else(|| {
                    let base = (Instant::now(), awake);
                    cell.set(Some(base));
                    base
                })
            });
            return match awake.checked_sub(posed_at) {
                Some(ahead) => origin
                    .checked_add(Duration::from_millis(ahead))
                    .unwrap_or(origin),
                None => origin
                    .checked_sub(Duration::from_millis(posed_at - awake))
                    .unwrap_or(origin),
            };
        }
    }
    Instant::now()
}

/// True iff `info`'s 5h usage window is still open — its reset time is in the
/// future at `now_secs`. A windowless or unparseable snapshot is not live.
pub(crate) fn five_hour_live(info: &UsageInfo, now_secs: i64) -> bool {
    info.five_hour
        .as_ref()
        .and_then(|w| w.resets_at.as_deref())
        .and_then(iso_to_epoch_secs)
        .is_some_and(|resets_at| now_secs < resets_at)
}

/// [`five_hour_live`] for the account's LONG window (the aggregate 7d, else
/// the monthly inference quota): live iff it carries a parseable reset that is
/// still in the future.
pub(crate) fn long_window_live(info: &UsageInfo, now_secs: i64) -> bool {
    info.long_window()
        .and_then(|(_, w)| w.resets_at.as_deref())
        .and_then(iso_to_epoch_secs)
        .is_some_and(|resets_at| now_secs < resets_at)
}

/// Seconds until a live window pinned at the 100% cap resets, or `None` when it
/// is below the cap, lapsed, or absent — the per-window primitive shared by
/// [`windows_maxed`] and [`spent_resume_in_secs`] so the two never drift. `live`
/// is the caller's already-computed liveness (guarantees a future, parseable
/// `resets_at`), so the re-parse here is total.
fn maxed_window_reset_in(live: bool, window: Option<&UsageWindow>, now_secs: i64) -> Option<i64> {
    let window = window?;
    if !live || window.utilization < 100.0 {
        return None;
    }
    let resets_at = window.resets_at.as_deref().and_then(iso_to_epoch_secs)?;
    Some(resets_at - now_secs)
}

/// True iff a request would currently be REFUSED: a live 5h or long window
/// (the 7d, else the monthly inference quota) pinned at the API's 100% cap.
/// Such a window can't change until it resets, so
/// the opt-out `refresh_spent_accounts` fetch gate may skip the account until
/// then. Deliberately keyed on the 100% hard cap, NOT the sub-100 fallback
/// switch threshold: a below-cap window still moves and must keep being polled,
/// and this predicate must never influence switch/fallback decisions.
pub(crate) fn windows_maxed(info: &UsageInfo, now_secs: i64) -> bool {
    maxed_window_reset_in(
        five_hour_live(info, now_secs),
        info.five_hour.as_ref(),
        now_secs,
    )
    .is_some()
        || maxed_window_reset_in(
            long_window_live(info, now_secs),
            info.long_window().map(|(_, w)| w),
            now_secs,
        )
        .is_some()
}

/// Seconds until a spent account (`windows_maxed`) resumes polling: the LATEST
/// reset among its live-maxed 5h/long windows. It stays blocked until every
/// maxed window lapses, so a maxed long window dominates a maxed 5h one — the
/// caption reads "resets in <weekly>", not the sooner-but-still-blocked 5h.
/// `None` when the account is not currently maxed.
pub(crate) fn spent_resume_in_secs(info: &UsageInfo, now_secs: i64) -> Option<i64> {
    let five = maxed_window_reset_in(
        five_hour_live(info, now_secs),
        info.five_hour.as_ref(),
        now_secs,
    );
    let seven = maxed_window_reset_in(
        long_window_live(info, now_secs),
        info.long_window().map(|(_, w)| w),
        now_secs,
    );
    match (five, seven) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Parse ISO-8601 timestamp (e.g. `2026-05-17T14:20:00.121699+00:00`) into Unix epoch seconds.
pub(crate) fn iso_to_epoch_secs(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let year: i64 = std::str::from_utf8(&bytes[0..4]).ok()?.parse().ok()?;
    let month: i64 = std::str::from_utf8(&bytes[5..7]).ok()?.parse().ok()?;
    let day: i64 = std::str::from_utf8(&bytes[8..10]).ok()?.parse().ok()?;
    let hour: i64 = std::str::from_utf8(&bytes[11..13]).ok()?.parse().ok()?;
    let minute: i64 = std::str::from_utf8(&bytes[14..16]).ok()?.parse().ok()?;
    let second: i64 = std::str::from_utf8(&bytes[17..19]).ok()?.parse().ok()?;

    let tail = &s[19..];
    let after_frac = if let Some(rest) = tail.strip_prefix('.') {
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        &rest[end..]
    } else {
        tail
    };
    let tz_offset_secs: i64 = if after_frac.is_empty() || after_frac.starts_with('Z') {
        0
    } else {
        let sign = match after_frac.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        // Accept `±HH`, `±HHMM`, `±HH:MM`.
        let digits: String = after_frac[1..].chars().filter(|&c| c != ':').collect();
        if after_frac[1..]
            .chars()
            .any(|c| c != ':' && !c.is_ascii_digit())
        {
            return None;
        }
        let (tz_h, tz_m): (i64, i64) = match digits.len() {
            2 => (digits.parse().ok()?, 0),
            4 => (digits[0..2].parse().ok()?, digits[2..4].parse().ok()?),
            _ => return None,
        };
        sign * (tz_h * 3600 + tz_m * 60)
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + minute * 60 + second - tz_offset_secs)
}

/// Howard Hinnant's days-from-civil: days since 1970-01-01 for a proleptic
/// Gregorian `(year, month, day)`. Shared by the ISO-8601 and HTTP-date parsers.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Format Unix epoch seconds as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS+00:00`) —
/// the shape [`iso_to_epoch_secs`] parses. Negative inputs clamp to epoch 0.
pub(crate) fn epoch_secs_to_iso(secs: i64) -> String {
    let secs = secs.max(0);
    let s = secs % 60;
    let mi = (secs / 60) % 60;
    let h = (secs / 3600) % 24;
    let days = secs / 86400;
    // Civil-from-days — the inverse of days-from-civil in `iso_to_epoch_secs`.
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00")
}

/// Epoch-ms → ISO-8601 UTC. One helper so the provider and daemon conversions
/// cannot drift apart. `i128` holds every `i64` and `u64`, so the division runs
/// before narrowing and a `u64` past `i64::MAX` never wraps negative.
pub(crate) fn ms_to_iso(ms: impl Into<i128>) -> String {
    epoch_secs_to_iso((ms.into() / 1000) as i64)
}

pub(crate) fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Format seconds as `Nd Nh`, `Nh Nm`, `Nm`, `Nm Ns`, or `Ns`; returns `"now"`
/// for ≤0. Spans under 5 min carry seconds so an imminent countdown (a switch,
/// a kick lift, a reset) reads precisely instead of rounding up to a coarse
/// `1m`; whole minutes there still drop the trailing ` 0s`.
pub(crate) fn humanize_duration(secs: i64) -> String {
    if secs <= 0 {
        return "now".to_string();
    }
    let mins = secs / 60;
    let hours = mins / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{}d {}h", days, hours % 24)
    } else if hours > 0 {
        format!("{}h {}m", hours, mins % 60)
    } else if secs < 300 {
        match (mins, secs % 60) {
            (0, s) => format!("{s}s"),
            (m, 0) => format!("{m}m"),
            (m, s) => format!("{m}m {s}s"),
        }
    } else {
        format!("{mins}m")
    }
}

#[cfg(test)]
#[path = "../../tests/inline/fetch.rs"]
mod tests;
