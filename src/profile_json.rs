//! Profile → JSON view helpers shared by the `mcp` server, the `daemon`
//! status writer, and `clauth status --json`. Every reader sources usage from
//! the on-disk cache the scheduler writes — `usage_cache.json` for an OAuth
//! account and `third_party_cache.json` for an api-key one, picked by
//! [`usage_cache_file`] — so these functions are process-independent: they
//! return the last-persisted numbers whether or not a scheduler is live. One
//! home for the shape keeps the three surfaces from drifting.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::profile::{Profile, ProfileName};
use crate::profile_cache::{
    THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, load_profile_cache, profile_cache_mtime_ms,
};
use crate::providers::{Provider, ThirdPartyStats};
use crate::usage::{PlanInfo, PlanTier, UsageInfo, UsageWindow, now_ms};

/// The last-persisted `/profile` plan for a name, off the same on-disk cache
/// every reader here sources from.
fn cached_plan(name: &ProfileName) -> Option<PlanInfo> {
    load_profile_cache::<UsageInfo>(name, USAGE_CACHE_FILE).and_then(|u| u.plan)
}

/// The on-disk plan a leg still maintains for `p`, or `None` when no leg does.
/// A profile with an endpoint of its own that no `usage_cache.json` leg admits
/// (an OAuth account retyped to an api key or to an `[env]` inference token of
/// its own) reads `None`: a retype clears no caches, so the plan its OAuth life
/// last wrote is still on disk, and nothing rewrites it. A hybrid, whose pair
/// the OAuth leg still polls, and a logged-out OAuth account, whose figures live
/// in that file, read their cached plan.
fn maintained_plan(p: &Profile) -> Option<PlanInfo> {
    if !p.is_oauth() && !crate::usage::oauth_cache_leg_admits(p) {
        return None;
    }
    cached_plan(&p.name)
}

/// Cancellation for a surface holding a `load_config` profile but no store or
/// snapshot: reads the on-disk plan, the one the OAuth store is seeded from.
pub(crate) fn is_canceled_cached(p: &Profile) -> bool {
    maintained_plan(p).is_some_and(|plan| plan.is_canceled())
}

/// An organization's refusal, read off the same on-disk plan as
/// [`is_canceled_cached`], so a surface names which of the two it is.
pub(crate) fn is_org_refused_cached(p: &Profile) -> bool {
    maintained_plan(p).is_some_and(|plan| plan.is_org_refused())
}

/// [`crate::fallback::refuses_service_from_info`] off the on-disk plan: the
/// account cannot serve, canceled or refused by its organization.
pub(crate) fn refuses_service_cached(p: &Profile) -> bool {
    maintained_plan(p).is_some_and(|plan| plan.is_canceled() || plan.is_org_refused())
}

/// Display provider for a profile, one of three cases: a recognised
/// provider's name, `"anthropic"` for a profile with no endpoint of its own,
/// `"generic"` for every other endpoint (owner ruling 2026-08-31). The OAuth
/// test is [`Profile::is_oauth`] — the managed `base_url` field alone, so the
/// label can never contradict the `base_url` it publishes beside, which was
/// the defect shape (`"anthropic"` next to a litellm URL). An operator-authored
/// `ANTHROPIC_BASE_URL` reroutes requests without retyping the account, the
/// same managed-field-only rule [`crate::profile::stored_provider`] applies.
pub(crate) fn provider_label(profile: &Profile) -> String {
    match profile.provider {
        Some(p) => p.display_name().to_string(),
        None if profile.is_oauth() => "anthropic".to_string(),
        None => "generic".to_string(),
    }
}

/// Human account-tier label for an OAuth profile, preferring the fetched plan
/// (the server's own plan name when it sends one, else the local tier map) over
/// the bare OAuth `subscription_type` token (`max`). Read straight off the
/// on-disk `/profile` cache through [`maintained_plan`], so it holds even before
/// this session's first live fetch and a plan no leg feeds any more publishes
/// nothing. `None` for third-party/api-key profiles and when neither a
/// maintained plan nor a token hint is on disk.
///
/// Cancellation is a STATUS, not a tier: the org drops to `claude_free` when a
/// subscription is canceled, so a `Free` reading already carries it, and the
/// marker belongs on the status line the way every other surface renders it.
pub(crate) fn tier_label(profile: &Profile) -> Option<String> {
    if profile.usage_cache_is_third_party() {
        return None;
    }
    let fetched = maintained_plan(profile).filter(PlanInfo::is_classified);
    match fetched {
        Some(plan) => plan.short_label(),
        None => {
            let sub = profile
                .credentials
                .as_ref()?
                .claude_ai_oauth
                .as_ref()?
                .subscription_type
                .as_deref()?;
            PlanTier::from_subscription_type(Some(sub)).short_label()
        }
    }
}

/// The usage cache a profile's OWN fetch leg writes. The third-party leg never
/// touches `usage_cache.json`, so keying an api-key profile on it renders a
/// healthy hourly-refreshed account as never-fetched.
///
/// One selector rather than one per reader: that defect was found and fixed in
/// the daemon's status feed, then re-appeared verbatim in the MCP digest, which
/// is what a second copy of the rule buys. It asks
/// [`Profile::usage_cache_is_third_party`] — the question about where figures
/// live — never `is_third_party`, which answers whether the provider is one
/// clauth has a typed integration for and leaves every generic api-key endpoint
/// reading its empty OAuth cache.
pub(crate) fn usage_cache_file(p: &Profile) -> &'static str {
    cache_file_of(p.usage_cache_is_third_party())
}

/// [`usage_cache_file`] for a caller holding only a name, resolved through the
/// side-effect-free `stored_usage_cache_is_third_party` rather than a full
/// profile load: one caller samples this under a leaf lock at 5 Hz, where
/// recovering a legacy `.pending` rotation sidecar would take the state flock and invert the lock
/// order.
pub(crate) fn usage_cache_file_for(name: &ProfileName) -> &'static str {
    cache_file_of(crate::profile::stored_usage_cache_is_third_party(name))
}

fn cache_file_of(third_party: bool) -> &'static str {
    if third_party {
        THIRD_PARTY_CACHE_FILE
    } else {
        USAGE_CACHE_FILE
    }
}

/// The longest gap between two cache writes a LIVE scheduler can legally leave.
/// The widen-only backoff is either the #74 degraded floor — a non-hint
/// deferral clamps the total gap to `max(interval, 5min)`, so zero extra at
/// the ceiling interval — or a server `retry-after` capped at
/// [`crate::usage::MAX_RETRY_AFTER_MS`] (900_000). The wider of the two over
/// every interval is the ceiling interval itself: 3_600_000 ms. (Plus the
/// per-fetch `deadline_spread`, up to `interval/4`; the 2× margin below
/// absorbs it.)
const MAX_LIVE_REFRESH_GAP_MS: u64 =
    if crate::profile::MAX_REFRESH_INTERVAL_MS > crate::usage::MAX_RETRY_AFTER_MS {
        crate::profile::MAX_REFRESH_INTERVAL_MS
    } else {
        crate::usage::MAX_RETRY_AFTER_MS
    };

/// A cached figure older than this is not a reading anyone is maintaining — the
/// case a daemonless surface (the MCP server runs no scheduler by design) hits
/// by default. Twice [`MAX_LIVE_REFRESH_GAP_MS`], because that gap is measured
/// between SLOTS while this is measured between WRITES: one fetch's own latency
/// and one tick of partition granularity both land on top of it, and at the
/// ceiling interval either alone would make a healthy account read stale.
const STALE_AFTER_MS: u64 = 2 * MAX_LIVE_REFRESH_GAP_MS;

/// Cache age past which a reading is stale, derived from the cadence a reader
/// polls at: `2 × max(interval_ms, 5min) + interval_ms`. The home for the
/// `status.json` age arm and any reader that polls at a known interval. The
/// 5-minute floor is the ceiling the degraded-fetch cadence work (#74) clamps
/// every backoff ladder to. `interval_ms` is the LIVE refresh interval the
/// caller polls at, so a deliberately slow cadence widens the grace rather than
/// redding it. [`ProfileWindows::stale`] instead reads the fixed
/// [`STALE_AFTER_MS`]: the MCP server runs no scheduler, holds no interval to
/// derive from, and the widest-interval derivation is the honest ceiling for
/// it.
pub(crate) fn stale_after_ms(interval_ms: u64) -> u64 {
    let floored = interval_ms.max(crate::usage::DEGRADED_GAP_CEILING_MS);
    2 * floored + interval_ms
}

/// What clauth can say about one account's headroom, discriminated so a reader
/// can tell a window that does not EXIST from a window with no cached figure.
///
/// Each arm carries the age of the cache its own figures came from, because the
/// file that answers is the file that dates the answer: reading figures out of
/// one cache and their freshness out of the other is the defect this type makes
/// unspellable. A stale figure is DATED, never dropped — a known-old number a
/// reader can discount beats no number, which reads as clauth having lost track
/// of the account.
pub(crate) enum ProfileWindows {
    /// An OAuth account's own `/usage` read. `None` when nothing has been
    /// fetched yet, which is a missing FIGURE rather than a missing window.
    /// Boxed: a `UsageInfo` is ~464 bytes against the third-party arm's 120, and
    /// this type is returned by value on every reply.
    Oauth {
        usage: Option<Box<UsageInfo>>,
        /// The stalest figure's age, the one a surface shows.
        age: OauthAge,
        /// The 5h and 7d figures' age ([`oauth_chain_age`]), what
        /// [`ProfileWindows::stale`] and [`ProfileWindows::fresh`] decide on.
        chain_age: OauthAge,
    },
    /// A third-party account. The 5h/7d pool is not this account's pool at all,
    /// so that window is structurally none; its provider's own cached stats are
    /// what it publishes instead, `None` until that leg first writes them.
    ThirdParty {
        stats: Option<ThirdPartyStats>,
        age_secs: Option<u64>,
        /// Seconds since a proxy copy's chain windows were read
        /// ([`crate::profile_cache::ThirdPartyCopy::chain_read_at`]), what
        /// [`ProfileWindows::fresh`] decides on; `None` without one, and then
        /// `age_secs` decides; `Some(None)` for a chain date ahead of the
        /// clock, undated as [`cache_age_secs`] reads a future stamp. Never
        /// shown: the age a surface shows is `age_secs`, the stalest figure's.
        chain_age_secs: Option<Option<u64>>,
        /// The recognised provider, so the prose can decide the 5h/7d denial
        /// from what the PROVIDER publishes rather than from what one response
        /// carried. `None` for a generic endpoint.
        provider: Option<Provider>,
        /// The funded wallet's burn rate off the profile's balance series —
        /// the one figure every headroom surface renders beside the balance
        /// (the roster row and the delegate reply read it through
        /// [`crate::mcp::windows_payload`]). `None` when no wallet is funded
        /// or the series cannot yet support a slope.
        wallet_rate: Option<crate::usage::WalletRate>,
    },
}

/// How old an OAuth account's cached figures are, and whether anything dates
/// them. The one age contract every OAuth surface reads: `status.json`, the TUI
/// stale cue and the MCP payloads all derive from this, so no two of them can
/// answer differently about the same file.
///
/// The stamps ride in the BODY ([`UsageInfo::fetched_at`], written only by a
/// live fetch outcome, and the 5h and 7d read times a status line reading
/// writes), never on the file. A plan-only cache rewrite touches the mtime
/// without producing a new reading, and dating off mtime let exactly that
/// rewrite re-age a figure nothing had re-fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OauthAge {
    /// No cache at all: nothing to date, and no figures to distrust.
    Absent,
    /// A cache with no usable stamp: missing (a plan-only cold fill, or a body
    /// written before the field existed) or dated in the FUTURE, which proves
    /// the clock moved rather than that the read is fresh. Its figures stay
    /// VISIBLE and read stale, because a figure of unknown age is the one a
    /// reader must discount hardest.
    Undated,
    /// Milliseconds since the read that produced these figures. Carried in
    /// the unit `is_stale` compares in, so the verdict flips on the exact
    /// threshold instant rather than up to a second late (the pre-R10 shape
    /// divided to seconds here and multiplied back there).
    Dated(u64),
}

impl OauthAge {
    /// The age a reader can publish. `None` for both arms that carry no trusted
    /// number, which is why staleness is a separate question.
    pub(crate) fn secs(self) -> Option<u64> {
        match self {
            Self::Dated(ms) => Some(ms / 1000),
            Self::Absent | Self::Undated => None,
        }
    }

    /// Whether the figures behind this age should be discounted. `Undated` is
    /// stale on its own: there is a cache, and nothing says when it was read.
    ///
    /// `has_figures` is [`publishes_a_live_window`]: a verdict qualifies a
    /// FIGURE, and a body publishing none is never stale, whatever its age
    /// (owner ruling 2026-09-09). A `(stale)` marker beside a dash tells a
    /// reader that a number they cannot see is old.
    pub(crate) fn is_stale(self, threshold_ms: u64, has_figures: bool) -> bool {
        if !has_figures {
            return false;
        }
        match self {
            Self::Absent => false,
            Self::Undated => true,
            Self::Dated(ms) => ms > threshold_ms,
        }
    }
}

/// Classify an OAuth account's cached body against `now_ms` by its stalest
/// figure ([`UsageInfo::oldest_read_at`]). `usage` is what the production
/// reader returned, so an absent file and an unreadable one both arrive here
/// as `None`.
pub(crate) fn oauth_age(usage: Option<&UsageInfo>, now_ms: u64) -> OauthAge {
    age_of(usage, now_ms, UsageInfo::oldest_read_at)
}

/// [`oauth_age`] by the 5h and 7d figures alone ([`UsageInfo::chain_read_at`]):
/// the age the staleness verdict, the switch walks and a surface showing only
/// those two figures read, so a status line reading keeping them current keeps
/// the account current whatever the last fetch's age.
pub(crate) fn oauth_chain_age(usage: Option<&UsageInfo>, now_ms: u64) -> OauthAge {
    age_of(usage, now_ms, UsageInfo::chain_read_at)
}

fn age_of(
    usage: Option<&UsageInfo>,
    now_ms: u64,
    read_at: fn(&UsageInfo) -> Option<u64>,
) -> OauthAge {
    let Some(usage) = usage else {
        return OauthAge::Absent;
    };
    match read_at(usage) {
        Some(at) => now_ms
            .checked_sub(at)
            .map_or(OauthAge::Undated, OauthAge::Dated),
        None => OauthAge::Undated,
    }
}

impl ProfileWindows {
    /// How long ago the stalest of these figures was read. `None` when nothing
    /// dates them, which is a separate question from [`Self::stale`].
    pub(crate) fn age_secs(&self) -> Option<u64> {
        match self {
            Self::Oauth { age, .. } => age.secs(),
            Self::ThirdParty { age_secs, .. } => *age_secs,
        }
    }

    /// Whether these figures are past [`STALE_AFTER_MS`], or carry no age to
    /// judge against it. An OAuth reading is judged by its 5h and 7d figures'
    /// read, so status line readings keep it current past its fetch's age.
    pub(crate) fn stale(&self) -> bool {
        match self {
            Self::Oauth {
                chain_age, usage, ..
            } => chain_age.is_stale(
                STALE_AFTER_MS,
                usage.as_ref().is_some_and(|u| publishes_a_live_window(u)),
            ),
            Self::ThirdParty { age_secs, .. } => {
                age_secs.is_some_and(|age| age.saturating_mul(1000) > STALE_AFTER_MS)
            }
        }
    }

    /// [`Self::stale`] as a routing decision reads it: a proxy copy is judged
    /// by its chain windows' date, as [`Self::fresh`] judges it (an undated
    /// one is stale, as [`OauthAge::Undated`] is), and every other reading as
    /// `stale` does.
    pub(crate) fn routing_stale(&self) -> bool {
        match self {
            Self::ThirdParty {
                chain_age_secs: Some(chain),
                ..
            } => chain.is_none_or(|age| age.saturating_mul(1000) > STALE_AFTER_MS),
            Self::Oauth { .. } | Self::ThirdParty { .. } => self.stale(),
        }
    }

    /// Whether these figures carry a DATED reading no older than
    /// [`STALE_AFTER_MS`] — pass one of the start walk's freshness PREFERENCE.
    /// Stricter than [`Self::stale`] on purpose: an absent or undated reading
    /// says nothing trustworthy, so it is not fresh even though `stale` may be
    /// false for it. A proxy copy is judged by its chain windows' date, and an
    /// OAuth reading by its 5h and 7d figures' read: the figures the walk acts
    /// on, never a stale display figure beside them.
    pub(crate) fn fresh(&self) -> bool {
        match self {
            Self::Oauth { chain_age, .. } => match chain_age {
                OauthAge::Dated(ms) => *ms <= STALE_AFTER_MS,
                OauthAge::Absent | OauthAge::Undated => false,
            },
            Self::ThirdParty {
                age_secs,
                chain_age_secs,
                ..
            } => chain_age_secs
                .unwrap_or(*age_secs)
                .is_some_and(|age| age.saturating_mul(1000) <= STALE_AFTER_MS),
        }
    }
}

/// Read one account's headroom out of whichever cache its own fetch leg writes,
/// discriminated by [`ProfileWindows`].
pub(crate) fn profile_windows(p: &Profile) -> ProfileWindows {
    windows_of(
        &p.name,
        p.usage_cache_is_third_party(),
        p.provider,
        now_ms(),
    )
}

/// [`profile_windows`] for a caller holding only a name, classified the same
/// side-effect-free way [`usage_cache_file_for`] classifies its own.
pub(crate) fn profile_windows_for(name: &ProfileName) -> ProfileWindows {
    windows_of(
        name,
        crate::profile::stored_usage_cache_is_third_party(name),
        crate::profile::stored_provider(name),
        now_ms(),
    )
}

/// [`profile_windows_for`] with the clock that dates an OAuth body spelled by
/// the caller, so a test asserting an age render takes the instant the payload
/// was dated at instead of racing the wall clock.
#[cfg(test)]
pub(crate) fn profile_windows_for_at(name: &ProfileName, now: u64) -> ProfileWindows {
    windows_of(
        name,
        crate::profile::stored_usage_cache_is_third_party(name),
        crate::profile::stored_provider(name),
        now,
    )
}

fn windows_of(
    name: &ProfileName,
    third_party: bool,
    provider: Option<Provider>,
    now: u64,
) -> ProfileWindows {
    let file = cache_file_of(third_party);
    if third_party {
        // The file's mtime is the age shown: its read time, or for a proxy
        // copy its stalest figure's. A proxy copy's chain windows carry their
        // own date inside it, which the freshness decisions read.
        let (stats, chain_read_at) = crate::profile_cache::load_third_party_copy(name)
            .map_or((None, None), |copy| (Some(copy.stats), copy.chain_read_at));
        let wallet_rate = stats.as_ref().and_then(|s| {
            crate::usage::funded_wallet_rate(&crate::profile::load_wallet_history(name), &s.rows)
        });
        return ProfileWindows::ThirdParty {
            stats,
            age_secs: cache_age_secs(name, file),
            chain_age_secs: chain_read_at.map(|at| now_ms().checked_sub(at).map(|ms| ms / 1000)),
            provider,
            wallet_rate,
        };
    }
    let usage = load_profile_cache::<UsageInfo>(name, file);
    ProfileWindows::Oauth {
        age: oauth_age(usage.as_ref(), now),
        chain_age: oauth_chain_age(usage.as_ref(), now),
        usage: usage.map(Box::new),
    }
}

/// Seconds since `file` was last written for `name`; `None` when it is absent,
/// and `None` again when its stamp is in the FUTURE. A saturating subtraction
/// would render that as `cached just now` with `stale` false — maximum
/// confidence for the one stamp that proves the clock is wrong — where an
/// undated figure says exactly what clauth knows: it cannot date this one.
pub(crate) fn cache_age_secs(name: &ProfileName, file: &str) -> Option<u64> {
    let mtime = profile_cache_mtime_ms(name, file)?;
    now_ms().checked_sub(mtime).map(|age| age / 1000)
}

/// One published window row — the `{label, utilization_pct, resets_at,
/// read_at}` spelling of a 5h, 7d, or per-model weekly window. Both writers
/// ([`usage_windows`] → the daemon's `status.json` feed and the MCP payloads)
/// and the reader (`clauth list`'s 5h/7d columns) derive from this one struct,
/// so a reader's key spelling cannot drift from what a writer emits.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct Window {
    pub(crate) label: String,
    pub(crate) utilization_pct: f64,
    #[schema(required = true)]
    pub(crate) resets_at: Option<String>,
    /// When this figure was read ([`UsageInfo::window_read_at`]); `None` when
    /// nothing dates it apart from the whole reading (a provider's window), or
    /// its stamp is undated or ahead of the clock. `default` so a reader stays
    /// additive-tolerant of an older writer.
    #[serde(default)]
    #[schema(required = true)]
    pub(crate) read_at: Option<String>,
}

/// Whether one window row is still a CURRENT reading: a parseable `resets_at`
/// in the future, or no parseable stamp at all. This is the row-level half of
/// the [`usage_windows`] drop (#74), shared with the MCP `5h/7d_used_pct`
/// fields and the roster's own rank, so one lapsed window cannot read as a
/// spent account through one surface while the row it came from drops through
/// another. Deliberately looser than [`crate::usage::five_hour_live`], which
/// requires a future stamp: that predicate decides whether a window EXISTS for
/// fetch-skip logic, while this one keeps the unstamped row the published
/// array already carries.
pub(crate) fn window_row_is_live(w: &UsageWindow) -> bool {
    w.resets_at
        .as_deref()
        .and_then(crate::usage::iso_to_epoch_secs)
        .is_none_or(|resets_at| crate::usage::now_epoch_secs() < resets_at)
}

/// Whether a body still publishes a window a reader can act on. Every surface
/// filters its rows through [`window_row_is_live`], so a body whose windows have
/// all lapsed renders dashes exactly like one that carries none.
///
/// This is the figure a staleness verdict qualifies (owner ruling 2026-09-09):
/// with no visible number there is nothing to discount, and a `(stale)` marker
/// beside a dash tells a reader that a figure they cannot see is old.
pub(crate) fn publishes_a_live_window(usage: &UsageInfo) -> bool {
    usage.windows().iter().any(|(_, w)| window_row_is_live(w))
}

/// [`window_row_is_live`] for a third-party provider's cached bar: the same
/// one-derivation liveness, shared with the roster's rank and headline so a
/// lapsed bar cannot rank or render its last utilization while the OAuth
/// window it mirrors drops (#74). The bar's own `resets_at` stamps it only
/// when the provider's response carried one (z.ai, generic, Alibaba); an
/// unstamped bar stays, the same missing-data call the OAuth row makes.
pub(crate) fn usage_bar_is_live(b: &crate::providers::UsageBar) -> bool {
    b.resets_at
        .as_deref()
        .and_then(crate::usage::iso_to_epoch_secs)
        .is_none_or(|resets_at| crate::usage::now_epoch_secs() < resets_at)
}

/// The figure bar a reader acts on for `label`: the FIRST bar under the label
/// that is live, and for the `30d` monthly quota also provider-marked — the
/// same "first live bar under the label" base `c6be6ecb` applied to `5h`/`7d`,
/// with the mark as the extra admission for `30d`. Liveness applies AT THE BAR,
/// never after the presence choice, so a duplicate label — the generic scanner
/// emits one bar per element under a window-literal key — resolves to its live
/// bar, never the first (possibly lapsed) one. Which label the long column
/// means stays with [`crate::usage::UsageInfo::long_window`]; this is only the
/// figure lookup, shared by the list and the MCP roster rank so one label never
/// picks two different bars.
pub(crate) fn live_bar<'a>(
    stats: &'a crate::providers::ThirdPartyStats,
    label: &str,
) -> Option<&'a crate::providers::UsageBar> {
    stats.bars.iter().find(|b| {
        b.label == label
            && (label != crate::usage::LABEL_30D || b.inference_quota)
            && usage_bar_is_live(b)
    })
}

/// The [`Window`] rows of a usage read — 5h, 7d, the provider-marked monthly
/// inference quota (`30d`) when present, then one entry per weekly model
/// window (`7d <model>`). Serves both cache shapes: an OAuth read
/// directly, and a third-party read through the derivation
/// [`published_profile_windows_with_label`] maps it with. A window whose `resets_at` has passed
/// drops here (#74): past its reset the figure is the previous window's last
/// utilization, not a current reading, and a lapsed 5h at `100%` read as a
/// permanently spent account. A window with no parseable `resets_at` stays —
/// absence of a stamp is missing data, not a lapsed window, and the row
/// without it is the honest shape every pre-reset row already publishes.
pub(crate) fn usage_windows(usage: &UsageInfo) -> Vec<Window> {
    usage
        .windows()
        .into_iter()
        .filter(|(_, w)| window_row_is_live(w))
        .map(|(label, w)| Window {
            label: label.to_string(),
            utilization_pct: w.utilization,
            resets_at: w.resets_at.clone(),
            read_at: usage
                .window_read_at(label)
                .filter(|at| *at <= now_ms())
                .map(crate::usage::ms_to_iso),
        })
        .collect()
}

/// The headroom a THIRD-PARTY account's own cache holds, as the two figure
/// strings `clauth list`'s 5h/7d columns render: the provider's own usage bars
/// under those exact labels first (a LIVE bar's figures; a lapsed one is the
/// previous window's last reading and drops, the same call [`usage_windows`]
/// makes). The long column is the account's LONG window — its 7d bar when it
/// has one, else its provider-marked monthly inference quota, whose cell is
/// prefixed `30d ` because the header stays `7D USED`. Failing both, it falls
/// back to the first FUNDED wallet's balance — the same long-window-then-wallet
/// fall-through the MCP roster's rank uses (its 5h-first rung is this table's
/// own 5H column), so a long window the roster ranks the account on renders
/// here and vice versa. A live bar under a NON-canonical label (the
/// generic scanner's provider-authored labels) is no match: it neither fills a
/// column nor suppresses the wallet fallback. The OAuth figure gate stays
/// OAuth-only (owner ruling 2026-09-09): a `Window` newtype would let a wallet
/// masquerade as a window, so the plain pair keeps the two figure families from
/// meeting.
///
/// `(None, None)` when the account has neither — the columns stay dashes, the
/// missing-data call every other surface makes.
pub(crate) fn third_party_columns(p: &Profile) -> (Option<String>, Option<String>) {
    let Some(stats) = load_profile_cache::<ThirdPartyStats>(&p.name, THIRD_PARTY_CACHE_FILE) else {
        return (None, None);
    };
    let figure = |b: &crate::providers::UsageBar| match (b.used, b.total) {
        // The account's own reported amounts outrank the derived percentage the
        // same bar carries.
        (Some(used), Some(total)) => format!(
            "{} / {}",
            crate::format::format_amount(used),
            crate::format::format_amount(total)
        ),
        _ => crate::format::format_pct(b.pct),
    };
    let five = live_bar(&stats, crate::usage::LABEL_5H).map(figure);
    // The long column: the account's LONG window, read through the same
    // accessor the chain, overview and MCP roster rank use, so none picks by a
    // different rule — the 7d bar when present, else the marked monthly bar
    // (whose cell is prefixed `30d ` because the header cannot say it).
    // Presence names the label; the figure then comes from the first LIVE bar
    // under that label (the shared `live_bar`), so a lapsed 7d bar means the 7d
    // presence wins and the column dashes — the same wall-clock call the chain
    // makes — while a duplicate label resolves to its live bar, never the
    // first lapsed one. The mark, never the label alone, is what admits the
    // monthly bar.
    let long = stats
        .windows_info()
        .as_ref()
        .and_then(|u| u.long_window())
        .map(|(label, _)| label)
        .and_then(|label| live_bar(&stats, label))
        .map(|b| {
            if b.label == crate::usage::LABEL_30D {
                format!("{} {}", crate::usage::LABEL_30D, figure(b))
            } else {
                figure(b)
            }
        });
    if five.is_none() && long.is_none() {
        // No label-matched live bar: the wallet row is the headroom a scalar
        // provider (or a non-canonically-labeled one) publishes.
        let wallet = crate::providers::funded_wallets(&stats.rows)
            .into_iter()
            .next()
            .map(|w| w.value);
        (wallet, None)
    } else {
        (five, long)
    }
}

/// [`published_profile_windows_with_label`] by name: the same rows and label,
/// empty when there is no cache, classified off the stored config instead of
/// a loaded profile. The rows are the flat [`Window`] spelling, not
/// [`ProfileWindows`]'s discriminated one the MCP surface renders.
///
/// Each account is read from ITS OWN cache, on the shared cache selector's
/// name-only form ([`crate::profile::stored_usage_cache_is_third_party`]) — an
/// api-key account's windows come from `third_party_cache.json` via
/// [`ThirdPartyStats::to_usage_info`], never from `usage_cache.json`. Reading
/// the OAuth file for one published a stale 100% Anthropic window beside
/// `"third_party":{"available":true}`, a leftover from an earlier OAuth life
/// describing a window that account no longer has; keeping the two files apart
/// is what makes publishing the third-party figures safe rather than a second
/// way to render that same leftover.
#[cfg(test)]
pub(crate) fn published_windows_with_label(
    name: &ProfileName,
) -> (Vec<Window>, Option<&'static str>) {
    published_windows_of(
        name,
        crate::profile::stored_usage_cache_is_third_party(name),
    )
}

/// The profile's published `windows` rows AND the label of its LONG window,
/// read in ONE cache load so the daemon's per-tick status build and its push
/// sender derive both from the same read (never two reads a fetch landing
/// between them could pair as one cache's label with the other's rows). The
/// label is `7d` when the account has a 7d window, else `30d` for a
/// provider-marked monthly quota — decided by PRESENCE off the account's own
/// cache (the accessor's rule), never by which row survived the published
/// liveness filter. Codex accounts have no monthly window and read their 7d
/// separately. Classified off the loaded profile ([`usage_cache_file`]'s
/// selector), so the per-tick build reads no `config.toml`.
pub(crate) fn published_profile_windows_with_label(
    p: &Profile,
) -> (Vec<Window>, Option<&'static str>) {
    published_windows_of(&p.name, p.usage_cache_is_third_party())
}

fn published_windows_of(
    name: &ProfileName,
    third_party: bool,
) -> (Vec<Window>, Option<&'static str>) {
    if third_party {
        let info = load_profile_cache::<ThirdPartyStats>(name, THIRD_PARTY_CACHE_FILE)
            .as_ref()
            .and_then(ThirdPartyStats::to_usage_info);
        let windows = info.as_ref().map(usage_windows).unwrap_or_default();
        let label = info.as_ref().and_then(|u| u.long_window()).map(|(l, _)| l);
        return (windows, label);
    }
    let info = load_profile_cache::<UsageInfo>(name, USAGE_CACHE_FILE);
    let windows = info.as_ref().map(usage_windows).unwrap_or_default();
    let label = info.as_ref().and_then(|u| u.long_window()).map(|(l, _)| l);
    (windows, label)
}

#[cfg(test)]
#[path = "../tests/inline/profile_json.rs"]
mod tests;
