//! `clauth mcp` — MCP JSON-RPC 2.0 server over stdio (rmcp).
//!
//! Exposes clauth profiles to a live Claude Code session: list/usage, switch,
//! and delegate. The rest of the binary stays synchronous; [`serve`] builds a
//! scoped current-thread tokio runtime and blocks on the stdio server.
//!
//! All logging MUST go to stderr — stdout carries the JSON-RPC frame.

mod digest;
mod herdr_report;
/// Reachable outside this module because the TUI's delegates detail reads the same
/// store through the same parser: two readers of one store is a drift risk, and
/// a second parser would be the drift itself. The pane calls [`jobs::list`] and
/// [`jobs::running_liveness`] and writes nothing.
pub(crate) mod jobs;
mod render;

use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CacheScope, CallToolResult, ContentBlock, DiscoverResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use sha2::Digest;

use crate::hook_jobs::WatchLease;
use crate::logline::logline;
use crate::outln;
use crate::profile::{AppConfig, Profile, ProfileName, load_config, load_config_without_rewrite};
use crate::profile_cache::{
    THIRD_PARTY_CACHE_FILE, USAGE_CACHE_FILE, claude_limit_resets, load_profile_cache,
    write_auth_expired, write_dead_key,
};
use crate::profile_json::{
    ProfileWindows, profile_windows, profile_windows_for, provider_label, tier_label, usage_windows,
};
use crate::providers::ThirdPartyStats;
use crate::runtime::{Isolation, ProfileRuntime};
use crate::usage::{
    UsageInfo, UsageWindow, now_epoch_secs, now_ms, profile_credential_fingerprint,
    read_third_party_for_compare, third_party_identity,
};
use digest::{DigestMode, DigestTracker};
use render::{ProfileSnapshot, RosterRank};

/// Marks the `clauth mcp` child that [`crate::plugin_probe::mcp_boots`] spawns
/// for the Services tab's handshake check. clauth owns both sides of that spawn, so
/// an env marker beats inferring it from the client identity in a request.
pub(crate) const MCP_PROBE_ENV: &str = "CLAUTH_MCP_PROBE";

/// Cap on the salvaged assistant text carried back by a killed delegate. The
/// tail is kept: it is the part closest to a usable answer.
const PARTIAL_TEXT_CAP: usize = 8 * 1024;
/// Cap on the tail a RUNNING check carries. Far under [`PARTIAL_TEXT_CAP`]
/// because this rides a reply a model may fetch repeatedly, where the 8 KiB
/// salvage rides one terminal envelope.
const TAIL_CAP: usize = 400;
/// Throttle shared by the background heartbeat and `monitor`'s progress
/// notifications. Each heartbeat is an atomic tmp+rename (create, write,
/// rename) and token deltas arrive at tens per second, so 2 s bounds the store
/// to 0.5 writes/second/job — an order of magnitude inside a reader's own
/// cadence. Claude Code renders progress on a 700 ms throttle, so nothing
/// faster would be visible anyway.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
/// Raise the delegate's max output budget above CC's default so a long headless
/// build doesn't die on the 32k cap. Overridable via the `env` arg.
const DEFAULT_MAX_OUTPUT_TOKENS: &str = "64000";
/// Cap on one path-shaped prompt in bytes. Well under Linux's ~128 KiB single-argument
/// ceiling (the prompt becomes one `-p` argv element), so a file that passes can
/// always be handed to `claude`, and far above any real reusable prompt.
const PROMPT_FILE_CAP: u64 = 64 * 1024;
/// The refusal for a `prompt` whose text starts with `-`: `run_delegate` passes
/// the prompt as the word after `-p`, a boolean flag, so claude parses a
/// leading `-` as an option.
const PROMPT_LEADING_DASH_REFUSAL: &str =
    "`prompt` cannot start with `-`: claude would read it as an option";
/// Cap on one `profiles` fan-out. Each target is a real usage window with no
/// undo, so a runaway list is bounded here.
const MAX_FANOUT: usize = 8;

/// A throughput cache key that names a model, or `None` for the non-name the
/// store writes when the delegate named none: `default` is
/// [`crate::throughput`]'s placeholder key, and an empty or whitespace-only
/// key is the same non-name. Every surface shares this one rule, so a
/// placeholder can never render as a model name anywhere.
fn model_display_name(model: &str) -> Option<&str> {
    let name = model.trim();
    (!name.is_empty() && name != "default").then_some(name)
}

/// One roster throughput row, shared by [`throughput_warnings`] so every
/// surface describes a model the same way. The `model` field is absent when
/// the store held the placeholder non-name ([`model_display_name`]); how a
/// nameless row then renders is `render::throughput_prose`'s rule.
fn throughput_row(m: crate::throughput::ModelSummary) -> serde_json::Value {
    let mut row = serde_json::Map::new();
    if let Some(model) = model_display_name(&m.model) {
        row.insert("model".into(), model.into());
    }
    row.insert("tok_s".into(), ((m.tok_s * 10.0).round() / 10.0).into());
    row.insert("samples".into(), m.samples.into());
    row.insert("degraded".into(), m.degraded.into());
    row.insert("rate_limited_recent".into(), m.rate_limited_recent.into());
    row.insert("retry_after_s".into(), m.retry_after_s.into());
    serde_json::Value::Object(row)
}

/// The subset of the per-model summary a roster is worth spending tokens on:
/// only models a past `delegate` found degraded or recently rate-limited. A
/// healthy row tells a picker nothing it would act on, and one operator's 19
/// healthy rows measured 31% of the whole `profiles` response.
fn throughput_warnings(profile: &ProfileName, now: i64) -> Vec<serde_json::Value> {
    crate::throughput::summary(profile, now)
        .into_iter()
        .filter(|m| m.degraded || m.rate_limited_recent)
        .map(throughput_row)
        .collect()
}

/// The cached OAuth usage block for `name`, or `None` when the shared cache
/// selector says this name's cache is third-party: a retyped profile's leftover
/// `usage_cache.json` is a fossil from its OAuth life, not headroom, so this
/// reader never opens it — the same cache-split `published_windows_with_label`
/// reads by.
fn load_usage(name: &ProfileName) -> Option<UsageInfo> {
    if crate::profile::stored_usage_cache_is_third_party(name) {
        return None;
    }
    load_profile_cache::<UsageInfo>(name, USAGE_CACHE_FILE)
}

/// The discriminated headroom payload every MCP surface renders through
/// [`render::windows_prose`]: which cache answered and the figures it holds.
/// ONE carrier per account — an OAuth account's windows, or the balance/bars a
/// third-party account publishes in place of a window it does not have — so no
/// reply can print one account's figure twice or date it in a second place.
///
/// `provider_windows` carries the one thing the rendered `balance` string cannot
/// be asked for: whether this account's PROVIDER publishes usage windows of its
/// own, or answers with a scalar (a wallet, a counter). A windows-publishing
/// provider keeps the flag true even when one cached response carried no bars,
/// because the denial is a claim about the provider, not the response; a
/// generic endpoint falls back to whether its response carried bars. It rides
/// the payload because the prose layer never sees the stats — recovering it by
/// matching the rendered text would tie the copy to a substring of itself.
///
/// `has_wallet` carries the other half of that same scalar question: whether
/// the cached stats hold a WALLET (a balance row the shared `is_balance_row` +
/// `parse_balance` pair types, zero-amount included — an account can hold a
/// wallet it has spent to zero) or a counter with none. The headroom prose
/// denies a 5h/7d limit beside a counter and never beside a wallet — the
/// denial never rides an api balance — so the split must ride the payload too,
/// keyed the same way every wallet surface (the rank, the headline, the
/// overview column) keys it, never off the rendered text. The headline prefers
/// any wallet — funded or spent — over a non-wallet row, so `has_wallet` true
/// always means the figure beside the dropped denial is a wallet.
fn windows_payload(windows: &ProfileWindows) -> serde_json::Value {
    match windows {
        // An empty array is a missing FIGURE, the one case the prose reads as
        // `unknown`.
        ProfileWindows::Oauth { usage, .. } => serde_json::json!({
            "kind": "oauth",
            "windows": usage.as_deref().map(usage_windows).unwrap_or_default(),
        }),
        ProfileWindows::ThirdParty {
            stats,
            provider,
            wallet_rate,
            ..
        } => {
            let mut payload = serde_json::json!({
                "kind": "third_party",
                "balance": stats.as_ref().map(render::third_party_headline),
                "provider_windows": provider.is_some_and(|p| p.publishes_windows())
                    || stats.as_ref().is_some_and(|s| !s.bars.is_empty()),
                "has_wallet": stats
                    .as_ref()
                    .is_some_and(|s| !crate::providers::balance_wallets(&s.rows).is_empty()),
            });
            // The wallet-burn rate, omitted when it carries no news (the same
            // rule every optional field here follows): a first-class figure
            // the roster and the delegate reply render beside the balance,
            // the way they already share `fetched_secs_ago`.
            if let Some(rate) = wallet_rate {
                // `amount` and `per_day` are one wallet's two figures, so the
                // runway never divides one wallet's balance by another's burn.
                payload["wallet_balance"] = serde_json::json!(rate.amount);
                payload["wallet_burn_per_day"] = serde_json::json!(rate.per_day);
                payload["wallet_burn_currency"] = serde_json::json!(rate.currency);
            }
            payload
        }
    }
}

/// [`windows_payload`] plus the age of the cache its figures came from, for a
/// reply carrying no other freshness cue — a running check's `quota`, a folded
/// live-usage clause — on a server that refreshes no cache of its own. Each
/// field is omitted when it carries no news, so an absent `stale` means false.
fn dated_windows_payload(windows: &ProfileWindows) -> serde_json::Value {
    let mut payload = windows_payload(windows);
    if let Some(age) = windows.age_secs() {
        payload["fetched_secs_ago"] = serde_json::json!(age);
    }
    if windows.stale() {
        payload["stale"] = serde_json::json!(true);
    }
    payload
}

/// [`windows_payload`] for a ROSTER row: undated, because 27 rows read one cache
/// generation and this is the reply whose own description asks the model to call
/// it before every delegate. `stale` still rides — a stale row costs a wrong
/// routing decision rather than a slow one — and because the figure it dates
/// lives in this same object, it renders beside that figure rather than beside a
/// structural none. Being a routing flag, it reads a proxy account's chain
/// windows ([`ProfileWindows::routing_stale`]).
fn row_windows_payload(windows: &ProfileWindows) -> serde_json::Value {
    let mut payload = windows_payload(windows);
    if windows.routing_stale() {
        payload["stale"] = serde_json::json!(true);
    }
    payload
}

/// The headroom payload for a running check's `quota`: whichever cache the
/// target's own fetch leg writes, so a third-party target answers with its own
/// figures instead of the `usage unknown` an OAuth-only read can only ever
/// produce for it.
fn quota_payload(name: &ProfileName) -> serde_json::Value {
    dated_windows_payload(&profile_windows_for(name))
}

/// [`quota_payload`] with the clock that dates its rows and chooses their
/// per-row fallback spelled by the caller, so a test pins the instant its
/// prose asserts instead of racing the wall clock.
#[cfg(test)]
fn quota_payload_at(name: &ProfileName, now: u64) -> serde_json::Value {
    dated_windows_payload(&crate::profile_json::profile_windows_for_at(name, now))
}

/// The `models` payload for a row the CALL NAMED — a `names` filter or the
/// session scope. The unfiltered roster never carries it, so its rows stay
/// byte-identical, and only a reply that names the account shows which model
/// each tier maps to. Only set binds ride: a tier the config leaves unbound —
/// or holds as an empty string, which is no mapping — is omitted rather than
/// rendered as an empty `tier -> `.
fn model_binds_row(p: &Profile) -> Option<serde_json::Value> {
    let mut binds = serde_json::Map::new();
    for (tier, id) in [
        ("default", &p.models.default),
        ("opus", &p.models.opus),
        ("sonnet", &p.models.sonnet),
        ("haiku", &p.models.haiku),
        ("fable", &p.models.fable),
        ("subagent", &p.models.subagent),
        ("advisor", &p.models.advisor),
    ] {
        if let Some(id) = id.as_deref().filter(|id| !id.is_empty()) {
            binds.insert(tier.to_string(), serde_json::json!(id));
        }
    }
    (!binds.is_empty()).then_some(serde_json::Value::Object(binds))
}

/// One roster row for `p`, the shape both `profiles` scopes render through
/// `profile_line`. The one builder keeps the all-scope roster and the
/// session-scope row from disagreeing about what a profile is called.
///
/// `live` is one [`crate::live_sessions::LiveTally`] read the whole reply
/// shares, so no two rows can disagree about who is live and the per-account
/// number is the Overview live column's own slice
/// ([`crate::live_sessions::LiveTally::member`]).
fn profile_row(
    p: &Profile,
    config: &AppConfig,
    now: i64,
    live: &crate::live_sessions::LiveTally,
) -> serde_json::Value {
    let name = &p.name;
    // One read of this account's own cache, feeding the one carrier its figures
    // ride in. Reading it twice (once to date the row, once for the headline)
    // cost a second parse of the same file on every row of the roster.
    let windows = profile_windows(p);
    let mut row = serde_json::json!({
        "name": name,
        "active": config.is_active(name),
        "provider": provider_label(p),
        "tier": tier_label(p),
        "windows": row_windows_payload(&windows),
    });
    // Host, not the full endpoint: the host is the identifying half, and the path
    // costs tokens on every row without adding to it. For which hosts then read
    // as local, see `render::host_locality`.
    //
    // Both endpoint halves, not the managed field alone: an account routing
    // through an operator-authored `[env] ANTHROPIC_BASE_URL` has no managed
    // `base_url`; a row reading only the managed field renders it as an
    // Anthropic account, which is exactly the read the cost model must not
    // make. `Profile::routing_endpoint` names the producer's precedence.
    if let Some(url) = p.routing_endpoint() {
        row["host"] = serde_json::json!(render::base_url_host(url));
    }
    // Live-session counts and throughput are absent unless they say something:
    // emitted unconditionally they were 39% of a 27-profile response, nearly
    // all of it carrying nothing and rows with no warning. The counts ride the
    // one snapshot the whole roster shares, so no two rows can disagree about
    // who is live.
    let live = live.member(name);
    if live.sessions > 0 {
        row["live_sessions"] = serde_json::json!(live.sessions);
        if live.delegates > 0 {
            row["live_delegates"] = serde_json::json!(live.delegates);
        }
    }
    let warnings = throughput_warnings(name, now);
    if !warnings.is_empty() {
        row["throughput"] = serde_json::Value::Array(warnings);
    }
    // A keyless account is a delegate target that refuses at the spawn gate,
    // so this flags it before the picker spends the call. The predicate is the
    // delegate guard's own, not the usage predicate — see `preflight_target`.
    if p.is_keyless() {
        row["keyless"] = serde_json::json!(true);
    }
    // A credential the provider already refused — a third-party api KEY, or a
    // setup token its sessions run on — is a delegate target that refuses at
    // the spawn gate, so this flags it before the picker spends the call. The
    // predicate is the delegate guard's own — see `preflight_target` — and the
    // state word splits by `usage::dead_login_is_setup_token`, so the row
    // names the credential the account actually holds. Read off the durable
    // per-credential verdict, never the balance cache: a dropped cache leaves
    // the verdict standing, and a re-captured key retires it.
    if crate::fallback::third_party_key_rejected(p, name) {
        if crate::usage::dead_login_is_setup_token(p) {
            row["token_rejected"] = serde_json::json!(true);
        } else {
            row["key_rejected"] = serde_json::json!(true);
        }
    }
    // Also marked rather than filtered: a silently missing row reads exactly
    // like "that profile is gone", which the unknown-`names` refusal already
    // rejects.
    if p.is_disabled() {
        row["disabled"] = serde_json::json!(true);
    }
    // NOT a delegate refusal on an account that serves its own inference,
    // which delegates off its api key while the flag describes its usage chain
    // (`preflight_target`, owner ruling 2026-08-30). It stays on the row
    // because the picker is choosing where to spend and a dead chain means
    // this account's usage figures are stale.
    if config.is_auth_broken(name) {
        row["auth_broken"] = serde_json::json!(true);
    }
    // Informational, not a refusal: clauth has no cancel gate, and a canceled
    // account still delegates on whatever the org's post-cancellation plan
    // allows. It rides here because the picker is choosing where to spend.
    // `is_canceled_cached` is the one cancellation predicate every surface
    // asks; re-deriving it off this row's own cache read would save a parse
    // and fork the answer, which is the trade the `list` table already made
    // the other way.
    // An organization's refusal rides here the same way, named apart: clauth
    // refuses no delegate for it, though the organization refuses the account
    // itself.
    if crate::profile_json::is_org_refused_cached(p) {
        row["org_refused"] = serde_json::json!(true);
    } else if crate::profile_json::is_canceled_cached(p) {
        row["canceled"] = serde_json::json!(true);
    }
    // Emitted only when true, beside `canceled`: a spent usage-credit cap. The
    // flag keys on `credit_capped()` alone — gate on or off — because it is a
    // state the picker must see; only the roster RANK is gated by
    // `check_credit_cap` (`roster_rank_for`). An own-endpoint account never
    // spends its OAuth usage credits, so its row carries no flag: the flag
    // describes a refusal the pre-flight can make, and that account refuses
    // nothing. It reads the cap off the windows payload's own OAuth
    // `UsageInfo`, so the row pays no second cache parse and the flag agrees
    // with the figures beside it.
    if let ProfileWindows::Oauth { usage, .. } = &windows
        && !crate::claude::has_own_inference_endpoint(p)
        && usage.as_ref().is_some_and(|u| u.credit_capped())
    {
        row["credit_capped"] = serde_json::json!(true);
    }
    // Absent with no reading: a row never carries a zero nothing read.
    if let Some(banked) = claude_limit_resets(name) {
        row["limit_resets"] = serde_json::json!(banked);
    }
    // When the plan ends or renews, emitted only when the user gave a date:
    // the picker is choosing where to spend, and a plan that ends soon is
    // quota to use first. The same object `status.json` publishes, off the
    // same cached plan the row's `canceled`/`org_refused` flags read.
    if let Some(end) = crate::format::local_day(now).and_then(|today| {
        p.plan_dates()
            .end(today, crate::profile_json::refuses_service_cached(p))
    }) {
        row["plan_end"] = serde_json::json!(crate::daemon::PlanEndEntry::of(end));
    }
    row
}

/// The roster's sort key for one profile, over a caller-supplied usage so a
/// caller that already holds the reading pays no second parse. A real window
/// first (5h, the pool a `delegate` actually competes for, then 7d), then a
/// third-party provider's own cached bars, then the first funded wallet off its
/// cached rows — zero-amount wallets drop, the same selection the overview
/// balance column makes. A window whose reset has passed reads `None` (#74) —
/// the same liveness the published `windows` array filters on — so a lapsed 5h
/// at the cap ranks on the next live figure instead of sorting the account to
/// the bottom of the roster. A `None` usage falls to the provider's own bars or
/// wallet.
fn roster_rank_with(name: &ProfileName, usage: Option<&UsageInfo>) -> RosterRank {
    let live = |w: &Option<UsageWindow>| {
        w.as_ref()
            .filter(|w| crate::profile_json::window_row_is_live(w))
            .cloned()
    };
    let (five_h, seven_d) = match usage {
        Some(u) => (live(&u.five_hour), live(&u.seven_day)),
        None => (None, None),
    };
    if let Some(w) = five_h.or(seven_d) {
        return RosterRank::Window(100.0 - w.utilization);
    }
    let Some(stats) = load_profile_cache::<ThirdPartyStats>(name, THIRD_PARTY_CACHE_FILE) else {
        return RosterRank::Unknown;
    };
    // Rank the third-party arm off its derived windows — live 5h first (the
    // pool a `delegate` actually competes for), else its live long window (7d,
    // else the provider-marked monthly quota), then the wallet — the same
    // derivation the list's long column reads, so a bar the roster ranks the
    // account on cannot render as dashes there and vice versa. Each figure is
    // the first LIVE bar under its label (the shared
    // [`crate::profile_json::live_bar`]), as base read raw bars: a duplicate
    // label resolves to its live bar, never the first, possibly lapsed, one.
    if let Some(bar) = crate::profile_json::live_bar(&stats, crate::usage::LABEL_5H) {
        return RosterRank::Window(100.0 - bar.pct);
    }
    if let Some(info) = stats.windows_info()
        && let Some((label, _)) = info.long_window()
        && let Some(bar) = crate::profile_json::live_bar(&stats, label)
    {
        return RosterRank::Window(100.0 - bar.pct);
    }
    crate::providers::funded_wallets(&stats.rows)
        .into_iter()
        .next()
        .map_or(RosterRank::Unknown, |w| RosterRank::Balance {
            currency: w.currency,
            amount: w.amount,
        })
}

/// [`roster_rank_with`] demoted to [`RosterRank::Capped`] while the profile's credit
/// gate is on, its cached usage reads the cap as spent, and the account does
/// not serve its own inference — the ruling that ranks a capped account after
/// every `Unknown`. The row's own flag shows whenever the cap reads spent,
/// gate on or off, and only on an account the pre-flight could refuse; the
/// RANK is what the gate governs. Loads the usage once and hands it to
/// [`roster_rank_with`], so one rank costs one cache parse, not two.
fn roster_rank_for(p: &Profile) -> RosterRank {
    let usage = load_usage(&p.name);
    if p.check_credit_cap
        && !crate::claude::has_own_inference_endpoint(p)
        && usage.as_ref().is_some_and(|u| u.credit_capped())
    {
        return RosterRank::Capped;
    }
    roster_rank_with(&p.name, usage.as_ref())
}

/// A `delegate` argument/validation refusal: one `{is_error, result}` envelope
/// in one content block. Prose reads as a sentence; the payload keeps the same
/// keys as every other delegate refusal.
fn delegate_refusal(reason: &str) -> CallToolResult {
    let payload = serde_json::json!({ "is_error": true, "result": reason });
    let prose = render::delegate_refusal_prose(&payload);
    CallToolResult::error(single_block(prose))
}

/// The one builder for every `profile not found` refusal: the caller's spelling
/// leads, then the fix clause. Placement rule 4's corollary makes the refusal
/// carry the whole lesson, and the clause is a closed set composed on
/// [`ProfileNotFoundFix`] so the call sites cannot split the server's refusal
/// vocabulary. Each name is echoed as its own token: a caller-supplied name can
/// carry a control character, and a list is never cut mid-name.
fn profile_not_found(names: &str, fix: ProfileNotFoundFix) -> String {
    let names = names
        .split(", ")
        .map(echo_name)
        .collect::<Vec<_>>()
        .join(", ");
    format!("profile not found: {names}; {}", fix.clause())
}

/// [`profile_not_found`] for the surfaces a human names a profile at, where a
/// bare "not found" is the one wrong answer: a codex name resolves to nothing
/// HERE and to a real account everywhere else. These tools are Claude-Code-only
/// by construction (`load_config` builds from `profiles.toml` alone), which is a
/// different fact from the name being unknown, and only the refusal can say
/// which one the caller hit. The codex side resolves case-insensitively, the
/// way the call sites already tried the claude side, and the clause names the
/// roster's spelling. A comma list mixing both keeps the caller's fix for the
/// names unknown on both rosters and adds the codex clause for the rest, so
/// neither subset loses its lesson.
///
/// Split from the builder rather than folded into it because the builder is a
/// pure sentence composer — reading the codex roster is IO, and every call site
/// that composes a refusal from a name it already validated should not pay for
/// a state read it cannot use.
fn profile_not_found_cross_harness(names: &str, fix: ProfileNotFoundFix) -> String {
    let Ok(codex) = crate::codex_profiles::CodexState::load() else {
        return profile_not_found(names, fix);
    };
    let mut held = Vec::new();
    let mut unknown = Vec::new();
    for name in names.split(',').map(str::trim) {
        match codex.canonical_name(name) {
            Some(canonical) => held.push(canonical),
            None => unknown.push(name),
        }
    }
    if held.is_empty() {
        return profile_not_found(names, fix);
    }
    let held = held.join(", ");
    if unknown.is_empty() {
        return profile_not_found(names, ProfileNotFoundFix::CodexAccount(held));
    }
    format!(
        "{}; {}",
        profile_not_found(&unknown.join(", "), fix),
        ProfileNotFoundFix::CodexAccount(held).clause()
    )
}

/// The fix clause a [`profile_not_found`] refusal ends with. Closed, so the
/// vocabulary lives here: a call site composing its own clause is the split
/// the builder exists to close.
enum ProfileNotFoundFix {
    /// The caller is outside the roster: the `profiles` tool is the source of
    /// valid names.
    CallProfiles,
    /// The name IS a real account — on the other harness. Carries the codex
    /// names in the roster's spelling, so the refusal names the account back
    /// the way the roster holds it, whatever casing the caller used.
    CodexAccount(String),
    /// The caller is INSIDE the `profiles` tool, filtering it: dropping the
    /// filter shows every account.
    OmitFilter,
}

impl ProfileNotFoundFix {
    fn clause(&self) -> String {
        match self {
            ProfileNotFoundFix::CallProfiles => "call `profiles` for valid names".to_string(),
            ProfileNotFoundFix::OmitFilter => "omit `names` for every account".to_string(),
            ProfileNotFoundFix::CodexAccount(held) => format!(
                "{held} names a CODEX account, which these tools do not manage — they are Claude \
                 Code only. Switch it with `clauth switch <name>`"
            ),
        }
    }
}

/// The live-usage footer folded into a payload as data: which profile the
/// figures describe, and that profile's own headroom — an OAuth account's 5h/7d
/// share (null when uncached), or the balance a third-party account publishes in
/// place of a window it does not have — dated off the cache it was read from.
/// The throughput warning is added by the caller when the tool has one.
///
/// `windows` is `None` only when there is no profile to report on, which the
/// prose renders as a `none` rather than as a lost figure.
fn live_usage_json(profile: Option<&str>, windows: Option<&ProfileWindows>) -> serde_json::Value {
    let Some(windows) = windows else {
        return serde_json::json!({ "profile": profile });
    };
    let mut payload = dated_windows_payload(windows);
    payload["profile"] = serde_json::json!(profile);
    // The two shares an OAuth reader acts on directly, beside the window array
    // they were read from: this clause is a footer rather than a table, and 5h/7d
    // are the pools every other such figure in clauth refers to.
    if let ProfileWindows::Oauth {
        usage, chain_age, ..
    } = windows
    {
        // The clause shows the 5h and 7d figures alone, so it dates them by
        // their own read, not by the stalest figure the full payload dates.
        match chain_age.secs() {
            Some(age) => payload["fetched_secs_ago"] = serde_json::json!(age),
            None => {
                if let Some(object) = payload.as_object_mut() {
                    object.remove("fetched_secs_ago");
                }
            }
        }
        let usage = usage.as_deref();
        // The same liveness the published `windows` array filters on (#74):
        // a lapsed share reads `null` beside the row that already dropped, so
        // one reply cannot call one window both spent and gone.
        let live_pct = |w: Option<&UsageWindow>| {
            w.filter(|w| crate::profile_json::window_row_is_live(w))
                .map(|w| w.utilization)
        };
        payload["5h_used_pct"] =
            serde_json::json!(usage.and_then(|u| live_pct(u.five_hour.as_ref())));
        payload["7d_used_pct"] =
            serde_json::json!(usage.and_then(|u| live_pct(u.seven_day.as_ref())));
    }
    payload
}

/// Collapse one reply to exactly one content block. The JSON payload is
/// internal — every renderer in `render.rs` reads it — and prose is the only
/// spelling a caller sees.
fn single_block(prose: String) -> Vec<ContentBlock> {
    vec![ContentBlock::text(prose)]
}

/// The result file a `result: "file"` delegate writes, keyed by the run's id.
fn result_file_path(id: &str) -> std::result::Result<std::path::PathBuf, String> {
    let dir = crate::profile::clauth_dir()
        .map_err(|e| e.to_string())?
        .join("jobs")
        .join("results");
    Ok(dir.join(format!("{id}.txt")))
}

/// The sha256 hex of some bytes, lowercase — the figure a result-file reply
/// carries so the model can check the file it Reads.
fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Write one folded envelope to its result file atomically (0o700 dir, 0o600
/// file) and return its path and sha256 hex.
fn write_result_file(
    id: &str,
    payload: &serde_json::Value,
) -> std::result::Result<(std::path::PathBuf, String), String> {
    let path = result_file_path(id)?;
    let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let hash = sha256_hex(&bytes);
    crate::profile::atomic_write_600(&path, &bytes).map_err(|e| e.to_string())?;
    Ok((path, hash))
}

/// The short reply a `result: "file"` delegate returns: path, sha256, the
/// result's first line, cost line.
fn result_file_reply(
    path: &std::path::Path,
    sha256: &str,
    payload: &serde_json::Value,
    is_error: bool,
) -> CallToolResult {
    let prose = render::result_file_prose(&path.display().to_string(), sha256, payload);
    if is_error {
        CallToolResult::error(single_block(prose))
    } else {
        CallToolResult::success(single_block(prose))
    }
}

/// Fold the active profile's live usage into a payload, replacing the old
/// second-block footer. A non-object payload is wrapped under `result` first,
/// the same shape `fold_delegate_live_usage` uses: `serde_json`'s string-key
/// `IndexMut` auto-vivifies only `Null` and panics on every other non-object,
/// and the caller's payload must survive the fold.
///
/// The same fold is where the since-your-last-call digest belongs: beside
/// `live_usage`, under `since_your_last_call`, present only when something
/// moved since the last reply that reported one. `digest` decides whether this
/// reply reports or reseeds — see `digest::DigestMode`.
fn fold_active_live_usage(
    payload: serde_json::Value,
    config: &AppConfig,
    digest: DigestMode<'_>,
) -> serde_json::Value {
    let mut map = match payload {
        serde_json::Value::Object(map) => map,
        other => {
            let mut map = serde_json::Map::new();
            map.insert("result".to_string(), other);
            map
        }
    };
    let active = config.state.active_profile.as_ref();
    let windows = active.map(profile_windows_for);
    map.insert(
        "live_usage".to_string(),
        live_usage_json(active.map(|n| n.as_str()), windows.as_ref()),
    );
    if let Some(delta) = digest.folded() {
        map.insert("since_your_last_call".to_string(), delta);
    }
    serde_json::Value::Object(map)
}

/// The profile half of a delegate call's endpoint, name-keyed: the target
/// profile's stored endpoint in the roster's own host spelling, `anthropic`
/// only for an account routing through neither an `[env] ANTHROPIC_BASE_URL`
/// nor an effective managed `base_url`. `None` when clauth cannot read that
/// account's config, which the renderer treats as "cannot say" rather than as
/// Anthropic.
///
/// The question is "where did this request go", so it reads
/// [`crate::profile::stored_endpoint`] (both profile sources, env first) and
/// not `is_third_party` (which answers "is the provider one clauth has a
/// typed integration for"), not `usage_cache_is_third_party` (which answers
/// "which cache holds this account's figures"), and not `Profile::is_oauth`
/// (which reads the managed field alone). All four disagree somewhere, and
/// only this one bounds what `total_cost_usd` may claim.
///
/// [`delegate_call_endpoint`] layers the caller's own `env` override on top;
/// a caller wanting one answer for the whole call starts there. Name-keyed
/// rather than threaded from a resolved `Profile`, because `load_profile`
/// recovers a legacy `.pending` rotation sidecar under the cross-process state flock
/// (`rank::State`, 500), a serialization point no fold path should sit
/// inside.
fn target_endpoint(name: &ProfileName) -> Option<String> {
    match crate::profile::stored_endpoint(name) {
        crate::profile::StoredEndpoint::Anthropic => Some("anthropic".to_string()),
        crate::profile::StoredEndpoint::Custom(url) => {
            Some(render::base_url_host(&url).to_string())
        }
        crate::profile::StoredEndpoint::Unknown => None,
    }
}

/// Which endpoint one delegate CALL routes its child to: the caller's own
/// `env` entry first, then the target profile's stored endpoint. Resolved at
/// call time so the answer can travel with the job: the caller authored the
/// override in the same call; after the call ends nothing else can see it.
///
/// The caller half mirrors the producer's precedence: `apply_delegate_env`
/// scrubs the inherited profile env and layers `caller_env` over it, so an
/// explicit `ANTHROPIC_BASE_URL` there is what the spawned `claude` reads.
/// An entry that is blank once trimmed is no override, the same test
/// [`crate::profile::stored_endpoint`] applies to the profile half.
fn delegate_call_endpoint(target: &str, caller_env: &HashMap<String, String>) -> Option<String> {
    if let Some(url) = caller_env
        .get("ANTHROPIC_BASE_URL")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    {
        return Some(render::base_url_host(url).to_string());
    }
    target_endpoint(&ProfileName::from(target))
}

/// The serving-provider label for one endpoint url. Anthropic's own origin
/// reads `anthropic`. A recognised third-party origin reads that provider's
/// display name. Anything else reads `generic`.
fn serving_provider_label(url: &str) -> String {
    if crate::providers::url_matches_host(url, crate::usage::ANTHROPIC_ORIGIN) {
        return "anthropic".to_string();
    }
    crate::providers::Provider::from_base_url(url)
        .map(|p| p.display_name().to_string())
        .unwrap_or_else(|| "generic".to_string())
}

/// Which provider served one delegate CALL. The caller's own `env` entry wins,
/// then the target profile's stored endpoint. That is the same precedence
/// [`delegate_call_endpoint`] applies, because both answers describe the same
/// request. The label is read off the FULL url, not the host the sibling
/// stores: `Provider`'s origin matching needs the scheme, and the bare host
/// `target_endpoint` returns carries none.
///
/// The question is "who served this request", so it reads the call's own
/// resolution and not [`crate::profile_json::provider_label`] (the owner-ruled
/// label with the same three-word vocabulary, answering how the account is
/// TYPED off the managed field alone — which is why the reply spends a key of
/// its own on this one, `live_usage.served_by`), and not
/// [`crate::profile::stored_provider`] (the managed field's typed provider).
/// Both type the ACCOUNT, so an account an operator retargets through
/// `[env] ANTHROPIC_BASE_URL` answers `anthropic` there and the endpoint's
/// provider here.
///
/// `None` is "cannot say": the profile half resolved `Unknown`. The caller
/// wanting one answer for the whole call resolves it here at call time, so it
/// can ride the record the same way `endpoint` does.
fn delegate_call_provider(target: &str, caller_env: &HashMap<String, String>) -> Option<String> {
    if let Some(url) = caller_env
        .get("ANTHROPIC_BASE_URL")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    {
        return Some(serving_provider_label(url));
    }
    match crate::profile::stored_endpoint(&ProfileName::from(target)) {
        crate::profile::StoredEndpoint::Anthropic => Some("anthropic".to_string()),
        crate::profile::StoredEndpoint::Custom(url) => Some(serving_provider_label(&url)),
        crate::profile::StoredEndpoint::Unknown => None,
    }
}

/// Fold the target profile's live usage into a delegate envelope (the sync
/// `delegate` and `monitor` done-handoff paths share this). The
/// envelope is whatever `claude` printed, so it may be ANY json shape:
/// `parse_delegate_envelope` returns non-objects verbatim. A non-object is
/// wrapped under `result` (the documented self-report key) first — `serde_json`'s
/// string-key `IndexMut` auto-vivifies only `Null` and panics on every other
/// non-object, and the delegate's own output must survive the fold either way.
///
/// `endpoint` is the CALL's answer, resolved by the caller: the blocking and
/// background handler arms resolve it at call time
/// ([`delegate_call_endpoint`]), the collect and hook paths take it off the
/// job record. `None` is "cannot say"; the endpoint key then stays absent
/// rather than falling back to a name-keyed read of a profile the call may
/// never have routed through.
///
/// `served_by` is the same CALL's serving-provider label, resolved and carried
/// exactly the same way ([`delegate_call_provider`] at call time, the record
/// on the collect and hook paths). Both ride the call because a caller `env`
/// override retargets one run without touching the profile, and a name-keyed
/// read would assert the account's answer for a call that routed elsewhere.
///
/// It publishes under its own key rather than `provider`, which every other
/// reply in this server spends on how an ACCOUNT is typed
/// ([`crate::profile_json::provider_label`]). The two answer different
/// questions out of one three-word vocabulary, so one account can hold both
/// words at once — a profile whose managed `base_url` names Anthropic's own
/// origin is typed `generic` (`is_oauth` reads that field alone) and served by
/// `anthropic` (owner ruling 2026-09-03).
fn fold_delegate_live_usage(
    payload: serde_json::Value,
    profile: &ProfileName,
    endpoint: Option<String>,
    served_by: Option<String>,
    now: i64,
    digest: DigestMode<'_>,
) -> serde_json::Value {
    let mut map = match payload {
        serde_json::Value::Object(map) => map,
        other => {
            let mut map = serde_json::Map::new();
            map.insert("result".to_string(), other);
            map
        }
    };
    let windows = profile_windows_for(profile);
    let mut live = live_usage_json(Some(profile), Some(&windows));
    if let Some(endpoint) = endpoint {
        live["endpoint"] = serde_json::Value::String(endpoint);
    }
    if let Some(served_by) = served_by {
        live["served_by"] = serde_json::Value::String(served_by);
    }
    if let Some(note) = throughput_note(profile, now) {
        live["throughput_warning"] = serde_json::Value::String(note);
    }
    map.insert("live_usage".to_string(), live);
    if let Some(delta) = digest.folded() {
        map.insert("since_your_last_call".to_string(), delta);
    }
    serde_json::Value::Object(map)
}

#[derive(Clone)]
pub(crate) struct ClauthServer {
    tool_router: ToolRouter<Self>,
    /// `Some` only when the serve path resolved a herdr pane: `delegate` then
    /// reports `working`/`idle` as a pane metadata token. A server built
    /// without it is a silent no-op.
    herdr_pane: Option<herdr_report::PaneReporter>,
    /// The since-your-last-call baseline every clone shares (rmcp clones the
    /// handler per request; a per-clone baseline would report nothing
    /// forever). See `digest`.
    digest: DigestTracker,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SwitchArgs {
    /// Account to re-link the global credentials to.
    name: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct ProfilesArgs {
    /// Filter the reply to these accounts. Omit it or pass an empty list, to
    /// leave `scope` as the only filter.
    names: Option<Vec<String>>,
    /// `scope: "all"` (default): all accounts.
    ///
    /// `scope: "session"`: the account THIS session is running on, with
    /// `source` saying how that resolved. This can change throughout the
    /// session.
    scope: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct DelegateArgs {
    /// Which account(s) to use. One or multiple; one delegate per account, all
    /// run in parallel with the same prompt.
    profiles: Option<Vec<String>>,
    /// The task for the delegate, as text or as a path to a prompt file. One
    /// arg, two ways: a value whose first non-whitespace characters are `./`
    /// or `/`, or which resolves to a file under `cwd`, is read from that file;
    /// anything else is the prompt text itself.
    ///
    /// A path that does not resolve is refused by name — it is never sent to
    /// the delegate as literal text.
    ///
    /// A prompt whose text starts with `-`, typed or read from a file, is
    /// refused: claude would read it as an option.
    ///
    /// Text works the same way as prompting Claude Code; mention a file with
    /// `@path/file` to pull it directly into the delegate's context, `/skill`
    /// to invoke a skill, and so on. This is the only thing it receives from
    /// you.
    ///
    /// To run the delegate as one of your `Agent` types, use `subagent_type`.
    prompt: Option<String>,
    /// `isolated: false` (default): the delegate loads your `CLAUDE.md`, plugins,
    /// hooks, skills, MCP servers and tools the same as a normal session or a
    /// native agent. Use this for real work.
    ///
    /// `isolated: true`: none of that loads, only its `prompt` steers it. Use
    /// this to test what a stock `claude` does.
    isolated: Option<bool>,
    /// `background: false` (default): the call waits for the delegate to finish
    /// and returns its result. With multiple `profiles`, it waits for all of
    /// them before returning the results.
    ///
    /// `background: true`: the call returns a `{job_id}` and the delegate keeps
    /// running. Check, collect or stop it with `monitor`.
    background: Option<bool>,
    /// Model for the delegated session.
    ///
    /// Unset (default): the profile's own default model.
    model: Option<String>,
    /// Directory the delegate runs in (must exist). The delegate reads
    /// `CLAUDE.md` from this directory unconditionally.
    ///
    /// Unset (default): where this session started.
    cwd: Option<String>,
    /// Continue a delegate session by `session_id`, with `prompt` as the next
    /// message, in the session's original working directory. `cwd` is
    /// optional; `delegate` refuses to resume if it differs from the original
    /// directory.
    ///
    /// The id names a session an earlier delegate on the same account pinned
    /// and recorded — a finished run's handle, or the one a delegate stopped
    /// at the session's exit left on its record (the resume note names it).
    /// Absent = a fresh one-shot run, its id generated; present =
    /// `claude --resume <id>` over that transcript.
    ///
    /// The original call's `env` does not travel: a resume runs with this
    /// call's `env` only. Pass the same `env` again when the resumed run needs
    /// it.
    ///
    /// Without `profiles`, the delegate runs on the account this session last
    /// ran on (from the conversation record); name `profiles` to spend a
    /// different one.
    session_id: Option<String>,
    /// Run the WHOLE delegate session as one of your `Agent` types, by name.
    /// Passes `--agent <subagent_type>` to the spawned `claude`, so the
    /// delegate adopts that agent's system prompt, tools and model.
    ///
    /// Refused together with a raw `--agent` in `args`: the two are the same
    /// decision spelled twice.
    subagent_type: Option<String>,
    /// Tools the delegate may use, joined with commas and passed to
    /// `--allowedTools`. Refused together with a raw `--allowedTools` or
    /// `--allowed-tools` in `args`.
    allowed_tools: Option<Vec<String>>,
    /// Permission mode passed to `--permission-mode`. Refused together with a
    /// raw `--permission-mode` in `args`.
    permission_mode: Option<String>,
    /// Where the result envelope goes. `result: "file"` writes the envelope
    /// under `~/.clauth` and returns its path, sha256, cost line and the
    /// result's first line; the model Reads the file for the body. Unset
    /// (default): the envelope rides the reply inline.
    result: Option<String>,
    /// Additional environment variables passed to the delegate session. Values
    /// you set for `CLAUDE_CONFIG_DIR`, `CLAUTH_MCP_DEPTH`,
    /// `CLAUTH_DELEGATE_SESSION_ID` and `CLAUTH_DELEGATE_JOB_ID` are replaced
    /// by clauth's own. Read `code.claude.com/docs/en/env-vars.md` to see what
    /// Claude Code supports.
    env: Option<HashMap<String, String>>,
    /// Extra CLI arguments that go after the `claude -p` clauth invokes. Your
    /// arguments come last, so they win where a flag repeats (including
    /// `--model` when `model` is set), except a `--settings` before `--`, which
    /// clauth merges into its own settings file when it passes one.
    /// `--session-id`, `--resume`, `--fork-session`, `--from-pr` and
    /// `--teleport` are refused: clauth pins the session id and exports it as
    /// `CLAUTH_DELEGATE_SESSION_ID`; resume through `session_id`.
    /// `--managed-settings` is refused too: it is Claude Code's SDK-only policy
    /// tier, which outranks every setting clauth passes.
    /// A `--settings` after `--` or as another flag's value is refused, and so
    /// is one clauth cannot read or merge while it carries a
    /// `cleanupPeriodDays` for the shared transcript store.
    ///
    /// A delegate that must write files needs
    /// `args: ["--dangerously-skip-permissions"]`; without it the session
    /// starts in a mode that refuses edits and it spends the run hunting for a
    /// writable path.
    args: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct MonitorArgs {
    /// Job ids to work with.
    job_ids: Option<Vec<String>>,
    /// `cancel: true`: ask the named jobs to stop. Keeps whatever they produced
    /// and tells how far each one got.
    ///
    /// `cancel: false` (default): the call checks and collects. It never stops
    /// a running job.
    cancel: Option<bool>,
}

#[tool_router]
impl ClauthServer {
    pub(crate) fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            herdr_pane: None,
            digest: DigestTracker::new(),
        }
    }

    /// Attach the pane reporter the serve path resolved at startup. Kept off
    /// `new()` so an in-process test, which builds its server directly, never
    /// inherits an ambient `HERDR_PANE_ID` and reports at the operator's live
    /// herdr socket. `tests/mcp_handshake.rs` does reach this path: it spawns
    /// the real binary, so it clears the herdr env on the child itself.
    pub(crate) fn with_herdr_pane(
        mut self,
        herdr_pane: Option<herdr_report::PaneReporter>,
    ) -> Self {
        self.herdr_pane = herdr_pane;
        self
    }

    #[tool(
        description = "List of clauth accounts with their cached usage headrooms. A window's \
percentage is how much of it is already used. Call it before picking a `delegate` target. A row \
can carry `disabled`, `login expired`, `org refused`, `no api key`, `key rejected`, \
`token rejected`, `credit cap spent` or `subscription canceled`; when `delegate` refuses an \
account, its refusal names the state, and the fix wherever a command can fix it. `subscription \
canceled` never means a refusal, and `login expired` does not mean one on an account that has its \
own `host` and api key, which delegates on that key. `org refused` stops no delegate on its own \
either: the account still answers or refuses each request itself. `credit cap spent` \
refuses a delegate whose model bills usage credits, and one whose model clauth cannot tell: none \
named, one it cannot place, or an agent run with no model named."
    )]
    async fn profiles(
        &self,
        Parameters(ProfilesArgs { names, scope }): Parameters<ProfilesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let config = load_config().map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        if let Some(raw) = scope.as_deref()
            && !matches!(raw, "all" | "session")
        {
            // An unrecognised scope is refused by name so a typo cannot
            // silently answer the wrong question.
            let payload = serde_json::json!({
                "ok": false,
                "reason": format!(
                    "unrecognized scope \"{}\": accepted \"all\" and \"session\"",
                    echo_name(raw)
                ),
            });
            let prose = render::profiles_prose(&payload);
            return Ok(CallToolResult::error(single_block(prose)));
        }
        if scope.as_deref() == Some("session") {
            // Cross-mode refusal, the same boundary rule as `monitor`'s
            // job/state seam: the session scope answers one account and cannot
            // be narrowed further, so a `names` list is a mistake worth naming
            // rather than silently ignoring — the all-scope arm would have
            // refused an unknown member by name.
            if let Some(names) = names.as_deref()
                && !names.is_empty()
            {
                let payload = serde_json::json!({
                    "ok": false,
                    "reason": "`names` cannot combine with `scope: \"session\"`: the session \
                               scope answers the one account this session runs on; drop `names`",
                });
                let prose = render::profiles_prose(&payload);
                return Ok(CallToolResult::error(single_block(prose)));
            }
            return self.profiles_session(&config);
        }
        let now = now_epoch_secs();

        // Resolve the filter before rendering anything. A name matching nothing
        // is a caller mistake, and silently dropping it would answer with a
        // roster that reads exactly like "that profile is gone".
        let wanted = match names.as_deref() {
            None | Some([]) => None,
            Some(raw) => {
                let (found, unknown): (Vec<_>, Vec<_>) = raw
                    .iter()
                    .map(|n| config.canonical_name(n).ok_or_else(|| n.clone()))
                    .partition(Result::is_ok);
                if !unknown.is_empty() {
                    let missing: Vec<String> =
                        unknown.into_iter().map(Result::unwrap_err).collect();
                    let payload = serde_json::json!({
                        "ok": false,
                        "reason": profile_not_found_cross_harness(
                            &missing.join(", "),
                            ProfileNotFoundFix::OmitFilter
                        ),
                    });
                    let prose = render::profiles_prose(&payload);
                    return Ok(CallToolResult::error(single_block(prose)));
                }
                Some(
                    found
                        .into_iter()
                        .map(Result::unwrap)
                        .collect::<Vec<String>>(),
                )
            }
        };

        let live = crate::live_sessions::LiveTally::collect(&config);
        // Binds ride only a reply that names its accounts: a `names` filter
        // renders every row it names, so each carries them; the unfiltered
        // roster names none and carries none.
        let named = wanted.is_some();
        let profiles: Vec<serde_json::Value> = config
            .profiles
            .iter()
            .filter(|p| {
                wanted
                    .as_ref()
                    .is_none_or(|w| w.iter().any(|n| n == p.name.as_str()))
            })
            .map(|p| {
                let mut row = profile_row(p, &config, now, &live);
                if let Some(binds) = named.then(|| model_binds_row(p)).flatten() {
                    row["models"] = binds;
                }
                row
            })
            .collect();

        // The per-row counts are slices of a tally that may have read less than
        // its whole input; the renderer says so rather than printing a short
        // count as complete.
        let payload = serde_json::json!({
            "profiles": profiles,
            "live_sessions_unknown": live.total().is_none(),
        });
        let prose = render::profiles_prose(&payload);
        Ok(CallToolResult::success(single_block(prose)))
    }

    /// The `scope: "session"` arm: the one row the account THIS session runs on
    /// resolves to, through the same `which::resolve_active` tiers the session
    /// itself resolves by, plus `source`. Rendered through `profile_line` so the
    /// row carries the roster's own guards (the anthropic tier guard included).
    fn profiles_session(&self, config: &AppConfig) -> Result<CallToolResult, ErrorData> {
        // Collect the tally once, before the resolve branch: the stores count
        // whether or not this session resolves to an account, so a failed read
        // must mark the reply even when no row resolves to carry it.
        let live = crate::live_sessions::LiveTally::collect(config);
        let live_sessions_unknown = live.total().is_none();
        let resolved = crate::which::resolve_active(config);
        let mut rows = Vec::with_capacity(1);
        if let Some((name, source)) = resolved.as_ref()
            && let Some(p) = config.find(&ProfileName::from(name.clone()))
        {
            let mut row = profile_row(p, config, now_epoch_secs(), &live);
            // The session scope names its one account by construction, so its
            // row carries the binds the way a `names`-filtered row does.
            if let Some(binds) = model_binds_row(p) {
                row["models"] = binds;
            }
            row["source"] = serde_json::json!(source.as_str());
            rows.push(row);
        }
        let payload = fold_active_live_usage(
            serde_json::json!({
                "scope": "session",
                "profiles": rows,
                "live_sessions_unknown": live_sessions_unknown,
            }),
            config,
            DigestMode::Report(&self.digest),
        );
        let mut prose = render::profiles_prose(&payload);
        // Session facts ride this reply through the same renderers the
        // instructions block uses (placement rule 3: one renderer, two
        // carriers), so a client that drops the block still sees them.
        let auth = crate::which::session_auth();
        prose.push_str("\n\n");
        prose.push_str(&render::switch_effect_note(&auth));
        let probe = crate::runtime::link_mode_of(crate::which::session_config_dir().as_deref());
        if let Some(note) = render::runtime_paths_note(&auth, probe) {
            prose.push_str("\n\n");
            prose.push_str(&note);
        }
        Ok(CallToolResult::success(single_block(prose)))
    }

    #[tool(
        description = "Relink the global `~/.claude` credentials to another account. Whether THIS \
session follows depends on how it reads credentials: the reply says which case it is in, and \
`profiles({scope:\"session\"})` says so before you commit. To use another account without \
disturbing this session, use `delegate`."
    )]
    async fn switch_profile(
        &self,
        Parameters(SwitchArgs { name }): Parameters<SwitchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let config = load_config().map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        // The reply's session-effect note, resolved once: `session_auth` reads
        // the env this server was launched with, which no arm below can move.
        let session_note = render::switch_effect_note(&crate::which::session_auth());

        // Resolve the raw tool argument to a stored profile (case-insensitive)
        // BEFORE any mutation, so the refusal keeps the uniform
        // `profile_not_found` envelope. The authoritative gate — and the
        // half-switched hazard a late refusal guards against — is
        // `actions::ensure_switch_target_ok`.
        let Some(name) = config.canonical_name(&name) else {
            let payload = serde_json::json!({
                "ok": false,
                "reason": profile_not_found_cross_harness(&name, ProfileNotFoundFix::CallProfiles)
            });
            // Refused before any mutation ran, so nothing of ours moved:
            // report like the session-scope roster does (`DigestMode::Report`).
            let payload =
                fold_active_live_usage(payload, &config, DigestMode::Report(&self.digest));
            let mut prose = render::switch_profile_prose(&payload);
            prose.push_str("\n\n");
            prose.push_str(&session_note);
            return Ok(CallToolResult::error(single_block(prose)));
        };
        // The live-delegate guard, BEFORE any mutation: a switch under live
        // runs parks them with this server when the session ends. Refused
        // before anything moved, so the digest reports like the unknown-name
        // arm does.
        if let Some(reason) = live_jobs_guard(now_ms()) {
            let payload = fold_active_live_usage(
                serde_json::json!({ "ok": false, "reason": reason }),
                &config,
                DigestMode::Report(&self.digest),
            );
            let mut prose = render::switch_profile_prose(&payload);
            prose.push_str("\n\n");
            prose.push_str(&session_note);
            return Ok(CallToolResult::error(single_block(prose)));
        }
        let on_divergence = config.state.default_divergence;

        // It can block — a `security` subprocess against its deadline, its
        // AUTH-1 refresh over HTTP — so keep it off the async worker so
        // neither stalls the runtime. Mirrors `delegate`'s `spawn_blocking`.
        // The blocking contract and the shared-handle wrap the refresh path
        // needs are `actions::switch_profile_noninteractive`'s; the deadline
        // constant is `keychain.rs`'s `SECURITY_TIMEOUT`.
        let (config, outcome) = tokio::task::spawn_blocking(move || {
            let config = std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
            let outcome = crate::actions::switch_profile_noninteractive(
                &config,
                &ProfileName::from(name.clone()),
                on_divergence,
                crate::oauth::refresh_result,
                None,
            );
            (config, outcome)
        })
        .await
        .map_err(|e| ErrorData::internal_error(format!("switch task failed: {e}"), None))?;
        #[allow(clippy::expect_used, reason = "mutex poisoning is unrecoverable")]
        let config = config.lock().expect("config mutex poisoned");

        match outcome {
            Ok((previous, active, notice)) => {
                // The mutation ran: reseed silently (`DigestMode::Reseed`).
                let payload = fold_active_live_usage(
                    serde_json::json!({
                        "ok": true,
                        "previous": previous,
                        "active": active,
                    }),
                    &config,
                    DigestMode::Reseed(&self.digest),
                );
                let mut prose = render::switch_profile_prose(&payload);
                if let Some(notice) = notice {
                    prose.push_str("\n\n");
                    prose.push_str(&notice);
                }
                prose.push_str("\n\n");
                prose.push_str(&session_note);
                Ok(CallToolResult::success(single_block(prose)))
            }
            Err(e) => {
                // Failed AFTER the mutation ran, so it may have written on the
                // way out: same reseed (`DigestMode::Reseed`).
                let payload = fold_active_live_usage(
                    serde_json::json!({
                        "ok": false,
                        "reason": e.to_string(),
                        "deferred": matches!(
                            e.kind,
                            crate::actions::SwitchErrorKind::Deferred(_)
                        ),
                    }),
                    &config,
                    DigestMode::Reseed(&self.digest),
                );
                let mut prose = render::switch_profile_prose(&payload);
                prose.push_str("\n\n");
                prose.push_str(&session_note);
                Ok(CallToolResult::error(single_block(prose)))
            }
        }
    }

    #[tool(
        description = "Run a task on another clauth account. `delegate` starts a fresh `claude` \
session on that account and returns its final response. This is like the Agent tool, but the \
agent runs on a different account's login.\n\n\
The delegate knows nothing about this conversation. Put everything it needs into `prompt`.\n\n\
Delegating spends the target account, so pick the account with `profiles` first.\n\n\
A delegate has no time limit. A long blocking call is parked by the host as a Task at ~120s and \
its result arrives as a task notification. A blocking call holds this conversation's turn until \
the delegate returns; use `background: true` plus `monitor` to collect without blocking. To run \
N distinct prompts, issue N parallel calls; `profiles` with one prompt fans the SAME prompt out \
across accounts. A long queue runs the same way: keep a batch of `background: true` calls in \
flight and start the next as each result arrives."
    )]
    async fn delegate(
        &self,
        Parameters(args): Parameters<DelegateArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.delegate_with(args, ProgressSink::from_context(&ctx))
            .await
    }

    /// The whole of `delegate`, minus the peer — the split `monitor_with` made,
    /// for the same two reasons: an in-process caller cannot construct a
    /// `Peer<RoleServer>`, and [`ProgressSink::none`] is exactly what a peer
    /// that sent no `progressToken` gets, so the inner entry is a real path.
    async fn delegate_with(
        &self,
        args: DelegateArgs,
        mut progress: ProgressSink,
    ) -> Result<CallToolResult, ErrorData> {
        let DelegateArgs {
            profiles,
            prompt,
            model,
            cwd,
            env,
            args,
            session_id,
            subagent_type,
            allowed_tools,
            permission_mode,
            result,
            isolated,
            background,
        } = args;
        // Fail closed: a present-but-unparseable value is treated as max depth
        // (refuse), so a corrupt env can never re-enable delegation. Only a truly
        // absent var is depth 0.
        let depth: u32 = match std::env::var(MCP_DEPTH_ENV) {
            Ok(v) => v.trim().parse().unwrap_or(u32::MAX),
            Err(_) => 0,
        };
        if depth >= 1 {
            // The refusal fires before target validation, but the caller's own
            // spelling is known here: name the targets it asked for, each
            // echoed flat and capped so no name it sent can forge a line in
            // the payload or run unbounded. `profiles` is an optional key,
            // present only when the caller named one.
            let payload = match &profiles {
                Some(names) => serde_json::json!({
                    "profiles": names.iter().map(|n| echo_name(n)).collect::<Vec<_>>(),
                    "is_error": true,
                    "result": "delegation depth exceeded (max 1)",
                }),
                None => serde_json::json!({
                    "is_error": true,
                    "result": "delegation depth exceeded (max 1)",
                }),
            };
            let prose = render::delegate_refusal_prose(&payload);
            return Ok(CallToolResult::error(single_block(prose)));
        }

        // A delegate mints a job record, and a mint must not stamp an owner
        // while the startup marker registration is still deciding. The wait
        // runs HERE, before any reserve or spawn, and yields to the runtime
        // between polls: the server runs on a single-threaded runtime, so the
        // blocking wait this replaces stalled every other request (a
        // `profiles` call, a cancel, a monitor check) for its whole bound.
        jobs::wait_for_server_marker_async(jobs::marker_wait_deadline()).await;

        let Some(raw_prompt) = prompt.as_deref() else {
            return Ok(delegate_refusal(
                "`prompt` must be given: the task text, or a path to a prompt file",
            ));
        };
        if raw_prompt.starts_with('-') {
            return Ok(delegate_refusal(PROMPT_LEADING_DASH_REFUSAL));
        }
        // The `--agent` shadow rule: a typed flag and its raw `args` spelling are
        // the same decision spelled twice, so refuse rather than guess
        // precedence. The same shape the later typed flags reuse.
        if subagent_type.is_some() && args.as_ref().is_some_and(|a| args_carry_flag(a, "--agent")) {
            return Ok(delegate_refusal(
                "`subagent_type` cannot combine with `--agent` in `args`: drop one",
            ));
        }
        // The same shadow rule for the two permission flags, over both raw
        // spellings the caller can use.
        if allowed_tools.is_some()
            && args.as_ref().is_some_and(|a| {
                args_carry_flag(a, "--allowedTools") || args_carry_flag(a, "--allowed-tools")
            })
        {
            return Ok(delegate_refusal(
                "`allowed_tools` cannot combine with `--allowedTools` in `args`: drop one",
            ));
        }
        if permission_mode.is_some()
            && args
                .as_ref()
                .is_some_and(|a| args_carry_flag(a, "--permission-mode"))
        {
            return Ok(delegate_refusal(
                "`permission_mode` cannot combine with `--permission-mode` in `args`: drop one",
            ));
        }
        // clauth owns the session id: it pins the id the child runs under and
        // exports it as `CLAUTH_DELEGATE_SESSION_ID`, which hook exemptions
        // key on. A raw flag landing after the pin (caller `args` run last)
        // would move the child off that id and silently break the equality,
        // and a resume form clauth cannot pin would run a session it never
        // judged. A flag that resumes a session is refused whatever it is.
        if args.as_ref().is_some_and(|a| {
            args_carry_flag(a, "--session-id")
                || args_carry_flag(a, "--resume")
                || args_carry_flag(a, "-r")
                || args_carry_flag(a, "--fork-session")
                || args_carry_flag(a, "--from-pr")
                || args_carry_flag(a, "--teleport")
        }) {
            return Ok(delegate_refusal(
                "`args` cannot carry `--session-id`, `--resume`/`-r`, `--fork-session`, \
                 `--from-pr` or `--teleport`: clauth pins the delegate's session id and \
                 exports it as `CLAUTH_DELEGATE_SESSION_ID`; resume through the `session_id` \
                 argument",
            ));
        }
        // `--managed-settings` reaches Claude Code's policy tier, which merges
        // above the flag tier clauth's own `--settings` rides, so a model's
        // value there could shorten the shared store's retention. Every word is
        // scanned, not just the option slice: claude's parser and clauth's can
        // disagree on where options end (a `--` one takes as a value flag's
        // value), and claude then reads a word clauth called an operand as an
        // option.
        if args
            .as_ref()
            .is_some_and(|a| words_carry_flag(a, "--managed-settings"))
        {
            return Ok(delegate_refusal(
                "`args` cannot carry `--managed-settings`: it is Claude Code's SDK-only policy \
                 tier, which outranks every setting clauth passes",
            ));
        }
        // One fold decides both `--settings` refusals. A walk ending in `Err`
        // (a `--settings` with no word left to take) is an argv Claude's own
        // parser refuses, and the passthrough a failed walk falls back to would
        // hand over every earlier `--settings` word as the model wrote it,
        // merged into nothing. A `--settings` word the fold leaves in its output
        // is one clauth did not merge, whether after `--` or taken as another
        // flag's value, and Claude Code 2.1.326's own early settings reader
        // takes the last `--settings` hit and skips a word only after a flag it
        // knows exactly, so such a word can win over the file clauth passes: it
        // is refused wherever it sits.
        if let Some(args) = args.as_ref() {
            match crate::cc_exempt::fold_settings_args(args) {
                Err(()) => {
                    return Ok(delegate_refusal(
                        "`args` cannot end in a `--settings` with no value: claude would refuse it",
                    ));
                }
                Ok((_, clean)) if words_carry_flag(&clean, "--settings") => {
                    return Ok(delegate_refusal(
                        "`args` cannot carry a `--settings` after `--` or as another flag's \
                         value: claude would read it in place of the settings clauth passes",
                    ));
                }
                Ok(_) => {}
            }
        }
        // The result mode is a closed set: unset means inline, `"file"` means
        // the envelope lands on disk and the reply carries path + sha256 + cost.
        let result_file = match result.as_deref() {
            None => false,
            Some("file") => true,
            Some(other) => {
                return Ok(delegate_refusal(&format!(
                    "unrecognized result \"{}\": accepted \"file\"",
                    echo_name(other)
                )));
            }
        };

        let config = load_config().map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        delegate_config_loaded();
        let isolation = if isolated.unwrap_or(false) {
            Isolation::Isolated
        } else {
            Isolation::Shared
        };

        // Which accounts to spend, in canonical spelling, resolved BEFORE any
        // spawn or read. One name is one target (blocking unless `background`);
        // two or more fan out, one delegate per account, blocking unless
        // `background` is set.
        enum Target {
            One(String),
            Many(Vec<String>),
        }
        let raw: Vec<String> = profiles.unwrap_or_default();
        let target = if raw.len() == 1 {
            let Some(name) = config.canonical_name(&raw[0]) else {
                return Ok(delegate_refusal(&profile_not_found_cross_harness(
                    &raw[0],
                    ProfileNotFoundFix::CallProfiles,
                )));
            };
            Target::One(name)
        } else if raw.is_empty() {
            // With no name given, a `session_id` can still name one — see
            // `hook_note::told_account` — and a resume is exactly "keep
            // spending where this session ran". The inferred name takes the
            // same `Target::One` path an explicit one does, so
            // canonicalization and preflight stay shared. No `session_id`, or
            // none attributable, refuses — with the fix named, since the
            // reader is a model that can run it.
            match session_id.as_deref() {
                Some(id) => match crate::hook_note::told_account(id) {
                    Some(name) => {
                        let Some(name) = config.canonical_name(&name) else {
                            return Ok(delegate_refusal(&profile_not_found_cross_harness(
                                &name,
                                ProfileNotFoundFix::CallProfiles,
                            )));
                        };
                        Target::One(name)
                    }
                    None => {
                        // The id is echoed into the refusal and used nowhere
                        // else, and this arm fires exactly for ids the record
                        // check refused — unbounded length included. Bound the
                        // echo the way every other error payload is bounded.
                        return Ok(delegate_refusal(&format!(
                            "can't tell which account session '{}' ran on; pass `profiles` \
                             naming the account to spend",
                            echo_name(id)
                        )));
                    }
                },
                None => {
                    return Ok(delegate_refusal(
                        "`profiles` is empty: name at least one profile",
                    ));
                }
            }
        } else {
            // The fan-out pre-flight's demand inputs, read once for the whole
            // set of members: the outgoing env keys the demand resolves from,
            // and the credit-billed families each demand is judged against. A
            // blocking single target never reaches this arm, so it pays no
            // read it would not use.
            let stale_env_keys = crate::actions::outgoing_env_keys_now(&config)
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            let credit_billed = crate::claude_json::credit_billed_families();
            // A fan-out carrying `session_id` resumes that session on every
            // member, so its pre-flight judges the resume's own workspace,
            // exactly as the single-background arm does. Best-effort: an
            // unresolvable transcript falls back to the caller cwd; the actual
            // spawn refuses it for itself. The resumed session's agent rides in
            // as `--agent` (the same fold `delegate_families` makes), so the
            // demand below sees it without a second resume parameter.
            let (workspace, resume_agent) =
                resolve_resume_workspace_off_runtime(session_id.as_deref())
                    .await
                    .map(|(ws, agent)| (Some(ws), agent))
                    .unwrap_or((None, None));
            let mut demand_args = args.clone().unwrap_or_default();
            if let Some(agent) = resume_agent
                && crate::start::parsed_agent_arg(&demand_args).is_none()
            {
                demand_args.push("--agent".to_owned());
                demand_args.push(agent);
            }
            match resolve_fanout(
                &config,
                &raw,
                model.as_deref(),
                subagent_type.as_deref(),
                isolation,
                &stale_env_keys,
                &credit_billed,
                &demand_args,
                env.as_ref().unwrap_or(&HashMap::new()),
                spawn_cwd(workspace, cwd.as_deref()).as_deref(),
            ) {
                Ok(names) => Target::Many(names),
                Err(reason) => return Ok(delegate_refusal(&reason)),
            }
        };

        // Resolve the prompt text once, before any spawn, so a fan-out reuses one
        // read across every account. A path-detected miss refuses here, naming
        // the path, the cwd and the fix, rather than spending a window on a
        // prompt that was meant to be read from disk.
        let prompt: std::sync::Arc<str> = if prompt_is_path(raw_prompt, cwd.as_deref()) {
            let path = raw_prompt.trim_start();
            match read_prompt_path(cwd.as_deref(), path) {
                Ok(text) => text.into(),
                Err(reason) => return Ok(delegate_refusal(&reason)),
            }
        } else {
            raw_prompt.to_string().into()
        };

        let origin = DelegateOrigin::resolve(&config, session_id.as_deref(), cwd.as_deref());

        if background.unwrap_or(false) {
            match target {
                Target::One(name) => {
                    // Refuse a target `delegate` must not spend on BEFORE the
                    // job file is reserved: the caller gets the refusal
                    // synchronously, never a running job whose collected result
                    // carries it. The blocking path runs the same gates
                    // inside `run_delegate`; `resolve_fanout` runs them per
                    // fan-out member.
                    let name_pn = ProfileName::from(name.clone());
                    let target = config.find(&name_pn).ok_or_else(|| {
                        ErrorData::internal_error(
                            "resolved target missing from config".to_string(),
                            None,
                        )
                    })?;
                    // The single-background arm's pre-flight demand inputs,
                    // read only here: a blocking target re-reads them inside
                    // `run_delegate`, so a handler-wide read would parse
                    // `~/.claude.json` twice for that path.
                    let stale_env_keys = crate::actions::outgoing_env_keys_now(&config)
                        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
                    let credit_billed = crate::claude_json::credit_billed_families();
                    let extra_args = args.unwrap_or_default();
                    let caller_env = env.unwrap_or_default();
                    // A resume spawns in the transcript's workspace, so the
                    // demand must read that directory's project settings, not
                    // the caller's cwd (mirrors `run_delegate`). Best-effort:
                    // an unresolvable transcript falls back to the caller cwd —
                    // the spend gates here do not own the resume resolution,
                    // which the actual spawn refuses for itself. The resumed
                    // session's own agent is folded into the demand too.
                    let (workspace, resume_agent) =
                        resolve_resume_workspace_off_runtime(session_id.as_deref())
                            .await
                            .map(|(ws, agent)| (Some(ws), agent))
                            .unwrap_or((None, None));
                    let (models, families, agent_without_model, unknown) = delegate_families(
                        target,
                        isolation,
                        model.as_deref(),
                        subagent_type.as_deref(),
                        &extra_args,
                        &caller_env,
                        &stale_env_keys,
                        spawn_cwd(workspace, cwd.as_deref()).as_deref(),
                        resume_agent.as_deref(),
                    );
                    if let Err(reason) = preflight_target(
                        target,
                        &config,
                        &name_pn,
                        &models,
                        &families,
                        agent_without_model.as_deref(),
                        unknown,
                        &credit_billed,
                    ) {
                        return Ok(delegate_refusal(&reason));
                    }
                    let opts = BackgroundOpts {
                        prompt,
                        model,
                        cwd,
                        env: caller_env,
                        extra_args,
                        resume: session_id.clone(),
                        subagent_type: subagent_type.clone(),
                        allowed_tools: allowed_tools.clone(),
                        permission_mode: permission_mode.clone(),
                        result_file,
                        isolation,
                        depth,
                    };
                    // Resolved once, at call time, so the handle and the job
                    // record agree with each other and with where the child
                    // actually routes. A later profile edit changes none of
                    // the three.
                    let endpoint = delegate_call_endpoint(&name, &opts.env);
                    let provider = delegate_call_provider(&name, &opts.env);
                    let reserved = reserve_background_job(
                        &name,
                        endpoint.clone(),
                        provider.clone(),
                        isolation,
                        origin,
                    )
                    .map_err(|e| ErrorData::internal_error(e, None))?;
                    let job_id = reserved.spec.job_id.clone();
                    let started_at = reserved.spec.started_at;
                    // Commits to launch: the job file is reserved and the task
                    // spawns next. `begin` marks one delegate in flight; the
                    // matching `idle` is `herdr_report::InFlightGuard`'s.
                    if let Some(pane) = &self.herdr_pane {
                        pane.begin();
                    }
                    launch_background_delegate(
                        name.clone(),
                        opts,
                        reserved,
                        self.herdr_pane.clone(),
                    );
                    // The handle carries the same footer the blocking reply
                    // does: a caller that takes the job id instead of the
                    // output must still hear what it just spent.
                    let payload = fold_delegate_live_usage(
                        serde_json::json!({
                            "job_id": job_id,
                            "profile": name,
                            "started_at": started_at,
                            "status": "running",
                        }),
                        &ProfileName::from(name.clone()),
                        endpoint,
                        provider,
                        now_epoch_secs(),
                        DigestMode::Report(&self.digest),
                    );
                    let mut prose = render::delegate_prose(&payload);
                    if result_file {
                        let path = result_file_path(&job_id)
                            .map_err(|e| ErrorData::internal_error(e, None))?;
                        prose.push_str(&format!(
                            "\nresult will be written to {} at finish",
                            path.display()
                        ));
                    }
                    return Ok(CallToolResult::success(single_block(prose)));
                }
                Target::Many(names) => {
                    let extra_args = args.unwrap_or_default();
                    let opts = BackgroundOpts {
                        prompt,
                        model,
                        cwd,
                        env: env.unwrap_or_default(),
                        extra_args,
                        resume: session_id.clone(),
                        subagent_type: subagent_type.clone(),
                        allowed_tools: allowed_tools.clone(),
                        permission_mode: permission_mode.clone(),
                        result_file,
                        isolation,
                        depth,
                    };
                    // Reserve every job file BEFORE the first spawn: the reserve
                    // is the only fallible step left here (ENOSPC / perms on the
                    // jobs dir; the target pre-flight already ran in
                    // `resolve_fanout`), so a failure spends no window and loses
                    // no job id. The ids already reserved exist nowhere else;
                    // drop them and keep the all-or-nothing contract.
                    let mut reserved = Vec::with_capacity(names.len());
                    for name in &names {
                        match reserve_background_job(
                            name,
                            delegate_call_endpoint(name, &opts.env),
                            delegate_call_provider(name, &opts.env),
                            isolation,
                            origin.clone(),
                        ) {
                            Ok(job) => reserved.push(job),
                            Err(reason) => {
                                for job in reserved {
                                    job.abandon();
                                }
                                return Ok(delegate_refusal(&reason));
                            }
                        }
                    }
                    let now = now_epoch_secs();
                    let mut jobs = Vec::with_capacity(names.len());
                    let mut result_ids = Vec::with_capacity(names.len());
                    for (name, job) in names.iter().zip(reserved) {
                        if let Some(pane) = &self.herdr_pane {
                            pane.begin();
                        }
                        let job_id = job.spec.job_id.clone();
                        result_ids.push(job_id.clone());
                        let started_at = job.spec.started_at;
                        // The reservation's own answer, so a row agrees with
                        // the record it names rather than re-resolving and
                        // hoping nothing moved.
                        let endpoint = job.spec.endpoint.clone();
                        let provider = job.spec.provider.clone();
                        launch_background_delegate(
                            name.clone(),
                            opts.clone(),
                            job,
                            self.herdr_pane.clone(),
                        );
                        // Each row carries its OWN target's headroom: the
                        // caller just spent one window per account and decides
                        // per account. `Skip`, never `Report` — a per-row
                        // report would consume the delta N times; see
                        // `DigestMode`.
                        jobs.push(fold_delegate_live_usage(
                            serde_json::json!({
                                "job_id": job_id,
                                "profile": name,
                                "started_at": started_at,
                                "status": "running",
                            }),
                            &ProfileName::from(name.clone()),
                            endpoint,
                            provider,
                            now,
                            DigestMode::Skip,
                        ));
                    }
                    let mut payload = serde_json::json!({ "jobs": jobs });
                    // One digest for the whole call, top-level beside `jobs`,
                    // exactly where the batch collect path carries its own.
                    if let Some(delta) = DigestMode::Report(&self.digest).folded() {
                        payload["since_your_last_call"] = delta;
                    }
                    let mut prose = render::delegate_fanout_prose(&payload);
                    if result_file {
                        let paths = result_ids
                            .iter()
                            .filter_map(|id| {
                                result_file_path(id)
                                    .ok()
                                    .map(|p| format!("{} -> {}", id, p.display()))
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !paths.is_empty() {
                            prose.push_str("\nresults will be written to:");
                            prose.push_str(&format!("\n{paths}"));
                        }
                    }
                    return Ok(CallToolResult::success(single_block(prose)));
                }
            }
        }

        // Blocking delegates: one name runs one account, several run every
        // account at once and wait for all of them.
        let target = match target {
            Target::One(target) => target,
            Target::Many(names) => {
                let extra_args = args.unwrap_or_default();
                let opts = BackgroundOpts {
                    prompt,
                    model,
                    cwd,
                    env: env.unwrap_or_default(),
                    extra_args,
                    resume: session_id.clone(),
                    subagent_type: subagent_type.clone(),
                    allowed_tools: allowed_tools.clone(),
                    permission_mode: permission_mode.clone(),
                    result_file,
                    isolation,
                    depth,
                };
                // A Handoff and a spawn per member, joined as one; no job file
                // is minted on the happy path. `opts` clones per member so the
                // one prompt read serves every account.
                let mut handles = Vec::with_capacity(names.len());
                let mut handoffs = Vec::with_capacity(names.len());
                let mut starts = Vec::with_capacity(names.len());
                for name in &names {
                    if let Some(pane) = &self.herdr_pane {
                        pane.begin();
                    }
                    let started_at = now_ms();
                    starts.push(started_at);
                    let handoff = Handoff::blocking(MintSpec {
                        profile: name.clone(),
                        started_at,
                        endpoint: delegate_call_endpoint(name, &opts.env),
                        provider: delegate_call_provider(name, &opts.env),
                        isolation,
                        origin: origin.clone(),
                    });
                    handles.push(spawn_delegate(
                        name.clone(),
                        opts.clone(),
                        std::sync::Arc::clone(&handoff),
                        self.herdr_pane.clone(),
                    ));
                    handoffs.push(handoff);
                }
                let ct = progress.cancel_token();
                let label = names.join("`, `");
                let joined = join_all_ticking(
                    handles,
                    &ct,
                    || hand_off_members(&names, &handoffs, &starts),
                    async move |elapsed: Duration| {
                        progress
                            .tick(|| format!("delegate on `{label}` · {}s", elapsed.as_secs()))
                            .await;
                    },
                )
                .await;

                // The reply's freshness is about when it is written, so the
                // epoch second is read after every run lands, matching the
                // single-delegate path.
                let now = now_epoch_secs();
                match joined {
                    JoinedAll::Ran { values, abandoned } => {
                        let rows = fold_fanout_rows(&names, &opts.env, values, now);
                        let is_error = fanout_is_error(&rows);
                        let mut payload = serde_json::json!({ "results": rows });
                        // One digest for the whole call, top-level beside
                        // `results`, exactly where the batch collect path
                        // carries its own.
                        if let Some(delta) = delegate_digest_mode(&self.digest, abandoned).folded()
                        {
                            payload["since_your_last_call"] = delta;
                        }
                        let prose = render::delegate_fanout_results_prose(&payload);
                        if result_file {
                            let id = jobs::new_job_id(now_ms());
                            match write_result_file(&id, &payload) {
                                Ok((path, sha256)) => {
                                    return Ok(result_file_reply(
                                        &path, &sha256, &payload, is_error,
                                    ));
                                }
                                Err(reason) => logline!(
                                    "clauth: result file write failed: {reason}; falling back to inline"
                                ),
                            }
                        }
                        if is_error {
                            return Ok(CallToolResult::error(single_block(prose)));
                        }
                        return Ok(CallToolResult::success(single_block(prose)));
                    }
                    JoinedAll::HandedOff(members) => {
                        // The caller abandoned the fan-out while at least one
                        // child was still spending; every member that handed off
                        // keeps running as a background job. This reply is never
                        // sent (see `jobs`), so it is built for shape and
                        // `Skip` (`DigestMode`) keeps the digest from consuming
                        // a delta into a reply that does not exist.
                        let names_and_ids = members
                            .iter()
                            .map(|m| format!("`{}` as job `{}`", m.profile, m.job_id))
                            .collect::<Vec<_>>()
                            .join(", ");
                        logline!("clauth: abandoned delegate fan-out continues: {names_and_ids}");
                        let jobs = members
                            .into_iter()
                            .map(|m| {
                                let HandedOffMember {
                                    job_id,
                                    profile,
                                    started_at,
                                } = m;
                                fold_delegate_live_usage(
                                    serde_json::json!({
                                        "job_id": job_id,
                                        "profile": &profile,
                                        "started_at": started_at,
                                        "status": "running",
                                    }),
                                    &ProfileName::from(profile.clone()),
                                    delegate_call_endpoint(&profile, &opts.env),
                                    delegate_call_provider(&profile, &opts.env),
                                    now,
                                    DigestMode::Skip,
                                )
                            })
                            .collect::<Vec<_>>();
                        let payload = serde_json::json!({ "jobs": jobs });
                        return Ok(CallToolResult::success(single_block(
                            render::delegate_fanout_prose(&payload),
                        )));
                    }
                }
            }
        };
        let extra_args = args.unwrap_or_default();
        let opts = BackgroundOpts {
            prompt,
            model,
            cwd,
            env: env.unwrap_or_default(),
            extra_args,
            resume: session_id.clone(),
            subagent_type: subagent_type.clone(),
            allowed_tools: allowed_tools.clone(),
            permission_mode: permission_mode.clone(),
            result_file,
            isolation,
            depth,
        };
        // Resolved once, at call time, so the blocking reply and a job file
        // minted by a hand-off carry the same answer. A caller `env` override
        // retargets this one run without touching the profile.
        let endpoint = delegate_call_endpoint(&target, &opts.env);
        let provider = delegate_call_provider(&target, &opts.env);
        let started_at = now_ms();
        // A blocking run owns no job file yet. It gets one the moment its caller
        // walks away from a child that is already spending.
        let handoff = Handoff::blocking(MintSpec {
            profile: target.clone(),
            started_at,
            endpoint: endpoint.clone(),
            provider: provider.clone(),
            isolation,
            origin,
        });
        // Commits to spawn: from here the delegate is in flight. `begin` marks
        // one in flight; the matching `idle` is `herdr_report::InFlightGuard`'s.
        if let Some(pane) = &self.herdr_pane {
            pane.begin();
        }
        let handle = spawn_delegate(
            target.clone(),
            opts,
            std::sync::Arc::clone(&handoff),
            self.herdr_pane.clone(),
        );
        let ct = progress.cancel_token();
        let label = target.clone();
        let joined = join_ticking(
            handle,
            &ct,
            || handoff.hand_off(),
            async move |elapsed: Duration| {
                progress
                    .tick(|| format!("delegate on `{label}` · {}s", elapsed.as_secs()))
                    .await;
            },
        )
        .await
        .map_err(|e| ErrorData::internal_error(format!("delegate task panicked: {e}"), None))?;

        let (envelope, abandoned) = match joined {
            Joined::Ran { value, abandoned } => (value, abandoned),
            // The caller abandoned the call while the child was still spending,
            // so the run went on as a background job instead of throwing its
            // result away.
            //
            // This reply is never sent: rmcp (`service.rs`, 3.4.0-3.9.0) removes the
            // request from `local_ct_pool` when the `notifications/cancelled`
            // arrives, and the response path drops any message whose id is no
            // longer in that pool — "dropping response for cancelled request" —
            // before it reaches the transport. So it is built for shape rather
            // than for a reader: the background path's own handle payload, the
            // honest answer if this ever does reach one, and `Skip`
            // (`DigestMode`) on the digest, which would otherwise consume a
            // delta into a reply that does not exist. The id reaches an
            // operator through the log line.
            Joined::HandedOff(job_id) => {
                logline!("clauth: abandoned delegate on `{target}` continues as job `{job_id}`");
                let payload = serde_json::json!({
                    "job_id": job_id,
                    "profile": target,
                    "started_at": started_at,
                    "status": "running",
                });
                return Ok(CallToolResult::success(single_block(
                    render::delegate_prose(&payload),
                )));
            }
        };

        let payload = fold_delegate_live_usage(
            envelope,
            &ProfileName::from(target.clone()),
            endpoint,
            provider,
            now_epoch_secs(),
            delegate_digest_mode(&self.digest, abandoned),
        );
        let is_error = envelope_reports_failure(&payload);
        if result_file {
            // The blocking run mints no job file on the happy path, so mint a
            // result id from the same start time the hand-off would. A failed
            // write falls back to the inline body rather than losing the result.
            let id = jobs::new_job_id(started_at);
            match write_result_file(&id, &payload) {
                Ok((path, sha256)) => {
                    return Ok(result_file_reply(&path, &sha256, &payload, is_error));
                }
                Err(reason) => {
                    logline!("clauth: result file write failed: {reason}; falling back to inline")
                }
            }
        }
        let prose = render::delegate_prose(&payload);
        if is_error {
            Ok(CallToolResult::error(single_block(prose)))
        } else {
            Ok(CallToolResult::success(single_block(prose)))
        }
    }

    #[tool(
        description = "Check, collect, or stop a background `delegate` by providing `job_ids`. \
With `job_ids`: a running job reports its account, elapsed time, and its latest output. A \
finished job also hands back its result; a batch over finished jobs writes each envelope to a \
result file and reports one compact entry per job — status, cost, path, sha256 and the \
result's first line; Read the file for the body. With `job_ids` and `cancel: true`, the named \
jobs are asked to stop and each hands back whatever it produced.\n\n\
Without `job_ids`: lists at most 10 delegates clauth holds, live runs first. An interrupted \
blocking `delegate` (its caller walked away mid-run) keeps running as a background job, and that \
listing is where you find its id."
    )]
    async fn monitor(
        &self,
        Parameters(args): Parameters<MonitorArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.monitor_with(args).await
    }

    /// The whole of `monitor`, minus the peer. Split out because an in-process
    /// caller cannot construct a `Peer<RoleServer>` — that is every test call
    /// site.
    async fn monitor_with(&self, args: MonitorArgs) -> Result<CallToolResult, ErrorData> {
        let MonitorArgs { job_ids, cancel } = args;
        // Cross-mode and bad-value refusals, by name: a rule the server refuses
        // by name is one the description does not have to teach (placement rule
        // 4). Same shape as the `profiles` handler's `scope` refusal.
        let refuse = |reason: &str| {
            let payload = serde_json::json!({ "is_error": true, "result": reason });
            Ok(CallToolResult::error(single_block(
                render::monitor_job_prose(&payload),
            )))
        };
        let cancel = cancel == Some(true);
        if cancel && job_ids.is_none() {
            return refuse("`cancel` orders a set of jobs, so name `job_ids` or drop it");
        }
        // Structural validation, THEN the destructive op. A list this refuses
        // must not have stopped anything on its way to being refused, and a
        // cancel has no undo.
        if let Some(reason) = job_ids.as_deref().and_then(job_ids_refusal) {
            return refuse(&reason);
        }
        // Asked BEFORE the read, so the runs are already stopping while this
        // reply reports their current state.
        let watch = cancel.then(|| CancelWatch::ask(job_ids.as_deref().unwrap_or_default()));
        let reply = match job_ids {
            // One id keeps the single-job reply shape; several collect as a
            // batch. Both arms take a list `job_ids_refusal` already cleared.
            Some(ids) if ids.len() == 1 => {
                monitor_one(ids.into_iter().next().unwrap_or_default(), &self.digest).await
            }
            Some(ids) => monitor_batch(ids, &self.digest).await,
            // No ids: the listing, which is the one thing `job_ids` cannot ask
            // for because asking needs an id you do not have.
            None => {
                let mut payload = serde_json::json!({});
                fold_jobs_listing(&mut payload, now_ms());
                let prose = render::monitor_state_prose(&payload);
                Ok(CallToolResult::success(single_block(prose)))
            }
        };
        let note = watch.map(CancelWatch::note).filter(|note| !note.is_empty());
        match note {
            Some(note) => reply.map(|r| prepend_note(r, &note)),
            None => reply,
        }
    }
}

/// Env var carrying the MCP delegation depth; the child `claude` inherits
/// `depth+1` so a delegate cannot itself delegate (hard cap at 1).
const MCP_DEPTH_ENV: &str = "CLAUTH_MCP_DEPTH";

/// Env var naming the session id the delegate's `claude` runs under. It
/// inherits to every process the delegate starts, so a consumer keying an
/// exemption on it must match the payload's `session_id`, never the value's
/// presence — the objective-first hook is the consumer this exists for.
const DELEGATE_SESSION_ENV: &str = "CLAUTH_DELEGATE_SESSION_ID";

/// Env var naming the job id of the run a delegate process belongs to. It
/// inherits to every process the delegate starts — the escaped ones a Bash
/// call leaves in its own session included — so a stop that cannot reach them
/// by process group sweeps by this exact tag ([`jobs::stop_tagged`]).
const DELEGATE_JOB_ENV: &str = "CLAUTH_DELEGATE_JOB_ID";

/// Poll interval mirroring `start.rs`'s `wait_for_child` cadence.
const RUN_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How long the post-exit take waits, in total, for the stdout and stderr
/// readers' EOF signals: a live child's pipes drain in microseconds, so the
/// grace only covers reader scheduling, never a grandchild still holding a
/// pipe open.
const PIPE_EOF_GRACE: Duration = Duration::from_millis(250);

/// [`PIPE_EOF_GRACE`] on the host-exit path, where the take delays the stopped
/// record the exit drain waits on. That drain's 450 ms (`EXIT_STOP_WAIT`)
/// already spends up to `RUN_POLL_INTERVAL` (50 ms) for the run's loop to
/// notice the flag, `GROUP_STOP_GRACE` (300 ms) plus one ~30 ms
/// tagged-process walk and a 20 ms poll overshoot in the stop, and 10 ms of
/// its own polling; 20 ms here leaves the take, the teardown and the record
/// write the rest of the 450, where the full grace would push the write well
/// past it. Bytes a reader has not stored by then miss the capture — the
/// trade the drain's bound already makes — and a write the drain still misses
/// falls to the next server's sweep backstop.
const EXIT_PIPE_EOF_GRACE: Duration = Duration::from_millis(20);

/// Test seam: counts the runs whose host-exit path selected
/// [`EXIT_PIPE_EOF_GRACE`] — the term that keeps the stopped record's write
/// inside the exit drain — so a test binds the SELECTION instead of the
/// drain's timing, which a starved supervision-loop thread can miss on a
/// loaded box. Zero in production: the seam never compiles into the binary.
#[cfg(test)]
static HOST_EXIT_EOF_GRACE_TAKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Everything a blocking `delegate` call needs from its own request: the peer
/// plus the progress token it supplied, and the throttle clock and monotonic
/// counter those need (rmcp's `progress` field must strictly increase across one
/// request's notifications), plus the cancellation token the join loop races its
/// sleep against.
///
/// A notification is best-effort. A dropped transport ends the request anyway,
/// and a failed one must never fail the call it was describing.
pub(crate) struct ProgressSink {
    channel: Option<(rmcp::Peer<RoleServer>, rmcp::model::ProgressToken)>,
    /// Fired when the client sends `notifications/cancelled` for this request.
    /// rmcp cancels it but awaits the handler future bare, so nothing ends the
    /// call unless a loop reads this.
    ct: tokio_util::sync::CancellationToken,
    sent: f64,
    /// Tokio's clock, not the std one. Identical outside a paused runtime —
    /// every tick happens inside a wait loop tokio is already driving — and it
    /// is what lets a test advance the throttle window instead of sleeping
    /// through it.
    last: Option<tokio::time::Instant>,
    /// Test-only stand-in for the peer: what a tick would have put on the wire.
    /// `None` on every sink a real request builds, so the shipped shape is the
    /// two-field one above.
    #[cfg(test)]
    recorded: Option<Vec<String>>,
}

impl ProgressSink {
    /// A sink with no channel — the same state [`Self::from_context`] builds
    /// for a peer that sent no `progressToken`, reachable directly so an
    /// in-process caller, which cannot construct a `Peer<RoleServer>`, still
    /// drives the real handler.
    #[cfg(test)]
    pub(crate) fn none() -> Self {
        Self {
            channel: None,
            ct: tokio_util::sync::CancellationToken::new(),
            sent: 0.0,
            last: None,
            recorded: None,
        }
    }

    /// A sink that RECORDS what it would have sent instead of holding a peer.
    ///
    /// Without it, [`Self::tick`]'s throttle and the message it builds are both
    /// unreachable under test: `Peer<RoleServer>` cannot be constructed
    /// in-process, and a channel-less sink returns before either one runs. So
    /// this is not scaffolding around a tested path — it is the only way that
    /// path is executed at all.
    #[cfg(test)]
    pub(crate) fn recording() -> Self {
        Self {
            recorded: Some(Vec::new()),
            ..Self::none()
        }
    }

    /// Every message this sink has taken, in order.
    #[cfg(test)]
    pub(crate) fn recorded(&self) -> &[String] {
        self.recorded.as_deref().unwrap_or_default()
    }

    /// Whether anything is listening: a real peer supplied a `progressToken`, or
    /// a test recording sink is standing in for one.
    fn has_destination(&self) -> bool {
        #[cfg(test)]
        {
            self.channel.is_some() || self.recorded.is_some()
        }
        #[cfg(not(test))]
        {
            self.channel.is_some()
        }
    }

    /// This call's cancellation token, for a join loop that races its sleep
    /// against it — and for a test that needs to fire one. The real token
    /// arrives on the request.
    pub(crate) fn cancel_token(&self) -> tokio_util::sync::CancellationToken {
        self.ct.clone()
    }

    fn from_context(ctx: &RequestContext<RoleServer>) -> Self {
        Self {
            channel: ctx
                .meta
                .get_progress_token()
                .map(|token| (ctx.peer.clone(), token)),
            ct: ctx.ct.clone(),
            sent: 0.0,
            last: None,
            #[cfg(test)]
            recorded: None,
        }
    }

    /// Send one progress line, at most once per [`HEARTBEAT_INTERVAL`]. The
    /// message is built lazily so a throttled tick costs nothing.
    async fn tick(&mut self, message: impl FnOnce() -> String) {
        let now = tokio::time::Instant::now();
        if !self.has_destination()
            || self
                .last
                .is_some_and(|t| now.duration_since(t) < HEARTBEAT_INTERVAL)
        {
            return;
        }
        self.last = Some(now);
        self.sent += 1.0;
        let message = message();
        // Test-only, and it returns: a recording sink holds no peer, so there
        // is nothing below it to run.
        #[cfg(test)]
        if let Some(log) = self.recorded.as_mut() {
            log.push(message);
            return;
        }
        if let Some((peer, token)) = self.channel.as_ref() {
            let param = rmcp::model::ProgressNotificationParam::new(token.clone(), self.sent)
                .with_message(message);
            let _ = peer.notify_progress(param).await;
        }
    }
}
/// Await a spawned delegate, sending the caller one progress line per
/// [`HEARTBEAT_INTERVAL`] until it lands.
///
/// Claude Code aborts a stdio tool call that has sent nothing for 30 minutes,
/// and every notification re-anchors that clock. A blocking `delegate` sent
/// none, which only ever mattered because a wall clock capped the run below the
/// abort; with a streaming run given no wall clock at all, a blocking run past
/// 30 minutes is expected rather than pathological, and without this the call
/// dies while the child keeps spending the target's window.
///
/// `tick` is a callback rather than the [`ProgressSink`] itself, for the reason
/// `read_stdout`'s heartbeat sink is one: an in-process caller cannot build a
/// `Peer<RoleServer>`, so a sink handed in here would swallow every notification
/// and the throttle would have nothing to prove itself against.
///
/// The send is awaited INSIDE the loop, so a backed-up transport leaves the join
/// unpolled for its duration and delays the finished envelope by that much.
/// Accepted rather than fixed: moving the send off the loop costs a spawned task
/// plus a channel, and a transport blocked long enough to matter has already
/// ended the request — a notification is best-effort for exactly that reason
/// ([`ProgressSink`]). It cannot drop the envelope, and it cannot orphan the
/// child, which keeps running on the blocking pool either way.
///
/// On `notifications/cancelled` the ticking stops — there is no point notifying
/// a request id that is gone — and `on_abandon` decides what becomes of the run.
/// A run with a child already spending the target's window is handed off to a
/// job file and this returns [`Joined::HandedOff`], leaving the task to finish
/// detached; anything else keeps the join and waits it out silently, because
/// rmcp awaits the tool handler bare and nothing else would ever read it.
async fn join_ticking<T>(
    handle: tokio::task::JoinHandle<T>,
    ct: &tokio_util::sync::CancellationToken,
    on_abandon: impl Fn() -> Abandoned,
    mut tick: impl AsyncFnMut(Duration),
) -> std::result::Result<Joined<T>, tokio::task::JoinError> {
    // Tokio's clock rather than the std one so a paused-time test measures the
    // schedule this loop actually keeps.
    let started = tokio::time::Instant::now();
    let mut handle = handle;
    let mut abandoned = false;
    loop {
        tokio::select! {
            joined = &mut handle => return joined.map(|value| Joined::Ran { value, abandoned }),
            () = ct.cancelled(), if !abandoned => {
                abandoned = true;
                if let Abandoned::HandedOff(job_id) = on_abandon() {
                    return Ok(Joined::HandedOff(job_id));
                }
            }
            () = tokio::time::sleep(HEARTBEAT_INTERVAL), if !abandoned => {
                tick(started.elapsed()).await;
            }
        }
    }
}

/// [`join_ticking`] for a set: joins every handle at once and returns one
/// `Result` per member, in the order the handles were passed in, so one
/// member's panic does not discard the siblings' spent windows. The result set
/// is pre-sized to the member count and filled by index, so a member with no
/// outcome still holds its slot and the caller's positional fold cannot shift a
/// later answer onto the wrong account. One tick for the whole set, one abandon
/// decision for the whole set — the caller's `on_abandon` hands off every member
/// still spending and returns them; non-empty means the wait is over, empty
/// means keep joining silently.
async fn join_all_ticking<T>(
    handles: Vec<tokio::task::JoinHandle<T>>,
    ct: &tokio_util::sync::CancellationToken,
    on_abandon: impl Fn() -> Vec<HandedOffMember>,
    mut tick: impl AsyncFnMut(Duration),
) -> JoinedAll<T>
where
    T: Send + 'static,
{
    // Tokio's clock rather than the std one so a paused-time test measures the
    // schedule this loop actually keeps.
    let started = tokio::time::Instant::now();
    let member_count = handles.len();
    let mut set = tokio::task::JoinSet::new();
    for (index, handle) in handles.into_iter().enumerate() {
        set.spawn(async move { (index, handle.await) });
    }
    let mut landed: Vec<Option<std::result::Result<T, String>>> =
        (0..member_count).map(|_| None).collect();
    let mut abandoned = false;
    while !set.is_empty() {
        tokio::select! {
            joined = set.join_next() => {
                match joined {
                    Some(Ok((index, Ok(value)))) => landed[index] = Some(Ok(value)),
                    Some(Ok((index, Err(e)))) => {
                        landed[index] = Some(Err(format!("delegate task panicked: {e}")));
                    }
                    // The wrapper task died without its index: unreachable (it
                    // only awaits a handle, and nothing aborts it), and a
                    // JoinSet-level error has no member to file it under. The
                    // slot stays `None` and folds into that member's own
                    // "result lost" row below, so the siblings keep their places.
                    Some(Err(e)) => logline!("clauth: delegate fan-out join error: {e}"),
                    None => {}
                }
            }
            () = ct.cancelled(), if !abandoned => {
                abandoned = true;
                let members = on_abandon();
                if !members.is_empty() {
                    return JoinedAll::HandedOff(members);
                }
            }
            () = tokio::time::sleep(HEARTBEAT_INTERVAL), if !abandoned => {
                tick(started.elapsed()).await;
            }
        }
    }
    let values = landed
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err("delegate result lost".to_string())))
        .collect();
    JoinedAll::Ran { values, abandoned }
}

/// How a [`join_all_ticking`] wait ended.
#[derive(Debug, PartialEq, Eq)]
enum JoinedAll<T> {
    /// Every run finished with this wait still on it, one `Result` per member
    /// in the order the handles were passed in: a panic becomes that member's
    /// own `Err`, and a member with no outcome reads "result lost", so the set
    /// is always as long as the member list.
    ///
    /// `abandoned` is true when the caller had ALREADY gone and there was
    /// nothing to hand off for any member, so the results are real but the
    /// reply built from them is never sent.
    Ran {
        values: Vec<std::result::Result<T, String>>,
        abandoned: bool,
    },
    /// The caller went away and at least one member outlived them; every member
    /// that handed off owns a job file under its id now and finishes on its own.
    HandedOff(Vec<HandedOffMember>),
}

/// How a [`join_ticking`] wait ended.
#[derive(Debug, PartialEq, Eq)]
enum Joined<T> {
    /// The run finished with this wait still on it; its result is here.
    ///
    /// `abandoned` is true when the caller had ALREADY gone and there was simply
    /// nothing to hand off — no child yet, the run landing first, or a failed
    /// mint. The result is real, but the reply built from it is never sent, so
    /// anything that reply would CONSUME has to be left for the next real one.
    Ran { value: T, abandoned: bool },
    /// The caller went away and the run outlived them, so it owns a job file
    /// under this id now and finishes on its own.
    HandedOff(String),
}

/// One fan-out member whose run outlived the caller: the job id it continues
/// under, plus the account and start time its reply names. Captured at hand-off
/// time because the run can finalize and move its reservation out of `Converted`
/// before the abandoned reply is built, hiding the id from a later re-read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HandedOffMember {
    job_id: String,
    profile: String,
    started_at: u64,
}

/// Hand off every member still spending, collecting the ones that landed a job
/// file. `starts` runs parallel to `handoffs` and carries each member's mint
/// time, so a reply row names the account and its start time without re-reading
/// a `Handoff` whose state moves as its run lands.
fn hand_off_members(
    names: &[String],
    handoffs: &[std::sync::Arc<Handoff>],
    starts: &[u64],
) -> Vec<HandedOffMember> {
    names
        .iter()
        .zip(handoffs.iter().zip(starts))
        .filter_map(|(name, (handoff, started_at))| match handoff.hand_off() {
            Abandoned::HandedOff(job_id) => Some(HandedOffMember {
                job_id,
                profile: name.clone(),
                started_at: *started_at,
            }),
            Abandoned::Kept => None,
        })
        .collect()
}

/// Which digest mode a blocking `delegate` reply gets.
///
/// Reporting CONSUMES the delta (see `digest`), and a reply to an abandoned
/// request is dropped by rmcp before the transport, so reporting into one
/// spends news that no reader ever sees and leaves the next real reply missing
/// it. Its own function so the decision lives at one named site.
fn delegate_digest_mode(digest: &DigestTracker, abandoned: bool) -> DigestMode<'_> {
    if abandoned {
        DigestMode::Skip
    } else {
        DigestMode::Report(digest)
    }
}

/// Fold a fan-out's per-member results into reply rows, in the order named. An
/// `Err` member becomes its own `is_error` row — a panic or a lost result
/// — rather than discarding every sibling's spent window. The pure split exists
/// so a reversed pairing reds a test instead of rendering two identical rows.
fn fold_fanout_rows(
    names: &[String],
    caller_env: &HashMap<String, String>,
    values: Vec<std::result::Result<serde_json::Value, String>>,
    now: i64,
) -> Vec<serde_json::Value> {
    names
        .iter()
        .zip(values)
        .map(|(name, result)| {
            let envelope = match result {
                Ok(value) => value,
                Err(reason) => serde_json::json!({
                    "profile": name,
                    "is_error": true,
                    "result": reason,
                }),
            };
            fold_delegate_live_usage(
                envelope,
                &ProfileName::from(name.clone()),
                delegate_call_endpoint(name, caller_env),
                delegate_call_provider(name, caller_env),
                now,
                DigestMode::Skip,
            )
        })
        .collect()
}

/// Whether a fan-out's whole result set is error rows. True only when every
/// row carries `is_error: true` and there is at least one: one bad account in
/// a fan-out must not hide the rest, and an empty set has nothing to report.
fn fanout_is_error(rows: &[serde_json::Value]) -> bool {
    !rows.is_empty()
        && rows.iter().all(|row| {
            row.get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
}

/// Process-local stop registry: `job_id` → the flag that job's supervision
/// loop reads once per tick.
///
/// In-process rather than a flag in the job file, because the detached task runs
/// in this same process and an entry is therefore a direct handle with no
/// polling. A file flag would make the supervision loop read the job file every
/// 50 ms, per job, for a case that almost never fires, and would let any process
/// on the box cancel any job.
///
/// A LEAF with no `lockorder` rank, matching the job store's own posture: NEVER
/// acquire another lock while holding this one. Every caller takes it, does one
/// map operation, and drops it, so there is no ordering for the rank table to
/// police. The one nest in the crate is [`Handoff::mark_spawned`], which takes
/// the run's state lock FIRST and registers under it — the registry itself is
/// always acquired last and never held across anything, so the leaf contract
/// survives the nest.
static CANCEL_REGISTRY: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, std::sync::Arc<StopFlag>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// What a run's stop flag can carry. One flag, two asks: `monitor({cancel:
/// true})` and the host session's exit. The supervision loop reads the pair to
/// pick its arm (a cancel envelope vs a stopped one), and the exit stop reads
/// the child pid to signal the group directly instead of waiting a tick.
struct StopFlag {
    cancel: AtomicBool,
    host_exit: AtomicBool,
    /// The delegate child's pid, `0` until the spawn stamps it. The child is
    /// its own process group (spawned with `process_group(0)`), so the pid IS
    /// the group id.
    child_pid: std::sync::atomic::AtomicU32,
    /// The start token [`crate::daemon::gateway::process_start_time`] returned
    /// for `child_pid` at the spawn, so the exit stop's fast TERM can tell the
    /// recorded child from a pid the OS reused in the reap-to-finalize window.
    /// Unset until the spawn stamps it, and where the token could not be read
    /// — a stop that cannot verify a pid leaves the TERM to the supervision
    /// loop, which signals the live `Child` handle instead. Written before
    /// `child_pid`'s `Release` store and read after its `Acquire` load, so a
    /// stop that sees a pid always sees the token the spawn wrote with it.
    child_start_token: std::sync::OnceLock<String>,
}

impl Default for StopFlag {
    fn default() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            host_exit: AtomicBool::new(false),
            child_pid: std::sync::atomic::AtomicU32::new(0),
            child_start_token: std::sync::OnceLock::new(),
        }
    }
}

/// A running delegate's entry in [`CANCEL_REGISTRY`], removed on drop.
///
/// RAII because `run_delegate` exits from many places, and an entry outliving
/// its run would let a cancel report a stop that never happened — or stop a
/// later job minted under the same id.
struct CancelGuard {
    job_id: String,
    flag: std::sync::Arc<StopFlag>,
}

impl CancelGuard {
    /// Register the flag the RUN reads, rather than minting one here.
    ///
    /// The caller holds it first because a run that is already in flight is
    /// already reading its own — [`Handoff::mark_spawned`] registering the flag
    /// its supervision loop reads is the blocking case — and a fresh `Arc` here
    /// would leave its id cancellable in name only: `cancel_job` would set a
    /// flag nothing reads. A second entry for one id is the other hazard this
    /// shape must avoid: two guards sharing one flag `Arc` would each remove
    /// the other's entry on drop, leaving the run uncancellable — so the guard
    /// is minted exactly once per run and MOVED at the crossing, never
    /// re-registered.
    fn register(job_id: &str, flag: std::sync::Arc<StopFlag>) -> Self {
        CANCEL_REGISTRY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(job_id.to_string(), std::sync::Arc::clone(&flag));
        Self {
            job_id: job_id.to_string(),
            flag,
        }
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        CANCEL_REGISTRY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.job_id);
    }
}

/// Ask a running delegate to stop. `true` when this server holds a run under
/// that id, which is the only thing the caller can be told for certain.
fn cancel_job(job_id: &str) -> bool {
    let registry = CANCEL_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    match registry.get(job_id) {
        Some(flag) => {
            flag.cancel.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// How long the exit stop waits for the runs to land their stopped records
/// before the process exits anyway. The host SIGKILLs the server ~500 ms after
/// its SIGINT. The signalling preamble — the generation bump, the registry
/// snapshot, the per-child start-token read and the TERM delivery — runs
/// before this clock starts, and `process::exit` runs after the wait ends, so
/// those 50 ms are what the preamble and the exit must fit in. The record
/// writes are INSIDE the 450: the wait returns only when each run's finalize
/// has written its record and dropped its registry entry. It stays above
/// [`jobs::GROUP_STOP_GRACE`], so a run's SIGTERM-to-SIGKILL escalation has
/// time to happen. On macOS the start-token read spawns `ps` per child, so the
/// preamble's 50 ms does not hold there (the host window is measured on
/// linux). Whatever it cuts off falls to the next server's sweep backstop.
#[cfg(unix)]
const EXIT_STOP_WAIT: Duration = Duration::from_millis(450);

/// A generation bump marks the exit stop, so a run whose flag the exit
/// stop's registry snapshot missed — it registered after the snapshot, or
/// never registered at all (a blocking run still between entry and spawn) —
/// reads the exit through this and finalizes as stopped instead of spawning
/// a child nobody will stop. A generation rather than a bool: a bool set at
/// the exit would leak into every later run constructed in the same process
/// (the threaded test fallback runs many tests in one), while a generation
/// is compared against the value a [`Handoff`] recorded at its own
/// construction.
#[cfg(unix)]
static EXIT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The exit stop the signal handler drives: ask every registered run to stop
/// with the host-exit cause, SIGTERM each spawned child's group straight away
/// (the supervision loop owns the grace, the SIGKILL escalation and the
/// escaped-process sweep), and wait — bounded — for the runs to land their
/// records. Returns whether the registry DRAINED — every run landed its
/// record — rather than the wait's bound giving out; whatever is not on disk
/// when the process exits, the next server's sweep converts and stops.
#[cfg(unix)]
fn stop_all_at_exit() -> bool {
    // The generation bump comes first, before the registry snapshot: a run
    // that registers after the snapshot below — or never registers at all —
    // reads the exit through the generation, never the flag.
    EXIT_GENERATION.fetch_add(1, Ordering::SeqCst);
    // The flags are cloned out and the registry dropped before any flag is
    // read: the registry is a leaf that takes no second lock, so the per-flag
    // facts are only read outside it.
    let flags: Vec<std::sync::Arc<StopFlag>> = {
        let registry = CANCEL_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        registry.values().cloned().collect()
    };
    let mut spawned = Vec::new();
    for flag in &flags {
        flag.host_exit.store(true, Ordering::Relaxed);
        let pid = flag.child_pid.load(Ordering::Acquire);
        if pid != 0 {
            let token = flag.child_start_token.get().cloned();
            spawned.push((pid, token));
        }
    }
    // Signalled outside the lock: the leaf is never held across a syscall.
    // The pid stays registered until the run's finalize, past the reap, so
    // each is verified against its spawn token first: a pid the OS reused in
    // that window names a different process and gets no TERM. An unverifiable
    // pid (no token, or the process already gone) is left to the supervision
    // loop, which signals the live `Child` handle.
    for (pid, token) in spawned {
        let still_ours = token.as_deref().is_some_and(|token| {
            crate::daemon::gateway::process_start_time(pid).as_deref() == Some(token)
        });
        if still_ours {
            jobs::signal_group(pid, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + EXIT_STOP_WAIT;
    while Instant::now() < deadline {
        if CANCEL_REGISTRY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    logline!("clauth: exit stop timed out; the sweep backstop covers what is left");
    false
}

/// The one exit stop, driven by the signal thread and by the transport's end
/// alike: idempotent, and it ends the process — skipping the runtime drop,
/// which would wait on the detached tasks while nothing serves any caller.
#[cfg(unix)]
fn run_exit_stop() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        stop_all_at_exit();
        std::process::exit(0);
    });
}

/// Install the exit-stop handler: SIGINT, SIGTERM and SIGHUP each drive the
/// stop (the host sends SIGINT first, then SIGTERM; a pane kill SIGHUPs the
/// server's group). A failed install is logged and stepped over — the sweep
/// backstop still stops the delegates, escaped processes included, and
/// converts their records.
#[cfg(unix)]
fn install_exit_stop() -> Result<()> {
    use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP])
        .map_err(|e| anyhow::anyhow!("failed to install the exit handler: {e}"))?;
    std::thread::Builder::new()
        .name("clauth-exit".to_string())
        .spawn(move || {
            for _signal in signals.forever() {
                run_exit_stop();
            }
        })
        .map_err(|e| anyhow::anyhow!("failed to spawn the exit handler thread: {e}"))?;
    Ok(())
}

/// A cancelling `monitor`'s ask, and the split a reply reads after it. The ask
/// is set before the read, so the runs are already stopping while this reply
/// reports their current state.
///
/// An id the registry does not hold is NAMED rather than left to come back as a
/// plain `running` row, which reads as "the cancel did nothing". Its causes are
/// What a cancelling `monitor` can say about the ids this server holds no run
/// for, split by what the STORE holds about them instead of one hedge: the old
/// "it may already be finishing, or it may have been started by an earlier
/// server process" named nothing the caller could act on. Every bucket is a
/// fact read off the record and the owner's liveness marker; only a record
/// nothing can attribute keeps the hedge.
struct CancelWatch {
    asked: Vec<String>,
    /// Running, owned by THIS server, no registry entry: the finalize window
    /// (the entry drops only after the result is on disk).
    finishing: Vec<String>,
    /// Clean `done` records: the ask has nothing left to stop, and the row
    /// below hands the result back.
    finished: Vec<String>,
    /// Running (or the sweep's tombstone), owned by a server whose marker is
    /// released: the row below is removed or marked dead by the collect.
    gone: Vec<String>,
    /// Running, owned by a LIVE server in another process (or another epoch of
    /// this pid): its cancel flag lives there, so this server can only name it.
    /// One clause per id — the pid, account, age and the run's own session id
    /// differ per record.
    foreign: Vec<(String, String, u32, u64, Option<String>)>,
    /// Running with no owner stamp (an older server's record): the hedged
    /// sentence survives for exactly this shape.
    hedged: Vec<String>,
}

impl CancelWatch {
    /// Set every flag this call can set, and split the ids by whether this
    /// server holds a run. Only over ids that could name a job file at all: a
    /// registry key is always a minted id, so an unsafe one is not an unheld
    /// job, and the batch already reports it as `unknown`.
    fn ask(ids: &[String]) -> Self {
        let mut watch = Self {
            asked: Vec::new(),
            finishing: Vec::new(),
            finished: Vec::new(),
            gone: Vec::new(),
            foreign: Vec::new(),
            hedged: Vec::new(),
        };
        let mut unheld = Vec::new();
        for id in ids.iter().filter(|id| jobs::is_safe_job_id(id)) {
            if cancel_job(id) {
                watch.asked.push(id.clone());
            } else {
                unheld.push(id.clone());
            }
        }
        let my_pid = std::process::id();
        for id in unheld {
            let Some(record) = jobs::read(&id) else {
                // No record: nothing to say here, the row below answers
                // `unknown` with its own causes.
                continue;
            };
            let dead = record.state == jobs::JobState::Running || record.crashed || record.stopped;
            if !dead {
                watch.finished.push(id);
                continue;
            }
            if record.owner_pid == 0 {
                // A stopped record is final and its writer is gone: the
                // in-process finalize zeroes the stamp at the server's exit,
                // and the sweep's tombstone names a dead owner. The hedge's
                // "may already be finishing" cannot be true for it.
                if record.stopped {
                    watch.gone.push(id);
                } else {
                    watch.hedged.push(id);
                }
            } else if record.owner_pid == my_pid && !jobs::owner_is_gone(&record) {
                // A self-owned record with no registry entry: the finalize
                // window (the entry drops only after the result is on disk).
                // `owner_is_gone` keeps a dead predecessor's record out of this
                // bucket — the pid is ours but the epoch stamp is not.
                watch.finishing.push(id);
            } else if jobs::owner_is_gone(&record) {
                watch.gone.push(id);
            } else {
                watch.foreign.push((
                    id,
                    record.profile,
                    record.owner_pid,
                    record.owner_started_at,
                    record.session_id,
                ));
            }
        }
        watch
    }

    /// The line a cancelling `monitor` opens with: the ask, then one factual
    /// clause per unheld bucket.
    fn note(self) -> String {
        let list = |ids: &[String]| {
            ids.iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut clauses = Vec::new();
        if !self.asked.is_empty() {
            clauses.push(format!(
                "asked {} to stop; each hands back whatever it had produced",
                list(&self.asked)
            ));
        }
        if !self.finishing.is_empty() {
            clauses.push(format!("already finishing: {}", list(&self.finishing)));
        }
        if !self.finished.is_empty() {
            clauses.push(format!("already finished: {}", list(&self.finished)));
        }
        if !self.gone.is_empty() {
            clauses.push(format!(
                "{} was started by a server that is gone",
                list(&self.gone)
            ));
        }
        for (id, profile, pid, started_at, session_id) in self.foreign {
            let mut clause = format!("`{id}` is owned by a live server on `{profile}` (pid {pid}");
            if started_at > 0 {
                clause.push_str(&format!(
                    ", started {} ago",
                    crate::format::humanize_span((now_ms().saturating_sub(started_at)) / 1000)
                ));
            }
            if let Some(sid) = session_id {
                clause.push_str(&format!(", session {sid}"));
            }
            clause.push_str("); cancel it from that server's session");
            clauses.push(clause);
        }
        if !self.hedged.is_empty() {
            clauses.push(format!(
                "no running delegate here for {}: it may already be finishing, or it may have been \
                 started by an earlier server process",
                list(&self.hedged)
            ));
        }
        if clauses.is_empty() {
            return String::new();
        }
        format!("{}.", clauses.join(". "))
    }
}

/// Put a cancel report ahead of a reply's own prose, inside the SAME content
/// block: every `monitor` arm returns exactly one, refusals included.
fn prepend_note(mut result: CallToolResult, note: &str) -> CallToolResult {
    let body = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    result.content = single_block(format!("{note}\n{body}"));
    result
}

/// Most rows the listing names before it stops naming them.
///
/// Spending hundreds of rows on a caller who asked whether clauth's state had
/// moved is the cost this surface was reworked to refuse.
///
/// **This bound deliberately CUTS ACROSS the store's retention rule, and that is
/// the point rather than a cost.** The rows arrive from [`jobs::list_banded`],
/// so a stale live run is kept and a fresher finished one dropped — the exact
/// trade the retention rule would refuse, because retention answers "which record
/// is least worth keeping" while this answers "which row must a reader not
/// lose". An earlier version of this comment argued the opposite, that the bound
/// agreed with retention; that reasoning is what shipped a listing which evicted
/// the long-running delegate the mode exists to name, so do not restore it.
///
/// An operator wanting all of them runs `clauth jobs`, which bands the same way
/// and caps nothing.
const LISTING_MAX: usize = 10;

/// Fold the delegate jobs clauth is holding into a state-mode reply.
///
/// Adds nothing at all when the store is empty, so a session that has never
/// delegated pays nothing for a listing it has no use for — the same
/// only-when-true rule the roster's flags render by.
///
/// **This is safe to return a blocking run's content from, and the reason is
/// structural**: [`jobs::list_banded`] takes NO id, and neither does the
/// [`jobs::list_readable`] walk it sorts. They enumerate the directory and return what they
/// find, so nothing a caller spells selects a file, which is
/// what [`jobs::RecordKind`] documents as the condition a new reader has to
/// meet. Filtering this listing by a caller-supplied id would be the exact
/// shape that type forbids; an id-keyed lookup belongs on `jobs::read`.
///
/// Each row carries an id, an account, a state and ONE age. No tail, no quota,
/// no deadline countdown: this exists so a caller can name a job, and
/// `monitor({job_ids})` is the check that reports what one is doing.
fn fold_jobs_listing(payload: &mut serde_json::Value, now: u64) {
    // Banded, never raw — see [`LISTING_MAX`] and `jobs::list_banded`.
    let stored = jobs::list_banded(now);
    if stored.is_empty() {
        return;
    }
    let rows: Vec<serde_json::Value> = stored
        .iter()
        .take(LISTING_MAX)
        .map(|job| listing_row(job, now))
        .collect();
    payload["jobs"] = serde_json::Value::Array(rows);
    let rest = stored.len().saturating_sub(LISTING_MAX);
    if rest > 0 {
        payload["jobs_not_listed"] = serde_json::json!(rest);
    }
}

/// One listing row. A live run is dated by how long it has been going, a
/// finished or orphaned one by how long since its record last mattered — two
/// different questions, so two different keys rather than one that means
/// whichever the state implies. A stopped or orphaned row also carries the
/// only-when-true `resumable` verdict, so the listing prose can drop the
/// resume sentence whose handle the record cannot honour.
fn listing_row(job: &jobs::StoredJob, now: u64) -> serde_json::Value {
    let phase = job.phase();
    let mut row = serde_json::json!({
        "job_id": job.record.job_id,
        "profile": job.record.profile,
        "state": phase.label(),
    });
    if phase.is_live() {
        row["elapsed_secs"] =
            serde_json::json!(jobs::running_liveness(&job.record, now).elapsed_secs);
    } else {
        row["since_secs"] = serde_json::json!(job.age_secs(now));
    }
    if let Some(sid) = &job.record.session_id {
        row["session_id"] = serde_json::json!(sid);
    }
    // The resume verdict the listing's prose reads: a stopped row whose
    // transcript never reached the global store carries the refusal, so no
    // surface offers the handle the record cannot honour. An orphaned row's
    // handle is no handle while its recorded child still writes the
    // transcript — a resume now would put a second writer on a live session —
    // nor on an isolated run, whose transcript left with the throwaway tree.
    if phase == jobs::JobPhase::Stopped {
        row["resumable"] = serde_json::json!(job.record.stop_is_resumable());
    } else if phase == jobs::JobPhase::Orphaned {
        row["resumable"] =
            serde_json::json!(!job.record.isolated && !job.record.recorded_child_alive());
    }
    row
}

/// Everything wrong with a `job_ids` list that the list alone decides, in the
/// exact words the reply carries.
///
/// The ONE producer of these three refusals, because `monitor` has to run them
/// BEFORE it cancels anything and the arms below still have to honour them: two
/// spellings of one rule is how the two drift, and the drift would show up as a
/// list refused in one place after being acted on in the other.
///
/// An unsafe id refuses only on the ONE-id spelling, which is where it always
/// did. A several-ids call resolves one to `unknown` in its own slot rather than
/// failing the whole batch, and the batch read keeps it away from the path
/// join.
fn job_ids_refusal(job_ids: &[String]) -> Option<String> {
    // A bound on one response, no longer a mirror of the store's own retention:
    // the store can hold more than this many records (the TTLs bound it alone),
    // but a call naming thousands of ids is a response-size footgun and this
    // keeps it from growing without limit.
    if job_ids.len() > jobs::MAX_RETAINED {
        // The fix clause names the split the caller can make, and formats the
        // SAME `MAX_RETAINED` value the ceiling does, never a hardcoded
        // literal: the two halves of the sentence cannot drift when the
        // constant moves.
        return Some(format!(
            "`job_ids` capped at {} ids; got {} — split the ids across calls of {} or fewer",
            jobs::MAX_RETAINED,
            job_ids.len(),
            jobs::MAX_RETAINED,
        ));
    }
    // An empty list passes every per-id check vacuously and would return a
    // success-shaped `{"results": []}` that collected nothing.
    if job_ids.is_empty() {
        return Some("`job_ids` is empty: name at least one job_id".to_string());
    }
    match job_ids {
        [only] if !jobs::is_safe_job_id(only) => Some("invalid job_id".to_string()),
        _ => None,
    }
}

/// The one-id half of `monitor`'s job mode, byte-compatible with the
/// pre-merge single-`job_id` spelling: one envelope/status/error in one block,
/// an unknown id refused by name.
async fn monitor_one(job_id: String, digest: &DigestTracker) -> Result<CallToolResult, ErrorData> {
    // The path join below is guarded by [`job_ids_refusal`], which every caller
    // runs before this one and which refuses a one-id list that is not a safe
    // path component.
    debug_assert!(jobs::is_safe_job_id(&job_id));
    let now = now_ms();
    // READ FIRST: the sweep below reaps this call's very record when that
    // record is an untied or silent corpse, and the collect consumes it when
    // it is a kept one this session owns; the `session_id` it carried is the
    // handle the caller needs either way. Captured before both, it is what
    // answers the `Unknown` arm below instead of the aged branch. A kept
    // corpse another session owns is neither swept nor consumed, and its
    // answer reads the record itself, not this capture.
    let before_sweep = jobs::read(&job_id);
    // A collect is the other moment a corpse matters — see
    // `jobs::gc_running_corpses`.
    jobs::gc_running_corpses(now);
    let outcome = collect_one(&job_id, now);

    match outcome {
        WaitOutcome::Unknown => {
            // A stopped-phase liveness corpse — the reader sweep left it for
            // the startup sweep's tag stop — answers the SAME stopped copy the
            // collectable spelling's running arm does, with its handle. A live
            // blocking run keeps the still-running line below.
            let stopped = jobs::read_liveness(&job_id)
                .filter(|record| {
                    jobs::phase_of(record, jobs::RecordKind::Liveness, now)
                        == jobs::JobPhase::Stopped
                })
                .and_then(|record| stopped_job_reason(&record.job_id, &record));
            if let Some(reason) = stopped {
                let payload = serde_json::json!({ "stopped": true, "result": reason });
                let prose = render::monitor_job_prose(&payload);
                return Ok(CallToolResult::error(single_block(prose)));
            }
            // The liveness spelling of the same left corpse: the reader sweep
            // kept it on disk for its live tag, so it answers the crash copy
            // too, and stays for the startup sweep.
            if let Some(reason) = jobs::read_liveness(&job_id)
                .and_then(|record| left_corpse_reason(&record, jobs::RecordKind::Liveness, now))
            {
                let payload = serde_json::json!({ "crashed": true, "result": reason });
                let prose = render::monitor_job_prose(&payload);
                return Ok(CallToolResult::error(single_block(prose)));
            }
            // A corpse the sweep reaped or this collect consumed answers with
            // the handle it carried; anything else keeps the hedged branches.
            // The corpse check is the sweep's own predicate, so this arm names
            // exactly the record the sweep or the collect removed and nothing
            // a concurrent collect made vanish.
            let reason = match &before_sweep {
                Some(record)
                    if record.state == jobs::JobState::Running
                        && jobs::running_is_corpse(record, now) =>
                {
                    orphan_job_reason(&job_id, record)
                        .unwrap_or_else(|| unknown_job_reason(&job_id, now))
                }
                _ => unknown_job_reason(&job_id, now),
            };
            let payload = serde_json::json!({
                "is_error": true,
                "result": reason,
            });
            let prose = render::monitor_job_prose(&payload);
            Ok(CallToolResult::error(single_block(prose)))
        }
        // A stopped-phase record still `running` on disk (a corpse the
        // reader sweep left for the startup sweep's tag stop) answers the
        // stopped copy, never the running payload: the run's outcome is
        // decided — stopped — and the record stays on disk, so the startup
        // sweep still stops its tag. `stopped_job_reason` is `None` only for
        // a resumable record with no session id, and the phase reads
        // `Stopped` only with one, so the guard's fall-through is unreachable.
        WaitOutcome::Running(record)
            if jobs::phase_of(&record, jobs::RecordKind::Collectable, now)
                == jobs::JobPhase::Stopped
                && let Some(reason) = stopped_job_reason(&record.job_id, &record) =>
        {
            let payload = serde_json::json!({ "stopped": true, "result": reason });
            let prose = render::monitor_job_prose(&payload);
            Ok(CallToolResult::error(single_block(prose)))
        }
        WaitOutcome::Running(record)
            if record.state == jobs::JobState::Running
                && let Some(reason) =
                    left_corpse_reason(&record, jobs::RecordKind::Collectable, now) =>
        {
            let payload = serde_json::json!({ "crashed": true, "result": reason });
            let prose = render::monitor_job_prose(&payload);
            Ok(CallToolResult::error(single_block(prose)))
        }
        WaitOutcome::Foreign(record) => {
            // The record stays on disk for its owner's wake, so the orphan
            // copy's "its record was removed" must not fire.
            let reason = foreign_job_reason(&job_id, &record);
            let payload = serde_json::json!({
                "is_error": true,
                "result": reason,
            });
            let prose = render::monitor_job_prose(&payload);
            Ok(CallToolResult::error(single_block(prose)))
        }
        WaitOutcome::Running(record) => {
            let payload = running_payload(&job_id, &record, now_ms());
            let prose = render::monitor_job_prose(&payload);
            Ok(CallToolResult::success(single_block(prose)))
        }
        WaitOutcome::Done(record) => {
            // Eviction is the claim's job, already done: an owned record's
            // file is consumed, a refused one renamed back — either way this
            // render is the one delivery of it.
            let (blocks, is_error) = render_done_envelope(&job_id, record, digest);
            if is_error {
                Ok(CallToolResult::error(blocks))
            } else {
                Ok(CallToolResult::success(blocks))
            }
        }
    }
}

/// The several-ids half of `monitor`'s job mode: one result per requested id
/// in the order given. An absent id is its own `unknown` result, never a
/// batch-level failure; the reply tail carries ONE unknown-count clause for
/// the whole batch, however many rows read `unknown`. A done id's file is
/// evicted by its claim before any render; the rows render from the claimed
/// records. The protocol-level error flag mirrors the per-result flags: any
/// failed done envelope makes the whole batch an error.
async fn monitor_batch(
    job_ids: Vec<String>,
    digest: &DigestTracker,
) -> Result<CallToolResult, ErrorData> {
    // The cap and the empty-list rule are [`job_ids_refusal`]'s, run by every
    // caller before this one and before any cancel.
    debug_assert!(job_ids_refusal(&job_ids).is_none());

    let now = now_ms();
    // READ FIRST, for the same reason the one-id arm does: the sweep below
    // reaps a corpse before the read, and the collect consumes a kept one this
    // session owns; the handle it carried is the whole point of polling the
    // id. An unsafe id can never name a job file and resolves `Unknown` like
    // the read resolves it, so it is not read at all here — the path join
    // below must stay off a caller's string. A kept corpse another session
    // owns is left and its answer reads the record itself, not this capture.
    let before_sweep: Vec<Option<jobs::JobRecord>> = job_ids
        .iter()
        .map(|id| jobs::is_safe_job_id(id).then(|| jobs::read(id)).flatten())
        .collect();
    // Same reason as the one-id arm, and the same narrow scope.
    jobs::gc_running_corpses(now);
    let outcomes: Vec<(String, WaitOutcome)> = job_ids
        .iter()
        .map(|id| {
            let outcome = if jobs::is_safe_job_id(id) {
                collect_one(id, now)
            } else {
                WaitOutcome::Unknown
            };
            (id.clone(), outcome)
        })
        .collect();

    let mut results = Vec::with_capacity(outcomes.len());
    let mut any_error = false;
    let mut unknown_job_id_count = 0u64;
    // The owner-ruled orphan copy, one line per reaped or consumed corpse
    // with a handle, in the order asked. Rendered after the rows because the
    // row for a missing file is the batch's bare `unknown` verdict — which
    // stays TRUE, the sweep or the collect did remove it — and this line says
    // why it is missing.
    let mut orphan_reasons: Vec<String> = Vec::new();
    for ((id, outcome), prior) in outcomes.into_iter().zip(&before_sweep) {
        let entry = match outcome {
            WaitOutcome::Unknown => {
                // The liveness spelling gets the same stopped row the
                // collectable spelling's running arm answers; a live blocking
                // run keeps the hedged unknown row it has always had here.
                let stopped = jobs::read_liveness(&id)
                    .filter(|record| {
                        jobs::phase_of(record, jobs::RecordKind::Liveness, now)
                            == jobs::JobPhase::Stopped
                    })
                    .and_then(|record| stopped_job_reason(&record.job_id, &record));
                if let Some(reason) = stopped {
                    any_error = true;
                    serde_json::json!({
                        "job_id": echo_name(&id),
                        "status": "done",
                        "is_error": true,
                        "stopped": true,
                        "result": reason,
                    })
                } else if let Some(reason) = jobs::read_liveness(&id)
                    .and_then(|record| left_corpse_reason(&record, jobs::RecordKind::Liveness, now))
                {
                    any_error = true;
                    batch_done_entry(
                        &id,
                        serde_json::json!({ "crashed": true, "result": reason }),
                        true,
                    )
                } else {
                    unknown_job_id_count += 1;
                    if let Some(record) = prior
                        && record.state == jobs::JobState::Running
                        && jobs::running_is_corpse(record, now)
                        && let Some(reason) = orphan_job_reason(&id, record)
                    {
                        orphan_reasons.push(reason);
                    }
                    serde_json::json!({ "job_id": echo_name(&id), "status": "unknown" })
                }
            }
            // The same stopped-phase routing as the one-id arm: the row
            // renders the stopped copy through the batch's own renderer, and
            // nothing is written — the record stays for the startup sweep.
            WaitOutcome::Running(record)
                if jobs::phase_of(&record, jobs::RecordKind::Collectable, now)
                    == jobs::JobPhase::Stopped
                    && let Some(reason) = stopped_job_reason(&record.job_id, &record) =>
            {
                any_error = true;
                serde_json::json!({
                    "job_id": echo_name(&id),
                    "status": "done",
                    "is_error": true,
                    "stopped": true,
                    "result": reason,
                })
            }
            WaitOutcome::Running(record)
                if record.state == jobs::JobState::Running
                    && let Some(reason) =
                        left_corpse_reason(&record, jobs::RecordKind::Collectable, now) =>
            {
                any_error = true;
                batch_done_entry(
                    &id,
                    serde_json::json!({ "crashed": true, "result": reason }),
                    true,
                )
            }
            WaitOutcome::Running(record) => running_payload(&echo_name(&id), &record, now_ms()),
            WaitOutcome::Foreign(record) => {
                // Same rule as the one-id arm, rendered raw like a crashed
                // tombstone's.
                let reason = foreign_job_reason(&id, &record);
                any_error = true;
                serde_json::json!({ "crashed": true, "result": reason })
            }
            WaitOutcome::Done(record) => {
                // An owned record's file is already evicted by its claim; a
                // refused one (mismatched self-report) was renamed back and
                // renders without eviction — the stored-id rule.
                // No per-result digest: one rides the whole reply below.
                let (payload, is_error) = fold_done_envelope(&record, DigestMode::Skip);
                any_error |= is_error;
                batch_done_entry(&id, payload, is_error)
            }
        };
        results.push(entry);
    }
    let mut payload = serde_json::json!({ "results": results });
    // Present only when some id was unknown, like `since_your_last_call`
    // below: the prose spelling reads the count and names the cause ONCE at
    // the tail, so an all-unknown cap batch grows the reply by exactly that
    // one clause instead of one hedged cause per row.
    if unknown_job_id_count > 0 {
        payload["unknown_job_id_count"] = serde_json::json!(unknown_job_id_count);
    }
    // One digest for the whole call, top-level beside `results` where every
    // other surface carries it: a batch IS one call, and the per-result folds
    // run `DigestMode::Skip` because a per-result report would consume the
    // change into a place the prose spelling never renders.
    if let Some(delta) = DigestMode::Report(digest).folded() {
        payload["since_your_last_call"] = delta;
    }
    let mut prose = render::monitor_batch_prose(&payload);
    for reason in &orphan_reasons {
        prose.push('\n');
        prose.push_str(reason);
    }
    let blocks = single_block(prose);
    // The batch-level error flag mirrors the per-result flags: any failed
    // delegate makes the whole batch an error, so a client branching on
    // `isError` reads a failed job the same way in both spellings.
    if any_error {
        Ok(CallToolResult::error(blocks))
    } else {
        Ok(CallToolResult::success(blocks))
    }
}

/// The reply entry a batch carries for one finished job: the folded envelope
/// goes to the job's result file through the same writer `result: "file"` uses,
/// and the entry keeps only the compact fields — status, cost, path, sha256 and
/// the result's first line — because the file is the body's one delivery and a
/// batch of oversized envelopes must not inline their bodies.
///
/// The file is keyed by the id the job was COLLECTED under, never the record's
/// stored `job_id`: a refused record's stored id names some other job's file,
/// and a write there would poison that job's result. A crashed tombstone
/// carries no body worth a Read and a failed or impossible write must never
/// lose the one — both render the inline envelope entry, unchanged.
fn batch_done_entry(id: &str, payload: serde_json::Value, is_error: bool) -> serde_json::Value {
    if !payload
        .get("crashed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        && jobs::is_safe_job_id(id)
    {
        match write_result_file(id, &payload) {
            Ok((path, sha256)) => {
                let mut entry = serde_json::json!({
                    "job_id": echo_name(id),
                    "status": "done",
                    "is_error": is_error,
                    "result_file": path.display().to_string(),
                    "sha256": sha256,
                    "first_line": render::result_first_line(&payload),
                });
                // The compact row carries the cost clause's own two fields;
                // the full live-usage fold stays in the file with the body.
                if let Some(cost) = payload.get("total_cost_usd") {
                    entry["total_cost_usd"] = cost.clone();
                }
                if let Some(endpoint) = payload.get("live_usage").and_then(|lu| lu.get("endpoint"))
                {
                    entry["live_usage"] = serde_json::json!({ "endpoint": endpoint });
                }
                return entry;
            }
            Err(reason) => {
                logline!("clauth: result file write failed: {reason}; falling back to inline")
            }
        }
    }
    // The folded envelope is always an object (a non-object self-report is
    // wrapped under `result` first), so the caller's per-id markers cannot
    // collide with delegate output.
    let mut payload = payload;
    if let serde_json::Value::Object(map) = &mut payload {
        map.insert(
            "job_id".to_string(),
            serde_json::Value::String(echo_name(id)),
        );
        map.insert(
            "status".to_string(),
            serde_json::Value::String("done".to_string()),
        );
    }
    payload
}

/// Fold a finished job's envelope the way every delivery path does, returning
/// the payload and its error flag. Pure of the job store: the caller already
/// claimed the record this folds — the claim is what evicts, and it must
/// precede the render, since the render is the delivery the claim serializes.
fn fold_done_envelope(
    record: &jobs::JobRecord,
    digest: DigestMode<'_>,
) -> (serde_json::Value, bool) {
    let is_error = done_job_failed(record);
    // A stopped record whose resume verdict is the stop's own refusal — or a
    // stopped tombstone, which carries nothing else — renders the stop copy,
    // never the envelope fallback and never the crash copy: the run was
    // stopped at the host's exit, with no result to collect. A resumable
    // stopped record keeps its salvage envelope, which the fold below
    // delivers.
    if record.stopped
        && (record.envelope.is_none() || !record.stop_is_resumable())
        && let Some(reason) = stopped_job_reason(&record.job_id, record)
    {
        let mut payload = serde_json::json!({ "stopped": true, "result": reason });
        // The in-process stop's envelope still carries the text the run had
        // written; the stop copy replaces the false resume promise, never
        // the salvage.
        if let Some(partial) = record
            .envelope
            .as_ref()
            .and_then(|e| e.get("partial_result"))
        {
            payload["partial_result"] = partial.clone();
        }
        return (payload, true);
    }
    // A crashed tombstone renders the owner's copy raw, never the envelope
    // fallback: the run's lifetime ended, just with no result to collect.
    if record.crashed
        && let Some(reason) = crashed_job_reason(&record.job_id, record)
    {
        return (
            serde_json::json!({ "crashed": true, "result": reason }),
            is_error,
        );
    }
    // A shared tombstone with no session id has no handle to promise, so
    // the envelope fallback below still answers it.
    let payload = fold_delegate_live_usage(
        record.envelope.clone().unwrap_or_else(|| {
            serde_json::json!({
                "profile": record.profile,
                "is_error": true,
                "result": "job finished without an envelope",
            })
        }),
        &ProfileName::from(record.profile.clone()),
        // The call's own answer, recorded at the mint. Absent on a record an
        // older server wrote, which the fold reads as "cannot say": a
        // name-keyed read would assert the managed field's answer for a call
        // that may have been retargeted by its own `env` argument.
        record.endpoint.clone(),
        record.provider.clone(),
        now_epoch_secs(),
        digest,
    );
    (payload, is_error)
}

/// Whether an envelope reports the run failed: `is_error: true`, false for
/// every other shape. The one spelling of the rule, so the blocking reply, the
/// settled liveness record and the stored-envelope delivery never split their
/// verdicts.
pub(crate) fn envelope_reports_failure(envelope: &serde_json::Value) -> bool {
    envelope
        .get("is_error")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Whether a finished job failed: a crashed tombstone that names its end, a
/// settled liveness record whose `outcome` the finalize stamped, or an
/// envelope reporting `is_error: true`. The one rule every stored-record
/// delivery's error flag and the TUI's delegate-finish cue read; the fold's
/// live-usage footer never touches the flag, so it is judged off the stored
/// envelope.
pub(crate) fn done_job_failed(record: &jobs::JobRecord) -> bool {
    if record.crashed && crashed_job_reason(&record.job_id, record).is_some() {
        return true;
    }
    // The settled liveness record: the join was the delivery, so the outcome
    // the finalize stamped is the verdict. A record an older server wrote
    // carries no `outcome` and reads failed here, the old rule's verdict.
    if record.envelope.is_none() && !record.crashed {
        return !record.outcome;
    }
    record
        .envelope
        .as_ref()
        .is_none_or(envelope_reports_failure)
}

/// Render a finished job's envelope into its response blocks and error flag.
/// A collect of a `result: "file"` job answers with the path the finalize
/// already wrote — file, sha256, first line — instead of inlining the body a
/// second time; the file is keyed by the id the job was COLLECTED under, never
/// the record's stored `job_id`, for the same refused-record reason
/// [`batch_done_entry`] documents. A missing, unreadable or crash-time
/// result file falls back to the inline envelope, never losing the body.
fn render_done_envelope(
    collected_id: &str,
    record: jobs::JobRecord,
    digest: &DigestTracker,
) -> (Vec<ContentBlock>, bool) {
    let (payload, is_error) = fold_done_envelope(&record, DigestMode::Report(digest));
    if !record.crashed
        && jobs::is_safe_job_id(collected_id)
        && let Ok(path) = result_file_path(collected_id)
        && path.exists()
        && let Ok(bytes) = std::fs::read(&path)
    {
        let hash = sha256_hex(&bytes);
        let mut prose = render::result_file_prose(&path.display().to_string(), &hash, &payload);
        // The fold above REPORTED the digest, so the compact reply renders it:
        // a delta consumed into a reply that never names it is lost for good.
        let digest = render::digest_prose(&payload["since_your_last_call"]);
        if !digest.is_empty() {
            prose.push_str("; ");
            prose.push_str(&digest);
        }
        return (single_block(prose), is_error);
    }
    let prose = render::monitor_job_prose(&payload);
    (single_block(prose), is_error)
}

/// Poll cadence the `mcp-await-job` hook's wait runs at.
const JOB_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// How often a session's watcher re-lists the store. A hook that finds a
/// watcher in place leaves its job to it and exits, so this bounds how late the
/// watcher sees that job.
const AWAIT_RESCAN_INTERVAL: Duration = Duration::from_secs(5);
/// The `mcp-await-job` hook's wait limit: a safety net, never the delivery
/// bound — the job's own end ends the wait, whatever it takes. A live job
/// reaches it only where nothing else ended the wait first (no idle wake on a
/// non-1 h prompt cache, a busy session or `[plugin] idle_wake = false`, no
/// silence window): the limit line then wakes the model with a nudge to call
/// `monitor`.
///
/// `plugins/hooks/hooks.json` carries the outer `timeout` at 86460 s on both
/// events running the hook, and this must stay under it: the host kills the hook
/// at that bound, and a kill delivers nothing.
const AWAIT_JOB_DEADLINE_SECS: u64 = 24 * 60 * 60;
/// How long a session sits idle past a turn end, a job of its own still running,
/// before one wake: the prompt cache expires 1 h after its last use, a miss in a
/// long context is expensive, and five minutes leaves room for the wake's own
/// turn to reach the API.
///
/// The wake ends the hook, and that turn's `Stop` starts the next watcher, so
/// this counts one idle stretch rather than bounding the wait. It sits inside
/// the manifest bound [`AWAIT_JOB_DEADLINE_SECS`] names.
pub(crate) const AWAIT_IDLE_WAKE_SECS: u64 = 55 * 60;

/// Result of one read of a collectable job file.
#[derive(Debug)]
enum WaitOutcome {
    Done(jobs::JobRecord),
    /// Present but not yet finished. Carries the record so the caller can
    /// report `elapsed_secs`.
    Running(jobs::JobRecord),
    /// No such job file: never created, already evicted, claimed by a
    /// sibling collect, or a corpse this call's sweep reaped or its collect
    /// removed — a reaped or collected corpse is answered with the orphan
    /// copy when it carried a session id, the rest with the hedged unknown
    /// one.
    Unknown,
    /// A dead job tied to ANOTHER session — a kept corpse, or a blocking
    /// run's crashed tombstone: left on disk for its owner's lost wake, and
    /// answered with the crashed copy, which reads true for a record still on
    /// disk. A record whose child still lives never lands here: it answers
    /// through [`WaitOutcome::Running`], so no surface calls a live
    /// transcript's result lost.
    Foreign(jobs::JobRecord),
}

/// Read one collectable record, claiming a done file so exactly one delivery
/// owns it. An absent file is `Unknown`; a running file is `Running`. A
/// crashed tombstone carries its owner's lost wake, so one tied to another
/// session is left unclaimed as `Foreign` — unless its recorded child still
/// lives, in which case the run is live and the running payload answers,
/// whoever the record reports to.
fn read_collectable(job_id: &str) -> WaitOutcome {
    match jobs::read(job_id) {
        Some(r) if r.state == jobs::JobState::Done && r.crashed && r.recorded_child_alive() => {
            // The transcript is still being written: a live transcript is
            // never offered for a resume, and its result is not lost. The
            // record stays on disk, as a running corpse's does, until the
            // store's Done TTL reaps it.
            WaitOutcome::Running(r)
        }
        Some(r)
            if r.state == jobs::JobState::Done
                && r.crashed
                && !corpse_reports_to(&r, host_session(host_pid()).as_deref()) =>
        {
            WaitOutcome::Foreign(r)
        }
        Some(r) if r.state == jobs::JobState::Done => {
            match jobs::claim(job_id, jobs::Claimant::Monitor) {
                jobs::Claim::Owned(r) | jobs::Claim::Refused(r) => WaitOutcome::Done(r),
                jobs::Claim::Lost => WaitOutcome::Unknown,
            }
        }
        Some(r) => WaitOutcome::Running(r),
        None => WaitOutcome::Unknown,
    }
}

/// Whether a corpse's lost wake is `session`'s to carry: the record is tied
/// to that session, or it is tied to no session and a session is asking. The
/// watcher's [`poll_job`] and a `monitor` collect ([`collect_one`]) share it,
/// so one session can consume exactly what it may report — a corpse tied to
/// another session is that session's to wake about.
fn corpse_reports_to(record: &jobs::JobRecord, session: Option<&str>) -> bool {
    record.host_session.as_deref() == session
        || (session.is_some() && record.host_session.is_none())
}

/// A collect answering a dead job by id consumes the record the sweep kept
/// when the corpse is this session's to report, and the orphan copy answers
/// "its record was removed" — this collect is the removal the copy names.
/// Consuming it also keeps any later turn end of the session from adopting
/// the job. A corpse tied to ANOTHER session is left on disk for its owner's
/// wake and answered as [`WaitOutcome::Foreign`] — unless its recorded child
/// still lives, in which case the running payload answers; a live record
/// passes through untouched.
fn collect_one(job_id: &str, now: u64) -> WaitOutcome {
    let outcome = read_collectable(job_id);
    if let WaitOutcome::Running(record) = &outcome
        && jobs::running_is_corpse(record, now)
    {
        // The watcher's own ownership test: a session may consume exactly
        // what it may report, so a foreign corpse stays for its owner's turn
        // end instead of being collected out from under it.
        if corpse_reports_to(record, host_session(host_pid()).as_deref()) {
            // The consumption retires the tag's only name, so it runs only
            // once the run is provably over: a recorded child still alive is
            // a live delegate, and a tag that still lives is the startup
            // sweep's stop target — either way the collect answers through
            // the Running arms below and the record stays for that sweep.
            #[cfg(unix)]
            let provably_over =
                !record.recorded_child_alive() && jobs::tag_lives(job_id) == Some(false);
            #[cfg(not(unix))]
            let provably_over = !record.recorded_child_alive();
            if !provably_over {
                return outcome;
            }
            jobs::remove(job_id);
            return WaitOutcome::Unknown;
        }
        if record.recorded_child_alive() {
            // The transcript is still being written: a live transcript is
            // never offered for a resume, and its result is not lost. The
            // running payload answers, and the record stays for its owner's
            // wake, whoever the record reports to.
            return outcome;
        }
        return WaitOutcome::Foreign(record.clone());
    }
    outcome
}

/// The running-check payload both `monitor` arms render, so the one-id and
/// several-ids spellings cannot drift. `now` is epoch ms.
///
/// A field clauth structurally cannot have is ABSENT rather than `unknown`: no
/// `last_output_secs_ago` before the first line arrives, no `idle_kill_in_secs`
/// when the record carries no idle deadline, no `wall_kill_in_secs` when it
/// carries no wall clock, no tail when there is none.
///
/// A delegate has no deadlines anymore, so a new record writes `0`/`None` and
/// no countdown renders. `last_output_secs_ago` still renders off the
/// heartbeat's `last_output_at` — output age is not a deadline. [`jobs::RunningLiveness`]
/// holds that arithmetic, and holds it for the TUI's delegates detail as well, so
/// the two surfaces cannot report one record differently. The throttle's
/// accuracy bound is documented there.
fn running_payload(job_id: &str, record: &jobs::JobRecord, now: u64) -> serde_json::Value {
    let live = jobs::running_liveness(record, now);
    let mut payload = serde_json::json!({
        "job_id": job_id,
        "status": "running",
        "profile": record.profile,
        "elapsed_secs": live.elapsed_secs,
        "quota": quota_payload(&ProfileName::from(record.profile.clone())),
    });
    if let Some(secs) = live.wall_kill_in_secs {
        payload["wall_kill_in_secs"] = serde_json::json!(secs);
    }
    if let Some(secs) = live.last_output_secs_ago {
        payload["last_output_secs_ago"] = serde_json::json!(secs);
    }
    if let Some(secs) = live.idle_kill_in_secs {
        payload["idle_kill_in_secs"] = serde_json::json!(secs);
    }
    if !record.tail.is_empty() {
        payload["tail"] = serde_json::json!(record.tail);
    }
    payload
}

/// [`running_payload`] for the TUI's agreement pin, which has to compare what
/// the delegates detail draws against what `monitor` tells the model about the
/// same record. Test-only on purpose: the pane derives its own figures from
/// [`jobs::running_liveness`], which is the half both surfaces share, while this
/// one also reads the target's usage cache off disk for the `quota` clause.
#[cfg(test)]
pub(crate) fn running_payload_for_test(
    job_id: &str,
    record: &jobs::JobRecord,
    now: u64,
) -> serde_json::Value {
    running_payload(job_id, record, now)
}

/// The epoch-ms a job id's stamp segment decodes to, base-36, `None` for a
/// token off the mint SHAPE. It answers what the stamp says and never whether
/// clauth minted the id: the shape gate admits any lowercase stamp, so a
/// pre-shortening all-digit id decodes far-future while a word like `d-day-1`
/// decodes to 1970. Those land in OPPOSITE age branches of [`unknown_job_reason`],
/// which is why both of them hedge the mint rather than presupposing a job.
fn job_id_minted_at(token: &str) -> Option<u64> {
    token_is_job_id(token)
        .then(|| token.split('-').nth(1))
        .flatten()
        .and_then(|ms| u64::from_str_radix(ms, 36).ok())
}

/// Why a `monitor` call naming a corpse's id is answered after the collect's
/// sweep reaped the record. The caller polls a run whose server died without
/// finishing it: the sweep removed the record the moment before the read, so
/// this answers for that sweep where [`unknown_job_reason`] would have hedged
/// "already collected … swept a day after it finished" — false for a crash —
/// and dropped the handle with it.
///
/// `None` when the record carries no `session_id` (a file written before the
/// field existed): the caller then keeps the existing [`unknown_job_reason`]
/// branch unchanged (owner ruling 2026-09-02), since the orphan copy names a
/// handle it has nothing to put there.
///
/// The copy is owner-ruled (2026-09-02, verbatim), never reworded. The removal
/// the copy names is the sweep's for an untied or silent corpse and this
/// collect's own for a kept one ([`collect_one`]); either way the copy answers
/// only a record that is already gone. The split is
/// the record's own isolation flag: a shared run's transcript is in the global
/// store and its handle resolves, an isolated one's left with its throwaway
/// tree — the crash skipped the rescue — so offering that handle would promise
/// a resume `delegate` then refuses.
fn orphan_job_reason(job_id: &str, record: &jobs::JobRecord) -> Option<String> {
    let session_id = record.session_id.as_deref()?;
    Some(if record.isolated {
        format!(
            "unknown job_id: {job_id}. it died without finishing and its record was removed; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        )
    } else {
        format!(
            "unknown job_id: {job_id}. it died without finishing and its record was removed. \
             it's still resumable from its session id: {session_id}"
        )
    })
}

/// The owner-ruled copy (verbatim, never reworded) for a dead job whose
/// record is STILL ON DISK: a crashed tombstone ([`jobs::JobRecord::crashed`]),
/// which the sweep converted from the silent blocking run's liveness record,
/// and a foreign kept corpse a collect leaves for its owner's wake. The
/// shared arm names the handle; the isolated arm cannot, because its
/// transcript left with the throwaway tree. A shared record with no
/// `session_id` returns `None` — it has no handle to promise — and the caller
/// keeps its own fallback.
fn crashed_job_reason(job_id: &str, record: &jobs::JobRecord) -> Option<String> {
    Some(if record.isolated {
        format!(
            "job {job_id} died without finishing and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        )
    } else {
        let session_id = record.session_id.as_deref()?;
        format!(
            "job {job_id} died without finishing and left no result. \
             it's still resumable from its session id: {session_id}"
        )
    })
}

/// The crash copy for a record the reader sweep left on disk only because a
/// process still carries its tag: the run itself is gone (its phase reads
/// `orphaned` and no recorded child lives), so it answers what its tombstone
/// would ([`crashed_job_reason`]), never a live run's payload. A shared
/// record whose session id was never recorded answers the ruled copy: the run
/// cannot be resumed, and the copy says why. `None` for any other record.
fn left_corpse_reason(
    record: &jobs::JobRecord,
    kind: jobs::RecordKind,
    now: u64,
) -> Option<String> {
    if record.state != jobs::JobState::Running
        || jobs::phase_of(record, kind, now) != jobs::JobPhase::Orphaned
        || record.recorded_child_alive()
    {
        return None;
    }
    Some(
        crashed_job_reason(&record.job_id, record).unwrap_or_else(|| {
            format!(
                "job {} died without finishing and left no result; \
                 its session id was never recorded, so the run cannot be resumed.",
                record.job_id
            )
        }),
    )
}

/// The copy a collected stopped record answers with, mirroring
/// [`crashed_job_reason`]'s shape: a `monitor` naming the id gets the fact and
/// the handle (or the refusal), and the record is removed like any collected
/// tombstone. The split is [`jobs::JobRecord::stop_is_resumable`]'s — the one
/// resume verdict every surface reads — so an isolated stop whose rescue was
/// skipped refuses the handle even when its envelope still rides the record.
fn stopped_job_reason(job_id: &str, record: &jobs::JobRecord) -> Option<String> {
    if record.stop_is_resumable() {
        let session_id = record.session_id.as_deref()?;
        Some(format!(
            "job {job_id} was stopped when its session exited and left no result. \
             it's still resumable from its session id: {session_id}"
        ))
    } else {
        Some(format!(
            "job {job_id} was stopped when its session exited and left no result; \
             its transcript lived in an isolated store and left with it, so the run cannot be resumed."
        ))
    }
}

/// The answer to a collect of a dead job tied to another session, whose record
/// stays on disk for its owner's wake: the crashed copy, which reads true for a
/// record still on disk, and for a shared record with no `session_id` (it died
/// before naming one) the same first sentence alone, since there is no handle
/// to promise.
fn foreign_job_reason(job_id: &str, record: &jobs::JobRecord) -> String {
    crashed_job_reason(job_id, record)
        .unwrap_or_else(|| format!("job {job_id} died without finishing and left no result."))
}

/// Why an id names no job file, and what the caller can do about it.
///
/// A delivery ledger (see [`jobs::DeliveryLedger`]) turns the most common
/// cause into a FACT instead of a guess: every collect and auto-delivery
/// records who delivered the job and when, so an id whose result already
/// reached someone is answered with that delivery rather than hedged. Past
/// that, only the FIRST branch is a derivation, and only of the SHAPE: a token
/// that is not `d-<base36>-<pid>-<digits>` (or the older three-part
/// `d-<base36>-<digits>`) was never a clauth job at all. Past that
/// gate the stamp bounds a job's age and nothing more — it cannot say which
/// cause fired, since a job minted a day ago may equally have been collected
/// five minutes ago, and it cannot even say the id was minted, because the
/// base-36 stamp admits any lowercase word. So both age branches hedge every
/// cause they name AND carry the never-minted one, rather than asserting a
/// cause and telling the caller to spend another window on it. Which of the
/// two a caller lands in is the stamp's accident: the aged branch (the stamp
/// older than [`jobs::DONE_TTL_MS`]) is the only one a sweep can explain —
/// neither reap runs from less than a day back ([`jobs::RUNNING_TTL_MS`] adds
/// a 600 s grace on top), so a younger id cannot have been swept — and
/// collection leads there because a collect evicts what it delivers while the
/// sweep runs at startup alone.
fn unknown_job_reason(job_id: &str, now: u64) -> String {
    // Checked FIRST, because it is the one cause this function can actually
    // know. Everything below hedges; this does not. A blocking delegate's record
    // is real and minted, so the three generic clauses are each false for it —
    // never collected, never dropped, and certainly minted — and answering an id
    // clauth is holding a live run under with "clauth may never have minted it"
    // is the mirror of the M5 defect where it asserted a mint it could not know.
    // A liveness record whose phase reads `stopped` is routed by the caller
    // before this line. What is left is a live run's record, which answers
    // with the live fact, or a finished run's settled record, which answers
    // with the finished one.
    if jobs::liveness_exists(job_id) {
        if jobs::liveness_is_done(job_id) {
            return format!(
                "job_id {job_id}: the run finished, its result went back through the call that started it"
            );
        }
        return format!(
            "job_id {job_id} names a blocking `delegate` that is still running: \
             its result goes back through the call that started it, so there is \
             nothing here for `monitor` to collect"
        );
    }
    // Second, and also unhedged: a delivery ledger is proof the job was real
    // and names who took its result. The speculation below is for ids with no
    // trace left at all.
    if let Some(ledger) = jobs::delivery_ledger(job_id) {
        return delivered_job_reason(job_id, &ledger);
    }
    let Some(minted_at) = job_id_minted_at(job_id) else {
        return format!(
            "unknown job_id: {job_id} — clauth never minted it (a real id reads \
             `d-<base36-ms>-<pid>-<counter>`); check the id `delegate` handed back"
        );
    };
    let collected = "already collected by an earlier `monitor` call or delivered by clauth's \
                     auto-delivery hook";
    // Neither age branch can tell a real id from a token clauth never minted,
    // so both carry this rather than presupposing a job existed. The stamp is
    // what splits them and it discriminates nothing: at a 2026 clock `d-day-1`
    // decodes to 1970 and takes the aged branch while `d-notebook-1` decodes
    // past today and takes the fresh one, and every pre-M5 all-digit id decodes
    // far-future into that same fresh branch. Putting it on the aged branch
    // alone would answer the rarer half.
    let unminted = "clauth may never have minted it at all (a real id reads \
                    `d-<base36-ms>-<pid>-<counter>`)";
    if now.saturating_sub(minted_at) > jobs::DONE_TTL_MS {
        // Collection leads even here. Every delivery evicts through its
        // `jobs::claim`; the day-after-finish sweep runs at startup alone
        // (`jobs::gc`), so on a session that has been up a while the sweep is
        // the rarer of the two rather than the likelier.
        return format!(
            "unknown job_id: {job_id} — most likely {collected}; its stamp reads over a day \
             old, so it may also have been swept a day after it finished. {unminted}. check \
             this session's earlier replies before re-running the delegate"
        );
    }
    format!(
        "unknown job_id: {job_id} — most likely {collected}. \
         {unminted}. check this session's earlier replies for the result"
    )
}

/// The unknown-id answer when a delivery ledger names who took the result: a
/// fact, never the never-minted hedge — the ledger is proof the job was real.
/// The stamp is the operator's local wall clock through the one formatter
/// (`format::local_stamp`) every prose stamp routes through.
fn delivered_job_reason(job_id: &str, ledger: &jobs::DeliveryLedger) -> String {
    let at = crate::format::local_stamp((ledger.at / 1000) as i64)
        .map(|stamp| format!(" at {stamp}"))
        .unwrap_or_default();
    match ledger.by.as_str() {
        "hook" => format!(
            "unknown job_id: {job_id} — its result was delivered by clauth's auto-delivery \
             hook{at}; check this session's earlier replies for it"
        ),
        "monitor" => format!(
            "unknown job_id: {job_id} — its result was collected by an earlier `monitor` \
             call{at}; check that reply for it"
        ),
        // A `by` value this build does not write is named for what it says
        // rather than asserted to be one of the two known deliverers.
        other => format!(
            "unknown job_id: {job_id} — its result was delivered by `{other}`{at}; check this \
             session's earlier replies for it"
        ),
    }
}

/// Whether `token` has the minted shape: `d-<base36 stamp>-<pid>-<counter>`
/// for the current mint, or the older three-part `d-<base36 stamp>-<counter>`
/// (which also admits the pre-shortening all-digit stamp). A token with any
/// other segment count is not a clauth job id.
fn token_is_job_id(token: &str) -> bool {
    let mut parts = token.split('-');
    if parts.next() != Some("d") {
        return false;
    }
    let Some(stamp) = parts.next() else {
        return false;
    };
    if stamp.is_empty()
        || !stamp
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    {
        return false;
    }
    let mut digit_groups = 0;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        digit_groups += 1;
    }
    digit_groups == 1 || digit_groups == 2
}

/// Inputs for one delegated `delegate`. Grouped into a struct so `run_delegate`
/// avoids a too-many-arguments signature as the surface grew (cwd/env/args/
/// agent/isolation).
struct DelegateOpts<'a> {
    profile: &'a str,
    prompt: &'a str,
    model: Option<&'a str>,
    cwd: Option<&'a str>,
    env: HashMap<String, String>,
    extra_args: Vec<String>,
    resume: Option<&'a str>,
    subagent_type: Option<&'a str>,
    allowed_tools: Option<&'a [String]>,
    permission_mode: Option<&'a str>,
    isolation: Isolation,
    depth: u32,
    /// Where this run's result goes and how a caller reaches it: the job record
    /// it heartbeats into, and the flag a stop reads. `None` only for a run
    /// nobody can reach — no job file, no cancel — which is a test fixture
    /// rather than a shape the server produces.
    handoff: Option<std::sync::Arc<Handoff>>,
}

/// Owned twin of [`DelegateOpts`] for a background launch: the detached task is
/// `'static`, so it owns its inputs rather than borrowing the handler's locals.
/// Grouped so `launch_background_delegate` keeps a short signature and a fan-out
/// clones the whole set once per account instead of field by field.
#[derive(Clone)]
struct BackgroundOpts {
    prompt: std::sync::Arc<str>,
    model: Option<String>,
    cwd: Option<String>,
    env: HashMap<String, String>,
    extra_args: Vec<String>,
    resume: Option<String>,
    subagent_type: Option<String>,
    allowed_tools: Option<Vec<String>>,
    permission_mode: Option<String>,
    result_file: bool,
    isolation: Isolation,
    depth: u32,
}

/// Why the supervision loop stopped waiting on the child, when it was not the
/// child exiting. All three arms leave the loop rather than returning, so the
/// capture take below the loop runs on every path out of `run_delegate`.
enum WaitEnd {
    /// The caller stopped the run through `monitor({cancel: true})`.
    Cancelled,
    /// The host session exited: the run gets the group stop and a `stopped`
    /// record carrying its resume handle.
    HostExit,
    /// `try_wait` itself failed, so clauth no longer knows the child's state.
    Failed(String),
}

/// Stop a delegate's whole process tree: SIGTERM to the group first, so the
/// child's `claude` flushes its transcript and its MCP servers and shell
/// children wind down, then SIGKILL after [`jobs::GROUP_STOP_GRACE`] for
/// whatever ignored it; and the same TERM-grace-KILL for the processes the
/// run escaped outside its group ([`jobs::stop_tagged`], matched by the exact
/// per-run job id the spawn exports — a Bash call's `&` child sits in the
/// Bash's own session, where `killpg` never reaches it). The spawn sets
/// `process_group(0)`, so the child's pid IS the group id.
///
/// What a stop still misses: a process started with a scrubbed environment
/// (`env -i`) carries no tag, and on macOS some system binaries hide their
/// environment — both keep running.
///
/// Returns whether the tag sweep's process walk completed: a failed walk
/// cannot prove the tag gone, so the caller parks the tag's name in the
/// pending marker for a later startup sweep.
#[cfg(unix)]
fn stop_delegate_group(child: &mut std::process::Child, job_id: Option<&str>) -> bool {
    jobs::signal_group(child.id(), libc::SIGTERM);
    // The deadline is anchored before the sweep so the sweep's grace — the
    // same length, on its own TERM, sent in the same window — overlaps this
    // one instead of running after it: one shared grace window, both KILLs at
    // its end, never two serial graces.
    let deadline = Instant::now() + jobs::GROUP_STOP_GRACE;
    let walked = match job_id {
        Some(job_id) => jobs::stop_tagged(job_id),
        None => true,
    };
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    // The group KILL fires even when the leader already exited on the TERM: a
    // descendant that ignored it still holds the group, and Linux keeps the
    // reaped leader's pid allocated while any group member lives, so the pgid
    // cannot be reused under it. A group with no members left reads gone and
    // needs no KILL; the grace is only spent on a survivor.
    if jobs::group_alive(child.id()) {
        if Instant::now() < deadline {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        jobs::signal_group(child.id(), libc::SIGKILL);
    }
    let _ = child.wait();
    walked
}

/// Windows keeps today's stop: SIGKILL to the direct child pid, no process
/// group, no grace, no escaped-process sweep — so the tag walk trivially
/// completes and nothing is parked.
#[cfg(windows)]
fn stop_delegate_group(child: &mut std::process::Child, _job_id: Option<&str>) -> bool {
    let _ = child.kill();
    let _ = child.wait();
    true
}

/// Test seam: when armed, the supervision loop's next tick parks on this
/// channel instead of sleeping, so a test can hold the loop still across a
/// stop and prove which actor sent the TERM. `None` in production (the seam
/// never compiles into the binary) and in tests that never arm it. Armed only
/// under the same `HomeSandbox` lock every delegate-spawning test holds, so
/// no other run's loop can park on it.
#[cfg(test)]
static TICK_HOLD: std::sync::Mutex<
    Option<(std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>)>,
> = std::sync::Mutex::new(None);

/// Arm the tick hold. The returned sender releases the parked tick; the
/// returned receiver carries the parked tick's ack, so the test waits on a
/// PROOF the loop is parked rather than on a guessed schedule — a starved
/// loop thread (a loaded box) must not slip a stop past the hold. Unix-only
/// like its one caller, the fast-TERM binding test.
#[cfg(all(test, unix))]
fn arm_tick_hold() -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (ack_tx, ack_rx) = std::sync::mpsc::channel();
    *TICK_HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some((release_rx, ack_tx));
    (release_tx, ack_rx)
}

/// Park the supervision loop's tick on the hold, when a test armed it. The
/// pair is TAKEN, so exactly one tick parks and the loop ticks freely from
/// the next iteration; the ack is sent BEFORE the park so the test's wait
/// ends only once this tick can no longer check anything. Dropping the
/// test's release sender unparks the tick. The wait is bounded: a test that
/// dies without releasing its sender unblocks the loop after
/// [`TICK_HOLD_TIMEOUT`] instead of wedging the run forever.
#[cfg(test)]
fn hold_tick() {
    let held = std::mem::take(&mut *TICK_HOLD.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some((release, ack)) = held {
        let _ = ack.send(());
        let _ = release.recv_timeout(TICK_HOLD_TIMEOUT);
    }
}

/// How long a parked tick waits for its release. A hang detector, not a race
/// bound: the only test that arms the hold releases within a second.
#[cfg(test)]
const TICK_HOLD_TIMEOUT: Duration = Duration::from_secs(120);

/// Test seam: armed, the host-exit finalize returns right after its record
/// rename and before its done write, leaving exactly what a process death in
/// that window leaves on disk. A single `swap` consumes it, so one armed seam
/// stops one finalize; never compiled into the binary.
#[cfg(test)]
static DIE_AFTER_PROMOTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when the caller pins its own `--output-format` in `args`. clauth then
/// spawns no format flag of its own, and the child's output shape is unknown.
fn sets_output_format(extra_args: &[String]) -> bool {
    crate::start::claude_option_args(extra_args)
        .iter()
        .any(|a| a == "--output-format" || a.starts_with("--output-format="))
}

/// True when raw `args` carries `flag` as its own token (`--flag`) or as an
/// equals spelling (`--flag=value`). The typed-arg shadow rules refuse on this
/// rather than guessing precedence between a typed flag and its raw twin.
fn args_carry_flag(args: &[String], flag: &str) -> bool {
    words_carry_flag(crate::start::claude_option_args(args), flag)
}

/// True when any word of `words` is `flag` or its equals spelling
/// (`--flag=value`), whatever position clauth's option parser gives it.
fn words_carry_flag(words: &[String], flag: &str) -> bool {
    words.iter().any(|word| {
        word.strip_prefix(flag)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// What the stdout reader keeps from a streamed delegate. The transcript runs to
/// megabytes and only the terminal envelope is wanted, so lines are inspected and
/// dropped rather than buffered, alongside a bounded tail of the assistant text
/// that lets a killed run still return something.
#[derive(Default)]
struct StreamCapture {
    /// The child's own session id, from the first event carrying one. The handle
    /// a later `resume` needs, and the only way to get it out of a run that never
    /// reached its terminal envelope.
    session_id: Option<String>,
    /// The newest `rate_limit_event` line. Kept because stdout is no longer
    /// buffered whole: without it a throttle that shows up only there would stop
    /// being detectable on a non-zero exit.
    rate_limit_line: Option<String>,
    /// Last line tagged `type:"result"`.
    result_line: Option<String>,
    /// Last parseable non-delta line, whatever its type: the same fallback
    /// [`result_event`] applies to a transcript array.
    last_line: String,
    /// Assistant text from completed message blocks.
    text: String,
    /// Deltas of the block still in flight. Cleared by that block's own
    /// `assistant` event, which carries the same text, so nothing lands twice.
    pending: String,
}

impl StreamCapture {
    /// The whole of stdout as one buffer, for a caller-pinned output format.
    fn from_raw(bytes: &[u8]) -> Self {
        Self {
            last_line: String::from_utf8_lossy(bytes).into_owned(),
            ..Self::default()
        }
    }

    /// The bytes to parse as the delegate's terminal envelope.
    fn envelope_src(&self) -> &str {
        self.result_line.as_deref().unwrap_or(&self.last_line)
    }

    /// Assistant text produced so far: completed blocks plus the in-flight one.
    fn partial_text(&self) -> String {
        format!("{}{}", self.text, self.pending)
    }

    fn push_line(&mut self, line: &str) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        // Every event carries it, deltas included, so this is read before the
        // type match returns early for one.
        if self.session_id.is_none()
            && let Some(id) = value.get("session_id").and_then(serde_json::Value::as_str)
        {
            self.session_id = Some(id.to_string());
        }
        match value.get("type").and_then(serde_json::Value::as_str) {
            Some("rate_limit_event") => {
                self.rate_limit_line = Some(line.to_string());
                return;
            }
            // Token-level deltas: liveness plus the in-flight block's text. Kept
            // out of `last_line` so a parse-failure report shows a real event.
            Some("stream_event") => {
                self.push_delta(&value);
                return;
            }
            Some("result") => self.result_line = Some(line.to_string()),
            Some("assistant") => self.push_assistant(&value),
            _ => {}
        }
        self.last_line = line.to_string();
    }

    /// Fold a completed assistant message's text blocks into the salvage buffer.
    fn push_assistant(&mut self, value: &serde_json::Value) {
        self.pending.clear();
        let Some(blocks) = value.pointer("/message/content").and_then(|c| c.as_array()) else {
            return;
        };
        for block in blocks {
            if block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(serde_json::Value::as_str)
            {
                self.text.push_str(text);
            }
        }
        keep_tail(&mut self.text, PARTIAL_TEXT_CAP);
    }

    /// Append a `content_block_delta` chunk. Thinking deltas are skipped: the
    /// salvage is the answer, not the reasoning behind it.
    fn push_delta(&mut self, value: &serde_json::Value) {
        if value
            .pointer("/event/delta/type")
            .and_then(serde_json::Value::as_str)
            == Some("text_delta")
            && let Some(text) = value
                .pointer("/event/delta/text")
                .and_then(serde_json::Value::as_str)
        {
            self.pending.push_str(text);
            keep_tail(&mut self.pending, PARTIAL_TEXT_CAP);
        }
    }
}

/// Trim a salvage buffer to its last `cap` bytes, on a char boundary.
fn keep_tail(s: &mut String, cap: usize) {
    if s.len() <= cap {
        return;
    }
    let mut start = s.len() - cap;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s.replace_range(..start, "");
}

/// The delegate's newest assistant text as one bounded display line: the last
/// [`TAIL_CAP`] bytes (on a char boundary), every whitespace run collapsed to a
/// single space and the ends trimmed. A running status is a status, and a
/// delegate's answer is full of newlines.
fn tail_line(capture: &StreamCapture) -> String {
    let mut text = capture.partial_text();
    keep_tail(&mut text, TAIL_CAP);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A run's "write this now" callback, handed an OWNED snapshot (tail + session
/// id) rather than the capture itself. The snapshot is extracted under the
/// capture lock and the lock released before the call, so no sink can nest the
/// capture lock inside whatever lock it takes — the production sink takes
/// `Handoff`'s state lock, and a capture-lock -> state-lock nest is the
/// deadlock shape this ownership split exists to refuse.
///
/// The sink resolves its target record per call rather than closing over one,
/// because a blocking run acquires a record mid-read when its caller abandons
/// the call (`Handoff::heartbeat`). A beat that finds none writes nothing.
type HeartbeatSink<'a> = &'a mut dyn FnMut(String, Option<String>);

/// Read the child's stdout to EOF, pushing every line into the shared `capture`
/// under its lock. Non-streaming mode drains the pipe whole (there is nothing
/// to heartbeat until the child exits) and stores the drain in the same slot.
///
/// `heartbeat` is the run's "write this now" callback, called at most once per
/// [`HEARTBEAT_INTERVAL`]. The throttle lives HERE rather than in the sink so it
/// is testable in one place and every sink stays pure.
///
/// EVERY server-produced run passes a sink, blocking ones included — a blocking
/// run can acquire a job record mid-read, and one that never does simply has
/// every beat resolve to no record. `None` is a test fixture calling this
/// directly, which is what keeps the function pure under test. "Heartbeats are
/// background-only" used to be structural here and no longer is; what bounds a
/// blocking run's writes is that it has no record to write into until its caller
/// abandons it.
fn read_stdout<R: std::io::Read>(
    reader: R,
    streaming: bool,
    capture: &std::sync::Arc<std::sync::Mutex<StreamCapture>>,
    mut heartbeat: Option<HeartbeatSink<'_>>,
) {
    let mut reader = reader;
    if !streaming {
        let bytes = drain_pipe(&mut reader);
        *capture.lock().unwrap_or_else(|e| e.into_inner()) = StreamCapture::from_raw(&bytes);
        return;
    }
    let mut buffered = std::io::BufReader::new(reader);
    let mut raw = Vec::new();
    let mut last_beat: Option<Instant> = None;
    loop {
        raw.clear();
        // read_until over lines(): a single event can carry a multi-megabyte tool
        // result, and invalid UTF-8 must not end the capture early.
        match std::io::BufRead::read_until(&mut buffered, b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let mut beat_now = false;
        if heartbeat.is_some() {
            let now = Instant::now();
            if last_beat.is_none_or(|t| now.duration_since(t) >= HEARTBEAT_INTERVAL) {
                last_beat = Some(now);
                beat_now = true;
            }
        }
        let (tail, session) = {
            let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
            capture.push_line(String::from_utf8_lossy(&raw).trim());
            if beat_now {
                (tail_line(&capture), capture.session_id.clone())
            } else {
                (String::new(), None)
            }
        };
        if beat_now && let Some(sink) = heartbeat.as_mut() {
            sink(tail, session);
        }
    }
}

/// Every envelope for a run that handed back no clean result: its own `reason`
/// text, then the text the run had already produced and the handle that finishes
/// it without paying twice.
///
/// ONE builder for the kill path, the non-zero exit and the unparseable
/// envelope. The argument was won for the kill path and written into its own
/// doc comment — the target account's window is spent whether or not clauth
/// keeps the output, so discarding it is a second loss on top of the first — and
/// nothing about the other two exits makes it less true. Three copies of the
/// clause rule is how they drift.
///
/// The handle turns on the session id alone: a shared run's transcript is already
/// in the global store, and an isolated one's is lifted into it on teardown. That
/// lift is best-effort and this builder cannot observe it — see
/// [`crate::start::rescue_teardown`], which defers to a live sibling — so the
/// reply hands back the handle and never tells a caller its transcript is gone.
///
/// `pinned` is the id clauth spawned the run under (`--session-id`/`--resume`):
/// the handle is the capture's own id when one exists, else the pinned one —
/// which is the SAME id, so the fallback is exact, never a guess. The
/// no-handle clause fires only when both are absent, which is the pre-spawn
/// cancel: no child, no transcript, nothing to promise.
fn salvage_envelope(
    profile: &str,
    mut reason: String,
    capture: &StreamCapture,
    pinned: Option<&str>,
) -> serde_json::Value {
    let partial = capture.partial_text();
    if !partial.is_empty() {
        reason.push_str(". the text it had written is in `partial_result`");
    }
    // The clause and the field it promises are decided together, so a reply can
    // never offer a handle it did not attach. No id means no handle, whatever
    // the isolation was: a run that died before any event named a session AND
    // was never pinned has no transcript clauth ever saw, so it is told that
    // and nothing else.
    let handle = match capture.session_id.as_deref().or(pinned) {
        None => {
            reason.push_str(". no session id ever reached clauth, so there is no resume handle");
            None
        }
        Some(id) => {
            reason.push_str(". pick the run back up with `session_id: \"<session_id>\"`");
            Some(id.to_string())
        }
    };
    let mut payload = serde_json::json!({
        "profile": profile,
        "is_error": true,
        "result": reason,
    });
    if !partial.is_empty() {
        payload["partial_result"] = serde_json::Value::String(partial);
    }
    if let Some(id) = handle {
        payload["session_id"] = serde_json::Value::String(id);
    }
    payload
}

/// Envelope for a delegate the caller stopped through `monitor({cancel: true})`.
///
/// `cancelled` rather than a `timed_out` value: a cancel is a decision, not a
/// clock.
///
/// `reason` is the caller's, because the two stages differ in the one fact a
/// caller acts on: a cancel caught before the spawn spent nothing, while one
/// caught by the supervision loop spent whatever the run had already used. The
/// fields do not differ, so they are stamped here.
fn cancelled_envelope(
    profile: &str,
    reason: String,
    elapsed: Duration,
    capture: &StreamCapture,
    pinned: Option<&str>,
) -> serde_json::Value {
    let mut payload = salvage_envelope(profile, reason, capture, pinned);
    payload["cancelled"] = serde_json::json!(true);
    payload["elapsed_secs"] = serde_json::json!(elapsed.as_secs());
    payload
}

/// Envelope for a delegate the host session's exit stopped: the group got its
/// SIGTERM (the transcript flushed) and the teardown legs ran, so the pinned
/// id resumes it. The `stopped` marker is what the record's own flag is
/// derived from at the finalize. `transcript_rescued` is [`rescue_teardown`]'s
/// own verdict — whether an isolated run's transcript actually reached the
/// global store — which is what the stopped note keys its resumable split on,
/// since the envelope is written either way.
///
/// [`rescue_teardown`]: crate::start::rescue_teardown
fn stopped_envelope(
    profile: &str,
    reason: String,
    elapsed: Duration,
    capture: &StreamCapture,
    pinned: Option<&str>,
    transcript_rescued: bool,
) -> serde_json::Value {
    let mut payload = salvage_envelope(profile, reason, capture, pinned);
    payload["stopped"] = serde_json::json!("host_exit");
    payload["elapsed_secs"] = serde_json::json!(elapsed.as_secs());
    payload["transcript_rescued"] = serde_json::json!(transcript_rescued);
    payload
}

/// Resolve a `resume` id to the workspace its transcript was recorded under,
/// plus the agent the transcript's last `agent-setting` record names (the agent
/// a resume runs again). The id must pin a top-level transcript: Claude Code
/// answers no-match for a nested `agent-<hex>` stem. The workspace is where
/// clauth spawns so the resumed conversation keeps the project settings and cwd
/// it was recorded under; Claude Code itself opens a session id recorded under
/// another project's cwd (measured on CC 2.1.309: a projB id resumed from projA
/// ran, exit 0), so the recorded workspace is clauth's own choice, not a
/// constraint CC imposes.
///
/// `latest` is refused, though `clauth resume` takes it: the newest session in
/// the whole store is usually the operator's own live one, and spending an
/// account's window continuing that is never what a delegate meant by it.
fn resolve_resume_workspace(
    session_id: &str,
) -> std::result::Result<(std::path::PathBuf, Option<String>), String> {
    if session_id == "latest" {
        return Err(
            "resume needs an exact session id; `latest` is a `clauth resume` shorthand".to_string(),
        );
    }
    let (session, workspace) = pinned_resume(session_id)?;
    Ok((workspace, session.agent()))
}

/// The transcript one resume id pins and the workspace it records, or the
/// refusal naming which dead end stopped it: no top-level transcript, no
/// recorded workspace in it, or that workspace since removed. One function owns
/// those checks, shared by the spawn path (which adds the transcript's agent,
/// [`resolve_resume_workspace`]) and the origin read (which needs only the
/// workspace, [`resume_workspace_head`]).
fn pinned_resume(
    session_id: &str,
) -> std::result::Result<(crate::sessions::SessionRef, std::path::PathBuf), String> {
    let no_transcript = || {
        format!(
            "can't resume '{}': no transcript for it, or none recording a workspace",
            echo_name(session_id)
        )
    };
    let session = crate::sessions::find_session_top_level(session_id).ok_or_else(no_transcript)?;
    let workspace = session.workspace().ok_or_else(no_transcript)?;
    if !workspace.is_dir() {
        return Err(format!(
            "can't resume '{}': workspace '{}' no longer exists",
            echo_name(session_id),
            workspace.display()
        ));
    }
    Ok((session, workspace))
}

/// [`resolve_resume_workspace`] off the runtime thread. The resolution scans the
/// whole transcript for its last agent record, and the server's single-threaded
/// runtime must not hold its one thread for that read. Both pre-flight callers
/// read an unresolved resume as "fall back to the caller's cwd", so a failed
/// blocking task lands in the same `None`.
async fn resolve_resume_workspace_off_runtime(
    session_id: Option<&str>,
) -> Option<(std::path::PathBuf, Option<String>)> {
    let id = session_id?.to_owned();
    tokio::task::spawn_blocking(move || resolve_resume_workspace(&id).ok())
        .await
        .ok()
        .flatten()
}

/// Refuse a `cwd` that disagrees with the workspace a `resume` must run in: the
/// child runs in the recorded workspace so the resumed conversation keeps its
/// project settings and cwd, and a caller-named `cwd` would silently move it.
/// Both sides are canonicalized: one spelling of a path is not the same string
/// as another spelling of it.
fn check_resume_cwd(given: &str, workspace: &std::path::Path) -> std::result::Result<(), String> {
    let given_real = crate::canonical::identity(given)
        .map_err(|e| format!("cwd '{}' cannot be resolved: {e}", echo_path(given)))?;
    let workspace_real = crate::canonical::identity(workspace).map_err(|e| {
        format!(
            "workspace '{}' cannot be resolved: {e}",
            workspace.display()
        )
    })?;
    if given_real != workspace_real {
        return Err(format!(
            "cwd '{}' is not the workspace this session was recorded in ('{}'); \
             drop `cwd` and clauth uses the recorded one",
            echo_path(given),
            workspace.display()
        ));
    }
    Ok(())
}

/// A fresh session id for a delegate run: a random UUID v4, the shape
/// `claude --session-id` takes and hook payloads echo back.
fn fresh_session_id() -> std::result::Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b)
        .map_err(|e| format!("CSPRNG failure pinning a delegate session id: {e}"))?;
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    let h = hex::encode(b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// The session id the delegate's `claude` runs under: a resume keeps the id it
/// continues, a fresh run pins a generated one. One value feeds both
/// [`DELEGATE_SESSION_ENV`] and the `--session-id`/`--resume` flag, so an
/// exemption keyed on the env var matches exactly the session the flag created
/// and nothing the delegate later starts, which inherits the var but runs
/// under its own session id.
fn delegate_session_id(resume: Option<&str>) -> std::result::Result<String, String> {
    match resume {
        Some(id) => Ok(id.to_string()),
        None => fresh_session_id(),
    }
}

/// Compose a delegate's environment on `command`: drop inherited provider
/// routing + the outgoing activation's custom env keys
/// ([`crate::runtime::scrub_profile_env`]), clauth's harness homes and the
/// pane's herdr session ([`crate::herdr::strip_session_env`]), layer the
/// caller's `env`, then clauth's own keys which always win. `CLAUDE_CONFIG_DIR`, the depth guard,
/// the delegate session id and the run's job id tag can't be overridden, and
/// `CLAUDE_CODE_MAX_OUTPUT_TOKENS` only defaults when the caller didn't set
/// it.
fn apply_delegate_env(
    command: &mut Command,
    caller_env: &HashMap<String, String>,
    stale_env_keys: &[String],
    config_dir: &std::path::Path,
    depth: u32,
    session_id: &str,
    job_id: Option<&str>,
) {
    // Delegates are claude sessions; the seam keeps this builder's env story
    // aligned with `start`'s (same scrub, same home pin).
    let engine: &dyn crate::harness::HarnessEngine = &crate::harness::ClaudeEngine;
    engine.scrub_env(command, stale_env_keys);
    crate::herdr::strip_session_env(command);
    command.envs(caller_env);
    if !caller_env.contains_key("CLAUDE_CODE_MAX_OUTPUT_TOKENS") {
        command.env("CLAUDE_CODE_MAX_OUTPUT_TOKENS", DEFAULT_MAX_OUTPUT_TOKENS);
    }
    command
        .env(engine.home_env_key(), config_dir)
        .env(MCP_DEPTH_ENV, (depth + 1).to_string())
        .env(DELEGATE_SESSION_ENV, session_id);
    if let Some(job_id) = job_id {
        command.env(DELEGATE_JOB_ENV, job_id);
    }
}

/// Test seam: a hook run once, right after the next delegate config load, in
/// the window a peer's switch can land in before the strip list reads disk.
/// Set through [`after_next_delegate_config_load`] by a test holding the home
/// sandbox, whose lock serializes every other delegate test.
#[cfg(test)]
type ConfigLoadHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static AFTER_DELEGATE_CONFIG_LOAD: std::sync::Mutex<Option<ConfigLoadHook>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn after_next_delegate_config_load(
    _home: &crate::testutil::HomeSandbox,
    hook: impl FnOnce() + Send + 'static,
) {
    if let Ok(mut slot) = AFTER_DELEGATE_CONFIG_LOAD.lock() {
        *slot = Some(Box::new(hook));
    }
}

/// Where a delegate path has just loaded its config: runs the test seam's
/// hook, and nothing outside tests.
fn delegate_config_loaded() {
    #[cfg(test)]
    if let Some(hook) = AFTER_DELEGATE_CONFIG_LOAD
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        hook();
    }
}

/// Blocking delegate: acquire the target profile's runtime, spawn a headless
/// `claude -p` with piped stdio, enforce whichever deadlines that run has, and
/// parse its JSON envelope. Returns `Ok(envelope)` on a clean parse and a
/// [`salvage_envelope`] for every other way a SPAWNED run can end — killed,
/// cancelled, non-zero exit, unreadable output — because each of those spent the
/// window and each has output worth handing back. `Err(reason)` is reserved for
/// the refusals BEFORE the spawn, which carry no capture; the caller wraps one
/// in an `is_error` envelope.
/// Records observed throughput / rate-limit hits as a side effect, and runs
/// `crate::sessions::stamp_run_sessions` and (isolated)
/// `crate::start::rescue_teardown` on the way out.
/// Never bubbles a transport-level error.
fn run_delegate(opts: DelegateOpts<'_>) -> std::result::Result<serde_json::Value, String> {
    // Anchors the pre-spawn arm's `elapsed_secs`, which measures the time spent
    // getting to a spawn rather than the run's own: nothing has run yet.
    let entered = Instant::now();
    let handoff = opts.handoff.clone();
    let config = load_config().map_err(|e| format!("failed to load config: {e}"))?;
    delegate_config_loaded();
    let profile_name = ProfileName::from(opts.profile);
    let target = config
        .find(&profile_name)
        .ok_or_else(|| profile_not_found(opts.profile, ProfileNotFoundFix::CallProfiles))?;
    // Capture the identities the delegate-end records gate on, from the SAME
    // `target` the env is built from: a record firing after another process
    // edited the credential writes nothing. The throughput capture applies the
    // spawn OAuth identity rule — the disk anchor is adopted only when the
    // stored token still equals the in-memory token, else the unanchored digest
    // is carried and the record compares as changed (F1).
    let spawn_throughput = crate::usage::throughput_identity_for_spawn(&profile_name, target);
    let spawn_third_party = third_party_identity(
        target.provider,
        target.api_key.as_deref(),
        target.console.as_ref(),
        target.base_url.as_deref(),
    );
    // Strip the outgoing profile's custom env so a delegate for `<target>` does
    // not inherit whoever was globally active — or, with no marker to read
    // (a `switch_off` by a clauth that predates `~/.clauth/base-env.json`
    // cleared it without touching the file), the departed
    // account whose entries are still in the live settings (mirrors
    // `clauth start`). Read once here: the pre-flight's demand and the
    // runtime acquire below both consume it, with the outgoing account's keys
    // as disk holds them: a peer's switch since the config read stamped them.
    let stale_env_keys = crate::actions::outgoing_env_keys_now(&config)
        .map_err(|e| format!("failed to load config: {e}"))?;
    // A resume must land in the workspace its transcript was recorded under, so
    // that resolution REPLACES the caller's cwd instead of sitting beside it; a
    // `cwd` that disagrees is a mistake worth naming, not one to spawn into.
    // Resolved before the pre-flight so the demand reads the project settings
    // of the directory the child will actually run in, and the resumed
    // session's own agent (folded as `--agent` when the call names none).
    let (workspace, resume_agent) = match opts.resume {
        Some(id) => {
            let (workspace, agent) = resolve_resume_workspace(id)?;
            if let Some(dir) = opts.cwd {
                check_resume_cwd(dir, &workspace)?;
            }
            (Some(workspace), agent)
        }
        None => (None, None),
    };
    let (models, families, agent_without_model, unknown) = delegate_families(
        target,
        opts.isolation,
        opts.model,
        opts.subagent_type,
        &opts.extra_args,
        &opts.env,
        &stale_env_keys,
        spawn_cwd(workspace.clone(), opts.cwd).as_deref(),
        resume_agent.as_deref(),
    );
    let credit_billed = crate::claude_json::credit_billed_families();
    // Mirrors `disable_profile`'s own live-session refusal from the other
    // direction: that guard stops disabling a profile mid-session, this one
    // stops opening a brand-new session on one already disabled. Also the
    // backstop for a background job whose target changed after its pre-flight,
    // since the config is re-loaded here. Guard rationale: `preflight_target`.
    preflight_target(
        target,
        &config,
        &profile_name,
        &models,
        &families,
        agent_without_model.as_deref(),
        unknown,
        &credit_billed,
    )?;

    if let Some(dir) = opts.cwd
        && !std::path::Path::new(dir).is_dir()
    {
        return Err(format!(
            "cwd does not exist or is not a directory: {}",
            echo_path(dir)
        ));
    }

    // Guard kept alive across spawn+wait; dropped on return for RAII teardown.
    // A delegate is a one-shot headless run against a named account, so it never
    // follows the chain — moving it mid-prompt would change who answered.
    let runtime = ProfileRuntime::acquire(
        target,
        opts.isolation,
        &stale_env_keys,
        false,
        crate::live_sessions::Launcher::Delegate,
    )
    .map_err(|e| {
        if e.is::<crate::actions::HalfRenamed>() {
            e.to_string()
        } else {
            format!("failed to acquire runtime: {e}")
        }
    })?;

    // The acquire above is the longest thing that can happen before a child
    // exists, and the supervision loop that reads this flag does not exist until
    // one does: its rotation-lock wait queues behind a same-profile rotation or
    // session start (bounded by `runtime::ROTATION_LOCK_TIMEOUT`, tens of seconds),
    // and a copy-mode host mirrors `~/.claude`
    // inside it. A stop that landed in there must not now spawn the run it
    // stopped. Nothing has been spent at this point, which is the fact the
    // caller acts on — and the fact that decides [`Handoff::hand_off`] stops an
    // abandoned run here rather than minting a job file for it.
    //
    // The host-exit arm sits ABOVE the cancel guard: the same flag makes
    // [`Handoff::is_cancelled`] true, and the cause must not read as the
    // caller's cancel. No child ever existed, so the envelope carries no
    // handle and no rescue verdict.
    if handoff.as_ref().is_some_and(|h| h.is_host_exit()) {
        // One read of the clock: two would let the prose and `elapsed_secs`
        // straddle a second boundary and disagree in the same envelope.
        let waited = entered.elapsed();
        return Ok(stopped_envelope(
            opts.profile,
            format!(
                "delegate stopped when the session exited, after {}s, before it spawned: the \
                 account's window was not spent",
                waited.as_secs()
            ),
            waited,
            &StreamCapture::default(),
            None,
            false,
        ));
    }
    if handoff.as_ref().is_some_and(|h| h.is_cancelled()) {
        // One read of the clock: two would let the prose and `elapsed_secs`
        // straddle a second boundary and disagree in the same envelope.
        let waited = entered.elapsed();
        return Ok(cancelled_envelope(
            opts.profile,
            format!(
                "delegate cancelled after {}s, before it spawned: the account's window was \
                 not spent",
                waited.as_secs()
            ),
            waited,
            &StreamCapture::default(),
            // No child ever existed: no transcript, no handle to promise.
            None,
        ));
    }

    let session_id = delegate_session_id(opts.resume)?;
    let engine: &dyn crate::harness::HarnessEngine = &crate::harness::ClaudeEngine;
    let mut command = engine.command();
    let job_id = handoff.as_ref().and_then(|h| h.job_id());
    apply_delegate_env(
        &mut command,
        &opts.env,
        &stale_env_keys,
        runtime.config_dir(),
        opts.depth,
        &session_id,
        job_id.as_deref(),
    );
    // Stream the child's events as NDJSON instead of waiting for one terminal
    // blob: the terminal envelope is one event among many, and a run stopped or
    // crashed must still hand back the text it wrote.
    // `stream-json` refuses to run under `-p` without `--verbose`;
    // `--include-partial-messages` adds the token deltas.
    let streaming = !sets_output_format(&opts.extra_args);
    // stdin stays null: claude 2.1.327 takes settings and managed settings from
    // a piped stdin's initialize line (`--initialize-fields=settings`,
    // `--managed-settings-in-initialize`), whose content no scan of `args` sees.
    command
        .args(["-p", opts.prompt])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    if streaming {
        command.args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]);
    }
    // Isolated only: suppress operator/project MCP servers for a clean blind
    // session (mirrors `start.rs`). A shared delegate inherits its config-dir's
    // MCP servers so it can do research/nav. Recursion stays capped either way:
    // the `CLAUTH_MCP_DEPTH` guard refuses a nested `delegate` even when the child
    // loads clauth's own server. Callers can still pass `--mcp-config` (and
    // `--strict-mcp-config`) via `args` to scope a shared delegate.
    if opts.isolation == Isolation::Isolated {
        command.arg("--strict-mcp-config");
    }
    if let Some(m) = opts.model {
        command.args(["--model", m]);
    }
    if let Some(agent) = opts.subagent_type {
        command.args(["--agent", agent]);
    }
    if let Some(tools) = opts.allowed_tools {
        command.arg("--allowedTools").arg(tools.join(","));
    }
    if let Some(mode) = opts.permission_mode {
        command.args(["--permission-mode", mode]);
    }
    // profiles.toml's start effort, unless `args` name the caller's own
    // ([`crate::model_effort::launch_effort`]). No word gate: argv opens with
    // `-p`, so no word of `args` is read as a subcommand.
    if let Some(level) = crate::model_effort::launch_effort(&config.state, target, &opts.extra_args)
    {
        command.args(["--effort", level]);
    }
    if let Some(id) = opts.resume {
        // One word, so an id starting with `-` is never read as an option
        // (claude's own launches pass `--resume=<id>` the same way).
        command.arg(format!("--resume={id}"));
    } else {
        // the pinned id is what CLAUTH_DELEGATE_SESSION_ID names, so a hook
        // exemption keyed on that var scopes to exactly this session
        command.args(["--session-id", &session_id]);
    }
    // If the run's directory is the real `$HOME`, guard against the
    // project-settings leak.
    let delegate_cwd = spawn_cwd(workspace, opts.cwd);
    if let Some(dir) = delegate_cwd.as_deref() {
        command.current_dir(dir);
        crate::runtime::guard_home_project_settings(&mut command, dir);
    }
    // A delegate is a headless `claude -p` run, which never waits on a shell a
    // subagent backgrounds, so its settings file always carries the
    // foreground-spawn hook, symlinked `projects` or not. With no resolved cwd
    // the child inherits this server's, the cwd `.` names.
    let settings_cwd = delegate_cwd
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let settings_file =
        crate::runtime::spawn_settings_file(runtime.config_dir(), runtime.session_id());
    if let Some(warning) = crate::cc_exempt::apply_spawn_settings(
        &mut command,
        runtime.config_dir(),
        &settings_cwd,
        &opts.extra_args,
        crate::cc_exempt::Model,
        &crate::cc_exempt::hook_command(crate::cc_exempt::READ_HOOK_SUBCOMMAND),
        Some(&crate::cc_exempt::hook_command(
            crate::cc_exempt::FOREGROUND_SPAWN_HOOK_SUBCOMMAND,
        )),
        &settings_file,
    )? {
        logline!("{warning}");
    }

    let run_start = std::time::SystemTime::now();

    // The delegate runs in its own process group, so a stop can reach the
    // whole tree — claude, its MCP servers, its shell children — with one
    // killpg, and nothing the delegate spawns joins the server's group. A
    // process that escapes the group (a Bash call's `&` child, in the Bash's
    // own session) still carries the run's [`DELEGATE_JOB_ENV`] tag, which
    // the stop sweeps by.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("failed to spawn claude: {e}"))?;
    // Re-key the row `acquire` registered: `std::process::id()` there reads THIS
    // process, the mcp server, so every delegate through this server would share
    // one pid. The herdr pane-tag walk joins rows to processes by pid, and a row
    // keyed on the mcp names a delegate's account for the pane hosting the
    // parent session (the pane the delegate's child runs in). The child IS the
    // session; its row must say so. The cwd registered beside the pid is the
    // server's too, so move it onto the directory the child runs in when there
    // is one, made absolute since a reader of the row cannot resolve a relative
    // spelling against this server's cwd; a delegate with no cwd inherits the
    // server's, which the row already holds. The same update records the child
    // through the setter `clauth start` uses, so a SIGKILLed mcp frees only its
    // marker while the row's recorded child keeps the tree, sessions dir and
    // row live; `launch_families` and `credit_leave_aware` stay unset because a
    // delegate never follows the chain. Best-effort like the register itself —
    // a failed update leaves a wrong key, never a dead run.
    if let Err(e) = crate::live_sessions::update_as_session(runtime.session_id(), |fields| {
        fields.set_pid(child.id());
        fields.set_claude_pid(child.id());
        if let Some(dir) = delegate_cwd
            .as_deref()
            .and_then(|dir| std::path::absolute(dir).ok())
        {
            fields.set_cwd(dir);
        }
    }) {
        logline!("clauth: re-keying the delegate session onto its child failed: {e}");
    }
    // A child exists, so the target's window is being spent from here: a caller
    // that walks away now gets this run handed off to a job file rather than
    // stopped, which is the whole difference [`Handoff::hand_off`] reads.
    if let Some(handoff) = handoff.as_ref() {
        handoff.mark_spawned();
        // The start token the sweep's backstop compares against, so a recorded
        // child pid the OS reused is never killed. Windows keeps today's
        // behaviour: no pid recorded, no backstop kill.
        #[cfg(unix)]
        let (child_pid, child_start_token) = (
            child.id(),
            crate::daemon::gateway::process_start_time(child.id()),
        );
        #[cfg(windows)]
        let (child_pid, child_start_token) = (0, None);
        handoff.stamp_spawn_facts(&session_id, child_pid, child_start_token);
    }

    // Drain both pipes on their own threads from the moment of spawn, into
    // shared slots taken below once the child exits. A bare try_wait loop never
    // reads, so a >~64KiB result blocks the child on a full pipe and it never
    // exits. Killing the child closes the write ends; the readers hit EOF and
    // exit on their own.
    let start = Instant::now();
    let capture_slot = std::sync::Arc::new(std::sync::Mutex::new(StreamCapture::default()));
    let stderr_slot = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let beat_handoff = handoff.clone();
    // Each reader signals EOF once its slot is final: the bytes only mean
    // something at EOF, and the take below must know whether it is reading a
    // drained pipe or whatever was in flight.
    let (stdout_eof_tx, stdout_eof_rx) = std::sync::mpsc::channel::<()>();
    let stdout_reader_eof = child.stdout.take().map(|h| {
        let capture = std::sync::Arc::clone(&capture_slot);
        std::thread::spawn(move || {
            match beat_handoff {
                // A run that owns a job file rewrites it as it reads, so a
                // `monitor` check sees liveness that would otherwise die with
                // this task. Best-effort: a failed heartbeat costs one stale
                // check, and must never end the capture.
                //
                // The record is resolved PER BEAT rather than once here,
                // because a blocking run gets its file mid-run when its caller
                // walks away and this thread was spawned before it existed.
                // What keeps that record alive until the first beat lands — or
                // forever, on a pinned `--output-format` run, which never
                // beats at all — is its `recorded_at` mint stamp, not this
                // closure.
                Some(handoff) => {
                    let mut beat = |tail: String, session: Option<String>| {
                        handoff.heartbeat(now_ms(), &tail, session.as_deref());
                    };
                    read_stdout(h, streaming, &capture, Some(&mut beat));
                }
                None => read_stdout(h, streaming, &capture, None),
            }
            let _ = stdout_eof_tx.send(());
        });
        stdout_eof_rx
    });
    let (stderr_eof_tx, stderr_eof_rx) = std::sync::mpsc::channel::<()>();
    let stderr_reader_eof = child.stderr.take().map(|mut h| {
        let stderr_slot = std::sync::Arc::clone(&stderr_slot);
        std::thread::spawn(move || {
            let bytes = drain_pipe(&mut h);
            *stderr_slot.lock().unwrap_or_else(|e| e.into_inner()) = bytes;
            let _ = stderr_eof_tx.send(());
        });
        stderr_eof_rx
    });

    // The resume took the session: the stopped record that carried this id
    // was the note's one reminder of it, and a later compaction must not
    // offer the already-resumed run again. It sits here, AFTER the drains
    // started, because the removal sweeps a still-`running` corpse's tag
    // first (see `jobs::remove_stopped_with_session`) — that sweep spends up
    // to the group grace, and the child's pipes must already be draining so
    // the sweep cannot block the child on a full pipe.
    if opts.resume.is_some() {
        // The fence's instant is THIS run's own start, the anchor its record
        // carries: a background reserve mints that record before this call and
        // a blocking run's spawn mints from the same stamp, so a write-time
        // instant would fence the resumed run's own later stop as one the
        // resume consumed.
        let resumed_at = handoff
            .as_ref()
            .and_then(|handoff| handoff.started_at())
            .unwrap_or_else(crate::usage::now_ms);
        jobs::remove_stopped_with_session(&session_id, crate::usage::now_ms(), resumed_at);
    }

    // Nothing between the spawn above and the capture take below may return:
    // the child is already outliving this function's future (`Child::drop`
    // does not kill), the reader threads are detached on purpose (see the
    // parked-thread note at the take), and a return before the take would
    // drop the shared slots while the readers are still writing into them —
    // losing everything the run produced. So a supervision failure kills and
    // falls through to the same take every other path takes, carrying its
    // reason. `run_delegate_never_returns_between_spawning_the_reader_and_taking_the_capture`
    // is the guard; this comment only says why it is there.
    let outcome = loop {
        // A host exit outranks a finished child: the exit stop's own SIGTERM
        // may have killed the child before this loop saw the flag, and the
        // record must read `stopped`, never a salvage of a signal death.
        if handoff.as_ref().is_some_and(|h| h.is_host_exit()) {
            let job_id = handoff.as_ref().and_then(|h| h.job_id());
            #[cfg(unix)]
            {
                let walked = stop_delegate_group(&mut child, job_id.as_deref());
                if !walked && let Some(handoff) = handoff.as_ref() {
                    handoff.stamp_tag_walk_failed();
                }
            }
            #[cfg(not(unix))]
            stop_delegate_group(&mut child, job_id.as_deref());
            break Err(WaitEnd::HostExit);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                // The only stop left: the caller asked for it through
                // `monitor({cancel: true})`. The host's TaskStop bounds the
                // call on the caller's side, and nothing bounds the run here.
                if handoff.as_ref().is_some_and(|h| h.is_cancelled()) {
                    let job_id = handoff.as_ref().and_then(|h| h.job_id());
                    #[cfg(unix)]
                    {
                        let walked = stop_delegate_group(&mut child, job_id.as_deref());
                        if !walked && let Some(handoff) = handoff.as_ref() {
                            handoff.stamp_tag_walk_failed();
                        }
                    }
                    #[cfg(not(unix))]
                    stop_delegate_group(&mut child, job_id.as_deref());
                    break Err(WaitEnd::Cancelled);
                }
                #[cfg(test)]
                hold_tick();
                std::thread::sleep(RUN_POLL_INTERVAL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(WaitEnd::Failed(format!("failed to wait for claude: {e}")));
            }
        }
    };

    // Both slots are final only at EOF — before it, a slot may still be empty
    // while the child's words sit in its reader's own buffer — so the take
    // waits for both readers' EOF signals, sharing one deadline, and then
    // proceeds with whatever arrived, letting a failed run's reason and its
    // throttle/402 scan see what the child actually printed on either pipe.
    // The wait stays bounded and never joins: a grandchild that inherited
    // claude's stdout or stderr keeps its reader parked in `read` long after
    // the child is gone, and an unbounded wait here would wedge the run — and
    // its liveness record — on the grandchild. What a run past the grace still
    // costs is any bytes a reader had not stored yet; the parked threads are
    // bounded so: each writes nothing after this take (its beats resolve
    // `Finished` and write nothing, and its slot writes land in slots nobody
    // reads), holds no lock while writing, and drops its `Arc`s when it exits.
    //
    // A host exit pays this wait inside the exit drain, which is waiting for
    // the stopped record this function's caller writes next, so that path
    // takes the shorter grace (see [`EXIT_PIPE_EOF_GRACE`]).
    let eof_grace = if matches!(outcome, Err(WaitEnd::HostExit)) {
        #[cfg(test)]
        HOST_EXIT_EOF_GRACE_TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        EXIT_PIPE_EOF_GRACE
    } else {
        PIPE_EOF_GRACE
    };
    let eof_deadline = Instant::now() + eof_grace;
    for rx in [stdout_reader_eof.as_ref(), stderr_reader_eof.as_ref()]
        .into_iter()
        .flatten()
    {
        let _ = rx.recv_timeout(eof_deadline.saturating_duration_since(Instant::now()));
    }
    let capture = capture_slot
        .lock()
        .map(|mut c| std::mem::take(&mut *c))
        .unwrap_or_default();
    let stderr_bytes = stderr_slot
        .lock()
        .map(|mut b| std::mem::take(&mut *b))
        .unwrap_or_default();

    // Mirrors `start::run_for_code`'s own teardown legs, in the same window: the child
    // has exited and the guard is still alive, so the tree is there to read.
    // See `crate::sessions::stamp_run_sessions` and, on an isolated run,
    // `crate::start::rescue_teardown`.
    let isolated = opts.isolation == Isolation::Isolated;
    let projects_dir = if isolated {
        Some(runtime.config_dir().join("projects"))
    } else {
        crate::profile::claude_dir()
            .ok()
            .map(|d| d.join("projects"))
    };
    if let Some(projects_dir) = projects_dir {
        crate::sessions::stamp_run_sessions(opts.profile, &projects_dir, isolated, run_start);
    }
    // This rescue must stay ahead of the `classify_run` call below: that
    // classification resolves the run's transcript through the global store,
    // and for an isolated run the rescue is what puts it there. Swapping the two
    // silently drops the hook-refusal split from the receipt.
    //
    // The rescue's own result is what the stopped note's resumable split
    // reads: the stop writes its envelope either way, but a rescue that was
    // skipped (another live isolated session, an unreadable marker dir) moved
    // nothing, and the pinned id then names a transcript that never reached
    // the global store — offering it would promise a resume `delegate` then
    // refuses.
    let transcript_rescued = if isolated && let Ok(claude_home) = crate::profile::claude_dir() {
        let (transcripts, _sidecars) = crate::start::rescue_teardown(
            runtime.config_dir(),
            runtime.sessions_dir(),
            &claude_home,
        );
        transcripts > 0
    } else {
        false
    };

    let status = match outcome {
        Ok(status) => status,
        Err(WaitEnd::Failed(reason)) => return Err(reason),
        Err(WaitEnd::HostExit) => {
            // Read once, for the reason the pre-spawn arm reads once.
            let ran_for = start.elapsed();
            return Ok(stopped_envelope(
                opts.profile,
                format!(
                    "delegate stopped when the session exited, after {}s",
                    ran_for.as_secs()
                ),
                ran_for,
                &capture,
                // The envelope carries the rescue verdict: a shared run's
                // transcript is in the global store, an isolated one's only
                // when the rescue above moved it.
                Some(&session_id),
                transcript_rescued,
            ));
        }
        Err(WaitEnd::Cancelled) => {
            // Read once, for the reason the pre-spawn arm reads once.
            let ran_for = start.elapsed();
            return Ok(cancelled_envelope(
                opts.profile,
                format!("delegate cancelled after {}s", ran_for.as_secs()),
                ran_for,
                &capture,
                // The child exists here: the run was cancelled by the
                // supervision loop, so the pinned id is a real handle to its
                // transcript.
                Some(&session_id),
            ));
        }
    };
    let now = now_epoch_secs();
    let dead_key_fp = profile_credential_fingerprint(target);
    match classify_run_with(
        opts.isolation,
        opts.subagent_type,
        status,
        &stderr_bytes,
        &capture,
        opts.profile,
        &session_id,
        dead_key_fp,
        target.proxy.as_ref().map(|record| &record.service),
    ) {
        RunOutcome::Exited {
            envelope,
            throttle_scan,
        } => {
            // A non-zero exit can be a throttle; record it so `profiles` can flag
            // the model as rate-limited (clauth never sees inference 429s any
            // other way).
            if let RateLimit::Yes { retry_after_s } = rate_limit_hint(&throttle_scan) {
                crate::throughput::record_rate_limit(
                    &ProfileName::from(opts.profile),
                    opts.model,
                    retry_after_s,
                    now,
                    spawn_throughput,
                );
            }
            // The dead-key write is the recording half of the clause
            // `classify_run` appended: the run's scan proved the key dead, so
            // the balance marker it advertised goes with it.
            if let Some(fp) = dead_key_fingerprint(&throttle_scan, dead_key_fp) {
                record_dead_key(&profile_name, fp, spawn_third_party);
            }
            Ok(envelope)
        }
        RunOutcome::Unparseable(envelope, throttle_scan) => {
            if let Some(fp) = dead_key_fingerprint(&throttle_scan, dead_key_fp) {
                record_dead_key(&profile_name, fp, spawn_third_party);
            }
            Ok(envelope)
        }
        RunOutcome::Envelope {
            envelope,
            throttle_scan,
        } => {
            // A clean exit can still carry an in-band error envelope (rate limit
            // shows up there with `--output-format json`); branch on `is_error`
            // so a throttle is recorded as one, not as a (bogus) throughput
            // sample.
            if envelope
                .get("is_error")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                if let RateLimit::Yes { retry_after_s } = rate_limit_hint(&envelope.to_string()) {
                    crate::throughput::record_rate_limit(
                        &ProfileName::from(opts.profile),
                        opts.model,
                        retry_after_s,
                        now,
                        spawn_throughput,
                    );
                }
                // An in-band 401 rides the same recording the failure arms run
                // (660): a clean exit with an is_error envelope is still the
                // provider refusing the key, so the balance marker goes with it.
                if let Some(fp) = dead_key_fingerprint(&throttle_scan, dead_key_fp) {
                    record_dead_key(&profile_name, fp, spawn_third_party);
                }
            } else {
                record_throughput_from_envelope(
                    opts.profile,
                    opts.model,
                    &envelope,
                    now,
                    spawn_throughput,
                );
            }
            Ok(envelope)
        }
    }
}

/// What a finished delegate's joined pieces mean, with none of the recording
/// they imply: a throttle hit and a throughput sample are side effects on shared
/// state, and [`run_delegate`] keeps them. The dead-key verdict is the same
/// shape — `dead_key_fp` is data in ([`dead_key_fingerprint`] reads it), and
/// the cache drop + verdict write ([`record_dead_key`]) run at the call site.
///
/// `session_id` is the id clauth pinned at the spawn, so every arm's envelope
/// carries a resumable handle even when nothing the child streamed named one.
///
/// Split out so the two lossy arms run on a real `ExitStatus`: `FakeClaude`
/// drives the spawn path in the tests, but a fake binary asserts nothing about
/// the real envelope contract.
enum RunOutcome {
    /// A clean exit whose terminal envelope parsed: the delegate's own
    /// self-report, verbatim. `throttle_scan` rides it too so the recording
    /// site sees the same sources an in-band error envelope's words hide in.
    Envelope {
        envelope: serde_json::Value,
        throttle_scan: String,
    },
    /// A non-zero exit, salvaged. `throttle_scan` is everything a rate-limit
    /// hint could be hiding in.
    Exited {
        envelope: serde_json::Value,
        throttle_scan: String,
    },
    /// A clean exit whose output was no envelope clauth could read, salvaged.
    /// The throttle scan rides beside it so the caller-side arms see the same
    /// sources the reason did.
    Unparseable(serde_json::Value, String),
}

/// The classifier the inline tests pose directly: a shared run with no
/// `--agent` on an account with no proxy claim, the shape whose failure reason
/// never gains the isolated-agent clause. The spawn path classifies through [`classify_run_with`]. Unix-only
/// because every caller builds an `ExitStatus` through
/// `ExitStatusExt::from_raw`.
#[cfg(all(test, unix))]
fn classify_run(
    status: std::process::ExitStatus,
    stderr_bytes: &[u8],
    capture: &StreamCapture,
    profile: &str,
    session_id: &str,
    dead_key_fp: Option<u64>,
) -> RunOutcome {
    classify_run_with(
        Isolation::Shared,
        None,
        status,
        stderr_bytes,
        capture,
        profile,
        session_id,
        dead_key_fp,
        None,
    )
}

/// [`classify_run`] carrying the run's own isolation and `--agent` spelling:
/// the two facts the isolated-agent clause keys on, known only at the spawn;
/// and the target's proxy service, which the dead-key clause's fix names.
#[allow(clippy::too_many_arguments)]
fn classify_run_with(
    isolation: Isolation,
    subagent_type: Option<&str>,
    status: std::process::ExitStatus,
    stderr_bytes: &[u8],
    capture: &StreamCapture,
    profile: &str,
    session_id: &str,
    dead_key_fp: Option<u64>,
    proxy: Option<&crate::proxy::Service>,
) -> RunOutcome {
    let stdout = capture.envelope_src();
    let stderr = String::from_utf8_lossy(stderr_bytes);
    // ONE scan for both failure arms: a rate-limit hint and a 402 refusal can
    // hide in the child's stderr, its stdout, or a rate_limit_event line that
    // never reached either. The unparseable arm quotes raw stdout in its
    // reason, so its re-check must see the same sources the exit arm's does,
    // or a 402 that exits 0 with unreadable output rides the reply as final.
    let throttle_scan = format!(
        "{stderr}{stdout}{}",
        capture.rate_limit_line.as_deref().unwrap_or_default()
    );
    if !status.success() {
        let mut reason = format!(
            "claude exited with {}: {}",
            status
                .code()
                .map_or_else(|| "signal".to_string(), |c| c.to_string()),
            truncate(stderr.trim(), 2000)
        );
        if let Some(clause) = balance_requalification(profile, &throttle_scan) {
            reason.push_str(&clause);
        }
        if dead_key_fingerprint(&throttle_scan, dead_key_fp).is_some() {
            reason.push_str(&dead_key_clause(profile, proxy));
        }
        if let Some(clause) = isolated_agent_clause(isolation, subagent_type, &stderr) {
            reason.push_str(&clause);
        }
        return RunOutcome::Exited {
            envelope: salvage_envelope(profile, reason, capture, Some(session_id)),
            throttle_scan,
        };
    }
    match parse_delegate_envelope(stdout.trim()) {
        // The envelope is the delegate's own self-report; what clauth adds is
        // the id it pinned, when the child's envelope did not carry one — the
        // same id, so the reply is never without a resume handle — and the
        // hook-refusal split beside `permission_denials`.
        Ok(mut envelope) => {
            stamp_session_id(&mut envelope, session_id);
            classify_hook_refusals(&mut envelope);
            RunOutcome::Envelope {
                envelope,
                throttle_scan,
            }
        }
        Err(mut reason) => {
            if let Some(clause) = balance_requalification(profile, &throttle_scan) {
                reason.push_str(&clause);
            }
            if dead_key_fingerprint(&throttle_scan, dead_key_fp).is_some() {
                reason.push_str(&dead_key_clause(profile, proxy));
            }
            RunOutcome::Unparseable(
                salvage_envelope(profile, reason, capture, Some(session_id)),
                throttle_scan,
            )
        }
    }
}

/// Stamp `session_id` onto an envelope that lacks one. The stamped id is the
/// run's own (pinned at the spawn), so this fills a gap, never overrides a
/// fact the child reported about itself.
fn stamp_session_id(envelope: &mut serde_json::Value, session_id: &str) {
    if envelope.get("session_id").is_none() {
        envelope["session_id"] = serde_json::Value::String(session_id.to_string());
    }
}

/// Split the envelope's `permission_denials` by layer for the receipt.
///
/// Under `--dangerously-skip-permissions` the child still refuses through user
/// `PreToolUse` hooks and `permissions.deny` rules, and its result JSON lists
/// both in `permission_denials` with no layer. A hook refusal leaves a
/// transcript `tool_result` for its own `tool_use_id` — `is_error`, its text
/// starting `PreToolUse:<tool> hook error:` — which the agent usually retries
/// past; a deny-rule denial leaves no transcript row at all. This stamps the
/// hook-refused ids beside the untouched array, so the receipt names the layers
/// apart from data the run already produced, once, when it finalizes.
///
/// The transcript is resolved from the envelope's own `session_id` through the
/// global store, where an isolated run's teardown rescues it before the run
/// finalizes, so an isolated run splits when the file is found, exactly as a
/// shared one does. No transcript, or a read error, leaves the field unstamped
/// and the receipt on the single `permission denials` clause; the
/// classification never errors.
fn classify_hook_refusals(envelope: &mut serde_json::Value) {
    // The field is clauth's own: a child envelope carrying a key of that name
    // must never be trusted unclassified.
    if let Some(map) = envelope.as_object_mut() {
        map.remove(render::HOOK_REFUSAL_IDS);
    }
    let Some(session_id) = envelope
        .get("session_id")
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    let Some(denials) = envelope
        .get("permission_denials")
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    let ids: Vec<&str> = denials
        .iter()
        .filter_map(|entry| entry.get("tool_use_id").and_then(serde_json::Value::as_str))
        .filter(|id| !id.is_empty())
        .collect();
    if ids.is_empty() {
        return;
    }
    let Some(session) = crate::sessions::find_session_top_level(session_id) else {
        return;
    };
    let Ok(file) = std::fs::File::open(&session.path) else {
        return;
    };
    let Some(hook_ids) = scan_hook_refusal_ids(std::io::BufReader::new(file), &ids) else {
        return;
    };
    if !hook_ids.is_empty() {
        envelope[render::HOOK_REFUSAL_IDS] = serde_json::json!(hook_ids);
    }
}

/// Scans a transcript line by line for the denial ids whose `tool_result` block
/// is an error carrying the hook's own `PreToolUse:<tool> hook error:` lead.
/// Memory is bounded per line, and only a line that could carry one of the
/// denied `tool_use_id`s is parsed into JSON.
///
/// `None` when a read fails: the scan stops on the first error, so a reader
/// that keeps failing costs one read attempt, never a spin.
fn scan_hook_refusal_ids(reader: impl std::io::BufRead, ids: &[&str]) -> Option<Vec<String>> {
    let mut hook_ids: Vec<String> = Vec::new();
    for line in reader.lines() {
        let Ok(line) = line else {
            return None;
        };
        if !line.contains("tool_result")
            || !line.contains("PreToolUse:")
            || !ids.iter().any(|id| line.contains(id))
        {
            continue;
        }
        let Ok(record) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(blocks) = record
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(serde_json::Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(id) = block.get("tool_use_id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if !ids.contains(&id) || hook_ids.iter().any(|seen| seen == id) {
                continue;
            }
            if block.get("is_error").and_then(serde_json::Value::as_bool) != Some(true) {
                continue;
            }
            if !tool_result_text(block).is_some_and(is_hook_refusal_text) {
                continue;
            }
            hook_ids.push(id.to_string());
        }
        if ids.iter().all(|id| hook_ids.iter().any(|seen| seen == id)) {
            break;
        }
    }
    Some(hook_ids)
}

/// A `tool_result` block's text: its own string, or the first text part of a
/// content-block array.
fn tool_result_text(block: &serde_json::Value) -> Option<&str> {
    match block.get("content")? {
        serde_json::Value::String(text) => Some(text.as_str()),
        other => other
            .as_array()?
            .iter()
            .find_map(|part| part.get("text").and_then(serde_json::Value::as_str)),
    }
}

/// Whether a `tool_result` text is the child's own wording for a user
/// `PreToolUse` hook refusal: `PreToolUse:<tool> hook error: <reason>`, where
/// the ` hook error:` wording follows the tool token directly and the tool is
/// one whitespace-free name. The tool's own error can quote that text anywhere;
/// only the exact lead is the refusal.
fn is_hook_refusal_text(text: &str) -> bool {
    text.strip_prefix("PreToolUse:")
        .and_then(|rest| rest.split_once(" hook error:"))
        .is_some_and(|(tool, _)| !tool.is_empty() && !tool.contains(char::is_whitespace))
}

/// The live-delegate guard a profile switch runs BEFORE any mutation: a switch
/// re-pins the session's account, and the running jobs this server holds die
/// with it if the session ends — the DS3→DS5 case, where a re-pin parked
/// delegates under the old server process, unknown to the next session's
/// `monitor` and unkillable while their children ran their loops to
/// completion. The refusal names the held ids and the fix, so the caller can
/// cancel or collect them first.
///
/// Scoped to THIS server's own live runs: a dead owner's parked job is already
/// beyond reach and the refusal would change nothing for it, and a foreign
/// live server's job stays reachable through that server's own monitor.
///
/// `None` when nothing held blocks the switch.
fn live_jobs_guard(now: u64) -> Option<String> {
    let held: Vec<String> = jobs::list(now)
        .into_iter()
        .filter(|job| job.phase().is_live())
        .filter(|job| {
            job.record.owner_pid == std::process::id() && !jobs::owner_is_gone(&job.record)
        })
        .map(|job| job.record.job_id)
        .collect();
    if held.is_empty() {
        return None;
    }
    let mut named: Vec<String> = held
        .iter()
        .take(LISTING_MAX)
        .map(|id| format!("`{id}`"))
        .collect();
    let rest = held.len().saturating_sub(named.len());
    if rest > 0 {
        named.push(format!("and {rest} more"));
    }
    Some(format!(
        "{} running delegate(s) are still held by this server: {}. cancel or collect them \
         first (`monitor` with `job_ids` and `cancel: true`) — a switch re-pins this \
         session's account and would park them beyond the next session's monitor",
        held.len(),
        named.join(", ")
    ))
}

/// The demand a delegate run on `profile` may bill, judged by the SAME resolver
/// [`crate::start::member_launch_demand`] uses for a start: the call's
/// `extra_args`, its caller `env` model keys, its `model` argument (which the
/// args outrank), its `subagent_type` (folded in as `--agent`), the resumed
/// session's own agent (`resume_agent`, folded as `--agent` when the call names
/// none), and the spawn `cwd`'s project settings. Returns the raw model strings
/// (for the unplaceable-model refusal), their resolved families, the agent
/// name the launch named with no model to decide its headline, and whether the
/// demand is unknown like a no-model-named launch.
#[allow(clippy::too_many_arguments)]
fn delegate_families(
    profile: &Profile,
    isolation: Isolation,
    model: Option<&str>,
    subagent_type: Option<&str>,
    extra_args: &[String],
    env: &HashMap<String, String>,
    stale_env_keys: &[String],
    cwd: Option<&std::path::Path>,
    resume_agent: Option<&str>,
) -> (Vec<String>, Vec<String>, Option<String>, bool) {
    // Fold `subagent_type` / a resumed session's agent into the args as
    // `--agent <name>`, the same flag the spawned command carries, so the
    // resolver's one agent chain sees it. An explicit `subagent_type` or a
    // non-blank args `--agent` outranks the resumed session's own agent, so the
    // transcript's record is only folded when neither names one. A blank
    // `subagent_type` (`""`, `"  "`) is absent, as Claude Code ignores it and
    // the transcript's agent still runs; the same rule `parsed_agent_arg`
    // applies to the args.
    let mut agent_args;
    let args = match subagent_type.filter(|s| !s.trim().is_empty()) {
        Some(agent) => {
            agent_args = Vec::with_capacity(extra_args.len() + 2);
            agent_args.extend_from_slice(extra_args);
            agent_args.push("--agent".to_owned());
            agent_args.push(agent.to_owned());
            agent_args.as_slice()
        }
        None => match resume_agent {
            Some(agent) if crate::start::parsed_agent_arg(extra_args).is_none() => {
                agent_args = Vec::with_capacity(extra_args.len() + 2);
                agent_args.extend_from_slice(extra_args);
                agent_args.push("--agent".to_owned());
                agent_args.push(agent.to_owned());
                agent_args.as_slice()
            }
            _ => extra_args,
        },
    };
    let demand = crate::start::member_launch_demand(
        profile,
        isolation,
        stale_env_keys,
        args,
        model,
        crate::start::EnvLeg::Caller,
        cwd,
        |key| env.get(key).cloned(),
    );
    let families = crate::fallback::demand_from(&demand.models);
    (
        demand.models,
        families,
        demand.agent_without_model,
        demand.unknown,
    )
}

/// Refuse a resolved target that `delegate` must not spend on: a profile the
/// operator disabled, a profile whose inference needs a key it does not
/// carry, which would spawn a `claude` that dies on an empty envelope
/// ([`Profile::is_keyless`]: a recognised provider, or a proxy account on its
/// bind), an api-key profile (recognised or generic) whose key the provider
/// already refused, an OAuth account whose setup token it refused that the
/// account's sessions run on, or a quarantined one with nothing but that dead
/// chain to authenticate with. The keyless test is
/// `has_inference_auth`, the predicate derived from
/// `build_claude_settings_json` (a validated api key, or a profile `env` entry
/// carrying `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY`) — NOT the usage
/// predicate `third_party_credentialed`, whose Alibaba exemption reads the
/// console session that authenticates the quota gateway only. `is_keyless`
/// scopes the check: an OAuth account needs no key.
///
/// A refusal a command can fix names that command, because the reader is a
/// model that can run it: an unnamed one costs a turn to look up.
///
/// The quarantine gate is `config.is_auth_broken`, a pure in-memory read of
/// `AppState::auth_broken`, and it is deliberately NOT a refresh attempt: the
/// MCP layer takes no rotation lock. It sits AFTER the disabled bail for the
/// reason `switch` orders them the same way — a disabled, clock-expired target
/// must be refused before anything can rotate its single-use refresh token.
/// It skips any target whose own endpoint and credential serve inference
/// (`claude::has_own_inference_endpoint`, owner ruling 2026-08-30): that
/// account's chain feeds usage polling alone, so a quarantine is no reason to
/// refuse its spawn. Everything else still takes the arm — an OAuth account,
/// an endpoint with no credential, and a credential with no endpoint alike:
/// the exemption is for an account that demonstrably routes and authenticates
/// on its own, never a judgement that the others have nothing. The keyless arm
/// sits ABOVE it and is load-bearing
/// there: a keyless target fails that predicate too, and must be
/// told about the key rather than sent to a browser login.
///
/// Called from every path that refuses before a spawn: the single-background
/// arm and `resolve_fanout` up front, and `run_delegate` as the blocking
/// path's own check plus the backstop for a target that changed after its
/// pre-flight (the config is re-loaded there). `models` is the demand's raw
/// model strings; `families` its resolved families (empty means none resolved —
/// the demand is unknown); `agent_without_model` the agent name the launch
/// named with no model to decide its headline; `credit_billed` the set Claude
/// Code bills against usage credits, read once by the caller.
#[allow(clippy::too_many_arguments)]
fn preflight_target(
    profile: &Profile,
    config: &AppConfig,
    name: &ProfileName,
    models: &[String],
    families: &[String],
    agent_without_model: Option<&str>,
    unknown: bool,
    credit_billed: &[String],
) -> std::result::Result<(), String> {
    if profile.is_disabled() {
        return Err(crate::disabled_account_refusal(name));
    }
    // BEFORE the quarantine arm, and that order is the whole of what the
    // deleted quarantined+keyless arm used to say: this target's spawn is
    // stopped by the missing key, and a key is what its fix has to name. The
    // quarantine sentence below would send it to a browser login that leaves
    // the key missing.
    let proxy = profile.proxy.as_ref().map(|record| &record.service);
    if profile.is_keyless() {
        return Err(crate::format::third_party_keyless(name, proxy));
    }
    // After the keyless arm (a profile with no credential has none to reject)
    // and before quarantine: its browser-login fix leaves the refused
    // credential in place, and the sentence names whichever one it is.
    if crate::fallback::third_party_key_rejected(profile, name) {
        return Err(if crate::usage::dead_login_is_setup_token(profile) {
            crate::format::setup_token_rejected(name)
        } else {
            crate::format::api_key_rejected(name, proxy)
        });
    }
    // A quarantined target whose own endpoint and credential serve inference
    // is ADMITTED (owner ruling 2026-08-30, "let the delegate run"): the dead
    // chain feeds usage polling, the spawned `claude` never reads it, so the
    // run would have succeeded. `has_own_inference_endpoint` is the shared
    // predicate — whether clauth RECOGNISES the host says nothing about
    // whether inference works against it. What is left is the account with
    // nothing but the dead chain, refused with `switch`'s own sentence
    // (`actions.rs`, its AUTH-1 arm) so the two surfaces cannot spell that
    // quarantine two ways. A proxy account takes no browser login, so it is
    // told the quarantine's own copy, which names the login through its proxy.
    if config.is_auth_broken(name) && !crate::claude::has_own_inference_endpoint(profile) {
        return Err(
            crate::oauth::third_party_dead_chain_copy(Some(profile), name)
                .unwrap_or_else(|| crate::format::login_expired(name).line()),
        );
    }
    // The provider's own verdict, not clauth's guess at a figure: the freshest
    // cached third-party stats say this account cannot fund a call, so the
    // spawn would die mid-run on the provider's refusal (a 402) after the
    // setup spend. A missing cache is no verdict — an OAuth member, or a
    // provider clauth has never fetched for — and passes. The age rides so a
    // reader can discount a verdict the provider's next fetch may replace.
    // Bounded to the accounts whose usage leg writes that verdict: a
    // recognised provider, and a proxy account (its `[proxy]` record) the leg
    // polls — the leg's own credential test, so a keyless one is out — whose
    // leg rewrites the cache on every read that lands: the proxy arm, or the
    // generic arm polling the same bind while the proxy has no registry row.
    // A hand-edited config can strand a stale verdict on a profile outside
    // both, where no fetch leg would ever refresh it away, and the guard keeps
    // that file inert there the way it was before this arm existed.
    if (profile.is_third_party()
        || (profile.proxy.is_some() && crate::usage::third_party_credentialed(profile)))
        && let Some(stats) = load_profile_cache::<ThirdPartyStats>(name, THIRD_PARTY_CACHE_FILE)
        && !stats.is_available
    {
        let age = crate::profile_json::cache_age_secs(name, THIRD_PARTY_CACHE_FILE)
            .map(|secs| format!(" (cached {})", render::cached_when(secs)))
            .unwrap_or_default();
        return Err(format!(
            "cannot fund a run: {name} — {}{age}; name another account",
            render::third_party_headline(&stats),
        ));
    }
    // LAST: a spent usage-credit cap refuses a delegate whose model Claude Code
    // bills against usage credits. A KNOWN demand (a family resolved) decides
    // by its own families whatever the gate says; an unknown demand (no model
    // resolved) is judged credit-billed whatever the gate says too — the gate
    // steers the chain walk only. Keyed on `credit_capped()`, never a stale
    // percent or a billing-off limit. An account serving inference from its own
    // endpoint + token never spends its OAuth usage credits, so its spent cap
    // refuses nothing.
    if !crate::claude::has_own_inference_endpoint(profile)
        && load_usage(name).is_some_and(|u| u.credit_capped())
    {
        if let Some(family) = families.iter().find(|f| credit_billed.contains(f)) {
            return Err(format!(
                "credit cap spent: {name} cannot run {family}, which Claude Code bills \
                 against usage credits; name another account or another model"
            ));
        }
        // Any model clauth cannot place refuses a capped account, even beside
        // one it can place: the family set may still be non-empty, so this arm
        // sits outside the unknown-demand block. The caller's own spelling is
        // echoed through the same flatten-and-cap as an agent name, since a
        // model string is caller input too.
        if let Some(model) = models
            .iter()
            .find(|m| crate::fallback::demand_from([m.as_str()]).is_empty())
        {
            return Err(format!(
                "credit cap spent: {name} runs {}, which clauth cannot tell is billed \
                 against usage credits; name another account or a known model",
                echo_name(model)
            ));
        }
        // A launch naming an agent and no model gets its own arm, after the
        // fallback side's known families: clauth reads no agent def, so the model
        // the agent runs is unknowable, never "no model named".
        if let Some(agent) = agent_without_model {
            return Err(format!(
                "credit cap spent: {name} runs agent {}, whose model clauth cannot \
                 tell; name another account or a model",
                echo_name(agent)
            ));
        }
        if families.is_empty() || unknown {
            return Err(format!(
                "credit cap spent: {name} names no model to run, and its default may \
                 bill usage credits; name another account or a model"
            ));
        }
    }
    Ok(())
}

/// Resolve a `profiles` fan-out list to canonical target names. Refuses by name:
/// a list over [`MAX_FANOUT`], a duplicate (case-insensitive, the same rule a
/// single `profile` resolves under), a name resolving to no account, or
/// anything [`preflight_target`] refuses — a disabled member, a recognised
/// third-party member with no inference auth source, an api-key profile
/// (recognised or generic) whose key the provider already refused, a
/// quarantined one that does not serve its own inference, an unfunded one
/// (the provider's own balance verdict).
/// Runs before any spawn: N delegates is N real usage windows with no undo.
/// `model`, `subagent_type`, `isolation`, `stale_env_keys`, `extra_args`,
/// `env`, `cwd` and `credit_billed` are the demand inputs every member's
/// credit gate is judged under, read once by the caller. A fan-out carrying a
/// resume folds that session's agent into `extra_args` as `--agent` (the same
/// fold [`delegate_families`] makes for the single-background arm), so no
/// second resume parameter is needed here.
#[allow(clippy::too_many_arguments)]
fn resolve_fanout(
    config: &AppConfig,
    raw: &[String],
    model: Option<&str>,
    subagent_type: Option<&str>,
    isolation: Isolation,
    stale_env_keys: &[String],
    credit_billed: &[String],
    extra_args: &[String],
    env: &HashMap<String, String>,
    cwd: Option<&std::path::Path>,
) -> std::result::Result<Vec<String>, String> {
    // An empty list passes every check below vacuously and would return a
    // success-shaped `{"jobs": []}` that spent nothing and spawned nothing.
    if raw.is_empty() {
        return Err("`profiles` is empty: name at least one profile".to_string());
    }
    if raw.len() > MAX_FANOUT {
        // The fix clause names the split the caller can make, and formats the
        // SAME `MAX_FANOUT` the ceiling does, never a hardcoded literal: the
        // two halves of the sentence cannot drift when the constant moves.
        return Err(format!(
            "`profiles` fan-out capped at {MAX_FANOUT} names; got {} — split the names across calls of {MAX_FANOUT} or fewer",
            raw.len()
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(raw.len());
    for name in raw {
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!(
                "duplicate profile in `profiles`: `{}` (case-insensitive)",
                echo_name(name)
            ));
        }
    }
    let mut resolved = Vec::with_capacity(raw.len());
    let mut missing = Vec::new();
    for name in raw {
        match config.canonical_name(name) {
            Some(canonical) => resolved.push(canonical),
            None => missing.push(name.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(profile_not_found_cross_harness(
            &missing.join(", "),
            ProfileNotFoundFix::CallProfiles,
        ));
    }
    // A member that cannot be spent on refuses the whole fan-out before the
    // first spawn, like an unknown name does: the spend has no undo. Same
    // pre-flight as the single-background arm (`preflight_target`, rationale
    // there): disabled by the operator, or a recognised third-party profile
    // with nothing to authenticate inference.
    for name in &resolved {
        let profile = config
            .find(&ProfileName::from(name.clone()))
            .ok_or_else(|| profile_not_found(name, ProfileNotFoundFix::CallProfiles))?;
        let (models, families, agent_without_model, unknown) = delegate_families(
            profile,
            isolation,
            model,
            subagent_type,
            extra_args,
            env,
            stale_env_keys,
            cwd,
            None,
        );
        preflight_target(
            profile,
            config,
            &ProfileName::from(name.clone()),
            &models,
            &families,
            agent_without_model.as_deref(),
            unknown,
            credit_billed,
        )?;
    }
    Ok(resolved)
}

/// True when a `prompt` value is a file path rather than prompt text: its first
/// non-whitespace characters are `./` or `/`, or a file resolves at that value.
/// The relative spelling is resolved against the delegate's `cwd`, so a bare
/// relative file name is only a path when it exists.
fn prompt_is_path(prompt: &str, cwd: Option<&str>) -> bool {
    let trimmed = prompt.trim_start();
    if trimmed.starts_with("./") || trimmed.starts_with('/') {
        return true;
    }
    let path = std::path::Path::new(trimmed);
    if path.is_absolute() {
        return path.is_file();
    }
    let base = cwd
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    base.join(trimmed).is_file()
}

/// Read a path-shaped `prompt`. An absolute path is read where it points, with
/// no cwd containment (the caller named it absolutely); a relative one resolves
/// under the delegate's `cwd` with the containment checks a caller-supplied
/// path needs. A text starting with `-` is refused.
fn read_prompt_path(cwd: Option<&str>, raw: &str) -> std::result::Result<String, String> {
    let path = std::path::Path::new(raw);
    let text = if path.is_absolute() {
        let real = crate::canonical::identity(path).map_err(|e| {
            format!(
                "prompt `{}` does not resolve: {e}; check the path or pass text",
                echo_path(raw)
            )
        })?;
        read_resolved_prompt(&real, raw)?
    } else {
        read_prompt_file(cwd, raw)?
    };
    if text.starts_with('-') {
        return Err(PROMPT_LEADING_DASH_REFUSAL.to_string());
    }
    Ok(text)
}

/// Join a relative path onto `base` lexically, resolving `.` and `..` without
/// touching the filesystem. Refuses a `..` that escapes `base`. `base` is
/// already canonical, so the result is lexically under it; the caller re-checks
/// symlinks right before the read.
fn normalize_join(
    base: &std::path::Path,
    rel: &str,
) -> std::result::Result<std::path::PathBuf, String> {
    if std::path::Path::new(rel).is_absolute() {
        return Err(format!(
            "prompt `{}` refused: absolute path (must be relative to `cwd`)",
            echo_path(rel)
        ));
    }
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in std::path::Path::new(rel).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "prompt `{}` refused: path escapes `cwd`",
                        echo_path(rel)
                    ));
                }
            }
            std::path::Component::Normal(part) => parts.push(part.to_os_string()),
            // On Windows `is_absolute()` needs BOTH a prefix and a root, so a
            // drive-relative `C:foo` and a root-relative `\foo` both pass the
            // check above and arrive here. Dropping either component silently
            // re-roots the path under `base` and reads a different file than
            // the caller named, so refuse by name.
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(format!(
                    "prompt `{}` refused: absolute path (must be relative to `cwd`)",
                    echo_path(rel)
                ));
            }
        }
    }
    let mut out = base.to_path_buf();
    for part in parts {
        out.push(part);
    }
    Ok(out)
}

/// Resolve and read a relative prompt path under the delegate's `cwd`,
/// validating at the boundary and re-checking immediately before the read. The
/// path is canonicalized and checked against `cwd` in one place, then opened and
/// read with no work in between, so the thing checked is the thing read. Only a
/// regular file is accepted. Returns the prompt text.
fn read_prompt_file(cwd: Option<&str>, rel: &str) -> std::result::Result<String, String> {
    let base = match cwd {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::env::current_dir().map_err(|e| format!("cwd cannot be resolved: {e}"))?,
    };
    let base_real = crate::canonical::identity(&base).map_err(|e| {
        format!(
            "cwd '{}' cannot be resolved: {e}",
            echo_path(&base.display().to_string())
        )
    })?;
    let candidate = normalize_join(&base_real, rel)?;
    // Re-check immediately before the read: canonicalize resolves any symlink, so
    // a link pointing outside `cwd` fails the starts_with check, and the resolved
    // path is the file opened below. A miss names the path, the cwd and the fix.
    let real = crate::canonical::identity(&candidate).map_err(|e| {
        format!(
            "prompt `{}` does not resolve under cwd '{}': {e}; check the path, or pass the prompt as text",
            echo_path(rel),
            echo_path(&crate::canonical::display(&base_real).display().to_string())
        )
    })?;
    if !real.starts_with(&base_real) {
        return Err(format!(
            "prompt `{}` refused: symlink target resolves outside `cwd`",
            echo_path(rel)
        ));
    }
    read_resolved_prompt(&real, rel)
}

/// Open, type-check and read an already-canonicalized prompt file. The shared
/// reader ([`crate::profile::read_capped_file`]) stats before open — so a
/// FIFO is refused here instead of freezing the read-only open on the server's
/// only thread — re-checks the opened handle, and bounds the read with a hard
/// byte ceiling.
fn read_resolved_prompt(
    real: &std::path::Path,
    label: &str,
) -> std::result::Result<String, String> {
    crate::profile::read_capped_file(real, PROMPT_FILE_CAP)
        .map_err(|detail| format!("prompt `{}` refused: {detail}", echo_path(label)))
}

/// Read an already-opened, type-checked prompt handle — the seam the growth and
/// UTF-8 pins drive directly. The shared handle reader
/// ([`crate::profile::read_validated_handle`]) bounds the read with a hard
/// byte ceiling.
#[cfg(test)]
fn read_prompt_handle(file: std::fs::File, rel: &str) -> std::result::Result<String, String> {
    crate::profile::read_validated_handle(file, PROMPT_FILE_CAP)
        .map_err(|detail| format!("prompt `{}` refused: {detail}", echo_path(rel)))
}

/// A reserved background job: the spec every later write of it goes through,
/// and the registry entry a cancel reaches it through.
///
/// The two travel together because they are minted together: an id in the
/// caller's hands with no entry behind it is a cancel that silently does
/// nothing. Dropping this removes the registry entry and NOTHING else — the
/// `running` file it also minted outlives the drop, which is why giving a
/// reservation up is [`Self::abandon`] rather than a `drop`.
struct ReservedJob {
    spec: jobs::RunningSpec,
    cancel: CancelGuard,
}

impl ReservedJob {
    /// Give a reservation up: remove the `running` file it minted, then release
    /// the registry entry with the guard.
    ///
    /// A consuming method rather than a `Drop` impl because the success path
    /// destructures this struct and Rust refuses to destructure a `Drop` type
    /// (E0509). It exists so the undo lives ON the reservation instead of as a
    /// sweep some other function remembers to run over its ids.
    fn abandon(self) {
        jobs::remove(&self.spec.job_id);
    }
}

/// What one job record is minted FROM: the run's identity plus the resolved
/// call facts a hand-off mint must agree with the blocking reply on. Kept
/// together so a reservation can be minted somewhere other than where its run
/// started.
///
/// `started_at` is carried rather than re-read at the mint. A blocking run handed
/// off mid-flight has been going since long before its file existed, and a fresh
/// stamp would report it as brand new on every `monitor` check while resetting
/// the retention anchor with it.
#[derive(Clone)]
struct MintSpec {
    profile: String,
    started_at: u64,
    /// The call's resolved endpoint, so a record minted at the hand-off carries
    /// the same answer the blocking reply folded with.
    endpoint: Option<String>,
    /// The call's resolved serving provider, carried for the same reason: the
    /// hand-off mint and the blocking reply must name the same provider.
    provider: Option<String>,
    /// Whether the run launches isolated, so a record minted at the hand-off
    /// carries the same answer the run itself launched under.
    isolation: Isolation,
    /// The call's origin, resolved once by [`DelegateOrigin::resolve`].
    origin: DelegateOrigin,
}

/// Where a delegate runs and whose session asked for it: the facts a job
/// record carries so the Services tab can say where each delegate works and
/// who spawned it, and the context note can count its own conversation's.
#[derive(Debug, Clone, Default)]
struct DelegateOrigin {
    cwd: Option<String>,
    spawned_by: Option<String>,
    host_session: Option<String>,
    host_pid: u32,
}

impl DelegateOrigin {
    /// Resolved once per call, before any mint. The cwd takes the same
    /// precedence `run_delegate` spawns under ([`spawn_cwd`]), made absolute
    /// against the server's own cwd the way the spawn resolves a relative one;
    /// a resume's workspace comes from the transcript HEAD alone
    /// ([`resume_workspace_head`]), never the whole-file agent scan the
    /// pre-flight pays, and one that does not resolve falls through to the
    /// caller's `cwd`, since `run_delegate` refuses that run anyway. The account
    /// is whichever profile owns this server's session credentials
    /// (`which::resolve_active`, the `which` tool's own answer). The host is the
    /// process that spawned this server and the conversation it is in at this
    /// call ([`host_session`]).
    fn resolve(config: &AppConfig, resume: Option<&str>, cwd: Option<&str>) -> Self {
        let workspace = resume.and_then(resume_workspace_head);
        Self {
            cwd: spawn_cwd(workspace, cwd)
                .and_then(|dir| std::path::absolute(dir).ok())
                .map(|dir| dir.to_string_lossy().into_owned()),
            spawned_by: crate::which::resolve_active(config).map(|(name, _)| name),
            host_session: host_session(host_pid()),
            host_pid: host_pid(),
        }
    }
}

/// The workspace a resume id was recorded under: the origin cwd needs no
/// whole-transcript read, and the pre-flight it runs beside already pays the
/// one agent scan this call would repeat. The dead ends are
/// [`pinned_resume`]'s, so the origin falls back exactly where the resume
/// refuses.
fn resume_workspace_head(session_id: &str) -> Option<std::path::PathBuf> {
    pinned_resume(session_id)
        .ok()
        .map(|(_session, workspace)| workspace)
}

/// The conversation the host process `pid` is in now: its Claude Code session
/// record's `sessionId`, which a `/clear` moves while this server's
/// `CLAUDE_CODE_SESSION_ID` keeps the startup id. The env id is the fallback
/// where no record answers for `pid`, and its absence (a server launched
/// outside Claude Code) stamps nothing, so a stale record a reused pid left
/// behind is never read for a server Claude Code did not start.
fn host_session(pid: u32) -> Option<String> {
    let started_under = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty())?;
    let sessions = crate::which::session_config_dir_or_global().map(|dir| dir.join("sessions"));
    Some(
        sessions
            .and_then(|dir| crate::session_record::session_record(&dir, pid))
            .map(|record| record.session_id)
            .unwrap_or(started_under),
    )
}

/// The `claude` process hosting this server, resolved once ([`serve`] primes
/// it at startup). On unix it is the server's parent: Claude Code spawns
/// `clauth mcp` as its own direct child. Elsewhere it is [`session_host_pid`],
/// which matches only until a `/clear` moves the record's id, hence the
/// startup resolve.
static HOST_PID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn host_pid() -> u32 {
    *HOST_PID.get_or_init(resolve_host_pid)
}

#[cfg(unix)]
fn resolve_host_pid() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
fn resolve_host_pid() -> u32 {
    session_host_pid().unwrap_or(0)
}

/// The pid of the session record naming this server's
/// `CLAUDE_CODE_SESSION_ID` in the session's config dir.
#[cfg(any(not(unix), test))]
fn session_host_pid() -> Option<u32> {
    let session_id = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty())?;
    let sessions = crate::which::session_config_dir_or_global()?.join("sessions");
    session_record_pid(&sessions, &session_id)
}

/// The pid of the Claude Code session record in `dir` (`<pid>.json`, one per
/// process) whose `sessionId` is `session_id`, when exactly one names it: a
/// dead record left behind, or two processes resumed on one id, makes the
/// answer ambiguous, and a wrong pid would hide this process's delegates.
#[cfg(any(not(unix), test))]
fn session_record_pid(dir: &std::path::Path, session_id: &str) -> Option<u32> {
    let mut matching = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|bytes| {
            serde_json::from_slice::<crate::session_record::SessionRecord>(&bytes).ok()
        })
        .filter(|r| r.session_id == session_id);
    let pid = matching.next()?.pid;
    matching.next().is_none().then_some(pid)
}

/// The directory a delegate's `claude` runs in: a resume's recorded workspace,
/// else the caller's `cwd`, else this server's own (inherited like `start.rs`).
fn spawn_cwd(
    workspace: Option<std::path::PathBuf>,
    cwd: Option<&str>,
) -> Option<std::path::PathBuf> {
    workspace
        .or_else(|| cwd.map(std::path::PathBuf::from))
        .or_else(|| std::env::current_dir().ok())
}

/// Record ONE background job's `running` file and return the reservation. This
/// is the only fallible step left after the pre-flight refusal; the spawn that
/// follows cannot fail, so a fan-out reserves every job before launching any.
///
/// The cancel entry is minted HERE, with the id, rather than when the blocking
/// pool picks the task up: the caller holds the id the moment this returns, and
/// a cancel naming it in between would otherwise be a silent no-op. A
/// `write_running` failure drops the reservation with the entry, so an id that
/// never reached the caller leaves nothing behind.
fn reserve_background_job(
    profile: &str,
    endpoint: Option<String>,
    provider: Option<String>,
    isolation: Isolation,
    origin: DelegateOrigin,
) -> std::result::Result<ReservedJob, String> {
    reserve_job(
        &MintSpec {
            profile: profile.to_string(),
            started_at: now_ms(),
            endpoint,
            provider,
            isolation,
            origin,
        },
        std::sync::Arc::new(StopFlag::default()),
    )
}

/// The minting itself, shared by the reserve above and by a blocking run's spawn
/// — which reaches it with a `started_at` from before the mint, and which must
/// NOT re-run the pre-flight or the runtime acquire that run is already past.
///
/// New records carry no deadline pair: a delegate has no wall clock or idle
/// ceiling anymore, and `0`/`None` is also the shape a record an older server
/// wrote parses into, so the serde fields stay load-bearing for those.
fn mint_spec(mint: &MintSpec, kind: jobs::RecordKind) -> jobs::RunningSpec {
    mint_spec_with_id(mint, kind, jobs::new_job_id(mint.started_at))
}

/// [`mint_spec`] with the job id decided by the caller: a blocking run mints
/// its id at construction, before its spawn, so the spawn's environment can
/// carry the tag a later stop sweeps by.
fn mint_spec_with_id(mint: &MintSpec, kind: jobs::RecordKind, job_id: String) -> jobs::RunningSpec {
    // No marker wait here: a mint must not stamp an owner while the startup
    // registration is still deciding. The ONE wait lives at the single entry
    // point every mint is reached from — `delegate_with`, async, before any
    // reserve or spawn — so a mint is always reached after it.
    jobs::RunningSpec {
        job_id,
        profile: mint.profile.clone(),
        started_at: mint.started_at,
        // The record's own age, which is the run's only for a job that started
        // out background. A blocking run mints at its SPAWN, which is after the
        // pre-flight and the runtime acquire, and anchoring its retention on
        // `started_at` would spend that whole delay out of its silence budget.
        recorded_at: now_ms(),
        timeout_secs: 0,
        idle_secs: None,
        endpoint: mint.endpoint.clone(),
        provider: mint.provider.clone(),
        isolated: mint.isolation == Isolation::Isolated,
        cwd: mint.origin.cwd.clone(),
        spawned_by: mint.origin.spawned_by.clone(),
        host_session: mint.origin.host_session.clone(),
        host_pid: mint.origin.host_pid,
        kind,
        // The owning server's liveness marker, so a later server reads the
        // record dead the moment this one dies — see `jobs::hold_server_marker`.
        owner_pid: jobs::server_owner_pid(),
        owner_started_at: jobs::server_started_at(),
    }
}

/// Mint a COLLECTABLE record plus its cancel entry: the background shape.
fn reserve_job(
    mint: &MintSpec,
    cancel: std::sync::Arc<StopFlag>,
) -> std::result::Result<ReservedJob, String> {
    let spec = mint_spec(mint, jobs::RecordKind::Collectable);
    let cancel = CancelGuard::register(&spec.job_id, cancel);
    jobs::write_running(&spec).map_err(|e| format!("failed to record job: {e}"))?;
    Ok(ReservedJob { spec, cancel })
}

/// Where one delegate's result goes, and who may still change that answer.
///
/// A BACKGROUND run starts on the far side of it: `reserve_background_job` minted
/// its file before the task existed, so it heartbeats and finalizes into that
/// file from its first line and nothing here ever moves. A BLOCKING run starts on
/// the near side, its handler holding the join, and CROSSES when that caller goes
/// away: the handler mints a reservation for the run already in flight, hands
/// back the id, and the run carries on as an ordinary background job — same
/// heartbeats, same cancel registry, and resolvable through `monitor` BY ANYONE
/// WHO KNOWS THE ID. Nothing currently tells the model that id: the reply
/// carrying it is dropped as a cancelled request's, and the bundled
/// `PostToolUse` hook does not fire for a cancelled call (see [`jobs`]). What
/// this buys today is that the spent window's result exists at all — before it,
/// abandoning a blocking call left a child spending a window whose result was
/// dropped with the handler's future, bounded only by the idle guard.
struct Handoff {
    /// The flag `run_delegate` reads each tick — held here from the start. A
    /// background run's registry entry is minted at the reserve, under the
    /// collectable id created there; a blocking run's is minted by
    /// [`Self::mark_spawned`] under its liveness id, and moves with the record
    /// at the crossing ([`Self::hand_off`] takes it). Exactly one entry lives
    /// from spawn to finalize either way, so `cancel_job` always reaches the
    /// flag this run reads.
    cancel: std::sync::Arc<StopFlag>,
    /// A LEAF, matching [`CANCEL_REGISTRY`]'s posture: never acquire another
    /// lock while holding it, which is why [`Handoff::hand_off`] mints outside
    /// it and why [`Handoff::finalize`] writes outside it. The one nest is
    /// [`Self::mark_spawned`], which registers under this lock — see
    /// [`CANCEL_REGISTRY`]'s doc for why that keeps the leaf contract.
    state: std::sync::Mutex<HandoffState>,
    /// Heartbeats that resolved a destination but have not finished writing
    /// it. Incremented under `state` in the same hold that resolves the
    /// destination, decremented after the write; [`Self::finalize`] waits for
    /// it to drain before any of its own file IO, so no beat write can land
    /// after the finalize's.
    in_flight: std::sync::atomic::AtomicUsize,
    /// The spawn facts only a spawned child has, set once at the spawn and
    /// carried by every later beat so the record keeps the pinned handle and
    /// the child's identity however it is rewritten. `OnceLock` because the
    /// set happens before the reader thread — the only beater — exists.
    spawn_facts: std::sync::OnceLock<SpawnFacts>,
    /// The stop's tag walk failed: [`Self::finalize_with`] parks the tag's
    /// name in the pending marker beside the finished record, so a later
    /// startup sweep retries the stop. Set by the supervision loop the moment
    /// the stop reports the failure; read once at the finalize. Unix-only:
    /// Windows has no tag sweep.
    #[cfg(unix)]
    tag_walk_failed: std::sync::atomic::AtomicBool,
    /// The [`EXIT_GENERATION`] value this run was born under: an exit that
    /// landed after the construction — its registry snapshot missed this run
    /// — still reads through [`Self::is_host_exit`], so a run spawned past
    /// the exit decision finalizes as stopped instead of running on
    /// unstopped. Unix-only; Windows keeps the flag alone.
    #[cfg(unix)]
    born_exit_gen: u64,
}

/// What the spawn stamps onto the run's record: the pinned session id (the
/// handle a beat falls back to before any streamed event names one) and the
/// child's identity the sweep's backstop needs.
struct SpawnFacts {
    session_id: String,
    child_pid: u32,
    child_start_token: Option<String>,
}

/// Which side of a [`Handoff`] a run is on.
enum HandoffState {
    /// A caller still holds the join and takes the envelope from there.
    Attached(AttachedRun),
    /// The run owns this reservation and finalizes into it.
    Converted(ReservedJob),
    /// The run is over; there is nothing left to hand off.
    Finished,
}

/// A run whose caller is still waiting.
struct AttachedRun {
    /// What a mint needs, carried because the run is long past the code that
    /// resolved it.
    mint: MintSpec,
    /// The run's job id, minted at construction so the spawn's environment
    /// already carries the per-run tag a stop sweeps by; the record itself is
    /// still minted at the spawn.
    job_id: String,
    /// The liveness record, `None` until a child exists.
    ///
    /// It doubles as the "has this run spawned" fact, which is what makes the
    /// two impossible to disagree: before the spawn nothing has been spent, so
    /// an abandoned call STOPS the run instead of minting a job to collect a
    /// window nobody paid for, and that decision reads the same field the record
    /// lives in. Installed under the state lock, so a `hand_off` racing the
    /// spawn either sees no record and cancels — killing a child ~50 ms in, the
    /// same loss the pre-spawn arm already reports — or sees one and crosses.
    live: Option<jobs::RunningSpec>,
    /// The registry entry for `live`'s id, installed under the SAME lock hold
    /// that installs the record, so the two facts cannot disagree: a record a
    /// `monitor` call can see is a record whose id `cancel_job` holds. `None`
    /// until the spawn; taken by [`Handoff::hand_off`] at the crossing (the
    /// reservation then owns it); dropped by [`Handoff::finalize`] after the
    /// liveness record is gone.
    cancel_guard: Option<CancelGuard>,
}

/// What became of a run whose caller went away.
enum Abandoned {
    /// It owns a job file under this id now: the wait ends and the task finishes
    /// detached.
    HandedOff(String),
    /// Nothing was handed off — no child exists yet (so nothing was spent, and
    /// the run is being stopped instead), the run finished first, or the mint
    /// failed. Whatever comes back through the join is still the waiter's.
    Kept,
}

impl Handoff {
    /// A blocking run's seam: no record, nothing registered, a caller holding
    /// the join. The record and the registry entry are installed at the
    /// spawn, under one lock hold, by [`Self::mark_spawned`] — before a child
    /// exists there is nothing observable to stop yet, so a pre-spawn id
    /// stays unheld. The job ID is minted here, though: the spawn's
    /// environment carries it, so a stop that reaches the run later can sweep
    /// its escaped processes by tag.
    fn blocking(mint: MintSpec) -> std::sync::Arc<Self> {
        let job_id = jobs::new_job_id(mint.started_at);
        std::sync::Arc::new(Self {
            cancel: std::sync::Arc::new(StopFlag::default()),
            state: std::sync::Mutex::new(HandoffState::Attached(AttachedRun {
                mint,
                job_id,
                live: None,
                cancel_guard: None,
            })),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            spawn_facts: std::sync::OnceLock::new(),
            #[cfg(unix)]
            tag_walk_failed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(unix)]
            born_exit_gen: EXIT_GENERATION.load(Ordering::SeqCst),
        })
    }

    /// A background run's seam: already across it, reading the reservation's own
    /// flag so the entry minted with the id is the one this run consults.
    fn reserved(job: ReservedJob) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            cancel: std::sync::Arc::clone(&job.cancel.flag),
            state: std::sync::Mutex::new(HandoffState::Converted(job)),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            spawn_facts: std::sync::OnceLock::new(),
            #[cfg(unix)]
            tag_walk_failed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(unix)]
            born_exit_gen: EXIT_GENERATION.load(Ordering::SeqCst),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HandoffState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The run's job id: what [`DELEGATE_JOB_ENV`] pins onto the spawn and
    /// what a stop sweeps by. `None` once the run is over.
    fn job_id(&self) -> Option<String> {
        match &*self.lock() {
            HandoffState::Converted(job) => Some(job.spec.job_id.clone()),
            HandoffState::Attached(run) => Some(run.job_id.clone()),
            HandoffState::Finished => None,
        }
    }

    /// The run's own start stamp: the anchor its record carries from the
    /// reserve or the spawn's mint, whichever side of the crossing it is on.
    /// `None` once the run is over.
    fn started_at(&self) -> Option<u64> {
        match &*self.lock() {
            HandoffState::Converted(job) => Some(job.spec.started_at),
            HandoffState::Attached(run) => Some(run.mint.started_at),
            HandoffState::Finished => None,
        }
    }

    /// A child exists: from here an abandoned caller hands this run off rather
    /// than stopping it, and the operator can see the run.
    ///
    /// The liveness record is minted HERE rather than at construction because
    /// this is the boundary a child exists at — the same one [`Self::hand_off`]
    /// already reads. A run refused by the pre-flight, or still blocked inside
    /// `ProfileRuntime::acquire`, has spent nothing and must leave no file
    /// behind to say otherwise.
    ///
    /// The cancel entry is installed under the SAME lock hold as the record,
    /// so the id becomes stoppable in the same instant the record makes it
    /// observable: a `monitor({cancel: true})` naming the id that record shows
    /// can never find it unheld. That hold is the one place `CANCEL_REGISTRY`
    /// nests inside `state` — the registry is acquired last and holds nothing —
    /// and it must stay the only one.
    ///
    /// A background run reaches here already `Converted`, its record minted at
    /// the reserve, and mints nothing.
    fn mark_spawned(&self) {
        let spec = {
            let mut state = self.lock();
            match &mut *state {
                HandoffState::Attached(run) if run.live.is_none() => {
                    let spec = mint_spec_with_id(
                        &run.mint,
                        jobs::RecordKind::Liveness,
                        run.job_id.clone(),
                    );
                    run.cancel_guard = Some(CancelGuard::register(
                        &spec.job_id,
                        std::sync::Arc::clone(&self.cancel),
                    ));
                    run.live = Some(spec.clone());
                    Some(spec)
                }
                HandoffState::Attached(_) | HandoffState::Converted(_) | HandoffState::Finished => {
                    None
                }
            }
        };
        // Outside the lock: this leaf is never held across IO. Best-effort — a
        // failed write costs the operator sight of this run, and `hand_off`'s
        // own write fallback still preserves its result.
        if let Some(spec) = spec {
            let _ = jobs::write_running(&spec);
        }
    }

    /// Record the stop's tag walk failure: [`Self::finalize_with`] then parks
    /// the tag's name in the pending marker. Unix-only like the walk itself.
    #[cfg(unix)]
    fn stamp_tag_walk_failed(&self) {
        self.tag_walk_failed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Stamp the spawn facts only a spawned child has — the pinned session id,
    /// the child's pid and its start token — into the record this run owns and
    /// onto the stop flag the exit stop reads. Its own call because the
    /// "a child exists" marker sits in the seam above, which a source scan
    /// pins by spelling; the facts ride this second write at the same site.
    fn stamp_spawn_facts(
        &self,
        session_id: &str,
        child_pid: u32,
        child_start_token: Option<String>,
    ) {
        // The flag and the spec are taken under the state lock; the stop facts
        // are written after it drops, so no flag is touched inside `state` —
        // the same leaf contract `mark_spawned` keeps with the registry.
        let (spec, flag) = {
            let state = self.lock();
            match &*state {
                HandoffState::Converted(job) => (
                    Some(job.spec.clone()),
                    Some(std::sync::Arc::clone(&job.cancel.flag)),
                ),
                HandoffState::Attached(run) => (
                    run.live.clone(),
                    run.cancel_guard
                        .as_ref()
                        .map(|guard| std::sync::Arc::clone(&guard.flag)),
                ),
                HandoffState::Finished => (None, None),
            }
        };
        // The token lands before the pid's release store, so a stop that loads
        // a pid with acquire already reads the token; where it still races the
        // spawn, the loop's stop covers the child.
        if let Some(flag) = flag {
            if let Some(token) = child_start_token.clone() {
                let _ = flag.child_start_token.set(token);
            }
            flag.child_pid.store(child_pid, Ordering::Release);
        }
        // Set before the record write so a beat can never resolve the facts
        // between the two. `set` fails only if the facts are already there,
        // which no path reaches.
        let _ = self.spawn_facts.set(SpawnFacts {
            session_id: session_id.to_string(),
            child_pid,
            child_start_token: child_start_token.clone(),
        });
        // Outside the lock: this leaf is never held across IO.
        if let Some(spec) = spec {
            let _ = jobs::write_heartbeat_with_spawn_facts(
                &spec,
                0,
                "",
                Some(session_id),
                child_pid,
                child_start_token.as_deref(),
            );
        }
    }

    /// Whether this run has been asked to stop, by either asker.
    fn is_cancelled(&self) -> bool {
        self.cancel.cancel.load(Ordering::Relaxed) || self.cancel.host_exit.load(Ordering::Relaxed)
    }

    /// Whether the HOST EXIT asked, the cause that picks the stopped arm and
    /// the `stopped` record over the cancel copy. The flag answers for the
    /// runs the exit stop's registry snapshot reached; the generation answers
    /// for the ones it missed — a run constructed before the exit reads it
    /// through the bump, however late it registered.
    fn is_host_exit(&self) -> bool {
        #[cfg(unix)]
        {
            if EXIT_GENERATION.load(Ordering::SeqCst) > self.born_exit_gen {
                return true;
            }
        }
        self.cancel.host_exit.load(Ordering::Relaxed)
    }

    /// The record this run heartbeats into, `None` while it has none — the
    /// same resolution [`Self::heartbeat`] runs per beat, kept as the
    /// test-visible accessor (the tests are its only callers, so it never
    /// compiles into the binary). An attached run answers with its liveness
    /// record from the spawn on, which is what puts a blocking delegate's
    /// heartbeat on disk at all.
    #[cfg(test)]
    fn spec(&self) -> Option<jobs::RunningSpec> {
        match &*self.lock() {
            HandoffState::Converted(job) => Some(job.spec.clone()),
            HandoffState::Attached(run) => run.live.clone(),
            HandoffState::Finished => None,
        }
    }

    /// The caller went away. Hand the run off to a job file if it has already
    /// started spending, and stop it if it has not.
    ///
    /// The registry entry is TAKEN out of the attached state here, never
    /// re-registered: a second register for the id would mint two guards
    /// sharing one flag `Arc`, and each guard's drop removes the other's
    /// entry — the handed-off run would silently become uncancellable.
    fn hand_off(&self) -> Abandoned {
        let (live, guard) = {
            let mut state = self.lock();
            match &mut *state {
                HandoffState::Attached(run) => (run.live.clone(), run.cancel_guard.take()),
                // Already across (a background run), or over.
                HandoffState::Converted(_) | HandoffState::Finished => return Abandoned::Kept,
            }
        };
        // The same boundary `run_delegate` reads right after
        // `ProfileRuntime::acquire` returns, from the other side: with no child
        // there is nothing to collect and nothing was billed, so a job file
        // would only promise a result that is never coming.
        let Some(live) = live else {
            self.cancel.cancel.store(true, Ordering::Relaxed);
            return Abandoned::Kept;
        };
        // The run keeps its own id across the crossing; only the spelling moves.
        let spec = jobs::RunningSpec {
            kind: jobs::RecordKind::Collectable,
            ..live
        };
        // `mark_spawned` installs the guard under the same lock hold that
        // installs the record, so a record that exists always carries its
        // guard and the fallback is unreachable. It registers rather than
        // panicking because the run must not cross uncancellable; it is safe
        // to build here because the unreachable case has no other guard — the
        // hazard a register opens is exactly two guards for one id, which this
        // branch by construction does not create.
        let cancel = guard.unwrap_or_else(|| {
            debug_assert!(
                false,
                "mark_spawned installs the guard with the live record"
            );
            CancelGuard::register(&spec.job_id, std::sync::Arc::clone(&self.cancel))
        });
        match jobs::promote(&spec) {
            Ok(()) => self.install(ReservedJob { spec, cancel }),
            Err(reason) => {
                logline!("clauth: delegate hand-off failed, its result is lost: {reason}");
                // The run stays attached and its liveness record stands, so it
                // gets its entry back: without it a cancel-mode `monitor` would
                // hold the grace on a record whose id nothing holds, answering
                // "still stopping" beside the unheld hedge — two clauses that
                // contradict each other about a run the cancel never reached.
                // A finalize racing this finds no `Attached` state left, and
                // the guard drops with the arm, outside the state lock.
                let mut state = self.lock();
                if let HandoffState::Attached(run) = &mut *state {
                    run.cancel_guard = Some(cancel);
                }
                Abandoned::Kept
            }
        }
    }

    /// Give a freshly minted reservation to the run, or give the reservation up
    /// because the run landed while it was being minted.
    ///
    /// Its own function because that second arm is a pure race — [`Self::hand_off`]
    /// re-reads the state first, so nothing single-threaded reaches it through
    /// there — and a branch no test can enter is a branch that rots. What it
    /// decides is the whole of what the race costs: a `running` record for a run
    /// that will never finalize, versus none.
    fn install(&self, reserved: ReservedJob) -> Abandoned {
        let mut state = self.lock();
        match &*state {
            HandoffState::Attached(_) => {
                let job_id = reserved.spec.job_id.clone();
                *state = HandoffState::Converted(reserved);
                Abandoned::HandedOff(job_id)
            }
            // The run's envelope is already on its way back through the join,
            // to a caller who has gone — so it is lost either way, and the
            // record just minted for it would only sit `running` until GC. Give
            // the reservation up, and say so for the same reason the failed-mint
            // arm does: a spent window's result went nowhere.
            HandoffState::Converted(_) | HandoffState::Finished => {
                let job_id = reserved.spec.job_id.clone();
                drop(state);
                reserved.abandon();
                logline!(
                    "clauth: delegate landed while `{job_id}` was being minted; its result is lost"
                );
                Abandoned::Kept
            }
        }
    }

    /// Write one heartbeat for the record this run owns, or nothing when it has
    /// none (before the spawn, or the run is over).
    ///
    /// The destination is resolved under the state lock and the beat is counted
    /// in-flight under the SAME hold; the write itself runs with no lock held
    /// (the store resolves `$HOME`, which in test builds takes `HOME_OVERRIDE` —
    /// a write under a held state lock would deadlock against a sandbox-holding
    /// test thread; this is why the counter design, not lock-across-write).
    /// [`Self::finalize`] sets `Finished` under that lock and then waits for the
    /// count to drain before any of its own IO, so a beat that resolved its
    /// destination after `Finished` writes nothing, and one that resolved
    /// before it lands before the finalize's first file write. The one reader
    /// thread beats synchronously, so at most one beat is ever in flight —
    /// which is what bounds the finalize's wait.
    fn heartbeat(&self, last_output_at: u64, tail: &str, session_id: Option<&str>) {
        let (spec, spawn_facts) = {
            let state = self.lock();
            let spec = match &*state {
                HandoffState::Converted(job) => Some(job.spec.clone()),
                HandoffState::Attached(run) => run.live.clone(),
                HandoffState::Finished => None,
            };
            if spec.is_some() {
                // Counted under the same hold that resolved it, so `finalize`'s
                // `Finished` write and this count cannot pass each other: either
                // the beat counted first and `finalize` waits for its write, or
                // `finalize` won and this beat writes nothing.
                self.in_flight.fetch_add(1, Ordering::Relaxed);
            }
            (spec, self.spawn_facts.get())
        };
        let Some(spec) = spec else {
            return;
        };
        match spawn_facts {
            // A beat before any streamed event still writes the pinned handle,
            // and every beat carries the child's identity forward.
            Some(facts) => {
                let _ = jobs::write_heartbeat_with_spawn_facts(
                    &spec,
                    last_output_at,
                    tail,
                    session_id.or(Some(facts.session_id.as_str())),
                    facts.child_pid,
                    facts.child_start_token.as_deref(),
                );
            }
            None => {
                let _ = jobs::write_heartbeat_with_session(&spec, last_output_at, tail, session_id);
            }
        }
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
    }

    /// The run is over: write its envelope into the job file when it owns one,
    /// or settle the blocking run's liveness record with its outcome.
    ///
    /// `Finished` is set under the state lock before anything else, so every
    /// beat resolving its destination from here writes nothing; the in-flight
    /// count is then drained before any of the IO below, so no beat write can
    /// land after it — recreating the liveness file or overwriting the
    /// settle/`write_done` a beat would otherwise race.
    ///
    /// Inline result mode, test-only: the production spawn passes its own
    /// `result_file` through [`Self::finalize_with`].
    #[cfg(test)]
    fn finalize(&self, envelope: &serde_json::Value) {
        self.finalize_with(envelope, false);
    }

    /// [`Self::finalize`], plus the `result: "file"` envelope write for a run
    /// that owns a job file.
    fn finalize_with(&self, envelope: &serde_json::Value, result_file: bool) {
        // The stop's failed tag walk parks the tag's name in the pending
        // marker beside the finished record: the marker is what a later
        // startup sweep retries, and it lands before the record writes below,
        // whose collect or Done TTL is the tag's other last name. The record
        // itself keeps its normal shape and lifecycle either way; only the
        // retry is owed, and a failed write here leaves the finished record as
        // the tag's name until its collect or Done TTL.
        #[cfg(unix)]
        if self
            .tag_walk_failed
            .load(std::sync::atomic::Ordering::Relaxed)
            && let Some(job_id) = self.job_id()
        {
            let _ = jobs::write_pending_marker(&job_id);
        }
        // The old state is bound OUT of the guard's scope before anything drops
        // it, rather than being dropped as a `mem::replace` temporary while the
        // guard is still alive: the `Attached` arm owns a `CancelGuard` now,
        // and dropping it under this lock would nest `CANCEL_REGISTRY` inside
        // `state` with no rank to catch it, which is precisely the two-lock
        // order both leaves exist to avoid.
        let previous = {
            let mut state = self.lock();
            std::mem::replace(&mut *state, HandoffState::Finished)
        };
        // Wait out the beats that resolved a destination before `Finished`
        // landed. Bounded by one small local-file write — the one reader
        // thread means at most one beat is in flight — and a beat resolving
        // after `Finished` never counted.
        while self.in_flight.load(Ordering::Relaxed) != 0 {
            std::thread::yield_now();
        }
        let owned = match previous {
            HandoffState::Converted(job) => Some(job),
            // A caller is still holding the join and takes the envelope from
            // there, so the liveness record settles with the run's outcome and
            // nothing else: writing the envelope into it would deliver one
            // result twice. The record settles first — it is what makes the id
            // visible as a blocking run at all — then the registry entry
            // retires, both outside the lock like every other write here.
            //
            // The one exception is a stop at the host's exit: the caller dies
            // with the process, so the stopped envelope lands on disk under
            // the same conversion [`Self::hand_off`] uses, and the resumed
            // session's note names it.
            HandoffState::Attached(mut run) => {
                if let Some(spec) = run.live {
                    if envelope.get("stopped").and_then(serde_json::Value::as_str)
                        == Some("host_exit")
                    {
                        let spec = jobs::RunningSpec {
                            kind: jobs::RecordKind::Collectable,
                            ..spec
                        };
                        // Promote, never remove: the rename is atomic, so a
                        // process death anywhere in this window leaves either
                        // the liveness spelling or the promoted collectable
                        // one — both sweep-convertible — where a removal would
                        // leave an id with no record at all.
                        let _ = jobs::promote(&spec);
                        #[cfg(test)]
                        if DIE_AFTER_PROMOTE.swap(false, Ordering::SeqCst) {
                            // A test's posed kill: this return is exactly what
                            // a death between the two writes leaves on disk.
                            return;
                        }
                        let _ = jobs::write_done(&spec, envelope.clone());
                    } else {
                        let _ = jobs::write_done_liveness(&spec, envelope);
                    }
                }
                drop(run.cancel_guard.take());
                None
            }
            HandoffState::Finished => {
                debug_assert!(false, "one finalize per run");
                None
            }
        };
        // Outside the lock: this leaf is never held across IO.
        if let Some(ReservedJob { spec, cancel }) = owned {
            // Any liveness record still standing under this id is provably an
            // orphan, and clearing it here is what makes the crossing safe at
            // all. The rename in `promote` is atomic, but the WRITER racing it
            // is not bounded by it: the reader resolves its destination and
            // only then does its IO, so a beat that resolved the liveness
            // spelling lands after the rename and recreates the file.
            // `mark_spawned` has the same shape, installing the spec under the
            // lock and writing outside it. Neither window can be closed by
            // ordering the rename. What closes both is WHEN this runs:
            // `Finished` is already set, so no NEW beat can resolve the
            // liveness spelling, and the drain above has landed every beat
            // that resolved one before it — the remove below then finds and
            // deletes the file they wrote, and the `write_done` after it has
            // no writer left to race. A no-op for a run that started out
            // background and never had the spelling.
            jobs::remove_liveness(&spec.job_id);
            let _ = jobs::write_done(&spec, envelope.clone());
            // `result: "file"`: the collectable envelope also lands as a file,
            // folded the same way a collect would fold it, keyed by the job id.
            if result_file {
                let payload = fold_delegate_live_usage(
                    envelope.clone(),
                    &ProfileName::from(spec.profile.clone()),
                    spec.endpoint.clone(),
                    spec.provider.clone(),
                    now_epoch_secs(),
                    DigestMode::Skip,
                );
                let _ = write_result_file(&spec.job_id, &payload);
            }
            // Deregistered only now, AFTER the result is on disk: a cancel
            // landing in the finalize window is answered by the very envelope
            // the collect then returns, where dropping the entry first would
            // answer it with the unheld hedge instead.
            drop(cancel);
        }
    }
}

/// Launch ONE background delegate on the blocking pool for a reservation.
/// Infallible: `spawn_blocking` cannot fail, so every failure path lives in
/// [`reserve_background_job`].
///
/// The reservation's cancel entry moves into the detached task and is dropped
/// there, AFTER the job file is finalized.
fn launch_background_delegate(
    profile: String,
    opts: BackgroundOpts,
    reserved: ReservedJob,
    herdr_pane: Option<herdr_report::PaneReporter>,
) {
    // Dropping the handle DETACHES the task rather than stopping it, which is
    // what a background job wants: its result lands in its file, and nothing
    // here waits for it.
    drop(spawn_delegate(
        profile,
        opts,
        Handoff::reserved(reserved),
        herdr_pane,
    ));
}

/// Run ONE delegate on the blocking pool against a [`Handoff`], and route its
/// envelope both ways: into the job file when the run owns one, and back through
/// the returned handle for a caller still waiting on it. `opts.prompt` is an
/// `Arc<str>` so a fan-out reads the prompt once and reuses it across N accounts.
///
/// One spawn for both shapes, because a blocking run is only a background one
/// whose caller has not left yet: after the hand-off landed, keeping two spawns
/// meant two panic guards, two finalizes and two teardown orders to hold in step.
fn spawn_delegate(
    profile: String,
    opts: BackgroundOpts,
    handoff: std::sync::Arc<Handoff>,
    herdr_pane: Option<herdr_report::PaneReporter>,
) -> tokio::task::JoinHandle<serde_json::Value> {
    let profile_task = profile;
    // Registered so a test's `HomeSandbox::drop` can block on this task BEFORE
    // it clears the home override: a background task detaches with no handle
    // kept, and an abandoned blocking one outlives the handler that held its
    // handle, so neither is joinable by a sandbox teardown. A task still running
    // when the override clears resolves the operator's REAL `$HOME` (filed
    // 2026-08-14, F1).
    #[cfg(test)]
    let done_tx = crate::testutil::register_background_task();
    tokio::task::spawn_blocking(move || {
        // Test-only: block here if a test armed the start gate, forcing this
        // task to still be in flight at the moment its `HomeSandbox` drops
        // instead of racing tokio's blocking-pool scheduler for that timing.
        #[cfg(test)]
        detach_test_gate();
        // The decrement-and-`idle` rule, and the created-first placement, are
        // `herdr_report::InFlightGuard`'s. What this site adds is the
        // placement reason: the guard sits in the TASK rather than beside the
        // handler's `begin` because a handed-off delegate is still spending
        // after its caller left, and a pane reading `idle` under a live run is
        // wrong in the direction that matters.
        let _pane_end = herdr_pane.map(herdr_report::InFlightGuard::end_only);
        // Catch a panic in the task: its handle may be dropped (a background
        // run, or a blocking one handed off), so an unwind would otherwise be
        // swallowed and leave the job stuck `running` until GC — the waiter
        // would hang on its deadline. The job file is always finalized.
        let BackgroundOpts {
            prompt,
            model,
            cwd,
            env,
            extra_args,
            resume,
            subagent_type,
            allowed_tools,
            permission_mode,
            result_file,
            isolation,
            depth,
        } = opts;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_delegate(DelegateOpts {
                profile: &profile_task,
                prompt: prompt.as_ref(),
                model: model.as_deref(),
                cwd: cwd.as_deref(),
                env,
                extra_args,
                resume: resume.as_deref(),
                subagent_type: subagent_type.as_deref(),
                allowed_tools: allowed_tools.as_deref(),
                permission_mode: permission_mode.as_deref(),
                isolation,
                depth,
                handoff: Some(std::sync::Arc::clone(&handoff)),
            })
        }));
        let envelope = match outcome {
            Ok(Ok(v)) => v,
            Ok(Err(reason)) => serde_json::json!({
                "profile": profile_task,
                "is_error": true,
                "result": reason,
            }),
            Err(_) => serde_json::json!({
                "profile": profile_task,
                "is_error": true,
                "result": "delegate task panicked",
            }),
        };
        // `run_delegate` has returned, so the child has exited; any reader
        // beat still in flight is landed by `finalize`'s counter drain, and a
        // beat resolving later writes nothing. A run still attached to a
        // waiting caller settles its liveness record, when it has one, as done
        // with the run's outcome and no envelope, and hands the envelope back
        // below instead.
        handoff.finalize_with(&envelope, result_file);
        // Dropped explicitly so the completion signal below is genuinely this
        // task's last action. A guard bound in the closure drops in reverse
        // declaration order, i.e. AFTER the send, which would let a test's
        // teardown clear the home override while this one still runs. Harmless
        // for THIS guard, whose report shells out and reads the process env
        // rather than clauth's override — but the registry's contract is that
        // nothing touching `$HOME` outlives the send, and a guard that silently
        // sits outside it is how that contract goes false later.
        drop(_pane_end);
        #[cfg(test)]
        let _ = done_tx.send(());
        envelope
    })
}

/// Test-only start gate for the NEXT detached background task: once armed,
/// blocks that task at the top of its closure until the test releases it.
/// The only way to prove `HomeSandbox` teardown ordering without racing
/// tokio's blocking-pool scheduler — an unforced test is green by luck, since
/// the task usually hasn't even started by the time a sandbox drops. Never
/// compiled into the binary.
#[cfg(test)]
static DETACH_START_GATE: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> =
    std::sync::Mutex::new(None);

/// Arm the gate; returns the sender the test releases it with. A single
/// global slot shared by every test, so callers must hold
/// `profile::HOME_TEST_LOCK` (via a live `HomeSandbox`) for as long as it
/// stays armed — otherwise an unrelated test's own background task could be
/// the one that gets gated.
#[cfg(test)]
fn arm_detach_gate() -> std::sync::mpsc::Sender<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    *DETACH_START_GATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    tx
}

/// Block if a test armed [`arm_detach_gate`]; a no-op otherwise (production,
/// or a test that never arms it).
///
/// Bounded, and it says so when the bound fires. A test that arms the gate and
/// then dies before releasing it would otherwise park this task forever, and
/// the sandbox teardown waiting on the task turns that into a CI run that times
/// out naming nothing. Releasing ourselves after the bound lets the run reach
/// its real assertion instead. The number is a hang detector: the only caller
/// releases within ~100ms.
#[cfg(test)]
fn detach_test_gate() {
    detach_test_gate_with(DETACH_GATE_TIMEOUT);
}

/// How long [`detach_test_gate`] waits for its release. A hang detector, not a
/// race bound: the only caller releases within ~100ms.
#[cfg(test)]
const DETACH_GATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// [`detach_test_gate`] against a caller-supplied bound, so the timeout branch
/// can be exercised without a test that waits out the real one.
#[cfg(test)]
fn detach_test_gate_with(timeout: std::time::Duration) {
    let armed = DETACH_START_GATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(rx) = armed
        && let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(timeout)
    {
        crate::out::errln!(
            "clauth: the detach start gate was never released ({timeout:?}) — a test armed \
             `arm_detach_gate` and did not send; proceeding so the run fails on its own \
             assertion instead of hanging"
        );
    }
}

/// Reduce `claude`'s captured stdout to its single terminal `type:"result"`
/// envelope. Under clauth's own `stream-json` the reader already retained just
/// that line, but a caller-pinned `--output-format json` emits the bare object
/// and a `--verbose` one the full transcript ARRAY (every `system`
/// thinking-token / tool-io / `assistant` event) — valid input that would
/// otherwise be stored and dumped into the caller's context verbatim (a
/// multi-minute run leaks ~1000x the envelope). Collapse all three to the
/// terminal result object so the delegate envelope stays the documented shape
/// regardless of caller `args`.
fn parse_delegate_envelope(stdout: &str) -> std::result::Result<serde_json::Value, String> {
    match serde_json::from_str::<serde_json::Value>(stdout) {
        Ok(serde_json::Value::Array(items)) => result_event(items).ok_or_else(|| {
            format!(
                "no result event in claude output: {}",
                truncate(stdout, 2000)
            )
        }),
        Ok(other) => Ok(other),
        // NDJSON (`stream-json`): not a single JSON value — recover the terminal
        // result event from the per-line events.
        Err(e) => {
            let items = stdout
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
                .collect();
            result_event(items).ok_or_else(|| {
                format!(
                    "failed to parse claude output: {e}: {}",
                    truncate(stdout, 2000)
                )
            })
        }
    }
}

/// The last `type:"result"` element of a parsed claude event list (its terminal
/// envelope), falling back to the last element when none is tagged. `None` for an
/// empty list.
fn result_event(mut items: Vec<serde_json::Value>) -> Option<serde_json::Value> {
    match items
        .iter()
        .rposition(|v| v.get("type").and_then(serde_json::Value::as_str) == Some("result"))
    {
        Some(i) => Some(items.swap_remove(i)),
        None => items.pop(),
    }
}

/// Pull output-token throughput from a successful `claude` JSON envelope and
/// record it. Best-effort: a missing usage/duration block records nothing.
fn record_throughput_from_envelope(
    profile: &str,
    model: Option<&str>,
    envelope: &serde_json::Value,
    now: i64,
    captured: Option<u64>,
) {
    let output_tokens = envelope
        .get("usage")
        .and_then(|u| u.get("output_tokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let duration_ms = envelope
        .get("duration_api_ms")
        .or_else(|| envelope.get("duration_ms"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    crate::throughput::record_success(
        &ProfileName::from(profile),
        model,
        output_tokens,
        duration_ms,
        now,
        captured,
    );
}

/// What a delegate-output scan found: whether it carries a rate-limit / 429
/// signature, and any Retry-After hint it named.
enum RateLimit {
    /// No rate-limit / 429 signature.
    No,
    /// Rate-limited. `retry_after_s` is `None` when the output carried no
    /// Retry-After hint.
    Yes { retry_after_s: Option<u64> },
}

/// Detect a rate-limit / 429 signature in a delegate's output.
fn rate_limit_hint(text: &str) -> RateLimit {
    let lower = text.to_lowercase();
    let limited = lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("429")
        || lower.contains("overloaded");
    if !limited {
        return RateLimit::No;
    }
    let retry_after = lower.find("retry").and_then(|i| {
        lower[i..]
            .split(|c: char| !c.is_ascii_digit())
            .find(|s| !s.is_empty())
            .and_then(|s| s.parse::<u64>().ok())
    });
    RateLimit::Yes {
        retry_after_s: retry_after,
    }
}

/// Whether `text` carries a 402 payment refusal — the provider saying the run
/// could not be funded — with the words that make it one. Token-matched, not
/// substring-matched: the status must stand as its own token (a timestamp's
/// `.402Z` is not a status) and the refusal word must be one a provider
/// actually writes — HTTP's own `payment` (402 Payment Required), a
/// `balance`/`insufficient`/`afford`/`quota`/`funds` phrasing. The bare
/// substring `fund` is deliberately out: it matches `funding`/`refund` beside
/// an unrelated 402.
fn is_402_refusal(text: &str) -> bool {
    token_refusal(
        text,
        "402",
        &[
            "balance",
            "insufficient",
            "afford",
            "payment",
            "quota",
            "funds",
        ],
    )
}

/// The one token-scan behind both refusal stems: `status` must stand as its
/// own token and one of `words` must sit beside it. Shared by the 402 and 401
/// predicates so the two cannot drift in shape.
fn token_refusal(text: &str, status: &str, words: &[&str]) -> bool {
    let lower = text.to_lowercase();
    let mut has_status = false;
    let mut has_word = false;
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token == status {
            has_status = true;
        }
        if words.contains(&token) {
            has_word = true;
        }
        if has_status && has_word {
            return true;
        }
    }
    false
}

/// The 401 twin of [`is_402_refusal`]: whether `text` carries a 401 naming the
/// api key invalid — the provider's terminal verdict on the KEY, the row-2
/// DS6/DS3 shape (`401 invalid`). Same token discipline, and the word set is
/// what providers actually write for a dead key; the 402's payment words are
/// deliberately absent, so the two arms never cross.
fn is_401_invalid(text: &str) -> bool {
    token_refusal(
        text,
        "401",
        &["invalid", "unauthorized", "unauthenticated", "denied"],
    )
}

/// The fingerprint whose credential `scan` proves dead, when it proves one: a
/// 401 naming the api key invalid, on a profile the third-party fetch leg
/// credentials with a key at all. An OAuth profile's 401 is a different
/// disease with its own arms, so no fingerprint means no dead-key verdict.
fn dead_key_fingerprint(scan: &str, fp: Option<u64>) -> Option<u64> {
    fp.filter(|_| is_401_invalid(scan))
}

/// The reply clause for a proven dead key. The provider's words here ARE the
/// final verdict — unlike a 402, nothing re-checks — so the clause states the
/// invalidation that ran and the fix, never a re-check. A proxy account's key
/// is the proxy's to mint (`proxy` is its service), so its fix is the one
/// login clauth takes for it.
fn dead_key_clause(name: &str, proxy: Option<&crate::proxy::Service>) -> String {
    let login = match proxy {
        Some(service) => crate::actions::proxy_login_command(name, service),
        None => format!("clauth login {name} --api-key"),
    };
    format!(
        ". the provider refused this run (401) naming the api key invalid; clauth dropped \
         this account's cached balance — `profiles` shows no figure for '{name}' until the \
         key is re-captured (`{login}`)"
    )
}

/// The reply clause for an isolated delegate whose `--agent` Claude Code
/// refused at startup. Keyed on the run's own isolation flag and the agent
/// spelling the spawn carried, never on a roster or built-in agent list
/// (those differ per box), so a shared run, an agentless run, or any other
/// failure keeps the bare reason.
fn isolated_agent_clause(
    isolation: Isolation,
    subagent_type: Option<&str>,
    stderr: &str,
) -> Option<String> {
    let name = subagent_type?;
    if isolation != Isolation::Isolated || !stderr.contains(&format!("--agent '{name}' not found"))
    {
        return None;
    }
    Some(format!(
        " an `isolated: true` delegate loads no plugin or user agents: drop `isolated` to \
         run `{name}`"
    ))
}

/// The write half of the dead-key arm: drop the balance marker `profiles`
/// reads, record the dead-key record the delegate guard and the chain walks
/// refuse the key on, and — where the usage fetch authenticates with that same
/// key — the usage-credential verdict the daemon feed reads. All best-effort
/// cache IO, no lock taken. `fp` is the run's credential fingerprint
/// ([`profile_credential_fingerprint`]); the dead-key record is keyed on the
/// stored key alone, written only while the stored credential is still `fp`'s.
/// A live body from a fetch that sent the key or a proxy re-login's saved key
/// clears the records, and a re-captured key leaves them inert
/// (`profile_cache.rs`'s contract).
fn record_dead_key(name: &ProfileName, fp: u64, captured_third_party: Option<u64>) {
    // Gate on the third-party identity the delegate was launched with: a dead
    // key fired for the OLD key must not drop a NEW key's cache. An identity
    // file that exists but will not read writes nothing.
    let (disk, unreadable) = read_third_party_for_compare(name);
    if unreadable || disk != captured_third_party {
        return;
    }
    // The balance-marker drop is `forget_disk`'s third-party arm; the
    // fingerprint-bound verdict writes stay here (a fetch-landing concern).
    crate::usage::forget_disk(name, crate::usage::Half::ThirdParty);
    let stored = crate::profile::read_profile(name).ok();
    // Alibaba's usage fetch reads the console session, never the key, so the
    // key's death says nothing about its usage credential.
    if stored
        .as_ref()
        .is_none_or(|p| p.provider != Some(crate::providers::Provider::Alibaba))
    {
        write_auth_expired(name, fp);
    }
    // The identity gate above reads only the console on Alibaba; the credential
    // fingerprint covers the key on every provider, so a key edited since the
    // spawn is never the one recorded.
    if let Some(key) = stored
        .filter(|p| profile_credential_fingerprint(p) == Some(fp))
        .and_then(|p| crate::usage::profile_key_fingerprint(&p))
    {
        write_dead_key(name, key);
    }
}

/// The mid-run 402 arm: a 402 is the provider's word at ONE instant — a
/// transient pool exhaustion and a topped-up balance both read 402 — so the
/// failure path re-checks the freshest cached third-party stats before the
/// reply names the balance gone. Three verdicts: the cache confirms funding
/// (the balance may be intact), the cache confirms the account cannot fund a
/// run (the balance is named gone, backed by the verdict), or clauth holds no
/// figure (stated, never guessed). The MCP layer never fetches, so the cache
/// is the freshest re-check there is; its age rides the clause either way.
///
/// `None` when the scan carries no 402 refusal: a non-payment failure keeps
/// the existing reason shape.
fn balance_requalification(profile: &str, scan: &str) -> Option<String> {
    if !is_402_refusal(scan) {
        return None;
    }
    let name = ProfileName::from(profile);
    let Some(stats) = load_profile_cache::<ThirdPartyStats>(&name, THIRD_PARTY_CACHE_FILE) else {
        return Some(
            ". the provider refused this run (402); clauth holds no cached balance to \
             re-check, so nothing here declares the account dead"
                .to_string(),
        );
    };
    let age = crate::profile_json::cache_age_secs(&name, THIRD_PARTY_CACHE_FILE)
        .map(|secs| format!(" ({})", render::cached_when(secs)))
        .unwrap_or_default();
    let headline = render::third_party_headline(&stats);
    Some(if stats.is_available {
        format!(
            ". the provider refused this run (402), but clauth's freshest cached balance \
             reads {headline}{age} — the balance may be intact; re-check it before \
             retiring this account"
        )
    } else {
        format!(
            ". the provider refused this run (402), and clauth's freshest cached balance \
             confirms the account cannot fund a run: {headline}{age}"
        )
    })
}

/// One-line throughput warning folded into a delegate payload's `live_usage`
/// object, or `None` when nothing is degraded or rate-limited.
fn throughput_note(profile: &str, now: i64) -> Option<String> {
    let flagged: Vec<String> = crate::throughput::summary(&ProfileName::from(profile), now)
        .into_iter()
        .filter(|m| m.degraded || m.rate_limited_recent)
        .map(|m| {
            let name = match model_display_name(&m.model) {
                Some(name) => format!("{name} "),
                None => String::new(),
            };
            if m.rate_limited_recent {
                match m.retry_after_s {
                    Some(s) => format!("{name}rate-limited (retry ~{s}s)"),
                    None => format!("{name}rate-limited"),
                }
            } else {
                format!("{name}slow (~{:.0} tok/s)", m.tok_s)
            }
        })
        .collect();
    (!flagged.is_empty()).then(|| format!("⚠ {}", flagged.join(", ")))
}

/// Read a child pipe to EOF into a buffer, swallowing read errors (a partial
/// buffer is more useful than a hard failure for an error envelope).
fn drain_pipe<R: std::io::Read>(reader: &mut R) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf);
    buf
}

/// Truncate a string to `max` bytes (on a char boundary) for an error payload,
/// appending an ellipsis when clipped. Kept byte-based and literal for the
/// 2000-byte child-output reasons: those are JSON strings, where a newline
/// forges nothing and a stack trace reads better as written.
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Whether `c` breaks or reorders a line in prose a caller reads: a control
/// character (C0, DEL and C1, NEL included), the Unicode line and paragraph
/// separators, or a bidi control. These and only these: a combining mark, a
/// joiner, a zero-width space, a no-break space, a soft hyphen and a BOM sit
/// mid-line and reorder nothing, so they are ordinary text.
fn line_breaker(c: char) -> bool {
    matches!(
        c,
        '\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{2029}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Echo a caller-supplied path in a refusal. A path is returned exactly as
/// written — an ordinary path, a Windows `\`, a literal backslash-`n` pair —
/// unless it holds a character that breaks or reorders a line (a control
/// character, U+2028, U+2029, a bidi control) or a `"`; one that does is
/// returned quoted, with every special character escaped and every backslash
/// doubled. A raw echo can then never contain `"`, so it can never read the
/// same as a quoted one, and an embedded newline cannot forge a second line in
/// the payload. The path keeps its full length — a path cut at 64 characters
/// names nothing — and the OS bounds it already.
fn echo_path(s: &str) -> String {
    if s.contains('"') || s.chars().any(line_breaker) {
        format!("{s:?}")
    } else {
        s.to_string()
    }
}

/// Echo a caller-supplied name (an agent name, a session id, a profile name as
/// the caller spelled it) in a refusal: every character that breaks or reorders
/// a line is flattened to a space, so an embedded newline cannot forge a second
/// line, then the echo is capped at 64 CHARACTERS (never bytes), appending an
/// ellipsis when cut. Every other character — an accent, a joiner, a no-break
/// space — is kept as written. A name is not a path — it names nothing on disk
/// — so it takes the flat form rather than [`echo_path`]'s quoted one.
fn echo_name(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if line_breaker(c) { ' ' } else { c })
        .collect();
    if clean.chars().count() <= 64 {
        return clean;
    }
    let mut cut: String = clean.chars().take(64).collect();
    cut.push('…');
    cut
}

/// How long a client may treat `server/discover` and `tools/list` as fresh. Both
/// are fixed for the process — the tool set is compile-time and the instructions
/// block is built once at startup — so a cached copy is never staler than the
/// server's own. rmcp defaults both to `0`, which makes a conforming client
/// re-fetch on every use.
const CACHE_TTL_MS: u64 = 5 * 60 * 1000;

// `router = self.tool_router` dispatches from the stored router. Left off, the
// macro's default rebuilds `Self::tool_router()` on every call.
#[tool_handler(router = self.tool_router)]
impl ServerHandler for ClauthServer {
    fn get_info(&self) -> ServerConfig {
        // Both of these are wrong by default. Empty capabilities make a
        // spec-compliant client (Claude Code) expose no tools at all, even
        // though the server still answers a forced `tools/list`; and rmcp's
        // default `Implementation` reads its OWN build env, so the server
        // introduces itself to every client as "rmcp".
        //
        // The protocol version stays at rmcp's default, `LATEST`, a revision
        // with no `initialize`: rmcp answers an `initialize` caller asking
        // for a revision this SDK does not know with the newest version that
        // has one — a legacy client, which a 2026-07-28 answer would break —
        // while `server/discover` advertises the full supported set.
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(build_instructions())
    }

    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        )
        .with_ttl_ms(CACHE_TTL_MS)
        // The instructions block names the operator's profiles, so a cached
        // copy must not cross an authorization context.
        .with_cache_scope(CacheScope::Private))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let result = ListToolsResult::with_all_items(self.tool_router.list_all());
        // Cache hints arrived with 2026-07-28; a legacy peer gets the old shape.
        let hinted = context
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        Ok(if hinted {
            result
                .with_ttl_ms(CACHE_TTL_MS)
                .with_cache_scope(CacheScope::Public)
        } else {
            result
        })
    }
}

/// Build the init-time `instructions` block once from the on-demand config and
/// usage disk cache. Best-effort: a config load failure degrades to a prose-only
/// block rather than failing the handshake.
///
/// Loads through [`load_config_without_rewrite`]: this answers `initialize` and
/// `server/discover`, and the handshake never waits on the state flock — the
/// rewrite path would for a profile whose `config.toml` a full load normalizes
/// (a non-canonical hand edit), and a legacy `.pending` sidecar adoption would
/// too, so the no-rewrite read answers lock-free and writes nothing.
fn build_instructions() -> String {
    let Ok(config) = load_config_without_rewrite() else {
        return "clauth manages multiple Claude Code accounts (\"profiles\"). \
            Call `profiles` for live usage figures."
            .to_string();
    };
    let auth = crate::which::session_auth();
    let runtime_name = match &auth {
        crate::which::SessionAuth::IsolatedRuntime(name) => Some(name.as_str()),
        crate::which::SessionAuth::Global | crate::which::SessionAuth::IsolatedCustom => None,
    };
    // A disabled account leaves this roster unless the block still reads its row:
    // the active account's identity line and marker, and the shared runtime's own
    // account, which the identity line names.
    let snapshots: Vec<ProfileSnapshot> = config
        .profiles
        .iter()
        .filter(|p| {
            !p.is_disabled() || config.is_active(&p.name) || runtime_name == Some(p.name.as_str())
        })
        .map(|p| ProfileSnapshot {
            name: p.name.to_string(),
            active: config.is_active(&p.name),
            provider: provider_label(p),
            base_url: p.base_url.clone(),
            sub_type: tier_label(p),
            disabled: p.is_disabled(),
            rank: roster_rank_for(p),
        })
        .collect();

    let probe = crate::runtime::link_mode_of(crate::which::session_config_dir().as_deref());
    render::instructions_block(&snapshots, &auth, probe)
}

/// Whether this `clauth mcp` process should hold a bare-session marker. Pure, so
/// both refusals are exercised without an env or a spawn.
///
/// `Global` is the whole signal: a server reading the global `~/.claude`
/// credentials is the MCP half of a bare `claude`, while every isolated tier
/// reads its own file — a supervised `clauth start` session, already registered,
/// or a `delegate` child, which gets `CLAUDE_CONFIG_DIR` in the same builder as
/// its depth marker and so needs no depth check of its own here.
fn bare_marker_wanted(auth: &crate::which::SessionAuth, is_probe: bool) -> bool {
    matches!(auth, crate::which::SessionAuth::Global) && !is_probe
}

/// This server's bare-session marker, or `None` when the process is not a bare
/// session or the registration failed. A failure is logged and never fatal: the
/// tally is a display feature riding on the MCP server, and a broken count must
/// not take the server down.
fn hold_bare_session_marker() -> Option<std::fs::File> {
    let is_probe = std::env::var_os(MCP_PROBE_ENV).is_some();
    if !bare_marker_wanted(&crate::which::session_auth(), is_probe) {
        return None;
    }
    match crate::runtime::register_bare_session() {
        Ok(file) => Some(file),
        Err(e) => {
            logline!("clauth: bare-session marker not registered: {e:#}");
            None
        }
    }
}

/// `serve`'s pre-handshake work, split out so a test can drive it without standing
/// up the stdio transport. Returns the bare-session marker because `serve` has to
/// hold it across `block_on`.
fn startup() -> Option<std::fs::File> {
    crate::runtime::gc_stale_runtimes();
    // macOS: the walk-derived sweep collects the item of every tree it
    // removes; the census collects the orphans no walked dir explains — clean
    // teardowns (Drop removes the tree, paying no `security` subprocess
    // there), profile deletions, the pre-sweep items, and the sweep's own
    // stranding inputs. Probe-gated inside the census itself (the probe
    // child's 3 s budget pays no subprocess), and `enabled()`-gated here so a
    // cfg(test) boot never touches the real Keychain.
    #[cfg(target_os = "macos")]
    if crate::keychain::enabled() {
        crate::keychain::census_namespaced_items();
    }
    jobs::gc(now_ms());
    // Converge a broken plugin registration without ever blocking the stdio
    // handshake: the gate is agentgear's spawn-free pre-check (file reads, no
    // `claude` spawn), and a needed heal runs on its own thread (throttled
    // inside `heal_detached`), never on stdout.
    //
    // Not under the Services tab's boot probe, which spawns a real `clauth mcp`
    // and kills it within seconds: a heal started there is a mutating lifecycle
    // call the tab never confirmed, torn off mid-sequence, with the `claude`
    // grandchild left to finish its registry write unsignalled.
    if std::env::var_os(MCP_PROBE_ENV).is_none() {
        crate::plugin_host::heal_detached();
        // The herdr twin: same detached throttle, same probe-env exclusion (a
        // probe-spawned server must not reinstall the operator's plugin). Its
        // network leg reads the saved `[update]` toggle fresh at startup, so a
        // server started after the toggle changed honors it; an unreadable
        // profiles.toml keeps the absent-table default (on).
        let auto_update = crate::profile::load_app_state()
            .map(|s| s.update.auto_update)
            .unwrap_or(true);
        crate::herdr::heal_detached(auto_update);
    }
    // Held across `block_on`, so the flock drops with the process however it dies
    // — a bare `claude` runs no clauth teardown, SIGKILL least of all.
    hold_bare_session_marker()
}

/// Cap glibc's malloc arenas before this server starts any thread: each
/// delegate's watchdog and teardown thread otherwise grows an arena of its own
/// and keeps the freed heap of a `.claude.json` merge pass for the thread's
/// whole life. 20 delegates peak at about 200 MB with the cap and 1 GB without.
/// A user's own `MALLOC_ARENA_MAX` stands. Not for the daemon: its REST
/// connections would wait for one another's arenas.
fn limit_malloc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        #[expect(unsafe_code, reason = "glibc has no safe wrapper for mallopt")]
        // SAFETY: `mallopt` takes two integers and touches no pointer this code
        // owns; `M_ARENA_MAX` sets only the allocator's arena cap, called
        // before any thread exists so no arena is created under the old cap.
        unsafe {
            libc::mallopt(libc::M_ARENA_MAX, 2);
        }
    }
}

pub(crate) fn serve() -> Result<()> {
    limit_malloc_arenas();
    // The startup sweep and the server-marker registration run on their own
    // thread, started before serving and never awaited by the handshake. The
    // marker is registered FIRST so a delegate mint waits only for the (quick)
    // flock, never for the slow sweep behind it. Both guards live for the
    // process: the thread parks holding them, so their flocks drop with the
    // process however it dies. Each leg runs under its own `catch_unwind`: a
    // panic in the marker registration settles it and still lets `startup()`
    // run, and a panic in the sweep still leaves the guards held. A refused
    // spawn settles the registration and serves without it, never aborts the
    // boot.
    jobs::mark_server_registration_in_flight();
    if let Err(e) = std::thread::Builder::new()
        .name("clauth-startup".to_string())
        .spawn(move || {
            let _server_marker = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                jobs::hold_server_marker,
            )) {
                Ok(Ok(guard)) => Some(guard),
                Ok(Err(e)) => {
                    logline!("clauth: server marker not registered: {e:#}");
                    None
                }
                Err(_) => {
                    logline!(
                        "clauth: server marker registration panicked; the server keeps serving and its records mint ownerless"
                    );
                    None
                }
            };
            let _bare_marker =
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(startup)) {
                    Ok(marker) => marker,
                    Err(_) => {
                        logline!(
                            "clauth: startup sweep panicked; the server keeps serving and its markers stay held"
                        );
                        None
                    }
                };
            loop {
                std::thread::park();
            }
        })
    {
        logline!(
            "clauth: startup thread not spawned: {e}; serving without the sweep or the server marker"
        );
        jobs::settle_marker_registration();
    }
    // `host_pid` is a plain read (a `OnceLock` init), so it stays inline: it
    // cannot block the handshake.
    let _ = host_pid();
    // The stop a `/exit` asks for: SIGINT/SIGTERM/SIGHUP stop every delegate
    // this server holds and land the stopped records before the host's own
    // SIGKILL arrives.
    #[cfg(unix)]
    if let Err(e) = install_exit_stop() {
        logline!(
            "clauth: exit stop not installed; a /exit leaves its delegates to the sweep backstop: {e:#}"
        );
    }
    // The delegate-dot knob is a plain field of `profiles.toml`, read without
    // the per-profile load that can take the state flock for a `config.toml`
    // rewrite. A missing or unreadable profiles.toml answers the default (dot
    // on), so the knob can never fail the server.
    let delegate_dot = crate::profile::load_app_state()
        .map(|state| state.herdr.delegate_dot)
        .unwrap_or_else(|_| crate::profile::HerdrSettings::default().delegate_dot);
    // rmcp's service loop arms a Tokio timer (needs `enable_time`), so a bare
    // current-thread runtime panics right after the first reply. `enable_all`
    // also turns on the I/O driver, covering a future transport that polls a real
    // fd or any added tokio net/process path.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_server(delegate_dot))
}

async fn run_server(delegate_dot: bool) -> Result<()> {
    use rmcp::{ServiceExt, service::ServerInitializeError, transport::stdio};
    // Resolve the pane reporter once, at startup: the pane env is what this
    // process inherited from herdr, and a per-call re-read would race a
    // delegate with a changed environment.
    let server =
        ClauthServer::new().with_herdr_pane(herdr_report::PaneReporter::resolve(delegate_dot));
    let service = match server.serve(stdio()).await {
        Ok(service) => service,
        // rmcp answers `server/discover`, pings and malformed requests before
        // it selects a lifecycle, so a client may get every reply it asked for
        // and close stdin without one existing. Its transport ending there is
        // the same client exit that ends an established session cleanly.
        Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
        // A client that stops reading first leaves the reply to its probe on a
        // closed pipe: the reader leaving, which `out` ends at exit 0 too.
        Err(ServerInitializeError::TransportError { error, .. }) if is_broken_pipe(&error) => {
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    // The wait's verdict is bound, not `?`-ed: a service task that panicked
    // or was cancelled ends the transport too. On unix the error is logged,
    // since the stop ends the process — it never propagates.
    let waited = service.waiting().await;
    // The transport ended without a signal (stdin EOF, or that failure): the
    // exit handler never fired, so run the same bounded stop and end the
    // process the same way — the runtime's drop would otherwise wait on the
    // detached blocking tasks with no caller left to serve. Windows keeps
    // today's behaviour.
    #[cfg(unix)]
    {
        if let Err(e) = &waited {
            logline!("clauth: the MCP transport failed: {e}");
        }
        run_exit_stop();
    }
    waited?;
    Ok(())
}

/// Whether any error in `error`'s source chain is an `EPIPE` write.
fn is_broken_pipe(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |e| e.source()).any(|e| {
        e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

/// What one hook run waits on.
struct AwaitWatch {
    /// The ids a `delegate` result carried: one call's fan-out, delivered
    /// together.
    held: Vec<String>,
    /// The session's other jobs, each delivered at its own end: holding one back
    /// for a job from another call could cost it a day.
    adopted: Vec<String>,
    /// Present on the session's one watcher, the only hook that re-lists the
    /// store or wakes an idle session.
    lease: Option<WatchLease>,
    /// The payload's session id, kept even without a lease (print mode): the
    /// lost-job ownership test and the reported-lost once key on it, so a
    /// print-mode wait reports a lost job once like an interactive one.
    /// Adoption and the idle wake still gate on the lease alone.
    session: Option<String>,
}

/// The wait's bounds, split from the constants so a test can run them short.
struct AwaitLimits {
    deadline: Duration,
    idle_wake_ms: u64,
    poll: Duration,
    rescan: Duration,
}

const AWAIT_LIMITS: AwaitLimits = AwaitLimits {
    deadline: Duration::from_secs(AWAIT_JOB_DEADLINE_SECS),
    idle_wake_ms: AWAIT_IDLE_WAKE_SECS * 1000,
    poll: JOB_POLL_INTERVAL,
    rescan: AWAIT_RESCAN_INTERVAL,
};

/// One job the wake reports as lost: its id, the record's own session id (the
/// `delegate({session_id})` resume handle), whether the run was isolated — an
/// isolated run's transcript left with its throwaway tree, so that id is no
/// resume handle — and the record's last-seen stamp at the poll that found it,
/// what the wake derives "how long ago" from.
#[derive(Debug, Clone, PartialEq)]
struct LostJob {
    id: String,
    session_id: Option<String>,
    isolated: bool,
    last_seen_ms: u64,
}

/// How a wait ended.
#[derive(Debug, PartialEq)]
struct AwaitOutcome {
    /// Folded the way every collect folds them ([`fold_done_envelope`]).
    delivered: Vec<serde_json::Value>,
    /// The ids still running.
    pending: Vec<String>,
    /// The jobs whose server died with their result: reported as lost, never
    /// as still running. A wake names each once, and again under a later
    /// host only while the reporting host never confirmed it (the session's
    /// reported-lost set).
    dead: Vec<LostJob>,
    /// The wait ran out rather than ending on a job or an idle session.
    at_limit: bool,
}

/// Read one hook payload from `input`, capped at
/// [`crate::hook_note::MAX_PAYLOAD_BYTES`], parsed ONCE: the raw value feeds
/// the job-id scan ([`extract_job_ids`]) and the typed payload everything
/// else, so nothing parses the same bytes twice. A payload the cap truncates
/// fails to parse and the hook exits 0, the same outcome as any other
/// malformed input.
fn read_await_payload(
    input: &mut impl std::io::Read,
) -> (Option<serde_json::Value>, Option<crate::hook_note::Payload>) {
    use std::io::Read;
    let mut text = String::new();
    let _ = input
        .take(crate::hook_note::MAX_PAYLOAD_BYTES)
        .read_to_string(&mut text);
    let value = serde_json::from_str::<serde_json::Value>(&text).ok();
    let payload = value
        .as_ref()
        .and_then(crate::hook_note::payload_from_value);
    (value, payload)
}

pub(crate) fn await_job() -> ! {
    let (value, payload) = read_await_payload(&mut std::io::stdin());
    let event = value
        .as_ref()
        .and_then(|v| v.get("hook_event_name"))
        .and_then(serde_json::Value::as_str);
    let watch = if event.is_some_and(|event| turn_end_event(event) || event == "SubagentStop") {
        turn_end_watch(payload.as_ref())
    } else {
        tool_result_watch(value.as_ref(), payload.as_ref())
    };
    // Bound for the rest of the process: the lease inside lets go at exit.
    let Some(watch) = watch else {
        std::process::exit(0);
    };

    let outcome = await_job_outcomes(
        &watch,
        &AWAIT_LIMITS,
        &crate::hook_jobs::prompt_cache_is_1h,
        &crate::hook_jobs::host_session_moved,
    );
    let (exit_code, lines) = await_wake_lines(&outcome);
    // A wake starts a turn no `UserPromptSubmit` announces, and a watcher ending
    // in silence leaves nothing to count for.
    if (exit_code == 2 || watch.lease.is_some())
        && let Some(payload) = &payload
    {
        crate::hook_jobs::clear_turn_end(&payload.session_id);
    }
    for line in &lines {
        outln!("{line}");
    }
    // A synchronous hook run builds its blocking error from stderr alone
    // (measured on CC 2.1.319), so a claimed result on stdout alone would
    // reach nobody in print mode: on exit 2 every delivered line and the
    // reminder go to both streams, identical.
    if exit_code == 2 {
        for line in &lines {
            crate::out::errln!("{line}");
        }
    }
    std::process::exit(exit_code);
}

/// The turn-end events whose payloads arm the watcher: a turn ends with
/// `Stop`, and with `StopFailure` when it ended in an API error, where Claude
/// Code fires no `Stop` (measured 2026-11-07 on CC 2.1.319). `SubagentStop`
/// routes through [`turn_end_watch`] too, where the `agent_id` gate drops it.
fn turn_end_event(event: &str) -> bool {
    matches!(event, "Stop" | "StopFailure")
}

/// Whether this hook process runs under print mode: the host sets
/// `CLAUDE_CODE_ENTRYPOINT` to `sdk-*` for the SDK CLI and `cli` for an
/// interactive session (measured 2026-11-07 on CC 2.1.319). On a print-mode
/// turn end the host runs an `asyncRewake` hook SYNCHRONOUSLY and builds its
/// blocking error from stderr alone, so a wait there would hold the `claude -p`
/// run for up to a day and its exit 2 would claim a result the host then
/// discards: [`turn_end_watch`] exits 0 at once, nothing read, claimed or
/// stamped, no lease. A `PostToolUse` fire under print mode takes no lease
/// either ([`tool_result_watch`]), because the session has no turn-end watcher
/// to hand a job to: each hook waits on its own ids, so a streaming-input SDK
/// session's results are not lost to a sibling hook's wait.
fn print_mode_stop() -> bool {
    std::env::var("CLAUDE_CODE_ENTRYPOINT").is_ok_and(|entrypoint| entrypoint.starts_with("sdk-"))
}

/// A turn-end payload names no job, and its prose can quote one, so its watched
/// set comes from the store alone. `None` ends the hook: print mode (see
/// [`print_mode_stop`]); a subagent's turn end writes its own cache, not the
/// session's; nothing of this session's is out; every job of this session's
/// that is out was already reported lost; or a live watcher already holds the
/// session.
fn turn_end_watch(payload: Option<&crate::hook_note::Payload>) -> Option<AwaitWatch> {
    let payload = payload.filter(|p| turn_end_event(&p.event) && p.agent_id.is_none())?;
    if print_mode_stop() {
        return None;
    }
    let now = crate::usage::now_ms();
    let mut adopted = crate::hook_jobs::own_jobs(&payload.session_id, now, None);
    // A kept corpse stays in the store for up to the silence window after
    // the wake already reported it lost; the reported-lost sidecar is what
    // keeps that report to once. A turn end under the host that wrote the
    // entry confirms it told before deciding what to adopt, whichever turn
    // that is.
    let host = crate::hook_jobs::claude_pid();
    if let Some(pid) = host {
        crate::hook_jobs::confirm_reported_lost(&payload.session_id, pid);
    }
    // Drop the ids this turn end must not adopt: a told entry was already
    // confirmed (a bare id list reads as told), and a pending entry from
    // this host was just confirmed. A pending entry from another host stays
    // adopted, so the watcher this turn end arms re-reports it; without a
    // host pid no entry is confirmed and none re-reported, so every id the
    // sidecar names is dropped. A turn end whose only adopted jobs fall out
    // here ends the hook at once — no watcher process, no lease — instead of
    // starting a watcher that would find nothing left to say.
    let reports = crate::hook_jobs::lost_reports(&payload.session_id);
    adopted.retain(|id| {
        !reports.iter().any(|report| {
            &report.id == id && (report.told || host.is_none() || report.host == host)
        })
    });
    if adopted.is_empty() {
        return None;
    }
    let lease = crate::hook_jobs::mark_turn_end(payload, now)?;
    Some(AwaitWatch {
        held: Vec::new(),
        adopted,
        lease: Some(lease),
        session: Some(payload.session_id.clone()),
    })
}

/// A `delegate` result carries its ids. Under a living watcher this hook keeps
/// only what that watcher cannot find; under print mode it takes no lease,
/// because the session has no turn-end watcher to hand a job to, and each hook
/// waits on its own ids, whatever overlaps. A payload naming no session gets
/// the wait alone.
fn tool_result_watch(
    value: Option<&serde_json::Value>,
    payload: Option<&crate::hook_note::Payload>,
) -> Option<AwaitWatch> {
    let mut held = value
        .map(extract_job_ids)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| jobs::is_safe_job_id(id))
        .collect::<Vec<_>>();
    if held.is_empty() {
        return None; // sync delegate or unparseable input: nothing to deliver
    }
    let lease = payload.filter(|_| !print_mode_stop()).and_then(|payload| {
        // A running turn is not idle, whatever started it.
        if payload.agent_id.is_none() {
            crate::hook_jobs::clear_turn_end(&payload.session_id);
        }
        let lease = WatchLease::take(&payload.session_id);
        if lease.is_none() {
            held.retain(|id| !crate::hook_jobs::is_session_job(id, &payload.session_id));
        }
        lease
    });
    (!held.is_empty()).then_some(AwaitWatch {
        held,
        adopted: Vec::new(),
        lease,
        session: payload.map(|payload| payload.session_id.clone()),
    })
}

/// The wake split into its parts: the exit code, the lost line, and the
/// reminder. [`await_job_wake`] is the joined view; the print path needs the
/// split so the lost line leads.
fn await_wake_parts(outcome: &AwaitOutcome) -> (i32, Option<String>, Option<String>) {
    let lost = (!outcome.dead.is_empty()).then(|| await_lost_line(&outcome.dead));
    let (code, reminder) = if outcome.at_limit {
        (2, Some(await_limit_line(&outcome.pending)))
    } else {
        await_job_verdict(!outcome.delivered.is_empty(), &outcome.pending)
    };
    // A lost line is a wake of its own: exit 2 carries it to both streams
    // whatever the delivered/pending verdict said.
    let code = if lost.is_some() { 2 } else { code };
    (code, lost, reminder)
}

/// The hook's exit code and reminder for a finished wait. A lost job leads
/// with its own line, joined by one space to whatever reminder follows, so a
/// wake carrying both never claims a lost job is still working. The print
/// path needs the split ([`await_wake_lines`]); this joined view is what the
/// tests pin.
#[cfg(test)]
fn await_job_wake(outcome: &AwaitOutcome) -> (i32, Option<String>) {
    let (code, lost, reminder) = await_wake_parts(outcome);
    match (lost, reminder) {
        (Some(lost), Some(reminder)) => (2, Some(format!("{lost} {reminder}"))),
        (Some(lost), None) => (2, Some(lost)),
        (None, reminder) => (code, reminder),
    }
}

/// The wake's printed lines in order: the lost line first, then the delivered
/// envelopes, then the reminder — a lost line never follows the results it
/// warns about.
fn await_wake_lines(outcome: &AwaitOutcome) -> (i32, Vec<String>) {
    let (exit_code, lost, reminder) = await_wake_parts(outcome);
    let mut lines = Vec::new();
    if let Some(lost) = lost {
        lines.push(lost);
    }
    for envelope in &outcome.delivered {
        // One line per delivered envelope, each opening with its account: a
        // fan-out delivers N lines in one hook run; a bare cost figure names
        // nobody to charge it to.
        let profile = envelope
            .get("live_usage")
            .and_then(|lu| lu.get("profile"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        lines.push(format!(
            "delegate to `{profile}` {}",
            render::envelope_prose(envelope)
        ));
    }
    if let Some(reminder) = reminder {
        lines.push(reminder);
    }
    (exit_code, lines)
}

/// Choose the hook's exit code and reminder for a wait that did not run out.
/// A job still pending here is one a later turn end picks up, so the reminder
/// promises the wake.
fn await_job_verdict(delivered: bool, pending: &[String]) -> (i32, Option<String>) {
    if !delivered && pending.is_empty() {
        return (0, None); // every id already gone: nothing was delivered
    }
    if pending.is_empty() {
        return (2, None); // wake the model with the result(s)
    }
    let ids = pending.join("`, `");
    let reminder = if pending.len() == 1 {
        format!(
            "delegate job `{ids}` is still working. no action needed yet; clauth will wake this session when it finishes."
        )
    } else {
        format!(
            "delegate jobs `{ids}` are still working. no action needed yet; clauth will wake this session when they finish."
        )
    };
    (2, Some(reminder))
}

/// The line a job past the 24 h limit earns: the wait's deadline has passed,
/// so the watcher points the caller at `monitor` instead of promising a wake
/// it can no longer deliver.
fn await_limit_line(pending: &[String]) -> String {
    if let [job] = pending {
        format!(
            "24 hours have passed and delegate job `{job}` is still running; call `monitor` to check on it."
        )
    } else {
        let ids = pending.join("`, `");
        format!(
            "24 hours have passed and delegate jobs `{ids}` are still running; call `monitor` to check on them."
        )
    }
}

/// A wake names how long ago the record last moved once that is past five
/// minutes: an orphan found after the fact (a session resumed after its
/// server died) says when, a fresher one names no age.
const LOST_AGE_AFTER_SECS: u64 = 5 * 60;

/// The line a lost job's wake carries: the server died with the result, and
/// nothing can deliver it. One job names its resume handle when its record
/// carries one and its run was not isolated — an isolated run's transcript
/// left with its throwaway tree, so that id is no handle `delegate` accepts,
/// and the line reads as a record with none — and, when the wake comes more
/// than [`LOST_AGE_AFTER_SECS`] after the record last moved, how long ago that
/// was, in the same duration spelling the listing's orphaned row dates "last
/// seen" with ([`crate::format::humanize_span`]). Several share the plural
/// line, which carries no ages and offers the resume arm only when every job
/// names a session id and none ran isolated: one job without a handle would
/// make the offer false for the rest.
fn await_lost_line(dead: &[LostJob]) -> String {
    if let [lost] = dead {
        let age_secs = crate::usage::now_ms().saturating_sub(lost.last_seen_ms) / 1000;
        let ago = if age_secs > LOST_AGE_AFTER_SECS {
            format!(" {} ago", crate::format::humanize_span(age_secs))
        } else {
            String::new()
        };
        let resume = match &lost.session_id {
            Some(sid) if !lost.isolated => {
                format!(" resume it with `delegate` `session_id: {sid}`, or run the task again.")
            }
            None | Some(_) => " run the task again.".to_string(),
        };
        format!(
            "delegate job `{}` ended with its server{ago}; its result is lost.{resume}",
            lost.id
        )
    } else {
        let ids = dead
            .iter()
            .map(|lost| lost.id.as_str())
            .collect::<Vec<_>>()
            .join("`, `");
        let resume = if dead
            .iter()
            .all(|lost| lost.session_id.is_some() && !lost.isolated)
        {
            " resume each with `delegate` and its session id from `monitor`, or run them again."
        } else {
            " run them again."
        };
        format!("delegate jobs `{ids}` ended with their server; their results are lost.{resume}")
    }
}

/// What one poll found of a watched id.
enum WatchedJob {
    Finished,
    Running {
        /// A later turn end can find it. An untied job has this hook alone, so
        /// the hook must not end ahead of it.
        rearmable: bool,
    },
    /// Running but silent past [`jobs::RUNNING_TTL_MS`] under a live owner:
    /// hung, so the wait ends with the `monitor` limit line instead of
    /// polling it for the deadline.
    Silent,
    /// Orphaned — a running record whose server is gone, or a crashed done
    /// record — and this session's to report: the wake names it as lost.
    Dead(LostJob),
    /// Collected, reaped, an orphan some other session owns, or an orphan
    /// this session already reported: nothing more to say.
    Gone,
}

/// Whether a polled record reads [`jobs::JobPhase::Orphaned`]: the same two
/// legs [`jobs::StoredJob::phase`] matches for it — a `crashed` done record,
/// or a running record the store's [`jobs::running_is_corpse`] reads as dead
/// — shared predicates, re-matched over the bare record a poll reads. A phase
/// the store later derives from anything else does not carry here: the poll
/// reads a [`jobs::JobRecord`], and the store builds its [`jobs::StoredJob`]
/// only inside [`jobs::list`], so a single-record classified read would need
/// a new store entry point.
fn orphaned(record: &jobs::JobRecord, now: u64) -> bool {
    (record.state == jobs::JobState::Done && record.crashed)
        || (record.state == jobs::JobState::Running && jobs::running_is_corpse(record, now))
}

/// The stamp a record was last alive at: the same retention anchor the store
/// keeps the record by — a done record's finish, a running one's freshest of
/// its last output, its last write and its mint. Re-derived here from the
/// bare record a poll reads (the store computes the anchor inside
/// `jobs::list`), so the wake's "how long ago" is the same stamp the
/// listing's orphaned row dates "last seen" from.
fn last_seen_ms(record: &jobs::JobRecord) -> u64 {
    match record.state {
        jobs::JobState::Done => {
            if record.done_at > 0 {
                record.done_at
            } else {
                record.started_at
            }
        }
        jobs::JobState::Running => record
            .last_output_at
            .max(record.recorded_at)
            .max(record.started_at),
    }
}

fn poll_job(
    job_id: &str,
    session: Option<&str>,
    report_session: Option<&str>,
    now: u64,
    reported: &[String],
    probes: &mut HashMap<String, Instant>,
) -> WatchedJob {
    let Some(record) = jobs::read(job_id) else {
        return WatchedJob::Gone;
    };
    if reported.contains(&record.job_id) {
        return WatchedJob::Gone; // told once already: nothing left to say
    }
    // A stopped tombstone is the resume note's to name, never a result to
    // auto-deliver: dropping it here claims nothing, so the note's handle
    // survives. A stopped-phase corpse is the same verdict, derived below
    // from the one child probe this poll may spend.
    if record.state == jobs::JobState::Done && record.stopped {
        return WatchedJob::Gone;
    }
    if orphaned(&record, now) {
        // The wake keys on the phase alone. A job tied to another session is
        // that session's to report; an untied one has this hook alone. The
        // ownership test reads the payload's session, lease or not, so a
        // print-mode wait reports the same lost jobs an interactive one would
        // — and it is the same predicate the collect gates on.
        let ours = corpse_reports_to(&record, report_session);
        if !ours {
            return WatchedJob::Gone;
        }
        // One probe per poll at most, and a child-alive corpse re-probed no
        // more than once a real second: each probe forks `ps` on macOS/BSD, so
        // an unbounded one churns subprocesses for the whole hold. The rate is
        // measured on the monotonic clock, never the wall clock a reader
        // stamps records with: a wall-clock step would fire a second probe
        // inside one real second. The first poll that sees a corpse probes at
        // once, so a child already dead still ends the hold at that poll.
        let due = probes.get(job_id).is_none_or(|last| {
            last.elapsed() >= Duration::from_millis(jobs::CORPSE_CHILD_PROBE_INTERVAL_MS)
        });
        if !due {
            return WatchedJob::Running {
                rearmable: session.is_some() && record.host_session.as_deref() == session,
            };
        }
        probes.insert(job_id.to_string(), Instant::now());
        if record.recorded_child_alive() {
            // The transcript is still being written: a live transcript is
            // never offered for a resume, and its result is not lost. Once
            // the child is gone, a dead-owner corpse with a session id reads
            // stopped and the resume note is its one telling; every other
            // orphan — an ownerless corpse, or a dead owner that never
            // recorded a session id — stays orphaned, and this wake reports
            // it.
            return WatchedJob::Running {
                rearmable: session.is_some() && record.host_session.as_deref() == session,
            };
        }
        // The child is gone. The stopped verdict is the store's own
        // classification, re-derived here without a second probe: a corpse
        // with a session id and a gone owner reads stopped — the note's —
        // and every other orphan is the lost wake's.
        if record.state == jobs::JobState::Running
            && record.session_id.is_some()
            && jobs::owner_is_gone(&record)
        {
            return WatchedJob::Gone;
        }
        return WatchedJob::Dead(LostJob {
            id: record.job_id.clone(),
            session_id: record.session_id.clone(),
            isolated: record.isolated,
            last_seen_ms: last_seen_ms(&record),
        });
    }
    if record.state == jobs::JobState::Done {
        return WatchedJob::Finished;
    }
    if jobs::running_is_silent(&record, now) {
        return WatchedJob::Silent;
    }
    WatchedJob::Running {
        rearmable: session.is_some() && record.host_session.as_deref() == session,
    }
}

/// What one poll moved out of the watched sets, by where each id went.
#[derive(Default)]
struct WatchedMoves {
    finished: Vec<String>,
    silent: Vec<String>,
    dead: Vec<LostJob>,
}

/// The state one watch's polls share: the probe ledger (the monotonic instant
/// each corpse's recorded child was probed), the ids each poll moved out of
/// the watched sets, and whether a later turn end can still pick the held jobs
/// up.
struct PollState<'a> {
    probes: &'a mut HashMap<String, Instant>,
    moved: &'a mut WatchedMoves,
    rearmable: &'a mut bool,
}

/// One poll over `ids`: keeps the running ones and moves the rest into
/// `state.moved`, reporting whether a finished one moved. Clears
/// `state.rearmable` for a running job only this hook can deliver.
fn poll_jobs(
    ids: &mut Vec<String>,
    session: Option<&str>,
    report_session: Option<&str>,
    now: u64,
    reported: &[String],
    state: &mut PollState<'_>,
) -> bool {
    let finished_before = state.moved.finished.len();
    ids.retain(
        |id| match poll_job(id, session, report_session, now, reported, state.probes) {
            WatchedJob::Finished => {
                state.moved.finished.push(id.clone());
                false
            }
            WatchedJob::Running { rearmable: tied } => {
                *state.rearmable &= tied;
                true
            }
            WatchedJob::Silent => {
                state.moved.silent.push(id.clone());
                false
            }
            WatchedJob::Dead(lost) => {
                state.moved.dead.push(lost);
                false
            }
            WatchedJob::Gone => false,
        },
    );
    state.moved.finished.len() > finished_before
}

/// Add the session's jobs this wait has not met. `seen` outlives each job, so a
/// record whose stored id reads back as nothing cannot be adopted twice — and
/// an id the watch already holds passes through without a phase read, so the
/// re-scan never probes a held corpse's child outside the poll's throttle.
/// The scan itself forks no probe either: the one classification that would
/// (a corpse with a session id whose owner is gone) is the resume note's
/// shape, which `own_jobs` leaves alone.
fn adopt_own_jobs(session: &str, seen: &mut HashSet<String>, adopted: &mut Vec<String>) {
    let now = crate::usage::now_ms();
    for id in crate::hook_jobs::own_jobs(session, now, Some(&*seen)) {
        if seen.insert(id.clone()) {
            adopted.push(id);
        }
    }
}

/// Claim every finished id and report what remains. A finished job stays in
/// the store until here, so a day's wait holds no claimed result in memory for
/// a killed hook to lose, and a `monitor` collect can still reach it.
///
/// A wait ended by silence names only the hung ids as pending: the still-live
/// rest stays in the store for the next turn end, whose watcher picks it up,
/// and [`crate::hook_jobs::own_jobs`] keeps later turn ends from re-adopting
/// the hung ones. At the limit the pending set chains them all, because this
/// wait is the last thing watching the untied rest, and a name dropped here is
/// named nowhere again. A lost id never joins the pending set: nothing is
/// still running for it to claim.
fn settle_await(
    finished: &[String],
    held: &[String],
    adopted: &[String],
    at_limit: bool,
    silent: &[String],
    dead: &[LostJob],
) -> AwaitOutcome {
    let delivered = finished
        .iter()
        .filter_map(|id| {
            // The claim owns the delivery: a `monitor` collect that reads `Done`
            // in the same instant finds the file gone and answers its hedged
            // unknown copy, so exactly one full envelope reaches the
            // conversation.
            match jobs::claim(id, jobs::Claimant::Hook) {
                jobs::Claim::Owned(r) | jobs::Claim::Refused(r) => {
                    Some(fold_done_envelope(&r, DigestMode::Skip).0)
                }
                // Claimed since the read: a `monitor` collect owns the delivery,
                // and its own reply reaches the model.
                jobs::Claim::Lost => None,
            }
        })
        .collect();
    let pending = if !silent.is_empty() && !at_limit {
        silent.to_vec()
    } else {
        silent.iter().chain(held).chain(adopted).cloned().collect()
    };
    AwaitOutcome {
        delivered,
        pending,
        dead: dead.to_vec(),
        at_limit: at_limit || !silent.is_empty(),
    }
}

/// Poll the watched jobs until the wait can end: a call's whole fan-out is
/// finished, any adopted job is, nothing remains, a watched job turns silent
/// past the store's corpse window, a watched job's server dies with its
/// result (the lost wake, once per session and again under a later host only
/// when the reporting host never confirmed it), the session has sat idle past
/// `limits.idle_wake_ms` on a 1 h prompt cache with `[plugin] idle_wake` on
/// (read before the TTL, once per idle stretch), or
/// `limits.deadline` passes. The idle wake needs the session the payload
/// named to still be the host's current one (`session_moved`): `/clear`,
/// `/fork` and `/branch` move the id while the process lives, and a wake then
/// would fire mid-turn with no turn end of the old id left to re-arm the
/// watcher, so the hook keeps waiting and delivers at the job's own end. A
/// delivery claims its record ([`jobs::claim`]), so a `monitor` collect racing
/// this wait owns the delivery and the hook drops that id. Blocking; the hook
/// calls it directly on its own thread.
fn await_job_outcomes(
    watch: &AwaitWatch,
    limits: &AwaitLimits,
    cache_is_1h: &dyn Fn() -> bool,
    session_moved: &dyn Fn(&str) -> bool,
) -> AwaitOutcome {
    let start = Instant::now();
    let session = watch.lease.as_ref().map(WatchLease::session_id);
    // The ownership test and the reported-lost once key on the payload's
    // session even without a lease (print mode), so a lost job is reported
    // once there too; adoption and the idle wake keep the lease as their
    // gate.
    let report_session = session.or(watch.session.as_deref());
    // The sidecar ids this wait must stay silent about: a told entry never
    // wakes again, and a pending entry this host reported is this host's to
    // confirm, never to repeat. A pending entry from another host is the
    // wake the other host owed and may never have delivered, so this wait
    // carries it. Without a host pid no entry can be judged
    // pending-from-another, so the whole sidecar stays silent, as it always
    // did.
    let host = crate::hook_jobs::claude_pid();
    let reported = report_session
        .map(|session| {
            crate::hook_jobs::lost_reports(session)
                .into_iter()
                .filter(|report| report.told || host.is_none() || report.host == host)
                .map(|report| report.id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut held = watch.held.clone();
    let mut adopted = watch.adopted.clone();
    let mut seen: HashSet<String> = held.iter().chain(&adopted).cloned().collect();
    let mut moved = WatchedMoves::default();
    let mut adopted_finished = false;
    let mut judged_turn_end = None;
    let mut last_scan = start;
    // The probe ledger the polls share: a child-alive corpse is probed at
    // most once per poll and once per real second, keyed by job id. The store
    // scan that finds an adopted id forks no probe of its own (see
    // `own_jobs`), so a held or adopted id alike takes its first probe at the
    // first poll.
    let mut probes: HashMap<String, Instant> = HashMap::new();
    loop {
        if let Some(session) = session
            && last_scan.elapsed() >= limits.rescan
        {
            adopt_own_jobs(session, &mut seen, &mut adopted);
            last_scan = Instant::now();
        }
        let now = crate::usage::now_ms();
        let mut rearmable = true;
        let mut poll = PollState {
            probes: &mut probes,
            moved: &mut moved,
            rearmable: &mut rearmable,
        };
        poll_jobs(
            &mut held,
            session,
            report_session,
            now,
            &reported,
            &mut poll,
        );
        adopted_finished |= poll_jobs(
            &mut adopted,
            session,
            report_session,
            now,
            &reported,
            &mut poll,
        );

        let deliverable = (held.is_empty() && !moved.finished.is_empty()) || adopted_finished;
        // A moved id has no later turn end to find what this hook leaves, so
        // the rest stays here, as an untied job does.
        if (deliverable || !moved.silent.is_empty() || !moved.dead.is_empty())
            && session.is_some_and(session_moved)
        {
            rearmable = false;
        }

        // A watched job turning silent past the store's corpse window ends the
        // wait here: the limit line names the hung job once, and `is_awaited`
        // keeps later turn ends from waking for it again. Only while every
        // watched job is tied: an untied job has this hook alone, so its wait
        // must not end on a tied one's silence.
        if !moved.silent.is_empty() && rearmable {
            return settle_watched(
                report_session,
                &moved.finished,
                &held,
                &adopted,
                false,
                &moved.silent,
                &moved.dead,
            );
        }

        // A watched job whose server died ends the wait the same way: the
        // wake names it as lost, and the session's reported-lost set keeps
        // this host's later waits silent about it, and every host's once
        // confirmed.
        if !moved.dead.is_empty() && rearmable {
            return settle_watched(
                report_session,
                &moved.finished,
                &held,
                &adopted,
                false,
                &moved.silent,
                &moved.dead,
            );
        }

        if deliverable && rearmable {
            return settle_watched(
                report_session,
                &moved.finished,
                &held,
                &adopted,
                false,
                &moved.silent,
                &moved.dead,
            );
        }
        if held.is_empty() && adopted.is_empty() {
            // A hook that stepped aside for this watcher is trusting it to find
            // that job, and no turn end may follow: look once more under the
            // lease before letting it go.
            if let Some(session) = session {
                adopt_own_jobs(session, &mut seen, &mut adopted);
            }
            if adopted.is_empty() {
                return settle_watched(
                    report_session,
                    &moved.finished,
                    &held,
                    &adopted,
                    false,
                    &moved.silent,
                    &moved.dead,
                );
            }
            continue;
        }
        if let Some(session) = session.filter(|_| rearmable) {
            let turn_end = crate::hook_jobs::turn_ended_at(session);
            if turn_end != judged_turn_end
                && crate::hook_jobs::idle_wake_due(turn_end, now, limits.idle_wake_ms)
                && !session_moved(session)
            {
                if crate::profile::idle_wake_enabled() && cache_is_1h() {
                    return settle_watched(
                        report_session,
                        &moved.finished,
                        &held,
                        &adopted,
                        false,
                        &moved.silent,
                        &moved.dead,
                    );
                }
                judged_turn_end = turn_end;
            }
        }
        if start.elapsed() >= limits.deadline {
            return settle_watched(
                report_session,
                &moved.finished,
                &held,
                &adopted,
                true,
                &moved.silent,
                &moved.dead,
            );
        }
        std::thread::sleep(limits.poll);
    }
}

/// Whether a held or adopted id's one telling is the resume note, never a
/// wake. The note tells a stopped record in two shapes: a running corpse with
/// a session id and a gone owner — which reads stopped once its recorded child
/// is gone, but holds the note's verdict while the child lives and once it
/// died — and a `Done` stop (the exit finalize's, or the sweep's tombstone),
/// which never probes. So the predicate probes nothing — a child dying inside
/// the probe throttle window still reads the note's here — and the reminder's
/// "clauth will wake this session" promise is never made for either shape.
fn told_by_the_resume_note(id: &str, now: u64) -> bool {
    jobs::read(id).is_some_and(|record| {
        (record.state == jobs::JobState::Done && record.stopped)
            || (record.state == jobs::JobState::Running
                && jobs::running_is_corpse(&record, now)
                && record.session_id.is_some()
                && jobs::owner_is_gone(&record))
    })
}

/// [`settle_await`] plus the once-record: a lost job the wake reports is
/// written to the session's reported-lost set before the outcome leaves, so
/// no later wait of this host names it again, nor any once it is told.
/// Nothing else writes or claims the job record itself, so `monitor` and the
/// job store answer exactly as before.
///
/// A held or adopted id whose one telling is the resume note leaves the
/// pending set here: the reminder may not promise a wake the stopped shape
/// never gets. The limit line keeps every id — a child that never dies is
/// still running, and that line says so.
fn settle_watched(
    session: Option<&str>,
    finished: &[String],
    held: &[String],
    adopted: &[String],
    at_limit: bool,
    silent: &[String],
    dead: &[LostJob],
) -> AwaitOutcome {
    if !dead.is_empty()
        && let Some(session) = session
    {
        let ids = dead.iter().map(|lost| lost.id.clone()).collect::<Vec<_>>();
        crate::hook_jobs::record_lost(session, &ids);
    }
    let now = crate::usage::now_ms();
    let held: Vec<String> = if at_limit {
        held.to_vec()
    } else {
        held.iter()
            .filter(|id| !told_by_the_resume_note(id, now))
            .cloned()
            .collect()
    };
    let adopted: Vec<String> = if at_limit {
        adopted.to_vec()
    } else {
        adopted
            .iter()
            .filter(|id| !told_by_the_resume_note(id, now))
            .cloned()
            .collect()
    };
    settle_await(finished, &held, &adopted, at_limit, silent, dead)
}

/// Extract every background job id from a hook payload, preferring the
/// documented `tool_response` slot so a delegate prompt that happens to carry a
/// `job_id` can't shadow the real handles; fall back to a whole-payload scan
/// only if that slot yields none (the exact shape is not host-guaranteed).
fn extract_job_ids(payload: &serde_json::Value) -> Vec<String> {
    let ids = payload
        .get("tool_response")
        .and_then(|tr| {
            let found = find_job_ids(tr);
            (!found.is_empty()).then_some(found)
        })
        .unwrap_or_else(|| find_job_ids(payload));
    let mut seen: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if !seen.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

/// Recursively collect every job id from a hook-payload JSON, in document
/// order. A string `job_id` field is collected wherever it sits; a string that
/// is itself JSON is parsed and descended (the MCP tool result nests the
/// response envelope as a JSON-encoded string), so this stays agnostic to the
/// exact `tool_response` shape, which the host does not pin down.
fn find_job_ids(v: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    collect_job_ids(v, &mut out);
    out
}

fn collect_job_ids(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            // A `job_id` value is the id itself, not a container to descend (and
            // not text to scan): collected once, never re-scanned as a token.
            let mut ids = Vec::new();
            for (key, value) in map {
                if key == "job_id" {
                    ids.push(value);
                } else {
                    collect_job_ids(value, out);
                }
            }
            for value in ids {
                if let serde_json::Value::String(s) = value {
                    out.push(s.clone());
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_job_ids(item, out);
            }
        }
        serde_json::Value::String(s) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(parsed) => collect_job_ids(&parsed, out),
            // Not JSON: the prose spelling. `render::delegate_fanout_prose`
            // carries no `job_id` KEY, so the `d-<base36-ms>-<pid>-<n>` tokens
            // it prints are the only way those jobs auto-arrive.
            Err(_) => out.extend(scan_job_ids(s)),
        },
        _ => {}
    }
}

/// Real job ids are `d-<base36-ms>-<pid>-<n>`, with the older three-part
/// `d-<base36-ms>-<n>` still accepted for ids an earlier build minted. Scan a
/// plain string for such tokens so a prose tool reply still yields every job of
/// a fan-out. The stamp is base-36 rather than digits, so a lowercase
/// `d-`-prefixed word such as `d-day-1` now matches too; that widening is
/// deliberate — a length floor on the stamp would break the day the encoding
/// width changes, and the digits-only gate already matched `d-2024-1`.
fn scan_job_ids(s: &str) -> Vec<String> {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|token| token_is_job_id(token))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
#[path = "../../tests/inline/mcp_run.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_switch_tool.rs"]
mod switch_tool_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_profiles_tool.rs"]
mod profiles_tool_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_format.rs"]
mod format_tests;

#[cfg(test)]
#[path = "../../tests/inline/proxy_p6_delegate.rs"]
mod proxy_p6_delegate_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_await_job.rs"]
mod await_job_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_delegate_args.rs"]
mod delegate_args_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_herdr_report.rs"]
mod herdr_report_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_digest.rs"]
mod digest_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_background_sandbox.rs"]
mod background_sandbox_tests;

#[cfg(test)]
#[path = "../../tests/inline/mcp_startup.rs"]
mod startup_tests;
